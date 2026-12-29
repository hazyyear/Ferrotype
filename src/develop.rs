//! Develop settings and the render pipeline. Works on linear sRGB-primaries f32, outputs sRGB-encoded f32 in 0..1.
use crate::load::linear_to_srgb;
#[cfg(test)]
use crate::load::srgb_to_linear;
use crate::negative::{self, NegParams};
use image::Rgb32FImage;
use rayon::prelude::*;
use serde::{Deserialize, Serialize};

mod detail_rows;
mod linear_block;
mod resample;
pub(crate) mod wide;
pub(crate) use tone_block::Build;
pub(crate) use tone_block::fpow_lanes;
mod tone_block;
#[cfg(test)]
mod tone_reference;

#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Params {
    // Basic
    pub temp: f32, // kelvin, 5500 = as shot
    pub tint: f32,
    pub exposure: f32,
    pub contrast: f32,
    pub highlights: f32,
    pub shadows: f32,
    pub whites: f32,
    pub blacks: f32,
    pub texture: f32,
    pub clarity: f32,
    pub dehaze: f32,
    pub vibrance: f32,
    pub saturation: f32,
    // Tone curve (parametric regions)
    pub c_hi: f32,
    pub c_li: f32,
    pub c_da: f32,
    pub c_sh: f32,
    // Color mixer: [hue, sat, lum] for red, orange, yellow, green, aqua, blue, purple, magenta
    pub hsl: [[f32; 3]; 8],
    /// Black & white: the photo becomes grey, each colour band set lighter or darker by `bw_mix` (-100..100) first,
    /// as with coloured filters on black-and-white film. Colour grading then tones the greys.
    pub bw: bool,
    pub bw_mix: [f32; 8],
    /// Tone mapper: false = Standard (Lightroom-like; highlights past white fade to white at the end), true =
    /// AgX (scene-referred, as in Blender and darktable: bright saturated colours keep their hue and roll off).
    pub agx: bool,
    // Color grading: [hue 0..360, sat, lum] for shadows, midtones, highlights, global
    pub grade: [[f32; 3]; 4],
    pub g_blend: f32,
    pub g_bal: f32,
    // Detail
    pub sh_amt: f32,
    pub sh_rad: f32,
    pub sh_det: f32,
    pub sh_mask: f32,
    pub nr_lum: f32,
    pub nr_det: f32,
    pub nr_col: f32,
    // Lens corrections (manual)
    pub o_dist: f32,
    pub o_vig: f32,
    pub o_fringe: f32,
    // Transform + crop
    pub t_vert: f32,
    pub t_hor: f32,
    pub t_rot: f32,
    pub t_scale: f32,
    pub flip_h: bool,
    pub crop: [f32; 4], // fraction trimmed from left, top, right, bottom
    // Effects
    pub vig: f32,
    pub vig_mid: f32,
    pub vig_round: f32,
    pub vig_fea: f32,
    pub vig_hi: f32,
    pub gr_amt: f32,
    pub gr_size: f32,
    pub gr_rough: f32,
    /// How much grain is left in the highlights, 0–100 (film prints have clean highlights).
    pub gr_hi: f32,
    // Halation: red glow around bright highlights, as on film without an anti-halation layer
    pub hal_amt: f32,
    pub hal_size: f32,
    pub hal_thr: f32,
    /// Grain model: Classic (procedural, as before) or one of the film-layer simulations in `film`.
    pub gr_type: crate::film::GrainType,
    /// Film grain: how separate the three dye layers' grain is, 0 (grey) to 100 (each layer its own).
    pub gr_color: f32,
    /// Halation from the film's layers (`film::halation`) instead of the classic glow.
    pub hal_film: bool,
    /// Film halation: the anti-halation backing (remjet on cine film) is on. Off = remjet removed, strong glow.
    pub hal_remjet: bool,
    /// Film stock from the datasheets (`spectral`): spektrafilm profile id, "" = off.
    pub fs_stock: String,
    /// What the negative is printed on: "" = the stock's own print paper, a paper's id, or "scan".
    pub fs_print: String,
    /// DIR coupler strength, 0–100 (50 = as measured).
    pub fs_dir: f32,
    /// Light scattering sideways in the emulsion.
    pub fs_scatter: bool,
    /// The film format: physical size of grain, halation, scatter and DIR.
    pub format: crate::spectral::Format,
    /// Black and white: the colours the film sees.
    pub bw_sens: crate::spectral::BwSens,
    /// Point curves (x, y in 0..1) for RGB together, then red, green, blue. Empty = straight line.
    pub curves: [Vec<[f32; 2]>; 4],
    /// The RGB point curve changes brightness only, leaving colours as they are (Luminosity mode).
    pub curve_lum: bool,
    /// A .cube colour look applied after the tone and colour work, and how strongly (0..100).
    pub lut: String,
    pub lut_amt: f32,
    // Library: 0..5 stars; flag 1 = pick, -1 = reject. Per photo: never copied by paste or sync.
    pub rating: u8,
    pub flag: i8,
    // Calibration: shadows tint, then [hue, sat] for red, green, blue primaries
    pub cal_sh: f32,
    pub cal: [[f32; 2]; 3],
    pub neg: NegParams,
    pub border: Border,
    /// Healed spots (dust, sensor spots). Per photo: never copied by paste or sync.
    pub spots: Vec<Spot>,
    /// Old-style graduated filters and brush masks: read from older edits and turned into `masks` (see `migrate`).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub grads: Vec<GradFilter>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub brushes: Vec<BrushMask>,
    /// Local adjustments: each mask is a shape (or several combined) with its own settings.
    pub masks: Vec<Mask>,
    /// Quarter turns clockwise, applied before everything else in geometry.
    pub rot90: u8,
    /// Colour label: 0 none, 1 red, 2 yellow, 3 green, 4 blue, 5 purple (Lightroom's set).
    pub label: u8,
    /// AI denoise strength, 0–100 (needs the optional model).
    pub ai_nr: f32,
    /// Infrared dust and scratch removal, 0 = off, up to 100 (needs a scan with an infrared channel, see `scan::ir_clean`).
    pub ir_clean: f32,
    /// Named versions of these settings to come back to.
    pub snapshots: Vec<Snapshot>,
    /// Lens profile from the lensfun database ("" = off), with the shot's focal length, f-number and camera crop factor.
    pub lens: String,
    pub lens_focal: f32,
    pub lens_f: f32,
    pub lens_crop: f32,
    /// How much of the profile's distortion and vignetting correction to apply, 0–200.
    pub lens_dist: f32,
    pub lens_vig: f32,
    /// Camera or scanner colour profile built from a chart (see `calib`), applied to the source first.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub profile: Option<crate::calib::ColorProfile>,
    /// A DNG camera profile (.dcp file, such as Adobe Standard or Camera Matching), "" = Ferrotype's own colour.
    /// With `dcp_tone`, its tone curve replaces the camera curve matched from the embedded JPEG.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub dcp: String,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub dcp_tone: bool,
    /// The camera's tone curve for a RAW (`load::camera_curve`): (linear RAW, linear camera JPEG) brightness pairs,
    /// measured when the photo is first opened so an unedited RAW looks like the camera's picture. Belongs to the
    /// photo, not to a look. Not used on negatives, whose inversion needs linear data.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub cam_curve: Vec<[f32; 2]>,
    /// Keywords (tags) for finding the photo again; also written to its XMP as dc:subject. Per photo, like the
    /// rating: never copied by paste, presets or sync.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub keywords: Vec<String>,
    /// The photo's title and caption (IPTC), written into exports and its XMP. Per photo, like keywords.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub title: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub caption: String,
    /// Where it was taken (from a GPX track). Belongs to the photo: never copied by paste, presets or sync.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gps: Option<crate::geotag::Location>,
    /// 1 = made before the camera curve existed (settings tuned on the flat look, so it never gets one);
    /// 2 = starts from the camera's look. `read_params` marks a sidecar without the field as 1.
    pub process: u8,
    /// A frame that the Scan tab's Split strip made as a virtual copy of the strip scan. Adding the strip again
    /// replaces these, and only these: copies made by hand are left alone.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub strip_frame: bool,
}

#[derive(Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct Snapshot {
    pub name: String,
    pub params: Params,
}

/// A painted mask: soft round dabs [x, y, radius, +1 paint / -1 erase] in frame fractions, like spots.
#[derive(Clone, PartialEq, Serialize, Deserialize, Default, Debug)]
#[serde(default)]
pub struct BrushMask {
    pub dabs: Vec<[f32; 4]>,
    pub exposure: f32,
    pub temp: f32,
    pub tint: f32,
    pub saturation: f32,
}

/// Positions are fractions of the uncropped frame (after rotation and perspective), so cropping later doesn't move them.
/// When the geometry changes they are moved along with the photo (`remap_marks`).
#[derive(Clone, PartialEq, Serialize, Deserialize, Default, Debug)]
#[serde(default)]
pub struct Spot {
    pub x: f32,
    pub y: f32,
    /// Radius as a fraction of the frame's long side.
    pub r: f32,
    /// Where the replacement texture is taken from (the source for the point x, y).
    pub sx: f32,
    pub sy: f32,
    /// A painted stroke: more points after (x, y). Empty = a round spot.
    pub path: Vec<[f32; 2]>,
    /// Clone copies the source as it is; heal (the default) matches it to the colour and brightness around it.
    pub clone: bool,
    /// Turn the source by this many degrees.
    pub angle: f32,
    /// Content-aware fill: rebuild the area from texture found around it (patch matching) instead of one source.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub fill: bool,
    /// Red eye: take the red out of a flash-lit pupil inside the circle and darken it.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub red_eye: bool,
    /// Don't sample: marks an area that fills may not copy from (the thing to remove, a face, a sign); it changes
    /// nothing by itself.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub avoid: bool,
    /// Which of the possible fills to use ("Try another" counts it up); 0 is the first.
    #[serde(skip_serializing_if = "is_zero_u32")]
    pub variant: u32,
}

fn is_zero_u32(v: &u32) -> bool {
    *v == 0
}

impl Spot {
    /// Every point of the spot or stroke, starting with (x, y).
    pub fn points(&self) -> impl Iterator<Item = [f32; 2]> + '_ {
        std::iter::once([self.x, self.y]).chain(self.path.iter().copied())
    }
}

/// One shape of a mask. Positions are frame fractions (like spots); sizes are fractions of the frame's long side.
#[derive(Clone, PartialEq, Serialize, Deserialize, Debug)]
pub enum Shape {
    /// Full effect on the `a` side of the line, fading to none at `b`.
    Linear { a: [f32; 2], b: [f32; 2] },
    /// An ellipse: full effect inside, fading out over the last `feather` % of its radius.
    Radial { c: [f32; 2], rx: f32, ry: f32, angle: f32, feather: f32 },
    /// Painted: soft round dabs [x, y, radius, +1 paint / -1 erase].
    Brush { dabs: Vec<[f32; 4]> },
    /// Brightness range (0–1 of the edited photo), with soft edges.
    Luminance { lo: f32, hi: f32, soft: f32 },
    /// Colours close to `rgb` (display values, picked from the photo); `range` 0–100.
    Color { rgb: [f32; 3], range: f32 },
    /// The whole photo (to subtract other shapes from).
    All,
}

impl Shape {
    pub fn name(&self) -> &'static str {
        match self {
            Shape::Linear { .. } => "Linear gradient",
            Shape::Radial { .. } => "Radial gradient",
            Shape::Brush { .. } => "Brush",
            Shape::Luminance { .. } => "Luminance range",
            Shape::Color { .. } => "Colour range",
            Shape::All => "Whole photo",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Debug, Default)]
pub enum MaskOp {
    #[default]
    Add,
    Subtract,
    Intersect,
}

#[derive(Clone, PartialEq, Serialize, Deserialize, Debug)]
pub struct MaskPart {
    pub shape: Shape,
    pub op: MaskOp,
    #[serde(default)]
    pub invert: bool,
}

/// A local adjustment: shapes combined (add, subtract, intersect), softened and faded, with its own settings.
/// `adj` holds the settings as changes from the defaults (Exposure +1 here means one stop brighter than the
/// rest of the photo); see `Params::with_mask`.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Mask {
    pub name: String,
    pub parts: Vec<MaskPart>,
    /// 0–100.
    pub opacity: f32,
    /// Extra softening of the finished mask, 0–100.
    pub feather: f32,
    pub invert: bool,
    pub hidden: bool,
    #[serde(with = "sparse")]
    pub adj: Params,
}

impl Default for Mask {
    fn default() -> Self {
        Mask { name: String::new(), parts: vec![], opacity: 100.0, feather: 0.0, invert: false, hidden: false, adj: Params::default() }
    }
}

/// A mask's settings are saved as just what differs from the defaults.
mod sparse {
    use super::Params;
    use serde::{Deserialize, Deserializer, Serialize, Serializer};
    pub fn serialize<S: Serializer>(p: &Params, s: S) -> Result<S::Ok, S::Error> {
        let (Ok(serde_json::Value::Object(mut m)), Ok(serde_json::Value::Object(d))) = (serde_json::to_value(p), serde_json::to_value(Params::default())) else {
            return p.serialize(s);
        };
        m.retain(|k, v| d.get(k) != Some(v));
        m.serialize(s)
    }
    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Params, D::Error> {
        Params::deserialize(d)
    }
}

/// Old-style graduated filter: full effect on the `a` side of the line, fading to none at `b`.
#[derive(Clone, PartialEq, Serialize, Deserialize, Default, Debug)]
#[serde(default)]
pub struct GradFilter {
    pub a: [f32; 2],
    pub b: [f32; 2],
    pub exposure: f32,
    pub temp: f32,
    pub tint: f32,
    pub saturation: f32,
}

impl Default for Params {
    fn default() -> Self {
        Self {
            temp: 5500.0, tint: 0.0, exposure: 0.0, contrast: 0.0, highlights: 0.0, shadows: 0.0, whites: 0.0, blacks: 0.0,
            texture: 0.0, clarity: 0.0, dehaze: 0.0, vibrance: 0.0, saturation: 0.0,
            c_hi: 0.0, c_li: 0.0, c_da: 0.0, c_sh: 0.0,
            hsl: [[0.0; 3]; 8], bw: false, bw_mix: [0.0; 8], agx: false,
            grade: [[0.0; 3]; 4], g_blend: 50.0, g_bal: 0.0,
            sh_amt: 40.0, sh_rad: 1.0, sh_det: 25.0, sh_mask: 0.0, nr_lum: 0.0, nr_det: 50.0, nr_col: 25.0,
            o_dist: 0.0, o_vig: 0.0, o_fringe: 0.0,
            t_vert: 0.0, t_hor: 0.0, t_rot: 0.0, t_scale: 100.0, flip_h: false, crop: [0.0; 4],
            vig: 0.0, vig_mid: 50.0, vig_round: 0.0, vig_fea: 50.0, vig_hi: 0.0,
            gr_amt: 0.0, gr_size: 25.0, gr_rough: 50.0, gr_hi: 25.0, hal_amt: 0.0, hal_size: 40.0, hal_thr: 50.0,
            gr_type: crate::film::GrainType::Classic, gr_color: 60.0, hal_film: false, hal_remjet: true,
            fs_stock: String::new(), fs_print: String::new(), fs_dir: 50.0, fs_scatter: true,
            format: crate::spectral::Format::Full, bw_sens: crate::spectral::BwSens::Luminance,
            curves: Default::default(), curve_lum: false, lut: String::new(), lut_amt: 100.0, rating: 0, flag: 0,
            cal_sh: 0.0, cal: [[0.0; 2]; 3],
            neg: NegParams::default(),
            border: Border::default(),
            spots: vec![],
            grads: vec![],
            brushes: vec![],
            masks: vec![],
            rot90: 0, label: 0, ai_nr: 0.0, ir_clean: 0.0, keywords: vec![], title: String::new(), caption: String::new(), gps: None, snapshots: vec![],
            lens: String::new(), lens_focal: 0.0, lens_f: 0.0, lens_crop: 1.0, lens_dist: 100.0, lens_vig: 100.0,
            profile: None, dcp: String::new(), dcp_tone: false,
            cam_curve: vec![],
            process: 2,
            strip_frame: false,
        }
    }
}

/// The groups Paste and Sync can copy: (name, settings in the group, on unless chosen). The last four are off by
/// default because they belong to one frame: its geometry, retouching and film conversion, and the camera profile
/// (made for one camera model).
pub const PASTE_GROUPS: [(&str, &[&str], bool); 20] = [
    ("White balance", &["temp", "tint"], true),
    ("Tone", &["exposure", "contrast", "highlights", "shadows", "whites", "blacks", "agx"], true),
    ("Presence", &["texture", "clarity", "dehaze", "vibrance", "saturation"], true),
    ("Tone curve", &["c_hi", "c_li", "c_da", "c_sh", "curves", "curve_lum"], true),
    ("Colour mixer and B&W", &["hsl", "bw", "bw_mix", "bw_sens"], true),
    ("Colour grading", &["grade", "g_blend", "g_bal"], true),
    ("Sharpening", &["sh_amt", "sh_rad", "sh_det", "sh_mask"], true),
    ("Noise reduction", &["nr_lum", "nr_det", "nr_col", "ai_nr"], true),
    ("Manual lens corrections", &["o_dist", "o_vig", "o_fringe"], true),
    ("Effects", &["vig", "vig_mid", "vig_round", "vig_fea", "vig_hi", "gr_amt", "gr_size", "gr_rough", "gr_hi", "gr_type", "gr_color", "hal_amt", "hal_size", "hal_thr", "hal_film", "hal_remjet", "format"], true),
    ("Film stock", &["fs_stock", "fs_print", "fs_dir", "fs_scatter"], true),
    ("Colour look (LUT)", &["lut", "lut_amt"], true),
    ("Calibration", &["cal_sh", "cal"], true),
    ("Border", &["border"], true),
    ("Masks", &["masks", "grads", "brushes"], true),
    ("Transform", &["t_vert", "t_hor", "t_rot", "t_scale", "flip_h"], false),
    ("Crop", &["crop"], false),
    ("Heal spots and red eye", &["spots"], false),
    ("Negative conversion", &["neg", "ir_clean"], false),
    ("Camera profile (DCP)", &["dcp", "dcp_tone"], false),
];

/// Which paste groups are on by default.
pub fn paste_defaults() -> Vec<bool> {
    PASTE_GROUPS.iter().map(|g| g.2).collect()
}

impl Params {
    /// Copy the look but keep this photo's geometry and negative conversion (what paste, sync and presets should do).
    /// "Apply to roll" is the one place that copies the conversion.
    pub fn with_look_of(&self, other: &Params) -> Params {
        let mut p = other.clone();
        (p.t_vert, p.t_hor, p.t_rot, p.t_scale, p.flip_h, p.crop) = (self.t_vert, self.t_hor, self.t_rot, self.t_scale, self.flip_h, self.crop);
        p.neg = self.neg.clone();
        p.ir_clean = self.ir_clean; // belongs to the scan, like the conversion
        p.spots = self.spots.clone();
        (p.rating, p.flag, p.label, p.rot90) = (self.rating, self.flag, self.label, self.rot90);
        p.snapshots = self.snapshots.clone();
        // The lens profile belongs to the photo, like its geometry.
        (p.lens, p.lens_focal, p.lens_f, p.lens_crop, p.lens_dist, p.lens_vig) =
            (self.lens.clone(), self.lens_focal, self.lens_f, self.lens_crop, self.lens_dist, self.lens_vig);
        // So does the camera or scanner profile: the negative conversion was measured with it.
        p.profile = self.profile.clone();
        (p.dcp, p.dcp_tone) = (self.dcp.clone(), self.dcp_tone);
        (p.cam_curve, p.process) = (self.cam_curve.clone(), self.process);
        p.keywords = self.keywords.clone();
        (p.title, p.caption) = (self.title.clone(), self.caption.clone());
        p.gps = self.gps;
        p.strip_frame = self.strip_frame;
        p
    }

    /// A built-in preset applied as Lightroom applies one: only the settings it changes from the defaults, so a
    /// contrast-and-grain look keeps the photo's exposure, white balance, sharpening and noise reduction (picking one
    /// used to put them all back to the defaults). A preset that changes nothing ("Ferro Natural") is a full reset
    /// of the look.
    pub fn with_preset(&self, preset: &Params) -> Params {
        let (Ok(serde_json::Value::Object(mut me)), Ok(serde_json::Value::Object(them)), Ok(serde_json::Value::Object(d))) =
            (serde_json::to_value(self), serde_json::to_value(preset), serde_json::to_value(Params::default())) else { return self.with_look_of(preset) };
        let mut any = false;
        for k in PASTE_GROUPS.iter().flat_map(|g| g.1.iter()) {
            if them.get(*k) != d.get(*k) {
                any = true;
                match them.get(*k) {
                    Some(v) => { me.insert(k.to_string(), v.clone()); }
                    None => { me.remove(*k); }
                }
            }
        }
        if !any {
            return self.with_look_of(preset);
        }
        serde_json::from_value(serde_json::Value::Object(me)).unwrap_or_else(|_| self.with_look_of(preset))
    }

    /// These settings with the chosen groups of `other`'s (see PASTE_GROUPS; `on[i]` for group i). Everything
    /// else, including the rating, keywords and lens profile, stays as it is. Used by Paste and Sync.
    pub fn with_parts_of(&self, other: &Params, on: &[bool]) -> Params {
        let (Ok(serde_json::Value::Object(mut me)), Ok(serde_json::Value::Object(them))) = (serde_json::to_value(self), serde_json::to_value(other)) else { return self.clone() };
        for (g, _) in PASTE_GROUPS.iter().enumerate().filter(|(i, _)| on.get(*i).copied().unwrap_or(false)) {
            for k in PASTE_GROUPS[g].1 {
                match them.get(*k) {
                    Some(v) => { me.insert(k.to_string(), v.clone()); }
                    None => { me.remove(*k); }
                }
            }
        }
        serde_json::from_value(serde_json::Value::Object(me)).unwrap_or_else(|_| self.clone())
    }

    /// Part-way from `from` to `to` (0 = from, 1 = to, up to 2 to exaggerate): every number is mixed, including
    /// the settings inside masks; switches, names and lists of different lengths change at the half-way point.
    /// Used by the preset Amount slider.
    pub fn blend(from: &Params, to: &Params, t: f32) -> Params {
        use serde_json::Value;
        fn mix(a: &Value, b: &Value, t: f64) -> Value {
            match (a, b) {
                (Value::Number(x), Value::Number(y)) => {
                    let (x0, y0) = (x.as_f64().unwrap_or(0.0), y.as_f64().unwrap_or(0.0));
                    let v = x0 + (y0 - x0) * t;
                    if x.is_f64() || y.is_f64() {
                        serde_json::json!(v)
                    } else if x.is_u64() && y.is_u64() {
                        serde_json::json!(v.round().max(0.0) as u64)
                    } else {
                        serde_json::json!(v.round() as i64)
                    }
                }
                (Value::Array(x), Value::Array(y)) if x.len() == y.len() => Value::Array(x.iter().zip(y).map(|(u, v)| mix(u, v, t)).collect()),
                (Value::Object(x), Value::Object(y)) => Value::Object(y.iter().map(|(k, v)| (k.clone(), x.get(k).map_or(v.clone(), |u| mix(u, v, t)))).collect()),
                _ => if t >= 0.5 { b.clone() } else { a.clone() },
            }
        }
        let (Ok(a), Ok(b)) = (serde_json::to_value(from), serde_json::to_value(to)) else { return to.clone() };
        let mut p: Params = serde_json::from_value(mix(&a, &b, t as f64)).unwrap_or_else(|_| to.clone());
        // Ratings and the like are never part of a look.
        (p.rating, p.flag, p.label, p.gps) = (from.rating, from.flag, from.label, from.gps);
        (p.keywords, p.title, p.caption) = (from.keywords.clone(), from.title.clone(), from.caption.clone());
        (p.cam_curve, p.process) = (from.cam_curve.clone(), from.process);
        p
    }

    /// Turn old graduated filters and brush masks into masks (same look, now with every setting available).
    pub fn migrate(&mut self) {
        let old = |exposure: f32, temp: f32, tint: f32, saturation: f32| Params { exposure, temp: 5500.0 + temp * 30.0, tint, saturation, ..Default::default() };
        for (i, g) in std::mem::take(&mut self.grads).into_iter().enumerate() {
            self.masks.push(Mask { name: format!("Gradient {}", i + 1), parts: vec![MaskPart { shape: Shape::Linear { a: g.a, b: g.b }, op: MaskOp::Add, invert: false }], adj: old(g.exposure, g.temp, g.tint, g.saturation), ..Default::default() });
        }
        for (i, b) in std::mem::take(&mut self.brushes).into_iter().enumerate() {
            self.masks.push(Mask { name: format!("Brush {}", i + 1), parts: vec![MaskPart { shape: Shape::Brush { dabs: b.dabs }, op: MaskOp::Add, invert: false }], adj: old(b.exposure, b.temp, b.tint, b.saturation), ..Default::default() });
        }
    }

    /// Keep every setting in the range its slider allows, and replace NaN or infinite values with the default.
    /// Settings come from files anyone can write (sidecars, Lightroom presets, XMPs beside a RAW): one with
    /// `SharpenRadius="1e9"` asked for a 24 GB blur and aborted the app. Called wherever settings are read.
    pub fn sanitize(&mut self) {
        self.sanitize_ex(false);
    }

    /// `offsets`: a mask's settings, which are added to the photo's, so they may also go below the slider's minimum.
    fn sanitize_ex(&mut self, offsets: bool) {
        let d = Params::default();
        let fix = |v: &mut f32, lo: f32, hi: f32, def: f32| {
            let lo = if offsets { lo.min(-hi.abs().max(lo.abs())) } else { lo };
            *v = if v.is_finite() { v.clamp(lo, hi) } else { def };
        };
        macro_rules! clamp {
            ($lo:expr, $hi:expr; $($f:ident),*) => { $( fix(&mut self.$f, $lo, $hi, d.$f); )* };
        }
        clamp!(-100.0, 100.0; contrast, highlights, shadows, whites, blacks, texture, clarity, dehaze, vibrance, saturation, c_hi, c_li, c_da, c_sh, g_bal,
            cal_sh, o_dist, o_vig, t_vert, t_hor, vig, vig_round);
        clamp!(0.0, 100.0; g_blend, sh_det, sh_mask, nr_lum, nr_det, nr_col, vig_mid, vig_fea, vig_hi, gr_amt, gr_size, gr_rough, gr_hi, hal_amt, hal_size,
            hal_thr, gr_color, fs_dir, lut_amt, ai_nr, ir_clean);
        clamp!(0.0, 200.0; lens_dist, lens_vig);
        clamp!(0.0, 150.0; sh_amt);
        clamp!(0.5, 3.0; sh_rad);
        clamp!(0.0, 20.0; o_fringe);
        clamp!(-5.0, 5.0; exposure);
        clamp!(-45.0, 45.0; t_rot);
        clamp!(50.0, 150.0; t_scale);
        clamp!(-150.0, 150.0; tint);
        clamp!(1000.0, 50000.0; temp);
        clamp!(0.0, 2000.0; lens_focal);
        clamp!(0.0, 100.0; lens_f, lens_crop);
        for b in self.hsl.iter_mut().chain(self.grade.iter_mut()) {
            for v in b.iter_mut() {
                fix(v, -360.0, 360.0, 0.0);
            }
        }
        for v in self.bw_mix.iter_mut().chain(self.cal.iter_mut().flatten()) {
            fix(v, -100.0, 100.0, 0.0);
        }
        for c in self.crop.iter_mut() {
            *c = if c.is_finite() { c.clamp(0.0, 0.95) } else { 0.0 };
        }
        for pt in self.curves.iter_mut().flatten().flatten().chain(self.cam_curve.iter_mut().flatten()) {
            *pt = if pt.is_finite() { pt.clamp(0.0, 64.0) } else { 0.0 };
        }
        self.rot90 %= 4;
        self.rating = self.rating.min(5);
        self.flag = self.flag.clamp(-1, 1);
        self.label = self.label.min(5);
        let b = &mut self.border;
        b.width = if b.width.is_finite() { b.width.clamp(0.0, 20.0) } else { 0.0 };
        // 0 = follow the photo; otherwise no narrower than 1:4 or wider than 4:1.
        b.aspect = if b.aspect.is_finite() && b.aspect > 0.0 { b.aspect.clamp(0.25, 4.0) } else { 0.0 };
        let n = &mut self.neg;
        let dn = crate::negative::NegParams::default();
        for (v, def) in [(&mut n.density, dn.density), (&mut n.contrast, dn.contrast), (&mut n.cy, dn.cy), (&mut n.mg, dn.mg), (&mut n.yb, dn.yb), (&mut n.toe, dn.toe), (&mut n.shoulder, dn.shoulder)] {
            *v = if v.is_finite() { v.clamp(-200.0, 200.0) } else { def };
        }
        n.grade = if n.grade.is_finite() { n.grade.clamp(0.0, 5.0) } else { dn.grade };
        n.print_exp = if n.print_exp.is_finite() { n.print_exp.clamp(-10.0, 10.0) } else { 0.0 };
        let fine = |c: &[f32; 3]| c.iter().all(|v| v.is_finite() && *v > 0.0);
        if n.base.as_ref().is_some_and(|b| !fine(b)) {
            n.base = None;
        }
        if n.levels.as_ref().is_some_and(|l| !l.iter().flatten().all(|v| v.is_finite())) {
            n.levels = None;
        }
        n.greys.retain(fine);
        n.kept_off &= !n.enabled;
        n.push = if n.push.is_finite() { n.push.clamp(-100.0, 100.0) } else { 0.0 };
        // Marks: positions are frame fractions, sizes fractions of the long side.
        let pos = |v: &mut f32| *v = if v.is_finite() { v.clamp(-4.0, 5.0) } else { 0.5 };
        let size = |v: &mut f32| *v = if v.is_finite() { v.clamp(0.0, 2.0) } else { 0.05 };
        for s in &mut self.spots {
            (pos(&mut s.x), pos(&mut s.y), pos(&mut s.sx), pos(&mut s.sy), size(&mut s.r));
            s.path.iter_mut().flatten().for_each(pos);
            if !s.angle.is_finite() {
                s.angle = 0.0;
            }
        }
        for m in &mut self.masks {
            fix(&mut m.opacity, 0.0, 100.0, 100.0);
            fix(&mut m.feather, 0.0, 100.0, 0.0);
            for part in &mut m.parts {
                match &mut part.shape {
                    Shape::Linear { a, b } => a.iter_mut().chain(b.iter_mut()).for_each(pos),
                    Shape::Radial { c, rx, ry, angle, feather } => {
                        c.iter_mut().for_each(pos);
                        (size(rx), size(ry));
                        *angle = if angle.is_finite() { *angle % 360.0 } else { 0.0 };
                        *feather = if feather.is_finite() { feather.clamp(0.0, 100.0) } else { 50.0 };
                    }
                    Shape::Brush { dabs } => {
                        for d in dabs {
                            (pos(&mut d[0]), pos(&mut d[1]), size(&mut d[2]));
                            // ±2 is Auto mask: read back as ±1, its strokes ran over the edges they stopped at.
                            d[3] = if d[3].abs() > 1.5 { 2f32 } else { 1.0 }.copysign(d[3]);
                        }
                    }
                    Shape::Luminance { lo, hi, soft } => {
                        for v in [lo, hi, soft] {
                            *v = if v.is_finite() { v.clamp(0.0, 1.0) } else { 0.5 };
                        }
                    }
                    Shape::Color { rgb, range } => {
                        rgb.iter_mut().for_each(|v| *v = if v.is_finite() { v.clamp(0.0, 1.0) } else { 0.5 });
                        *range = if range.is_finite() { range.clamp(0.0, 100.0) } else { 30.0 };
                    }
                    Shape::All => {}
                }
            }
            m.adj.masks.clear();
            m.adj.sanitize_ex(true);
        }
        for s in &mut self.snapshots {
            s.params.sanitize();
        }
    }

