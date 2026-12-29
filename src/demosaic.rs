//! RAW development with our own demosaicing and colour, in place of rawler's PPG (Bayer) and bilinear (X-Trans).
//!
//! - Bayer: RCD (Ratio Corrected Demosaicing, Luis Sanz Rodríguez), as in RawTherapee and darktable. Sharper
//!   than PPG with fewer zippers and colour moiré.
//! - Fuji X-Trans: green from direction-weighted neighbours, then red and blue as colour differences spread
//!   with weights that follow the green detail (edge-aware), and a final green refinement. Much finer than the
//!   bilinear rawler uses.
//! - Colour: the camera matrix is applied without clipping negative channels, so colours outside sRGB survive
//!   for wide-gamut exports (see `colour`).
//! - Highlights: clipped photosites are rebuilt before demosaicing from the colours around them ("inpaint
//!   opposed", darktable's default method), and values above white are kept, so lowering Exposure or Highlights
//!   brings back detail. The blend that turns clipped highlights white happens at the display end (`develop`).
//!
//! Anything else (4-colour sensors, monochrome, linear DNGs, Fuji SuperCCD) goes back to rawler.

use image::Rgb32FImage;
use rawler::rawimage::{RawImage, RawPhotometricInterpretation};
use rayon::prelude::*;

mod rcd_rows;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Sensor {
    Bayer,
    XTrans,
}

/// Develop a RAW to linear sRGB-primaries RGB (extended: negatives allowed), or None if we don't handle it.
pub fn develop(raw: &RawImage) -> Option<Rgb32FImage> {
    if raw.cpp != 1 || raw.fuji_rotation_width.is_some() {
        return None;
    }
    let RawPhotometricInterpretation::Cfa(config) = &raw.photometric else { return None };
    if !config.cfa.is_rgb() || config.cfa.unique_colors() != 3 {
        return None;
    }
    let sensor = match config.sensor {
        rawler::imgop::sensor::SensorType::Bayer if config.cfa.width == 2 && config.cfa.height == 2 => Sensor::Bayer,
        rawler::imgop::sensor::SensorType::Xtrans => Sensor::XTrans,
        _ => return None,
    };
    let (w, h) = (raw.width, raw.height);
    if w == 0 || h == 0 {
        return None;
    }
    let (mut data, bright) = scaled(raw);
    let cfa = &config.cfa;
    // The pattern repeats every cfa.width × cfa.height pixels: build the tile's rows once, full width, and copy
    // them down the picture.
    let (tw, th) = (cfa.width.max(1), cfa.height.max(1));
    let tile: Vec<u8> = (0..th * w).map(|k| cfa.color_at(k / w, k % w % tw) as u8).collect();
    let mut pattern = vec![0u8; w * h];
    pattern.par_chunks_mut(w).enumerate().for_each(|(y, row)| row.copy_from_slice(&tile[(y % th) * w..][..w]));
    let wb = if raw.wb_coeffs[0].is_nan() || raw.wb_coeffs[1] <= 0.0 { [1.0; 3] } else { [0, 1, 2].map(|c| raw.wb_coeffs[c] / raw.wb_coeffs[1]) };
    highlights(&mut data, &pattern, w, h, wb, bright.as_deref());
    // Active area (the sensor's usable part), then the camera's default crop inside it: converted straight into
    // the cropped picture, so the full frame is never copied once more.
    let crop = raw.crop_area.or(raw.active_area).unwrap_or(rawler::imgop::Rect::new(rawler::imgop::Point::new(0, 0), rawler::imgop::Dim2::new(w, h)));
    let (cx, cy) = (crop.p.x.min(w.saturating_sub(1)), crop.p.y.min(h.saturating_sub(1)));
    let (cw, ch) = (crop.d.w.min(w - cx).max(1), crop.d.h.min(h - cy).max(1));
    let (m, wb4) = srgb_matrix(raw)?;
    // Bayer: demosaiced and converted a few rows at a time, straight into the cropped picture.
    let fused = if sensor == Sensor::Bayer { rcd_rows::rgb(&data, &pattern, w, h, (cx, cy, cw, ch), m, wb4) } else { None };
    let rgb = match fused {
        Some(rgb) => rgb,
        None => {
            let planes = match sensor {
                Sensor::Bayer => rcd(&data, &pattern, w, h),
                Sensor::XTrans => xtrans(&data, &pattern, w, h),
            };
            to_srgb(&planes, w, (cx, cy, cw, ch), m, wb4)
        }
    };
    Rgb32FImage::from_raw(cw as u32, ch as u32, rgb)
}

/// The sensor's values between black (0) and white (1): what rawler's `apply_scaling` leaves in a copy of the
/// RAW, value for value, made in one pass from the RAW as it was read (no copy of it, no pass to turn it into
/// floats first). With it, for each row, whether any of its values reaches `CLIP` (None if that wasn't looked
/// at).
///
/// rawler scales whole pairs of rows and whole pairs of columns (four black and white levels, one for each
/// place in a 2×2 tile), so an odd last row or column stays as it was read: kept as it is.
fn scaled(raw: &RawImage) -> (Vec<f32>, Option<Vec<bool>>) {
    use rawler::rawimage::RawImageData;
    let w = raw.width;
    let (black, white) = (raw.blacklevel.as_bayer_array(), raw.whitelevel.as_bayer_array());
    let n = match &raw.data {
        RawImageData::Integer(d) => d.len(),
        RawImageData::Float(d) => d.len(),
    };
    let mut out = vec![0f32; n];
    let mut bright = vec![false; n.div_ceil(w)];
    out.par_chunks_mut(2 * w).zip(bright.par_chunks_mut(2)).enumerate().for_each(|(pair, (out, bright))| {
        let at = pair * 2 * w;
        let whole = out.len() == 2 * w;
        for (r, (line, bright)) in out.chunks_mut(w).zip(bright).enumerate() {
            let (black, white) = ([black[2 * r], black[2 * r + 1]], [white[2 * r], white[2 * r + 1]]);
            match &raw.data {
                RawImageData::Integer(d) => scale_line(line, &d[at + r * w..][..line.len()], black, white, whole),
                RawImageData::Float(d) => scale_line(line, &d[at + r * w..][..line.len()], black, white, whole),
            }
            *bright = line.iter().fold(false, |any, &v| any | (v >= CLIP));
        }
    });
    let rows = (n == w * raw.height).then_some(bright);
    (out, rows)
}

/// One row of `scaled`: `black` and `white` for its even and odd columns; a row that isn't `whole` (and the
/// last column of an odd width) is only turned into floats.
fn scale_line<T: Copy>(line: &mut [f32], src: &[T], black: [f32; 2], white: [f32; 2], whole: bool)
where
    f32: From<T>,
{
    // The same operations as rawler's `correct_blacklevel_cfa`.
    let max = [white[0] - black[0], white[1] - black[1]];
    let clip = |v: f32| if v.is_sign_negative() { 0.0 } else { v };
    let (pairs, rest) = line.as_chunks_mut::<2>();
    let (from, from_rest) = src.as_chunks::<2>();
    if whole {
        for (o, s) in pairs.iter_mut().zip(from) {
            *o = [clip(f32::from(s[0]) - black[0]) / max[0], clip(f32::from(s[1]) - black[1]) / max[1]];
        }
    } else {
        for (o, s) in pairs.iter_mut().zip(from) {
            *o = [f32::from(s[0]), f32::from(s[1])];
        }
    }
    for (o, s) in rest.iter_mut().zip(from_rest) {
        *o = f32::from(*s);
    }
}

/// The camera RGB → linear sRGB matrix (the camera's D65 matrix, as rawler uses it) and the as-shot white
/// balance, or None for a camera without a usable matrix.
fn srgb_matrix(raw: &RawImage) -> Option<([[f32; 3]; 3], [f32; 4])> {
    use rawler::imgop::matrix::{multiply, normalize, pseudo_inverse, transform_1d};
    use rawler::imgop::xyz::{Illuminant, SRGB_TO_XYZ_D65};
    let (illu, m) = raw.color_matrix_find_first([Illuminant::D65, Illuminant::A, Illuminant::B, Illuminant::C, Illuminant::D50, Illuminant::D55, Illuminant::D75, Illuminant::Daylight, Illuminant::Flash])?;
    if m.len() != 9 {
        return None;
    }
    let mut xyz2cam: [[f32; 3]; 3] = transform_1d::<3, 3>(&m)?;
    if illu != Illuminant::D65 {
        xyz2cam = rawler::imgop::chromatic_adaption::adapt_bradford(&illu, &Illuminant::D65, &xyz2cam);
    }
    let rgb2cam = normalize(multiply(&xyz2cam, &SRGB_TO_XYZ_D65));
    let cam2rgb = pseudo_inverse(rgb2cam);
    let wb = if raw.wb_coeffs[0].is_nan() { [1.0; 4] } else { raw.wb_coeffs };
    Some((cam2rgb, wb))
}

