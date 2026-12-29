//! The geometry resample (crop, straighten, perspective, scale, flip, lens distortion) 64 pixels at a time.
//!
//! `resample_plain` works out one pixel after the other: where it comes from in the source (`Mapper::map`),
//! then the sixteen source pixels around that place, blended (`cubic`). Here the same arithmetic runs for a
//! block of pixels step by step, each step a plain loop over the block that the compiler turns into SIMD:
//! where the pixels come from, which source pixels and weights that means, the source pixels fetched (four
//! values at a time, the fourth one unused), and the blend. Each value is worked out by the same operations in
//! the same order, so the picture is the same bit for bit (the tests compare the two).

use super::{LensMap, Mapper, cubic_limits, cubic_weights};
use super::tone_block::Build;
use image::Rgb32FImage;
use rayon::prelude::*;

const B: usize = 64;
type Lanes = [f32; B];
/// One value for each channel of each pixel of a block, with a fourth that is never used: four values are
/// fetched and blended at once.
type Quads = [[f32; 4]; B];

/// Where the output sits in the frame: output pixel (x, y) is frame position (`x + x0` + `dx`, `y + y0` + `dy`).
pub(super) struct Place {
    pub x0: u32,
    pub y0: u32,
    pub dx: f32,
    pub dy: f32,
}

/// Fills `out`. False, with nothing done, for a picture too large for the 32-bit positions used here.
pub(super) fn run(src: &Rgb32FImage, m: &Mapper, at: &Place, out: &mut Rgb32FImage) -> bool {
    run_with(src, m, at, out, Build::best())
}

pub(super) fn run_with(src: &Rgb32FImage, m: &Mapper, at: &Place, out: &mut Rgb32FImage, build: Build) -> bool {
    let (w, h) = (src.width() as usize, src.height() as usize);
    let (ow, oh) = (out.width() as usize, out.height() as usize);
    let fits = |v: u64| v <= i32::MAX as u64 - B as u64;
    if w == 0 || h == 0 || ow == 0 || !fits(w as u64 * h as u64 * 3 + 4) || !fits(at.x0 as u64 + ow as u64) || !fits(at.y0 as u64 + oh as u64) {
        return false;
    }
    let raw: &[f32] = src.as_raw();
    out.par_chunks_mut(ow * 3).enumerate().for_each(|(oy, row)| match build {
        Build::Plain => row_plain(raw, (w, h), m, at, oy, row),
        // SAFETY: `Build::Avx2` is only made where the processor has AVX2.
        #[cfg(target_arch = "x86_64")]
        Build::Avx2 => unsafe { row_avx2(raw, (w, h), m, at, oy, row) },
    });
    true
}

