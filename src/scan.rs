//! Film scanning helpers: find the frame inside the holder, split a strip into frames, find dust.
//! All work on the uncropped frame (after quarter turns and straightening) and answer in frame fractions.
use crate::develop::{self, Params, Spot, luma};
use image::Rgb32FImage;
use rayon::prelude::*;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

/// The photo's frame without its crop: what crops and spots are measured against.
pub fn frame(src: &Rgb32FImage, p: &Params) -> Rgb32FImage {
    develop::geometry(src, &Params { crop: [0.0; 4], ..p.clone() })
}

/// Bare light: sprocket holes and gaps in the holder, where the light source shines through with no film.
/// At least as bright as the film base in every channel and clearly brighter in one (the edges of a hole blend
/// light with base, so only some channels rise).
fn bare_light(c: &[f32], base: [f32; 3]) -> bool {
    (0..3).all(|k| c[k] > base[k] * 0.97) && (0..3).any(|k| c[k] > base[k] * 1.15)
}

/// Film base of a negative scan: its brightest film, leaving out light through sprocket holes (which
/// `negative::auto_base` would take, since it is brighter still). Holes are near neutral, so when the film without
/// near-neutral highlights is orange, that is the base; otherwise (black and white film, slides) the plain auto base.
pub fn film_base(img: &Rgb32FImage) -> [f32; 3] {
    if img.width().max(img.height()) > 1600 { film_and_light(&crate::load::fit(img, 1400)).0 } else { film_and_light(img).0 }
}

/// `film_base`, and which pixels are near-neutral highlights: bare light on a scan, white things in a photo.
fn film_and_light(img: &Rgb32FImage) -> ([f32; 3], Vec<bool>) {
    let (w, h) = (img.width() as usize, img.height() as usize);
    let light: Vec<bool> = img.chunks(3).map(|c| {
        let (lo, hi) = (c[0].min(c[1]).min(c[2]), c[0].max(c[1]).max(c[2]));
        lo > 0.5 && hi < lo * 1.3
    }).collect();
    // The edges of each hole blend light with base: leave out a margin around them too.
    let r = (w.max(h) / 700).max(2);
    let mut near_light = vec![false; light.len()];
    for i in (0..light.len()).filter(|i| light[*i]) {
        let (x, y) = (i % w, i / w);
        for row in y.saturating_sub(r)..(y + r + 1).min(h) {
            near_light[row * w + x.saturating_sub(r)..row * w + (x + r + 1).min(w)].fill(true);
        }
    }
    let film: Vec<f32> = img.chunks(3).zip(&near_light).filter(|(_, near)| !**near).flat_map(|(c, _)| [c[0], c[1], c[2]]).collect();
    if film.len() >= 300 {
        let n = (film.len() / 3) as u32;
        let b = crate::negative::auto_base(&Rgb32FImage::from_raw(n, 1, film).unwrap());
        if crate::negative::orange_mask(b) {
            return (b, light);
        }
    }
    (crate::negative::auto_base(img), light)
}

/// Whether a scan is a colour negative beyond doubt, so it may be converted without asking. A warm photo has an
/// orange highlight somewhere too, and converting one of those on sight inverted ordinary photos: so the orange
/// has to be as strong as a film's mask (three to eight times more red than blue on the C-41 and ECN-2 films that
/// have one), and what is white in the picture has to be bare light, which is flat, not a shaded white thing.
pub fn is_colour_negative(img: &Rgb32FImage) -> bool {
    let small;
    let img = if img.width().max(img.height()) > 1600 {
        small = crate::load::fit(img, 1400);
        &small
    } else {
        img
    };
    let (base, light) = film_and_light(img);
    if !crate::negative::orange_mask(base) || base[0] < base[2] * 2.8 {
        return false;
    }
    let mut l: Vec<f32> = img.chunks(3).zip(&light).filter(|(_, on)| **on).map(|(c, _)| luma([c[0], c[1], c[2]])).collect();
    if l.len() * 1000 < light.len() {
        return true;
    }
    l.sort_unstable_by(f32::total_cmp);
    let top = l[l.len() * 9 / 10];
    l.iter().filter(|v| **v > top * 0.8).count() * 4 > l.len() * 3
}

/// Per pixel: is this picture (not the dark holder, not bare film base, not light through a sprocket hole)?
fn content_mask(img: &Rgb32FImage, neg: bool, base: [f32; 3]) -> Vec<bool> {
    let bl = luma(base);
    let (w, h) = (img.width() as usize, img.height() as usize);
    // The holder is near black and grey. The densest parts of a negative (its highlights) are dark too, but keep
    // the film's colour cast, so only very dark grey counts as holder.
    let mut dark = vec![false; w * h];
    dark.par_chunks_mut(w.max(1)).zip(img.par_chunks(w.max(1) * 3)).for_each(|(dark, row)| {
        for (dark, c) in dark.iter_mut().zip(row.chunks_exact(3)) {
            let l = luma([c[0], c[1], c[2]]);
            let (lo, hi) = (c[0].min(c[1]).min(c[2]), c[0].max(c[1]).max(c[2]));
            *dark = l < 0.02 * bl || (l < 0.15 * bl && hi < lo.max(1e-5) * 1.6);
        }
    });
    // And it is outside the film. A dense, greyish part of the picture with rebate round it is not the holder,
    // and counting it as one cut frames short or in two.
    let mut mask = reached_from_edge(&dark, w, h);
    mask.par_chunks_mut(w.max(1)).zip(img.par_chunks(w.max(1) * 3)).for_each(|(mask, row)| {
        for (holder, c) in mask.iter_mut().zip(row.chunks_exact(3)) {
            // Bare film (rebate, gaps between frames) is close to the base colour; only negatives have one.
            // The light falls off to the sides of a camera scan: a bit darker is still bare if its colour is the same.
            let r = [c[0] / base[0], c[1] / base[1], c[2] / base[2]];
            let m = (r[0] + r[1] + r[2]) / 3.0;
            let bare = neg && (r.iter().all(|r| (r - 1.0).abs() < 0.08) || (m > 0.85 && m < 1.0 && r.iter().all(|r| (r / m - 1.0).abs() < 0.04)) || bare_light(c, base));
            *holder = !*holder && !bare;
        }
    });
    mask
}

/// For each column, how many of rows `rows.0..rows.1` the mask holds in: counted along the rows, as the mask lies
/// in memory (down each column in turn, a big scan was read a pixel here and a pixel a row further on).
fn held_down(m: &[bool], w: usize, rows: (usize, usize)) -> Vec<usize> {
    let mut n = vec![0usize; w];
    for row in m[rows.0 * w..rows.1 * w].chunks_exact(w.max(1)) {
        for (n, on) in n.iter_mut().zip(row) {
            *n += *on as usize;
        }
    }
    n
}

/// For each row, how many of columns `cols.0..cols.1` the mask holds in.
fn held_along(m: &[bool], w: usize, cols: (usize, usize)) -> Vec<usize> {
    m.chunks_exact(w.max(1)).map(|row| row[cols.0..cols.1].iter().filter(|on| **on).count()).collect()
}

/// Whether a scan has next to no colour, as one of black and white film has: most of it is close to grey.
pub fn is_grey(img: &Rgb32FImage) -> bool {
    let grey = img.chunks(3).filter(|c| {
        let (lo, hi) = (c[0].min(c[1]).min(c[2]), c[0].max(c[1]).max(c[2]));
        hi - lo < hi * 0.12 + 0.004
    }).count();
    grey * 10 > img.len() / 3 * 9
}

/// The parts of a mask joined to the picture's edge.
fn reached_from_edge(mask: &[bool], w: usize, h: usize) -> Vec<bool> {
    let mut out = vec![false; mask.len()];
    let mut todo: Vec<usize> = (0..w).flat_map(|x| [x, (h - 1) * w + x]).chain((0..h).flat_map(|y| [y * w, y * w + w - 1])).filter(|i| mask[*i]).collect();
    todo.iter().for_each(|i| out[*i] = true);
    while let Some(i) = todo.pop() {
        let (x, y) = (i % w, i / w);
        for j in [(x > 0).then(|| i - 1), (x + 1 < w).then(|| i + 1), (y > 0).then(|| i - w), (y + 1 < h).then(|| i + w)].into_iter().flatten() {
            if mask[j] && !out[j] {
                out[j] = true;
                todo.push(j);
            }
        }
    }
    out
}