    /// These settings with a mask's changes added: what the photo looks like where the mask is fully on.
    pub fn with_mask(&self, a: &Params) -> Params {
        let d = Params::default();
        let mut q = Params { masks: vec![], ..self.clone() };
        macro_rules! add {
            ($($f:ident),*) => { $( q.$f += a.$f - d.$f; )* };
        }
        add!(temp, tint, exposure, contrast, highlights, shadows, whites, blacks, texture, clarity, dehaze, vibrance, saturation, c_hi, c_li, c_da, c_sh, sh_amt, nr_lum, nr_col, o_fringe);
        (q.sh_amt, q.nr_lum, q.nr_col, q.o_fringe) = (q.sh_amt.max(0.0), q.nr_lum.max(0.0), q.nr_col.max(0.0), q.o_fringe.max(0.0));
        for (qb, ab) in q.hsl.iter_mut().zip(&a.hsl) {
            for k in 0..3 {
                qb[k] += ab[k];
            }
        }
        // A mask's curve applies after the photo's own.
        for c in 0..4 {
            if a.curves[c].len() >= 2 {
                let (g, m) = (curve_table(&q.curves[c]), curve_table(&a.curves[c]));
                q.curves[c] = (0..=32).map(|i| { let x = i as f32 / 32.0; [x, table(&m, table(&g, x))] }).collect();
            }
        }
        q
    }

    /// The settings that move pixels around (what spots, filters and brush strokes are positioned against).
    pub fn geometry_key(&self) -> (f32, f32, f32, f32, bool, f32, &str, f32, f32, f32) {
        (self.t_vert, self.t_hor, self.t_rot, self.t_scale, self.flip_h, self.o_dist, self.lens.as_str(), self.lens_focal, self.lens_crop, self.lens_dist)
    }

    /// True when the photo has edits, ignoring its rating, flag, label and snapshots.
    pub fn is_edited(&self) -> bool {
        let bare = Params { rating: 0, flag: 0, label: 0, snapshots: vec![], cam_curve: vec![], process: 2, keywords: vec![], title: String::new(), caption: String::new(), gps: None, strip_frame: false, neg: NegParams { kept_off: false, ..self.neg.clone() }, ..self.clone() };
        bare != Params::default() && bare != Params::rendered_default()
    }

    /// Where a photo starts. A RAW gets capture sharpening and colour noise reduction, as in Lightroom; a file that
    /// is already a finished picture (JPEG, TIFF, PNG, a lab scan) gets neither, as Lightroom does too: an untouched
    /// JPEG used to come out crunchier, with its noise sharpened and its fine colour smoothed away.
    pub fn for_file(path: &std::path::Path) -> Params {
        if crate::load::is_raw_photo(path) { Params::default() } else { Params::rendered_default() }
    }

    /// `for_file` for a file that isn't a RAW.
    pub fn rendered_default() -> Params {
        Params { sh_amt: 0.0, nr_col: 0.0, ..Params::default() }
    }

    /// Mirror the photo left to right as you see it, with its crop, straightening, spots, filters and brush strokes.
    /// Toggling the flip alone left the crop where it was, over another part of the picture, and tilted a
    /// straightened horizon the other way twice over.
    pub fn mirror(&mut self) {
        self.flip_h = !self.flip_h;
        self.crop.swap(0, 2);
        // (`0.0 - v`, so that none stays 0 and not -0.)
        (self.t_rot, self.t_hor) = (0.0 - self.t_rot, 0.0 - self.t_hor);
        let f = |x: &mut f32| *x = 1.0 - *x;
        for s in &mut self.spots {
            f(&mut s.x);
            f(&mut s.sx);
            s.path.iter_mut().for_each(|q| f(&mut q[0]));
            s.angle = 0.0 - s.angle;
        }
        for g in &mut self.grads {
            f(&mut g.a[0]);
            f(&mut g.b[0]);
        }
        self.brushes.iter_mut().flat_map(|b| b.dabs.iter_mut()).for_each(|d| f(&mut d[0]));
        for part in self.masks.iter_mut().flat_map(|m| m.parts.iter_mut()) {
            match &mut part.shape {
                Shape::Linear { a, b } => {
                    f(&mut a[0]);
                    f(&mut b[0]);
                }
                Shape::Radial { c, angle, .. } => {
                    f(&mut c[0]);
                    *angle = 0.0 - *angle;
                }
                Shape::Brush { dabs } => dabs.iter_mut().for_each(|d| f(&mut d[0])),
                _ => {}
            }
        }
    }

    /// Turn a quarter clockwise (or back), carrying the crop, spots, filters and brush strokes along.
    pub fn rotate(&mut self, cw: bool) {
        // The flip is applied after the quarter turns, so on a flipped photo turning the source one way turns
        // what you see the other way. `cw` is what you see; the marks below are in that (frame) space.
        let src_cw = cw != self.flip_h;
        self.rot90 = (self.rot90 % 4 + if src_cw { 1 } else { 3 }) % 4;
        let f = |x: f32, y: f32| if cw { (1.0 - y, x) } else { (y, 1.0 - x) };
        let [l, t, r, b] = self.crop;
        self.crop = if cw { [b, l, t, r] } else { [t, r, b, l] };
        // What was corrected from top to bottom is now corrected from side to side.
        (self.t_vert, self.t_hor) = if cw { (self.t_hor, 0.0 - self.t_vert) } else { (0.0 - self.t_hor, self.t_vert) };
        for s in &mut self.spots {
            (s.x, s.y) = f(s.x, s.y);
            (s.sx, s.sy) = f(s.sx, s.sy);
            for q in &mut s.path {
                (q[0], q[1]) = f(q[0], q[1]);
            }
        }
        for g in &mut self.grads {
            (g.a[0], g.a[1]) = f(g.a[0], g.a[1]);
            (g.b[0], g.b[1]) = f(g.b[0], g.b[1]);
        }
        for d in self.brushes.iter_mut().flat_map(|b| b.dabs.iter_mut()) {
            (d[0], d[1]) = f(d[0], d[1]);
        }
        for part in self.masks.iter_mut().flat_map(|m| m.parts.iter_mut()) {
            match &mut part.shape {
                Shape::Linear { a, b } => {
                    (a[0], a[1]) = f(a[0], a[1]);
                    (b[0], b[1]) = f(b[0], b[1]);
                }
                Shape::Radial { c, angle, .. } => {
                    (c[0], c[1]) = f(c[0], c[1]);
                    *angle += if cw { 90.0 } else { -90.0 };
                }
                Shape::Brush { dabs } => dabs.iter_mut().for_each(|d| (d[0], d[1]) = f(d[0], d[1])),
                _ => {}
            }
        }
    }
}

/// Plain frame for posting: black or white, width as % of the long side, optionally padded out to a fixed canvas aspect.
#[derive(Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct Border {
    pub width: f32,
    pub white: bool,
    /// Canvas width/height, e.g. 1.0 for square, 0.8 for 4:5. 0 = follow the photo.
    pub aspect: f32,
    /// Text set in a wider bottom band, like a print caption.
    pub caption: String,
}

/// Canvas size and where the photo sits on it: (canvas w, canvas h, photo x, photo y, caption px size).
pub fn border_layout(w: u32, h: u32, b: &Border) -> (u32, u32, u32, u32, f32) {
    let long = w.max(h) as f32;
    let pad = (b.width / 100.0 * long).round() as u32;
    let text_px = if b.caption.trim().is_empty() { 0.0 } else { (long * 0.022).max(10.0) };
    let band = (text_px * 2.6).round() as u32; // caption band added under the photo
    let (mut cw, mut ch) = (w + 2 * pad, h + 2 * pad + band);
    if b.aspect > 0.0 {
        if (cw as f32 / ch as f32) < b.aspect {
            cw = (ch as f32 * b.aspect).round() as u32;
        } else {
            ch = (cw as f32 / b.aspect).round() as u32;
        }
    }
    (cw, ch, (cw - w) / 2, (ch - h - band) / 2, text_px)
}

pub fn add_border(img: Rgb32FImage, b: &Border) -> Rgb32FImage {
    if b.width <= 0.0 && b.aspect <= 0.0 && b.caption.trim().is_empty() {
        return img;
    }
    let (w, h) = img.dimensions();
    let (cw, ch, ox, oy, text_px) = border_layout(w, h, b);
    let fill = if b.white { 1.0 } else { 0.0 };
    let mut out = Rgb32FImage::from_pixel(cw, ch, image::Rgb([fill; 3]));
    image::imageops::replace(&mut out, &img, ox as i64, oy as i64);
    if text_px > 0.0 {
        // Centred in the space between the photo and the bottom edge.
        let cy = (oy + h) as f32 + (ch - oy - h) as f32 / 2.0;
        let ink = if b.white { 0.12 } else { 0.88 };
        draw_text(&mut out, b.caption.trim(), cw as f32 / 2.0, cy, text_px, ink);
    }
    out
}

/// Anti-aliased single-line text, centred on (cx, cy), in the bundled IBM Plex Sans.
pub fn draw_text(img: &mut Rgb32FImage, text: &str, cx: f32, cy: f32, px: f32, ink: f32) {
    use ab_glyph::{Font, FontRef, PxScale, ScaleFont, point};
    let Ok(font) = FontRef::try_from_slice(include_bytes!("../assets/fonts/IBMPlexSans-400.ttf")) else { return };
    let sf = font.as_scaled(PxScale::from(px));
    let mut x = 0.0;
    let mut prev = None;
    let mut glyphs = vec![];
    for c in text.chars() {
        let id = font.glyph_id(c);
        if let Some(p) = prev {
            x += sf.kern(p, id);
        }
        glyphs.push(id.with_scale_and_position(px, point(x, sf.ascent())));
        x += sf.h_advance(id);
        prev = Some(id);
    }
    let (x0, y0) = (cx - x / 2.0, cy - (sf.ascent() - sf.descent()) / 2.0);
    let (w, h) = img.dimensions();
    for g in glyphs {
        if let Some(o) = font.outline_glyph(g) {
            let bb = o.px_bounds();
            o.draw(|gx, gy, cov| {
                let (px_, py_) = ((x0 + bb.min.x) as i64 + gx as i64, (y0 + bb.min.y) as i64 + gy as i64);
                if px_ >= 0 && py_ >= 0 && (px_ as u32) < w && (py_ as u32) < h {
                    let p = img.get_pixel_mut(px_ as u32, py_ as u32);
                    p.0 = p.0.map(|v| v + (ink - v) * cov.min(1.0));
                }
            });
        }
    }
}

// ---------- spot healing ----------

/// Crop edges, clamped so at least 5% of the frame is left on each axis.
pub fn crop_of(p: &Params) -> [f32; 4] {
    let [l, t, r, b] = p.crop.map(|v| v.clamp(0.0, 0.95));
    let (r, b) = (r.min(0.95 - l), b.min(0.95 - t));
    [l, t, r, b]
}

/// Uncropped frame size and where the cropped image starts in it, for an output of `w`×`h`.
pub fn frame_of(p: &Params, w: usize, h: usize) -> (f32, f32, f32, f32) {
    let [cl, ct, cr, cb] = crop_of(p);
    let (fw, fh) = (w as f32 / (1.0 - cl - cr), h as f32 / (1.0 - ct - cb));
    (fw, fh, cl * fw, ct * fh)
}

fn bilinear_clamped(img: &Rgb32FImage, x: f32, y: f32) -> [f32; 3] {
    let (w, h) = img.dimensions();
    bilinear(img, x.clamp(0.0, (w - 1) as f32), y.clamp(0.0, (h - 1) as f32))
}

/// Pick a source for a spot at (x, y) with radius r (output pixels): of 8 nearby candidates,
/// the one whose surroundings look most like the spot's surroundings.
pub fn find_source(img: &Rgb32FImage, x: f32, y: f32, r: f32) -> (f32, f32) {
    let (w, h) = (img.width() as f32, img.height() as f32);
    let ring = |cx: f32, cy: f32| (0..24).map(|i| {
        let (s, c) = (i as f32 / 24.0 * std::f32::consts::TAU).sin_cos();
        bilinear_clamped(img, cx + c * r * 1.3, cy + s * r * 1.3)
    }).collect::<Vec<_>>();
    let target = ring(x, y);
    (0..8).map(|i| {
        let (s, c) = (i as f32 / 8.0 * std::f32::consts::TAU).sin_cos();
        (x + c * r * 2.4, y + s * r * 2.4)
    }).filter(|(cx, cy)| *cx > r && *cy > r && *cx < w - r && *cy < h - r)
        .map(|(cx, cy)| {
            let d: f32 = ring(cx, cy).iter().zip(&target).map(|(a, b)| (0..3).map(|k| (a[k] - b[k]).abs()).sum::<f32>()).sum();
            (d, (cx, cy))
        })
        .min_by(|a, b| a.0.total_cmp(&b.0))
        .map(|(_, p)| p)
        .unwrap_or((x + r * 2.4, y))
}

/// Distance from (x, y) to a stroke through `pts`, and the stroke point nearest to it.
fn stroke_dist(pts: &[[f32; 2]], x: f32, y: f32) -> (f32, usize) {
    let (mut d, mut near) = (f32::MAX, 0);
    for k in 0..pts.len() {
        let a = pts[k];
        let b = pts[(k + 1).min(pts.len() - 1)];
        let (ex, ey) = (b[0] - a[0], b[1] - a[1]);
        let l2 = ex * ex + ey * ey;
        let t = if l2 > 0.0 { (((x - a[0]) * ex + (y - a[1]) * ey) / l2).clamp(0.0, 1.0) } else { 0.0 };
        let dd = ((x - a[0] - ex * t).powi(2) + (y - a[1] - ey * t).powi(2)).sqrt();
        if dd < d {
            (d, near) = (dd, if t > 0.5 { (k + 1).min(pts.len() - 1) } else { k });
        }
    }
    (d, near)
}

/// Replace each spot or stroke with texture from its source (turned by its angle), feathered in. Healing also
/// matches the source to the colour around each part of the stroke; cloning copies it unchanged.
/// `frame` is the uncropped photo's size and `off` where this image starts in it.
fn heal(img: &mut Rgb32FImage, p: &Params, frame: (u32, u32), off: (u32, u32)) {
    if p.spots.is_empty() {
        return;
    }
    let (w, h) = img.dimensions();
    let (fw, fh, ox, oy) = (frame.0 as f32, frame.1 as f32, off.0 as f32, off.1 as f32);
    let src = img.clone();
    let to_px = |s: &Spot| -> (Vec<[f32; 2]>, f32) { (s.points().map(|q| [q[0] * fw - ox, q[1] * fh - oy]).collect(), (s.r * fw.max(fh)).max(1.5)) };
    let avoid: Vec<(Vec<[f32; 2]>, f32)> = p.spots.iter().filter(|s| s.avoid).map(to_px).collect();
    for s in &p.spots {
        if s.avoid {
            continue;
        }
        let (pts, r) = to_px(s);
        if s.red_eye {
            red_eye(img, pts[0], r);
            continue;
        }
        if s.fill {
            // Seeded by where the spot is, so the same fill comes back on every render.
            let seed = (s.x * 9_973.0 + s.y * 7_919.0).to_bits() ^ s.variant.wrapping_mul(0x9E37_79B9);
            crate::fill::fill_avoiding(img, &pts, r, seed, &avoid);
            continue;
        }
        // Whole pixels away: a patch from between pixels is mixed from several, and shows as a soft spot in the grain.
        let (tx, ty) = (pts[0][0], pts[0][1]);
        let (sx, sy) = (tx + ((s.sx - s.x) * fw).round(), ty + ((s.sy - s.y) * fh).round());
        let (sin, cos) = s.angle.to_radians().sin_cos();
        let source = |x: f32, y: f32| {
            let (dx, dy) = (x - tx, y - ty);
            (sx + dx * cos - dy * sin, sy + dx * sin + dy * cos)
        };
        // Colour correction per stroke point: surroundings of the target minus those of its source, from ring
        // samples outside the stroke (along a scratch, the ring would otherwise see the scratch itself).
        let fix: Vec<[f32; 3]> = pts.iter().map(|q| {
            if s.clone {
                return [0.0; 3];
            }
            let (mut acc, mut n) = ([0.0f32; 3], 0.0);
            for i in 0..32 {
                let (sn, cs) = (i as f32 / 32.0 * std::f32::consts::TAU).sin_cos();
                let (x, y) = (q[0] + cs * r * 1.15, q[1] + sn * r * 1.15);
                if stroke_dist(&pts, x, y).0 < r {
                    continue;
                }
                let (qx, qy) = source(x, y);
                let (t, o) = (bilinear_clamped(&src, x, y), bilinear_clamped(&src, qx, qy));
                (0..3).for_each(|k| acc[k] += t[k] - o[k]);
                n += 1.0;
            }
            if n > 0.0 { acc.map(|v| v / n) } else { [0.0; 3] }
        }).collect();
        let (mut lo, mut hi) = ([f32::MAX; 2], [f32::MIN; 2]);
        for q in &pts {
            lo = [lo[0].min(q[0]), lo[1].min(q[1])];
            hi = [hi[0].max(q[0]), hi[1].max(q[1])];
        }
        let (x0, x1) = ((lo[0] - r).floor().max(0.0) as u32, ((hi[0] + r).ceil().max(0.0) as u32).min(w));
        let (y0, y1) = ((lo[1] - r).floor().max(0.0) as u32, ((hi[1] + r).ceil().max(0.0) as u32).min(h));
        if x0 >= x1 || y0 >= y1 {
            continue;
        }
        let stride = w as usize * 3;
        let buf: &mut [f32] = img;
        buf[y0 as usize * stride..y1 as usize * stride].par_chunks_mut(stride).enumerate().for_each(|(j, row)| {
            let yf = (y0 as usize + j) as f32;
            for (x, px) in px3_mut(row).iter_mut().enumerate().take(x1 as usize).skip(x0 as usize) {
                let xf = x as f32;
                let (d, near) = stroke_dist(&pts, xf, yf);
                let a = 1.0 - smooth(0.55 * r, r, d);
                if a <= 0.0 {
                    continue;
                }
                let (qx, qy) = source(xf, yf);
                let (qx, qy) = (qx.clamp(0.0, (w - 1) as f32), qy.clamp(0.0, (h - 1) as f32));
                let v = if s.angle == 0.0 {
                    src.get_pixel(qx.round() as u32, qy.round() as u32).0
                } else {
                    cubic(&src, qx, qy)
                };
                *px = [0, 1, 2].map(|k| px[k] + ((v[k] + fix[near][k]).max(0.0) - px[k]) * a);
            }
        });
    }
}

/// How far a spot or stroke reaches from where it starts, and its radius, for a frame of `fw`×`fh` pixels.
fn spot_reach(s: &Spot, fw: f32, fh: f32) -> (f32, f32) {
    let path = s.path.iter().map(|q| ((q[0] - s.x) * fw).hypot((q[1] - s.y) * fh)).fold(0.0, f32::max);
    (path, (s.r * fw.max(fh)).max(1.5))
}

/// Whether healing the part of a `w`×`h` photo that the crop leaves (`shown`) needs some that it hides: a spot's
/// source, or what surrounds a spot at the crop's edge.
fn heals_from_past_crop(p: &Params, (w, h): (u32, u32), shown: Window) -> bool {
    let (fw, fh) = (w as f32, h as f32);
    let [x0, y0, x1, y1] = [shown[0], shown[1], shown[0] + shown[2], shown[1] + shown[3]].map(|v| v as f32);
    let hidden = |x: f32, y: f32, d: f32| (x - d).max(0.0) < x0 || (y - d).max(0.0) < y0 || (x + d).min(fw) > x1 || (y + d).min(fh) > y1;
    p.spots.iter().filter(|s| !s.avoid && !s.red_eye).any(|s| {
        let (path, r) = spot_reach(s, fw, fh);
        let (x, y, d) = (s.x * fw, s.y * fh, path + r);
        let seen = x + d > x0 && y + d > y0 && x - d < x1 && y - d < y1;
        seen && if s.fill { hidden(x, y, path + r * 4.0 + 8.0) } else { hidden(x, y, path + r * 1.2) || hidden(s.sx * fw, s.sy * fh, path + r * 1.2) }
    })
}

/// The (geometry-corrected) source for `win`, healed. Heal, clone and fill read around each spot (its source, the
/// texture a fill searches), so a window is healed with a margin that holds all of that, then cut back:
/// otherwise a source just off screen at 1:1 zoom would read the window's edge. The margin goes past the crop, so
/// that cropping a photo doesn't change what its healed spots look like.
fn heal_window(src: &Rgb32FImage, p: &Params, win: Option<Window>, (full_w, full_h): (u32, u32)) -> Rgb32FImage {
    if p.spots.is_empty() {
        return geometry_window(src, p, win);
    }
    // In pixels of the whole frame, where the crop starts at (cx, cy) (see `reshape`).
    let (w, h) = oriented(src.width(), src.height(), p);
    let [cl, ct, ..] = crop_of(p);
    let (cx, cy) = ((w as f32 * cl) as u32, (h as f32 * ct) as u32);
    if win.is_none() && !heals_from_past_crop(p, (w, h), [cx, cy, full_w, full_h]) {
        let mut base = geometry_window(src, p, None);
        heal(&mut base, p, (w, h), (cx, cy));
        return base;
    }
    let [x0, y0, ww, wh] = win.unwrap_or([0, 0, full_w, full_h]);
    let (x0, y0) = (cx + x0, cy + y0);
    let (fw, fh) = (w as f32, h as f32);
    let m = p.spots.iter().filter(|s| !s.avoid).map(|s| {
        let (path, r) = spot_reach(s, fw, fh);
        path + if s.fill { r * 4.0 + 8.0 } else { ((s.sx - s.x) * fw).hypot((s.sy - s.y) * fh) + r * 1.2 }
    }).fold(0.0, f32::max).ceil() as u32 + 2;
    let (px0, py0) = (x0.saturating_sub(m), y0.saturating_sub(m));
    let (px1, py1) = ((x0 + ww + m).min(w), (y0 + wh + m).min(h));
    let whole = Params { crop: [0.0; 4], ..p.clone() };
    let mut base = geometry_window(src, &whole, Some([px0, py0, px1 - px0, py1 - py0]));
    heal(&mut base, p, (w, h), (px0, py0));
    let (cw, ch) = (ww.min(base.width().saturating_sub(x0 - px0)), wh.min(base.height().saturating_sub(y0 - py0)));
    image::imageops::crop_imm(&base, x0 - px0, y0 - py0, cw.max(1), ch.max(1)).to_image()
}

/// Red eye: inside the circle at `c` (radius `r`, pixels), pixels much redder than they are green or blue (a
/// flash reflected off the retina) lose the extra red and are darkened, fading out towards the edge.
fn red_eye(img: &mut Rgb32FImage, c: [f32; 2], r: f32) {
    let (w, h) = (img.width() as i64, img.height() as i64);
    let (x0, x1) = (((c[0] - r).floor() as i64).max(0), ((c[0] + r).ceil() as i64).min(w - 1));
    let (y0, y1) = (((c[1] - r).floor() as i64).max(0), ((c[1] + r).ceil() as i64).min(h - 1));
    for y in y0..=y1 {
        for x in x0..=x1 {
            let d = ((x as f32 - c[0]).powi(2) + (y as f32 - c[1]).powi(2)).sqrt();
            let edge = 1.0 - smooth(0.7 * r, r, d);
            if edge <= 0.0 {
                continue;
            }
            let px = img.get_pixel_mut(x as u32, y as u32);
            let [rr, g, b] = px.0;
            let gb = g.max(b);
            // How red: 0 when red is at most 1.6× the other two (skin is about 1.3×), 1 at 2.4× and beyond.
            let red = if rr > 1e-4 { smooth(1.6, 2.4, rr / gb.max(1e-5)) } else { 0.0 } * edge;
            if red <= 0.0 {
                continue;
            }
            let fixed = [(g + b) / 2.0, g, b].map(|v| v * 0.55);
            px.0 = [0, 1, 2].map(|k| px.0[k] + (fixed[k] - px.0[k]) * red);
        }
    }
}

pub const HUE_CENTERS: [f32; 8] = [0.0, 30.0, 60.0, 120.0, 180.0, 240.0, 275.0, 310.0];

/// An RGB buffer as pixels. Fixed-size pixels let the compiler drop bounds checks and vectorise; `chunks(3)`
/// slices made every 3-float copy a call into memmove.
pub fn px3(s: &[f32]) -> &[[f32; 3]] {
    s.as_chunks::<3>().0
}

pub fn px3_mut(s: &mut [f32]) -> &mut [[f32; 3]] {
    s.as_chunks_mut::<3>().0
}

#[inline]
pub fn luma(c: [f32; 3]) -> f32 {
    0.2126 * c[0] + 0.7152 * c[1] + 0.0722 * c[2]
}

