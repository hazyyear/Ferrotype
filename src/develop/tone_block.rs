//! The tone stage's work on the CPU, 64 pixels at a time.
//!
//! Each step is a short loop over the block with no branch and no call in it, so the compiler turns it into SIMD
//! instructions that handle 4 pixels at once (8 where the processor has AVX2: the row function is compiled a
//! second time for it). A SIMD divide of 4 or 8 values takes about as long as a single one, and this stage
//! divides some thirty times a pixel, so this is several times faster than a pixel at a time.
//!
//! The arithmetic is the same, operation for operation, as the plain per-pixel code (kept as `tone_reference`
//! for the tests, which compare the two bit for bit): the same expressions in the same order, only with what is
//! the same for every pixel worked out beforehand, table lookups moved into loops of their own, and choices
//! written as selects. Where a step takes a shortcut that only holds for ordinary values (a float-to-integer
//! conversion without the range check, a hue known to be within 0 to 360), it first checks that the values are
//! ordinary and otherwise does those pixels the plain way.

use super::*;

/// Pixels in a block.
const B: usize = 64;
type Lanes = [f32; B];

/// `smooth` between fixed edges: `a` and `b - a`.
#[derive(Clone, Copy)]
pub(super) struct Smooth(f32, f32);

impl Smooth {
    pub fn new(a: f32, b: f32) -> Smooth {
        Smooth(a, b - a)
    }

    #[inline(always)]
    pub fn at(self, x: f32) -> f32 {
        let t = ((x - self.0) / self.1).clamp(0.0, 1.0);
        t * t * (3.0 - 2.0 * t)
    }
}

/// `bump`.
#[inline(always)]
fn bump_at(x: f32, center: f32, width: f32) -> f32 {
    let t = (x - center) / width;
    let u = (1.0 - t * t).max(0.0);
    u * u
}

/// The hue `rgb_to_hsv` gives, with its one division written once.
#[inline(always)]
pub(super) fn hue_of(r: f32, g: f32, b: f32) -> f32 {
    let (mx, mn) = (r.max(g).max(b), r.min(g).min(b));
    let d = mx - mn;
    let (red, green) = (mx == r, mx == g);
    let q = (if red { g - b } else if green { b - r } else { r - g }) / d;
    let h = 60.0 * if red { if q < 0.0 { q + 6.0 } else { q } } else if green { q + 2.0 } else { q + 4.0 };
    if d <= 1e-6 { 0.0 } else { h }
}

#[inline(always)]
fn luma3(r: f32, g: f32, b: f32) -> f32 {
    0.2126 * r + 0.7152 * g + 0.0722 * b
}

/// Which build of the row function to run.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) enum Build {
    /// For any processor.
    Plain,
    /// For one with AVX2.
    #[cfg(target_arch = "x86_64")]
    Avx2,
}

impl Build {
    /// The fastest one this processor runs.
    pub fn best() -> Build {
        #[cfg(target_arch = "x86_64")]
        if is_x86_feature_detected!("avx2") {
            return Build::Avx2;
        }
        Build::Plain
    }
}

/// The tone stage on the CPU: every row of `img`, in place.
pub(super) fn run(img: &mut [f32], a: &ToneArgs) {
    run_with(img, a, Build::best())
}

pub(super) fn run_with(img: &mut [f32], a: &ToneArgs, build: Build) {
    let t = Tone::new(a);
    img.par_chunks_mut(a.w * 3).enumerate().for_each(|(y, row)| match build {
        Build::Plain => t.row(y, row),
        // SAFETY: `Build::Avx2` is only made when the processor has it (`best`, and the tests check).
        #[cfg(target_arch = "x86_64")]
        Build::Avx2 => unsafe { t.row_avx2(y, row) },
    });
}

/// The settings, and everything worked out from them once for a picture.
struct Tone<'a> {
    a: &'a ToneArgs<'a>,
    srgb: &'static [f32; 4097],
    // Tone.
    bk: f32,
    wh_bk: f32,
    k_hi: f32,
    k_sh: f32,
    k_con: f32,
    toe: (f32, f32),
    curve: [f32; 4],
    // Mixer: for each band its centre, its span to the next centre, its three settings and the next band's.
    bands: [[f32; 8]; 8],
    // Grading: each zone's colour with its luminance added.
    zones: [[f32; 3]; 4],
    // Vignette: per column, the horizontal distance squared (or raised to the roundness power).
    vig_x: Vec<f32>,
    vig_pe: f32,
    vig_ay: f32,
    vig_den: f32,
    vig_edge: Smooth,
    // Grain: per column, its place in the noise, and whether every place is small enough to convert unchecked.
    grain_x: Vec<f32>,
    grain_small: bool,
}

/// A place in the grain's noise that can be turned into a whole number without a range check.
fn small(v: f32) -> bool {
    v.abs() < 1e9
}

