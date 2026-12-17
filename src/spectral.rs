//! Film stocks from their datasheets: spectral sensitivities, characteristic curves and dye densities.
//!
//! A digital photo is turned into what a real film would have made of it, step by step:
//!
//! 1. **Exposure.** The scene's linear RGB becomes a spectrum (each channel a smooth reflectance, the
//!    Mallett–Yuksel 2019 basis, lit by the light the film is balanced for: D55 for daylight film, tungsten for
//!    T stocks). Each layer of the film integrates that spectrum against its own spectral sensitivity. The
//!    whole step is linear, so it is a 3×3 matrix per stock.
//! 2. **Scatter.** Light spreads sideways in the emulsion before it is caught: a little for the top (blue)
//!    layer, more for the red layer at the bottom (spektrafilm's measured core and tail per layer).
//! 3. **Development.** Each layer's characteristic curve (density over log exposure, from the datasheet) gives
//!    its dye density. DIR couplers release inhibitor where a layer develops, which spreads about 20 µm and
//!    holds back development there and in the other layers: edges get sharper (adjacency effects) and colours
//!    more saturated (inter-image effects). Only the part that differs from an even grey field is applied, as
//!    the datasheet curves were measured on even grey fields and already include it there.
//! 4. **Print or view.** A negative is printed: the light of a tungsten enlarger goes through the negative's
//!    dyes (and its orange mask), exposes the paper's three layers, and the paper's own curves and dyes give
//!    the print, seen under D50 (a cine print is projected). The enlarger's filtration is set so that a mid grey
//!    in the scene prints as a neutral mid grey, as a printer would. A slide is viewed directly. Either way the
//!    light is turned into colour with the CIE 1931 observer, adapted to the paper's (or the film base's) white.
//!
//! Steps 3 and 4 for every exposure are worked out once per stock and print into a 3D table over the three
//! layers' log exposures.
//!
//! Data: spektrafilm's film profiles by Andrea Volpato (CC BY-SA 4.0), built from the manufacturers'
//! datasheets; see data/film/README.md. Black-and-white sensitivity types (`BwSens`) are shaped from the
//! published spectral sensitivity curves' cut-offs.

use crate::develop::{blur, Params};
use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};

/// Samples per spectrum: 380–780 nm in 5 nm steps.
const NW: usize = 81;

/// Points per side of the table over the three layers' log exposures.
const GRID: usize = 41;
/// Log exposure range the table covers (spektrafilm's curves run from -3 to 4, mid grey at 0).
const LE_LO: f32 = -3.0;
const LE_HI: f32 = 4.0;

/// Scene mid grey (the exposure the curves put at log exposure 0).
const MID: f32 = 0.184;

/// In-emulsion scatter per layer (red, green, blue): core sigma, tail sigma in µm, tail weight (spektrafilm's
/// defaults, measured against the stocks' MTF curves). The red layer is the deepest, so it spreads most.
const SCATTER: [(f32, f32, f32); 3] = [(2.2, 9.3, 0.78), (2.0, 9.7, 0.65), (1.6, 9.1, 0.67)];

/// DIR inhibitor: how far it spreads (µm) and how strongly each layer's development holds back each layer's,
/// `DIR[to][from]` (spektrafilm's gamma_samelayer and gamma_interlayer defaults).
const DIR_UM: f32 = 20.0;
const DIR: [[f32; 3]; 3] = [[0.341, 0.154, 0.171], [0.355, 0.324, 0.225], [0.305, 0.358, 0.273]];

#[derive(Deserialize)]
struct RawData {
    cmf: Vec<Vec<f32>>,
    basis: Vec<Vec<f32>>,
    illuminants: HashMap<String, Vec<f32>>,
    stocks: Vec<RawStock>,
}

#[derive(Deserialize)]
struct RawStock {
    id: String,
    name: String,
    #[serde(rename = "type")]
    kind: String,
    #[serde(rename = "use")]
    usage: String,
    antihalation: Option<String>,
    target_print: Option<String>,
    reference_illuminant: Option<String>,
    viewing_illuminant: Option<String>,
    log_sensitivity: Vec<Vec<f32>>,
    dye_density: Vec<Vec<f32>>,
    base_density: Vec<f32>,
    log_exposure: (f32, f32, usize),
    density_curves: Vec<Vec<f32>>,
}

type Spec = [f32; NW];

/// One film or paper from the datasheets.
pub struct Profile {
    pub id: String,
    pub name: String,
    /// Reversal (slide) film, viewed directly.
    pub positive: bool,
    pub cine: bool,
    /// A print material (paper or print film), not a camera film.
    pub print: bool,
    /// spektrafilm's anti-halation class: "strong", "weak" or none.
    pub antihalation: Option<String>,
    pub target_print: Option<String>,
    ref_illum: String,
    view_illum: String,
    sens: [Spec; 3],
    dye: [Spec; 3],
    base: Spec,
    le0: f32,
    le_step: f32,
    curves: [Vec<f32>; 3],
}

impl Profile {
    /// Density of layer `i` at log exposure `le` (clamped to the measured range).
    #[inline]
    fn density(&self, i: usize, le: f32) -> f32 {
        let c = &self.curves[i];
        let t = ((le - self.le0) / self.le_step).clamp(0.0, (c.len() - 1) as f32);
        let k = (t as usize).min(c.len() - 2);
        let f = t - k as f32;
        c[k] + (c[k + 1] - c[k]) * f
    }

    /// What releases DIR inhibitor in layer `i` at log exposure `le`: the developed silver. On a negative that
    /// goes with the dye density; on reversal film the inhibitor comes from the first (black-and-white)
    /// development, whose silver is the dye's complement.
    #[inline]
    fn silver(&self, i: usize, le: f32) -> f32 {
        let d = self.density(i, le);
        if self.positive { self.curves[i].iter().copied().fold(0.0, f32::max) - d } else { d }
    }

    /// Spectral density of the developed film (or paper) with layer densities `d`.
    fn spectral(&self, d: [f32; 3]) -> Spec {
        std::array::from_fn(|l| self.base[l] + d[0] * self.dye[0][l] + d[1] * self.dye[1][l] + d[2] * self.dye[2][l])
    }
}

struct Data {
    cmf: [Spec; 3],
    basis: [Spec; 3],
    illum: HashMap<String, Spec>,
    stocks: Vec<Profile>,
}

fn spec(v: &[f32]) -> Spec {
    std::array::from_fn(|i| v.get(i).copied().unwrap_or(0.0))
}