#[inline]
pub(crate) fn smooth(a: f32, b: f32, x: f32) -> f32 {
    let t = ((x - a) / (b - a)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// Linear sRGB of a blackbody at `k` kelvin (Y = 1), from the Kim et al. Planckian-locus fit (1667–25000 K).
/// Smooth and accurate, unlike the common piecewise RGB curve fits.
pub fn kelvin_rgb(k: f32) -> [f32; 3] {
    let t = k.clamp(1667.0, 25000.0) as f64;
    let x = if t <= 4000.0 { -0.2661239e9 / t.powi(3) - 0.2343589e6 / t.powi(2) + 0.8776956e3 / t + 0.179910 } else { -3.0258469e9 / t.powi(3) + 2.1070379e6 / t.powi(2) + 0.2226347e3 / t + 0.240390 };
    let y = if t <= 2222.0 { -1.1063814 * x.powi(3) - 1.34811020 * x * x + 2.18555832 * x - 0.20219683 } else if t <= 4000.0 { -0.9549476 * x.powi(3) - 1.37418593 * x * x + 2.09137015 * x - 0.16748867 } else { 3.0817580 * x.powi(3) - 5.87338670 * x * x + 3.75112997 * x - 0.37001483 };
    let (xx, yy, zz) = (x / y, 1.0, (1.0 - x - y) / y);
    [3.2406 * xx - 1.5372 * yy - 0.4986 * zz, -0.9689 * xx + 1.8758 * yy + 0.0415 * zz, 0.0557 * xx - 0.2040 * yy + 1.0570 * zz].map(|v| (v as f32).max(0.005))
}

/// White-balance channel gains for a Temp/Tint setting, normalised to keep luminance (5500 K / 0 = as shot).
pub fn wb_gains(temp: f32, tint: f32) -> [f32; 3] {
    let (r, c) = (kelvin_rgb(5500.0), kelvin_rgb(temp));
    let mut g = [0, 1, 2].map(|i| r[i] / c[i]);
    g[1] *= 1.0 - tint / 400.0;
    let l = luma(g);
    g.map(|v| v / l)
}

/// Ferrotype tint units for one unit of Adobe's (Lightroom's `crs:Tint`): Adobe's tint is 3000 × the distance from
/// the daylight curve in CIE 1960 uv, and a shift of 0.01 there moves green against red and blue in linear sRGB as
/// much as about 69 of Ferrotype's (see `adobe_tint_scale`).
pub const ADOBE_TINT: f32 = 2.3;

/// The Ferrotype Temp that warms or cools the picture as much as Lightroom moving from the camera's as-shot `shot`
/// kelvin to `to` kelvin: the gains `wb_gains` gives match those between the two colours of light.
pub fn temp_from_shot(shot: f32, to: f32) -> f32 {
    let (a, b) = (kelvin_rgb(shot), kelvin_rgb(to));
    let want = [0, 1, 2].map(|i| (a[i] / b[i]).ln());
    let err = |t: f32| {
        let g = wb_gains(t, 0.0).map(f32::ln);
        // Only the colour counts: brightness is put back by `wb_gains` anyway.
        let d = [0, 1, 2].map(|i| (g[i] - g[1]) - (want[i] - want[1]));
        d[0] * d[0] + d[2] * d[2]
    };
    // In mireds, where equal steps look alike, from 1000 K to 50,000 K, then finer around the best.
    let (mut best, mut at) = (f32::MAX, 5500.0);
    for i in 0..=980 {
        let t = 1e6 / (20.0 + i as f32);
        let e = err(t);
        if e < best {
            (best, at) = (e, t);
        }
    }
    let m = 1e6 / at;
    for i in -100..=100 {
        let t = 1e6 / (m + i as f32 * 0.01);
        let e = err(t);
        if e < best {
            (best, at) = (e, t);
        }
    }
    at.clamp(1000.0, 50000.0)
}

/// The colour temperature (kelvin) and Adobe-style tint of light with this CIE XYZ colour: the nearest point on
/// the Planckian locus (Krystek's fit) and how far off it, in CIE 1960 uv. None outside 1000 to 25,000 K.
pub fn temp_tint_of_xyz(xyz: [f32; 3]) -> Option<(f32, f32)> {
    let [x, y, z] = xyz.map(|v| v as f64);
    let d = x + 15.0 * y + 3.0 * z;
    if !(d.is_finite() && d > 0.0 && y > 0.0) {
        return None;
    }
    let (u, v) = (4.0 * x / d, 6.0 * y / d);
    let locus = |t: f64| {
        let u = (0.860117757 + 1.54118254e-4 * t + 1.28641212e-7 * t * t) / (1.0 + 8.42420235e-4 * t + 7.08145163e-7 * t * t);
        let v = (0.317398726 + 4.22806245e-5 * t + 4.20481691e-8 * t * t) / (1.0 - 2.89741816e-5 * t + 1.61456053e-7 * t * t);
        (u, v)
    };
    let dist = |t: f64| {
        let (lu, lv) = locus(t);
        (u - lu).powi(2) + (v - lv).powi(2)
    };
    let (mut best, mut at) = (f64::MAX, 5500.0);
    for i in 0..=960 {
        let t = 1e6 / (40.0 + i as f64);
        if dist(t) < best {
            (best, at) = (dist(t), t);
        }
    }
    let m = 1e6 / at;
    for i in -100..=100 {
        let t = 1e6 / (m + i as f64 * 0.01);
        if dist(t) < best {
            (best, at) = (dist(t), t);
        }
    }
    if !(1000.0..=25000.0).contains(&at) {
        return None;
    }
    // Which side of the curve: above it (greener light) is a positive tint, which Lightroom corrects towards magenta.
    let ((u0, v0), (u1, v1)) = (locus(at), locus(at + 1.0));
    let (tu, tv) = (u1 - u0, v1 - v0);
    let side = -(tu * (v - v0) - tv * (u - u0)).signum();
    Some((at as f32, (side * best.sqrt() * 3000.0) as f32))
}

/// White balance (temp, tint) that makes this linear colour neutral grey: the eyedropper.
pub fn solve_wb(c: [f32; 3]) -> (f32, f32) {
    let err = |t: f32, ti: f32| {
        let g = wb_gains(t, ti);
        let v = [0, 1, 2].map(|k| (c[k] * g[k]).max(1e-6).ln());
        let m = (v[0] + v[1] + v[2]) / 3.0;
        v.iter().map(|x| (x - m).powi(2)).sum::<f32>()
    };
    let mut best = (f32::MAX, 5500.0, 0.0);
    for i in 0..=200 {
        let t = 2000.0 * (6.0f32).powf(i as f32 / 200.0); // 2000–12000 K, finer at the warm end
        for j in -75..=75 {
            let e = err(t, j as f32 * 2.0);
            if e < best.0 {
                best = (e, t, j as f32 * 2.0);
            }
        }
    }
    ((best.1 / 10.0).round() * 10.0, best.2)
}

/// `x` raised to `p` for x ≥ 0, through fast log2/exp2 (relative error about 1e-6). Hot per-pixel loops
/// call powf several times a pixel; this is a good deal cheaper and well below what 16-bit output can show.
#[inline]
pub fn fpow(x: f32, p: f32) -> f32 {
    if x <= 0.0 {
        return if p == 0.0 { 1.0 } else { 0.0 };
    }
    if !x.is_finite() {
        return x.powf(p);
    }
    exp2_fast(p * log2_fast(x))
}

#[inline]
pub(crate) fn log2_fast(x: f32) -> f32 {
    // x = m · 2^e with m in [√½, √2), then log2(m) from the atanh series in t = (m − 1)/(m + 1), |t| < 0.172.
    let bits = x.to_bits();
    let mut e = ((bits >> 23) & 0xff) as i32 - 127;
    let mut m = f32::from_bits((bits & 0x007f_ffff) | 0x3f80_0000);
    if e == -127 {
        return x.log2(); // subnormal
    }
    if m > std::f32::consts::SQRT_2 {
        m *= 0.5;
        e += 1;
    }
    let t = (m - 1.0) / (m + 1.0);
    let t2 = t * t;
    e as f32 + t * (2.885_39 + t2 * (0.961_797_7 + t2 * (0.577_078 + t2 * 0.412_198)))
}

#[inline]
fn exp2_fast(y: f32) -> f32 {
    let y = y.clamp(-126.0, 127.0);
    let i = floor_fast(y);
    let f = y - i;
    // 2^f on [0, 1): degree-6 polynomial (Taylor of e^(f·ln2), error < 2e-7).
    let p = 1.0 + f * (std::f32::consts::LN_2 + f * (0.240_226_5 + f * (0.055_504_1 + f * (0.009_618_13 + f * (0.001_333_36 + f * 0.000_154_04)))));
    p * f32::from_bits(((i as i32 + 127) as u32) << 23)
}

/// `fpow(x, p)` on every value of `xs`, the same result bit for bit. When all of them are normal, finite and
/// positive (nearly always) it is one pass with no branches, so it runs on all SIMD lanes; otherwise one by one.
#[cfg(test)]
pub(crate) fn fpow_slice(xs: &mut [f32], p: f32) {
    if xs.iter().fold(true, |ok, v| ok & (*v >= f32::MIN_POSITIVE) & (*v <= f32::MAX)) {
        xs.iter_mut().for_each(|x| *x = exp2_fast(p * log2_normal(*x)));
    } else {
        xs.iter_mut().for_each(|x| *x = fpow(*x, p));
    }
}

/// `log2_fast` for a normal, finite, positive `x`, written with selects instead of branches.
#[inline(always)]
pub(crate) fn log2_normal(x: f32) -> f32 {
    let bits = x.to_bits();
    let e = ((bits >> 23) & 0xff) as i32 - 127;
    let m = f32::from_bits((bits & 0x007f_ffff) | 0x3f80_0000);
    let over = m > std::f32::consts::SQRT_2;
    let m = if over { m * 0.5 } else { m };
    let e = if over { e + 1 } else { e };
    let t = (m - 1.0) / (m + 1.0);
    let t2 = t * t;
    e as f32 + t * (2.885_39 + t2 * (0.961_797_7 + t2 * (0.577_078 + t2 * 0.412_198)))
}

/// Saturation as `rgb_to_hsv` gives it, without working out the hue. (`tone_block` has it written out; this
/// is what the tests compare it with.)
#[cfg(test)]
#[inline]
fn hsv_sat(c: [f32; 3]) -> f32 {
    let (mx, mn) = (c[0].max(c[1]).max(c[2]), c[0].min(c[1]).min(c[2]));
    if mx <= 1e-6 { 0.0 } else { (mx - mn) / mx }
}

pub fn hsv_to_rgb(h: f32, s: f32, v: f32) -> [f32; 3] {
    let h = if (0.0..360.0).contains(&h) { h } else { h.rem_euclid(360.0) } / 60.0;
    let c = v * s;
    let x = c * (1.0 - ((h - 2.0 * floor_fast(h * 0.5)) - 1.0).abs());
    let (r, g, b) = match h as u32 {
        0 => (c, x, 0.0), 1 => (x, c, 0.0), 2 => (0.0, c, x), 3 => (0.0, x, c), 4 => (x, 0.0, c), _ => (c, 0.0, x),
    };
    let m = v - c;
    [r + m, g + m, b + m]
}

pub fn rgb_to_hsv(c: [f32; 3]) -> (f32, f32, f32) {
    let (mx, mn) = (c[0].max(c[1]).max(c[2]), c[0].min(c[1]).min(c[2]));
    let d = mx - mn;
    let h = if d <= 1e-6 { 0.0 } else if mx == c[0] { let q = (c[1] - c[2]) / d; 60.0 * if q < 0.0 { q + 6.0 } else { q } } else if mx == c[1] { 60.0 * ((c[2] - c[0]) / d + 2.0) } else { 60.0 * ((c[0] - c[1]) / d + 4.0) };
    (h, if mx <= 1e-6 { 0.0 } else { d / mx }, mx)
}

/// Weight of `hue` in color-mixer band `i` (triangular between neighbouring centers). The reference for
/// `band_pair` and the GPU shader.
#[cfg(test)]
fn band_weight(hue: f32, i: usize) -> f32 {
    let c = HUE_CENTERS[i];
    // hue and the centres are in 0..360, so one wrap brings the difference into -180..180.
    let mut d = hue - c;
    if d > 180.0 {
        d -= 360.0;
    } else if d < -180.0 {
        d += 360.0;
    }
    let span = if d < 0.0 { BAND_SPAN[i].0 } else { BAND_SPAN[i].1 };
    (1.0 - d.abs() / span).max(0.0)
}

/// The two mixer bands a hue lies between, and how far it is towards the second: the same weights as
/// `band_weight` over all 8 bands (only two are ever non-zero), at a fraction of the work per pixel.
fn band_pair(hue: f32) -> (usize, usize, f32) {
    let a = HUE_CENTERS.iter().rposition(|c| *c <= hue).unwrap_or(0); // hue ≥ 0 = the first centre
    let t = ((hue - HUE_CENTERS[a]) / BAND_SPAN[a].1).clamp(0.0, 1.0);
    (a, (a + 1) % 8, t)
}

/// Each band's distance to the centre below and above it. Worked out once: `rem_euclid` is a libm call, and the
/// mixer asks for 8 bands a pixel.
const BAND_SPAN: [(f32, f32); 8] = {
    let mut s = [(0.0, 0.0); 8];
    let mut i = 0;
    while i < 8 {
        let (c, prev, next) = (HUE_CENTERS[i], HUE_CENTERS[(i + 7) % 8], HUE_CENTERS[(i + 1) % 8]);
        s[i] = (if c > prev { c - prev } else { c - prev + 360.0 }, if next > c { next - c } else { next - c + 360.0 });
        i += 1;
    }
    s
};

/// Grey value of linear colour `c` for the black & white mix: its brightness, made lighter or darker by the
/// mix of its colour band (±100 = about ±1 stop for a fully saturated colour, less for muted ones).
pub fn bw_grey(c: [f32; 3], mix: &[f32; 8]) -> f32 {
    let y = luma(c).max(0.0);
    if mix.iter().all(|v| *v == 0.0) || y <= 0.0 {
        return y;
    }
    let (h, s, _) = rgb_to_hsv(c.map(|v| linear_to_srgb(v.max(0.0))));
    let (a, b, t) = band_pair(h);
    let m = mix[a] * (1.0 - t) + mix[b] * t;
    y * 2f32.powf(m / 100.0 * s.min(1.0))
}

/// Toning for black & white, set through colour grading: (name, shadows [hue, sat], highlights [hue, sat], balance).
pub const TONERS: [(&str, [f32; 2], [f32; 2], f32); 6] = [
    ("None", [0.0, 0.0], [0.0, 0.0], 0.0),
    ("Sepia", [32.0, 48.0], [42.0, 30.0], 0.0),
    ("Selenium", [300.0, 14.0], [30.0, 6.0], -20.0),
    ("Gold", [220.0, 6.0], [48.0, 26.0], 20.0),
    ("Cyanotype", [205.0, 55.0], [200.0, 30.0], 0.0),
    ("Platinum", [28.0, 18.0], [40.0, 14.0], 10.0),
];

/// The classic colour filters for black-and-white film, as grey-mixer settings.
pub const BW_FILTERS: [(&str, [f32; 8]); 6] = [
    ("None", [0.0; 8]),
    ("Red", [60.0, 40.0, 10.0, -40.0, -50.0, -60.0, -20.0, 30.0]),
    ("Orange", [40.0, 40.0, 20.0, -20.0, -35.0, -45.0, -15.0, 15.0]),
    ("Yellow", [15.0, 20.0, 25.0, 0.0, -15.0, -25.0, -10.0, 0.0]),
    ("Green", [-25.0, -10.0, 15.0, 40.0, 20.0, -10.0, -20.0, -20.0]),
    ("Blue", [-40.0, -30.0, -20.0, -10.0, 30.0, 50.0, 25.0, 0.0]),
];

/// Which toner the colour grading is set to now, if it is exactly one of them.
pub fn toner_of(p: &Params) -> Option<usize> {
    (0..TONERS.len()).find(|&i| {
        let mut q = p.clone();
        apply_toner(&mut q, i);
        q.grade == p.grade && q.g_bal == p.g_bal
    })
}

/// Set colour grading to toner `i` (shadows and highlights only; midtones and global are cleared).
pub fn apply_toner(p: &mut Params, i: usize) {
    let (_, sh, hi, bal) = TONERS[i];
    p.grade = [[sh[0], sh[1], 0.0], [0.0; 3], [hi[0], hi[1], 0.0], [0.0; 3]];
    p.g_bal = bal;
}

/// Rotate a colour around the grey axis by `deg` degrees (Rodrigues).
pub fn hue_rotate(c: [f32; 3], deg: f32) -> [f32; 3] {
    let (s, co) = deg.to_radians().sin_cos();
    let k = 1.0 / 3f32.sqrt();
    let dot = (c[0] + c[1] + c[2]) * k;
    let cross = [k * (c[2] - c[1]), k * (c[0] - c[2]), k * (c[1] - c[0])];
    [0, 1, 2].map(|i| c[i] * co + cross[i] * s + k * dot * (1.0 - co))
}

type M3 = [[f32; 3]; 3];

#[inline]
#[cfg(test)]
fn mul(m: &M3, c: [f32; 3]) -> [f32; 3] {
    [0, 1, 2].map(|i| m[i][0] * c[0] + m[i][1] * c[1] + m[i][2] * c[2])
}

/// Calibration: each primary's column is hue-rotated and saturation-scaled.
fn calibration_matrix(p: &Params) -> M3 {
    let mut m = [[0.0; 3]; 3];
    for j in 0..3 {
        let mut e = [0.0; 3];
        e[j] = 1.0;
        let e = hue_rotate(e, p.cal[j][0] * 0.3);
        let y = luma(e);
        let e = e.map(|v| y + (v - y) * (1.0 + p.cal[j][1] / 100.0));
        for i in 0..3 {
            m[i][j] = e[i];
        }
    }
    m
}

// ---------- blur helpers (3x box ≈ gaussian, O(n) in radius) ----------

/// The width of a blur's box: `r` whole pixels either side of the middle one, and `edge` (0 up to 1) of the next
/// pixel out on each side. Three passes with whole pixels only come in steps (a sigma of 0, 1.4, 2.4, 3.5…), so a
/// small blur was either not there at all or far too wide: Sharpening's Radius did nothing below 0.87 and the same
/// from there to 1.93, Luminance noise reduction nothing below 16, and neither showed in the preview or in an
/// export made smaller, where their radii shrink with the picture.
#[derive(Clone, Copy, PartialEq, Debug)]
struct BoxWidth {
    r: usize,
    edge: f32,
}

impl BoxWidth {
    /// The box that, passed three times, spreads as far as a gaussian of `sigma`: each pass adds a third of its
    /// variance.
    fn new(sigma: f32) -> BoxWidth {
        // (A quarter of a pixel or less shows nowhere: not worth its passes.)
        if sigma < 0.25 {
            return BoxWidth { r: 0, edge: 0.0 };
        }
        let v = (sigma as f64).powi(2) / 3.0;
        // Of the boxes with whole pixels only: the radius, with its fraction, whose variance is v.
        let whole = ((1.0 + 12.0 * v).sqrt() - 1.0) / 2.0;
        if (whole - whole.round()).abs() < 1e-4 {
            return BoxWidth { r: whole.round() as usize, edge: 0.0 };
        }
        let r = whole.floor();
        let n = 2.0 * r + 1.0;
        let edge = (v * n - r * (r + 1.0) * n / 3.0) / (2.0 * ((r + 1.0) * (r + 1.0) - v));
        BoxWidth { r: r as usize, edge: edge.clamp(0.0, 1.0) as f32 }
    }

    /// `new`, to the nearest whole pixel.
    fn nearest(sigma: f32) -> BoxWidth {
        BoxWidth { r: (((4.0 * sigma * sigma + 1.0).sqrt() - 1.0) / 2.0).round() as usize, edge: 0.0 }
    }

    /// True when it changes nothing.
    fn is_none(self) -> bool {
        self.r == 0 && self.edge == 0.0
    }

    /// How far out a pass reads.
    fn reach(self) -> usize {
        self.r + (self.edge > 0.0) as usize
    }

    /// One over the box's width.
    fn inv(self) -> f32 {
        1.0 / ((2 * self.r + 1) as f32 + 2.0 * self.edge)
    }
}

/// A pass with a box under three pixels wide (`r` is 0): each value and part of the one on either side, `before` and
/// `after`. There is nothing for a running sum to save here, so each value is worked out on its own.
#[inline(always)]
fn near_pass(o: &mut [f32], before: &[f32], s: &[f32], after: &[f32], b: BoxWidth) {
    let (edge, inv) = (b.edge, b.inv());
    o.iter_mut().zip(s).zip(before.iter().zip(after)).for_each(|((o, s), (p, n))| *o = (*s + edge * (*p + *n)) * inv);
}

/// `near_pass` along a row, edges clamped.
#[inline(always)]
fn near_row(s: &[f32], o: &mut [f32], b: BoxWidth) {
    let w = s.len();
    let o = &mut o[..w];
    near_pass(&mut o[..1], &s[..1], &s[..1], &s[1.min(w - 1)..], b);
    if w > 1 {
        near_pass(&mut o[1..w - 1], &s[..w - 2], &s[1..w - 1], &s[2..], b);
        near_pass(&mut o[w - 1..], &s[w - 2..], &s[w - 1..], &s[w - 1..], b);
    }
}

/// One horizontal box pass over a row, edges clamped (running sum, O(1) per pixel).
fn box_row(s: &[f32], o: &mut [f32], b: BoxWidth) {
    if b.r == 0 {
        return near_row(s, o, b);
    }
    let w = s.len();
    let (r, edge, inv) = (b.r, b.edge, b.inv());
    let mut acc: f32 = (0..=2 * r).map(|i| s[i.saturating_sub(r).min(w - 1)]).sum();
    for x in 0..w {
        let next = s[(x + r + 1).min(w - 1)];
        o[x] = if edge > 0.0 { (acc + edge * (s[x.saturating_sub(r + 1)] + next)) * inv } else { acc * inv };
        acc += next - s[x.saturating_sub(r)];
    }
}

/// Rows handled together by `box_rows`.
const ROWS: usize = 4;

/// `box_row` on `ROWS` rows of width `w` at once (`s` and `o` hold them one after another), interleaved.
fn box_rows(s: &[f32], o: &mut [f32], w: usize, b: BoxWidth) {
    if b.r == 0 {
        return s.chunks(w).zip(o.chunks_mut(w)).for_each(|(s, o)| near_row(s, o, b));
    }
    let (r, edge, inv) = (b.r, b.edge, b.inv());
    let s: [&[f32]; ROWS] = std::array::from_fn(|j| &s[j * w..(j + 1) * w]);
    let mut acc: [f32; ROWS] = std::array::from_fn(|j| (0..=2 * r).map(|i| s[j][i.saturating_sub(r).min(w - 1)]).sum());
    let mut outs = o.chunks_exact_mut(w);
    let o: [&mut [f32]; ROWS] = std::array::from_fn(|_| outs.next().unwrap());
    for x in 0..w {
        let (add, sub, out) = ((x + r + 1).min(w - 1), x.saturating_sub(r), x.saturating_sub(r + 1));
        for j in 0..ROWS {
            o[j][x] = if edge > 0.0 { (acc[j] + edge * (s[j][out] + s[j][add])) * inv } else { acc[j] * inv };
            acc[j] += s[j][add] - s[j][sub];
        }
    }
}

/// Rows in a band of `box_cols`. Each band starts its running sum afresh, so the sum's rounding depends on this:
/// `detail_rows`, which makes the same sums a row at a time, starts them at the same rows.
const COL_BAND: usize = 64;

/// One vertical box pass, edges clamped. Works on whole rows, so it reads memory in order and
/// vectorises. Each band of rows keeps a running sum of the rows in its window: one row in and one out per
/// output row, instead of adding up all 2r + 1 again.
fn box_cols(src: &[f32], dst: &mut [f32], w: usize, h: usize, b: BoxWidth) {
    const BAND: usize = COL_BAND;
    let (r, edge, inv) = (b.r, b.edge, b.inv());
    let row = |y: usize| &src[y.min(h - 1) * w..][..w];
    if r == 0 {
        return dst.par_chunks_mut(w).enumerate().with_min_len(BAND).for_each(|(y, o)| near_pass(o, row(y.saturating_sub(1)), row(y), row(y + 1), b));
    }
    dst.par_chunks_mut(w * BAND).enumerate().for_each(|(band, out)| {
        let y0 = band * BAND;
        let mut acc = vec![0f32; w];
        for k in 0..=2 * r {
            acc.iter_mut().zip(row((y0 + k).saturating_sub(r))).for_each(|(a, b)| *a += *b);
        }
        for (j, o) in out.chunks_mut(w).enumerate() {
            let y = y0 + j;
            let (gone, next) = (row(y.saturating_sub(r)), row(y + r + 1));
            if edge > 0.0 {
                let out = row(y.saturating_sub(r + 1));
                o.iter_mut().zip(&acc).zip(out.iter().zip(next)).for_each(|((o, a), (p, n))| *o = (*a + edge * (*p + *n)) * inv);
            } else {
                o.iter_mut().zip(&acc).for_each(|(o, a)| *o = *a * inv);
            }
            acc.iter_mut().zip(next.iter().zip(gone)).for_each(|(a, (n, g))| *a += *n - *g);
        }
    });
}

/// Whether `blur` makes a blur this wide from a smaller copy of the plane.
fn blur_is_wide(sigma: f32, w: usize, h: usize) -> bool {
    let f = (sigma / 4.0) as usize;
    f >= 2 && w > 2 * f && h > 2 * f
}

/// A blur exactly as wide as asked: for whatever goes into the picture, which has to look the same at any size.
pub fn blur_exact(src: &[f32], w: usize, h: usize, sigma: f32) -> Vec<f32> {
    blur_as(src, w, h, sigma, BoxWidth::new)
}

/// A blur to the nearest whole pixel, for finding things (dust, what is in focus, how photos of a panorama
/// overlap): their limits were set with it.
pub fn blur(src: &[f32], w: usize, h: usize, sigma: f32) -> Vec<f32> {
    blur_as(src, w, h, sigma, BoxWidth::nearest)
}

fn blur_as(src: &[f32], w: usize, h: usize, sigma: f32, width: fn(f32) -> BoxWidth) -> Vec<f32> {
    // Wide blurs (clarity, dehaze, halation) are smooth: blur a smaller copy and scale it back up.
    let f = (sigma / 4.0) as usize;
    if blur_is_wide(sigma, w, h) {
        return blur_from_small(&wide::shrink(src, w, h, f), w, h, sigma, width);
    }
    blur_full(src, w, h, width(sigma))
}

/// The copy of a plane `f` times smaller a side: each value the average of `f` by `f` (fewer at the right and
/// bottom edges), as wide blurs make it.
pub fn shrink(src: &[f32], w: usize, h: usize, f: usize) -> Vec<f32> {
    wide::shrink(src, w, h, f)
}

/// The rest of a wide `blur` once the small copy (every `f` by `f` values averaged) is made: the blur there,
/// and back to full size.
fn blur_from_small(small: &[f32], w: usize, h: usize, sigma: f32, width: fn(f32) -> BoxWidth) -> Vec<f32> {
    let f = (sigma / 4.0) as usize;
    let (sw, sh) = (w.div_ceil(f), h.div_ceil(f));
    let b = blur_full(small, sw, sh, width(((sigma / f as f32).powi(2) - 1.0 / 12.0).sqrt())); // the averaging already blurred a little
    wide::grow(&b, sw, sh, f, w, h, tone_block::Build::best())
}

fn blur_full(src: &[f32], w: usize, h: usize, b: BoxWidth) -> Vec<f32> {
    if b.is_none() || w == 0 || h == 0 {
        return src.to_vec();
    }
    // A large plane a row at a time, so that it is read and written once (the same sums, the same results).
    detail_rows::blur(src, w, h, b).unwrap_or_else(|| blur_planes(src, w, h, b))
}

/// `blur_full` as six passes over the whole plane.
fn blur_planes(src: &[f32], w: usize, h: usize, width: BoxWidth) -> Vec<f32> {
    // Three box passes each way ≈ a gaussian. Rows go four at a time: each row's running sum waits on its last
    // add, and four independent sums keep the core busy in the meantime (same sums, same order, same results).
    let mut a = vec![0f32; w * h];
    a.par_chunks_mut(w * ROWS).zip(src.par_chunks(w * ROWS)).for_each_init(|| (vec![0f32; w * ROWS], vec![0f32; w * ROWS]), |(t1, t2), (o, s)| {
        if s.len() == w * ROWS {
            box_rows(s, t1, w, width);
            box_rows(t1, t2, w, width);
            box_rows(t2, o, w, width);
        } else {
            for (o, s) in o.chunks_mut(w).zip(s.chunks(w)) {
                box_row(s, &mut t1[..w], width);
                box_row(&t1[..w], &mut t2[..w], width);
                box_row(&t2[..w], o, width);
            }
        }
    });
    let mut b = vec![0f32; w * h];
    box_cols(&a, &mut b, w, h, width);
    box_cols(&b, &mut a, w, h, width);
    box_cols(&a, &mut b, w, h, width);
    b
}

// ---------- geometry ----------

pub fn bilinear(img: &Rgb32FImage, x: f32, y: f32) -> [f32; 3] {
    let (w, h) = img.dimensions();
    if x < 0.0 || y < 0.0 || x > (w - 1) as f32 || y > (h - 1) as f32 {
        return [0.0; 3];
    }
    let (x0, y0) = (x as u32, y as u32);
    let (x1, y1) = ((x0 + 1).min(w - 1), (y0 + 1).min(h - 1));
    let (fx, fy) = (x - x0 as f32, y - y0 as f32);
    let p = |x, y| img.get_pixel(x, y).0;
    let (a, b, c, d) = (p(x0, y0), p(x1, y0), p(x0, y1), p(x1, y1));
    [0, 1, 2].map(|i| (a[i] * (1.0 - fx) + b[i] * fx) * (1.0 - fy) + (c[i] * (1.0 - fx) + d[i] * fx) * fy)
}

/// How much the four pixels in a row around a place `f` of the way from the second to the third count
/// (Catmull-Rom). On a pixel (`f` = 0) it is that pixel alone.
#[inline(always)]
fn cubic_weights(f: f32) -> [f32; 4] {
    [((2.0 - f) * f - 1.0) * f * 0.5, ((3.0 * f - 5.0) * f * f + 2.0) * 0.5, ((4.0 - 3.0 * f) * f + 1.0) * f * 0.5, (f - 1.0) * f * f * 0.5]
}

/// The limits for a value sampled between four pixels, `lo` and `hi` the least and greatest of them: past them by
/// no more than a quarter of their difference, or the sampling would draw dark rings around lamps, and not below
/// zero unless the photo is there already (a colour outside sRGB).
#[inline(always)]
fn cubic_limits(lo: f32, hi: f32) -> (f32, f32) {
    let room = (hi - lo) * 0.25;
    let (under, floor) = (lo - room, if lo < 0.0 { lo } else { 0.0 });
    (if under > floor { under } else { floor }, hi + room)
}

/// The picture at (x, y), which must be inside it, from the sixteen pixels around: `bilinear` mixes only four, which
/// softens a photo that is turned a little or has its lens corrected.
pub fn cubic(img: &Rgb32FImage, x: f32, y: f32) -> [f32; 3] {
    let (w, h) = (img.width() as i64, img.height() as i64);
    let (x0, y0) = (x as u32 as i64, y as u32 as i64);
    let (wx, wy) = (cubic_weights(x - x0 as f32), cubic_weights(y - y0 as f32));
    let raw = img.as_raw();
    let tap = |i: i64, j: i64, c: usize| raw[(((y0 + j - 1).clamp(0, h - 1) * w + (x0 + i - 1).clamp(0, w - 1)) * 3) as usize + c];
    [0, 1, 2].map(|c| {
        let column = |i: i64| tap(i, 0, c) * wy[0] + tap(i, 1, c) * wy[1] + tap(i, 2, c) * wy[2] + tap(i, 3, c) * wy[3];
        let v = column(0) * wx[0] + column(1) * wx[1] + column(2) * wx[2] + column(3) * wx[3];
        let (mut lo, mut hi) = (tap(1, 1, c), tap(1, 1, c));
        for t in [tap(2, 1, c), tap(1, 2, c), tap(2, 2, c)] {
            lo = if t < lo { t } else { lo };
            hi = if t > hi { t } else { hi };
        }
        let (least, most) = cubic_limits(lo, hi);
        if v < least { least } else if v > most { most } else { v }
    })
}

/// `cubic` at each of a row of places, a pixel for each in `out`: the same pixels, a block of places at a time
/// (`resample::cubic_row`). The tools that turn or bend whole photos (HDR, focus stacks, panoramas) ask for
/// every pixel of every photo.
pub fn cubic_row(img: &Rgb32FImage, xs: &[f32], ys: &[f32], out: &mut [f32]) {
    if !resample::cubic_row(img, xs, ys, out, tone_block::Build::best()) {
        for ((x, y), px) in xs.iter().zip(ys).zip(px3_mut(out)) {
            *px = cubic(img, *x, *y);
        }
    }
}

/// A part of the output to render, for 1:1 zoom: x, y, width, height in output pixels.
pub type Window = [u32; 4];

/// Output size (after crop) for a source of this size.
pub fn output_size(w: u32, h: u32, p: &Params) -> (u32, u32) {
    let (w, h) = oriented(w, h, p);
    let [cl, ct, cr, cb] = crop_of(p);
    (((w as f32 * (1.0 - cl - cr)) as u32).max(1), ((h as f32 * (1.0 - ct - cb)) as u32).max(1))
}

/// Source size after the quarter turns.
pub fn oriented(w: u32, h: u32, p: &Params) -> (u32, u32) {
    if p.rot90 % 2 == 1 { (h, w) } else { (w, h) }
}

/// Crop, straighten, perspective, scale, flip and lens distortion in one inverse-mapped resample.
pub fn geometry(src: &Rgb32FImage, p: &Params) -> Rgb32FImage {
    geometry_window(src, p, None)
}

/// Inverse map from the uncropped output frame to the (quarter-turned) source: straighten, perspective, scale,
/// flip, manual distortion and the lens profile, all in pixels.
pub struct Mapper {
    /// Half the size, which the sliders work in.
    hw: f32,
    hh: f32,
    /// The middle, which everything turns, mirrors and scales about: between the first pixel and the last.
    cx: f32,
    cy: f32,
    /// How far past the last pixel still counts as that pixel. Corrections that just fill the frame land there.
    slack: f32,
    diag2: f32,
    sin: f32,
    cos: f32,
    scale: f32,
    kv: f32,
    kh: f32,
    flip: bool,
    k: f32,
    lens: Option<LensMap>,
}

struct LensMap {
    dist: Option<crate::lens::Dist>,
    tca: Option<[f32; 6]>,
    vig: Option<[f32; 3]>,
    /// Pixel radius → the profile's units.
    hugin: f32,
    vscale: f32,
    da: f32,
    va: f32,
    /// Zoom so a pincushion correction doesn't pull empty space in at the edges.
    auto: f32,
}

impl LensMap {
    /// Corrected radius → where to sample, as a factor on the position.
    fn dist_factor(&self, r: f32) -> f32 {
        match self.dist {
            Some(d) if r > 0.0 => {
                let ru = r * self.hugin;
                1.0 + self.da * (d.apply(ru) / ru - 1.0)
            }
            _ => 1.0,
        }
    }
}

impl Mapper {
    /// For a source (already quarter-turned) of `w`×`h`.
    pub fn new(p: &Params, w: u32, h: u32) -> Self {
        let (wf, hf) = (w as f32, h as f32);
        let (hw, hh) = (wf / 2.0, hf / 2.0);
        let (sin, cos) = (-p.t_rot.to_radians()).sin_cos();
        // Straightening zooms in just enough to hide the rotated corners (Lightroom's "constrain crop").
        let (ac, as_) = (cos.abs(), sin.abs());
        let cover = ((wf * ac + hf * as_) / wf).max((wf * as_ + hf * ac) / hf);
        let diag2 = hw * hw + hh * hh;
        // A pixel reaches half its width past its middle, and `fits` below lets a lens profile a little further.
        let slack = 0.5 + if p.lens.is_empty() { 0.0 } else { diag2.sqrt() * 0.0005 };
        let lens = (!p.lens.is_empty()).then(|| crate::lens::profile(&p.lens, p.lens_focal, p.lens_f, p.lens_crop)).flatten().map(|pr| {
            let half = diag2.sqrt();
            let mut l = LensMap { dist: pr.dist, tca: pr.tca, vig: pr.vig, hugin: pr.hugin / half, vscale: pr.vig_scale / half, da: p.lens_dist / 100.0, va: p.lens_vig / 100.0, auto: 1.0 };
            // Largest zoom (≤ 1) for which every edge radius still lands inside the source.
            let fits = |s: f32| (0..=16).all(|i| {
                let r = hw.min(hh) + (half - hw.min(hh)) * i as f32 / 16.0;
                r * s * l.dist_factor(r * s) <= r * 1.0005
            });
            if !fits(1.0) {
                let (mut lo, mut hi) = (0.5f32, 1.0f32);
                for _ in 0..24 {
                    let m = (lo + hi) / 2.0;
                    if fits(m) { lo = m } else { hi = m }
                }
                l.auto = lo;
            }
            l
        });
        Mapper { hw, hh, cx: (wf - 1.0) / 2.0, cy: (hf - 1.0) / 2.0, slack, diag2, sin, cos, scale: 100.0 / p.t_scale.max(1.0) / cover, kv: p.t_vert / 100.0 * 0.4, kh: p.t_hor / 100.0 * 0.4, flip: p.flip_h, k: -p.o_dist / 100.0 * 0.25, lens }
    }

    /// Source position (for green) of frame pixel (fx, fy), the radial scale for red and blue, and the vignetting gain.
    pub fn map(&self, fx: f32, fy: f32) -> (f32, f32, f32, f32, f32) {
        let (mut x, mut y) = ((fx - self.cx) * self.scale, (fy - self.cy) * self.scale);
        (x, y) = (x * self.cos - y * self.sin, x * self.sin + y * self.cos);
        // keystone: vertical slider widens the top or bottom, horizontal the left or right side
        x *= 1.0 + self.kv * y / self.hh;
        y *= 1.0 + self.kh * x / self.hw;
        if self.flip {
            x = -x;
        }
        let f = 1.0 + self.k * (x * x + y * y) / self.diag2;
        (x, y) = (x * f, y * f);
        let (mut sr, mut sb, mut gain) = (1.0, 1.0, 1.0);
        if let Some(l) = &self.lens {
            (x, y) = (x * l.auto, y * l.auto);
            let m = l.dist_factor((x * x + y * y).sqrt());
            (x, y) = (x * m, y * m);
            let r = (x * x + y * y).sqrt();
            if let Some(t) = l.tca {
                let rh = r * l.hugin;
                (sr, sb) = ((t[2] * rh + t[1]) * rh + t[0], (t[5] * rh + t[4]) * rh + t[3]);
            }
            if let Some(k) = l.vig {
                let r2 = (r * l.vscale).powi(2);
                let c = 1.0 + r2 * (k[0] + r2 * (k[1] + r2 * k[2]));
                gain = 1.0 / (1.0 + l.va * (c - 1.0)).max(0.05);
            }
        }
        (x + self.cx, y + self.cy, sr, sb, gain)
    }

    pub fn is_identity(p: &Params) -> bool {
        p.t_vert == 0.0 && p.t_hor == 0.0 && p.t_rot == 0.0 && p.t_scale == 100.0 && !p.flip_h && p.o_dist == 0.0 && p.lens.is_empty()
    }

    /// The frame pixel showing source pixel (sx, sy): the inverse of `map`, by Newton's method.
    pub fn unmap(&self, sx: f32, sy: f32, guess: (f32, f32)) -> (f32, f32) {
        let (mut fx, mut fy) = guess;
        for _ in 0..30 {
            let (gx, gy, ..) = self.map(fx, fy);
            let (ex, ey) = (gx - sx, gy - sy);
            if ex.abs() + ey.abs() < 0.01 {
                break;
            }
            let (ax, ay, ..) = self.map(fx + 1.0, fy);
            let (bx, by, ..) = self.map(fx, fy + 1.0);
            let (j00, j01, j10, j11) = (ax - gx, bx - gx, ay - gy, by - gy);
            let det = j00 * j11 - j01 * j10;
            if det.abs() < 1e-9 {
                break;
            }
            fx -= (j11 * ex - j01 * ey) / det;
            fy -= (-j10 * ex + j00 * ey) / det;
        }
        (fx, fy)
    }
}

/// After a geometry change from `old` to `new`, move heal spots, graduated filters and brush strokes so they stay
/// on the same part of the photo. `w`×`h` is any size with the photo's shape (before quarter turns).
/// A flip mirrors the picture as it was, so it takes the straightening and the crop along too.
pub fn remap_marks(old: &Params, new: &mut Params, w: u32, h: u32) {
    if old.flip_h != new.flip_h && (old.t_rot, old.t_hor, old.crop, old.rot90) == (new.t_rot, new.t_hor, new.crop, new.rot90) {
        let [l, t, r, b] = new.crop;
        // (`0.0 - v`, so that none stays 0 and not -0.)
        (new.t_rot, new.t_hor, new.crop) = (0.0 - new.t_rot, 0.0 - new.t_hor, [r, t, l, b]);
    }
    if old.geometry_key() == new.geometry_key() || old.rot90 != new.rot90 || (new.spots.is_empty() && new.grads.is_empty() && new.brushes.is_empty() && new.masks.is_empty()) {
        return;
    }
    let (w, h) = oriented(w, h, new);
    let (a, b) = (Mapper::new(old, w, h), Mapper::new(new, w, h));
    let (wf, hf) = (w as f32, h as f32);
    let mv = |x: &mut f32, y: &mut f32| {
        let (sx, sy, ..) = a.map(*x * wf, *y * hf);
        let (fx, fy) = b.unmap(sx, sy, (*x * wf, *y * hf));
        (*x, *y) = (fx / wf, fy / hf);
    };
    // How many source pixels one frame pixel covers here, to keep sizes on the photo the same.
    let mag = |m: &Mapper, x: f32, y: f32| {
        let (p, q) = (m.map(x * wf, y * hf), m.map(x * wf + 1.0, y * hf));
        ((q.0 - p.0).powi(2) + (q.1 - p.1).powi(2)).sqrt().max(1e-3)
    };
    // A step in the frame, from one place to a nearby one, as it is after the change.
    let step = |c: [f32; 2], d: (f32, f32)| {
        let (mut c1, mut e) = (c, [c[0] + d.0 / wf, c[1] + d.1 / hf]);
        for q in [&mut c1, &mut e] {
            let [x, y] = q;
            mv(x, y);
        }
        ((e[0] - c1[0]) * wf, (e[1] - c1[1]) * hf)
    };
    let mirrored = old.flip_h != new.flip_h;
    for s in &mut new.spots {
        let before = mag(&a, s.x, s.y);
        if mirrored {
            s.angle = -s.angle;
        }
        mv(&mut s.x, &mut s.y);
        mv(&mut s.sx, &mut s.sy);
        for q in &mut s.path {
            let [x, y] = q;
            mv(x, y);
        }
        s.r *= before / mag(&b, s.x, s.y);
    }
    for g in &mut new.grads {
        for pt in [&mut g.a, &mut g.b] {
            let [x, y] = pt;
            mv(x, y);
        }
    }
    let dab = |d: &mut [f32; 4]| {
        let before = mag(&a, d[0], d[1]);
        let (mut x, mut y) = (d[0], d[1]);
        mv(&mut x, &mut y);
        (d[0], d[1]) = (x, y);
        d[2] *= before / mag(&b, x, y);
    };
    new.brushes.iter_mut().flat_map(|b| b.dabs.iter_mut()).for_each(dab);
    for part in new.masks.iter_mut().flat_map(|m| m.parts.iter_mut()) {
        match &mut part.shape {
            Shape::Linear { a: p0, b: p1 } => {
                for pt in [p0, p1] {
                    let [x, y] = pt;
                    mv(x, y);
                }
            }
            Shape::Radial { c, rx, ry, angle, .. } => {
                // The oval turns and stretches with the photo under it: follow its two axes.
                const FAR: f32 = 8.0;
                let (sin, cos) = angle.to_radians().sin_cos();
                let (u, v) = (step(*c, (cos * FAR, sin * FAR)), step(*c, (-sin * FAR, cos * FAR)));
                (*rx, *ry) = (*rx * u.0.hypot(u.1) / FAR, *ry * v.0.hypot(v.1) / FAR);
                let turned = u.1.atan2(u.0).to_degrees();
                // (An oval looks the same half a turn round: the nearer of the two, so that the number stays put.)
                *angle += (turned - *angle + 90.0).rem_euclid(180.0) - 90.0;
                let [x, y] = c;
                mv(x, y);
            }
            Shape::Brush { dabs } => dabs.iter_mut().for_each(dab),
            _ => {}
        }
    }
}

fn geometry_window(src: &Rgb32FImage, p: &Params, win: Option<Window>) -> Rgb32FImage {
    let mut out = reshape(src, p, win);
    // The colour profile corrects the camera or scanner itself, so it comes before everything else that reads colour.
    if let Some(pr) = &p.profile {
        pr.apply(&mut out);
    }
    out
}

/// `crop_imm(src, x, y, w, h).to_image()`, a row at a time on every core (that copies pixel by pixel on one: about
/// a tenth of a full-size render).
pub fn crop_copy(src: &Rgb32FImage, x: u32, y: u32, w: u32, h: u32) -> Rgb32FImage {
    // Clamped to the source as `crop_imm` does.
    let (sw, sh) = src.dimensions();
    let (x, y) = (x.min(sw), y.min(sh));
    let (w, h) = (w.min(sw - x), h.min(sh - y));
    let (sw, x, w) = (sw as usize, x as usize, w as usize);
    let mut out = vec![0f32; w * h as usize * 3];
    let raw = src.as_raw();
    out.par_chunks_mut((w * 3).max(1)).enumerate().for_each(|(r, row)| {
        let start = ((y as usize + r) * sw + x) * 3;
        row.copy_from_slice(&raw[start..start + w * 3]);
    });
    Rgb32FImage::from_raw(w as u32, h, out).expect("size matches")
}

fn reshape(src: &Rgb32FImage, p: &Params, win: Option<Window>) -> Rgb32FImage {
    let (fw, fh) = output_size(src.width(), src.height(), p);
    let turned;
    let src = match p.rot90 % 4 {
        0 => src,
        n => {
            turned = match n { 1 => image::imageops::rotate90(src), 2 => image::imageops::rotate180(src), _ => image::imageops::rotate270(src) };
            &turned
        }
    };
    let (w, h) = src.dimensions();
    let [cl, ct, ..] = crop_of(p);
    let [x0, y0, ow, oh] = win.unwrap_or([0, 0, fw, fh]);
    let (ow, oh) = (ow.min(fw.saturating_sub(x0)).max(1), oh.min(fh.saturating_sub(y0)).max(1));
    if Mapper::is_identity(p) {
        return crop_copy(src, (w as f32 * cl) as u32 + x0, (h as f32 * ct) as u32 + y0, ow, oh);
    }
    let m = Mapper::new(p, w, h);
    let mut out = Rgb32FImage::new(ow, oh);
    let at = resample::Place { x0, y0, dx: (w as f32 * cl).floor(), dy: (h as f32 * ct).floor() };
    if !resample::run(src, &m, &at, &mut out) {
        resample_plain(src, &m, &at, &mut out);
    }
    out
}

/// The resample one pixel after the other: what `resample` does in blocks (and is tested against, bit for bit),
/// and what still runs for a picture too large for it.
fn resample_plain(src: &Rgb32FImage, m: &Mapper, at: &resample::Place, out: &mut Rgb32FImage) {
    let (w, h) = src.dimensions();
    let ow = out.width();
    // `cubic`, with the picture's last pixels reaching `slack` further out.
    let inside = |x: f32, y: f32| !(x < -m.slack || y < -m.slack || x > (w - 1) as f32 + m.slack || y > (h - 1) as f32 + m.slack);
    let sample = |x: f32, y: f32| cubic(src, resample::hold(x, (w - 1) as f32), resample::hold(y, (h - 1) as f32));
    out.par_chunks_mut(ow as usize * 3).enumerate().for_each(|(oy, row)| {
        for ox in 0..ow as usize {
            let (x, y, sr, sb, gain) = m.map((ox as u32 + at.x0) as f32 + at.dx, (oy as u32 + at.y0) as f32 + at.dy);
            let mut v = [0.0; 3];
            if inside(x, y) {
                v = sample(x, y);
                // Lateral chromatic aberration: red and blue are sampled a little further in or out. Never out of
                // the picture, where they would leave a coloured line along its edge.
                if sr != 1.0 || sb != 1.0 {
                    v[0] = sample(m.cx + (x - m.cx) * sr, m.cy + (y - m.cy) * sr)[0];
                    v[2] = sample(m.cx + (x - m.cx) * sb, m.cy + (y - m.cy) * sb)[2];
                }
            }
            row[ox * 3..ox * 3 + 3].copy_from_slice(&v.map(|c| c * gain));
        }
    });
}

// ---------- the pipeline ----------

fn hash(x: i32, y: i32) -> f32 {
    let mut n = (x as u32).wrapping_mul(374761393) ^ (y as u32).wrapping_mul(668265263);
    n = (n ^ (n >> 13)).wrapping_mul(1274126177);
    ((n ^ (n >> 16)) & 0xffff) as f32 / 65535.0
}

/// `floor` for values well inside i32 range. Plain x86-64 has no rounding instruction, so `f32::floor` is a libm
/// call; the grain and fast-math loops call it several times a pixel.
#[inline]
fn floor_fast(x: f32) -> f32 {
    let t = x as i32 as f32;
    if t > x { t - 1.0 } else { t }
}

fn value_noise(x: f32, y: f32) -> f32 {
    let (xi, yi) = (floor_fast(x) as i32, floor_fast(y) as i32);
    let (fx, fy) = (smooth(0.0, 1.0, x - xi as f32), smooth(0.0, 1.0, y - yi as f32));
    let a = hash(xi, yi) * (1.0 - fx) + hash(xi + 1, yi) * fx;
    let b = hash(xi, yi + 1) * (1.0 - fx) + hash(xi + 1, yi + 1) * fx;
    a * (1.0 - fy) + b * fy
}

fn bump(x: f32, center: f32, width: f32) -> f32 {
    let t = (x - center) / width;
    (1.0 - t * t).max(0.0).powi(2)
}

/// What a targeted adjustment (dragging on the photo) changes: how much the picked colour belongs to each
/// tone-curve region (Shadows, Darks, Lights, Highlights) and which two mixer bands its hue lies between.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Target {
    pub tone: [f32; 4],
    pub bands: (usize, usize, f32),
    /// Grey colours have no hue, so the mixer modes leave them alone.
    pub sat: f32,
}

/// The targeted-adjustment weights for a rendered (display sRGB) colour. The strongest tone region gets 1.
pub fn target_at(rgb: [u8; 3]) -> Target {
    let e = rgb.map(|v| v as f32 / 255.0);
    let l = luma(e).clamp(0.0, 1.0);
    let mut tone = [bump(l, 0.12, 0.2), bump(l, 0.35, 0.22), bump(l, 0.62, 0.22), bump(l, 0.88, 0.2)];
    let mx = tone.iter().cloned().fold(0.0, f32::max);
    if mx > 1e-6 {
        tone = tone.map(|t| t / mx);
    }
    let (h, s, _) = rgb_to_hsv(e);
    Target { tone, bands: band_pair(h), sat: s }
}

/// Apply a targeted drag of `amount` slider units. Mode 0 moves the tone-curve regions, 1 to 3 move mixer
/// Hue, Saturation or Luminance for the picked colour's bands.
pub fn apply_target(p: &mut Params, t: &Target, mode: usize, amount: f32) {
    let step = |v: &mut f32, w: f32| *v = (*v + amount * w).clamp(-100.0, 100.0);
    if mode == 0 {
        for (v, w) in [&mut p.c_sh, &mut p.c_da, &mut p.c_li, &mut p.c_hi].into_iter().zip(t.tone) {
            step(v, w);
        }
    } else if t.sat > 0.04 {
        let (a, b, f) = t.bands;
        let k = (mode - 1).min(2);
        step(&mut p.hsl[a][k], 1.0 - f);
        step(&mut p.hsl[b][k], f);
    }
}

/// The Standard look past white: from 1 to 2 times white, the colour fades towards a blend of its direction and
/// its brightness (rawler's hue-keeping clip), so clipped and rebuilt highlights turn white smoothly instead of
/// one bright hue. Below white nothing changes, and it joins up with no step at white.
pub fn soft_white(c: [f32; 3]) -> [f32; 3] {
    let m = c[0].max(c[1]).max(c[2]);
    if m <= 1.0 {
        return c;
    }
    let e = ((c[0].max(0.0).powi(2) + c[1].max(0.0).powi(2) + c[2].max(0.0).powi(2)) / 3.0).sqrt();
    let t = (m - 1.0).min(1.0);
    [0, 1, 2].map(|k| c[k].min(1.0) * (1.0 - t) + (c[k] / m + e) / 2.0 * t)
}

/// AgX in: rotates and slightly desaturates the primaries before the curve, so very bright colours don't run to
/// pure red, green, blue, cyan, magenta or yellow (the "Notorious 6"). Rows, applied to linear sRGB.
const AGX_IN: M3 = [[0.842479062253094, 0.0784335999999992, 0.0792237451477643], [0.0423282422610123, 0.878468636469772, 0.0791661274605434], [0.0423756549057051, 0.0784336, 0.879142973793104]];
/// AgX out: undoes the rotation after the curve.
const AGX_OUT: M3 = [[1.19687900512017, -0.0980208811401368, -0.0990297440797205], [-0.0528968517574562, 1.15190312990417, -0.0989611768448433], [-0.0529716355144438, -0.0980434501171241, 1.15107367264116]];
/// The log range AgX covers, in stops around mid grey 0.18: 12.5 below, 4 above.
const AGX_MIN_EV: f32 = -12.47393;
const AGX_MAX_EV: f32 = 4.026069;

/// AgX's S-curve on the log-encoded value (Troy Sobotka's polynomial fit of the default look).
#[inline(always)]
fn agx_curve(x: f32) -> f32 {
    let (x2, x4) = (x * x, x * x * x * x);
    15.5 * x4 * x2 - 40.14 * x4 * x + 31.96 * x4 - 6.868 * x2 * x + 0.4298 * x2 + 0.1191 * x - 0.002_32
}

/// AgX tone mapping (Troy Sobotka's, as in Blender and darktable): linear scene light in, display-encoded colour
/// out (like `linear_to_srgb` gives). Primaries in, per-channel log2 encoding around mid grey, the S-curve, then
/// primaries out. Highlights several stops past white still roll off to white without a hue shift.
#[cfg(test)]
pub fn agx(c: [f32; 3]) -> [f32; 3] {
    let c = mul(&AGX_IN, c.map(|v| v.max(1e-10)));
    let c = c.map(|v| {
        let x = (v.max(1e-10).log2().clamp(AGX_MIN_EV, AGX_MAX_EV) - AGX_MIN_EV) / (AGX_MAX_EV - AGX_MIN_EV);
        agx_curve(x)
    });
    mul(&AGX_OUT, c).map(|v| v.clamp(0.0, 1.0))
}

/// Parametric tone curve (Highlights, Lights, Darks, Shadows regions) on perceptual luminance.
pub fn tone_curve(l: f32, p: &Params) -> f32 {
    let [sh, da, li, hi] = curve_amounts(p);
    l + 0.15 * (sh / 100.0 * bump(l, 0.12, 0.2) + da / 100.0 * bump(l, 0.35, 0.22) + li / 100.0 * bump(l, 0.62, 0.22) + hi / 100.0 * bump(l, 0.88, 0.2))
}

/// The tone curve's four region sliders (Shadows, Darks, Lights, Highlights) as they are applied: as set, or all
/// a little less where together they would bend the curve so far that it turned back on itself, and a brighter
/// tone came out darker than the one below it.
fn curve_amounts(p: &Params) -> [f32; 4] {
    let c = [p.c_sh, p.c_da, p.c_li, p.c_hi];
    // How fast each region falls at its steepest is 1.155 (1.05 for the two in the middle) at 100, and only two
    // regions ever overlap: far from trouble, there is nothing to look for.
    const FREE: f32 = 0.8;
    if (0..3).all(|i| (c[i].abs() + c[i + 1].abs()) * 0.01155 <= FREE) {
        return c;
    }
    let bent = |l: f32| c[0] * bump(l, 0.12, 0.2) + c[1] * bump(l, 0.35, 0.22) + c[2] * bump(l, 0.62, 0.22) + c[3] * bump(l, 0.88, 0.2);
    const STEP: f32 = 1.0 / 128.0;
    let fall = (-12..140).map(|i| (bent(i as f32 * STEP) - bent((i + 1) as f32 * STEP)) * 0.0015 / STEP).fold(0f32, f32::max);
    if fall <= FREE {
        return c;
    }
    // Past there the fall nears 1 (a flat curve) but never reaches it, so that every slider still does something
    // up to its end.
    let allowed = FREE + (1.0 - FREE) * (1.0 - (-(fall - FREE) / (1.0 - FREE)).exp()) * 0.95;
    c.map(|v| v * allowed / fall)
}

/// Where the Shadows slider fades out towards black. Lifting starts from nothing at black itself, so that black
/// stays black and the deepest shadows are opened by two stops or so, not five.
fn shadow_toe(shadows: f32) -> (f32, f32) {
    if shadows > 0.0 { (0.0, 0.18) } else { (-0.05, 0.08) }
}

/// Global tone on perceptual luminance (0..1-ish). (`tone_block` has it written out a block at a time; this is
/// what the tests compare it with.)
#[cfg(test)]
fn tone(mut l: f32, p: &Params) -> f32 {
    let bk = -p.blacks / 100.0 * 0.08;
    let wh = 1.0 - p.whites / 100.0 * 0.2;
    l = (l - bk) / (wh - bk);
    l += p.highlights / 100.0 * 0.22 * smooth(0.45, 1.0, l) * (1.0 - smooth(1.0, 1.6, l) * 0.5);
    let toe = shadow_toe(p.shadows);
    l += p.shadows / 100.0 * 0.22 * (1.0 - smooth(0.0, 0.5, l)) * smooth(toe.0, toe.1, l);
    let k = p.contrast / 100.0;
    let lc = l.clamp(0.0, 1.0);
    l += if k > 0.0 { k * (smooth(0.0, 1.0, lc) - lc) } else { k * (lc - 0.46) * 0.6 };
    tone_curve(l, p)
}

/// Render `src` (linear) to sRGB-encoded output. `scale` = this image's width / full-resolution width,
/// so pixel radii (sharpening, grain, blurs) match between preview and export.
pub fn render(src: &Rgb32FImage, p: &Params, scale: f32) -> Rgb32FImage {
    render_window(src, p, scale, None)
}

/// How far around itself a pixel of a finished render reads the photo, in pixels of the output (`full` is its
/// whole size): what a window needs around it for its edges to come out as they do in a full render. The widest
/// blurs count for as far as they still matter (at a fifth of a level or so).
fn reach(p: &Params, scale: f32, full: (u32, u32)) -> u32 {
    let long = full.0.max(full.1) as f32;
    let um = long / p.format.long_um();
    let far = |on: bool, sigma: f32| if on { sigma * 2.4 } else { 0.0 };
    let of = |p: &Params| {
        let halation = if p.hal_film { 1.53 * crate::film::HAL_SIGMA_UM * (p.hal_size / 40.0).max(0.05) * um } else { long * (0.002 + p.hal_size / 100.0 * 0.02) };
        let light = far(p.hal_amt > 0.0, halation) + far(!p.fs_stock.is_empty(), 100.0 * um);
        let tone = far(p.clarity != 0.0, long / 60.0).max(far(p.texture != 0.0, TEXTURE * scale.max(0.25))).max(far(p.dehaze != 0.0, long / 80.0));
        let sig = DetailSigmas::new(p, scale);
        let on = |on: bool, sigma: f32| if on { 3 * BoxWidth::new(sigma).reach() } else { 0 };
        let detail = on(true, sig.edge).max(on(p.nr_col > 0.0 || p.o_fringe > 0.0, sig.colour)).max(on(p.nr_lum > 0.0, sig.noise)).max(on(p.sh_amt > 0.0, sig.sharpen));
        light + tone + detail as f32
    };
    let (mut widest, mut around) = (of(p), 0f32);
    let (fw, fh, ..) = frame_of(p, full.0 as usize, full.1 as usize);
    for m in p.masks.iter().filter(|m| !m.hidden && !m.parts.is_empty() && m.opacity > 0.0) {
        widest = widest.max(of(&p.with_mask(&m.adj)));
        // The mask's own soft edge, and the place an Auto mask dab took its colour from.
        let dabs = m.parts.iter().filter_map(|part| if let Shape::Brush { dabs } = &part.shape { Some(dabs) } else { None }).flatten();
        let auto = dabs.filter(|d| d[3].abs() > 1.5).map(|d| d[2] * fw.max(fh)).fold(0f32, f32::max);
        around = around.max(auto + far(m.feather > 0.0, m.feather / 100.0 * fw.max(fh) * 0.04));
    }
    // In steps, so that a cached window isn't started afresh with every small change of a slider; and no more
    // than makes sense for a view of a screen's size.
    ((widest + around).ceil() as u32).next_multiple_of(32).min(640)
}

/// `win` with `m` pixels more on every side, as far as the output goes.
fn widen([x, y, w, h]: Window, m: u32, full: (u32, u32)) -> Window {
    let (x0, y0) = (x.saturating_sub(m), y.saturating_sub(m));
    [x0, y0, (x + w + m).min(full.0).max(x0 + 1) - x0, (y + h + m).min(full.1).max(y0 + 1) - y0]
}

/// `win` out of a render of the wider window `wide`.
fn cut(img: &Rgb32FImage, win: Window, wide: Window) -> Rgb32FImage {
    let (x, y) = (win[0] - wide[0], win[1] - wide[1]);
    crop_copy(img, x.min(img.width() - 1), y.min(img.height() - 1), win[2].max(1), win[3].max(1))
}

/// Render only `win` of the output (1:1 zoom). Everything that depends on position (vignettes, filters,
/// grain, blur sizes) uses the whole output's coordinates, and what the effects read around the window is
/// rendered with it, so the window matches the same part of a full render.
/// A negative needs `p.neg.base` and `levels` set, since a window alone can't be analysed.
pub fn render_window(src: &Rgb32FImage, p: &Params, scale: f32, win: Option<Window>) -> Rgb32FImage {
    // Old-style filters and brushes (settings from an older version) render as the masks they become.
    let migrated;
    let p = if p.grads.is_empty() && p.brushes.is_empty() {
        p
    } else {
        let mut q = p.clone();
        q.migrate();
        migrated = q;
        &migrated
    };
    let (full_w, full_h) = output_size(src.width(), src.height(), p);
    let asked = win;
    let win = win.map(|v| widen(v, reach(p, scale, (full_w, full_h)), (full_w, full_h)));
    let (x0, y0) = win.map_or((0, 0), |v| (v[0] as usize, v[1] as usize));
    // before inversion: dust on a scan is healed on the negative
    let mut base = heal_window(src, p, win, (full_w, full_h));
    if p.neg.enabled {
        negative::convert(&mut base, &p.neg);
    }
    let masks: Vec<&Mask> = p.masks.iter().filter(|m| !m.hidden && !m.parts.is_empty() && m.opacity > 0.0).collect();
    let mut img = finish(if masks.is_empty() { std::mem::take(&mut base) } else { base.clone() }, p, scale, (full_w, full_h), (x0, y0));
    // Each mask: the photo rendered with the mask's settings, blended in where the mask is on.
    if !masks.is_empty() {
        let global = img.clone();
        for m in masks {
            let wts = mask_weights(m, p, &global, (full_w, full_h), (x0, y0));
            if wts.iter().all(|v| *v <= 0.0) {
                continue;
            }
            let alt = finish(base.clone(), &p.with_mask(&m.adj), scale, (full_w, full_h), (x0, y0));
            px3_mut(&mut img).par_iter_mut().zip(px3(&alt).par_iter()).zip(wts.par_iter()).for_each(|((o, a), w)| {
                for k in 0..3 {
                    o[k] += (a[k] - o[k]) * w;
                }
            });
        }
    }
    match (asked, win) {
        (Some(asked), Some(win)) => cut(&img, asked, win),
        _ => add_border(img, &p.border),
    }
}

// ---------- stage cache (interactive renders) ----------

/// The settings each stage of a render depends on, as the settings themselves with everything reset that
/// the stage and those before it don't read. Written by taking away what is known not to matter, so a setting
/// added later counts for every stage (a slower render, never a stale one) until it is sorted in here.
struct StageKeys {
    /// Geometry, lens and colour profile, healing.
    base: Params,
    /// + the negative conversion.
    neg: Params,
    /// + white balance, exposure, camera curve and profile, calibration, black and white, halation.
    lin: Params,
    /// + tone, colour, effects.
    tone: Params,
    /// + detail: everything a render reads.
    out: Params,
}

impl Params {
    fn stage_keys(&self) -> StageKeys {
        let d = Params::default();
        // What no render reads (library details, snapshots, AI denoise and infrared cleaning, which change the
        // source itself), and what `render_cached` handles outside the stages (masks, the border).
        let out = Params {
            rating: 0, flag: 0, label: 0, keywords: vec![], title: String::new(), caption: String::new(), gps: None, snapshots: vec![],
            ai_nr: d.ai_nr, ir_clean: d.ir_clean, process: d.process, strip_frame: false,
            masks: vec![], grads: vec![], brushes: vec![], border: Border::default(),
            ..self.clone()
        };
        let tone = Params { sh_amt: d.sh_amt, sh_rad: d.sh_rad, sh_det: d.sh_det, sh_mask: d.sh_mask, nr_lum: d.nr_lum, nr_det: d.nr_det, nr_col: d.nr_col, o_fringe: d.o_fringe, ..out.clone() };
        let lin = Params {
            contrast: d.contrast, highlights: d.highlights, shadows: d.shadows, whites: d.whites, blacks: d.blacks,
            texture: d.texture, clarity: d.clarity, dehaze: d.dehaze, vibrance: d.vibrance, saturation: d.saturation,
            c_hi: d.c_hi, c_li: d.c_li, c_da: d.c_da, c_sh: d.c_sh, hsl: d.hsl, agx: d.agx, grade: d.grade, g_blend: d.g_blend, g_bal: d.g_bal,
            vig: d.vig, vig_mid: d.vig_mid, vig_round: d.vig_round, vig_fea: d.vig_fea, vig_hi: d.vig_hi,
            gr_amt: d.gr_amt, gr_size: d.gr_size, gr_rough: d.gr_rough, gr_hi: d.gr_hi, gr_type: d.gr_type, gr_color: d.gr_color,
            curves: Default::default(), curve_lum: d.curve_lum, lut: String::new(), lut_amt: d.lut_amt,
            ..tone.clone()
        };
        let neg = Params {
            temp: d.temp, tint: d.tint, exposure: d.exposure, cam_curve: vec![], dcp: String::new(), dcp_tone: d.dcp_tone,
            cal: d.cal, cal_sh: d.cal_sh, o_vig: d.o_vig, bw: d.bw, bw_mix: d.bw_mix, bw_sens: d.bw_sens,
            fs_stock: String::new(), fs_print: String::new(), fs_dir: d.fs_dir, fs_scatter: d.fs_scatter,
            hal_amt: d.hal_amt, hal_size: d.hal_size, hal_thr: d.hal_thr, hal_film: d.hal_film, hal_remjet: d.hal_remjet,
            ..lin.clone()
        };
        // The linear stage reads `neg.enabled` (no camera curve or profile on a negative), so `lin` keeps it.
        let base = Params { neg: NegParams::default(), ..neg.clone() };
        StageKeys { base, neg, lin, tone, out }
    }
}

/// What makes a mask's weights: its shapes and edges, the crop they are placed against, where the render sits,
/// and (for shapes that read the picture) which finished global render they were read from.
#[derive(PartialEq)]
struct WeightsKey {
    parts: Vec<MaskPart>,
    feather: f32,
    opacity: f32,
    invert: bool,
    crop: [f32; 4],
    at: Place,
    shown: u64,
}

/// One set of settings (the photo's own, or the photo's with a mask's added) through the three stages of `finish`.
#[derive(Default)]
struct Slot {
    lin: Option<(Params, Rgb32FImage)>,
    aux: Aux,
    tone: Option<(Params, Rgb32FImage)>,
    out: Option<((Params, bool), Rgb32FImage)>,
}

impl Slot {
    fn bytes(&self) -> usize {
        let img = |i: &Rgb32FImage| i.len() * 4;
        self.lin.as_ref().map_or(0, |l| img(&l.1)) + self.aux.bytes() + self.tone.as_ref().map_or(0, |t| img(&t.1)) + self.out.as_ref().map_or(0, |o| img(&o.1))
    }
}

/// How many times each stage ran in the last `render_cached` (for tests and the benchmark).
#[derive(Default, Clone, Copy, PartialEq, Debug)]
pub struct Ran {
    pub base: u32,
    pub neg: u32,
    pub lin: u32,
    pub tone: u32,
    pub detail: u32,
    pub weights: u32,
}

/// Results of a render's stages, kept between renders of the same picture so the next one redoes only the
/// stages after the first whose settings changed: dragging Sharpening reruns the detail stage alone, Contrast the
/// tone stage and detail, Exposure everything after the geometry. The picture a cached render makes is the
/// same, bit for bit, as `render_window`'s: every stage runs the same code on a copy of the stage before.
///
/// Costs memory (up to seven copies of the picture per set of settings), so it is for the preview sizes and the
/// 1:1 window, not for exports.
#[derive(Default)]
pub struct Cache {
    /// The picture the stages were made from, its scale and window. Holding the picture keeps its address from
    /// being reused by another one while this cache could mistake it.
    src: Option<(std::sync::Arc<Rgb32FImage>, u32, Option<Window>)>,
    base: Option<(Params, Rgb32FImage)>,
    neg: Option<(Params, Rgb32FImage)>,
    /// The photo's own settings, then one per mask that shows.
    slots: Vec<Slot>,
    weights: Vec<Option<(WeightsKey, Vec<f32>)>>,
    /// The photo with its masks blended in, and with its border (or cut back to the window asked for): only when
    /// there are any.
    blend: Option<Rgb32FImage>,
    bordered: Option<Rgb32FImage>,
    /// Counts the finished global renders, for mask shapes that read the picture.
    shown: u64,
    /// Buffers of the stages of the picture before this one, for this one's stages.
    spare: Vec<Vec<f32>>,
    pub ran: Ran,
}

/// Most buffers a cache keeps from the picture before.
const CACHE_SPARES: usize = 8;

/// Most memory a cache keeps for masks' in-between stages (their finished pictures are always kept).
const CACHE_MASK_BUDGET: usize = 384 << 20;

/// A copy of `from` in the buffer `old` held, or else in a spare one. Their memory is already mapped: a fresh
/// buffer this size costs more in page faults than the copy itself. Copied on every core.
fn copy_reusing<K>(old: Option<(K, Rgb32FImage)>, from: &Rgb32FImage, spare: &mut Vec<Vec<f32>>) -> Rgb32FImage {
    let n = from.as_raw().len();
    let mut buf = match old {
        Some((_, i)) => i.into_raw(),
        None => spare.pop().unwrap_or_default(),
    };
    if buf.capacity() < n {
        buf = vec![0.0; n];
    } else {
        buf.resize(n, 0.0);
    }
    buf.par_chunks_mut(1 << 16).zip(from.par_chunks(1 << 16)).for_each(|(o, s)| o.copy_from_slice(s));
    Rgb32FImage::from_raw(from.width(), from.height(), buf).expect("sized for it above")
}

impl Cache {
    /// Forget everything (and free it): for when the photo is closed.
    pub fn clear(&mut self) {
        *self = Cache::default();
    }

    /// Forget everything, keeping the stages' buffers for the next picture's.
    pub fn recycle(&mut self) {
        let mut spare = std::mem::take(&mut self.spare);
        let stages = self.slots.drain(..).flat_map(|s| [s.lin.map(|l| l.1), s.tone.map(|t| t.1), s.out.map(|o| o.1)]);
        let rest = [self.neg.take().map(|n| n.1), self.blend.take(), self.base.take().map(|b| b.1)];
        for img in stages.chain(rest).flatten() {
            if spare.len() < CACHE_SPARES {
                spare.push(img.into_raw());
            }
        }
        *self = Cache { spare, ..Cache::default() };
    }

    /// Memory held, in bytes.
    pub fn bytes(&self) -> usize {
        let img = |i: &Rgb32FImage| i.len() * 4;
        self.base.as_ref().map_or(0, |b| img(&b.1)) + self.neg.as_ref().map_or(0, |b| img(&b.1)) + self.slots.iter().map(Slot::bytes).sum::<usize>()
            + self.weights.iter().flatten().map(|w| w.1.len() * 4).sum::<usize>() + self.blend.as_ref().map_or(0, img) + self.bordered.as_ref().map_or(0, img)
    }
}

/// `finish` for one set of settings, starting from the first stage whose settings differ from what `slot`
/// holds. `input` is the picture after geometry and the negative conversion. True when the result is new.
fn finish_cached(slot: &mut Slot, input: &Rgb32FImage, p: &Params, k: &StageKeys, at: Place, keep_gamut: bool, spare: &mut Vec<Vec<f32>>, ran: &mut Ran) -> bool {
    if slot.out.as_ref().is_some_and(|o| o.0.0 == k.out && o.0.1 == keep_gamut && o.1.dimensions() == input.dimensions()) {
        return false;
    }
    if !slot.tone.as_ref().is_some_and(|t| t.0 == k.tone) {
        if !slot.lin.as_ref().is_some_and(|l| l.0 == k.lin) {
            let mut img = copy_reusing(slot.lin.take(), input, spare);
            slot.aux = Aux::default();
            linear_stage(&mut img, p, at);
            slot.lin = Some((k.lin.clone(), img));
            ran.lin += 1;
        }
        let lin = &slot.lin.as_ref().expect("made above").1;
        slot.aux.fill(lin, p, at);
        let mut img = copy_reusing(slot.tone.take(), lin, spare);
        tone_stage(&mut img, &slot.aux, p, at);
        slot.tone = Some((k.tone.clone(), img));
        ran.tone += 1;
    }
    let mut img = copy_reusing(slot.out.take(), &slot.tone.as_ref().expect("made above").1, spare);
    detail_stage(&mut img, p, at.scale, keep_gamut);
    slot.out = Some(((k.out.clone(), keep_gamut), img));
    ran.detail += 1;
    true
}

/// `render_window`, keeping each stage's result in `cache` and starting from the first stage that the change
/// since the last call touches. The same picture as `render_window(src, p, scale, win)`, bit for bit. The
/// result stays in the cache: copy it to change it.
pub fn render_cached<'c>(src: &std::sync::Arc<Rgb32FImage>, p: &Params, scale: f32, win: Option<Window>, cache: &'c mut Cache) -> &'c Rgb32FImage {
    let migrated;
    let p = if p.grads.is_empty() && p.brushes.is_empty() {
        p
    } else {
        let mut q = p.clone();
        q.migrate();
        migrated = q;
        &migrated
    };
    let (full_w, full_h) = output_size(src.width(), src.height(), p);
    let asked = win;
    let win = win.map(|v| widen(v, reach(p, scale, (full_w, full_h)), (full_w, full_h)));
    if !cache.src.as_ref().is_some_and(|(s, sc, w)| std::sync::Arc::ptr_eq(s, src) && *sc == scale.to_bits() && *w == win) {
        cache.recycle();
        cache.src = Some((src.clone(), scale.to_bits(), win));
    }
    let mut ran = Ran::default();
    let at = Place { scale, full: (full_w, full_h), off: win.map_or((0, 0), |v| (v[0] as usize, v[1] as usize)) };
    let keep_gamut = KEEP_GAMUT.with(|k| k.get());
    let keys = p.stage_keys();
    let Cache { base, neg, slots, weights, blend, bordered, shown, spare, .. } = cache;
    if !base.as_ref().is_some_and(|b| b.0 == keys.base) {
        *base = None;
        *base = Some((keys.base.clone(), heal_window(src, p, win, (full_w, full_h))));
        ran.base += 1;
    }
    let geo = &base.as_ref().expect("made above").1;
    let input = if p.neg.enabled {
        if !neg.as_ref().is_some_and(|n| n.0 == keys.neg) {
            let mut img = copy_reusing(neg.take(), geo, spare);
            negative::convert(&mut img, &p.neg);
            *neg = Some((keys.neg.clone(), img));
            ran.neg += 1;
        }
        &neg.as_ref().expect("made above").1
    } else {
        *neg = None;
        geo
    };
    let masks: Vec<&Mask> = p.masks.iter().filter(|m| !m.hidden && !m.parts.is_empty() && m.opacity > 0.0).collect();
    slots.resize_with(1 + masks.len(), Slot::default);
    weights.resize_with(masks.len(), || None);
    if finish_cached(&mut slots[0], input, p, &keys, at, keep_gamut, spare, &mut ran) {
        *shown += 1;
    }
    let (first, rest) = slots.split_at_mut(1);
    let global = &first[0].out.as_ref().expect("finished above").1;
    let mut result = global;
    if masks.is_empty() {
        *blend = None;
    } else {
        // Each mask: the photo rendered with the mask's settings, blended in where the mask is on.
        let mut img = copy_reusing(blend.take().map(|b| ((), b)), global, spare);
        for (i, m) in masks.iter().enumerate() {
            let reads_shown = m.parts.iter().any(|part| match &part.shape {
                Shape::Luminance { .. } | Shape::Color { .. } => true,
                Shape::Brush { dabs } => dabs.iter().any(|d| d[3].abs() > 1.5),
                _ => false,
            });
            let wk = WeightsKey { parts: m.parts.clone(), feather: m.feather, opacity: m.opacity, invert: m.invert, crop: crop_of(p), at, shown: if reads_shown { *shown } else { 0 } };
            if !weights[i].as_ref().is_some_and(|w| w.0 == wk && w.1.len() == global.len() / 3) {
                weights[i] = None;
                weights[i] = Some((wk, mask_weights(m, p, global, (full_w, full_h), at.off)));
                ran.weights += 1;
            }
            let wts = &weights[i].as_ref().expect("made above").1;
            if wts.iter().all(|v| *v <= 0.0) {
                continue;
            }
            let q = p.with_mask(&m.adj);
            finish_cached(&mut rest[i], input, &q, &q.stage_keys(), at, keep_gamut, spare, &mut ran);
            let alt = &rest[i].out.as_ref().expect("finished above").1;
            px3_mut(&mut img).par_iter_mut().zip(px3(alt).par_iter()).zip(wts.par_iter()).for_each(|((o, a), w)| {
                for k in 0..3 {
                    o[k] += (a[k] - o[k]) * w;
                }
            });
        }
        *blend = Some(img);
        result = blend.as_ref().expect("set above");
        // Masks' in-between stages are the first to go when the cache grows large; their finished pictures stay.
        let mut held: usize = rest.iter().map(Slot::bytes).sum();
        for s in rest.iter_mut().rev() {
            if held <= CACHE_MASK_BUDGET {
                break;
            }
            let before = s.bytes();
            (s.lin, s.tone, s.aux) = (None, None, Aux::default());
            held -= before - s.bytes();
        }
    }
    let b = &p.border;
    if let (Some(asked), Some(win)) = (asked, win) {
        *bordered = (asked != win).then(|| cut(result, asked, win));
        result = bordered.as_ref().unwrap_or(result);
    } else if !(b.width <= 0.0 && b.aspect <= 0.0 && b.caption.trim().is_empty()) {
        *bordered = Some(add_border(result.clone(), b));
        result = bordered.as_ref().expect("set above");
    } else {
        *bordered = None;
    }
    cache.ran = ran;
    result
}