impl<'a> Tone<'a> {
    fn new(a: &'a ToneArgs<'a>) -> Tone<'a> {
        let p = a.p;
        let (w, (x0, _), (big_w, big_h)) = (a.w, a.off, a.full);
        let cx = big_w / 2.0;
        let bk = -p.blacks / 100.0 * 0.08;
        let wh = 1.0 - p.whites / 100.0 * 0.2;
        let bands = std::array::from_fn(|i| {
            let j = (i + 1) % 8;
            [HUE_CENTERS[i], BAND_SPAN[i].1, p.hsl[i][0], p.hsl[i][1], p.hsl[i][2], p.hsl[j][0], p.hsl[j][1], p.hsl[j][2]]
        });
        let zones = std::array::from_fn(|z| {
            let lum = p.grade[z][2] / 100.0 * 0.2;
            [0, 1, 2].map(|j| a.grade_cols[z][j] + lum)
        });
        // The vignette's shape (roundness: -100 rounded rectangle, 0 ellipse fitting the frame, +100 circle).
        // Its horizontal part is the same down a column. One block more than the picture is wide, so that a
        // row's last block can read a whole block.
        let vr_round = p.vig_round / 100.0;
        let t = vr_round.max(0.0);
        let (ax, ay) = (1.0 + t * (big_w / big_h - 1.0).max(0.0), 1.0 + t * (big_h / big_w - 1.0).max(0.0));
        let pe = 2.0 - vr_round.min(0.0) * 4.0;
        let vig_x = if p.vig != 0.0 {
            (0..w + B).map(|x| {
                let nx = ((x + x0) as f32 - cx) / cx;
                let ex = nx * ax / ax.max(ay);
                if pe == 2.0 { ex * ex } else { fpow(ex.abs(), pe) }
            }).collect()
        } else {
            vec![]
        };
        let start = p.vig_mid / 100.0 * 0.9;
        let grain_x: Vec<f32> = if a.classic_gr > 0.0 { (0..w + B).map(|x| (x + x0) as f32 / a.grain_px).collect() } else { vec![] };
        let grain_small = grain_x.iter().all(|x| small(*x) && small(x * 2.3 + 17.0));
        Tone {
            a,
            srgb: crate::load::srgb_table(),
            bk,
            wh_bk: wh - bk,
            k_hi: p.highlights / 100.0 * 0.22,
            k_sh: p.shadows / 100.0 * 0.22,
            k_con: p.contrast / 100.0,
            toe: shadow_toe(p.shadows),
            curve: curve_amounts(p).map(|c| c / 100.0),
            bands,
            zones,
            vig_x,
            vig_pe: pe,
            vig_ay: ay,
            vig_den: ax.max(ay),
            vig_edge: Smooth::new(start, start + 0.05 + p.vig_fea / 100.0 * 0.6),
            grain_x,
            grain_small,
        }
    }

    /// `row` compiled for a processor with AVX2.
    #[cfg(target_arch = "x86_64")]
    #[target_feature(enable = "avx2")]
    fn row_avx2(&self, y: usize, row: &mut [f32]) {
        self.row(y, row)
    }

    /// Row `y` of the picture (`row` holds its pixels), in place.
    #[inline(always)]
    fn row(&self, y: usize, row: &mut [f32]) {
        let (a, p) = (self.a, self.a.p);
        let gy = (y + a.off.1) as f32;
        let (mut r, mut g, mut b) = ([0f32; B], [0f32; B], [0f32; B]);
        let (mut t1, mut t2) = ([0f32; B], [0f32; B]);
        for (bi, block) in row.chunks_mut(B * 3).enumerate() {
            let n = block.len() / 3;
            let xs = bi * B;
            let i0 = y * a.w + xs;
            // The block's pixels as three planes. A short last block is filled up with its last pixel, so
            // that every step works on whole blocks of ordinary values.
            let px = px3(block);
            if n == B {
                for k in 0..B {
                    (r[k], g[k], b[k]) = (px[k][0], px[k][1], px[k][2]);
                }
            } else {
                for k in 0..B {
                    let q = px[k.min(n - 1)];
                    (r[k], g[k], b[k]) = (q[0], q[1], q[2]);
                }
            }
            if let Some(hz) = a.haze {
                let hz = lanes(hz, i0, n);
                let s = (p.dehaze / 100.0 * 0.9).clamp(-0.9, 0.9);
                for ch in [&mut r, &mut g, &mut b] {
                    if s > 0.0 {
                        for k in 0..B {
                            ch[k] = {
                                let h = hz[k].min(1.0);
                                ((ch[k] - s * h) / (1.0 - s * h)).max(0.0)
                            };
                        }
                    } else {
                        for v in ch.iter_mut() {
                            *v = *v + (-s) * 0.25 * (0.6 - *v).max(0.0);
                        }
                    }
                }
            }
            // Tone on luminance, colour ratios preserved (skipped when it would change nothing).
            if a.tone_on {
                // t1 = luminance before, t2 = perceptual, then toned, then back to linear.
                for k in 0..B {
                    t1[k] = luma3(r[k], g[k], b[k]);
                    t2[k] = t1[k].max(0.0);
                }
                fpow_lanes(&mut t2, 1.0 / 2.2);
                if let Some(big) = a.big {
                    let (lp, big) = (lanes(a.lp, i0, n), lanes(big, i0, n));
                    let k_clar = p.clarity / 100.0 * 0.6;
                    for k in 0..B {
                        let midw = bump_at(t2[k], 0.5, 0.6);
                        t2[k] += k_clar * (lp[k] - big[k]) * midw;
                    }
                }
                if let Some(small) = a.small {
                    let (lp, small) = (lanes(a.lp, i0, n), lanes(small, i0, n));
                    let k_tex = p.texture / 100.0 * 1.2;
                    for k in 0..B {
                        t2[k] += k_tex * (lp[k] - small[k]);
                    }
                }
                self.tone(&mut t2);
                fpow_lanes(&mut t2, 2.2);
                for k in 0..B {
                    let (y0, y1) = (t1[k], t2[k]);
                    let lit = y0 > 1e-6;
                    r[k] = if lit { r[k] * y1 / y0 } else { y1 };
                    g[k] = if lit { g[k] * y1 / y0 } else { y1 };
                    b[k] = if lit { b[k] * y1 / y0 } else { y1 };
                }
            }
            // Saturation / vibrance.
            if a.sat_on {
                let (k_sat, k_vib, k_dh) = (1.0 + p.saturation / 100.0, p.vibrance / 100.0, p.dehaze / 400.0);
                for k in 0..B {
                    let yl = luma3(r[k], g[k], b[k]);
                    // `hsv_sat`.
                    let (mx, mn) = (r[k].max(g[k]).max(b[k]), r[k].min(g[k]).min(b[k]));
                    let sat = (mx - mn) / mx;
                    let sat0 = (if mx <= 1e-6 { 0.0 } else { sat }).min(1.0);
                    let kk = k_sat + k_vib * (1.0 - sat0) + k_dh;
                    (r[k], g[k], b[k]) = (yl + (r[k] - yl) * kk, yl + (g[k] - yl) * kk, yl + (b[k] - yl) * kk);
                }
            }
            self.display(&mut r, &mut g, &mut b, &mut t1, &mut t2);
            if a.grade_on {
                // t1 = shadow weight, t2 = highlight weight.
                let (mid, rest) = (a.mid, 1.0 - a.mid);
                for k in 0..B {
                    let le = luma3(r[k], g[k], b[k]).clamp(0.0, 1.0);
                    t1[k] = (1.0 - le / mid).clamp(0.0, 1.0);
                    t2[k] = ((le - mid) / rest).clamp(0.0, 1.0);
                }
                fpow_lanes(&mut t1, a.g_exp);
                fpow_lanes(&mut t2, a.g_exp);
                let z = &self.zones;
                for k in 0..B {
                    let (ws, wh) = (t1[k], t2[k]);
                    let wm = (1.0 - ws - wh).max(0.0);
                    r[k] = r[k] + ws * z[0][0] + wm * z[1][0] + wh * z[2][0] + 1.0 * z[3][0];
                    g[k] = g[k] + ws * z[0][1] + wm * z[1][1] + wh * z[2][1] + 1.0 * z[3][1];
                    b[k] = b[k] + ws * z[0][2] + wm * z[1][2] + wh * z[2][2] + 1.0 * z[3][2];
                }
            }
            if let Some(l) = &a.lut {
                lut_lanes(l, p.lut_amt, &mut r, &mut g, &mut b);
            }
            if p.vig != 0.0 {
                self.vignette(&mut r, &mut g, &mut b, &mut t1, xs, gy);
            }
            if a.classic_gr > 0.0 {
                self.grain(&mut r, &mut g, &mut b, &mut t1, &mut t2, xs, gy);
            }
            for (k, px) in px3_mut(block).iter_mut().enumerate() {
                *px = [r[k], g[k], b[k]];
            }
        }
    }

    /// `tone` on every value, then no less than zero.
    #[inline(always)]
    fn tone(&self, ls: &mut Lanes) {
        let (hi_a, hi_b) = (Smooth::new(0.45, 1.0), Smooth::new(1.0, 1.6));
        let (sh_a, sh_b) = (Smooth::new(0.0, 0.5), Smooth::new(self.toe.0, self.toe.1));
        let unit = Smooth::new(0.0, 1.0);
        let (k, c) = (self.k_con, self.curve);
        for v in ls.iter_mut() {
            let mut l = (*v - self.bk) / self.wh_bk;
            l += self.k_hi * hi_a.at(l) * (1.0 - hi_b.at(l) * 0.5);
            l += self.k_sh * (1.0 - sh_a.at(l)) * sh_b.at(l);
            let lc = l.clamp(0.0, 1.0);
            l += if k > 0.0 { k * (unit.at(lc) - lc) } else { k * (lc - 0.46) * 0.6 };
            // `tone_curve`.
            let l = l + 0.15 * (c[0] * bump_at(l, 0.12, 0.2) + c[1] * bump_at(l, 0.35, 0.22) + c[2] * bump_at(l, 0.62, 0.22) + c[3] * bump_at(l, 0.88, 0.2));
            *v = l.max(0.0);
        }
    }

    /// Display encode (Standard, or AgX), then the curves and colour mixer.
    #[inline(always)]
    fn display(&self, r: &mut Lanes, g: &mut Lanes, b: &mut Lanes, t1: &mut Lanes, t2: &mut Lanes) {
        let p = self.a.p;
        if p.agx {
            agx_lanes(r, g, b);
        } else {
            // `soft_white` changes nothing at or below white. Past it (rare): those blocks a pixel at a time.
            let mut past = false;
            for k in 0..B {
                #[allow(clippy::neg_cmp_op_on_partial_ord)]
                let over = !(r[k].max(g[k]).max(b[k]) <= 1.0);
                past |= over;
            }
            if past {
                for k in 0..B {
                    [r[k], g[k], b[k]] = soft_white([r[k], g[k], b[k]]);
                }
            }
            for ch in [&mut *r, &mut *g, &mut *b] {
                srgb(ch, self.srgb);
            }
        }
        if let Some(t) = &self.a.curves {
            if p.curve_lum {
                for k in 0..B {
                    t1[k] = luma3(r[k], g[k], b[k]);
                    t2[k] = t1[k];
                }
                table_lanes(&t[0], t2);
                for k in 0..B {
                    let scale = if t1[k] > 1e-5 { t2[k] / t1[k] } else { 1.0 };
                    (r[k], g[k], b[k]) = (r[k] * scale, g[k] * scale, b[k] * scale);
                }
                for (j, ch) in [&mut *r, &mut *g, &mut *b].into_iter().enumerate() {
                    table_lanes(&t[j + 1], ch);
                }
            } else {
                for (j, ch) in [&mut *r, &mut *g, &mut *b].into_iter().enumerate() {
                    table_lanes(&t[0], ch);
                    table_lanes(&t[j + 1], ch);
                }
            }
        }
        if self.a.mixer_on {
            self.mixer(r, g, b);
        }
    }

    /// The colour mixer: each pixel's hue, saturation and brightness moved by its band's settings.
    #[inline(always)]
    fn mixer(&self, r: &mut Lanes, g: &mut Lanes, b: &mut Lanes) {
        // `rgb_to_hsv`.
        let (mut hue, mut sat, mut val) = ([0f32; B], [0f32; B], [0f32; B]);
        for k in 0..B {
            let c = [r[k], g[k], b[k]];
            let (mx, mn) = (c[0].max(c[1]).max(c[2]), c[0].min(c[1]).min(c[2]));
            hue[k] = hue_of(c[0], c[1], c[2]);
            let s = (mx - mn) / mx;
            sat[k] = if mx <= 1e-6 { 0.0 } else { s };
            val[k] = mx;
        }
        // `band_pair`: the band is the last centre at or below the hue (the first centre is 0, and a hue
        // below it, or one that isn't a number, gets the first band too).
        let mut band = [0u32; B];
        for k in 0..B {
            let mut n = 0;
            for c in &HUE_CENTERS[1..] {
                n += (*c <= hue[k]) as u32;
            }
            band[k] = n;
        }
        let mut of = [[0f32; B]; 8];
        for k in 0..B {
            let row = &self.bands[band[k] as usize & 7];
            for j in 0..8 {
                of[j][k] = row[j];
            }
        }
        let mut wrap = false;
        for k in 0..B {
            let t = ((hue[k] - of[0][k]) / of[1][k]).clamp(0.0, 1.0);
            let dh = of[2][k] * (1.0 - t) + of[5][k] * t;
            let ds = of[3][k] * (1.0 - t) + of[6][k] * t;
            let dl = of[4][k] * (1.0 - t) + of[7][k] * t;
            let (s, v) = (sat[k], val[k]);
            hue[k] += dh * 0.3;
            sat[k] = (s * (1.0 + ds / 100.0)).clamp(0.0, 1.0);
            val[k] = (v * (1.0 + dl / 100.0 * 0.4 * s)).max(0.0);
            wrap |= !in_circle(hue[k]);
        }
        // `hsv_to_rgb` for a hue from 0 up to 360: nothing to wrap, and the whole part of a number below 3 is
        // how many of 1 and 2 it reaches.
        for k in 0..B {
            let h = hue[k] / 60.0;
            let c = val[k] * sat[k];
            let half = h * 0.5;
            let whole = (if half >= 1.0 { 1.0 } else { 0.0 }) + (if half >= 2.0 { 1.0 } else { 0.0 });
            let x = c * (1.0 - ((h - 2.0 * whole) - 1.0).abs());
            #[allow(clippy::neg_cmp_op_on_partial_ord)]
            let (s0, s1, s2, s3, s4) = (!(h >= 1.0), h < 2.0, h < 3.0, h < 4.0, h < 5.0);
            let rr = if s0 { c } else if s1 { x } else if s3 { 0.0 } else if s4 { x } else { c };
            let gg = if s0 { x } else if s2 { c } else if s3 { x } else { 0.0 };
            let bb = if s1 { 0.0 } else if s2 { x } else if s4 { c } else { x };
            let m = val[k] - c;
            (r[k], g[k], b[k]) = (rr + m, gg + m, bb + m);
        }
        // A hue the band's shift took past either end (or that isn't a number): those the plain way.
        if wrap {
            for k in 0..B {
                if !in_circle(hue[k]) {
                    [r[k], g[k], b[k]] = hsv_to_rgb(hue[k], sat[k], val[k]);
                }
            }
        }
    }

    /// The post-crop vignette at output row `gy`, columns from `xs`.
    #[inline(always)]
    fn vignette(&self, r: &mut Lanes, g: &mut Lanes, b: &mut Lanes, dist: &mut Lanes, xs: usize, gy: f32) {
        let p = self.a.p;
        let cy = self.a.full.1 / 2.0;
        let ny = (gy - cy) / cy;
        let ey = ny * self.vig_ay / self.vig_den;
        let ex: &Lanes = self.vig_x[xs..xs + B].try_into().unwrap();
        let pe = self.vig_pe;
        if pe == 2.0 {
            let eyy = ey * ey;
            for k in 0..B {
                dist[k] = (ex[k] + eyy).sqrt() * std::f32::consts::FRAC_1_SQRT_2;
            }
        } else {
            let (eyp, root) = (fpow(ey.abs(), pe), 2f32.powf(1.0 / pe));
            for k in 0..B {
                dist[k] = ex[k] + eyp;
            }
            fpow_lanes(dist, 1.0 / pe);
            for d in dist.iter_mut() {
                *d /= root;
            }
        }
        let amount = p.vig / 100.0;
        let (k_hi, bright) = (p.vig_hi / 100.0, Smooth::new(0.6, 1.0));
        if amount < 0.0 {
            for k in 0..B {
                let m = self.vig_edge.at(dist[k]);
                let protect = 1.0 - k_hi * bright.at(luma3(r[k], g[k], b[k]));
                let f = 1.0 + amount * m * protect;
                (r[k], g[k], b[k]) = (r[k] * f, g[k] * f, b[k] * f);
            }
        } else {
            for k in 0..B {
                let m = self.vig_edge.at(dist[k]);
                (r[k], g[k], b[k]) = (r[k] + (1.0 - r[k]) * amount * m, g[k] + (1.0 - g[k]) * amount * m, b[k] + (1.0 - b[k]) * amount * m);
            }
        }
    }

    /// Classic grain at output row `gy`, columns from `xs`.
    #[inline(always)]
    #[allow(clippy::too_many_arguments)]
    fn grain(&self, r: &mut Lanes, g: &mut Lanes, b: &mut Lanes, nz: &mut Lanes, fine: &mut Lanes, xs: usize, gy: f32) {
        let p = self.a.p;
        let rough = p.gr_rough / 100.0;
        let gy = gy / self.a.grain_px;
        let gx: &Lanes = self.grain_x[xs..xs + B].try_into().unwrap();
        if self.grain_small && small(gy) && small(gy * 2.3 + 5.0) {
            noise(gx, gy, 1.0, 0.0, nz);
            noise(gx, gy * 2.3 + 5.0, 2.3, 17.0, fine);
            for k in 0..B {
                nz[k] = nz[k] * (1.0 - rough * 0.5) + fine[k] * rough * 0.5 - 0.5;
            }
        } else {
            for k in 0..B {
                nz[k] = value_noise(gx[k], gy) * (1.0 - rough * 0.5) + value_noise(gx[k] * 2.3 + 17.0, gy * 2.3 + 5.0) * rough * 0.5 - 0.5;
            }
        }
        let gr_k = self.a.classic_gr / 100.0 * 0.22;
        let gr_hi = 1.0 - p.gr_hi / 100.0;
        let bright = Smooth::new(0.55, 0.95);
        for k in 0..B {
            let le = luma3(r[k], g[k], b[k]);
            let amt = gr_k * (0.3 + bump_at(le, 0.5, 0.7)) * (1.0 - gr_hi * bright.at(le));
            r[k] += nz[k] * amt;
            g[k] += nz[k] * amt;
            b[k] += nz[k] * amt;
        }
    }
}