fn data() -> &'static Data {
    static D: OnceLock<Data> = OnceLock::new();
    D.get_or_init(|| {
        let raw: RawData = serde_json::from_str(include_str!("../data/film/spectral.json")).expect("bundled film data parses");
        let three = |v: &[Vec<f32>]| -> [Spec; 3] { std::array::from_fn(|i| spec(&v[i])) };
        let stocks = raw.stocks.into_iter().map(|s| Profile {
            positive: s.kind == "positive",
            cine: s.usage == "cine",
            print: s.reference_illuminant.as_deref() == Some("TH-KG3") || s.id == "kodak_2383" || s.id == "kodak_2393",
            ref_illum: s.reference_illuminant.unwrap_or_else(|| "D55".into()),
            view_illum: s.viewing_illuminant.unwrap_or_else(|| "D50".into()),
            sens: std::array::from_fn(|i| spec(&s.log_sensitivity[i]).map(|v| if v < -9.0 { 0.0 } else { 10f32.powf(v) })),
            dye: three(&s.dye_density),
            base: spec(&s.base_density),
            le0: s.log_exposure.0,
            le_step: s.log_exposure.1,
            curves: std::array::from_fn(|i| s.density_curves[i].clone()),
            id: s.id,
            name: s.name,
            antihalation: s.antihalation,
            target_print: s.target_print,
        }).collect();
        Data {
            cmf: three(&raw.cmf),
            basis: three(&raw.basis),
            illum: raw.illuminants.into_iter().map(|(k, v)| (k, spec(&v))).collect(),
            stocks,
        }
    })
}

fn illum(name: &str) -> &'static Spec {
    let d = data();
    d.illum.get(name).or_else(|| d.illum.get("D55")).expect("D55 is bundled")
}

/// A stock by its id.
pub fn profile(id: &str) -> Option<&'static Profile> {
    data().stocks.iter().find(|s| s.id == id)
}

/// Camera films, in the bundled order.
pub fn films() -> impl Iterator<Item = &'static Profile> {
    data().stocks.iter().filter(|s| !s.print)
}

/// Print papers and print films.
pub fn papers() -> impl Iterator<Item = &'static Profile> {
    data().stocks.iter().filter(|s| s.print)
}

/// How a developed negative becomes a picture.
pub const SCAN: &str = "scan";

/// The paper (or print film) a stock is printed on with print setting `print` ("" = the stock's own).
fn paper_for(film: &Profile, print: &str) -> Option<&'static Profile> {
    if film.positive || print == SCAN {
        return None;
    }
    let id = if print.is_empty() { film.target_print.as_deref().unwrap_or("kodak_portra_endura") } else { print };
    profile(id).filter(|p| p.print).or_else(|| profile("kodak_portra_endura"))
}

/// The light a scene of linear RGB `c` (white = 1) sends to each layer of `film`, mid grey's green = 1.
fn exposure_matrix(film: &Profile) -> [[f32; 3]; 3] {
    let d = data();
    let ill = illum(&film.ref_illum);
    let mid: f32 = (0..NW).map(|l| ill[l] * MID * film.sens[1][l]).sum();
    std::array::from_fn(|i| std::array::from_fn(|k| (0..NW).map(|l| ill[l] * d.basis[k][l] * film.sens[i][l]).sum::<f32>() / mid))
}

fn mat3(m: &[[f32; 3]; 3], c: [f32; 3]) -> [f32; 3] {
    std::array::from_fn(|i| m[i][0] * c[0] + m[i][1] * c[1] + m[i][2] * c[2])
}

fn inv3(m: &[[f32; 3]; 3]) -> [[f32; 3]; 3] {
    let det = m[0][0] * (m[1][1] * m[2][2] - m[1][2] * m[2][1]) - m[0][1] * (m[1][0] * m[2][2] - m[1][2] * m[2][0])
        + m[0][2] * (m[1][0] * m[2][1] - m[1][1] * m[2][0]);
    let c = |a: usize, b: usize, x: usize, y: usize| m[a][b] * m[x][y] - m[a][y] * m[x][b];
    let adj = [
        [c(1, 1, 2, 2), -c(0, 1, 2, 2), c(0, 1, 1, 2)],
        [-c(1, 0, 2, 2), c(0, 0, 2, 2), -c(0, 0, 1, 2)],
        [c(1, 0, 2, 1), -c(0, 0, 2, 1), c(0, 0, 1, 1)],
    ];
    adj.map(|r| r.map(|v| v / det))
}

fn mul33(a: &[[f32; 3]; 3], b: &[[f32; 3]; 3]) -> [[f32; 3]; 3] {
    std::array::from_fn(|i| std::array::from_fn(|j| (0..3).map(|k| a[i][k] * b[k][j]).sum()))
}

const XYZ_TO_SRGB: [[f32; 3]; 3] = [[3.240_970, -1.537_383, -0.498_611], [-0.969_244, 1.875_968, 0.041_555], [0.055_630, -0.203_977, 1.056_972]];
const BRADFORD: [[f32; 3]; 3] = [[0.8951, 0.2664, -0.1614], [-0.7502, 1.7135, 0.0367], [0.0389, -0.0685, 1.0296]];
const D65: [f32; 3] = [0.950_47, 1.0, 1.088_83];

/// Light of spectrum `s` to linear sRGB, after adapting `white` to D65 white with Y = 1.
struct Viewer {
    to_rgb: [[f32; 3]; 3],
}

impl Viewer {
    fn new(white: &Spec) -> Viewer {
        let w = xyz(white);
        let (bw, bd) = (mat3(&BRADFORD, [w[0] / w[1], 1.0, w[2] / w[1]]), mat3(&BRADFORD, D65));
        let gain = [[bd[0] / bw[0], 0.0, 0.0], [0.0, bd[1] / bw[1], 0.0], [0.0, 0.0, bd[2] / bw[2]]];
        let adapt = mul33(&inv3(&BRADFORD), &mul33(&gain, &BRADFORD));
        let to_rgb = mul33(&XYZ_TO_SRGB, &adapt).map(|r| r.map(|v| v / w[1]));
        Viewer { to_rgb }
    }

    fn rgb(&self, s: &Spec) -> [f32; 3] {
        mat3(&self.to_rgb, xyz(s))
    }
}

fn xyz(s: &Spec) -> [f32; 3] {
    let c = &data().cmf;
    std::array::from_fn(|i| (0..NW).map(|l| s[l] * c[i][l]).sum())
}