/// How strongly mask `m` applies at each pixel of a render (0–1), given that render's global result `shown`
/// (display values; luminance and colour ranges are read from it). `full` is the whole output's size and
/// `off` where this render sits in it.
pub fn mask_weights(m: &Mask, p: &Params, shown: &Rgb32FImage, full: (u32, u32), off: (usize, usize)) -> Vec<f32> {
    let (w, h) = (shown.width() as usize, shown.height() as usize);
    let (fw, fh, ox, oy) = frame_of(p, full.0 as usize, full.1 as usize);
    let (x0, y0) = (off.0 as f32, off.1 as f32);
    let long = fw.max(fh);
    let to_px = |f: [f32; 2]| [f[0] * fw - ox - x0, f[1] * fh - oy - y0];
    let mut acc: Vec<f32> = vec![0.0; w * h];
    for (k, part) in m.parts.iter().enumerate() {
        let mut v: Vec<f32> = vec![0.0; w * h];
        match &part.shape {
            Shape::Linear { a, b } => {
                let (a, b) = (to_px(*a), to_px(*b));
                let d = [b[0] - a[0], b[1] - a[1]];
                let l2 = (d[0] * d[0] + d[1] * d[1]).max(1.0);
                v.par_chunks_mut(w).enumerate().for_each(|(y, row)| for (x, o) in row.iter_mut().enumerate() {
                    let t = ((x as f32 - a[0]) * d[0] + (y as f32 - a[1]) * d[1]) / l2;
                    *o = 1.0 - smooth(0.0, 1.0, t);
                });
            }
            Shape::Radial { c, rx, ry, angle, feather } => {
                let c = to_px(*c);
                let (rx, ry) = ((rx * long).max(1.0), (ry * long).max(1.0));
                let (sn, cs) = angle.to_radians().sin_cos();
                let inner = 1.0 - (feather / 100.0).clamp(0.01, 1.0);
                v.par_chunks_mut(w).enumerate().for_each(|(y, row)| for (x, o) in row.iter_mut().enumerate() {
                    let (dx, dy) = (x as f32 - c[0], y as f32 - c[1]);
                    let (u, q) = (dx * cs + dy * sn, -dx * sn + dy * cs);
                    let d = ((u / rx).powi(2) + (q / ry).powi(2)).sqrt();
                    *o = 1.0 - smooth(inner, 1.0, d);
                });
            }
            Shape::Brush { dabs } => {
                // An Auto mask dab (|d[3]| = 2) only covers colours close to the one at its centre.
                let shown_px = px3(shown);
                let at = |x: f32, y: f32| shown_px[(y.clamp(0.0, (h - 1) as f32) as usize) * w + x.clamp(0.0, (w - 1) as f32) as usize];
                let dabs: Vec<_> = dabs.iter().map(|d| {
                    let c = to_px([d[0], d[1]]);
                    let auto = (d[3].abs() > 1.5).then(|| at(c[0], c[1]));
                    (c[0], c[1], (d[2] * long).max(1.0), d[3] > 0.0, auto)
                }).collect();
                v.par_chunks_mut(w).enumerate().for_each(|(y, row)| {
                    let yf = y as f32;
                    for &(tx, ty, r, add, auto) in &dabs {
                        let dy2 = (yf - ty).powi(2);
                        if dy2 >= r * r {
                            continue;
                        }
                        let (xa, xb) = ((tx - r).floor().max(0.0) as usize, ((tx + r).ceil().max(0.0) as usize).min(w));
                        for (x, o) in row.iter_mut().enumerate().take(xb).skip(xa) {
                            let mut a = 1.0 - smooth(0.4 * r, r, ((x as f32 - tx).powi(2) + dy2).sqrt());
                            if let Some(c0) = auto {
                                let c = shown_px[y * w + x];
                                let d = ((c[0] - c0[0]).powi(2) + (c[1] - c0[1]).powi(2) + (c[2] - c0[2]).powi(2)).sqrt();
                                a *= 1.0 - smooth(0.05, 0.14, d);
                            }
                            *o = if add { o.max(a) } else { *o * (1.0 - a) };
                        }
                    }
                });
            }
            Shape::Luminance { lo, hi, soft } => {
                let s = soft.max(0.001);
                v.par_iter_mut().zip(px3(shown).par_iter()).for_each(|(o, c)| {
                    let l = luma(*c);
                    *o = smooth(lo - s, *lo, l) * (1.0 - smooth(*hi, hi + s, l));
                });
            }
            Shape::Color { rgb, range } => {
                // Distance in a simple opponent space: mostly hue and colourfulness, a little brightness.
                let opp = |c: [f32; 3]| [c[0] - c[1], (c[0] + c[1]) * 0.5 - c[2], luma(c) * 0.5];
                let t = opp(*rgb);
                let r = 0.02 + range / 100.0 * 0.35;
                v.par_iter_mut().zip(px3(shown).par_iter()).for_each(|(o, c)| {
                    let q = opp(*c);
                    let d = ((q[0] - t[0]).powi(2) + (q[1] - t[1]).powi(2) + (q[2] - t[2]).powi(2)).sqrt();
                    *o = 1.0 - smooth(r * 0.5, r, d);
                });
            }
            Shape::All => v.iter_mut().for_each(|o| *o = 1.0),
        }
        if part.invert {
            v.iter_mut().for_each(|o| *o = 1.0 - *o);
        }
        match (k, part.op) {
            (0, MaskOp::Add) | (0, MaskOp::Intersect) => acc = v,
            (0, MaskOp::Subtract) => {}
            (_, MaskOp::Add) => acc.par_iter_mut().zip(&v).for_each(|(a, b)| *a = a.max(*b)),
            (_, MaskOp::Subtract) => acc.par_iter_mut().zip(&v).for_each(|(a, b)| *a *= 1.0 - b),
            (_, MaskOp::Intersect) => acc.par_iter_mut().zip(&v).for_each(|(a, b)| *a *= b),
        }
    }
    if m.feather > 0.0 {
        acc = blur_exact(&acc, w, h, m.feather / 100.0 * long * 0.04);
    }
    let k = (m.opacity / 100.0).clamp(0.0, 1.0);
    acc.par_iter_mut().for_each(|a| *a = if m.invert { 1.0 - *a } else { *a }.clamp(0.0, 1.0) * k);
    acc
}