/// Longest run of indices where `on` holds.
fn longest_run(on: impl Iterator<Item = bool>) -> Option<(usize, usize)> {
    let (mut best, mut start) = (None::<(usize, usize)>, None);
    for (i, v) in on.chain(std::iter::once(false)).enumerate() {
        match (v, start) {
            (true, None) => start = Some(i),
            (false, Some(s)) => {
                if best.is_none_or(|(a, b)| i - s > b - a) {
                    best = Some((s, i));
                }
                start = None;
            }
            _ => {}
        }
    }
    best
}

/// Close runs of `false` shorter than `max_gap` that have `true` on both sides: a dark sky or deep shadow in a
/// frame looks like bare film for a few rows, and must not cut the frame in two.
fn fill_gaps(mut on: Vec<bool>, max_gap: usize) -> Vec<bool> {
    let mut last_on = None;
    for i in 0..on.len() {
        if on[i] {
            if let Some(j) = last_on
                && i - j > 1
                && i - j - 1 <= max_gap
            {
                on[j + 1..i].iter_mut().for_each(|v| *v = true);
            }
            last_on = Some(i);
        }
    }
    on
}

/// The longest stretch of picture along a line of shares (how much of each row or column is picture), with short
/// gaps closed. Its ends reach out over lines with only a little picture in them: a frame's edge that is mostly
/// black in the scene is nearly bare film.
fn picture_run(share: &[f32], gap: usize) -> Option<(usize, usize)> {
    let run = longest_run(fill_gaps(share.iter().map(|s| *s > 0.2).collect(), gap).into_iter())?;
    Some(reach(share, run, (0, share.len())))
}

fn reach(share: &[f32], (mut a, mut b): (usize, usize), (from, to): (usize, usize)) -> (usize, usize) {
    while a > from && share[a - 1] > 0.05 {
        a -= 1;
    }
    while b < to && share[b] > 0.05 {
        b += 1;
    }
    (a, b)
}

/// Crop [left, top, right, bottom] that trims the holder and film rebate around a single frame. None when there
/// is nothing around it to trim: the scan is the picture already, or its edges can't be told.
pub fn auto_crop(frame: &Rgb32FImage, neg: bool) -> Option<[f32; 4]> {
    let (w, h) = (frame.width() as usize, frame.height() as usize);
    let m = content_mask(frame, neg, film_base(frame));
    let gap = w.min(h) / 50;
    let rows = picture_run(&(0..h).map(|y| m[y * w..(y + 1) * w].iter().filter(|v| **v).count() as f32 / w as f32).collect::<Vec<_>>(), gap)?;
    let cols = picture_run(&held_down(&m, w, rows).iter().map(|n| *n as f32 / (rows.1 - rows.0) as f32).collect::<Vec<_>>(), gap)?;
    // A little inset so no sliver of edge survives, on the sides that have an edge.
    let side = |cut: usize, of: usize| if cut == 0 { 0.0 } else { cut as f32 / of as f32 + 0.006 };
    let c = [side(cols.0, w), side(rows.0, h), side(w - cols.1, w), side(h - rows.1, h)];
    (c != [0.0; 4] && c[0] + c[2] < 0.9 && c[1] + c[3] < 0.9).then_some(c)
}

/// Crops for each frame of a strip scan, in order along its long side. Gaps are runs of bare film or holder.
pub fn split_strip(frame: &Rgb32FImage, neg: bool) -> Vec<[f32; 4]> {
    let base = film_base(frame);
    let found = split_at(frame, neg, base);
    // Black and white film is grey, so light through the sprocket holes is taken for its base and the film itself
    // for picture. When that finds no strip, look again with the next tone down as the base.
    if neg && found.len() < 2 && !crate::negative::orange_mask(base) {
        if let Some(b) = clear_grey(frame, luma(base) * 0.85) {
            let again = split_at(frame, neg, b);
            if again.len() >= 2 {
                return again;
            }
        }
    }
    found
}

/// The clear film of a black and white strip: the brightest tone below `light` that a good part of the scan has,
/// which on a strip is the rebate and the gaps.
fn clear_grey(img: &Rgb32FImage, light: f32) -> Option<[f32; 3]> {
    // (Equal tones are the same number, so sorted on every core they come out in the one order there is.)
    let mut l: Vec<f32> = img.par_chunks(3).map(|c| luma([c[0], c[1], c[2]])).filter(|l| *l < light).collect();
    l.par_sort_unstable_by(f32::total_cmp);
    let many = l.len() / 12;
    // Down from the top until this many pixels lie within an eighth of each other.
    let at = (many..l.len()).rev().find(|i| l[i - many] > l[*i] * 0.88)?;
    Some([l[at - many / 2]; 3])
}

fn split_at(frame: &Rgb32FImage, neg: bool, base: [f32; 3]) -> Vec<[f32; 4]> {
    let (w, h) = (frame.width() as usize, frame.height() as usize);
    let m = content_mask(frame, neg, base);
    let horizontal = w >= h;
    let (long, short) = if horizontal { (w, h) } else { (h, w) };
    let held = if horizontal { held_down(&m, w, (0, h)) } else { held_along(&m, w, (0, w)) };
    let share: Vec<f32> = held.iter().map(|n| *n as f32 / short as f32).collect();
    let runs = |gap: usize| {
        let filled = fill_gaps(share.iter().map(|s| *s > 0.2).collect(), gap);
        let mut frames: Vec<(usize, usize)> = vec![];
        let mut i = 0;
        while i < long {
            if !filled[i] {
                i += 1;
                continue;
            }
            let s = i;
            while i < long && filled[i] {
                i += 1;
            }
            // Anything much narrower than a frame is a light leak or the strip's edge, not a frame.
            if (i - s) as f32 > 0.4 * short as f32 {
                frames.push((s, i));
            }
        }
        frames
    };
    // Gaps between frames are about a tenth of the frame's height; anything much shorter is inside a frame.
    let mut frames = runs(short / 40);
    // Some cameras leave hardly any gap. When that gives a run of several frames in one, every sliver counts,
    // as long as what it splits into is even.
    if frames.iter().any(|f| f.1 - f.0 > short * 3 / 2) {
        let fine = runs(1);
        let most = fine.iter().map(|f| f.1 - f.0).max().unwrap_or(0) as f32;
        if fine.len() > frames.len() && fine.iter().all(|f| (f.1 - f.0) as f32 > most * 0.94) {
            frames = fine;
        }
    }
    for k in 0..frames.len() {
        let from = if k == 0 { 0 } else { frames[k - 1].1 };
        let to = frames.get(k + 1).map_or(long, |n| n.0);
        frames[k] = reach(&share, frames[k], (from, to));
    }
    // Each frame's extent across the strip. The film lies straight, so one that differs from the others' was
    // misread (a black sky looks like rebate) and takes theirs.
    let across = |&(a, b): &(usize, usize)| {
        let held = if horizontal { held_along(&m, w, (a, b)) } else { held_down(&m, w, (a, b)) };
        let share: Vec<f32> = held.iter().map(|n| *n as f32 / (b - a) as f32).collect();
        picture_run(&share, short / 50).unwrap_or((0, short))
    };
    let mut cross: Vec<(usize, usize)> = frames.iter().map(across).collect();
    if cross.len() > 2 {
        let mid = |mut v: Vec<usize>| { v.sort_unstable(); v[v.len() / 2] };
        let (s, e) = (mid(cross.iter().map(|c| c.0).collect()), mid(cross.iter().map(|c| c.1).collect()));
        for c in &mut cross {
            if c.0.abs_diff(s) > short / 30 || c.1.abs_diff(e) > short / 30 {
                *c = (s, e);
            }
        }
    }
    let tall = cross.iter().map(|c| c.1 - c.0).max().unwrap_or(short);
    let even = even_out(&frames, tall, long);
    even.iter().map(|&(a, b)| {
        // A frame that was made whole or divided takes the extent of the one it came from.
        let k = frames.iter().position(|f| f.0 < b && a < f.1).unwrap_or(0);
        let across = cross[k];
        // A few pixels in from each edge (the same number on both axes), so no sliver of gap or rebate survives.
        let inset = 0.008 * short as f32;
        let (l0, l1) = ((a as f32 + inset) / long as f32, (long as f32 - b as f32 + inset) / long as f32);
        let (s0, s1) = ((across.0 as f32 + inset) / short as f32, (short as f32 - across.1 as f32 + inset) / short as f32);
        if horizontal { [l0, s0, l1, s1] } else { [s0, l0, s1, l1] }
    }).collect()
}

