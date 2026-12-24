//! Film emulation built from the film's layers: grain and halation worked out per emulsion layer.
//!
//! A colour film is, from the lens side down: the blue-sensitive layer (it makes yellow dye), a yellow filter,
//! the green-sensitive layer (magenta dye), the red-sensitive layer (cyan dye), the base, and on cine film the
//! remjet backing. Each colour layer is coated as a fast sublayer of big crystals over a slow one of small
//! crystals. Black-and-white film is one silver layer with a mix of crystal sizes.
//!
//! **Grain.** Every sublayer has its own grain field. How much of a sublayer develops depends on the exposure
//! it got: the fast, coarse sublayer develops first, so thin parts of a negative (the shadows of the picture)
//! hold only coarse grain, and more exposure brings in the fine sublayer. Reversal (slide) film is the other
//! way round. A sublayer's density fluctuation follows the binomial (Boolean) model: proportional to
//! sqrt(p(1 - p)) for a developed fraction p, and to the grain's diameter (Selwyn's law). Each colour layer's
//! grain lands in its own channel, so colour film has colour grain; silver and chromogenic black and white
//! are grey. Grain shapes come from small tileable textures of real-looking particles: soft dye clouds,
//! clumped cubic silver crystals, or flat tabular (T-grain) plates.
//!
//! **Halation.** Light that gets through every layer reflects off the back of the base and comes up again
//! from below: it meets the red-sensitive layer first, the green one weakly, and hardly reaches the blue one
//! past the yellow filter. So the glow is red, orange near strong sources. A remjet backing (or anti-halation
//! undercoat) absorbs most of that light; without it (CineStill, Reflx Lab, Vision3 with the remjet washed
//! off) the glow is about 20 times stronger. Each bounce spreads the light further, so the glow is a sum of
//! gaussians of widths sigma, sigma*sqrt(2), sigma*sqrt(3). Energy is kept: a flat area stays as it was, and
//! light only moves from bright parts into dark ones.
//!
//! shortcut: the layers' exposures are read back from the finished picture (grain) or taken as the camera's
//! RGB (halation) instead of from measured spectral sensitivities and characteristic curves (those are in
//! `spectral`, for the film stocks it has). Sizes are on the film format the settings name (35 mm by default). Particle sizes and halation strengths follow spektrafilm's measured
//! defaults (see research/film-grain-halation-2026-12-15.md), not scans made for Ferrotype.

use crate::develop::{smooth, wide, Build, Params};
use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use std::sync::OnceLock;

/// The grain model. `Classic` is the original procedural grain (kept so old edits look the same); the others
/// simulate the film's layers.
#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Debug, Default)]
#[serde(rename_all = "lowercase")]
pub enum GrainType {
    #[default]
    Classic,
    /// Colour negative (C-41, ECN-2): three dye layers, each a fast and a slow sublayer.
    Colour,
    /// Colour slide (E-6, K-14): dye layers, with the reversal's tonal behaviour.
    Slide,
    /// Chromogenic black and white (XP2): dye clouds, one layer, grey grain.
    Chromogenic,
    /// Classic black-and-white silver (Tri-X, HP5, Fomapan): clumped cubic crystals.
    Cubic,
    /// Tabular-grain black and white (T-Max): flat plates, finer and more even.
    Tabular,
    /// Ilford's Core-Shell crystals (Delta 100, 400, 3200): a uniform size, finer than cubic, clumping a little.
    CoreShell,
    /// Fujifilm's Super Fine-Σ (Acros II): very small, very even crystals (RMS 7, the lowest of current films).
    Sigma,
}

impl GrainType {
    pub const ALL: [GrainType; 8] = [GrainType::Classic, GrainType::Colour, GrainType::Slide, GrainType::Chromogenic, GrainType::Cubic, GrainType::Tabular, GrainType::CoreShell, GrainType::Sigma];

    pub fn label(self) -> &'static str {
        match self {
            GrainType::Classic => "Classic",
            GrainType::Colour => "Colour negative (dye clouds)",
            GrainType::Slide => "Colour slide (dye clouds)",
            GrainType::Chromogenic => "Chromogenic B&W (XP2)",
            GrainType::Cubic => "Silver, cubic (Tri-X, HP5)",
            GrainType::Tabular => "Silver, tabular (T-Max)",
            GrainType::CoreShell => "Silver, core-shell (Delta)",
            GrainType::Sigma => "Silver, Super Fine-Σ (Acros)",
        }
    }

    /// Has three colour layers (so the Colour slider means something).
    pub fn colour(self) -> bool {
        matches!(self, GrainType::Colour | GrainType::Slide)
    }

    fn shape(self) -> Shape {
        match self {
            GrainType::Cubic => Shape::Cubic,
            GrainType::Tabular => Shape::Tabular,
            GrainType::CoreShell => Shape::CoreShell,
            GrainType::Sigma => Shape::Sigma,
            _ => Shape::Dye,
        }
    }
}

/// Long side of the frame the grain and halation sizes are measured on, in micrometres (35 mm film).
#[cfg(test)]
pub const FRAME_UM: f32 = 36_000.0;

/// One light-sensitive colour layer, top (lens side) first.
pub struct Layer {
    #[allow(dead_code)] // documents the stack; shown in tests and the research notes
    pub name: &'static str,
    /// The output channel its dye controls (0 red, 1 green, 2 blue).
    pub channel: usize,
    /// Grain diameter relative to the green layer. The blue-sensitive layer has the biggest crystals (its
    /// dye clouds have about twice the area: spektrafilm particle_scale 1.6, 1.6, 3.2).
    pub size: f32,
    /// Share of the light reflected off the base that this layer catches, relative to the red layer
    /// (spektrafilm halation strengths 0.30, 0.10, 0.015 with no anti-halation layer).
    pub halation: f32,
}

pub const LAYERS: [Layer; 3] = [
    Layer { name: "Blue-sensitive (yellow dye)", channel: 2, size: 1.41, halation: 0.05 },
    Layer { name: "Green-sensitive (magenta dye)", channel: 1, size: 1.0, halation: 0.33 },
    Layer { name: "Red-sensitive (cyan dye)", channel: 0, size: 1.0, halation: 1.0 },
];

/// A sublayer: the exposure range (stops from mid grey) over which it develops, its diameter relative to the
/// layer's, and the seed of its grain field.
struct Sub {
    from: f32,
    to: f32,
    size: f32,
}

/// Fast (big crystals, develops first) then slow (small crystals). spektrafilm's particle_scale_layers for
/// fast/mid/slow is 2.0, 1.0, 0.5 in area: 1.41 and 0.71 in diameter, mid folded into the two.
const SUBS: [Sub; 2] = [Sub { from: -6.5, to: 0.5, size: 1.41 }, Sub { from: -2.0, to: 5.0, size: 0.71 }];

/// Halation of the red layer with an anti-halation backing (remjet, or an undercoat) and without one.
/// spektrafilm's presets: strong anti-halation 0.015, none (remjet removed) 0.30.
pub const HAL_BACKED: f32 = 0.015;
pub const HAL_BARE: f32 = 0.30;

/// First-bounce spread of halation in micrometres. Light scattered in the emulsion at more than the critical
/// angle (about 42° for a base of index 1.5) is totally reflected at the back of the base and comes back at
/// 2·t·tan(42°) ≈ 1.8·t or further: about 200 µm for a 110–125 µm base. spektrafilm uses a gaussian of 50–65
/// µm, which leaves the glow as a thin fringe; 120 µm puts its mass near that ring. Size scales it.
pub const HAL_SIGMA_UM: f32 = 120.0;

/// How much of the first bounce's middle is hollowed out (see `halation`).
const RING_CUT: f32 = 0.5;

/// Brightest light that feeds halation, in linear units (white = 1): about 3.5 stops over white.
const SRC_CAP: f32 = 12.0;

// ---------- grain textures ----------

#[derive(Clone, Copy)]
enum Shape {
    Dye,
    Cubic,
    Tabular,
    CoreShell,
    Sigma,
}

/// Side of a grain texture (a power of two, so wrapping is a mask).
const TEX: usize = 1024;
/// Mean grain radius in texels.
const TEX_R: f32 = 4.0;

struct Texture {
    v: Vec<f32>,
}

fn rng(state: &mut u64) -> f32 {
    // splitmix64: fast, and the same everywhere, so grain doesn't change between runs or machines.
    *state = state.wrapping_add(0x9E37_79B9_7F4A_7C15);
    let mut z = *state;
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^= z >> 31;
    (z >> 40) as f32 / (1u64 << 24) as f32
}

/// A normal random number (Box–Muller).
fn normal(s: &mut u64) -> f32 {
    let (a, b) = (rng(s).max(1e-7), rng(s));
    (-2.0 * a.ln()).sqrt() * (std::f32::consts::TAU * b).cos()
}