/// The camera curve alone, in place (for the unedited "Before" picture).
pub fn apply_cam_curve(img: &mut Rgb32FImage, cc: &[[f32; 2]]) {
    if cc.len() >= 2 {
        linear_block::cam_only(img, cc);
    }
}

/// How much the camera curve brightens a pixel of linear brightness `y` (a gain, so colours keep their ratios).
/// Linear between the curve's points; above the last one the last gain holds.
fn cam_gain(cc: &[[f32; 2]], y: f32) -> f32 {
    if y <= cc[0][0] {
        return cc[0][1] / cc[0][0];
    }
    let i = cc.partition_point(|q| q[0] < y);
    if i >= cc.len() {
        let l = cc[cc.len() - 1];
        return l[1] / l[0];
    }
    let (a, b) = (cc[i - 1], cc[i]);
    (a[1] + (b[1] - a[1]) * (y - a[0]) / (b[0] - a[0])) / y
}

/// Where a render sits in the whole output: this image's scale (its width / the full-resolution width), the
/// whole output's size, and this image's place in it (they differ from the image's own only for a 1:1 window).
#[derive(Clone, Copy, PartialEq)]
struct Place {
    scale: f32,
    full: (u32, u32),
    off: (usize, usize),
}

/// Everything after geometry and negative conversion, for one set of settings: tone, colour, effects, detail.
/// Three stages, each reading only the one before, so a cached render (`render_cached`) can start from the
/// first whose settings changed.
fn finish(mut img: Rgb32FImage, p: &Params, scale: f32, full: (u32, u32), off: (usize, usize)) -> Rgb32FImage {
    let at = Place { scale, full, off };
    linear_stage(&mut img, p, at);
    let mut aux = Aux::default();
    aux.fill(&img, p, at);
    tone_stage(&mut img, &aux, p, at);
    detail_stage(&mut img, p, scale, KEEP_GAMUT.with(|k| k.get()));
    img
}

/// Stage 1, on linear light: white balance, exposure, the camera's curve and profile, calibration, manual lens
/// vignetting and black and white, then halation.
fn linear_stage(img: &mut Rgb32FImage, p: &Params, at: Place) {
    let ((full_w, full_h), (x0, y0)) = (at.full, at.off);
    let (w, h) = (img.width() as usize, img.height() as usize);
    let (big_w, big_h) = (full_w as f32, full_h as f32);
    let img: &mut [f32] = img;

    // Linear stage: white balance, calibration, exposure, manual lens vignetting.
    let ev = 2f32.powf(p.exposure);
    let gains = wb_gains(p.temp, p.tint).map(|g| g * ev);
    let mut cal = calibration_matrix(p);
    // Positions are in whole-output pixels: the vignetting is centred on the full render.
    let (cx, cy) = (big_w / 2.0, big_h / 2.0);
    let r2max = cx * cx + cy * cy;
    let mut cal_on = p.cal.iter().flatten().any(|v| *v != 0.0);
    // A black-and-white film's spectral sensitivity: scale each channel so that the grey the B&W step takes
    // (Rec. 709 luminance) comes out as the film's own weighting. The colour filters of the B&W mix then act
    // on what the film sees: a red filter does little on orthochromatic film, which is blind to red anyway.
    if let Some(wt) = p.bw.then(|| p.bw_sens.weights()).flatten() {
        let k = [wt[0] / 0.2126, wt[1] / 0.7152, wt[2] / 0.0722];
        cal = std::array::from_fn(|i| std::array::from_fn(|j| cal[i][j] * k[i]));
        cal_on = true;
    }
    let dcp = (!p.neg.enabled && !p.dcp.is_empty()).then(|| crate::dcp::load(&p.dcp)).flatten();
    let dcp_tone = p.dcp_tone && dcp.as_ref().is_some_and(|d| d.has_tone());
    // The profile's own tone curve, when asked for, takes the place of the camera curve.
    let cam = (!p.neg.enabled && !dcp_tone && p.cam_curve.len() >= 2).then_some(p.cam_curve.as_slice());
    linear_block::run(img, &linear_block::LinearArgs { p, w, off: (x0, y0), gains, cal, cal_on, dcp, dcp_tone, cam, centre: (cx, cy), r2max });

    // Halation: highlights above the threshold, blurred wide and added back as a red-orange glow.
    if p.hal_amt > 0.0 && p.hal_film {
        crate::film::halation(img, w, h, big_w.max(big_h), p);
    } else if p.hal_amt > 0.0 {
        let build = Build::best();
        let t = 0.15 + p.hal_thr / 100.0 * 0.85;
        let hi = wide::over_plane(img, t, build);
        let sigma = big_w.max(big_h) * (0.002 + p.hal_size / 100.0 * 0.02);
        let (near, far) = (blur_exact(&hi, w, h, sigma * 0.4), blur_exact(&hi, w, h, sigma));
        let k = p.hal_amt / 100.0 * 3.0;
        wide::add_glow(img, &near, &far, k, build);
    }

    // A film stock from its datasheets: exposure through its spectral sensitivities, scatter, development
    // with DIR couplers, and the print.
    crate::spectral::develop(img, w, h, big_w.max(big_h), p);
}

/// The blurred planes the tone stage reads, made from the linear stage's result: perceptual luminance and its
/// wide and narrow blurs (Clarity, Texture), and the blurred dark channel (Dehaze).
#[derive(Default)]
struct Aux {
    lp: Option<Vec<f32>>,
    big: Option<Vec<f32>>,
    small: Option<Vec<f32>>,
    haze: Option<Vec<f32>>,
}

/// How wide Texture reaches in the full picture, in pixels: what a box of four pixels either side is.
const TEXTURE: f32 = 4.472136;

impl Aux {
    /// Make what `p` needs and isn't here yet (only computed when used). What is here already was made from
    /// the same `img`: the planes depend on which of the three settings are on, not on their amounts.
    fn fill(&mut self, img: &Rgb32FImage, p: &Params, at: Place) {
        let (w, h) = (img.width() as usize, img.height() as usize);
        let (big_w, big_h) = (at.full.0 as f32, at.full.1 as f32);
        let scale = at.scale;
        let build = tone_block::Build::best();
        if (p.clarity != 0.0 || p.texture != 0.0) && self.lp.is_none() {
            self.lp = Some(wide::bright_plane(img, build));
        }
        if p.clarity != 0.0 && self.big.is_none() {
            self.big = Some(blur_exact(self.lp.as_deref().unwrap_or(&[]), w, h, big_w.max(big_h) / 60.0));
        }
        if p.texture != 0.0 && self.small.is_none() {
            self.small = Some(blur_exact(self.lp.as_deref().unwrap_or(&[]), w, h, TEXTURE * scale.max(0.25)));
        }
        if p.dehaze != 0.0 && self.haze.is_none() {
            // The blur of the dark channel (the least of red, green and blue). A wide one is made from a small
            // copy, and that is averaged straight from the picture.
            let sigma = big_w.max(big_h) / 80.0;
            self.haze = Some(if blur_is_wide(sigma, w, h) {
                blur_from_small(&wide::shrink_dark(img, w, h, (sigma / 4.0) as usize, build), w, h, sigma, BoxWidth::new)
            } else {
                blur_full(&wide::dark_plane(img, build), w, h, BoxWidth::new(sigma))
            });
        }
    }

    fn bytes(&self) -> usize {
        [&self.lp, &self.big, &self.small, &self.haze].into_iter().flatten().map(|v| v.len() * 4).sum()
    }
}

/// What the tone stage works out from the settings before it touches a pixel: the same for the CPU, the GPU
/// and (in the tests) the plain per-pixel reference.
struct ToneArgs<'a> {
    p: &'a Params,
    w: usize,
    /// Where this picture starts in the whole output, and the whole output's size.
    off: (usize, usize),
    full: (f32, f32),
    lp: &'a [f32],
    big: Option<&'a [f32]>,
    small: Option<&'a [f32]>,
    haze: Option<&'a [f32]>,
    curves: Option<[[f32; 256]; 4]>,
    lut: Option<std::sync::Arc<Lut>>,
    g_exp: f32,
    mid: f32,
    grade_cols: Vec<[f32; 3]>,
    tone_on: bool,
    sat_on: bool,
    mixer_on: bool,
    grade_on: bool,
    grain_px: f32,
    classic_gr: f32,
}

/// How much of the classic grain is left in a picture at `scale`: grains smaller than a pixel average out within
/// it. Measured on full-size pictures made smaller, so that the preview and a small export have as much grain as
/// the full one seen at their size. (`film::grain` does the same for the film layers' grain.)
fn grain_left(p: &Params, scale: f32) -> f32 {
    if scale >= 1.0 {
        return 1.0;
    }
    let left = |cell: f32| { let x = 0.83 * cell; x / (1.0 + x * x).sqrt() };
    let cell = 1.0 + p.gr_size / 25.0;
    left(cell * scale.max(0.05)) / left(cell).powf(scale)
}

impl<'a> ToneArgs<'a> {
    fn new(aux: &'a Aux, p: &'a Params, at: Place, w: usize) -> Self {
        let ((full_w, full_h), scale) = (at.full, at.scale);
        // A plane left from when its setting was on is not used once it is off.
        let lp: &[f32] = if p.clarity != 0.0 || p.texture != 0.0 { aux.lp.as_deref().unwrap_or(&[]) } else { &[] };
        let big: Option<&[f32]> = if p.clarity != 0.0 { aux.big.as_deref() } else { None };
        let small: Option<&[f32]> = if p.texture != 0.0 { aux.small.as_deref() } else { None };
        let haze: Option<&[f32]> = if p.dehaze != 0.0 { aux.haze.as_deref() } else { None };
        let grade_cols: Vec<[f32; 3]> = p.grade.iter().map(|g| {
            let c = hsv_to_rgb(g[0], 1.0, 1.0);
            let m = luma(c);
            c.map(|v| (v - m) * g[1] / 100.0 * 0.25)
        }).collect();
        ToneArgs {
            p,
            w,
            off: at.off,
            full: (full_w as f32, full_h as f32),
            lp,
            big,
            small,
            haze,
            curves: curve_tables(p),
            lut: (!p.lut.is_empty() && p.lut_amt > 0.0).then(|| load_cube(&p.lut)).flatten(),
            g_exp: 2.0 - p.g_blend / 100.0 * 1.5,
            mid: 0.5 - p.g_bal / 250.0,
            grade_cols,
            tone_on: big.is_some() || small.is_some() || [p.blacks, p.whites, p.highlights, p.shadows, p.contrast, p.c_sh, p.c_da, p.c_li, p.c_hi].iter().any(|v| *v != 0.0),
            sat_on: p.saturation != 0.0 || p.vibrance != 0.0 || p.dehaze != 0.0,
            mixer_on: p.hsl.iter().flatten().any(|v| *v != 0.0),
            grade_on: p.grade.iter().any(|g| g[1] != 0.0 || g[2] != 0.0),
            grain_px: (1.0 + p.gr_size / 25.0) * scale.max(0.05),
            // Film-layer grain is its own pass after this stage (`film::grain`).
            classic_gr: if p.gr_type == crate::film::GrainType::Classic { p.gr_amt * grain_left(p, scale) } else { 0.0 },
        }
    }
}

/// Stage 2: tone, local contrast, colour, the display encode, curves, mixer, grading, LUT, vignette and grain,
/// from linear light to display values. `aux` was filled for `p` from this same `img`.
fn tone_stage(img: &mut Rgb32FImage, aux: &Aux, p: &Params, at: Place) {
    let (w, h) = (img.width() as usize, img.height() as usize);
    let a = ToneArgs::new(aux, p, at, w);
    let ((x0, y0), (big_w, big_h)) = (a.off, a.full);
    let img: &mut [f32] = img;

    // The same stage on the GPU when there is one (LUTs stay on the CPU).
    let on_gpu = a.lut.is_none() && w * h >= crate::gpu::MIN_PIXELS && {
        let (cx, cy) = (big_w / 2.0, big_h / 2.0);
        let (lp, big, small, haze) = (a.lp, a.big, a.small, a.haze);
        let mut prm = vec![0f32; 128 + 4 * 256];
        let flag = |b: bool| if b { 1.0 } else { 0.0 };
        prm[2] = x0 as f32;
        prm[4..8].copy_from_slice(&[cx, cy, big_w, big_h]);
        prm[8..33].copy_from_slice(&[
            flag(haze.is_some()), p.dehaze, flag(a.tone_on), flag(big.is_some()), p.clarity, flag(small.is_some()), p.texture,
            flag(a.sat_on), p.saturation, p.vibrance, flag(a.curves.is_some()), flag(p.curve_lum), flag(a.mixer_on), flag(a.grade_on), a.mid, a.g_exp,
            p.vig, p.vig_round / 100.0, p.vig_mid, p.vig_fea, p.vig_hi, a.classic_gr, a.grain_px, p.gr_rough, p.gr_hi,
        ]);
        let [c_sh, c_da, c_li, c_hi] = curve_amounts(p);
        prm[33..42].copy_from_slice(&[p.blacks, p.whites, p.highlights, p.shadows, p.contrast, c_sh, c_da, c_li, c_hi]);
        prm[90] = flag(p.agx);
        for b in 0..8 {
            prm[48 + b * 3..51 + b * 3].copy_from_slice(&p.hsl[b]);
        }
        for z in 0..4 {
            prm[72 + z * 3..75 + z * 3].copy_from_slice(&a.grade_cols[z]);
            prm[84 + z] = p.grade[z][2];
        }
        if let Some(t) = &a.curves {
            for k in 0..4 {
                prm[128 + k * 256..128 + (k + 1) * 256].copy_from_slice(&t[k]);
            }
        }
        let lpo = (big.is_some() || small.is_some()).then_some(lp);
        crate::gpu::tone_stage(img, w, y0 as f32, [lpo, big, small, haze], prm)
    };
    if !on_gpu {
        tone_block::run(img, &a);
    }
    crate::film::grain(img, w, (x0, y0), big_w.max(big_h), p);
}

/// Stage 3: noise reduction, defringe and sharpening on the display-encoded image, then the clip to the
/// displayable range. `keep_gamut` (a wide-gamut export) keeps the negative channels: `colour::to_space` maps
/// them into its gamut.
fn detail_stage(img: &mut Rgb32FImage, p: &Params, scale: f32, keep_gamut: bool) {
    let lo = if keep_gamut { -1.0 } else { 0.0 };
    // A large picture a row at a time, with the clip in the same pass (the same results).
    if detail_rows::run(img, p, scale, lo) {
        return;
    }
    detail(img, p, scale);
    img.par_chunks_mut(1 << 16).for_each(|c| c.iter_mut().for_each(|v| *v = v.clamp(lo, 1.0)));
}

/// Whether the detail stage sharpens. Tiny previews and thumbnails: sharpening is invisible noise. Small exports
/// still get it.
fn sharpen_on(p: &Params, w: usize, h: usize, scale: f32) -> bool {
    p.sh_amt > 0.0 && (scale > 0.3 || w.max(h) >= 600)
}