/// Frame lengths over heights of the common formats on a strip: half frame, 6x6, 6x4.5 lying, 6x7, 35 mm and 6x9,
/// XPan.
const FORMATS: [f32; 6] = [0.75, 1.0, 1.33, 1.22, 1.5, 2.7];

/// The frames of one strip are all as long as the camera's gate, and evenly spaced by its film advance. A frame
/// that came out short (its edge is black in the scene, so it reads as bare film) is made whole from its
/// neighbours, and one that came out long (two frames with no clear film between them) is divided. Left as they
/// are when the frames don't agree on a length.
fn even_out(frames: &[(usize, usize)], tall: usize, long: usize) -> Vec<(usize, usize)> {
    let len = |f: &(usize, usize)| (f.1 - f.0) as f32;
    let alike = |x: f32, y: f32| (x / y - 1.0).abs() < 0.05;
    let agree = |x: f32| frames.iter().filter(|f| alike(len(f), x)).count();
    let format = |x: f32| FORMATS.iter().any(|f| alike(x / tall.max(1) as f32, *f));
    // The length most frames share; between lengths with as many, a known format's, then the longer.
    let Some(one) = frames.iter().map(len).filter(|x| agree(*x) > 1 || format(*x)).max_by(|x, y| (agree(*x), format(*x)).cmp(&(agree(*y), format(*y))).then(x.total_cmp(y))) else { return frames.to_vec() };
    let good: Vec<&(usize, usize)> = frames.iter().filter(|f| alike(len(f), one)).collect();
    let one = good.iter().map(|f| len(f)).sum::<f32>() / good.len() as f32;
    // From frame to frame: measured between good neighbours, else a frame and the narrowest gap seen.
    let mut steps: Vec<f32> = good.windows(2).map(|p| (p[1].0 - p[0].0) as f32).filter(|d| *d < one * 1.4).collect();
    steps.sort_by(f32::total_cmp);
    let gap = frames.windows(2).map(|p| p[1].0.saturating_sub(p[0].1) as f32).fold(f32::MAX, f32::min);
    let step = steps.get(steps.len() / 2).copied().unwrap_or(one + if gap < one * 0.2 { gap } else { one * 0.05 });
    let mut out: Vec<(usize, usize)> = vec![];
    for (k, f) in frames.iter().enumerate() {
        let l = len(f);
        if alike(l, one) {
            out.push(*f);
        } else if l > one * 1.5 {
            let n = ((l + step - one) / step).round().max(1.0) as usize;
            // Spread over what was found, so a slightly wrong step doesn't add up.
            let each = (l - one) / (n - 1).max(1) as f32;
            out.extend((0..n).map(|i| f.0 as f32 + each * i as f32).map(|a| (a as usize, (a + one) as usize)));
        } else if l < one {
            // Where the neighbour before or after puts it; it has to cover what was found and touch no other frame.
            let before = out.last().map(|p: &(usize, usize)| p.0 as f32 + step);
            let after = frames.get(k + 1).filter(|n| alike(len(n), one)).map(|n| n.0 as f32 - step);
            let lowest = (f.1 as f32 - one).max(out.last().map_or(0.0, |p| p.1 as f32));
            let highest = (f.0 as f32).min(frames.get(k + 1).map_or(long as f32, |n| n.0 as f32) - one);
            let near = one * 0.04;
            match before.into_iter().chain(after).find(|a| *a > lowest - near && *a < highest + near) {
                Some(a) if lowest <= highest + near => {
                    let a = a.max(0.0);
                    out.push((a as usize, ((a + one) as usize).min(long)));
                }
                _ => out.push(*f),
            }
        } else {
            out.push(*f);
        }
    }
    out
}

/// Dust and specks: small blobs much darker than their surroundings on the scan (dust blocks light, so it is dark
/// on a negative scan and on a sensor). Only looks inside `crop`. Returns spots ready to heal, biggest contrast first.
pub fn find_dust(frame: &Rgb32FImage, crop: [f32; 4], max: usize) -> Vec<Spot> {
    let (w, h) = (frame.width() as usize, frame.height() as usize);
    let l: Vec<f32> = frame.par_chunks(3).map(|c| luma([c[0], c[1], c[2]]).max(0.0).sqrt()).collect();
    let bg = develop::blur(&l, w, h, 4.0);
    // Typical local variation, so busy texture isn't mistaken for dust.
    let dev: Vec<f32> = l.par_iter().zip(&bg).map(|(a, b)| (a - b).abs()).collect();
    let noise = develop::blur(&dev, w, h, 8.0);
    let (x0, y0) = ((crop[0] * w as f32) as usize, (crop[1] * h as f32) as usize);
    let (x1, y1) = (w - (crop[2] * w as f32) as usize, h - (crop[3] * h as f32) as usize);
    let dark = |i: usize| bg[i] - l[i] > (4.0 * noise[i]).max(0.04);
    let mut seen = vec![false; w * h];
    let mut found = vec![];
    for y in y0.max(1)..y1.min(h - 1) {
        for x in x0.max(1)..x1.min(w - 1) {
            let i = y * w + x;
            if seen[i] || !dark(i) {
                continue;
            }
            // Flood the blob.
            let (mut stack, mut px) = (vec![i], vec![]);
            seen[i] = true;
            while let Some(j) = stack.pop() {
                px.push(j);
                if px.len() > 400 {
                    break;
                }
                let (jx, jy) = (j % w, j / w);
                for (nx, ny) in [(jx.wrapping_sub(1), jy), (jx + 1, jy), (jx, jy.wrapping_sub(1)), (jx, jy + 1)] {
                    if nx < w && ny < h && !seen[ny * w + nx] && dark(ny * w + nx) {
                        seen[ny * w + nx] = true;
                        stack.push(ny * w + nx);
                    }
                }
            }
            let n = px.len();
            if !(2..=400).contains(&n) {
                continue;
            }
            let (sx, sy) = px.iter().fold((0.0, 0.0), |a, j| (a.0 + (j % w) as f32, a.1 + (j / w) as f32));
            let (cx, cy) = (sx / n as f32, sy / n as f32);
            // Round-ish only: long thin lines are usually edges in the picture, not dust.
            let spread = px.iter().map(|j| ((j % w) as f32 - cx).powi(2) + ((j / w) as f32 - cy).powi(2)).fold(0.0f32, f32::max).sqrt();
            if spread > 2.5 * (n as f32 / std::f32::consts::PI).sqrt() + 1.5 {
                continue;
            }
            let contrast: f32 = px.iter().map(|j| bg[*j] - l[*j]).sum::<f32>() / n as f32;
            found.push((contrast, cx, cy, spread));
        }
    }
    found.sort_by(|a, b| b.0.total_cmp(&a.0));
    let long = w.max(h) as f32;
    found.into_iter().take(max).map(|(_, x, y, spread)| {
        let r = spread * 1.4 + 2.5;
        let (sx, sy) = develop::find_source(frame, x, y, r);
        Spot { x: x / w as f32, y: y / h as f32, r: r / long, sx: sx / w as f32, sy: sy / h as f32, ..Default::default() }
    }).collect()
}

