//! Merge an exposure bracket into one HDR photo (linear, 32-bit float), and find brackets in a folder.
use crate::lens::Shot;
use image::Rgb32FImage;
use rayon::prelude::*;
use std::path::{Path, PathBuf};

/// How much a pixel value can be trusted: none when clipped, little when deep in the noise.
fn weight(v: [f32; 3]) -> f32 {
    let m = v[0].max(v[1]).max(v[2]);
    let lo = (m / 0.06).clamp(0.0, 1.0);
    let hi = 1.0 - ((m - 0.8) / 0.15).clamp(0.0, 1.0);
    lo * hi
}

fn median(mut v: Vec<f32>) -> Option<f32> {
    if v.len() < 50 {
        return None;
    }
    let k = v.len() / 2;
    v.select_nth_unstable_by(k, |a, b| a.total_cmp(b));
    Some(v[k])
}

/// Brightness ratio `a / b` from pixels well exposed in both (sampled).
fn ratio(a: &Rgb32FImage, b: &Rgb32FImage) -> Option<f32> {
    let r: Vec<f32> = a.par_chunks(3).zip(b.par_chunks(3)).step_by(7).filter_map(|(x, y)| {
        let (lx, ly) = (crate::develop::luma([x[0], x[1], x[2]]), crate::develop::luma([y[0], y[1], y[2]]));
        (weight([x[0], x[1], x[2]]) > 0.5 && weight([y[0], y[1], y[2]]) > 0.5 && ly > 1e-4).then(|| lx / ly)
    }).collect();
    median(r)
}

/// The photos from the darkest to the brightest, and how bright each is.
fn by_brightness(imgs: &[Rgb32FImage]) -> (Vec<usize>, Vec<f32>) {
    let mean = |i: &Rgb32FImage| i.par_chunks(3).step_by(13).map(|c| crate::develop::luma([c[0], c[1], c[2]])).sum::<f32>();
    let means: Vec<f32> = imgs.iter().map(mean).collect();
    let mut order: Vec<usize> = (0..imgs.len()).collect();
    order.sort_by(|a, b| means[*a].total_cmp(&means[*b]));
    (order, means)
}

/// A tiny copy of a photo to tell its scene by: the brightness in stops, with what is clipped or black left out.
pub(crate) struct Glance {
    w: usize,
    h: usize,
    stops: Vec<Option<f32>>,
}

impl Glance {
    pub fn new(img: &Rgb32FImage) -> Glance {
        let small = crate::load::fit(img, 96);
        let stops = small.pixels().map(|p| {
            let l = crate::develop::luma(p.0);
            (p.0.iter().all(|v| *v < 0.9) && l > 0.002).then(|| l.log2())
        }).collect();
        Glance { w: small.width() as usize, h: small.height() as usize, stops }
    }

    /// How alike two photos' patterns of light and dark are, whatever their exposures: 1 the same, 0 unrelated.
    /// The best of a few pixels' shift each way (handheld). `None` when too little can be compared: hardly any
    /// tones in common, or nothing but an even tone.
    pub fn likeness(&self, other: &Glance) -> Option<f32> {
        const SHIFT: isize = 6;
        if (self.w, self.h) != (other.w, other.h) {
            return None;
        }
        let (w, h) = (self.w as isize, self.h as isize);
        let mut best = None;
        for dy in -SHIFT..=SHIFT {
            for dx in -SHIFT..=SHIFT {
                let (mut n, mut sa, mut sb, mut aa, mut bb, mut ab) = (0f64, 0f64, 0f64, 0f64, 0f64, 0f64);
                for y in dy.max(0)..(h + dy).min(h) {
                    for x in dx.max(0)..(w + dx).min(w) {
                        if let (Some(a), Some(b)) = (self.stops[(y * w + x) as usize], other.stops[((y - dy) * w + x - dx) as usize]) {
                            let (a, b) = (a as f64, b as f64);
                            (n, sa, sb, aa, bb, ab) = (n + 1.0, sa + a, sb + b, aa + a * a, bb + b * b, ab + a * b);
                        }
                    }
                }
                if n < 0.25 * (w * h) as f64 {
                    continue;
                }
                let (va, vb) = (aa / n - (sa / n).powi(2), bb / n - (sb / n).powi(2));
                // Less than a sixth of a stop of difference anywhere is noise, not a scene.
                if va.min(vb) < 0.15 * 0.15 {
                    continue;
                }
                let like = ((ab / n - sa / n * sb / n) / (va * vb).sqrt()) as f32;
                best = Some(best.map_or(like, |b: f32| b.max(like)));
            }
        }
        best
    }
}