/// Everything about a stock and print that doesn't depend on the picture.
pub struct Look {
    film: &'static Profile,
    exposure: [[f32; 3]; 3],
    /// Log exposure of each layer for a neutral grey, relative to the green layer's.
    neutral: [f32; 3],
    /// GRID³ output colours, red index fastest.
    lut: Vec<[f32; 3]>,
    /// Per layer, by log exposure (`Tab`): its silver (what releases DIR inhibitor), and the inhibitor an
    /// even grey field of that exposure sends it from all three layers.
    silver: [Tab; 3],
    even: [Tab; 3],
}

/// A function of log exposure sampled finely from `LE_LO - 1` to `LE_HI + 1`, read with linear interpolation.
struct Tab(Vec<f32>);

const TAB_N: usize = 2048;
const TAB_LO: f32 = LE_LO - 1.0;
const TAB_HI: f32 = LE_HI + 1.0;

impl Tab {
    fn new(f: impl Fn(f32) -> f32) -> Tab {
        Tab((0..TAB_N).map(|k| f(TAB_LO + (TAB_HI - TAB_LO) * k as f32 / (TAB_N - 1) as f32)).collect())
    }

    #[inline]
    fn at(&self, le: f32) -> f32 {
        let t = ((le - TAB_LO) * ((TAB_N - 1) as f32 / (TAB_HI - TAB_LO))).clamp(0.0, (TAB_N - 1) as f32);
        let k = (t as usize).min(TAB_N - 2);
        let f = t - k as f32;
        self.0[k] + (self.0[k + 1] - self.0[k]) * f
    }
}

impl Look {
    /// The film's output for layer log exposures `le` (no spatial effects), computed exactly.
    fn develop(film: &Profile, paper: Option<(&Profile, [f32; 3], &Viewer, &Spec, &Spec)>, view: &Viewer, scan: Option<([f32; 3], [f32; 3])>, le: [f32; 3]) -> [f32; 3] {
        let d = std::array::from_fn(|i| film.density(i, le[i]));
        if let Some((mid, gamma)) = scan {
            return std::array::from_fn(|i| MID * 10f32.powf((d[i] - mid[i]) / gamma[i]));
        }
        let df = film.spectral(d);
        match paper {
            None => {
                let vi = illum(&film.view_illum);
                let light: Spec = std::array::from_fn(|l| vi[l] * 10f32.powf(-df[l]));
                view.rgb(&light)
            }
            Some((p, gain, pv, lamp, vi)) => {
                let through: Spec = std::array::from_fn(|l| lamp[l] * 10f32.powf(-df[l]));
                let pe: [f32; 3] = std::array::from_fn(|j| (0..NW).map(|l| through[l] * p.sens[j][l]).sum::<f32>() * gain[j]);
                let dp = std::array::from_fn(|j| p.density(j, pe[j].max(1e-12).log10()));
                let sp = p.spectral(dp);
                let light: Spec = std::array::from_fn(|l| vi[l] * 10f32.powf(-sp[l]));
                pv.rgb(&light)
            }
        }
    }

    fn build(film: &'static Profile, print: &str) -> Look {
        let exposure = exposure_matrix(film);
        let grey = mat3(&exposure, [MID; 3]);
        let le_grey = grey.map(|v| v.max(1e-9).log10());
        let neutral = le_grey.map(|v| v - le_grey[1]);
        let paper = paper_for(film, print);
        let scan = (!film.positive && paper.is_none()).then(|| {
            let mid = std::array::from_fn(|i| film.density(i, le_grey[i]));
            let gamma = std::array::from_fn(|i| ((film.density(i, le_grey[i] + 0.3) - film.density(i, le_grey[i] - 0.3)) / 0.6).max(0.2));
            (mid, gamma)
        });
        let film_white: Spec = {
            let vi = illum(&film.view_illum);
            std::array::from_fn(|l| vi[l] * 10f32.powf(-film.base[l]))
        };
        let view = Viewer::new(&film_white);
        let lut = match paper {
            Some(p) => {
                let lamp = illum(&p.ref_illum);
                let vi = illum(&p.view_illum);
                let paper_white: Spec = std::array::from_fn(|l| vi[l] * 10f32.powf(-p.base[l]));
                let pv = Viewer::new(&paper_white);
                // The enlarger's filtration: per-layer gains that print the scene's mid grey as a neutral mid grey.
                let mut lg = {
                    let df = film.spectral(std::array::from_fn(|i| film.density(i, le_grey[i])));
                    let raw: [f32; 3] = std::array::from_fn(|j| (0..NW).map(|l| lamp[l] * 10f32.powf(-df[l]) * p.sens[j][l]).sum::<f32>());
                    raw.map(|v| -v.max(1e-12).log10())
                };
                let out = |lg: [f32; 3]| Look::develop(film, Some((p, lg.map(|v| 10f32.powf(v)), &pv, lamp, vi)), &view, None, le_grey).map(|v| v.max(1e-6).log10());
                let target = MID.log10();
                for _ in 0..12 {
                    let o = out(lg);
                    let err = o.map(|v| v - target);
                    if err.iter().all(|e| e.abs() < 1e-4) {
                        break;
                    }
                    let mut jac = [[0f32; 3]; 3];
                    for j in 0..3 {
                        let mut l2 = lg;
                        l2[j] += 0.02;
                        let o2 = out(l2);
                        for i in 0..3 {
                            jac[i][j] = (o2[i] - o[i]) / 0.02;
                        }
                    }
                    let step = mat3(&inv3(&jac), err);
                    for j in 0..3 {
                        lg[j] -= step[j].clamp(-0.5, 0.5);
                    }
                }
                let gain = lg.map(|v| 10f32.powf(v));
                table(|le| Look::develop(film, Some((p, gain, &pv, lamp, vi)), &view, None, le))
            }
            None => table(|le| Look::develop(film, None, &view, scan, le)),
        };
        let silver: [Tab; 3] = std::array::from_fn(|j| Tab::new(|le| film.silver(j, le)));
        let even = std::array::from_fn(|i| Tab::new(|le| (0..3).map(|j| DIR[i][j] * silver[j].at(le - neutral[i] + neutral[j])).sum()));
        Look { film, exposure, neutral, lut, silver, even }
    }