/// `agx` on every pixel. The logarithm is the system's, one value at a time as before (its result differs from
/// one system's maths library to the next, so it can't be written out here and stay the same); the matrices and
/// the curve around it are done for all pixels at once.
#[inline(always)]
fn agx_lanes(r: &mut Lanes, g: &mut Lanes, b: &mut Lanes) {
    let mut c = [[0f32; B]; 3];
    for k in 0..B {
        let v = [r[k].max(1e-10), g[k].max(1e-10), b[k].max(1e-10)];
        for (i, m) in AGX_IN.iter().enumerate() {
            c[i][k] = (m[0] * v[0] + m[1] * v[1] + m[2] * v[2]).max(1e-10);
        }
    }
    for ch in c.iter_mut() {
        for v in ch.iter_mut() {
            *v = v.log2();
        }
    }
    for k in 0..B {
        let e = [0, 1, 2].map(|i| agx_curve((c[i][k].clamp(AGX_MIN_EV, AGX_MAX_EV) - AGX_MIN_EV) / (AGX_MAX_EV - AGX_MIN_EV)));
        let out = |m: &[f32; 3]| (m[0] * e[0] + m[1] * e[1] + m[2] * e[2]).clamp(0.0, 1.0);
        (r[k], g[k], b[k]) = (out(&AGX_OUT[0]), out(&AGX_OUT[1]), out(&AGX_OUT[2]));
    }
}

