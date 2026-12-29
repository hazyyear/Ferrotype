//! The linear stage's per-pixel work 64 pixels at a time: the camera's curve, white balance and exposure, the
//! camera profile, calibration, manual vignetting, the shadow tint and black and white.
//!
//! The plain loop takes one pixel through every step, asking at each whether the step is on. Here a block of
//! pixels is split into red, green and blue lanes and each step that is on runs over the whole block, a plain
//! loop the compiler turns into SIMD. Each value is worked out by the same operations in the same order (the
//! tests compare the bits with the plain loop).

use super::tone_block::Build;
use super::{M3, Params, bw_grey, cam_gain, luma, smooth};
use rayon::prelude::*;

const B: usize = 64;
type Lanes = [f32; B];

/// What the linear stage works out from the settings before it touches a pixel.
pub(super) struct LinearArgs<'a> {
    pub p: &'a Params,
    pub w: usize,
    /// Where this picture starts in the whole output.
    pub off: (usize, usize),
    /// White balance times exposure.
    pub gains: [f32; 3],
    pub cal: M3,
    pub cal_on: bool,
    pub dcp: Option<std::sync::Arc<crate::dcp::Ready>>,
    pub dcp_tone: bool,
    pub cam: Option<&'a [[f32; 2]]>,
    /// The whole output's centre and the square of its half diagonal.
    pub centre: (f32, f32),
    pub r2max: f32,
}

/// The camera's curve, ready for blocks of pixels.
pub(super) struct Cam<'a> {
    cc: &'a [[f32; 2]],
    /// The points' brightness values, and whether they rise (never fall, none of them NaN): then the point a
    /// brightness falls after is found by counting the points below it.
    xs: Vec<f32>,
    rising: bool,
    first: f32,
    last: f32,
}