    /// Lookup of the table at layer log exposures `le`: tetrahedral interpolation (four of the cell's
    /// corners, chosen by which of the three fractions is largest), exact at the grid points and along the
    /// cell's main diagonal, where greys lie.
    #[inline]
    fn lookup(&self, le: [f32; 3]) -> [f32; 3] {
        let s = (GRID - 1) as f32 / (LE_HI - LE_LO);
        let mut i0 = [0usize; 3];
        let mut f = [0f32; 3];
        for k in 0..3 {
            let t = ((le[k] - LE_LO) * s).clamp(0.0, (GRID - 1) as f32);
            i0[k] = (t as usize).min(GRID - 2);
            f[k] = t - i0[k] as f32;
        }
        const SR: usize = 1;
        const SG: usize = GRID;
        const SB: usize = GRID * GRID;
        let base = i0[2] * SB + i0[1] * SG + i0[0];
        let (fr, fg, fb) = (f[0], f[1], f[2]);
        // The path from the cell's first corner to its last, one axis at a time, largest fraction first.
        let (s1, s2, w1, w2, w3) = if fr >= fg {
            if fg >= fb {
                (SR, SR + SG, fr, fg, fb)
            } else if fr >= fb {
                (SR, SR + SB, fr, fb, fg)
            } else {
                (SB, SB + SR, fb, fr, fg)
            }
        } else if fb >= fg {
            (SB, SB + SG, fb, fg, fr)
        } else if fb >= fr {
            (SG, SG + SB, fg, fb, fr)
        } else {
            (SG, SG + SR, fg, fr, fb)
        };
        let c0 = &self.lut[base];
        let c1 = &self.lut[base + s1];
        let c2 = &self.lut[base + s2];
        let c3 = &self.lut[base + SR + SG + SB];
        std::array::from_fn(|c| c0[c] + (c1[c] - c0[c]) * w1 + (c2[c] - c1[c]) * w2 + (c3[c] - c2[c]) * w3)
    }
}

fn table(f: impl Fn([f32; 3]) -> [f32; 3] + Sync) -> Vec<[f32; 3]> {
    let step = (LE_HI - LE_LO) / (GRID - 1) as f32;
    (0..GRID * GRID * GRID).into_par_iter().map(|n| {
        let (r, g, b) = (n % GRID, n / GRID % GRID, n / (GRID * GRID));
        f([r, g, b].map(|i| LE_LO + i as f32 * step))
    }).collect()
}

/// The look for a stock and print, made once and kept.
pub fn look(stock: &str, print: &str) -> Option<Arc<Look>> {
    static CACHE: OnceLock<Mutex<HashMap<(String, String), Arc<Look>>>> = OnceLock::new();
    let film = profile(stock).filter(|f| !f.print)?;
    let key = (stock.to_string(), print.to_string());
    let cache = CACHE.get_or_init(Default::default);
    if let Some(l) = cache.lock().ok()?.get(&key) {
        return Some(l.clone());
    }
    let l = Arc::new(Look::build(film, print));
    cache.lock().ok()?.insert(key, l.clone());
    Some(l)
}

/// Whether `p` turns on the film stage.
pub fn active(p: &Params) -> bool {
    !p.fs_stock.is_empty() && !p.neg.enabled && profile(&p.fs_stock).is_some_and(|f| !f.print)
}

/// Run the film on linear image `img` (`w`×`h`, RGB), part of an output whose long side is `long` pixels.
pub fn develop(img: &mut [f32], w: usize, h: usize, long: f32, p: &Params) {
    if !active(p) || w == 0 || h == 0 {
        return;
    }
    let Some(look) = look(&p.fs_stock, &p.fs_print) else { return };
    let um_px = p.format.long_um() / long.max(1.0);
    let m = look.exposure;
    let expose = |c: [f32; 3]| [
        (m[0][0] * c[0] + m[0][1] * c[1] + m[0][2] * c[2]).max(1e-7),
        (m[1][0] * c[0] + m[1][1] * c[1] + m[1][2] * c[2]).max(1e-7),
        (m[2][0] * c[0] + m[2][1] * c[1] + m[2][2] * c[2]).max(1e-7),
    ];
    // Scatter blurs under half a pixel, and a DIR spread under a third of one, would not show: left out.
    let scatter: Vec<(usize, f32, f32, f32)> = if p.fs_scatter {
        SCATTER.iter().enumerate().map(|(i, (core, tail, wt))| (i, core / um_px, tail / um_px, *wt)).filter(|s| s.2 >= 0.5).collect()
    } else {
        vec![]
    };
    let amount = p.fs_dir / 50.0;
    let ds = DIR_UM / um_px;
    let dir = amount > 0.0 && ds >= 0.3;
    if scatter.is_empty() && !dir {
        // Nothing spatial: one pass, pixel by pixel.
        img.par_chunks_mut(3 * w).for_each(|row| {
            for px in row.chunks_exact_mut(3) {
                let e = expose([px[0], px[1], px[2]]);
                px.copy_from_slice(&look.lookup(e.map(log10_fast)));
            }
        });
        return;
    }
    // Layer exposures as planes: linear while the scatter needs them so, then log.
    let lin = !scatter.is_empty();
    let mut le: [Vec<f32>; 3] = std::array::from_fn(|_| vec![0f32; w * h]);
    // With no scatter, the DIR inhibitor's source (each layer's silver) is made in the same pass.
    let early = dir && !lin;
    let mut sil: [Vec<f32>; 3] = std::array::from_fn(|_| if dir { vec![0f32; w * h] } else { vec![] });
    {
        let [er, eg, eb] = &mut le;
        let [sr, sg, sb] = &mut sil;
        fn rows(v: &mut [f32], w: usize, h: usize, on: bool) -> Vec<Option<&mut [f32]>> {
            if on { v.chunks_mut(w).map(Some).collect() } else { (0..h).map(|_| None).collect() }
        }
        let (sr, sg, sb) = (rows(sr, w, h, early), rows(sg, w, h, early), rows(sb, w, h, early));
        img.par_chunks(3 * w).zip(er.par_chunks_mut(w)).zip(eg.par_chunks_mut(w)).zip(eb.par_chunks_mut(w))
            .zip(sr.into_par_iter().zip(sg).zip(sb)).for_each(|((((row, r), g), b), ((s0, s1), s2))| {
            for x in 0..w {
                let mut e = expose([row[3 * x], row[3 * x + 1], row[3 * x + 2]]);
                if !lin {
                    e = e.map(log10_fast);
                }
                (r[x], g[x], b[x]) = (e[0], e[1], e[2]);
            }
            if let (Some(s0), Some(s1), Some(s2)) = (s0, s1, s2) {
                for x in 0..w {
                    (s0[x], s1[x], s2[x]) = (look.silver[0].at(r[x]), look.silver[1].at(g[x]), look.silver[2].at(b[x]));
                }
            }
        });
    }
    // Scatter in the emulsion: a core and a wider tail per layer, sized in micrometres on the film.
    if lin {
        le.par_iter_mut().enumerate().for_each(|(i, plane)| {
            if let Some(&(_, cs, ts, wt)) = scatter.iter().find(|s| s.0 == i) {
                let t = blur(plane, w, h, ts);
                let base = (cs >= 0.5).then(|| blur(plane, w, h, cs));
                match base {
                    Some(b) => plane.par_iter_mut().zip(b.par_iter()).zip(t.par_iter()).for_each(|((o, b), t)| *o = log10_fast((b * (1.0 - wt) + t * wt).max(1e-7))),
                    None => plane.par_iter_mut().zip(t.par_iter()).for_each(|(o, t)| *o = log10_fast((*o * (1.0 - wt) + t * wt).max(1e-7))),
                }
            } else {
                plane.par_chunks_mut(4096).for_each(|c| c.iter_mut().for_each(|v| *v = log10_fast(*v)));
            }
        });
    }
    // DIR couplers: inhibitor from each layer's silver, spread about 20 µm, against what an even grey field
    // would give (the datasheet curves were measured on even fields and include that part already).
    let spread: Option<[Vec<f32>; 3]> = dir.then(|| {
        let mut s = sil;
        s.par_iter_mut().enumerate().for_each(|(j, plane)| {
            if !early {
                plane.par_iter_mut().zip(le[j].par_iter()).for_each(|(o, v)| *o = look.silver[j].at(*v));
            }
            *plane = blur(plane, w, h, ds);
        });
        s
    });
    img.par_chunks_mut(3 * w).enumerate().for_each(|(y, row)| {
        let k0 = y * w;
        for x in 0..w {
            let k = k0 + x;
            let mut l = [le[0][k], le[1][k], le[2][k]];
            if let Some(sp) = &spread {
                let s = [sp[0][k], sp[1][k], sp[2][k]];
                for i in 0..3 {
                    let inh = DIR[i][0] * s[0] + DIR[i][1] * s[1] + DIR[i][2] * s[2] - look.even[i].at(l[i]);
                    l[i] -= amount * inh;
                }
            }
            row[3 * x..3 * x + 3].copy_from_slice(&look.lookup(l));
        }
    });
}

