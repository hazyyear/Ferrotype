//! Undo history: what each step is called, and moving back and forth through it.
use super::*;
use serde_json::Value;

/// One row of the History list: what changed and its new value, and the preset on the photo after it.
#[derive(Clone, Default)]
pub(super) struct Step {
    pub name: String,
    pub val: String,
    pub applied: Option<Applied>,
    /// Made with the arrow keys: more presses on the same setting join it, so ten nudges are one step.
    nudged: bool,
}

impl Step {
    pub fn opened() -> Step {
        Step { name: "Opened".into(), ..Default::default() }
    }
}

/// The preset on the photo: the settings without it, with all of it, and how much of it is on (0–200 %).
#[derive(Clone)]
pub(super) struct Applied {
    pub name: String,
    pub base: Arc<Params>,
    pub full: Arc<Params>,
    pub amt: f32,
}

impl Applied {
    /// The settings at the amount set. Past 100 % every slider stops at its end: at 200 % a preset with Saturation
    /// −100 asked for −200, which turned the colours inside out.
    pub fn mixed(&self, amt: f32) -> Params {
        if amt == 100.0 {
            return self.full.as_ref().clone();
        }
        let mut p = Params::blend(&self.base, &self.full, amt / 100.0);
        p.sanitize();
        p
    }

    /// Whether any of what the preset set is still there. Once it has all been put back or changed by hand, the
    /// preset isn't on the photo any more.
    fn still_on(&self, now: &Params) -> bool {
        // "Ferro Natural" on an untouched photo sets nothing: it is on until the look is changed at all.
        if crate::presets::changed_keys(&self.base, &self.full).is_empty() {
            return crate::presets::changed_keys(&self.full, now).is_empty();
        }
        let map = |p: &Params| serde_json::to_value(p).unwrap_or_default();
        let (base, set, now) = (map(&self.base), map(&self.mixed(self.amt)), map(now));
        let mut keys = NAMES.iter().filter(|(k, ..)| base.get(k) != set.get(k)).peekable();
        keys.peek().is_none() || keys.any(|(k, ..)| now.get(k) == set.get(k))
    }
}

/// The photo's history kept while you look at others, so coming back to it can still be undone.
pub(super) struct PastHistory {
    pub photo: PathBuf,
    history: Vec<Params>,
    steps: Vec<Step>,
    pos: usize,
}

/// Undo steps kept for photos that aren't open, over all of them.
const PAST_STEPS: usize = 600;

/// How a setting's value reads in the history list: as on its slider.
#[derive(Clone, Copy, PartialEq)]
enum Fmt {
    /// +25, −10
    Signed,
    /// 40
    Plain,
    /// +0.50
    Stops,
    /// As shot, +800 K
    Kelvin,
    /// 1.5
    Tenths,
    /// +2.3°
    Degrees,
    /// On, Off
    Switch,
    /// Named only.
    Text,
}
use Fmt::*;