/// Below this likeness two photos are taken to show different scenes, unless their details line up. (The same scene
/// at other exposures, a little turned or out of focus, gives 0.55 or more; unrelated photos 0.43 at most.)
pub(crate) const ALIKE: f32 = 0.45;

/// Photos that show another scene than the rest, which would be blended into nonsense.
fn strangers(imgs: &[Rgb32FImage]) -> Vec<usize> {
    let glances: Vec<Glance> = imgs.par_iter().map(Glance::new).collect();
    let (_, means) = by_brightness(imgs);
    (0..imgs.len()).filter(|&i| {
        let others = (0..imgs.len()).filter(|j| *j != i);
        let like: Vec<(usize, Option<f32>)> = others.map(|j| (j, glances[i].likeness(&glances[j]))).collect();
        // One that it is like, or can't be compared with, is enough.
        if like.iter().any(|(_, l)| l.is_none_or(|l| l >= ALIKE)) {
            return false;
        }
        let Some(&(j, _)) = like.iter().max_by(|a, b| a.1.unwrap_or(0.0).total_cmp(&b.1.unwrap_or(0.0))) else { return false };
        lined_up(&imgs[i], &imgs[j], means[i] / means[j].max(1e-6)).is_none()
    }).collect()
}

/// `img` (brought to `reference`'s exposure by `gain`) lined up with `reference` by its details, if that takes no
/// more than a small shift or turn: anything bigger is a false match.
fn lined_up(reference: &Rgb32FImage, img: &Rgb32FImage, gain: f32) -> Option<[[f64; 3]; 3]> {
    let (w, h) = reference.dimensions();
    crate::pano::align_pair(reference, img, gain)
        .filter(|hm| (hm[0][0] - 1.0).abs() < 0.05 && (hm[1][1] - 1.0).abs() < 0.05 && hm[0][2].abs() < w as f64 * 0.1 && hm[1][2].abs() < h as f64 * 0.1)
}

/// The settings a merged photo starts from: the lens profile saved with `first` and the camera's tone curve, so that
/// lens corrections still work and a merge of RAWs looks like the RAWs it came from. `None` for plain defaults.
pub(crate) fn starting_edits(first: &Path, curve: Vec<[f32; 2]>) -> Option<crate::develop::Params> {
    let p = crate::read_params(first).unwrap_or_default();
    (!p.lens.is_empty() || !curve.is_empty()).then(|| crate::develop::Params { lens: p.lens, lens_focal: p.lens_focal, lens_f: p.lens_f, lens_crop: p.lens_crop, cam_curve: curve, ..Default::default() })
}

/// The camera's tone curve for the RAW `file`, developed to `linear`: none for other files, which have it already.
pub(crate) fn curve_of(file: &Path, linear: &Rgb32FImage) -> Vec<[f32; 2]> {
    if crate::load::is_raw_photo(file) { crate::load::camera_curve(file, linear) } else { vec![] }
}

pub(crate) fn name_of(f: &Path) -> String {
    f.file_name().unwrap_or_default().to_string_lossy().into_owned()
}