/// log10 of a positive normal float, to about 1e-5: the exponent from the bits, and a polynomial for the
/// mantissa's log2 (a fit over [1, 2)).
#[inline]
fn log10_fast(x: f32) -> f32 {
    let b = x.to_bits();
    let e = ((b >> 23) & 0xff) as i32 - 127;
    let t = f32::from_bits((b & 0x007f_ffff) | 0x3f80_0000) - 1.5;
    let p = ((((0.043_428_908 * t - 0.079_150_366) * t + 0.141_848_74) * t - 0.319_919_36) * t + 0.961_814_8) * t + 0.584_954_3;
    (p + e as f32) * std::f32::consts::LOG10_2
}

/// The film's output for one even colour (no spatial effects): for tests and the stock picker's swatches.
pub fn develop_colour(stock: &str, print: &str, c: [f32; 3]) -> Option<[f32; 3]> {
    let l = look(stock, print)?;
    Some(l.lookup(mat3(&l.exposure, c).map(|v| v.max(1e-7).log10())))
}

// ---------- film format ----------

/// The film the picture is taken to be on: sets the physical size of grain, halation, scatter and DIR.
#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Debug, Default)]
#[serde(rename_all = "lowercase")]
pub enum Format {
    Super16,
    Half,
    Super35,
    #[default]
    Full,
    Xpan,
    M645,
    M66,
    M67,
    M69,
    Lf45,
    Lf810,
}

impl Format {
    pub const ALL: [Format; 11] = [Format::Super16, Format::Half, Format::Super35, Format::Full, Format::Xpan, Format::M645, Format::M66, Format::M67, Format::M69, Format::Lf45, Format::Lf810];

    /// Long side of the image area in micrometres.
    pub fn long_um(self) -> f32 {
        match self {
            Format::Super16 => 12_520.0,
            Format::Half => 24_000.0,
            Format::Super35 => 24_890.0,
            Format::Full => 36_000.0,
            Format::Xpan => 65_000.0,
            Format::M645 => 56_000.0,
            Format::M66 => 56_000.0,
            Format::M67 => 69_500.0,
            Format::M69 => 84_000.0,
            Format::Lf45 => 120_000.0,
            Format::Lf810 => 245_000.0,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Format::Super16 => "Super 16 (12.5 × 7.4 mm)",
            Format::Half => "Half frame (24 × 18 mm)",
            Format::Super35 => "Super 35 (24.9 × 18.7 mm)",
            Format::Full => "35 mm (36 × 24 mm)",
            Format::Xpan => "35 mm panoramic (65 × 24 mm)",
            Format::M645 => "120, 6×4.5 (56 × 41.5 mm)",
            Format::M66 => "120, 6×6 (56 × 56 mm)",
            Format::M67 => "120, 6×7 (69.5 × 56 mm)",
            Format::M69 => "120, 6×9 (84 × 56 mm)",
            Format::Lf45 => "4×5 inch sheet",
            Format::Lf810 => "8×10 inch sheet",
        }
    }
}

// ---------- black-and-white spectral sensitivity ----------

/// The colours a black-and-white film sees: set by the sensitising dyes on top of silver halide's own blue
/// sensitivity.
#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Debug, Default)]
#[serde(rename_all = "lowercase")]
pub enum BwSens {
    /// The picture's brightness (Rec. 709 luminance), as before.
    #[default]
    Luminance,
    /// Blue only: undyed silver halide (collodion, early dry plates, lith and print films).
    Blue,
    /// Orthochromatic: blue and green, blind to red past about 590 nm (Ilford Ortho Plus).
    Ortho,
    /// Orthopanchromatic: panchromatic with red cut short near 640 nm (Fujifilm Acros II, ADOX CHS 100 II).
    OrthoPan,
    /// Panchromatic: to about 660–680 nm (Tri-X, HP5, T-Max, most films).
    Pan,
    /// Extended red: to about 740 nm, peak near 720 nm (Ilford SFX 200, Rollei Retro 80S, Superpan).
    ExtendedRed,
}