// ---------- infrared dust and scratch removal ----------

/// The infrared channel of a scan: film dyes let infrared through, dust, hair and scratches don't, so it shows
/// the defects alone. Values 0..1, `w`×`h`, in the scan's own orientation.
pub struct Ir {
    pub w: u32,
    pub h: u32,
    pub data: Vec<f32>,
}

/// The infrared channel of an RGBI TIFF (VueScan, SilverFast: four samples per pixel, 8 or 16 bits), if the scan
/// has one. Cached per file (and its modification time), so moving the slider doesn't decode the scan again.
pub fn ir_channel(path: &Path) -> Option<Arc<Ir>> {
    let real = crate::load::copy_of(path).unwrap_or_else(|| path.to_path_buf());
    let ext = real.extension()?.to_str()?.to_ascii_lowercase();
    if ext != "tif" && ext != "tiff" {
        return None;
    }
    let mtime = std::fs::metadata(&real).and_then(|m| m.modified()).ok();
    type Cache = Mutex<Option<(PathBuf, Option<std::time::SystemTime>, Option<Arc<Ir>>)>>;
    static CACHE: OnceLock<Cache> = OnceLock::new();
    let cache = CACHE.get_or_init(Default::default);
    if let Some((p, t, ir)) = &*cache.lock().ok()?
        && *p == real
        && *t == mtime
    {
        return ir.clone();
    }
    let ir = read_ir(&real).map(Arc::new);
    if let Ok(mut c) = cache.lock() {
        *c = Some((real, mtime, ir.clone()));
    }
    ir
}

fn read_ir(path: &Path) -> Option<Ir> {
    // Grey + IR (VueScan's 32-bit grey raw) has it second, RGBI fourth; planar files are interleaved for us.
    let info = crate::scanfile::info(path)?;
    if info.extra == 0 {
        return None;
    }
    // 16-bit, and only the infrared turned into f32: the whole scan as f32 next to it took three times the memory.
    let (w, h, samples, px) = crate::scanfile::read_u16(path, 0)?;
    let at = info.colours as usize;
    if at >= samples {
        return None;
    }
    let data: Vec<f32> = px.chunks_exact(samples).map(|c| c[at] as f32 / 65535.0).collect();
    drop(px);
    if data.len() != (w * h) as usize {
        return None;
    }
    // A real alpha channel (a PNG-style cut-out saved as TIFF) is mostly fully opaque: not infrared.
    let opaque = data.iter().step_by(97).filter(|&&v| v >= 0.999).count() as f32 / (data.len() / 97).max(1) as f32;
    if opaque > 0.9 {
        return None;
    }
    Some(Ir { w, h, data })
}

/// How deep the infrared dips at each pixel, 0 (clear film) to 1 (nothing gets through), against the clear film
/// around it. The cyan dye leaks a little into infrared on some scanners, so the part of the infrared that follows
/// the red channel is taken out first. That fit is made in density (logs), as openICE does, so thick and thin
/// parts of the negative are treated alike.
pub fn ir_dips(ir: &Ir, red: Option<&[f32]>) -> Vec<f32> {
    let (w, h) = (ir.w as usize, ir.h as usize);
    let mut v = ir.data.clone();
    if let Some(red) = red.filter(|r| r.len() == v.len()) {
        // Least-squares slope of log infrared on log red, removed around the mean.
        let lr: Vec<f32> = red.iter().map(|&x| x.max(1e-4).ln()).collect();
        let li: Vec<f32> = v.iter().map(|&x| x.max(1e-4).ln()).collect();
        let n = v.len() as f64;
        let (mr, mi) = (lr.iter().map(|&x| x as f64).sum::<f64>() / n, li.iter().map(|&x| x as f64).sum::<f64>() / n);
        let (mut sxy, mut sxx) = (0f64, 0f64);
        for (r, i) in lr.iter().zip(&li).step_by(7) {
            sxy += (*r as f64 - mr) * (*i as f64 - mi);
            sxx += (*r as f64 - mr).powi(2);
        }
        let k = if sxx > 0.0 { (sxy / sxx).clamp(0.0, 1.0) as f32 } else { 0.0 };
        if k > 0.0 {
            for ((x, r), i) in v.iter_mut().zip(&lr).zip(&li) {
                *x = (i - k * (r - mr as f32)).exp();
            }
        }
    }
    // Clear film around a defect: a wide blur of the infrared, with the defect itself mostly left out by
    // taking the brighter of the local level and a level a little wider.
    let near = develop::blur(&v, w, h, 6.0);
    let far = develop::blur(&v, w, h, 18.0);
    v.iter().zip(near.iter().zip(&far)).map(|(&x, (&a, &b))| (1.0 - x / a.max(b).max(1e-4)).clamp(0.0, 1.0)).collect()
}

/// How faint a dip still counts as a defect at `strength` 0..100.
fn dip_threshold(strength: f32) -> f32 {
    0.35 + (0.05 - 0.35) * (strength / 100.0).clamp(0.0, 1.0)
}

/// Dips this deep or deeper are dust or hair that blocks the light: painted over. Shallower ones are faint
/// dust that only dims the film: divided out, which keeps the grain and detail under it.
const HEAVY_DIP: f32 = 0.5;

/// Grow a mask by two pixels: the soft edge of a speck is darker in the picture before it shows in infrared.
fn grow(raw: &[f32], w: usize, h: usize) -> Vec<f32> {
    let mut grown = raw.to_vec();
    grown.par_chunks_mut(w).enumerate().for_each(|(y, row)| {
        for x in 0..w {
            let mut m = raw[y * w + x];
            if m >= 1.0 {
                continue;
            }
            for dy in -2i32..=2 {
                for dx in -2i32..=2 {
                    let (xx, yy) = (x as i32 + dx, y as i32 + dy);
                    if xx >= 0 && yy >= 0 && (xx as usize) < w && (yy as usize) < h && dx * dx + dy * dy <= 5 {
                        m = m.max(raw[yy as usize * w + xx as usize] * (1.0 - 0.15 * (dx * dx + dy * dy) as f32 / 5.0));
                    }
                }
            }
            row[x] = m;
        }
    });
    grown
}

/// Infrared dust and scratch removal (Digital ICE style). Faint dust is divided out by how much infrared it
/// blocks; dust, hair and scratches that block most of it are painted over from the clean film around them.
pub fn ir_clean(img: &Rgb32FImage, ir: &Ir, strength: f32) -> Rgb32FImage {
    let (w, h) = (img.width() as usize, img.height() as usize);
    // A resized source: sample the infrared at this size.
    let resized;
    let ir = if (ir.w as usize, ir.h as usize) == (w, h) {
        ir
    } else {
        resized = Ir { w: w as u32, h: h as u32, data: (0..w * h).map(|i| {
            let (x, y) = ((i % w) as f32 * ir.w as f32 / w as f32, (i / w) as f32 * ir.h as f32 / h as f32);
            ir.data[(y as usize).min(ir.h as usize - 1) * ir.w as usize + (x as usize).min(ir.w as usize - 1)]
        }).collect() };
        &resized
    };
    let red: Vec<f32> = img.chunks(3).map(|c| c[0]).collect();
    let dips = ir_dips(ir, Some(&red));
    let t = dip_threshold(strength);
    // Heavy defects (and their soft edges) are filled.
    let heavy = grow(&dips.iter().map(|&d| develop::smooth(HEAVY_DIP * 0.8, HEAVY_DIP, d)).collect::<Vec<_>>(), w, h);
    // Faint ones are divided out: the film there let through (1 - dip) of the light.
    let mut out = img.clone();
    out.par_chunks_mut(3).zip(dips.par_iter().zip(&heavy)).for_each(|(px, (&d, &hv))| {
        let on = develop::smooth(t * 0.5, t, d) * (1.0 - hv);
        if on > 0.0 {
            let gain = 1.0 + (1.0 / (1.0 - d.min(HEAVY_DIP)) - 1.0) * on;
            px.iter_mut().for_each(|v| *v *= gain);
        }
    });
    fill(&out, &heavy)
}

