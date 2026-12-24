//! The two ends of a wide blur, and the planes the tone stage reads.
//!
//! `blur` makes a wide blur from a smaller copy of the plane: every `f` by `f` pixels averaged into one, the
//! small copy blurred, and the result blown back up, each pixel between its four nearest values. Both ends
//! went one value at a time. Here the averages keep several sums going side by side (each sum still adds its
//! values in the order it always did, so it comes to the same bits, but the processor no longer waits on one
//! addition to start the next), and the blow-up works out a whole row of the small copy at full width once and
//! then blends two such rows for every row of the picture, which is a plain loop the compiler turns into SIMD.
//! The planes that are made from the picture (brightness for Clarity and Texture, the dark channel for Dehaze)
//! are worked out 64 pixels at a time on their way in.

use super::tone_block::{Build, fpow_lanes};
use super::{luma, px3};
use rayon::prelude::*;

/// Sums kept going side by side.
const SIDE: usize = 8;

/// Adds to each of `acc` the sum of a run of `f` values of `vals` (the last run is what is left). Every run is
/// added up from its first value to its last, as `iter().sum()` does it.
#[inline(always)]
fn add_runs(vals: &[f32], f: usize, acc: &mut [f32]) {
    let full = vals.len() / f;
    let mut sx = 0;
    while sx + SIDE <= full {
        let part = &vals[sx * f..(sx + SIDE) * f];
        // `sum` starts from -0.0 (which changes nothing it is added to).
        let mut a = [-0.0f32; SIDE];
        for i in 0..f {
            for j in 0..SIDE {
                a[j] += part[j * f + i];
            }
        }
        for j in 0..SIDE {
            acc[sx + j] += a[j];
        }
        sx += SIDE;
    }
    for (run, acc) in vals[sx * f..].chunks(f).zip(&mut acc[sx..]) {
        *acc += run.iter().sum::<f32>();
    }
}

/// Adds every value of `vals` to the sum in `acc` of its run of `f` values, one after another: the sums carry
/// on from what `acc` holds, as one sum that goes over a run row after row.
#[inline(always)]
pub(crate) fn add_to_runs(vals: &[f32], f: usize, acc: &mut [f32]) {
    let full = vals.len() / f;
    let mut sx = 0;
    while sx + SIDE <= full {
        let part = &vals[sx * f..(sx + SIDE) * f];
        let mut a = [0f32; SIDE];
        a.copy_from_slice(&acc[sx..sx + SIDE]);
        for i in 0..f {
            for j in 0..SIDE {
                a[j] += part[j * f + i];
            }
        }
        acc[sx..sx + SIDE].copy_from_slice(&a);
        sx += SIDE;
    }
    for (run, acc) in vals[sx * f..].chunks(f).zip(&mut acc[sx..]) {
        for v in run {
            *acc += *v;
        }
    }
}

/// Sums of `rows` rows of width `w` into averages: each divided by the number of values that went into it.
#[inline(always)]
pub(crate) fn to_means(out: &mut [f32], w: usize, f: usize, rows: usize) {
    let full = w / f;
    let n = (f * rows) as f32;
    for v in &mut out[..full] {
        *v /= n;
    }
    if let Some(v) = out.get_mut(full) {
        *v /= ((w - full * f) * rows) as f32;
    }
}

/// The small copy of a plane: the average of every `f` by `f` values (fewer at the right and bottom edges).
pub(super) fn shrink(src: &[f32], w: usize, h: usize, f: usize) -> Vec<f32> {
    let (sw, sh) = (w.div_ceil(f), h.div_ceil(f));
    let mut small = vec![0f32; sw * sh];
    small.par_chunks_mut(sw).enumerate().for_each(|(sy, out)| {
        let (ya, yb) = (sy * f, (sy * f + f).min(h));
        for y in ya..yb {
            add_runs(&src[y * w..(y + 1) * w], f, out);
        }
        to_means(out, w, f, yb - ya);
    });
    small
}

