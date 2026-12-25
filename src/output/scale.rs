//! `image::imageops::resize(.., FilterType::CatmullRom)` for a float RGB picture, on every core.
//!
//! The same arithmetic in the same order for every number, so the same picture to the last bit (the tests hold it
//! to `image`'s over many sizes). `image` works through one pixel at a time on one core, with a fourth channel
//! that an RGB picture throws away.
use image::Rgb32FImage;
use rayon::prelude::*;

/// `image` 0.25's Catmull-Rom spline (`bc_cubic_spline(x, 0.0, 0.5)`), operation for operation.
#[inline]
fn catmull(x: f32) -> f32 {
    let (b, c) = (0.0f32, 0.5f32);
    let a = x.abs();
    let k = if a < 1.0 {
        (12.0 - 9.0 * b - 6.0 * c) * a.powi(3) + (-18.0 + 12.0 * b + 6.0 * c) * a.powi(2) + (6.0 - 2.0 * b)
    } else if a < 2.0 {
        (-b - 6.0 * c) * a.powi(3) + (6.0 * b + 30.0 * c) * a.powi(2) + (-12.0 * b - 48.0 * c) * a + (8.0 * b + 24.0 * c)
    } else {
        0.0
    };
    k / 6.0
}

/// `image`'s `clamp`: what is not a number stays so.
#[inline]
fn clamp<N: PartialOrd>(a: N, min: N, max: N) -> N {
    if a < min {
        min
    } else if a > max {
        max
    } else {
        a
    }
}

/// For each place along the new side: the first old place that counts, and where its weights are in `ws`.
struct Taps {
    left: Vec<usize>,
    at: Vec<usize>,
    ws: Vec<f32>,
}

impl Taps {
    /// As `image`'s `vertical_sample` and `horizontal_sample` work them out (both the same way).
    fn new(from: u32, to: u32) -> Taps {
        let ratio = from as f32 / to as f32;
        let sratio = if ratio < 1.0 { 1.0 } else { ratio };
        let src_support = 2.0 * sratio;
        let mut t = Taps { left: Vec::with_capacity(to as usize), at: Vec::with_capacity(to as usize + 1), ws: vec![] };
        for out in 0..to {
            let input = (out as f32 + 0.5) * ratio;
            let left = (input - src_support).floor() as i64;
            let left = clamp(left, 0, i64::from(from) - 1) as u32;
            let right = (input + src_support).ceil() as i64;
            let right = clamp(right, i64::from(left) + 1, i64::from(from)) as u32;
            let input = input - 0.5;
            let start = t.ws.len();
            let mut sum = 0.0;
            for i in left..right {
                let w = catmull((i as f32 - input) / sratio);
                t.ws.push(w);
                sum += w;
            }
            for w in &mut t.ws[start..] {
                *w /= sum;
            }
            t.left.push(left as usize);
            t.at.push(start);
        }
        t.at.push(t.ws.len());
        t
    }

    fn of(&self, i: usize) -> (usize, &[f32]) {
        (self.left[i], &self.ws[self.at[i]..self.at[i + 1]])
    }
}

/// `image::imageops::resize(img, nw, nh, FilterType::CatmullRom)`.
pub fn catmull_rom(img: &Rgb32FImage, nw: u32, nh: u32) -> Rgb32FImage {
    let (w, h) = img.dimensions();
    if w == 0 || h == 0 || nw == 0 || nh == 0 {
        return image::imageops::resize(img, nw, nh, image::imageops::FilterType::CatmullRom);
    }
    if (nw, nh) == (w, h) {
        return img.clone(); // as `image` does: a copy, with nothing held to 0..1
    }
    let (w, h, nw, nh) = (w as usize, h as usize, nw as usize, nh as usize);
    let src: &[f32] = img.as_raw();
    // Down the columns first, as `image` does: every new row is old rows added up, each times its weight.
    let rows = Taps::new(h as u32, nh as u32);
    let mut tall = vec![0f32; w * 3 * nh];
    tall.par_chunks_mut(w * 3).enumerate().for_each(|(y, out)| {
        let (top, ws) = rows.of(y);
        for (i, k) in ws.iter().enumerate() {
            let from = &src[(top + i) * w * 3..(top + i + 1) * w * 3];
            if i == 0 {
                // The sum starts from 0. Written without a look at what is there: fresh memory that is read
                // before it is written is paid for twice.
                for (o, v) in out.iter_mut().zip(from) {
                    *o = 0.0 + *v * *k;
                }
            } else {
                for (o, v) in out.iter_mut().zip(from) {
                    *o += *v * *k;
                }
            }
        }
    });
    // Then along the rows, and into 0..1.
    let cols = Taps::new(w as u32, nw as u32);
    let mut out = vec![0f32; nw * 3 * nh];
    out.par_chunks_mut(nw * 3).zip(tall.par_chunks(w * 3)).for_each(|(out, from)| {
        for (x, px) in out.chunks_exact_mut(3).enumerate() {
            let (left, ws) = cols.of(x);
            let mut t = [0f32; 3];
            for (k, v) in ws.iter().zip(from[left * 3..].chunks_exact(3)) {
                t[0] += v[0] * *k;
                t[1] += v[1] * *k;
                t[2] += v[2] * *k;
            }
            px[0] = clamp(t[0], 0.0, 1.0);
            px[1] = clamp(t[1], 0.0, 1.0);
            px[2] = clamp(t[2], 0.0, 1.0);
        }
    });
    Rgb32FImage::from_raw(nw as u32, nh as u32, out).unwrap()
}

