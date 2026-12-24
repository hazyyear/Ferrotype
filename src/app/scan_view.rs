//! The Scan view: bringing film in.
//!
//! - Light table: one scan of a strip. Finds its frames, lets you turn, flip, trim or skip each one, takes the film
//!   base from a gap between frames, finds dust, and adds the frames to the roll (this scan plus virtual copies).
//! - Capture: camera scanning into a watched folder. Each new frame opens as a positive with quick checks
//!   (exposure, corner sharpness, frame edges, dust) and a counter for the roll.
//! - Roll sheet: every frame of the roll at once, with batch fixes and roll-wide film base, balance, dust and names.
use super::film_view::look_tiles;
use super::strip_boxes::{self, Drag};
use super::*;
use crate::develop::Spot;
use std::collections::HashMap;
use crate::{params_for, scanfile, scanner};

/// Pages of the Scan view, in the order of its switch.
pub(super) const PAGES: [&str; 4] = ["Light table", "Capture", "Roll sheet", "Scanner"];
const ROLL_LENGTHS: [usize; 4] = [12, 24, 36, 72];

/// One frame found on a strip scan.
#[derive(Clone)]
struct StripFrame {
    /// Crop in the scan's uncropped frame (left, top, right, bottom trimmed).
    crop: [f32; 4],
    skip: bool,
    /// Quarter turns clockwise.
    turns: u8,
    flip: bool,
    /// The roll's frame this already is, from adding the strip before.
    made: Option<Made>,
}

/// A frame of the strip that is in the roll: its photo, its settings as saved, and the box, turn and mirroring the
/// light table gave it. Adding the strip again changes only what is different, so what was edited since stays.
#[derive(Clone)]
struct Made {
    file: PathBuf,
    params: Params,
    crop: [f32; 4],
    turns: u8,
    flip: bool,
}

impl StripFrame {
    fn new(crop: [f32; 4]) -> Self {
        StripFrame { crop, skip: false, turns: 0, flip: false, made: None }
    }

    /// Its box or turn is not what its frame in the roll has.
    fn moved(&self) -> bool {
        self.made.as_ref().is_some_and(|m| (m.crop, m.turns % 4, m.flip) != (self.crop, self.turns % 4, self.flip))
    }
}

/// The light table: the strip scan it was made from and what was found on it.
struct Strip {
    file: PathBuf,
    /// `App::photo_gen` it was made for.
    generation: usize,
    tex: TextureHandle,
    /// The scan as the boxes are drawn on it, and the quarter turns and mirroring it is shown with.
    pic: Arc<Rgb32FImage>,
    turned: (u8, bool),
    /// The scan's own crop, turns and mirroring when this was made or last added.
    scan_was: ([f32; 4], u8, bool),
    frames: Vec<StripFrame>,
    sel: usize,
    /// Frames in the roll whose box was taken away.
    gone: Vec<PathBuf>,
    /// Extra trim on every side, in percent of the frame.
    trim: f32,
    /// Film base sampled from each gap between frames, and which one is used (None: `clear`, or the frame's own).
    gaps: Vec<(usize, [f32; 3])>,
    gap: Option<usize>,
    /// The clearest film anywhere on the scan, when it is a colour negative.
    clear: Option<[f32; 3]>,
    /// One set of levels for every frame, so they print alike.
    same: bool,
    /// The conversion the frames in the roll have (see `App::strip_look`): when it is another now, they get it too.
    look: u64,
    /// The scan was read as a negative when the frames were looked for, and nothing was changed by hand since.
    as_negative: bool,
    untouched: bool,
    /// Dust found on each frame (in the frame's own fractions), once looked for.
    dust: Option<Vec<Vec<Spot>>>,
    show_neg: bool,
    /// The scan has an infrared channel (None until looked at).
    has_ir: Option<bool>,
    /// Frame preview: settings it was made for, and the picture.
    preview: Option<(u64, TextureHandle)>,
    drag: Option<Drag>,
}

impl Strip {
    fn boxes(&self) -> Vec<[f32; 4]> {
        self.frames.iter().map(|f| f.crop).collect()
    }

    /// After a box was moved, added or taken away: frames in order along the film, and the gaps between them.
    fn tidy(&mut self) {
        let k = if self.pic.width() >= self.pic.height() { 0 } else { 1 };
        let sel = self.frames.get(self.sel).map(|f| f.crop);
        // The dust found belongs to the boxes as they were.
        self.dust = None;
        self.untouched = false;
        self.frames.sort_by(|a, b| a.crop[k].total_cmp(&b.crop[k]));
        self.sel = sel.and_then(|c| self.frames.iter().position(|f| f.crop == c)).unwrap_or(0);
        let from = self.gap.and_then(|g| self.gaps.get(g)).map(|g| g.1);
        self.gaps = gap_bases(&self.pic, &self.boxes(), self.clear);
        // The gap in use stays in use while it is there.
        if let Some(from) = from {
            self.gap = self.gaps.iter().position(|g| g.1 == from).or((!self.gaps.is_empty()).then_some(self.gaps.len() / 2));
        }
    }
}

/// Quick checks on the last captured frame.
#[derive(Clone)]
struct Checks {
    exposure: (bool, String),
    sharp: (bool, String),
    framing: (bool, String),
    dust: Option<usize>,
}

/// What the roll sheet shows on each frame, read from its edits.
#[derive(Clone, Copy, Default)]
struct FrameInfo {
    dust: usize,
    turned: bool,
    flipped: bool,
    ir: bool,
}

impl FrameInfo {
    fn of(p: &Params) -> Self {
        FrameInfo { dust: p.spots.len(), turned: !p.rot90.is_multiple_of(4), flipped: p.flip_h, ir: p.ir_clean > 0.0 }
    }
}

/// A change a roll job wants made to one frame. Made on the UI thread, so the open photo's edits stay in step.
enum Edit {
    Crop([f32; 4]),
    /// Dust found by a job: added to the frame's heal spots.
    Spots(Vec<Spot>),
    Density(f32),
    /// Film base and locked levels.
    Balance([f32; 3], [[f32; 2]; 3]),
}

impl Edit {
    fn on(&self, p: &Params) -> Params {
        let mut p = p.clone();
        match self {
            Edit::Crop(c) => {
                p.crop = *c;
                p.neg.levels = None;
            }
            Edit::Spots(s) => p.spots.extend(s.iter().cloned()),
            Edit::Density(d) => p.neg.density = *d,
            Edit::Balance(b, l) => (p.neg.enabled, p.neg.kept_off, p.neg.base, p.neg.levels) = (true, false, Some(*b), Some(*l)),
        }
        p
    }
}

enum ScanMsg {
    Preview(PathBuf, u64, ColorImage),
    StripDust(PathBuf, usize, Vec<Vec<Spot>>),
    /// Whether a scan carries an infrared channel.
    HasIr(PathBuf, bool),
    Checks(PathBuf, Checks),
    Info(Vec<(PathBuf, FrameInfo)>),
    Edits(Vec<(PathBuf, Edit)>, String),
    /// What the open file says about the scanner that made it.
    FileInfo(PathBuf, Option<scanfile::Info>),
    /// A multi-page TIFF split into files.
    Split(Result<Vec<PathBuf>, String>),
}

pub(super) struct ScanUi {
    pub page: usize,
    strip: Option<Strip>,
    /// A frame preview is rendering, and the settings wanted next.
    preview_busy: bool,
    /// Find the frames by looking, even on a scan whose frames are in the roll (Find frames was pressed).
    look_again: bool,
    /// The frame whose box to choose once its scan is on the light table.
    want: Option<PathBuf>,
    checks: Option<(PathBuf, Option<Checks>)>,
    focus_checked: bool,
    /// The photo (`App::photo_gen`) and page last checked for an orange film base and, in Capture, its frame.
    converted: usize,
    roll_len: usize,
    pub sel: Vec<PathBuf>,
    anchor: Option<usize>,
    info: HashMap<PathBuf, FrameInfo>,
    info_folder: Option<(PathBuf, usize)>,
    /// A roll job is running: what it is doing.
    busy: Option<String>,
    tx: mpsc::Sender<ScanMsg>,
    rx: mpsc::Receiver<ScanMsg>,
    /// The scanner: what it is doing, while a scan runs.
    pub scanning: Option<String>,
    /// How far the scan is, from 0 to 1, when the scanner says.
    pub progress: Option<f32>,
    pub sc_tx: mpsc::Sender<scanner::Event>,
    sc_rx: mpsc::Receiver<scanner::Event>,
    /// The TWAIN scanner to use ("" = the system's default).
    #[cfg_attr(not(windows), allow(dead_code))]
    twain: String,
    /// Scanning apps on this computer, looked for once.
    apps: Option<Vec<(&'static str, PathBuf)>>,
    /// The open file's scanner tags.
    file_info: Option<(PathBuf, Option<scanfile::Info>)>,
    /// The Scanner page: Ferrotype driving the scanner over USB.
    pub direct: super::scanner_view::DirectUi,
}

impl ScanUi {
    /// A frame of the roll was changed elsewhere: the light table reads its strip from the roll again.
    pub fn frame_changed(&mut self, f: &Path, p: &Params) {
        if self.strip.as_ref().is_some_and(|s| s.frames.iter().filter_map(|x| x.made.as_ref()).any(|m| m.file == f && m.file != s.file && m.params != *p)) {
            self.strip = None;
        }
    }

    /// Keep what the roll sheet shows of a frame in step with its edits.
    pub fn note_frame(&mut self, f: &Path, p: &Params) {
        self.info.insert(f.to_path_buf(), FrameInfo::of(p));
    }
}

impl Default for ScanUi {
    fn default() -> Self {
        let (tx, rx) = mpsc::channel();
        let (sc_tx, sc_rx) = mpsc::channel();
        ScanUi {
            page: 0, strip: None, preview_busy: false, look_again: false, want: None, checks: None, focus_checked: false, converted: usize::MAX, roll_len: 2, sel: vec![], anchor: None, info: HashMap::new(), info_folder: None, busy: None, tx, rx,
            scanning: None, progress: None, sc_tx, sc_rx, twain: String::new(), apps: None, file_info: None, direct: Default::default(),
        }
    }
}

fn key_of(p: &Params, extra: impl std::hash::Hash) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    serde_json::to_string(p).unwrap_or_default().hash(&mut h);
    extra.hash(&mut h);
    h.finish()
}

/// Mirror a frame left to right as you see it, carrying its crop, straightening, heal spots and masks along.
pub(super) fn flip_frame(p: &mut Params) {
    use develop::Shape;
    p.flip_h = !p.flip_h;
    p.crop.swap(0, 2);
    // (`0.0 - v`, so that none stays 0 and not -0.)
    (p.t_rot, p.t_hor) = (0.0 - p.t_rot, 0.0 - p.t_hor);
    let over = |x: &mut f32| *x = 1.0 - *x;
    for s in &mut p.spots {
        s.angle = 0.0 - s.angle;
        [&mut s.x, &mut s.sx].into_iter().chain(s.path.iter_mut().map(|q| &mut q[0])).for_each(over);
    }
    p.grads.iter_mut().flat_map(|g| [&mut g.a[0], &mut g.b[0]]).for_each(over);
    p.brushes.iter_mut().flat_map(|b| &mut b.dabs).for_each(|d| over(&mut d[0]));
    for part in p.masks.iter_mut().flat_map(|m| &mut m.parts) {
        match &mut part.shape {
            Shape::Linear { a, b } => [a, b].into_iter().for_each(|q| over(&mut q[0])),
            Shape::Radial { c, angle, .. } => {
                over(&mut c[0]);
                *angle = 0.0 - *angle;
            }
            Shape::Brush { dabs } => dabs.iter_mut().for_each(|d| over(&mut d[0])),
            _ => {}
        }
    }
}

/// Dust found on one frame (fractions of that frame) as heal spots on the whole scan, whose uncropped frame has
/// the aspect `aspect` (width / height). A spot's radius is a share of the long side, which differs between the two.
fn spots_in_scan(crop: [f32; 4], aspect: f32, found: &[Spot]) -> Vec<Spot> {
    let [l, t, r, b] = crop;
    let (fw, fh) = (1.0 - l - r, 1.0 - t - b);
    // Long sides in the scan's height units.
    let frame_long = (fw * aspect).max(fh);
    let scan_long = aspect.max(1.0);
    found.iter().map(|sp| Spot { x: l + sp.x * fw, y: t + sp.y * fh, sx: l + sp.sx * fw, sy: t + sp.sy * fh, r: sp.r * frame_long / scan_long, ..sp.clone() }).collect()
}

/// Average colour of a region (fractions of the image), linear.
fn mean_rgb(img: &Rgb32FImage, x0: f32, y0: f32, x1: f32, y1: f32) -> Option<[f32; 3]> {
    let (w, h) = (img.width() as f32, img.height() as f32);
    let (ax, bx) = ((x0 * w) as u32, ((x1 * w) as u32).min(img.width()));
    let (ay, by) = ((y0 * h) as u32, ((y1 * h) as u32).min(img.height()));
    let (mut acc, mut n) = ([0f32; 3], 0f32);
    for y in ay..by {
        for x in ax..bx {
            let p = img.get_pixel(x, y).0;
            (0..3).for_each(|k| acc[k] += p[k]);
            n += 1.0;
        }
    }
    (n > 0.0).then(|| acc.map(|a| (a / n).max(1e-4)))
}

/// Film base from the gaps between frames on a strip: the middle of each gap, away from the frame edges. Only gaps
/// of clear film count: with `clear`, the scan's clearest film, one that is darker shows part of a picture.
/// Returns (the frame before the gap, colour).
fn gap_bases(img: &Rgb32FImage, frames: &[[f32; 4]], clear: Option<[f32; 3]>) -> Vec<(usize, [f32; 3])> {
    let horizontal = img.width() >= img.height();
    let mut out = vec![];
    for k in 0..frames.len().saturating_sub(1) {
        let (a, b) = (frames[k], frames[k + 1]);
        // Along the strip: from the end of one frame to the start of the next. Across: where both frames are.
        let (s0, s1, c0, c1) = if horizontal { (1.0 - a[2], b[0], a[1].max(b[1]), 1.0 - a[3].max(b[3])) } else { (1.0 - a[3], b[1], a[0].max(b[0]), 1.0 - a[2].max(b[2])) };
        if s1 - s0 < 0.002 || c1 - c0 < 0.1 {
            continue;
        }
        let (m0, m1) = (s0 + (s1 - s0) * 0.3, s1 - (s1 - s0) * 0.3);
        let (n0, n1) = (c0 + (c1 - c0) * 0.25, c1 - (c1 - c0) * 0.25);
        let rgb = if horizontal { mean_rgb(img, m0, n0, m1, n1) } else { mean_rgb(img, n0, m0, n1, m1) };
        if let Some(rgb) = rgb
            && clear.is_none_or(|c| (0..3).all(|k| (rgb[k] / c[k] - 1.0).abs() < 0.25))
        {
            out.push((k, rgb));
        }
    }
    out
}