/// Replace `img` where `mask` is 1 (blending where it's in between) with colour from the unmasked surroundings.
///
/// Fills from the edge of each defect inward, one ring at a time, from the nearest clean pixels only, so a
/// window or line a few pixels away doesn't bleed in. Averages are taken in log space: on a negative, a plain
/// average leans towards the brighter (thinner) film and the repair would print darker than its surroundings.
pub fn fill(img: &Rgb32FImage, mask: &[f32]) -> Rgb32FImage {
    let (w, h) = (img.width() as usize, img.height() as usize);
    if mask.iter().all(|&m| m <= 0.0) {
        return img.clone();
    }
    let mut val: Vec<[f32; 3]> = img.chunks(3).map(|p| [p[0], p[1], p[2]].map(|v| v.max(1e-5).ln())).collect();
    let mut known: Vec<bool> = mask.iter().map(|&m| m < 0.5).collect();
    let mut todo: Vec<usize> = (0..w * h).filter(|&i| !known[i]).collect();
    const NB: [(i32, i32, f32); 8] = [(-1, 0, 1.0), (1, 0, 1.0), (0, -1, 1.0), (0, 1, 1.0), (-1, -1, 0.7), (1, -1, 0.7), (-1, 1, 0.7), (1, 1, 0.7)];
    let mut need = 2.0f32; // known neighbour weight a pixel needs to be filled this round
    while !todo.is_empty() {
        let ring: Vec<(usize, [f32; 3])> = todo.iter().filter_map(|&i| {
            let (x, y) = ((i % w) as i32, (i / w) as i32);
            let (mut acc, mut ws) = ([0f32; 3], 0f32);
            for (dx, dy, wt) in NB {
                let (xx, yy) = (x + dx, y + dy);
                if xx >= 0 && yy >= 0 && (xx as usize) < w && (yy as usize) < h {
                    let j = yy as usize * w + xx as usize;
                    if known[j] {
                        for c in 0..3 {
                            acc[c] += val[j][c] * wt;
                        }
                        ws += wt;
                    }
                }
            }
            (ws >= need).then(|| (i, acc.map(|a| a / ws)))
        }).collect();
        if ring.is_empty() {
            if need <= 0.7 {
                break; // nothing clean anywhere near (all masked): leave as is
            }
            need = 0.7; // corners and thin tips: one neighbour will do
            continue;
        }
        need = 2.0;
        for &(i, v) in &ring {
            val[i] = v;
            known[i] = true;
        }
        todo.retain(|&i| !known[i]);
    }
    // A light smoothing of the filled pixels hides the ring-by-ring pattern.
    let filled: Vec<bool> = mask.iter().map(|&m| m >= 0.5).collect();
    let mut smooth = val.clone();
    for _ in 0..2 {
        for i in (0..w * h).filter(|&i| filled[i]) {
            let (x, y) = ((i % w) as i32, (i / w) as i32);
            let (mut acc, mut ws) = (val[i].map(|v| v * 2.0), 2.0f32);
            for (dx, dy, wt) in NB {
                let (xx, yy) = (x + dx, y + dy);
                if xx >= 0 && yy >= 0 && (xx as usize) < w && (yy as usize) < h {
                    let j = yy as usize * w + xx as usize;
                    for c in 0..3 {
                        acc[c] += val[j][c] * wt;
                    }
                    ws += wt;
                }
            }
            smooth[i] = acc.map(|a| a / ws);
        }
        val.clone_from(&smooth);
    }
    let mut out = img.clone();
    let p = img.as_raw();
    for (i, &m) in mask.iter().enumerate() {
        if m <= 0.0 {
            continue;
        }
        // Pixels at the defect's soft edge (mask below ½) take their fill from the nearest filled colour.
        let f = if filled[i] { val[i] } else {
            let (x, y) = ((i % w) as i32, (i / w) as i32);
            let mut best = val[i];
            for (dx, dy, _) in NB {
                let (xx, yy) = (x + dx, y + dy);
                if xx >= 0 && yy >= 0 && (xx as usize) < w && (yy as usize) < h && filled[yy as usize * w + xx as usize] {
                    best = val[yy as usize * w + xx as usize];
                    break;
                }
            }
            best
        };
        let o = &mut out.as_mut()[i * 3..i * 3 + 3];
        for c in 0..3 {
            o[c] = p[i * 3 + c] * (1.0 - m) + f[c].exp() * m;
        }
    }
    out
}