/// `out`, all of one colour, with `top` laid over it at (x, y), which may be off any edge: `Rgb32FImage::from_pixel`
/// and `image::imageops::replace`, row by row on every core.
pub fn laid_on(w: u32, h: u32, colour: [f32; 3], top: &Rgb32FImage, x: i64, y: i64) -> Rgb32FImage {
    let (tw, th) = (i64::from(top.width()), i64::from(top.height()));
    let (w_, h_) = (i64::from(w), i64::from(h));
    // The part of the canvas that `top` covers.
    let (x0, x1, y0, y1) = (x.clamp(0, w_), (x + tw).clamp(0, w_), y.clamp(0, h_), (y + th).clamp(0, h_));
    let mut out = vec![0f32; w as usize * h as usize * 3];
    if w == 0 || h == 0 {
        return Rgb32FImage::from_raw(w, h, out).unwrap();
    }
    let from: &[f32] = top.as_raw();
    out.par_chunks_mut(w as usize * 3).enumerate().for_each(|(row, o)| {
        for px in o.chunks_exact_mut(3) {
            px.copy_from_slice(&colour);
        }
        let row = row as i64;
        if row >= y0 && row < y1 && x1 > x0 {
            let s = ((row - y) * tw + (x0 - x)) as usize * 3;
            let n = (x1 - x0) as usize * 3;
            o[x0 as usize * 3..x0 as usize * 3 + n].copy_from_slice(&from[s..s + n]);
        }
    });
    Rgb32FImage::from_raw(w, h, out).unwrap()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rng(seed: u64) -> impl FnMut() -> f32 {
        let mut s = seed | 1;
        move || {
            s ^= s << 13;
            s ^= s >> 7;
            s ^= s << 17;
            (s >> 40) as f32 / (1u64 << 24) as f32
        }
    }

    fn bits(i: &Rgb32FImage) -> Vec<u32> {
        i.as_raw().iter().map(|v| v.to_bits()).collect()
    }

    /// A picture with values below 0 and above 1 (a wide-gamut render holds them), zeros of both signs, flat
    /// parts and noise.
    fn picture(w: u32, h: u32, seed: u64) -> Rgb32FImage {
        let mut r = rng(seed);
        Rgb32FImage::from_fn(w, h, |x, y| {
            let n = r();
            let v = match (x / 5 + y / 3) % 6 {
                0 => 0.0,
                1 => -0.0,
                2 => n * 1.6 - 0.3,
                3 => 1.0,
                4 => (x as f32 * 0.37).sin() * 0.5 + 0.5,
                _ => n,
            };
            image::Rgb([v, n * n, 1.2 - v])
        })
    }

    #[test]
    fn a_picture_is_resized_to_the_same_bits_as_by_the_image_crate() {
        let sizes = [(37u32, 23u32), (64, 48), (1, 9), (9, 1), (2, 2), (130, 71)];
        let to = [(37u32, 23u32), (1, 1), (5, 3), (36, 22), (38, 24), (74, 46), (111, 70), (200, 11), (11, 200), (64, 48), (63, 47), (13, 97), (300, 2)];
        let mut held = 0;
        for (n, (w, h)) in sizes.into_iter().enumerate() {
            let img = picture(w, h, 91 + n as u64);
            for (nw, nh) in to {
                let (ours, theirs) = (catmull_rom(&img, nw, nh), image::imageops::resize(&img, nw, nh, image::imageops::FilterType::CatmullRom));
                assert_eq!(ours.dimensions(), theirs.dimensions());
                assert!(bits(&ours) == bits(&theirs), "{w}x{h} to {nw}x{nh}");
                held += ours.as_raw().iter().zip(img.as_raw()).filter(|(a, b)| a != b).count();
            }
        }
        assert!(held > 10_000);
        // Nothing to resize from, or to.
        for (w, h, nw, nh) in [(0u32, 0u32, 4u32, 4u32), (4, 4, 0, 3), (4, 4, 3, 0), (4, 4, 0, 0)] {
            let img = Rgb32FImage::from_pixel(w, h, image::Rgb([0.4; 3]));
            let (ours, theirs) = (catmull_rom(&img, nw, nh), image::imageops::resize(&img, nw, nh, image::imageops::FilterType::CatmullRom));
            assert_eq!((ours.dimensions(), bits(&ours)), (theirs.dimensions(), bits(&theirs)));
        }
    }

    #[test]
    fn what_is_not_a_number_stays_where_it_was() {
        let mut img = picture(40, 30, 5);
        img.put_pixel(17, 11, image::Rgb([f32::NAN, 0.5, f32::INFINITY]));
        let (ours, theirs) = (catmull_rom(&img, 55, 41), image::imageops::resize(&img, 55, 41, image::imageops::FilterType::CatmullRom));
        let mut odd = 0;
        for (a, b) in ours.as_raw().iter().zip(theirs.as_raw()) {
            assert!(a.to_bits() == b.to_bits() || (a.is_nan() && b.is_nan()));
            odd += a.is_nan() as usize;
        }
        assert!(odd > 0);
    }

    #[test]
    fn a_picture_is_laid_on_a_canvas_as_by_the_image_crate() {
        let top = picture(40, 30, 3);
        for (w, h) in [(60u32, 50u32), (40, 30), (20, 10), (1, 1), (0, 5), (100, 4)] {
            for (x, y) in [(0i64, 0i64), (10, 10), (-10, -7), (30, -20), (-45, 3), (70, 70), (3, 49), (59, 0), (-39, -29), (-40, 0)] {
                let ours = laid_on(w, h, [1.0, 0.25, 0.0], &top, x, y);
                let mut theirs = Rgb32FImage::from_pixel(w, h, image::Rgb([1.0, 0.25, 0.0]));
                image::imageops::replace(&mut theirs, &top, x, y);
                assert!(ours.dimensions() == theirs.dimensions() && bits(&ours) == bits(&theirs), "{w}x{h} at {x},{y}");
            }
        }
    }
}