/// The CIE XYZ colour of the light the camera's as-shot white balance makes neutral, through its colour matrix.
/// With matrices for both daylight (D65) and tungsten (A), as most cameras have, they are blended by the light's
/// own temperature, found again until it settles, as the DNG specification does.
pub fn shot_xyz(raw: &RawImage) -> Option<[f32; 3]> {
    use rawler::imgop::matrix::{pseudo_inverse, transform_1d};
    use rawler::imgop::xyz::Illuminant;
    let w = raw.wb_coeffs;
    if !w[..3].iter().all(|v| v.is_finite() && *v > 0.0) {
        return None;
    }
    let matrix = |i: Illuminant| raw.color_matrix.get(&i).filter(|m| m.len() == 9).and_then(|m| transform_1d::<3, 3>(m));
    let (day, warm) = (matrix(Illuminant::D65), matrix(Illuminant::A));
    let first = match day {
        Some(m) => m,
        None => {
            let (_, m) = raw.color_matrix_find_first([Illuminant::D55, Illuminant::D50, Illuminant::Daylight, Illuminant::D75, Illuminant::Flash, Illuminant::C, Illuminant::B, Illuminant::A])?;
            transform_1d::<3, 3>(m.get(..9)?)?
        }
    };
    let n = [1.0 / w[0], 1.0 / w[1], 1.0 / w[2]];
    let through = |xyz2cam: [[f32; 3]; 3]| {
        let c = pseudo_inverse(xyz2cam);
        [0, 1, 2].map(|i| c[i][0] * n[0] + c[i][1] * n[1] + c[i][2] * n[2])
    };
    let mut xyz = through(first);
    if let (Some(d), Some(a)) = (day, warm) {
        for _ in 0..4 {
            let Some((k, _)) = crate::develop::temp_tint_of_xyz(xyz) else { break };
            // By inverse temperature, from A (2856 K) to D65 (6504 K).
            let t = ((1.0 / k - 1.0 / 2856.0) / (1.0 / 6504.0 - 1.0 / 2856.0)).clamp(0.0, 1.0);
            let m = std::array::from_fn(|r| std::array::from_fn(|c| a[r][c] + (d[r][c] - a[r][c]) * t));
            xyz = through(m);
        }
    }
    xyz.iter().all(|v| v.is_finite() && *v > 0.0).then_some(xyz)
}

/// White balance (the camera's as-shot), then camera RGB → linear sRGB, as rawler does, but keeping negative
/// channels (colours sRGB can't show).
fn to_srgb(planes: &[Vec<f32>; 3], w: usize, (cx, cy, cw, ch): (usize, usize, usize, usize), m: [[f32; 3]; 3], wb: [f32; 4]) -> Vec<f32> {
    let mut out = vec![0f32; cw * ch * 3];
    out.par_chunks_mut(cw * 3).enumerate().for_each(|(y, row)| {
        let i0 = (cy + y) * w + cx;
        let (pr, pg, pb) = (&planes[0][i0..i0 + cw], &planes[1][i0..i0 + cw], &planes[2][i0..i0 + cw]);
        for (x, px) in row.as_chunks_mut::<3>().0.iter_mut().enumerate() {
            let c = [pr[x] * wb[0], pg[x] * wb[1], pb[x] * wb[2]];
            let s0 = m[0][0] * c[0] + m[0][1] * c[1] + m[0][2] * c[2];
            let s1 = m[1][0] * c[0] + m[1][1] * c[1] + m[1][2] * c[2];
            let s2 = m[2][0] * c[0] + m[2][1] * c[1] + m[2][2] * c[2];
            // Values past white are kept (highlight headroom): `develop` blends them to white at the display end.
            *px = if s0 + s1 + s2 < 0.0 { [0.0; 3] } else { [s0, s1, s2] };
        }
    });
    out
}

/// A photosite at or above this (after black and white level scaling) has clipped.
const CLIP: f32 = 0.987;

/// Rebuild clipped photosites in place ("inpaint opposed", darktable's default highlight reconstruction).
///
/// A clipped photosite only says "at least this bright". Its likely value comes from the other two colours
/// around it (white balanced, averaged as cube roots so one bright neighbour doesn't dominate), times a colour
/// correction per channel measured on the unclipped photosites at the edge of the clipped areas. darktable adds
/// that correction; here it is a ratio, so it scales with brightness across a sky that brightens into the clip. This runs on
/// the raw data, before demosaicing and before any colour profile, as darktable does: there's no "white" yet at
/// this stage, so nothing is pushed towards white here. Returns how many photosites were rebuilt.
///
/// It can guess wrong where a clipped area touches something of a different colour (a lamp against a red wall):
/// the edge colour is averaged over the whole photo.
#[cfg(test)]
pub fn reconstruct_highlights(data: &mut [f32], pattern: &[u8], w: usize, h: usize, wb: [f32; 3]) -> usize {
    highlights(data, pattern, w, h, wb, None)
}

/// `reconstruct_highlights`, with what is already known about the rows: `bright[y]` false says row `y` holds no
/// clipped photosite, so it isn't looked at again.
///
/// Most photos have no clipped photosites, or a few in one place, so this works on the bands of rows near one
/// (within the 3 rows the edge of a clipped area reaches) and leaves the rest of the photo alone.
fn highlights(data: &mut [f32], pattern: &[u8], w: usize, h: usize, wb: [f32; 3], bright: Option<&[bool]>) -> usize {
    if w < 3 || h < 3 || data.len() != w * h || pattern.len() != w * h {
        return 0;
    }
    // The edge of the clipped areas: unclipped photosites within 3 of a clipped one.
    const R: usize = 3;
    let bright: Vec<bool> = data.par_chunks(w).enumerate().map(|(y, row)| bright.is_none_or(|b| b[y]) && row.iter().fold(false, |any, &v| any | (v >= CLIP))).collect();
    if !bright.contains(&true) {
        return 0;
    }
    // Runs of rows within R of a row with a clipped photosite: everything below happens inside them.
    let mut bands: Vec<(usize, usize)> = Vec::new();
    for y in (0..h).filter(|&y| bright[y.saturating_sub(R)..(y + R + 1).min(h)].contains(&true)) {
        match bands.last_mut() {
            Some(b) if b.1 == y => b.1 = y + 1,
            _ => bands.push((y, y + 1)),
        }
    }
    let data_now: &[f32] = data;
    let wb = wb.map(|v| if v.is_finite() && v > 0.0 { v } else { 1.0 });
    let val = |d: &[f32], i: usize| d[i] * wb[pattern[i] as usize];
    // The other two colours around photosite i, white balanced: the cube of the mean of the cube roots.
    let opposed = |d: &[f32], i: usize| -> f32 {
        let (x, y) = ((i % w) as isize, (i / w) as isize);
        let me = pattern[i] as usize;
        let (mut acc, mut n) = ([0f32; 3], [0u32; 3]);
        for dy in -1isize..=1 {
            for dx in -1isize..=1 {
                let (xx, yy) = ((x + dx).clamp(0, w as isize - 1) as usize, (y + dy).clamp(0, h as isize - 1) as usize);
                let j = yy * w + xx;
                let k = pattern[j] as usize;
                if k != me && k < 3 {
                    acc[k] += val(d, j).max(0.0).cbrt();
                    n[k] += 1;
                }
            }
        }
        let (mut sum, mut m) = (0f32, 0f32);
        for k in 0..3 {
            if k != me && n[k] > 0 {
                sum += acc[k] / n[k] as f32;
                m += 1.0;
            }
        }
        if m > 0.0 { (sum / m).powi(3) } else { val(d, i) }
    };
    // Each band's clipped photosites and the places within R of one (separable dilation). A band reaches R rows
    // past its clipped rows (or to the edge of the photo), so both are what they would be for the whole photo.
    let masks: Vec<(Vec<bool>, Vec<bool>)> = bands.iter().map(|&(y0, y1)| {
        let clipped: Vec<bool> = data_now[y0 * w..y1 * w].par_iter().map(|&v| v >= CLIP).collect();
        let near = dilate(&clipped, w, y1 - y0, R);
        (clipped, near)
    }).collect();
    // Colour correction per channel: how each colour compares with its opposed colours along that edge. Summed
    // row by row in order, whatever the number of threads.
    let (mut sum, mut cnt) = ([0f64; 3], [0u64; 3]);
    for (&(y0, y1), (clipped, near)) in bands.iter().zip(&masks) {
        let rows: Vec<([f64; 3], [u64; 3])> = (y0..y1).into_par_iter().map(|y| {
            let (mut s, mut n) = ([0f64; 3], [0u64; 3]);
            for i in y * w..(y + 1) * w {
                let b = i - y0 * w;
                if near[b] && !clipped[b] && data_now[i] > 0.2 {
                    let k = pattern[i] as usize;
                    let o = opposed(data_now, i);
                    if k < 3 && o > 0.02 {
                        s[k] += (val(data_now, i) / o).ln() as f64;
                        n[k] += 1;
                    }
                }
            }
            (s, n)
        }).collect();
        for (s, n) in rows {
            for k in 0..3 {
                sum[k] += s[k];
                cnt[k] += n[k];
            }
        }
    }
    // Geometric mean of the ratios, kept to a sane range (one odd edge can't paint a highlight bright green).
    let chroma = [0, 1, 2].map(|k| if cnt[k] > 0 { ((sum[k] / cnt[k] as f64).exp() as f32).clamp(0.25, 4.0) } else { 1.0 });
    // Where every photosite around is clipped too (the sun, a lamp) there is no colour to rebuild from: the
    // channel with the most white-balance gain would end up highest and tint it. Those stay neutral, at the
    // highest white-balanced clip level.
    let white = wb[0].max(wb[1]).max(wb[2]);
    let mut fixed: Vec<(usize, f32)> = Vec::new();
    for (&(y0, y1), (clipped, _)) in bands.iter().zip(&masks) {
        // The photosites around a clipped one are in its band (rows past the edge of the photo count as the
        // edge row, as do columns).
        let all_clipped = |i: usize| {
            let (x, y) = ((i % w) as isize, (i / w) as isize);
            (-1isize..=1).all(|dy| (-1isize..=1).all(|dx| {
                let (xx, yy) = ((x + dx).clamp(0, w as isize - 1) as usize, (y + dy).clamp(0, h as isize - 1) as usize);
                clipped[(yy - y0) * w + xx]
            }))
        };
        fixed.par_extend((y0 * w..y1 * w).into_par_iter().filter(|&i| clipped[i - y0 * w]).map(|i| {
            let k = (pattern[i] as usize).min(2);
            let v = if all_clipped(i) { white.max(val(data_now, i)) } else { val(data_now, i).max(opposed(data_now, i) * chroma[k]) };
            (i, v / wb[k])
        }));
    }
    for &(i, v) in &fixed {
        data[i] = v;
    }
    fixed.len()
}

