//! Focus stacking: merge photos of one scene focused at different distances into one photo that is sharp
//! throughout. Each frame is lined up with the middle one (focus breathing changes the scale a little), then
//! every pixel is taken mostly from the frames that are sharpest there.
//!
//! Frames are loaded one at a time and added to a running sum, so memory stays at about four full-size images
//! however many frames there are.
use crate::hdrmerge::{ALIKE, Glance, name_of};
use image::Rgb32FImage;
use rayon::prelude::*;
use std::path::{Path, PathBuf};

/// Local sharpness of a linear image: the size of the Laplacian of perceptual brightness, spread out a little so
/// the choice between frames changes smoothly instead of pixel by pixel.
fn sharpness(img: &Rgb32FImage) -> Vec<f32> {
    let (w, h) = (img.width() as usize, img.height() as usize);
    let l: Vec<f32> = img.as_raw().par_chunks(3).map(|c| crate::develop::luma([c[0], c[1], c[2]]).max(0.0).sqrt()).collect();
    let mut lap = vec![0.0f32; w * h];
    lap.par_chunks_mut(w).enumerate().for_each(|(y, row)| {
        let (ya, yb) = (y.saturating_sub(1), (y + 1).min(h - 1));
        for (x, o) in row.iter_mut().enumerate() {
            let (xa, xb) = (x.saturating_sub(1), (x + 1).min(w - 1));
            let c = l[y * w + x];
            *o = (4.0 * c - l[y * w + xa] - l[y * w + xb] - l[ya * w + x] - l[yb * w + x]).abs();
        }
    });
    let sigma = (w.max(h) as f32 / 500.0).max(2.0);
    crate::develop::blur(&lap, w, h, sigma)
}

/// The reference frame's sharpness and the scale every frame is weighed on.
fn scale(reference: &Rgb32FImage) -> (Vec<f32>, f32) {
    let s = sharpness(reference);
    let top = s.par_iter().cloned().reduce(|| 0.0, f32::max).max(1e-9);
    (s, top)
}

/// How strongly the sharpest frame wins. Higher is crisper but shows more seams where frames disagree.
const POWER: f32 = 4.0;

/// Accumulates frames: the weighted colour sum and the weight sum.
struct Stack {
    acc: Vec<f32>,
    sw: Vec<f32>,
}

impl Stack {
    fn new(w: u32, h: u32) -> Self {
        Stack { acc: vec![0.0; (w * h * 3) as usize], sw: vec![0.0; (w * h) as usize] }
    }

    /// Add a frame. `top` is one sharpness scale shared by every frame (the reference frame's peak), so frames
    /// are compared on the same footing and the power doesn't underflow.
    fn add(&mut self, img: &Rgb32FImage, top: f32) {
        let s = sharpness(img);
        self.add_with(img, &s, top);
    }

    fn add_with(&mut self, img: &Rgb32FImage, s: &[f32], top: f32) {
        self.acc.par_chunks_mut(3).zip(self.sw.par_iter_mut()).zip(img.as_raw().par_chunks(3)).zip(s.par_iter()).for_each(|(((a, sw), px), s)| {
            let wgt = (s / top + 1e-4).powf(POWER);
            (0..3).for_each(|k| a[k] += px[k] * wgt);
            *sw += wgt;
        });
    }

    fn finish(self, w: u32, h: u32) -> Rgb32FImage {
        let mut out = self.acc;
        // Every weight is above zero (see the 1e-4 in `add`), so plain division keeps flat areas at their value.
        out.par_chunks_mut(3).zip(self.sw.par_iter()).for_each(|(px, sw)| px.iter_mut().for_each(|v| *v /= sw));
        Rgb32FImage::from_raw(w, h, out).expect("buffer size matches")
    }
}

/// How the frame has to move to line up with `reference`. Focus breathing scales the frame by a few per cent;
/// anything far beyond that is a false match and the frame is used as shot.
fn lined_up(reference: &Rgb32FImage, img: &Rgb32FImage) -> Option<[[f64; 3]; 3]> {
    let (w, h) = img.dimensions();
    crate::pano::align_pair(reference, img, 1.0)
        .filter(|hm| (hm[0][0] - 1.0).abs() < 0.15 && (hm[1][1] - 1.0).abs() < 0.15 && hm[0][1].abs() < 0.05 && hm[0][2].abs() < w as f64 * 0.1 && hm[1][2].abs() < h as f64 * 0.1)
}