/// "1 speck", "12 specks".
fn specks(n: usize) -> String {
    format!("{n} speck{}", if n == 1 { "" } else { "s" })
}

/// Film base from a photo of blank film: the middle of the frame, read through `profile` like the scans.
fn base_from_file(f: &Path, profile: Option<&crate::calib::ColorProfile>) -> Result<[f32; 3], String> {
    let img = load::load_quick(f, 800)?;
    let b = mean_rgb(&img, 0.25, 0.25, 0.75, 0.75).ok_or("empty picture")?;
    Ok(crate::calib::reprofile(b, None, profile))
}

/// Edge energy (mean absolute difference to the right and below) of a region of a luma plane.
fn edge_energy(l: &[f32], w: usize, x0: usize, y0: usize, x1: usize, y1: usize) -> f32 {
    let (mut acc, mut n) = (0.0, 0.0);
    for y in y0..y1.saturating_sub(1) {
        for x in x0..x1.saturating_sub(1) {
            let i = y * w + x;
            acc += (l[i + 1] - l[i]).abs() + (l[i + w] - l[i]).abs();
            n += 1.0;
        }
    }
    if n > 0.0 { acc / n } else { 0.0 }
}

/// Exposure, corner sharpness, frame edges and dust on a captured frame.
fn check_frame(preview: &Rgb32FImage, full: &Rgb32FImage, p: &Params) -> Checks {
    let g = scan::frame(preview, p);
    let auto_base = scan::film_base(&g);
    let neg = p.neg.enabled || scan::is_colour_negative(&g);
    let n = (g.width() * g.height()).max(1) as f32;
    let clipped = g.pixels().filter(|q| q.0.iter().any(|v| *v >= 0.995)).count() as f32 / n;
    let exposure = if clipped > 0.002 {
        (false, format!("{:.1}% clipped: give less light or exposure", clipped * 100.0))
    } else if neg {
        let b = luma(auto_base) / 0.995;
        if b < 0.45 {
            (false, format!("Film base at {:.0}%, so there is room for more exposure", b * 100.0))
        } else {
            (true, format!("Film base at {:.0}%, nothing clipped", b * 100.0))
        }
    } else {
        (true, "Nothing clipped".into())
    };
    let crop = scan::auto_crop(&g, neg);
    let framing = match crop {
        Some(_) => (true, "Frame edges found".to_string()),
        None => (false, "Couldn't find the frame edges. Is the whole frame in view?".to_string()),
    };
    // Corners against the centre, inside the frame: a tilted or bowed negative goes soft at one end.
    let c = crop.unwrap_or([0.05; 4]);
    let (w, h) = (g.width() as usize, g.height() as usize);
    let l: Vec<f32> = g.pixels().map(|q| luma(q.0).max(0.0).sqrt()).collect();
    let (x0, y0) = ((c[0] * w as f32) as usize, (c[1] * h as f32) as usize);
    let (x1, y1) = (w - (c[2] * w as f32) as usize, h - (c[3] * h as f32) as usize);
    let (bw, bh) = ((x1.saturating_sub(x0)) / 5, (y1.saturating_sub(y0)) / 5);
    let mid = edge_energy(&l, w, (x0 + x1) / 2 - bw / 2, (y0 + y1) / 2 - bh / 2, (x0 + x1) / 2 + bw / 2, (y0 + y1) / 2 + bh / 2);
    let corners = [(x0, y0), (x1 - bw, y0), (x0, y1 - bh), (x1 - bw, y1 - bh)].map(|(x, y)| edge_energy(&l, w, x, y, x + bw, y + bh));
    let worst = corners.iter().cloned().fold(f32::MAX, f32::min);
    let names = ["top left", "top right", "bottom left", "bottom right"];
    let wi = corners.iter().position(|v| *v == worst).unwrap_or(0);
    let sharp = if mid < 1e-4 || bw < 4 {
        (true, "Not enough detail to judge".to_string())
    } else if worst / mid < 0.45 {
        (false, format!("The {} corner is much softer than the centre. Check that the film is flat and square to the lens", names[wi]))
    } else {
        (true, "Corners about as sharp as the centre".into())
    };
    let src = load::fit(full, 3000);
    let dust = Some(scan::find_dust(&scan::frame(&src, p), crop.unwrap_or([0.0; 4]), 200).len());
    Checks { exposure, sharp, framing, dust }
}

impl App {
    /// Collect finished background work for the Scan view. Called every frame.
    pub(super) fn scan_poll(&mut self, ctx: &egui::Context) {
        self.direct_poll(ctx);
        while let Ok(e) = self.scan.sc_rx.try_recv() {
            match e {
                // Shown next to the page tabs (and in the Light table's scanner panel), not again in the top bar.
                scanner::Event::Status(t) => self.scan.scanning = Some(t),
                scanner::Event::Progress(f) => self.scan.progress = Some(f),
                // The folder watch (on while scanning) brings the file in and opens it.
                scanner::Event::Saved(f) => self.status = format!("Scanned {}", f.file_name().unwrap_or_default().to_string_lossy()),
                scanner::Event::Focus(v) => self.scan.direct.add_focus(v),
                scanner::Event::Done(r) => {
                    self.scan.scanning = None;
                    self.scan.progress = None;
                    let focus = self.scan.direct.focus_result();
                    self.status = match r {
                        Ok(0) if focus => "Focus test done".into(),
                        Ok(0) => "The scanner was closed without scanning".into(),
                        Ok(1) => "1 scan saved".into(),
                        Ok(n) => format!("{n} scans saved"),
                        Err(e) => e,
                    };
                }
            }
        }
        while let Ok(m) = self.scan.rx.try_recv() {
            match m {
                ScanMsg::Preview(f, key, img) => {
                    self.scan.preview_busy = false;
                    if let Some(s) = &mut self.scan.strip
                        && s.file == f
                    {
                        let tex = ctx.load_texture("scan_frame", img, TextureOptions::LINEAR);
                        s.preview = Some((key, tex));
                    }
                }
                ScanMsg::StripDust(f, generation, d) => {
                    self.scan.busy = None;
                    if let Some(s) = &mut self.scan.strip
                        && s.file == f
                        && s.generation == generation
                    {
                        let n: usize = d.iter().map(|v| v.len()).sum();
                        self.status = format!("Found {} of dust on {}", specks(n), roll_apply::frames(d.len()));
                        s.dust = Some(d);
                    }
                }
                ScanMsg::HasIr(f, ir) => {
                    if let Some(s) = &mut self.scan.strip
                        && s.file == f
                    {
                        s.has_ir = Some(ir);
                    }
                }
                ScanMsg::Checks(f, c) => {
                    if self.scan.checks.as_ref().is_some_and(|(g, _)| *g == f) {
                        self.scan.checks = Some((f, Some(c)));
                    }
                }
                ScanMsg::Split(r) => {
                    self.scan.busy = None;
                    match r {
                        Ok(files) => {
                            self.status = format!("Split into {} files", files.len());
                            if let Some(first) = files.first() {
                                self.scan.strip = None;
                                self.open_path(ctx, first);
                            }
                        }
                        Err(e) => self.status = format!("Couldn't split it. {e}"),
                    }
                }
                ScanMsg::FileInfo(f, i) => {
                    if self.current.as_ref() == Some(&f) {
                        self.scan.file_info = Some((f, i));
                    }
                }
                ScanMsg::Info(v) => {
                    for (f, i) in v {
                        self.scan.info.insert(f, i);
                    }
                }
                ScanMsg::Edits(edits, say) => {
                    self.scan.busy = None;
                    if edits.is_empty() {
                        self.status = say;
                    } else {
                        let files = edits.iter().map(|e| e.0.clone()).collect();
                        let edits: HashMap<PathBuf, Edit> = edits.into_iter().collect();
                        self.change_frames(files, move |f, p| edits.get(f).map_or_else(|| p.clone(), |e| e.on(p)), move |_| say.clone());
                    }
                }
            }
        }
        if self.scan.busy.is_some() || self.scan.preview_busy {
            ctx.request_repaint_after(std::time::Duration::from_millis(200));
        }
    }

    /// Frames of the roll in order, not counting rejected (skipped) ones.
    pub(super) fn roll_frames(&self) -> Vec<PathBuf> {
        self.files.iter().filter(|f| self.meta.get(*f).is_none_or(|m| m.flag >= 0)).cloned().collect()
    }

    /// The Scan view's panels.
    pub(super) fn scan_module(&mut self, ui: &mut Ui) {
        let pad = |fill, x: i8, y: i8| egui::Frame::new().fill(fill).inner_margin(egui::Margin::symmetric(x, y));
        let side = egui::Frame::new().fill(PANEL).stroke(Stroke::new(1.0, BORDER));
        let ctx = ui.ctx().clone();
        let page = self.scan.page;
        // The light table is for the whole scan: a frame made from a strip opens the strip, with its box chosen.
        if page == 0
            && self.params.strip_frame
            && let Some(cur) = self.current.clone()
            && let Some(scan) = load::copy_of(&cur).filter(|f| self.files.contains(f))
        {
            self.scan.want = Some(cur);
            self.select(&ctx, scan);
        }
        egui::Panel::left("scan_left").exact_size(264.0).resizable(false).frame(pad(PANEL, 16, 16)).show(ui, |ui| {
            egui::ScrollArea::vertical().id_salt(("scan_left", page)).auto_shrink([false, false]).show(ui, |ui| {
                // Room for the scroll bar.
                egui::Frame::new().inner_margin(egui::Margin { right: 10, ..Default::default() }).show(ui, |ui| match page {
                    0 => self.light_table_left(ui),
                    1 => self.capture_left(ui),
                    3 => self.scanner_left(ui),
                    _ => self.roll_left(ui),
                });
            });
        });
        egui::Panel::right("scan_right").exact_size(if page == 2 { 300.0 } else { 320.0 }).resizable(false).frame(side).show(ui, |ui| {
            egui::Panel::bottom("scan_right_footer").frame(pad(PANEL, 16, 10)).show(ui, |ui| match page {
                0 => self.light_table_footer(ui),
                1 => self.capture_footer(ui),
                3 => self.scanner_footer(ui),
                _ => self.roll_footer(ui),
            });
            egui::CentralPanel::default().frame(egui::Frame::new()).show(ui, |ui| {
                egui::ScrollArea::vertical().id_salt(("scan_right", page)).auto_shrink([false, false]).show(ui, |ui| {
                    egui::Frame::new().inner_margin(16.0).show(ui, |ui| {
                        ui.spacing_mut().item_spacing.y = 10.0;
                        match page {
                            0 => self.light_table_right(ui),
                            1 => self.capture_right(ui),
                            3 => self.scanner_right(ui),
                            _ => self.roll_right(ui),
                        }
                    });
                });
            });
        });
        // Light table renders its own previews, but the infrared clean (and AI denoise) of the scan still runs.
        match page {
            0 => self.update_denoise(&ctx),
            1 => self.refresh_render(&ctx),
            _ => {}
        }
        // Capture shows a colour negative converted, as Negative does (the light table sees to its own). Once per
        // photo and page, so taking it off again lasts.
        let seen = self.photo_gen.wrapping_mul(4) + page;
        if page == 1
            && let Some(ph) = &self.photo
            && self.scan.converted != seen
        {
            self.scan.converted = seen;
            let g = scan::frame(&ph.preview, &self.params);
            // A frame fresh from the camera, or one nobody has edited: not one whose crop was chosen.
            let fresh = self.params.crop == [0.0; 4] && (self.watch || !self.params.is_edited());
            let neg = self.convert_unasked(&g) || self.params.neg.enabled;
            // A camera scan shows the holder around the frame: crop to the frame, so the conversion is
            // balanced on the picture alone.
            if fresh
                && (neg || self.watch)
                && let Some(cur) = self.current.clone()
                && let Some(c) = scan::auto_crop(&g, neg)
                && self.film.cropped.insert(cur)
            {
                self.params.crop = c;
                self.params.neg.levels = None;
                self.status = "Cropped to the picture. Undo takes the crop off".into();
            }
        }
        egui::CentralPanel::default().frame(egui::Frame::new().fill(CANVAS)).show(ui, |ui| {
            // In a small window the page's own buttons get a row to themselves, or the last ones
            // are cut off by the panel.
            let two = ui.available_width() < [560.0, 0.0, 800.0, 0.0][page.min(3)];
            egui::Panel::top("scan_tools").exact_size(if two { 84.0 } else { 44.0 }).frame(pad(BAR, 12, 0)).show(ui, |ui| self.scan_toolbar(ui, two));
            match page {
                0 => {
                    egui::Panel::bottom("scan_strip").exact_size(84.0).frame(pad(BAR, 12, 10)).show(ui, |ui| self.filmstrip(ui));
                    egui::CentralPanel::default().frame(egui::Frame::new().fill(CANVAS)).show(ui, |ui| self.light_table(ui));
                }
                1 => {
                    egui::Panel::bottom("scan_counter").exact_size(92.0).frame(pad(BAR, 16, 10)).show(ui, |ui| self.roll_counter(ui));
                    egui::CentralPanel::default().frame(egui::Frame::new().fill(CANVAS)).show(ui, |ui| {
                        if self.files.is_empty() {
                            self.scan_empty(ui, "Nothing captured yet", "Pick the folder your camera or tether app saves to. New frames open here as they arrive.");
                        } else {
                            self.image_view(ui);
                        }
                    });
                }
                3 => {
                    egui::CentralPanel::default().frame(egui::Frame::new().fill(CANVAS)).show(ui, |ui| self.scanner_center(ui));
                }
                _ => {
                    egui::CentralPanel::default().frame(pad(CANVAS, 20, 16)).show(ui, |ui| self.roll_grid(ui));
                }
            }
        });
    }

    fn scan_toolbar(&mut self, ui: &mut Ui, two: bool) {
        if two {
            ui.allocate_ui(vec2(ui.available_width(), 44.0), |ui| ui.horizontal_centered(|ui| {
                self.scan_pages(ui);
                self.scan_select(ui);
            }));
            ui.horizontal(|ui| self.scan_tools(ui));
        } else {
            ui.horizontal_centered(|ui| {
                self.scan_pages(ui);
                ui.add_space(8.0);
                self.scan_tools(ui);
                self.scan_select(ui);
            });
        }
    }