/// Merge `imgs` (linear, same size) into one image at the exposure of the middle one. `shots` gives each one's
/// capture settings, used for the order and as a fallback for the exposure ratios. The frames are aligned in
/// place, one at a time, so a bracket takes about one frame more than its frames (it took twice as many plus one:
/// 8 GB for seven 45 MP RAWs).
pub fn merge(mut imgs: Vec<Rgb32FImage>, shots: &[Shot], progress: &dyn Fn(&str)) -> Result<Rgb32FImage, String> {
    if imgs.len() < 2 {
        return Err("choose at least two photos of the same scene at different exposures".into());
    }
    let (w, h) = imgs[0].dimensions();
    if imgs.iter().any(|i| i.dimensions() != (w, h)) {
        return Err("the photos are not all the same size".into());
    }
    // The middle one is the reference everything is matched to.
    let (order, means) = by_brightness(&imgs);
    let r = order[order.len() / 2];
    progress("Matching exposures");
    // Gain that brings each photo to the reference's exposure: from EXIF first, then measured.
    let exif_gain = |i: usize| Some(2f32.powf(shots.get(i)?.ev100()? - shots.get(r)?.ev100()?));
    let rough: Vec<f32> = (0..imgs.len()).map(|i| exif_gain(i).unwrap_or(means[r] / means[i].max(1e-6))).collect();
    progress("Aligning");
    let shifts: Vec<Option<[[f64; 3]; 3]>> = (0..imgs.len()).into_par_iter().map(|i| {
        if i == r {
            return None;
        }
        lined_up(&imgs[r], &imgs[i], rough[i])
    }).collect();
    for (i, hm) in shifts.iter().enumerate() {
        if let Some(hm) = hm {
            imgs[i] = warp(&imgs[i], hm);
        }
    }
    let warped = imgs;
    let gain: Vec<f32> = (0..warped.len()).map(|i| if i == r { 1.0 } else { ratio(&warped[r], &warped[i]).unwrap_or(rough[i]) }).collect();
    progress("Merging");
    let mut out = Rgb32FImage::new(w, h);
    let (darkest, brightest) = (order[0], order[order.len() - 1]);
    crate::develop::px3_mut(&mut out).par_iter_mut().enumerate().for_each(|(p, o)| {
        let px = |i: usize| { let s = &warped[i].as_raw()[p * 3..p * 3 + 3]; [s[0], s[1], s[2]] };
        let refv = px(r).map(|v| v * gain[r]);
        let wr = weight(px(r));
        let (mut acc, mut sw) = ([0.0f32; 3], 0.0f32);
        for i in 0..warped.len() {
            let v = px(i);
            let mut wi = weight(v);
            let n = v.map(|x| x * gain[i]);
            // Moving things (people, branches): when the reference is reliable here and this photo disagrees, skip it.
            if i != r && wr > 0.3 {
                let (a, b) = (crate::develop::luma(n), crate::develop::luma(refv));
                if (a - b).abs() > 0.3 * b + 0.01 {
                    wi = 0.0;
                }
            }
            // Longer exposures have less noise: trust them more.
            wi *= 1.0 / gain[i].max(1e-3);
            (0..3).for_each(|k| acc[k] += n[k] * wi);
            sw += wi;
        }
        let v = if sw > 1e-6 {
            acc.map(|a| a / sw)
        } else if crate::develop::luma(px(r)) > 0.5 {
            px(darkest).map(|x| x * gain[darkest]) // clipped everywhere: the darkest frame has the most
        } else {
            px(brightest).map(|x| x * gain[brightest])
        };
        *o = v;
    });
    Ok(out)
}

/// `img` resampled so that output pixel p shows img at H⁻¹·p (H maps img into the reference).
pub(crate) fn warp(img: &Rgb32FImage, hm: &[[f64; 3]; 3]) -> Rgb32FImage {
    let m = hm;
    let det = m[0][0] * (m[1][1] * m[2][2] - m[1][2] * m[2][1]) - m[0][1] * (m[1][0] * m[2][2] - m[1][2] * m[2][0]) + m[0][2] * (m[1][0] * m[2][1] - m[1][1] * m[2][0]);
    let inv = [
        [(m[1][1] * m[2][2] - m[1][2] * m[2][1]) / det, (m[0][2] * m[2][1] - m[0][1] * m[2][2]) / det, (m[0][1] * m[1][2] - m[0][2] * m[1][1]) / det],
        [(m[1][2] * m[2][0] - m[1][0] * m[2][2]) / det, (m[0][0] * m[2][2] - m[0][2] * m[2][0]) / det, (m[0][2] * m[1][0] - m[0][0] * m[1][2]) / det],
        [(m[1][0] * m[2][1] - m[1][1] * m[2][0]) / det, (m[0][1] * m[2][0] - m[0][0] * m[2][1]) / det, (m[0][0] * m[1][1] - m[0][1] * m[1][0]) / det],
    ];
    let (w, h) = img.dimensions();
    let mut out = Rgb32FImage::new(w, h);
    // Where a row's pixels come from, then the row sampled in one go.
    out.par_chunks_mut(w as usize * 3).enumerate().for_each_init(|| (vec![0f32; w as usize], vec![0f32; w as usize]), |(xs, ys), (y, row)| {
        for (x, (px, py)) in xs.iter_mut().zip(ys.iter_mut()).enumerate() {
            let (xf, yf) = (x as f64, y as f64);
            let z = inv[2][0] * xf + inv[2][1] * yf + inv[2][2];
            let (sx, sy) = ((inv[0][0] * xf + inv[0][1] * yf + inv[0][2]) / z, (inv[1][0] * xf + inv[1][1] * yf + inv[1][2]) / z);
            (*px, *py) = ((sx as f32).clamp(0.0, (w - 1) as f32), (sy as f32).clamp(0.0, (h - 1) as f32));
        }
        crate::develop::cubic_row(img, xs, ys, row);
    });
    out
}