/// `cubic` at each of a row of places (`xs[i]`, `ys[i]`, inside the picture as `cubic` wants them): a pixel for
/// each in `out`. The same arithmetic a block of places at a time, as `run` does it. False, with nothing done, for
/// a picture too large for the 32-bit positions used here.
pub(super) fn cubic_row(src: &Rgb32FImage, xs: &[f32], ys: &[f32], out: &mut [f32], build: Build) -> bool {
    let (w, h) = (src.width() as usize, src.height() as usize);
    if w == 0 || h == 0 || w as u64 * h as u64 * 3 + 4 > i32::MAX as u64 - B as u64 {
        return false;
    }
    assert!(xs.len() == ys.len() && out.len() == xs.len() * 3);
    match build {
        Build::Plain => places_plain(src.as_raw(), (w, h), xs, ys, out),
        // SAFETY: `Build::Avx2` is only made where the processor has AVX2.
        #[cfg(target_arch = "x86_64")]
        Build::Avx2 => unsafe { places_avx2(src.as_raw(), (w, h), xs, ys, out) },
    }
    true
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
fn places_avx2(raw: &[f32], size: (usize, usize), xs: &[f32], ys: &[f32], out: &mut [f32]) {
    places_body(raw, size, xs, ys, out)
}

fn places_plain(raw: &[f32], size: (usize, usize), xs: &[f32], ys: &[f32], out: &mut [f32]) {
    places_body(raw, size, xs, ys, out)
}

#[inline(always)]
fn places_body(raw: &[f32], (w, h): (usize, usize), xs: &[f32], ys: &[f32], out: &mut [f32]) {
    let (mut p, mut v) = (Places::new(), [[0f32; 4]; B]);
    for ((xs, ys), out) in xs.chunks(B).zip(ys.chunks(B)).zip(out.chunks_mut(B * 3)) {
        // (What is left over of the last block samples the first pixel, and is not kept.)
        let (mut x, mut y) = ([0f32; B], [0f32; B]);
        x[..xs.len()].copy_from_slice(xs);
        y[..ys.len()].copy_from_slice(ys);
        // Nothing is ever outside: `cubic` is asked for places in the picture only.
        place(w, h, f32::INFINITY, &x, &y, &mut p);
        blend(raw, (w, h), &p, &mut v);
        for (l, px) in out.as_chunks_mut::<3>().0.iter_mut().enumerate() {
            *px = [v[l][0], v[l][1], v[l][2]];
        }
    }
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
fn row_avx2(raw: &[f32], size: (usize, usize), m: &Mapper, at: &Place, oy: usize, row: &mut [f32]) {
    row_body(raw, size, m, at, oy, row)
}

fn row_plain(raw: &[f32], size: (usize, usize), m: &Mapper, at: &Place, oy: usize, row: &mut [f32]) {
    row_body(raw, size, m, at, oy, row)
}

/// Where a block of pixels comes from, worked out before the pixels are fetched: the source positions, and
/// for each the source pixels around it and their weights.
struct Block {
    x: Lanes,
    y: Lanes,
    sr: Lanes,
    sb: Lanes,
    gain: Lanes,
    places: Places,
}

/// For a block of source positions: the pixel up and to the left of each, the weights of the four columns and four
/// rows of pixels around it, whether the position is in the picture at all (all bits set) or comes out black
/// (none), and two places to have the processor read ahead.
struct Places {
    x0: [i32; B],
    y0: [i32; B],
    wx: [Lanes; 4],
    wy: [Lanes; 4],
    keep: [u32; B],
    ahead: [[u32; B]; 2],
}

impl Places {
    fn new() -> Places {
        Places { x0: [0; B], y0: [0; B], wx: [[0.0; B]; 4], wy: [[0.0; B]; 4], keep: [0; B], ahead: [[0; B]; 2] }
    }
}

impl Block {
    fn new() -> Block {
        Block { x: [0.0; B], y: [0.0; B], sr: [1.0; B], sb: [1.0; B], gain: [1.0; B], places: Places::new() }
    }
}

#[inline(always)]
fn row_body(raw: &[f32], (w, h): (usize, usize), m: &Mapper, at: &Place, oy: usize, row: &mut [f32]) {
    let fy = (oy as u32 + at.y0) as f32 + at.dy;
    let tca = m.lens.as_ref().is_some_and(|l| l.tca.is_some());
    let ow = row.len() / 3;
    let (mut now, mut next) = (Block::new(), Block::new());
    let (mut v, mut t, mut other) = ([[0f32; 4]; B], [[0f32; 4]; B], Places::new());
    prepare(m, (w, h), at, fy, &mut now, 0);
    for (b, out) in row.chunks_mut(B * 3).enumerate() {
        let n = out.len() / 3;
        // The next block's places are worked out before this block's pixels are fetched, and its source pixels
        // asked for: a turned picture is read along slanted lines, which the processor doesn't see coming.
        if (b + 1) * B < ow {
            prepare(m, (w, h), at, fy, &mut next, b + 1);
            ask_for(raw, &next.places);
        }
        blend(raw, (w, h), &now.places, &mut v);
        // Lateral chromatic aberration: red and blue are sampled a little further in or out.
        if tca && (0..n).any(|l| now.sr[l] != 1.0 || now.sb[l] != 1.0) {
            for (red, channel) in [(true, 0), (false, 2)] {
                let scale = if red { &now.sr } else { &now.sb };
                let (mut cx, mut cy) = ([0f32; B], [0f32; B]);
                for l in 0..B {
                    cx[l] = m.cx + (now.x[l] - m.cx) * scale[l];
                    cy[l] = m.cy + (now.y[l] - m.cy) * scale[l];
                }
                // Never out of the picture where the pixel itself is in it: that left a coloured line along
                // the picture's edge.
                place(w, h, f32::INFINITY, &cx, &cy, &mut other);
                other.keep = now.places.keep;
                blend(raw, (w, h), &other, &mut t);
                for l in 0..B {
                    if now.sr[l] != 1.0 || now.sb[l] != 1.0 {
                        v[l][channel] = t[l][channel];
                    }
                }
            }
        }
        for (l, px) in out.as_chunks_mut::<3>().0.iter_mut().enumerate() {
            *px = [v[l][0] * now.gain[l], v[l][1] * now.gain[l], v[l][2] * now.gain[l]];
        }
        std::mem::swap(&mut now, &mut next);
    }
}

/// Where block `b` of a row (at frame height `fy`) comes from.
#[inline(always)]
fn prepare(m: &Mapper, (w, h): (usize, usize), at: &Place, fy: f32, blk: &mut Block, b: usize) {
    let ox = b * B;
    // Positions below 2^31 (checked in `run_with`), so the signed conversion gives what the unsigned one does.
    let mut fx = [0f32; B];
    for l in 0..B {
        fx[l] = ((ox + l) as i32).wrapping_add(at.x0 as i32) as f32 + at.dx;
    }
    match &m.lens {
        None => map_lanes(m, &fx, fy, &mut blk.x, &mut blk.y),
        Some(lens) => map_lanes_lens(m, lens, &fx, fy, blk),
    }
    place(w, h, m.slack, &blk.x, &blk.y, &mut blk.places);
}

/// `Mapper::map` without a lens profile, for a block of places along a row.
#[inline(always)]
fn map_lanes(m: &Mapper, fx: &Lanes, fy: f32, ox: &mut Lanes, oy: &mut Lanes) {
    for l in 0..B {
        let (mut x, mut y) = ((fx[l] - m.cx) * m.scale, (fy - m.cy) * m.scale);
        (x, y) = (x * m.cos - y * m.sin, x * m.sin + y * m.cos);
        x *= 1.0 + m.kv * y / m.hh;
        y *= 1.0 + m.kh * x / m.hw;
        if m.flip {
            x = -x;
        }
        let f = 1.0 + m.k * (x * x + y * y) / m.diag2;
        (x, y) = (x * f, y * f);
        ox[l] = x + m.cx;
        oy[l] = y + m.cy;
    }
}

/// `Mapper::map` with a lens profile, for a block of places along a row: also how much further in or out red
/// and blue are sampled, and the vignetting gain.
#[inline(always)]
fn map_lanes_lens(m: &Mapper, lens: &LensMap, fx: &Lanes, fy: f32, blk: &mut Block) {
    for l in 0..B {
        let (mut x, mut y) = ((fx[l] - m.cx) * m.scale, (fy - m.cy) * m.scale);
        (x, y) = (x * m.cos - y * m.sin, x * m.sin + y * m.cos);
        x *= 1.0 + m.kv * y / m.hh;
        y *= 1.0 + m.kh * x / m.hw;
        if m.flip {
            x = -x;
        }
        let f = 1.0 + m.k * (x * x + y * y) / m.diag2;
        (x, y) = (x * f, y * f);
        (x, y) = (x * lens.auto, y * lens.auto);
        // `LensMap::dist_factor`, worked out for every place and kept where the radius is above zero.
        let r = (x * x + y * y).sqrt();
        let factor = match lens.dist {
            Some(d) => {
                let ru = r * lens.hugin;
                let f = 1.0 + lens.da * (d.apply(ru) / ru - 1.0);
                if r > 0.0 { f } else { 1.0 }
            }
            None => 1.0,
        };
        (x, y) = (x * factor, y * factor);
        let r = (x * x + y * y).sqrt();
        let (mut sr, mut sb, mut gain) = (1.0, 1.0, 1.0);
        if let Some(t) = lens.tca {
            let rh = r * lens.hugin;
            (sr, sb) = ((t[2] * rh + t[1]) * rh + t[0], (t[5] * rh + t[4]) * rh + t[3]);
        }
        if let Some(k) = lens.vig {
            let r2 = (r * lens.vscale).powi(2);
            let c = 1.0 + r2 * (k[0] + r2 * (k[1] + r2 * k[2]));
            gain = 1.0 / (1.0 + lens.va * (c - 1.0)).max(0.05);
        }
        (blk.x[l], blk.y[l], blk.sr[l], blk.sb[l], blk.gain[l]) = (x + m.cx, y + m.cy, sr, sb, gain);
    }
}

/// A position held inside the picture (its last pixel is `max`). NaN stays as it is.
#[inline(always)]
pub(super) fn hold(v: f32, max: f32) -> f32 {
    if v < 0.0 { 0.0 } else if v > max { max } else { v }
}

/// The first half of `cubic` for a block of positions: which pixels, and their weights. The picture's last pixels
/// reach `slack` further out.
#[inline(always)]
fn place(w: usize, h: usize, slack: f32, x: &Lanes, y: &Lanes, p: &mut Places) {
    let (wmax, hmax) = ((w - 1) as f32, (h - 1) as f32);
    let (wi, hi) = (w as i32, h as i32);
    let (mut fx, mut fy) = ([0f32; B], [0f32; B]);
    for l in 0..B {
        let (px, py) = (x[l], y[l]);
        let inside = !(px < -slack || py < -slack || px > wmax + slack || py > hmax + slack);
        let (px, py) = (hold(px, wmax), hold(py, hmax));
        // NaN gets past that test, as it does in `resample_plain`, where `as u32` then makes 0 of it.
        let tx = if inside && !px.is_nan() { px } else { 0.0 };
        let ty = if inside && !py.is_nan() { py } else { 0.0 };
        // SAFETY: both are between 0 and the picture's size less one, which fits (checked in `run_with`).
        let (x0, y0) = unsafe { (tx.to_int_unchecked::<i32>(), ty.to_int_unchecked::<i32>()) };
        fx[l] = px - x0 as f32;
        fy[l] = py - y0 as f32;
        (p.x0[l], p.y0[l]) = (x0, y0);
        p.ahead[0][l] = ((y0 * wi + x0) * 3) as u32;
        p.ahead[1][l] = (((y0 + 2).min(hi - 1) * wi + x0) * 3) as u32;
        p.keep[l] = if inside { u32::MAX } else { 0 };
    }
    for (f, w) in [(&fx, &mut p.wx), (&fy, &mut p.wy)] {
        let [w0, w1, w2, w3] = w;
        for l in 0..B {
            [w0[l], w1[l], w2[l], w3[l]] = cubic_weights(f[l]);
        }
    }
}

/// Asks the processor to start reading the source pixels of a block: a hint, which changes no value.
#[inline(always)]
fn ask_for(raw: &[f32], p: &Places) {
    #[cfg(target_arch = "x86_64")]
    {
        use std::arch::x86_64::{_MM_HINT_T0, _mm_prefetch};
        // Two of the four rows of pixels (the others were read for the output row before), one request for every few
        // pixels (a cache line holds five).
        for row in &p.ahead {
            for l in (0..B).step_by(4) {
                // SAFETY: a prefetch reads nothing and cannot fault; the address is inside `raw` anyway.
                unsafe { _mm_prefetch::<_MM_HINT_T0>(raw.as_ptr().wrapping_add(row[l] as usize) as *const i8) };
            }
        }
    }
    #[cfg(target_arch = "aarch64")]
    for row in &p.ahead {
        // Apple's cache lines hold 128 bytes (ten pixels), so one request for every eight pixels.
        for l in (0..B).step_by(8) {
            let a = raw.as_ptr().wrapping_add(row[l] as usize);
            // SAFETY: PRFM is a hint: it reads nothing the program sees and cannot fault.
            unsafe { std::arch::asm!("prfm pldl1keep, [{a}]", a = in(reg) a, options(nostack, preserves_flags, readonly)) };
        }
    }
    #[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
    let _ = (raw, p);
}

/// The second half of `cubic`: the pixels fetched and blended. Red, green and blue are the first three values of
/// each of `out`.
#[inline(always)]
fn blend(raw: &[f32], (w, h): (usize, usize), p: &Places, out: &mut Quads) {
    let (wi, hi) = (w as i32, h as i32);
    for l in 0..B {
        let (x0, y0) = (p.x0[l], p.y0[l]);
        // The pixels themselves: four rows of four pixels' values as they lie in the picture, and one value more.
        let first = ((y0 - 1) * wi + x0 - 1) * 3;
        let mut edge = [[0f32; 13]; 4];
        let inside = x0 >= 1 && y0 >= 1 && x0 + 3 < wi && y0 + 2 < hi;
        let rows: [&[f32; 13]; 4] = match if inside { raw.get(first as usize..first as usize + 9 * w + 13) } else { None } {
            Some(near) => std::array::from_fn(|j| near[j * 3 * w..].first_chunk().expect("sliced to hold them")),
            None => {
                for (j, row) in edge.iter_mut().enumerate() {
                    for i in 0..4 {
                        let at = (((y0 + j as i32 - 1).clamp(0, hi - 1) * wi + (x0 + i as i32 - 1).clamp(0, wi - 1)) * 3) as usize;
                        row[i * 3..i * 3 + 3].copy_from_slice(&raw[at..at + 3]);
                    }
                }
                edge.each_ref()
            }
        };
        let (wx, wy) = ([p.wx[0][l], p.wx[1][l], p.wx[2][l], p.wx[3][l]], [p.wy[0][l], p.wy[1][l], p.wy[2][l], p.wy[3][l]]);
        // Down the four columns, then across them.
        let mut col = [0f32; 13];
        for k in 0..12 {
            col[k] = rows[0][k] * wy[0] + rows[1][k] * wy[1] + rows[2][k] * wy[2] + rows[3][k] * wy[3];
        }
        let quad = |r: &[f32; 13], i: usize| [r[i], r[i + 1], r[i + 2], r[i + 3]];
        let (a, b, c, d) = (quad(&col, 0), quad(&col, 3), quad(&col, 6), quad(&col, 9));
        let mut lo = quad(rows[1], 3);
        let mut hi = lo;
        for t in [quad(rows[1], 6), quad(rows[2], 3), quad(rows[2], 6)] {
            for k in 0..4 {
                lo[k] = if t[k] < lo[k] { t[k] } else { lo[k] };
                hi[k] = if t[k] > hi[k] { t[k] } else { hi[k] };
            }
        }
        for k in 0..4 {
            let v = a[k] * wx[0] + b[k] * wx[1] + c[k] * wx[2] + d[k] * wx[3];
            let (least, most) = cubic_limits(lo[k], hi[k]);
            let v = if v < least { least } else if v > most { most } else { v };
            out[l][k] = f32::from_bits(v.to_bits() & p.keep[l]);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::{Mapper, Params, crop_of, output_size, resample_plain};
    use super::*;

    #[test]
    fn a_row_of_places_is_sampled_as_each_place_on_its_own() {
        let mut builds = vec![Build::Plain];
        if Build::best() != Build::Plain {
            builds.push(Build::best());
        }
        let mut r = Rng(77);
        let mut differ = 0;
        for (n, (w, h)) in [(1u32, 1u32), (2, 3), (3, 2), (4, 4), (5, 9), (40, 31), (131, 67)].into_iter().enumerate() {
            let img = picture(w, h, 300 + n as u32, n % 2 == 1);
            let (wmax, hmax) = ((w - 1) as f32, (h - 1) as f32);
            // Rows shorter than a block, a block, and longer, with a rest.
            for len in [0usize, 1, 5, 63, 64, 65, 200] {
                let mut xs: Vec<f32> = (0..len).map(|_| r.next() * wmax).collect();
                let mut ys: Vec<f32> = (0..len).map(|_| r.next() * hmax).collect();
                // On pixels exactly, on the picture's edges and corners, and a hair inside them.
                for (i, (x, y)) in [(0.0, 0.0), (wmax, hmax), (0.0, hmax), (wmax, 0.0), (wmax * 0.5, 0.0), (0.0, hmax * 0.5), ((wmax - 1e-4).max(0.0), (hmax - 1e-4).max(0.0)), (1.0f32.min(wmax), 1.0f32.min(hmax)), (-0.0, -0.0)].into_iter().enumerate() {
                    if i * 7 < len {
                        (xs[i * 7], ys[i * 7]) = (x, y);
                    }
                }
                let each: Vec<u32> = xs.iter().zip(&ys).flat_map(|(x, y)| super::super::cubic(&img, *x, *y)).map(f32::to_bits).collect();
                for build in &builds {
                    let mut row = vec![7f32; len * 3];
                    assert!(cubic_row(&img, &xs, &ys, &mut row, *build));
                    assert!(row.iter().map(|v| v.to_bits()).eq(each.iter().copied()), "{w}x{h}, {len} places");
                }
                differ += each.windows(2).filter(|p| p[0] != p[1]).count();
            }
        }
        assert!(differ > 1000);
        // No picture: nothing done.
        assert!(!cubic_row(&Rgb32FImage::new(0, 0), &[], &[], &mut [], Build::Plain));
    }

    struct Rng(u32);
    impl Rng {
        fn next(&mut self) -> f32 {
            self.0 = self.0.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (self.0 >> 8) as f32 / (1u32 << 24) as f32
        }
    }

    fn picture(w: u32, h: u32, seed: u32, odd: bool) -> Rgb32FImage {
        let mut r = Rng(seed);
        let v: Vec<f32> = (0..w * h * 3).map(|i| {
            let v = r.next() * 1.5;
            // Values no picture should hold, here and there.
            if odd { match i % 97 { 0 => f32::NAN, 1 => f32::INFINITY, 2 => -1e30, 3 => -0.0, 4 => 1e-40, _ => v } } else { v }
        }).collect();
        Rgb32FImage::from_raw(w, h, v).unwrap()
    }

    fn differ(a: &[f32], b: &[f32]) -> Option<usize> {
        assert_eq!(a.len(), b.len());
        (0..a.len()).find(|&i| a[i].to_bits() != b[i].to_bits() && !(a[i].is_nan() && b[i].is_nan()))
    }

    fn builds() -> Vec<Build> {
        let mut b = vec![Build::Plain];
        if Build::best() != Build::Plain {
            b.push(Build::best());
        }
        b
    }

    /// Both ways of resampling `src` for `p`, for the whole frame and for windows of it.
    fn check(src: &Rgb32FImage, p: &Params, what: &str) -> usize {
        let (w, h) = src.dimensions();
        let (fw, fh) = output_size(w, h, p);
        let [cl, ct, ..] = crop_of(p);
        let m = Mapper::new(p, w, h);
        let mut black = 0;
        for [x0, y0, ow, oh] in [[0, 0, fw, fh], [fw / 3, fh / 4, (fw / 2).max(1), (fh / 3).max(1)], [fw - 1, fh - 1, 1, 1], [0, fh / 2, fw, 1], [5.min(fw - 1), 0, 65.min(fw - 5.min(fw - 1)), 2.min(fh)]] {
            let at = Place { x0, y0, dx: w as f32 * cl, dy: h as f32 * ct };
            let mut want = Rgb32FImage::new(ow, oh);
            resample_plain(src, &m, &at, &mut want);
            black += want.as_chunks::<3>().0.iter().filter(|px| px.iter().all(|v| v.to_bits() == 0)).count();
            for build in builds() {
                let mut got = Rgb32FImage::new(ow, oh);
                assert!(run_with(src, &m, &at, &mut got, build));
                if let Some(i) = differ(&got, &want) {
                    panic!("{what}, window {:?}, {build:?}: value {i} (pixel {},{}): {} for {}", [x0, y0, ow, oh], i / 3 % ow as usize, i / 3 / ow as usize, got.as_raw()[i], want.as_raw()[i]);
                }
            }
        }
        black
    }

    #[test]
    fn blocks_have_the_same_bits_as_one_pixel_at_a_time() {
        let mut black = 0;
        for (w, h) in [(300, 200), (201, 333), (64, 64), (65, 3), (1, 1), (2, 70)] {
            for odd in [false, true] {
                let src = picture(w, h, w * 31 + h, odd);
                let d = Params::default();
                let cases = [
                    ("a small turn", Params { t_rot: 2.0, ..d.clone() }),
                    ("a big turn the other way", Params { t_rot: -37.5, ..d.clone() }),
                    ("keystone", Params { t_vert: 40.0, t_hor: -25.0, ..d.clone() }),
                    ("zoomed out past the edges", Params { t_scale: 55.0, t_rot: 11.0, ..d.clone() }),
                    ("zoomed in", Params { t_scale: 180.0, ..d.clone() }),
                    ("flipped", Params { flip_h: true, ..d.clone() }),
                    ("barrel", Params { o_dist: 80.0, ..d.clone() }),
                    ("pincushion, turned, flipped and cropped", Params { o_dist: -100.0, t_rot: 5.0, flip_h: true, crop: [0.1, 0.2, 0.15, 0.05], ..d.clone() }),
                    ("everything", Params { t_rot: -3.3, t_vert: -60.0, t_hor: 35.0, t_scale: 90.0, flip_h: true, o_dist: 30.0, crop: [0.05, 0.0, 0.3, 0.1], ..d.clone() }),
                    ("far outside", Params { t_scale: 1.0, t_vert: 100.0, t_hor: 100.0, o_dist: -100.0, ..d.clone() }),
                ];
                for (what, p) in cases {
                    black += check(&src, &p, &format!("{what}, {w}x{h}, odd values {odd}"));
                }
            }
        }
        assert!(black > 10_000, "some pixels should come from outside the picture, got {black}");
    }

    #[test]
    fn lens_profiles_have_the_same_bits_too() {
        let mut with_tca = 0;
        // Zooms and primes with distortion, vignetting and (some of them) lateral chromatic aberration.
        for (make, lens, focal) in [("Sony", "FE 24-70mm F2.8 GM", 24.0), ("Sony", "FE 24-70mm F2.8 GM", 70.0), ("Canon", "EF 24-105mm f/4L IS USM", 24.0), ("Nikon", "AF-S Nikkor 50mm f/1.8G", 50.0), ("Fujifilm", "XF 18-55mm F2.8-4 R LM OIS", 18.0)] {
            let Some(found) = crate::lens::find(&crate::lens::Shot { make: make.into(), lens: lens.into(), ..Default::default() }) else { continue };
            let name = found.name();
            with_tca += crate::lens::profile(&name, focal, 4.0, 1.0).is_some_and(|pr| pr.tca.is_some()) as usize;
            for (w, h) in [(300, 200), (131, 197)] {
                let src = picture(w, h, 7, false);
                let d = Params { lens: name.clone(), lens_focal: focal, lens_f: 4.0, lens_crop: 1.0, ..Default::default() };
                check(&src, &d, &format!("{lens} at {focal}"));
                check(&src, &Params { t_rot: 4.0, t_vert: 20.0, lens_dist: 60.0, lens_vig: 140.0, crop: [0.1, 0.0, 0.0, 0.2], ..d.clone() }, &format!("{lens} at {focal}, turned"));
                check(&src, &Params { lens_crop: 1.5, flip_h: true, ..d.clone() }, &format!("{lens} at {focal}, crop sensor"));
            }
        }
        assert!(with_tca >= 1, "at least one of the lenses should have chromatic aberration data");
    }

    #[test]
    fn corrections_that_fill_the_frame_leave_no_line_along_its_edges() {
        // An even grey picture stays even grey to its last pixel: no black where a position falls just outside,
        // no red or blue missing where that colour is sampled further out than the others.
        let grey = Rgb32FImage::from_pixel(600, 401, image::Rgb([0.5; 3]));
        let lens = |make: &str, name: &str| {
            let found = crate::lens::find(&crate::lens::Shot { make: make.into(), lens: name.into(), ..Default::default() }).expect("in the database");
            Params { lens: found.name(), lens_vig: 0.0, lens_crop: 1.0, ..Default::default() }
        };
        let turned = |t_rot: f32| Params { t_rot, ..Default::default() };
        for p in [Params { flip_h: true, ..Default::default() }, turned(3.0), turned(-7.3), turned(0.05), lens("Canon", "Canon EF 100mm f/2.8L Macro IS USM"), lens("Pentax", "smc Pentax-DA 35mm f/2.8 Macro Limited")] {
            for px in super::super::geometry(&grey, &p).pixels() {
                assert!(px.0.iter().all(|v| (v - 0.5).abs() < 1e-3), "{:?} with flip {}, turn {}, lens {}", px.0, p.flip_h, p.t_rot, p.lens);
            }
        }
    }

    #[test]
    fn a_small_turn_keeps_the_fine_detail_and_draws_no_rings() {
        // Waves four pixels long, turned by two degrees: mixing four pixels keeps 82% of their height, on average.
        let wave = |x: f32| 0.4 + 0.2 * (x * std::f32::consts::FRAC_PI_2).sin();
        let src = Rgb32FImage::from_fn(400, 300, |x, _| image::Rgb([wave(x as f32); 3]));
        let out = super::super::geometry(&src, &Params { t_rot: 2.0, ..Default::default() });
        let inner: Vec<f32> = (100..200).flat_map(|y| (100..300).map(move |x| (x, y))).map(|(x, y)| out.get_pixel(x, y).0[1]).collect();
        let height = (inner.iter().map(|v| (v - 0.4).powi(2)).sum::<f32>() / inner.len() as f32).sqrt() / (0.2 * std::f32::consts::FRAC_1_SQRT_2);
        assert!((0.9..1.02).contains(&height), "{height}");
        // A lamp far past white next to black: nothing below black, and no more than a quarter over.
        let lamp = Rgb32FImage::from_fn(400, 300, |x, _| image::Rgb([if (180..220).contains(&x) { 5.0 } else { 0.0 }; 3]));
        let out = super::super::geometry(&lamp, &Params { t_rot: 2.0, ..Default::default() });
        assert!(out.iter().all(|v| (0.0..=6.25).contains(v)));
    }

    #[test]
    fn a_flip_moves_pixels_and_changes_none() {
        let src = picture(131, 67, 5, false);
        for crop in [[0.0; 4], [0.1, 0.03, 0.2, 0.11]] {
            let p = Params { crop, ..Default::default() };
            let out = super::super::geometry(&src, &Params { flip_h: true, ..p.clone() });
            let [cl, ct, ..] = crop_of(&p);
            let (x0, y0) = ((131.0 * cl) as u32, (67.0 * ct) as u32);
            for (x, y, px) in out.enumerate_pixels() {
                assert_eq!(px, src.get_pixel(130 - x - x0, y + y0), "{x},{y}");
            }
        }
    }

    #[test]
    fn the_geometry_step_takes_the_blocks() {
        // `geometry` itself gives what the plain loop gives.
        let src = picture(240, 160, 3, false);
        let p = Params { t_rot: 2.0, crop: [0.1, 0.1, 0.1, 0.1], ..Default::default() };
        let got = super::super::geometry(&src, &p);
        let (w, h) = src.dimensions();
        let [cl, ct, ..] = crop_of(&p);
        let mut want = Rgb32FImage::new(got.width(), got.height());
        resample_plain(&src, &Mapper::new(&p, w, h), &Place { x0: 0, y0: 0, dx: (w as f32 * cl).floor(), dy: (h as f32 * ct).floor() }, &mut want);
        assert_eq!(differ(&got, &want), None);
    }

    /// `cargo test --release time_resample -- --ignored --nocapture`: a 12 MP picture turned by 2 degrees.
    #[test]
    #[ignore]
    fn time_resample() {
        let src = picture(4256, 2832, 1, false);
        let (w, h) = src.dimensions();
        let best = |f: &mut dyn FnMut()| (0..7).map(|_| { let t = std::time::Instant::now(); f(); t.elapsed().as_secs_f64() * 1e3 }).fold(f64::MAX, f64::min);
        let lens = crate::lens::find(&crate::lens::Shot { make: "Sony".into(), lens: "FE 24-70mm F2.8 GM".into(), ..Default::default() }).map(|l| l.name()).unwrap_or_default();
        for (what, p) in [("turned 2 degrees", Params { t_rot: 2.0, ..Default::default() }), ("lens profile", Params { lens, lens_focal: 24.0, lens_f: 2.8, lens_crop: 1.0, ..Default::default() })] {
            let m = Mapper::new(&p, w, h);
            let at = Place { x0: 0, y0: 0, dx: 0.0, dy: 0.0 };
            let mut out = Rgb32FImage::new(w, h);
            eprintln!("{what}: plain {:.1} ms", best(&mut || resample_plain(&src, &m, &at, &mut out)));
            for build in builds() {
                eprintln!("{what}: blocks {build:?} {:.1} ms", best(&mut || { run_with(&src, &m, &at, &mut out, build); }));
            }
        }
    }
}