/// The small copy of a picture's dark channel (the least of red, green and blue), without the dark channel
/// itself ever being written out.
pub(super) fn shrink_dark(img: &[f32], w: usize, h: usize, f: usize, build: Build) -> Vec<f32> {
    let (sw, sh) = (w.div_ceil(f), h.div_ceil(f));
    let mut small = vec![0f32; sw * sh];
    small.par_chunks_mut(sw).enumerate().for_each_init(|| vec![0f32; w], |vals, (sy, out)| {
        let (ya, yb) = (sy * f, (sy * f + f).min(h));
        let rows = &img[ya * w * 3..yb * w * 3];
        match build {
            Build::Plain => dark_rows(rows, w, f, vals, out),
            // SAFETY: `Build::Avx2` is only made where the processor has AVX2.
            #[cfg(target_arch = "x86_64")]
            Build::Avx2 => unsafe { dark_rows_avx2(rows, w, f, vals, out) },
        }
    });
    small
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
fn dark_rows_avx2(rows: &[f32], w: usize, f: usize, vals: &mut [f32], out: &mut [f32]) {
    dark_rows_body(rows, w, f, vals, out)
}

fn dark_rows(rows: &[f32], w: usize, f: usize, vals: &mut [f32], out: &mut [f32]) {
    dark_rows_body(rows, w, f, vals, out)
}

#[inline(always)]
fn dark_rows_body(rows: &[f32], w: usize, f: usize, vals: &mut [f32], out: &mut [f32]) {
    let n = rows.len() / (w * 3);
    for row in rows.chunks_exact(w * 3) {
        dark(px3(row), vals);
        add_runs(vals, f, out);
    }
    to_means(out, w, f, n);
}

/// The least of red, green and blue for every pixel.
#[inline(always)]
fn dark(px: &[[f32; 3]], out: &mut [f32]) {
    for (o, c) in out.iter_mut().zip(px) {
        *o = c[0].min(c[1]).min(c[2]);
    }
}

/// The dark channel as a plane (for a blur too narrow to be made from a small copy).
pub(super) fn dark_plane(img: &[f32], build: Build) -> Vec<f32> {
    let mut out = vec![0f32; img.len() / 3];
    out.par_chunks_mut(1 << 12).zip(img.par_chunks(3 << 12)).for_each(|(o, c)| match build {
        Build::Plain => dark_part(px3(c), o),
        // SAFETY: as above.
        #[cfg(target_arch = "x86_64")]
        Build::Avx2 => unsafe { dark_part_avx2(px3(c), o) },
    });
    out
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
fn dark_part_avx2(px: &[[f32; 3]], out: &mut [f32]) {
    dark(px, out)
}

fn dark_part(px: &[[f32; 3]], out: &mut [f32]) {
    dark(px, out)
}

/// Where each column of the full size falls between two columns of the small copy: the same down the whole
/// picture.
pub(crate) fn columns(w: usize, sw: usize, f: usize) -> (Vec<u32>, Vec<u32>, Vec<f32>) {
    let (mut x0s, mut x1s, mut txs) = (vec![0u32; w], vec![0u32; w], vec![0f32; w]);
    for x in 0..w {
        let fx = ((x as f32 + 0.5) / f as f32 - 0.5).clamp(0.0, (sw - 1) as f32);
        let (x0, tx) = (fx as usize, fx.fract());
        (x0s[x], x1s[x], txs[x]) = (x0 as u32, (x0 + 1).min(sw - 1) as u32, tx);
    }
    (x0s, x1s, txs)
}

/// A row of the small copy at full width: every column between its two nearest values.
#[inline(always)]
pub(crate) fn widen(r: &[f32], x0: &[u32], x1: &[u32], tx: &[f32], out: &mut [f32]) {
    for x in 0..out.len() {
        let (a, b) = (r[x0[x] as usize], r[x1[x] as usize]);
        out[x] = a + (b - a) * tx[x];
    }
}

/// Rows of the full size handled by one task of `grow`.
const GROW_ROWS: usize = 32;

/// The blurred small copy `b` (`sw` by `sh`, made with `f`) blown back up to `w` by `h`.
pub(super) fn grow(b: &[f32], sw: usize, sh: usize, f: usize, w: usize, h: usize, build: Build) -> Vec<f32> {
    let cols = columns(w, sw, f);
    let mut out = vec![0f32; w * h];
    out.par_chunks_mut(w * GROW_ROWS).enumerate().for_each_init(|| (vec![0f32; w], vec![0f32; w]), |(top, bot), (task, part)| {
        let a = Grow { b, sw, sh, f, w, x0: &cols.0, x1: &cols.1, tx: &cols.2 };
        match build {
            Build::Plain => grow_rows(&a, task * GROW_ROWS, top, bot, part),
            // SAFETY: as above.
            #[cfg(target_arch = "x86_64")]
            Build::Avx2 => unsafe { grow_rows_avx2(&a, task * GROW_ROWS, top, bot, part) },
        }
    });
    out
}

struct Grow<'a> {
    b: &'a [f32],
    sw: usize,
    sh: usize,
    f: usize,
    w: usize,
    x0: &'a [u32],
    x1: &'a [u32],
    tx: &'a [f32],
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
fn grow_rows_avx2(a: &Grow, ya: usize, top: &mut [f32], bot: &mut [f32], part: &mut [f32]) {
    grow_rows_body(a, ya, top, bot, part)
}

fn grow_rows(a: &Grow, ya: usize, top: &mut [f32], bot: &mut [f32], part: &mut [f32]) {
    grow_rows_body(a, ya, top, bot, part)
}

/// Rows of the full size from `ya`: each a blend of two widened rows of the small copy. `top` and `bot` hold
/// the two rows the last picture row was made from, and a row that is wanted again is not worked out again.
#[inline(always)]
fn grow_rows_body(a: &Grow, ya: usize, top: &mut [f32], bot: &mut [f32], part: &mut [f32]) {
    let (sw, sh, w) = (a.sw, a.sh, a.w);
    let row = |y: usize| &a.b[y * sw..(y + 1) * sw];
    // Which rows of the small copy `top` and `bot` hold.
    let (mut have_top, mut have_bot) = (usize::MAX, usize::MAX);
    for (j, out) in part.chunks_mut(w).enumerate() {
        let fy = (((ya + j) as f32 + 0.5) / a.f as f32 - 0.5).clamp(0.0, (sh - 1) as f32);
        let (y0, ty) = (fy as usize, fy.fract());
        let y1 = (y0 + 1).min(sh - 1);
        if have_top != y0 {
            if have_bot == y0 {
                top.copy_from_slice(bot);
            } else {
                widen(row(y0), a.x0, a.x1, a.tx, top);
            }
            have_top = y0;
        }
        if have_bot != y1 {
            if y1 == y0 {
                bot.copy_from_slice(top);
            } else {
                widen(row(y1), a.x0, a.x1, a.tx, bot);
            }
            have_bot = y1;
        }
        blend(top, bot, ty, out);
    }
}

#[inline(always)]
fn blend(top: &[f32], bot: &[f32], ty: f32, out: &mut [f32]) {
    for ((o, t), b) in out.iter_mut().zip(top).zip(bot) {
        *o = *t + (*b - *t) * ty;
    }
}

/// How far each pixel's brightness is over `t` (nothing where it is under): what the classic halation spreads.
pub(super) fn over_plane(img: &[f32], t: f32, build: Build) -> Vec<f32> {
    let mut out = vec![0f32; img.len() / 3];
    out.par_chunks_mut(1 << 12).zip(img.par_chunks(3 << 12)).for_each(|(o, c)| match build {
        Build::Plain => over_part(px3(c), t, o),
        // SAFETY: as above.
        #[cfg(target_arch = "x86_64")]
        Build::Avx2 => unsafe { over_part_avx2(px3(c), t, o) },
    });
    out
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
fn over_part_avx2(px: &[[f32; 3]], t: f32, out: &mut [f32]) {
    over_body(px, t, out)
}

fn over_part(px: &[[f32; 3]], t: f32, out: &mut [f32]) {
    over_body(px, t, out)
}

#[inline(always)]
fn over_body(px: &[[f32; 3]], t: f32, out: &mut [f32]) {
    for (o, c) in out.iter_mut().zip(px) {
        *o = (luma(*c) - t).max(0.0);
    }
}

/// The classic halation's glow added to the picture: a near and a far blur of the bright parts, mostly red.
pub(super) fn add_glow(img: &mut [f32], near: &[f32], far: &[f32], k: f32, build: Build) {
    img.par_chunks_mut(3 << 12).zip(near.par_chunks(1 << 12)).zip(far.par_chunks(1 << 12)).for_each(|((px, n), f)| match build {
        Build::Plain => glow_part(super::px3_mut(px), n, f, k),
        // SAFETY: as above.
        #[cfg(target_arch = "x86_64")]
        Build::Avx2 => unsafe { glow_part_avx2(super::px3_mut(px), n, f, k) },
    });
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
fn glow_part_avx2(px: &mut [[f32; 3]], near: &[f32], far: &[f32], k: f32) {
    glow_body(px, near, far, k)
}

fn glow_part(px: &mut [[f32; 3]], near: &[f32], far: &[f32], k: f32) {
    glow_body(px, near, far, k)
}

#[inline(always)]
fn glow_body(px: &mut [[f32; 3]], near: &[f32], far: &[f32], k: f32) {
    for ((px, n), f) in px.iter_mut().zip(near).zip(far) {
        let g = (*n * 0.4 + *f * 0.6) * k;
        px[0] += g;
        px[1] += g * 0.22;
        px[2] += g * 0.06;
    }
}

const B: usize = 64;

/// Brightness as the eye sees it, for Clarity and Texture: `luma` of every pixel to the power 1/2.2.
pub(super) fn bright_plane(img: &[f32], build: Build) -> Vec<f32> {
    let mut out = vec![0f32; img.len() / 3];
    out.par_chunks_mut(1 << 12).zip(img.par_chunks(3 << 12)).for_each(|(o, c)| match build {
        Build::Plain => bright_part(px3(c), o),
        // SAFETY: as above.
        #[cfg(target_arch = "x86_64")]
        Build::Avx2 => unsafe { bright_part_avx2(px3(c), o) },
    });
    out
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
fn bright_part_avx2(px: &[[f32; 3]], out: &mut [f32]) {
    bright_body(px, out)
}

fn bright_part(px: &[[f32; 3]], out: &mut [f32]) {
    bright_body(px, out)
}

#[inline(always)]
fn bright_body(px: &[[f32; 3]], out: &mut [f32]) {
    for (px, out) in px.chunks(B).zip(out.chunks_mut(B)) {
        // Lanes past the end of a short block hold an ordinary value and are not stored.
        let mut y = [0.5f32; B];
        if let (Some(px), Some(out)) = (px.first_chunk::<B>(), out.first_chunk_mut::<B>()) {
            for l in 0..B {
                y[l] = luma(px[l]);
            }
            fpow_lanes(&mut y, 1.0 / 2.2);
            *out = y;
        } else {
            for (l, c) in px.iter().enumerate() {
                y[l] = luma(*c);
            }
            fpow_lanes(&mut y, 1.0 / 2.2);
            out.copy_from_slice(&y[..out.len()]);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::{Aux, BoxWidth, Params, Place, TEXTURE, blur_exact, blur_full, blur_is_wide, fpow_slice};
    use super::*;
    use image::Rgb32FImage;

    /// `blur_exact` as it was: the small copy and the blow-up one value at a time.
    pub(in super::super) fn blur_plain(src: &[f32], w: usize, h: usize, sigma: f32) -> Vec<f32> {
        // Wide blurs (clarity, dehaze, halation) are smooth: blur a smaller copy and scale it back up.
        let f = (sigma / 4.0) as usize;
        if blur_is_wide(sigma, w, h) {
            let (sw, sh) = (w.div_ceil(f), h.div_ceil(f));
            let mut small = vec![0f32; sw * sh];
            small.par_chunks_mut(sw).enumerate().for_each(|(sy, row)| {
                for (sx, v) in row.iter_mut().enumerate() {
                    let (xa, ya) = (sx * f, sy * f);
                    let (xb, yb) = ((xa + f).min(w), (ya + f).min(h));
                    let mut acc = 0.0;
                    for y in ya..yb {
                        acc += src[y * w + xa..y * w + xb].iter().sum::<f32>();
                    }
                    *v = acc / ((xb - xa) * (yb - ya)) as f32;
                }
            });
            let b = blur_full(&small, sw, sh, BoxWidth::new(((sigma / f as f32).powi(2) - 1.0 / 12.0).sqrt())); // the averaging already blurred a little
            // Where each column falls between two columns of the small copy: the same down the whole picture.
            let cols: Vec<(u32, u32, f32)> = (0..w).map(|x| {
                let fx = ((x as f32 + 0.5) / f as f32 - 0.5).clamp(0.0, (sw - 1) as f32);
                let (x0, tx) = (fx as usize, fx.fract());
                (x0 as u32, (x0 + 1).min(sw - 1) as u32, tx)
            }).collect();
            let mut out = vec![0f32; w * h];
            out.par_chunks_mut(w).enumerate().for_each(|(y, row)| {
                let fy = ((y as f32 + 0.5) / f as f32 - 0.5).clamp(0.0, (sh - 1) as f32);
                let (y0, ty) = (fy as usize, fy.fract());
                let y1 = (y0 + 1).min(sh - 1);
                let (r0, r1) = (&b[y0 * sw..(y0 + 1) * sw], &b[y1 * sw..(y1 + 1) * sw]);
                for (v, (x0, x1, tx)) in row.iter_mut().zip(&cols) {
                    let (x0, x1) = (*x0 as usize, *x1 as usize);
                    let top = r0[x0] + (r0[x1] - r0[x0]) * tx;
                    let bot = r1[x0] + (r1[x1] - r1[x0]) * tx;
                    *v = top + (bot - top) * ty;
                }
            });
            return out;
        }
        blur_full(src, w, h, BoxWidth::new(sigma))
    }

    struct Rng(u32);
    impl Rng {
        fn next(&mut self) -> f32 {
            self.0 = self.0.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (self.0 >> 8) as f32 / (1u32 << 24) as f32
        }
    }

    /// Values of a plane or a picture: ordinary ones, or with the awkward ones mixed in.
    pub(in super::super) fn values(n: usize, seed: u32, odd: bool) -> Vec<f32> {
        let mut r = Rng(seed);
        (0..n).map(|i| {
            let v = r.next() * r.next() * 1.4;
            if !odd { return v; }
            match (i * 7 + seed as usize) % 61 { 0 => -0.3, 1 => 0.0, 2 => -0.0, 3 => 1e30, 4 => 1e-30, 5 => f32::INFINITY, 6 => f32::NAN, 7 => -1e-3, 8 => 1e-41, 9 => f32::NEG_INFINITY, _ => v }
        }).collect()
    }

    pub(in super::super) fn differ(a: &[f32], b: &[f32]) -> Option<usize> {
        assert_eq!(a.len(), b.len());
        (0..a.len()).find(|&i| a[i].to_bits() != b[i].to_bits() && !(a[i].is_nan() && b[i].is_nan()))
    }

    pub(in super::super) fn builds() -> Vec<Build> {
        let mut b = vec![Build::Plain];
        if Build::best() != Build::Plain {
            b.push(Build::best());
        }
        b
    }

    /// The old small copy, for any way of reading a value.
    fn shrink_plain(at: impl Fn(usize) -> f32, w: usize, h: usize, f: usize) -> Vec<f32> {
        let (sw, sh) = (w.div_ceil(f), h.div_ceil(f));
        let mut small = vec![0f32; sw * sh];
        for (sy, row) in small.chunks_mut(sw).enumerate() {
            for (sx, v) in row.iter_mut().enumerate() {
                let (xa, ya) = (sx * f, sy * f);
                let (xb, yb) = ((xa + f).min(w), (ya + f).min(h));
                let mut acc = 0.0;
                for y in ya..yb {
                    acc += (y * w + xa..y * w + xb).map(&at).sum::<f32>();
                }
                *v = acc / ((xb - xa) * (yb - ya)) as f32;
            }
        }
        small
    }

    #[test]
    fn the_small_copy_has_the_same_bits() {
        let mut sizes = 0;
        // Widths with no run left over, one value left over, fewer than eight runs, exactly eight, and many.
        for (w, h) in [(1, 1), (5, 7), (16, 16), (17, 3), (63, 9), (64, 64), (130, 41), (257, 19), (1000, 37)] {
            for f in [1, 2, 3, 4, 7, 8, 13, 17, 64] {
                for odd in [false, true] {
                    let src = values(w * h, (w * 31 + h + f) as u32, odd);
                    let want = shrink_plain(|i| src[i], w, h, f);
                    assert_eq!(differ(&shrink(&src, w, h, f), &want), None, "{w}x{h} by {f}, odd {odd}");
                    let img = values(w * h * 3, (w * 17 + h * 3 + f) as u32, odd);
                    let want = shrink_plain(|i| img[i * 3].min(img[i * 3 + 1]).min(img[i * 3 + 2]), w, h, f);
                    for build in builds() {
                        assert_eq!(differ(&shrink_dark(&img, w, h, f, build), &want), None, "dark channel, {w}x{h} by {f}, odd {odd}, {build:?}");
                    }
                    sizes += 1;
                }
            }
        }
        assert!(sizes > 100);
    }

    #[test]
    fn the_blow_up_has_the_same_bits() {
        for (w, h) in [(5usize, 7usize), (17, 3), (64, 64), (130, 41), (257, 99), (1000, 37)] {
            for f in [2usize, 3, 4, 7, 13, 17] {
                if w <= 2 * f || h <= 2 * f {
                    continue;
                }
                for odd in [false, true] {
                    let (sw, sh) = (w.div_ceil(f), h.div_ceil(f));
                    let b = values(sw * sh, (w + h * 5 + f) as u32, odd);
                    // The old way, from `blur`.
                    let cols: Vec<(u32, u32, f32)> = (0..w).map(|x| {
                        let fx = ((x as f32 + 0.5) / f as f32 - 0.5).clamp(0.0, (sw - 1) as f32);
                        let (x0, tx) = (fx as usize, fx.fract());
                        (x0 as u32, (x0 + 1).min(sw - 1) as u32, tx)
                    }).collect();
                    let mut want = vec![0f32; w * h];
                    want.chunks_mut(w).enumerate().for_each(|(y, row)| {
                        let fy = ((y as f32 + 0.5) / f as f32 - 0.5).clamp(0.0, (sh - 1) as f32);
                        let (y0, ty) = (fy as usize, fy.fract());
                        let y1 = (y0 + 1).min(sh - 1);
                        let (r0, r1) = (&b[y0 * sw..(y0 + 1) * sw], &b[y1 * sw..(y1 + 1) * sw]);
                        for (v, (x0, x1, tx)) in row.iter_mut().zip(&cols) {
                            let (x0, x1) = (*x0 as usize, *x1 as usize);
                            let top = r0[x0] + (r0[x1] - r0[x0]) * tx;
                            let bot = r1[x0] + (r1[x1] - r1[x0]) * tx;
                            *v = top + (bot - top) * ty;
                        }
                    });
                    for build in builds() {
                        assert_eq!(differ(&grow(&b, sw, sh, f, w, h, build), &want), None, "{w}x{h} by {f}, odd {odd}, {build:?}");
                    }
                }
            }
        }
    }

    #[test]
    fn the_planes_have_the_same_bits() {
        for n in [1, 63, 64, 65, 4096, 4097, 10_000] {
            for odd in [false, true] {
                let img = values(n * 3, n as u32, odd);
                let mut bright: Vec<f32> = px3(&img).iter().map(|c| luma(*c)).collect();
                bright.chunks_mut(1 << 12).for_each(|c| fpow_slice(c, 1.0 / 2.2));
                let dark: Vec<f32> = px3(&img).iter().map(|c| c[0].min(c[1]).min(c[2])).collect();
                for build in builds() {
                    assert_eq!(differ(&bright_plane(&img, build), &bright), None, "brightness, {n} pixels, odd {odd}, {build:?}");
                    assert_eq!(differ(&dark_plane(&img, build), &dark), None, "dark channel, {n} pixels, odd {odd}, {build:?}");
                }
            }
        }
    }

    #[test]
    fn a_whole_blur_has_the_same_bits() {
        let (mut wide, mut narrow) = (0, 0);
        for (w, h) in [(40, 30), (130, 41), (257, 99), (640, 480), (1000, 37)] {
            for sigma in [0.5, 3.0, 8.0, 9.7, 12.0, 21.3, 53.0, 71.0] {
                for odd in [false, true] {
                    let src = values(w * h, (w + h) as u32 + sigma as u32, odd);
                    assert_eq!(differ(&blur_exact(&src, w, h, sigma), &blur_plain(&src, w, h, sigma)), None, "{w}x{h}, sigma {sigma}, odd {odd}");
                    if blur_is_wide(sigma, w, h) { wide += 1 } else { narrow += 1 }
                }
            }
        }
        assert!(wide > 20 && narrow > 20, "{wide} wide, {narrow} narrow");
    }

    #[test]
    fn the_classic_halation_pieces_have_the_same_bits() {
        for n in [1usize, 63, 64, 65, 4096, 4097, 10_000] {
            for odd in [false, true] {
                let img = values(n * 3, n as u32 + 3, odd);
                let (near, far) = (values(n, n as u32 + 5, odd), values(n, n as u32 + 9, false));
                let (t, k) = (0.405, 0.9);
                let hi: Vec<f32> = px3(&img).iter().map(|c| (luma(*c) - t).max(0.0)).collect();
                let mut want = img.clone();
                super::super::px3_mut(&mut want).iter_mut().enumerate().for_each(|(i, px)| {
                    let g = (near[i] * 0.4 + far[i] * 0.6) * k;
                    px[0] += g;
                    px[1] += g * 0.22;
                    px[2] += g * 0.06;
                });
                for build in builds() {
                    assert_eq!(differ(&over_plane(&img, t, build), &hi), None, "bright parts, {n} pixels, odd {odd}, {build:?}");
                    let mut got = img.clone();
                    add_glow(&mut got, &near, &far, k, build);
                    assert_eq!(differ(&got, &want), None, "glow, {n} pixels, odd {odd}, {build:?}");
                }
            }
        }
    }

    /// The planes the tone stage is given, against the way they were made before.
    #[test]
    fn the_tone_planes_have_the_same_bits() {
        let p = Params { clarity: 30.0, texture: 20.0, dehaze: 15.0, ..Params::default() };
        let mut wide_haze = 0;
        // A whole picture, a preview of a larger one, and a window of a far larger one (narrow blurs of a
        // small picture, wide ones of a large output).
        for (w, h, at) in [
            (700usize, 500usize, Place { scale: 1.0, full: (700, 500), off: (0, 0) }),
            (333, 201, Place { scale: 0.25, full: (333, 201), off: (0, 0) }),
            (400, 300, Place { scale: 1.0, full: (6000, 4000), off: (1200, 700) }),
            (90, 70, Place { scale: 1.0, full: (90, 70), off: (0, 0) }),
        ] {
            for odd in [false, true] {
                let img = Rgb32FImage::from_raw(w as u32, h as u32, values(w * h * 3, (w * 3 + h) as u32, odd)).unwrap();
                let mut aux = Aux::default();
                aux.fill(&img, &p, at);
                let (big_w, big_h) = (at.full.0 as f32, at.full.1 as f32);
                let mut lp: Vec<f32> = px3(&img).iter().map(|c| luma(*c)).collect();
                lp.chunks_mut(1 << 12).for_each(|c| fpow_slice(c, 1.0 / 2.2));
                let dark: Vec<f32> = px3(&img).iter().map(|c| c[0].min(c[1]).min(c[2])).collect();
                let what = format!("{w}x{h} of {:?}, odd {odd}", at.full);
                assert_eq!(differ(aux.lp.as_deref().unwrap(), &lp), None, "brightness, {what}");
                assert_eq!(differ(aux.big.as_deref().unwrap(), &blur_plain(&lp, w, h, big_w.max(big_h) / 60.0)), None, "clarity, {what}");
                assert_eq!(differ(aux.small.as_deref().unwrap(), &blur_plain(&lp, w, h, TEXTURE * at.scale.max(0.25))), None, "texture, {what}");
                assert_eq!(differ(aux.haze.as_deref().unwrap(), &blur_plain(&dark, w, h, big_w.max(big_h) / 80.0)), None, "dehaze, {what}");
                wide_haze += blur_is_wide(big_w.max(big_h) / 80.0, w, h) as usize;
            }
        }
        assert!((2..8).contains(&wide_haze), "both ways of making the dehaze plane: {wide_haze} of 8 wide");
    }

    /// `cargo test --release time_wide -- --ignored --nocapture`: 12 MP.
    #[test]
    #[ignore]
    fn time_wide() {
        let (w, h) = (4256usize, 2832usize);
        let img = Rgb32FImage::from_raw(w as u32, h as u32, values(w * h * 3, 1, false)).unwrap();
        let best = |f: &mut dyn FnMut()| (0..7).map(|_| { let t = std::time::Instant::now(); f(); t.elapsed().as_secs_f64() * 1e3 }).fold(f64::MAX, f64::min);
        let old_lp = || { let mut lp: Vec<f32> = px3(&img).par_iter().map(|c| luma(*c)).collect(); lp.par_chunks_mut(1 << 12).for_each(|c| fpow_slice(c, 1.0 / 2.2)); lp };
        let lp = old_lp();
        println!("brightness plane: old {:.1} ms, new {:.1} ms", best(&mut || { old_lp(); }), best(&mut || { bright_plane(&img, Build::best()); }));
        for sigma in [w as f32 / 60.0, w as f32 / 80.0, 17.0, 4.0] {
            println!("blur of a plane, sigma {sigma:.0}: old {:.1} ms, new {:.1} ms", best(&mut || { blur_plain(&lp, w, h, sigma); }), best(&mut || { blur_exact(&lp, w, h, sigma); }));
        }
        let f = (w as f32 / 60.0 / 4.0) as usize;
        let (sw, sh) = (w.div_ceil(f), h.div_ceil(f));
        let small = shrink(&lp, w, h, f);
        println!("  of which, at f {f}: small copy {:.1} ms, its blur {:.1} ms, blow-up {:.1} ms", best(&mut || { shrink(&lp, w, h, f); }), best(&mut || { blur_full(&small, sw, sh, BoxWidth::new(4.0)); }), best(&mut || { grow(&small, sw, sh, f, w, h, Build::best()); }));
        let old_haze = || { let dark: Vec<f32> = px3(&img).par_iter().map(|c| c[0].min(c[1]).min(c[2])).collect(); blur_plain(&dark, w, h, w as f32 / 80.0) };
        let p = Params { dehaze: 15.0, ..Params::default() };
        let at = Place { scale: 1.0, full: (w as u32, h as u32), off: (0, 0) };
        println!("dehaze plane: old {:.1} ms, new {:.1} ms", best(&mut || { old_haze(); }), best(&mut || { Aux::default().fill(&img, &p, at); }));
        let p = Params { clarity: 30.0, texture: 20.0, dehaze: 15.0, ..Params::default() };
        let old_all = || { let lp = old_lp(); (blur_plain(&lp, w, h, w as f32 / 60.0), blur_plain(&lp, w, h, TEXTURE), old_haze()) };
        println!("all four planes: old {:.1} ms, new {:.1} ms", best(&mut || { old_all(); }), best(&mut || { Aux::default().fill(&img, &p, at); }));
    }
}