/// `warp` as it was, a pixel at a time: what the tests hold the new one to.
#[cfg(test)]
fn warp_plain(img: &Rgb32FImage, hm: &[[f64; 3]; 3]) -> Rgb32FImage {
    let m = hm;
    let det = m[0][0] * (m[1][1] * m[2][2] - m[1][2] * m[2][1]) - m[0][1] * (m[1][0] * m[2][2] - m[1][2] * m[2][0]) + m[0][2] * (m[1][0] * m[2][1] - m[1][1] * m[2][0]);
    let inv = [
        [(m[1][1] * m[2][2] - m[1][2] * m[2][1]) / det, (m[0][2] * m[2][1] - m[0][1] * m[2][2]) / det, (m[0][1] * m[1][2] - m[0][2] * m[1][1]) / det],
        [(m[1][2] * m[2][0] - m[1][0] * m[2][2]) / det, (m[0][0] * m[2][2] - m[0][2] * m[2][0]) / det, (m[0][2] * m[1][0] - m[0][0] * m[1][2]) / det],
        [(m[1][0] * m[2][1] - m[1][1] * m[2][0]) / det, (m[0][1] * m[2][0] - m[0][0] * m[2][1]) / det, (m[0][0] * m[1][1] - m[0][1] * m[1][0]) / det],
    ];
    let (w, h) = img.dimensions();
    let mut out = Rgb32FImage::new(w, h);
    out.par_chunks_mut(w as usize * 3).enumerate().for_each(|(y, row)| {
        for (x, px) in crate::develop::px3_mut(row).iter_mut().enumerate() {
            let (xf, yf) = (x as f64, y as f64);
            let z = inv[2][0] * xf + inv[2][1] * yf + inv[2][2];
            let (sx, sy) = ((inv[0][0] * xf + inv[0][1] * yf + inv[0][2]) / z, (inv[1][0] * xf + inv[1][1] * yf + inv[1][2]) / z);
            let v = crate::develop::cubic(img, (sx as f32).clamp(0.0, (w - 1) as f32), (sy as f32).clamp(0.0, (h - 1) as f32));
            *px = v;
        }
    });
    out
}

/// Exposure brackets among `files`: runs of photos taken within a few seconds of each other at different
/// exposures (by capture time and exposure settings), in shooting order.
pub fn brackets(files: &[PathBuf]) -> Vec<Vec<PathBuf>> {
    let shots: Vec<(PathBuf, Shot)> = files.par_iter().filter(|f| crate::load::copy_of(f).is_none()).filter_map(|f| Some((f.clone(), crate::lens::shot(f)?))).collect();
    group(shots)
}

fn group(shots: Vec<(PathBuf, Shot)>) -> Vec<Vec<PathBuf>> {
    let mut shots: Vec<(PathBuf, Shot)> = shots.into_iter().filter(|(_, s)| s.seconds().is_some()).collect();
    shots.sort_by_key(|(f, s)| (s.seconds(), f.clone()));
    // Without full settings, exposure compensation still tells brackets apart.
    let exposure = |s: &Shot| s.ev100().unwrap_or(-s.bias);
    let mut out: Vec<Vec<PathBuf>> = vec![];
    let mut run: Vec<(PathBuf, Shot)> = vec![];
    let flush = |run: &mut Vec<(PathBuf, Shot)>, out: &mut Vec<Vec<PathBuf>>| {
        let mut evs: Vec<f32> = run.iter().map(|(_, s)| exposure(s)).collect();
        evs.sort_by(|a, b| a.total_cmp(b));
        evs.dedup_by(|a, b| (*a - *b).abs() < 0.3);
        if run.len() >= 2 && evs.len() == run.len() {
            out.push(run.iter().map(|(f, _)| f.clone()).collect());
        }
        run.clear();
    };
    for (f, s) in shots {
        let continues = run.last().is_some_and(|(_, prev)| {
            let gap = s.seconds().unwrap_or(0) - prev.seconds().unwrap_or(0);
            gap <= 3 && prev.model == s.model && (exposure(prev) - exposure(&s)).abs() >= 0.3 && !run.iter().any(|(_, q)| (exposure(q) - exposure(&s)).abs() < 0.3)
        });
        if !continues {
            flush(&mut run, &mut out);
        }
        run.push((f, s));
    }
    flush(&mut run, &mut out);
    out
}