/// Every setting in the edits file, by the name it has in the panel.
const NAMES: &[(&str, &str, Fmt)] = &[
    ("temp", "Temp", Kelvin), ("tint", "Tint", Signed), ("exposure", "Exposure", Stops), ("contrast", "Contrast", Signed), ("highlights", "Highlights", Signed),
    ("shadows", "Shadows", Signed), ("whites", "Whites", Signed), ("blacks", "Blacks", Signed), ("texture", "Texture", Signed), ("clarity", "Clarity", Signed),
    ("dehaze", "Dehaze", Signed), ("vibrance", "Vibrance", Signed), ("saturation", "Saturation", Signed), ("bw", "Black & white", Switch), ("agx", "Gentle bright tones", Switch),
    ("c_hi", "Curve highlights", Signed), ("c_li", "Curve lights", Signed), ("c_da", "Curve darks", Signed), ("c_sh", "Curve shadows", Signed),
    ("curves", "Point curve", Text), ("curve_lum", "Curve brightness only", Switch),
    ("hsl", "Colour mixer", Text), ("bw_mix", "B&W mixer", Text), ("bw_sens", "Film sees", Text),
    ("grade", "Colour grading", Text), ("g_blend", "Grading blending", Plain), ("g_bal", "Grading balance", Signed),
    ("sh_amt", "Sharpening", Plain), ("sh_rad", "Sharpening radius", Tenths), ("sh_det", "Sharpening detail", Plain), ("sh_mask", "Sharpening masking", Plain),
    ("nr_lum", "Noise reduction", Plain), ("nr_det", "Noise detail", Plain), ("nr_col", "Colour noise", Plain), ("ai_nr", "AI denoise", Plain),
    ("o_dist", "Distortion", Signed), ("o_vig", "Lens vignetting", Signed), ("o_fringe", "Defringe", Tenths),
    ("lens", "Lens profile", Text), ("lens_dist", "Profile distortion", Plain), ("lens_vig", "Profile vignetting", Plain), ("lens_focal", "Focal length", Plain),
    ("lens_f", "Lens aperture", Tenths), ("lens_crop", "Lens crop factor", Tenths),
    ("t_vert", "Vertical", Signed), ("t_hor", "Horizontal", Signed), ("t_rot", "Rotate", Degrees), ("t_scale", "Scale", Plain), ("flip_h", "Flip", Switch), ("crop", "Crop", Text),
    ("rot90", "Quarter turn", Text),
    ("vig", "Vignette", Signed), ("vig_mid", "Vignette midpoint", Plain), ("vig_round", "Vignette roundness", Signed), ("vig_fea", "Vignette feather", Plain), ("vig_hi", "Vignette highlights", Plain),
    ("gr_amt", "Grain", Plain), ("gr_size", "Grain size", Plain), ("gr_rough", "Grain roughness", Plain), ("gr_hi", "Highlight grain", Plain), ("gr_type", "Grain type", Text), ("gr_color", "Grain colour", Plain),
    ("hal_amt", "Halation", Plain), ("hal_size", "Halation size", Plain), ("hal_thr", "Halation threshold", Plain), ("hal_film", "Film-layer halation", Switch), ("hal_remjet", "Remjet backing", Switch),
    ("format", "Film format", Text), ("fs_stock", "Film stock", Text), ("fs_print", "Printed on", Text), ("fs_dir", "DIR couplers", Plain), ("fs_scatter", "Emulsion scatter", Switch),
    ("lut", "Colour look", Text), ("lut_amt", "Colour look amount", Plain),
    ("cal_sh", "Shadows tint", Signed), ("cal", "Calibration", Text), ("profile", "Colour profile", Text), ("dcp", "Camera profile", Text), ("dcp_tone", "Profile tone curve", Switch),
    ("neg", "Negative", Text), ("ir_clean", "Infrared clean", Plain), ("border", "Border", Text), ("spots", "Heal", Text), ("masks", "Masks", Text), ("grads", "Masks", Text), ("brushes", "Masks", Text),
    ("rating", "Rating", Text), ("flag", "Flag", Text), ("label", "Colour label", Text), ("snapshots", "Snapshots", Text),
    ("keywords", "Keywords", Text), ("title", "Title", Text), ("caption", "Caption", Text), ("gps", "Location", Text),
    ("cam_curve", "Camera curve", Text), ("process", "Camera curve", Text), ("strip_frame", "Strip frame", Text),
];

const HUES: [&str; 8] = ["Red", "Orange", "Yellow", "Green", "Aqua", "Blue", "Purple", "Magenta"];

/// `v` as it reads on a slider: a real minus sign, and no sign on a zero.
fn value(v: f64, f: Fmt) -> String {
    let sign = |s: String| if s.trim_start_matches(['+', '-']).chars().all(|c| matches!(c, '0' | '.')) { s.trim_start_matches(['+', '-']).to_string() } else { s.replace('-', "\u{2212}") };
    match f {
        Signed => sign(format!("{v:+.0}")),
        Plain => format!("{v:.0}"),
        Stops => sign(format!("{v:+.2}")),
        Tenths => format!("{v:.1}"),
        Degrees => sign(format!("{v:+.1}")) + "°",
        Kelvin => if (v - 5500.0).abs() < 0.5 { "As shot".into() } else { sign(format!("{:+.0}", v - 5500.0)) + " K" },
        Switch | Text => String::new(),
    }
}

/// The cells of a table of settings that differ: (row, column, new value).
fn cells<const N: usize, const M: usize>(a: &[[f32; N]; M], b: &[[f32; N]; M]) -> Vec<(usize, usize, f32)> {
    (0..M).flat_map(|r| (0..N).map(move |c| (r, c))).filter(|(r, c)| a[*r][*c] != b[*r][*c]).map(|(r, c)| (r, c, b[r][c])).collect()
}