impl BwSens {
    pub const ALL: [BwSens; 6] = [BwSens::Luminance, BwSens::Blue, BwSens::Ortho, BwSens::OrthoPan, BwSens::Pan, BwSens::ExtendedRed];

    pub fn label(self) -> &'static str {
        match self {
            BwSens::Luminance => "Luminance (digital)",
            BwSens::Blue => "Blue-sensitive (wet plate)",
            BwSens::Ortho => "Orthochromatic",
            BwSens::OrthoPan => "Orthopanchromatic",
            BwSens::Pan => "Panchromatic",
            BwSens::ExtendedRed => "Extended red (SFX, Retro 80S)",
        }
    }

    /// Relative sensitivity at `nm`: silver halide's own blue band, plus sensitising-dye bands.
    fn at(self, nm: f32) -> f32 {
        let g = |c: f32, s: f32| (-0.5 * ((nm - c) / s).powi(2)).exp();
        // Falls off past `cut` over a few tens of nm.
        let edge = |cut: f32| 1.0 / (1.0 + ((nm - cut) / 9.0).exp());
        let blue = g(425.0, 32.0) * edge(510.0) + 0.6 * edge(510.0) * (1.0 - edge(390.0));
        match self {
            BwSens::Luminance | BwSens::Blue => blue,
            BwSens::Ortho => blue + 0.85 * g(545.0, 28.0) * edge(590.0),
            BwSens::OrthoPan => blue + 0.8 * g(545.0, 30.0) + 0.75 * g(610.0, 22.0) * edge(640.0),
            BwSens::Pan => blue + 0.8 * g(550.0, 30.0) + 0.9 * g(630.0, 28.0) * edge(670.0),
            BwSens::ExtendedRed => blue + 0.75 * g(550.0, 30.0) + 0.7 * g(630.0, 30.0) + 1.1 * g(715.0, 22.0) * edge(742.0),
        }
    }

    /// Weights of linear red, green and blue (summing to 1, so grey stays grey), from integrating the
    /// sensitivity against each channel's spectrum under daylight. None for `Luminance`.
    pub fn weights(self) -> Option<[f32; 3]> {
        if self == BwSens::Luminance {
            return None;
        }
        let d = data();
        let ill = illum("D55");
        let w: [f32; 3] = std::array::from_fn(|k| (0..NW).map(|l| ill[l] * d.basis[k][l] * self.at(380.0 + 5.0 * l as f32)).sum());
        let s: f32 = w.iter().sum();
        Some(w.map(|v| v / s))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(stock: &str) -> Params {
        Params { fs_stock: stock.into(), ..Default::default() }
    }

    #[test]
    fn all_bundled_stocks_load() {
        assert_eq!(films().count() + papers().count(), 28);
        assert!(films().count() >= 20);
        for f in films() {
            assert!(f.sens.iter().all(|s| s.iter().any(|v| *v > 0.0)), "{} has a sensitivity", f.id);
            assert!(f.curves.iter().all(|c| c.len() > 100), "{} has curves", f.id);
        }
        for id in ["kodak_portra_endura", "kodak_2383", "fujifilm_crystal_archive_typeii"] {
            assert!(profile(id).is_some_and(|p| p.print), "{id} is a print material");
        }
    }

    #[test]
    fn negatives_print_mid_grey_as_neutral_mid_grey() {
        for f in films().filter(|f| !f.positive) {
            let o = develop_colour(&f.id, "", [MID; 3]).unwrap();
            for c in o {
                assert!((c - MID).abs() < 0.01, "{}: mid grey prints as {o:?}", f.id);
            }
        }
    }

    #[test]
    fn brighter_light_prints_lighter_and_colours_keep_their_hue() {
        for f in films() {
            let mut last = -1.0;
            for st in -6..=6 {
                let y = crate::develop::luma(develop_colour(&f.id, "", [MID * 2f32.powi(st); 3]).unwrap());
                // Within the curves' own measuring noise at the ends.
                assert!(y >= last - 2e-3, "{}: stop {st} is darker than the one before ({y} < {last})", f.id);
                last = y;
            }
            let red = develop_colour(&f.id, "", [0.4, 0.08, 0.06]).unwrap();
            let blue = develop_colour(&f.id, "", [0.05, 0.1, 0.4]).unwrap();
            assert!(red[0] > red[1] && red[0] > red[2], "{}: red stays red {red:?}", f.id);
            assert!(blue[2] > blue[0], "{}: blue stays blue {blue:?}", f.id);
        }
    }

    #[test]
    fn prints_compress_highlights_and_shadows() {
        // A print's S-curve: 8 stops over mid grey is near paper white, not 256 times mid grey.
        let hi = develop_colour("kodak_portra_400", "", [MID * 256.0; 3]).unwrap();
        let lo = develop_colour("kodak_portra_400", "", [MID / 256.0; 3]).unwrap();
        assert!(hi.iter().all(|v| *v > 0.7 && *v < 1.05), "{hi:?}");
        assert!(lo.iter().all(|v| *v < 0.03), "{lo:?}");
    }

    #[test]
    fn lookup_matches_the_exact_film() {
        let film = profile("kodak_vision3_500t").unwrap();
        let l = look(&film.id, SCAN).unwrap();
        let view = Viewer::new(&[1.0; NW]);
        let le_grey = mat3(&l.exposure, [MID; 3]).map(|v| v.log10());
        let mid = std::array::from_fn(|i| film.density(i, le_grey[i]));
        let gamma = std::array::from_fn(|i| ((film.density(i, le_grey[i] + 0.3) - film.density(i, le_grey[i] - 0.3)) / 0.6).max(0.2));
        for le in [[0.1, -0.4, 0.33], [-1.7, -1.2, -2.0], [1.9, 2.2, 1.6]] {
            let exact = Look::develop(film, None, &view, Some((mid, gamma)), le);
            let got = l.lookup(le);
            for c in 0..3 {
                assert!((exact[c] - got[c]).abs() <= 0.02 * exact[c].abs().max(0.05), "{le:?}: {got:?} vs {exact:?}");
            }
        }
    }

    #[test]
    fn off_changes_nothing() {
        let img: Vec<f32> = (0..64 * 48 * 3).map(|i| (i % 97) as f32 / 97.0).collect();
        let mut out = img.clone();
        develop(&mut out, 64, 48, 64.0, &Params::default());
        assert_eq!(img, out);
    }

    #[test]
    fn dir_couplers_sharpen_edges_and_leave_even_fields_alone() {
        let (w, h) = (96, 8);
        let img: Vec<f32> = (0..w * h).flat_map(|k| if k % w < w / 2 { [0.05; 3] } else { [0.6; 3] }).collect();
        let run = |dir: f32| {
            let mut o = img.clone();
            // Super 16 at 600 px: 21 µm a pixel, so the inhibitor spreads about one pixel.
            develop(&mut o, w, h, 600.0, &Params { fs_dir: dir, fs_scatter: false, format: Format::Super16, ..p("kodak_portra_400") });
            o
        };
        let (plain, dir) = (run(0.0), run(100.0));
        let g = |o: &Vec<f32>, x: usize| o[(4 * w + x) * 3 + 1];
        // Far from the edge, an even field is as the datasheet curve gives it.
        assert!((g(&plain, 10) - g(&dir, 10)).abs() < 1e-3 && (g(&plain, 85) - g(&dir, 85)).abs() < 1e-3);
        // Next to the edge: lighter on the light side, darker on the dark side (Mackie lines, more acutance).
        assert!(g(&dir, w / 2) > g(&plain, w / 2) + 0.005, "{} vs {}", g(&dir, w / 2), g(&plain, w / 2));
        assert!(g(&dir, w / 2 - 1) < g(&plain, w / 2 - 1) - 0.002);
    }

    #[test]
    fn dir_couplers_saturate_colours() {
        let (w, h) = (16, 16);
        let img: Vec<f32> = (0..w * h).flat_map(|_| [0.35, 0.12, 0.08]).collect();
        let sat = |o: &[f32]| {
            let c = [o[0], o[1], o[2]];
            let m = crate::develop::luma(c);
            c.iter().map(|v| (v - m).abs()).sum::<f32>() / m
        };
        let run = |dir: f32, format: Format, long: f32| {
            let mut o = img.clone();
            develop(&mut o, w, h, long, &Params { fs_dir: dir, fs_scatter: false, format, ..p("kodak_portra_400") });
            o
        };
        // An even red: the other layers develop less than in a grey of the same red exposure, so they hold the
        // red layer back less, and the red comes out deeper.
        let (off, on) = (run(0.0, Format::Full, 600.0), run(100.0, Format::Full, 600.0));
        let k = (8 * w + 8) * 3;
        assert!(sat(&on[k..]) > sat(&off[k..]) * 1.02, "{} vs {}", sat(&on[k..]), sat(&off[k..]));
        // An 8×10 sheet shown 16 pixels wide: the inhibitor spreads far under a pixel, so it is left out.
        assert_eq!(run(0.0, Format::Lf810, 16.0), run(100.0, Format::Lf810, 16.0));
    }

    #[test]
    fn scatter_spreads_light_sideways() {
        let (w, h) = (64, 4);
        let img: Vec<f32> = (0..w * h).flat_map(|k| if k % w == 32 { [4.0; 3] } else { [0.02; 3] }).collect();
        let run = |scatter: bool| {
            let mut o = img.clone();
            // 35 mm at 6000 px: 6 µm a pixel.
            develop(&mut o, w, h, 6000.0, &Params { fs_dir: 0.0, fs_scatter: scatter, ..p("kodak_portra_400") });
            o
        };
        let (on, off) = (run(true), run(false));
        let y = |o: &[f32], x: usize| crate::develop::luma([o[(w + x) * 3], o[(w + x) * 3 + 1], o[(w + x) * 3 + 2]]);
        assert!(y(&on, 34) > y(&off, 34) + 1e-3, "light spreads to the side: {} vs {}", y(&on, 34), y(&off, 34));
        assert!(y(&on, 32) < y(&off, 32), "the bright line itself gets softer");
        assert!((y(&on, 4) - y(&off, 4)).abs() < 1e-3, "far away nothing changes");
    }

    #[test]
    fn bw_sensitivity_types_see_colours_as_their_datasheets_say() {
        let red = [0.5, 0.05, 0.05];
        let grey = |s: BwSens| {
            let w = s.weights().unwrap();
            assert!((w.iter().sum::<f32>() - 1.0).abs() < 1e-5);
            w[0] * red[0] + w[1] * red[1] + w[2] * red[2]
        };
        let (o, op, pan, xr) = (grey(BwSens::Ortho), grey(BwSens::OrthoPan), grey(BwSens::Pan), grey(BwSens::ExtendedRed));
        assert!(o < op && op < pan && pan < xr, "{o} {op} {pan} {xr}");
        assert!(o < 0.12 && grey(BwSens::Blue) < 0.12, "ortho and blue-sensitive film render red nearly black: {o}");
        let w = BwSens::Blue.weights().unwrap();
        assert!(w[2] > 0.6, "blue-sensitive sees mostly blue: {w:?}");
    }

    #[test]
    fn fast_log_is_close() {
        for k in 0..2000 {
            let x = 1e-7f32 * 1.02f32.powi(k);
            assert!((log10_fast(x) - x.log10()).abs() < 3e-5, "{x}");
        }
    }

    #[test]
    fn formats_scale_the_physical_sizes() {
        assert_eq!(Format::default().long_um(), crate::film::FRAME_UM);
        assert!(Format::M67.long_um() > Format::Full.long_um() && Format::Half.long_um() < Format::Full.long_um());
    }
}