impl<'a> Cam<'a> {
    /// For a curve of two points or more.
    pub fn new(cc: &'a [[f32; 2]]) -> Cam<'a> {
        let xs: Vec<f32> = cc.iter().map(|q| q[0]).collect();
        let rising = xs.windows(2).all(|p| p[0] <= p[1]);
        let l = cc[cc.len() - 1];
        Cam { cc, xs, rising, first: cc[0][1] / cc[0][0], last: l[1] / l[0] }
    }

    /// `cam_gain` for the brightness of each of a block's first `n` pixels.
    #[inline(always)]
    fn gains(&self, y: &Lanes, n: usize, k: &mut Lanes) {
        let cc = self.cc;
        // A curve that doesn't rise, or a brightness that isn't a number: one by one, as the plain code.
        let numbers = y.iter().fold(true, |ok, v| ok & !v.is_nan());
        if !self.rising || !numbers {
            for l in 0..n {
                k[l] = cam_gain(cc, y[l]);
            }
            return;
        }
        // How many points lie below each brightness: the point it falls before.
        let mut below = [0u32; B];
        for &x in &self.xs {
            for l in 0..B {
                below[l] += (x < y[l]) as u32;
            }
        }
        // The points either side (any two where the brightness is at or below the first or past the last:
        // what they give isn't used).
        let (mut a0, mut a1, mut b0, mut b1) = ([0f32; B], [0f32; B], [0f32; B], [0f32; B]);
        let top = cc.len() - 1;
        for l in 0..B {
            let i = (below[l] as usize).clamp(1, top);
            let (a, b) = (cc[i - 1], cc[i]);
            (a0[l], a1[l], b0[l], b1[l]) = (a[0], a[1], b[0], b[1]);
        }
        let (x0, len) = (cc[0][0], cc.len() as u32);
        for l in 0..B {
            let y = y[l];
            let between = (a1[l] + (b1[l] - a1[l]) * (y - a0[l]) / (b0[l] - a0[l])) / y;
            k[l] = if y <= x0 { self.first } else if below[l] >= len { self.last } else { between };
        }
    }
}

/// Whether column positions can be worked out as 32-bit numbers (they can, short of a picture two thousand
/// million pixels wide).
fn narrow(a: &LinearArgs) -> bool {
    a.w as u64 + a.off.0 as u64 + (B as u64) < i32::MAX as u64
}

/// The per-pixel part of the linear stage, in place.
pub(super) fn run(img: &mut [f32], a: &LinearArgs) {
    run_with(img, a, Build::best())
}

pub(super) fn run_with(img: &mut [f32], a: &LinearArgs, build: Build) {
    let cam = a.cam.map(Cam::new);
    let narrow = narrow(a);
    img.par_chunks_mut(a.w * 3).enumerate().for_each(|(y, row)| match build {
        Build::Plain => row_plain(a, cam.as_ref(), narrow, y, row),
        // SAFETY: `Build::Avx2` is only made where the processor has AVX2.
        #[cfg(target_arch = "x86_64")]
        Build::Avx2 => unsafe { row_avx2(a, cam.as_ref(), narrow, y, row) },
    });
}

/// The camera curve alone, in place: every pixel times `cam_gain` of its brightness.
pub(super) fn cam_only(img: &mut [f32], cc: &[[f32; 2]]) {
    cam_only_with(img, cc, Build::best())
}

pub(super) fn cam_only_with(img: &mut [f32], cc: &[[f32; 2]], build: Build) {
    let cam = Cam::new(cc);
    img.par_chunks_mut(3 * B * 64).for_each(|part| match build {
        Build::Plain => cam_plain(&cam, part),
        // SAFETY: as above.
        #[cfg(target_arch = "x86_64")]
        Build::Avx2 => unsafe { cam_avx2(&cam, part) },
    });
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
fn cam_avx2(cam: &Cam, part: &mut [f32]) {
    cam_body(cam, part)
}

fn cam_plain(cam: &Cam, part: &mut [f32]) {
    cam_body(cam, part)
}

#[inline(always)]
fn cam_body(cam: &Cam, part: &mut [f32]) {
    for px in part.chunks_mut(3 * B) {
        let n = px.len() / 3;
        let (mut r, mut g, mut b) = ([0f32; B], [0f32; B], [0f32; B]);
        split(px, &mut r, &mut g, &mut b);
        let (mut y, mut k) = ([0f32; B], [1f32; B]);
        for l in 0..B {
            y[l] = luma([r[l], g[l], b[l]]);
        }
        cam.gains(&y, n, &mut k);
        for l in 0..B {
            (r[l], g[l], b[l]) = (r[l] * k[l], g[l] * k[l], b[l] * k[l]);
        }
        join(px, &r, &g, &b);
    }
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
fn row_avx2(a: &LinearArgs, cam: Option<&Cam>, narrow: bool, y: usize, row: &mut [f32]) {
    row_body(a, cam, narrow, y, row)
}

fn row_plain(a: &LinearArgs, cam: Option<&Cam>, narrow: bool, y: usize, row: &mut [f32]) {
    row_body(a, cam, narrow, y, row)
}

/// A block of pixels into its red, green and blue lanes (lanes past the end of a short block are left).
#[inline(always)]
fn split(px: &[f32], r: &mut Lanes, g: &mut Lanes, b: &mut Lanes) {
    if let Some(px) = px.as_chunks::<3>().0.first_chunk::<B>() {
        for l in 0..B {
            (r[l], g[l], b[l]) = (px[l][0], px[l][1], px[l][2]);
        }
    } else {
        for (l, c) in px.as_chunks::<3>().0.iter().enumerate() {
            (r[l], g[l], b[l]) = (c[0], c[1], c[2]);
        }
    }
}

/// And back.
#[inline(always)]
fn join(px: &mut [f32], r: &Lanes, g: &Lanes, b: &Lanes) {
    if let Some(px) = px.as_chunks_mut::<3>().0.first_chunk_mut::<B>() {
        for l in 0..B {
            px[l] = [r[l], g[l], b[l]];
        }
    } else {
        for (l, c) in px.as_chunks_mut::<3>().0.iter_mut().enumerate() {
            *c = [r[l], g[l], b[l]];
        }
    }
}

#[inline(always)]
fn row_body(a: &LinearArgs, cam: Option<&Cam>, narrow: bool, y: usize, row: &mut [f32]) {
    let p = a.p;
    let gy = (y + a.off.1) as f32;
    let (cx, cy) = a.centre;
    for (block, px) in row.chunks_mut(3 * B).enumerate() {
        let n = px.len() / 3;
        let (mut r, mut g, mut b) = ([0f32; B], [0f32; B], [0f32; B]);
        split(px, &mut r, &mut g, &mut b);
        // The camera's curve first: it was measured on the RAW as shot, before any of these settings.
        let mut k = [1f32; B];
        if let Some(cam) = cam {
            let mut y = [0f32; B];
            for l in 0..B {
                y[l] = luma([r[l], g[l], b[l]]);
            }
            cam.gains(&y, n, &mut k);
        }
        for l in 0..B {
            (r[l], g[l], b[l]) = (r[l] * a.gains[0] * k[l], g[l] * a.gains[1] * k[l], b[l] * a.gains[2] * k[l]);
        }
        if let Some(d) = &a.dcp {
            for l in 0..n {
                [r[l], g[l], b[l]] = d.apply([r[l], g[l], b[l]], a.dcp_tone);
            }
        }
        if a.cal_on {
            // `mul(&cal, c)`, written out (as a call it is not turned into SIMD).
            let m = a.cal;
            for l in 0..B {
                let c = [r[l], g[l], b[l]];
                r[l] = m[0][0] * c[0] + m[0][1] * c[1] + m[0][2] * c[2];
                g[l] = m[1][0] * c[0] + m[1][1] * c[1] + m[1][2] * c[2];
                b[l] = m[2][0] * c[0] + m[2][1] * c[1] + m[2][2] * c[2];
            }
        }
        if p.o_vig != 0.0 {
            // Positions are in whole-output pixels.
            let mut gx = [0f32; B];
            if narrow {
                for l in 0..B {
                    gx[l] = ((block * B + l) as i32 + a.off.0 as i32) as f32;
                }
            } else {
                for l in 0..B {
                    gx[l] = (block * B + l + a.off.0) as f32;
                }
            }
            for l in 0..B {
                let r2 = ((gx[l] - cx).powi(2) + (gy - cy).powi(2)) / a.r2max;
                let f = 1.0 + p.o_vig / 100.0 * r2;
                (r[l], g[l], b[l]) = (r[l] * f, g[l] * f, b[l] * f);
            }
        }
        if p.cal_sh != 0.0 {
            for l in 0..B {
                let s = (1.0 - smooth(0.0, 0.18, luma([r[l], g[l], b[l]]))) * p.cal_sh / 100.0 * 0.02;
                g[l] += s;
            }
        }
        if p.bw {
            for l in 0..n {
                let v = bw_grey([r[l], g[l], b[l]], &p.bw_mix);
                (r[l], g[l], b[l]) = (v, v, v);
            }
        }
        // Negative channels are colours outside sRGB (kept for wide-gamut exports); negative light isn't.
        for l in 0..B {
            if luma([r[l], g[l], b[l]]) < 0.0 {
                (r[l], g[l], b[l]) = (0.0, 0.0, 0.0);
            }
        }
        join(px, &r, &g, &b);
    }
}

#[cfg(test)]
mod tests {
    use super::super::{mul, px3_mut, wb_gains};
    use super::*;

    /// The linear stage's loop as it was: one pixel through every step.
    fn run_plain(img: &mut [f32], a: &LinearArgs) {
        let (p, w, (x0, y0), gains, cal, cal_on, dcp, dcp_tone, cam, (cx, cy), r2max) = (a.p, a.w, a.off, a.gains, a.cal, a.cal_on, &a.dcp, a.dcp_tone, a.cam, a.centre, a.r2max);
        img.chunks_mut(w * 3).enumerate().for_each(|(y, row)| {
            for (x, px) in px3_mut(row).iter_mut().enumerate() {
                let (gx, gy) = ((x + x0) as f32, (y + y0) as f32);
                // The camera's curve first: it was measured on the RAW as shot, before any of these settings.
                let k = cam.map_or(1.0, |cc| cam_gain(cc, luma(*px)));
                let mut c = [px[0] * gains[0] * k, px[1] * gains[1] * k, px[2] * gains[2] * k];
                if let Some(d) = &dcp {
                    c = d.apply(c, dcp_tone);
                }
                if cal_on {
                    c = mul(&cal, c);
                }
                if p.o_vig != 0.0 {
                    let r2 = ((gx - cx).powi(2) + (gy - cy).powi(2)) / r2max;
                    c = c.map(|v| v * (1.0 + p.o_vig / 100.0 * r2));
                }
                if p.cal_sh != 0.0 {
                    let s = (1.0 - smooth(0.0, 0.18, luma(c))) * p.cal_sh / 100.0 * 0.02;
                    c[1] += s;
                }
                if p.bw {
                    c = [bw_grey(c, &p.bw_mix); 3];
                }
                // Negative channels are colours outside sRGB (kept for wide-gamut exports); negative light isn't.
                *px = if luma(c) < 0.0 { [0.0; 3] } else { c };
            }
        });
    }

    struct Rng(u32);
    impl Rng {
        fn next(&mut self) -> f32 {
            self.0 = self.0.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (self.0 >> 8) as f32 / (1u32 << 24) as f32
        }
    }

    /// A picture: ordinary values, or with values no picture should hold mixed in (never NaN where `nan` is
    /// off: the camera curve of the plain code stops the program on one).
    fn picture(w: usize, h: usize, seed: u32, odd: bool, nan: bool) -> Vec<f32> {
        let mut r = Rng(seed);
        (0..w * h * 3).map(|i| {
            let v = r.next() * r.next() * 1.6;
            if !odd { return v; }
            match i % 53 { 0 => -0.3, 1 => 0.0, 2 => -0.0, 3 => 1e30, 4 => 1e-30, 5 => f32::INFINITY, 6 if nan => f32::NAN, 7 => -1e-3, _ => v }
        }).collect()
    }

    fn differ(a: &[f32], b: &[f32]) -> Option<usize> {
        (0..a.len()).find(|&i| a[i].to_bits() != b[i].to_bits() && !(a[i].is_nan() && b[i].is_nan()))
    }

    fn builds() -> Vec<Build> {
        let mut b = vec![Build::Plain];
        if Build::best() != Build::Plain {
            b.push(Build::best());
        }
        b
    }

    /// A camera curve like the ones `match_curve` makes: rising, steeper in the shadows.
    fn curve(points: usize) -> Vec<[f32; 2]> {
        (0..points).map(|i| {
            let x = 0.002 + 0.9 * (i as f32 / (points - 1) as f32).powi(2);
            [x, x.powf(0.6) * 0.95]
        }).collect()
    }

    fn args<'a>(p: &'a Params, w: usize, h: usize, off: (usize, usize), cam: Option<&'a [[f32; 2]]>, cal_on: bool) -> LinearArgs<'a> {
        let ev = 2f32.powf(p.exposure);
        let (cx, cy) = ((w + 2 * off.0) as f32 / 2.0, (h + 2 * off.1) as f32 / 2.0);
        LinearArgs { p, w, off, gains: wb_gains(p.temp, p.tint).map(|g| g * ev), cal: [[1.1, -0.2, 0.1], [0.05, 0.9, 0.05], [-0.3, 0.2, 1.1]], cal_on, dcp: None, dcp_tone: false, cam, centre: (cx, cy), r2max: cx * cx + cy * cy }
    }

    #[test]
    fn blocks_have_the_same_bits_as_one_pixel_at_a_time() {
        let d = Params::default();
        let (short, long, flat) = (curve(8), curve(65), vec![[0.1, 0.2], [0.1, 0.2], [0.5, 0.6], [0.5, 0.7]]);
        // Not rising: the plain code's search still gives something, and so must this.
        let falling = vec![[0.5, 0.6], [0.1, 0.2], [0.3, 0.3]];
        let cases: Vec<(&str, Params, Option<&[[f32; 2]]>, bool)> = vec![
            ("nothing on", d.clone(), None, false),
            ("white balance and exposure", Params { temp: 4200.0, tint: 30.0, exposure: 1.3, ..d.clone() }, None, false),
            ("camera curve, few points", d.clone(), Some(&short), false),
            ("camera curve, many points", Params { exposure: -0.7, ..d.clone() }, Some(&long), false),
            ("camera curve with repeated points", d.clone(), Some(&flat), false),
            ("camera curve that falls", d.clone(), Some(&falling), false),
            ("calibration", d.clone(), None, true),
            ("vignetting", Params { o_vig: 60.0, ..d.clone() }, None, false),
            ("vignetting the other way", Params { o_vig: -100.0, ..d.clone() }, None, false),
            ("shadow tint", Params { cal_sh: 80.0, ..d.clone() }, None, false),
            ("black and white", Params { bw: true, ..d.clone() }, None, false),
            ("black and white with a mix", Params { bw: true, bw_mix: [40.0, -30.0, 10.0, 0.0, 80.0, -100.0, 20.0, 5.0], ..d.clone() }, None, false),
            ("everything", Params { temp: 7400.0, tint: -20.0, exposure: 0.4, o_vig: -35.0, cal_sh: -60.0, bw: true, bw_mix: [10.0; 8], ..d.clone() }, Some(&long), true),
            ("everything in colour", Params { temp: 3100.0, exposure: 2.0, o_vig: 85.0, cal_sh: 100.0, ..d.clone() }, Some(&short), true),
        ];
        let mut black = 0;
        for (w, h, off) in [(64, 3, (0, 0)), (65, 2, (0, 0)), (1, 1, (0, 0)), (130, 5, (37, 11)), (200, 4, (5000, 3000)), (63, 2, (1, 0))] {
            for odd in [false, true] {
                for (what, p, cam, cal_on) in &cases {
                    // NaN only without a camera curve: with one, the plain code stops the program.
                    let img = picture(w, h, (w * 7 + h) as u32, odd, cam.is_none());
                    let a = args(p, w, h, off, *cam, *cal_on);
                    let mut want = img.clone();
                    run_plain(&mut want, &a);
                    black += want.as_chunks::<3>().0.iter().zip(img.as_chunks::<3>().0).filter(|(o, i)| **o == [0.0; 3] && **i != [0.0; 3]).count();
                    for build in builds() {
                        let mut got = img.clone();
                        run_with(&mut got, &a, build);
                        if let Some(i) = differ(&got, &want) {
                            panic!("{what}, {w}x{h} at {off:?}, odd values {odd}, {build:?}: value {i} is {} for {} (from {})", got[i], want[i], img[i]);
                        }
                    }
                }
            }
        }
        assert!(black > 100, "some pixels should come out black (negative light), got {black}");
    }

    #[test]
    fn the_camera_curve_alone_has_the_same_bits() {
        for cc in [curve(8), curve(33), curve(65), vec![[0.1, 0.2], [0.1, 0.2], [0.5, 0.6]], vec![[0.5, 0.6], [0.1, 0.2], [0.3, 0.3]], vec![[0.0, 0.0], [1.0, 1.0]]] {
            for (w, h) in [(64, 64), (100, 37), (1, 1), (4099, 3)] {
                for odd in [false, true] {
                    let img = picture(w, h, 5, odd, false);
                    let mut want = img.clone();
                    px3_mut(&mut want).iter_mut().for_each(|c| {
                        let k = cam_gain(&cc, luma(*c));
                        *c = c.map(|v| v * k);
                    });
                    for build in builds() {
                        let mut got = img.clone();
                        cam_only_with(&mut got, &cc, build);
                        assert_eq!(differ(&got, &want), None, "{} points, {w}x{h}, odd {odd}, {build:?}", cc.len());
                    }
                }
            }
        }
    }

    #[test]
    fn every_place_on_the_curve_matches() {
        // Brightness values at, just below and just above every point of a curve, and far outside it. Curves
        // with points close together, far apart, and with the same brightness twice (also as the first point):
        // exactly on a repeated point, which side counts decides between two different answers.
        let curves = [
            curve(65),
            vec![[0.1, 0.2], [0.1, 0.2], [0.5, 0.6], [0.5, 0.7]],
            vec![[0.001, 0.0137], [0.0123, 0.0789], [0.2, 0.5123], [0.9, 0.97]],
            vec![[0.3, 0.2], [0.3, 0.4], [0.3, 0.5], [0.7, 0.9], [0.7, 0.6]],
            vec![[0.0, 0.0], [1.0, 1.0]],
        ];
        let mut tried = 0;
        for cc in &curves {
            let cam = Cam::new(cc);
            assert!(cam.rising);
            let mut ys: Vec<f32> = vec![0.0, -0.0, -1.0, 1e-30, 5.0, 1e30, f32::INFINITY, f32::MIN_POSITIVE];
            for q in cc {
                ys.extend([q[0], f32::from_bits(q[0].to_bits().saturating_sub(1)), f32::from_bits(q[0].to_bits() + 1), q[0] * 1.01]);
            }
            for part in ys.chunks(B) {
                let (mut y, mut k) = ([0.3f32; B], [0f32; B]);
                y[..part.len()].copy_from_slice(part);
                cam.gains(&y, B, &mut k);
                for l in 0..part.len() {
                    let want = cam_gain(cc, y[l]);
                    assert!(k[l].to_bits() == want.to_bits() || (k[l].is_nan() && want.is_nan()), "{} points, brightness {}: {} for {want}", cc.len(), y[l], k[l]);
                    tried += 1;
                }
            }
        }
        assert!(tried > 300);
    }

    /// `cargo test --release time_linear -- --ignored --nocapture`: 12 MP.
    #[test]
    #[ignore]
    fn time_linear() {
        let (w, h) = (4256, 2832);
        let img = picture(w, h, 1, false, false);
        let best = |f: &mut dyn FnMut()| (0..7).map(|_| { let t = std::time::Instant::now(); f(); t.elapsed().as_secs_f64() * 1e3 }).fold(f64::MAX, f64::min);
        let d = Params::default();
        let long = curve(40);
        for (what, p, cam, cal_on) in [
            ("exposure only", Params { exposure: 0.3, ..d.clone() }, None, false),
            ("camera curve", d.clone(), Some(&long[..]), false),
            ("curve, calibration, vignetting, shadow tint", Params { exposure: 0.3, o_vig: 30.0, cal_sh: 40.0, ..d.clone() }, Some(&long[..]), true),
            ("black and white mix", Params { bw: true, bw_mix: [10.0; 8], ..d.clone() }, None, false),
            ("calibration", d.clone(), None, true),
            ("vignetting", Params { o_vig: 30.0, ..d.clone() }, None, false),
            ("shadow tint", Params { cal_sh: 40.0, ..d.clone() }, None, false),
        ] {
            let a = args(&p, w, h, (0, 0), cam, cal_on);
            let mut buf = img.clone();
            let plain = best(&mut || { buf.copy_from_slice(&img); buf.par_chunks_mut(w * 3 * 16).enumerate().for_each(|(i, part)| run_plain(part, &LinearArgs { off: (0, i * 16), dcp: None, ..args(&p, w, h, (0, 0), cam, cal_on) })); });
            let copy = best(&mut || buf.copy_from_slice(&img));
            eprint!("{what}: plain {:.1} ms", plain - copy);
            for build in builds() {
                eprint!(", blocks {build:?} {:.1} ms", best(&mut || { buf.copy_from_slice(&img); run_with(&mut buf, &a, build); }) - copy);
            }
            eprintln!();
        }
    }
}