/// `reconstruct_highlights` over the whole photo at once, as it was before it worked in bands: what the tests
/// compare the bands with.
#[cfg(test)]
fn reconstruct_highlights_plain(data: &mut [f32], pattern: &[u8], w: usize, h: usize, wb: [f32; 3]) -> usize {
    if w < 3 || h < 3 || data.len() != w * h || pattern.len() != w * h {
        return 0;
    }
    let clipped: Vec<bool> = data.par_iter().map(|&v| v >= CLIP).collect();
    if !clipped.par_iter().any(|&c| c) {
        return 0;
    }
    let wb = wb.map(|v| if v.is_finite() && v > 0.0 { v } else { 1.0 });
    let val = |d: &[f32], i: usize| d[i] * wb[pattern[i] as usize];
    // The other two colours around photosite i, white balanced: the cube of the mean of the cube roots.
    let opposed = |d: &[f32], i: usize| -> f32 {
        let (x, y) = ((i % w) as isize, (i / w) as isize);
        let me = pattern[i] as usize;
        let (mut acc, mut n) = ([0f32; 3], [0u32; 3]);
        for dy in -1isize..=1 {
            for dx in -1isize..=1 {
                let (xx, yy) = ((x + dx).clamp(0, w as isize - 1) as usize, (y + dy).clamp(0, h as isize - 1) as usize);
                let j = yy * w + xx;
                let k = pattern[j] as usize;
                if k != me && k < 3 {
                    acc[k] += val(d, j).max(0.0).cbrt();
                    n[k] += 1;
                }
            }
        }
        let (mut sum, mut m) = (0f32, 0f32);
        for k in 0..3 {
            if k != me && n[k] > 0 {
                sum += acc[k] / n[k] as f32;
                m += 1.0;
            }
        }
        if m > 0.0 { (sum / m).powi(3) } else { val(d, i) }
    };
    // The edge of the clipped areas: unclipped photosites within 3 of a clipped one (separable dilation).
    const R: usize = 3;
    let near = dilate(&clipped, w, h, R);
    // Colour correction per channel: how each colour compares with its opposed colours along that edge.
    let (sum, cnt) = (0..w * h).into_par_iter().filter(|&i| near[i] && !clipped[i] && data[i] > 0.2).fold(|| ([0f64; 3], [0u64; 3]), |(mut s, mut n), i| {
        let k = pattern[i] as usize;
        let o = opposed(data, i);
        if k < 3 && o > 0.02 {
            s[k] += (val(data, i) / o).ln() as f64;
            n[k] += 1;
        }
        (s, n)
    }).reduce(|| ([0f64; 3], [0u64; 3]), |a, b| ([0, 1, 2].map(|k| a.0[k] + b.0[k]), [0, 1, 2].map(|k| a.1[k] + b.1[k])));
    // Geometric mean of the ratios, kept to a sane range (one odd edge can't paint a highlight bright green).
    let chroma = [0, 1, 2].map(|k| if cnt[k] > 0 { ((sum[k] / cnt[k] as f64).exp() as f32).clamp(0.25, 4.0) } else { 1.0 });
    // Where every photosite around is clipped too (the sun, a lamp) there is no colour to rebuild from: the
    // channel with the most white-balance gain would end up highest and tint it. Those stay neutral, at the
    // highest white-balanced clip level.
    let white = wb[0].max(wb[1]).max(wb[2]);
    let all_clipped = |i: usize| {
        let (x, y) = ((i % w) as isize, (i / w) as isize);
        (-1isize..=1).all(|dy| (-1isize..=1).all(|dx| {
            let (xx, yy) = ((x + dx).clamp(0, w as isize - 1) as usize, (y + dy).clamp(0, h as isize - 1) as usize);
            clipped[yy * w + xx]
        }))
    };
    let fixed: Vec<(usize, f32)> = (0..w * h).into_par_iter().filter(|&i| clipped[i]).map(|i| {
        let k = (pattern[i] as usize).min(2);
        let v = if all_clipped(i) { white.max(val(data, i)) } else { val(data, i).max(opposed(data, i) * chroma[k]) };
        (i, v / wb[k])
    }).collect();
    for &(i, v) in &fixed {
        data[i] = v;
    }
    fixed.len()
}

/// Each place within `r` (a square) of a `true` one in `on`: separable, a sliding count along rows then an OR
/// down columns.
fn dilate(on: &[bool], w: usize, h: usize, r: usize) -> Vec<bool> {
    let mut rows = vec![false; w * h];
    rows.par_chunks_mut(w).enumerate().for_each(|(y, row)| {
        // How many clipped photosites lie within r either side, kept as the window slides along the row.
        let src = &on[y * w..][..w];
        let mut n = src[..r.min(w)].iter().filter(|&&c| c).count();
        for x in 0..w {
            if x + r < w && src[x + r] {
                n += 1;
            }
            if x > r && src[x - r - 1] {
                n -= 1;
            }
            row[x] = n > 0;
        }
    });
    let mut near = vec![false; w * h];
    near.par_chunks_mut(w).enumerate().for_each(|(y, row)| {
        for yy in y.saturating_sub(r)..(y + r + 1).min(h) {
            row.iter_mut().zip(&rows[yy * w..][..w]).for_each(|(o, r)| *o |= *r);
        }
    });
    near
}

/// Every pixel's colour from its own and its neighbours' samples, simply (fills the borders the real
/// algorithms leave out, and starts them off).
fn bilinear(cfa: &[f32], pattern: &[u8], w: usize, h: usize, radius: usize) -> [Vec<f32>; 3] {
    bilinear_edges(cfa, pattern, w, h, radius, None)
}

