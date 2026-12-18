//! Film stocks from their datasheets: spectral sensitivities, characteristic curves and dye densities.
//!
//! A digital photo is turned into what a real film would have made of it, step by step, the way spektrafilm
//! (Andrea Volpato) models it:
//!
//! 1. **Exposure.** The scene's linear RGB is adapted from D65 to the light the film is balanced for (D55 for
//!    daylight film, tungsten for T stocks; CAT16) and taken as the smoothest spectrum with that chromaticity
//!    (hanatos 2025 spectral upsampling). Each layer of the film integrates the spectrum against its own
//!    spectral sensitivity. spektrafilm's table of the result by chromaticity is bundled per film (tc.bin).
//! 2. **Scatter.** Light spreads sideways in the emulsion before it is caught: a Gaussian core and an
//!    exponential tail per layer (spektrafilm's fit to the stocks' MTF curves).
//! 3. **Development.** Each layer's characteristic curve (density over log exposure, from the datasheet) gives
//!    its dye density. DIR couplers release inhibitor where a layer develops (on reversal film, where the
//!    first developer makes silver). The inhibitor holds back development in that layer and the others and
//!    spreads about 20 µm, with a faint tail to 200 µm: colours get more saturated (inter-image effects) and
//!    edges sharper (adjacency effects). The curves before the couplers act are worked out so that a grey
//!    ramp still develops to the datasheet curves.
//! 4. **Print or view.** A negative is printed: a 3400 K lamp behind Schott KG3 heat glass and dichroic
//!    magenta and yellow filters shines through the negative's dyes (and its orange mask) onto the paper's
//!    three layers, and the paper's fitted curves and dyes give the print, seen under D50 (a cine print film
//!    under its projector lamp). The filters and the exposure are set so that a mid grey in the scene prints
//!    as a neutral mid grey, as a printer would. A slide is viewed directly under D50. The light is turned into
//!    colour with the CIE 1931 observer and adapted from the viewing light to D65 (CAT02). Where a dye's
//!    spectrum has no data (its far ends), it passes no light, as in spektrafilm.
//!
//! Step 4 is worked out once per stock and print into a 3D table over the film's three dye densities.
//!
//! Data: spektrafilm's film profiles (CC BY-SA 4.0), built from the manufacturers' datasheets, and tables made
//! with spektrafilm's code; see data/film/README.md. Black-and-white sensitivity types (`BwSens`) are shaped
//! from the published spectral sensitivity curves' cut-offs.

use crate::develop::Params;
use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};

/// Samples per spectrum: 380–780 nm in 5 nm steps.
const NW: usize = 81;

/// Points per side of the output table over the film's three dye densities.
const GRID: usize = 49;

/// Scene mid grey.
const MID: f32 = 0.184;

/// In-emulsion scatter per layer (red, green, blue): Gaussian core sigma and exponential tail length in µm,
/// and the tail's share of the light (spektrafilm's defaults, fitted to the stocks' MTF curves).
const SCATTER: [(f32, f32, f32); 3] = [(2.2, 9.3, 0.78), (2.0, 9.7, 0.65), (1.6, 9.1, 0.67)];

/// An exponential spread exp(-r / λ) drawn as three Gaussians: (weight, sigma / λ) (spektrafilm's fit).
const EXP_FIT: [(f32, f32); 3] = [(0.1633, 0.5360), (0.6496, 1.5236), (0.1870, 2.7684)];

/// How far the DIR inhibitor spreads: a Gaussian of 20 µm, with 6% of it in an exponential tail of 200 µm
/// (spektrafilm's defaults).
const DIR_UM: f32 = 20.0;
const DIR_TAIL_UM: f32 = 200.0;
const DIR_TAIL_W: f32 = 0.06;

/// Gaussians narrower than this (pixels) are left out: sampled on pixels they move under 4% of a pixel's
/// light to its neighbours.
const MIN_SIGMA_PX: f32 = 0.4;

#[derive(Deserialize)]
struct RawData {
    tc_file: TcFile,
    cmf: Vec<Vec<f32>>,
    basis: Vec<Vec<f32>>,
    illuminants: HashMap<String, Vec<f32>>,
    stocks: Vec<RawStock>,
}

#[derive(Deserialize)]
struct TcFile {
    n: usize,
    log2: (f32, f32),
}

#[derive(Deserialize)]
struct RawStock {
    id: String,
    name: String,
    #[serde(rename = "type")]
    kind: String,
    stage: String,
    #[serde(rename = "use")]
    usage: String,
    antihalation: Option<String>,
    target_print: Option<String>,
    reference_illuminant: Option<String>,
    viewing_illuminant: Option<String>,
    log_sensitivity: Vec<Vec<f32>>,
    dye_density: Vec<Vec<Option<f32>>>,
    base_density: Vec<Option<f32>>,
    log_exposure: (f32, f32, usize),
    density_curves: Vec<Vec<f32>>,
    tc: Option<usize>,
    tc_in: Option<[[f32; 3]; 3]>,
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
    /// Dye and base spectral densities; NaN where there is no data, taken as opaque.
    dye: [Spec; 3],
    base: Spec,
    le0: f32,
    le_step: f32,
    /// Characteristic curves: a camera film's from its datasheet, less their minimum (the base is separate); a
    /// print material's as spektrafilm fits them.
    curves: [Vec<f32>; 3],
    /// Highest density of each layer.
    dmax: [f32; 3],
    /// Index of the film's spectral upsampling table in tc.bin, and linear sRGB to XYZ adapted from D65 to
    /// the film's reference light (CAT16).
    tc: Option<usize>,
    tc_in: [[f32; 3]; 3],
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

    /// What releases DIR inhibitor in a layer of density `d`: the developed silver. On a negative that goes
    /// with the dye density; on reversal film the inhibitor comes from the first (black-and-white) development,
    /// whose silver is the dye's complement.
    #[inline]
    fn silver(&self, i: usize, d: f32) -> f32 {
        if self.positive { self.dmax[i] - d } else { d }
    }

    /// Spectral density of the developed film (or paper) with layer densities `d`.
    fn spectral(&self, d: [f32; 3]) -> Spec {
        std::array::from_fn(|l| self.base[l] + d[0] * self.dye[0][l] + d[1] * self.dye[1][l] + d[2] * self.dye[2][l])
    }
}

struct Data {
    tc_log2: (f32, f32),
    tc_n: usize,
    cmf: [Spec; 3],
    basis: [Spec; 3],
    illum: HashMap<String, Spec>,
    stocks: Vec<Profile>,
}

fn spec(v: &[f32]) -> Spec {
    std::array::from_fn(|i| v.get(i).copied().unwrap_or(0.0))
}

fn spec_or_opaque(v: &[Option<f32>]) -> Spec {
    std::array::from_fn(|i| v.get(i).copied().flatten().unwrap_or(f32::NAN))
}

/// spektrafilm's spectral upsampling tables, one per camera film: what each layer catches of the smoothest
/// spectrum of each chromaticity, as log2 in 16 bits.
static TC_BIN: &[u8] = include_bytes!("../data/film/tc.bin");