/// The corners of a LUT cell, in the order `Lut::apply` adds them up.
const CORNERS: [(usize, usize, usize); 8] = [(0, 0, 0), (1, 0, 0), (0, 1, 0), (1, 1, 0), (0, 0, 1), (1, 0, 1), (0, 1, 1), (1, 1, 1)];

/// `Lut::apply` on every pixel, blended in by `amount` percent.
#[inline(always)]
fn lut_lanes(l: &Lut, amount: f32, r: &mut Lanes, g: &mut Lanes, b: &mut Lanes) {
    let n = l.n;
    let top = (n - 1) as f32;
    let mut f = [[0f32; B]; 3];
    let mut numbers = true;
    for (c, ch) in [&*r, &*g, &*b].into_iter().enumerate() {
        for k in 0..B {
            f[c][k] = ch[k].clamp(0.0, 1.0) * top;
            #[allow(clippy::eq_op)]
            let number = f[c][k] == f[c][k];
            numbers &= number;
        }
    }
    // A NaN among them, or a table too large for 32-bit places (none is): the plain way.
    if !numbers || !(2..=256).contains(&n) || l.data.len() != n * n * n {
        for k in 0..B {
            let e = [r[k], g[k], b[k]];
            let v = l.apply(e);
            (r[k], g[k], b[k]) = (e[0] + (v[0] - e[0]) * amount / 100.0, e[1] + (v[1] - e[1]) * amount / 100.0, e[2] + (v[2] - e[2]) * amount / 100.0);
        }
        return;
    }
    // Each pixel's cell (the place of its first corner in the table) and how far into the cell it is.
    let (mut t, mut cell) = ([[0f32; B]; 3], [0i32; B]);
    let (ni, last) = (n as i32, n as i32 - 2);
    for k in 0..B {
        // SAFETY: each f is from 0 to n - 1, and not NaN.
        let i = [0, 1, 2].map(|c| unsafe { f[c][k].to_int_unchecked::<i32>() }.min(last));
        for c in 0..3 {
            t[c][k] = f[c][k] - i[c] as f32;
        }
        cell[k] = ((i[2] * ni + i[1]) * ni + i[0]) * 3;
    }
    let table: &[f32] = l.data.as_flattened();
    let mut out = [[0f32; B]; 3];
    let mut v = [[0f32; B]; 3];
    for (dr, dg, db) in CORNERS {
        let corner = ((db * n + dg) * n + dr) * 3;
        for k in 0..B {
            let at = cell[k] as usize + corner;
            // SAFETY: every index of the cell is at most n - 2, so with the corner's step each is at most n - 1,
            // and the place is below n * n * n * 3, the table's length (checked above).
            unsafe {
                (v[0][k], v[1][k], v[2][k]) = (*table.get_unchecked(at), *table.get_unchecked(at + 1), *table.get_unchecked(at + 2));
            }
        }
        for k in 0..B {
            let w = (if dr == 1 { t[0][k] } else { 1.0 - t[0][k] }) * (if dg == 1 { t[1][k] } else { 1.0 - t[1][k] }) * (if db == 1 { t[2][k] } else { 1.0 - t[2][k] });
            out[0][k] += v[0][k] * w;
            out[1][k] += v[1][k] * w;
            out[2][k] += v[2][k] * w;
        }
    }
    for (c, ch) in [r, g, b].into_iter().enumerate() {
        for k in 0..B {
            ch[k] = ch[k] + (out[c][k] - ch[k]) * amount / 100.0;
        }
    }
}

/// A hue `hsv_to_rgb` takes as it is.
#[inline(always)]
fn in_circle(h: f32) -> bool {
    #[allow(clippy::manual_range_contains)]
    let inside = h >= 0.0 && h < 360.0;
    inside
}

/// `n` values of `plane` from `i0` as a whole block, the last one repeated to fill it.
#[inline(always)]
fn lanes(plane: &[f32], i0: usize, n: usize) -> Lanes {
    let src = &plane[i0..i0 + n];
    let mut out = [0f32; B];
    if n == B {
        out.copy_from_slice(src);
    } else {
        for k in 0..B {
            out[k] = src[k.min(n - 1)];
        }
    }
    out
}

/// `fpow(x, p)` on every value, the same result bit for bit (see `fpow_slice`; this one is always inlined, so
/// it is compiled for the same processor as its caller, and leaves out the range check on the conversion to a
/// whole number, which nothing needs once the values are known to be ordinary). Zero and anything below it
/// count as ordinary too: `fpow` answers those without a logarithm, so they are worked out as if they were 1
/// and the answer is put in afterwards. Black pixels are common, and one of them no longer slows a block down.
#[inline(always)]
pub(crate) fn fpow_lanes(xs: &mut Lanes, p: f32) {
    let mut ordinary = p.is_finite();
    for v in xs.iter() {
        ordinary &= (*v <= 0.0) | ((*v >= f32::MIN_POSITIVE) & (*v <= f32::MAX));
    }
    if !ordinary {
        for x in xs.iter_mut() {
            *x = fpow(*x, p);
        }
        return;
    }
    let of_nothing = if p == 0.0 { 1.0 } else { 0.0 };
    for x in xs.iter_mut() {
        let nothing = *x <= 0.0;
        let v = if nothing { 1.0 } else { *x };
        // `exp2_fast`. A finite power times a finite logarithm is not NaN, and the clamp brings it in range.
        let y = (p * log2_normal(v)).clamp(-126.0, 127.0);
        // SAFETY: y is from -126 to 127.
        let t = unsafe { y.to_int_unchecked::<i32>() };
        let below = t as f32 > y;
        let i = if below { t - 1 } else { t };
        let f = y - i as f32;
        let e = 1.0 + f * (std::f32::consts::LN_2 + f * (0.240_226_5 + f * (0.055_504_1 + f * (0.009_618_13 + f * (0.001_333_36 + f * 0.000_154_04)))));
        let r = e * f32::from_bits(((i + 127) as u32) << 23);
        *x = if nothing { of_nothing } else { r };
    }
}