/// Merge the photos in `files` and save `<first>-hdr.exr` next to them (linear 32-bit float, opened like any photo).
pub fn merge_files(files: &[PathBuf], progress: &dyn Fn(&str)) -> Result<PathBuf, String> {
    progress("Loading photos");
    // Two at a time: each decode already uses several cores, and a RAW's decode needs a few copies of the frame.
    let mut imgs: Vec<Rgb32FImage> = Vec::with_capacity(files.len());
    for pair in files.chunks(2) {
        imgs.extend(pair.par_iter().map(|f| crate::load_named(f)).collect::<Result<Vec<_>, _>>()?);
    }
    let shots: Vec<Shot> = files.iter().map(|f| crate::lens::shot(f).unwrap_or_default()).collect();
    if imgs.iter().all(|i| i.dimensions() == imgs[0].dimensions()) {
        let odd = strangers(&imgs);
        if !odd.is_empty() {
            return Err(if odd.len() == 1 && files.len() > 2 {
                format!("{} does not show the same scene as the others. An HDR merge needs photos taken from one spot at different exposures", name_of(&files[odd[0]]))
            } else {
                "these photos do not show the same scene. An HDR merge needs photos taken from one spot at different exposures".into()
            });
        }
    }
    let r = by_brightness(&imgs).0[imgs.len() / 2];
    let curve = curve_of(&files[r], &imgs[r]);
    let hdr = merge(imgs, &shots, progress)?;
    progress("Saving");
    let dir = files[0].parent().unwrap_or(Path::new("."));
    let out = crate::claim_output(dir, &format!("{}-hdr", crate::export_stem(&files[0])), "exr")?;
    crate::output::write_exr(hdr, &out)?;
    if let Some(q) = starting_edits(&files[0], curve) {
        let _ = crate::write_params(&out, &q);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_photo_is_warped_to_the_pixels_it_got_one_at_a_time() {
        let mut seed = 0x1234_5678_9ABC_DEF1u64;
        let mut r = move || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed >> 40) as f32 / (1u64 << 24) as f32
        };
        let mut moved = 0;
        for (w, h) in [(97u32, 61u32), (64, 64), (5, 3), (1, 1), (200, 7)] {
            let img = Rgb32FImage::from_fn(w, h, |x, y| image::Rgb([r() * 1.4 - 0.1, if (x + y) % 5 == 0 { 0.0 } else { r() }, r() * r()]));
            let maps: [[[f64; 3]; 3]; 7] = [
                [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]],
                // A bracket's small shift and turn, a zoom, a tilt.
                [[0.9998, -0.02, 1.7], [0.02, 0.9998, -2.3], [0.0, 0.0, 1.0]],
                [[1.03, 0.0, -1.2], [0.0, 1.03, 0.4], [0.0, 0.0, 1.0]],
                [[1.0, 0.01, 0.5], [-0.01, 1.0, 0.25], [1e-4, -2e-4, 1.0]],
                // Half a pixel, mirrored, and so far off that every pixel comes from the edge.
                [[1.0, 0.0, 0.5], [0.0, 1.0, 0.5], [0.0, 0.0, 1.0]],
                [[-1.0, 0.0, (w - 1) as f64], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]],
                [[1.0, 0.0, 5000.0], [0.0, 1.0, -5000.0], [0.0, 0.0, 1.0]],
            ];
            for (n, hm) in maps.iter().enumerate() {
                let (rows, each) = (warp(&img, hm), warp_plain(&img, hm));
                assert!(rows.as_raw().iter().map(|v| v.to_bits()).eq(each.as_raw().iter().map(|v| v.to_bits())), "{w}x{h}, map {n}");
                moved += (rows != img) as usize;
            }
        }
        assert!(moved > 20);
    }

    #[test]
    fn brackets_are_grouped_by_time_and_exposure() {
        let s = |t: &str, shutter: f32| Shot { model: "X".into(), fnum: 8.0, iso: 100.0, shutter, taken: format!("2026:10:26 12:00:{t}"), ..Default::default() };
        let shots = vec![
            ("a".into(), s("00", 1.0 / 250.0)), ("b".into(), s("01", 1.0 / 60.0)), ("c".into(), s("01", 1.0 / 15.0)), // a bracket
            ("d".into(), s("20", 1.0 / 60.0)), ("e".into(), s("21", 1.0 / 60.0)), // a burst: same exposure
            ("f".into(), s("40", 1.0 / 60.0)), ("g".into(), s("41", 1.0 / 250.0)), ("h".into(), s("50", 1.0 / 15.0)), // pair, then too late
        ];
        let g = group(shots);
        let names: Vec<Vec<String>> = g.iter().map(|v| v.iter().map(|p| p.display().to_string()).collect()).collect();
        assert_eq!(names, vec![vec!["a", "b", "c"], vec!["f", "g"]]);
    }

    #[test]
    fn photos_of_another_scene_are_found_and_brackets_are_not() {
        let blobs = |seed: f32| move |x: f32, y: f32| 0.02 + 0.4 * ((x * 0.031 + seed).sin() * (y * 0.043 + seed * 2.0).cos() + ((x + y) * 0.017 * seed).sin() * 0.7).powi(2);
        let shot = |seed: f32, ev: f32, dx: f32| {
            let f = blobs(seed);
            Rgb32FImage::from_fn(300, 200, |x, y| image::Rgb([(f(x as f32 + dx, y as f32) * 2f32.powf(ev)).min(1.0); 3]))
        };
        // A handheld bracket, from nearly black to mostly clipped.
        assert!(strangers(&[shot(1.0, -4.0, 0.0), shot(1.0, -2.0, 6.0), shot(1.0, 0.0, 0.0), shot(1.0, 2.0, -5.0), shot(1.0, 4.0, 0.0)]).is_empty());
        // One photo that doesn't belong, and none that do.
        assert_eq!(strangers(&[shot(1.0, -1.0, 0.0), shot(2.3, 0.0, 0.0), shot(1.0, 1.0, 0.0)]), [1]);
        assert_eq!(strangers(&[shot(1.0, -1.0, 0.0), shot(2.3, 0.0, 0.0), shot(3.9, 1.0, 0.0)]), [0, 1, 2]);
        // An even grey card says nothing about the scene.
        let card = |v: f32| Rgb32FImage::from_pixel(300, 200, image::Rgb([v; 3]));
        assert!(strangers(&[card(0.1), card(0.4), shot(1.0, 0.0, 0.0)]).is_empty());
    }

    #[test]
    fn bracket_merge_recovers_highlights_and_shadows() {
        // A scene with a range far beyond one exposure: 0.002 to 2.6 (linear), shot at -2, 0 and +2 EV.
        let (w, h) = (240u32, 160u32);
        let scene = |x: u32, y: u32| {
            let t = x as f32 / (w - 1) as f32;
            let v = 0.002 * 1000f32.powf(t) * (1.0 + 0.3 * ((y as f32 * 0.7).sin() * (x as f32 * 0.3).cos()));
            [v, v * 0.8, v * 0.6]
        };
        let shot = |ev: f32| Rgb32FImage::from_fn(w, h, |x, y| image::Rgb(scene(x, y).map(|v| (v * 2f32.powf(ev)).min(1.0))));
        let imgs = vec![shot(-2.0), shot(0.0), shot(2.0)];
        let out = merge(imgs, &[Shot::default(), Shot::default(), Shot::default()], &|_| {}).unwrap();
        for x in [5u32, 60, 120, 200, 235] {
            let (got, want) = (out.get_pixel(x, 80)[0], scene(x, 80)[0]);
            assert!((got / want - 1.0).abs() < 0.08, "x {x}: {got} vs {want}");
        }
    }
}