/// A tileable field of grains of one shape, scaled to mean 0 and standard deviation 1.
fn make_texture(shape: Shape) -> Texture {
    let n = TEX;
    let mask = n as i32 - 1;
    let mut s: u64 = match shape {
        Shape::Dye => 0xD1E,
        Shape::Cubic => 0xC0BE,
        Shape::Tabular => 0x7AB,
        Shape::CoreShell => 0xC5E1,
        Shape::Sigma => 0x516A,
    };
    // Spread of grain sizes (sigma of ln radius), most particles in a clump, edge softness (fraction of the
    // radius), most elongation, and the particles' total area over the texture's (dye clouds overlap and add up;
    // each silver plane below gets twice its share, so it covers about half its area, where binomial grain is
    // most even, as at mid density).
    let (spread, clump, soft, stretch, cover) = match shape {
        // Dye clouds: soft round blobs, wide in size, adding up where they overlap.
        Shape::Dye => (0.35, 1, 1.0, 1.15, 3.0),
        // Cubic silver: crystals in clumps of a few, hard edged, varied sizes.
        Shape::Cubic => (0.45, 3, 0.55, 1.35, 1.0),
        // Tabular: flat plates, even in size, seldom clumped, crisp edges.
        Shape::Tabular => (0.18, 1, 0.4, 1.3, 0.75),
        // Core-shell: octahedral crystals of one controlled size (a narrow spread), rounder than T-grains, in
        // small clumps; Ilford puts Delta 400's grain near FP4's, finer than HP5's.
        Shape::CoreShell => (0.22, 2, 0.5, 1.15, 0.85),
        // Super Fine-Σ: the most even of all, tiny and seldom clumped; soft-edged at the sizes it is seen at.
        Shape::Sigma => (0.12, 1, 0.6, 1.1, 0.9),
    };
    // Silver lies through the emulsion's depth: the light that gets through meets several planes of grains,
    // so the field is the sum of a few independent planes (each opaque where its grains are), which gives the
    // mottle its in-between tones. Dye clouds already add up.
    let opaque = !matches!(shape, Shape::Dye);
    let planes = if opaque { 3 } else { 1 };
    let mut v = vec![0f32; n * n];
    for _ in 0..planes {
        let target = cover / planes as f32 * (n * n) as f32 * if opaque { 2.0 } else { 1.0 };
        let mut placed = 0.0;
        // Opaque silver: coverage is 1 - product of (1 - each particle), kept as "light let through".
        let mut pl = vec![if opaque { 1.0f32 } else { 0.0 }; n * n];
        while placed < target {
            let (cx, cy) = (rng(&mut s) * n as f32, rng(&mut s) * n as f32);
            let parts = 1 + (rng(&mut s) * clump as f32) as usize;
            for k in 0..parts {
                let r = TEX_R * (spread * normal(&mut s) - spread * spread / 2.0).exp() / (parts as f32).sqrt().max(1.0).powf(0.5);
                let (ox, oy) = if k == 0 { (0.0, 0.0) } else { ((rng(&mut s) - 0.5) * 1.6 * r, (rng(&mut s) - 0.5) * 1.6 * r) };
                let (px, py) = (cx + ox, cy + oy);
                let ang = rng(&mut s) * std::f32::consts::PI;
                let el = 1.0 + (stretch - 1.0) * rng(&mut s);
                placed += std::f32::consts::PI * r * r * el;
                let (ca, sa) = (ang.cos(), ang.sin());
                let amp = if opaque { 1.0 } else { 0.6 + 0.4 * rng(&mut s) };
                let ext = (r * el + 1.5).ceil() as i32;
                for dy in -ext..=ext {
                    for dx in -ext..=ext {
                        let (fx, fy) = (px.floor() as i32 + dx, py.floor() as i32 + dy);
                        let (rx, ry) = (fx as f32 + 0.5 - px, fy as f32 + 0.5 - py);
                        // Elliptical distance, in units of the radius.
                        let (u, w) = ((rx * ca + ry * sa) / el, -rx * sa + ry * ca);
                        let d = (u * u + w * w).sqrt() / r;
                        let k = if opaque {
                            1.0 - smooth(1.0 - soft, 1.0, d)
                        } else {
                            let t = (1.0 - d * d).max(0.0);
                            t * t
                        };
                        if k <= 0.0 {
                            continue;
                        }
                        let i = ((fy & mask) as usize) * n + (fx & mask) as usize;
                        if opaque {
                            pl[i] *= 1.0 - k * amp;
                        } else {
                            pl[i] += k * amp;
                        }
                    }
                }
            }
        }
        for (t, q) in v.iter_mut().zip(&pl) {
            *t += if opaque { 1.0 - q } else { *q };
        }
    }
    let mean = v.iter().map(|x| *x as f64).sum::<f64>() / v.len() as f64;
    let var = v.iter().map(|x| (*x as f64 - mean).powi(2)).sum::<f64>() / v.len() as f64;
    let sd = var.sqrt().max(1e-9);
    v.iter_mut().for_each(|x| *x = ((*x as f64 - mean) / sd) as f32);
    Texture { v }
}

fn texture(shape: Shape) -> &'static Texture {
    static T: [OnceLock<Texture>; 5] = [OnceLock::new(), OnceLock::new(), OnceLock::new(), OnceLock::new(), OnceLock::new()];
    let i = shape as usize;
    T[i].get_or_init(|| make_texture(shape))
}

impl Texture {
    /// The two rows and the weight between them for texture row coordinate `v`.
    #[inline]
    fn rows(&self, v: f32) -> (&[f32], &[f32], f32) {
        let fv = v.floor();
        let m = TEX as i64 - 1;
        let y0 = (fv as i64 & m) as usize;
        let y1 = (y0 + 1) & m as usize;
        (&self.v[y0 * TEX..y0 * TEX + TEX], &self.v[y1 * TEX..y1 * TEX + TEX], v - fv)
    }

    /// Bilinear sample, wrapping.
    #[cfg(test)]
    fn at(&self, u: f32, v: f32) -> f32 {
        let (fu, fv) = (u.floor(), v.floor());
        let (tu, tv) = (u - fu, v - fv);
        let m = TEX as i64 - 1;
        let (x0, y0) = ((fu as i64 & m) as usize, (fv as i64 & m) as usize);
        let (x1, y1) = ((x0 + 1) & m as usize, (y0 + 1) & m as usize);
        let r0 = &self.v[y0 * TEX..y0 * TEX + TEX];
        let r1 = &self.v[y1 * TEX..y1 * TEX + TEX];
        let a = r0[x0] + (r0[x1] - r0[x0]) * tu;
        let b = r1[x0] + (r1[x1] - r1[x0]) * tu;
        a + (b - a) * tv
    }
}

// ---------- grain ----------

/// Mean grain radius in micrometres for the Size slider (0–100); 25 (the default) is 7 µm, about the size of
/// the visible clumps of an ISO 200–400 film (perceived grain is 6–30 µm across).
pub fn grain_radius_um(size: f32) -> f32 {
    2.0 + size.max(0.0) / 100.0 * 20.0
}

/// Fraction of a sublayer developed at `stops` from mid grey (slides: reversed), with a little fog.
#[inline]
fn developed(sub: &Sub, stops: f32) -> f32 {
    0.02 + 0.83 * smooth(sub.from, sub.to, stops)
}

/// Density fluctuation scale of a sublayer at `stops`: binomial sqrt(p(1-p)) times the grain diameter, and a
/// share for the fast sublayer that Roughness sets.
#[inline]
fn sub_sigma(sub: &Sub, i: usize, stops: f32, fast_share: f32) -> f32 {
    let p = developed(sub, stops);
    let share = if i == 0 { fast_share } else { 1.0 - fast_share };
    share * (p * (1.0 - p)).sqrt() * sub.size
}

/// How much a density change shows in the finished picture at display value `e`: the print (or the slide
/// viewed) is an S-curve of log exposure, whose slope goes as e(1 - e). Normalised to 1 at mid grey.
#[inline]
fn visible(e: f32) -> f32 {
    let e = e.clamp(0.0, 1.0);
    4.0 * e * (1.0 - e)
}

/// Stops from mid grey of a display (sRGB-encoded) value.
#[inline]
fn stops_of(e: f32) -> f32 {
    let lin = crate::load::srgb_to_linear(e.clamp(1e-4, 1.0)).max(1e-5);
    (lin / 0.18).log2()
}

/// How much of the grain is left when each pixel shows the average of what falls in it: all of it for grains of
/// 0.8 pixels' radius and up, less the more of them share a pixel. Measured: a full-size picture made smaller has
/// this much grain, so the preview and a small export have as much as the full one seen at their size.
fn seen_at(r_px: f32) -> f32 {
    let r = r_px.min(0.8);
    r * (1.25 + 0.55 * (1.0 - smooth(0.18, 0.45, r)))
}