/// The source for rendering `path` with `p`: infrared cleaning applied when asked for and the scan has infrared.
pub fn prepare_ir(img: Rgb32FImage, path: &Path, p: &Params) -> Rgb32FImage {
    if p.ir_clean <= 0.0 || crate::negative::ir_blocked(&p.neg).is_some() {
        return img;
    }
    match ir_channel(path) {
        Some(ir) => ir_clean(&img, &ir, p.ir_clean),
        None => img,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // `content_mask`, `clear_grey` and `split_at` as they were, a pixel at a time on one core and down each column
    // in turn: what the tests hold the new ones to.
    fn content_mask_plain(img: &Rgb32FImage, neg: bool, base: [f32; 3]) -> Vec<bool> {
        let bl = luma(base);
        // The holder is near black and grey. The densest parts of a negative (its highlights) are dark too, but keep
        // the film's colour cast, so only very dark grey counts as holder.
        let dark: Vec<bool> = img.chunks(3).map(|c| {
            let l = luma([c[0], c[1], c[2]]);
            let (lo, hi) = (c[0].min(c[1]).min(c[2]), c[0].max(c[1]).max(c[2]));
            l < 0.02 * bl || (l < 0.15 * bl && hi < lo.max(1e-5) * 1.6)
        }).collect();
        // And it is outside the film. A dense, greyish part of the picture with rebate round it is not the holder,
        // and counting it as one cut frames short or in two.
        let holder = reached_from_edge(&dark, img.width() as usize, img.height() as usize);
        img.chunks(3).zip(holder).map(|(c, holder)| {
            // Bare film (rebate, gaps between frames) is close to the base colour; only negatives have one.
            // The light falls off to the sides of a camera scan: a bit darker is still bare if its colour is the same.
            let r = [c[0] / base[0], c[1] / base[1], c[2] / base[2]];
            let m = (r[0] + r[1] + r[2]) / 3.0;
            let bare = neg && (r.iter().all(|r| (r - 1.0).abs() < 0.08) || (m > 0.85 && m < 1.0 && r.iter().all(|r| (r / m - 1.0).abs() < 0.04)) || bare_light(c, base));
            !holder && !bare
        }).collect()
    }

    fn clear_grey_plain(img: &Rgb32FImage, light: f32) -> Option<[f32; 3]> {
        let mut l: Vec<f32> = img.chunks(3).map(|c| luma([c[0], c[1], c[2]])).filter(|l| *l < light).collect();
        l.sort_unstable_by(f32::total_cmp);
        let many = l.len() / 12;
        // Down from the top until this many pixels lie within an eighth of each other.
        let at = (many..l.len()).rev().find(|i| l[i - many] > l[*i] * 0.88)?;
        Some([l[at - many / 2]; 3])
    }

    fn split_at_plain(frame: &Rgb32FImage, neg: bool, base: [f32; 3]) -> Vec<[f32; 4]> {
        let (w, h) = (frame.width() as usize, frame.height() as usize);
        let m = content_mask_plain(frame, neg, base);
        let horizontal = w >= h;
        let (long, short) = if horizontal { (w, h) } else { (h, w) };
        let at = |i: usize, j: usize| if horizontal { m[j * w + i] } else { m[i * w + j] };
        let share: Vec<f32> = (0..long).map(|i| (0..short).filter(|j| at(i, *j)).count() as f32 / short as f32).collect();
        let runs = |gap: usize| {
            let filled = fill_gaps(share.iter().map(|s| *s > 0.2).collect(), gap);
            let mut frames: Vec<(usize, usize)> = vec![];
            let mut i = 0;
            while i < long {
                if !filled[i] {
                    i += 1;
                    continue;
                }
                let s = i;
                while i < long && filled[i] {
                    i += 1;
                }
                // Anything much narrower than a frame is a light leak or the strip's edge, not a frame.
                if (i - s) as f32 > 0.4 * short as f32 {
                    frames.push((s, i));
                }
            }
            frames
        };
        // Gaps between frames are about a tenth of the frame's height; anything much shorter is inside a frame.
        let mut frames = runs(short / 40);
        // Some cameras leave hardly any gap. When that gives a run of several frames in one, every sliver counts,
        // as long as what it splits into is even.
        if frames.iter().any(|f| f.1 - f.0 > short * 3 / 2) {
            let fine = runs(1);
            let most = fine.iter().map(|f| f.1 - f.0).max().unwrap_or(0) as f32;
            if fine.len() > frames.len() && fine.iter().all(|f| (f.1 - f.0) as f32 > most * 0.94) {
                frames = fine;
            }
        }
        for k in 0..frames.len() {
            let from = if k == 0 { 0 } else { frames[k - 1].1 };
            let to = frames.get(k + 1).map_or(long, |n| n.0);
            frames[k] = reach(&share, frames[k], (from, to));
        }
        // Each frame's extent across the strip. The film lies straight, so one that differs from the others' was
        // misread (a black sky looks like rebate) and takes theirs.
        let across = |&(a, b): &(usize, usize)| {
            let share: Vec<f32> = (0..short).map(|j| (a..b).filter(|i| at(*i, j)).count() as f32 / (b - a) as f32).collect();
            picture_run(&share, short / 50).unwrap_or((0, short))
        };
        let mut cross: Vec<(usize, usize)> = frames.iter().map(across).collect();
        if cross.len() > 2 {
            let mid = |mut v: Vec<usize>| { v.sort_unstable(); v[v.len() / 2] };
            let (s, e) = (mid(cross.iter().map(|c| c.0).collect()), mid(cross.iter().map(|c| c.1).collect()));
            for c in &mut cross {
                if c.0.abs_diff(s) > short / 30 || c.1.abs_diff(e) > short / 30 {
                    *c = (s, e);
                }
            }
        }
        let tall = cross.iter().map(|c| c.1 - c.0).max().unwrap_or(short);
        let even = even_out(&frames, tall, long);
        even.iter().map(|&(a, b)| {
            // A frame that was made whole or divided takes the extent of the one it came from.
            let k = frames.iter().position(|f| f.0 < b && a < f.1).unwrap_or(0);
            let across = cross[k];
            // A few pixels in from each edge (the same number on both axes), so no sliver of gap or rebate survives.
            let inset = 0.008 * short as f32;
            let (l0, l1) = ((a as f32 + inset) / long as f32, (long as f32 - b as f32 + inset) / long as f32);
            let (s0, s1) = ((across.0 as f32 + inset) / short as f32, (short as f32 - across.1 as f32 + inset) / short as f32);
            if horizontal { [l0, s0, l1, s1] } else { [s0, l0, s1, l1] }
        }).collect()
    }

    fn split_strip_plain(frame: &Rgb32FImage, neg: bool) -> Vec<[f32; 4]> {
        let base = film_base(frame);
        let found = split_at_plain(frame, neg, base);
        if neg && found.len() < 2 && !crate::negative::orange_mask(base) {
            if let Some(b) = clear_grey_plain(frame, luma(base) * 0.85) {
                let again = split_at_plain(frame, neg, b);
                if again.len() >= 2 {
                    return again;
                }
            }
        }
        found
    }

    fn auto_crop_plain(frame: &Rgb32FImage, neg: bool) -> Option<[f32; 4]> {
        let (w, h) = (frame.width() as usize, frame.height() as usize);
        let m = content_mask_plain(frame, neg, film_base(frame));
        let gap = w.min(h) / 50;
        let rows = picture_run(&(0..h).map(|y| m[y * w..(y + 1) * w].iter().filter(|v| **v).count() as f32 / w as f32).collect::<Vec<_>>(), gap)?;
        let cols = picture_run(&(0..w).map(|x| (rows.0..rows.1).filter(|y| m[y * w + x]).count() as f32 / (rows.1 - rows.0) as f32).collect::<Vec<_>>(), gap)?;
        let side = |cut: usize, of: usize| if cut == 0 { 0.0 } else { cut as f32 / of as f32 + 0.006 };
        let c = [side(cols.0, w), side(rows.0, h), side(w - cols.1, w), side(h - rows.1, h)];
        (c != [0.0; 4] && c[0] + c[2] < 0.9 && c[1] + c[3] < 0.9).then_some(c)
    }

    #[test]
    fn scans_are_read_as_they_were_a_pixel_at_a_time() {
        let mut seed = 0x2545_F491_4F6C_DD1Du64;
        let mut r = move || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed >> 40) as f32 / (1u64 << 24) as f32
        };
        let turned = |i: &Rgb32FImage| image::imageops::rotate90(i);
        // Strips lying and standing, black and white ones (grey, so the second look with the next tone down
        // runs), noise, and sizes down to one pixel.
        let grey = |i: &Rgb32FImage| Rgb32FImage::from_fn(i.width(), i.height(), |x, y| image::Rgb([luma(i.get_pixel(x, y).0); 3]));
        let mut scans = vec![strip(3), strip(5), strip_with_holes(4), turned(&strip(4)), turned(&strip_with_holes(3)), grey(&strip(3)), grey(&strip_with_holes(4)), turned(&grey(&strip_with_holes(3)))];
        for (w, h) in [(1u32, 1u32), (7, 3), (3, 7), (64, 41), (90, 200)] {
            scans.push(Rgb32FImage::from_fn(w, h, |x, y| {
                let v = r();
                if (x / 9 + y / 7) % 3 == 0 { image::Rgb([0.0, 0.0, 0.0]) } else { image::Rgb([v, v * (0.6 + 0.4 * r()), v * r()]) }
            }));
        }
        let bits = |c: [f32; 4]| c.map(f32::to_bits);
        let (mut crops, mut frames, mut greys) = (0, 0, 0);
        for (n, img) in scans.iter().enumerate() {
            let (w, h) = (img.width() as usize, img.height() as usize);
            for neg in [true, false] {
                for base in [film_base(img), [0.8, 0.5, 0.3], [1.0; 3], [0.4; 3]] {
                    let m = content_mask(img, neg, base);
                    assert!(m == content_mask_plain(img, neg, base), "scan {n}, negative {neg}, base {base:?}");
                    for (a, b) in [(0, h), (h / 3, h), (h / 2, h / 2 + 1), (0, 1)] {
                        assert_eq!(held_down(&m, w, (a, b)), (0..w).map(|x| (a..b).filter(|y| m[y * w + x]).count()).collect::<Vec<_>>());
                    }
                    for (a, b) in [(0, w), (w / 3, w), (w / 2, w / 2 + 1), (0, 1)] {
                        assert_eq!(held_along(&m, w, (a, b)), (0..h).map(|y| (a..b).filter(|x| m[y * w + x]).count()).collect::<Vec<_>>());
                    }
                    assert_eq!(split_at(img, neg, base).into_iter().map(bits).collect::<Vec<_>>(), split_at_plain(img, neg, base).into_iter().map(bits).collect::<Vec<_>>(), "scan {n}");
                }
                let (new, old) = (split_strip(img, neg), split_strip_plain(img, neg));
                assert_eq!(new.iter().copied().map(bits).collect::<Vec<_>>(), old.into_iter().map(bits).collect::<Vec<_>>(), "scan {n}, negative {neg}");
                frames += new.len();
                let (new, old) = (auto_crop(img, neg), auto_crop_plain(img, neg));
                assert_eq!(new.map(bits), old.map(bits), "scan {n}, negative {neg}");
                crops += new.is_some() as usize;
            }
            for light in [0.05f32, 0.3, 0.6, 2.0] {
                let (new, old) = (clear_grey(img, light), clear_grey_plain(img, light));
                assert_eq!(new.map(|c| c.map(f32::to_bits)), old.map(|c| c.map(f32::to_bits)), "scan {n}, light {light}");
                greys += new.is_some() as usize;
            }
        }
        assert!(crops > 4 && frames > 30 && greys > 10, "{crops} crops, {frames} frames, {greys} greys");
    }

    /// Grey picture on an orange "film base" strip inside a black holder, frames split by base gaps.
    fn strip(frames: usize) -> Rgb32FImage {
        let (fw, gap, border) = (100u32, 12u32, 20u32);
        let w = border * 2 + frames as u32 * fw + (frames as u32 - 1) * gap;
        let h = 110;
        Rgb32FImage::from_fn(w, h, |x, y| {
            let base = image::Rgb([0.8, 0.5, 0.3]);
            if x < border || x >= w - border || !(10..100).contains(&y) {
                return image::Rgb([0.01, 0.01, 0.01]); // holder
            }
            let i = x - border;
            if i % (fw + gap) >= fw || !(20..90).contains(&y) {
                return base; // gap or rebate
            }
            let v = 0.2 + 0.2 * ((x + y) % 7) as f32 / 7.0;
            image::Rgb([v, v * 0.8, v * 0.6])
        })
    }

    #[test]
    fn auto_crop_trims_holder_and_rebate() {
        let img = strip(1);
        let c = auto_crop(&img, true).unwrap();
        let (w, h) = (img.width() as f32, img.height() as f32);
        assert!((c[0] * w - 20.0).abs() < 3.0 && (c[1] * h - 20.0).abs() < 3.0, "{c:?}");
        assert!((w - c[2] * w - 120.0).abs() < 3.0 && (h - c[3] * h - 90.0).abs() < 3.0, "{c:?}");
    }

    #[test]
    fn strip_splits_into_its_frames() {
        let img = strip(4);
        let f = split_strip(&img, true);
        assert_eq!(f.len(), 4);
        let w = img.width() as f32;
        assert!((f[1][0] * w - (20.0 + 112.0)).abs() < 3.0, "{:?}", f[1]);
    }

    /// A camera scan of a strip in a carrier: sprocket holes let bare light through, and the frames' highlights
    /// are dense (dark, but still tinted by the orange mask).
    fn strip_with_holes(frames: usize) -> Rgb32FImage {
        let (fw, gap, border, reb) = (120u32, 10u32, 16u32, 24u32);
        let w = border * 2 + frames as u32 * fw + (frames as u32 - 1) * gap;
        let h = border * 2 + 80 + reb * 2;
        let base = [0.85, 0.45, 0.22];
        Rgb32FImage::from_fn(w, h, |x, y| {
            if x < border || x >= w - border || y < border || y >= h - border {
                return image::Rgb([0.005, 0.005, 0.005]);
            }
            let (fy, ry) = (y - border, y - border);
            if (6..14).contains(&ry) || (reb * 2 + 80 - 14..reb * 2 + 80 - 6).contains(&ry) {
                if (x - border) % 18 < 9 {
                    return image::Rgb([0.95, 0.95, 0.95]); // a sprocket hole
                }
            }
            let i = x - border;
            if i % (fw + gap) >= fw || !(reb..reb + 80).contains(&fy) {
                return image::Rgb(base);
            }
            // Dense sky (bright in the picture) over a thinner ground.
            let t = if fy < reb + 40 { 0.07 } else { 0.4 + 0.2 * ((x + y) % 5) as f32 / 5.0 };
            image::Rgb(base.map(|b| b * t))
        })
    }

    #[test]
    fn strip_with_sprocket_holes_and_dense_highlights() {
        let img = strip_with_holes(5);
        let b = film_base(&img);
        assert!((b[0] - 0.85).abs() < 0.03 && (b[2] - 0.22).abs() < 0.03, "{b:?}");
        let f = split_strip(&img, true);
        assert_eq!(f.len(), 5, "{f:?}");
        let h = img.height() as f32;
        // Top of each frame: the border, the rebate with its holes, then the picture.
        assert!((f[2][1] * h - (16.0 + 24.0)).abs() < 3.0, "{:?}", f[2]);
    }

    /// A strip whose frames are awkward: a grey, dense stretch right across one (it looks like the holder), one
    /// with a black edge (it looks like bare film), and two with no clear film between them.
    fn awkward_strip(touching: bool) -> (Rgb32FImage, Vec<u32>) {
        let (fw, fh, gap, reb) = (180u32, 120u32, 10u32, 26u32);
        let starts: Vec<u32> = (0..5).map(|k| 14 + k * (fw + gap)).collect();
        let base = [0.76, 0.40, 0.21];
        let s = starts.clone();
        let img = Rgb32FImage::from_fn(14 * 2 + 5 * fw + 4 * gap, fh + 2 * reb, |x, y| {
            if (6..16).contains(&(y % (fh + reb + 4))) && x % 30 < 12 {
                return image::Rgb([0.98; 3]); // a sprocket hole
            }
            let Some(k) = s.iter().position(|a| (*a..*a + fw).contains(&x)).filter(|_| (reb..reb + fh).contains(&y)) else {
                // Between the last two: fogged, so not clear film.
                let fogged = touching && x > s[3] && x < s[4] + fw && (reb..reb + fh).contains(&y);
                return image::Rgb(if fogged { base.map(|b| b * 0.5) } else { base });
            };
            let (u, v) = (x - s[k], y - reb);
            match k {
                1 if (60..110).contains(&u) => image::Rgb([0.012, 0.011, 0.010]),
                2 if u > 150 => image::Rgb(base),
                _ => image::Rgb(base.map(|b| b * (0.1 + 0.5 * ((u / 9 + v / 7) % 5) as f32 / 5.0))),
            }
        });
        (img, starts)
    }

    #[test]
    fn frames_with_dense_or_black_parts_are_found_whole() {
        for touching in [false, true] {
            let (img, starts) = awkward_strip(touching);
            let f = split_strip(&img, true);
            let w = img.width() as f32;
            let got: Vec<(f32, f32)> = f.iter().map(|c| (c[0] * w, w - c[2] * w)).collect();
            assert_eq!(f.len(), 5, "touching {touching}: {got:?}");
            for (g, s) in got.iter().zip(&starts) {
                assert!((g.0 - *s as f32).abs() < 6.0 && (g.1 - (*s + 180) as f32).abs() < 6.0, "touching {touching}: {got:?} for {starts:?}");
            }
        }
    }

    /// Black and white film: its base is grey, and only light through the sprocket holes is brighter.
    #[test]
    fn a_black_and_white_strip_splits_too() {
        let (mut img, starts) = awkward_strip(false);
        img.pixels_mut().for_each(|p| if p.0[2] < 0.9 { p.0 = [p.0[1] * 1.5; 3] });
        let f = split_strip(&img, true);
        assert_eq!(f.len(), 5, "{f:?}");
        assert!((f[3][0] * img.width() as f32 - starts[3] as f32).abs() < 6.0);
    }

    #[test]
    fn hardly_any_gap_still_splits() {
        let base = [0.76, 0.40, 0.21];
        let img = Rgb32FImage::from_fn(20 + 4 * 183, 160, |x, y| {
            let u = x.wrapping_sub(10);
            image::Rgb(if u < 4 * 183 && u % 183 < 180 && (20..140).contains(&y) { base.map(|b| b * (0.1 + 0.5 * ((u / 9 + y / 7) % 5) as f32 / 5.0)) } else { base })
        });
        assert_eq!(split_strip(&img, true).len(), 4);
    }

    #[test]
    fn a_picture_with_nothing_round_it_is_not_cropped() {
        // Tight crop of a negative: dense at the top, nearly bare at the bottom.
        let base = [0.76, 0.40, 0.21];
        let img = Rgb32FImage::from_fn(240, 160, |x, y| image::Rgb(base.map(|b| b * (0.05 + 0.8 * y as f32 / 160.0 * (0.8 + 0.2 * ((x / 8) % 2) as f32)))));
        assert_eq!(auto_crop(&img, true), None);
    }

    #[test]
    fn negatives_are_told_from_warm_photos() {
        assert!(is_colour_negative(&strip_with_holes(5)));
        assert!(is_colour_negative(&awkward_strip(true).0));
        // A white cup on a wooden table: orange once the white is left out, but the white is shaded.
        let cup = Rgb32FImage::from_fn(300, 200, |x, y| {
            let d = ((x as f32 - 150.0).powi(2) + (y as f32 - 100.0).powi(2)).sqrt() / 60.0;
            image::Rgb(if d < 1.0 { [1.0 - 0.45 * d, 0.97 - 0.43 * d, 0.92 - 0.42 * d] } else { [0.6, 0.3, 0.12].map(|v| v * (0.4 + 0.6 * ((x / 11 + y / 3) % 4) as f32 / 3.0)) })
        });
        assert!(crate::negative::orange_mask(film_base(&cup)), "this is what fooled it before");
        assert!(!is_colour_negative(&cup));
        // Skin and warm light: an orange highlight, but nowhere near a film's mask.
        let warm = Rgb32FImage::from_fn(300, 200, |x, _| image::Rgb([0.95, 0.68, 0.52].map(|v| v * x as f32 / 300.0)));
        assert!(!is_colour_negative(&warm));
    }

    /// `FT_SCANS="a.tif b.jpg" cargo test --release try_scans -- --ignored --nocapture`: what is made of real files.
    #[test]
    #[ignore]
    fn try_scans() {
        for f in std::env::var("FT_SCANS").unwrap_or_default().split_whitespace() {
            let img = crate::load::load_quick(Path::new(f), 1800).unwrap();
            let t = std::time::Instant::now();
            let neg = is_colour_negative(&img) || f.contains("bw");
            println!("{f} {:?}\n  negative {neg}, base {:.2?}\n  crop {:.3?}\n  strip {:.3?}  ({:.0} ms)", img.dimensions(), film_base(&img), auto_crop(&img, neg), split_strip(&img, neg), t.elapsed().as_secs_f64() * 1e3);
        }
    }

    #[test]
    fn infrared_finds_and_fills_dust() {
        // A smooth gradient picture with two dark specks; the infrared is clear film with the same specks.
        let (w, h) = (160u32, 120u32);
        let speck = |x: u32, y: u32| [(40u32, 40u32), (110, 80)].iter().any(|&(cx, cy)| (x as i32 - cx as i32).pow(2) + (y as i32 - cy as i32).pow(2) <= 9);
        let img = Rgb32FImage::from_fn(w, h, |x, y| {
            let v = 0.3 + 0.3 * x as f32 / w as f32;
            if speck(x, y) { image::Rgb([0.02, 0.02, 0.02]) } else { image::Rgb([v, v * 0.9, v * 0.8]) }
        });
        let ir = Ir { w, h, data: (0..w * h).map(|i| if speck(i % w, i / w) { 0.1 } else { 0.85 + 0.02 * ((i % 13) as f32 / 13.0) }).collect() };
        // The specks dip deep enough to be painted over (what `ir_clean` does with them); clear film doesn't dip.
        let dips = ir_dips(&ir, None);
        assert!(dips[(40 * w + 40) as usize] > HEAVY_DIP && dips[(80 * w + 110) as usize] > HEAVY_DIP);
        let n = dips.iter().filter(|&&d| d > dip_threshold(50.0)).count();
        assert!(n < 250 && dips[(20 * w + 80) as usize] < 0.05, "only the specks: {n}");
        let out = ir_clean(&img, &ir, 50.0);
        let want = 0.3 + 0.3 * 40.0 / w as f32;
        assert!((out.get_pixel(40, 40).0[0] - want).abs() < 0.03, "{:?}", out.get_pixel(40, 40));
        assert_eq!(out.get_pixel(10, 10), img.get_pixel(10, 10), "clean film untouched");
        // Off: nothing changes.
        assert_eq!(prepare_ir(img.clone(), Path::new("/nope.tif"), &Params::default()), img);
    }

    #[test]
    fn faint_dust_is_divided_out_keeping_the_grain() {
        // Grainy film with a faint smudge that lets 75% of the light through, in the picture and in infrared alike.
        let (w, h) = (120u32, 90u32);
        let grain = |x: u32, y: u32| 0.02 * (((x * 7919 + y * 104729) % 17) as f32 / 17.0 - 0.5);
        let smudge = |x: u32, y: u32| (x as i32 - 60).pow(2) + (y as i32 - 45).pow(2) <= 36;
        let clean = |x: u32, y: u32| 0.3 + 0.4 * x as f32 / w as f32 + grain(x, y);
        let img = Rgb32FImage::from_fn(w, h, |x, y| { let v = clean(x, y) * if smudge(x, y) { 0.75 } else { 1.0 }; image::Rgb([v, v, v]) });
        let ir = Ir { w, h, data: (0..w * h).map(|i| if smudge(i % w, i / w) { 0.6 } else { 0.8 }).collect() };
        let out = ir_clean(&img, &ir, 50.0);
        for (x, y) in [(60, 45), (58, 44), (62, 47)] {
            let got = out.get_pixel(x, y).0[0];
            assert!((got - clean(x, y)).abs() < 0.01, "({x},{y}): {got} vs {}", clean(x, y));
        }
        // Black-and-white film blocks infrared: cleaning stays off.
        let p = Params { ir_clean: 50.0, neg: crate::negative::NegParams { enabled: true, stock: "hp5".into(), ..Default::default() }, ..Default::default() };
        assert!(crate::negative::ir_blocked(&p.neg).is_some());
        let xp2 = crate::negative::NegParams { enabled: true, stock: "xp2".into(), ..Default::default() };
        assert!(crate::negative::ir_blocked(&xp2).is_none(), "XP2 is dye-based");
    }

    #[test]
    fn rgbi_tiff_gives_its_infrared() {
        let dir = std::env::temp_dir().join(format!("ferro-ir-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("scan.tif");
        let (w, h) = (16u32, 8u32);
        let px: Vec<u16> = (0..w * h).flat_map(|i| [30000u16, 20000, 10000, if i == 5 { 5000 } else { 60000 }]).collect();
        {
            let f = std::fs::File::create(&path).unwrap();
            let mut enc = tiff::encoder::TiffEncoder::new(f).unwrap();
            enc.write_image::<tiff::encoder::colortype::RGBA16>(w, h, &px).unwrap();
        }
        let ir = ir_channel(&path).unwrap();
        assert_eq!((ir.w, ir.h), (w, h));
        assert!((ir.data[5] - 5000.0 / 65535.0).abs() < 1e-4 && ir.data[6] > 0.9);
        // A plain RGB scan has none.
        image::RgbImage::new(4, 4).save(dir.join("plain.tif")).unwrap();
        assert!(ir_channel(&dir.join("plain.tif")).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn dust_specks_are_found_but_not_texture() {
        let mut img = Rgb32FImage::from_fn(300, 200, |x, _| {
            let v = 0.4 + 0.1 * (x as f32 / 30.0).sin();
            image::Rgb([v, v, v])
        });
        for (cx, cy) in [(50, 50), (200, 120), (120, 160)] {
            for y in cy - 2..=cy + 2 {
                for x in cx - 2..=cx + 2 {
                    img.put_pixel(x, y, image::Rgb([0.05, 0.05, 0.05]));
                }
            }
        }
        let d = find_dust(&img, [0.0; 4], 50);
        assert_eq!(d.len(), 3, "{d:?}");
        assert!(d.iter().any(|s| (s.x * 300.0 - 50.0).abs() < 1.5 && (s.y * 200.0 - 50.0).abs() < 1.5));
    }
}