/// Sample images for review: `FERROTYPE_FILM_OUT=dir [FERROTYPE_FILM_RAW=photo] cargo test --release
/// spectral_samples -- --ignored`. A sheet of colour patches and a grey ramp through every stock, and the
/// photo through a few.
#[cfg(test)]
mod samples {
    use super::*;
    use image::RgbImage;

    /// Approximate linear sRGB of the 24 ColorChecker patches (from its published sRGB values).
    const PATCHES: [[u8; 3]; 24] = [
        [115, 82, 68], [194, 150, 130], [98, 122, 157], [87, 108, 67], [133, 128, 177], [103, 189, 170],
        [214, 126, 44], [80, 91, 166], [193, 90, 99], [94, 60, 108], [157, 188, 64], [224, 163, 46],
        [56, 61, 150], [70, 148, 73], [175, 54, 60], [231, 199, 31], [187, 86, 149], [8, 133, 161],
        [243, 243, 242], [200, 200, 200], [160, 160, 160], [122, 122, 121], [85, 85, 85], [52, 52, 52],
    ];

    fn enc(v: f32) -> u8 {
        let v = v.clamp(0.0, 1.0);
        let e = if v <= 0.003_130_8 { v * 12.92 } else { 1.055 * v.powf(1.0 / 2.4) - 0.055 };
        (e * 255.0 + 0.5) as u8
    }