/// `bilinear`, or with `edge` set only within that many pixels of the border (inside, only the pixel's own
/// sample is filled in: the caller computes the rest).
fn bilinear_edges(cfa: &[f32], pattern: &[u8], w: usize, h: usize, radius: usize, edge: Option<usize>) -> [Vec<f32>; 3] {
    let mut out = [vec![0f32; w * h], vec![0f32; w * h], vec![0f32; w * h]];
    let [rp, gp, bp] = &mut out;
    rp.par_chunks_mut(w).zip(gp.par_chunks_mut(w)).zip(bp.par_chunks_mut(w)).enumerate().for_each(|(y, ((rr, gg), bb))| {
        let rows = [rr, gg, bb];
        for x in 0..w {
            let i = y * w + x;
            if let Some(e) = edge
                && y >= e && x >= e && y + e < h && x + e < w
            {
                rows[pattern[i] as usize][x] = cfa[i];
                continue;
            }
            let mut sum = [0f32; 3];
            let mut cnt = [0f32; 3];
            let r = radius as isize;
            for dy in -r..=r {
                for dx in -r..=r {
                    let (yy, xx) = (y as isize + dy, x as isize + dx);
                    if yy < 0 || xx < 0 || yy >= h as isize || xx >= w as isize {
                        continue;
                    }
                    let j = yy as usize * w + xx as usize;
                    let c = pattern[j] as usize;
                    let wt = if dx == 0 && dy == 0 { 4.0 } else { 1.0 / (dx * dx + dy * dy) as f32 };
                    sum[c] += cfa[j] * wt;
                    cnt[c] += wt;
                }
            }
            for c in 0..3 {
                rows[c][x] = if c == pattern[i] as usize { cfa[i] } else if cnt[c] > 0.0 { sum[c] / cnt[c] } else { 0.0 };
            }
        }
    });
    out
}

/// RCD demosaicing for a 2×2 Bayer pattern.
pub fn rcd(cfa: &[f32], pattern: &[u8], w: usize, h: usize) -> [Vec<f32>; 3] {
    rcd_rows::planes(cfa, pattern, w, h).unwrap_or_else(|| rcd_plain(cfa, pattern, w, h))
}