fn data() -> &'static Data {
    static D: OnceLock<Data> = OnceLock::new();
    D.get_or_init(|| {
        let raw: RawData = serde_json::from_str(include_str!("../data/film/spectral.json")).expect("bundled film data parses");
        let three = |v: &[Vec<f32>]| -> [Spec; 3] { std::array::from_fn(|i| spec(&v[i])) };
        let stocks = raw.stocks.into_iter().map(|s| {
            let print = s.stage == "printing";
            let mut curves: [Vec<f32>; 3] = std::array::from_fn(|i| s.density_curves[i].clone());
            if !print {
                // spektrafilm develops camera film from its curves less their minimum (the base is separate).
                for c in curves.iter_mut() {
                    let lo = c.iter().copied().fold(f32::INFINITY, f32::min);
                    c.iter_mut().for_each(|v| *v -= lo);
                }
            }
            let dmax = std::array::from_fn(|i| curves[i].iter().copied().fold(0.0, f32::max));
            Profile {
                positive: s.kind == "positive",
                cine: s.usage == "cine",
                print,
                ref_illum: s.reference_illuminant.unwrap_or_else(|| "D55".into()),
                view_illum: s.viewing_illuminant.unwrap_or_else(|| "D50".into()),
                sens: std::array::from_fn(|i| spec(&s.log_sensitivity[i]).map(|v| if v < -9.0 { 0.0 } else { 10f32.powf(v) })),
                dye: std::array::from_fn(|i| spec_or_opaque(&s.dye_density[i])),
                base: spec_or_opaque(&s.base_density),
                le0: s.log_exposure.0,
                le_step: s.log_exposure.1,
                curves,
                dmax,
                tc: s.tc,
                tc_in: s.tc_in.unwrap_or([[0.0; 3]; 3]),
                id: s.id,
                name: s.name,
                antihalation: s.antihalation,
                target_print: s.target_print,
            }
        }).collect();
        assert_eq!(&TC_BIN[..4], b"FTTC", "bundled tc.bin");
        let word = |k: usize| u32::from_le_bytes([TC_BIN[k], TC_BIN[k + 1], TC_BIN[k + 2], TC_BIN[k + 3]]) as usize;
        assert_eq!(word(8), raw.tc_file.n, "tc.bin matches spectral.json");
        assert_eq!(TC_BIN.len(), 16 + word(12) * raw.tc_file.n * raw.tc_file.n * 6, "tc.bin is whole");
        Data {
            tc_log2: raw.tc_file.log2,
            tc_n: raw.tc_file.n,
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

/// How strongly each layer's developed silver holds back each layer's development, `m[from][to]`, in log
/// exposure per unit of density (spektrafilm's values for negatives and for reversal film; Velvia and Provia
/// have their own).
fn dir_matrix(film: &Profile) -> [[f32; 3]; 3] {
    let (same, r, g, b) = if film.positive {
        match film.id.as_str() {
            "fujifilm_velvia_100" => ([0.108, 0.072, 0.054], [0.108, 0.054], [0.072, 0.054], [0.054, 0.054]),
            "fujifilm_provia_100f" => ([0.156, 0.104, 0.078], [0.156, 0.078], [0.104, 0.078], [0.078, 0.078]),
            _ => ([0.12, 0.08, 0.06], [0.12, 0.06], [0.08, 0.06], [0.06, 0.06]),
        }
    } else {
        ([0.336, 0.319, 0.273], [0.353, 0.302], [0.154, 0.353], [0.168, 0.226])
    };
    [[same[0], r[0], r[1]], [g[0], same[1], g[1]], [b[0], b[1], same[2]]]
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

/// XYZ to linear sRGB and the CAT02 cone space, as colour-science (and so spektrafilm) has them.
const XYZ_TO_SRGB: [[f32; 3]; 3] = [[3.2406, -1.5372, -0.4986], [-0.9689, 1.8758, 0.0415], [0.0557, -0.2040, 1.0570]];
const CAT02: [[f32; 3]; 3] = [[0.7328, 0.4296, -0.1624], [-0.7036, 1.6975, 0.0061], [0.0030, 0.0136, 0.9834]];
const D65_XY: (f32, f32) = (0.3127, 0.3290);

/// Light to linear sRGB as seen under illuminant `light`: XYZ with the illuminant's own Y = 1, adapted from the
/// illuminant's white to D65 (CAT02, von Kries).
struct Viewer {
    to_rgb: [[f32; 3]; 3],
}

impl Viewer {
    fn new(light: &Spec) -> Viewer {
        let w = xyz(light);
        let (dx, dy) = D65_XY;
        let (lw, ld) = (mat3(&CAT02, [w[0] / w[1], 1.0, w[2] / w[1]]), mat3(&CAT02, [dx / dy, 1.0, (1.0 - dx - dy) / dy]));
        let gain = [[ld[0] / lw[0], 0.0, 0.0], [0.0, ld[1] / lw[1], 0.0], [0.0, 0.0, ld[2] / lw[2]]];
        let adapt = mul33(&inv3(&CAT02), &mul33(&gain, &CAT02));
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

/// `light` after passing a layer of spectral density `d` (no data = opaque).
fn through(light: &Spec, d: &Spec) -> Spec {
    std::array::from_fn(|l| if d[l].is_nan() { 0.0 } else { light[l] * 10f32.powf(-d[l]) })
}

fn dot(a: &Spec, b: &Spec) -> f32 {
    (0..NW).map(|l| a[l] * b[l]).sum()
}

/// The error function, to 1.5e-7 (Abramowitz and Stegun 7.1.26).
fn erf(x: f64) -> f64 {
    let t = 1.0 / (1.0 + 0.327_591_1 * x.abs());
    let y = 1.0 - ((((1.061_405_429 * t - 1.453_152_027) * t + 1.421_413_741) * t - 0.284_496_736) * t + 0.254_829_592) * t * (-x * x).exp();
    if x < 0.0 { -y } else { y }
}

/// The enlarger's light: its lamp through dichroic magenta and yellow filters of `m` and `y` (density in the
/// band each one stops). The filters' edges are spektrafilm's (erf edges at 500 and 610 nm for magenta,
/// 516 nm for yellow).
fn enlarger(lamp: &Spec, m: f32, y: f32) -> Spec {
    std::array::from_fn(|l| {
        let nm = 380.0 + 5.0 * l as f64;
        let pass_m = if nm <= 550.0 { -erf((nm - 500.0) / 8.0) } else { erf((nm - 610.0) / 8.0) } / 2.0 + 0.5;
        let pass_y = erf((nm - 516.0) / 12.0) / 2.0 + 0.5;
        let dim = |pass: f64, d: f32| 1.0 - (1.0 - pass) * (1.0 - 10f64.powf(-d as f64));
        lamp[l] * (dim(pass_m, m) * dim(pass_y, y)) as f32
    })
}

/// How a developed film becomes the picture: viewed, printed, or scanned.
enum Out {
    /// A slide on a light table: the film under its viewing light.
    Slide { light: Spec, view: Viewer },
    /// A print: the enlarger's light (with its filters and exposure) through the negative onto the paper,
    /// which is seen under its viewing light.
    Print { paper: &'static Profile, lamp: Spec, light: Spec, view: Viewer },
    /// A negative scanned and inverted: each layer's density about mid grey's, in units of its contrast there.
    Scan { mid: [f32; 3], gamma: [f32; 3] },
}

impl Out {
    fn colour(&self, film: &Profile, d: [f32; 3]) -> [f32; 3] {
        match self {
            Out::Scan { mid, gamma } => std::array::from_fn(|i| MID * 10f32.powf((d[i] - mid[i]) / gamma[i])),
            Out::Slide { light, view } => view.rgb(&through(light, &film.spectral(d))),
            Out::Print { paper, lamp, light, view } => {
                let t = through(lamp, &film.spectral(d));
                let dp = std::array::from_fn(|j| paper.density(j, dot(&t, &paper.sens[j]).max(1e-10).log10()));
                view.rgb(&through(light, &paper.spectral(dp)))
            }
        }
    }
}

/// A function of log exposure sampled finely from `TAB_LO` to `TAB_HI`, read with linear interpolation.
struct Tab(Vec<f32>);

const TAB_N: usize = 2048;
const TAB_LO: f32 = -4.0;
const TAB_HI: f32 = 5.0;

impl Tab {
    fn new(f: impl Fn(f32) -> f32) -> Tab {
        Tab((0..TAB_N).map(|k| f(TAB_LO + (TAB_HI - TAB_LO) * k as f32 / (TAB_N - 1) as f32)).collect())
    }

    #[inline(always)]
    fn at(&self, le: f32) -> f32 {
        let t = ((le - TAB_LO) * ((TAB_N - 1) as f32 / (TAB_HI - TAB_LO))).clamp(0.0, (TAB_N - 1) as f32);
        let k = (t as usize).min(TAB_N - 2);
        let f = t - k as f32;
        self.0[k] + (self.0[k + 1] - self.0[k]) * f
    }

    /// `at` for up to `LANES` values, the arithmetic in vector registers (the same result).
    #[inline(always)]
    fn at_chunk(&self, le: &[f32]) -> [f32; LANES] {
        let mut k = [0u32; LANES];
        let mut f = [0f32; LANES];
        for l in 0..le.len().min(LANES) {
            // max and min (unlike clamp) turn NaN into a bound, so the conversion below is in range.
            let t = ((le[l] - TAB_LO) * ((TAB_N - 1) as f32 / (TAB_HI - TAB_LO))).max(0.0).min((TAB_N - 1) as f32);
            // SAFETY: t.min(N - 2) is in [0, N - 2].
            k[l] = unsafe { t.min((TAB_N - 2) as f32).to_int_unchecked::<u32>() };
            f[l] = t - k[l] as f32;
        }
        let mut o = [0f32; LANES];
        for l in 0..le.len().min(LANES) {
            let k = k[l] as usize;
            o[l] = self.0[k] + (self.0[k + 1] - self.0[k]) * f[l];
        }
        o
    }

    /// `at` for a row of values.
    #[inline(always)]
    fn at_row(&self, le: &[f32], out: &mut [f32]) {
        for (le, out) in le.chunks(LANES).zip(out.chunks_mut(LANES)) {
            out.copy_from_slice(&self.at_chunk(le)[..le.len()]);
        }
    }

    /// `at` for a row of values, in place.
    #[inline(always)]
    fn at_row_mut(&self, v: &mut [f32]) {
        for v in v.chunks_mut(LANES) {
            let o = self.at_chunk(v);
            v.copy_from_slice(&o[..v.len()]);
        }
    }
}

/// The inhibitor layer `to` gets in an even grey field where its own log exposure is `le`: from every layer's
/// silver, each layer exposed as a neutral grey exposes it (`neutral`, log exposure per layer).
fn grey_inhibitor(film: &Profile, m: &[[f32; 3]; 3], neutral: [f32; 3], to: usize, le: f32) -> f32 {
    (0..3).map(|from| film.silver(from, film.density(from, le - neutral[to] + neutral[from])) * m[from][to]).sum()
}

/// The curves the DIR couplers start from: what each layer develops to before its inhibitor acts, such that
/// an even grey field still develops to the datasheet curves, which were measured on such fields
/// (spektrafilm's construction, with the layers exposed as the film's own neutral exposes them rather than all
/// equally). `m[from][to]` includes the couplers' amount.
fn curves0(film: &Profile, m: &[[f32; 3]; 3], neutral: [f32; 3]) -> [Tab; 3] {
    let n = film.curves[0].len();
    std::array::from_fn(|to| {
        // The log exposure each point of the curve needs before the inhibitor takes its share. It rises with
        // exposure as long as the inhibitor takes back less than a step adds (see `dir_max`); kept monotonic.
        let mut x0: Vec<f32> = (0..n).map(|k| {
            let le = film.le0 + film.le_step * k as f32;
            le - grey_inhibitor(film, m, neutral, to, le)
        }).collect();
        for k in 1..n {
            x0[k] = x0[k].max(x0[k - 1]);
        }
        let y = &film.curves[to];
        Tab::new(|x| {
            let k = x0.partition_point(|v| *v <= x);
            if k == 0 {
                y[0]
            } else if k == n {
                y[n - 1]
            } else {
                let span = x0[k] - x0[k - 1];
                if span <= 0.0 { y[k] } else { y[k - 1] + (y[k] - y[k - 1]) * (x - x0[k - 1]) / span }
            }
        })
    })
}

/// The strongest the couplers can be made on `film`, as a multiple of their usual amount: past it, in some
/// grey of some layer the inhibitor would take back more log exposure than a step adds, and no curve before the
/// couplers could still give the datasheet curve. The scale stops at 80% of that (and at twice the usual).
fn dir_max(film: &Profile, m: &[[f32; 3]; 3], neutral: [f32; 3]) -> f32 {
    let n = film.curves[0].len();
    let mut worst = 0f32;
    for to in 0..3 {
        for k in 1..n {
            let le = film.le0 + film.le_step * k as f32;
            let slope = (grey_inhibitor(film, m, neutral, to, le) - grey_inhibitor(film, m, neutral, to, le - film.le_step)) / film.le_step;
            worst = worst.max(slope);
        }
    }
    (0.8 / worst.max(1e-6)).min(2.0)
}

/// Everything about a stock and print that doesn't depend on the picture.
pub struct Look {
    film: &'static Profile,
    /// The film's spectral upsampling table on a grid `TC_FINE` times finer than the bundled one, filled in
    /// with Catmull-Rom so that bilinear lookups follow the cubic: `tc_n` a side, chromaticity x index slowest.
    tc: Vec<[f32; 3]>,
    tc_n: usize,
    dir: [[f32; 3]; 3],
    /// Log exposure of each layer in a neutral mid grey.
    neutral: [f32; 3],
    /// The strongest the couplers' amount can be (`dir_max`).
    dir_max: f32,
    /// Per layer, by log exposure: its silver (what releases DIR inhibitor).
    silver: [Tab; 3],
    /// The couplers' starting curves at the default amount.
    c0: [Tab; 3],
    /// GRID³ output colours over the three dye densities (0 to `dmax`), red index fastest.
    lut: Vec<[f32; 3]>,
    out: Out,
}

impl Look {
    /// What each layer of the film catches from linear sRGB `c` (mid grey ≈ 1): the film's table at the
    /// colour's chromaticity, times its X + Y + Z.
    #[inline(always)]
    fn expose(&self, c: [f32; 3]) -> [f32; 3] {
        let [x, y, z] = mat3(&self.film.tc_in, c);
        let b = x + y + z;
        if !(b > 1e-10) {
            return [0.0; 3];
        }
        // spektrafilm's square coordinates for the chromaticity triangle.
        let u = 1.0 - x / b;
        let (tx, ty) = ((u * u).clamp(0.0, 1.0), (y / b / u.max(1e-10)).clamp(0.0, 1.0));
        let v = self.tc_lookup(tx, ty);
        [v[0] * b, v[1] * b, v[2] * b]
    }

    /// The upsampling table at (`tx`, `ty`) in [0, 1]²: bilinear on the fine table.
    #[inline(always)]
    fn tc_lookup(&self, tx: f32, ty: f32) -> [f32; 3] {
        let n = self.tc_n;
        let last = (n - 1) as f32;
        let (fx, fy) = (tx * last, ty * last);
        let (ix, iy) = ((fx as usize).min(n - 2), (fy as usize).min(n - 2));
        let (wx, wy) = (fx - ix as f32, fy - iy as f32);
        let a = &self.tc[ix * n + iy..][..2];
        let b = &self.tc[(ix + 1) * n + iy..][..2];
        std::array::from_fn(|c| {
            let top = a[0][c] + (a[1][c] - a[0][c]) * wy;
            let bot = b[0][c] + (b[1][c] - b[0][c]) * wy;
            top + (bot - top) * wx
        })
    }

    /// Dye densities from the layers' log exposures `lr`, the inhibitor each layer gets being `inh`.
    #[inline(always)]
    fn densities(c0: &[Tab; 3], lr: [f32; 3], inh: [f32; 3]) -> [f32; 3] {
        std::array::from_fn(|i| c0[i].at(lr[i] - inh[i]))
    }

    /// The inhibitor each layer gets where the layers' log exposures are `lr` (no spread).
    #[inline(always)]
    fn inhibitor(&self, m: &[[f32; 3]; 3], lr: [f32; 3]) -> [f32; 3] {
        let s = [self.silver[0].at(lr[0]), self.silver[1].at(lr[1]), self.silver[2].at(lr[2])];
        std::array::from_fn(|to| s[0] * m[0][to] + s[1] * m[1][to] + s[2] * m[2][to])
    }

    /// `expose` for a row of pixels (`rgb`, interleaved) into three rows, `LANES` pixels at a time so that the
    /// arithmetic runs in vector registers (the same operations, so the same results).
    #[inline(always)]
    fn expose_row(&self, rgb: &[f32], mut out: [&mut [f32]; 3]) {
        let m = &self.film.tc_in;
        let n = self.tc_n;
        let last = (n - 1) as f32;
        for (x0, px) in (0..).step_by(LANES).zip(rgb.chunks(3 * LANES)) {
            let len = px.len() / 3;
            let mut c = [[0f32; LANES]; 3];
            for l in 0..len {
                for k in 0..3 {
                    c[k][l] = px[3 * l + k];
                }
            }
            let (mut b, mut idx, mut wx, mut wy) = ([0f32; LANES], [0u32; LANES], [0f32; LANES], [0f32; LANES]);
            for l in 0..LANES {
                let x = m[0][0] * c[0][l] + m[0][1] * c[1][l] + m[0][2] * c[2][l];
                let y = m[1][0] * c[0][l] + m[1][1] * c[1][l] + m[1][2] * c[2][l];
                let z = m[2][0] * c[0][l] + m[2][1] * c[1][l] + m[2][2] * c[2][l];
                let s = x + y + z;
                let u = 1.0 - x / s;
                // As `expose` (max and min, unlike clamp, turn NaN into a bound: those lanes come out 0).
                let fx = (u * u).max(0.0).min(1.0) * last;
                let fy = (y / s / u.max(1e-10)).max(0.0).min(1.0) * last;
                // SAFETY: both are in [0, n - 2].
                let (ix, iy) = unsafe { (fx.min(last - 1.0).to_int_unchecked::<u32>(), fy.min(last - 1.0).to_int_unchecked::<u32>()) };
                (wx[l], wy[l]) = (fx - ix as f32, fy - iy as f32);
                idx[l] = ix * n as u32 + iy;
                b[l] = if s > 1e-10 { s } else { 0.0 };
            }
            let mut v = [[[0f32; LANES]; 3]; 4];
            for l in 0..len {
                let i = idx[l] as usize;
                let (a, bb) = (&self.tc[i..i + 2], &self.tc[i + n..i + n + 2]);
                for c in 0..3 {
                    (v[0][c][l], v[1][c][l], v[2][c][l], v[3][c][l]) = (a[0][c], a[1][c], bb[0][c], bb[1][c]);
                }
            }
            for (c, o) in out.iter_mut().enumerate() {
                let o = &mut o[x0..x0 + len];
                let mut r = [0f32; LANES];
                for l in 0..LANES {
                    let top = v[0][c][l] + (v[1][c][l] - v[0][c][l]) * wy[l];
                    let bot = v[2][c][l] + (v[3][c][l] - v[2][c][l]) * wy[l];
                    r[l] = (top + (bot - top) * wx[l]) * b[l];
                }
                o.copy_from_slice(&r[..len]);
            }
        }
    }

    /// `inhibitor` for rows of log exposures, into `out`.
    #[inline(always)]
    fn inhibitor_row(&self, m: &[[f32; 3]; 3], lr: [&[f32]; 3], mut out: [&mut [f32]; 3]) {
        let w = lr[0].len();
        let mut s = [[0f32; LANES]; 3];
        for x0 in (0..w).step_by(LANES) {
            let len = (w - x0).min(LANES);
            for i in 0..3 {
                self.silver[i].at_row(&lr[i][x0..x0 + len], &mut s[i][..len]);
            }
            for (to, o) in out.iter_mut().enumerate() {
                for (l, o) in o[x0..x0 + len].iter_mut().enumerate() {
                    *o = s[0][l] * m[0][to] + s[1][l] * m[1][to] + s[2][l] * m[2][to];
                }
            }
        }
    }

    /// The output colours for rows of log exposures `lr` with inhibitor `inh` (none if None), into `out`
    /// (interleaved). `d` is scratch.
    #[inline(always)]
    fn finish_row(&self, c0: &[Tab; 3], lr: [&[f32]; 3], inh: Option<[&[f32]; 3]>, d: &mut [Vec<f32>; 3], out: &mut [f32]) {
        for i in 0..3 {
            if let Some(inh) = inh {
                for ((d, a), b) in d[i].iter_mut().zip(lr[i]).zip(inh[i]) {
                    *d = a - b;
                }
                c0[i].at_row_mut(&mut d[i]);
            } else {
                c0[i].at_row(lr[i], &mut d[i]);
            }
        }
        for (x, o) in out.chunks_exact_mut(3).enumerate() {
            o.copy_from_slice(&self.lookup([d[0][x], d[1][x], d[2][x]]));
        }
    }

    /// The film's dye densities for an even field of colour `c`, with the couplers at their default amount.
    fn even_densities(&self, c: [f32; 3]) -> [f32; 3] {
        let lr = self.expose(c).map(|v| v.max(1e-10).log10());
        Look::densities(&self.c0, lr, self.inhibitor(&self.dir, lr))
    }

    fn build(film: &'static Profile, print: &str) -> Look {
        let d = data();
        let n = d.tc_n;
        let (lo, hi) = d.tc_log2;
        let k = film.tc.expect("camera films have an upsampling table");
        let off = 16 + k * n * n * 6;
        let np = n + 2;
        let mirror = |i: usize| -> usize { if i == 0 { 1 } else if i == np - 1 { n - 2 } else { i - 1 } };
        let coarse: Vec<[f32; 3]> = (0..np * np).map(|e| {
            let at = mirror(e / np) * n + mirror(e % np);
            std::array::from_fn(|c| {
                let p = off + (at * 3 + c) * 2;
                (lo + (hi - lo) * u16::from_le_bytes([TC_BIN[p], TC_BIN[p + 1]]) as f32 / 65535.0).exp2()
            })
        }).collect();
        let fine = TC_FINE * (n - 1) + 1;
        let tc = (0..fine * fine).into_par_iter().map(|e| {
            let (i, j) = (e / fine, e % fine);
            tc_cubic(&coarse, n, i as f32 / TC_FINE as f32, j as f32 / TC_FINE as f32)
        }).collect();
        let dir = dir_matrix(film);
        let silver = std::array::from_fn(|i| Tab::new(|le| film.silver(i, film.density(i, le))));
        let c0 = std::array::from_fn(|_| Tab(vec![0.0; TAB_N]));
        let mut look = Look { film, tc, tc_n: fine, dir, neutral: [0.0; 3], dir_max: 1.0, silver, c0, lut: vec![], out: Out::Scan { mid: [0.0; 3], gamma: [1.0; 3] } };
        look.neutral = look.expose([MID; 3]).map(|v| v.max(1e-10).log10());
        look.c0 = curves0(film, &dir, look.neutral);
        look.dir_max = dir_max(film, &dir, look.neutral);
        let d_mid = look.even_densities([MID; 3]);
        look.out = match (film.positive, paper_for(film, print)) {
            (true, _) => {
                let light = *illum(&film.view_illum);
                Out::Slide { view: Viewer::new(&light), light }
            }
            (false, Some(paper)) => print_balanced(film, paper, d_mid),
            (false, None) => {
                let lr = look.expose([MID; 3]).map(|v| v.max(1e-10).log10());
                let gamma = std::array::from_fn(|i| ((film.density(i, lr[i] + 0.3) - film.density(i, lr[i] - 0.3)) / 0.6).max(0.2));
                Out::Scan { mid: d_mid, gamma }
            }
        };
        let step = film.dmax.map(|v| v / (GRID - 1) as f32);
        let out = &look.out;
        look.lut = (0..GRID * GRID * GRID).into_par_iter().map(|n| {
            let (r, g, b) = (n % GRID, n / GRID % GRID, n / (GRID * GRID));
            out.colour(film, [r as f32 * step[0], g as f32 * step[1], b as f32 * step[2]])
        }).collect();
        look
    }

    /// Lookup of the table at dye densities `d`: tetrahedral interpolation (four of the cell's corners,
    /// chosen by which of the three fractions is largest), exact at the grid points and along the cell's main
    /// diagonal.
    #[inline(always)]
    fn lookup(&self, d: [f32; 3]) -> [f32; 3] {
        let mut i0 = [0usize; 3];
        let mut f = [0f32; 3];
        for k in 0..3 {
            let t = (d[k] * ((GRID - 1) as f32 / self.film.dmax[k])).clamp(0.0, (GRID - 1) as f32);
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

/// How many times finer than the bundled upsampling table `Look` keeps it.
const TC_FINE: usize = 4;

/// The bundled upsampling table (`coarse`: `n` + 2 a side, its edges mirrored one row and column further) at
/// grid position (`fx`, `fy`), from 0 to `n` - 1: Catmull-Rom.
fn tc_cubic(coarse: &[[f32; 3]], n: usize, fx: f32, fy: f32) -> [f32; 3] {
    let np = n + 2;
    let (ix, iy) = ((fx as usize).min(n - 2), (fy as usize).min(n - 2));
    let (wx, wy) = (catmull(fx - ix as f32), catmull(fy - iy as f32));
    let mut o = [0f32; 3];
    for a in 0..4 {
        let row = &coarse[(ix + a) * np + iy..(ix + a) * np + iy + 4];
        let mut r = [0f32; 3];
        for (b, e) in row.iter().enumerate() {
            for c in 0..3 {
                r[c] += wy[b] * e[c];
            }
        }
        for c in 0..3 {
            o[c] += wx[a] * r[c];
        }
    }
    o
}

/// Catmull-Rom weights for the four samples around fraction `t`.
#[inline]
fn catmull(t: f32) -> [f32; 4] {
    let (t2, t3) = (t * t, t * t * t);
    [0.5 * (-t3 + 2.0 * t2 - t), 0.5 * (3.0 * t3 - 5.0 * t2 + 2.0), 0.5 * (-3.0 * t3 + 4.0 * t2 + t), 0.5 * (t3 - t2)]
}

/// Printing `film` on `paper` with the enlarger's magenta and yellow filters and its exposure set so that the
/// film's mid grey (densities `d_mid`) prints as a neutral 0.184, as a printer balances a negative.
fn print_balanced(film: &'static Profile, paper: &'static Profile, d_mid: [f32; 3]) -> Out {
    let lamp = illum(&paper.ref_illum);
    let light = *illum(&paper.view_illum);
    let view = Viewer::new(&light);
    let through_mid = |m: f32, y: f32| through(&enlarger(lamp, m, y), &film.spectral(d_mid));
    let make = |v: [f32; 3]| {
        let mut l = enlarger(lamp, v[0], v[1]);
        let g = 10f32.powf(v[2]);
        l.iter_mut().for_each(|x| *x *= g);
        Out::Print { paper, lamp: l, light, view: Viewer { to_rgb: view.to_rgb } }
    };
    let err = |v: [f32; 3]| make(v).colour(film, d_mid).map(|c| c.max(1e-9).log10() - MID.log10());
    // Start from no filtration and the exposure that brings mid grey's light on the paper to 1 (geometric
    // mean of the layers), as spektrafilm does, and solve for the rest.
    let t = through_mid(0.5, 0.5);
    let raw: [f32; 3] = std::array::from_fn(|j| dot(&t, &paper.sens[j]).max(1e-10));
    let mut v = [0.5, 0.5, -(raw.iter().map(|r| r.log10()).sum::<f32>() / 3.0)];
    for _ in 0..40 {
        let e = err(v);
        if e.iter().all(|x| x.abs() < 2e-5) {
            break;
        }
        let mut jac = [[0f32; 3]; 3];
        for j in 0..3 {
            let mut v2 = v;
            v2[j] += 0.01;
            let e2 = err(v2);
            for i in 0..3 {
                jac[i][j] = (e2[i] - e[i]) / 0.01;
            }
        }
        let step = mat3(&inv3(&jac), e);
        for j in 0..3 {
            v[j] -= step[j].clamp(-0.3, 0.3);
        }
        v[0] = v[0].clamp(0.0, 4.0);
        v[1] = v[1].clamp(0.0, 4.0);
    }
    make(v)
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

/// Gaussians at least this wide (pixels) are made on a smaller copy of the plane, at least half as wide a side.
const WIDE_PX: f32 = 4.0;

/// Rows each task of a band pass works through.
const BAND: usize = 32;

/// Values the row kernels work on together (eight AVX2 registers).
const LANES: usize = 64;

/// A spread of light (or inhibitor) as Gaussians (weight, sigma in pixels): a core of `core` and an
/// exponential tail of length `tail` with share `tail_w`.
fn spread_parts(core: f32, tail: f32, tail_w: f32) -> Vec<(f32, f32)> {
    std::iter::once((1.0 - tail_w, core)).chain(EXP_FIT.iter().map(|(a, r)| (tail_w * a, r * tail))).collect()
}

/// A spread set up for planes of `w`×`h`: the share that stays where it is (parts too narrow to show), the
/// narrow Gaussians as sampled kernels, and the wide ones, made on a smaller copy of the plane. The shares
/// add up to 1, so an even field stays as it is.
#[derive(Default)]
struct Spread {
    keep: f32,
    /// Per narrow part: its kernel down the plane (summing to 1) and across it (summing to the part's
    /// share), both 2r + 1 long.
    narrow: Vec<(Vec<f32>, Vec<f32>)>,
    /// The wide parts (share, sigma), and how much smaller the copy they are made on is.
    wide: Vec<(f32, f32)>,
    f: usize,
}

impl Spread {
    fn identity() -> Spread {
        Spread { keep: 1.0, ..Default::default() }
    }

    fn new(parts: &[(f32, f32)], w: usize, h: usize) -> Spread {
        let total: f32 = parts.iter().map(|p| p.0).sum();
        // The wide parts share one smaller copy, as small as the narrowest of them allows: an average of f by f
        // pixels, f a quarter of its sigma or 2 (so a sigma there is at least 2 of its pixels). On a picture
        // too small for that they are sampled as the narrow ones are.
        let f = parts.iter().filter(|p| p.1 >= WIDE_PX).map(|p| ((p.1 / 4.0) as usize).max(2)).min().unwrap_or(0);
        let shrinks = f >= 2 && w > 2 * f && h > 2 * f;
        let mut s = Spread { f, ..Default::default() };
        for &(share, sigma) in parts {
            let share = share / total;
            if sigma < MIN_SIGMA_PX {
                s.keep += share;
            } else if sigma >= WIDE_PX && shrinks {
                s.wide.push((share, sigma));
            } else {
                s.narrow.push(sampled(sigma, share));
            }
        }
        s
    }

    /// One Gaussian, sampled however wide it is.
    fn gaussian(sigma: f32) -> Spread {
        Spread { narrow: vec![sampled(sigma, 1.0)], ..Default::default() }
    }

    /// Whether anything spreads far enough to show.
    fn shows(&self) -> bool {
        !self.narrow.is_empty() || !self.wide.is_empty()
    }

    /// Half the length of the longest narrow kernel.
    fn reach(&self) -> usize {
        self.narrow.iter().map(|k| k.0.len() / 2).max().unwrap_or(0)
    }
}

/// A Gaussian's sampled kernel, down (summing to 1) and across (summing to `share`), out to 3 sigma.
fn sampled(sigma: f32, share: f32) -> (Vec<f32>, Vec<f32>) {
    let r = (3.0 * sigma).ceil() as usize;
    let mut k: Vec<f32> = (0..=2 * r).map(|i| (-0.5 * ((i as f32 - r as f32) / sigma).powi(2)).exp()).collect();
    let sum: f32 = k.iter().sum();
    k.iter_mut().for_each(|v| *v /= sum);
    let across = k.iter().map(|v| v * share).collect();
    (k, across)
}

/// The wide parts of a spread on one plane: their sum on the smaller copy (`sw`×`sh`, each value the average
/// of `f` by `f` pixels), and where each full-size column falls on it.
struct Small {
    v: Vec<f32>,
    sw: usize,
    sh: usize,
    f: usize,
    cols: (Vec<u32>, Vec<u32>, Vec<f32>),
}

impl Small {
    fn new(plane: &[f32], w: usize, h: usize, s: &Spread) -> Option<Small> {
        if s.wide.is_empty() {
            return None;
        }
        let f = s.f;
        let (sw, sh) = (w.div_ceil(f), h.div_ceil(f));
        let small = crate::develop::shrink(plane, w, h, f);
        let mut v = vec![0f32; sw * sh];
        for &(share, sigma) in &s.wide {
            // The averaging and the blowing back up blur too (a variance of about a quarter of a small pixel).
            let sigma = ((sigma / f as f32).powi(2) - 0.25).sqrt();
            let b = if sigma < 2.0 * WIDE_PX { gauss_plane(&small, sw, sh, sigma) } else { crate::develop::blur(&small, sw, sh, sigma) };
            v.par_iter_mut().zip(b.par_iter()).for_each(|(v, b)| *v += share * b);
        }
        Some(Small { v, sw, sh, f, cols: crate::develop::wide::columns(w, sw, f) })
    }

    /// Adds row `y` of the sum, back at full size, to `out`: between the four nearest values of the small copy
    /// (as `wide::grow`). `srow` is scratch of `sw` values.
    #[inline(always)]
    fn add_row(&self, y: usize, srow: &mut [f32], out: &mut [f32]) {
        let fy = ((y as f32 + 0.5) / self.f as f32 - 0.5).clamp(0.0, (self.sh - 1) as f32);
        let (y0, ty) = (fy as usize, fy.fract());
        let y1 = (y0 + 1).min(self.sh - 1);
        let (a, b) = (&self.v[y0 * self.sw..][..self.sw], &self.v[y1 * self.sw..][..self.sw]);
        let srow = &mut srow[..self.sw];
        for ((s, a), b) in srow.iter_mut().zip(a).zip(b) {
            *s = a + (b - a) * ty;
        }
        let (x0, x1, tx) = &self.cols;
        for (x, o) in out.iter_mut().enumerate() {
            let (a, b) = (srow[x0[x] as usize], srow[x1[x] as usize]);
            *o += a + (b - a) * tx[x];
        }
    }
}

/// A Gaussian blur of a (small) plane with its sampled kernel.
fn gauss_plane(src: &[f32], w: usize, h: usize, sigma: f32) -> Vec<f32> {
    let s = Spread::gaussian(sigma);
    let mut out = vec![0f32; w * h];
    let avx2 = avx2();
    out.par_chunks_mut(w).enumerate().for_each_init(
        || Scratch::new(w, s.reach(), 0),
        |scr, (y, row)| fast(avx2, || spread_row(src, w, h, y, &s, &mut scr.pad, &mut scr.offs, row)),
    );
    out
}

/// Row `y` of `plane` (`w`×`h`) spread by `s`'s share that stays and its narrow parts, into `out`. `pad` is
/// scratch of at least `w` + 2 `s.reach()` values. Past the edges the plane is taken to go on as it ends.
#[inline(always)]
fn spread_row(plane: &[f32], w: usize, h: usize, y: usize, s: &Spread, pad: &mut [f32], offs: &mut Vec<usize>, out: &mut [f32]) {
    for (o, v) in out.iter_mut().zip(&plane[y * w..(y + 1) * w]) {
        *o = s.keep * v;
    }
    for (down, across) in &s.narrow {
        let r = down.len() / 2;
        offs.clear();
        offs.extend((0..down.len()).map(|t| (y + t).saturating_sub(r).min(h - 1) * w));
        down_sum(plane, offs, down, &mut pad[r..r + w]);
        let (first, last) = (pad[r], pad[r + w - 1]);
        pad[..r].fill(first);
        pad[r + w..w + 2 * r].fill(last);
        across_sum(&pad[..w + 2 * r], across, out);
    }
}

/// `out` = kernel `k` down `plane`, over the rows that start at `offs` (one per value of `k`).
#[inline(always)]
fn down_sum(plane: &[f32], offs: &[usize], k: &[f32], out: &mut [f32]) {
    let w = out.len();
    let chunk = |x: usize| {
        let mut acc = [0f32; LANES];
        for (&o, &kv) in offs.iter().zip(k) {
            let s: &[f32; LANES] = plane[o + x..o + x + LANES].try_into().unwrap();
            for l in 0..LANES {
                acc[l] += kv * s[l];
            }
        }
        acc
    };
    if w < LANES {
        for (x, out) in out.iter_mut().enumerate() {
            let mut acc = 0.0;
            for (&o, &kv) in offs.iter().zip(k) {
                acc += kv * plane[o + x];
            }
            *out = acc;
        }
        return;
    }
    let mut x = 0;
    while x + LANES <= w {
        out[x..x + LANES].copy_from_slice(&chunk(x));
        x += LANES;
    }
    if x < w {
        // The last values as a whole chunk that overlaps the one before (the same values again).
        out[w - LANES..].copy_from_slice(&chunk(w - LANES));
    }
}

/// `out` += kernel `k` (2r + 1 long) across `pad`, the row with r values more at each end.
#[inline(always)]
fn across_sum(pad: &[f32], k: &[f32], out: &mut [f32]) {
    let w = out.len();
    let chunk = |x: usize| {
        let mut acc = [0f32; LANES];
        for (t, &kv) in k.iter().enumerate() {
            let s: &[f32; LANES] = pad[x + t..x + t + LANES].try_into().unwrap();
            for l in 0..LANES {
                acc[l] += kv * s[l];
            }
        }
        acc
    };
    if w < LANES {
        for (x, out) in out.iter_mut().enumerate() {
            let mut acc = 0.0;
            for (t, &kv) in k.iter().enumerate() {
                acc += kv * pad[x + t];
            }
            *out += acc;
        }
        return;
    }
    let mut x = 0;
    while x + LANES <= w {
        for (o, a) in out[x..x + LANES].iter_mut().zip(chunk(x)) {
            *o += a;
        }
        x += LANES;
    }
    if x < w {
        // The last values from a whole chunk that overlaps the one before, added only where not yet done.
        let a = chunk(w - LANES);
        for (o, a) in out[x..].iter_mut().zip(&a[LANES - (w - x)..]) {
            *o += a;
        }
    }
}

/// Rows of scratch for the passes: for the spreads, the planes' rows spread, and two more sets of three.
struct Scratch {
    pad: Vec<f32>,
    offs: Vec<usize>,
    srow: Vec<f32>,
    spread: [Vec<f32>; 3],
    a: [Vec<f32>; 3],
    b: [Vec<f32>; 3],
}

impl Scratch {
    fn new(w: usize, reach: usize, sw: usize) -> Scratch {
        let rows = || [vec![0f32; w], vec![0f32; w], vec![0f32; w]];
        Scratch { pad: vec![0f32; w + 2 * reach], offs: vec![], srow: vec![0f32; sw], spread: rows(), a: rows(), b: rows() }
    }
}

/// The rows as slices.
fn mut3(v: &mut [Vec<f32>; 3]) -> [&mut [f32]; 3] {
    let [a, b, c] = v;
    [a, b, c]
}

fn ref3(v: &[Vec<f32>; 3]) -> [&[f32]; 3] {
    [&v[0], &v[1], &v[2]]
}

/// The three channels of a picture row into three rows.
#[inline(always)]
fn split(px: &[f32], out: &mut [Vec<f32>; 3]) {
    let [a, b, c] = out;
    for (x, p) in px.chunks_exact(3).enumerate() {
        (a[x], b[x], c[x]) = (p[0], p[1], p[2]);
    }
}

/// Three rows into a picture row.
#[inline(always)]
fn join(rows: &[Vec<f32>; 3], px: &mut [f32]) {
    for (x, p) in px.chunks_exact_mut(3).enumerate() {
        p.copy_from_slice(&[rows[0][x], rows[1][x], rows[2][x]]);
    }
}

/// log10 of each value (at least 1e-10), in place.
#[inline(always)]
fn log_row(v: &mut [f32]) {
    for v in v {
        *v = log10_fast(v.max(1e-10));
    }
}

/// Whether the processor runs AVX2 (the passes' kernels are built for it as well as for plain x86-64).
fn avx2() -> bool {
    #[cfg(target_arch = "x86_64")]
    return is_x86_feature_detected!("avx2");
    #[cfg(not(target_arch = "x86_64"))]
    false
}

/// `f` with AVX2 on, for its inlined kernels.
#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
fn with_avx2<T>(f: impl FnOnce() -> T) -> T {
    f()
}

/// Runs `f` with AVX2 on where the processor has it.
#[inline(always)]
fn fast<T>(avx2: bool, f: impl FnOnce() -> T) -> T {
    #[cfg(target_arch = "x86_64")]
    if avx2 {
        // SAFETY: the processor has AVX2 (`avx2()`).
        return unsafe { with_avx2(f) };
    }
    let _ = avx2;
    f()
}

/// `f` on each row of picture `img` (RGB, `w` wide), with scratch.
fn rows_pass(img: &mut [f32], w: usize, f: impl Fn(&mut Scratch, &mut [f32]) + Sync) {
    let avx2 = avx2();
    img.par_chunks_mut(3 * w).for_each_init(|| Scratch::new(w, 0, 0), |scr, row| fast(avx2, || f(scr, row)));
}

/// Three planes (one after another in `buf`) from picture `img`, `f` making each row of them from the
/// picture's row.
fn to_planes(img: &[f32], w: usize, buf: &mut [f32], f: impl Fn(&[f32], [&mut [f32]; 3], &mut Scratch) + Sync) {
    let avx2 = avx2();
    let n = buf.len() / 3;
    let (a, rest) = buf.split_at_mut(n);
    let (b, c) = rest.split_at_mut(n);
    img.par_chunks(3 * w).zip(a.par_chunks_mut(w)).zip(b.par_chunks_mut(w)).zip(c.par_chunks_mut(w)).for_each_init(
        || Scratch::new(w, 0, 0),
        |scr, (((row, a), b), c)| fast(avx2, || f(row, [a, b, c], scr)),
    );
}

/// The three planes in `buf`, one after another.
fn thirds(buf: &[f32]) -> [&[f32]; 3] {
    let n = buf.len() / 3;
    [&buf[..n], &buf[n..2 * n], &buf[2 * n..]]
}

/// What a band pass works on: three planes (`w`×`h`), how each is spread, and what to do with each row of the
/// picture once the planes' rows are spread (into the scratch's `spread`).
struct Pass<'a, F> {
    w: usize,
    h: usize,
    planes: [&'a [f32]; 3],
    spreads: [&'a Spread; 3],
    small: &'a [Option<Small>; 3],
    row: F,
}

/// Runs `pass` over picture `img` (RGB, its rows matching the planes'), in bands of rows side by side. Each row
/// of the planes is spread as it is needed, so nothing the size of the picture is written but the picture.
fn band_pass<F: Fn(&mut Scratch, &mut [f32]) + Sync>(img: &mut [f32], pass: Pass<F>) {
    let (w, h) = (pass.w, pass.h);
    let reach = pass.spreads.iter().map(|s| s.reach()).max().unwrap_or(0);
    let sw = pass.small.iter().flatten().map(|s| s.sw).max().unwrap_or(0);
    let avx2 = avx2();
    img.par_chunks_mut(3 * w * BAND).enumerate().for_each_init(
        || Scratch::new(w, reach, sw),
        |scr, (band, part)| {
            fast(avx2, || {
                for (j, row) in part.chunks_mut(3 * w).enumerate() {
                    let y = band * BAND + j;
                    for i in 0..3 {
                        spread_row(pass.planes[i], w, h, y, pass.spreads[i], &mut scr.pad, &mut scr.offs, &mut scr.spread[i]);
                        if let Some(s) = &pass.small[i] {
                            s.add_row(y, &mut scr.srow, &mut scr.spread[i]);
                        }
                    }
                    (pass.row)(scr, row);
                }
            })
        },
    );
}

/// Run the film on linear image `img` (`w`×`h`, RGB), part of an output whose long side is `long` pixels.
pub fn develop(img: &mut [f32], w: usize, h: usize, long: f32, p: &Params) {
    if !active(p) || w == 0 || h == 0 {
        return;
    }
    let Some(look) = look(&p.fs_stock, &p.fs_print) else { return };
    let look = &*look;
    let um_px = p.format.long_um() / long.max(1.0);
    // The couplers' amount: 50 is the film's own, 0 none, 100 as strong as the film's curves allow.
    let f = (p.fs_dir / 50.0).max(0.0);
    let amount = if f <= 1.0 { f } else { 1.0 + (f - 1.0).min(1.0) * (look.dir_max - 1.0).max(0.0) };
    let m = look.dir.map(|r| r.map(|v| v * amount));
    let other;
    let c0 = if amount == 1.0 {
        &look.c0
    } else {
        other = curves0(look.film, &m, look.neutral);
        &other
    };
    let scatter: [Spread; 3] = std::array::from_fn(|i| {
        let (core, tail, share) = SCATTER[i];
        if p.fs_scatter { Spread::new(&spread_parts(core / um_px, tail / um_px, share), w, h) } else { Spread::identity() }
    });
    let inh_spread = Spread::new(&spread_parts(DIR_UM / um_px, DIR_TAIL_UM / um_px, DIR_TAIL_W), w, h);
    let scatters = scatter.iter().any(Spread::shows);
    let inh_spreads = amount > 0.0 && inh_spread.shows();
    // The last step, from the layers' log exposures `lr` in `scr.spread` or `scr.a`: with the inhibitor
    // worked out where it is made (for when it doesn't spread far enough to show).
    let finish_here = |lr: [&[f32]; 3], b: &mut [Vec<f32>; 3], d: &mut [Vec<f32>; 3], row: &mut [f32]| {
        let inh = (amount > 0.0).then(|| {
            look.inhibitor_row(&m, lr, mut3(b));
            ref3(b)
        });
        look.finish_row(c0, lr, inh, d, row);
    };
    if !scatters && !inh_spreads {
        rows_pass(img, w, |scr, row| {
            look.expose_row(row, mut3(&mut scr.a));
            scr.a.iter_mut().for_each(|v| log_row(v));
            finish_here(ref3(&scr.a), &mut scr.b, &mut scr.spread, row);
        });
        return;
    }
    // Besides the picture, the stage needs one buffer of its size: three planes, first of the layers'
    // exposures (for the scatter), then of the inhibitor.
    let mut buf = vec![0f32; 3 * w * h];
    if scatters {
        to_planes(img, w, &mut buf, |row, out, _| look.expose_row(row, out));
        let planes = thirds(&buf);
        let small = std::array::from_fn(|i| Small::new(planes[i], w, h, &scatter[i]));
        let spreads = [&scatter[0], &scatter[1], &scatter[2]];
        if !inh_spreads {
            band_pass(img, Pass { w, h, planes, spreads, small: &small, row: |scr: &mut Scratch, row: &mut [f32]| {
                scr.spread.iter_mut().for_each(|v| log_row(v));
                finish_here(ref3(&scr.spread), &mut scr.b, &mut scr.a, row);
            } });
            return;
        }
        // The picture now holds the layers' log exposures.
        band_pass(img, Pass { w, h, planes, spreads, small: &small, row: |scr: &mut Scratch, row: &mut [f32]| {
            scr.spread.iter_mut().for_each(|v| log_row(v));
            join(&scr.spread, row);
        } });
    } else {
        rows_pass(img, w, |scr, row| {
            look.expose_row(row, mut3(&mut scr.a));
            scr.a.iter_mut().for_each(|v| log_row(v));
            join(&scr.a, row);
        });
    }
    // DIR couplers: the inhibitor each layer gets from all three layers' silver, spread in the emulsion.
    to_planes(img, w, &mut buf, |row, out, scr| {
        split(row, &mut scr.a);
        look.inhibitor_row(&m, ref3(&scr.a), out);
    });
    let planes = thirds(&buf);
    let small = std::array::from_fn(|i| Small::new(planes[i], w, h, &inh_spread));
    band_pass(img, Pass { w, h, planes, spreads: [&inh_spread; 3], small: &small, row: |scr: &mut Scratch, row: &mut [f32]| {
        split(row, &mut scr.a);
        look.finish_row(c0, ref3(&scr.a), Some(ref3(&scr.spread)), &mut scr.b, row);
    } });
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

/// The film's output for one even colour (no spatial effects), with the couplers at their default amount: for
/// tests and the reference dump.
pub fn develop_colour(stock: &str, print: &str, c: [f32; 3]) -> Option<[f32; 3]> {
    let l = look(stock, print)?;
    Some(l.lookup(l.even_densities(c)))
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
        // The table over dye densities against the exact print, slide and scan of the same densities.
        for (stock, print) in [("kodak_vision3_500t", SCAN), ("kodak_vision3_500t", ""), ("kodak_portra_400", ""), ("kodak_kodachrome_64", "")] {
            let l = look(stock, print).unwrap();
            for f in [[0.1, 0.4, 0.33], [0.05, 0.9, 0.5], [0.83, 0.71, 0.92], [0.37, 0.41, 0.2], [0.013, 0.02, 0.011]] {
                let d: [f32; 3] = std::array::from_fn(|i| f[i] * l.film.dmax[i]);
                let exact = l.out.colour(l.film, d);
                let got = l.lookup(d);
                for c in 0..3 {
                    assert!((exact[c] - got[c]).abs() <= 0.02 * exact[c].abs().max(0.05), "{stock} {print} {d:?}: {got:?} vs {exact:?}");
                }
            }
        }
    }

    /// CIELAB (D65) of linear sRGB.
    fn lab(c: [f32; 3]) -> [f32; 3] {
        let m = [[0.412_456_4, 0.357_576_1, 0.180_437_5], [0.212_672_9, 0.715_152_2, 0.072_175], [0.019_333_9, 0.119_192, 0.950_304_1]];
        let x = mat3(&m, c);
        let f = |t: f32| if t > (6.0f32 / 29.0).powi(3) { t.cbrt() } else { t / (3.0 * (6.0f32 / 29.0).powi(2)) + 4.0 / 29.0 };
        let (fx, fy, fz) = (f(x[0] / 0.950_47), f(x[1]), f(x[2] / 1.088_83));
        [116.0 * fy - 16.0, 500.0 * (fx - fy), 200.0 * (fy - fz)]
    }

    fn delta_e(a: [f32; 3], b: [f32; 3]) -> f32 {
        let (p, q) = (lab(a), lab(b));
        (0..3).map(|i| (p[i] - q[i]).powi(2)).sum::<f32>().sqrt()
    }

    #[test]
    fn matches_spektrafilm_on_colour_checker_and_grey_ramp() {
        // spektrafilm's own output for every film on its own print, or viewed as a slide (data/film/reference.json,
        // made by tools/film_reference.py). What is left is by design: mid grey prints at exactly 0.184 here
        // (spektrafilm's lands between 0.174 and 0.182), and the couplers' curves are worked out from each film's
        // own neutral (`curves0`). Before this was checked the mean was 17.7.
        let r: serde_json::Value = serde_json::from_str(include_str!("../data/film/reference.json")).unwrap();
        let rgb = |v: &serde_json::Value| -> [f32; 3] { std::array::from_fn(|i| v[i].as_f64().unwrap() as f32) };
        let cols: Vec<[f32; 3]> = r["colours"].as_array().unwrap().iter().map(rgb).collect();
        let mut n = 0;
        for f in films() {
            let want = r["films"][f.id.as_str()].as_array().unwrap_or_else(|| panic!("{} is in the reference", f.id));
            let d: Vec<f32> = cols.iter().zip(want).map(|(c, w)| delta_e(develop_colour(&f.id, "", *c).unwrap(), rgb(w))).collect();
            let mean = d.iter().sum::<f32>() / d.len() as f32;
            let max = d.iter().copied().fold(0.0, f32::max);
            assert!(mean < 1.25 && max < 2.5, "{}: ΔE mean {mean:.2}, max {max:.2}", f.id);
            n += 1;
        }
        assert_eq!(n, 20);
    }

    #[test]
    fn slide_shadows_stay_dark_and_not_purple() {
        // Where a dye's spectrum has no data (its far ends), spektrafilm takes it as opaque. Read as clear, violet
        // and deep red leaked through Kodachrome's deepest shadows: (0.012, -0.005, 0.057), purple.
        for f in films().filter(|f| f.positive) {
            let o = develop_colour(&f.id, "", [MID / 256.0; 3]).unwrap();
            assert!(o.iter().all(|v| (0.0..0.002).contains(v)), "{}: {o:?}", f.id);
        }
        let k = develop_colour("kodak_kodachrome_64", "", [MID / 256.0; 3]).unwrap();
        assert!(k[2] < k[1] && k[1] < k[0], "Kodachrome's shadows are a deep warm brown, as spektrafilm has them: {k:?}");
    }

    #[test]
    fn cine_print_highlights_are_not_yellow_green() {
        // Vision3 on 2383, projected: spektrafilm's highlights are a light warm grey (a* -1, b* +6). Before, they
        // came out yellow-green (a* -11 to -15, b* +19 to +27).
        for stock in ["kodak_vision3_50d", "kodak_vision3_250d", "kodak_vision3_200t", "kodak_vision3_500t"] {
            for st in 3..=6 {
                let l = lab(develop_colour(stock, "", [MID * 2f32.powi(st); 3]).unwrap());
                assert!(l[1].abs() < 3.0 && l[2] < 9.0, "{stock} +{st} stops: {l:?}");
            }
        }
    }

    #[test]
    fn even_fields_come_out_the_same_at_any_size() {
        // The film stage's spreads (scatter, couplers' inhibitor) move light and inhibitor about but an even
        // field stays as the film's own colour, whatever the picture's size: the preview matches the export.
        let c = [0.3, 0.12, 0.05];
        for (stock, print) in [("kodak_portra_400", ""), ("kodak_vision3_500t", "kodak_2383"), ("fujifilm_velvia_100", ""), ("kodak_portra_400", SCAN)] {
            let want = develop_colour(stock, print, c).unwrap();
            for long in [300.0, 1400.0, 6000.0] {
                let mut o: Vec<f32> = (0..24 * 24).flat_map(|_| c).collect();
                develop(&mut o, 24, 24, long, &Params { fs_print: print.into(), ..p(stock) });
                let got = [o[(12 * 24 + 12) * 3], o[(12 * 24 + 12) * 3 + 1], o[(12 * 24 + 12) * 3 + 2]];
                assert!(delta_e(got, want) < 0.05, "{stock} {print} at {long}: {got:?} vs {want:?}");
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
        // Wide enough that its ends are far (2 mm) from the edge even for the inhibitor's faint 200 µm tail.
        let (w, h) = (192, 8);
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
        for x in [10, w - 11] {
            assert!((g(&plain, x) - g(&dir, x)).abs() < 1e-3, "x {x}: {} vs {}", g(&plain, x), g(&dir, x));
        }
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
        // The inter-image effect is chemistry, not sharpness: an even field comes out the same however large the
        // picture is shown (on an 8×10 sheet shown 16 pixels wide the inhibitor spreads far under a pixel).
        let (off_small, on_small) = (run(0.0, Format::Lf810, 16.0), run(100.0, Format::Lf810, 16.0));
        assert!(sat(&on_small[k..]) > sat(&off_small[k..]) * 1.02, "{} vs {}", sat(&on_small[k..]), sat(&off_small[k..]));
        for c in 0..3 {
            assert!((on_small[k + c] - on[k + c]).abs() < 1e-3 && (off_small[k + c] - off[k + c]).abs() < 1e-3, "{:?} vs {:?}", &on_small[k..k + 3], &on[k..k + 3]);
        }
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
        for (w, h) in [(4288, 2848), (1400, 930)] {
            eprintln!("{w} x {h}:");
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
                std::hint::black_box(crate::develop::blur(&plane, w, h, 2.4));
            }
            eprintln!("one blur     {:7.1} ms", t.elapsed().as_secs_f64() * 1e3 / 4.0);
        }
    }
}

/// Dump the film stage's output for the colours in a spektrafilm reference file, for side-by-side checks:
/// `FERROTYPE_REF_IN=ref.json FERROTYPE_REF_OUT=out.json cargo test --release dump_reference -- --ignored`.
#[cfg(test)]
mod dump {
    use super::*;

    #[test]
    #[ignore]
    fn dump_reference() {
        let (Ok(inp), Ok(outp)) = (std::env::var("FERROTYPE_REF_IN"), std::env::var("FERROTYPE_REF_OUT")) else { return };
        let v: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(inp).unwrap()).unwrap();
        let cols: Vec<[f32; 3]> = ["ramp", "patches", "extra"].iter().flat_map(|k| v[*k].as_array().unwrap().iter().map(|c| {
            let a = c.as_array().unwrap();
            [0, 1, 2].map(|i| a[i].as_f64().unwrap() as f32)
        }).collect::<Vec<_>>()).collect();
        let mut out = serde_json::Map::new();
        for f in films() {
            let mut e = serde_json::Map::new();
            let prints: Vec<(&str, String)> = if f.positive {
                vec![("slide", String::new())]
            } else {
                vec![("print", String::new()), ("endura", "kodak_portra_endura".into()), ("scan", SCAN.into())]
            };
            for (k, pr) in prints {
                let rgb: Vec<Vec<f32>> = cols.iter().map(|c| develop_colour(&f.id, &pr, *c).unwrap().to_vec()).collect();
                e.insert(k.into(), serde_json::json!({ "rgb": rgb }));
                // The image path: an even field of each colour through develop() at preview size.
                let rgb: Vec<Vec<f32>> = cols.iter().map(|c| {
                    let mut o: Vec<f32> = (0..16 * 16).flat_map(|_| *c).collect();
                    develop(&mut o, 16, 16, 1400.0, &Params { fs_stock: f.id.clone(), fs_print: pr.clone(), ..Default::default() });
                    o[(8 * 16 + 8) * 3..(8 * 16 + 8) * 3 + 3].to_vec()
                }).collect();
                e.insert(format!("{k}_img"), serde_json::json!({ "rgb": rgb }));
            }
            out.insert(f.id.clone(), serde_json::Value::Object(e));
        }
        std::fs::write(outp, serde_json::to_string(&out).unwrap()).unwrap();
    }
}