/// The frame moved by `by`, if it needs moving.
fn moved(img: Rgb32FImage, by: Option<[[f64; 3]; 3]>) -> Rgb32FImage {
    match by {
        Some(hm) => crate::hdrmerge::warp(&img, &hm),
        None => img,
    }
}

/// Stack frames already in memory (all the same size). The file version below streams frames instead.
#[cfg(test)]
pub fn stack(imgs: Vec<Rgb32FImage>, progress: &dyn Fn(&str)) -> Result<Rgb32FImage, String> {
    let n = imgs.len();
    if n < 2 {
        return Err("choose at least two photos of the same scene focused at different distances".into());
    }
    let (w, h) = imgs[0].dimensions();
    if imgs.iter().any(|i| i.dimensions() != (w, h)) {
        return Err("the photos are not all the same size".into());
    }
    let r = n / 2;
    let reference = imgs[r].clone();
    let (ref_s, top) = scale(&reference);
    let mut st = Stack::new(w, h);
    for (i, img) in imgs.into_iter().enumerate() {
        progress(&format!("Frame {} of {n}", i + 1));
        if i == r {
            st.add_with(&img, &ref_s, top);
        } else {
            let matched = lined_up(&reference, &img);
            st.add(&moved(img, matched), top);
        }
    }
    Ok(st.finish(w, h))
}