/// RCD in whole-plane passes: what `rcd_rows` does a few rows at a time (and is tested against, bit for bit),
/// and what still runs for anything it leaves (a tiny picture, a pattern that isn't a plain Bayer tile).
fn rcd_plain(cfa: &[f32], pattern: &[u8], w: usize, h: usize) -> [Vec<f32>; 3] {
    if w < 16 || h < 16 {
        return bilinear(cfa, pattern, w, h, 1);
    }
    // RCD fills everything 4 px in from the border; the border itself gets the simple fill.
    let mut rgb = bilinear_edges(cfa, pattern, w, h, 1, Some(4));
    const EPS: f32 = 1e-5;
    const EPSSQ: f32 = 1e-10;
    let (w1, w2, w3, w4) = (w as isize, 2 * w as isize, 3 * w as isize, 4 * w as isize);
    let at = |i: usize, d: isize| cfa[(i as isize + d) as usize];
    let sq = |x: f32| x * x;
    let intp = |a: f32, b: f32, c: f32| a * (b - c) + c;
    let green = |i: usize| pattern[i] == 1;

    // Step 1: vertical / horizontal direction from high-pass colour differences. The high-pass values are only
    // read from the row above to the row below, so each band of rows works them out for itself (one row more each
    // side) instead of keeping two full-size planes: the same values, far less memory traffic.
    const BAND: usize = 64;
    let hpf_row = |y: usize, v: &mut [f32], hh: &mut [f32]| {
        v.fill(0.0);
        hh.fill(0.0);
        if y < 3 || y >= h - 3 {
            return;
        }
        for x in 3..w - 3 {
            let i = y * w + x;
            let c = cfa[i];
            v[x] = sq((at(i, -w3) - at(i, -w1) - at(i, w1) + at(i, w3)) - 3.0 * (at(i, -w2) + at(i, w2)) + 6.0 * c);
            hh[x] = sq((at(i, -3) - at(i, -1) - at(i, 1) + at(i, 3)) - 3.0 * (at(i, -2) + at(i, 2)) + 6.0 * c);
        }
    };
    let mut vh = vec![0.5f32; w * h];
    vh.par_chunks_mut(w * BAND).enumerate().for_each_init(|| (vec![0f32; (BAND + 2) * w], vec![0f32; (BAND + 2) * w]), |(hv, hh), (band, out)| {
        let (y0, rows) = (band * BAND, out.len() / w);
        // Local row k holds image row y0 + k - 1.
        for k in 0..rows + 2 {
            let y = (y0 + k).wrapping_sub(1);
            if y < h {
                hpf_row(y, &mut hv[k * w..(k + 1) * w], &mut hh[k * w..(k + 1) * w]);
            }
        }
        for (r, row) in out.chunks_mut(w).enumerate() {
            let y = y0 + r;
            if y < 4 || y >= h - 4 {
                continue;
            }
            let k = r + 1;
            for x in 4..w - 4 {
                let j = k * w + x;
                let v = (hv[j - w] + hv[j] + hv[j + w]).max(EPSSQ);
                let hz = (hh[j - 1] + hh[j] + hh[j + 1]).max(EPSSQ);
                row[x] = v / (v + hz);
            }
        }
    });

    // Step 2: low-pass filter at red and blue sites (worked out per band too: read two rows up and down).
    let lpf_row = |y: usize, row: &mut [f32]| {
        row.fill(0.0);
        if y < 2 || y >= h - 2 {
            return;
        }
        for x in 2..w - 2 {
            let i = y * w + x;
            if green(i) {
                continue;
            }
            row[x] = cfa[i] + 0.5 * (cfa[i - w] + cfa[i + w] + cfa[i - 1] + cfa[i + 1]) + 0.25 * (cfa[i - w - 1] + cfa[i - w + 1] + cfa[i + w - 1] + cfa[i + w + 1]);
        }
    };

    // Step 3: green at red and blue sites (written in place: it reads only the mosaic and the maps above).
    rgb[1].par_chunks_mut(w * BAND).enumerate().for_each_init(|| vec![0f32; (BAND + 4) * w], |lp, (band, out)| {
        let (y0, rows) = (band * BAND, out.len() / w);
        // Local row k holds image row y0 + k - 2.
        for k in 0..rows + 4 {
            let y = (y0 + k).wrapping_sub(2);
            if y < h {
                lpf_row(y, &mut lp[k * w..(k + 1) * w]);
            }
        }
        for (r, grow) in out.chunks_mut(w).enumerate() {
        let y = y0 + r;
        if y < 4 || y >= h - 4 {
            continue;
        }
        // lpf[i + d] for this row's pixel x.
        let lpf = |x: usize, dy: isize, dx: isize| lp[((r as isize + 2 + dy) as usize) * w + (x as isize + dx) as usize];
        for x in 4..w - 4 {
            let i = y * w + x;
            if green(i) {
                continue;
            }
            let central = vh[i];
            let neigh = 0.25 * (vh[i - w - 1] + vh[i - w + 1] + vh[i + w - 1] + vh[i + w + 1]);
            let disc = if (0.5 - central).abs() < (0.5 - neigh).abs() { neigh } else { central };
            let c = cfa[i];
            let n_g = EPS + (at(i, -w1) - at(i, w1)).abs() + (c - at(i, -w2)).abs() + (at(i, -w1) - at(i, -w3)).abs() + (at(i, -w2) - at(i, -w4)).abs();
            let s_g = EPS + (at(i, -w1) - at(i, w1)).abs() + (c - at(i, w2)).abs() + (at(i, w1) - at(i, w3)).abs() + (at(i, w2) - at(i, w4)).abs();
            let w_g = EPS + (at(i, -1) - at(i, 1)).abs() + (c - at(i, -2)).abs() + (at(i, -1) - at(i, -3)).abs() + (at(i, -2) - at(i, -4)).abs();
            let e_g = EPS + (at(i, -1) - at(i, 1)).abs() + (c - at(i, 2)).abs() + (at(i, 1) - at(i, 3)).abs() + (at(i, 2) - at(i, 4)).abs();
            let l = lpf(x, 0, 0);
            let n_e = at(i, -w1) * (l + l) / (EPS + l + lpf(x, -2, 0));
            let s_e = at(i, w1) * (l + l) / (EPS + l + lpf(x, 2, 0));
            let w_e = at(i, -1) * (l + l) / (EPS + l + lpf(x, 0, -2));
            let e_e = at(i, 1) * (l + l) / (EPS + l + lpf(x, 0, 2));
            let v_est = (s_g * n_e + n_g * s_e) / (n_g + s_g);
            let h_est = (w_g * e_e + e_g * w_e) / (e_g + w_g);
            grow[x] = intp(disc, h_est, v_est);
        }
        }
    });

    // Step 4.1: diagonal direction at red and blue sites, the high-pass values per band as in step 1.
    let pq_row = |y: usize, p: &mut [f32], q: &mut [f32]| {
        p.fill(0.0);
        q.fill(0.0);
        if y < 3 || y >= h - 3 {
            return;
        }
        for x in 3..w - 3 {
            let i = y * w + x;
            if green(i) {
                continue; // only read at red and blue sites (and their diagonal neighbours, also red or blue)
            }
            let c = cfa[i];
            p[x] = sq((at(i, -w3 - 3) - at(i, -w1 - 1) - at(i, w1 + 1) + at(i, w3 + 3)) - 3.0 * (at(i, -w2 - 2) + at(i, w2 + 2)) + 6.0 * c);
            q[x] = sq((at(i, -w3 + 3) - at(i, -w1 + 1) - at(i, w1 - 1) + at(i, w3 - 3)) - 3.0 * (at(i, -w2 + 2) + at(i, w2 - 2)) + 6.0 * c);
        }
    };
    let mut pq = vec![0.5f32; w * h];
    pq.par_chunks_mut(w * BAND).enumerate().for_each_init(|| (vec![0f32; (BAND + 2) * w], vec![0f32; (BAND + 2) * w]), |(ph, qh), (band, out)| {
        let (y0, rows) = (band * BAND, out.len() / w);
        for k in 0..rows + 2 {
            let y = (y0 + k).wrapping_sub(1);
            if y < h {
                pq_row(y, &mut ph[k * w..(k + 1) * w], &mut qh[k * w..(k + 1) * w]);
            }
        }
        for (r, row) in out.chunks_mut(w).enumerate() {
            let y = y0 + r;
            if y < 4 || y >= h - 4 {
                continue;
            }
            let k = r + 1;
            for x in 4..w - 4 {
                let j = k * w + x;
                let p = (ph[j - w - 1] + ph[j] + ph[j + w + 1]).max(EPSSQ);
                let q = (qh[j - w + 1] + qh[j] + qh[j + w - 1]).max(EPSSQ);
                row[x] = p / (p + q);
            }
        }
    });

    // Step 4.2: the missing one of red and blue at blue and red sites (diagonal colour differences). Reads the
    // other colour's own raw samples on the diagonals, so it writes in place.
    {
        let [rp, gp, bp] = &mut rgb;
        let g = &*gp;
        rp.par_chunks_mut(w).zip(bp.par_chunks_mut(w)).enumerate().for_each(|(y, (rrow, brow))| {
            if y < 4 || y >= h - 4 {
                return;
            }
            for x in 4..w - 4 {
                let i = y * w + x;
                if green(i) {
                    continue;
                }
                let c = 2 - pattern[i] as usize;
                // Every place read below is a site of colour `c` itself, so its value is the raw sample.
                let rc = cfa;
                let central = pq[i];
                let neigh = 0.25 * (pq[i - w - 1] + pq[i - w + 1] + pq[i + w - 1] + pq[i + w + 1]);
                let disc = if (0.5 - central).abs() < (0.5 - neigh).abs() { neigh } else { central };
                let idx = |d: isize| (i as isize + d) as usize;
                let nw_g = EPS + (rc[idx(-w1 - 1)] - rc[idx(w1 + 1)]).abs() + (rc[idx(-w1 - 1)] - rc[idx(-w3 - 3)]).abs() + (g[i] - g[idx(-w2 - 2)]).abs();
                let ne_g = EPS + (rc[idx(-w1 + 1)] - rc[idx(w1 - 1)]).abs() + (rc[idx(-w1 + 1)] - rc[idx(-w3 + 3)]).abs() + (g[i] - g[idx(-w2 + 2)]).abs();
                let sw_g = EPS + (rc[idx(-w1 + 1)] - rc[idx(w1 - 1)]).abs() + (rc[idx(w1 - 1)] - rc[idx(w3 - 3)]).abs() + (g[i] - g[idx(w2 - 2)]).abs();
                let se_g = EPS + (rc[idx(-w1 - 1)] - rc[idx(w1 + 1)]).abs() + (rc[idx(w1 + 1)] - rc[idx(w3 + 3)]).abs() + (g[i] - g[idx(w2 + 2)]).abs();
                let nw = rc[idx(-w1 - 1)] - g[idx(-w1 - 1)];
                let ne = rc[idx(-w1 + 1)] - g[idx(-w1 + 1)];
                let sw = rc[idx(w1 - 1)] - g[idx(w1 - 1)];
                let se = rc[idx(w1 + 1)] - g[idx(w1 + 1)];
                let p_est = (nw_g * se + se_g * nw) / (nw_g + se_g);
                let q_est = (ne_g * sw + sw_g * ne) / (ne_g + sw_g);
                let v = g[i] + intp(disc, q_est, p_est);
                if c == 0 { rrow[x] = v } else { brow[x] = v }
            }
        });
    }
    drop(pq);

    // Step 4.3: red and blue at green sites, from their now complete red and blue neighbours. It writes only green
    // sites and reads red and blue only at the others (odd offsets from a green site), so it can work in place:
    // no copy of the two planes, and the same values as reading from one.
    {
        let [rp, gp, bp] = &mut rgb;
        let g = &*gp;
        let (r_src, b_src) = (Shared(rp.as_mut_ptr(), rp.len()), Shared(bp.as_mut_ptr(), bp.len()));
        (0..h).into_par_iter().for_each(|y| {
            if y < 4 || y >= h - 4 {
                return;
            }
            for x in 4..w - 4 {
                let i = y * w + x;
                if !green(i) {
                    continue;
                }
                let central = vh[i];
                let neigh = 0.25 * (vh[i - w - 1] + vh[i - w + 1] + vh[i + w - 1] + vh[i + w + 1]);
                let disc = if (0.5 - central).abs() < (0.5 - neigh).abs() { neigh } else { central };
                let g1 = g[i];
                let idx = |d: isize| (i as isize + d) as usize;
                for (c, rc) in [(0usize, &r_src), (2, &b_src)] {
                    // SAFETY: every row writes only its own green sites and reads only non-green ones, so no place
                    // is both written and read, or written twice; the planes outlive this loop.
                    let rc = |k: usize| unsafe { rc.get(k) };
                    let n_g = EPS + (g1 - g[idx(-w2)]).abs() + (rc(idx(-w1)) - rc(idx(w1))).abs() + (rc(idx(-w1)) - rc(idx(-w3))).abs();
                    let s_g = EPS + (g1 - g[idx(w2)]).abs() + (rc(idx(w1)) - rc(idx(-w1))).abs() + (rc(idx(w1)) - rc(idx(w3))).abs();
                    let w_g = EPS + (g1 - g[idx(-2)]).abs() + (rc(idx(-1)) - rc(idx(1))).abs() + (rc(idx(-1)) - rc(idx(-3))).abs();
                    let e_g = EPS + (g1 - g[idx(2)]).abs() + (rc(idx(1)) - rc(idx(-1))).abs() + (rc(idx(1)) - rc(idx(3))).abs();
                    let n_e = rc(idx(-w1)) - g[idx(-w1)];
                    let s_e = rc(idx(w1)) - g[idx(w1)];
                    let w_e = rc(idx(-1)) - g[idx(-1)];
                    let e_e = rc(idx(1)) - g[idx(1)];
                    let v_est = (n_g * s_e + s_g * n_e) / (n_g + s_g);
                    let h_est = (e_g * w_e + w_g * e_e) / (e_g + w_g);
                    let v = g1 + intp(disc, h_est, v_est);
                    // SAFETY: as above; `i` is a green site of this row.
                    unsafe { if c == 0 { r_src.set(i, v) } else { b_src.set(i, v) } }
                }
            }
        });
    }
    rgb
}

/// A plane shared between rows that touch disjoint places of it (see RCD step 4.3).
#[derive(Clone, Copy)]
struct Shared(*mut f32, usize);
unsafe impl Send for Shared {}
unsafe impl Sync for Shared {}
impl Shared {
    /// SAFETY: no other thread may write `k`.
    unsafe fn get(&self, k: usize) -> f32 {
        assert!(k < self.1);
        unsafe { *self.0.add(k) }
    }
    /// SAFETY: no other thread may read or write `k`.
    unsafe fn set(&self, k: usize, v: f32) {
        assert!(k < self.1);
        unsafe { *self.0.add(k) = v }
    }
}