/// What changed between two settings, in the panel's words, and the new value: ("Exposure", "+0.50").
pub(super) fn describe_change(a: &Params, b: &Params) -> (String, String) {
    let (ja, jb) = (serde_json::to_value(a).unwrap_or_default(), serde_json::to_value(b).unwrap_or_default());
    let changed: Vec<&(&str, &str, Fmt)> = NAMES.iter().filter(|(k, ..)| ja.get(k) != jb.get(k)).collect();
    let is = |keys: &[&str]| !changed.is_empty() && changed.iter().all(|(k, ..)| keys.contains(k));
    let plain = |n: &str| (n.to_string(), String::new());
    // A toner sets several grading values at once: name the toner, not "Colour grading".
    if b.bw && is(&["grade", "g_bal"]) && let Some(i) = develop::toner_of(b) {
        return (format!("Toner {}", develop::TONERS[i].0), String::new());
    }
    if is(&["temp", "tint"]) && changed.len() == 2 {
        return ("White balance".into(), format!("{}, {}", value(b.temp as f64, Kelvin), value(b.tint as f64, Signed)));
    }
    if is(&["lens", "lens_focal", "lens_f", "lens_crop"]) && a.lens != b.lens {
        return ("Lens profile".into(), if b.lens.is_empty() { "Off" } else { "On" }.into());
    }
    match changed.as_slice() {
        [] => plain("No change"),
        [(k, n, f)] => match *k {
            "hsl" => match cells(&a.hsl, &b.hsl).as_slice() {
                [(r, c, v)] => (format!("{} {}", HUES[*r], ["hue", "saturation", "luminance"][*c]), value(*v as f64, Signed)),
                _ => plain(n),
            },
            "cal" => match cells(&a.cal, &b.cal).as_slice() {
                [(r, c, v)] => (format!("{} primary {}", ["Red", "Green", "Blue"][*r], ["hue", "saturation"][*c]), value(*v as f64, Signed)),
                _ => plain(n),
            },
            "bw_mix" => match (0..8).filter(|i| a.bw_mix[*i] != b.bw_mix[*i]).collect::<Vec<_>>().as_slice() {
                [i] => (format!("B&W mixer {}", HUES[*i].to_lowercase()), value(b.bw_mix[*i] as f64, Signed)),
                _ => plain(n),
            },
            "grade" => {
                let zone = |r: usize| ["Shadows", "Midtones", "Highlights", "Global"][r];
                match cells(&a.grade, &b.grade).as_slice() {
                    [(r, c, v)] => (format!("{} grading {}", zone(*r), ["hue", "saturation", "luminance"][*c]), value(*v as f64, if *c == 2 { Signed } else { Plain })),
                    many if !many.is_empty() && many.iter().all(|m| m.0 == many[0].0) => { let r = many[0].0; (format!("{} grading", zone(r)), format!("{:.0}°, {:.0}", b.grade[r][0], b.grade[r][1])) }
                    _ => plain(n),
                }
            }
            "curves" => match (0..4).filter(|i| a.curves[*i] != b.curves[*i]).collect::<Vec<_>>().as_slice() {
                [i] => (if *i == 0 { n.to_string() } else { format!("{} curve", ["", "Red", "Green", "Blue"][*i]) }, if b.curves[*i].is_empty() { "Straight".into() } else { String::new() }),
                _ => plain(n),
            },
            "crop" => (n.to_string(), if b.crop == [0.0; 4] { "Off".into() } else { String::new() }),
            "rot90" => plain(match (b.rot90 + 4 - a.rot90) % 4 { 1 => "Rotate right", 3 => "Rotate left", _ => "Rotate 180°" }),
            "rating" => (n.to_string(), if b.rating == 0 { "None".into() } else { format!("{} star{}", b.rating, if b.rating == 1 { "" } else { "s" }) }),
            "flag" => plain(match b.flag { 1 => "Picked", -1 => "Rejected", _ => "Flag cleared" }),
            "label" => (n.to_string(), crate::xmp::LABELS.get(b.label as usize).filter(|l| !l.is_empty()).unwrap_or(&"None").to_string()),
            "spots" => plain(&describe_spots(a, b)),
            "masks" => describe_masks(a, b),
            "neg" => describe_negative(ja.get("neg"), jb.get("neg")),
            "fs_stock" | "fs_print" | "dcp" | "lut" | "profile" => (n.to_string(), if matches!(jb.get(*k), None | Some(Value::Null)) || jb.get(*k).and_then(Value::as_str) == Some("") { "None".into() } else { String::new() }),
            _ => match jb.get(*k) {
                Some(Value::Bool(on)) => (n.to_string(), if *on { "On" } else { "Off" }.into()),
                Some(v) if *f != Text => (n.to_string(), v.as_f64().map_or(String::new(), |v| value(v, *f))),
                _ => plain(n),
            },
        },
        // Turning a photo carries its crop, spots and masks along.
        many if many.iter().any(|(k, ..)| *k == "rot90") => plain(match (b.rot90 + 4 - a.rot90) % 4 { 1 => "Rotate right", 3 => "Rotate left", _ => "Rotate 180°" }),
        // Choosing a film stock sets its grain and halation too.
        many if many.iter().any(|(k, ..)| *k == "fs_stock") && many.iter().all(|(k, ..)| ["fs_", "gr_", "hal_"].iter().any(|g| k.starts_with(g))) => {
            ("Film stock".into(), if b.fs_stock.is_empty() { "None".into() } else { String::new() })
        }
        // Upright (or its Off button) moves several transform sliders at once, and the crop inside them.
        many if many.iter().all(|(k, ..)| k.starts_with("t_") || *k == "crop") => plain("Straighten"),
        // Geometry moves the marks on the photo with it.
        many if many.iter().filter(|(k, ..)| !["spots", "masks"].contains(k)).count() == 1 && many.len() > 1 => {
            let same = Params { spots: a.spots.clone(), masks: a.masks.clone(), ..b.clone() };
            describe_change(a, &same)
        }
        many => match develop::PASTE_GROUPS.iter().find(|g| many.iter().all(|(k, ..)| g.1.contains(k))) {
            Some(g) => (g.0.to_string(), format!("{} settings", many.len())),
            None => (format!("{} settings", many.len()), String::new()),
        },
    }
}