    /// Select all and Clear, at the right of the Roll sheet's toolbar.
    fn scan_select(&mut self, ui: &mut Ui) {
        if self.scan.page != 2 || self.files.is_empty() {
            return;
        }
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if ghost(ui, "Select all", false).clicked() {
                self.scan.sel = self.files.clone();
            }
            if !self.scan.sel.is_empty() && ghost(ui, "Clear", false).clicked() {
                self.scan.sel.clear();
            }
        });
    }

    /// The four pages of the Scan tab.
    fn scan_pages(&mut self, ui: &mut Ui) {
        let mut page = self.scan.page;
        segmented(ui, &mut page, &PAGES);
        if page != self.scan.page {
            self.scan.page = page;
            self.zoom = None;
            self.tool = Tool::None;
            self.view = View::After;
        }
    }

    /// The buttons that belong to the page being shown.
    fn scan_tools(&mut self, ui: &mut Ui) {
        match self.scan.page {
            0 => {
                let can = self.photo.is_some();
                if ui.add_enabled(can, egui::Button::new("Find frames")).on_hover_text("Look for the frames on this scan again. Boxes you moved or drew are forgotten").on_disabled_hover_text("Open a scan first").clicked() {
                    self.scan.strip = None;
                    self.scan.look_again = true;
                }
                if let Some(s) = &mut self.scan.strip {
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        // Laid out right to left, so listed backwards: it reads Negative | Positive.
                        let mut i = if s.show_neg { 1 } else { 0 };
                        segmented(ui, &mut i, &["Positive", "Negative"]);
                        s.show_neg = i == 1;
                    });
                }
            }
            1 => {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let next = self.roll_frames().len() + 1;
                    let (text, col) = if self.watch { (format!("Waiting for frame {next}. Shoot it and it opens here"), TEXT2) } else { ("Folder watch is off".to_string(), WARN) };
                    ui.add(egui::Label::new(RichText::new(text).monospace().size(11.5).color(col)).truncate());
                });
            }
            3 => {
                let text = self.scan.scanning.clone().unwrap_or_else(|| self.scan.direct.subtitle().into());
                ui.add(egui::Label::new(RichText::new(text).monospace().size(11.5).color(TEXT2)).truncate());
            }
            _ => {
                let n = self.scan.sel.len();
                let label = if n == 0 { "None selected".to_string() } else { format!("{n} selected") };
                ui.label(RichText::new(label).monospace().size(11.5).color(if n > 0 { TEXT } else { TEXT3 }));
                ui.add_space(6.0);
                let any = n > 0;
                let mut act = None;
                for (k, (name, tip)) in [("Turn right", "Turn the selected frames a quarter to the right"), ("Mirror", "Swap left and right, for film scanned from the wrong side"), ("Crop to picture", "Crop each selected frame to its picture, without the clear film and the holder around it"), ("Skip", "Leave the selected frames out of the roll by marking them rejected. Press again to bring them back")].iter().enumerate() {
                    if ui.add_enabled(any, egui::Button::new(*name)).on_hover_text(*tip).on_disabled_hover_text("Click a frame first. Shift or Ctrl selects more").clicked() {
                        act = Some(k);
                    }
                }
                match act {
                    Some(0) => self.roll_each("Turned", |p| p.rotate(true)),
                    Some(1) => self.roll_each("Mirrored", flip_frame),
                    Some(2) => self.roll_find_frames(),
                    Some(3) => {
                        let skip = self.scan.sel.iter().any(|f| self.meta.get(f).is_none_or(|m| m.flag >= 0));
                        for f in self.scan.sel.clone() {
                            self.rate(&f, None, Some(if skip { -1 } else { 0 }), None);
                        }
                    }
                    _ => {}
                }
            }
        }
    }

    /// The light table with a roll open but no scan picked: one message, one button.
    fn strip_empty(&mut self, ui: &mut Ui) {
        ui.vertical_centered(|ui| {
            ui.add_space((ui.available_height() / 2.0 - 90.0).max(0.0));
            let (r, _) = ui.allocate_exact_size(vec2(48.0, 48.0), Sense::hover());
            paint_mark(ui.painter(), r, TEXT2);
            ui.add_space(10.0);
            ui.label(RichText::new("Open a strip scan").family(display()).size(26.0).color(BONE).extra_letter_spacing(-0.3));
            ui.label(RichText::new("Open a scan of a film strip or holder, or click a scan in the strip below. Its frames are found for you.").color(TEXT2));
            ui.add_space(8.0);
            if primary(ui, "Open strip scan…", true).clicked() {
                self.pick_strip_scan(ui.ctx());
            }
        });
    }

    fn pick_strip_scan(&mut self, ctx: &egui::Context) {
        if let Some(f) = rfd::FileDialog::new().add_filter("Scans", &["tif", "tiff", "dng", "jpg", "jpeg", "png"]).pick_file() {
            self.scan.strip = None;
            self.open_path(ctx, &f);
        }
    }

    /// The folder a camera or tether app saves to. It is watched from then on.
    fn pick_capture_folder(&mut self, ctx: &egui::Context) {
        if let Some(d) = rfd::FileDialog::new().pick_folder() {
            self.open_path(ctx, &d);
            (self.watch, self.watch_open) = (true, true);
        }
    }

    fn scan_empty(&mut self, ui: &mut Ui, title: &str, line: &str) {
        ui.vertical_centered(|ui| {
            ui.add_space((ui.available_height() / 2.0 - 100.0).max(0.0));
            let (r, _) = ui.allocate_exact_size(vec2(48.0, 48.0), Sense::hover());
            paint_mark(ui.painter(), r, TEXT2);
            ui.add_space(10.0);
            ui.label(RichText::new(title).family(display()).size(26.0).color(BONE).extra_letter_spacing(-0.3));
            ui.label(RichText::new(line).color(TEXT2));
            ui.add_space(8.0);
            // On the Capture page the same choice as its left panel, which also starts the watch.
            if self.scan.page == 1 {
                if primary(ui, "Choose capture folder…", true).clicked() {
                    self.pick_capture_folder(ui.ctx());
                }
            } else if primary(ui, "Open roll…", true).clicked()
                && let Some(d) = rfd::FileDialog::new().pick_folder()
            {
                self.open_path(ui.ctx(), &d);
            }
        });
    }

    // ---------- Light table ----------

    /// Look for frames on the open scan (again) once it has loaded. A scan whose frames are in the roll shows them as
    /// they are there.
    fn ensure_strip(&mut self, ctx: &egui::Context) {
        let (Some(ph), Some(cur)) = (&self.photo, self.current.clone()) else { return };
        if self.scan.strip.as_ref().is_some_and(|s| s.file == cur && s.generation == self.photo_gen) {
            return;
        }
        let preview = ph.preview.clone();
        let made = self.strip_made(&cur);
        // With frames in the roll, the scan's own turn is its first frame's: boxes are drawn on the scan as it came.
        let turned = if made.is_empty() { (self.params.rot90, self.params.flip_h) } else { (0, false) };
        let g = scan::frame(&preview, &Params { rot90: turned.0, flip_h: turned.1, ..self.params.clone() });
        let orange = scan::is_colour_negative(&g);
        let look_again = std::mem::take(&mut self.scan.look_again);
        let mut grey = false;
        let frames: Vec<StripFrame> = if made.is_empty() || look_again {
            let mut crops = scan::split_strip(&g, self.params.neg.enabled || orange);
            // A black and white strip has no orange to know it by, but the clear film between its frames shows.
            if crops.len() < 2 && !orange && !self.params.neg.enabled && scan::is_grey(&g) {
                let again = scan::split_strip(&g, true);
                if again.len() > 1 {
                    (crops, grey) = (again, true);
                }
            }
            if crops.len() < 2 {
                crops = vec![scan::auto_crop(&g, self.params.neg.enabled || orange).unwrap_or([0.0; 4])];
            }
            let old: Vec<[f32; 4]> = made.iter().map(|m| m.crop).collect();
            let is = strip_boxes::same_boxes(&crops, &old);
            crops.into_iter().zip(is).map(|(crop, k)| {
                let m = k.map(|k| made[k].clone());
                StripFrame { skip: m.as_ref().is_some_and(|m| self.rejected(&m.file)), turns: m.as_ref().map_or(0, |m| m.turns), flip: m.as_ref().is_some_and(|m| m.flip), made: m, crop }
            }).collect()
        } else {
            made.iter().map(|m| StripFrame { crop: m.crop, skip: self.rejected(&m.file), turns: m.turns, flip: m.flip, made: Some(m.clone()) }).collect()
        };
        // A scan of one picture is a frame of the roll as it is: there is nothing to add, only to crop or turn.
        let mut frames = frames;
        if let [f] = &mut frames[..]
            && f.made.is_none()
        {
            f.made = Some(Made { file: cur.clone(), params: self.params.clone(), crop: [0.0; 4], turns: 0, flip: false });
        }
        let gone = made.iter().filter(|m| !frames.iter().any(|f| f.made.as_ref().is_some_and(|x| x.file == m.file))).map(|m| m.file.clone()).collect();
        let clear = orange.then(|| scan::film_base(&g));
        let gaps = gap_bases(&g, &frames.iter().map(|f| f.crop).collect::<Vec<_>>(), clear);
        let tex = ctx.load_texture("scan_strip", to_color_image(&encode(&g)), TextureOptions::LINEAR);
        let want = self.scan.want.take();
        let sel = frames.iter().position(|f| want.is_some() && f.made.as_ref().map(|m| &m.file) == want.as_ref()).unwrap_or(0);
        let n = frames.len();
        self.status = if !made.is_empty() && !look_again {
            format!("{} from this scan {} in the roll", roll_apply::frames(n), if n == 1 { "is" } else { "are" })
        } else if n > 1 {
            format!("Found {n} frames on this strip")
        } else {
            "This scan holds one picture".into()
        };
        if self.may_convert_unasked() && (orange || grey) {
            self.convert_for_you();
            // The roll's film, unless that is a colour one: these frames are not.
            if grey && negative::stock(&self.params.neg.stock).kind != Kind::Bw {
                self.params.neg = negative::NegParams { enabled: true, stock: "generic_bw".into(), ..Default::default() };
            }
        }
        // Reading the infrared channel means reading the whole TIFF: off the UI thread (it is cached for the clean).
        let (tx, ctx2, f) = (self.scan.tx.clone(), ctx.clone(), cur.clone());
        std::thread::spawn(move || {
            let _ = tx.send(ScanMsg::HasIr(f.clone(), scan::ir_channel(&f).is_some()));
            ctx2.request_repaint();
        });
        self.scan.strip = Some(Strip {
            file: cur.clone(),
            generation: self.photo_gen,
            tex,
            pic: Arc::new(g),
            turned,
            scan_was: (self.params.crop, self.params.rot90, self.params.flip_h),
            frames,
            sel,
            gone,
            trim: 0.0,
            // Frames in the roll keep the film base they have until another is chosen.
            gap: (made.is_empty() && !gaps.is_empty()).then_some(gaps.len() / 2),
            gaps,
            clear,
            // As in Negative, each frame is balanced on its own unless that is asked for.
            same: n > 1 && !made.is_empty() && self.params.neg.levels.is_some(),
            look: 0,
            as_negative: self.params.neg.enabled,
            untouched: made.is_empty(),
            dust: None,
            show_neg: false,
            has_ir: None,
            preview: None,
            drag: None,
        });
        let look = self.strip_look();
        if let Some(s) = self.scan.strip.as_mut().filter(|s| s.frames.iter().any(|f| f.made.is_some())) {
            s.look = look;
        }
    }

    fn rejected(&self, f: &Path) -> bool {
        if self.current.as_deref() == Some(f) { self.params.flag < 0 } else { self.meta.get(f).is_some_and(|m| m.flag < 0) }
    }

    /// The frames of the scan `cur` that are in the roll: the scan itself, once it has a crop, and its strip copies.
    fn strip_made(&self, cur: &Path) -> Vec<Made> {
        let copies = self.files.iter().filter(|f| load::copy_of(f).as_deref() == Some(cur)).filter_map(|f| Some((f.clone(), read_params(f).filter(|p| p.strip_frame)?)));
        let own = (self.params.crop != [0.0; 4]).then(|| (cur.to_path_buf(), self.params.clone()));
        let mut v: Vec<Made> = own.into_iter().chain(copies).map(|(file, params)| {
            let (crop, turns, flip) = strip_boxes::box_of(&params);
            Made { file, params, crop, turns, flip }
        }).collect();
        if let Some(ph) = &self.photo {
            let k = if ph.preview.width() >= ph.preview.height() { 0 } else { 1 };
            v.sort_by(|a, b| a.crop[k].total_cmp(&b.crop[k]));
        }
        v
    }

    /// The film base for the strip's frames, and where it comes from.
    fn strip_base(&self) -> (Option<[f32; 3]>, String) {
        let Some(s) = &self.scan.strip else { return (None, String::new()) };
        let np = &self.params.neg;
        match s.gap.and_then(|g| s.gaps.get(g)) {
            Some((k, b)) => (Some(*b), format!("Gap between {} and {}", k + 1, k + 2)),
            None if s.frames.len() == 1 => (np.base, if np.base.is_some() { "Picked".into() } else { "Automatic".into() }),
            None if np.base.is_some() => (np.base, if s.frames.iter().any(|f| f.made.is_some()) { "As in the roll".into() } else { "From clear film".into() }),
            None if s.clear.is_some() => (s.clear, "Clearest film on the scan".into()),
            None => (None, "Automatic".into()),
        }
    }

    /// The conversion for the strip's frames as set here, before they are balanced together.
    fn strip_conversion(&self) -> negative::NegParams {
        let np = &self.params.neg;
        // One picture is measured on its own, as in Negative.
        if self.scan.strip.as_ref().is_some_and(|s| s.frames.len() == 1 && s.gap.is_none()) {
            return np.clone();
        }
        // In the roll and nothing chosen since: as they are, levels too.
        let kept = self.scan.strip.as_ref().is_some_and(|s| s.gap.is_none() && s.same && np.base.is_some());
        negative::NegParams { base: self.strip_base().0, levels: if kept { np.levels } else { None }, ..np.clone() }
    }

    /// What the frames' look is made of, to tell when it was changed on the light table.
    fn strip_look(&self) -> u64 {
        let s = self.scan.strip.as_ref();
        let p = Params { neg: self.params.neg.clone(), ir_clean: self.params.ir_clean, profile: self.params.profile.clone(), ..Default::default() };
        let gap = s.and_then(|s| s.gaps.get(s.gap?)).map(|g| g.1.map(f32::to_bits));
        key_of(&p, (gap, s.is_some_and(|s| s.same)))
    }

    /// What frame `i` of the strip is, or will be when it is added: its settings, and whether the film base and
    /// levels are still to be worked out for the strip as a whole (`strip_boxes::balance`).
    fn strip_frame_params(&self, i: usize, with_dust: bool) -> (Params, bool) {
        let s = self.scan.strip.as_ref().unwrap();
        let fr = &s.frames[i];
        let new_look = fr.made.is_none() || self.strip_look() != s.look;
        let (mut p, was) = match &fr.made {
            // The scan itself is open: its settings are the ones on screen.
            Some(m) => (if m.file == s.file { self.params.clone() } else { m.params.clone() }, (m.turns, m.flip)),
            None => (Params { crop: [0.0; 4], rot90: s.turned.0, flip_h: s.turned.1, snapshots: vec![], spots: vec![], masks: vec![], grads: vec![], brushes: vec![], rating: 0, flag: 0, label: 0, ..self.params.clone() }, (0, false)),
        };
        if new_look {
            (p.neg, p.ir_clean, p.profile) = (self.strip_conversion(), self.params.ir_clean, self.params.profile.clone());
        }
        // Dust goes on frames that have none marked; the others were seen to already.
        let dust = s.dust.as_ref().and_then(|d| d.get(i)).filter(|_| with_dust && p.spots.is_empty()).map(|d| {
            let (w, h) = (s.pic.width() as f32, s.pic.height() as f32);
            spots_in_scan(fr.crop, w / h, d)
        }).unwrap_or_default();
        if fr.made.is_none() || fr.moved() || s.trim > 0.0 || !dust.is_empty() {
            strip_boxes::place(&mut p, was, strip_boxes::trimmed(fr.crop, s.trim), (fr.turns, fr.flip), dust);
        }
        let together = new_look && s.same && p.neg.enabled && p.neg.levels.is_none() && negative::stock(&p.neg.stock).kind != Kind::Slide;
        (p, together)
    }

    /// Render the selected frame of the strip on a worker thread when its settings change.
    fn strip_preview(&mut self, ctx: &egui::Context) {
        let Some(s) = &self.scan.strip else { return };
        let Some(ph) = &self.photo else { return };
        // While a box is dragged the picture waits: it is rendered once, for the box as it was let go.
        if self.scan.preview_busy || s.frames.is_empty() || s.drag.is_some() {
            return;
        }
        let (mut p, mut together) = self.strip_frame_params(s.sel.min(s.frames.len() - 1), false);
        if s.show_neg {
            p = Params { crop: p.crop, rot90: p.rot90, flip_h: p.flip_h, profile: p.profile.clone(), ..Default::default() };
            together = false;
        }
        // Frames left out don't count towards the balance.
        let boxes: Vec<[f32; 4]> = s.frames.iter().filter(|f| !f.skip).map(|f| f.crop).collect();
        let key = key_of(&p, (s.sel, s.show_neg, ph.ir_applied.to_bits(), together.then(|| boxes.iter().flatten().map(|v| v.to_bits()).collect::<Vec<_>>())));
        if s.preview.as_ref().is_some_and(|(k, _)| *k == key) {
            return;
        }
        self.scan.preview_busy = true;
        let (tx, ctx2, full, pic, f) = (self.scan.tx.clone(), ctx.clone(), ph.full.clone(), s.pic.clone(), s.file.clone());
        std::thread::spawn(move || {
            if together {
                p.neg = strip_boxes::balance(&pic, &boxes, &p.neg);
            }
            let out = develop::render(&full, &p, 1.0);
            let out = if out.width().max(out.height()) > 1600 { load::fit(&out, 1600) } else { out };
            let _ = tx.send(ScanMsg::Preview(f, key, to_color_image(&out)));
            ctx2.request_repaint();
        });
    }

    /// Look for dust on every frame of the strip, at full resolution, on a worker thread.
    fn strip_find_dust(&mut self) {
        let (Some(s), Some(ph)) = (&self.scan.strip, &self.photo) else { return };
        let p = Params { rot90: s.turned.0, flip_h: s.turned.1, ..self.params.clone() };
        let (tx, full, f, generation) = (self.scan.tx.clone(), ph.full.clone(), s.file.clone(), s.generation);
        let crops: Vec<[f32; 4]> = s.frames.iter().map(|fr| fr.crop).collect();
        self.scan.busy = Some("Looking for dust…".into());
        std::thread::spawn(move || {
            let g = scan::frame(&full, &p);
            let (w, h) = (g.width() as f32, g.height() as f32);
            let found = crops.par_iter().map(|c| {
                let (x, y) = ((c[0] * w) as u32, (c[1] * h) as u32);
                let (cw, ch) = (((1.0 - c[0] - c[2]) * w) as u32, ((1.0 - c[1] - c[3]) * h) as u32);
                if cw < 16 || ch < 16 {
                    return vec![];
                }
                let sub = image::imageops::crop_imm(&g, x, y, cw, ch).to_image();
                scan::find_dust(&sub, [0.0; 4], 150)
            }).collect();
            let _ = tx.send(ScanMsg::StripDust(f, generation, found));
        });
    }

    fn light_table(&mut self, ui: &mut Ui) {
        let ctx = ui.ctx().clone();
        if self.photo.is_none() {
            if self.loading {
                ui.centered_and_justified(|ui| ui.spinner());
            } else if self.files.is_empty() {
                self.scan_empty(ui, "No scans yet", "Open the folder your scanner saves to, or drop a strip scan here.");
            } else {
                self.strip_empty(ui);
            }
            return;
        }
        // Converting, or not, changes what is film and what is picture: look again, unless boxes were set by hand.
        // The same goes for a scan that was turned or cropped elsewhere meanwhile.
        if self.scan.strip.as_ref().is_some_and(|s| (s.untouched && s.as_negative != self.params.neg.enabled) || s.scan_was != (self.params.crop, self.params.rot90, self.params.flip_h)) {
            self.scan.strip = None;
        }
        self.ensure_strip(&ctx);
        self.strip_preview(&ctx);
        let base_from = if self.params.neg.enabled { self.strip_base().1 } else { String::new() };
        let Some(s) = &mut self.scan.strip else { return };
        let full = ui.available_rect_before_wrap();
        // The strip across the top.
        let ts = s.tex.size_vec2();
        let strip_h = (full.height() * 0.3).clamp(90.0, 220.0);
        let sc = ((full.width() - 64.0) / ts.x).min((strip_h - 30.0) / ts.y);
        let sr = Rect::from_center_size(pos2(full.center().x, full.top() + 18.0 + ts.y * sc / 2.0 + 6.0), ts * sc);
        let resp = ui.interact(sr.expand(6.0), ui.scope_id().with("strip"), Sense::click_and_drag());
        egui::Image::new(&s.tex).paint_at(ui, sr);
        let to = |c: [f32; 4]| Rect::from_min_max(pos2(sr.left() + c[0] * sr.width(), sr.top() + c[1] * sr.height()), pos2(sr.right() - c[2] * sr.width(), sr.bottom() - c[3] * sr.height()));
        let horizontal = ts.x >= ts.y;
        s.sel = s.sel.min(s.frames.len().saturating_sub(1));
        for (i, fr) in s.frames.iter().enumerate() {
            let r = to(fr.crop);
            let on = i == s.sel;
            let col = if fr.skip { TEXT3 } else { BONE };
            if on {
                ui.painter().rect_stroke(r.expand(2.0), 2.0, Stroke::new(2.0, BONE), egui::StrokeKind::Outside);
            } else {
                ui.painter().rect_stroke(r, 1.0, Stroke::new(1.0, col.gamma_multiply(0.8)), egui::StrokeKind::Outside);
            }
            if fr.skip {
                ui.painter().rect_filled(r, 1.0, Color32::from_black_alpha(150));
                ui.painter().line_segment([r.left_top(), r.right_bottom()], Stroke::new(1.0, TEXT3));
            }
            let g = ui.painter().layout_no_wrap(format!("{}", i + 1), FontId::monospace(10.5), if on { INK } else { BONE });
            let tag = Rect::from_min_size(pos2(r.left() - 2.0, r.top() - 18.0), g.size() + vec2(10.0, 4.0));
            ui.painter().rect_filled(tag, 3.0, if on { BONE } else { INK });
            ui.painter().galley(tag.min + vec2(5.0, 2.0), g, BONE);
            // The chosen box has corners to take hold of.
            if on {
                for c in [r.left_top(), r.right_top(), r.left_bottom(), r.right_bottom()] {
                    ui.painter().rect_filled(Rect::from_center_size(c, vec2(7.0, 7.0)), 0.0, BONE);
                }
            }
        }
        // Where the film base comes from.
        if let Some((k, _)) = s.gap.and_then(|g| s.gaps.get(g))
            && let (Some(a), Some(b)) = (s.frames.get(*k), s.frames.get(*k + 1))
        {
            let (ra, rb) = (to(a.crop), to(b.crop));
            let gr = if horizontal { Rect::from_min_max(pos2(ra.right() + 1.0, ra.top() + 6.0), pos2(rb.left() - 1.0, ra.bottom() - 6.0)) } else { Rect::from_min_max(pos2(ra.left() + 6.0, ra.bottom() + 1.0), pos2(ra.right() - 6.0, rb.top() - 1.0)) };
            if gr.is_positive() {
                ui.painter().rect_stroke(gr, 1.0, Stroke::new(1.0, BONE), egui::StrokeKind::Inside);
            }
        }
        // Click picks a frame. Dragging moves a box or its edges, and on empty film draws a new one.
        let at = |p: Pos2| [(p.x - sr.left()) / sr.width(), (p.y - sr.top()) / sr.height()];
        let tol = [6.0 / sr.width(), 6.0 / sr.height()];
        let boxes = s.boxes();
        if let Some(p) = resp.hover_pos().filter(|_| s.drag.is_none()) {
            ui.ctx().set_cursor_icon(match strip_boxes::grab(&boxes, s.sel, at(p), tol) {
                Some((_, [false, false, false, false])) => egui::CursorIcon::Grab,
                Some((_, [l, t, r, b])) => match (l || r, t || b) {
                    (true, true) if (l && t) || (r && b) => egui::CursorIcon::ResizeNwSe,
                    (true, true) => egui::CursorIcon::ResizeNeSw,
                    (true, false) => egui::CursorIcon::ResizeHorizontal,
                    _ => egui::CursorIcon::ResizeVertical,
                },
                None => egui::CursorIcon::Crosshair,
            });
        }
        if let Some(pos) = resp.interact_pointer_pos() {
            if resp.clicked() {
                if let Some((i, _)) = strip_boxes::grab(&boxes, s.sel, at(pos), tol) {
                    s.sel = i;
                }
            } else if resp.drag_started() {
                // From where the button went down: a drag is only known once the pointer has moved off it.
                let from = at(ui.input(|i| i.pointer.press_origin()).unwrap_or(pos));
                s.drag = Some(match strip_boxes::grab(&boxes, s.sel, from, tol) {
                    Some((i, [false, false, false, false])) => Drag::Move(i, from, boxes[i]),
                    Some((i, sides)) => Drag::Sides(i, sides),
                    None => Drag::Draw(from),
                });
                if let Some(Drag::Move(i, ..) | Drag::Sides(i, _)) = s.drag {
                    s.sel = i;
                }
            }
            match s.drag {
                Some(Drag::Move(i, from, crop)) => s.frames[i].crop = strip_boxes::moved(crop, [at(pos)[0] - from[0], at(pos)[1] - from[1]]),
                Some(Drag::Sides(i, sides)) => s.frames[i].crop = strip_boxes::sides_to(s.frames[i].crop, sides, at(pos)),
                Some(Drag::Draw(from)) => {
                    if let Some(c) = strip_boxes::drawn(from, at(pos)) {
                        ui.painter().rect_stroke(to(c), 1.0, Stroke::new(1.0, BONE), egui::StrokeKind::Outside);
                        if resp.drag_stopped() {
                            s.frames.push(StripFrame::new(c));
                            s.sel = s.frames.len() - 1;
                        }
                    }
                }
                None => {}
            }
        }
        if resp.drag_stopped() && s.drag.take().is_some() {
            s.tidy();
        }
        let found = s.frames.len();
        let count = if found == 1 { "1 picture".to_string() } else { format!("{found} frames") };
        // What was found, as values in mono; what you can do, as a plain sentence on the other side.
        let line = if base_from.is_empty() { count } else { format!("{count} · film base: {}", base_from.to_lowercase()) };
        let left = ui.painter().text(pos2(sr.left(), sr.bottom() + 16.0), Align2::LEFT_CENTER, line, FontId::monospace(11.0), TEXT3);
        // The longest hint there is room for.
        for hint in ["Drag a box to move it or its edges to size it. Drag on empty film to draw one", "Drag a box or its edges, or draw a new one", "Drag boxes to fix them"] {
            let hint = ui.painter().layout_no_wrap(hint.into(), FontId::proportional(12.0), TEXT3);
            let right = sr.right().max(left.right() + 24.0 + hint.size().x).min(full.right() - 24.0);
            if right - hint.size().x > left.right() + 16.0 {
                ui.painter().galley(pos2(right - hint.size().x, sr.bottom() + 16.0 - hint.size().y / 2.0), hint, TEXT3);
                break;
            }
        }
        if found == 0 {
            ui.painter().text(pos2(full.center().x, (sr.bottom() + full.bottom()) / 2.0), Align2::CENTER_CENTER, "No frames marked. Drag a box around one on the strip, or press Find frames.", FontId::proportional(13.0), TEXT2);
            return;
        }

        // The chosen frame, large.
        let area = Rect::from_min_max(pos2(full.left() + 24.0, sr.bottom() + 34.0), pos2(full.right() - 24.0, full.bottom() - 16.0));
        match &s.preview {
            Some((_, t)) if area.is_positive() => {
                let ts = t.size_vec2();
                let k = (area.width() / ts.x).min(area.height() / ts.y);
                let r = Rect::from_center_size(area.center(), ts * k);
                egui::Image::new(t).corner_radius(2).paint_at(ui, r);
                let fr = &s.frames[s.sel.min(found - 1)];
                // Dust marks, in the frame's own (unturned) fractions: turned like the picture is.
                if let Some(d) = s.dust.as_ref().and_then(|d| d.get(s.sel)) {
                    for sp in d {
                        let (mut x, mut y) = (sp.x, sp.y);
                        if fr.flip {
                            x = 1.0 - x;
                        }
                        for _ in 0..fr.turns % 4 {
                            (x, y) = (1.0 - y, x);
                        }
                        let c = pos2(r.left() + x * r.width(), r.top() + y * r.height());
                        let rad = (sp.r * r.width().max(r.height())).max(5.0);
                        ui.painter().circle_stroke(c, rad + 1.0, Stroke::new(1.0, INK.gamma_multiply(0.6)));
                        ui.painter().circle_stroke(c, rad, Stroke::new(1.5, BONE));
                    }
                }
                if self.scan.preview_busy {
                    ui.put(Rect::from_min_size(r.right_top() + vec2(-28.0, 8.0), vec2(20.0, 20.0)), egui::Spinner::new());
                }
            }
            _ => {
                ui.put(Rect::from_center_size(area.center(), vec2(24.0, 24.0)), egui::Spinner::new());
            }
        }
    }

    fn light_table_left(&mut self, ui: &mut Ui) {
        ui.spacing_mut().item_spacing.y = 10.0;
        ui.label(caps("Scanner"));
        self.scanner_panel(ui);
        ui.add_space(4.0);
        ui.label(caps("Source"));
        if ui.add(egui::Button::new("Open strip scan…").min_size(vec2(ui.available_width(), 30.0))).clicked() {
            self.pick_strip_scan(ui.ctx());
        }
        self.file_panel(ui);
        ui.add_space(6.0);
        self.roll_notes(ui);
    }

    /// Scan from here (TWAIN on Windows, SANE on Linux), or open the scanner's own app; new scans are picked up.
    fn scanner_panel(&mut self, ui: &mut Ui) {
        if let Some(t) = &self.scan.scanning {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(RichText::new(t).size(12.0).color(TEXT2));
            });
        } else {
            #[cfg(windows)]
            {
                let ctx = ui.ctx().clone();
                ui.label(RichText::new("Opens your scanner's own window (Epson Scan 2 for a Perfection). Scan there, and each picture lands in this folder as a 16-bit TIFF.").size(12.0).color(TEXT2));
                if primary(ui, "Scan", true).on_hover_text("Scan into the open folder").clicked() {
                    self.start_scan(&ctx);
                }
                ui.horizontal(|ui| {
                    let shown = if self.scan.twain.is_empty() { "Default scanner".to_string() } else { self.scan.twain.clone() };
                    ui.label(RichText::new(shown).monospace().size(11.0).color(TEXT3));
                    if ghost(ui, "Choose…", false).on_hover_text("Pick the scanner from the system's TWAIN list").clicked() {
                        match scanner::choose_source() {
                            Ok(n) => self.scan.twain = n,
                            Err(e) => self.status = e,
                        }
                    }
                });
            }
        }
        let apps = self.scan.apps.get_or_insert_with(scanner::apps).clone();
        if !apps.is_empty() {
            ui.label(RichText::new("Or scan with").size(12.0).color(TEXT3));
            ui.horizontal_wrapped(|ui| {
                for (name, path) in &apps {
                    if ui.button(*name).on_hover_text("Open it and save its scans into this folder. They appear here as they arrive").clicked() {
                        match scanner::launch(path) {
                            Ok(()) => {
                                self.watch = true;
                                self.status = format!("Opened {name}. Save your scans into {}", self.folder.as_deref().map(|d| d.display().to_string()).unwrap_or_else(|| "the open folder".into()));
                            }
                            Err(e) => self.status = format!("Couldn't open {name}: {e}"),
                        }
                    }
                }
            });
        }
        switch_row(ui, "Pick up new scans", &mut self.watch).on_hover_text("New files in this folder open here within two seconds, from any scanning app");
    }

    /// The roll folder scans go into, asking for one when none is open.
    pub(super) fn scan_folder(&mut self, ctx: &egui::Context) -> Option<PathBuf> {
        if let Some(d) = self.folder.clone() {
            return Some(d);
        }
        let d = rfd::FileDialog::new().set_title("Folder for the roll's scans").pick_folder()?;
        self.open_path(ctx, &d);
        Some(d)
    }

    #[cfg(windows)]
    fn start_scan(&mut self, ctx: &egui::Context) {
        let Some(dir) = self.scan_folder(ctx) else { return };
        // New scans come in through the folder watch, and the newest opens on the light table.
        self.watch = true;
        self.watch_open = true;
        self.scan.scanning = Some("Opening the scanner…".into());
        let ctx2 = ctx.clone();
        scanner::scan(dir, self.scan.twain.clone(), self.scan.sc_tx.clone(), move || ctx2.request_repaint());
    }

    /// What the open scan is: which scanner made it, how to read its values, and pages to split.
    fn file_panel(&mut self, ui: &mut Ui) {
        let Some(cur) = self.current.clone() else { return };
        ui.label(RichText::new(cur.file_name().unwrap_or_default().to_string_lossy()).monospace().size(11.0).color(TEXT3));
        if self.scan.file_info.as_ref().is_none_or(|(f, _)| *f != cur) {
            self.scan.file_info = Some((cur.clone(), None));
            let (tx, ctx, f) = (self.scan.tx.clone(), ui.ctx().clone(), cur.clone());
            std::thread::spawn(move || {
                let real = load::copy_of(&f).unwrap_or_else(|| f.clone());
                let _ = tx.send(ScanMsg::FileInfo(f, scanfile::info(&real)));
                ctx.request_repaint();
            });
        }
        let Some((_, Some(info))) = self.scan.file_info.clone() else { return };
        let mut bits = vec![];
        let who = info.scanner();
        if !who.is_empty() {
            bits.push(who);
        }
        if info.dpi > 0.0 {
            bits.push(format!("{:.0} ppi", info.dpi));
        }
        bits.push(format!("{}-bit", info.bits as u32 * (info.colours + info.extra) as u32));
        if info.extra > 0 {
            bits.push("infrared".into());
        }
        ui.label(RichText::new(bits.join(" · ")).size(12.0).color(TEXT2));
        if info.icc {
            ui.label(RichText::new("Has a colour profile, which is used to read it").size(12.0).color(TEXT3));
        } else if info.bits >= 16 {
            // Untagged 16-bit data may be linear (a raw scan) or gamma-encoded: the guess can be overruled per roll.
            let dir = cur.parent().map(Path::to_path_buf);
            // The open folder's notes are in memory; read the file only for a photo from elsewhere (a collection).
            let mut roll = if dir == self.folder { self.roll.clone() } else { dir.as_deref().and_then(crate::roll::read).unwrap_or_default() };
            let was = scanfile::Data::parse(&roll.scan_data);
            let mut i = match was {
                scanfile::Data::Auto => 0,
                scanfile::Data::Linear => 1,
                scanfile::Data::Gamma => 2,
            };
            let guess = if info.looks_linear() { "linear" } else { "gamma" };
            ui.label(RichText::new(format!("Scan data with no profile (looks {guess})")).size(12.0).color(TEXT3));
            ui.horizontal(|ui| segmented(ui, &mut i, &["Auto", "Linear", "Gamma"])).response
                .on_hover_text("How this folder's scans store brightness. Linear is a raw scan with no curve, which looks very dark read as gamma. Change it if every scan is far too dark or too pale");
            let now = [scanfile::Data::Auto, scanfile::Data::Linear, scanfile::Data::Gamma][i];
            if now != was
                && let Some(dir) = dir
            {
                roll.scan_data = now.id().into();
                match crate::roll::write(&dir, &roll) {
                    Ok(()) => {
                        self.roll = roll;
                        self.scan.strip = None;
                        // The scans kept decoded were read the old way.
                        if let Ok(mut k) = self.kept.lock() {
                            *k = Default::default();
                        }
                        self.open_path(ui.ctx(), &cur);
                        self.status = "Reading this roll's scans again".into();
                    }
                    Err(e) => self.status = format!("Couldn't save the roll notes: {e}"),
                }
            }
        }
        if info.pages > 1 {
            ui.label(RichText::new(format!("This file holds {} scans (a multi-page TIFF), and only the first is shown.", info.pages)).size(12.0).color(WARN));
            let busy = self.scan.busy.is_some();
            if ui.add_enabled(!busy, egui::Button::new(format!("Split into {} files", info.pages)).min_size(vec2(ui.available_width(), 28.0))).clicked() {
                // A holder of frames at full resolution is gigabytes to read and write: off the window's thread.
                let real = load::copy_of(&cur).unwrap_or_else(|| cur.clone());
                self.scan.busy = Some(format!("Splitting into {} files…", info.pages));
                let (tx, ctx) = (self.scan.tx.clone(), ui.ctx().clone());
                std::thread::spawn(move || {
                    let _ = tx.send(ScanMsg::Split(caught(|| scanfile::split_pages(&real))));
                    ctx.request_repaint();
                });
            }
        }
    }

    fn light_table_right(&mut self, ui: &mut Ui) {
        let auto_base = self.auto_base();
        let (base, base_from) = self.strip_base();
        let busy = self.scan.busy.clone();
        // Nothing to say until a scan is open: the light table itself says what to do.
        let Some(s) = &mut self.scan.strip else { return };
        if s.frames.is_empty() {
            // Say what this column will hold, so it doesn't read as broken.
            ui.label(RichText::new("Each frame's steps show here once there is a box on the strip: 1 Frame, 2 Film base, 3 Dust, 4 Convert.").size(12.0).color(TEXT3));
            return;
        }
        let i = s.sel.min(s.frames.len() - 1);
        let many = s.frames.len() > 1;
        ui.horizontal(|ui| {
            let (r, _) = ui.allocate_exact_size(vec2(40.0, 40.0), Sense::hover());
            ui.painter().rect_filled(r, 4.0, stock_chip(negative::stock(&self.params.neg.stock)));
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 2.0;
                ui.label(RichText::new(if many { format!("Frame {} of {}", i + 1, s.frames.len()) } else { "One picture".into() }).family(semi()).size(14.0));
                let [l, t, r, b] = s.frames[i].crop;
                let (w, h) = ((1.0 - l - r) * s.tex.size()[0] as f32, (1.0 - t - b) * s.tex.size()[1] as f32);
                let state = if s.frames[i].skip { " · skipped" } else if s.frames[i].made.is_some() { " · in the roll" } else { "" };
                ui.label(RichText::new(format!("{:.2} : 1{state}", w.max(h) / w.min(h).max(1.0))).size(12.0).color(TEXT2));
            });
        });
        ui.add_space(4.0);
        ui.label(caps("1 · Frame"));
        let mut take_away = false;
        ui.columns(2, |c| {
            let w = c[0].available_width();
            let fr = &mut s.frames[i];
            if c[0].add(egui::Button::new("Turn left").min_size(vec2(w, 28.0))).on_hover_text("Turn this frame a quarter to the left").clicked() {
                fr.turns = (fr.turns + 3) % 4;
            }
            if c[1].add(egui::Button::new("Turn right").min_size(vec2(w, 28.0))).on_hover_text("Turn this frame a quarter to the right").clicked() {
                fr.turns = (fr.turns + 1) % 4;
            }
            if c[0].add(egui::Button::new(RichText::new("Mirror").color(if fr.flip { INK } else { TEXT })).fill(if fr.flip { BONE } else { Color32::TRANSPARENT }).min_size(vec2(w, 28.0))).on_hover_text("Swap left and right, for film scanned from the wrong side. Writing in the picture reads backwards then").clicked() {
                fr.flip = !fr.flip;
            }
            if c[1].add(egui::Button::new(RichText::new("Skip").color(if fr.skip { INK } else { TEXT })).fill(if fr.skip { BONE } else { Color32::TRANSPARENT }).min_size(vec2(w, 28.0))).on_hover_text("Leave this frame out of the roll (blank, fogged, leader). Press again to bring it back").clicked() {
                fr.skip = !fr.skip;
            }
        });
        if many {
            ui.columns(2, |c| {
                let w = c[0].available_width();
                if c[0].add(egui::Button::new("Turn all alike").min_size(vec2(w, 28.0))).on_hover_text("Give every frame this frame's turn and mirroring").clicked() {
                    let (t, f) = (s.frames[i].turns, s.frames[i].flip);
                    for fr in &mut s.frames {
                        (fr.turns, fr.flip) = (t, f);
                    }
                }
                take_away = c[1].add(egui::Button::new("Remove box").min_size(vec2(w, 28.0))).on_hover_text("Take this box off the strip, when there is no frame here. Find frames brings it back").clicked();
            });
        }
        slider(ui, "Edge trim", &mut s.trim, 0.0, 5.0, 0.0, None).then(|| s.untouched = false);
        if take_away {
            let fr = s.frames.remove(i);
            s.gone.extend(fr.made.map(|m| m.file));
            s.tidy();
            return;
        }
        ui.add_space(4.0);

        ui.label(caps("2 · Film base"));
        let mut from_file = false;
        if !self.params.neg.enabled {
            ui.label(RichText::new("Only a negative needs one. Turn on Convert negative below if this is one.").size(11.5).color(TEXT2));
        } else { egui::Frame::new().fill(CARD).corner_radius(8).inner_margin(10.0).show(ui, |ui| {
            ui.set_width(ui.available_width());
            base_swatch(ui, base.or(auto_base), &base_from);
            ui.add_space(4.0);
            ui.horizontal_wrapped(|ui| {
                let next = s.gap.map_or(0, |g| (g + 1) % s.gaps.len().max(1));
                if !s.gaps.is_empty() && Some(next) != s.gap && small_action(ui, if s.gap.is_some() { "Next gap" } else { "From a gap" }, false).on_hover_text("Take the film base from the clear film between two other frames").clicked() {
                    s.gap = Some(next);
                }
                from_file = small_action(ui, "From clear film…", false).on_hover_text("Take it from a scan of unexposed film, such as the leader").clicked();
            });
        }); }
        ui.add_space(4.0);

        ui.horizontal(|ui| {
            ui.label(caps("3 · Dust"));
            if let Some(d) = &s.dust {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.label(RichText::new(format!("{} on this frame", d.get(i).map_or(0, |v| v.len()))).monospace().size(11.0).color(TEXT3));
                });
            }
        });
        let mut find_dust = false;
        let mut ir_line = None;
        let has_ir = s.has_ir.or(self.photo.as_ref().and_then(|p| p.has_ir));
        if has_ir == Some(true) {
            // The scan carries an infrared channel: clean with it (Digital ICE style), no marks needed.
            if let Some(film) = crate::negative::ir_blocked(&self.params.neg) {
                // Silver and Kodachrome block infrared: the whole picture would read as dust, so it stays off.
                ui.label(RichText::new(format!("Infrared clean is off for {film}, which blocks infrared. Use Find dust instead.")).size(11.5).color(TEXT2));
            } else {
                slider(ui, "Infrared clean", &mut self.params.ir_clean, 0.0, 100.0, 0.0, None);
            }
            if self.photo.as_ref().is_some_and(|p| p.ir_busy) {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(RichText::new("Cleaning with the infrared channel…").size(12.0).color(TEXT2));
                });
            }
        } else if let Some(b) = &busy {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(RichText::new(b).size(12.0).color(TEXT2));
            });
        } else if s.dust.is_none() {
            find_dust = ui.add(egui::Button::new(if many { "Find dust on every frame" } else { "Find dust" }).min_size(vec2(ui.available_width(), 28.0))).on_hover_text("Marks specks for healing when the frames are added").clicked();
        } else if ghost(ui, "Clear dust marks", false).clicked() {
            s.dust = None;
        }
        if s.dust.is_some() {
            ir_line = Some("Marked specks are healed when the frames are added. Right-click one in Develop's Heal tool if it isn't dust.");
        } else if has_ir == Some(false) {
            ir_line = Some("No infrared channel in this scan. Save 64-bit RGBI TIFFs (VueScan, SilverFast) to clean with it.");
        }
        if let Some(l) = ir_line {
            ui.label(RichText::new(l).size(11.5).color(TEXT2));
        }
        ui.add_space(4.0);

        ui.label(caps("4 · Convert"));
        self.convert_switch(ui);
        let picked_stock = stock_picker(ui, "scan_stock", &mut self.params.neg);
        look_tiles(ui, &mut self.params.neg, &mut None);
        if self.params.neg.enabled
            && many
            && let Some(s) = &mut self.scan.strip
        {
            switch_row(ui, "Lock balance across frames", &mut s.same).on_hover_text("On: one set of levels for the strip, so a dark frame stays darker than a bright one, as on a contact sheet. Off: each frame is balanced on its own");
        }
        if from_file {
            self.scan_base_from_shot();
            if let Some(s) = self.scan.strip.as_mut().filter(|_| self.params.neg.base.is_some()) {
                s.gap = None;
            }
        }
        if find_dust {
            self.strip_find_dust();
        }
        if picked_stock {
            self.used_stock(&self.params.neg.stock.clone());
            self.stock_picked();
        }
        self.roll_stock_note(ui);
    }

    /// What Add would do now: frames new to the roll, frames in it that change, and frames that leave it.
    fn strip_todo(&self) -> (usize, usize, usize) {
        let Some(s) = &self.scan.strip else { return (0, 0, 0) };
        let look = s.look != 0 && self.strip_look() != s.look;
        let (mut new, mut changed, mut out) = (0, 0, 0);
        for f in &s.frames {
            match &f.made {
                None => new += !f.skip as usize,
                Some(m) if f.skip => out += !self.rejected(&m.file) as usize,
                Some(m) => changed += (look || f.moved() || s.trim > 0.0 || s.dust.is_some() || self.rejected(&m.file)) as usize,
            }
        }
        (new, changed, out + s.gone.iter().filter(|f| !self.rejected(f)).count())
    }

    fn light_table_footer(&mut self, ui: &mut Ui) {
        let wide = vec2(ui.available_width(), 32.0);
        let Some(s) = &self.scan.strip else {
            ui.add_enabled(false, egui::Button::new("Add to roll").min_size(wide)).on_disabled_hover_text("Open a scan first");
            return;
        };
        let (new, changed, out) = self.strip_todo();
        let in_roll = s.frames.iter().any(|f| f.made.is_some());
        if new + changed + out == 0 && in_roll {
            // Done here: what comes next.
            ui.label(RichText::new(if s.frames.len() == 1 { "This picture is in the roll." } else { "These frames are in the roll." }).size(12.0).color(TEXT2));
            ui.columns(2, |c| {
                let w = c[0].available_width();
                if c[0].add(egui::Button::new("Open in Negative").min_size(vec2(w, 32.0))).on_hover_text("Fine-tune the conversion of the chosen frame").clicked()
                    && let Some(f) = self.scan.strip.as_ref().and_then(|s| s.frames.get(s.sel)?.made.as_ref()).map(|m| m.file.clone())
                {
                    self.module = Module::Negative;
                    if self.current.as_ref() != Some(&f) {
                        self.select(c[0].ctx(), f);
                    }
                }
                if c[1].add(egui::Button::new(RichText::new("Roll sheet").color(INK).family(semi())).fill(BONE).stroke(Stroke::NONE).min_size(vec2(w, 32.0))).on_hover_text("See the whole roll at once").clicked() {
                    self.scan.page = 2;
                }
            });
            return;
        }
        let label = match (new, changed, out) {
            (0, 0, 0) => "Add to roll".to_string(),
            (0, 0, n) => format!("Take {} out of the roll", roll_apply::frames(n)),
            (0, 1, _) if s.frames.len() == 1 => "Update this frame".into(),
            (0, n, _) => format!("Update {}", roll_apply::frames(n)),
            (n, 0, _) => format!("Add {} to roll", roll_apply::frames(n)),
            (n, m, _) => format!("Add {n}, update {m}"),
        };
        if in_roll && s.frames.len() + s.gone.len() > 1 {
            ui.label(RichText::new(if out > 0 { "Frames without a box, and skipped ones, are marked rejected. Nothing is deleted." } else { "Frames already in the roll keep what you did to them in Negative and Develop." }).size(11.5).color(TEXT2));
        }
        // Looking again is Find frames in the toolbar: one name, one place.
        let add = ui.add_enabled(new + changed + out > 0, egui::Button::new(RichText::new(label).color(INK).family(semi())).fill(BONE).stroke(Stroke::NONE).min_size(wide))
            .on_hover_text("Each frame becomes a photo of its own in the roll. The scan file stays as it is")
            .on_disabled_hover_text("Every frame is skipped").clicked();
        if add {
            self.strip_add();
        }
    }

    /// Put the strip's frames in the roll: the first on the scan itself, the rest as virtual copies of it. Frames
    /// there already get what changed on the light table and keep everything else.
    fn strip_add(&mut self) {
        let Some(cur) = self.current.clone() else { return };
        let (new, changed, out) = self.strip_todo();
        let Some(s) = &self.scan.strip else { return };
        let boxes: Vec<[f32; 4]> = s.frames.iter().filter(|f| !f.skip).map(|f| f.crop).collect();
        let pic = s.pic.clone();
        let mut all: Vec<(usize, Params)> = vec![];
        let mut balanced: Option<negative::NegParams> = None;
        for i in (0..s.frames.len()).filter(|i| !s.frames[*i].skip) {
            let (mut p, together) = self.strip_frame_params(i, true);
            if together {
                p.neg = balanced.get_or_insert_with(|| strip_boxes::balance(&pic, &boxes, &p.neg)).clone();
            }
            all.push((i, p));
        }
        let mut files: Vec<Option<PathBuf>> = s.frames.iter().map(|f| f.made.as_ref().map(|m| m.file.clone())).collect();
        let leave: Vec<PathBuf> = s.gone.iter().cloned().chain(s.frames.iter().filter(|f| f.skip).filter_map(|f| Some(f.made.as_ref()?.file.clone()))).collect();
        // Nothing of this scan is in the roll yet: its first frame is the scan itself.
        if files.iter().all(Option::is_none) && s.gone.is_empty()
            && let Some((i, _)) = all.first()
        {
            files[*i] = Some(cur.clone());
        }
        let mut dust = 0;
        let mut others: HashMap<PathBuf, Params> = HashMap::new();
        let mut copies = vec![];
        for (i, p) in &all {
            dust += p.spots.len();
            match &files[*i] {
                // The scan is open: its own rating, notes and snapshots are the ones on screen.
                Some(f) if *f == cur => self.params = Params { rating: self.params.rating, flag: self.params.flag, label: self.params.label, snapshots: std::mem::take(&mut self.params.snapshots), ..p.clone() },
                Some(f) => drop(others.insert(f.clone(), p.clone())),
                None => {
                    if let Some(f) = self.virtual_copy_as(&cur, &Params { strip_frame: true, ..p.clone() }) {
                        files[*i] = Some(f.clone());
                        copies.push(f);
                    }
                }
            }
        }
        // Copies go in frame order (each is inserted next to the scan, which would reverse them).
        load::sort_photos(&mut self.files);
        self.commit();
        // Every frame needs its own thumbnail: copies start with the whole strip's, and the scan's has changed.
        for f in copies.iter().chain(std::iter::once(&cur)) {
            self.thumbs.remove(f);
            self.thumb_ready.insert(f.clone());
        }
        for f in &leave {
            self.rate(f, None, Some(-1), None);
        }
        for f in files.iter().flatten().filter(|f| !leave.contains(f)).cloned().collect::<Vec<_>>() {
            if self.rejected(&f) {
                self.rate(&f, None, Some(0), None);
            }
        }
        let healed = if dust > 0 { format!(". {} of dust healed", specks(dust)) } else { String::new() };
        self.status = match (new, changed, out) {
            (0, 0, n) => format!("{} marked rejected", roll_apply::frames(n)),
            (0, n, _) => format!("Updated {}{healed}", roll_apply::frames(n)),
            (n, ..) => format!("Added {} to the roll{healed}", roll_apply::frames(n)),
        };
        // The boxes now stand for these frames, as they are.
        let own = self.params.clone();
        if let Some(s) = &mut self.scan.strip {
            for (i, p) in all {
                let f = &mut s.frames[i];
                if let Some(file) = files[i].take() {
                    f.crop = strip_boxes::trimmed(f.crop, s.trim);
                    f.made = Some(Made { params: if file == cur { own.clone() } else { p }, file, crop: f.crop, turns: f.turns, flip: f.flip });
                }
            }
            (s.gone, s.trim, s.gap, s.dust, s.untouched) = (vec![], 0.0, None, None, false);
        }
        let look = self.strip_look();
        if let Some(s) = &mut self.scan.strip {
            (s.look, s.scan_was) = (look, (self.params.crop, self.params.rot90, self.params.flip_h));
        }
        if !others.is_empty() {
            let said = self.status.clone();
            self.change_frames(others.keys().cloned().collect(), move |f, now| {
                let Some(p) = others.get(f) else { return now.clone() };
                Params { rating: now.rating, flag: now.flag, label: now.label, ..p.clone() }
            }, move |_| said.clone());
        }
    }

    // ---------- Capture ----------

    fn capture_left(&mut self, ui: &mut Ui) {
        ui.spacing_mut().item_spacing.y = 10.0;
        ui.label(caps("Source"));
        ui.label(RichText::new("Shoot each frame on a light source with your camera, saving or tethering into one folder. ferrotype opens each new frame as it lands.").size(12.0).color(TEXT2));
        let name = self.folder.as_ref().map(|d| d.display().to_string()).unwrap_or_else(|| "No folder".into());
        ui.label(RichText::new(name).monospace().size(11.0).color(TEXT3));
        if ui.add(egui::Button::new("Choose capture folder…").min_size(vec2(ui.available_width(), 30.0))).clicked() {
            self.pick_capture_folder(ui.ctx());
        }
        switch_row(ui, "Watch for new frames", &mut self.watch);
        switch_row(ui, "New frames get this conversion", &mut self.watch_apply).on_hover_text("Each new frame starts with the open frame's film base, stock and look");
        ui.horizontal(|ui| {
            ui.label(RichText::new("Roll length").size(12.0).color(LABEL));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                // Laid out right to left, so listed backwards: it reads 12 24 36 72.
                let names: Vec<String> = ROLL_LENGTHS.iter().rev().map(|n| n.to_string()).collect();
                let names: Vec<&str> = names.iter().map(|s| s.as_str()).collect();
                let mut i = ROLL_LENGTHS.len() - 1 - self.scan.roll_len;
                segmented(ui, &mut i, &names);
                self.scan.roll_len = ROLL_LENGTHS.len() - 1 - i;
            });
        });
        ui.add_space(8.0);
        ui.label(caps("Before the roll"));
        let step = |ui: &mut Ui, done: bool, text: &str, action: &str| -> bool {
            let mut hit = false;
            ui.horizontal(|ui| {
                let (r, _) = ui.allocate_exact_size(vec2(14.0, 14.0), Sense::hover());
                if done {
                    ui.painter().circle_filled(r.center(), 7.0, BONE);
                } else {
                    ui.painter().circle_stroke(r.center(), 6.0, Stroke::new(1.5, BTN_BORDER));
                }
                ui.label(RichText::new(text).size(12.5));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| hit = small_action(ui, action, false).clicked());
            });
            hit
        };
        let has_base = self.params.neg.base.is_some();
        // The button opens a file: shooting is done with the camera, so it says what it takes.
        if step(ui, has_base, "Film base", "From clear film…") {
            self.scan_base_from_shot();
        }
        let focus = self.scan.focus_checked;
        if step(ui, focus, "Focus on the grain", "Look at 1:1") && self.photo.is_some() {
            self.scan.focus_checked = true;
            self.toggle_zoom([0.5, 0.5]);
        }
        // A setting, not a check: a switch like the others, so the ring stays a to-do mark.
        ui.add_space(4.0);
        self.convert_switch(ui);
        ui.add_space(8.0);
        self.roll_notes(ui);
    }

    fn capture_right(&mut self, ui: &mut Ui) {
        let Some(cur) = self.current.clone() else {
            ui.label(RichText::new("The last frame you shot, with a few quick checks, shows here.").color(TEXT3));
            return;
        };
        // Checks for a newly opened frame, worked out off the UI thread.
        if self.scan.checks.as_ref().is_none_or(|(f, _)| *f != cur)
            && let Some(ph) = &self.photo
        {
            self.scan.checks = Some((cur.clone(), None));
            let (tx, ctx, preview, full, p, f) = (self.scan.tx.clone(), ui.ctx().clone(), ph.preview.clone(), ph.full.clone(), self.params.clone(), cur.clone());
            std::thread::spawn(move || {
                let c = check_frame(&preview, &full, &p);
                let _ = tx.send(ScanMsg::Checks(f, c));
                ctx.request_repaint();
            });
        }
        let n = self.files.iter().position(|f| *f == cur).map_or(0, |i| i + 1);
        ui.horizontal(|ui| {
            ui.label(caps(&format!("Last frame · {n}")));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ghost(ui, "Open in Develop", false).clicked() {
                    self.module = Module::Develop;
                }
            });
        });
        ui.label(RichText::new(cur.file_name().unwrap_or_default().to_string_lossy()).monospace().size(11.0).color(TEXT3));
        match self.scan.checks.as_ref().and_then(|(_, c)| c.clone()) {
            None => {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(RichText::new("Checking…").color(TEXT2));
                });
            }
            Some(c) => {
                let dust = match c.dust { Some(0) => (true, "None found".to_string()), Some(d) => (d < 40, format!("{}: heal {} in Roll sheet or Develop", specks(d), if d == 1 { "it" } else { "them" })), None => (true, "—".into()) };
                for (name, (ok, text)) in [("Exposure", c.exposure), ("Sharpness", c.sharp), ("Framing", c.framing), ("Dust", dust)] {
                    ui.horizontal(|ui| {
                        let (r, _) = ui.allocate_exact_size(vec2(12.0, 16.0), Sense::hover());
                        if ok {
                            ui.painter().circle_filled(r.center(), 4.0, BONE);
                        } else {
                            ui.painter().circle_stroke(r.center(), 4.5, Stroke::new(1.5, WARN));
                        }
                        ui.allocate_ui_with_layout(vec2(72.0, 16.0), Layout::left_to_right(Align::Center), |ui| {
                            ui.set_min_width(72.0);
                            ui.label(RichText::new(name).size(12.5).color(TEXT2));
                        });
                        ui.add(egui::Label::new(RichText::new(text).size(12.5).color(if ok { TEXT } else { WARN })).wrap());
                    });
                }
            }
        }
        ui.add_space(6.0);
        let rejected = self.params.flag < 0;
        if ui.add(egui::Button::new(if rejected { "Keep this frame" } else { "Retake (skip this frame)" }).min_size(vec2(ui.available_width(), 30.0))).on_hover_text("Marks it rejected so it leaves the count. Then shoot the frame again").clicked() {
            self.params.flag = if rejected { 0 } else { -1 };
        }
    }

    fn capture_footer(&mut self, ui: &mut Ui) {
        let any = !self.files.is_empty();
        let b = egui::Button::new(RichText::new("Finish roll · Roll sheet").color(INK).family(semi())).fill(BONE).stroke(Stroke::NONE).min_size(vec2(ui.available_width(), 32.0));
        if ui.add_enabled(any, b).on_hover_text("Stops the watch and shows the whole roll").on_disabled_hover_text("Nothing captured yet").clicked() {
            self.watch = false;
            self.scan.page = 2;
        }
    }

    /// One slot per frame of the roll: shot ones show their picture, the next one is outlined.
    fn roll_counter(&mut self, ui: &mut Ui) {
        let frames = self.roll_frames();
        let len = ROLL_LENGTHS[self.scan.roll_len].max(frames.len() + 1);
        ui.horizontal(|ui| {
            ui.label(caps(&format!("Roll · {} of {}", frames.len(), ROLL_LENGTHS[self.scan.roll_len])));
        });
        let avail = ui.available_rect_before_wrap();
        let gap = 3.0;
        let w = ((avail.width() + gap) / len as f32 - gap).max(4.0);
        let h = avail.height().min(46.0);
        let mut open = None;
        for i in 0..len {
            let r = Rect::from_min_size(pos2(avail.left() + i as f32 * (w + gap), avail.top() + 4.0), vec2(w, h));
            let id = ui.scope_id().with(("slot", i));
            match frames.get(i) {
                Some(f) => {
                    let resp = ui.interact(r, id, Sense::click());
                    match self.thumb(f) {
                        Some(t) => egui::Image::new(t).uv(cover_uv(t, w / h)).corner_radius(2).paint_at(ui, r),
                        None => {
                            ui.painter().rect_filled(r, 2.0, CARD);
                        }
                    }
                    if self.current.as_ref() == Some(f) {
                        ui.painter().rect_stroke(r, 2.0, Stroke::new(2.0, BONE), egui::StrokeKind::Outside);
                    }
                    if resp.on_hover_text(format!("Frame {}", i + 1)).clicked() {
                        open = Some(f.clone());
                    }
                }
                None => {
                    let next = i == frames.len();
                    ui.painter().rect_stroke(r, 2.0, Stroke::new(if next { 2.0 } else { 1.0 }, if next { BONE } else { BORDER }), egui::StrokeKind::Inside);
                    if w >= 14.0 {
                        ui.painter().text(pos2(r.center().x, r.bottom() - 7.0), Align2::CENTER_CENTER, format!("{}", i + 1), FontId::monospace(9.0), if next { BONE } else { TEXT3 });
                    }
                }
            }
        }
        if let Some(f) = open {
            self.select(ui.ctx(), f);
        }
    }

    // ---------- Roll sheet ----------

    /// Read what the roll sheet shows of each frame, once per folder, off the UI thread.
    fn ensure_info(&mut self, ctx: &egui::Context) {
        let key = self.folder.clone().map(|d| (d, self.files.len()));
        if key == self.scan.info_folder {
            return;
        }
        self.scan.info_folder = key;
        let (tx, ctx, files) = (self.scan.tx.clone(), ctx.clone(), self.files.clone());
        std::thread::spawn(move || {
            let v: Vec<(PathBuf, FrameInfo)> = files.par_iter().map(|f| (f.clone(), read_params(f).map(|p| FrameInfo::of(&p)).unwrap_or_default())).collect();
            let _ = tx.send(ScanMsg::Info(v));
            ctx.request_repaint();
        });
    }

    fn roll_grid(&mut self, ui: &mut Ui) {
        let ctx = ui.ctx().clone();
        if self.files.is_empty() {
            self.scan_empty(ui, "No roll open", "Open a folder of scans to see the whole roll at once.");
            return;
        }
        self.ensure_info(&ctx);
        // The scroll bar has its own space at the right, and the ring round a selected frame has
        // room above the first row.
        let (width, ring) = (ui.available_width() - 10.0, 5.0);
        let cols = ((width + 12.0) / 170.0).floor().max(2.0) as usize;
        let w = (width - 12.0 * (cols - 1) as f32) / cols as f32;
        let th = w / 1.5;
        let row_h = ring + th + 27.0;
        let n = self.files.len();
        let rows = n.div_ceil(cols);
        let (mut click, mut open) = (None, None);
        let mods = ui.input(|i| i.modifiers);
        egui::ScrollArea::vertical().auto_shrink([false, false]).show_rows(ui, row_h, rows, |ui, range| {
            for row in range {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 12.0;
                    for c in 0..cols {
                        let i = row * cols + c;
                        if i >= n {
                            break;
                        }
                        let f = self.files[i].clone();
                        let (cell, resp) = ui.allocate_exact_size(vec2(w, row_h), Sense::click());
                        let r = Rect::from_min_size(cell.min + vec2(0.0, ring), vec2(w, th));
                        let m = self.meta.get(&f).copied().unwrap_or_default();
                        let info = self.scan.info.get(&f).copied().unwrap_or_default();
                        let skipped = m.flag < 0;
                        match self.thumb(&f) {
                            // Whole frames, so a turned (upright) one shows all of itself.
                            Some(t) => {
                                let ts = t.size_vec2();
                                let k = (r.width() / ts.x).min(r.height() / ts.y);
                                egui::Image::new(t).corner_radius(2).paint_at(ui, Rect::from_center_size(r.center(), ts * k));
                            }
                            None => {
                                ui.painter().rect_filled(r, 2.0, CARD);
                            }
                        }
                        if skipped {
                            ui.painter().rect_filled(r, 2.0, Color32::from_black_alpha(170));
                        }
                        let on = self.scan.sel.contains(&f);
                        if on {
                            ui.painter().rect_stroke(r.expand(3.0), 3.0, Stroke::new(2.0, BONE), egui::StrokeKind::Outside);
                        } else if resp.hovered() {
                            ui.painter().rect_stroke(r.expand(1.0), 3.0, Stroke::new(1.0, BTN_BORDER), egui::StrokeKind::Outside);
                        }
                        // Chips: what was done to the frame.
                        let mut chips = vec![];
                        if skipped {
                            chips.push("skipped".to_string());
                        } else {
                            if info.dust > 0 {
                                chips.push(format!("{} dust", info.dust));
                            }
                            if info.turned {
                                chips.push("turned".into());
                            }
                            if info.flipped {
                                chips.push("mirrored".into());
                            }
                        }
                        let mut x = r.left() + 5.0;
                        for ch in chips {
                            let g = ui.painter().layout_no_wrap(ch, FontId::monospace(11.0), BONE);
                            let b = Rect::from_min_size(pos2(x, r.bottom() - 5.0 - g.size().y - 2.0), g.size() + vec2(8.0, 2.0));
                            if b.right() > r.right() - 4.0 {
                                break;
                            }
                            ui.painter().rect_filled(b, 3.0, Color32::from_rgba_unmultiplied(20, 20, 22, 215));
                            ui.painter().galley(b.min + vec2(4.0, 1.0), g, BONE);
                            x = b.right() + 4.0;
                        }
                        let y = r.bottom() + 14.0;
                        ui.painter().text(pos2(r.left(), y), Align2::LEFT_CENTER, format!("{:02}", i + 1), FontId::monospace(11.5), if on { TEXT } else { TEXT2 });
                        let name = f.file_name().unwrap_or_default().to_string_lossy().to_string();
                        let name = if name.chars().count() > 22 { format!("…{}", name.chars().rev().take(20).collect::<Vec<_>>().into_iter().rev().collect::<String>()) } else { name };
                        ui.painter().text(pos2(r.right(), y), Align2::RIGHT_CENTER, name, FontId::proportional(11.0), TEXT3);
                        if resp.double_clicked() {
                            open = Some(f.clone());
                        } else if resp.clicked() {
                            click = Some(i);
                        }
                    }
                });
            }
        });
        if let Some(i) = click {
            let f = self.files[i].clone();
            self.lib_sel = Some(f.clone());
            if mods.shift && let Some(a) = self.scan.anchor {
                let (lo, hi) = (a.min(i), a.max(i).min(n - 1));
                self.scan.sel = self.files[lo..=hi].to_vec();
            } else if mods.command {
                if let Some(k) = self.scan.sel.iter().position(|x| *x == f) {
                    self.scan.sel.remove(k);
                } else {
                    self.scan.sel.push(f);
                }
                self.scan.anchor = Some(i);
            } else {
                self.scan.sel = vec![f];
                self.scan.anchor = Some(i);
            }
        }
        if let Some(f) = open {
            self.select(&ctx, f);
            self.module = Module::Negative;
        }
    }

    /// Change every selected frame, and say what was done to how many.
    fn roll_each(&mut self, done: &'static str, change: impl Fn(&mut Params) + Send + Sync + 'static) {
        self.change_frames(self.scan.sel.clone(), move |_, p| {
            let mut p = p.clone();
            change(&mut p);
            p
        }, move |n| format!("{done} {}", roll_apply::frames(n)));
    }

    /// Run `job` on each frame in `files` off the UI thread; its edits are applied when all are done.
    fn roll_job(&mut self, what: &str, files: Vec<PathBuf>, job: impl Fn(&Path, &Params) -> Option<Edit> + Send + Sync + 'static, say: impl Fn(usize) -> String + Send + 'static) {
        if self.scan.busy.is_some() || files.is_empty() {
            return;
        }
        // The open frame's edits may not be saved yet: hand the job the ones in memory.
        let cur = self.current.clone().map(|c| (c, self.params.clone()));
        self.scan.busy = Some(what.to_string());
        let tx = self.scan.tx.clone();
        std::thread::spawn(move || {
            let edits: Vec<(PathBuf, Edit)> = files.par_iter().filter_map(|f| {
                let p = match &cur { Some((c, p)) if c == f => p.clone(), _ => params_for(f) };
                // A frame that can't be looked at doesn't end the rest, or leave the buttons waiting.
                caught(|| Ok(job(f, &p))).ok().flatten().map(|e| (f.clone(), e))
            }).collect();
            let n = edits.len();
            let _ = tx.send(ScanMsg::Edits(edits, say(n)));
        });
    }

    fn roll_find_frames(&mut self) {
        // Frames of a strip have their box from the light table: looked for here, each would be the whole strip.
        let strips: std::collections::HashSet<PathBuf> = self.files.iter().filter_map(|f| load::copy_of(f)).collect();
        let files = self.scan.sel.iter().filter(|f| !strips.contains(*f)).cloned().collect::<Vec<_>>();
        if files.is_empty() {
            self.status = "These are frames of a strip. Set their boxes on the light table".into();
            return;
        }
        self.roll_job("Finding the pictures' edges…", files, |f, p| {
            if p.strip_frame {
                return None;
            }
            let img = load::load_quick(f, 1400).ok()?;
            scan::auto_crop(&scan::frame(&img, p), p.neg.enabled).map(Edit::Crop)
        }, |n| if n == 0 { "No film edge or holder found around these pictures, so nothing was cropped".into() } else { format!("Cropped {} to the picture", roll_apply::frames(n)) });
    }

    fn roll_left(&mut self, ui: &mut Ui) {
        ui.spacing_mut().item_spacing.y = 10.0;
        let title = match self.roll_name() {
            n if n.chars().all(|c| c.is_ascii_digit()) && !n.is_empty() => format!("Roll {n}"),
            n if n.is_empty() => "Roll".into(),
            n => n,
        };
        ui.label(RichText::new(title).family(display()).size(22.0).color(BONE).extra_letter_spacing(-0.2));
        // Roll sheet is the roll's page, so its notes are always open here.
        if self.folder.is_some() {
            self.roll_panel_ex(ui, true);
        }
    }

    fn roll_right(&mut self, ui: &mut Ui) {
        let kept = self.roll_frames().len();
        let skipped = self.files.len() - kept;
        let dust: usize = self.files.iter().filter_map(|f| self.scan.info.get(f)).map(|i| i.dust).sum();
        ui.columns(3, |c| {
            for (k, (v, l)) in [(kept, "kept"), (skipped, "skipped"), (dust, "dust spots")].into_iter().enumerate() {
                c[k].label(RichText::new(v.to_string()).family(mono500()).size(18.0));
                c[k].label(RichText::new(l).size(12.0).color(TEXT3));
            }
        });
        if let Some(b) = self.scan.busy.clone() {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(RichText::new(b).size(12.0).color(TEXT2));
            });
        }
        // Every button here and above the grid changes many frames: what the last one did, and the way back.
        self.roll_undo_row(ui);
        if self.files.is_empty() {
            ui.add_space(4.0);
            ui.label(RichText::new("Open a roll to convert, match, clean and rename all its frames at once.").size(12.0).color(TEXT2));
            return;
        }
        let idle = self.scan.busy.is_none();
        ui.add_space(4.0);
        ui.label(caps("Convert"));
        let film = self.roll_film().map_or("Choose the film in the roll notes, then convert every frame with it.".into(), |f| format!("{f}, from the roll notes."));
        ui.label(RichText::new(film).size(12.0).color(TEXT2));
        self.convert_roll_button(ui, idle);
        ui.add_space(4.0);
        ui.label(caps("Film base"));
        ui.label(RichText::new("One film base for every frame, from a scan of clear film such as the leader.").size(12.0).color(TEXT2));
        let mut base_file = None;
        if ui.add_enabled(idle, egui::Button::new("From clear film…").min_size(vec2(ui.available_width(), 28.0))).on_hover_text("Converts every frame as a negative, measured from this film base").clicked() {
            base_file = rfd::FileDialog::new().set_title("Scan of blank film").pick_file();
        }
        ui.add_space(4.0);

        ui.label(caps("Match frames"));
        let one = self.scan.sel.len() == 1;
        let match_roll = ui.add_enabled(idle && one, egui::Button::new("Match roll to selected frame").min_size(vec2(ui.available_width(), 28.0)))
            .on_hover_text("Lock every frame's film base and levels to this frame's, so the whole roll prints alike")
            .on_disabled_hover_text("Select one well-exposed frame first").clicked();
        let even = ui.add_enabled(idle, egui::Button::new("Even out exposure").min_size(vec2(ui.available_width(), 28.0)))
            .on_hover_text("Set each converted frame's Density so its brightness matches the roll's middle").clicked();
        ui.add_space(4.0);

        ui.label(caps("Dust"));
        let was = !self.files.is_empty() && self.files.iter().all(|f| self.scan.info.get(f).is_some_and(|i| i.ir));
        let mut ir_all = was;
        switch_row(ui, "Infrared clean, all frames", &mut ir_all).on_hover_text("For scans saved with their infrared channel (64-bit RGBI TIFF). Others are left as they are.");
        let dust_all = ui.add_enabled(idle, egui::Button::new("Find dust on every frame").min_size(vec2(ui.available_width(), 28.0)))
            .on_hover_text("Marks specks for healing on scans without infrared. Frames that already have heal spots are left alone").clicked();
        ui.add_space(4.0);

        ui.label(caps("File names"));
        let rename = ui.add_enabled(!self.files.is_empty(), egui::Button::new("Rename roll…").min_size(vec2(ui.available_width(), 28.0))).on_hover_text("Name every frame from a pattern, such as roll name and frame number").clicked();

        if ir_all != was {
            let v = if ir_all { 60.0 } else { 0.0 };
            self.change_frames(self.files.clone(), move |_, p| Params { ir_clean: v, ..p.clone() }, move |_| if ir_all { "Infrared clean on for the roll (scans with an infrared channel)".into() } else { "Infrared clean off for the roll".into() });
        }
        if let Some(f) = base_file {
            match base_from_file(&f, self.params.profile.as_ref()) {
                Ok(b) => {
                    let name = f.file_name().unwrap_or_default().to_string_lossy().to_string();
                    self.change_frames(self.roll_frames(), move |_, p| {
                        let mut p = p.clone();
                        (p.neg.enabled, p.neg.kept_off, p.neg.base, p.neg.levels) = (true, false, Some(b), None);
                        p
                    }, move |n| format!("Film base from {name} set on {}", roll_apply::frames(n)));
                }
                Err(e) => self.status = format!("Could not open: {e}"),
            }
        }
        if match_roll {
            let src = self.scan.sel[0].clone();
            let p0 = if self.current.as_ref() == Some(&src) { self.params.clone() } else { params_for(&src) };
            match load::load_quick(&src, 1400) {
                Ok(img) => {
                    let mut np = p0.neg.clone();
                    np.enabled = true;
                    np.levels = None;
                    let geo = develop::geometry(&img, &Params { crop: p0.crop, rot90: p0.rot90, flip_h: p0.flip_h, neg: np.clone(), profile: p0.profile.clone(), ..Default::default() });
                    let (b, l) = negative::analyse(&geo, &np);
                    let b = np.base.unwrap_or(b);
                    let files = self.roll_frames();
                    self.roll_job("Matching the roll…", files, move |_, _| Some(Edit::Balance(b, l)), |n| format!("Matched {} to the selected one", roll_apply::frames(n)));
                }
                Err(e) => self.status = format!("Could not open: {e}"),
            }
        }
        if even {
            self.roll_even_exposure();
        }
        if dust_all {
            let files = self.roll_frames();
            self.roll_job("Looking for dust…", files, |f, p| {
                if !p.spots.is_empty() {
                    return None;
                }
                let img = load::load_quick(f, 3000).ok()?;
                let found = scan::find_dust(&scan::frame(&img, p), develop::crop_of(p), 150);
                (!found.is_empty()).then_some(Edit::Spots(found))
            }, |n| if n == 0 { "No dust found on frames without heal spots".into() } else { format!("Marked dust on {}. Check them with Develop's Heal tool", roll_apply::frames(n)) });
        }
        if rename {
            let roll = self.roll_name();
            let files: Vec<PathBuf> = self.files.iter().filter(|f| load::copy_of(f).is_none()).cloned().collect();
            self.rename_dlg = Some(RenameDlg { files, pattern: "{roll}-{n}".into(), roll, preview: vec![], previewed: Default::default() });
        }
    }

    /// Density per converted frame so its median brightness matches the roll's. Bisects Density on a small render.
    fn roll_even_exposure(&mut self) {
        let files: Vec<PathBuf> = self.roll_frames().into_iter().filter(|f| self.meta.get(f).is_some_and(|m| m.neg) || (self.current.as_ref() == Some(f) && self.params.neg.enabled)).collect();
        if files.len() < 2 {
            self.status = "Convert the roll first (at least two frames)".into();
            return;
        }
        let cur = self.current.clone().map(|c| (c, self.params.clone()));
        let tx = self.scan.tx.clone();
        self.scan.busy = Some("Evening out exposure…".into());
        std::thread::spawn(move || {
            let small: Vec<(PathBuf, Rgb32FImage, Params)> = files.par_iter().filter_map(|f| {
                let p = match &cur { Some((c, p)) if c == f => p.clone(), _ => params_for(f) };
                Some((f.clone(), load::load_quick(f, 360).ok()?, p))
            }).collect();
            if small.is_empty() {
                // Their drive is gone, say.
                let _ = tx.send(ScanMsg::Edits(vec![], "The frames can't be read".into()));
                return;
            }
            // Median brightness of the centre of the rendered frame.
            let level = |img: &Rgb32FImage, p: &Params, d: f32| -> f32 {
                let q = Params { neg: negative::NegParams { density: d, ..p.neg.clone() }, spots: vec![], ..p.clone() };
                let out = develop::render(img, &q, 0.1);
                let (w, h) = out.dimensions();
                let mut v: Vec<f32> = (h / 5..h * 4 / 5).flat_map(|y| (w / 5..w * 4 / 5).map(move |x| (x, y))).map(|(x, y)| luma(out.get_pixel(x, y).0)).collect();
                v.sort_by(f32::total_cmp);
                v.get(v.len() / 2).copied().unwrap_or(0.5)
            };
            let now: Vec<f32> = small.par_iter().map(|(_, img, p)| level(img, p, p.neg.density)).collect();
            let mut sorted = now.clone();
            sorted.sort_by(f32::total_cmp);
            // The roll's middle, kept within about a stop of mid grey: a roll mostly over- or underexposed
            // should come towards a normal print, not pull its few good frames along.
            let target = sorted[sorted.len() / 2].clamp(0.38, 0.54); // encoded: mid grey is 0.46
            let edits: Vec<(PathBuf, Edit)> = small.par_iter().zip(&now).filter(|(_, l)| (**l - target).abs() > 0.02).filter_map(|((f, img, p), _)| {
                // Brightness falls as Density rises.
                let (mut lo, mut hi) = (-100.0f32, 100.0f32);
                for _ in 0..8 {
                    let mid = (lo + hi) / 2.0;
                    if level(img, p, mid) > target { lo = mid } else { hi = mid }
                }
                let d = ((lo + hi) / 2.0).round();
                ((d - p.neg.density).abs() >= 1.0).then_some((f.clone(), Edit::Density(d)))
            }).collect();
            let n = edits.len();
            let _ = tx.send(ScanMsg::Edits(edits, if n == 0 { "The roll is already even".into() } else { format!("Evened out {}", roll_apply::frames(n)) }));
        });
    }

    fn roll_footer(&mut self, ui: &mut Ui) {
        ui.columns(2, |c| {
            if c[0].add_enabled(!self.files.is_empty(), egui::Button::new("Contact sheet…").min_size(vec2(c[0].available_width(), 32.0))).clicked() {
                self.make_contact_sheet();
            }
            if c[1].add(egui::Button::new(RichText::new("Open in Library").color(INK).family(semi())).fill(BONE).stroke(Stroke::NONE).min_size(vec2(c[1].available_width(), 32.0))).clicked() {
                self.module = Module::Library;
            }
        });
    }

    /// The roll's name from its notes, else the folder's.
    fn roll_name(&self) -> String {
        let notes = (self.roll_dir == self.folder).then(|| self.roll.roll.trim().to_string()).filter(|r| !r.is_empty());
        notes.or_else(|| self.folder.as_ref().and_then(|d| d.file_name()).map(|n| n.to_string_lossy().to_string())).unwrap_or_default()
    }

    /// The roll's notes (camera, film, development, and the selected frame's), the same panel as Library's.
    pub(super) fn roll_notes(&mut self, ui: &mut Ui) {
        if self.folder.is_some() {
            self.roll_panel(ui);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn evening_out_frames_that_cannot_be_read_ends() {
        let mut app = App::new();
        app.files = ["a.jpg", "b.jpg"].map(|n| std::env::temp_dir().join("ferrotype-not-there").join(n)).to_vec();
        for f in &app.files {
            app.meta.insert(f.clone(), Meta { neg: true, ..Default::default() });
        }
        app.roll_even_exposure();
        // Without an answer Scan's buttons stay off.
        assert!(matches!(app.scan.rx.recv_timeout(std::time::Duration::from_secs(20)), Ok(ScanMsg::Edits(e, _)) if e.is_empty()));
    }

    #[test]
    fn flip_twice_is_no_change() {
        let mut p = Params { crop: [0.1, 0.2, 0.05, 0.0], spots: vec![Spot { x: 0.3, y: 0.4, sx: 0.2, sy: 0.4, r: 0.01, ..Default::default() }], ..Default::default() };
        let orig = p.clone();
        flip_frame(&mut p);
        assert_eq!(p.crop, [0.05, 0.2, 0.1, 0.0]);
        assert!((p.spots[0].x - 0.7).abs() < 1e-6 && p.flip_h);
        flip_frame(&mut p);
        assert_eq!(p.crop, orig.crop);
        assert!(!p.flip_h && (p.spots[0].x - 0.3).abs() < 1e-6 && (p.spots[0].sx - 0.2).abs() < 1e-6);
    }

    #[test]
    fn mirroring_takes_masks_and_straightening_along() {
        use develop::{Mask, MaskOp, MaskPart, Shape};
        let part = |shape| MaskPart { shape, op: MaskOp::Add, invert: false };
        let parts = vec![part(Shape::Linear { a: [0.2, 0.5], b: [0.4, 0.6] }), part(Shape::Radial { c: [0.3, 0.4], rx: 0.2, ry: 0.05, angle: 25.0, feather: 50.0 })];
        let was = Params { t_rot: 3.0, masks: vec![Mask { parts, ..Default::default() }], ..Default::default() };
        let mut p = was.clone();
        flip_frame(&mut p);
        // As the same change to the open photo comes out.
        let mut want = Params { flip_h: true, ..was.clone() };
        develop::remap_marks(&was, &mut want, 3000, 2000);
        assert_eq!((p.t_rot, want.t_rot), (-3.0, -3.0));
        let numbers = |p: &Params| p.masks[0].parts.iter().flat_map(|q| match &q.shape {
            Shape::Linear { a, b } => vec![a[0], a[1], b[0], b[1]],
            Shape::Radial { c, rx, ry, angle, .. } => vec![c[0], c[1], *rx, *ry, angle / 100.0],
            _ => vec![],
        }).collect::<Vec<f32>>();
        assert!(numbers(&p).iter().zip(numbers(&want)).all(|(a, b)| (a - b).abs() < 1e-3), "{:?} {:?}", numbers(&p), numbers(&want));
        flip_frame(&mut p);
        assert!(numbers(&p).iter().zip(numbers(&was)).all(|(a, b)| (a - b).abs() < 1e-6) && p.t_rot == 3.0);
    }

    #[test]
    fn dust_lands_where_it_was_found() {
        // The second of three frames on a 3:1 strip; a speck in the frame's centre is at the strip's centre.
        let crop = [1.0 / 3.0, 0.1, 1.0 / 3.0, 0.1];
        let found = [Spot { x: 0.5, y: 0.5, sx: 0.6, sy: 0.5, r: 0.01, ..Default::default() }];
        let s = spots_in_scan(crop, 3.0, &found);
        assert!((s[0].x - 0.5).abs() < 1e-6 && (s[0].y - 0.5).abs() < 1e-6, "{:?}", s[0]);
        assert!((s[0].sx - (1.0 / 3.0 + 0.6 / 3.0)).abs() < 1e-6);
        // 1% of the frame's long side (1 unit of height) is a third of that on the strip's (3 units).
        assert!((s[0].r - 0.01 / 3.0).abs() < 1e-6, "{}", s[0].r);
    }

    #[test]
    fn film_base_comes_from_the_gaps() {
        let base = [0.8f32, 0.45, 0.2];
        // Three frames of dark picture with gaps of base between them.
        let img = Rgb32FImage::from_fn(320, 100, |x, _| {
            let in_frame = (x % 110) < 100;
            image::Rgb(if in_frame { [0.1, 0.08, 0.05] } else { base })
        });
        let frames: Vec<[f32; 4]> = (0..3).map(|k| {
            let (a, b) = (k as f32 * 110.0, k as f32 * 110.0 + 100.0);
            [a / 320.0, 0.05, 1.0 - b / 320.0, 0.05]
        }).collect();
        let g = gap_bases(&img, &frames, None);
        assert_eq!(g.len(), 2);
        for (_, c) in g {
            assert!((0..3).all(|k| (c[k] - base[k]).abs() < 1e-4), "{c:?}");
        }
    }

    #[test]
    fn checks_catch_clipping() {
        let flat = Rgb32FImage::from_fn(200, 140, |x, y| image::Rgb(if x < 20 || y < 14 { [1.0, 1.0, 1.0] } else { [0.5, 0.3, 0.2] }));
        let c = check_frame(&flat, &flat, &Params::default());
        assert!(!c.exposure.0, "{}", c.exposure.1);
        let fine = Rgb32FImage::from_fn(200, 140, |x, y| { let v = 0.2 + 0.1 * ((x / 7 + y / 5) % 3) as f32; image::Rgb([v, v * 0.9, v * 0.8]) });
        assert!(check_frame(&fine, &fine, &Params::default()).exposure.0);
    }
}