/// X-Trans (6×6 pattern) demosaicing: directional green, edge-aware colour differences, green refinement.
pub fn xtrans(cfa: &[f32], pattern: &[u8], w: usize, h: usize) -> [Vec<f32>; 3] {
    let mut rgb = bilinear(cfa, pattern, w, h, 2);
    if w < 16 || h < 16 {
        return rgb;
    }
    const EPS: f32 = 1e-5;
    let (wi, hi) = (w as isize, h as isize);
    let inside = |y: isize, x: isize| y >= 0 && x >= 0 && y < hi && x < wi;

    // Green at red and blue sites, as this pixel's own colour minus the colour difference (own colour − green)
    // at its green neighbours (cardinal and diagonal). Each neighbour is weighted by how flat the picture is
    // in its direction, so the estimate follows edges instead of averaging across them.
    let dirs: [(isize, isize); 8] = [(-1, 0), (1, 0), (0, -1), (0, 1), (-1, -1), (-1, 1), (1, -1), (1, 1)];
    let g0: Vec<f32> = (0..h * w).into_par_iter().map(|i| {
        let ch = pattern[i] as usize;
        if ch == 1 {
            return cfa[i];
        }
        let (y, x) = ((i / w) as isize, (i % w) as isize);
        let c = cfa[i];
        let (mut sum, mut wsum) = (0f32, 0f32);
        for (dy, dx) in dirs {
            let (yy, xx) = (y + dy, x + dx);
            if !inside(yy, xx) {
                continue;
            }
            let n = yy as usize * w + xx as usize;
            if pattern[n] != 1 {
                continue;
            }
            let d = rgb[ch][n] - cfa[n];
            let mut grad = EPS + (rgb[ch][n] - c).abs();
            let (y2, x2) = (y + 2 * dy, x + 2 * dx);
            if inside(y2, x2) && pattern[y2 as usize * w + x2 as usize] == 1 {
                grad += (cfa[y2 as usize * w + x2 as usize] - cfa[n]).abs();
            }
            let (yb, xb) = (y - dy, x - dx);
            if inside(yb, xb) && pattern[yb as usize * w + xb as usize] == 1 {
                grad += 0.5 * (cfa[yb as usize * w + xb as usize] - cfa[n]).abs();
            }
            let diag = if dy != 0 && dx != 0 { 0.5 } else { 1.0 };
            let wt = diag / (grad * grad);
            sum += d * wt;
            wsum += wt;
        }
        if wsum > 0.0 { c - sum / wsum } else { rgb[1][i] }
    }).collect();

    // Colour differences at red and blue sites, spread to every pixel with weights that drop where green
    // changes (so colour doesn't bleed across edges), within a 5×5 window.
    let spread = |g: &[f32], chan: u8| -> Vec<f32> {
        let diff: Vec<f32> = (0..w * h).map(|i| if pattern[i] == chan { cfa[i] - g[i] } else { 0.0 }).collect();
        (0..h * w).into_par_iter().map(|i| {
            if pattern[i] == chan {
                return diff[i];
            }
            let (y, x) = ((i / w) as isize, (i % w) as isize);
            let gi = g[i];
            let (mut s, mut ws) = (0f32, 0f32);
            for dy in -2isize..=2 {
                for dx in -2isize..=2 {
                    let (yy, xx) = (y + dy, x + dx);
                    if !inside(yy, xx) {
                        continue;
                    }
                    let j = yy as usize * w + xx as usize;
                    if pattern[j] != chan {
                        continue;
                    }
                    let dg = g[j] - gi;
                    let sigma = 0.02 + 0.1 * gi.abs();
                    let wt = (-(dg * dg) / (sigma * sigma)).exp() / (1.0 + (dy * dy + dx * dx) as f32);
                    s += diff[j] * wt;
                    ws += wt;
                }
            }
            if ws > 1e-12 { s / ws } else { 0.0 }
        }).collect()
    };
    let dr = spread(&g0, 0);
    let db = spread(&g0, 2);

    // Refine green at red and blue sites: its own sample minus the colour difference its neighbours suggest,
    // averaged with the directional estimate (less zipper on fine colour edges).
    let g1: Vec<f32> = (0..h * w).into_par_iter().map(|i| {
        match pattern[i] {
            0 => 0.5 * g0[i] + 0.5 * (cfa[i] - neighbours_mean(&dr, pattern, w, h, i, 0)),
            2 => 0.5 * g0[i] + 0.5 * (cfa[i] - neighbours_mean(&db, pattern, w, h, i, 2)),
            _ => cfa[i],
        }
    }).collect();
    let dr = spread(&g1, 0);
    let db = spread(&g1, 2);
    for i in 0..w * h {
        rgb[1][i] = g1[i];
        rgb[0][i] = if pattern[i] == 0 { cfa[i] } else { g1[i] + dr[i] };
        rgb[2][i] = if pattern[i] == 2 { cfa[i] } else { g1[i] + db[i] };
    }
    rgb
}

/// Mean of `v` over same-colour sites around `i` (excluding `i`), within 2 px.
fn neighbours_mean(v: &[f32], pattern: &[u8], w: usize, h: usize, i: usize, chan: u8) -> f32 {
    let (y, x) = ((i / w) as isize, (i % w) as isize);
    let (mut s, mut n) = (0f32, 0f32);
    for dy in -2isize..=2 {
        for dx in -2isize..=2 {
            let (yy, xx) = (y + dy, x + dx);
            if (dy == 0 && dx == 0) || yy < 0 || xx < 0 || yy >= h as isize || xx >= w as isize {
                continue;
            }
            let j = yy as usize * w + xx as usize;
            if pattern[j] == chan {
                let wt = 1.0 / (dy * dy + dx * dx) as f32;
                s += v[j] * wt;
                n += wt;
            }
        }
    }
    if n > 0.0 { s / n } else { v[i] }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `BENCH_FILE=x.NEF cargo test --release bench_raw_develop -- --ignored --nocapture`: decode time and how
    /// much of the photo sits past white (rebuilt highlights).
    #[test]
    #[ignore]
    fn bench_raw_develop() {
        let Some(f) = std::env::var_os("BENCH_FILE") else { return };
        let t = std::time::Instant::now();
        let img = crate::load::load(std::path::Path::new(&f)).unwrap();
        let over = img.chunks(3).filter(|c| c[0].max(c[1]).max(c[2]) > 1.0).count();
        let max = img.iter().cloned().fold(0.0, f32::max);
        eprintln!("load {:.0} ms, {:.3}% past white, max {max:.2}", t.elapsed().as_secs_f64() * 1e3, over as f64 / (img.len() / 3) as f64 * 100.0);
    }

    #[test]
    fn dilate_matches_brute_force() {
        let (w, h) = (37, 23);
        let mut seed = 7u32;
        let on: Vec<bool> = (0..w * h).map(|_| { seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223); seed >> 28 == 0 }).collect();
        for r in [0, 1, 3, 40] {
            let got = dilate(&on, w, h, r);
            for y in 0..h {
                for x in 0..w {
                    let want = (y.saturating_sub(r)..(y + r + 1).min(h)).any(|yy| (x.saturating_sub(r)..(x + r + 1).min(w)).any(|xx| on[yy * w + xx]));
                    assert_eq!(got[y * w + x], want, "r {r} at {x},{y}");
                }
            }
        }
    }

    #[test]
    fn rebuilds_clipped_green_from_red_and_blue() {
        // A bright, slightly warm sky: true green 1.4 clips at 1.0; red and blue stay below white.
        let (w, h) = (40, 40);
        let truth = |y: usize, x: usize| if (12..28).contains(&x) && (12..28).contains(&y) { [0.9, 1.4, 0.7] } else { [0.45, 0.7, 0.35] };
        let (mut cfa, pat) = mosaic(&truth, w, h, &bayer);
        cfa.iter_mut().for_each(|v| *v = v.min(1.0));
        let n = reconstruct_highlights(&mut cfa, &pat, w, h, [1.0; 3]);
        assert!(n > 0);
        let i = 20 * w + 21; // a green photosite in the clipped area
        assert_eq!(pat[i], 1);
        assert!(cfa[i] > 1.2 && cfa[i] < 1.6, "green rebuilt near its true 1.4, got {}", cfa[i]);
        // Nothing unclipped changes.
        assert!((cfa[2 * w + 2] - truth(2, 2)[pat[2 * w + 2] as usize]).abs() < 1e-6);
        // Nothing to do on an unclipped photo.
        let (mut low, _) = mosaic(&|_, _| [0.4, 0.5, 0.3], w, h, &bayer);
        assert_eq!(reconstruct_highlights(&mut low, &pat, w, h, [1.0; 3]), 0);
    }

    #[test]
    fn fully_blown_white_stays_neutral() {
        // White light three times over the clip in the middle, grey around; the camera records scene / white balance.
        let wb = [2.0f32, 1.0, 1.5];
        let (w, h) = (40, 40);
        let (mut cfa, pat) = mosaic(&|y, x| if (12..28).contains(&x) && (12..28).contains(&y) { [3.0; 3] } else { [0.3; 3] }, w, h, &bayer);
        cfa.iter_mut().zip(&pat).for_each(|(v, &k)| *v = (*v / wb[k as usize]).min(1.0));
        reconstruct_highlights(&mut cfa, &pat, w, h, wb);
        let at = |x: usize, y: usize| cfa[y * w + x] * wb[pat[y * w + x] as usize];
        let (r, g, b) = (at(20, 20), at(21, 20), at(21, 21));
        assert!((r - g).abs() < 0.01 && (g - b).abs() < 0.01, "neutral, got {r} {g} {b}");
    }

    const XTRANS: [&str; 6] = ["GGRGGB", "GGBGGR", "BRGRBG", "GGBGGR", "GGRGGB", "RBGBRG"];

    fn mosaic(img: &dyn Fn(usize, usize) -> [f32; 3], w: usize, h: usize, colour: &dyn Fn(usize, usize) -> u8) -> (Vec<f32>, Vec<u8>) {
        let pattern: Vec<u8> = (0..w * h).map(|i| colour(i / w, i % w)).collect();
        let cfa = (0..w * h).map(|i| img(i / w, i % w)[pattern[i] as usize]).collect();
        (cfa, pattern)
    }

    fn bayer(y: usize, x: usize) -> u8 {
        // RGGB
        match (y % 2, x % 2) { (0, 0) => 0, (1, 1) => 2, _ => 1 }
    }

    fn xtrans_at(y: usize, x: usize) -> u8 {
        match XTRANS[y % 6].as_bytes()[x % 6] { b'R' => 0, b'G' => 1, _ => 2 }
    }

    /// Mean error against the truth, away from the borders.
    fn error(planes: &[Vec<f32>; 3], truth: &dyn Fn(usize, usize) -> [f32; 3], w: usize, h: usize) -> f32 {
        let (mut e, mut n) = (0f32, 0f32);
        for y in 6..h - 6 {
            for x in 6..w - 6 {
                let t = truth(y, x);
                for c in 0..3 {
                    e += (planes[c][y * w + x] - t[c]).abs();
                    n += 1.0;
                }
            }
        }
        e / n
    }

    /// Fine diagonal stripes over a slow colour change: detail that bilinear blurs and zippers. Channels move
    /// together, as they do in real photos (light and shade change all three).
    fn scene(y: usize, x: usize) -> [f32; 3] {
        let t = ((x as f32 * 0.9 + y as f32 * 0.35).sin() * 0.5 + 0.5) * 0.6 + 0.2;
        let hue = 0.5 + 0.4 * (x as f32 * 0.03).sin() * (y as f32 * 0.04).cos();
        [t * (0.6 + 0.6 * hue), t, t * (1.2 - 0.6 * hue)]
    }

    #[test]
    fn flat_colour_comes_back_exactly() {
        let (w, h) = (40, 32);
        let flat = |_: usize, _: usize| [0.4, 0.5, 0.2];
        let (cfa, pat) = mosaic(&flat, w, h, &bayer);
        assert!(error(&rcd(&cfa, &pat, w, h), &flat, w, h) < 1e-3);
        let (cfa, pat) = mosaic(&flat, w, h, &xtrans_at);
        assert!(error(&xtrans(&cfa, &pat, w, h), &flat, w, h) < 1e-3);
    }

    #[test]
    fn rcd_beats_bilinear_on_detail() {
        let (w, h) = (96, 80);
        let (cfa, pat) = mosaic(&scene, w, h, &bayer);
        let b = error(&bilinear(&cfa, &pat, w, h, 1), &scene, w, h);
        let r = error(&rcd(&cfa, &pat, w, h), &scene, w, h);
        assert!(r < b * 0.4, "rcd {r} bilinear {b}");
    }

    #[test]
    fn xtrans_beats_bilinear_on_detail() {
        let (w, h) = (96, 84);
        let (cfa, pat) = mosaic(&scene, w, h, &xtrans_at);
        let b = error(&bilinear(&cfa, &pat, w, h, 2), &scene, w, h);
        let x = error(&xtrans(&cfa, &pat, w, h), &scene, w, h);
        assert!(x < b * 0.6, "xtrans {x} bilinear {b}");
    }
}