fn describe_spots(a: &Params, b: &Params) -> String {
    let kind = |s: &develop::Spot| if s.avoid { "avoid area" } else if s.red_eye { "red eye" } else if s.fill { "fill" } else if s.clone { "clone" } else { "heal" };
    let (n, m) = (a.spots.len(), b.spots.len());
    if m == n + 1 {
        let k = kind(&b.spots[m - 1]);
        return format!("{}{}", k[..1].to_uppercase(), &k[1..]);
    }
    if m > n {
        return format!("Healed {} spots", m - n);
    }
    if m < n {
        return if m == 0 && n > 1 { "Removed all heal spots".into() } else { format!("Removed {}", if n - m == 1 { "a heal spot".into() } else { format!("{} heal spots", n - m) }) };
    }
    match a.spots.iter().zip(&b.spots).filter(|(x, y)| x != y).collect::<Vec<_>>().as_slice() {
        // Only a fill's variant moved: "Try another fill".
        [(x, y)] if x.variant != y.variant => "Another fill".into(),
        [(x, y)] if (x.sx, x.sy) != (y.sx, y.sy) => "Moved a heal source".into(),
        [(x, y)] if kind(x) != kind(y) => format!("Spot changed to {}", kind(y)),
        [(x, y)] if x.angle != y.angle => "Turned a heal source".into(),
        _ => "Heal".into(),
    }
}

fn describe_masks(a: &Params, b: &Params) -> (String, String) {
    let plain = |n: String| (n, String::new());
    let (n, m) = (a.masks.len(), b.masks.len());
    if m == n + 1 {
        let new = (0..n).find(|i| a.masks[*i] != b.masks[*i]).unwrap_or(n);
        return plain(format!("Added {}", b.masks[new].name));
    }
    if n == m + 1 {
        let gone = (0..m).find(|i| a.masks[*i] != b.masks[*i]).unwrap_or(m);
        return plain(format!("Deleted {}", a.masks[gone].name));
    }
    let diff: Vec<usize> = if n == m { (0..n).filter(|i| a.masks[*i] != b.masks[*i]).collect() } else { vec![] };
    let [i] = diff.as_slice() else { return plain("Masks".into()) };
    let (x, y) = (&a.masks[*i], &b.masks[*i]);
    let name = &y.name;
    if x.name != y.name {
        return plain(format!("Renamed {} to {name}", x.name));
    }
    if x.hidden != y.hidden {
        return plain(format!("{} {name}", if y.hidden { "Hid" } else { "Showed" }));
    }
    if x.invert != y.invert {
        return plain(format!("Inverted {name}"));
    }
    if x.opacity != y.opacity {
        return (format!("{name}: Opacity"), value(y.opacity as f64, Plain));
    }
    if x.feather != y.feather {
        return (format!("{name}: Feather"), value(y.feather as f64, Plain));
    }
    if x.adj != y.adj {
        if y.adj == Params::default() {
            return plain(format!("{name}: Reset"));
        }
        let (what, val) = describe_change(&x.adj, &y.adj);
        // As on the mask's own sliders: Temp runs from −100 to 100 there, and Sharpness and Colour noise are kept
        // as an offset from the photo's defaults.
        let d = Params::default();
        let val = match what.as_str() {
            "Sharpening" => value((y.adj.sh_amt - d.sh_amt) as f64, Signed),
            "Colour noise" => value((y.adj.nr_col - d.nr_col) as f64, Signed),
            "Temp" => value(((y.adj.temp - d.temp) / 30.0) as f64, Signed),
            _ => val,
        };
        return (format!("{name}: {what}"), val);
    }
    match (x.parts.len(), y.parts.len()) {
        (p, q) if q == p + 1 => {
            let part = &y.parts[q - 1];
            let how = if q == 1 { "Drew" } else { match part.op { develop::MaskOp::Add => "Added to", develop::MaskOp::Subtract => "Subtracted from", develop::MaskOp::Intersect => "Intersected" } };
            plain(format!("{how} {name}"))
        }
        (p, q) if q < p => plain(format!("Removed a shape from {name}")),
        _ if x.parts.iter().zip(&y.parts).any(|(s, t)| matches!((&s.shape, &t.shape), (develop::Shape::Brush { dabs: d }, develop::Shape::Brush { dabs: e }) if d.len() != e.len())) => plain(format!("Painted {name}")),
        _ => plain(format!("Changed {name}")),
    }
}