/// Stack `files` (in focus order) and save `<first>-stack.exr` next to them: linear 32-bit float, opened like any
/// photo. Frames are loaded one by one to keep memory down.
pub fn stack_files(files: &[PathBuf], progress: &dyn Fn(&str)) -> Result<PathBuf, String> {
    let n = files.len();
    if n < 2 {
        return Err("choose at least two photos of the same scene focused at different distances".into());
    }
    let r = n / 2;
    progress("Loading the middle frame");
    let reference = crate::load::load(&files[r])?;
    let (w, h) = reference.dimensions();
    let curve = crate::hdrmerge::curve_of(&files[r], &reference);
    let seen = Glance::new(&reference);
    let (ref_s, top) = scale(&reference);
    let mut st = Stack::new(w, h);
    st.add_with(&reference, &ref_s, top);
    drop(ref_s);
    for (i, f) in files.iter().enumerate() {
        if i == r {
            continue;
        }
        progress(&format!("Frame {} of {n}", i + 1));
        let img = crate::load::load(f)?;
        if img.dimensions() != (w, h) {
            return Err(format!("{} is not the same size as the others", name_of(f)));
        }
        // A photo of something else has sharp detail too, and would be pasted in wherever this scene is soft.
        let matched = lined_up(&reference, &img);
        if matched.is_none() && seen.likeness(&Glance::new(&img)).is_some_and(|l| l < ALIKE) {
            return Err(format!("{} does not show the same scene as {}. Focus stacking needs photos taken from one spot, focused at different distances", name_of(f), name_of(&files[r])));
        }
        st.add(&moved(img, matched), top);
    }
    drop(reference);
    let out_img = st.finish(w, h);
    progress("Saving");
    let dir = files[0].parent().unwrap_or(Path::new("."));
    let out = crate::claim_output(dir, &format!("{}-stack", crate::export_stem(&files[0])), "exr")?;
    image::DynamicImage::ImageRgb32F(out_img).save(&out).map_err(|e| {
        let _ = std::fs::remove_file(&out);
        e.to_string()
    })?;
    if let Some(q) = crate::hdrmerge::starting_edits(&files[0], curve) {
        let _ = crate::write_params(&out, &q);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stack_keeps_the_sharp_half_of_each_frame() {
        let (w, h) = (200u32, 120u32);
        // Fine checkerboard: sharp detail everywhere.
        let scene = Rgb32FImage::from_fn(w, h, |x, y| { let v = if (x / 3 + y / 3) % 2 == 0 { 0.8 } else { 0.1 }; image::Rgb([v, v, v]) });
        let soft = |img: &Rgb32FImage| {
            let mut c = [0usize, 1, 2].map(|k| img.as_raw().iter().skip(k).step_by(3).cloned().collect::<Vec<f32>>());
            c = c.map(|ch| crate::develop::blur(&ch, w as usize, h as usize, 3.0));
            Rgb32FImage::from_fn(w, h, |x, y| { let i = (y * w + x) as usize; image::Rgb([c[0][i], c[1][i], c[2][i]]) })
        };
        let blurred = soft(&scene);
        // Frame A is in focus on the left, frame B on the right.
        let a = Rgb32FImage::from_fn(w, h, |x, y| *if x < w / 2 { scene.get_pixel(x, y) } else { blurred.get_pixel(x, y) });
        let b = Rgb32FImage::from_fn(w, h, |x, y| *if x >= w / 2 { scene.get_pixel(x, y) } else { blurred.get_pixel(x, y) });
        let out = stack(vec![a, b], &|_| {}).unwrap();
        let err = |x0: u32, x1: u32, img: &Rgb32FImage| {
            let mut e = 0.0;
            for y in 10..h - 10 {
                for x in x0..x1 {
                    e += (img.get_pixel(x, y)[0] - scene.get_pixel(x, y)[0]).abs();
                }
            }
            e / ((h - 20) * (x1 - x0)) as f32
        };
        for (x0, x1) in [(10, 80), (120, 190)] {
            let (got, soft_err) = (err(x0, x1, &out), err(x0, x1, &blurred));
            assert!(got < soft_err * 0.25, "columns {x0}..{x1}: stacked error {got} vs blurred {soft_err}");
        }
    }

    #[test]
    fn a_photo_of_something_else_is_named_not_stacked() {
        let dir = std::env::temp_dir().join(format!("ferrotype-focus-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let save = |name: &str, f: &dyn Fn(u32, u32) -> u8| {
            let p = dir.join(name);
            image::RgbImage::from_fn(240, 160, |x, y| image::Rgb([f(x, y); 3])).save(&p).unwrap();
            p
        };
        let a = |x: u32, y: u32| if (x / 60 + y / 40) % 2 == 0 { 200 } else { 60 };
        let files = [save("a.png", &a), save("b.png", &|x, y| a(x, y) + 3), save("c.png", &|x, y| if x > 90 + y / 2 { 40 } else { 230 })];
        let err = stack_files(&files, &|_| {}).unwrap_err();
        assert!(err.starts_with("c.png does not show the same scene as b.png"), "{err}");
        assert!(stack_files(&files[..2], &|_| {}).is_ok());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn flat_areas_keep_their_brightness() {
        // Blown highlights or a plain backdrop: no detail in any frame.
        let flat = Rgb32FImage::from_pixel(64, 48, image::Rgb([0.9, 0.6, 0.3]));
        let out = stack(vec![flat.clone(), flat.clone(), flat], &|_| {}).unwrap();
        for px in out.pixels() {
            assert!((px[0] - 0.9).abs() < 1e-4 && (px[1] - 0.6).abs() < 1e-4 && (px[2] - 0.3).abs() < 1e-4, "{px:?}");
        }
    }

    #[test]
    fn frames_are_weighed_on_one_scale() {
        let (w, h) = (160u32, 100u32);
        // Strong detail on the left, faint detail on the right.
        let scene = Rgb32FImage::from_fn(w, h, |x, y| {
            let on = (x / 3 + y / 3) % 2 == 0;
            let v = if x < w / 2 { if on { 0.9 } else { 0.05 } } else if on { 0.5 } else { 0.42 };
            image::Rgb([v, v, v])
        });
        let c = [0usize, 1, 2].map(|k| crate::develop::blur(&scene.as_raw().iter().skip(k).step_by(3).cloned().collect::<Vec<f32>>(), w as usize, h as usize, 1.5));
        let soft = Rgb32FImage::from_fn(w, h, |x, y| { let i = (y * w + x) as usize; image::Rgb([c[0][i], c[1][i], c[2][i]]) });
        // Frame A: all of it sharp. Frame B: blank on the left, the faint half soft. B's own peak is low, so on a
        // per-frame scale B's soft detail would outweigh A's sharp but faint detail.
        let b = Rgb32FImage::from_fn(w, h, |x, y| if x < w / 2 { image::Rgb([0.475; 3]) } else { *soft.get_pixel(x, y) });
        let out = stack(vec![scene.clone(), b], &|_| {}).unwrap();
        let err = |img: &Rgb32FImage| {
            let mut e = 0.0;
            for y in 10..h - 10 {
                for x in w / 2 + 10..w - 10 {
                    e += (img.get_pixel(x, y)[0] - scene.get_pixel(x, y)[0]).abs();
                }
            }
            e
        };
        assert!(err(&out) < err(&soft) * 0.25, "faint half: stacked error {} vs soft {}", err(&out), err(&soft));
    }
}