#[cfg(test)]
mod real {
    /// `RAW_FILE=x.NEF CMP_DIR=dir cargo test --release compare_with_rawler -- --ignored --nocapture`: timing
    /// and 400 px crops from the centre, ours and rawler's, for looking at.
    #[test]
    #[ignore]
    fn compare_with_rawler() {
        use rawler::{decoders::RawDecodeParams, imgop::develop::{ProcessingStep, RawDevelop}, rawsource::RawSource};
        let path = std::env::var("RAW_FILE").expect("RAW_FILE");
        let out = std::path::PathBuf::from(std::env::var("CMP_DIR").unwrap_or(".".into()));
        let src = RawSource::new(std::path::Path::new(&path)).unwrap();
        let raw = rawler::get_decoder(&src).unwrap().raw_image(&src, &RawDecodeParams::default(), false).unwrap();
        let t = std::time::Instant::now();
        let ours = super::develop(&raw).expect("handled");
        let t_ours = t.elapsed();
        let t = std::time::Instant::now();
        let steps: Vec<_> = RawDevelop::default().steps.into_iter().filter(|s| *s != ProcessingStep::SRgb).collect();
        let theirs = RawDevelop::new_with(&steps).develop_intermediate(&raw).unwrap().to_dynamic_image().unwrap().to_rgb32f();
        let t_theirs = t.elapsed();
        eprintln!("ours {:?} {}x{}  rawler {:?} {}x{}", t_ours, ours.width(), ours.height(), t_theirs, theirs.width(), theirs.height());
        let neg = ours.iter().filter(|v| **v < 0.0).count();
        eprintln!("negative channel values kept: {neg}");
        for (name, img) in [("ours", &ours), ("rawler", &theirs)] {
            let (w, h) = img.dimensions();
            let c = image::imageops::crop_imm(img, w / 2 - 200, h / 2 - 200, 400, 400).to_image();
            let enc: Vec<u8> = c.iter().map(|v| (crate::load::linear_to_srgb(*v * 2.0).max(0.0) * 255.0) as u8).collect();
            image::RgbImage::from_raw(400, 400, enc).unwrap().save(out.join(format!("{name}.png"))).unwrap();
        }
    }
}

/// The faster RAW open against the steps it replaced, bit for bit: rawler's level scaling, the highlights
/// worked out over the whole photo, the demosaic in whole-plane passes and the colour conversion after it.
#[cfg(test)]
mod same_as_before {
    use super::*;
    use rawler::rawimage::{BlackLevel, CFAConfig, RawImageData, WhiteLevel};

    struct Rng(u32);
    impl Rng {
        fn next(&mut self) -> f32 {
            self.0 = self.0.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (self.0 >> 8) as f32 / (1u32 << 24) as f32
        }
    }

    fn differ(a: &[f32], b: &[f32]) -> Option<usize> {
        assert_eq!(a.len(), b.len());
        (0..a.len()).find(|&i| a[i].to_bits() != b[i].to_bits() && !(a[i].is_nan() && b[i].is_nan()))
    }

    /// A camera RAW as rawler hands it over: 12-bit values, with patches at the sensor's white level.
    fn raw(cfa: &str, w: usize, h: usize, black: &[u16], white: Vec<u32>, clipped: f32, seed: u32) -> RawImage {
        let mut r = Rng(seed);
        let top = white[0] as f32;
        let data: Vec<u16> = (0..w * h).map(|i| {
            let (x, y) = ((i % w) as f32, (i / w) as f32);
            let patch = ((x * 0.11).sin() * (y * 0.07).cos() + (x * 0.031 + y * 0.047).sin()) * 0.5;
            if patch > 1.0 - 2.0 * clipped { top as u16 } else { (60.0 + (top - 60.0) * (0.45 + 0.4 * patch.clamp(-1.0, 1.0)) * (0.7 + 0.3 * r.next())) as u16 }
        }).collect();
        let cam = rawler::decoders::Camera::new();
        let cfa = rawler::CFA::new(cfa);
        let photometric = RawPhotometricInterpretation::Cfa(CFAConfig::new(&cfa, &cam.plane_color));
        let black = if black.len() == 4 { BlackLevel::new(black, 2, 2, 1) } else { BlackLevel::new(black, 1, 1, 1) };
        let mut raw = RawImage::new(cam, rawler::pixarray::PixU16::new_with(data, w, h), 1, [2.1, 1.0, 1.5, f32::NAN], photometric, Some(black), Some(WhiteLevel::new(white)), false);
        raw.color_matrix.insert(rawler::imgop::xyz::Illuminant::D65, vec![0.9, -0.3, -0.08, -0.45, 1.25, 0.2, -0.1, 0.2, 0.7]);
        raw
    }