/// The Negative tab's settings, by their names there.
fn describe_negative(a: Option<&Value>, b: Option<&Value>) -> (String, String) {
    const N: &[(&str, &str, Fmt)] = &[
        ("enabled", "Convert negative", Switch), ("stock", "Film stock", Text), ("look", "Conversion look", Text), ("base", "Film base", Text), ("levels", "Levels", Text),
        ("density", "Density", Signed), ("contrast", "Print contrast", Signed), ("cy", "Cyan / red", Signed), ("mg", "Magenta / green", Signed), ("yb", "Yellow / blue", Signed),
        ("toe", "Toe", Plain), ("shoulder", "Shoulder", Plain), ("grade", "Paper grade", Tenths), ("print_exp", "Print time", Stops), ("greys", "Neutral greys", Text),
    ];
    let (Some(a), Some(b)) = (a, b) else { return ("Negative".into(), String::new()) };
    match N.iter().filter(|(k, ..)| a.get(k) != b.get(k)).collect::<Vec<_>>().as_slice() {
        [(k, n, f)] => (n.to_string(), match b.get(*k) {
            Some(Value::Bool(on)) => if *on { "On" } else { "Off" }.into(),
            Some(v) if *f != Text => v.as_f64().map_or(String::new(), |v| value(v, *f)),
            _ => String::new(),
        }),
        _ => ("Negative".into(), String::new()),
    }
}

/// `p` with what belongs to the photo rather than its look taken from `own`: rating, flag and label, words,
/// place, snapshots and the camera's own curve. Going back to a snapshot, or Reset, must not lose any of them.
pub(super) fn keep_own(p: Params, own: &Params) -> Params {
    Params {
        rating: own.rating, flag: own.flag, label: own.label, keywords: own.keywords.clone(), title: own.title.clone(), caption: own.caption.clone(),
        gps: own.gps, snapshots: own.snapshots.clone(), cam_curve: own.cam_curve.clone(), process: own.process, strip_frame: own.strip_frame, ..p
    }
}

/// `now` with a preset's settings changed from `was` to `to`. Whatever was changed by hand since the preset went on
/// (where `now` and `was` differ) stays: moving Amount used to throw those changes away.
pub(super) fn carry_edits(was: &Params, now: &Params, to: &Params) -> Params {
    let keep = |v: &Params| serde_json::to_value(v).ok();
    let (Some(Value::Object(was)), Some(Value::Object(now)), Some(Value::Object(mut to))) = (keep(was), keep(now), keep(to)) else { return to.clone() };
    for k in now.keys().chain(was.keys()).cloned().collect::<std::collections::BTreeSet<_>>() {
        if now.get(&k) != was.get(&k) {
            match now.get(&k) {
                Some(v) => { to.insert(k, v.clone()); }
                None => { to.remove(&k); }
            }
        }
    }
    serde_json::from_value(Value::Object(to)).unwrap_or_else(|_| Params::default())
}

/// Straightening, a flip or a lens profile moved the photo: its heal spots and masks go with it. Only the ones the
/// photo had already: those of a snapshot, or pasted along with a transform, come placed for the frame they were
/// made in, and moving them too put them off by as much again.
pub(super) fn move_marks(old: &Params, new: &mut Params, w: u32, h: u32) {
    let mut moved = new.clone();
    develop::remap_marks(old, &mut moved, w, h);
    if new.spots == old.spots {
        new.spots = moved.spots;
    }
    if new.masks == old.masks {
        new.masks = moved.masks;
    }
    if (&new.grads, &new.brushes) == (&old.grads, &old.brushes) {
        (new.grads, new.brushes) = (moved.grads, moved.brushes);
    }
}