/// Peak density-fluctuation scale over tones (for normalising the Amount slider), for the given fast share.
fn peak_sigma(slide: bool, fast_share: f32) -> f32 {
    (0..=64).map(|k| k as f32 / 64.0).map(|e| {
        let st = if slide { -stops_of(e) } else { stops_of(e) };
        let s: f32 = SUBS.iter().enumerate().map(|(i, s)| sub_sigma(s, i, st, fast_share).powi(2)).sum::<f32>().sqrt();
        s * visible(e)
    }).fold(0.0, f32::max)
}

/// Add film grain to a finished (display-encoded) image: `img` is `w` wide, at `off` in an output whose long
/// side is `long` pixels.
pub fn grain(img: &mut [f32], w: usize, off: (usize, usize), long: f32, p: &Params) {
    grain_with(img, w, off, long, p, Build::best())
}

/// Entries in the tables of grain strength by display value.
const GRAIN_LUT: usize = 1024;

/// What `grain` works out from the settings before it touches a pixel.
struct GrainArgs<'a> {
    tex: &'a Texture,
    colour: bool,
    layers: &'a [Layer],
    /// Texels per output pixel down and across, and an offset across and down, for each (layer, sublayer).
    fields: Vec<(f32, f32, f32, f32)>,
    /// Each sublayer's grain strength by display value.
    tables: Vec<[f32; GRAIN_LUT + 1]>,
    hi: f32,
    chroma: f32,
    off: (usize, usize),
}