    fn rawler_scaled(raw: &RawImage) -> Vec<f32> {
        let mut r = raw.clone();
        r.apply_scaling().unwrap();
        r.data.as_f32().into_owned()
    }

    #[test]
    fn scaling_matches_rawler() {
        for (w, h) in [(16, 16), (17, 16), (16, 17), (33, 21), (64, 48), (2, 2), (1, 5), (5, 1)] {
            for (black, white) in [(vec![64u16], vec![4000u32]), (vec![60, 64, 66, 70], vec![3880, 4000, 4010, 3990]), (vec![0], vec![65535]), (vec![5000], vec![4000])] {
                let mut raw = raw("RGGB", w, h, &black, white, 0.05, (w * 7 + h) as u32);
                for float in [false, true] {
                    if float {
                        // Some RAWs come as floats: the same scaling, with whatever values they hold.
                        let mut r = Rng(9);
                        raw.data = RawImageData::Float((0..w * h).map(|i| match i % 11 { 0 => -3.0, 1 => f32::NAN, 2 => -0.0, 3 => f32::INFINITY, _ => r.next() * 5000.0 }).collect());
                    }
                    let want = rawler_scaled(&raw);
                    let (got, bright) = scaled(&raw);
                    assert_eq!(differ(&got, &want), None, "{w}x{h} black {black:?} float {float}");
                    let bright = bright.expect("one flag for each row");
                    for y in 0..h {
                        assert_eq!(bright[y], want[y * w..(y + 1) * w].iter().any(|&v| v >= CLIP), "row {y} of {w}x{h}");
                    }
                }
            }
        }
    }

    fn pattern_of(name: &str, w: usize, h: usize) -> Vec<u8> {
        let cfa = rawler::CFA::new(name);
        (0..w * h).map(|i| cfa.color_at(i / w, i % w) as u8).collect()
    }

    #[test]
    fn highlights_in_bands_match_the_whole_photo() {
        let mut rebuilt = 0;
        let mut r = Rng(77);
        for (w, h) in [(40, 40), (61, 47), (96, 80), (3, 3), (7, 30)] {
            for cfa in ["RGGB", "GBRG", "GGRGGBGGBGGRBRGRBGGGBGGRGGRGGBRBGBRG"] {
                let pat = pattern_of(cfa, w, h);
                // What is clipped: nothing, one photosite, single rows at the top and the bottom, patches, most
                // of the photo, and everything.
                for kind in 0..9 {
                    let mut cfa: Vec<f32> = (0..w * h).map(|i| {
                        let (x, y) = ((i % w) as f32, (i / w) as f32);
                        let v = 0.5 + 0.3 * (x * 0.21).sin() * (y * 0.17).cos() + 0.15 * r.next();
                        let patch = (x * 0.13).sin() + (y * 0.09).cos();
                        match kind {
                            0 => v.min(0.9),
                            1 => if i == w * (h / 2) + w / 2 { 1.0 } else { v.min(0.9) },
                            2 => if i < w { 1.0 } else { v.min(0.9) },
                            3 => if i >= w * (h - 1) { 0.99 } else { v.min(0.9) },
                            4 => if patch > 1.5 { 1.0 } else { v.min(0.95) },
                            5 => if patch > 0.2 { 1.0 + 0.2 * r.next() } else { v },
                            6 => if patch > -1.9 { 1.0 } else { v.min(0.9) },
                            7 => 1.0,
                            _ => if i % w == 0 || i % w == w - 1 { 1.0 } else { v.min(0.9) },
                        }
                    }).collect();
                    for wb in [[1.0; 3], [2.1, 1.0, 1.5], [1.0, 0.0, f32::NAN]] {
                        let mut want = cfa.clone();
                        let n_want = reconstruct_highlights_plain(&mut want, &pat, w, h, wb);
                        // Without knowing the rows, and knowing them (as `develop` does, from the scaling).
                        let rows: Vec<bool> = cfa.chunks(w).map(|row| row.iter().any(|&v| v >= CLIP)).collect();
                        for known in [None, Some(&rows[..])] {
                            let mut got = cfa.clone();
                            let n = highlights(&mut got, &pat, w, h, wb, known);
                            assert_eq!(n, n_want, "{w}x{h} kind {kind} wb {wb:?}");
                            assert_eq!(differ(&got, &want), None, "{w}x{h} kind {kind} wb {wb:?} known {}", known.is_some());
                        }
                        let mut got = cfa.clone();
                        assert_eq!(reconstruct_highlights(&mut got, &pat, w, h, wb), n_want);
                        assert_eq!(differ(&got, &want), None);
                        rebuilt += n_want;
                    }
                    cfa.clear();
                }
            }
        }
        assert!(rebuilt > 10_000, "the test should rebuild highlights, got {rebuilt}");
    }

    /// `develop` as it was: each step over the whole photo, one after the other.
    fn develop_plain(raw: &RawImage, sensor: Sensor) -> Rgb32FImage {
        let RawPhotometricInterpretation::Cfa(config) = &raw.photometric else { panic!() };
        let mut r = raw.clone();
        r.apply_scaling().unwrap();
        let mut data = match std::mem::replace(&mut r.data, RawImageData::Float(vec![])) {
            RawImageData::Float(v) => v,
            other => other.as_f32().into_owned(),
        };
        let (w, h) = (r.width, r.height);
        let cfa = &config.cfa;
        let (tw, th) = (cfa.width.max(1), cfa.height.max(1));
        let tile: Vec<u8> = (0..th * tw).map(|k| cfa.color_at(k / tw, k % tw) as u8).collect();
        let mut pattern = vec![0u8; w * h];
        pattern.chunks_mut(w).enumerate().for_each(|(y, row)| {
            let t = &tile[(y % th) * tw..][..tw];
            row.iter_mut().enumerate().for_each(|(x, v)| *v = t[x % tw]);
        });
        let wb = if raw.wb_coeffs[0].is_nan() || raw.wb_coeffs[1] <= 0.0 { [1.0; 3] } else { [0, 1, 2].map(|c| raw.wb_coeffs[c] / raw.wb_coeffs[1]) };
        reconstruct_highlights_plain(&mut data, &pattern, w, h, wb);
        let planes = match sensor {
            Sensor::Bayer => rcd_plain(&data, &pattern, w, h),
            Sensor::XTrans => xtrans(&data, &pattern, w, h),
        };
        let crop = raw.crop_area.or(raw.active_area).unwrap_or(rawler::imgop::Rect::new(rawler::imgop::Point::new(0, 0), rawler::imgop::Dim2::new(w, h)));
        let (cx, cy) = (crop.p.x.min(w.saturating_sub(1)), crop.p.y.min(h.saturating_sub(1)));
        let (cw, ch) = (crop.d.w.min(w - cx).max(1), crop.d.h.min(h - cy).max(1));
        let (m, wb4) = srgb_matrix(raw).unwrap();
        Rgb32FImage::from_raw(cw as u32, ch as u32, to_srgb(&planes, w, (cx, cy, cw, ch), m, wb4)).unwrap()
    }

    #[test]
    fn develop_matches_the_steps_one_by_one() {
        use rawler::imgop::{Dim2, Point, Rect};
        let mut clipped_photos = 0;
        for (cfa, sensor) in [("RGGB", Sensor::Bayer), ("BGGR", Sensor::Bayer), ("GRBG", Sensor::Bayer), ("GBRG", Sensor::Bayer), ("GGRGGBGGBGGRBRGRBGGGBGGRGGRGGBRBGBRG", Sensor::XTrans)] {
            for (w, h, crop) in [(64, 48, None), (131, 77, Some((7, 5, 110, 61))), (97, 66, Some((0, 3, 97, 60))), (300, 420, Some((16, 8, 270, 400)))] {
                for clipped in [0.0, 0.02, 0.3] {
                    let mut raw = raw(cfa, w, h, &[60, 64, 66, 70], vec![3880], clipped, (w + h) as u32);
                    raw.crop_area = crop.map(|(x, y, cw, ch)| Rect::new(Point::new(x, y), Dim2::new(cw, ch)));
                    let want = develop_plain(&raw, sensor);
                    let got = develop(&raw).expect("a sensor we develop");
                    assert_eq!(got.dimensions(), want.dimensions());
                    assert_eq!(differ(&got, &want), None, "{cfa} {w}x{h} crop {crop:?} clipped {clipped}");
                    clipped_photos += want.iter().any(|&v| v > 1.5) as usize;
                }
            }
        }
        assert!(clipped_photos > 10, "some of the photos should have rebuilt highlights");
    }
}