/// `linear_to_srgb` on every value: the place in the table for all of them, then the lookups, then the blend.
#[inline(always)]
fn srgb(v: &mut Lanes, t: &[f32; 4097]) {
    let (mut x, mut at) = ([0f32; B], [0i32; B]);
    for k in 0..B {
        x[k] = v[k].abs().min(1.0) * 4096.0;
        // SAFETY: x is from 0 to 4096, and never NaN (`min` gives the 1.0 for a NaN).
        at[k] = unsafe { x[k].to_int_unchecked::<i32>() }.min(4095);
    }
    let (mut lo, mut hi) = ([0f32; B], [0f32; B]);
    for k in 0..B {
        let i = at[k] as usize & 4095;
        (lo[k], hi[k]) = (t[i], t[i + 1]);
    }
    for k in 0..B {
        let e = lo[k] + (hi[k] - lo[k]) * (x[k] - at[k] as f32);
        v[k] = if v[k] < 0.0 { -e } else { e };
    }
}

/// `table` on every value.
#[inline(always)]
fn table_lanes(t: &[f32; 256], v: &mut Lanes) {
    let (mut f, mut at) = ([0f32; B], [0i32; B]);
    let mut numbers = true;
    for k in 0..B {
        f[k] = v[k].clamp(0.0, 1.0) * 255.0;
        #[allow(clippy::eq_op)]
        let number = f[k] == f[k];
        numbers &= number;
    }
    if !numbers {
        // A NaN among them: the plain way, with its checked conversion.
        for x in v.iter_mut() {
            *x = table(t, *x);
        }
        return;
    }
    for k in 0..B {
        // SAFETY: f is from 0 to 255, and not NaN.
        at[k] = unsafe { f[k].to_int_unchecked::<i32>() }.min(254);
    }
    let (mut lo, mut hi) = ([0f32; B], [0f32; B]);
    for k in 0..B {
        let i = (at[k] as usize).min(254);
        (lo[k], hi[k]) = (t[i], t[i + 1]);
    }
    for k in 0..B {
        v[k] = lo[k] + (hi[k] - lo[k]) * (f[k] - at[k] as f32);
    }
}