    #[test]
    #[ignore]
    fn spectral_samples() {
        let Ok(dir) = std::env::var("FERROTYPE_FILM_OUT") else { return };
        let dir = std::path::PathBuf::from(dir);
        std::fs::create_dir_all(&dir).unwrap();
        let lin = |c: [u8; 3]| c.map(|v| crate::load::srgb_to_linear(v as f32 / 255.0));
        // One row per stock: the 24 patches, then a ramp from 6 stops under to 6 over mid grey.
        let (cell, ramp_w) = (40usize, 480usize);
        let mut rows: Vec<(String, Option<(&str, &str)>)> = vec![("Digital (no film)".into(), None)];
        for f in films() {
            rows.push((f.name.clone(), Some((f.id.as_str(), ""))));
        }
        rows.push(("Portra 400 scanned".into(), Some(("kodak_portra_400", SCAN))));
        rows.push(("Vision3 500T on Portra Endura".into(), Some(("kodak_vision3_500t", "kodak_portra_endura"))));
        let (w, h) = (24 * cell + ramp_w, rows.len() * cell);
        let mut img = RgbImage::new(w as u32, h as u32);
        for (r, (_, look)) in rows.iter().enumerate() {
            let out = |c: [f32; 3]| match look {
                None => c,
                Some((s, pr)) => develop_colour(s, pr, c).unwrap(),
            };
            for (k, pc) in PATCHES.iter().enumerate() {
                let o = out(lin(*pc));
                for y in 0..cell - 2 {
                    for x in 0..cell - 2 {
                        img.put_pixel((k * cell + x) as u32, (r * cell + y) as u32, image::Rgb(o.map(enc)));
                    }
                }
            }
            for x in 0..ramp_w {
                let st = -6.0 + 12.0 * x as f32 / (ramp_w - 1) as f32;
                let o = out([MID * 2f32.powf(st); 3]);
                for y in 0..cell - 2 {
                    img.put_pixel((24 * cell + x) as u32, (r * cell + y) as u32, image::Rgb(o.map(enc)));
                }
            }
        }
        img.save(dir.join("stocks-sheet.png")).unwrap();
        std::fs::write(dir.join("stocks-sheet.txt"), rows.iter().map(|r| r.0.clone()).collect::<Vec<_>>().join("\n")).unwrap();
        if let Ok(raw) = std::env::var("FERROTYPE_FILM_RAW") {
            let full = crate::load::load(std::path::Path::new(&raw)).unwrap();
            let prev = crate::load::fit(&full, 1600);
            let sc = prev.width() as f32 / full.width() as f32;
            let base = Params::default();
            let looks: Vec<(&str, Params)> = vec![
                ("digital", base.clone()),
                ("portra400", Params { fs_stock: "kodak_portra_400".into(), ..base.clone() }),
                ("ektar100", Params { fs_stock: "kodak_ektar_100".into(), ..base.clone() }),
                ("vision3-500t-2383", Params { fs_stock: "kodak_vision3_500t".into(), ..base.clone() }),
                ("velvia100", Params { fs_stock: "fujifilm_velvia_100".into(), ..base.clone() }),
                ("kodachrome64", Params { fs_stock: "kodak_kodachrome_64".into(), ..base.clone() }),
                ("portra400-scan", Params { fs_stock: "kodak_portra_400".into(), fs_print: SCAN.into(), ..base.clone() }),
                ("bw-ortho", Params { bw: true, bw_sens: BwSens::Ortho, ..base.clone() }),
                ("bw-pan", Params { bw: true, bw_sens: BwSens::Pan, ..base.clone() }),
                ("bw-extended-red", Params { bw: true, bw_sens: BwSens::ExtendedRed, ..base.clone() }),
            ];
            for (name, p) in looks {
                let r = crate::develop::render(&prev, &p, sc);
                let o = RgbImage::from_fn(r.width(), r.height(), |x, y| {
                    let px = r.get_pixel(x, y);
                    image::Rgb([0, 1, 2].map(|k| (px[k].clamp(0.0, 1.0) * 255.0 + 0.5) as u8))
                });
                o.save(dir.join(format!("photo-{name}.png"))).unwrap();
            }
        }
    }
}

/// Times of the film stage's steps on a 12 MP picture: `cargo test --release time_spectral -- --ignored --nocapture`.
#[cfg(test)]
mod timing {
    use super::*;
    use std::time::Instant;

    #[test]
    #[ignore]
    fn time_spectral() {
        let (w, h) = (4288, 2848);
        // A smooth picture with some detail, as photos are (random values would defeat every cache).
        let img: Vec<f32> = (0..w * h * 3).map(|i| { let (k, c) = (i / 3, i % 3); let (x, y) = ((k % w) as f32, (k / w) as f32); 0.02 + 0.5 * (0.5 + 0.5 * (x / 300.0 + c as f32).sin() * (y / 210.0).cos()) + 0.05 * ((x * 0.37).sin() * (y * 0.29).cos()) }).collect();
        let p = Params { fs_stock: "kodak_portra_400".into(), ..Default::default() };
        let _ = look(&p.fs_stock, "");
        for (name, q) in [("all", p.clone()), ("no DIR", Params { fs_dir: 0.0, ..p.clone() }), ("no scatter", Params { fs_scatter: false, ..p.clone() }), ("neither", Params { fs_dir: 0.0, fs_scatter: false, ..p.clone() })] {
            let mut best = f64::MAX;
            for _ in 0..4 {
                let mut o = img.clone();
                let t = Instant::now();
                develop(&mut o, w, h, w as f32, &q);
                best = best.min(t.elapsed().as_secs_f64() * 1e3);
            }
            eprintln!("{name:<12} {best:7.1} ms");
        }
        let plane: Vec<f32> = img[..w * h].to_vec();
        let t = Instant::now();
        for _ in 0..4 {
            std::hint::black_box(blur(&plane, w, h, 2.4));
        }
        eprintln!("one blur     {:7.1} ms", t.elapsed().as_secs_f64() * 1e3 / 4.0);
    }
}