thread_local! {
    static KEEP_GAMUT: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// `render`, keeping colours outside sRGB as negative channels (extended sRGB), for a wide-gamut export.
pub fn render_wide(src: &Rgb32FImage, p: &Params, scale: f32) -> Rgb32FImage {
    KEEP_GAMUT.with(|k| k.set(true));
    let out = render(src, p, scale);
    KEEP_GAMUT.with(|k| k.set(false));
    out
}

// ---------- point curves ----------

/// 256-entry table through the points, with a monotone cubic (Fritsch–Carlson): smooth, and never overshoots
/// between points, so a curve can't fold back on itself.
pub fn curve_table(pts: &[[f32; 2]]) -> [f32; 256] {
    let mut p: Vec<[f32; 2]> = pts.to_vec();
    p.sort_by(|a, b| a[0].total_cmp(&b[0]));
    p.dedup_by(|a, b| (a[0] - b[0]).abs() < 1e-4);
    if p.len() < 2 {
        return std::array::from_fn(|i| i as f32 / 255.0);
    }
    let n = p.len();
    let d: Vec<f32> = (0..n - 1).map(|i| (p[i + 1][1] - p[i][1]) / (p[i + 1][0] - p[i][0])).collect();
    let mut m: Vec<f32> = (0..n).map(|i| if i == 0 { d[0] } else if i == n - 1 { d[n - 2] } else if d[i - 1] * d[i] <= 0.0 { 0.0 } else { (d[i - 1] + d[i]) / 2.0 }).collect();
    for i in 0..n - 1 {
        if d[i] == 0.0 {
            (m[i], m[i + 1]) = (0.0, 0.0);
        } else {
            let (a, b) = (m[i] / d[i], m[i + 1] / d[i]);
            let s = a * a + b * b;
            if s > 9.0 {
                let t = 3.0 / s.sqrt();
                (m[i], m[i + 1]) = (t * a * d[i], t * b * d[i]);
            }
        }
    }
    std::array::from_fn(|k| {
        let x = k as f32 / 255.0;
        if x <= p[0][0] {
            return p[0][1].clamp(0.0, 1.0);
        }
        if x >= p[n - 1][0] {
            return p[n - 1][1].clamp(0.0, 1.0);
        }
        let i = (0..n - 1).find(|&i| x <= p[i + 1][0]).unwrap_or(n - 2);
        let hgt = p[i + 1][0] - p[i][0];
        let t = (x - p[i][0]) / hgt;
        let (t2, t3) = (t * t, t * t * t);
        let y = (2.0 * t3 - 3.0 * t2 + 1.0) * p[i][1] + (t3 - 2.0 * t2 + t) * hgt * m[i] + (-2.0 * t3 + 3.0 * t2) * p[i + 1][1] + (t3 - t2) * hgt * m[i + 1];
        y.clamp(0.0, 1.0)
    })
}

fn curve_tables(p: &Params) -> Option<[[f32; 256]; 4]> {
    p.curves.iter().any(|c| c.len() >= 2).then(|| std::array::from_fn(|i| curve_table(&p.curves[i])))
}

/// Look up a 0..1 value in a table, interpolating between entries.
pub fn table(t: &[f32; 256], v: f32) -> f32 {
    let f = v.clamp(0.0, 1.0) * 255.0;
    let i = (f as usize).min(254);
    t[i] + (t[i + 1] - t[i]) * (f - i as f32)
}

// ---------- .cube LUTs ----------

pub struct Lut {
    n: usize,
    data: Vec<[f32; 3]>,
}

impl Lut {
    /// Parse an Adobe/Resolve .cube file (3D only).
    pub fn parse(text: &str) -> Result<Lut, String> {
        let (mut n, mut data, mut lo, mut hi) = (0, vec![], [0.0f32; 3], [1.0f32; 3]);
        for line in text.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')) {
            let mut it = line.split_whitespace();
            match it.next() {
                Some("LUT_3D_SIZE") => n = it.next().and_then(|v| v.parse().ok()).ok_or("bad LUT_3D_SIZE")?,
                Some("LUT_1D_SIZE") => return Err("1D LUTs are not supported".into()),
                Some("DOMAIN_MIN") => lo = parse3(it)?,
                Some("DOMAIN_MAX") => hi = parse3(it)?,
                Some(first) if first.starts_with(|c: char| c.is_ascii_digit() || c == '-' || c == '.') => {
                    data.push(parse3(std::iter::once(first).chain(it))?)
                }
                _ => {} // TITLE and other keywords
            }
        }
        if n < 2 || data.len() != n * n * n {
            return Err(format!("expected {} entries, found {}", n * n * n, data.len()));
        }
        // Fold the input domain into the table so lookups always take 0..1.
        if lo != [0.0; 3] || hi != [1.0; 3] {
            return Err("only DOMAIN 0..1 is supported".into());
        }
        Ok(Lut { n, data })
    }

    /// Trilinear lookup; red changes fastest in the file.
    pub fn apply(&self, c: [f32; 3]) -> [f32; 3] {
        let n = self.n;
        let f = c.map(|v| v.clamp(0.0, 1.0) * (n - 1) as f32);
        let i = f.map(|v| (v as usize).min(n - 2));
        let t = [0, 1, 2].map(|k| f[k] - i[k] as f32);
        let at = |r: usize, g: usize, b: usize| self.data[(b * n + g) * n + r];
        let mut out = [0.0; 3];
        for (dr, dg, db) in [(0, 0, 0), (1, 0, 0), (0, 1, 0), (1, 1, 0), (0, 0, 1), (1, 0, 1), (0, 1, 1), (1, 1, 1)] {
            let w = (if dr == 1 { t[0] } else { 1.0 - t[0] }) * (if dg == 1 { t[1] } else { 1.0 - t[1] }) * (if db == 1 { t[2] } else { 1.0 - t[2] });
            let v = at(i[0] + dr, i[1] + dg, i[2] + db);
            (0..3).for_each(|k| out[k] += v[k] * w);
        }
        out
    }
}

fn parse3<'a>(mut it: impl Iterator<Item = &'a str>) -> Result<[f32; 3], String> {
    let mut v = [0.0; 3];
    for x in &mut v {
        *x = it.next().and_then(|s| s.parse().ok()).ok_or("bad number in LUT")?;
    }
    Ok(v)
}

/// LUTs are read once and kept (they're small: a 33³ LUT is about 430 KB). Keyed on the file's size and date too,
/// so a LUT saved again, or one that was missing or half-copied the first time, is read afresh.
pub fn load_cube(path: &str) -> Option<std::sync::Arc<Lut>> {
    use std::sync::{Arc, Mutex, OnceLock};
    type Key = (String, u64, Option<std::time::SystemTime>);
    static CACHE: OnceLock<Mutex<std::collections::HashMap<Key, Option<Arc<Lut>>>>> = OnceLock::new();
    let meta = std::fs::metadata(path).ok()?;
    let key = (path.to_string(), meta.len(), meta.modified().ok());
    let mut c = CACHE.get_or_init(Default::default).lock().unwrap_or_else(|e| e.into_inner());
    if c.len() > 64 {
        c.clear(); // only ever a handful in use; this just stops edited files piling up
    }
    c.entry(key).or_insert_with(|| std::fs::read_to_string(path).ok().and_then(|t| Lut::parse(&t).ok()).map(Arc::new)).clone()
}

/// How wide the detail stage's blurs are, in pixels of the picture being rendered. Each setting stands for a box of
/// so many pixels either side in the full-size photo (Sharpening's Radius is that number itself), and `scale`
/// shrinks its spread with the picture, so a preview or a smaller export shows what is left of the effect at its
/// size.
struct DetailSigmas {
    /// The edge measure's (noise reduction's Detail, sharpening's Masking, defringe). It shrinks more slowly than
    /// the others: a hard edge is as steep from one pixel to the next in a small copy as in the photo, fine
    /// texture is not, and this finds about as much of either as the photo has.
    edge: f32,
    colour: f32,
    noise: f32,
    sharpen: f32,
}

impl DetailSigmas {
    fn new(p: &Params, scale: f32) -> DetailSigmas {
        let of = |radius: f32| (radius * (radius + 1.0)).sqrt() * scale;
        // Only worked out for what uses it: no blur is none.
        let edge = if p.nr_lum > 0.0 || p.sh_mask > 0.0 || p.o_fringe > 0.0 { of(1.0) / scale.sqrt() } else { 0.0 };
        DetailSigmas { edge, colour: of((p.nr_col + 11.0) / 12.0), noise: of((p.nr_lum / 50.0).max(1.0)), sharpen: of(p.sh_rad) }
    }
}

/// Noise reduction, defringe and sharpening, on the display-encoded image.
fn detail(img: &mut Rgb32FImage, p: &Params, scale: f32) {
    let (w, h) = (img.width() as usize, img.height() as usize);
    let sharpen = sharpen_on(p, w, h, scale);
    if !sharpen && p.nr_lum == 0.0 && p.nr_col == 0.0 && p.o_fringe == 0.0 {
        return;
    }
    // Luminance and the two colour differences, in one pass.
    let n = w * h;
    let (mut y, mut cb, mut cr) = (vec![0f32; n], vec![0f32; n], vec![0f32; n]);
    const CH: usize = 1 << 14;
    y.par_chunks_mut(CH).zip(cb.par_chunks_mut(CH)).zip(cr.par_chunks_mut(CH)).zip(img.par_chunks(CH * 3)).for_each(|(((y, cb), cr), src)| {
        for (k, c) in px3(src).iter().enumerate() {
            let l = luma(*c);
            (y[k], cb[k], cr[k]) = (l, c[2] - l, c[0] - l);
        }
    });
    let sig = DetailSigmas::new(p, scale);
    let edge_src = blur_exact(&y, w, h, sig.edge);
    let blurred = (p.nr_col > 0.0 || p.o_fringe > 0.0).then(|| (blur_exact(&cb, w, h, sig.colour), blur_exact(&cr, w, h, sig.colour)));
    let (cb_b, cr_b) = blurred.as_ref().map_or((&cb, &cr), |(b, r)| (b, r));
    let y_nr = (p.nr_lum > 0.0).then(|| blur_exact(&y, w, h, sig.noise));
    let y_sh = sharpen.then(|| blur_exact(&y, w, h, sig.sharpen));
    img.par_chunks_mut(w * 3).enumerate().for_each(|(row_i, row)| {
        for (x, px) in px3_mut(row).iter_mut().enumerate() {
            let i = row_i * w + x;
            let edge = ((y[i] - edge_src[i]).abs() * 12.0).min(1.0);
            let mut l = y[i];
            if let Some(b) = &y_nr {
                let keep = edge * p.nr_det / 100.0;
                l += (b[i] - l) * p.nr_lum / 100.0 * (1.0 - keep);
            }
            if let Some(b) = &y_sh {
                let mask = smooth(p.sh_mask / 100.0 * 0.3, p.sh_mask / 100.0 * 0.3 + 0.02, edge * 0.3);
                let halo = 0.9 + (p.sh_det / 100.0 - 0.25) * 0.4;
                l += (y[i] - b[i]) * p.sh_amt / 100.0 * 1.5 * halo * if p.sh_mask > 0.0 { mask } else { 1.0 };
            }
            let t = (p.nr_col / 100.0).min(1.0);
            let (mut b_, mut r_) = (cb[i] + (cb_b[i] - cb[i]) * t, cr[i] + (cr_b[i] - cr[i]) * t);
            if p.o_fringe > 0.0 {
                // Purple/green fringes: pull chroma toward the local average on strong edges.
                let (hue, _, _) = rgb_to_hsv(*px);
                let fringe_hue = (250.0..330.0).contains(&hue) || (80.0..160.0).contains(&hue);
                if fringe_hue {
                    let f = (p.o_fringe / 20.0 * edge * 2.0).min(1.0);
                    b_ += (cb_b[i] * 0.3 - b_) * f;
                    r_ += (cr_b[i] * 0.3 - r_) * f;
                }
            }
            // Rebuild RGB from luma + two chroma differences.
            let r = l + r_;
            let b = l + b_;
            let g = (l - 0.2126 * r - 0.0722 * b) / 0.7152;
            *px = [r, g, b];
        }
    });
}

/// One-click auto tone: exposure so the median sits at mid grey, mild white/black clipping.
pub fn auto_tone(src: &Rgb32FImage, p: &Params) -> Params {
    let mut q = p.clone();
    q.exposure = 0.0;
    let mut img = geometry(src, &q);
    if q.neg.enabled {
        negative::convert(&mut img, &q.neg); // measure the positive, not the orange negative
    }
    let mut ys: Vec<f32> = px3(&img).par_iter().step_by(7).map(|c| luma(*c)).collect();
    if ys.is_empty() {
        return q;
    }
    ys.sort_by(f32::total_cmp);
    let at = |f: f32| ys[((ys.len() - 1) as f32 * f) as usize].max(1e-5);
    let med = at(0.5);
    let k = (0.18 / med).clamp(1.0 / 16.0, 16.0);
    // A night scene is meant to be dark: brighten it only as far as its lights stay within reach of Highlights below.
    let k = k.min((1.5 / at(0.995)).max(1.0));
    q.exposure = k.log2();
    // Then the rest of Lightroom's Auto, gently: pull in bright highlights, open deep shadows, and set contrast
    // from how many stops the photo spans (about 7 between the 5th and 95th percentile reads as normal).
    let (lo, hi, top) = (at(0.05) * k, at(0.95) * k, at(0.995) * k);
    q.highlights = -((top - 0.85) * 120.0).clamp(0.0, 60.0);
    q.shadows = ((0.012 - lo) * 2500.0).clamp(0.0, 40.0);
    let spread = (hi / lo).log2();
    q.contrast = ((7.0 - spread) * 6.0).clamp(-20.0, 25.0);
    q.whites = 10.0;
    q.blacks = -8.0;
    if !q.bw && !q.neg.enabled {
        q.vibrance = q.vibrance.max(12.0);
    }
    q
}