impl App {
    /// Record the settings as the next step of the history and save them, if they changed. Called whenever the
    /// mouse is up. `step_name` is what an action (a preset, Auto, Paste) called itself; a slider names itself.
    pub(super) fn commit(&mut self) {
        let named = self.step_name.take();
        let nudge = std::mem::take(&mut self.nudge);
        if self.history.get(self.hist_pos) == Some(&self.params) {
            return;
        }
        self.drop_redo();
        // Straightening or a lens profile moves the photo: heal spots, filters and brush strokes go with it.
        if let (Some(prev), Some(ph)) = (self.history.get(self.hist_pos), &self.photo) {
            move_marks(prev, &mut self.params, ph.preview.width(), ph.preview.height());
        }
        self.history.truncate(self.hist_pos + 1);
        self.steps.resize_with(self.hist_pos + 1, Step::default);
        let was = self.history.last().cloned().unwrap_or_default();
        let (name, val) = named.clone().unwrap_or_else(|| describe_change(&was, &self.params));
        self.applied = self.applied.take().filter(|a| a.still_on(&self.params));
        let step = Step { name, val, applied: self.applied.clone(), nudged: nudge };
        // More presses of an arrow key on the same setting: one step, from before the first press to now.
        if step.nudged && self.hist_pos > 0 && self.steps[self.hist_pos].nudged && self.steps[self.hist_pos].name == step.name && self.step_at.elapsed().as_secs_f32() < 2.0 {
            self.history.pop();
            self.steps.pop();
            self.hist_pos -= 1;
        }
        self.step_at = std::time::Instant::now();
        // What undo said in the bar at the top is over with the next edit.
        if ["Undid: ", "Redid: ", "Back to"].iter().any(|s| self.status.starts_with(s)) {
            self.status.clear();
        }
        if self.history.last() != Some(&self.params) {
            self.history.push(self.params.clone());
            self.steps.push(step);
        }
        // Each step is a full copy (brush masks included), so keep the most recent ones only.
        if self.history.len() > HISTORY_MAX {
            self.history.remove(0);
            self.steps.remove(0);
        }
        self.hist_pos = self.history.len() - 1;
        self.save();
    }

    /// Take over settings another program saved for the open photo: a step of its own, so that undo brings back
    /// what was here. They are in the file already, and their heal spots and masks are where they belong.
    pub(super) fn step_from_outside(&mut self, p: Params) {
        self.history.truncate(self.hist_pos + 1);
        self.steps.resize_with(self.hist_pos + 1, Step::default);
        self.history.push(p.clone());
        self.steps.push(Step { name: "Edits from another program".into(), ..Default::default() });
        self.hist_pos = self.history.len() - 1;
        (self.params, self.applied, self.step_name) = (p, None, None);
        self.thumb_due = true;
    }

    /// Name the step the next commit records (an action's own name reads better than the settings it moved).
    pub(super) fn name_step(&mut self, name: impl Into<String>) {
        self.step_name = Some((name.into(), String::new()));
    }

    /// Jump in history. Saved straight away, or an undone edit would come back next time the photo opens.
    pub(super) fn undo(&mut self, d: isize) {
        self.goto_history((self.hist_pos as isize + d).clamp(0, self.history.len() as isize - 1) as usize);
    }

    pub(super) fn goto_history(&mut self, i: usize) {
        if i != self.hist_pos && i < self.history.len() {
            let step = |s: &Self, i: usize| s.steps.get(i).map(|t| if t.val.is_empty() { t.name.clone() } else { format!("{} {}", t.name, t.val) }).unwrap_or_default();
            // Said in words, since the list may be scrolled away or the panel busy with something else.
            self.status = match (i as isize - self.hist_pos as isize, i) {
                (-1, _) => format!("Undid: {}", step(self, self.hist_pos)),
                (1, _) => format!("Redid: {}", step(self, i)),
                (_, 0) => "Back to where it was opened".into(),
                _ => format!("Back to: {}", step(self, i)),
            };
            self.hist_pos = i;
            self.params = self.history[i].clone();
            self.applied = self.steps.get(i).and_then(|s| s.applied.clone());
            self.step_name = None;
            self.save();
        }
    }