/// `value_noise(x * scale + shift, y)` for every `x`. All the places are `small`.
#[inline(always)]
fn noise(xs: &Lanes, y: f32, scale: f32, shift: f32, out: &mut Lanes) {
    // `floor_fast(v) as i32`.
    #[inline(always)]
    fn whole(v: f32) -> i32 {
        // SAFETY: |v| is below 1e9.
        let t = unsafe { v.to_int_unchecked::<i32>() };
        if t as f32 > v { t - 1 } else { t }
    }
    // `hash`.
    #[inline(always)]
    fn mix(x: i32, y: i32) -> f32 {
        let n = (x as u32).wrapping_mul(374761393) ^ (y as u32).wrapping_mul(668265263);
        let n = (n ^ (n >> 13)).wrapping_mul(1274126177);
        ((n ^ (n >> 16)) & 0xffff) as i32 as f32 / 65535.0
    }
    let unit = Smooth::new(0.0, 1.0);
    let yi = whole(y);
    let fy = unit.at(y - yi as f32);
    for k in 0..B {
        let x = if scale == 1.0 { xs[k] } else { xs[k] * scale + shift };
        let xi = whole(x);
        let fx = unit.at(x - xi as f32);
        let a = mix(xi, yi) * (1.0 - fx) + mix(xi.wrapping_add(1), yi) * fx;
        let b = mix(xi, yi.wrapping_add(1)) * (1.0 - fx) + mix(xi.wrapping_add(1), yi.wrapping_add(1)) * fx;
        out[k] = a * (1.0 - fy) + b * fy;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A small generator of the same numbers every run.
    struct Rng(u64);

    impl Rng {
        fn next(&mut self) -> u32 {
            self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (self.0 >> 33) as u32
        }

        fn unit(&mut self) -> f32 {
            (self.next() >> 7) as f32 / (1 << 24) as f32
        }

        fn range(&mut self, a: f32, b: f32) -> f32 {
            a + (b - a) * self.unit()
        }

        fn one_in(&mut self, n: u32) -> bool {
            self.next() % n == 0
        }
    }

    /// Values a picture should never hold but may: the stage has to treat them as the plain code does.
    const ODD: [f32; 22] = [
        0.0, -0.0, 1.0, -1.0, 1e-6, 1.000_001e-6, 1e-7, 1e-30, 1e-40, -1e-40, f32::MIN_POSITIVE, 0.999_999_94, 1.000_000_1, 2.0, 37.5, 1e6, 1e30,
        f32::MAX, f32::INFINITY, f32::NEG_INFINITY, f32::NAN, -1e30,
    ];

    fn plane(rng: &mut Rng, n: usize, lo: f32, hi: f32, odd: bool) -> Vec<f32> {
        (0..n).map(|_| if odd && rng.one_in(9) { ODD[rng.next() as usize % ODD.len()] } else { rng.range(lo, hi) }).collect()
    }

    fn cube() -> String {
        let path = std::env::temp_dir().join(format!("ferrotype-tone-block-test-{}.cube", std::process::id()));
        let mut text = String::from("LUT_3D_SIZE 3\n");
        for b in 0..3 {
            for g in 0..3 {
                for r in 0..3 {
                    text += &format!("{} {} {}\n", r as f32 * 0.45, g as f32 * 0.4 + 0.1, (b as f32 * 0.5).powf(1.2));
                }
            }
        }
        std::fs::write(&path, text).unwrap();
        path.to_string_lossy().into_owned()
    }

    /// The settings the stage reads, each feature on its own and then mixed at random.
    fn settings(rng: &mut Rng) -> Vec<(String, Params)> {
        let mut all: Vec<(String, Params)> = vec![("nothing".into(), Params::default())];
        let mut one = |name: &str, f: &dyn Fn(&mut Params)| {
            let mut p = Params::default();
            f(&mut p);
            all.push((name.into(), p));
        };
        for v in [-100.0, -35.0, 40.0, 100.0] {
            one(&format!("dehaze {v}"), &|p| p.dehaze = v);
            one(&format!("clarity {v}"), &|p| p.clarity = v);
            one(&format!("texture {v}"), &|p| p.texture = v);
            one(&format!("blacks {v}"), &|p| p.blacks = v);
            one(&format!("whites {v}"), &|p| p.whites = v);
            one(&format!("highlights {v}"), &|p| p.highlights = v);
            one(&format!("shadows {v}"), &|p| p.shadows = v);
            one(&format!("contrast {v}"), &|p| p.contrast = v);
            one(&format!("tone curve {v}"), &|p| (p.c_sh, p.c_da, p.c_li, p.c_hi) = (v, -v * 0.5, v * 0.3, -v));
            one(&format!("saturation {v}"), &|p| p.saturation = v);
            one(&format!("vibrance {v}"), &|p| p.vibrance = v);
            one(&format!("vignette {v}"), &|p| p.vig = v);
            one(&format!("vignette {v}, shaped"), &|p| (p.vig, p.vig_round, p.vig_mid, p.vig_fea, p.vig_hi) = (v, v * 0.7, 30.0, 80.0, 60.0));
            one(&format!("vignette {v}, squarer"), &|p| (p.vig, p.vig_round, p.vig_hi) = (v, -60.0, 100.0));
            one(&format!("grain {v}"), &|p| (p.gr_amt, p.gr_size, p.gr_rough, p.gr_hi) = (v.abs(), v * 0.5, 50.0 + v * 0.4, 50.0 - v * 0.5));
            one(&format!("mixer hue {v}"), &|p| p.hsl = std::array::from_fn(|i| [if i % 2 == 0 { v } else { -v }, 0.0, 0.0]));
            one(&format!("mixer saturation and luminance {v}"), &|p| p.hsl = std::array::from_fn(|i| [0.0, v - i as f32 * 20.0, i as f32 * 10.0 - v]));
            one(&format!("grading {v}"), &|p| {
                p.grade = [[30.0, v.abs(), v * 0.2], [140.0, 20.0, -v * 0.1], [250.0, v.abs() * 0.5, 0.0], [330.0, 10.0, v * 0.05]];
                (p.g_blend, p.g_bal) = (v, v * 0.6);
            });
        }
        one("AgX", &|p| p.agx = true);
        one("curve", &|p| p.curves[0] = vec![[0.0, 0.05], [0.4, 0.5], [1.0, 0.95]]);
        one("colour curves", &|p| {
            p.curves[1] = vec![[0.0, 0.0], [0.5, 0.6], [1.0, 1.0]];
            p.curves[3] = vec![[0.0, 0.1], [1.0, 0.8]];
        });
        one("curve on luminance", &|p| {
            p.curves[0] = vec![[0.0, 0.0], [0.3, 0.2], [0.7, 0.85], [1.0, 1.0]];
            p.curves[2] = vec![[0.0, 0.02], [1.0, 0.9]];
            p.curve_lum = true;
        });
        let lut = cube();
        one("LUT", &|p| (p.lut, p.lut_amt) = (lut.clone(), 70.0));
        one("grain of no size", &|p| (p.gr_amt, p.gr_size) = (40.0, -25.0));
        one("film grain leaves the classic grain off", &|p| (p.gr_amt, p.gr_type) = (40.0, crate::film::GrainType::Colour));
        for i in 0..60 {
            let mut p = Params::default();
            let mut set = |v: &mut f32, lo: f32, hi: f32| {
                if rng.one_in(2) {
                    *v = rng.range(lo, hi);
                }
            };
            for v in [&mut p.dehaze, &mut p.clarity, &mut p.texture, &mut p.blacks, &mut p.whites, &mut p.highlights, &mut p.shadows, &mut p.contrast] {
                set(v, -100.0, 100.0);
            }
            for v in [&mut p.c_sh, &mut p.c_da, &mut p.c_li, &mut p.c_hi, &mut p.saturation, &mut p.vibrance, &mut p.vig, &mut p.vig_round, &mut p.g_blend, &mut p.g_bal] {
                set(v, -100.0, 100.0);
            }
            for v in [&mut p.vig_mid, &mut p.vig_fea, &mut p.vig_hi, &mut p.gr_amt, &mut p.gr_rough, &mut p.gr_hi] {
                set(v, 0.0, 100.0);
            }
            set(&mut p.gr_size, 0.0, 100.0);
            for band in p.hsl.iter_mut() {
                for v in band.iter_mut() {
                    set(v, -100.0, 100.0);
                }
            }
            for zone in p.grade.iter_mut() {
                set(&mut zone[0], 0.0, 360.0);
                set(&mut zone[1], 0.0, 100.0);
                set(&mut zone[2], -100.0, 100.0);
            }
            p.agx = rng.one_in(4);
            if rng.one_in(2) {
                p.curves[rng.next() as usize % 4] = vec![[0.0, rng.range(0.0, 0.2)], [rng.range(0.3, 0.7), rng.range(0.2, 0.8)], [1.0, rng.range(0.8, 1.0)]];
                p.curve_lum = rng.one_in(2);
            }
            if rng.one_in(4) {
                (p.lut, p.lut_amt) = (lut.clone(), rng.range(1.0, 100.0));
            }
            all.push((format!("mix {i}"), p));
        }
        all
    }

    /// Run the plain code and each build of the block code on the same picture, and compare every value's bits.
    /// Gives how many values came out as something other than a number.
    fn check(name: &str, p: &Params, w: usize, h: usize, at: Place, odd: bool, rng: &mut Rng) -> usize {
        let n = w * h;
        let src = plane(rng, n * 3, -0.05, 1.3, odd);
        let aux = Aux {
            lp: (p.clarity != 0.0 || p.texture != 0.0).then(|| plane(rng, n, 0.0, 1.1, odd)),
            big: (p.clarity != 0.0).then(|| plane(rng, n, 0.0, 1.1, odd)),
            small: (p.texture != 0.0).then(|| plane(rng, n, 0.0, 1.1, odd)),
            haze: (p.dehaze != 0.0).then(|| plane(rng, n, 0.0, 1.0, odd)),
        };
        let a = ToneArgs::new(&aux, p, at, w);
        let mut want = src.clone();
        tone_reference::run(&mut want, &a);
        let mut builds = vec![Build::Plain];
        if Build::best() != Build::Plain {
            builds.push(Build::best());
        }
        for build in builds {
            let mut got = src.clone();
            run_with(&mut got, &a, build);
            for (i, (g, w_)) in got.iter().zip(&want).enumerate() {
                let same = g.to_bits() == w_.to_bits() || (g.is_nan() && w_.is_nan());
                assert!(same, "{name}, {w}x{h} at {:?}, {build:?}: value {i} (pixel {}, from {:?}) is {g:e} ({:#x}), the plain code gives {w_:e} ({:#x})", at.off, i / 3, &src[i / 3 * 3..i / 3 * 3 + 3], g.to_bits(), w_.to_bits());
            }
        }
        want.iter().filter(|v| !v.is_finite()).count()
    }

    #[test]
    fn same_bits_as_the_plain_code() {
        let mut rng = Rng(0x5eed);
        let all = settings(&mut rng);
        // Widths around the block size: less than one block, exactly one, one over, several with a short last one.
        let sizes = [(1, 3), (7, 2), (63, 2), (64, 2), (65, 3), (130, 2), (257, 3)];
        let mut cases = 0;
        for (i, (name, p)) in all.iter().enumerate() {
            for (j, (w, h)) in sizes.into_iter().enumerate() {
                // The picture as the whole output, and as a window somewhere in a larger one, at a preview's scale.
                let whole = Place { scale: 1.0, full: (w as u32, h as u32), off: (0, 0) };
                let window = Place { scale: 0.33, full: (w as u32 * 3 + 11, h as u32 * 5 + 40), off: (w + 5, h * 2 + 3) };
                let at = if (i + j) % 2 == 0 { whole } else { window };
                let lost = check(name, p, w, h, at, false, &mut rng);
                // An ordinary picture comes out as numbers (but for grain of no size, which divides by zero
                // in the plain code too: the slider cannot be set there).
                assert!(lost == 0 || name == "grain of no size", "{name}: {lost} values are not numbers");
                cases += 1;
            }
        }
        assert!(cases > 900, "{cases}");
    }

    #[test]
    fn same_bits_for_values_no_picture_should_hold() {
        let mut rng = Rng(0xbad);
        let all = settings(&mut rng);
        let (mut values, mut nans) = (0, 0);
        for (i, (name, p)) in all.iter().enumerate() {
            let (w, h) = [(200, 4), (65, 9), (31, 5)][i % 3];
            let at = Place { scale: 0.5, full: (w as u32 * 2, h as u32 * 3), off: (w / 2, h) };
            nans += check(name, p, w, h, at, true, &mut rng);
            values += w * h * 3;
        }
        // The comparison is of numbers, not of one NaN against another.
        assert!(nans * 2 < values, "{nans} of {values} values are NaN");
    }

    #[test]
    fn same_bits_far_from_the_corner() {
        // A window so far into a huge output that the grain's places are too large to convert unchecked, and
        // sizes where the vignette's centre is off the picture.
        let mut rng = Rng(7);
        let mut p = Params::default();
        (p.gr_amt, p.gr_size, p.gr_rough, p.vig, p.vig_round) = (60.0, 0.0, 80.0, -70.0, -30.0);
        for off in [(3_000_000_000usize, 5), (10, 4_000_000_000), (2_147_483_000, 2_147_483_000), (900_000_000, 1_000_000_100), (16_777_000, 16_777_200)] {
            for scale in [1.0, 0.05, 0.6] {
                let at = Place { scale, full: (u32::MAX, u32::MAX), off };
                check("far away", &p, 150, 3, at, false, &mut rng);
            }
        }
    }

    /// `f` on all of `values`, a block at a time (the last block filled up with its last value).
    fn in_blocks(values: &[f32], mut f: impl FnMut(&mut Lanes)) -> Vec<f32> {
        let mut out = vec![];
        for chunk in values.chunks(B) {
            let mut block: Lanes = std::array::from_fn(|k| chunk[k.min(chunk.len() - 1)]);
            f(&mut block);
            out.extend_from_slice(&block[..chunk.len()]);
        }
        out
    }

    fn same(got: &[f32], want: &[f32], from: &[f32], what: &str) {
        assert_eq!(got.len(), want.len());
        for i in 0..got.len() {
            assert!(got[i].to_bits() == want[i].to_bits() || (got[i].is_nan() && want[i].is_nan()), "{what}: for {:e} the block code gives {:e}, the plain code {:e}", from[i], got[i], want[i]);
        }
    }

    /// Values on and to either side of every step `steps` gives, with the odd ones.
    fn around(steps: impl Iterator<Item = f32>) -> Vec<f32> {
        let mut v: Vec<f32> = steps.flat_map(|x| [x.next_down(), x, x.next_up(), -x]).collect();
        v.extend(ODD);
        v
    }

    #[test]
    fn each_table_lookup_matches_its_plain_one() {
        // The display curve: every entry of its table, the values either side, between entries and past the ends.
        let t = crate::load::srgb_table();
        let mut values = around((0..=4096).map(|i| i as f32 / 4096.0));
        let mut rng = Rng(3);
        values.extend((0..20000).map(|_| rng.range(-0.2, 1.4)));
        let got = in_blocks(&values, |b| srgb(b, t));
        same(&got, &values.iter().map(|v| linear_to_srgb(*v)).collect::<Vec<_>>(), &values, "display curve");

        // A curve's table likewise.
        let curve: [f32; 256] = std::array::from_fn(|i| ((i as f32 / 255.0).powf(0.8) * 1.1 - 0.02).sin());
        let mut values = around((0..=255).map(|i| i as f32 / 255.0));
        values.extend((0..20000).map(|_| rng.range(-0.2, 1.4)));
        let got = in_blocks(&values, |b| table_lanes(&curve, b));
        same(&got, &values.iter().map(|v| table(&curve, *v)).collect::<Vec<_>>(), &values, "curve");
        // No NaN in a block: the unchecked path. (Blocks of the list above each hold one, from the odd values or not.)
        let plain: Vec<f32> = values.iter().copied().filter(|v| !v.is_nan()).collect();
        let got = in_blocks(&plain, |b| table_lanes(&curve, b));
        same(&got, &plain.iter().map(|v| table(&curve, *v)).collect::<Vec<_>>(), &plain, "curve, no NaN");
    }

    #[test]
    fn powers_match_fpow() {
        let mut rng = Rng(4);
        // Every binade, values where the logarithm's mantissa switch falls (around the square root of 2) and whole
        // powers of two, where the exponent's whole part steps.
        let mut values = vec![];
        for e in -126..=127 {
            let two = 2f32.powi(e);
            for m in [1.0, 1.0 + f32::EPSILON, std::f32::consts::SQRT_2, std::f32::consts::SQRT_2.next_up(), std::f32::consts::SQRT_2.next_down(), 1.5, 1.999_999_9] {
                values.push(two * m);
            }
        }
        values.extend((0..20000).map(|_| rng.range(0.0, 2.0)));
        for p in [1.0 / 2.2, 2.2, 0.5, 1.0, 2.0, 3.5, 1.0 / 6.0, 0.0, -1.0, 40.0, 127.0, f32::INFINITY, f32::NAN] {
            let got = in_blocks(&values, |b| fpow_lanes(b, p));
            same(&got, &values.iter().map(|v| fpow(*v, p)).collect::<Vec<_>>(), &values, &format!("power {p}"));
            // With values that are not ordinary among them.
            let mut odd = values[..2000].to_vec();
            odd.extend(ODD);
            let got = in_blocks(&odd, |b| fpow_lanes(b, p));
            same(&got, &odd.iter().map(|v| fpow(*v, p)).collect::<Vec<_>>(), &odd, &format!("power {p}, odd values"));
        }
    }

    #[test]
    fn noise_matches_value_noise() {
        let mut rng = Rng(5);
        // Whole places (where the cell changes), either side of them, negative ones, and large ones up to the
        // limit of the unchecked conversion.
        let mut xs = around((0..600).map(|i| i as f32));
        xs.retain(|v| small(*v));
        xs.extend((0..5000).map(|_| rng.range(-50.0, 5000.0)));
        xs.extend([16_777_215.0, 16_777_216.0, 16_777_218.0, 9.9e8, -9.9e8, 123_456_790.0, 0.5, -0.5, -1.0, -1.5]);
        for y in [0.0, 0.25, 1.0, 7.999_999_5, 8.0, -3.0, -3.5, 4321.75, 16_777_216.0, 9.9e8] {
            for (scale, shift) in [(1.0, 0.0), (2.3, 17.0)] {
                let ok: Vec<f32> = xs.iter().copied().filter(|x| small(x * scale + shift)).collect();
                let got = in_blocks(&ok, |b| {
                    let from = *b;
                    noise(&from, y, scale, shift, b)
                });
                let want: Vec<f32> = ok.iter().map(|x| value_noise(if scale == 1.0 { *x } else { x * scale + shift }, y)).collect();
                same(&got, &want, &ok, &format!("noise at row {y}, scale {scale}"));
            }
        }
    }

    #[test]
    fn mixer_matches_on_exact_hues() {
        // Colours whose hue falls exactly on a band's centre or on a step between the six sectors of the colour
        // circle, at several strengths, with greys and random colours; for mixer settings that leave the hue where
        // it is, that move it, and that move it past either end of the circle.
        let mut rng = Rng(6);
        let pure = [[1.0, 0.0, 0.0], [1.0, 0.5, 0.0], [1.0, 1.0, 0.0], [0.5, 1.0, 0.0], [0.0, 1.0, 0.0], [0.0, 1.0, 0.5], [0.0, 1.0, 1.0], [0.0, 0.5, 1.0], [0.0, 0.0, 1.0], [0.5, 0.0, 1.0], [1.0, 0.0, 1.0], [1.0, 0.0, 0.5], [1.0, 0.0, 1e-7], [1.0, 1e-7, 0.0]];
        let mut colours: Vec<[f32; 3]> = vec![];
        for c in pure {
            for (gain, lift) in [(1.0, 0.0), (0.5, 0.0), (0.25, 0.5), (0.8, 0.125), (2.0, 0.0), (1e-6, 0.0), (1.0, -0.25)] {
                colours.push(c.map(|v: f32| v * gain + lift));
            }
        }
        colours.extend([[0.0; 3], [0.5; 3], [1.0; 3], [-0.2; 3], [f32::NAN; 3], [f32::NAN, 0.5, 0.2], [0.3, f32::INFINITY, 0.1], [1e-7, 2e-7, 0.0], [-0.0, 0.0, -0.0]]);
        colours.extend((0..3000).map(|_| [rng.unit(), rng.unit(), rng.unit()]));
        let mut all = vec![];
        for (hue, rest) in [(0.0, 30.0), (100.0, 0.0), (-100.0, 50.0), (37.0, -80.0)] {
            let mut p = Params::default();
            p.hsl = std::array::from_fn(|i| [if i % 3 == 0 { hue } else { -hue * 0.5 }, rest - i as f32 * 7.0, i as f32 * 9.0 - rest]);
            all.push(p);
        }
        for p in &all {
            let aux = Aux { lp: None, big: None, small: None, haze: None };
            let a = ToneArgs::new(&aux, p, Place { scale: 1.0, full: (8, 8), off: (0, 0) }, 8);
            assert!(a.mixer_on);
            let t = Tone::new(&a);
            for chunk in colours.chunks(B) {
                let at = |k: usize| chunk[k.min(chunk.len() - 1)];
                let (mut r, mut g, mut b): (Lanes, Lanes, Lanes) = (std::array::from_fn(|k| at(k)[0]), std::array::from_fn(|k| at(k)[1]), std::array::from_fn(|k| at(k)[2]));
                t.mixer(&mut r, &mut g, &mut b);
                for (k, c) in chunk.iter().enumerate() {
                    // The plain code's mixer step.
                    let (hh, s, v) = rgb_to_hsv(*c);
                    let (i, j, f) = band_pair(hh);
                    let [dh, ds, dl] = [0, 1, 2].map(|n| p.hsl[i][n] * (1.0 - f) + p.hsl[j][n] * f);
                    let want = hsv_to_rgb(hh + dh * 0.3, (s * (1.0 + ds / 100.0)).clamp(0.0, 1.0), (v * (1.0 + dl / 100.0 * 0.4 * s)).max(0.0));
                    let got = [r[k], g[k], b[k]];
                    for n in 0..3 {
                        assert!(got[n].to_bits() == want[n].to_bits() || (got[n].is_nan() && want[n].is_nan()), "mixer on {c:?} (hue {hh}): the block code gives {got:?}, the plain code {want:?}");
                    }
                }
            }
        }
    }

    #[test]
    fn the_avx2_build_is_tried_where_there_is_avx2() {
        #[cfg(target_arch = "x86_64")]
        assert_eq!(Build::best() == Build::Avx2, is_x86_feature_detected!("avx2"));
    }

    /// How long each step takes on a 12 megapixel picture, for the plain code and each build of the block code.
    /// `cargo test --release time_each_step -- --ignored --nocapture` (`TONE_ONLY=text` for the steps named so).
    #[test]
    #[ignore]
    fn time_each_step() {
        let (w, h) = (4256usize, 2832usize);
        let mut rng = Rng(1);
        // A picture with smooth areas and texture, mostly below white with some highlights past it.
        let src: Vec<f32> = (0..w * h * 3).map(|i| {
            let (x, y) = ((i / 3 % w) as f32 / w as f32, (i / 3 / w) as f32 / h as f32);
            (0.02 + 0.7 * x * (1.0 - 0.3 * y) + 0.25 * rng.unit() * y + [0.0, 0.05, 0.1][i % 3]) * if y > 0.95 { 2.0 } else { 1.0 }
        }).collect();
        let lut = cube();
        let cases: Vec<(&str, Box<dyn Fn(&mut Params)>)> = vec![
            ("display curve only", Box::new(|_| {})),
            ("AgX", Box::new(|p| p.agx = true)),
            ("tone", Box::new(|p| (p.contrast, p.highlights, p.shadows) = (20.0, -40.0, 30.0))),
            ("clarity and texture", Box::new(|p| (p.clarity, p.texture) = (30.0, 20.0))),
            ("dehaze", Box::new(|p| p.dehaze = 15.0)),
            ("vibrance", Box::new(|p| p.vibrance = 20.0)),
            ("curves", Box::new(|p| p.curves[0] = vec![[0.0, 0.05], [0.4, 0.5], [1.0, 0.95]])),
            ("mixer", Box::new(|p| p.hsl[0] = [10.0, 10.0, 0.0])),
            ("grading", Box::new(|p| p.grade[0] = [200.0, 20.0, 0.0])),
            ("LUT", Box::new(move |p| (p.lut, p.lut_amt) = (lut.clone(), 70.0))),
            ("vignette", Box::new(|p| p.vig = -20.0)),
            ("grain", Box::new(|p| p.gr_amt = 30.0)),
            ("the benchmark's heavy edit", Box::new(|p| {
                (p.contrast, p.highlights, p.shadows, p.texture, p.clarity, p.dehaze, p.vibrance, p.gr_amt, p.vig) = (20.0, -40.0, 30.0, 20.0, 30.0, 15.0, 20.0, 30.0, -20.0);
                p.hsl[0] = [10.0, 10.0, 0.0];
                p.grade[0] = [200.0, 20.0, 0.0];
            })),
        ];
        let at = Place { scale: 1.0, full: (w as u32, h as u32), off: (0, 0) };
        let cores = rayon::current_num_threads() as f64;
        println!("{:<28} {:>9} {:>9} {:>9}   ns per pixel per core, best build", "", "plain code", "block", "block AVX2");
        let only = std::env::var("TONE_ONLY").ok();
        for (name, set) in cases {
            if only.as_ref().is_some_and(|o| !name.contains(o.as_str())) {
                continue;
            }
            let mut p = Params::default();
            set(&mut p);
            let aux = Aux {
                lp: (p.clarity != 0.0 || p.texture != 0.0).then(|| plane(&mut rng, w * h, 0.0, 1.0, false)),
                big: (p.clarity != 0.0).then(|| plane(&mut rng, w * h, 0.0, 1.0, false)),
                small: (p.texture != 0.0).then(|| plane(&mut rng, w * h, 0.0, 1.0, false)),
                haze: (p.dehaze != 0.0).then(|| plane(&mut rng, w * h, 0.0, 0.3, false)),
            };
            let a = ToneArgs::new(&aux, &p, at, w);
            let mut img = src.clone();
            let mut time = |f: &dyn Fn(&mut [f32])| {
                (0..5).map(|_| {
                    img.copy_from_slice(&src);
                    let s = std::time::Instant::now();
                    f(&mut img);
                    s.elapsed().as_secs_f64() * 1e3
                }).fold(f64::MAX, f64::min)
            };
            let plain_code = time(&|img| tone_reference::run(img, &a));
            let block = time(&|img| run_with(img, &a, Build::Plain));
            let best = time(&|img| run_with(img, &a, Build::best()));
            println!("{name:<28} {plain_code:>7.1} ms {block:>7.1} ms {best:>7.1} ms   {:.1}", best * 1e6 * cores / (w * h) as f64);
        }
    }
}