fn grain_with(img: &mut [f32], w: usize, off: (usize, usize), long: f32, p: &Params, build: Build) {
    let t = p.gr_type;
    if p.gr_amt <= 0.0 || t == GrainType::Classic || w == 0 {
        return;
    }
    // The blocks work out texture columns as 32-bit whole numbers: at four texels a pixel at most, that holds
    // for any picture short of sixteen million pixels wide.
    if w.saturating_add(off.0) >= 1 << 24 {
        return grain_plain(img, w, off, long, p);
    }
    let tex = texture(t.shape());
    let slide = t == GrainType::Slide;
    let fast_share = 0.2 + p.gr_rough.clamp(0.0, 100.0) / 100.0 * 0.5;
    let r_px = grain_radius_um(p.gr_size) * long / p.format.long_um();
    let px_avg = seen_at(r_px);
    let size_gain = (grain_radius_um(p.gr_size) / grain_radius_um(25.0)).sqrt();
    let amp = p.gr_amt / 100.0 * 0.11 * size_gain * px_avg / peak_sigma(slide, fast_share);
    let hi = 1.0 - p.gr_hi / 100.0;
    let chroma = if t.colour() { p.gr_color.clamp(0.0, 100.0) / 100.0 } else { 0.0 };
    let layers: &[Layer] = if t.colour() { &LAYERS } else { &LAYERS[1..2] };
    let fields: Vec<(f32, f32, f32, f32)> = layers.iter().enumerate().flat_map(|(li, l)| {
        SUBS.iter().enumerate().map(move |(si, s)| {
            let k = (TEX_R / (r_px * l.size * s.size).max(1e-3)).min(4.0);
            let f = (li * 2 + si) as f32;
            (k, if (li + si) % 2 == 1 { -k } else { k }, 97.0 + f * 331.7, 211.0 + f * 517.3)
        })
    }).collect();
    let tables: Vec<[f32; GRAIN_LUT + 1]> = (0..SUBS.len()).map(|si| std::array::from_fn(|k| {
        let e = k as f32 / GRAIN_LUT as f32;
        let st = if slide { -stops_of(e) } else { stops_of(e) };
        sub_sigma(&SUBS[si], si, st, fast_share) * visible(e) * amp
    })).collect();
    let a = GrainArgs { tex, colour: t.colour(), layers, fields, tables, hi, chroma, off };
    img.par_chunks_mut(w * 3).enumerate().for_each(|(y, row)| match build {
        Build::Plain => grain_row(&a, y, row),
        // SAFETY: `Build::Avx2` is only made where the processor has AVX2.
        #[cfg(target_arch = "x86_64")]
        Build::Avx2 => unsafe { grain_row_avx2(&a, y, row) },
    });
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
fn grain_row_avx2(a: &GrainArgs, y: usize, row: &mut [f32]) {
    grain_row_body(a, y, row)
}

fn grain_row(a: &GrainArgs, y: usize, row: &mut [f32]) {
    grain_row_body(a, y, row)
}

/// Pixels in a block.
const GB: usize = 64;
type Lanes = [f32; GB];

/// A block of pixels into its red, green and blue lanes (lanes past the end of a short block are left).
#[inline(always)]
fn split(px: &[f32], r: &mut Lanes, g: &mut Lanes, b: &mut Lanes) {
    if let Some(px) = px.as_chunks::<3>().0.first_chunk::<GB>() {
        for l in 0..GB {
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
    if let Some(px) = px.as_chunks_mut::<3>().0.first_chunk_mut::<GB>() {
        for l in 0..GB {
            px[l] = [r[l], g[l], b[l]];
        }
    } else {
        for (l, c) in px.as_chunks_mut::<3>().0.iter_mut().enumerate() {
            *c = [r[l], g[l], b[l]];
        }
    }
}

/// One row of `grain`, 64 pixels at a time: for each grain field of a block, where every pixel falls in the
/// texture, then the four texels around it, then the blend. The same operations in the same order as
/// `grain_plain` for every pixel (the tests compare the bits).
#[inline(always)]
fn grain_row_body(a: &GrainArgs, y: usize, row: &mut [f32]) {
    let gy = (y + a.off.1) as f32;
    // Each field's two texture rows for this image row.
    let first: &[f32; TEX] = a.tex.v.first_chunk().expect("a texture has rows");
    let mut rows = [(first, first, 0f32); 6];
    for (i, (k, _, _, oy)) in a.fields.iter().enumerate() {
        let (r0, r1, tv) = a.tex.rows(gy * k + oy);
        rows[i] = (r0.first_chunk().expect("a whole row"), r1.first_chunk().expect("a whole row"), tv);
    }
    let x0 = a.off.0 as i32;
    let root3 = 3f32.sqrt();
    for (block, px) in row.chunks_mut(3 * GB).enumerate() {
        // Lanes past the end of a short block hold an ordinary value and are not stored.
        let (mut e0, mut e1, mut e2) = ([0.5f32; GB], [0.5f32; GB], [0.5f32; GB]);
        split(px, &mut e0, &mut e1, &mut e2);
        let (mut gx, mut le, mut keep) = ([0f32; GB], [0f32; GB], [0f32; GB]);
        for l in 0..GB {
            gx[l] = ((block * GB + l) as i32 + x0) as f32;
            le[l] = 0.2126 * e0[l] + 0.7152 * e1[l] + 0.0722 * e2[l];
            keep[l] = 1.0 - a.hi * smooth(0.55, 0.95, le[l]);
        }
        let mut d = [[0f32; GB]; 3];
        for (li, layer) in a.layers.iter().enumerate() {
            // The layer's own exposure: its channel for colour film, brightness for black and white.
            let ev: &Lanes = if a.colour { [&e0, &e1, &e2][layer.channel] } else { &le };
            // Its place in the strength tables. (`max` then `min` is `clamp` but for a value that is not a
            // number, which `clamp` hands on and the conversion then counts as 0: the same place.)
            let mut at = [0u32; GB];
            for l in 0..GB {
                // SAFETY: from 0.5 to GRAIN_LUT + 0.5.
                at[l] = unsafe { (ev[l].max(0.0).min(1.0) * GRAIN_LUT as f32 + 0.5).to_int_unchecked::<i32>() } as u32;
            }
            let mut g = [0f32; GB];
            for si in 0..SUBS.len() {
                let (_, kx, ox, _) = a.fields[li * 2 + si];
                let (r0, r1, tv) = rows[li * 2 + si];
                let table = &a.tables[si];
                let (mut i0, mut tu) = ([0u32; GB], [0f32; GB]);
                for l in 0..GB {
                    let u = gx[l] * kx + ox;
                    // `u.floor()` and the whole number it is. SAFETY: u is within four times 2^24 and a little.
                    let t = unsafe { u.to_int_unchecked::<i32>() };
                    let fi = t - (t as f32 > u) as i32;
                    i0[l] = (fi & (TEX as i32 - 1)) as u32;
                    tu[l] = u - fi as f32;
                }
                let (mut a0, mut a1, mut b0, mut b1, mut s) = ([0f32; GB], [0f32; GB], [0f32; GB], [0f32; GB], [0f32; GB]);
                for l in 0..GB {
                    let (xa, xb) = (i0[l] as usize & (TEX - 1), (i0[l] as usize + 1) & (TEX - 1));
                    (a0[l], a1[l], b0[l], b1[l]) = (r0[xa], r0[xb], r1[xa], r1[xb]);
                    s[l] = table[(at[l] as usize).min(GRAIN_LUT)];
                }
                for l in 0..GB {
                    let ra = a0[l] + (a1[l] - a0[l]) * tu[l];
                    let rb = b0[l] + (b1[l] - b0[l]) * tu[l];
                    g[l] += (ra + (rb - ra) * tv) * s[l];
                }
            }
            for l in 0..GB {
                g[l] *= keep[l];
            }
            if a.colour {
                d[layer.channel] = g;
            } else {
                d = [g; 3];
            }
        }
        if a.colour {
            // Each dye layer's grain is its own; Colour below 100 pulls them toward one grey grain of the
            // same strength.
            for l in 0..GB {
                let m = (d[0][l] + d[1][l] + d[2][l]) / 3.0 * root3;
                (d[0][l], d[1][l], d[2][l]) = (m + (d[0][l] - m) * a.chroma, m + (d[1][l] - m) * a.chroma, m + (d[2][l] - m) * a.chroma);
            }
        }
        for l in 0..GB {
            (e0[l], e1[l], e2[l]) = (e0[l] + d[0][l], e1[l] + d[1][l], e2[l] + d[2][l]);
        }
        join(px, &e0, &e1, &e2);
    }
}

/// `grain` one pixel at a time, as it was first written: what the blocks are compared with in the tests, and
/// what runs for a picture too wide for them.
fn grain_plain(img: &mut [f32], w: usize, off: (usize, usize), long: f32, p: &Params) {
    let t = p.gr_type;
    if p.gr_amt <= 0.0 || t == GrainType::Classic || w == 0 {
        return;
    }
    let tex = texture(t.shape());
    let slide = t == GrainType::Slide;
    let fast_share = 0.2 + p.gr_rough.clamp(0.0, 100.0) / 100.0 * 0.5;
    let r_px = grain_radius_um(p.gr_size) * long / p.format.long_um();
    // Grain much smaller than a pixel averages out inside it (Selwyn): fainter, but kept visible so the
    // slider still does something on a small preview.
    let px_avg = seen_at(r_px);
    // Bigger grain is grainier (sqrt of the diameter ratio: a gentler version of Selwyn's law, so Size
    // stays a size control).
    let size_gain = (grain_radius_um(p.gr_size) / grain_radius_um(25.0)).sqrt();
    let amp = p.gr_amt / 100.0 * 0.11 * size_gain * px_avg / peak_sigma(slide, fast_share);
    let hi = 1.0 - p.gr_hi / 100.0;
    let chroma = if t.colour() { p.gr_color.clamp(0.0, 100.0) / 100.0 } else { 0.0 };
    let layers: &[Layer] = if t.colour() { &LAYERS } else { &LAYERS[1..2] };
    // Texels per output pixel for each (layer, sublayer), and a far-apart offset per field so they don't line up;
    // every other field is mirrored (a negative step), which keeps reads along texture rows.
    let fields: Vec<(f32, f32, f32, f32)> = layers.iter().enumerate().flat_map(|(li, l)| {
        SUBS.iter().enumerate().map(move |(si, s)| {
            // Grain under about a pixel looks the same whatever the step (each pixel lands on a different grain);
            // capping the step keeps texture reads near each other, so a small preview stays fast.
            let k = (TEX_R / (r_px * l.size * s.size).max(1e-3)).min(4.0);
            let f = (li * 2 + si) as f32;
            (k, if (li + si) % 2 == 1 { -k } else { k }, 97.0 + f * 331.7, 211.0 + f * 517.3)
        })
    }).collect();
    // Each sublayer's grain strength by display value (exposure, development and print slope), as tables: the
    // log and the sRGB decode per pixel and layer cost more than the grain itself.
    const LUT: usize = 1024;
    let tables: Vec<Vec<f32>> = (0..SUBS.len()).map(|si| (0..=LUT).map(|k| {
        let e = k as f32 / LUT as f32;
        let st = if slide { -stops_of(e) } else { stops_of(e) };
        sub_sigma(&SUBS[si], si, st, fast_share) * visible(e) * amp
    }).collect()).collect();
    let at = |si: usize, e: f32| tables[si][(e.clamp(0.0, 1.0) * LUT as f32 + 0.5) as usize];
    let (x0, y0) = off;
    img.par_chunks_mut(w * 3).enumerate().for_each(|(y, row)| {
        let gy = (y + y0) as f32;
        // Each field's two texture rows for this image row.
        let rows: Vec<(&[f32], &[f32], f32)> = fields.iter().map(|(k, _, _, oy)| tex.rows(gy * k + oy)).collect();
        for (x, px) in row.chunks_exact_mut(3).enumerate() {
            let gx = (x + x0) as f32;
            let e = [px[0], px[1], px[2]];
            let le = 0.2126 * e[0] + 0.7152 * e[1] + 0.0722 * e[2];
            let keep_hi = 1.0 - hi * smooth(0.55, 0.95, le);
            let mut d = [0f32; 3];
            for (li, l) in layers.iter().enumerate() {
                // The layer's own exposure: its channel for colour film, brightness for black and white.
                let ev = if t.colour() { e[l.channel] } else { le };
                let mut g = 0.0;
                for si in 0..SUBS.len() {
                    let (_, kx, ox, _) = fields[li * 2 + si];
                    let (r0, r1, tv) = rows[li * 2 + si];
                    let u = gx * kx + ox;
                    let fu = u.floor();
                    let x0 = (fu as i32 & (TEX as i32 - 1)) as usize;
                    let x1 = (x0 + 1) & (TEX - 1);
                    let tu = u - fu;
                    let a = r0[x0] + (r0[x1] - r0[x0]) * tu;
                    let b = r1[x0] + (r1[x1] - r1[x0]) * tu;
                    g += (a + (b - a) * tv) * at(si, ev);
                }
                let g = g * keep_hi;
                if t.colour() {
                    d[l.channel] = g;
                } else {
                    d = [g; 3];
                }
            }
            if t.colour() {
                // Each dye layer's grain is its own; Colour below 100 pulls them toward one grey grain of the
                // same strength.
                let m = (d[0] + d[1] + d[2]) / 3.0 * 3f32.sqrt();
                d = d.map(|v| m + (v - m) * chroma);
            }
            for k in 0..3 {
                px[k] += d[k];
            }
        }
    });
}

// ---------- halation ----------

/// Strength of the red layer's halation: the backing's, times the Amount slider (50 = the film as made).
pub fn halation_strength(p: &Params) -> f32 {
    (if p.hal_remjet { HAL_BACKED } else { HAL_BARE }) * p.hal_amt.max(0.0) / 50.0
}

/// Film halation on a linear (scene) image, by layer: light reflected off the back of the base re-exposes the
/// red layer, then the green, hardly the blue. `long` = long side of the whole output in pixels.
pub fn halation(img: &mut [f32], w: usize, h: usize, long: f32, p: &Params) {
    halation_with(img, w, h, long, p, Build::best())
}

fn halation_with(img: &mut [f32], w: usize, h: usize, long: f32, p: &Params, build: Build) {
    let a_red = halation_strength(p);
    if a_red <= 0.0 || w == 0 || h == 0 {
        return;
    }
    let sigma = HAL_SIGMA_UM * (p.hal_size.max(0.0) / 40.0).max(0.05) * long / p.format.long_um();
    // Lights clipped in the file were far brighter on the film: above Threshold, the light that reaches the
    // base is boosted (as spektrafilm's highlight boost), so lamps and the sun glow as they would on film.
    let t = 0.15 + p.hal_thr / 100.0 * 0.85;
    // The glow is smooth: work on a copy shrunk by f (box average), blur there, and scale the glow back up.
    let f = ((sigma / 3.0) as usize).max(1);
    let (sw, sh) = (w.div_ceil(f), h.div_ceil(f));
    let sig = sigma / f as f32;
    // Black-and-white film is one silver emulsion: the reflected light exposes it whatever its colour, so the
    // glow is grey (the red layer's strength in every channel).
    let a_of = |c: usize| if p.bw { a_red } else { LAYERS.iter().find(|l| l.channel == c).map_or(0.0, |l| a_red * l.halation) };
    // The light that reaches the base, all three channels in one pass over the image. Capped: a lamp already
    // far over white in a RAW file isn't boosted past what a clipped one gets.
    let mut small = [vec![0f32; sw * sh], vec![0f32; sw * sh], vec![0f32; sw * sh]];
    {
        let [s0, s1, s2] = &mut small;
        let img: &[f32] = img;
        s0.par_chunks_mut(sw).zip(s1.par_chunks_mut(sw)).zip(s2.par_chunks_mut(sw)).enumerate().for_each_init(|| vec![0f32; w * 3], |vals, (sy, ((o0, o1), o2))| {
            let (ya, yb) = (sy * f, (sy * f + f).min(h));
            let rows = &img[ya * w * 3..yb * w * 3];
            match build {
                Build::Plain => lit_rows(rows, w, f, t, vals, [o0, o1, o2]),
                // SAFETY: `Build::Avx2` is only made where the processor has AVX2.
                #[cfg(target_arch = "x86_64")]
                Build::Avx2 => unsafe { lit_rows_avx2(rows, w, f, t, vals, [o0, o1, o2]) },
            }
        });
    }
    // Each channel's glow (none for the blue layer behind the yellow filter, with a backing: nothing to see
    // there). The channels are small planes and are worked out side by side, as are a channel's three blurs.
    let mut glow: [Vec<f32>; 3] = [vec![], vec![], vec![]];
    glow.par_iter_mut().enumerate().for_each(|(c, glow)| {
        let a = a_of(c);
        if a * 1000.0 < 1.0 {
            return;
        }
        let src = &small[c];
        // Three bounces, each half the last, spreading sigma*sqrt(k). The second and third are blurred as one
        // gaussian with the same spread (sigma*sqrt(7/3)): the tail is smooth, and that saves two blurs.
        // Light meeting the back of the base at less than the critical angle mostly leaves (about 4% is
        // reflected), so little comes back right under the source: the first bounce is a ring. Taking away a
        // narrower blur (`core`) hollows its middle; the energy taken is given back to the ring.
        let (b1, (tail, core)) = rayon::join(
            || crate::develop::blur_exact(src, sw, sh, sig),
            || rayon::join(|| crate::develop::blur_exact(src, sw, sh, sig * (7.0f32 / 3.0).sqrt()), || crate::develop::blur_exact(src, sw, sh, sig * 0.45)),
        );
        *glow = b1.par_iter().zip(&tail).zip(&core).map(|((x, z), k)| {
            let ring = ((x - RING_CUT * k) / (1.0 - RING_CUT)).max(0.0);
            a * (4.0 / 7.0 * ring + 3.0 / 7.0 * z)
        }).collect();
    });
    let norm = [0, 1, 2].map(|c| 1.0 / (1.0 + a_of(c)));
    let cols = wide::columns(w, sw, f);
    let g = Glow { glow: [&glow[0], &glow[1], &glow[2]], norm, sw, sh, f, w, x0: &cols.0, x1: &cols.1, tx: &cols.2 };
    img.par_chunks_mut(w * 3 * GLOW_ROWS).enumerate().for_each_init(|| vec![0f32; w * 6], |rows, (task, part)| match build {
        Build::Plain => glow_rows(&g, task * GLOW_ROWS, rows, part),
        // SAFETY: as above.
        #[cfg(target_arch = "x86_64")]
        Build::Avx2 => unsafe { glow_rows_avx2(&g, task * GLOW_ROWS, rows, part) },
    });
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
fn lit_rows_avx2(rows: &[f32], w: usize, f: usize, t: f32, vals: &mut [f32], out: [&mut [f32]; 3]) {
    lit_rows_body(rows, w, f, t, vals, out)
}

fn lit_rows(rows: &[f32], w: usize, f: usize, t: f32, vals: &mut [f32], out: [&mut [f32]; 3]) {
    lit_rows_body(rows, w, f, t, vals, out)
}

/// One row of the small copy: the light that reaches the base, averaged over `f` by `f` pixels. `rows` are the
/// picture's rows that go into it. Each average adds its pixels up in the order they lie in the picture, row
/// after row (`add_to_runs` keeps several of those sums going side by side).
#[inline(always)]
fn lit_rows_body(rows: &[f32], w: usize, f: usize, t: f32, vals: &mut [f32], out: [&mut [f32]; 3]) {
    let n = rows.len() / (w * 3);
    let (v0, rest) = vals.split_at_mut(w);
    let (v1, v2) = rest.split_at_mut(w);
    let [o0, o1, o2] = out;
    for row in rows.chunks_exact(w * 3) {
        for (block, px) in row.chunks(3 * GB).enumerate() {
            let n = px.len() / 3;
            // Lanes past the end of a short block hold an ordinary value and are not stored.
            let (mut r, mut g, mut b) = ([0.5f32; GB], [0.5f32; GB], [0.5f32; GB]);
            split(px, &mut r, &mut g, &mut b);
            for l in 0..GB {
                let y = 0.2126 * r[l] + 0.7152 * g[l] + 0.0722 * b[l];
                let k = 1.0 + 8.0 * smooth(t, t + 0.35, y);
                (r[l], g[l], b[l]) = ((r[l] * k).min(SRC_CAP), (g[l] * k).min(SRC_CAP), (b[l] * k).min(SRC_CAP));
            }
            let at = block * GB;
            v0[at..at + n].copy_from_slice(&r[..n]);
            v1[at..at + n].copy_from_slice(&g[..n]);
            v2[at..at + n].copy_from_slice(&b[..n]);
        }
        wide::add_to_runs(v0, f, o0);
        wide::add_to_runs(v1, f, o1);
        wide::add_to_runs(v2, f, o2);
    }
    wide::to_means(o0, w, f, n);
    wide::to_means(o1, w, f, n);
    wide::to_means(o2, w, f, n);
}

/// Rows of the picture handled by one task when the glow is added.
const GLOW_ROWS: usize = 32;

/// The blurred glow of each channel (empty: none) at the small size, and how to bring it back to full size.
struct Glow<'a> {
    glow: [&'a [f32]; 3],
    norm: [f32; 3],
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
fn glow_rows_avx2(a: &Glow, ya: usize, rows: &mut [f32], part: &mut [f32]) {
    glow_rows_body(a, ya, rows, part)
}

fn glow_rows(a: &Glow, ya: usize, rows: &mut [f32], part: &mut [f32]) {
    glow_rows_body(a, ya, rows, part)
}

/// Adds the glow to rows of the picture from `ya`. Every pixel's glow lies between four values of the small
/// copy: the two rows of the small copy are first brought to full width (once for all the picture rows that
/// fall between them: `rows` holds them, a top and a bottom one for each channel), then each picture row is a
/// plain loop.
#[inline(always)]
fn glow_rows_body(a: &Glow, ya: usize, rows: &mut [f32], part: &mut [f32]) {
    let (sw, sh, w) = (a.sw, a.sh, a.w);
    let (tops, bots) = rows.split_at_mut(w * 3);
    // Which rows of the small copy `tops` and `bots` hold.
    let (mut have_top, mut have_bot) = (usize::MAX, usize::MAX);
    for (j, row) in part.chunks_mut(w * 3).enumerate() {
        let fy = (((ya + j) as f32 + 0.5) / a.f as f32 - 0.5).clamp(0.0, (sh - 1) as f32);
        let (y0, ty) = (fy as usize, fy.fract());
        let y1 = (y0 + 1).min(sh - 1);
        for c in 0..3 {
            let g = a.glow[c];
            if g.is_empty() {
                continue;
            }
            let (top, bot) = (&mut tops[c * w..(c + 1) * w], &mut bots[c * w..(c + 1) * w]);
            if have_top != y0 {
                if have_bot == y0 {
                    top.copy_from_slice(bot);
                } else {
                    wide::widen(&g[y0 * sw..(y0 + 1) * sw], a.x0, a.x1, a.tx, top);
                }
            }
            if have_bot != y1 {
                if y1 == y0 {
                    bot.copy_from_slice(top);
                } else {
                    wide::widen(&g[y1 * sw..(y1 + 1) * sw], a.x0, a.x1, a.tx, bot);
                }
            }
        }
        (have_top, have_bot) = (y0, y1);
        for (block, px) in row.chunks_mut(3 * GB).enumerate() {
            let n = px.len() / 3;
            let mut e = [[0f32; GB]; 3];
            {
                let [e0, e1, e2] = &mut e;
                split(px, e0, e1, e2);
            }
            for c in 0..3 {
                if a.glow[c].is_empty() {
                    continue;
                }
                let (top, bot) = (&tops[c * w + block * GB..][..n], &bots[c * w + block * GB..][..n]);
                let (e, norm) = (&mut e[c], a.norm[c]);
                if let (Some(top), Some(bot)) = (top.first_chunk::<GB>(), bot.first_chunk::<GB>()) {
                    for l in 0..GB {
                        // Energy kept: (E + a * spread light) / (1 + a), so a flat area is unchanged.
                        e[l] = (e[l] + top[l] + (bot[l] - top[l]) * ty) * norm;
                    }
                } else {
                    for l in 0..n {
                        e[l] = (e[l] + top[l] + (bot[l] - top[l]) * ty) * norm;
                    }
                }
            }
            join(px, &e[0], &e[1], &e[2]);
        }
    }
}

/// `halation` as it was first written, one value at a time: what the tests compare the new one with.
#[cfg(test)]
fn halation_plain(img: &mut [f32], w: usize, h: usize, long: f32, p: &Params) {
    let a_red = halation_strength(p);
    if a_red <= 0.0 || w == 0 || h == 0 {
        return;
    }
    let sigma = HAL_SIGMA_UM * (p.hal_size.max(0.0) / 40.0).max(0.05) * long / p.format.long_um();
    // Lights clipped in the file were far brighter on the film: above Threshold, the light that reaches the
    // base is boosted (as spektrafilm's highlight boost), so lamps and the sun glow as they would on film.
    let t = 0.15 + p.hal_thr / 100.0 * 0.85;
    let boost = |c: &[f32]| {
        let y = 0.2126 * c[0] + 0.7152 * c[1] + 0.0722 * c[2];
        1.0 + 8.0 * smooth(t, t + 0.35, y)
    };
    // The glow is smooth: work on a copy shrunk by f (box average), blur there, and scale the glow back up.
    let f = ((sigma / 3.0) as usize).max(1);
    let (sw, sh) = (w.div_ceil(f), h.div_ceil(f));
    let sig = sigma / f as f32;
    let a_of = |c: usize| LAYERS.iter().find(|l| l.channel == c).map_or(0.0, |l| a_red * l.halation);
    // The light that reaches the base, all three channels in one pass over the image. Capped: a lamp already
    // far over white in a RAW file isn't boosted past what a clipped one gets.
    let mut small = vec![[0f32; 3]; sw * sh];
    small.par_chunks_mut(sw).enumerate().for_each(|(sy, row)| {
        for (sx, v) in row.iter_mut().enumerate() {
            let (xa, ya) = (sx * f, sy * f);
            let (xb, yb) = ((xa + f).min(w), (ya + f).min(h));
            let mut acc = [0f32; 3];
            for y in ya..yb {
                for px in img[(y * w + xa) * 3..(y * w + xb) * 3].chunks_exact(3) {
                    let b = boost(px);
                    for c in 0..3 {
                        acc[c] += (px[c] * b).min(SRC_CAP);
                    }
                }
            }
            *v = acc.map(|a| a / ((xb - xa) * (yb - ya)) as f32);
        }
    });
    let mut glow: [Vec<f32>; 3] = [vec![], vec![], vec![]];
    for c in 0..3 {
        let a = a_of(c);
        if a * 1000.0 < 1.0 {
            continue; // the blue layer behind the yellow filter, with a backing: nothing to see
        }
        let src: Vec<f32> = small.iter().map(|v| v[c]).collect();
        // Three bounces, each half the last, spreading sigma*sqrt(k). The second and third are blurred as one
        // gaussian with the same spread (sigma*sqrt(7/3)): the tail is smooth, and that saves two blurs.
        let b1 = crate::develop::blur_exact(&src, sw, sh, sig);
        let tail = crate::develop::blur_exact(&src, sw, sh, sig * (7.0f32 / 3.0).sqrt());
        // Light meeting the back of the base at less than the critical angle mostly leaves (about 4% is
        // reflected), so little comes back right under the source: the first bounce is a ring. Taking away a
        // narrower blur hollows its middle; the energy taken is given back to the ring.
        let core = crate::develop::blur_exact(&src, sw, sh, sig * 0.45);
        glow[c] = b1.par_iter().zip(&tail).zip(&core).map(|((x, z), k)| {
            let ring = ((x - RING_CUT * k) / (1.0 - RING_CUT)).max(0.0);
            a * (4.0 / 7.0 * ring + 3.0 / 7.0 * z)
        }).collect();
    }
    let norm = [0, 1, 2].map(|c| 1.0 / (1.0 + a_of(c)));
    img.par_chunks_mut(w * 3).enumerate().for_each(|(y, row)| {
        let fy = ((y as f32 + 0.5) / f as f32 - 0.5).clamp(0.0, (sh - 1) as f32);
        let (ya, ty) = (fy as usize, fy.fract());
        let yb = (ya + 1).min(sh - 1);
        for (x, px) in row.chunks_exact_mut(3).enumerate() {
            let fx = ((x as f32 + 0.5) / f as f32 - 0.5).clamp(0.0, (sw - 1) as f32);
            let (xa, tx) = (fx as usize, fx.fract());
            let xb = (xa + 1).min(sw - 1);
            for c in 0..3 {
                let g = &glow[c];
                if g.is_empty() {
                    continue;
                }
                let top = g[ya * sw + xa] + (g[ya * sw + xb] - g[ya * sw + xa]) * tx;
                let bot = g[yb * sw + xa] + (g[yb * sw + xb] - g[yb * sw + xa]) * tx;
                // Energy kept: (E + a * spread light) / (1 + a), so a flat area is unchanged.
                px[c] = (px[c] + top + (bot - top) * ty) * norm[c];
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn grey(w: usize, h: usize, v: f32) -> Vec<f32> {
        vec![v; w * h * 3]
    }

    fn sd(v: &[f32], c: usize) -> f32 {
        let xs: Vec<f32> = v.chunks(3).map(|p| p[c]).collect();
        let m = xs.iter().sum::<f32>() / xs.len() as f32;
        (xs.iter().map(|x| (x - m).powi(2)).sum::<f32>() / xs.len() as f32).sqrt()
    }

    fn film(t: GrainType) -> Params {
        Params { gr_type: t, gr_amt: 40.0, ..Default::default() }
    }

    #[test]
    fn textures_are_normalised_and_tile() {
        for s in [Shape::Dye, Shape::Cubic, Shape::Tabular] {
            let t = texture(s);
            let n = t.v.len() as f64;
            let m = t.v.iter().map(|x| *x as f64).sum::<f64>() / n;
            let v = t.v.iter().map(|x| (*x as f64 - m).powi(2)).sum::<f64>() / n;
            assert!(m.abs() < 1e-3 && (v - 1.0).abs() < 1e-3);
            // Wraps seamlessly: sampling one period away gives the same value.
            // (quarter steps: exact in f32 a whole period away)
            assert!((t.at(3.25, 7.75) - t.at(3.25 + TEX as f32, 7.75 - TEX as f32)).abs() < 1e-5);
        }
    }

    #[test]
    fn colour_film_has_colour_grain_and_silver_is_grey() {
        let (w, h) = (256, 256);
        let mut c = grey(w, h, 0.45);
        grain(&mut c, w, (0, 0), 6000.0, &Params { gr_color: 100.0, ..film(GrainType::Colour) });
        let r_g: f32 = c.chunks(3).map(|p| (p[0] - p[1]).abs()).sum::<f32>() / (w * h) as f32;
        assert!(r_g > 0.005, "colour grain differs between channels: {r_g}");
        for t in [GrainType::Cubic, GrainType::Tabular, GrainType::Chromogenic] {
            let mut b = grey(w, h, 0.45);
            grain(&mut b, w, (0, 0), 6000.0, &film(t));
            assert!(b.chunks(3).all(|p| p[0] == p[1] && p[1] == p[2]), "{t:?}");
            assert!(sd(&b, 0) > 0.01, "{t:?}");
        }
        // Colour 0: grey grain from colour film.
        let mut m = grey(w, h, 0.45);
        grain(&mut m, w, (0, 0), 6000.0, &Params { gr_color: 0.0, ..film(GrainType::Colour) });
        assert!(m.chunks(3).all(|p| (p[0] - p[1]).abs() < 1e-6));
    }

    /// Thin parts of a negative hold only the fast, coarse sublayer: shadow grain is bigger than midtone grain.
    /// Slides are the other way round. Measured as the correlation of neighbouring pixels (bigger = coarser).
    #[test]
    fn grain_is_coarser_in_negative_shadows_and_slide_highlights() {
        let (w, h) = (384, 384);
        let corr = |t: GrainType, v: f32| {
            let mut a = grey(w, h, v);
            grain(&mut a, w, (0, 0), 20000.0, &Params { gr_color: 0.0, gr_hi: 100.0, ..film(t) });
            let g: Vec<f32> = a.chunks(3).map(|p| p[1] - v).collect();
            let (mut num, mut den) = (0.0, 0.0);
            for y in 0..h {
                for x in 0..w - 3 {
                    num += g[y * w + x] * g[y * w + x + 3];
                    den += g[y * w + x] * g[y * w + x];
                }
            }
            num / den
        };
        assert!(corr(GrainType::Colour, 0.12) > corr(GrainType::Colour, 0.6) + 0.05);
        assert!(corr(GrainType::Slide, 0.85) > corr(GrainType::Slide, 0.12) + 0.05);
    }

    #[test]
    fn grain_is_strongest_in_the_midtones_and_follows_the_slider() {
        let amt = |v: f32, a: f32| {
            let mut g = grey(128, 128, v);
            grain(&mut g, 128, (0, 0), 6000.0, &Params { gr_amt: a, gr_hi: 100.0, ..film(GrainType::Cubic) });
            sd(&g, 0)
        };
        assert!(amt(0.5, 40.0) > amt(0.05, 40.0) * 2.0 && amt(0.5, 40.0) > amt(0.97, 40.0) * 2.0);
        assert!((amt(0.5, 80.0) / amt(0.5, 40.0) - 2.0).abs() < 0.05);
        assert_eq!(amt(0.5, 0.0), 0.0);
    }

    /// A window of the output gets exactly the grain of the same place in a full render.
    #[test]
    fn grain_matches_between_window_and_full() {
        let (w, h) = (200, 120);
        let p = film(GrainType::Colour);
        let mut full = grey(w, h, 0.4);
        grain(&mut full, w, (0, 0), 3000.0, &p);
        let mut win = grey(50, 40, 0.4);
        grain(&mut win, 50, (120, 70), 3000.0, &p);
        for y in 0..40 {
            for x in 0..50 {
                for c in 0..3 {
                    assert_eq!(win[(y * 50 + x) * 3 + c], full[((y + 70) * w + x + 120) * 3 + c]);
                }
            }
        }
    }

    /// With the remjet removed the glow is about 20 times stronger, red first, then green, hardly blue; a flat
    /// area is left as it was.
    #[test]
    fn remjet_off_glows_red_and_keeps_flat_areas() {
        let (w, h) = (240, 160);
        let lamp = || {
            let mut v = grey(w, h, 0.02);
            for y in 75..85 {
                for x in 115..125 {
                    let i = (y * w + x) * 3;
                    v[i..i + 3].copy_from_slice(&[4.0, 4.0, 4.0]);
                }
            }
            v
        };
        let glow_at = |remjet: bool| {
            let mut v = lamp();
            halation(&mut v, w, h, 6000.0, &Params { hal_amt: 50.0, hal_film: true, hal_remjet: remjet, ..Default::default() });
            let i = (80 * w + 150) * 3; // 25 px right of the lamp
            [v[i] - 0.02, v[i + 1] - 0.02, v[i + 2] - 0.02]
        };
        let (on, off) = (glow_at(true), glow_at(false));
        assert!(off[0] > 0.05 && off[0] > 10.0 * on[0], "{on:?} {off:?}");
        assert!(off[0] > 2.5 * off[1] && off[1] > 3.0 * off[2], "{off:?}");
        let mut flat = grey(w, h, 0.3);
        halation(&mut flat, w, h, 6000.0, &Params { hal_amt: 100.0, hal_thr: 100.0, hal_film: true, hal_remjet: false, ..Default::default() });
        assert!(flat.iter().all(|v| (v - 0.3).abs() < 1e-4));
    }
}

/// Sample images for review: `FERROTYPE_FILM_OUT=dir [FERROTYPE_FILM_RAW=photo.NEF] cargo test --release
/// film_samples -- --ignored`.
#[cfg(test)]
mod samples {
    use super::*;
    use crate::develop;
    use image::{Rgb32FImage, RgbImage};

    fn save(img: &[f32], w: usize, h: usize, path: &std::path::Path) {
        let out = RgbImage::from_fn(w as u32, h as u32, |x, y| {
            let i = (y as usize * w + x as usize) * 3;
            image::Rgb([0, 1, 2].map(|k| (img[i + k].clamp(0.0, 1.0) * 255.0 + 0.5) as u8))
        });
        out.save(path).unwrap();
    }

    #[test]
    #[ignore]
    fn film_samples() {
        let Ok(dir) = std::env::var("FERROTYPE_FILM_OUT") else { return };
        let dir = std::path::PathBuf::from(dir);
        std::fs::create_dir_all(&dir).unwrap();
        // Grain strips: a grey ramp and a colour ramp per type, as a 24 MP export would show them at 100%.
        let (w, h) = (900, 110);
        for t in GrainType::ALL {
            let mut v = vec![0f32; w * h * 3];
            for y in 0..h {
                for x in 0..w {
                    let e = x as f32 / (w - 1) as f32;
                    let c = if y < h / 2 { [e; 3] } else { [e, e * 0.75 + 0.1, e * 0.45 + 0.05] };
                    v[(y * w + x) * 3..(y * w + x) * 3 + 3].copy_from_slice(&c);
                }
            }
            let p = Params { gr_type: t, gr_amt: 45.0, gr_size: 30.0, gr_hi: 60.0, ..Default::default() };
            if t == GrainType::Classic {
                let src = Rgb32FImage::from_fn(w as u32, h as u32, |x, y| image::Rgb([0, 1, 2].map(|k| crate::load::srgb_to_linear(v[(y as usize * w + x as usize) * 3 + k]))));
                let r = develop::render(&src, &Params { sh_amt: 0.0, nr_col: 0.0, ..p.clone() }, 1.0);
                v = r.into_raw();
            } else {
                grain(&mut v, w, (0, 0), 6000.0, &p);
            }
            save(&v, w, h, &dir.join(format!("grain-{t:?}.png").to_lowercase()));
        }
        // A night street, made up: tungsten lamps, a white LED, a red and a cyan sign and a lit window on a dark
        // blue-grey wall, as linear light (lamps far above white). Rendered at 1600 px as from a 6000 px frame.
        let (sw, sh) = (1600u32, 1000u32);
        let scene = Rgb32FImage::from_fn(sw, sh, |x, y| {
            let (fx, fy) = (x as f32, y as f32);
            let mut c = [0.025, 0.03, 0.045];
            if fy > 760.0 {
                c = [0.05, 0.045, 0.04]; // pavement
            }
            let mut add = |cx: f32, cy: f32, r: f32, col: [f32; 3], v: f32| {
                let d = ((fx - cx).powi(2) + (fy - cy).powi(2)).sqrt();
                if d < r {
                    c = col.map(|k| k * v);
                }
            };
            add(260.0, 300.0, 9.0, [1.0, 0.62, 0.3], 40.0);
            add(700.0, 260.0, 7.0, [1.0, 0.62, 0.3], 40.0);
            add(1120.0, 320.0, 8.0, [0.95, 1.0, 1.05], 40.0);
            if (1300.0..1460.0).contains(&fx) && (500.0..540.0).contains(&fy) {
                c = [6.0, 0.25, 0.3]; // red sign
            }
            if (420.0..560.0).contains(&fx) && (560.0..590.0).contains(&fy) {
                c = [0.2, 3.0, 3.2]; // cyan sign
            }
            if (820.0..980.0).contains(&fx) && (480.0..640.0).contains(&fy) {
                c = [1.6, 1.1, 0.6]; // lit window
            }
            image::Rgb(c)
        });
        let sc = sw as f32 / 6000.0;
        let base = Params { sh_amt: 0.0, nr_col: 0.0, ..Default::default() };
        for (name, p) in [
            ("night-before", base.clone()),
            ("night-classic", Params { hal_amt: 50.0, ..base.clone() }),
            ("night-remjet-on", Params { hal_amt: 50.0, hal_film: true, hal_remjet: true, ..base.clone() }),
            ("night-remjet-off", Params { hal_amt: 50.0, hal_film: true, hal_remjet: false, ..base.clone() }),
        ] {
            let r = develop::render(&scene, &p, sc);
            save(r.as_raw(), r.width() as usize, r.height() as usize, &dir.join(format!("{name}.png")));
        }
        if let Ok(raw) = std::env::var("FERROTYPE_FILM_RAW") {
            let full = crate::load::load(std::path::Path::new(&raw)).unwrap();
            let prev = crate::load::fit(&full, 1600);
            let sc = prev.width() as f32 / full.width() as f32;
            let base = Params { exposure: 0.3, ..Default::default() };
            let looks: Vec<(&str, Params)> = vec![
                ("before", base.clone()),
                ("classic-halation", Params { hal_amt: 50.0, gr_amt: 30.0, ..base.clone() }),
                ("film-remjet-on", Params { hal_amt: 50.0, hal_film: true, hal_remjet: true, gr_amt: 30.0, gr_type: GrainType::Colour, ..base.clone() }),
                ("film-remjet-off", Params { hal_amt: 50.0, hal_film: true, hal_remjet: false, gr_amt: 30.0, gr_type: GrainType::Colour, ..base.clone() }),
            ];
            for (name, p) in looks {
                let r = develop::render(&prev, &p, sc);
                let (w, h) = (r.width() as usize, r.height() as usize);
                save(r.as_raw(), w, h, &dir.join(format!("photo-{name}.png")));
            }
        }
    }
}


/// The grain and the halation in blocks against the code they replaced: every bit of every value.
#[cfg(test)]
mod same_as_before {
    use super::*;

    struct Rng(u32);
    impl Rng {
        fn next(&mut self) -> f32 {
            self.0 = self.0.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (self.0 >> 8) as f32 / (1u32 << 24) as f32
        }
    }

    /// A picture: ordinary values up to `top`, or with values no picture should hold mixed in.
    fn picture(w: usize, h: usize, seed: u32, top: f32, odd: bool) -> Vec<f32> {
        let mut r = Rng(seed);
        (0..w * h * 3).map(|i| {
            let v = r.next() * top;
            if !odd { return v; }
            match (i + seed as usize) % 47 { 0 => -0.3, 1 => 0.0, 2 => -0.0, 3 => 1e30, 4 => 1e-30, 5 => f32::INFINITY, 6 => f32::NAN, 7 => -1e-3, 8 => 1.0, 9 => 7.5, 10 => f32::NEG_INFINITY, _ => v }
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

    #[test]
    fn grain_in_blocks_has_the_same_bits() {
        let d = Params::default;
        let mut settings = vec![];
        for t in GrainType::ALL {
            if t == GrainType::Classic {
                continue;
            }
            settings.push(Params { gr_amt: 30.0, gr_type: t, ..d() });
            settings.push(Params { gr_amt: 100.0, gr_type: t, gr_size: 0.0, gr_rough: 0.0, gr_hi: 0.0, gr_color: 0.0, ..d() });
            settings.push(Params { gr_amt: 55.0, gr_type: t, gr_size: 100.0, gr_rough: 100.0, gr_hi: 100.0, gr_color: 100.0, ..d() });
            settings.push(Params { gr_amt: 8.0, gr_type: t, gr_size: 62.0, gr_rough: 31.0, gr_hi: 140.0, gr_color: 33.0, ..d() });
        }
        let (mut changed, mut cases) = (0usize, 0usize);
        // The long side sets how many texels a pixel steps: under one, a few, and the most (four).
        for (w, h, off, long) in [(64usize, 3usize, (0usize, 0usize), 4256.0f32), (65, 2, (0, 0), 1400.0), (1, 1, (0, 0), 700.0), (130, 5, (37, 11), 6000.0), (200, 4, (5000, 3000), 12000.0), (63, 2, (1, 0), 200.0), (300, 3, (70_000, 9), 90_000.0)] {
            for odd in [false, true] {
                for (n, p) in settings.iter().enumerate() {
                    let img = picture(w, h, (w * 7 + h + n) as u32, 1.1, odd);
                    let mut want = img.clone();
                    grain_plain(&mut want, w, off, long, p);
                    changed += (differ(&want, &img).is_some()) as usize;
                    for build in builds() {
                        let mut got = img.clone();
                        grain_with(&mut got, w, off, long, p, build);
                        if let Some(i) = differ(&got, &want) {
                            panic!("settings {n} ({:?}), {w}x{h} at {off:?} of {long}, odd {odd}, {build:?}: value {i} is {} for {} (from {})", p.gr_type, got[i], want[i], img[i]);
                        }
                    }
                    cases += 1;
                }
            }
        }
        assert!(cases > 200 && changed > cases * 9 / 10, "{changed} of {cases} pictures got grain");
    }

    /// `grain` is the blocks, and a picture too wide for them still gets its grain (from the plain code).
    #[test]
    fn the_public_grain_is_the_blocks() {
        let p = Params { gr_amt: 40.0, gr_type: GrainType::Colour, ..Params::default() };
        let img = picture(150, 9, 4, 1.0, false);
        let (mut a, mut b, mut c) = (img.clone(), img.clone(), img.clone());
        grain(&mut a, 150, (3, 5), 4000.0, &p);
        grain_with(&mut b, 150, (3, 5), 4000.0, &p, Build::Plain);
        grain_plain(&mut c, 150, (3, 5), 4000.0, &p);
        assert!(differ(&a, &b).is_none() && differ(&a, &c).is_none() && differ(&a, &img).is_some());
        let far = (1usize << 24, 0);
        let (mut a, mut c) = (img.clone(), img.clone());
        grain(&mut a, 150, far, 4000.0, &p);
        grain_plain(&mut c, 150, far, 4000.0, &p);
        assert!(differ(&a, &c).is_none() && differ(&a, &img).is_some());
    }

    #[test]
    fn halation_in_blocks_has_the_same_bits() {
        let d = Params::default;
        let settings = [
            Params { hal_amt: 30.0, hal_film: true, ..d() },
            Params { hal_amt: 30.0, hal_film: true, hal_remjet: false, ..d() },
            Params { hal_amt: 100.0, hal_film: true, hal_remjet: false, hal_size: 100.0, hal_thr: 0.0, ..d() },
            Params { hal_amt: 70.0, hal_film: true, hal_size: 5.0, hal_thr: 100.0, ..d() },
            Params { hal_amt: 12.0, hal_film: true, hal_remjet: false, hal_size: 17.0, hal_thr: 31.0, ..d() },
        ];
        let (mut changed, mut cases, mut shrunk) = (0usize, 0usize, std::collections::BTreeSet::new());
        // The long side sets how much the small copy is shrunk: not at all, by a few, and by more than the
        // picture is wide.
        for (w, h, long) in [(64usize, 40usize, 800.0f32), (65, 33, 2000.0), (1, 1, 4000.0), (130, 50, 4256.0), (200, 97, 9000.0), (63, 2, 6000.0), (300, 130, 30_000.0), (517, 3, 20_000.0)] {
            for odd in [false, true] {
                for (n, p) in settings.iter().enumerate() {
                    let img = picture(w, h, (w * 5 + h + n) as u32, 2.5, odd);
                    let mut want = img.clone();
                    halation_plain(&mut want, w, h, long, p);
                    changed += (differ(&want, &img).is_some()) as usize;
                    shrunk.insert(((HAL_SIGMA_UM * (p.hal_size.max(0.0) / 40.0).max(0.05) * long / p.format.long_um() / 3.0) as usize).max(1));
                    for build in builds() {
                        let mut got = img.clone();
                        halation_with(&mut got, w, h, long, p, build);
                        if let Some(i) = differ(&got, &want) {
                            panic!("settings {n}, {w}x{h} of {long}, odd {odd}, {build:?}: value {i} is {} for {} (from {})", got[i], want[i], img[i]);
                        }
                    }
                    cases += 1;
                }
            }
        }
        assert!(cases >= 80 && changed > cases * 9 / 10, "{changed} of {cases} pictures got a glow");
        assert!(shrunk.contains(&1) && shrunk.len() >= 6 && shrunk.iter().any(|f| *f > 64), "small copies shrunk by {shrunk:?}");
    }

    #[test]
    fn the_public_halation_is_the_blocks() {
        let p = Params { hal_amt: 40.0, hal_film: true, hal_remjet: false, ..Params::default() };
        let img = picture(150, 90, 4, 2.0, false);
        let (mut a, mut b, mut c) = (img.clone(), img.clone(), img.clone());
        halation(&mut a, 150, 90, 4000.0, &p);
        halation_with(&mut b, 150, 90, 4000.0, &p, Build::Plain);
        halation_plain(&mut c, 150, 90, 4000.0, &p);
        assert!(differ(&a, &b).is_none() && differ(&a, &c).is_none() && differ(&a, &img).is_some());
    }

    /// `cargo test --release time_film -- --ignored --nocapture`: 12 MP.
    #[test]
    #[ignore]
    fn time_film() {
        let (w, h) = (4256usize, 2832usize);
        let img = picture(w, h, 1, 1.0, false);
        let best = |f: &mut dyn FnMut()| (0..5).map(|_| { let t = std::time::Instant::now(); f(); t.elapsed().as_secs_f64() * 1e3 }).fold(f64::MAX, f64::min);
        let mut buf = img.clone();
        let copy = best(&mut || buf.copy_from_slice(&img));
        for t in [GrainType::Colour, GrainType::Cubic] {
            let p = Params { gr_amt: 30.0, gr_type: t, ..Params::default() };
            let old = best(&mut || { buf.copy_from_slice(&img); grain_plain(&mut buf, w, (0, 0), w as f32, &p); }) - copy;
            print!("grain {t:?}: old {old:.1} ms");
            for build in builds() {
                print!(", blocks {build:?} {:.1} ms", best(&mut || { buf.copy_from_slice(&img); grain_with(&mut buf, w, (0, 0), w as f32, &p, build); }) - copy);
            }
            println!();
        }
        for remjet in [true, false] {
            let p = Params { hal_amt: 30.0, hal_film: true, hal_remjet: remjet, ..Params::default() };
            let old = best(&mut || { buf.copy_from_slice(&img); halation_plain(&mut buf, w, h, w as f32, &p); }) - copy;
            print!("halation, backing {remjet}: old {old:.1} ms");
            for build in builds() {
                print!(", blocks {build:?} {:.1} ms", best(&mut || { buf.copy_from_slice(&img); halation_with(&mut buf, w, h, w as f32, &p, build); }) - copy);
            }
            println!();
        }
    }
}