    /// A photo is being opened (`self.params` already holds its settings): put the history of the one before it
    /// aside, and take up this one's again if it was opened earlier and hasn't been changed elsewhere since.
    pub(super) fn start_history(&mut self, path: &Path) {
        if let Some(cur) = self.current.clone()
            && self.history.len() > 1
        {
            let (history, steps) = (std::mem::take(&mut self.history), std::mem::take(&mut self.steps));
            self.past.retain(|h| h.photo != cur);
            self.past.insert(0, PastHistory { photo: cur, history, steps, pos: self.hist_pos });
            let mut kept = 0;
            self.past.retain(|h| { kept += h.history.len(); kept <= PAST_STEPS });
        }
        (self.history, self.steps, self.hist_pos) = (vec![self.params.clone()], vec![Step::opened()], 0);
        self.applied = None;
        self.step_name = None;
        if let Some(k) = self.past.iter().position(|h| h.photo == path) {
            let mut h = self.past.remove(k);
            if h.history.get(h.pos).is_some_and(|p| keep_own(p.clone(), &self.params) == self.params) {
                // A rating or keywords given in the Library meanwhile are the photo's, whatever is undone.
                for p in &mut h.history {
                    *p = keep_own(std::mem::take(p), &self.params);
                }
                self.applied = h.steps.get(h.pos).and_then(|s| s.applied.clone());
                (self.history, self.steps, self.hist_pos) = (h.history, h.steps, h.pos);
            }
        }
    }