/// Automatic white balance: the colour the photo's neutral areas have as shot (a shades-of-grey estimate over the
/// mid-tones, leaving out clipped and very dark pixels and leaning on the less colourful ones), turned into
/// Temp and Tint. `src` is the source as loaded, before any settings.
pub fn auto_wb(src: &Rgb32FImage) -> (f32, f32) {
    let px: Vec<[f32; 3]> = px3(src).iter().step_by(5).copied().filter(|c| {
        let (mx, y) = (c[0].max(c[1]).max(c[2]), luma(*c));
        mx < 0.95 && y > 0.01
    }).collect();
    if px.len() < 64 {
        return (5500.0, 0.0);
    }
    // Shades of grey (Minkowski p = 4) with each pixel weighted towards the neutral ones.
    let mut acc = [0f64; 3];
    for c in &px {
        let (_, s, _) = rgb_to_hsv(c.map(|v| linear_to_srgb(v.max(0.0))));
        let w = (1.0 - s).max(0.05).powi(2) as f64;
        for k in 0..3 {
            acc[k] += w * (c[k].max(0.0) as f64).powi(4);
        }
    }
    let grey = acc.map(|v| v.powf(0.25) as f32);
    solve_wb(grey)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn soft_white_joins_up_at_white_and_whitens_above() {
        let c = [1.0, 0.2, 0.1];
        assert_eq!(soft_white(c), c);
        let just = soft_white([1.001, 0.2, 0.1]);
        assert!((just[0] - 1.0).abs() < 0.01 && (just[1] - 0.2).abs() < 0.01, "no step at white: {just:?}");
        let far = soft_white([3.0, 0.6, 0.3]);
        assert!(far[1] > 0.6 && far[2] > 0.5, "far past white turns towards white: {far:?}");
    }

    #[test]
    fn agx_keeps_grey_neutral_and_rolls_highlights_off() {
        let mid = agx([0.18; 3]);
        assert!((mid[0] - mid[1]).abs() < 0.01 && (mid[1] - mid[2]).abs() < 0.01, "grey stays grey: {mid:?}");
        assert!(mid[0] > 0.35 && mid[0] < 0.55, "mid grey near the middle: {mid:?}");
        // Brighter in, brighter out, and still short of white four stops up.
        let (a, b, c) = (agx([0.5; 3])[0], agx([2.0; 3])[0], agx([16.0; 3])[0]);
        assert!(mid[0] < a && a < b && b < c && c <= 1.0, "{a} {b} {c}");
        assert!(agx([0.0; 3])[0] < 0.02);
        // A very bright saturated blue keeps more of its hue than a hard clip: red and green rise only a little.
        let blue = agx([0.5, 0.8, 8.0]);
        assert!(blue[2] > blue[1] && blue[1] > blue[0], "{blue:?}");
    }

    #[test]
    fn black_and_white_mix_lightens_and_darkens_bands() {
        let red = [0.5f32, 0.05, 0.03];
        let plain = bw_grey(red, &[0.0; 8]);
        assert!((plain - luma(red)).abs() < 1e-6);
        let mut m = [0.0; 8];
        m[0] = 80.0;
        assert!(bw_grey(red, &m) > plain * 1.3, "red filter lightens red");
        m[0] = -80.0;
        assert!(bw_grey(red, &m) < plain * 0.8);
        // Grey has no colour band to move.
        assert!((bw_grey([0.2; 3], &m) - 0.2).abs() < 1e-5);
        // The render comes out grey.
        let src = Rgb32FImage::from_fn(8, 8, |x, _| image::Rgb(if x < 4 { red } else { [0.05, 0.1, 0.5] }));
        let out = render(&src, &Params { bw: true, sh_amt: 0.0, ..Default::default() }, 1.0);
        assert!(out.pixels().all(|p| (p.0[0] - p.0[1]).abs() < 1e-3 && (p.0[1] - p.0[2]).abs() < 1e-3));
        // A toner then colours it.
        let mut p = Params { bw: true, sh_amt: 0.0, ..Default::default() };
        apply_toner(&mut p, 1);
        let t = render(&src, &p, 1.0);
        assert!(t.pixels().any(|p| p.0[0] > p.0[2] + 0.005), "sepia is warm");
    }

    #[test]
    fn auto_white_balance_neutralises_a_cast() {
        // A grey scene under warm light: more red, less blue.
        let src = Rgb32FImage::from_fn(64, 64, |x, y| { let v = 0.05 + (x + y) as f32 / 128.0 * 0.5; image::Rgb([v * 1.25, v, v * 0.7]) });
        let (t, tint) = auto_wb(&src);
        let g = wb_gains(t, tint);
        let c = [1.25 * g[0], g[1], 0.7 * g[2]];
        let m = (c[0] + c[1] + c[2]) / 3.0;
        assert!(c.iter().all(|v| (v / m - 1.0).abs() < 0.06), "{t} {tint} → {c:?}");
        assert!(t < 5500.0, "warm light needs a cooler setting: {t}");
    }

    #[test]
    fn red_eye_takes_out_red_and_leaves_the_rest() {
        let mut img = Rgb32FImage::from_fn(40, 40, |x, y| {
            let d = ((x as f32 - 20.0).powi(2) + (y as f32 - 20.0).powi(2)).sqrt();
            image::Rgb(if d < 5.0 { [0.6, 0.08, 0.06] } else { [0.4, 0.3, 0.25] })
        });
        red_eye(&mut img, [20.0, 20.0], 8.0);
        let c = img.get_pixel(20, 20).0;
        assert!(c[0] < 0.1, "pupil no longer red: {c:?}");
        assert_eq!(img.get_pixel(20, 15).0, [0.4, 0.3, 0.25].map(|v: f32| v), "skin (not much redder than it is green) is left alone");
        assert_eq!(img.get_pixel(2, 2).0, [0.4, 0.3, 0.25]);
    }

    #[test]
    fn paste_groups_copy_only_what_is_chosen() {
        let me = Params { exposure: 1.0, crop: [0.1; 4], keywords: vec!["mine".into()], rating: 4, ..Default::default() };
        let other = Params { exposure: -1.0, temp: 4000.0, crop: [0.2; 4], saturation: 30.0, keywords: vec!["theirs".into()], rating: 1, ..Default::default() };
        let usual = me.with_parts_of(&other, &paste_defaults());
        assert_eq!((usual.exposure, usual.temp, usual.saturation), (-1.0, 4000.0, 30.0));
        assert_eq!((usual.crop, usual.rating, usual.keywords.clone()), ([0.1; 4], 4, vec!["mine".to_string()]), "crop, rating and keywords stay");
        // Only white balance.
        let mut on = vec![false; PASTE_GROUPS.len()];
        on[0] = true;
        let wb = me.with_parts_of(&other, &on);
        assert_eq!((wb.temp, wb.exposure), (4000.0, 1.0));
        // Crop when asked.
        let crop_i = PASTE_GROUPS.iter().position(|g| g.0 == "Crop").unwrap();
        on[crop_i] = true;
        assert_eq!(me.with_parts_of(&other, &on).crop, [0.2; 4]);
        // The usual groups are what paste did before: the look without geometry or the conversion.
        let old = me.with_look_of(&other);
        assert_eq!(serde_json::to_value(&old).unwrap(), serde_json::to_value(&usual).unwrap());
    }

    #[test]
    fn every_setting_is_in_a_paste_group_or_kept() {
        // A setting in no group is copied by presets (`with_look_of`) but silently dropped by Paste and Sync.
        // The photo's own (what `with_look_of` keeps) is the only other place a setting may live.
        const OWN: &[&str] = &["rating", "flag", "label", "rot90", "snapshots", "lens", "lens_focal", "lens_f", "lens_crop", "lens_dist", "lens_vig", "profile", "cam_curve", "process", "keywords", "title", "caption", "gps", "strip_frame"];
        let serde_json::Value::Object(all) = serde_json::to_value(Params::default()).unwrap() else { panic!() };
        for k in all.keys() {
            let grouped = PASTE_GROUPS.iter().any(|g| g.1.contains(&k.as_str()));
            assert!(grouped || OWN.contains(&k.as_str()), "{k} is in no paste group");
        }
        let them = Params { agx: true, ir_clean: 40.0, ..Default::default() };
        let pasted = Params::default().with_parts_of(&them, &vec![true; PASTE_GROUPS.len()]);
        assert!(pasted.agx && pasted.ir_clean == 40.0);
    }

    #[test]
    fn target_picks_region_and_band() {
        let dark = target_at([20, 20, 20]);
        assert_eq!(dark.tone[0], 1.0);
        assert!(dark.tone[3] == 0.0);
        let mut p = Params::default();
        apply_target(&mut p, &dark, 3, 20.0);
        assert_eq!(p.hsl, Params::default().hsl, "grey has no hue to move");
        apply_target(&mut p, &dark, 0, 20.0);
        assert_eq!(p.c_sh, 20.0);
        let red = target_at([220, 30, 30]);
        apply_target(&mut p, &red, 2, -30.0);
        assert!(p.hsl[0][1] < -20.0, "red saturation down: {:?}", p.hsl[0]);
        apply_target(&mut p, &red, 2, -500.0);
        assert_eq!(p.hsl[0][1], -100.0);
    }

    #[test]
    fn band_pair_matches_band_weight() {
        for k in 0..36000 {
            let h = k as f32 * 0.01;
            let (a, b, t) = band_pair(h);
            for i in 0..8 {
                let want = band_weight(h, i);
                let got = if i == a { 1.0 - t } else if i == b { t } else { 0.0 };
                assert!((want - got).abs() < 1e-4, "hue {h} band {i}: {want} vs {got}");
            }
        }
    }

    #[test]
    fn default_params_keep_mid_grey() {
        let mut img = Rgb32FImage::new(8, 8);
        img.iter_mut().for_each(|v| *v = 0.18);
        let mut p = Params::default();
        p.sh_amt = 0.0;
        p.nr_col = 0.0;
        let out = render(&img, &p, 1.0);
        let v = out.get_pixel(4, 4).0;
        assert!((v[0] - linear_to_srgb(0.18)).abs() < 0.02, "{v:?}");
        assert!((v[0] - v[2]).abs() < 0.01, "neutral grey stays neutral: {v:?}");
    }

    #[test]
    fn exposure_and_temp_move_the_right_way() {
        let mut img = Rgb32FImage::new(4, 4);
        img.iter_mut().for_each(|v| *v = 0.18);
        let base = render(&img, &Params::default(), 1.0).get_pixel(1, 1).0;
        let bright = render(&img, &Params { exposure: 1.0, ..Default::default() }, 1.0).get_pixel(1, 1).0;
        let warm = render(&img, &Params { temp: 8000.0, ..Default::default() }, 1.0).get_pixel(1, 1).0;
        assert!(bright[1] > base[1]);
        assert!(warm[0] > warm[2], "higher temp warms: {warm:?}");
    }

    #[test]
    fn mixer_bands_cover_every_hue() {
        for h in 0..360 {
            let s: f32 = (0..8).map(|b| band_weight(h as f32, b)).sum();
            assert!((s - 1.0).abs() < 1e-3, "hue {h}: {s}");
        }
    }

    #[test]
    fn border_pads_to_aspect() {
        let img = Rgb32FImage::new(300, 200);
        let out = add_border(img.clone(), &Border { width: 5.0, white: true, aspect: 0.8, ..Default::default() });
        assert_eq!(out.dimensions(), (330, 413)); // 15 px each side, then padded to 4:5
        assert_eq!(out.get_pixel(0, 0).0, [1.0; 3]);
        assert_eq!(out.get_pixel(165, 206).0, [0.0; 3], "photo stays centred");
        assert_eq!(add_border(img, &Border::default()).dimensions(), (300, 200));
    }

    #[test]
    fn camera_curve_shapes_an_unedited_raw_but_not_a_negative() {
        let img = Rgb32FImage::from_fn(8, 8, |_, _| image::Rgb([0.1, 0.1, 0.1]));
        // A curve that doubles brightness at 0.1.
        let p = Params { cam_curve: vec![[0.01, 0.01], [0.1, 0.2], [0.4, 0.9]], ..Default::default() };
        let flat = render(&img, &Params::default(), 1.0).get_pixel(4, 4).0[1];
        let toned = render(&img, &p, 1.0).get_pixel(4, 4).0[1];
        assert!((toned - linear_to_srgb(0.2)).abs() < 0.02 && toned > flat + 0.1, "{flat} {toned}");
        // It's the photo's, not part of a look: unedited, kept by paste and presets.
        assert!(!p.is_edited());
        assert_eq!(p.with_look_of(&Params { exposure: 1.0, ..Default::default() }).cam_curve, p.cam_curve);
        assert_eq!(Params::blend(&p, &Params::default(), 1.0).cam_curve, p.cam_curve);
        assert!((cam_gain(&p.cam_curve, 0.8) - 0.9 / 0.4).abs() < 1e-6);
    }

    #[test]
    fn colour_profile_applies_to_the_source_before_the_negative() {
        let img = Rgb32FImage::from_fn(8, 8, |_, _| image::Rgb([0.6, 0.3, 0.1]));
        let swap = crate::calib::ColorProfile { name: "swap".into(), m: [[0.0, 0.0, 1.0], [0.0, 1.0, 0.0], [1.0, 0.0, 0.0]] };
        let p = Params { profile: Some(swap), ..Default::default() };
        assert_eq!(geometry(&img, &p).get_pixel(3, 3).0, [0.1, 0.3, 0.6]);
        // Old sidecars without a profile still load, and saving leaves the field out.
        let q: Params = serde_json::from_str("{}").unwrap();
        assert!(q.profile.is_none() && !serde_json::to_string(&q).unwrap().contains("profile"));
        assert!(!Params { process: 1, ..q }.is_edited());
    }

    #[test]
    fn strip_frame_mark_stays_with_its_photo() {
        // Old sidecars and ordinary photos don't carry it at all.
        assert!(!serde_json::to_string(&Params::default()).unwrap().contains("strip_frame"));
        let frame = Params { strip_frame: true, ..Default::default() };
        let back: Params = serde_json::from_str(&serde_json::to_string(&frame).unwrap()).unwrap();
        assert!(back.strip_frame);
        // Paste and presets neither add nor remove it.
        assert!(frame.with_look_of(&Params::default()).strip_frame);
        assert!(!Params::default().with_look_of(&frame).strip_frame);
    }

    #[test]
    fn paste_keeps_this_photos_negative_conversion() {
        let mut scan = Params::default();
        scan.neg.enabled = true;
        let digital = Params { exposure: 0.5, ..Default::default() };
        let pasted = scan.with_look_of(&digital);
        assert!(pasted.neg.enabled && pasted.exposure == 0.5);
        // A preset or paste never drops the scanner profile the conversion was measured with.
        let profiled = Params { profile: Some(Default::default()), ..scan.clone() };
        assert!(profiled.with_look_of(&digital).profile.is_some());
    }

    #[test]
    fn a_built_in_preset_changes_only_what_it_sets() {
        let photo = Params { exposure: 1.5, temp: 6200.0, sh_amt: 70.0, contrast: -10.0, ..Default::default() };
        let look = Params { contrast: 25.0, blacks: -10.0, gr_amt: 20.0, ..Default::default() };
        let p = photo.with_preset(&look);
        assert_eq!((p.exposure, p.temp, p.sh_amt), (1.5, 6200.0, 70.0));
        assert_eq!((p.contrast, p.blacks, p.gr_amt), (25.0, -10.0, 20.0));
        // All defaults ("Ferro Natural") resets the look.
        assert_eq!(photo.with_preset(&Params::default()).exposure, 0.0);
    }

    #[test]
    fn auto_tone_measures_the_positive() {
        // An evenly spread negative converts to a positive with its median near mid grey, so Auto stays near 0 EV.
        // Measuring the orange negative itself instead gives about -1 EV.
        let img = Rgb32FImage::from_fn(64, 8, |x, _| image::Rgb([0.9, 0.55, 0.3].map(|b: f32| b * 10f32.powf(-(0.1 + x as f32 / 63.0 * 0.2)))));
        let mut p = Params::default();
        p.neg.enabled = true;
        p.neg.stock = "generic_c41".into();
        let ev = auto_tone(&img, &p).exposure;
        assert!(ev.abs() < 0.5, "{ev}");
    }

    #[test]
    fn auto_tone_keeps_the_lights_of_a_night_scene() {
        // Dark sky with a lit building: middle grey for the sky would take the building four stops past white.
        let night = |sky: f32| Rgb32FImage::from_fn(100, 80, |x, y| image::Rgb([if (40..60).contains(&x) && y > 40 { 0.8 } else { sky * (0.5 + y as f32 / 80.0) }; 3]));
        let ev = auto_tone(&night(0.01), &Params::default()).exposure;
        assert!((0.5..1.2).contains(&ev), "{ev}");
        // A dull photo with nothing bright in it is still brightened all the way.
        let dull = Rgb32FImage::from_fn(100, 80, |x, _| image::Rgb([0.02 + x as f32 * 0.0004; 3]));
        let ev = auto_tone(&dull, &Params::default()).exposure;
        assert!((1.8..2.6).contains(&ev), "{ev}");
    }

    #[test]
    fn caption_adds_a_band_under_the_photo() {
        let img = Rgb32FImage::new(400, 300);
        let b = Border { width: 2.0, white: true, aspect: 0.0, caption: "Portra 400".into() };
        let (cw, ch, ox, oy, px) = border_layout(400, 300, &b);
        assert!(px > 0.0 && ch > 300 + 2 * 8 && ox == 8 && oy == 8 && cw == 416);
        let out = add_border(img, &b);
        // Some caption ink below the photo.
        let inked = (0..cw).flat_map(|x| (300 + 8..ch).map(move |y| (x, y))).any(|(x, y)| out.get_pixel(x, y).0[0] < 0.5);
        assert!(inked);
    }

    #[test]
    fn spot_heal_removes_a_dust_speck() {
        let mut img = Rgb32FImage::from_pixel(100, 100, image::Rgb([0.4; 3]));
        for y in 48..53 {
            for x in 48..53 {
                img.put_pixel(x, y, image::Rgb([0.0; 3]));
            }
        }
        let (sx, sy) = find_source(&img, 50.0, 50.0, 6.0);
        let p = Params { spots: vec![Spot { x: 0.5, y: 0.5, r: 0.06, sx: sx / 100.0, sy: sy / 100.0, ..Default::default() }], ..Default::default() };
        heal(&mut img, &p, (100, 100), (0, 0));
        assert!((img.get_pixel(50, 50).0[0] - 0.4).abs() < 0.02, "{:?}", img.get_pixel(50, 50));
    }

    #[test]
    fn graduated_filter_darkens_only_its_side() {
        let img = Rgb32FImage::from_pixel(10, 100, image::Rgb([0.18; 3]));
        let g = GradFilter { a: [0.5, 0.0], b: [0.5, 0.5], exposure: -1.0, ..Default::default() };
        let p = Params { grads: vec![g], sh_amt: 0.0, nr_col: 0.0, ..Default::default() };
        let out = render(&img, &p, 1.0);
        let (top, bottom) = (out.get_pixel(5, 0).0[1], out.get_pixel(5, 90).0[1]);
        assert!(top < bottom - 0.1 && (bottom - linear_to_srgb(0.18)).abs() < 0.02, "{top} {bottom}");
    }

    #[test]
    fn window_matches_the_same_part_of_a_full_render() {
        let img = Rgb32FImage::from_fn(120, 80, |x, y| image::Rgb([x as f32 / 120.0, y as f32 / 80.0, 0.3]));
        let p = Params { vig: -50.0, gr_amt: 30.0, clarity: 30.0, t_rot: 3.0, sh_amt: 0.0, nr_col: 0.0, ..Default::default() };
        let full = render(&img, &p, 1.0);
        let part = render_window(&img, &p, 1.0, Some([40, 20, 30, 30]));
        for (x, y) in [(5, 5), (15, 12), (25, 25)] {
            let (a, b) = (full.get_pixel(40 + x, 20 + y).0, part.get_pixel(x, y).0);
            assert!((0..3).all(|k| (a[k] - b[k]).abs() < 0.03), "{a:?} vs {b:?}");
        }
    }

    #[test]
    fn window_has_the_full_renders_pixels_to_its_edges() {
        let img = scene(1500, 1000);
        let off = Params { sh_amt: 0.0, nr_col: 0.0, ..Default::default() };
        let mask = |shape: Shape, feather: f32, adj: Params| Mask { feather, adj, parts: vec![MaskPart { shape, op: MaskOp::Add, invert: false }], ..Default::default() };
        let oval = mask(Shape::Radial { c: [0.4, 0.5], rx: 0.1, ry: 0.06, angle: 20.0, feather: 50.0 }, 60.0, Params { exposure: 1.0, clarity: 50.0, ..Default::default() });
        // An Auto mask dab whose middle is off screen, on the darker squares.
        let dab = mask(Shape::Brush { dabs: vec![[0.34, 0.5, 0.05, 2.0]] }, 0.0, Params { exposure: 1.0, ..Default::default() });
        for (what, p) in [
            ("sharpening", Params { sh_amt: 100.0, sh_rad: 3.0, ..off.clone() }),
            ("noise reduction", Params { nr_lum: 80.0, nr_col: 100.0, ..off.clone() }),
            ("clarity", Params { clarity: 80.0, ..off.clone() }),
            ("texture", Params { texture: 80.0, ..off.clone() }),
            ("dehaze", Params { dehaze: 60.0, ..off.clone() }),
            ("halation", Params { hal_amt: 60.0, hal_thr: 20.0, ..off.clone() }),
            ("film halation", Params { hal_amt: 60.0, hal_thr: 20.0, hal_film: true, ..off.clone() }),
            ("a film stock", Params { fs_stock: "kodak_portra_400".into(), ..off.clone() }),
            ("a soft mask", Params { masks: vec![oval], ..off.clone() }),
            ("an Auto mask dab", Params { masks: vec![dab], ..off.clone() }),
        ] {
            let win = [560, 420, 300, 200];
            let full = crop_copy(&render(&img, &p, 1.0), win[0], win[1], win[2], win[3]);
            let part = render_window(&img, &p, 1.0, Some(win));
            assert_eq!(part.dimensions(), (300, 200));
            let worst = full.iter().zip(part.iter()).map(|(a, b)| (a - b).abs()).fold(0f32, f32::max) * 255.0;
            assert!(worst < 1.5, "{what}: off by {worst} levels");
        }
    }

    #[test]
    fn window_heals_from_a_source_off_screen() {
        // Clone a spot on the light right half from the dark left half; the 1:1 window shows only the right half.
        let img = Rgb32FImage::from_fn(200, 100, |x, _| image::Rgb([if x < 100 { 0.2 } else { 0.8 }; 3]));
        let s = Spot { x: 0.75, y: 0.5, r: 0.05, sx: 0.15, sy: 0.5, clone: true, ..Default::default() };
        let fill = Spot { x: 0.9, y: 0.5, r: 0.03, fill: true, ..Default::default() };
        let p = Params { spots: vec![s, fill], sh_amt: 0.0, nr_col: 0.0, ..Default::default() };
        let full = render(&img, &p, 1.0);
        let part = render_window(&img, &p, 1.0, Some([100, 0, 100, 100]));
        assert_eq!(part.dimensions(), (100, 100));
        for (x, y) in [(150, 50), (180, 50), (120, 10)] {
            let (a, b) = (full.get_pixel(x, y).0, part.get_pixel(x - 100, y).0);
            assert!((0..3).all(|k| (a[k] - b[k]).abs() < 0.03), "({x},{y}) {a:?} vs {b:?}");
        }
    }

    #[test]
    fn healed_spots_keep_the_grain() {
        let img = Rgb32FImage::from_fn(300, 200, |x, y| image::Rgb([0.3 + 0.1 * (hash(x as i32, y as i32)); 3]));
        let spread = |img: &Rgb32FImage, x0: u32| {
            let v: Vec<f32> = (90..110).flat_map(|y| (x0..x0 + 20).map(move |x| (x, y))).map(|(x, y)| img.get_pixel(x, y)[0]).collect();
            let mean = v.iter().sum::<f32>() / v.len() as f32;
            (v.iter().map(|a| (a - mean).powi(2)).sum::<f32>() / v.len() as f32).sqrt()
        };
        for (angle, least) in [(0.0, 0.9), (25.0, 0.7)] {
            let mut healed = img.clone();
            // The source is half a pixel off both ways.
            heal(&mut healed, &Params { spots: vec![Spot { x: 0.5, y: 0.5, r: 0.08, sx: 0.2 + 0.5 / 300.0, sy: 0.5 + 0.5 / 200.0, angle, ..Default::default() }], ..Default::default() }, (300, 200), (0, 0));
            let (was, now) = (spread(&img, 140), spread(&healed, 140));
            assert!((least..1.2).contains(&(now / was)), "turned {angle}: {was} became {now}");
        }
    }

    #[test]
    fn cropping_leaves_healed_spots_as_they_were() {
        // Spots with a source that the crop hides, spots at the crop's edge, and a fill there.
        let img = Rgb32FImage::from_fn(300, 200, |x, y| image::Rgb([x as f32 / 300.0, 0.5 + 0.3 * (y as f32 * 0.2).sin(), if (x / 7 + y / 5) % 2 == 0 { 0.3 } else { 0.4 }]));
        let hidden = Spot { x: 0.6, y: 0.5, r: 0.05, sx: 0.12, sy: 0.4, ..Default::default() };
        let cloned = Spot { x: 0.45, y: 0.3, sy: 0.05, clone: true, angle: 20.0, ..hidden.clone() };
        let edge = Spot { x: 0.31, y: 0.7, sx: 0.5, sy: 0.75, ..hidden.clone() };
        let fill = Spot { x: 0.7, y: 0.8, fill: true, ..hidden.clone() };
        for (t_rot, rot90) in [(0.0, 0), (0.0, 1), (4.0, 0)] {
            for spots in [vec![hidden.clone()], vec![cloned.clone()], vec![edge.clone()], vec![hidden.clone(), cloned.clone(), edge.clone(), fill.clone()]] {
                let whole = Params { spots, t_rot, rot90, sh_amt: 0.0, nr_col: 0.0, ..Default::default() };
                let p = Params { crop: [0.3, 0.2, 0.1, 0.1], ..whole.clone() };
                let (a, b) = (render(&img, &whole, 1.0), render(&img, &p, 1.0));
                let (x0, y0) = ((a.width() as f32 * 0.3) as u32, (a.height() as f32 * 0.2) as u32);
                let same = image::imageops::crop_imm(&a, x0, y0, b.width(), b.height()).to_image();
                let worst = same.iter().zip(b.iter()).map(|(a, b)| (a - b).abs()).fold(0f32, f32::max);
                assert!(worst < 0.002, "turned {t_rot}, {rot90} quarters, {} spots: off by {worst}", p.spots.len());
            }
        }
    }

    #[test]
    fn halation_glows_red_around_highlights_only() {
        let mut img = Rgb32FImage::from_pixel(400, 400, image::Rgb([0.02; 3]));
        for y in 180..220 {
            for x in 180..220 {
                img.put_pixel(x, y, image::Rgb([4.0; 3]));
            }
        }
        let p = Params { hal_amt: 80.0, hal_size: 100.0, sh_amt: 0.0, nr_col: 0.0, ..Default::default() };
        let near = render(&img, &p, 1.0).get_pixel(228, 200).0;
        let plain = render(&img, &Params { sh_amt: 0.0, nr_col: 0.0, ..Default::default() }, 1.0).get_pixel(228, 200).0;
        assert!(near[0] > plain[0] + 0.05 && near[0] > near[2] + 0.05, "{near:?} vs {plain:?}");
        assert!((render(&img, &p, 1.0).get_pixel(2, 2).0[0] - plain[0]).abs() < 0.03, "far corner untouched");
    }

    #[test]
    fn point_curve_passes_through_its_points_and_stays_monotone() {
        let t = curve_table(&[[0.0, 0.0], [0.25, 0.15], [0.75, 0.85], [1.0, 1.0]]);
        assert!((table(&t, 0.25) - 0.15).abs() < 0.01 && (table(&t, 0.75) - 0.85).abs() < 0.01);
        assert!(t.windows(2).all(|w| w[1] >= w[0] - 1e-6));
        assert_eq!(curve_table(&[])[128], 128.0 / 255.0);
    }

    #[test]
    fn cube_lut_identity_and_invert() {
        let mut text = String::from("TITLE \"t\"\nLUT_3D_SIZE 2\n");
        for b in 0..2 {
            for g in 0..2 {
                for r in 0..2 {
                    text += &format!("{} {} {}\n", 1 - r, 1 - g, 1 - b);
                }
            }
        }
        let lut = Lut::parse(&text).unwrap();
        let v = lut.apply([0.2, 0.5, 0.9]);
        assert!((v[0] - 0.8).abs() < 1e-4 && (v[1] - 0.5).abs() < 1e-4 && (v[2] - 0.1).abs() < 1e-4);
        assert!(Lut::parse("LUT_3D_SIZE 2\n0 0 0\n").is_err());
    }

    #[test]
    fn brush_mask_only_changes_painted_area() {
        let img = Rgb32FImage::from_pixel(100, 100, image::Rgb([0.18; 3]));
        let b = BrushMask { dabs: vec![[0.2, 0.2, 0.08, 1.0]], exposure: 1.0, ..Default::default() };
        let out = render(&img, &Params { brushes: vec![b], sh_amt: 0.0, nr_col: 0.0, ..Default::default() }, 1.0);
        assert!(out.get_pixel(20, 20).0[1] > out.get_pixel(80, 80).0[1] + 0.1);
    }

    #[test]
    fn eyedropper_neutralises_the_picked_colour() {
        let warm = [0.5, 0.4, 0.25];
        let (t, ti) = solve_wb(warm);
        let g = wb_gains(t, ti);
        let v = [0, 1, 2].map(|k| warm[k] * g[k]);
        assert!((v[0] / v[1] - 1.0).abs() < 0.04 && (v[2] / v[1] - 1.0).abs() < 0.04, "{t} {ti} {v:?}");
        assert!(t < 5500.0, "a warm patch needs a cooler setting: {t}");
    }

    #[test]
    fn quarter_turn_swaps_sides_and_carries_the_crop() {
        let src = Rgb32FImage::from_fn(40, 20, |x, _| image::Rgb([x as f32 / 40.0; 3]));
        let mut p = Params { crop: [0.25, 0.0, 0.0, 0.0], ..Default::default() };
        p.rotate(true);
        let out = geometry(&src, &p);
        assert_eq!(out.dimensions(), (20, 30));
        // Turned clockwise, the source's left edge is the top: the trimmed quarter is gone from the top.
        assert!(out.get_pixel(10, 0).0[0] > 0.24, "{:?}", out.get_pixel(10, 0));
        p.rotate(false);
        assert_eq!(p.crop, [0.25, 0.0, 0.0, 0.0]);
    }

    #[test]
    fn quarter_turn_on_a_flipped_photo_turns_the_way_you_asked() {
        // A bright marker at the source's top-left: flipped, it shows top-right; turned clockwise from there,
        // it must end up bottom-right (top-right corner goes to bottom-right).
        let src = Rgb32FImage::from_fn(40, 20, |x, y| image::Rgb([if x < 4 && y < 4 { 1.0 } else { 0.0 }; 3]));
        let mut p = Params { flip_h: true, ..Default::default() };
        p.rotate(true);
        let out = geometry(&src, &p);
        let (w, h) = out.dimensions();
        assert_eq!((w, h), (20, 40));
        assert!(out.get_pixel(w - 2, h - 2).0[0] > 0.5, "marker should be bottom-right");
        p.rotate(false);
        assert_eq!(p.rot90, 0);
    }

    #[test]
    fn box_blur_matches_the_direct_sum() {
        let (w, h) = (37, 150);
        let src: Vec<f32> = (0..w * h).map(|i| ((i * 7919) % 101) as f32 / 101.0).collect();
        for (r, edge) in [(0, 0.3), (1, 0.0), (3, 0.0), (3, 0.6), (9, 0.0), (40, 0.0)] {
            let mut fast = vec![0f32; w * h];
            let mut rows = vec![0f32; w * ROWS];
            box_cols(&src, &mut fast, w, h, BoxWidth { r, edge });
            box_rows(&src[..w * ROWS], &mut rows, w, BoxWidth { r, edge });
            let at = |i: usize, k: usize, n: usize| (i + k).saturating_sub(r).min(n - 1);
            let mean = |v: &dyn Fn(usize) -> f32, i: usize, n: usize| {
                let ends = v(i.saturating_sub(r + 1)) + v((i + r + 1).min(n - 1));
                ((0..=2 * r).map(|k| v(at(i, k, n))).sum::<f32>() + edge * ends) / ((2 * r + 1) as f32 + 2.0 * edge)
            };
            for y in 0..h {
                for x in 0..w {
                    let want = mean(&|q| src[q * w + x], y, h);
                    assert!((fast[y * w + x] - want).abs() < 1e-4, "r {r} at {x},{y}: {} vs {want}", fast[y * w + x]);
                    if y < ROWS {
                        let want = mean(&|q| src[y * w + q], x, w);
                        assert!((rows[y * w + x] - want).abs() < 1e-4, "across, r {r} at {x},{y}: {} vs {want}", rows[y * w + x]);
                    }
                }
            }
        }
    }

    #[test]
    fn a_blur_is_as_wide_as_it_is_asked_to_be() {
        // A point, blurred: how far it has spread is the sigma, with no steps between one width and the next.
        let (w, h) = (61, 61);
        let mut src = vec![0f32; w * h];
        src[30 * w + 30] = 1.0;
        for i in 3..40 {
            let sigma = i as f32 * 0.1;
            let out = blur_exact(&src, w, h, sigma);
            let (mut sum, mut spread) = (0f32, 0f32);
            for (k, v) in out.iter().enumerate() {
                sum += v;
                spread += v * ((k % w) as f32 - 30.0).powi(2);
            }
            assert!((sum - 1.0).abs() < 1e-3, "{sigma}: {sum}");
            assert!((spread.sqrt() / sigma - 1.0).abs() < 0.01, "{sigma}: {}", spread.sqrt());
        }
        // A whole number of pixels is the plain box it always was.
        for r in 1..9 {
            assert_eq!(BoxWidth::new(((r * (r + 1)) as f32).sqrt()), BoxWidth { r, edge: 0.0 });
        }
        assert!(BoxWidth::new(0.0).is_none());
    }

    /// A made-up scene with edges and texture of every size, for comparing sizes.
    fn scene(w: u32, h: u32) -> Rgb32FImage {
        let mut n = 1u32;
        let mut noise = move || {
            n = n.wrapping_mul(1664525).wrapping_add(1013904223);
            (n >> 8) as f32 / 16777216.0 - 0.5
        };
        Rgb32FImage::from_fn(w, h, |x, y| {
            let (u, v) = (x as f32 / 24.0, y as f32 / 17.0);
            let edge = if (u.floor() + v.floor()) as i32 % 2 == 0 { 0.35 } else { 0.12 };
            image::Rgb([0, 1, 2].map(|_| (edge + 0.05 * noise()).max(0.0)))
        })
    }

    #[test]
    fn detail_settings_show_in_a_smaller_picture_as_in_a_big_one_made_smaller() {
        let full = scene(1200, 800);
        let small = image::imageops::resize(&full, 480, 320, image::imageops::FilterType::Triangle);
        let off = Params { sh_amt: 0.0, nr_col: 0.0, nr_lum: 0.0, ..Default::default() };
        for (name, p, least) in [
            ("sharpening", Params { sh_amt: 100.0, sh_rad: 1.0, ..off.clone() }, 0.5),
            ("noise reduction", Params { nr_lum: 80.0, ..off.clone() }, 0.5),
        ] {
            let shrink = |i: &Rgb32FImage| image::imageops::resize(i, 480, 320, image::imageops::FilterType::Triangle);
            let (a0, a1) = (shrink(&render(&full, &off, 1.0)), shrink(&render(&full, &p, 1.0)));
            let (b0, b1) = (render(&small, &off, 0.4), render(&small, &p, 0.4));
            // How much of the change made to the big picture is there in the small one.
            let (mut ab, mut aa) = (0f64, 0f64);
            for ((a0, a1), (b0, b1)) in a0.iter().zip(a1.iter()).zip(b0.iter().zip(b1.iter())) {
                let (a, b) = ((a1 - a0) as f64, (b1 - b0) as f64);
                ab += a * b;
                aa += a * a;
            }
            let share = ab / aa;
            assert!(share > least && share < 1.6, "{name}: {share}");
        }
    }

    #[test]
    fn grain_is_as_strong_in_a_small_picture_as_in_a_big_one_made_small() {
        use crate::film::GrainType;
        let grey = |w: u32, h: u32| Rgb32FImage::from_pixel(w, h, image::Rgb([0.18; 3]));
        let spread = |i: &Rgb32FImage| {
            let l: Vec<f64> = px3(i).iter().map(|c| luma(*c) as f64).collect();
            let m = l.iter().sum::<f64>() / l.len() as f64;
            (l.iter().map(|v| (v - m).powi(2)).sum::<f64>() / l.len() as f64).sqrt()
        };
        for gr_type in [GrainType::Classic, GrainType::Colour, GrainType::Cubic] {
            for gr_size in [25.0, 60.0] {
                let p = Params { gr_amt: 60.0, gr_type, gr_size, sh_amt: 0.0, nr_col: 0.0, ..Default::default() };
                let full = render(&grey(3600, 600), &p, 1.0);
                for (w, h) in [(1950, 325), (1270, 212), (690, 115), (410, 68)] {
                    let made_small = spread(&image::imageops::resize(&full, w, h, image::imageops::FilterType::Triangle));
                    let share = spread(&render(&grey(w, h), &p, w as f32 / 3600.0)) / made_small;
                    assert!((0.7..1.45).contains(&share), "{gr_type:?} {gr_size} at {w}: {share}");
                }
            }
        }
    }

    #[test]
    fn small_steps_of_the_detail_sliders_make_small_changes_and_none_does_nothing() {
        let src = scene(300, 200);
        let change = |a: &Params, b: &Params| {
            let (a, b) = (render(&src, a, 1.0), render(&src, b, 1.0));
            (a.iter().zip(b.iter()).map(|(a, b)| ((a - b) as f64).powi(2)).sum::<f64>() / a.len() as f64).sqrt()
        };
        let off = Params { sh_amt: 0.0, nr_col: 0.0, nr_lum: 0.0, ..Default::default() };
        let radius = |r: f32| Params { sh_amt: 60.0, sh_rad: r, ..off.clone() };
        let steps: Vec<f64> = (5..30).map(|i| change(&radius(i as f32 / 10.0), &radius((i + 1) as f32 / 10.0))).collect();
        let whole = change(&radius(0.5), &radius(3.0));
        assert!(steps.iter().all(|s| *s > whole / 400.0 && *s < whole / 5.0), "radius: {whole} {steps:?}");
        let noise = |v: f32| Params { nr_lum: v, ..off.clone() };
        assert!(change(&noise(0.0), &noise(10.0)) > 1e-3, "Luminance at 10 does something");
        let steps: Vec<f64> = (0..20).map(|i| change(&noise(i as f32 * 5.0), &noise(i as f32 * 5.0 + 5.0))).collect();
        let whole = change(&noise(0.0), &noise(100.0));
        assert!(steps.iter().all(|s| *s < whole / 4.0), "luminance: {whole} {steps:?}");
    }

    /// One colour, developed.
    fn one(c: [f32; 3], p: Params) -> [f32; 3] {
        render(&Rgb32FImage::from_pixel(16, 16, image::Rgb(c)), &Params { sh_amt: 0.0, nr_col: 0.0, ..p }, 1.0).get_pixel(8, 8).0
    }

    #[test]
    fn dehaze_leaves_what_is_brighter_than_white_white() {
        for dehaze in [20.0, 50.0, 100.0] {
            for v in [1.0, 1.2, 2.0, 8.0] {
                let out = one([v; 3], Params { dehaze, ..Default::default() });
                assert!(out.iter().all(|o| *o > 0.99), "{v} at {dehaze}: {out:?}");
            }
        }
    }

    #[test]
    fn shadows_open_the_shadows_and_leave_black_black() {
        let lift = |v: f32| srgb_to_linear(one([v; 3], Params { shadows: 100.0, ..Default::default() })[0]) / v;
        assert!(one([0.0; 3], Params { shadows: 100.0, ..Default::default() })[0] < 0.005);
        // In stops: up to two and a half, most of it a few stops above black.
        assert!(lift(0.0002).log2() < 1.2, "{}", lift(0.0002).log2());
        assert!((1.5..2.6).contains(&lift(0.01).log2()), "{}", lift(0.01).log2());
        assert!((0.0..0.4).contains(&lift(0.15).log2()), "{}", lift(0.15).log2());
    }

    #[test]
    fn tone_curve_regions_never_turn_the_curve_back() {
        for i in 0..625 {
            let c = [0, 1, 2, 3].map(|k| (i / 5usize.pow(k) % 5) as f32 * 50.0 - 100.0);
            let p = Params { c_sh: c[0], c_da: c[1], c_li: c[2], c_hi: c[3], ..Default::default() };
            let mut last = f32::MIN;
            for j in -20..=400 {
                let v = tone_curve(j as f32 / 300.0, &p);
                assert!(v >= last, "{c:?} at {}: {v} after {last}", j as f32 / 300.0);
                last = v;
            }
        }
        // Everyday settings are used as they are, and a slider keeps working to its end.
        let p = |c_sh: f32| Params { c_sh, c_da: 20.0, c_hi: -40.0, ..Default::default() };
        assert_eq!(curve_amounts(&p(40.0)), [40.0, 20.0, 0.0, -40.0]);
        assert!(curve_amounts(&Params { c_sh: 100.0, ..Default::default() })[0] > curve_amounts(&Params { c_sh: 95.0, ..Default::default() })[0] + 0.5);
    }

    #[test]
    fn vibrance_colours_the_muted_more_than_the_vivid() {
        let chroma = |c: [f32; 3], v: f32| {
            let o = one(c, Params { vibrance: v, ..Default::default() });
            o[0].max(o[1]).max(o[2]) - o[0].min(o[1]).min(o[2])
        };
        let gain = |c| chroma(c, 100.0) / chroma(c, 0.0);
        let (muted, vivid) = (gain([0.22, 0.18, 0.15]), gain([0.5, 0.05, 0.03]));
        assert!(muted > 1.35, "{muted}");
        assert!(vivid < 1.2 && vivid >= 1.0, "{vivid}");
        assert!(chroma([0.22, 0.18, 0.15], -100.0) < chroma([0.22, 0.18, 0.15], 0.0) * 0.4);
    }

    #[test]
    fn srgb_round_trip() {
        for v in [0.0, 0.01, 0.18, 0.5, 1.0] {
            assert!((srgb_to_linear(linear_to_srgb(v)) - v).abs() < 1e-4);
        }
    }

    #[test]
    fn painted_stroke_heals_a_scratch_and_clone_copies_turned() {
        // Flat grey with a dark scratch along row 50, and a bright square to clone.
        let mut img = Rgb32FImage::from_pixel(100, 100, image::Rgb([0.4, 0.4, 0.4]));
        for x in 10..90 {
            img.put_pixel(x, 50, image::Rgb([0.0, 0.0, 0.0]));
        }
        let stroke = Spot { x: 0.1, y: 0.505, r: 0.03, sx: 0.1, sy: 0.3, path: vec![[0.5, 0.505], [0.9, 0.505]], ..Default::default() };
        let out = geometry(&img, &Params::default());
        let mut healed = out.clone();
        heal(&mut healed, &Params { spots: vec![stroke], ..Default::default() }, (100, 100), (0, 0));
        for x in 15..85 {
            assert!((healed.get_pixel(x, 50)[0] - 0.4).abs() < 0.02, "x {x}: {}", healed.get_pixel(x, 50)[0]);
        }
        // Clone a marker at (20, 20) onto (70, 70), turned 90°: the marker's right neighbour lands below.
        let mut img = Rgb32FImage::from_pixel(100, 100, image::Rgb([0.2, 0.2, 0.2]));
        img.put_pixel(20, 20, image::Rgb([1.0, 1.0, 1.0]));
        img.put_pixel(23, 20, image::Rgb([0.8, 0.0, 0.0]));
        let c = Spot { x: 0.7, y: 0.7, r: 0.08, sx: 0.2, sy: 0.2, clone: true, angle: -90.0, ..Default::default() };
        heal(&mut img, &Params { spots: vec![c], ..Default::default() }, (100, 100), (0, 0));
        assert!(img.get_pixel(70, 70)[0] > 0.9);
        assert!(img.get_pixel(70, 73)[0] > 0.6 && img.get_pixel(70, 73)[1] < 0.1, "{:?}", img.get_pixel(70, 73));
    }

    #[test]
    fn masks_combine_shapes_and_apply_their_own_settings() {
        // Left half dark, right half bright.
        let src = Rgb32FImage::from_fn(100, 60, |x, _| image::Rgb(if x < 50 { [0.03; 3] } else { [0.4; 3] }));
        let lum = |img: &Rgb32FImage, x: u32, y: u32| luma(img.get_pixel(x, y).0);
        let base = render(&src, &Params::default(), 1.0);
        let bright = |shape: Shape, op2: Option<(Shape, MaskOp)>| {
            let mut parts = vec![MaskPart { shape, op: MaskOp::Add, invert: false }];
            if let Some((s2, op)) = op2 {
                parts.push(MaskPart { shape: s2, op, invert: false });
            }
            let m = Mask { parts, adj: Params { exposure: 1.0, ..Default::default() }, ..Default::default() };
            render(&src, &Params { masks: vec![m], ..Default::default() }, 1.0)
        };
        // Linear: full effect at the top, none at the bottom.
        let out = bright(Shape::Linear { a: [0.5, 0.0], b: [0.5, 1.0] }, None);
        assert!(lum(&out, 70, 2) > lum(&base, 70, 2) + 0.1 && (lum(&out, 70, 58) - lum(&base, 70, 58)).abs() < 0.02);
        // Radial in the middle of the right half, minus a whole-photo brightness range above the dark half: still on.
        let radial = Shape::Radial { c: [0.75, 0.5], rx: 0.1, ry: 0.1, angle: 0.0, feather: 20.0 };
        let out = bright(radial.clone(), None);
        assert!(lum(&out, 75, 30) > lum(&base, 75, 30) + 0.1 && (lum(&out, 98, 2) - lum(&base, 98, 2)).abs() < 0.01);
        // Intersect with a luminance range that excludes the bright half: nothing left.
        let out = bright(radial, Some((Shape::Luminance { lo: 0.0, hi: 0.3, soft: 0.02 }, MaskOp::Intersect)));
        assert!((lum(&out, 75, 30) - lum(&base, 75, 30)).abs() < 0.01);
        // Whole photo minus the dark range: only the bright half changes.
        let out = bright(Shape::All, Some((Shape::Luminance { lo: 0.0, hi: 0.3, soft: 0.02 }, MaskOp::Subtract)));
        assert!((lum(&out, 20, 30) - lum(&base, 20, 30)).abs() < 0.01 && lum(&out, 80, 30) > lum(&base, 80, 30) + 0.1);
        // Saved settings hold only what changed, and come back the same.
        let m = Mask { parts: vec![MaskPart { shape: Shape::All, op: MaskOp::Add, invert: false }], adj: Params { exposure: 0.7, ..Default::default() }, ..Default::default() };
        let json = serde_json::to_string(&m).unwrap();
        assert!(json.contains("\"exposure\":0.69") && !json.contains("contrast"), "{json}");
        assert!(serde_json::from_str::<Mask>(&json).unwrap() == m);
        // Old graduated filters become masks.
        let mut old: Params = serde_json::from_str(r#"{"grads":[{"a":[0.5,0.0],"b":[0.5,1.0],"exposure":-1.0}]}"#).unwrap();
        old.migrate();
        assert!(old.grads.is_empty() && old.masks.len() == 1 && old.masks[0].adj.exposure == -1.0);
    }

    #[test]
    fn preset_amount_mixes_every_number() {
        let a = Params { exposure: 0.0, contrast: 10.0, rating: 3, ..Default::default() };
        let b = Params { exposure: 1.0, contrast: 30.0, hsl: [[10.0, 0.0, 0.0]; 8], lut: "x.cube".into(), ..Default::default() };
        let h = Params::blend(&a, &b, 0.5);
        assert_eq!((h.exposure, h.contrast, h.hsl[3][0], h.rating), (0.5, 20.0, 5.0, 3));
        assert_eq!(h.lut, "x.cube");
        assert!(Params::blend(&a, &b, 0.0) == a);
        assert_eq!(Params::blend(&a, &b, 2.0).exposure, 2.0);
    }

    #[test]
    fn marks_follow_the_photo_when_the_geometry_changes() {
        let (w, h) = (300, 200);
        let old = Params { spots: vec![Spot { x: 0.7, y: 0.4, r: 0.02, sx: 0.6, sy: 0.4, ..Default::default() }], ..Default::default() };
        let mut new = Params { t_rot: 6.0, t_vert: 20.0, ..old.clone() };
        remap_marks(&old, &mut new, w, h);
        let (a, b) = (Mapper::new(&old, w, h), Mapper::new(&new, w, h));
        let (s0, s1) = (&old.spots[0], &new.spots[0]);
        let p0 = a.map(s0.x * w as f32, s0.y * h as f32);
        let p1 = b.map(s1.x * w as f32, s1.y * h as f32);
        assert!((p0.0 - p1.0).abs() < 0.05 && (p0.1 - p1.1).abs() < 0.05, "{p0:?} {p1:?}");
        assert!(s1.x != s0.x && s1.r != s0.r);
    }

    #[test]
    fn a_flip_or_a_quarter_turn_changes_nothing_else() {
        // The picture flipped or turned is the picture that was on screen, flipped or turned: still straight,
        // still upright, cropped to the same part.
        let img = Rgb32FImage::from_fn(240, 160, |x, y| image::Rgb([0.5 + 0.4 * (x as f32 * 0.06).sin(), 0.5 + 0.4 * (y as f32 * 0.09).cos(), (x + y) as f32 / 400.0]));
        let crop = [0.25, 0.125, 0.0625, 0.0];
        for old in [Params { t_rot: 6.0, crop, ..Default::default() }, Params { t_rot: -3.0, t_hor: 30.0, t_vert: 40.0, crop, ..Default::default() }, Params { t_vert: -50.0, flip_h: true, crop, ..Default::default() }, Params { t_hor: 50.0, t_rot: 4.0, ..Default::default() }] {
            let was = geometry(&img, &old);
            let mut new = Params { flip_h: !old.flip_h, ..old.clone() };
            remap_marks(&old, &mut new, 240, 160);
            let mut checks = vec![("flipped", image::imageops::flip_horizontal(&was), new)];
            // (With both kinds of perspective at once the order they are applied in shows a little.)
            if old.t_vert == 0.0 || old.t_hor == 0.0 {
                for cw in [true, false] {
                    let mut new = old.clone();
                    new.rotate(cw);
                    checks.push(if cw { ("right", image::imageops::rotate90(&was), new) } else { ("left", image::imageops::rotate270(&was), new) });
                }
            }
            for (what, want, p) in checks {
                let got = geometry(&img, &p);
                assert_eq!(got.dimensions(), want.dimensions());
                let worst = got.iter().zip(want.iter()).map(|(a, b)| (a - b).abs()).fold(0f32, f32::max);
                assert!(worst < 0.01, "{what}: off by {worst}, turn {}, vertical {}, horizontal {}", old.t_rot, old.t_vert, old.t_hor);
            }
        }
    }

    #[test]
    fn a_mirrored_frame_takes_everything_on_it_along() {
        let part = |shape| MaskPart { shape, op: MaskOp::Add, invert: false };
        let masks = vec![Mask {
            parts: vec![
                part(Shape::Linear { a: [0.2, 0.1], b: [0.4, 0.5] }),
                part(Shape::Radial { c: [0.35, 0.4], rx: 0.2, ry: 0.05, angle: 25.0, feather: 50.0 }),
                part(Shape::Brush { dabs: vec![[0.1, 0.2, 0.05, 1.0]] }),
            ],
            ..Default::default()
        }];
        let spots = vec![Spot { x: 0.3, y: 0.4, r: 0.01, sx: 0.2, sy: 0.4, angle: 30.0, path: vec![[0.35, 0.45]], ..Default::default() }];
        let old = Params { t_rot: 6.0, t_hor: 10.0, crop: [0.1, 0.2, 0.05, 0.0], masks, spots, ..Default::default() };
        let mut new = old.clone();
        new.mirror();
        assert_eq!((new.flip_h, new.t_rot, new.t_hor, new.crop), (true, -6.0, -10.0, [0.05, 0.2, 0.1, 0.0]));
        // Every mark is on the same place of the photo, as it is when only the flip is set and the marks follow it.
        let mut moved = Params { flip_h: true, ..old.clone() };
        remap_marks(&old, &mut moved, 9000, 6000);
        let near = |a: f32, b: f32| assert!((a - b).abs() < 1e-3, "{a} {b}");
        let (s, m) = (&new.spots[0], &moved.spots[0]);
        for (a, b) in [(s.x, m.x), (s.sx, m.sx), (s.y, m.y), (s.path[0][0], m.path[0][0]), (s.angle, m.angle)] {
            near(a, b);
        }
        for (x, y) in new.masks[0].parts.iter().zip(&moved.masks[0].parts) {
            match (&x.shape, &y.shape) {
                (Shape::Linear { a, b }, Shape::Linear { a: c, b: d }) => (near(a[0], c[0]), near(b[0], d[0])).0,
                (Shape::Radial { c, angle, .. }, Shape::Radial { c: d, angle: e, .. }) => (near(c[0], d[0]), assert!((angle - e).abs() < 0.1)).0,
                (Shape::Brush { dabs }, Shape::Brush { dabs: e }) => near(dabs[0][0], e[0][0]),
                _ => unreachable!(),
            }
        }
        new.mirror();
        assert!((new.spots[0].x - 0.3).abs() < 1e-6 && !new.flip_h && (new.t_rot, new.crop) == (old.t_rot, old.crop));
    }

    #[test]
    fn an_oval_mask_turns_and_mirrors_with_the_photo() {
        let (w, h) = (900, 600);
        let shape = Shape::Radial { c: [0.35, 0.4], rx: 0.2, ry: 0.05, angle: 25.0, feather: 50.0 };
        let old = Params { masks: vec![Mask { parts: vec![MaskPart { shape, op: MaskOp::Add, invert: false }], ..Default::default() }], spots: vec![Spot { x: 0.5, y: 0.5, angle: 30.0, ..Default::default() }], ..Default::default() };
        let weights = |p: &Params| mask_weights(&p.masks[0], p, &Rgb32FImage::new(w, h), (w, h), (0, 0));
        // The mask as painted, carried through the same change as the photo, is the mask after the change.
        for (change, turn) in [(Params { flip_h: true, ..old.clone() }, -50.0), (Params { t_rot: 12.0, ..old.clone() }, 12.0)] {
            let mut new = change.clone();
            remap_marks(&old, &mut new, w, h);
            let painted = weights(&old);
            let carried = geometry(&Rgb32FImage::from_fn(w, h, |x, y| image::Rgb([painted[(y * w + x) as usize]; 3])), &new);
            let now = weights(&new);
            let worst = carried.pixels().zip(&now).map(|(a, b)| (a.0[0] - b).abs()).fold(0f32, f32::max);
            assert!(worst < 0.05, "off by {worst}");
            let Shape::Radial { angle, .. } = new.masks[0].parts[0].shape else { unreachable!() };
            assert!((angle - 25.0 - turn).abs() < 0.1, "{angle}");
            // A cloned patch's own turn is mirrored by a flip, and by nothing else.
            assert_eq!(new.spots[0].angle, if new.flip_h { -30.0 } else { 30.0 });
            // And back again.
            let mut back = Params { flip_h: false, t_rot: 0.0, ..new.clone() };
            remap_marks(&new, &mut back, w, h);
            let Shape::Radial { rx, ry, angle, .. } = back.masks[0].parts[0].shape else { unreachable!() };
            assert!((rx - 0.2).abs() < 1e-3 && (ry - 0.05).abs() < 1e-3 && (angle - 25.0).abs() < 0.1, "{rx} {ry} {angle}");
        }
    }

    #[test]
    fn lens_profile_straightens_and_brightens_corners() {
        let name = crate::lens::find(&crate::lens::Shot { make: "Sony".into(), lens: "FE 24-70mm F2.8 GM".into(), ..Default::default() }).unwrap().name();
        let src = Rgb32FImage::from_pixel(300, 200, image::Rgb([0.5; 3]));
        let p = Params { lens: name, lens_focal: 24.0, lens_f: 2.8, lens_crop: 1.0, ..Default::default() };
        let out = geometry(&src, &p);
        assert_eq!(out.dimensions(), (300, 200));
        // Vignetting correction lifts the corners; nothing is pulled in from outside the frame.
        let (c, m) = (out.get_pixel(1, 1).0[1], out.get_pixel(150, 100).0[1]);
        assert!(c > m && c > 0.55 && (m - 0.5).abs() < 0.01, "corner {c} middle {m}");
    }
}

#[cfg(test)]
mod fast_math {
    use super::fpow;
    #[test]
    fn fpow_matches_powf() {
        for p in [1.0 / 2.2, 2.2, 0.5, 2.0, 3.7, 0.25] {
            let mut x = 1e-7f32;
            while x < 1e4 {
                let (a, b) = (fpow(x, p), x.powf(p));
                assert!(((a - b) / b).abs() < 2e-5, "{x}^{p}: {a} vs {b}");
                x *= 1.013;
            }
        }
        assert_eq!(fpow(0.0, 2.2), 0.0);
        assert_eq!(fpow(-1.0, 2.2), 0.0);
    }
}

/// Render timings on a real photo:
/// `BENCH_FILE=photo.NEF cargo test --release bench_pipeline -- --ignored --nocapture`
/// (BENCH_HEAVY=1 or BENCH_DEFAULT=1 repeat one case, for a profiler).
#[cfg(test)]
mod bench {
    use super::*;
    use std::time::Instant;
    fn t<T>(name: &str, f: impl FnOnce() -> T) -> T { let s = Instant::now(); let r = f(); eprintln!("{name:<28} {:>8.1} ms", s.elapsed().as_secs_f64() * 1e3); r }
    #[test]
    #[ignore]
    fn bench_pipeline() {
        let path = std::env::var("BENCH_FILE").unwrap();
        if std::env::var("BENCH_HEAVY").is_ok() {
            let full = crate::load::load(std::path::Path::new(&path)).unwrap();
            let prev = crate::load::fit(&full, 1400);
            let mut p = Params::default();
            p.exposure = 0.5; p.contrast = 20.0; p.highlights = -40.0; p.shadows = 30.0; p.texture = 20.0; p.clarity = 30.0; p.dehaze = 15.0;
            p.vibrance = 20.0; p.sh_amt = 60.0; p.nr_lum = 30.0; p.nr_col = 25.0; p.gr_amt = 30.0; p.hal_amt = 30.0; p.vig = -20.0; p.t_rot = 2.0;
            p.hsl[0] = [10.0, 10.0, 0.0]; p.grade[0] = [200.0, 20.0, 0.0];
            let sc = prev.width() as f32 / full.width() as f32;
            for _ in 0..30 { t("render 1400 heavy", || render(&prev, &p, sc)); }
            return;
        }
        if std::env::var("BENCH_STAGES").is_ok() {
            let full = crate::load::load(std::path::Path::new(&path)).unwrap();
            let prev = crate::load::fit(&full, 1400);
            let sc = prev.width() as f32 / full.width() as f32;
            let mut p = Params::default();
            p.exposure = 0.5; p.contrast = 20.0; p.highlights = -40.0; p.shadows = 30.0; p.texture = 20.0; p.clarity = 30.0; p.dehaze = 15.0;
            p.vibrance = 20.0; p.sh_amt = 60.0; p.nr_lum = 30.0; p.nr_col = 25.0; p.gr_amt = 30.0; p.hal_amt = 30.0; p.vig = -20.0; p.t_rot = 2.0;
            p.hsl[0] = [10.0, 10.0, 0.0]; p.grade[0] = [200.0, 20.0, 0.0];
            let v = |name: &str, f: &dyn Fn(&mut Params)| { let mut q = p.clone(); f(&mut q); render(&prev, &q, sc); let s = Instant::now(); for _ in 0..5 { render(&prev, &q, sc); } eprintln!("{name:<20} {:>7.1} ms", s.elapsed().as_secs_f64() * 200.0); };
            v("heavy", &|_| {});
            v("no clarity/tex", &|q| { q.clarity = 0.0; q.texture = 0.0; });
            v("no dehaze", &|q| q.dehaze = 0.0);
            v("no halation", &|q| q.hal_amt = 0.0);
            v("no NR", &|q| { q.nr_lum = 0.0; q.nr_col = 0.0; });
            v("no sharpen", &|q| q.sh_amt = 0.0);
            v("no grain", &|q| q.gr_amt = 0.0);
            v("no rotate", &|q| q.t_rot = 0.0);
            v("no mixer/grade", &|q| { q.hsl[0] = [0.0; 3]; q.grade[0] = [0.0; 3]; });
            v("no mixer", &|q| { q.hsl[0] = [0.0; 3]; });
            v("no grade", &|q| { q.grade[0] = [0.0; 3]; });
            v("no vignette", &|q| { q.vig = 0.0; });
            v("no sat", &|q| { q.vibrance = 0.0; });
            return;
        }
        if std::env::var("BENCH_DEFAULT").is_ok() {
            let full = crate::load::load(std::path::Path::new(&path)).unwrap();
            for _ in 0..4 { t("render full default", || render(&full, &Params::default(), 1.0)); }
            return;
        }
        let full = t("load full", || crate::load::load(std::path::Path::new(&path)).unwrap());
        eprintln!("size {}x{}", full.width(), full.height());
        let prev = t("fit 1400", || crate::load::fit(&full, 1400));
        let p0 = Params::default();
        for _ in 0..2 { t("render 1400 default", || render(&prev, &p0, prev.width() as f32 / full.width() as f32)); }
        let mut p = Params::default();
        p.exposure = 0.5; p.contrast = 20.0; p.highlights = -40.0; p.shadows = 30.0; p.texture = 20.0; p.clarity = 30.0; p.dehaze = 15.0;
        p.vibrance = 20.0; p.sh_amt = 60.0; p.nr_lum = 30.0; p.nr_col = 25.0; p.gr_amt = 30.0; p.hal_amt = 30.0; p.vig = -20.0; p.t_rot = 2.0;
        p.hsl[0] = [10.0, 10.0, 0.0]; p.grade[0] = [200.0, 20.0, 0.0];
        let sc = prev.width() as f32 / full.width() as f32;
        for _ in 0..2 { t("render 1400 heavy", || render(&prev, &p, sc)); }
        let draft = crate::load::fit(&full, 700);
        t("render 700 heavy (drag)", || render(&draft, &p, draft.width() as f32 / full.width() as f32));
        t("render full heavy (export)", || render(&full, &p, 1.0));
        t("render full default", || render(&full, &p0, 1.0));
    }
}

#[cfg(test)]
mod edge_fuzz {
    use super::*;
    /// Tiny frames and extreme settings must render without panics or NaNs.
    #[test]
    fn tiny_and_extreme() {
        let mut variants: Vec<(&str, Params)> = vec![("default", Params::default())];
        let mut p = Params::default();
        p.clarity = 100.0; p.texture = 100.0; p.dehaze = 100.0; p.hal_amt = 100.0; p.gr_amt = 100.0; p.nr_lum = 100.0; p.nr_col = 100.0; p.o_fringe = 20.0; p.vig = -100.0; p.sh_amt = 150.0;
        variants.push(("heavy", p.clone()));
        let mut q = p.clone(); q.crop = [0.49, 0.49, 0.49, 0.49]; variants.push(("tiny crop", q));
        let mut q = p.clone(); q.crop = [0.6, 0.0, 0.6, 0.0]; variants.push(("overlap crop", q));
        let mut q = p.clone(); q.t_rot = 45.0; q.t_vert = 100.0; q.t_hor = -100.0; q.t_scale = 50.0; q.o_dist = 100.0; variants.push(("geometry", q));
        let mut q = p.clone(); q.rot90 = 3; q.flip_h = true; variants.push(("rot90", q));
        let mut q = p.clone(); q.border = Border { width: 100.0, white: true, aspect: 0.8, caption: "ferrotype".into() }; variants.push(("border", q));
        let mut q = p.clone(); q.neg.enabled = true; variants.push(("negative", q));
        let mut q = p.clone(); q.spots = vec![Spot { x: 0.5, y: 0.5, r: 0.5, sx: 0.9, sy: 0.1, path: vec![[0.1, 0.1], [0.9, 0.9]], clone: false, angle: 30.0, ..Default::default() }]; variants.push(("spots", q));
        let mut q = p.clone(); q.masks = vec![Mask { parts: vec![MaskPart { shape: Shape::Radial { c: [0.5, 0.5], rx: 0.0, ry: 0.0, angle: 0.0, feather: 100.0 }, op: MaskOp::Add, invert: false }, MaskPart { shape: Shape::Linear { a: [0.5, 0.5], b: [0.5, 0.5] }, op: MaskOp::Add, invert: false }, MaskPart { shape: Shape::Brush { dabs: vec![[0.5, 0.5, 0.0, 1.0]] }, op: MaskOp::Add, invert: false }, MaskPart { shape: Shape::Luminance { lo: 0.5, hi: 0.5, soft: 0.0 }, op: MaskOp::Intersect, invert: true }], opacity: 100.0, feather: 100.0, ..Default::default() }]; variants.push(("masks", q));
        let mut q = p.clone(); q.curves = [vec![[0.5, 0.5]], vec![[0.0, 1.0], [1.0, 0.0]], vec![[0.3, 0.3], [0.3, 0.6]], vec![]]; variants.push(("curves", q));
        let mut q = p.clone(); q.exposure = 5.0; q.temp = 50000.0; q.tint = 150.0; variants.push(("extreme wb", q));
        let mut q = p.clone(); q.lut = "/nonexistent.cube".into(); q.lut_amt = 100.0; variants.push(("missing lut", q));
        for (w, h) in [(1, 1), (1, 9), (9, 1), (2, 2), (3, 300), (300, 3), (17, 13)] {
            let img = Rgb32FImage::from_fn(w, h, |x, y| image::Rgb([(x as f32 * 0.37).fract(), (y as f32 * 0.21).fract(), 0.5]));
            for (name, p) in &variants {
                for sc in [1.0, 0.05] {
                    let o = render(&img, p, sc);
                    assert!(o.iter().all(|v| v.is_finite()), "NaN in {w}x{h} {name} at scale {sc}");
                }
            }
        }
    }
}

/// The stage cache must never show a stale picture: whatever changes, a cached render is the plain render.
#[cfg(test)]
mod cache_tests {
    use super::*;
    use serde_json::Value;
    use std::sync::Arc;

    fn picture() -> Arc<Rgb32FImage> {
        // Gradients, a bright lamp (halation), texture (sharpening, clarity), a dust speck (healing).
        Arc::new(Rgb32FImage::from_fn(96, 64, |x, y| {
            let (u, v) = (x as f32 / 96.0, y as f32 / 64.0);
            let lamp = if (x as i32 - 70).pow(2) + (y as i32 - 20).pow(2) < 16 { 3.0 } else { 0.0 };
            let tex = ((x * 7 + y * 13) % 11) as f32 / 110.0;
            let dust = if (40..43).contains(&x) && (30..33).contains(&y) { 0.0 } else { 1.0 };
            image::Rgb([(0.05 + u * 0.6 + tex + lamp) * dust, (0.08 + v * 0.5 + tex * 0.5 + lamp) * dust, (0.3 - u * 0.2 + v * 0.3 + lamp) * dust])
        }))
    }

    fn cube() -> String {
        let path = std::env::temp_dir().join(format!("ferrotype-cache-test-{}.cube", std::process::id()));
        let mut text = String::from("LUT_3D_SIZE 2\n");
        for b in 0..2 {
            for g in 0..2 {
                for r in 0..2 {
                    text += &format!("{} {} {}\n", r as f32 * 0.9, g as f32 * 0.8 + 0.1, b);
                }
            }
        }
        std::fs::write(&path, text).unwrap();
        path.to_string_lossy().into_owned()
    }

    /// An edit with every stage busy: geometry, healing, halation, local contrast, colour, grain, detail, masks.
    fn busy() -> Params {
        let mut p = Params::default();
        (p.temp, p.tint, p.exposure, p.contrast, p.highlights, p.shadows, p.whites, p.blacks) = (6100.0, 8.0, 0.4, 20.0, -30.0, 25.0, 8.0, -6.0);
        (p.texture, p.clarity, p.dehaze, p.vibrance, p.saturation) = (20.0, 30.0, 15.0, 20.0, 5.0);
        (p.c_hi, p.c_li, p.c_da, p.c_sh) = (5.0, -6.0, 7.0, -8.0);
        p.hsl[0] = [10.0, 10.0, -5.0];
        p.hsl[5] = [-12.0, 20.0, 6.0];
        p.grade[0] = [200.0, 20.0, 4.0];
        p.grade[3] = [40.0, 10.0, -3.0];
        (p.sh_amt, p.sh_mask, p.nr_lum, p.nr_col, p.o_fringe) = (60.0, 20.0, 30.0, 25.0, 10.0);
        (p.o_dist, p.o_vig, p.t_vert, p.t_hor, p.t_rot, p.t_scale) = (6.0, 10.0, 4.0, -3.0, 2.0, 104.0);
        p.crop = [0.04, 0.03, 0.05, 0.02];
        (p.vig, p.vig_round, p.vig_hi, p.gr_amt, p.hal_amt) = (-20.0, 10.0, 20.0, 30.0, 30.0);
        p.curves[0] = vec![[0.0, 0.03], [0.5, 0.56], [1.0, 0.97]];
        p.curves[2] = vec![[0.0, 0.0], [0.4, 0.45], [1.0, 1.0]];
        (p.cal_sh, p.cal) = (5.0, [[4.0, 6.0], [-3.0, 5.0], [2.0, -4.0]]);
        p.cam_curve = vec![[0.01, 0.012], [0.1, 0.16], [0.5, 0.7], [1.0, 1.0]];
        p.profile = Some(crate::calib::ColorProfile { name: "t".into(), m: [[1.02, -0.01, -0.01], [0.01, 0.97, 0.02], [0.0, 0.03, 0.97]] });
        p.spots = vec![Spot { x: 0.43, y: 0.49, r: 0.04, sx: 0.55, sy: 0.6, ..Default::default() }];
        p.border = Border { width: 3.0, white: true, aspect: 0.0, caption: String::new() };
        p.masks = vec![
            Mask { parts: vec![MaskPart { shape: Shape::Linear { a: [0.5, 0.1], b: [0.5, 0.9] }, op: MaskOp::Add, invert: false }], adj: Params { exposure: 0.8, contrast: 10.0, ..Default::default() }, feather: 10.0, ..Default::default() },
            Mask { parts: vec![MaskPart { shape: Shape::Luminance { lo: 0.3, hi: 0.8, soft: 0.1 }, op: MaskOp::Add, invert: false }, MaskPart { shape: Shape::Radial { c: [0.6, 0.5], rx: 0.3, ry: 0.2, angle: 10.0, feather: 40.0 }, op: MaskOp::Intersect, invert: false }], adj: Params { saturation: 30.0, sh_amt: 70.0, temp: 5200.0, ..Default::default() }, opacity: 80.0, ..Default::default() },
        ];
        p
    }

    /// Every way to change one thing in `v`: each number moved, each switch flipped, each text and empty value
    /// replaced, each list one longer and one shorter. With the path of what changed.
    fn changes(v: &Value, path: &str, out: &mut Vec<(String, Value)>, root: &Value) {
        let put = |new: Value| {
            let mut r = root.clone();
            *r.pointer_mut(path).unwrap() = new;
            r
        };
        match v {
            Value::Number(n) => {
                let x = n.as_f64().unwrap();
                let moved = if n.is_f64() { serde_json::json!(if x.abs() <= 1.0 { x + 0.07 } else { x * 1.1 + 1.0 }) } else { serde_json::json!(n.as_i64().unwrap() + 1) };
                out.push((path.into(), put(moved)));
            }
            Value::Bool(b) => out.push((path.into(), put(Value::Bool(!b)))),
            Value::String(s) => {
                for t in ["x", "colour", "cubic", "Frontier", "Linear", "ektar100", "hp5"] {
                    if t != s {
                        out.push((format!("{path}={t}"), put(Value::String(t.into()))));
                    }
                }
            }
            Value::Null => {
                out.push((format!("{path}=base"), put(serde_json::json!([0.8, 0.5, 0.3]))));
                out.push((format!("{path}=levels"), put(serde_json::json!([[0.1, 1.2], [0.2, 1.4], [0.3, 1.6]]))));
            }
            Value::Array(a) => {
                for (i, e) in a.iter().enumerate() {
                    changes(e, &format!("{path}/{i}"), out, root);
                }
                if let Some(first) = a.first() {
                    let mut longer = a.clone();
                    longer.push(first.clone());
                    out.push((format!("{path}+"), put(Value::Array(longer))));
                    out.push((format!("{path}-"), put(Value::Array(a[..a.len() - 1].to_vec()))));
                }
            }
            Value::Object(o) => {
                for (k, e) in o {
                    changes(e, &format!("{path}/{k}"), out, root);
                }
            }
        }
    }

    fn same(a: &Rgb32FImage, b: &Rgb32FImage) -> bool {
        a.dimensions() == b.dimensions() && a.as_raw().iter().zip(b.as_raw()).all(|(x, y)| x.to_bits() == y.to_bits())
    }

    /// From `start`, change each setting in turn and back, rendering through one cache all the way: every
    /// cached picture must be the plain render's, bit for bit.
    fn sweep(start: &Params, scale: f32, win: Option<Window>) -> usize {
        let src = picture();
        let mut cache = Cache::default();
        let root = serde_json::to_value(start).unwrap();
        let mut list = vec![];
        changes(&root, "", &mut list, &root);
        let plain0 = render_window(&src, start, scale, win);
        let mut tried = 0;
        for (what, v) in list {
            // Not every edit of the saved form is a valid setting (an unknown film type, say): those are skipped.
            let Ok(q) = serde_json::from_value::<Params>(v) else { continue };
            if q == *start {
                continue;
            }
            // Old-style filters only render as the masks they become; a window can't analyse a negative.
            if !q.grads.is_empty() || !q.brushes.is_empty() {
                continue;
            }
            let cached = render_cached(&src, &q, scale, win, &mut cache).clone();
            assert!(same(&cached, &render_window(&src, &q, scale, win)), "stale after changing {what}");
            let back = render_cached(&src, start, scale, win, &mut cache).clone();
            assert!(same(&back, &plain0), "stale after changing {what} back");
            tried += 1;
        }
        tried
    }

    #[test]
    fn cached_render_is_the_plain_render_whatever_changes() {
        let mut p = busy();
        p.lut = cube();
        p.lut_amt = 60.0;
        assert!(sweep(&p, 0.5, None) > 250);
        // Film-layer grain and halation, AgX, black and white, luminosity curve, no masks, no border.
        let mut f = busy();
        (f.gr_type, f.hal_film, f.hal_remjet, f.agx, f.bw, f.curve_lum) = (crate::film::GrainType::Colour, true, false, true, true, true);
        f.bw_mix[2] = 30.0;
        (f.masks, f.border) = (vec![], Border::default());
        assert!(sweep(&f, 1.0, None) > 150);
        // A plain unedited photo.
        assert!(sweep(&Params::default(), 1.0, None) > 150);
        let _ = std::fs::remove_file(cube());
    }

    #[test]
    fn cached_negative_is_the_plain_render_whatever_changes() {
        let mut n = Params::default();
        n.neg.enabled = true;
        (n.neg.density, n.neg.contrast, n.neg.cy, n.neg.print_exp) = (10.0, 15.0, 8.0, 0.3);
        n.neg.greys = vec![[0.4, 0.3, 0.2], [0.2, 0.12, 0.07]];
        (n.exposure, n.contrast, n.clarity) = (0.2, 10.0, 15.0);
        n.spots = vec![Spot { x: 0.43, y: 0.49, r: 0.04, sx: 0.55, sy: 0.6, ..Default::default() }];
        assert!(sweep(&n, 0.5, None) > 150);
        // Roll lock (base and levels set), as a 1:1 window needs.
        (n.neg.base, n.neg.levels) = (Some([0.9, 0.6, 0.4]), Some([[0.05, 1.3], [0.1, 1.5], [0.2, 1.8]]));
        assert!(sweep(&n, 1.0, Some([20, 10, 50, 40])) > 150);
    }

    #[test]
    fn cached_window_is_the_plain_window_whatever_changes() {
        assert!(sweep(&busy(), 1.0, Some([30, 12, 40, 36])) > 250);
    }

    #[test]
    fn cache_reruns_only_the_stages_a_change_touches() {
        let src = picture();
        let mut c = Cache::default();
        let mut p = Params { clarity: 20.0, hal_amt: 20.0, t_rot: 1.0, ..Default::default() };
        let run = |p: &Params, c: &mut Cache| {
            let out = render_cached(&src, p, 1.0, None, c).clone();
            assert!(same(&out, &render(&src, p, 1.0)));
            c.ran
        };
        assert_eq!(run(&p, &mut c), Ran { base: 1, neg: 0, lin: 1, tone: 1, detail: 1, weights: 0 });
        // Nothing changed, or only what no render reads: nothing runs.
        assert_eq!(run(&p, &mut c), Ran::default());
        (p.rating, p.flag, p.label, p.keywords, p.title) = (4, 1, 2, vec!["a".into()], "t".into());
        assert_eq!(run(&p, &mut c), Ran::default());
        p.sh_amt = 80.0;
        assert_eq!(run(&p, &mut c), Ran { detail: 1, ..Default::default() });
        p.contrast = 30.0;
        assert_eq!(run(&p, &mut c), Ran { tone: 1, detail: 1, ..Default::default() });
        p.clarity = 45.0;
        assert_eq!(run(&p, &mut c), Ran { tone: 1, detail: 1, ..Default::default() });
        p.vig = -30.0;
        assert_eq!(run(&p, &mut c), Ran { tone: 1, detail: 1, ..Default::default() });
        p.exposure = 0.5;
        assert_eq!(run(&p, &mut c), Ran { lin: 1, tone: 1, detail: 1, ..Default::default() });
        p.hal_size = 60.0;
        assert_eq!(run(&p, &mut c), Ran { lin: 1, tone: 1, detail: 1, ..Default::default() });
        p.t_rot = 2.0;
        assert_eq!(run(&p, &mut c), Ran { base: 1, lin: 1, tone: 1, detail: 1, ..Default::default() });
        p.neg.enabled = true;
        assert_eq!(run(&p, &mut c), Ran { neg: 1, lin: 1, tone: 1, detail: 1, ..Default::default() });
        p.neg.density = 20.0;
        assert_eq!(run(&p, &mut c), Ran { neg: 1, lin: 1, tone: 1, detail: 1, ..Default::default() });
        p.contrast = 10.0;
        assert_eq!(run(&p, &mut c), Ran { tone: 1, detail: 1, ..Default::default() });
        // A border is added to the finished picture: no stage runs.
        p.border.width = 4.0;
        assert_eq!(run(&p, &mut c), Ran::default());
    }

    #[test]
    fn dragging_a_masks_setting_leaves_the_rest_alone() {
        let src = picture();
        let mut c = Cache::default();
        let part = |shape: Shape| vec![MaskPart { shape, op: MaskOp::Add, invert: false }];
        let mut p = Params { contrast: 10.0, ..Default::default() };
        p.masks = vec![
            Mask { parts: part(Shape::Linear { a: [0.5, 0.0], b: [0.5, 1.0] }), adj: Params { exposure: 0.5, ..Default::default() }, ..Default::default() },
            Mask { parts: part(Shape::Luminance { lo: 0.2, hi: 0.9, soft: 0.1 }), adj: Params { saturation: 20.0, ..Default::default() }, ..Default::default() },
        ];
        let run = |p: &Params, c: &mut Cache| {
            let out = render_cached(&src, p, 1.0, None, c).clone();
            assert!(same(&out, &render(&src, p, 1.0)));
            c.ran
        };
        assert_eq!(run(&p, &mut c), Ran { base: 1, neg: 0, lin: 3, tone: 3, detail: 3, weights: 2 });
        // One mask's own setting: that mask alone, from the stage the setting belongs to.
        p.masks[0].adj.exposure = 0.9;
        assert_eq!(run(&p, &mut c), Ran { lin: 1, tone: 1, detail: 1, ..Default::default() });
        p.masks[1].adj.saturation = 35.0;
        assert_eq!(run(&p, &mut c), Ran { tone: 1, detail: 1, ..Default::default() });
        // Moving a mask: its weights only.
        p.masks[0].parts = part(Shape::Linear { a: [0.4, 0.0], b: [0.6, 1.0] });
        assert_eq!(run(&p, &mut c), Ran { weights: 1, ..Default::default() });
        // A setting of the whole photo: every set of settings, and the mask that reads the picture.
        p.contrast = 25.0;
        assert_eq!(run(&p, &mut c), Ran { tone: 3, detail: 3, weights: 1, ..Default::default() });
        // Hiding a mask drops it.
        p.masks[0].hidden = true;
        let _ = run(&p, &mut c);
        assert_eq!(c.slots.len(), 2);
    }

    #[test]
    fn cache_starts_again_for_another_picture() {
        let (a, b) = (picture(), Arc::new(Rgb32FImage::from_pixel(96, 64, image::Rgb([0.2, 0.3, 0.4]))));
        let p = Params { exposure: 0.3, ..Default::default() };
        let mut c = Cache::default();
        let first = render_cached(&a, &p, 1.0, None, &mut c).clone();
        // Same size and settings, another picture (and another scale, another window): nothing is reused.
        assert!(same(&render_cached(&b, &p, 1.0, None, &mut c).clone(), &render(&b, &p, 1.0)));
        assert_eq!(c.ran.base, 1);
        assert!(same(&render_cached(&a, &p, 1.0, None, &mut c).clone(), &first));
        assert!(same(&render_cached(&a, &p, 0.5, None, &mut c).clone(), &render(&a, &p, 0.5)));
        assert_eq!(c.ran.base, 1);
        assert!(same(&render_cached(&a, &p, 0.5, Some([8, 8, 40, 30]), &mut c).clone(), &render_window(&a, &p, 0.5, Some([8, 8, 40, 30]))));
        assert_eq!(c.ran.base, 1);
        assert!(c.bytes() > 0);
        c.clear();
        assert_eq!(c.bytes(), 0);
    }
}