    /// Change the photo's snapshots. They stand outside the history: undoing an edit made before a snapshot used
    /// to take the snapshot away with it.
    pub(super) fn set_snapshots(&mut self, to: Vec<develop::Snapshot>) {
        self.commit();
        for h in &mut self.history {
            h.snapshots = to.clone();
        }
        self.params.snapshots = to;
        self.save();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn step(f: impl Fn(&mut Params)) -> (String, String) {
        let a = Params::default();
        let mut b = a.clone();
        f(&mut b);
        describe_change(&a, &b)
    }

    fn words(s: (String, String)) -> String {
        if s.1.is_empty() { s.0 } else { format!("{} {}", s.0, s.1) }
    }

    #[test]
    fn every_setting_has_a_name() {
        // Filled in where an empty one isn't written.
        let p = Params { dcp: "x".into(), dcp_tone: true, cam_curve: vec![[0.0, 0.0]], keywords: vec!["a".into()], title: "t".into(), caption: "c".into(), strip_frame: true, ..Default::default() };
        let Value::Object(m) = serde_json::to_value(&p).unwrap() else { panic!() };
        for k in m.keys() {
            assert!(NAMES.iter().any(|n| n.0 == k), "{k} has no name in the history");
        }
    }

    #[test]
    fn steps_read_as_the_panel_does() {
        assert_eq!(words(step(|p| p.exposure = 0.5)), "Exposure +0.50");
        assert_eq!(words(step(|p| p.exposure = 1.0)), "Exposure +1.00");
        assert_eq!(words(step(|p| p.shadows = -20.0)), "Shadows \u{2212}20");
        assert_eq!(words(step(|p| p.sh_amt = 70.0)), "Sharpening 70");
        assert_eq!(words(step(|p| p.temp = 6300.0)), "Temp +800 K");
        assert_eq!(words(step(|p| (p.temp, p.tint) = (6300.0, -4.0))), "White balance +800 K, \u{2212}4");
        assert_eq!(words(step(|p| p.hsl[1][1] = 15.0)), "Orange saturation +15");
        assert_eq!(words(step(|p| p.grade[0] = [210.0, 30.0, 0.0])), "Shadows grading 210°, 30");
        assert_eq!(words(step(|p| p.grade[2][2] = -5.0)), "Highlights grading luminance \u{2212}5");
        assert_eq!(words(step(|p| p.curves[1] = vec![[0.0, 0.0], [1.0, 0.9]])), "Red curve");
        assert_eq!(words(step(|p| p.rating = 1)), "Rating 1 star");
        assert_eq!(words(step(|p| p.flag = -1)), "Rejected");
        assert_eq!(words(step(|p| p.bw = true)), "Black & white On");
        assert_eq!(words(step(|p| (p.t_rot, p.t_vert) = (1.0, 5.0))), "Straighten");
        assert_eq!(words(step(|p| (p.exposure, p.contrast) = (1.0, 5.0))), "Tone 2 settings");
        assert_eq!(words(step(|p| p.neg.print_exp = 0.5)), "Print time +0.50");
        assert_eq!(words(step(|p| (p.fs_stock, p.gr_amt, p.hal_film) = ("fuji_c200".into(), 20.0, true))), "Film stock");
        assert_eq!(words(step(|p| p.rotate(true))), "Rotate right");
        assert_eq!(words(step(|p| p.spots.push(develop::Spot { clone: true, ..Default::default() }))), "Clone");
    }

    #[test]
    fn mask_steps_name_the_mask_and_what_changed() {
        let mask = |n: &str| develop::Mask { name: n.into(), ..Default::default() };
        let a = Params { masks: vec![mask("Sky"), mask("Face")], ..Default::default() };
        let with = |f: &dyn Fn(&mut Params)| { let mut b = a.clone(); f(&mut b); words(describe_change(&a, &b)) };
        assert_eq!(with(&|p| p.masks[0].adj.exposure = -0.5), "Sky: Exposure \u{2212}0.50");
        assert_eq!(with(&|p| p.masks[0].adj.temp = 5500.0 + 30.0 * 12.0), "Sky: Temp +12");
        assert_eq!(with(&|p| p.masks[1].hidden = true), "Hid Face");
        assert_eq!(with(&|p| { p.masks.remove(0); }), "Deleted Sky");
        assert_eq!(with(&|p| p.masks.insert(1, mask("Sky copy"))), "Added Sky copy");
        assert_eq!(with(&|p| p.masks[0].name = "Clouds".into()), "Renamed Sky to Clouds");
        assert_eq!(with(&|p| p.masks[0].parts.push(develop::MaskPart { shape: develop::Shape::All, op: develop::MaskOp::Add, invert: false })), "Drew Sky");
    }

    #[test]
    fn another_programs_edits_are_a_step_with_a_name() {
        let mut app = App::new();
        app.history = vec![Params::default()];
        app.steps = vec![Step::opened()];
        app.params.exposure = 1.0;
        app.commit();
        app.step_from_outside(Params { contrast: 20.0, ..Default::default() });
        app.params.shadows = 5.0;
        app.commit();
        let names: Vec<&str> = app.steps.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(names, ["Opened", "Exposure", "Edits from another program", "Shadows"]);
        app.undo(-1);
        app.undo(-1);
        assert_eq!((app.params.exposure, app.status.as_str()), (1.0, "Undid: Edits from another program"));
        // What undo said is gone with the next edit.
        app.params.blacks = 3.0;
        app.commit();
        assert_eq!(app.status, "");
    }

    #[test]
    fn marks_follow_the_photo_unless_they_came_with_the_new_frame() {
        let spot = |x: f32| develop::Spot { x, y: 0.2, r: 0.02, sx: x + 0.1, sy: 0.2, ..Default::default() };
        let old = Params { spots: vec![spot(0.2)], ..Default::default() };
        // Straightened by hand: the spot moves with what it covers.
        let mut turned = Params { t_rot: 10.0, ..old.clone() };
        move_marks(&old, &mut turned, 300, 200);
        assert!((turned.spots[0].x - 0.2).abs() + (turned.spots[0].y - 0.2).abs() > 0.02);
        // A snapshot made on the straightened frame has its spot in the right place already.
        let snap = Params { t_rot: 10.0, spots: vec![spot(0.6)], ..Default::default() };
        let mut back = snap.clone();
        move_marks(&old, &mut back, 300, 200);
        assert!(back == snap);
    }

    #[test]
    fn amount_keeps_what_was_changed_since_and_stays_in_range() {
        let base = Params { exposure: 0.4, ..Default::default() };
        let preset = crate::presets::Preset::of_changes("x".into(), Params { contrast: 30.0, saturation: -100.0, ..Default::default() });
        let on = Applied { name: "x".into(), full: Arc::new(preset.on(&base)), base: Arc::new(base), amt: 100.0 };
        let mut now = on.mixed(100.0);
        assert_eq!((now.contrast, now.exposure), (30.0, 0.4));
        (now.exposure, now.clarity) = (1.2, 10.0);
        let half = carry_edits(&on.mixed(100.0), &now, &on.mixed(50.0));
        assert_eq!((half.contrast, half.saturation, half.exposure, half.clarity), (15.0, -50.0, 1.2, 10.0));
        assert_eq!(on.mixed(200.0).saturation, -100.0);
        assert_eq!(on.mixed(200.0).contrast, 60.0);
        assert!(on.still_on(&on.full) && !on.still_on(&on.base));
        // At 0 % it is still the one the Amount is for.
        assert!(Applied { amt: 0.0, ..on.clone() }.still_on(&Params { exposure: 1.0, ..on.base.as_ref().clone() }));
        // A preset that set nothing goes with the first change to the look, not with a rating.
        let d = Arc::new(Params::default());
        let none = Applied { name: "x".into(), base: d.clone(), full: d.clone(), amt: 100.0 };
        assert!(none.still_on(&Params { rating: 3, ..d.as_ref().clone() }));
        assert!(!none.still_on(&Params { bw: true, ..d.as_ref().clone() }));
    }

    #[test]
    fn what_belongs_to_the_photo_survives_a_snapshot_and_a_reset() {
        let photo = Params { rating: 5, keywords: vec!["Lisbon".into()], cam_curve: vec![[0.0, 0.0], [1.0, 1.0]], exposure: 1.0, ..Default::default() };
        let back = keep_own(Params::default(), &photo);
        assert_eq!((back.rating, back.exposure, back.keywords.len(), back.cam_curve.len()), (5, 0.0, 1, 2));
    }
}
