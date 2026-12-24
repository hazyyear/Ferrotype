//! The editor window: Library, Develop and Negative modules.
use crate::develop::{self, HUE_CENTERS, Params, hue_rotate, luma, wb_gains};

mod disk;
mod masks;
mod scan_view;
mod scanner_view;
use masks::{Draw, MaskUi};
use scan_view::ScanUi;
use crate::load::{self, linear_to_srgb};
use crate::negative::{self, Kind, Look, STOCKS};
use crate::widgets::*;
use crate::keys::{self, Keymap};
use crate::{ExportOpts, save_contact_sheets, denoise, import_xmp_preset, params_for, read_params, scan, write_export, write_params};
use eframe::egui;
use egui::{Align, Align2, Color32, ColorImage, FontId, Layout, Pos2, Rect, RichText, Sense, Stroke, TextureHandle, TextureOptions, Ui, Vec2, pos2, vec2};
use image::Rgb32FImage;
use rayon::prelude::*;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, mpsc};

const PREVIEW: u32 = 1400;
/// Smaller copy rendered while a slider is being dragged, so dragging stays smooth (about 4× faster).
const DRAFT: u32 = 700;
const THUMB: u32 = 320;
/// Develop and Negative's settings panel. 360 px gives slider tracks about 175 px: at 320 a pixel was 0.075 EV.
const RIGHT_W: f32 = 360.0;
/// Thumbnail textures kept in memory (about 270 KB each); the grid only shows a few dozen at a time.
const THUMB_KEEP: usize = 600;
/// Undo steps kept per photo.
const HISTORY_MAX: usize = 200;
/// The thumbnail cache on disk is trimmed to this at start-up (about 50,000 thumbnails).
const THUMB_CACHE_MAX: u64 = 1 << 30;

#[derive(PartialEq, Clone, Copy)]
enum Module {
    Library,
    /// Bringing film in: strip scans, camera scanning, the whole roll.
    Scan,
    Cull,
    Develop,
    Negative,
}

/// What a click or drag on the photo does in Develop.
#[derive(PartialEq, Clone, Copy)]
enum Tool {
    None,
    Crop,
    Heal,
    Mask,
    Sample,
    /// Targeted adjustment: drag up or down on the photo to change the curve or mixer for the colour under the pointer.
    Target,
    /// Place a colour chart on the photo to build a camera or scanner profile.
    Chart,
}

/// The chart calibration tool: which chart, where its corner patches are (frame fractions), and the last fit.
struct ChartUi {
    target: crate::calib::Target,
    q: [[f32; 2]; 4],
    grab: Option<usize>,
    name: String,
    fit: Option<Result<crate::calib::Fit, String>>,
    /// A build is running on a worker thread.
    busy: bool,
}

impl ChartUi {
    fn new() -> Self {
        ChartUi { target: crate::calib::colorchecker(), q: [[0.3, 0.35], [0.7, 0.35], [0.7, 0.65], [0.3, 0.65]], grab: None, name: String::new(), fit: None, busy: false }
    }
}

/// What the Library needs to know about a photo's sidecar, cached per folder.
#[derive(Clone, Copy, Default)]
struct Meta {
    edited: bool,
    neg: bool,
    rating: u8,
    flag: i8,
    label: u8,
    gps: Option<crate::geotag::Location>,
}

impl Meta {
    fn of(p: &Params) -> Self {
        Meta { edited: p.is_edited(), neg: p.neg.enabled, rating: p.rating, flag: p.flag, label: p.label, gps: p.gps }
    }
}

/// Lightroom's colour label colours: red, yellow, green, blue, purple.
const LABEL_COLORS: [Color32; 5] = [
    Color32::from_rgb(0xE5, 0x48, 0x4D),
    Color32::from_rgb(0xF5, 0xD9, 0x0A),
    Color32::from_rgb(0x46, 0xA7, 0x58),
    Color32::from_rgb(0x3E, 0x63, 0xDD),
    Color32::from_rgb(0x8E, 0x4E, 0xC6),
];

/// One photo ready for culling: the picture, where it is in focus, and what the sensor recorded.
struct CullImg {
    tex: TextureHandle,
    focus: TextureHandle,
    bins: [[f32; 128]; 3],
    /// Clipped share per channel, in percent; from the raw data when `raw`.
    clipped: [f32; 3],
    raw: bool,
}

/// Pixels for a `CullImg`, made off the UI thread.
struct CullData {
    img: ColorImage,
    focus: ColorImage,
    sharp: u8,
    bins: [[f32; 128]; 3],
    clipped: [f32; 3],
    raw: bool,
}

#[derive(Default)]
struct CullState {
    cache: std::collections::HashMap<PathBuf, CullImg>,
    pending: std::collections::HashSet<PathBuf>,
    /// Frames near the selection. A queued culling job for any other frame is skipped, so stepping fast
    /// through a card never piles up full RAW reads.
    wanted: Arc<std::sync::Mutex<std::collections::HashSet<PathBuf>>>,
    compare: bool,
    focus: bool,
    /// What the last key did ("★★★", "Reject") and when, shown large on the photo for a moment.
    flash: Option<(String, std::time::Instant)>,
    /// Frames that could not be read: shown as such, never retried every frame.
    failed: std::collections::HashSet<PathBuf>,
    /// Sharpness scores (0–100) found so far, from culling or a background scan of the folder.
    sharp: std::collections::HashMap<PathBuf, u8>,
    /// Frames being scored in the background, and frames that couldn't be.
    scoring: std::collections::HashSet<PathBuf>,
    unscored: std::collections::HashSet<PathBuf>,
    /// Arrow keys step over frames scoring below `soft_below` (unset: `SOFT_BELOW`).
    skip_soft: bool,
    soft_below: Option<f32>,
    /// Bursts waiting for their scores before the sharpest of each is picked.
    pick_groups: Option<Vec<Vec<PathBuf>>>,
    /// The bursts last used by Pick the sharpest, so the panel can say where a frame ranks in its burst.
    groups: Vec<Vec<PathBuf>>,
    /// Flags as they were before the last Pick the sharpest, so one undo puts them all back.
    /// Cleared by any other flag or rating change.
    burst_undo: Option<Vec<(PathBuf, i8)>>,
}

/// The soft-frame threshold until you set one.
const SOFT_BELOW: f32 = 35.0;

impl CullState {
    fn soft_below(&self) -> f32 {
        self.soft_below.unwrap_or(SOFT_BELOW)
    }
}

/// Full decodes run one at a time: holding an arrow key would otherwise start one per frame passed, each
/// several hundred MB for a large RAW.
static DECODE: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// 1:1 view: the visible part rendered at full resolution.
struct Zoom {
    /// Centre of the view, as a fraction of the output.
    center: [f32; 2],
    /// Screen pixels per photo pixel (1 = 100%). Set from `from_fit` on the first frame when zooming in from Fit.
    scale: f32,
    from_fit: Option<f32>,
    /// Keep the photo point at `center` under this screen position (the pointer when zooming with wheel or pinch).
    anchor: Option<Pos2>,
    tex: Option<TextureHandle>,
    /// What `tex` shows: settings, window (x, y, w, h in output pixels) and the scale it was rendered at (at most 1).
    shown: Option<(Params, [u32; 4], f32)>,
    /// A render is running in the background.
    busy: bool,
    /// When the view last moved; the sharp render waits until it settles.
    moved: f64,
}

/// Wheel, pinch and trackpad input over `area`: (zoom factor, pan in points). A mouse wheel zooms;
/// two fingers on a trackpad pan, and pinching (or Ctrl/Cmd + scrolling) zooms.
impl Zoom {
    fn at(center: [f32; 2], scale: f32, anchor: Option<Pos2>) -> Zoom {
        Zoom { center, scale, from_fit: None, anchor, tex: None, shown: None, busy: false, moved: 0.0 }
    }
}

fn view_gestures(ui: &Ui, area: Rect) -> (f32, Vec2, Option<Pos2>) {
    let Some(pos) = ui.input(|i| i.pointer.hover_pos()).filter(|p| area.contains(*p)) else { return (1.0, Vec2::ZERO, None) };
    ui.input(|i| {
        use egui::{MouseWheelSource, MouseWheelUnit};
        let mut zoom = i.zoom_delta();
        let mut pan = Vec2::ZERO;
        for e in &i.events {
            if let egui::Event::MouseWheel { unit, delta, source, modifiers, .. } = e {
                if modifiers.ctrl || modifiers.command {
                    continue; // already in zoom_delta
                }
                let wheel = match source {
                    MouseWheelSource::Wheel => true,
                    MouseWheelSource::Unknown => *unit != MouseWheelUnit::Point,
                    _ => false,
                };
                let steps = match unit { MouseWheelUnit::Point => delta.y / 40.0, MouseWheelUnit::Line => delta.y, MouseWheelUnit::Page => delta.y * 4.0 };
                if wheel {
                    zoom *= 1.2f32.powf(steps);
                } else {
                    pan += if *unit == MouseWheelUnit::Point { *delta } else { *delta * 40.0 };
                }
            }
        }
        (zoom, pan, Some(pos))
    })
}

#[derive(PartialEq, Clone, Copy)]
enum View {
    After,
    Before,
    Split,
    /// Before and after on one photo, divided by a line you drag.
    Wipe,
}

enum Msg {
    /// Folder generation (so thumbs of a folder you left are dropped), photo, picture, and its sidecar summary.
    Thumb(usize, PathBuf, ColorImage, Option<Meta>),
    Loaded(PathBuf, Result<Box<Opened>, String>),
    /// A preview render finished on the render thread.
    Rendered(Box<RenderOut>),
    /// A preview render panicked: the busy flag is cleared so the next change renders again.
    RenderFailed(String),
    /// The looks panel's thumbnails, for the photo and presets of this generation.
    Looks(u64, Vec<ColorImage>),
    Status(String),
    /// A chart profile was fitted off the UI thread: photo generation, profile name, result.
    ChartFit(usize, String, Result<crate::calib::Fit, String>),
    /// A culling view: the data, or None when it could not be read. A frame skipped because you stepped past
    /// it sends nothing but `skipped`, so it is tried again when you come back.
    Cull(PathBuf, Option<CullData>, bool),
    Denoised(PathBuf, Result<Vec<f32>, String>),
    /// Search details for a folder generation.
    Indexed(usize, Vec<(PathBuf, crate::library::Entry)>),
    /// A collection's photos, found (by name).
    Collection(String, Vec<PathBuf>),
    /// Infrared cleaning finished: the photo, the strength, the cleaned source (None: the scan has no infrared).
    IrCleaned(PathBuf, f32, Option<Arc<Rgb32FImage>>),
    AiInstalled(Result<(), String>),
    /// A 1:1 window finished rendering: the settings and window it shows.
    Zoomed(Params, [u32; 4], f32, ColorImage),
    /// A panorama was written (or failed).
    Pano(Result<PathBuf, String>),
    /// An import finished: the files copied, and any errors.
    Imported(Vec<PathBuf>, Vec<String>),
    /// HDR merges finished: the files written (or the first error).
    Hdr(Result<Vec<PathBuf>, String>),
    /// A focus stack finished: the file written.
    Stacked(Result<PathBuf, String>),
    /// Burst and duplicate groups found for a folder (its generation and photo count).
    Bursts((usize, usize), Vec<Vec<PathBuf>>),
    /// A frame's sharpness score from the background scan (None: it couldn't be read).
    Sharp(PathBuf, Option<u8>),
    /// Bursts found for Pick the sharpest of each burst.
    PickBursts(Vec<Vec<PathBuf>>),
    /// An edit copy was written and its program started (the copy and the program's name).
    EditOut(Result<(PathBuf, String), String>),
    /// A GPX track read, with the photos' capture times, ready for the geotag window.
    Geo(Result<GeoDlg, String>),
    /// A batch rename finished: what moved where.
    Renamed(Result<Vec<(PathBuf, PathBuf)>, String>),
    /// Settings synced to these frames (with their new summaries), and the change itself, for the open photo.
    Synced(Vec<(PathBuf, Meta)>, Arc<dyn Fn(&Params) -> Params + Send + Sync>),
    /// What other programs changed in the folder while the window was in the background.
    Away(Box<disk::Away>),
}

/// A drag with the heal tool: painting a new stroke, or moving a spot's source (with the grab offset).
#[derive(Clone, Copy)]
enum HealDrag {
    Paint(usize),
    Source(usize, [f32; 2]),
}

/// The batch rename window: which photos, the pattern, and a preview of the first few new names.
struct RenameDlg {
    files: Vec<PathBuf>,
    pattern: String,
    roll: String,
    preview: Vec<(String, String)>,
    previewed: (String, String),
}

/// The geotag window: a GPX track, the photos to place (with their camera-clock capture times) and the camera
/// clock's offset from UTC in minutes.
struct GeoDlg {
    name: String,
    track: Vec<crate::geotag::Point>,
    files: Vec<(PathBuf, Option<i64>)>,
    offset: i32,
}

/// A photo read on the loader thread, with its preview sizes already made, so opening doesn't stall the UI.
/// The pictures are shared, so a copy of this costs nothing.
#[derive(Clone)]
pub(crate) struct Opened {
    full: Arc<Rgb32FImage>,
    delta: Option<Arc<Vec<f32>>>,
    preview: Arc<Rgb32FImage>,
    draft: Arc<Rgb32FImage>,
    before: Arc<ColorImage>,
    auto_base: [f32; 3],
    /// The camera's tone curve for a RAW (empty for other files).
    cam: Vec<[f32; 2]>,
    /// The preview's render stages, already made with the photo's saved settings when it was read ahead: its
    /// first picture is then a matter of showing them.
    warm: Option<Arc<Mutex<develop::Cache>>>,
    /// A JPEG that ends in the middle of its picture.
    short: bool,
}

impl Opened {
    /// Decode `path` and make everything opening it needs (all but a finished AI denoise, which depends on the
    /// photo's settings).
    pub(crate) fn read(path: &Path) -> Result<Opened, String> {
        // The camera's JPEG (for its tone curve) is read while the RAW decodes.
        let raw_photo = load::is_raw_photo(path);
        let (r, jpg) = rayon::join(|| load::load(path), || if raw_photo { load::camera_jpeg_lumas(path) } else { None });
        let full = r?;
        let preview = load::fit(&full, PREVIEW);
        let draft = load::fit(&preview, DRAFT);
        let cam = load::camera_curve_from(&full, jpg);
        // "Before" is the photo as the camera rendered it: with its tone curve, without edits.
        let mut shown = preview.clone();
        develop::apply_cam_curve(&mut shown, &cam);
        let before = to_color_image(&encode(&shown));
        let auto_base = negative::auto_base(&preview);
        Ok(Opened { full: Arc::new(full), delta: None, preview: Arc::new(preview), draft: Arc::new(draft), before: Arc::new(before), auto_base, cam, warm: None, short: load::cut_short(path) })
    }

    /// The settings `path` opens with: its saved edits, and for a RAW opened the first time its camera's curve.
    fn first_settings(&self, path: &Path) -> Params {
        self.with_cam_curve(params_for(path))
    }

    /// `p` as the photo opens with it: a RAW that has no camera curve yet gets the one measured from it.
    pub(crate) fn with_cam_curve(&self, mut p: Params) -> Params {
        if crate::wants_cam_curve(&p) && !self.cam.is_empty() {
            p.cam_curve = self.cam.clone();
        }
        p
    }

    /// The photo's first picture as the app makes it, for the benchmark.
    #[cfg(test)]
    pub(crate) fn first_picture(&self, p: &Params) -> RenderOut {
        let fresh = Arc::new(Mutex::new(develop::Cache::default()));
        let cache = self.warm.as_ref().unwrap_or(&fresh);
        render_preview(&self.preview, self.full.width(), p, None, false, 0, None, false, &mut cache.lock().unwrap())
    }

    /// Render the preview with `p` and keep the stages, for a photo read ahead. Whatever the settings turn out
    /// to be when it is opened, the stages they still match are used and the rest is made then.
    pub(crate) fn warm_up(&mut self, p: &Params) {
        let mut cache = develop::Cache::default();
        develop::render_cached(&self.preview, &Params { border: Default::default(), ..p.clone() }, self.preview.width() as f32 / self.full.width() as f32, None, &mut cache);
        self.warm = Some(Arc::new(Mutex::new(cache)));
    }

    /// Memory held, in bytes.
    fn bytes(&self) -> usize {
        let warm = self.warm.as_ref().and_then(|w| Some(w.try_lock().ok()?.bytes())).unwrap_or(0);
        (self.full.as_raw().len() + self.preview.as_raw().len() + self.draft.as_raw().len() + self.before.pixels.len()) * 4 + warm
    }

    /// For the benchmark's output check.
    #[cfg(test)]
    pub(crate) fn check(&self) -> Vec<f32> {
        let px = self.before.pixels.iter().flat_map(|c| [c.r() as f32, c.g() as f32, c.b() as f32]);
        self.full.as_raw().iter().copied().chain(self.preview.as_raw().iter().copied()).chain(self.draft.as_raw().iter().copied()).chain(px).chain(self.auto_base).chain(self.cam.iter().flatten().copied()).collect()
    }
}

/// When a file was last written and how long it is: what tells it from the one a kept photo was read from.
pub(crate) type Stamp = (Option<std::time::SystemTime>, u64);

pub(crate) fn stamp(path: &Path) -> Option<Stamp> {
    let real = load::copy_of(path);
    let m = std::fs::metadata(real.as_deref().unwrap_or(path)).ok()?;
    Some((m.modified().ok(), m.len()))
}

/// Most memory for photos kept decoded besides the one on screen: seven 12 MP photos, three of 24 MP, one of
/// 45 or 61 MP. A photo that alone takes more is not kept, nor read ahead.
const KEPT_BYTES: usize = 1 << 30;
/// Most photos kept, however small they are: a hundred scans for the web filled the gigabyte with pictures nobody
/// goes that far back for.
const KEPT_MOST: usize = 12;

/// Photos kept decoded, newest first: the ones opened lately, and the next one in the folder, read while the
/// one on screen is looked at. Opening one of them takes no decode. Decoding is most of the time it takes to
/// open a photo, and a file decodes no faster than it does, so the only way past that is not to wait for it.
#[derive(Default)]
pub(crate) struct Kept {
    items: Vec<(PathBuf, Stamp, Opened)>,
}

impl Kept {
    fn has(&self, path: &Path, stamp: Stamp) -> bool {
        self.items.iter().any(|(p, s, _)| p == path && *s == stamp)
    }

    /// The kept photo read from `path` as it is now on disk (and it becomes the newest).
    pub(crate) fn get(&mut self, path: &Path, stamp: Stamp) -> Option<Opened> {
        let i = self.items.iter().position(|(p, ..)| p == path)?;
        let it = self.items.remove(i);
        if it.1 != stamp {
            return None; // the file changed since: forget the old picture
        }
        let mut it = it;
        // The stages made ahead go to whoever opens the photo: they become its live ones.
        let o = Opened { warm: it.2.warm.take(), ..it.2.clone() };
        self.items.insert(0, it);
        Some(o)
    }

    /// Keep `o` as the newest. `on_screen` is held by the app anyway, so it costs nothing here and always stays;
    /// of the rest, the longest unused go until what is left fits.
    pub(crate) fn put(&mut self, path: PathBuf, stamp: Stamp, o: Opened, on_screen: Option<&Path>) {
        self.put_within(path, stamp, o, on_screen, KEPT_BYTES);
    }

    fn put_within(&mut self, path: PathBuf, stamp: Stamp, o: Opened, on_screen: Option<&Path>, most: usize) {
        self.items.retain(|(p, ..)| *p != path);
        self.items.insert(0, (path, stamp, Opened { delta: None, ..o }));
        let (mut held, mut n) = (0, 0);
        self.items.retain(|(p, _, o)| {
            if Some(p.as_path()) == on_screen {
                return true;
            }
            let fits = held + o.bytes() <= most && n < KEPT_MOST;
            if fits {
                held += o.bytes();
                n += 1;
            }
            fits
        });
    }
}

/// Settings, clipping view, draft, proof, mask overlay, and which source image (the cleaned or denoised one
/// replaces it in place, so a render of the old one must not count).
type RenderKey = (Params, bool, bool, usize, Option<usize>, usize, u8, bool);

/// What the render thread hands back for the preview.
pub(crate) struct RenderOut {
    /// Which photo this is for (see `App::photo_gen`) and the settings it shows.
    generation: usize,
    key: RenderKey,
    /// For the screen (its colour profile applied), and plain sRGB for colour readouts: the same pixels, held
    /// once, when the screen is sRGB.
    image: Arc<ColorImage>,
    srgb: Arc<ColorImage>,
    bins: [[f32; 128]; 3],
    scopes: crate::scopes::Scopes,
    view_map: [f32; 8],
    photo_wh: [f32; 2],
    tex_scale: f32,
}

struct Photo {
    /// What renders use: `orig` with AI denoise applied at `nr_applied` strength.
    full: Arc<Rgb32FImage>,
    orig: Arc<Rgb32FImage>,
    /// AI denoise result as a difference from `orig`, once computed.
    delta: Option<Arc<Vec<f32>>>,
    nr_applied: f32,
    /// Infrared-cleaned `orig` and the strength it was cleaned at; whether the scan has infrared (None = not
    /// looked yet), a clean running, and the strength `full` was built with.
    ir_base: Option<(f32, Arc<Rgb32FImage>)>,
    has_ir: Option<bool>,
    ir_busy: bool,
    ir_applied: f32,
    preview: Arc<Rgb32FImage>,
    draft: Arc<Rgb32FImage>,
    auto_base: [f32; 3],
}

pub struct App {
    module: Module,
    /// The tab shown last frame, so a status line from one tab doesn't follow you into the next.
    shown_module: Module,
    /// Search details per photo (built in the background the first time a search is typed in a folder), the
    /// folder generation they belong to, and whether a build is running.
    search: std::collections::HashMap<PathBuf, crate::library::Entry>,
    search_gen: usize,
    search_busy: bool,
    /// Collections, the one open (shown instead of a folder), a new one being named (with its files), and the
    /// keyword being typed.
    collections: Vec<crate::library::Collection>,
    collection: Option<String>,
    new_coll: Option<(String, Vec<PathBuf>)>,
    kw_text: String,
    /// Roll notes of the open folder (see `roll`), and which folder they were read from.
    roll: crate::roll::Roll,
    roll_dir: Option<PathBuf>,
    folder: Option<PathBuf>,
    files: Vec<PathBuf>,
    /// Thumbnail textures, at most THUMB_KEEP; the rest are reloaded from the disk cache when they come into view.
    thumbs: std::collections::HashMap<PathBuf, TextureHandle>,
    /// When each thumbnail was last drawn (frame number), and the ones wanted but not loaded.
    thumb_used: std::cell::RefCell<std::collections::HashMap<PathBuf, u64>>,
    thumb_want: std::cell::RefCell<Vec<PathBuf>>,
    thumb_pending: std::collections::HashSet<PathBuf>,
    /// Photos whose thumbnail was made at least once in this folder (for the progress bar).
    thumb_ready: std::collections::HashSet<PathBuf>,
    frame: u64,
    thumb_gen: Arc<std::sync::atomic::AtomicUsize>,
    /// Bumped by every `select`: a load still queued for an earlier frame is dropped before decoding.
    load_gen: Arc<std::sync::atomic::AtomicUsize>,
    /// Photos kept decoded; the photo whose neighbour was last read ahead; whether the last step went back.
    kept: Arc<Mutex<Kept>>,
    ahead_of: Option<PathBuf>,
    stepped_back: bool,
    /// Counts what the looks panel's thumbnails were made for, and whether they are being made.
    looks_gen: u64,
    looks_busy: bool,
    /// Why the open frame could not be opened, shown in place of the photo.
    open_error: Option<String>,
    /// Edited / film scan / rating / flag of each photo with a sidecar. Read once per folder, not every frame.
    meta: std::collections::HashMap<PathBuf, Meta>,
    /// 0 all, 1 = 1 star or more, 2 = 3 stars or more, 3 = picks only. Rejects are hidden except under "All".
    lib_rating: usize,
    subdirs: Vec<PathBuf>,
    thumb_size: f32,
    lib_sel: Option<PathBuf>,
    lib_query: String,
    lib_filter: [bool; 4], // RAW, JPEG, TIFF, Other
    /// Library status filter: 0 all, 1 edited, 2 film scans, 3 rejects.
    lib_status: usize,
    /// Library: show bursts and duplicates as one thumbnail. `bursts` are the groups found for `bursts_key`
    /// (folder generation, photo count), `burst_open` the groups shown expanded (by their first photo).
    stack_bursts: bool,
    bursts: Vec<Vec<PathBuf>>,
    burst_of: std::collections::HashMap<PathBuf, usize>,
    burst_open: std::collections::HashSet<PathBuf>,
    bursts_key: Option<(usize, usize)>,
    current: Option<PathBuf>,
    photo: Option<Photo>,
    loading: bool,
    params: Params,
    prev_params: Option<Params>,
    rendered: Option<RenderKey>,
    /// The stages of the last preview, draft and 1:1 window renders (`develop::Cache`), so the next render
    /// redoes only what the change touches. Each is used by one render thread at a time.
    caches: [Arc<Mutex<develop::Cache>>; 3],
    /// A preview render is running on the render thread (only one at a time; the newest settings go next).
    render_busy: bool,
    /// Counts photos opened, so a render of the previous photo that finishes late is dropped.
    photo_gen: usize,
    tex_scale: f32,
    tex: Option<TextureHandle>,
    before_tex: Option<TextureHandle>,
    last_rgb: Option<Arc<ColorImage>>,
    hover_rgb: Option<[u8; 3]>,
    shown_w: f32,
    bins: [[f32; 128]; 3],
    /// Above the histogram: 0 histogram, 1 waveform, 2 RGB parade, 3 vectorscope.
    scope: usize,
    scopes: crate::scopes::Scopes,
    /// The scope image on screen, and whether a newer render is waiting to replace it.
    scope_tex: Option<(usize, TextureHandle)>,
    scope_dirty: bool,
    /// Double-click a scope to make it taller (and again to shrink it).
    scope_tall: bool,
    /// Negative's darkroom views on the preview: 0 off, 1 test strip, 2 ring-around.
    darkroom: u8,
    clip_view: bool,
    history: Vec<Params>,
    hist_pos: usize,
    copied: Option<Params>,
    view: View,
    holding_before: bool,
    picking_base: bool,
    /// Picking neutral greys on a negative (Negative's Balance).
    picking_greys: bool,
    status: String,
    presets: Vec<(String, Params)>,
    /// The Library panel's camera details: the photo they are for, read once when it is selected.
    info_shot: Option<(PathBuf, Option<crate::lens::Shot>)>,
    /// The first this many presets are built in (they change only what they set); the rest are the user's.
    builtin_presets: usize,
    preset_tex: Vec<TextureHandle>,
    last_preset: Option<usize>,
    /// Preset Amount: the settings before the preset, what the preset gave at 100%, and the amount (0–200).
    preset_mix: Option<(Params, Params)>,
    preset_amt: f32,
    preset_name: String,
    stock_query: String,
    /// Your own film stock profiles, and the name for the next one saved.
    my_stocks: Vec<(PathBuf, negative::CustomStock)>,
    my_stock_name: String,
    /// Paper preview (soft proof): 0 off, else an index into output::PROOF_PAPERS + 1.
    proof: usize,
    stock_tab: usize,
    mixer_tab: usize,
    open: [bool; 15],
    zoom: Option<Zoom>,
    curve_chan: usize,
    curve_grab: Option<usize>,
    /// The tone curve in its own large window.
    curve_big: bool,
    /// Colour sample points pinned on the photo (fractions of the photo without its border), for this session.
    samples: Vec<[f32; 2]>,
    /// Targeted adjustment: 0 tone curve, 1 hue, 2 saturation, 3 luminance; and what the current drag picked.
    target_mode: usize,
    target_hit: Option<develop::Target>,
    rename_dlg: Option<RenameDlg>,
    /// Which groups Paste and Sync copy (develop::PASTE_GROUPS), and the dialog to choose them: Some(false) to
    /// paste here, Some(true) to sync to the folder.
    paste_groups: Vec<bool>,
    paste_dlg: Option<bool>,
    /// Import from a card: the dialog (source folder, settings, the plan for that source), and whether it runs.
    import_dlg: Option<ImportDlg>,
    import_busy: bool,
    geo_dlg: Option<GeoDlg>,
    mask_ui: MaskUi,
    tool: Tool,
    chart: ChartUi,
    /// Saved camera and scanner profiles (Calibration).
    profiles: Vec<crate::calib::ColorProfile>,
    /// DNG camera profiles found for the open photo's camera, and which photo they were looked up for.
    dcps: (Option<PathBuf>, Vec<PathBuf>),
    crop_grab: Option<usize>,
    crop_aspect: usize,
    /// Crop guide drawn over the frame (an index into CROP_GUIDES), cycled with O.
    crop_guide: usize,
    /// The Custom ratio's width and height, and whether a fixed ratio is turned to portrait.
    crop_custom: [f32; 2],
    /// Swap the ratio's sides (Shift+X).
    crop_portrait: bool,
    /// Straighten: drag a line along something that should be level or upright.
    straighten: bool,
    straighten_line: Option<(Pos2, Pos2)>,
    /// Guided Upright: drawing guides, and the guides drawn so far (source pixels of the preview, quarter-turned;
    /// true = should be upright).
    guided: bool,
    guides: Vec<([f32; 4], bool)>,
    spot_size: f32,
    /// Heal tool: new strokes clone instead of heal; the spot being edited; what a drag is doing.
    /// 0 heal, 1 clone, 2 content-aware fill, 3 red eye.
    heal_mode: usize,
    spot_sel: Option<usize>,
    heal_drag: Option<HealDrag>,
    /// Canvas w/h, photo offset on it, uncropped frame w/h and the crop's offset in it (render pixels).
    view_map: [f32; 8],
    photo_wh: [f32; 2],
    export: ExportOpts,
    /// "Edit in…" programs, and the edit copies handed to them (with the time they were last changed), watched so
    /// a save there refreshes the thumbnail.
    editors: Vec<crate::editors::Editor>,
    edit_watch: Vec<(PathBuf, Option<std::time::SystemTime>)>,
    edit_watch_at: f64,
    /// Some(false) = export this photo, Some(true) = export the folder.
    export_dialog: Option<bool>,
    keymap: Keymap,
    keys_open: bool,
    /// Roll notes opened for editing outside Roll sheet (they show as one summary line otherwise).
    roll_open: bool,
    keys_query: String,
    settings_open: bool,
    /// Screen profile and printer proofing settings, and the loaded printer profile.
    colour: crate::colour::Settings,
    printer: Option<Arc<crate::colour::Proof>>,
    /// Shortcut being set in the editor: waiting for a key.
    binding: Option<&'static str>,
    picking_wb: bool,
    /// The filmstrip thumbnail needs the next full render.
    thumb_due: bool,
    lens_query: String,
    /// Library multi-selection (Ctrl/Cmd-click, Shift-click), for panoramas.
    lib_multi: Vec<PathBuf>,
    pano_busy: bool,
    /// Panoramas: fill the edges by stretching (boundary warp) instead of cropping.
    pano_warp: bool,
    /// Photos picked in the library for "Export selected" (empty = the whole folder).
    export_sel: Vec<PathBuf>,
    /// Which one-click sets (Instagram, Story, Portfolio) to make.
    export_sets: [bool; 3],
    /// Saved export presets, and the name being typed to save one.
    export_presets: Vec<crate::ExportPreset>,
    export_preset_name: String,
    /// The photographer's details (Settings › Your details), written into exports.
    rights: crate::output::Rights,
    /// The Library's title and caption fields, and which photo they belong to.
    info_text: (Option<PathBuf>, String, String),
    /// Folder watch: pick up new files, open them, give them the current settings.
    watch: bool,
    watch_open: bool,
    watch_apply: bool,
    watch_at: f64,
    watch_sizes: std::collections::HashMap<PathBuf, u64>,
    /// Before/after split: where the divider is (0..1 across the photo).
    wipe: f32,
    wipe_tex: Option<(Params, TextureHandle)>,
    cull: CullState,
    scan: ScanUi,
    ai_busy: bool,
    tx: mpsc::Sender<Msg>,
    rx: mpsc::Receiver<Msg>,
    disk: disk::DiskUi,
}

pub fn run(start: Option<PathBuf>) -> eframe::Result {
    let opts = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default().with_inner_size([1440.0, 900.0]).with_min_inner_size([1100.0, 640.0]).with_title("ferrotype").with_icon(app_icon()),
        ..Default::default()
    };
    let _saved = crate::saver::AtExit;
    crate::gpu::warm_up();
    std::thread::spawn(|| {
        if let Some(d) = crate::keys::dirs_cache() {
            crate::keys::trim_cache(&d.join("thumbs"), THUMB_CACHE_MAX);
        }
    });
    eframe::run_native("Ferrotype", opts, Box::new(move |cc| {
        install_style(&cc.egui_ctx);
        crate::saver::set_window(&cc.egui_ctx);
        let mut app = App::new();
        crate::colour::set_screen(&app.colour.screen);
        if !app.colour.printer.is_empty() {
            app.load_printer();
        }
        if let Some(p) = start {
            app.open_path(&cc.egui_ctx, &p);
        }
        Ok(Box::new(app))
    }))
}

/// The window and taskbar icon: the brand's light tile (assets/brand/icon.svg rendered to 256 px).
fn app_icon() -> std::sync::Arc<egui::IconData> {
    let img = image::load_from_memory(include_bytes!("../assets/brand/png/ferrotype-256.png")).map(|i| i.to_rgba8());
    std::sync::Arc::new(match img {
        Ok(i) => egui::IconData { width: i.width(), height: i.height(), rgba: i.into_raw() },
        Err(_) => egui::IconData::default(),
    })
}

/// Run a background job's work, turning a panic into an error, so the job still reports back: a panic used to
/// leave its busy flag set (a preview that never updated again, panorama, HDR and focus stack greyed out) until
/// the app was restarted.
pub(crate) fn caught<T>(f: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)).unwrap_or_else(|e| Err(format!("it stopped unexpectedly ({})", panic_text(&*e))))
}

pub(crate) fn panic_text(e: &(dyn std::any::Any + Send)) -> String {
    e.downcast_ref::<&str>().map(|s| s.to_string()).or_else(|| e.downcast_ref::<String>().cloned()).unwrap_or_else(|| "internal error".into())
}

/// A status message that reports something going wrong.
fn status_is_error(s: &str) -> bool {
    let l = s.to_lowercase();
    ["fail", "could not", "couldn't", "can't", "cannot", "error", "not saved", "stopped unexpectedly", "damaged", "cut short"].iter().any(|w| l.contains(w))
}

fn user_preset_dir() -> Option<PathBuf> {
    Some(crate::keys::dirs_config()?.join("presets"))
}

/// The preview as shown: the photo rendered, the mask overlay and clipping marks, the border, the paper proof.
/// Runs on the render thread; `key` and `generation` are filled in by the caller. `cache` holds the stages of
/// the last render of `src`, so only what the change since then touches is redone. `scopes` = the waveform,
/// parade or vectorscope is on screen (the histogram is always made).
#[allow(clippy::too_many_arguments)]
pub(crate) fn render_preview(src: &Arc<Rgb32FImage>, full_w: u32, shown: &Params, overlay: Option<usize>, clip_view: bool, proof: usize, printer: Option<Arc<crate::colour::Proof>>, scopes: bool, cache: &mut develop::Cache) -> RenderOut {
    let tex_scale = src.width() as f32 / full_w as f32;
    // Histogram from the photo alone; the border is added afterwards so it does not skew it.
    let out = develop::render_cached(src, &Params { border: Default::default(), ..shown.clone() }, tex_scale, None, cache);
    let (w, h) = out.dimensions();
    let (cw, ch, ox, oy, _) = develop::border_layout(w, h, &shown.border);
    let (fw, fh, fox, foy) = develop::frame_of(shown, w as usize, h as usize);
    let bins = histogram_bins(out);
    let scopes = if scopes { crate::scopes::build(out) } else { Default::default() };
    // The render stays in the cache: only a view that draws on the picture takes a copy of it.
    let mut drawn: Option<Rgb32FImage> = None;
    // The selected mask in red, like Lightroom's overlay.
    if let Some(m) = overlay.and_then(|i| shown.masks.get(i)) {
        let wts = develop::mask_weights(m, shown, out, (w, h), (0, 0));
        drawn.get_or_insert_with(|| out.clone()).par_chunks_mut(3).zip(wts.par_iter()).for_each(|(px, wt)| {
            let a = wt * 0.5;
            for (k, red) in [0.95, 0.15, 0.15].into_iter().enumerate() {
                px[k] = px[k] * (1.0 - a) + red * a;
            }
        });
    }
    if clip_view {
        // Mark clipping on the photo only, so a white or black border is not flagged.
        drawn.get_or_insert_with(|| out.clone()).par_chunks_mut(3).for_each(|p| {
            if p.iter().any(|v| *v >= 254.5 / 255.0) {
                p.copy_from_slice(&[1.0, 0.16, 0.16]);
            } else if p.iter().all(|v| *v < 0.5 / 255.0) {
                p.copy_from_slice(&[0.16, 0.35, 1.0]);
            }
        });
    }
    if (cw, ch) != (w, h) {
        drawn = Some(develop::add_border(drawn.take().unwrap_or_else(|| out.clone()), &shown.border));
    }
    // `proof` past the papers: the printer profile (+1), with the gamut warning (+2).
    let papers = crate::output::PROOF_PAPERS.len();
    if let Some(pr) = printer.filter(|_| proof > papers) {
        let img = drawn.get_or_insert_with(|| out.clone());
        // Through the printer profile; the gamut warning marks what the print can't hold in grey-blue.
        let off = (proof == papers + 2).then(|| pr.out_of_gamut(img));
        pr.apply(img);
        if let Some(off) = off {
            img.par_chunks_mut(3).zip(off.par_iter()).for_each(|(p, o)| {
                if *o {
                    p.copy_from_slice(&[0.45, 0.55, 0.75]);
                }
            });
        }
    } else if proof > 0 && proof <= papers {
        crate::output::proof(drawn.get_or_insert_with(|| out.clone()), proof - 1);
    }
    let (image, srgb) = screen_and_srgb(drawn.as_ref().unwrap_or(out));
    RenderOut {
        generation: 0,
        key: (Params::default(), false, false, 0, None, 0, 0, false),
        image,
        srgb,
        bins,
        scopes,
        view_map: [cw as f32, ch as f32, ox as f32, oy as f32, fw, fh, fox, foy],
        photo_wh: [w as f32, h as f32],
        tex_scale,
    }
}

#[cfg(test)]
impl RenderOut {
    /// The texture pixels and the histogram, for the benchmark's output check.
    pub(crate) fn check(&self) -> Vec<f32> {
        self.image.as_raw().iter().chain(self.srgb.as_raw()).map(|v| *v as f32).chain(self.bins.iter().flatten().copied()).collect()
    }
}

/// Negative's darkroom views on the preview: a test strip (five bands of print exposure, 1 stop apart at the
/// ends) or a ring-around (a 3×3 grid of filtration and exposure changes around the frame as it is). Each part
/// renders from a smaller copy, so the whole view costs about as much as one normal render.
fn render_darkroom(src: &Rgb32FImage, full_w: u32, shown: &Params, view: u8) -> RenderOut {
    let p = Params { border: Default::default(), ..shown.clone() };
    let long = src.width().max(src.height());
    let (out, tex_scale) = if view == 1 {
        let small = load::fit(src, (long / 2).max(64));
        let ts = small.width() as f32 / full_w as f32;
        let bands: Vec<Rgb32FImage> = (0..5).map(|b| develop::render(&small, &Params { neg: negative::strip_variant(&p.neg, b), ..p.clone() }, ts)).collect();
        let (w, h) = bands[0].dimensions();
        (Rgb32FImage::from_fn(w, h, |x, y| *bands[(x as usize * 5 / w as usize).min(4)].get_pixel(x, y)), ts)
    } else {
        let small = load::fit(src, (long / 3).max(48));
        let ts = small.width() as f32 / full_w as f32;
        let cells: Vec<Rgb32FImage> = (0..9).map(|c| develop::render(&small, &Params { neg: negative::ring_variant(&p.neg, c), ..p.clone() }, ts)).collect();
        let (w, h) = cells[0].dimensions();
        let g = RING_GAP;
        let mut out = Rgb32FImage::from_pixel(3 * w + 2 * g, 3 * h + 2 * g, image::Rgb([0.08, 0.08, 0.086]));
        for (c, img) in cells.iter().enumerate() {
            let (ox, oy) = ((c as u32 % 3) * (w + g), (c as u32 / 3) * (h + g));
            for (x, y, px) in img.enumerate_pixels() {
                out.put_pixel(ox + x, oy + y, *px);
            }
        }
        (out, ts)
    };
    let (w, h) = out.dimensions();
    RenderOut {
        generation: 0,
        key: (Params::default(), false, false, 0, None, 0, 0, false),
        image: Arc::new(to_color_image(&out)),
        srgb: Arc::new(srgb_color_image(&out)),
        bins: histogram_bins(&out),
        scopes: crate::scopes::build(&out),
        view_map: [w as f32, h as f32, 0.0, 0.0, w as f32, h as f32, 0.0, 0.0],
        photo_wh: [w as f32, h as f32],
        tex_scale,
    }
}

/// Pixels between ring-around cells.
const RING_GAP: u32 = 6;

/// An sRGB-encoded picture as 8-bit sRGB pixels (for colour readouts). Straight to texture pixels on every
/// core: the same values as `ColorImage::from_rgb` of the rounded bytes, which made them on one.
fn srgb_color_image(img: &Rgb32FImage) -> ColorImage {
    let px: Vec<Color32> = develop::px3(img).par_iter().map(|c| Color32::from_rgb((c[0] * 255.0 + 0.5) as u8, (c[1] * 255.0 + 0.5) as u8, (c[2] * 255.0 + 0.5) as u8)).collect();
    ColorImage::new([img.width() as usize, img.height() as usize], px)
}

/// Every preset on a small copy of the photo, for the looks panel.
pub(crate) fn look_thumbs(preview: &Rgb32FImage, presets: &[(String, Params)], builtin: usize, params: &Params) -> Vec<ColorImage> {
    let small = load::fit(preview, 96);
    presets.par_iter().enumerate().map(|(i, (_, p))| to_color_image(&develop::render(&small, &preset_on(params, i < builtin, p), 0.05))).collect()
}

/// `base` with a preset applied, keeping its border: a built-in look changes only what it sets (`with_preset`); the
/// user's own presets, saved from a photo, bring all their settings.
fn preset_on(base: &Params, builtin: bool, preset: &Params) -> Params {
    let p = Params { border: base.border.clone(), ..preset.clone() };
    let mut out = if builtin { base.with_preset(&p) } else { base.with_look_of(&p) };
    out.border = base.border.clone();
    out
}

/// An sRGB-encoded picture as a texture, through the screen's colour profile when one is set.
fn to_color_image(img: &Rgb32FImage) -> ColorImage {
    if !crate::colour::screen_profile_on() {
        // An sRGB screen: the picture's own pixels, opaque.
        return srgb_color_image(img);
    }
    let bytes: Vec<u8> = img.par_iter().map(|v| (v * 255.0 + 0.5) as u8).collect();
    ColorImage::from_rgba_unmultiplied([img.width() as usize, img.height() as usize], &crate::colour::for_screen(&bytes))
}

/// `to_color_image` and `srgb_color_image` of one picture: one set of pixels for both when the screen is sRGB.
fn screen_and_srgb(img: &Rgb32FImage) -> (Arc<ColorImage>, Arc<ColorImage>) {
    let srgb = Arc::new(srgb_color_image(img));
    if crate::colour::screen_profile_on() { (Arc::new(to_color_image(img)), srgb) } else { (srgb.clone(), srgb) }
}

fn encode(img: &Rgb32FImage) -> Rgb32FImage {
    let mut o = img.clone();
    o.par_iter_mut().for_each(|v| *v = linear_to_srgb(*v));
    o
}

/// Where a texture goes to fit inside `cell`, whole and centred.
fn fit_rect(tex: &TextureHandle, cell: Rect) -> Rect {
    let s = tex.size_vec2();
    let k = (cell.width() / s.x).min(cell.height() / s.y);
    Rect::from_center_size(cell.center(), s * k)
}

/// UV rect that crops a texture to fill `aspect` (w/h), centred.
fn cover_uv(tex: &TextureHandle, aspect: f32) -> Rect {
    let s = tex.size_vec2();
    let a = s.x / s.y;
    if a > aspect {
        let w = aspect / a;
        Rect::from_min_max(pos2((1.0 - w) / 2.0, 0.0), pos2((1.0 + w) / 2.0, 1.0))
    } else {
        let h = a / aspect;
        Rect::from_min_max(pos2(0.0, (1.0 - h) / 2.0), pos2(1.0, (1.0 + h) / 2.0))
    }
}

/// Rendered thumbnails are kept in the user cache folder, keyed by the photo and its edits, so reopening a folder is instant.
fn thumb_cache(f: &Path) -> Option<PathBuf> {
    let modified = |p: &Path| std::fs::metadata(p).ok().and_then(|m| m.modified().ok());
    // `v2`: embedded colour profiles are read since; older thumbnails of tagged JPEGs (Display P3) are stale.
    let mut key = format!("v2|{}|{:?}|{:?}", f.display(), modified(load::copy_of(f).as_deref().unwrap_or(f)), modified(&crate::sidecar(f)));
    // TIFF scans: read through their colour profile, and the roll can say its untagged scans are linear.
    if f.to_string_lossy().to_ascii_lowercase().contains(".tif") {
        let data = f.parent().and_then(crate::roll::read).map(|r| r.scan_data).unwrap_or_default();
        key += &format!("|scan2|{data}");
    }
    // Made since RAWs open the way the camera was held.
    if load::is_raw_photo(f) {
        key += "|upright";
    }
    Some(crate::keys::dirs_cache()?.join("thumbs").join(format!("{}.jpg", crate::keys::cache_name(&key))))
}

/// Where the picture is sharp: the strongest edges (Laplacian of luma), marked green on a transparent layer.
fn focus_map(img: &Rgb32FImage) -> ColorImage {
    let (w, h) = (img.width() as usize, img.height() as usize);
    let l: Vec<f32> = img.chunks(3).map(|c| luma([c[0], c[1], c[2]])).collect();
    let mut e = vec![0f32; w * h];
    for y in 1..h.saturating_sub(1) {
        for x in 1..w - 1 {
            let i = y * w + x;
            e[i] = (4.0 * l[i] - l[i - 1] - l[i + 1] - l[i - w] - l[i + w]).abs();
        }
    }
    let mut sorted: Vec<f32> = e.iter().step_by(7).cloned().collect();
    sorted.sort_by(|a, b| a.total_cmp(b));
    let t = sorted.get(sorted.len() * 985 / 1000).copied().unwrap_or(1.0).max(0.06);
    let mut out = ColorImage::filled([w, h], Color32::TRANSPARENT);
    for (i, v) in e.iter().enumerate() {
        if *v >= t {
            out.pixels[i] = Color32::from_rgba_unmultiplied(60, 255, 90, 230);
        }
    }
    out
}

fn ext_of(p: &Path) -> String {
    p.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_uppercase()
}

/// Rough film-base colour for a stock's chip in the list.
fn stock_chip(s: &negative::Stock) -> Color32 {
    match s.kind {
        Kind::Color => hex(0xD3824C),
        Kind::Cine => hex(0xB8744A),
        Kind::Bw if s.id == "xp2" => hex(0xD9C7A8),
        Kind::Bw => hex(0xB7B2AA),
        Kind::Slide => hex(0x5C6E8A),
    }
}

fn stock_iso(s: &negative::Stock) -> String {
    negative::iso(s).map(|v| v.to_string()).unwrap_or_default()
}

/// A drop-down of the built-in stocks, for screens that convert but aren't Negative. True when one was picked.
fn stock_picker(ui: &mut Ui, id: &str, np: &mut negative::NegParams) -> bool {
    let st = negative::stock(&np.stock);
    let mut picked_one = false;
    ui.horizontal(|ui| {
        ui.label(RichText::new("Stock").size(12.0).color(LABEL));
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            egui::ComboBox::from_id_salt(id).selected_text(format!("{} {}", st.brand, st.name)).width(ui.available_width().min(210.0)).height(360.0).show_ui(ui, |ui| {
                for s in STOCKS {
                    if picked(ui, np.stock == s.id, format!("{} {}", s.brand, s.name)).clicked() {
                        np.stock = s.id.into();
                        np.enabled = true;
                        picked_one = true;
                    }
                }
            });
        });
    });
    picked_one
}

/// A paper grade as printed on the filter: whole grades plainly, half grades with ½.
/// Plain words for a paper grade, so the help line needs no standards numbers.
fn grade_words(g: f32) -> &'static str {
    if g < 1.25 { "is soft, for contrasty negatives" } else if g < 2.75 { "is normal contrast" } else { "is hard, for flat negatives" }
}

fn ordinal(n: usize) -> String {
    let suffix = match (n % 10, n % 100) { (_, 11..=13) => "th", (1, _) => "st", (2, _) => "nd", (3, _) => "rd", _ => "th" };
    format!("{n}{suffix}")
}

fn fmt_grade(g: f32) -> String {
    let whole = g.floor() as i32;
    if g - whole as f32 >= 0.25 { format!("{whole}\u{bd}") } else { whole.to_string() }
}

/// The line under a stock's name: what it is, how it is developed, and whether it is still made.
fn kind_label(s: &negative::Stock) -> String {
    format!("{}{}", negative::process(s), if negative::discontinued(s) { ", discontinued" } else { "" })
}

/// Human label + value for the most significant change between two settings (history list).
fn describe_change(a: &Params, b: &Params) -> (String, String) {
    let (ja, jb) = (serde_json::to_value(a).unwrap_or_default(), serde_json::to_value(b).unwrap_or_default());
    let names: &[(&str, &str)] = &[
        ("temp", "Temp"), ("tint", "Tint"), ("exposure", "Exposure"), ("contrast", "Contrast"), ("highlights", "Highlights"), ("shadows", "Shadows"),
        ("whites", "Whites"), ("blacks", "Blacks"), ("texture", "Texture"), ("clarity", "Clarity"), ("dehaze", "Dehaze"), ("vibrance", "Vibrance"),
        ("saturation", "Saturation"), ("c_hi", "Curve highlights"), ("c_li", "Curve lights"), ("c_da", "Curve darks"), ("c_sh", "Curve shadows"),
        ("hsl", "Colour mixer"), ("grade", "Colour grading"), ("g_blend", "Grading blend"), ("g_bal", "Grading balance"), ("sh_amt", "Sharpening"),
        ("sh_rad", "Sharpen radius"), ("sh_det", "Sharpen detail"), ("sh_mask", "Sharpen masking"), ("nr_lum", "Luminance NR"), ("nr_det", "NR detail"),
        ("nr_col", "Colour NR"), ("o_dist", "Distortion"), ("o_vig", "Lens vignetting"), ("o_fringe", "Defringe"), ("t_vert", "Vertical"), ("t_hor", "Horizontal"),
        ("t_rot", "Rotate"), ("t_scale", "Scale"), ("flip_h", "Flip"), ("crop", "Crop"), ("vig", "Vignette"), ("vig_mid", "Vignette midpoint"),
        ("vig_round", "Vignette roundness"), ("vig_fea", "Vignette feather"), ("vig_hi", "Vignette highlights"), ("gr_amt", "Grain"), ("gr_size", "Grain size"),
        ("gr_rough", "Grain roughness"), ("cal_sh", "Shadows tint"), ("cal", "Calibration"), ("neg", "Negative"), ("border", "Border"), ("spots", "Heal"), ("masks", "Masks"), ("hal_amt", "Halation"), ("hal_size", "Halation size"), ("hal_thr", "Halation threshold"), ("gr_type", "Grain type"), ("gr_color", "Grain colour"), ("hal_film", "Halation model"), ("hal_remjet", "Remjet"), ("curves", "Point curve"), ("lut", "LUT"), ("lut_amt", "LUT amount"), ("rating", "Rating"), ("flag", "Flag"),
        ("rot90", "Rotate 90°"), ("profile", "Profile"), ("label", "Label"), ("ai_nr", "AI denoise"), ("ir_clean", "Infrared clean"), ("snapshots", "Snapshot"),
        ("bw", "Black & white"), ("agx", "Tone mapper"), ("bw_mix", "B&W mix"), ("bw_sens", "B&W film sensitivity"),
        ("fs_stock", "Film stock"), ("fs_print", "Print"), ("fs_dir", "DIR couplers"), ("fs_scatter", "Emulsion scatter"), ("format", "Film format"), ("dcp", "Camera profile"), ("dcp_tone", "Profile tone curve"), ("title", "Title"), ("caption", "Caption"),
    ];
    let changed: Vec<&(&str, &str)> = names.iter().filter(|(k, _)| ja.get(k) != jb.get(k)).collect();
    // A toner sets several grading values at once: name the toner, not "Colour grading +1".
    if b.bw && !changed.is_empty() && changed.iter().all(|(k, _)| ["grade", "g_bal"].contains(k)) && let Some(i) = develop::toner_of(b) {
        return (format!("Toner {}", develop::TONERS[i].0), String::new());
    }
    // Only a fill's variant moved: "Try another fill".
    if a.spots.len() == b.spots.len() && a.spots.iter().zip(&b.spots).any(|(x, y)| x.variant != y.variant)
        && a.spots.iter().zip(&b.spots).all(|(x, y)| develop::Spot { variant: y.variant, ..x.clone() } == *y)
        && changed.iter().all(|(k, _)| *k == "spots") {
        return ("Another fill".into(), String::new());
    }
    match changed.as_slice() {
        [] => ("No change".into(), String::new()),
        [(k, n)] => {
            let val = jb.get(k).and_then(|v| v.as_f64()).map(|v| if v.abs() < 10.0 && v.fract() != 0.0 { format!("{v:+.2}") } else if *k == "temp" { format!("{v:.0}") } else { format!("{v:+.0}") }).unwrap_or_default();
            (n.to_string(), val)
        }
        // Upright (or its Off button) moves several transform sliders at once.
        many if many.iter().all(|(k, _)| k.starts_with("t_")) => ("Straighten".into(), String::new()),
        many => (format!("{} +{}", many[0].1, many.len() - 1), String::new()),
    }
}

// ---------- gradient generators: each returns the colour a slider value actually produces ----------

fn neutral_through(gains: [f32; 3]) -> Color32 {
    let m = gains[0].max(gains[1]).max(gains[2]);
    lin(gains.map(|g| g / m * 0.55))
}

impl App {
    fn new() -> Self {
        let (tx, rx) = mpsc::channel();
        let mut presets = crate::presets::builtin();
        let builtin_presets = presets.len();
        if let Some(dir) = user_preset_dir() {
            let mut user: Vec<(String, Params)> = std::fs::read_dir(dir).into_iter().flatten().flatten().filter_map(|e| {
                let p = e.path();
                let name = p.file_stem()?.to_str()?.to_string();
                let mut q: Params = serde_json::from_str(&std::fs::read_to_string(&p).ok()?).ok()?;
                q.migrate();
                q.sanitize();
                Some((name, q))
            }).collect();
            user.sort_by(|a, b| a.0.cmp(&b.0));
            presets.extend(user);
        }
        Self {
            module: Module::Library, shown_module: Module::Library, folder: None, files: vec![], thumbs: Default::default(), thumb_used: Default::default(), thumb_want: Default::default(), thumb_pending: Default::default(), thumb_ready: Default::default(), frame: 0, thumb_gen: Default::default(), load_gen: Default::default(), kept: Default::default(), ahead_of: None, stepped_back: false, looks_gen: 0, looks_busy: false, open_error: None, meta: Default::default(), lib_rating: 0,
            subdirs: vec![], tex_scale: 1.0, thumb_size: 190.0, lib_sel: None, lib_query: String::new(),
            lib_filter: [true; 4], lib_status: 0, stack_bursts: false, bursts: vec![], burst_of: Default::default(), burst_open: Default::default(), bursts_key: None, current: None, photo: None, loading: false, params: Params::default(), prev_params: None,
            rendered: None, caches: Default::default(), render_busy: false, photo_gen: 0, tex: None, before_tex: None, last_rgb: None, hover_rgb: None, shown_w: 0.0, bins: [[0.0; 128]; 3], scope: 0, scopes: Default::default(), scope_tex: None, scope_dirty: false, scope_tall: false, darkroom: 0, clip_view: false,
            history: vec![Params::default()], hist_pos: 0, copied: None, view: View::After, holding_before: false, picking_base: false, picking_greys: false,
            status: String::new(), presets, info_shot: None, builtin_presets, preset_tex: vec![], last_preset: None, preset_mix: None, preset_amt: 100.0, preset_name: String::new(), stock_query: String::new(), my_stocks: negative::custom_stocks(), my_stock_name: String::new(), proof: 0,
            stock_tab: 0, mixer_tab: 0, open: [true, false, false, false, false, false, false, false, false, false, false, false, false, false, false], tool: Tool::None,
            zoom: None, curve_chan: 0, curve_grab: None, curve_big: false, samples: vec![], target_mode: 0, target_hit: None, rename_dlg: None, paste_groups: develop::paste_defaults(), paste_dlg: None, import_dlg: None, import_busy: false, geo_dlg: None, mask_ui: MaskUi::default(), chart: ChartUi::new(), profiles: crate::calib::saved(), dcps: (None, vec![]),
            crop_grab: None, crop_aspect: 0, crop_guide: 0, crop_custom: [5.0, 7.0], crop_portrait: false, straighten: false, straighten_line: None, guided: false, guides: vec![], spot_size: 2.0, heal_mode: 0, spot_sel: None, heal_drag: None, view_map: [1.0, 1.0, 0.0, 0.0, 1.0, 1.0, 0.0, 0.0], photo_wh: [1.0, 1.0],
            export: ExportOpts::load(), editors: crate::editors::all(), edit_watch: vec![], edit_watch_at: 0.0, export_dialog: None, export_sel: vec![], export_sets: [false; 3], export_presets: crate::ExportPreset::load_all(), export_preset_name: String::new(), rights: crate::output::Rights::load(), info_text: (None, String::new(), String::new()), keymap: Keymap::load(), roll_open: false, keys_open: false, keys_query: String::new(), settings_open: false, colour: crate::colour::Settings::load(), printer: None, binding: None, picking_wb: false,
            thumb_due: false, lens_query: String::new(), lib_multi: vec![], pano_busy: false, pano_warp: false,
            watch: false, watch_open: true, watch_apply: false, watch_at: 0.0, watch_sizes: Default::default(), wipe: 0.5, wipe_tex: None,
            cull: Default::default(), scan: ScanUi::default(), ai_busy: false, tx, rx, roll: Default::default(), roll_dir: None,
            search: Default::default(), search_gen: 0, search_busy: false, collections: crate::library::load(), collection: None, new_coll: None, kw_text: String::new(),
            disk: Default::default(),
        }
    }

    // ---------- files ----------

    fn open_path(&mut self, ctx: &egui::Context, path: &Path) {
        // `ferrotype photo.jpg` has an empty parent: that means the current folder.
        let (dir, file) = if path.is_dir() { (path.to_path_buf(), None) } else { (path.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new(".")).to_path_buf(), Some(path.to_path_buf())) };
        let entries: Vec<PathBuf> = std::fs::read_dir(&dir).into_iter().flatten().flatten().map(|e| e.path()).collect();
        let files = crate::photos_in(&entries);
        self.subdirs = entries.into_iter().filter(|p| p.is_dir() && !p.file_name().unwrap_or_default().to_string_lossy().starts_with('.')).collect();
        self.subdirs.sort();
        self.collection = None;
        // Ratings and edit marks arrive with each thumbnail: reading every sidecar here froze the window on cloud folders.
        self.meta.clear();
        self.cull.failed.clear();
        self.cull.unscored.clear();
        // Stop watching edit copies left behind in other folders.
        self.edit_watch.retain(|(f, _)| f.parent() == Some(dir.as_path()));
        self.show_files(ctx, files, Some(dir));
        if let Some(f) = file {
            self.select(ctx, f);
        }
    }

    /// Show these photos in the Library: a folder's (with `dir`), or a collection's (from anywhere).
    fn show_files(&mut self, ctx: &egui::Context, files: Vec<PathBuf>, dir: Option<PathBuf>) {
        if dir.is_none() {
            self.subdirs.clear();
            self.meta.clear();
        }
        self.folder = dir;
        self.files = files.clone();
        self.thumbs.clear();
        self.thumb_used.borrow_mut().clear();
        self.thumb_pending.clear();
        self.thumb_ready.clear();
        self.lib_sel = files.first().cloned();
        self.lib_multi.clear();
        self.search.clear();
        use std::sync::atomic::Ordering::Relaxed;
        let gen_now = self.thumb_gen.fetch_add(1, Relaxed) + 1;
        self.spawn_thumbs(ctx, files, gen_now);
    }

    /// Build the search details for the photos shown, in the background, the first time they're searched.
    fn ensure_search(&mut self) {
        use std::sync::atomic::Ordering::Relaxed;
        let generation = self.thumb_gen.load(Relaxed);
        if self.lib_query.trim().is_empty() || self.search_busy || self.search_gen == generation {
            return;
        }
        self.search_busy = true;
        let (files, tx) = (self.files.clone(), self.tx.clone());
        std::thread::spawn(move || {
            let rolls = crate::library::Rolls::default();
            let entries: Vec<(PathBuf, crate::library::Entry)> = files.par_iter().map(|f| {
                let p = params_for(f);
                (f.clone(), rolls.entry(f, &p))
            }).collect();
            let _ = tx.send(Msg::Indexed(generation, entries));
        });
    }

    /// Refresh one photo's search details after its keywords or rating changed.
    fn reindex(&mut self, f: &Path) {
        if self.search.contains_key(f) {
            let p = params_for(f);
            self.search.insert(f.to_path_buf(), crate::library::entry(f, &p));
        }
    }

    /// Open a collection: its photos are found off the UI thread (a smart one searches its folder tree).
    fn open_collection(&mut self, i: usize) {
        let Some(c) = self.collections.get(i).cloned() else { return };
        self.status = format!("Opening {}…", c.name);
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let files = crate::library::members(&c);
            let _ = tx.send(Msg::Collection(c.name, files));
        });
    }

    fn save_collections(&mut self) {
        if let Err(e) = crate::library::save(&self.collections) {
            self.status = format!("Could not save collections: {e}");
        }
    }

    /// Decode (or read from the cache) thumbnails for `files` in the background.
    fn spawn_thumbs(&self, ctx: &egui::Context, files: Vec<PathBuf>, gen_now: usize) {
        use std::sync::atomic::Ordering::Relaxed;
        let (tx, ctx2, gen_) = (self.tx.clone(), ctx.clone(), self.thumb_gen.clone());
        std::thread::spawn(move || {
            files.par_iter().for_each(|f| {
                if gen_.load(Relaxed) != gen_now {
                    return; // another folder was opened: stop decoding this one
                }
                // The cache goes by the edits file, so that is written first, and looked at before the edits are
                // read: a change made in between gives a thumbnail nobody asks for again, not a wrong one.
                crate::saver::settle(f);
                let cache = thumb_cache(f).filter(|_| crate::saver::held(f).is_none());
                // One bad file loses only its own thumbnail, not the rest of the batch.
                let params = caught(|| Ok(read_params(f))).ok().flatten();
                let meta = params.as_ref().map(Meta::of);
                let made = caught(|| Ok(Self::thumb_of(f, &params, cache.as_deref()))).ok().flatten();
                // Sent even without a picture, so the rating still arrives.
                let _ = tx.send(Msg::Thumb(gen_now, f.clone(), made.unwrap_or_default(), meta));
                ctx2.request_repaint();
            });
        });
    }

    /// A thumbnail from the cache, or decoded and rendered (and then cached).
    fn thumb_of(f: &Path, params: &Option<Params>, cache: Option<&Path>) -> Option<ColorImage> {
        let cached = cache.and_then(|c| {
            let i = image::open(c).ok()?;
            // A hit counts as a use, so start-up trimming drops thumbnails nobody looks at, not old ones.
            let _ = std::fs::File::options().append(true).open(c).and_then(|f| f.set_modified(std::time::SystemTime::now()));
            Some(i)
        }).map(|i| {
            let i = i.to_rgb8();
            ColorImage::from_rgba_unmultiplied([i.width() as usize, i.height() as usize], &crate::colour::for_screen(i.as_raw()))
        });
        cached.or_else(|| {
            let (img, toned) = load::load_quick_toned(f, THUMB).ok()?;
            let mut p = params.clone().unwrap_or_default();
            if toned {
                p.cam_curve.clear(); // the camera's JPEG already has it
            }
            let out = develop::render(&img, &p, 0.05);
            // The cache keeps sRGB; the screen's profile is applied when it's shown.
            if let Some(c) = cache {
                let _ = std::fs::create_dir_all(c.parent().unwrap());
                let rgb: Vec<u8> = out.iter().map(|v| (v * 255.0 + 0.5) as u8).collect();
                let _ = image::save_buffer(c, &rgb, out.width(), out.height(), image::ExtendedColorType::Rgb8);
            }
            Some(to_color_image(&out))
        })
    }

    /// Folder watch: every two seconds, pick up photos that arrived in the open folder (a scanner or tethered camera
    /// saving there). A file counts once its size stops changing. Optionally open it with the current photo's settings.
    fn watch_folder(&mut self, ctx: &egui::Context) {
        let now = ctx.input(|i| i.time);
        if !self.watch || now - self.watch_at < 2.0 {
            if self.watch {
                ctx.request_repaint_after(std::time::Duration::from_secs(2));
            }
            return;
        }
        self.watch_at = now;
        ctx.request_repaint_after(std::time::Duration::from_secs(2));
        let Some(dir) = self.folder.clone() else { return };
        let mut ready = vec![];
        // A set, not `files.contains`: this runs every two seconds and big folders made it quadratic.
        let known: std::collections::HashSet<&PathBuf> = self.files.iter().collect();
        for e in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
            let f = e.path();
            if known.contains(&f) || !f.is_file() || !load::is_supported(&f) {
                continue;
            }
            let size = e.metadata().map(|m| m.len()).unwrap_or(0);
            if size > 0 && self.watch_sizes.get(&f) == Some(&size) {
                ready.push(f);
            } else {
                self.watch_sizes.insert(f, size);
            }
        }
        drop(known);
        if ready.is_empty() {
            return;
        }
        ready.sort();
        for f in &ready {
            self.watch_sizes.remove(f);
            if self.watch_apply
                && self.current.is_some()
                && !crate::sidecar(f).exists()
            {
                // The new frame gets this photo's look and film conversion, but its own geometry and rating.
                let mut p = Params::default().with_look_of(&self.params);
                p.neg = self.params.neg.clone();
                p.profile = self.params.profile.clone();
                crate::saver::save(f, &p);
                self.meta.insert(f.clone(), Meta::of(&p));
            }
        }
        self.files.extend(ready.iter().cloned());
        load::sort_photos(&mut self.files);
        self.spawn_thumbs(ctx, ready.clone(), self.thumb_gen.load(std::sync::atomic::Ordering::Relaxed));
        let newest = ready.last().unwrap().clone();
        self.status = format!("New: {}", newest.file_name().unwrap_or_default().to_string_lossy());
        if self.watch_open {
            self.select(ctx, newest);
        }
    }

    fn select(&mut self, ctx: &egui::Context, path: PathBuf) {
        self.commit();
        if self.current.is_some() {
            self.prev_params = Some(self.params.clone());
        }
        (self.params, self.disk.damaged) = crate::open_params(&path);
        if self.disk.damaged {
            self.status = "This photo's edits file was damaged, so it starts fresh. The old file is kept as .damaged".into();
        }
        self.history = vec![self.params.clone()];
        self.hist_pos = 0;
        self.current = Some(path.clone());
        self.lib_sel = Some(path.clone());
        self.photo = None;
        self.rendered = None;
        self.drop_stages();
        self.loading = true;
        self.open_error = None;
        self.picking_base = false;
        self.picking_greys = false;
        self.last_preset = None;
        self.samples.clear();
        self.spot_sel = None;
        self.zoom = None;
        if self.module == Module::Library {
            self.module = if self.params.neg.enabled { Module::Negative } else { Module::Develop };
        }
        let (tx, ctx2) = (self.tx.clone(), ctx.clone());
        let nr = self.params.ai_nr > 0.0;
        let (load_gen, mine) = (self.load_gen.clone(), self.load_gen.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1);
        // A photo kept decoded (opened lately, or read ahead) opens now, with no decode. A finished AI denoise
        // is read from disk, so that goes through the loader thread.
        let at = stamp(&path);
        let kept = |k: &Arc<Mutex<Kept>>| at.and_then(|at| k.lock().ok()?.get(&path, at));
        if !nr && let Some(o) = kept(&self.kept) {
            self.show_opened(ctx, Ok(Box::new(o)));
            return;
        }
        let k = self.kept.clone();
        std::thread::spawn(move || {
            let kept = |k: &Arc<Mutex<Kept>>| at.and_then(|at| k.lock().ok()?.get(&path, at));
            let o = match kept(&k) {
                Some(o) => Ok(o),
                None => {
                    let _one = DECODE.lock().unwrap_or_else(|e| e.into_inner());
                    if load_gen.load(std::sync::atomic::Ordering::Relaxed) != mine {
                        return; // another frame was chosen while this one waited
                    }
                    // What it waited for may have been this very photo being read ahead.
                    match kept(&k) {
                        Some(o) => Ok(o),
                        None => Opened::read(&path).inspect(|o| {
                            if let (Some(at), Ok(mut k)) = (at, k.lock()) {
                                k.put(path.clone(), at, o.clone(), Some(&path));
                            }
                        }),
                    }
                }
            };
            // A finished AI denoise is read back from its cache rather than run again.
            let r = o.map(|o| Box::new(Opened { delta: if nr { denoise::cached_delta(&path, o.full.len()).map(Arc::new) } else { None }, ..o }));
            let _ = tx.send(Msg::Loaded(path, r));
            ctx2.request_repaint();
        });
    }

    /// Read the next photo in the folder (the one before, after a step back) while this one is looked at, so
    /// stepping to it takes no decode. Once per photo, after its first picture is on screen.
    fn read_ahead(&mut self) {
        let (Some(cur), Some(ph)) = (self.current.clone(), &self.photo) else { return };
        if self.ahead_of.as_ref() == Some(&cur) {
            return;
        }
        self.ahead_of = Some(cur.clone());
        // Photos of a folder are mostly one size: when this one is too big to keep, so is the next.
        if ph.orig.as_raw().len() * 4 > KEPT_BYTES {
            return;
        }
        let Some(i) = self.files.iter().position(|f| *f == cur) else { return };
        let j = if self.stepped_back { i.checked_sub(1) } else { Some(i + 1).filter(|j| *j < self.files.len()) };
        let Some(next) = j.map(|j| self.files[j].clone()) else { return };
        let (k, load_gen) = (self.kept.clone(), self.load_gen.clone());
        let mine = load_gen.load(std::sync::atomic::Ordering::Relaxed);
        std::thread::spawn(move || {
            let Some(at) = stamp(&next) else { return };
            if k.lock().is_ok_and(|k| k.has(&next, at)) {
                return;
            }
            let _one = DECODE.lock().unwrap_or_else(|e| e.into_inner());
            if load_gen.load(std::sync::atomic::Ordering::Relaxed) != mine {
                return; // another photo was chosen meanwhile: its own load comes first
            }
            let Ok(mut o) = Opened::read(&next) else { return };
            // Its first picture too, unless another photo was chosen meanwhile (then the cores are that one's).
            if load_gen.load(std::sync::atomic::Ordering::Relaxed) == mine {
                o.warm_up(&o.first_settings(&next));
            }
            if let Ok(mut k) = k.lock() {
                k.put(next, at, o, Some(&cur));
            }
        });
    }

    /// A photo finished opening (or could not be read): take it as the one on screen.
    fn show_opened(&mut self, ctx: &egui::Context, r: Result<Box<Opened>, String>) {
        self.loading = false;
        match r {
            Ok(o) => {
                let Opened { full, delta, preview, draft, before, auto_base, cam, warm, short } = *o;
                // Stages made while the photo before was on screen take the place of the preview's (a render
                // of that photo still running keeps the old ones to itself).
                if let Some(w) = warm {
                    self.caches[0] = w;
                }
                // First open of a RAW: measure the camera's curve once. It's part of the photo, so the
                // whole history gets it and it isn't an edit. Edits saved before Ferrotype had it were
                // made on the flat look: those keep it (`main::wants_cam_curve`).
                if crate::wants_cam_curve(&self.params) && !cam.is_empty() {
                    self.params.cam_curve = cam.clone();
                    for h in &mut self.history {
                        h.cam_curve = cam.clone();
                    }
                }
                self.before_tex = Some(ctx.load_texture("before", before, TextureOptions::LINEAR));
                // Keep the damaged-edits warning from `select` visible: the size alone used to replace it
                // the moment the photo opened.
                self.status = if self.disk.damaged {
                    "This photo's edits file was damaged, so it starts fresh. The old file is kept as .damaged".into()
                } else if short {
                    "File cut short, so part of the picture is missing".into()
                } else {
                    format!("{} × {}", full.width(), full.height())
                };
                self.photo = Some(Photo { full: full.clone(), orig: full, delta, nr_applied: 0.0, ir_base: None, has_ir: None, ir_busy: false, ir_applied: 0.0, preview, draft, auto_base });
                // The previous photo's picture must not show under this one's name.
                self.tex = None;
                self.photo_gen += 1;
                self.drop_looks();
                self.convert_if_negative();
            }
            Err(e) => {
                self.status = format!("Could not open: {e}");
                self.open_error = Some(e);
                // Or the spinner went on for ever where the last photo's picture was.
                self.tex = None;
            }
        }
    }

    /// The looks panel's thumbnails are out of date (another photo, another screen, a new preset): make them again.
    fn drop_looks(&mut self) {
        self.preset_tex.clear();
        self.looks_gen += 1;
    }

    /// Free the render stages kept for the photo being left (a cache also starts again by itself when it is
    /// handed another picture; this gives the memory back sooner). One still in use by a render is left to that.
    fn drop_stages(&self) {
        for (i, c) in self.caches.iter().enumerate() {
            if let Ok(mut c) = c.try_lock() {
                // The preview's and the draft's buffers serve the next photo; the 1:1 window's are freed.
                if i < 2 { c.recycle() } else { c.clear() }
            }
        }
    }

    fn step(&mut self, ctx: &egui::Context, d: isize) {
        let Some(cur) = &self.current else { return };
        if let Some(i) = self.files.iter().position(|f| f == cur) {
            let j = (i as isize + d).clamp(0, self.files.len() as isize - 1) as usize;
            if j != i {
                self.stepped_back = d < 0;
                self.select(ctx, self.files[j].clone());
            }
        }
    }

    /// The thumbnail texture for `f`, if loaded; otherwise asks for it. Marks it as in use.
    fn thumb(&self, f: &Path) -> Option<&TextureHandle> {
        let t = self.thumbs.get(f);
        if t.is_some() {
            self.thumb_used.borrow_mut().insert(f.to_path_buf(), self.frame);
        } else if self.thumb_ready.contains(f) {
            self.thumb_want.borrow_mut().push(f.to_path_buf());
        }
        t
    }

    /// Keep at most THUMB_KEEP textures (dropping the longest unseen), and reload the evicted ones that came back into view.
    fn manage_thumbs(&mut self, ctx: &egui::Context) {
        self.frame += 1;
        if self.thumbs.len() > THUMB_KEEP {
            let mut used = self.thumb_used.borrow_mut();
            let mut by_age: Vec<(u64, PathBuf)> = self.thumbs.keys().map(|k| (used.get(k).copied().unwrap_or(0), k.clone())).collect();
            by_age.sort();
            for (_, k) in by_age.into_iter().take(self.thumbs.len() - THUMB_KEEP * 3 / 4) {
                self.thumbs.remove(&k);
                used.remove(&k);
            }
        }
        let want: Vec<PathBuf> = std::mem::take(&mut *self.thumb_want.borrow_mut()).into_iter()
            .filter(|f| !self.thumbs.contains_key(f) && self.thumb_pending.insert(f.clone())).collect();
        if !want.is_empty() {
            self.spawn_thumbs(ctx, want, self.thumb_gen.load(std::sync::atomic::Ordering::Relaxed));
        }
    }

    fn poll(&mut self, ctx: &egui::Context) {
        self.manage_thumbs(ctx);
        while let Ok(m) = self.rx.try_recv() {
            match m {
                Msg::Thumb(g, p, img, meta) => {
                    if g == self.thumb_gen.load(std::sync::atomic::Ordering::Relaxed) {
                        self.thumb_pending.remove(&p);
                        // An edit made while this was in flight is newer: keep it.
                        if let Some(m) = meta {
                            self.meta.entry(p.clone()).or_insert(m);
                        }
                        if img.size[0] > 0 {
                            let t = ctx.load_texture(p.display().to_string(), img, TextureOptions::LINEAR);
                            self.thumbs.insert(p.clone(), t);
                            self.thumb_used.borrow_mut().entry(p.clone()).or_insert(self.frame);
                            self.thumb_ready.insert(p);
                        }
                    }
                }
                Msg::Loaded(p, r) if Some(&p) == self.current.as_ref() => self.show_opened(ctx, r),
                Msg::Loaded(..) => {}
                Msg::RenderFailed(e) => {
                    self.render_busy = false;
                    self.status = e;
                }
                Msg::Rendered(r) => {
                    self.render_busy = false;
                    if r.generation == self.photo_gen && self.photo.is_some() {
                        let settled = !r.key.2;
                        self.apply_render(ctx, *r);
                        if settled {
                            self.read_ahead();
                        }
                    }
                }
                Msg::Looks(generation, imgs) => {
                    self.looks_busy = false;
                    // Thumbnails of a photo that was left meanwhile are dropped; the next frame asks again.
                    if generation == self.looks_gen {
                        self.preset_tex = imgs.into_iter().enumerate().map(|(i, img)| ctx.load_texture(format!("preset{i}"), img, TextureOptions::LINEAR)).collect();
                    }
                }
                Msg::Status(s) => self.status = s,
                Msg::Geo(r) => match r {
                    Ok(d) => {
                        self.status.clear();
                        self.geo_dlg = Some(d);
                    }
                    Err(e) => self.status = format!("Geotag: {e}"),
                },
                Msg::EditOut(r) => match r {
                    Ok((out, name)) => {
                        self.status = format!("Opened {} in {name}. Save it there and it updates here", out.file_name().unwrap_or_default().to_string_lossy());
                        let t = std::fs::metadata(&out).and_then(|m| m.modified()).ok();
                        self.edit_watch.push((out.clone(), t));
                        if let Some(d) = self.folder.clone()
                            && out.parent() == Some(d.as_path())
                            && !self.files.contains(&out)
                        {
                            self.files.push(out);
                            load::sort_photos(&mut self.files);
                        }
                    }
                    Err(e) => self.status = format!("Edit in: {e}"),
                },
                Msg::Bursts(key, groups) => {
                    if self.bursts_key == Some(key) {
                        self.burst_of = groups.iter().enumerate().flat_map(|(k, g)| g.iter().map(move |f| (f.clone(), k))).collect();
                        let n: usize = groups.iter().map(|g| g.len() - 1).sum();
                        self.status = if groups.is_empty() { "No bursts or duplicates found".into() } else { format!("Stacked {} bursts and duplicates ({n} photos tucked away)", groups.len()) };
                        self.bursts = groups;
                    }
                }
                Msg::ChartFit(generation, name, fit) => {
                    self.chart.busy = false;
                    if generation == self.photo_gen {
                        self.finish_chart_profile(name, fit);
                    }
                }
                Msg::Synced(done, f) => {
                    self.status = format!("Synced to {} frame{}", done.len(), if done.len() == 1 { "" } else { "s" });
                    // A frame opened while the sync ran: its file may hold the sync without the edits made on
                    // screen since, or the reverse. Applying the change to what's on screen keeps both.
                    if let Some(cur) = self.current.clone()
                        && done.iter().any(|(p, _)| *p == cur)
                    {
                        self.params = f(&self.params);
                        self.commit();
                    }
                    // Only what the sync changed: a rating, flag or label set while it ran is newer than the
                    // thread's copy, and Move rejects reads this list.
                    for (p, m) in done {
                        let e = self.meta.entry(p).or_insert(m);
                        e.edited = m.edited;
                        e.neg = m.neg;
                    }
                }
                Msg::Sharp(p, v) => {
                    self.cull.scoring.remove(&p);
                    match v {
                        Some(v) => {
                            self.cull.sharp.insert(p, v);
                        }
                        None => {
                            self.cull.unscored.insert(p);
                        }
                    }
                    if self.cull.scoring.is_empty() && self.cull.pick_groups.is_some() {
                        self.pick_sharpest_now();
                    }
                }
                Msg::PickBursts(groups) => {
                    self.cull.groups = groups.clone();
                    // Frames that failed to read before are left out: nothing would be sent for them, and the pick would wait forever.
                    let need: Vec<PathBuf> = groups.iter().flatten().filter(|f| !self.cull.sharp.contains_key(*f) && !self.cull.unscored.contains(*f)).cloned().collect();
                    self.cull.pick_groups = Some(groups);
                    if need.is_empty() && self.cull.scoring.is_empty() {
                        self.pick_sharpest_now();
                    } else {
                        self.status = format!("Scoring {} frames for sharpness…", need.len());
                        self.score_frames(ctx, need);
                    }
                }
                Msg::Cull(p, d, skipped) => {
                    self.cull.pending.remove(&p);
                    if d.is_none() && !skipped {
                        self.cull.failed.insert(p.clone());
                    }
                    if let Some(d) = d {
                        let name = p.display().to_string();
                        let tex = ctx.load_texture(format!("cull {name}"), d.img, TextureOptions::LINEAR);
                        let focus = ctx.load_texture(format!("focus {name}"), d.focus, TextureOptions::LINEAR);
                        self.cull.sharp.insert(p.clone(), d.sharp);
                        self.cull.cache.insert(p, CullImg { tex, focus, bins: d.bins, clipped: d.clipped, raw: d.raw });
                    }
                }
                Msg::Indexed(generation, entries) => {
                    self.search_busy = false;
                    if generation == self.thumb_gen.load(std::sync::atomic::Ordering::Relaxed) {
                        self.search = entries.into_iter().collect();
                        self.search_gen = generation;
                    }
                }
                Msg::Collection(name, files) => {
                    self.show_files(ctx, files, None);
                    self.status = format!("{name}: {} photo{}", self.files.len(), if self.files.len() == 1 { "" } else { "s" });
                    self.collection = Some(name);
                }
                Msg::IrCleaned(p, amt, r) => {
                    if let Some(ph) = &mut self.photo
                        && Some(&p) == self.current.as_ref()
                    {
                        ph.ir_busy = false;
                        ph.has_ir = Some(r.is_some());
                        match r {
                            Some(img) => ph.ir_base = Some((amt, img)),
                            None => self.status = "This scan has no infrared channel".into(),
                        }
                    }
                }
                Msg::Denoised(p, r) => {
                    self.ai_busy = false;
                    match r {
                        Ok(d) => {
                            if let Some(ph) = &mut self.photo
                                && Some(&p) == self.current.as_ref()
                            {
                                ph.delta = Some(Arc::new(d));
                                ph.nr_applied = -1.0; // re-apply
                            }
                            self.status = "AI denoise ready".into();
                        }
                        Err(e) => {
                            self.status = format!("AI denoise failed: {e}");
                            // Another photo may be open by now, with its own denoise.
                            if Some(&p) == self.current.as_ref() {
                                self.params.ai_nr = 0.0;
                            }
                        }
                    }
                }
                Msg::Zoomed(p, win, sc, ci) => {
                    if let Some(z) = &mut self.zoom {
                        // Pixels stay crisp when magnified; smooth when shown at or below their size.
                        let filter = if sc >= 1.0 && z.scale > 1.5 { TextureOptions::NEAREST } else { TextureOptions::LINEAR };
                        match &mut z.tex {
                            Some(t) => t.set(ci, filter),
                            None => z.tex = Some(ctx.load_texture("zoom", ci, filter)),
                        }
                        z.shown = Some((p, win, sc));
                        z.busy = false;
                    }
                }
                Msg::Imported(done, errs) => {
                    self.import_busy = false;
                    self.status = match (done.len(), errs.first()) {
                        (n, None) => format!("Imported {n} files"),
                        (n, Some(e)) => format!("Imported {n} files; {} could not be copied ({e})", errs.len()),
                    };
                    // Open the folder the last photo went into.
                    if let Some(d) = done.last().and_then(|f| f.parent()).map(Path::to_path_buf) {
                        self.open_path(ctx, &d);
                    }
                }
                Msg::Pano(r) => {
                    self.pano_busy = false;
                    match r {
                        Ok(out) => {
                            self.status = format!("Panorama saved as {}", out.file_name().unwrap_or_default().to_string_lossy());
                            if let Some(d) = self.folder.clone() {
                                self.open_path(ctx, &d);
                            }
                            self.lib_sel = Some(out);
                            self.lib_multi.clear();
                        }
                        Err(e) => self.status = format!("Panorama failed: {e}"),
                    }
                }
                Msg::Hdr(r) => {
                    self.pano_busy = false;
                    match r {
                        Ok(outs) if outs.is_empty() => self.status = "No exposure brackets found. A bracket is photos taken within 3 seconds at different exposures".into(),
                        Ok(outs) => {
                            self.status = if outs.len() == 1 { format!("HDR saved as {}", outs[0].file_name().unwrap_or_default().to_string_lossy()) } else { format!("Merged {} brackets into HDR photos", outs.len()) };
                            if let Some(d) = self.folder.clone() {
                                self.open_path(ctx, &d);
                            }
                            self.lib_sel = outs.first().cloned();
                            self.lib_multi.clear();
                        }
                        Err(e) => self.status = format!("HDR merge failed: {e}"),
                    }
                }
                Msg::Stacked(r) => {
                    self.pano_busy = false;
                    match r {
                        Ok(out) => {
                            self.status = format!("Focus stack saved as {}", out.file_name().unwrap_or_default().to_string_lossy());
                            if let Some(d) = self.folder.clone() {
                                self.open_path(ctx, &d);
                            }
                            self.lib_sel = Some(out);
                            self.lib_multi.clear();
                        }
                        Err(e) => self.status = format!("Focus stack failed: {e}"),
                    }
                }
                Msg::Away(a) => self.catch_up(ctx, *a),
                Msg::Renamed(r) => match r {
                    Ok(moved) => {
                        // Edits made while the files moved follow them.
                        crate::saver::renamed(|f| crate::rename::moved_to(&moved, f));
                        let photos = moved.iter().filter(|(a, _)| load::is_supported(a)).count();
                        self.status = format!("Renamed {photos} photos. Right-click a photo to undo.");
                        // A virtual copy moves only as its sidecar: `moved_to` finds its new name too.
                        let map = |p: &mut Option<PathBuf>| if let Some(new) = p.as_deref().and_then(|c| crate::rename::moved_to(&moved, c)) { *p = Some(new) };
                        map(&mut self.current);
                        map(&mut self.lib_sel);
                        self.lib_multi.clear();
                        // The roll notes on disk now use the new frame names: read them again.
                        self.roll_dir = None;
                        if let Some(d) = self.folder.clone() {
                            self.open_path(ctx, &d);
                        }
                    }
                    Err(e) => {
                        crate::saver::renamed(|_| None);
                        self.status = format!("Rename failed: {e}");
                    }
                },
                Msg::AiInstalled(r) => {
                    self.ai_busy = false;
                    self.status = match r { Ok(()) => "AI denoise installed".into(), Err(e) => format!("AI denoise download failed: {e}") };
                }
            }
        }
    }

    /// Record a history step and save the sidecar once a slider is released.
    /// In the Negative view, a frame with an orange film base (C-41, ECN-2) is converted straight away, so the
    /// Positive view shows a positive. Other frames (a slide, B&W, a positive opened here by mistake) wait for the
    /// switch or a stock. It's an ordinary edit: undo or the switch turns it off.
    fn convert_if_negative(&mut self) {
        let Some(base) = self.auto_base() else { return };
        if self.module == Module::Negative && !self.params.neg.enabled && negative::orange_mask(base) {
            self.auto_negative();
            self.status = "Found an orange film base, so this was converted as a colour negative".into();
        }
    }

    /// Turn the conversion on for a frame that was found to be a negative. When the roll notes name a film,
    /// that film is used, so the roll's Film field and the conversion never disagree.
    pub(super) fn auto_negative(&mut self) {
        if self.params.neg.enabled {
            return;
        }
        if self.roll_matches_current() && self.roll_stock_usable() {
            let r = self.roll.clone();
            crate::roll::apply_stock(&r, &mut self.params);
        }
        self.params.neg.enabled = true;
    }

    /// The open photo is in the open folder, so the folder's roll notes are its own.
    fn roll_matches_current(&mut self) -> bool {
        let here = self.current.as_ref().and_then(|c| c.parent().map(Path::to_path_buf));
        here.is_some() && here == self.folder && self.roll_loaded().is_some()
    }

    /// The roll's Film names a stock the conversion knows (built in or one of yours).
    fn roll_stock_usable(&self) -> bool {
        negative::STOCKS.iter().any(|s| s.id == self.roll.stock) || self.my_stocks.iter().any(|(_, c)| c.name == self.roll.stock.trim())
    }

    /// A stock was picked for this frame by hand. A roll with no film noted takes it, so the notes stay true.
    pub(super) fn stock_picked(&mut self) {
        if !self.roll_matches_current() || !self.roll.stock.trim().is_empty() {
            return;
        }
        let Some(dir) = self.folder.clone() else { return };
        self.roll.stock = self.params.neg.stock.clone();
        self.status = match crate::roll::write(&dir, &self.roll) {
            Ok(()) => format!("Roll notes now say {}", self.roll.stock_name()),
            Err(e) => format!("Could not save the roll notes: {e}"),
        };
    }

    /// When this frame converts as a different film from the one in the roll notes, say so and offer the roll's.
    pub(super) fn roll_stock_note(&mut self, ui: &mut Ui) {
        let Some(name) = self.roll_stock_mismatch() else { return };
        ui.label(RichText::new(format!("The roll notes say {name}.")).size(11.5).color(TEXT2));
        if ui.button(format!("Use {name}")).on_hover_text("Convert this frame as the film in the roll notes").clicked() {
            let r = self.roll.clone();
            crate::roll::apply_stock(&r, &mut self.params);
        }
    }

    /// The roll notes' film, when this frame converts as something else.
    fn roll_stock_mismatch(&mut self) -> Option<String> {
        if !self.params.neg.enabled || !self.roll_matches_current() || !self.roll_stock_usable() {
            return None;
        }
        let known = negative::STOCKS.iter().any(|s| s.id == self.roll.stock);
        if known && self.roll.stock == self.params.neg.stock {
            return None;
        }
        if !known && self.my_stocks.iter().any(|(_, c)| c.name == self.roll.stock.trim() && c.neg.stock == self.params.neg.stock) {
            return None;
        }
        Some(self.roll.stock_name())
    }

    fn commit(&mut self) {
        if self.history.get(self.hist_pos) == Some(&self.params) {
            return;
        }
        // Straightening or a lens profile moves the photo: heal spots, filters and brush strokes go with it.
        if let (Some(prev), Some(ph)) = (self.history.get(self.hist_pos), &self.photo) {
            develop::remap_marks(prev, &mut self.params, ph.preview.width(), ph.preview.height());
        }
        self.history.truncate(self.hist_pos + 1);
        self.history.push(self.params.clone());
        // Each step is a full copy (brush masks included), so keep the most recent ones only.
        if self.history.len() > HISTORY_MAX {
            self.history.remove(0);
        }
        self.hist_pos = self.history.len() - 1;
        self.save();
    }

    /// Write the current settings to the sidecar and refresh this photo's thumbnail from the last render.
    fn save(&mut self) {
        let Some(cur) = self.current.clone() else { return };
        // On a thread, so a slow disk doesn't hold up the window (`saver`). `disk_poll` tells when it fails.
        crate::saver::save(&cur, &self.params);
        self.meta.insert(cur, Meta::of(&self.params));
        // The thumbnail follows from the next full render: the last one may predate this change (undo).
        self.thumb_due = true;
    }

    fn refresh_thumb(&mut self) {
        let Some(cur) = self.current.clone() else { return };
        if let (Some(ci), Some(t)) = (&self.last_rgb, self.thumbs.get_mut(&cur))
            && let Some(rgba) = image::RgbaImage::from_raw(ci.size[0] as u32, ci.size[1] as u32, ci.as_raw().to_vec())
        {
            let small = image::imageops::thumbnail(&rgba, THUMB, THUMB * ci.size[1] as u32 / ci.size[0].max(1) as u32);
            let rgb: Vec<u8> = small.pixels().flat_map(|p| [p[0], p[1], p[2]]).collect();
            t.set(ColorImage::from_rgba_unmultiplied([small.width() as usize, small.height() as usize], &crate::colour::for_screen(&rgb)), TextureOptions::LINEAR);
        }
        self.thumb_due = false;
    }

    fn refresh_render(&mut self, ctx: &egui::Context) {
        self.update_denoise(ctx);
        let Some(photo) = &self.photo else { return };
        // The looks panel's thumbnails (every preset on this photo): made on another thread once the photo's own
        // picture is up, so neither the window nor that first picture waits for them.
        if self.preset_tex.is_empty() && !self.looks_busy && self.rendered.is_some() && !self.presets.is_empty() {
            self.looks_busy = true;
            let (preview, presets, params, builtin) = (photo.preview.clone(), self.presets.clone(), self.params.clone(), self.builtin_presets);
            let (generation, tx, ctx2) = (self.looks_gen, self.tx.clone(), ctx.clone());
            std::thread::spawn(move || {
                let _ = tx.send(Msg::Looks(generation, look_thumbs(&preview, &presets, builtin, &params)));
                ctx2.request_repaint();
            });
        }
        // While a slider is held, render the small draft; the full preview follows on release.
        let busy = ctx.input(|i| i.pointer.any_down()) || ctx.memory(|m| m.has_focus(egui::Id::NULL.with("caption")));
        let draft = busy && self.history.get(self.hist_pos) != Some(&self.params);
        // Cropping and placing a chart show the whole frame, without the border, with the crop drawn on top.
        let shown = if matches!(self.tool, Tool::Crop | Tool::Chart) { Params { crop: [0.0; 4], border: Default::default(), ..self.params.clone() } } else { self.params.clone() };
        let overlay = (self.tool == Tool::Mask && self.mask_ui.overlay && self.mask_ui.sel < shown.masks.len()).then_some(self.mask_ui.sel);
        let darkroom = self.darkroom_view();
        // The scopes are only built while one is on screen; switching to one renders again (from the cache).
        let scopes = self.scope != 0;
        let key = (shown.clone(), self.clip_view, draft, self.proof, overlay, Arc::as_ptr(&photo.preview) as usize, darkroom, scopes);
        if self.rendered.as_ref() == Some(&key) {
            return;
        }
        // One render at a time, off the UI thread, so sliders and panning never wait for it. When it
        // lands, the next frame sees whether the settings moved on meanwhile and starts the newest.
        if self.render_busy {
            return;
        }
        self.render_busy = true;
        let src = if draft { photo.draft.clone() } else { photo.preview.clone() };
        let full_w = photo.full.width();
        let (proof, clip_view, generation, tx, ctx2) = (self.proof, self.clip_view, self.photo_gen, self.tx.clone(), ctx.clone());
        let printer = self.printer.clone();
        let cache = self.caches[draft as usize].clone();
        std::thread::spawn(move || {
            let out = caught(|| Ok(match darkroom {
                0 => render_preview(&src, full_w, &shown, overlay, clip_view, proof, printer, scopes, &mut cache.lock().unwrap_or_else(|e| e.into_inner())),
                v => render_darkroom(&src, full_w, &shown, v),
            }));
            let _ = tx.send(match out {
                Ok(out) => Msg::Rendered(Box::new(RenderOut { generation, key, ..out })),
                Err(e) => {
                    // The stage cache may be half written: start the next render afresh.
                    *cache.lock().unwrap_or_else(|e| e.into_inner()) = Default::default();
                    Msg::RenderFailed(format!("The preview could not be drawn: {e}"))
                }
            });
            ctx2.request_repaint();
        });
    }

    fn apply_render(&mut self, ctx: &egui::Context, r: RenderOut) {
        let draft = r.key.2;
        let overlay = r.key.4;
        self.tex_scale = r.tex_scale;
        self.view_map = r.view_map;
        self.photo_wh = r.photo_wh;
        self.bins = r.bins;
        self.scopes = r.scopes;
        self.scope_dirty = true;
        match &mut self.tex {
            Some(t) => t.set(r.image, TextureOptions::LINEAR),
            None => self.tex = Some(ctx.load_texture("preview", r.image, TextureOptions::LINEAR)),
        }
        self.last_rgb = Some(r.srgb);
        let darkroom = r.key.6;
        self.rendered = Some(r.key);
        if self.thumb_due && !draft && darkroom == 0 && !matches!(self.tool, Tool::Crop | Tool::Chart) && overlay.is_none() {
            self.refresh_thumb();
        }
    }

    /// AI denoise: start the (slow, one-off) analysis when asked for, and blend its result in when the strength changes.
    fn update_denoise(&mut self, ctx: &egui::Context) {
        let amt = self.params.ai_nr;
        let (Some(ph), Some(cur)) = (&mut self.photo, &self.current) else { return };
        if amt > 0.0 && ph.delta.is_none() && !self.ai_busy && denoise::installed() {
            self.ai_busy = true;
            let (img, path, tx, ctx2) = (ph.orig.clone(), cur.clone(), self.tx.clone(), ctx.clone());
            std::thread::spawn(move || {
                let tx2 = tx.clone();
                let r = denoise::noise_delta(&img, denoise::is_raw(&path), &|d, t| {
                    let _ = tx2.send(Msg::Status(format!("AI denoise {}%", d * 100 / t.max(1))));
                    ctx2.request_repaint();
                });
                if let Ok(d) = &r {
                    denoise::store_delta(&path, d);
                }
                let _ = tx.send(Msg::Denoised(path, r));
                ctx2.request_repaint();
            });
        }
        // Infrared cleaning: off the UI thread, once the slider is let go.
        let held = ctx.input(|i| i.pointer.any_down());
        // Off for film that blocks infrared itself (black-and-white silver, Kodachrome): it would see the picture as dust.
        let ir_amt = if negative::ir_blocked(&self.params.neg).is_some() { 0.0 } else { self.params.ir_clean };
        if ir_amt > 0.0 && ph.has_ir != Some(false) && !ph.ir_busy && ph.ir_base.as_ref().map(|b| b.0) != Some(ir_amt) && !held {
            ph.ir_busy = true;
            let (img, path, tx, ctx2) = (ph.orig.clone(), cur.clone(), self.tx.clone(), ctx.clone());
            std::thread::spawn(move || {
                let r = scan::ir_channel(&path).map(|ir| Arc::new(scan::ir_clean(&img, &ir, ir_amt)));
                let _ = tx.send(Msg::IrCleaned(path, ir_amt, r));
                ctx2.request_repaint();
            });
        }
        let ir_use = if ir_amt > 0.0 { ph.ir_base.as_ref().map_or(0.0, |b| b.0) } else { 0.0 };
        let want = if ph.delta.is_some() { amt } else { 0.0 };
        if (want != ph.nr_applied || ir_use != ph.ir_applied) && !held {
            let base = match &ph.ir_base {
                Some((_, img)) if ir_use > 0.0 => img.clone(),
                _ => ph.orig.clone(),
            };
            ph.full = match &ph.delta {
                Some(d) if want > 0.0 => Arc::new(denoise::apply_delta(&base, d, want / 100.0)),
                _ => base,
            };
            ph.ir_applied = ir_use;
            ph.preview = Arc::new(load::fit(&ph.full, PREVIEW));
            ph.draft = Arc::new(load::fit(&ph.preview, DRAFT));
            ph.nr_applied = want;
            self.rendered = None;
            if let Some(z) = &mut self.zoom {
                z.shown = None;
            }
        }
    }

    /// White balance eyedropper: make the clicked area neutral.
    fn pick_wb(&mut self, u: f32, v: f32) {
        let Some(photo) = &self.photo else { return };
        let mut geo = develop::geometry(&photo.preview, &self.params);
        if self.params.neg.enabled {
            negative::convert(&mut geo, &self.params.neg);
        }
        let (w, h) = geo.dimensions();
        let (cw, ch, ox, oy, _) = develop::border_layout(w, h, &self.params.border);
        let (cx, cy) = ((u * cw as f32) as i64 - ox as i64, (v * ch as f32) as i64 - oy as i64);
        let (mut acc, mut n) = ([0f32; 3], 0.0);
        for y in (cy - 3).max(0)..(cy + 4).min(h as i64) {
            for x in (cx - 3).max(0)..(cx + 4).min(w as i64) {
                let p = geo.get_pixel(x as u32, y as u32).0;
                (0..3).for_each(|c| acc[c] += p[c]);
                n += 1.0;
            }
        }
        if n > 0.0 {
            (self.params.temp, self.params.tint) = develop::solve_wb(acc.map(|a| a / n));
            self.picking_wb = false;
            self.status = format!("White balance {:.0} K, tint {:+.0}", self.params.temp, self.params.tint);
        }
    }

    /// Mark dust and specks on the scan as heal spots (undo removes them all; right-click removes one).
    fn find_dust(&mut self) {
        let Some(photo) = &self.photo else { return };
        let src = load::fit(&photo.full, 3000);
        let found = scan::find_dust(&scan::frame(&src, &self.params), develop::crop_of(&self.params), 150);
        let n = found.len();
        self.params.spots.extend(found);
        self.tool = Tool::Heal;
        self.module = Module::Develop;
        self.open[10] = true;
        self.status = if n == 0 { "No dust found".into() } else { format!("Found {n} specks. Right-click any circle that isn't dust") };
    }

    /// A new virtual copy of `f` with these settings; returns its path.
    fn virtual_copy(&mut self, f: &Path, p: &Params) -> Option<PathBuf> {
        self.virtual_copy_as(f, &Params { strip_frame: false, ..p.clone() })
    }

    /// `virtual_copy` with the settings exactly as given (the Scan tab marks the frames it makes).
    pub(crate) fn virtual_copy_as(&mut self, f: &Path, p: &Params) -> Option<PathBuf> {
        let orig = load::copy_of(f).unwrap_or(f.to_path_buf());
        let name = orig.file_name()?.to_string_lossy().to_string();
        let copy = (2..1000).map(|i| orig.with_file_name(format!("{name}.copy{i}"))).find(|c| !crate::sidecar(c).exists())?;
        write_params(&copy, p).ok()?;
        self.meta.insert(copy.clone(), Meta::of(p));
        let at = self.files.iter().position(|x| *x == orig).map_or(self.files.len(), |i| i + 1);
        self.files.insert(at, copy.clone());
        if let Some(t) = self.thumbs.get(f).cloned() {
            self.thumbs.insert(copy.clone(), t);
            self.thumb_ready.insert(copy.clone());
        }
        Some(copy)
    }

    /// Delete a virtual copy (its settings file); the photo itself is never touched.
    fn remove_copy(&mut self, f: &Path) {
        if load::copy_of(f).is_none() {
            return;
        }
        // If it is open, close it first, or the next edit would write its settings file back.
        if self.current.as_deref() == Some(f) {
            self.current = None;
            self.photo = None;
            self.module = Module::Library;
        }
        crate::saver::forget(f);
        let _ = std::fs::remove_file(crate::sidecar(f));
        self.files.retain(|x| x != f);
        self.meta.remove(f);
        if self.lib_sel.as_deref() == Some(f) {
            self.lib_sel = self.files.first().cloned();
        }
    }

    /// Move every rejected photo (with its sidecars) into `_rejects` in the folder. Nothing is deleted.
    fn move_rejects(&mut self, ctx: &egui::Context) {
        let Some(dir) = self.folder.clone() else { return };
        let dest = dir.join("_rejects");
        let rejects: Vec<PathBuf> = self.files.iter().filter(|f| self.meta.get(*f).is_some_and(|m| m.flag < 0)).cloned().collect();
        if rejects.is_empty() {
            self.status = "No rejected photos".into();
            return;
        }
        let r = crate::move_to_rejects(&dest, &rejects);
        // The open photo went with them: its next edit would be saved under the old name, beside no photo.
        if self.current.as_ref().is_some_and(|c| rejects.contains(&load::copy_of(c).unwrap_or(c.clone())) && !load::copy_of(c).as_ref().unwrap_or(c).exists()) {
            self.current = None;
            self.photo = None;
            if matches!(self.module, Module::Develop | Module::Negative) {
                self.module = Module::Library;
            }
        }
        // Reload either way: an error part way through still moved the frames before it.
        self.cull.cache.clear();
        self.open_path(ctx, &dir);
        self.status = match r {
            Ok(n) => format!("Moved {n} rejected frame{} to _rejects", if n == 1 { "" } else { "s" }),
            Err(e) => format!("Could not move every rejected frame: {e}"),
        };
    }

    fn export_current(&mut self) {
        let (Some(photo), Some(cur)) = (&self.photo, &self.current) else { return };
        let stem = crate::export_stem(cur);
        let ext = self.export.ext;
        // A JPEG/PNG/TIFF source would be offered its own name: suggest "-edit" so one click can't replace it.
        let stem = if self.export.name.trim().is_empty() { stem } else {
            let shot = crate::export_shot(cur);
            let roll = if self.export.roll.trim().is_empty() { crate::roll::for_photo(cur).map(|r| r.0.roll).unwrap_or_default() } else { self.export.roll.clone() };
            crate::output::file_name(&self.export.name, cur, 1, &roll, &self.params, &shot)
        };
        let name = if load::is_raw(load::copy_of(cur).as_deref().unwrap_or(cur)) || !self.export.name.trim().is_empty() { format!("{stem}.{ext}") } else { format!("{stem}-edit.{ext}") };
        let Some(mut out) = rfd::FileDialog::new().set_file_name(name).add_filter(ext.to_uppercase(), &[ext]).save_file() else { return };
        // Some save dialogs (GTK) don't add the extension; the format is chosen from it, so a TIFF would
        // otherwise come out as a JPEG.
        if out.extension().is_none() {
            out.set_extension(ext);
            if out.exists() {
                // The dialog only asked about replacing the name without the extension.
                self.status = format!("{} already exists: print again under another name", out.file_name().unwrap_or_default().to_string_lossy());
                return;
            }
        }
        // A virtual copy (`IMG.jpg.copy2`) is no file of its own: the frame it shows is the original.
        let orig_file = load::copy_of(cur).unwrap_or_else(|| cur.clone());
        if out.canonicalize().ok() == orig_file.canonicalize().ok() {
            self.status = "Pick a different name, because that one belongs to the original frame".into();
            return;
        }
        let (orig, delta, params, tx, o, cur) = (photo.orig.clone(), photo.delta.clone(), self.params.clone(), self.tx.clone(), self.export.clone(), cur.clone());
        self.status = "Printing…".into();
        std::thread::spawn(move || {
            let _job = crate::saver::job("Printing a frame");
            let r = caught(|| {
                let base = scan::prepare_ir((*orig).clone(), &cur, &params);
                let src = match (&delta, params.ai_nr > 0.0) {
                    (Some(d), true) => Ok(denoise::apply_delta(&base, d, params.ai_nr / 100.0)),
                    (None, true) => denoise::prepare(base, &cur, &params),
                    _ => Ok(base),
                };
                src.and_then(|src| write_export(&src, &params, &o, &out, &cur))
            });
            let _ = tx.send(Msg::Status(match r { Ok(()) => format!("Printed {}", out.file_name().unwrap_or_default().to_string_lossy()), Err(e) => format!("Print failed: {e}") }));
        });
    }

    fn export_all(&mut self) {
        let Some(dir) = rfd::FileDialog::new().set_title("Print frames to…").pick_folder() else { return };
        self.commit();
        // Each photo with the folder it goes into: subfolders mirrored when asked for.
        let jobs: Vec<(PathBuf, PathBuf)> = match (&self.folder, self.export_sel.is_empty() && self.export.tree) {
            // Rejected frames stay out, as they do from every other export.
            (Some(src), true) => crate::photos_under(src).into_iter().filter(|(_, f)| read_params(f).is_none_or(|p| p.flag >= 0)).map(|(rel, f)| (dir.join(rel), f)).collect(),
            _ => self.print_frames().into_iter().map(|f| (dir.clone(), f)).collect(),
        };
        let files: Vec<PathBuf> = jobs.iter().map(|j| j.1.clone()).collect();
        let (tx, o) = (self.tx.clone(), self.export.clone());
        std::thread::spawn(move || {
            let _job = crate::saver::job("Printing frames");
            let done = std::sync::atomic::AtomicUsize::new(0);
            // One photo at a time: each render already uses every core, and parallel full-size renders
            // of 45 MP RAWs need several GB each.
            // (The next photo is read while this one is encoded, which leaves most cores idle: `export_sources`.)
            let failed: Vec<String> = crate::export_sources(&files, |_, _| {}, |i, f, src| {
                if crate::saver::stopping() {
                    return None;
                }
                let out = &jobs[i].0;
                let r = caught(|| std::fs::create_dir_all(out).map_err(|e| e.to_string()).and_then(|_| crate::export_prepared(f, &src?, out, &o, i + 1)));
                let n = done.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
                let _ = tx.send(Msg::Status(format!("Printed {n}/{}", files.len())));
                crate::saver::wake();
                r.err().map(|e| format!("{}: {e}", f.display()))
            }).into_iter().flatten().collect();
            let _ = tx.send(Msg::Status(if failed.is_empty() { format!("Printed {} frames", files.len()) } else { format!("{} failed, first: {}", failed.len(), failed[0]) }));
        });
    }

    /// One click, several destinations: each chosen set (Instagram 4:5, Story 9:16, Portfolio 2048 px) into its own
    /// subfolder, for this photo, the library selection or the whole folder.
    fn export_set_files(&mut self, files: Vec<PathBuf>) {
        let Some(dir) = rfd::FileDialog::new().set_title("Print sets to…").pick_folder() else { return };
        self.commit();
        let sets: Vec<_> = crate::output::SETS.iter().zip(self.export_sets).filter(|(_, on)| *on).map(|(s, _)| *s).collect();
        let (tx, base) = (self.tx.clone(), self.export.clone());
        std::thread::spawn(move || {
            let _job = crate::saver::job("Printing sets");
            let total = files.len() * sets.len();
            let mut failed = 0;
            let mut done = 0;
            let targets: Vec<Option<(PathBuf, ExportOpts)>> = sets.iter().map(|(name, canvas, long, q)| {
                let sub = dir.join(name.to_lowercase());
                std::fs::create_dir_all(&sub).ok()?;
                Some((sub, ExportOpts { ext: "jpg", hdr: false, canvas: *canvas, long_edge: *long, quality: *q, print: [0.0, 0.0, 300.0], ..base.clone() }))
            }).collect();
            // Photo by photo, each decoded once for all its sets (it was decoded again for every set).
            crate::export_sources(&files, |_, _| {}, |i, f, src| {
                for t in targets.iter().filter(|_| !crate::saver::stopping()) {
                    let ok = match (t, &src) {
                        (Some((sub, o)), Ok(src)) => caught(|| crate::export_prepared(f, src, sub, o, i + 1)).is_ok(),
                        _ => false,
                    };
                    failed += !ok as usize;
                    done += 1;
                    let _ = tx.send(Msg::Status(format!("Printed {done}/{total}")));
                    crate::saver::wake();
                }
            });
            let _ = tx.send(Msg::Status(if failed == 0 { format!("Printed {total} files into {} folders", sets.len()) } else { format!("{failed} of {total} prints failed") }));
        });
    }

    /// Apply `f` to every other photo's saved settings in the folder.
    /// On a thread: a cloud or network folder of a thousand frames is thousands of slow file operations.
    fn sync_folder(&mut self, f: impl Fn(&Params) -> Params + Send + Sync + 'static) {
        let cur = self.current.clone();
        let files: Vec<PathBuf> = self.files.iter().filter(|p| Some(*p) != cur.as_ref()).cloned().collect();
        self.sync_files(files, f);
    }

    /// Apply `f` to the saved settings of `files`, on a thread (the open photo among them is changed on screen too,
    /// when the result arrives).
    fn sync_files(&mut self, files: Vec<PathBuf>, f: impl Fn(&Params) -> Params + Send + Sync + 'static) {
        self.commit();
        let tx = self.tx.clone();
        self.status = format!("Syncing {} frames…", files.len());
        let f = Arc::new(f);
        std::thread::spawn(move || {
            let _job = crate::saver::job("Syncing settings");
            let mut failed = None;
            let total = files.len();
            let done: Vec<(PathBuf, Meta)> = files.into_iter().filter_map(|p| {
                // One frame that can't be read or saved doesn't end the rest of the sync.
                let r = caught(|| {
                    let q = f(&params_for(&p));
                    write_params(&p, &q).map_err(|e| crate::saver::why(&e))?;
                    Ok(Meta::of(&q))
                });
                r.map_err(|e| failed.get_or_insert(format!("{}: {e}", p.file_name().unwrap_or_default().to_string_lossy())).len()).ok().map(|m| (p, m))
            }).collect();
            let n = done.len();
            let _ = tx.send(Msg::Synced(done, f));
            if let Some(e) = failed {
                let _ = tx.send(Msg::Status(format!("Synced to {n} of {total} frames. Could not save {e}")));
            }
        });
    }

    /// Jump in history. Saved straight away, or an undone edit would come back next time the photo opens.
    fn undo(&mut self, d: isize) {
        self.goto_history((self.hist_pos as isize + d).clamp(0, self.history.len() as isize - 1) as usize);
    }

    fn goto_history(&mut self, i: usize) {
        if i != self.hist_pos {
            self.hist_pos = i;
            self.params = self.history[i].clone();
            self.save();
        }
    }

    fn open_import(&mut self) {
        // The source is filled in with the first card found, when the window first looks.
        self.import_dlg = Some(ImportDlg { src: String::new(), opts: crate::import::ImportOpts::load(), plan: None, shots: Default::default(), planning: None, seen: Default::default(), changed: 0.0, cards: (f64::NEG_INFINITY, vec![]) });
    }

    /// Import from a card: where from, where to, folders and names, a backup copy, then copy on a thread.
    fn import_window(&mut self, ctx: &egui::Context) {
        let Some(d) = &mut self.import_dlg else { return };
        // Plan again when the source or settings change. It reads each photo's date, so it runs on a thread, once
        // typing has paused: a half-typed path such as "/" must not scan the whole disk on the UI thread.
        let want = (d.src.clone(), d.opts.clone());
        let now = ctx.input(|i| i.time);
        if d.seen != want {
            d.seen = want.clone();
            d.changed = now;
        }
        // Cards come and go: look every two seconds, not every frame (on Windows that probes every drive
        // letter, and an empty card reader or a sleeping network drive can take a while to answer).
        if now - d.cards.0 > 2.0 {
            let first = d.cards.0 == f64::NEG_INFINITY;
            d.cards = (now, crate::import::cards());
            if first && d.src.is_empty() && let Some(c) = d.cards.1.first() {
                d.src = c.display().to_string();
            }
        }
        ctx.request_repaint_after(std::time::Duration::from_secs(2));
        if let Some((k, rx)) = &d.planning
            && let Ok(jobs) = rx.try_recv()
        {
            d.plan = Some((k.clone(), jobs));
            d.planning = None;
        }
        let usable = !d.src.trim().is_empty() && Path::new(&d.src).is_dir();
        let stale = d.plan.as_ref().is_none_or(|p| p.0 != want);
        if stale && usable && d.planning.is_none() {
            let wait = 0.4 - (now - d.changed);
            if wait > 0.0 {
                ctx.request_repaint_after(std::time::Duration::from_secs_f64(wait));
            } else {
                let (tx, rx) = std::sync::mpsc::channel();
                let (src, o, shots, c2) = (PathBuf::from(&d.src), d.opts.clone(), d.shots.clone(), ctx.clone());
                std::thread::spawn(move || {
                    let mut cache = std::mem::take(&mut *shots.lock().unwrap());
                    let jobs = crate::import::plan_cached(&src, &o, &mut cache);
                    *shots.lock().unwrap() = cache;
                    let _ = tx.send(jobs);
                    c2.request_repaint();
                });
                d.planning = Some((want.clone(), rx));
            }
        }
        let looking = stale && usable;
        let mut go = false;
        let open = dialog(ctx, "import", "Import photos", 420.0, |ui| {
            ui.spacing_mut().item_spacing.y = 8.0;
            ui.label(caps("From"));
            ui.horizontal(|ui| {
                ui.add(egui::TextEdit::singleline(&mut d.src).hint_text("A memory card's DCIM folder, or any folder").desired_width(ui.available_width() - 80.0));
                if ui.button("Choose…").clicked()
                    && let Some(f) = rfd::FileDialog::new().pick_folder()
                {
                    d.src = f.display().to_string();
                }
            });
            let cards = d.cards.1.clone();
            if !cards.is_empty() {
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new("Cards").size(12.0).color(LABEL));
                    for c in cards {
                        let s = c.display().to_string();
                        if chip(ui, &s, d.src == s).clicked() {
                            d.src = s;
                        }
                    }
                });
            }
            ui.label(caps("To"));
            ui.horizontal(|ui| {
                ui.add(egui::TextEdit::singleline(&mut d.opts.dest).hint_text("Your photo folder").desired_width(ui.available_width() - 80.0));
                if ui.button("Choose…").clicked()
                    && let Some(f) = rfd::FileDialog::new().pick_folder()
                {
                    d.opts.dest = f.display().to_string();
                }
            });
            let mut li = crate::import::LAYOUTS.iter().position(|l| l.0 == d.opts.folders).unwrap_or(0);
            egui::ComboBox::from_id_salt("import_layout").width(ui.available_width()).selected_text(format!("Folders: {}", crate::import::LAYOUTS[li].1)).show_ui(ui, |ui| {
                for (k, l) in crate::import::LAYOUTS.iter().enumerate() {
                    pick(ui, &mut li, k, l.1);
                }
            });
            d.opts.folders = crate::import::LAYOUTS[li].0.to_string();
            let name_box = ui.add(egui::TextEdit::singleline(&mut d.opts.name).hint_text("New names (optional), for example {date}-{n}").desired_width(f32::INFINITY));
            // The name tokens only while naming: most imports keep the camera's names.
            if name_box.has_focus() || !d.opts.name.trim().is_empty() {
                token_chips(ui, &mut d.opts.name);
            }
            ui.horizontal(|ui| {
                let mut on = !d.opts.backup.is_empty();
                ui.label(RichText::new("Second copy to").size(12.0).color(LABEL)).on_hover_text("A backup of every imported photo, for example on an external drive");
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if switch(ui, &mut on).changed() && on
                        && let Some(f) = rfd::FileDialog::new().pick_folder()
                    {
                        d.opts.backup = f.display().to_string();
                    }
                    if !on {
                        d.opts.backup.clear();
                    } else {
                        ui.add(egui::Label::new(RichText::new(&d.opts.backup).size(11.5).color(TEXT2)).truncate());
                    }
                });
            });
            switch_row(ui, "Leave out photos imported before", &mut d.opts.skip_known);
            let (n, new) = d.plan.as_ref().map_or((0, 0), |p| (p.1.len(), p.1.iter().filter(|j| !(d.opts.skip_known && j.known)).count()));
            let first = d.plan.as_ref().and_then(|p| p.1.iter().find(|j| !(d.opts.skip_known && j.known)));
            ui.label(RichText::new(if looking { "Looking for photos…".to_string() } else if d.src.trim().is_empty() { "Choose a card or folder to import from.".to_string() } else if n == 0 { "No photos found there yet.".to_string() } else {
                format!("{new} of {n} photos to import{}", first.map(|j| format!(", for example to {}", j.to.strip_prefix(&d.opts.dest).unwrap_or(&j.to).display())).unwrap_or_default())
            }).size(11.5).color(TEXT2));
            ui.label(RichText::new("Nothing on the card is changed or deleted.").size(11.5).color(TEXT3));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let verb = if new > 0 && !looking { format!("Import {new} photo{}", if new == 1 { "" } else { "s" }) } else { "Import".into() };
                go = primary(ui, &verb, !looking && new > 0 && !d.opts.dest.trim().is_empty()).clicked();
            });
        });
        if go && let Some(d) = self.import_dlg.take() {
            d.opts.save();
            let jobs = d.plan.map(|p| p.1).unwrap_or_default();
            self.import_busy = true;
            let (tx, ctx2, o) = (self.tx.clone(), ctx.clone(), d.opts);
            std::thread::spawn(move || {
                let _job = crate::saver::job("Importing");
                let tx2 = tx.clone();
                let c3 = ctx2.clone();
                let (done, errs) = crate::import::run(&jobs, &o, &move |i, n| {
                    let _ = tx2.send(Msg::Status(format!("Importing {i} of {n}…")));
                    c3.request_repaint();
                });
                let _ = tx.send(Msg::Imported(done, errs));
                ctx2.request_repaint();
            });
        } else if !open {
            self.import_dlg = None;
        }
    }

    /// Choose what Paste or Sync copies, then do it.
    fn paste_window(&mut self, ctx: &egui::Context) {
        let Some(sync) = self.paste_dlg else { return };
        let mut go = false;
        // Sync changes many files at once: the button says how many.
        let others = self.files.iter().filter(|f| Some(*f) != self.current.as_ref()).count();
        let groups = &mut self.paste_groups;
        let open = dialog(ctx, "paste", if sync { "Sync settings to the folder" } else { "Paste settings" }, 360.0, |ui| {
            ui.label(RichText::new(if sync { "Copy these groups of this photo's settings to every photo in the folder." } else { "Copy these groups of the copied settings to this photo." }).size(12.0).color(TEXT2));
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                if small_action(ui, "All", false).clicked() {
                    groups.iter_mut().for_each(|g| *g = true);
                }
                if small_action(ui, "None", false).clicked() {
                    groups.iter_mut().for_each(|g| *g = false);
                }
                if small_action(ui, "Look only", false).on_hover_text("Everything except geometry, retouching and the film conversion").clicked() {
                    *groups = develop::paste_defaults();
                }
            });
            ui.add_space(4.0);
            ui.columns(2, |c| {
                let half = develop::PASTE_GROUPS.len().div_ceil(2);
                for (i, (name, _, _)) in develop::PASTE_GROUPS.iter().enumerate() {
                    c[i / half].checkbox(&mut groups[i], RichText::new(*name).size(12.0));
                }
            });
            ui.add_space(10.0);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let verb = if sync { format!("Sync to {others} photo{}", if others == 1 { "" } else { "s" }) } else { "Paste".into() };
                go = primary(ui, &verb, groups.iter().any(|g| *g) && (!sync || others > 0)).clicked();
            });
        });
        if go {
            let on = self.paste_groups.clone();
            if sync {
                let me = self.params.clone();
                self.sync_folder(move |other| other.with_parts_of(&me, &on));
            } else {
                self.paste_settings(matches!(self.module, Module::Library | Module::Cull));
            }
        }
        if go || !open {
            self.paste_dlg = None;
        }
    }

    /// Batch rename: pattern with tokens, a live preview, then rename on a background thread.
    fn rename_window(&mut self, ctx: &egui::Context) {
        let Some(d) = &mut self.rename_dlg else { return };
        if d.previewed != (d.pattern.clone(), d.roll.clone()) {
            d.previewed = (d.pattern.clone(), d.roll.clone());
            let first: Vec<PathBuf> = d.files.iter().take(4).cloned().collect();
            let name = |p: &Path| p.file_name().unwrap_or_default().to_string_lossy().to_string();
            d.preview = crate::rename::plan(&first, &d.pattern, &d.roll).into_iter().filter(|(a, _)| first.contains(a)).map(|(a, b)| (name(&a), name(&b))).collect();
        }
        let mut go = false;
        let title = format!("Rename {} photo{}", d.files.len(), if d.files.len() == 1 { "" } else { "s" });
        let open = dialog(ctx, "rename", &title, 380.0, |ui| {
            ui.add(egui::TextEdit::singleline(&mut d.pattern).desired_width(f32::INFINITY));
            token_chips(ui, &mut d.pattern);
            ui.add(egui::TextEdit::singleline(&mut d.roll).hint_text("Roll number (for {roll})").desired_width(f32::INFINITY));
            ui.add_space(6.0);
            for (a, b) in &d.preview {
                ui.label(RichText::new(format!("{a}  →  {b}")).monospace().size(11.0).color(TEXT2));
            }
            if d.files.len() > 4 {
                ui.label(RichText::new("…").color(TEXT3));
            }
            ui.label(RichText::new("Edits, Lightroom .xmp files and virtual copies are renamed too, and RAW+JPEG pairs keep matching names. Undo from the right-click menu.").size(11.5).color(TEXT2));
            go = primary(ui, "Rename", !d.pattern.trim().is_empty()).clicked();
        });
        if go {
            let (files, pattern, roll) = (d.files.clone(), d.pattern.clone(), d.roll.clone());
            self.commit();
            let (tx, ctx2) = (self.tx.clone(), ctx.clone());
            self.status = "Renaming…".into();
            std::thread::spawn(move || {
                let _job = crate::saver::job("Renaming");
                // Until `Msg::Renamed` is taken in: an edit saved while the files move would land under an old name.
                for d in files.iter().filter_map(|f| f.parent()).collect::<std::collections::BTreeSet<_>>() {
                    crate::saver::pause(d);
                }
                let r = caught(|| {
                    let plan = crate::rename::plan(&files, &pattern, &roll);
                    crate::rename::apply(&plan).map(|_| plan)
                });
                let _ = tx.send(Msg::Renamed(r));
                ctx2.request_repaint();
            });
        }
        if go || !open {
            self.rename_dlg = None;
        }
    }

    /// Pick a GPX track, then read it and the capture times of `files` off the UI thread.
    fn start_geotag(&mut self, ctx: &egui::Context, files: Vec<PathBuf>) {
        let Some(gpx) = rfd::FileDialog::new().set_title("Choose a GPX track").add_filter("GPX track", &["gpx"]).pick_file() else { return };
        self.status = "Reading the track…".into();
        let (tx, ctx) = (self.tx.clone(), ctx.clone());
        std::thread::spawn(move || {
            let r = crate::geotag::read_gpx(&gpx).map(|track| {
                let files: Vec<(PathBuf, Option<i64>)> = files.par_iter().filter(|f| load::copy_of(f).is_none())
                    .map(|f| (f.clone(), crate::lens::shot(f).and_then(|s| crate::geotag::camera_seconds(&s.taken)))).collect();
                let times: Vec<i64> = files.iter().filter_map(|f| f.1).collect();
                let offset = crate::geotag::guess_offset(&track, &times);
                GeoDlg { name: gpx.file_name().unwrap_or_default().to_string_lossy().to_string(), track, files, offset }
            });
            let _ = tx.send(Msg::Geo(r));
            ctx.request_repaint();
        });
    }

    fn geotag_window(&mut self, ctx: &egui::Context) {
        let Some(d) = &mut self.geo_dlg else { return };
        let placed: Vec<(PathBuf, crate::geotag::Gps)> = d.files.iter()
            .filter_map(|(f, t)| Some((f.clone(), crate::geotag::locate(&d.track, (*t)? - d.offset as i64 * 60)?))).collect();
        let mut go = false;
        let open = dialog(ctx, "geotag", "Geotag from a GPX track", 380.0, |ui| {
            let (a, b) = (d.track.first().map(|p| p.t).unwrap_or(0), d.track.last().map(|p| p.t).unwrap_or(0));
            ui.label(RichText::new(format!("{} has {} points over {:.1} hours.", d.name, d.track.len(), (b - a) as f32 / 3600.0)).size(12.0).color(TEXT2));
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.label(RichText::new("Camera clock").size(12.0).color(LABEL));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui.button("Guess").on_hover_text("Finds the time zone that puts the most photos on the track").clicked() {
                        let times: Vec<i64> = d.files.iter().filter_map(|f| f.1).collect();
                        d.offset = crate::geotag::guess_offset(&d.track, &times);
                    }
                    if ui.button("+").clicked() {
                        d.offset = (d.offset + 15).min(14 * 60);
                    }
                    ui.label(RichText::new(format!("UTC{:+}:{:02}", d.offset / 60, (d.offset % 60).abs())).monospace().size(12.0));
                    if ui.button("−").clicked() {
                        d.offset = (d.offset - 15).max(-14 * 60);
                    }
                });
            });
            ui.label(RichText::new("The time zone the camera's clock was set to. A camera an hour fast in UTC+1 is UTC+2.").size(11.5).color(TEXT2));
            ui.add_space(6.0);
            let no_time = d.files.iter().filter(|f| f.1.is_none()).count();
            let mut msg = format!("{} of {} photos fall on the track.", placed.len(), d.files.len());
            if no_time > 0 {
                msg += &format!(" {no_time} have no capture time.");
            }
            ui.label(RichText::new(msg).size(12.0));
            ui.label(RichText::new("Locations are saved with the edits. Exports include them only when you switch on Location in Print.").size(11.5).color(TEXT2));
            go = primary(ui, &format!("Place {} photos", placed.len()), !placed.is_empty()).clicked();
        });
        if go {
            self.commit();
            let mut n = 0;
            for (f, g) in &placed {
                let mut p = if self.current.as_ref() == Some(f) { self.params.clone() } else { params_for(f) };
                p.gps = Some((*g).into());
                crate::saver::save(f, &p);
                n += 1;
                self.meta.insert(f.clone(), Meta::of(&p));
                if self.current.as_ref() == Some(f) {
                    self.params.gps = p.gps;
                    for h in &mut self.history {
                        h.gps = p.gps;
                    }
                }
            }
            self.status = format!("Placed {n} photos on the map");
        }
        if go || !open {
            self.geo_dlg = None;
        }
    }

    /// Export settings: format, size and quality, then the file or folder dialog.
    fn export_window(&mut self, ctx: &egui::Context) {
        let Some(all) = self.export_dialog else { return };
        let mut go = false;
        let n = if all { self.print_frames().len() } else { 1 };
        // Print here means a file (JPEG, TIFF, PNG), not paper: the title says so, since the Proof menu talks about printers.
        let title = if !all { "Print to file".to_string() } else { format!("Print {n} frame{} to files", if n == 1 { "" } else { "s" }) };
        let open = dialog(ctx, "print", &title, 320.0, |ui| {
                // The settings scroll; the note and the Print button below them stay in view.
                let max_h = (ui.ctx().content_rect().height() - 300.0).max(160.0);
                fit_scroll(ui, "print_body", max_h, |ui| {
                ui.spacing_mut().item_spacing.y = 8.0;
                // Saved presets: pick one to use its settings, or save these under a name.
                ui.horizontal(|ui| {
                    ui.label(caps("Preset"));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let cur = self.export_presets.iter().position(|x| x.opts() == self.export && x.ext == self.export.ext);
                        if let Some(i) = cur
                            && small_action(ui, "Delete", false).on_hover_text("Delete this preset").clicked()
                        {
                            self.export_presets.remove(i);
                            if let Err(e) = crate::ExportPreset::save_all(&self.export_presets) {
                                self.status = format!("Could not save presets: {e}");
                            }
                        }
                        let shown = cur.map_or("Choose…".to_string(), |i| self.export_presets[i].name.clone());
                        egui::ComboBox::from_id_salt("export_preset").width(ui.available_width() - 8.0).selected_text(shown).show_ui(ui, |ui| {
                            if self.export_presets.is_empty() {
                                ui.label(RichText::new("No presets yet. Save the settings below with a name.").size(11.5).color(TEXT3));
                            }
                            for x in &self.export_presets {
                                if picked(ui, false, &x.name).clicked() {
                                    self.export = x.opts();
                                }
                            }
                        });
                    });
                });
                let o = &mut self.export;
                ui.label(caps("Format"));
                let exts = ["jpg", "tif", "png"];
                let mut i = exts.iter().position(|e| *e == o.ext).unwrap_or(0);
                segmented(ui, &mut i, &["JPEG", "TIFF 16-bit", "PNG"]);
                o.ext = exts[i];
                ui.label(caps("Size"));
                let sizes = [0, 4096, 2048, 1080];
                let printing = o.print[0] > 0.0;
                let custom = o.short_edge > 0 || o.megapixels > 0.0 || !sizes.contains(&o.long_edge);
                let mut j = if printing { 5 } else if custom { 4 } else { sizes.iter().position(|v| *v == o.long_edge).unwrap_or(0) };
                segmented(ui, &mut j, &["Full", "4096", "2048", "1080", "Custom", "Paper"]);
                if j == 4 {
                    o.print[0] = 0.0;
                    // Custom: long edge, short edge or megapixels, typed in.
                    let mut by = if o.short_edge > 0 { 1 } else if o.megapixels > 0.0 { 2 } else { 0 };
                    let was = by;
                    segmented(ui, &mut by, &["Long edge", "Short edge", "Megapixels"]);
                    if by != was || !custom {
                        let px = [o.long_edge, o.short_edge].into_iter().find(|v| *v > 0 && !sizes.contains(v)).unwrap_or(3000);
                        (o.long_edge, o.short_edge, o.megapixels) = match by { 1 => (0, px.min(20000), 0.0), 2 => (0, 0, 12.0), _ => (px.max(1), 0, 0.0) };
                    }
                    ui.horizontal(|ui| {
                        match by {
                            1 => { ui.add(egui::DragValue::new(&mut o.short_edge).range(16..=60000).speed(10).suffix(" px")); }
                            2 => { ui.add(egui::DragValue::new(&mut o.megapixels).range(0.1..=400.0).speed(0.1).max_decimals(1).suffix(" MP")); }
                            _ => { ui.add(egui::DragValue::new(&mut o.long_edge).range(16..=60000).speed(10).suffix(" px")); }
                        }
                        ui.label(RichText::new(match by { 1 => "the shorter side", 2 => "in total, keeping the shape", _ => "the longer side" }).size(11.5).color(TEXT2));
                    });
                } else if j != 5 {
                    (o.short_edge, o.megapixels) = (0, 0.0);
                }
                if j == 5 {
                    (o.short_edge, o.megapixels) = (0, 0.0);
                    if !printing {
                        let (_, a, b) = crate::output::PAPERS[2];
                        o.print = [a, b, o.print[2].max(72.0)];
                    }
                    o.long_edge = 0;
                    let cur = crate::output::PAPERS.iter().position(|p| (p.1 - o.print[0]).abs() < 0.01 && (p.2 - o.print[1]).abs() < 0.01).unwrap_or(2);
                    let mut pi = cur;
                    egui::ComboBox::from_id_salt("paper").width(140.0).selected_text(crate::output::PAPERS[pi].0).show_ui(ui, |ui| {
                        for (k, p) in crate::output::PAPERS.iter().enumerate() {
                            pick(ui, &mut pi, k, p.0);
                        }
                    });
                    if pi != cur {
                        o.print = [crate::output::PAPERS[pi].1, crate::output::PAPERS[pi].2, o.print[2]];
                    }
                    let dpis = [240.0, 300.0, 360.0];
                    let mut di = dpis.iter().position(|d| *d == o.print[2]).unwrap_or(1);
                    segmented(ui, &mut di, &["240 dpi", "300 dpi", "360 dpi"]);
                    o.print[2] = dpis[di];
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("Fill the paper (crop)").size(12.0).color(LABEL));
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| switch(ui, &mut o.print_fill));
                    });
                    ui.label(RichText::new(format!("{:.0} × {:.0} px at {:.0} dpi, turned to match the photo. {}", o.print[0] * o.print[2], o.print[1] * o.print[2], o.print[2],
                        if o.print_fill { "The photo is cropped to the paper's shape." } else { "White margins fill the difference in shape." })).size(11.5).color(TEXT2));
                } else if j < 4 {
                    o.print[0] = 0.0;
                    o.long_edge = sizes[j];
                }
                if o.ext == "jpg" {
                    let mut q = o.quality as f32;
                    slider(ui, "Quality", &mut q, 50.0, 100.0, 92.0, None);
                    o.quality = q as u8;
                    ui.horizontal(|ui| {
                        let mut on = o.max_kb > 0;
                        ui.label(RichText::new("Limit file size").size(12.0).color(LABEL)).on_hover_text("Lowers the quality until each file fits, for sites and forms with an upload limit");
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            switch(ui, &mut on);
                            if on {
                                if o.max_kb == 0 {
                                    o.max_kb = 1000;
                                }
                                ui.add(egui::DragValue::new(&mut o.max_kb).range(20..=100_000).speed(10).suffix(" KB"));
                            }
                        });
                        if !on {
                            o.max_kb = 0;
                        }
                    });
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("HDR (gain map)").size(12.0).color(LABEL)).on_hover_text("Adds a gain map to the JPEG. HDR screens (recent phones, Macs, Chrome) show brighter highlights; every other viewer shows the normal picture");
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| switch(ui, &mut o.hdr));
                    });
                    if o.hdr {
                        ui.label(RichText::new("Highlights glow up to 2 stops brighter on HDR screens, such as recent phones, Macs and Chrome. Everywhere else it shows as a normal JPEG.").size(11.5).color(TEXT2));
                    }
                }
                ui.label(caps("Colour space"));
                let mut si = crate::colour::Space::ALL.iter().position(|x| x.0 == o.space).unwrap_or(0);
                segmented(ui, &mut si, &crate::colour::Space::ALL.map(|x| x.1));
                o.space = crate::colour::Space::ALL[si].0;
                let mut note = o.space.hint().to_string();
                if o.space != crate::colour::Space::Srgb {
                    if o.ext == "jpg" && o.hdr {
                        note = "HDR JPEGs are always sRGB.".into();
                    } else if o.space == crate::colour::Space::ProPhoto && o.ext != "tif" {
                        note = "ProPhoto is too wide for 8 bits, so smooth skies may show bands. Use 16-bit TIFF instead.".into();
                    } else {
                        note += ". The profile is embedded in the file.";
                    }
                }
                ui.label(RichText::new(note).size(11.5).color(TEXT2));
                ui.label(caps("Output sharpening"));
                let mut k = o.out_sharp as usize;
                segmented(ui, &mut k, &["None", "Screen", "Matte", "Glossy"]);
                o.out_sharp = k as u8;
                if k > 0 {
                    let mut a = o.out_sharp_amt as usize;
                    segmented(ui, &mut a, &["Low", "Standard", "High"]);
                    o.out_sharp_amt = a as u8;
                    ui.label(RichText::new(if k == 1 { "A light touch for the final pixel size, for screens and the web." } else { "Made for the paper and its resolution, so it looks a little crisp on screen and right on paper." }).size(11.5).color(TEXT2));
                }
                disclose(ui, "Watermark", "wm", |ui| {
                    ui.add(egui::TextEdit::singleline(&mut o.wm_text).hint_text("© Your name").desired_width(f32::INFINITY));
                    ui.horizontal(|ui| {
                        let logo = if o.wm_logo.is_empty() { "Logo image…".to_string() } else { Path::new(&o.wm_logo).file_name().unwrap_or_default().to_string_lossy().to_string() };
                        if ui.button(logo).on_hover_text("A PNG with transparency works best. It replaces the text").clicked()
                            && let Some(f) = rfd::FileDialog::new().add_filter("Image", &["png", "jpg", "jpeg", "webp"]).pick_file()
                        {
                            o.wm_logo = f.display().to_string();
                        }
                        if !o.wm_logo.is_empty() && ui.small_button("Remove").clicked() {
                            o.wm_logo.clear();
                        }
                    });
                    let mut pos = o.wm_pos as usize;
                    segmented(ui, &mut pos, &["↘", "↙", "↗", "↖", "Centre"]);
                    o.wm_pos = pos as u8;
                    slider(ui, "Size", &mut o.wm_size, 1.0, 20.0, 4.0, None);
                    slider(ui, "Opacity", &mut o.wm_opacity, 10.0, 100.0, 70.0, None);
                });
                disclose(ui, "File names & details", "names", |ui| {
                    ui.add(egui::TextEdit::singleline(&mut o.name).hint_text("{name}  ·  try Roll {roll}-{n} {stock}").desired_width(f32::INFINITY));
                    token_chips(ui, &mut o.name);
                    ui.add(egui::TextEdit::singleline(&mut o.roll).hint_text("Roll number").desired_width(f32::INFINITY));
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("Camera, lens, roll & stock in JPEG").size(12.0).color(LABEL));
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| switch(ui, &mut o.meta));
                    });
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("Your name, copyright and contact").size(12.0).color(LABEL))
                            .on_hover_text("From Settings › Your details, plus each photo's title and caption");
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| switch(ui, &mut o.copyright));
                    });
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("Location (GPS), if the photo has one").size(12.0).color(LABEL))
                            .on_hover_text("Off by default, so shared photos don't show where they were taken");
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| switch(ui, &mut o.gps));
                    });
                });
                if all && self.export_sel.is_empty() {
                    switch_row(ui, "Include subfolders, keep the folder tree", &mut o.tree);
                }
                disclose(ui, "Print sets", "sets", |ui| {
                    for (k, (name, canvas, long, _)) in crate::output::SETS.iter().enumerate() {
                        let what = if canvas[0] > 0 { format!("{name}  {}×{}", canvas[0], canvas[1]) } else { format!("{name}  {long} px") };
                        ui.checkbox(&mut self.export_sets[k], what);
                    }
                    ui.label(RichText::new("One click makes each set in its own subfolder, padded to shape with the border colour.").size(11.5).color(TEXT2));
                });
                });
                ui.label(RichText::new("Prints hold only the picture and your copyright unless you add the details above. GPS is left out unless you switch it on, and serial numbers are never included.").size(11.5).color(TEXT2));
                ui.add_space(4.0);
                // Save as a preset at the end, once the settings are chosen.
                ui.horizontal(|ui| {
                    let r = ui.add(egui::TextEdit::singleline(&mut self.export_preset_name).hint_text("Save as preset, for example Lab prints").desired_width(ui.available_width() - 64.0));
                    let enter = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                    let name = self.export_preset_name.trim().to_string();
                    if (ui.add_enabled(!name.is_empty(), egui::Button::new("Save")).clicked() || enter) && !name.is_empty() {
                        let pr = crate::ExportPreset::of(&name, &self.export);
                        match self.export_presets.iter_mut().find(|x| x.name.eq_ignore_ascii_case(&name)) {
                            Some(x) => *x = pr,
                            None => self.export_presets.push(pr),
                        }
                        self.export_presets.sort_by_key(|x| x.name.to_lowercase());
                        self.status = match crate::ExportPreset::save_all(&self.export_presets) { Ok(()) => format!("Saved the export preset {name}"), Err(e) => format!("Could not save presets: {e}") };
                        self.export_preset_name.clear();
                    }
                });
                ui.add_space(4.0);
                let sets = self.export_sets.iter().any(|b| *b);
                go = primary(ui, if sets { "Print sets to folder…" } else if all { "Print to folder…" } else { "Print to file…" }, true).clicked();
            });
        if go || !open {
            self.export_dialog = None;
        }
        if go {
            self.export.save();
            if self.export_sets.iter().any(|b| *b) {
                let files = if !all { self.current.iter().cloned().collect() } else { self.print_frames() };
                self.export_set_files(files);
            } else if all { self.export_all() } else { self.export_current() }
        }
    }

    // ---------- tools on the photo ----------

    fn to_frame(&self, uv: egui::Vec2) -> [f32; 2] {
        let [cw, ch, ox, oy, fw, fh, fox, foy] = self.view_map;
        [(uv.x * cw - ox + fox) / fw, (uv.y * ch - oy + foy) / fh]
    }

    /// The rendered colour at a sample point, averaged over 3×3 pixels.
    fn sample_rgb(&self, f: [f32; 2]) -> Option<[u8; 3]> {
        let ci = self.last_rgb.as_ref()?;
        let [cw, ch, ox, oy, ..] = self.view_map;
        let [pw, ph] = self.photo_wh;
        let (sx, sy) = (ci.size[0] as f32 / cw, ci.size[1] as f32 / ch);
        let (x, y) = (((ox + f[0] * pw) * sx) as i64, ((oy + f[1] * ph) * sy) as i64);
        let mut sum = [0u32; 3];
        for dy in -1..=1 {
            for dx in -1..=1 {
                let (xx, yy) = ((x + dx).clamp(0, ci.size[0] as i64 - 1) as usize, (y + dy).clamp(0, ci.size[1] as i64 - 1) as usize);
                let c = ci.pixels[yy * ci.size[0] + xx];
                sum = [sum[0] + c.r() as u32, sum[1] + c.g() as u32, sum[2] + c.b() as u32];
            }
        }
        Some(sum.map(|v| (v / 9) as u8))
    }

    /// Targeted adjustment on the photo: press on a colour, then drag up to raise or down to lower the curve
    /// regions or mixer bands that colour belongs to. The colour is picked once, when the drag starts.
    fn target_tool(&mut self, ui: &Ui, resp: &egui::Response, r: Rect) {
        ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeVertical);
        if resp.drag_started()
            && let Some(p) = ui.input(|i| i.pointer.press_origin())
        {
            let uv = (p - r.min) / r.size();
            let [cw, ch, ox, oy, ..] = self.view_map;
            let [pw, ph] = self.photo_wh;
            let f = [(uv.x * cw - ox) / pw, (uv.y * ch - oy) / ph];
            self.target_hit = ((0.0..=1.0).contains(&f[0]) && (0.0..=1.0).contains(&f[1])).then(|| self.sample_rgb(f)).flatten().map(develop::target_at);
        }
        if resp.dragged()
            && let Some(t) = self.target_hit
        {
            // Half a slider unit per screen point; hold Shift for fine steps.
            let fine = if ui.input(|i| i.modifiers.shift) { 0.15 } else { 0.5 };
            develop::apply_target(&mut self.params, &t, self.target_mode, -resp.drag_delta().y * fine);
        }
        if resp.drag_stopped() {
            self.target_hit = None;
        }
        if let (Some(p), Some(t)) = (resp.hover_pos(), self.target_hit) {
            let names = ["Red", "Orange", "Yellow", "Green", "Aqua", "Blue", "Purple", "Magenta"];
            let label = if self.target_mode == 0 {
                let i = (0..4).max_by(|a, b| t.tone[*a].total_cmp(&t.tone[*b])).unwrap_or(0);
                ["Shadows", "Darks", "Lights", "Highlights"][i].to_string()
            } else if t.sat <= 0.04 {
                "Grey: no colour to change".to_string()
            } else {
                let (a, b, f) = t.bands;
                if f < 0.25 { names[a].into() } else if f > 0.75 { names[b].into() } else { format!("{} and {}", names[a], names[b]) }
            };
            let pt = ui.painter_at(r);
            pt.text(p + vec2(14.0, 14.0), Align2::LEFT_TOP, label, FontId::new(11.5, semi()), Color32::WHITE);
        }
    }

    /// Sample tool: click to pin a colour readout (up to 8), right-click one to remove it. Pins are always drawn.
    fn sample_marks(&mut self, ui: &mut Ui, resp: &egui::Response, r: Rect, active: bool) {
        let [cw, ch, ox, oy, ..] = self.view_map;
        let [pw, ph] = self.photo_wh;
        let to_s = |f: [f32; 2]| r.min + vec2((ox + f[0] * pw) / cw * r.width(), (oy + f[1] * ph) / ch * r.height());
        if active {
            ui.ctx().set_cursor_icon(egui::CursorIcon::Crosshair);
            if let Some(p) = resp.interact_pointer_pos() {
                let near = self.samples.iter().position(|f| to_s(*f).distance(p) < 10.0);
                if resp.secondary_clicked() {
                    if let Some(i) = near {
                        self.samples.remove(i);
                    }
                } else if resp.clicked() && near.is_none() && self.samples.len() < 8 {
                    let uv = (p - r.min) / r.size();
                    let f = [(uv.x * cw - ox) / pw, (uv.y * ch - oy) / ph];
                    if (0.0..=1.0).contains(&f[0]) && (0.0..=1.0).contains(&f[1]) {
                        self.samples.push(f);
                    }
                }
            }
        }
        let pt = ui.painter_at(r);
        for (k, f) in self.samples.iter().enumerate() {
            let c = to_s(*f);
            pt.circle_stroke(c, 7.0, Stroke::new(3.0, Color32::from_black_alpha(140)));
            pt.circle_stroke(c, 7.0, Stroke::new(1.5, Color32::WHITE));
            pt.text(c + vec2(10.0, -10.0), Align2::LEFT_CENTER, format!("{}", k + 1), FontId::new(11.0, semi()), Color32::WHITE);
        }
    }

    /// Chart tool on the photo: drag the four numbered corners onto the centres of the chart's corner patches
    /// (or drag inside to move it). Each patch shows its reference colour, so a misplaced grid stands out.
    fn chart_tool(&mut self, ui: &Ui, resp: &egui::Response, r: Rect) {
        let corners = self.chart.q.map(|f| self.to_screen(r, f));
        let inside = |p: Pos2| {
            // Inside the quad: same side of all four edges.
            let s: [f32; 4] = std::array::from_fn(|i| { let (a, b) = (corners[i], corners[(i + 1) % 4]); (b - a).x * (p - a).y - (b - a).y * (p - a).x });
            s.iter().all(|v| *v >= 0.0) || s.iter().all(|v| *v <= 0.0)
        };
        if resp.drag_started()
            && let Some(p) = ui.input(|i| i.pointer.press_origin())
        {
            self.chart.grab = corners.iter().position(|c| c.distance(p) < 16.0).or(inside(p).then_some(4));
        }
        if resp.dragged()
            && let (Some(g), Some(p)) = (self.chart.grab, resp.interact_pointer_pos())
        {
            let f = self.to_frame((p - r.min) / r.size());
            if g < 4 {
                self.chart.q[g] = f.map(|v| v.clamp(0.0, 1.0));
            } else {
                let was = self.to_frame((p - resp.drag_delta() - r.min) / r.size());
                let d = [f[0] - was[0], f[1] - was[1]];
                let lo = [0, 1].map(|k| self.chart.q.iter().map(|q| q[k]).fold(1.0, f32::min));
                let hi = [0, 1].map(|k| self.chart.q.iter().map(|q| q[k]).fold(0.0, f32::max));
                let d = [d[0].clamp(-lo[0], 1.0 - hi[0]), d[1].clamp(-lo[1], 1.0 - hi[1])];
                for q in &mut self.chart.q {
                    (q[0], q[1]) = (q[0] + d[0], q[1] + d[1]);
                }
            }
            self.chart.fit = None;
        }
        if resp.drag_stopped() {
            self.chart.grab = None;
        }
        let pt = ui.painter_at(r);
        let t = &self.chart.target;
        let sq = corners.map(|c| [c.x, c.y]);
        // A third of the patch: big enough to compare, small enough to see the patch around it.
        let half = (crate::calib::sample_half(t, &sq, 1.0) * 0.55).max(2.0);
        for i in 0..t.rows * t.cols {
            let Some(lab) = t.lab[i] else { continue };
            let c = crate::calib::patch_center(t, &sq, i / t.cols, i % t.cols);
            let rect = Rect::from_center_size(pos2(c[0], c[1]), vec2(half, half) * 2.0);
            pt.rect_filled(rect, 1.0, lin(crate::calib::lab_to_rgb(lab).map(|v| v.clamp(0.0, 1.0))));
            pt.rect_stroke(rect, 1.0, Stroke::new(1.0, Color32::from_black_alpha(160)), egui::StrokeKind::Outside);
        }
        for i in 0..4 {
            pt.line_segment([corners[i], corners[(i + 1) % 4]], Stroke::new(1.0, Color32::from_white_alpha(140)));
        }
        // Which patch marker 1 belongs on, on the photo itself.
        let first = if t.cols == 6 && t.rows == 4 { "dark skin" } else { "A1" };
        let tag = pt.layout_no_wrap(first.into(), FontId::new(11.0, semi()), Color32::WHITE);
        let at = corners[0] + vec2(-14.0 - tag.size().x, -8.0 - tag.size().y);
        pt.rect_filled(Rect::from_min_size(at, tag.size()).expand(3.0), 3.0, Color32::from_black_alpha(170));
        pt.galley(at, tag, Color32::WHITE);
        for (i, c) in corners.iter().enumerate() {
            pt.circle_filled(*c, 9.0, Color32::from_black_alpha(170));
            pt.circle_stroke(*c, 9.0, Stroke::new(1.5, Color32::WHITE));
            pt.text(*c, Align2::CENTER_CENTER, format!("{}", i + 1), FontId::new(11.0, semi()), Color32::WHITE);
        }
        if let Some(h) = resp.hover_pos() {
            let icon = if corners.iter().any(|c| c.distance(h) < 16.0) { egui::CursorIcon::Crosshair } else if inside(h) { egui::CursorIcon::Grab } else { egui::CursorIcon::Default };
            ui.ctx().set_cursor_icon(icon);
        }
    }

    /// The settings panel while the chart tool is on: which chart, a name, and Build.
    fn chart_panel(&mut self, ui: &mut Ui) {
        let mut done = false;
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            egui::Frame::new().inner_margin(egui::Margin::symmetric(16, 12)).show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Chart calibration").size(14.0).family(semi()).color(TEXT));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| done = ui.button("Done").clicked());
                });
                ui.add_space(6.0);
                ui.label(RichText::new("Shoot or scan the chart under the same light as your photos, without clipping the white patch. Then drag the numbered markers onto the centres of the corner patches.").size(12.0).color(TEXT2));
                ui.add_space(4.0);
                let first = if self.chart.target.cols == 6 { "1 on dark skin (brown), 2 on bluish green, 3 on black and 4 on white" } else { "1 on A1, 2 on the last patch of row A, 3 on the last patch of the last row and 4 on the first patch of the last row" };
                ui.label(RichText::new(first).size(12.0).color(TEXT2));
                ui.add_space(10.0);
                ui.label(caps("Chart"));
                ui.horizontal(|ui| {
                    let cc = self.chart.target.cols == 6 && self.chart.target.rows == 4 && self.chart.target.name == "ColorChecker 24";
                    if small_action(ui, "ColorChecker 24", cc).clicked() {
                        self.chart.target = crate::calib::colorchecker();
                        self.chart.fit = None;
                    }
                    if small_action(ui, if cc { "IT8 reference…" } else { &self.chart.target.name }, !cc).on_hover_text("For an IT8.7 chart, open the reference file (CGATS .txt) that came with it").clicked()
                        && let Some(f) = rfd::FileDialog::new().add_filter("IT8 reference", &["txt", "it8", "cie", "cgats"]).pick_file()
                    {
                        let name = f.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
                        match std::fs::read_to_string(&f).map_err(|e| e.to_string()).and_then(|t| crate::calib::parse_cgats(&t, &name)) {
                            Ok(t) => {
                                self.chart.target = t;
                                self.chart.fit = None;
                            }
                            Err(e) => self.chart.fit = Some(Err(format!("Could not read the reference file: {e}"))),
                        }
                    }
                });
                ui.add_space(10.0);
                ui.label(caps("Profile name"));
                ui.add(egui::TextEdit::singleline(&mut self.chart.name).hint_text("for example X-T5 daylight, or Scanner + CRI light").desired_width(ui.available_width()));
                ui.add_space(8.0);
                let can = self.photo.is_some() && !self.chart.name.trim().is_empty() && !self.chart.busy;
                if primary(ui, if self.chart.busy { "Building…" } else { "Build profile" }, can).on_disabled_hover_text("Name the profile first").clicked() {
                    self.build_chart_profile(ui.ctx());
                }
                ui.add_space(8.0);
                match &self.chart.fit {
                    Some(Ok(f)) => {
                        ui.label(RichText::new(format!("Average colour error ΔE {:.1} → {:.1} (worst patch {:.1}), from {} patches.", f.de_before, f.de_after, f.de_worst, f.used)).size(12.0).color(TEXT));
                        ui.label(RichText::new("Saved and applied to this photo. For other photos, pick it under Calibration › Profile or paste these settings onto them. Set white balance on the chart's grey patch as usual.").size(11.5).color(TEXT2));
                        if f.de_after > 6.0 {
                            ui.label(RichText::new("The error is still high. Check that each marker sits on the right patch.").size(11.5).color(WARN));
                        }
                    }
                    Some(Err(e)) => {
                        ui.label(RichText::new(e).size(12.0).color(WARN));
                    }
                    None => {}
                }
            });
        });
        if done {
            self.tool = Tool::None;
        }
    }

    /// Measure the chart on the uncorrected frame, fit, save and apply the profile.
    /// Measures on a worker thread (a full geometry pass of the preview), so the window never stalls.
    fn build_chart_profile(&mut self, ctx: &egui::Context) {
        let Some(ph) = &self.photo else { return };
        let (src, p) = (ph.preview.clone(), Params { crop: [0.0; 4], profile: None, ..self.params.clone() });
        let (target, q, name) = (self.chart.target.clone(), self.chart.q, self.chart.name.trim().to_string());
        let (tx, ctx, generation) = (self.tx.clone(), ctx.clone(), self.photo_gen);
        self.chart.busy = true;
        std::thread::spawn(move || {
            let frame = develop::geometry(&src, &p);
            let fit = crate::calib::fit(&target, &crate::calib::sample(&frame, &target, &q));
            let _ = tx.send(Msg::ChartFit(generation, name, fit));
            ctx.request_repaint();
        });
    }

    /// Save and apply a fitted profile (or show why it failed).
    fn finish_chart_profile(&mut self, name: String, fit: Result<crate::calib::Fit, String>) {
        if let Ok(f) = &fit {
            let prof = crate::calib::ColorProfile { name: name.clone(), m: f.m };
            match prof.install() {
                Ok(_) => {
                    self.set_profile(Some(prof));
                    self.profiles = crate::calib::saved();
                    self.status = format!("Saved profile {name}");
                }
                Err(e) => {
                    self.chart.fit = Some(Err(format!("Could not save the profile: {e}")));
                    return;
                }
            }
        }
        self.chart.fit = Some(fit);
    }

    /// Switch the colour profile. A film base and locked levels were measured through the old one, so they move
    /// with it: the base exactly (it is an average of pixels), locked levels by measuring again.
    fn set_profile(&mut self, new: Option<crate::calib::ColorProfile>) {
        let old = self.params.profile.take();
        let np = &mut self.params.neg;
        if let Some(b) = np.base {
            np.base = Some(crate::calib::reprofile(b, old.as_ref(), new.as_ref()));
        }
        if np.levels.is_some()
            && let Some(ph) = &self.photo
        {
            let geo = develop::geometry(&ph.preview, &Params { neg: np.clone(), profile: new.clone(), ..Default::default() });
            np.levels = Some(negative::analyse(&geo, np).1);
        }
        self.params.profile = new;
    }

    /// The film base found when the photo was opened (measured without a profile), as this photo's profile sees it.
    fn auto_base(&self) -> Option<[f32; 3]> {
        self.photo.as_ref().map(|p| crate::calib::reprofile(p.auto_base, None, self.params.profile.as_ref()))
    }

    fn to_screen(&self, r: Rect, f: [f32; 2]) -> egui::Pos2 {
        let [cw, ch, ox, oy, fw, fh, fox, foy] = self.view_map;
        r.min + vec2((f[0] * fw - fox + ox) / cw * r.width(), (f[1] * fh - foy + oy) / ch * r.height())
    }

    /// Set a centred crop of `aspect` (w/h, in pixels), as large as the frame allows.
    /// The crop's fixed width/height ratio, if any: the chosen preset or the custom one, turned to portrait if asked.
    fn crop_ratio(&self) -> Option<f32> {
        let a = if self.crop_aspect == ASPECTS.len() - 1 {
            let [w, h] = self.crop_custom;
            (w > 0.0 && h > 0.0).then(|| w / h)
        } else {
            ASPECTS[self.crop_aspect].1
        }?;
        // Turned: 4:5 becomes 5:4, 3:2 becomes 2:3.
        Some(if self.crop_portrait { 1.0 / a } else { a })
    }

    fn set_crop_aspect(&mut self, aspect: f32) {
        let Some(ph) = &self.photo else { return };
        let (pw, phh) = develop::oriented(ph.preview.width(), ph.preview.height(), &self.params);
        let fa = pw as f32 / phh as f32;
        let (w, h) = if fa > aspect { (aspect / fa, 1.0) } else { (1.0, fa / aspect) };
        self.params.crop = [(1.0 - w) / 2.0, (1.0 - h) / 2.0, (1.0 - w) / 2.0, (1.0 - h) / 2.0];
    }

    fn crop_tool(&mut self, ui: &Ui, resp: &egui::Response, r: Rect) {
        // Straighten: the drag draws a line instead of moving the crop. On release the photo turns so the line
        // is level (or upright, when it is closer to vertical).
        if self.guided {
            self.guide_tool(ui, resp, r);
            return;
        }
        if self.straighten {
            if resp.drag_started()
                && let Some(p) = ui.input(|i| i.pointer.press_origin())
            {
                self.straighten_line = Some((p, p));
            }
            if resp.dragged()
                && let (Some((a, _)), Some(p)) = (self.straighten_line, resp.interact_pointer_pos())
            {
                self.straighten_line = Some((a, p));
            }
            if resp.drag_stopped()
                && let Some((a, b)) = self.straighten_line.take()
            {
                if let Some(d) = straighten_angle(a, b) {
                    self.params.t_rot = (self.params.t_rot - d).clamp(-45.0, 45.0);
                }
                self.straighten = false;
            }
            let pt = ui.painter_at(r);
            if let Some((a, b)) = self.straighten_line {
                pt.line_segment([a, b], Stroke::new(3.0, Color32::from_black_alpha(140)));
                pt.line_segment([a, b], Stroke::new(1.5, Color32::WHITE));
            }
            draw_guide(&pt, r, 1, Color32::from_white_alpha(45));
            ui.ctx().set_cursor_icon(egui::CursorIcon::Crosshair);
            return;
        }
        let c = self.params.crop;
        let (mut x0, mut y0, mut x1, mut y1) = (c[0], c[1], 1.0 - c[2], 1.0 - c[3]);
        let sel = Rect::from_min_max(r.lerp_inside(vec2(x0, y0)), r.lerp_inside(vec2(x1, y1)));
        let corners = [sel.left_top(), sel.right_top(), sel.right_bottom(), sel.left_bottom()];
        // Where the press began: by the time a drag registers, the pointer has already moved.
        if resp.drag_started()
            && let Some(p) = ui.input(|i| i.pointer.press_origin())
        {
            self.crop_grab = corners.iter().position(|c| c.distance(p) < 16.0).or(sel.contains(p).then_some(4));
        }
        if resp.dragged()
            && let (Some(g), Some(p)) = (self.crop_grab, resp.interact_pointer_pos())
        {
            let uv = ((p - r.min) / r.size()).clamp(vec2(0.0, 0.0), vec2(1.0, 1.0));
            const MIN: f32 = 0.05;
            if g == 4 {
                let d = resp.drag_delta() / r.size();
                let dx = d.x.clamp(-x0, 1.0 - x1);
                let dy = d.y.clamp(-y0, 1.0 - y1);
                (x0, x1, y0, y1) = (x0 + dx, x1 + dx, y0 + dy, y1 + dy);
            } else {
                if g == 0 || g == 3 { x0 = uv.x.min(x1 - MIN) } else { x1 = uv.x.max(x0 + MIN) }
                if g == 0 || g == 1 { y0 = uv.y.min(y1 - MIN) } else { y1 = uv.y.max(y0 + MIN) }
                if let Some(a) = self.crop_ratio() {
                    // Keep the ratio: height follows width, anchored at the opposite corner; shrink width if it won't fit.
                    let fa = r.width() / r.height();
                    let room = if g <= 1 { y1 } else { 1.0 - y0 };
                    let mut w = x1 - x0;
                    let hgt = (w * fa / a).min(room);
                    w = hgt * a / fa;
                    if g == 0 || g == 3 { x0 = x1 - w } else { x1 = x0 + w }
                    if g <= 1 { y0 = y1 - hgt } else { y1 = y0 + hgt }
                }
            }
            self.params.crop = [x0, y0, 1.0 - x1, 1.0 - y1];
        }
        if resp.drag_stopped() {
            self.crop_grab = None;
        }
        // Dim outside the crop, frame, thirds and corner handles.
        let pt = ui.painter_at(r);
        let dim = Color32::from_black_alpha(150);
        for d in [Rect::from_min_max(r.min, pos2(r.max.x, sel.min.y)), Rect::from_min_max(pos2(r.min.x, sel.max.y), r.max),
                  Rect::from_min_max(pos2(r.min.x, sel.min.y), pos2(sel.min.x, sel.max.y)), Rect::from_min_max(pos2(sel.max.x, sel.min.y), pos2(r.max.x, sel.max.y))] {
            pt.rect_filled(d, 0.0, dim);
        }
        draw_guide(&pt, sel, self.crop_guide, Color32::from_white_alpha(80));
        pt.rect_stroke(sel, 0.0, Stroke::new(1.0, Color32::WHITE), egui::StrokeKind::Inside);
        for c in corners {
            ui.painter().rect_filled(Rect::from_center_size(c, vec2(10.0, 10.0)), 2.0, Color32::WHITE);
        }
        if let Some(h) = resp.hover_pos() {
            let icon = if corners.iter().any(|c| c.distance(h) < 16.0) { egui::CursorIcon::Crosshair } else if sel.contains(h) { egui::CursorIcon::Grab } else { egui::CursorIcon::Default };
            ui.ctx().set_cursor_icon(icon);
        }
    }

    /// The Mapper for the preview as shown in the crop tool (uncropped), with its frame size.
    fn preview_mapper(&self) -> Option<(develop::Mapper, f32, f32)> {
        let ph = self.photo.as_ref()?;
        let (w, h) = develop::oriented(ph.preview.width(), ph.preview.height(), &self.params);
        Some((develop::Mapper::new(&self.params, w, h), w as f32, h as f32))
    }

    /// Guided Upright: drag lines along edges that should be upright or level; from two lines on, the photo is
    /// straightened to match them all. Right-click a guide to remove it.
    fn guide_tool(&mut self, ui: &Ui, resp: &egui::Response, r: Rect) {
        let Some((m, w, h)) = self.preview_mapper() else { return };
        let to_src = |p: Pos2| { let uv = (p - r.min) / r.size(); let (x, y, ..) = m.map(uv.x * w, uv.y * h); [x, y] };
        let to_screen = |q: [f32; 2]| { let (x, y) = m.unmap(q[0], q[1], (q[0], q[1])); r.min + vec2(x / w * r.width(), y / h * r.height()) };
        if resp.drag_started()
            && let Some(p) = ui.input(|i| i.pointer.press_origin())
        {
            self.straighten_line = Some((p, p));
        }
        if resp.dragged()
            && let (Some((a, _)), Some(p)) = (self.straighten_line, resp.interact_pointer_pos())
        {
            self.straighten_line = Some((a, p));
        }
        let mut changed = false;
        if resp.drag_stopped()
            && let Some((a, b)) = self.straighten_line.take()
            && a.distance(b) > 16.0
        {
            let d = b - a;
            let (sa, sb) = (to_src(a), to_src(b));
            self.guides.push(([sa[0], sa[1], sb[0], sb[1]], d.y.abs() > d.x.abs()));
            changed = true;
        }
        let screen: Vec<(Pos2, Pos2, bool)> = self.guides.iter().map(|(l, v)| (to_screen([l[0], l[1]]), to_screen([l[2], l[3]]), *v)).collect();
        if resp.secondary_clicked()
            && let Some(p) = resp.interact_pointer_pos()
            && let Some(i) = screen.iter().position(|(a, b, _)| {
                let (ab, ap) = (*b - *a, p - *a);
                let t = (ap.dot(ab) / ab.length_sq().max(1.0)).clamp(0.0, 1.0);
                (*a + ab * t).distance(p) < 8.0
            })
        {
            self.guides.remove(i);
            changed = true;
        }
        if changed {
            self.apply_guides();
        }
        let pt = ui.painter_at(r);
        for (a, b, v) in screen.iter().copied().chain(self.straighten_line.map(|(a, b)| (a, b, (b - a).y.abs() > (b - a).x.abs()))) {
            pt.line_segment([a, b], Stroke::new(3.0, Color32::from_black_alpha(140)));
            pt.line_segment([a, b], Stroke::new(1.5, if v { Color32::from_rgb(120, 200, 255) } else { Color32::from_rgb(255, 210, 110) }));
            pt.circle_filled(a, 3.0, Color32::WHITE);
            pt.circle_filled(b, 3.0, Color32::WHITE);
        }
        ui.ctx().set_cursor_icon(egui::CursorIcon::Crosshair);
    }

    /// Straighten the photo to the drawn guides (Rotate, Vertical and Horizontal), zooming just enough to hide
    /// the corners. With fewer than two guides it waits for more.
    fn apply_guides(&mut self) {
        let Some(ph) = &self.photo else { return };
        if self.guides.len() < 2 {
            return;
        }
        let (w, h) = develop::oriented(ph.preview.width(), ph.preview.height(), &self.params);
        let (lines, vert): (Vec<[f32; 4]>, Vec<bool>) = self.guides.iter().copied().unzip();
        // Solve from no correction, so each new guide refines the whole set rather than piling on.
        let base = Params { t_rot: 0.0, t_vert: 0.0, t_hor: 0.0, ..self.params.clone() };
        let (r, v, hz) = crate::upright::solve_guided(&lines, &vert, w, h, &base);
        (self.params.t_rot, self.params.t_vert, self.params.t_hor) = (r, v, hz);
        self.params.t_scale = crate::upright::fill_scale(&self.params, w, h);
    }

    /// A new spot at frame position `f` in the Heal tool's current mode (red eye is a single circle).
    fn new_spot(&self, f: [f32; 2], rad: f32) -> develop::Spot {
        develop::Spot { x: f[0], y: f[1], r: rad, sx: f[0], sy: f[1], clone: self.heal_mode == 1, fill: self.heal_mode == 2, red_eye: self.heal_mode == 3, avoid: self.heal_mode == 4, ..Default::default() }
    }

    /// Automatic source for a spot or stroke: the nearby area whose surroundings match best.
    fn auto_source(&self, sp: &develop::Spot) -> Option<[f32; 2]> {
        let ph = self.photo.as_ref()?;
        let geo = develop::geometry(&ph.preview, &self.params);
        let (gw, gh, gx, gy) = develop::frame_of(&self.params, geo.width() as usize, geo.height() as usize);
        let pts: Vec<[f32; 2]> = sp.points().map(|q| [q[0] * gw - gx, q[1] * gh - gy]).collect();
        let n = pts.len() as f32;
        let c = [pts.iter().map(|q| q[0]).sum::<f32>() / n, pts.iter().map(|q| q[1]).sum::<f32>() / n];
        let reach = pts.iter().map(|q| ((q[0] - c[0]).powi(2) + (q[1] - c[1]).powi(2)).sqrt()).fold(0.0, f32::max);
        let (sx, sy) = develop::find_source(&geo, c[0], c[1], sp.r * gw.max(gh) + reach);
        // The source belongs to the first point; shift by the first point's offset from the centre.
        Some([(sx - c[0] + pts[0][0] + gx) / gw, (sy - c[1] + pts[0][1] + gy) / gh])
    }

    /// Where the source of point `q` of spot `s` is, in frame fractions (follows the source's angle).
    fn source_of(&self, s: &develop::Spot, q: [f32; 2]) -> [f32; 2] {
        let [.., fw, fh, _, _] = self.view_map;
        let (sin, cos) = s.angle.to_radians().sin_cos();
        let (dx, dy) = ((q[0] - s.x) * fw, (q[1] - s.y) * fh);
        [s.sx + (dx * cos - dy * sin) / fw, s.sy + (dx * sin + dy * cos) / fh]
    }

    /// Heal and clone: click a spot, or paint a stroke; drag a source circle to choose where the texture comes
    /// from; right-click a spot to remove it.
    fn heal_tool(&mut self, ui: &Ui, resp: &egui::Response, r: Rect) {
        let [cw, _, _, _, fw, fh, ..] = self.view_map;
        let to_px = r.width() / cw * fw.max(fh); // frame fraction of the long side → screen points
        let rad = self.spot_size / 100.0;
        let frame_at = |s: &Self, pos: Pos2| s.to_frame((pos - r.min) / r.size());
        // What's under a screen position: a source (index) or a spot's own area.
        let source_hit = |s: &Self, pos: Pos2| s.params.spots.iter().rposition(|sp| !sp.fill && !sp.red_eye && !sp.avoid && sp.points().any(|q| s.to_screen(r, s.source_of(sp, q)).distance(pos) < sp.r * to_px));
        let spot_hit = |s: &Self, pos: Pos2| s.params.spots.iter().rposition(|sp| sp.points().any(|q| s.to_screen(r, q).distance(pos) < sp.r * to_px));
        if resp.drag_started()
            && let Some(pos) = ui.input(|i| i.pointer.press_origin())
        {
            let f = frame_at(self, pos);
            self.heal_drag = match source_hit(self, pos) {
                Some(i) => {
                    let sp = &self.params.spots[i];
                    self.spot_sel = Some(i);
                    Some(HealDrag::Source(i, [f[0] - sp.sx, f[1] - sp.sy]))
                }
                None => {
                    self.params.spots.push(self.new_spot(f, rad));
                    Some(HealDrag::Paint(self.params.spots.len() - 1))
                }
            };
        }
        if resp.dragged()
            && let Some(pos) = resp.interact_pointer_pos()
        {
            let f = frame_at(self, pos);
            match self.heal_drag {
                Some(HealDrag::Paint(i)) if i < self.params.spots.len() => {
                    let last = self.params.spots[i].points().last().unwrap_or(f);
                    if self.to_screen(r, last).distance(pos) > rad * to_px * 0.3 {
                        self.params.spots[i].path.push(f);
                    }
                }
                Some(HealDrag::Source(i, off)) if i < self.params.spots.len() => {
                    (self.params.spots[i].sx, self.params.spots[i].sy) = (f[0] - off[0], f[1] - off[1]);
                }
                _ => {}
            }
        }
        if resp.drag_stopped() {
            if let Some(HealDrag::Paint(i)) = self.heal_drag
                && i < self.params.spots.len()
                && let Some(src) = self.auto_source(&self.params.spots[i])
            {
                (self.params.spots[i].sx, self.params.spots[i].sy) = (src[0], src[1]);
                self.spot_sel = Some(i);
            }
            self.heal_drag = None;
        }
        if resp.clicked()
            && let Some(pos) = resp.interact_pointer_pos()
        {
            if let Some(i) = spot_hit(self, pos).or_else(|| source_hit(self, pos)) {
                self.spot_sel = Some(i); // select it to change its angle or mode
            } else {
                let f = frame_at(self, pos);
                let mut sp = self.new_spot(f, rad);
                if sp.fill || sp.red_eye || sp.avoid {
                    self.params.spots.push(sp);
                    self.spot_sel = Some(self.params.spots.len() - 1);
                } else if let Some(src) = self.auto_source(&sp) {
                    (sp.sx, sp.sy) = (src[0], src[1]);
                    self.params.spots.push(sp);
                    self.spot_sel = Some(self.params.spots.len() - 1);
                }
            }
        }
        if resp.secondary_clicked()
            && let Some(pos) = resp.interact_pointer_pos()
            && let Some(i) = spot_hit(self, pos)
        {
            self.params.spots.remove(i);
            self.spot_sel = None;
        }
        let pt = ui.painter_at(r);
        let painting = matches!(self.heal_drag, Some(HealDrag::Paint(_)));
        for (i, s) in self.params.spots.iter().enumerate() {
            let sel = self.spot_sel == Some(i);
            let w = s.r * to_px;
            let target: Vec<Pos2> = s.points().map(|q| self.to_screen(r, q)).collect();
            // Avoid marks are amber (the warning hue): an area to keep out of, not one to change.
            let col = if sel { ACCENT } else if s.avoid { WARN } else { Color32::WHITE };
            let wash = if s.avoid { WARN.gamma_multiply(0.22) } else { Color32::from_white_alpha(28) };
            if target.len() > 1 {
                pt.add(egui::Shape::line(target.clone(), Stroke::new(w * 2.0, wash)));
            } else if s.avoid {
                pt.circle_filled(target[0], w, wash);
            }
            let dragging_this = matches!(self.heal_drag, Some(HealDrag::Paint(k)) if k == i);
            if !dragging_this && !s.fill && !s.red_eye && !s.avoid {
                let source: Vec<Pos2> = s.points().map(|q| self.to_screen(r, self.source_of(s, q))).collect();
                pt.line_segment([target[0], source[0]], Stroke::new(1.0, Color32::from_white_alpha(90)));
                if source.len() > 1 {
                    pt.add(egui::Shape::line(source.clone(), Stroke::new(w * 2.0, Color32::from_white_alpha(14))));
                }
                pt.circle_stroke(source[0], w, Stroke::new(1.0, Color32::from_white_alpha(if sel { 200 } else { 110 })));
            }
            pt.circle_stroke(target[0], w, Stroke::new(1.5, col));
            if target.len() > 1 {
                pt.circle_stroke(*target.last().unwrap(), w, Stroke::new(1.0, col));
            }
        }
        if let Some(h) = resp.hover_pos() {
            let over_source = !painting && source_hit(self, h).is_some();
            if over_source {
                ui.ctx().set_cursor_icon(egui::CursorIcon::Move);
            } else {
                pt.circle_stroke(h, rad * to_px, Stroke::new(1.0, ACCENT));
            }
        }
    }

    fn toggle_zoom(&mut self, center: [f32; 2]) {
        self.zoom = if self.zoom.is_some() || self.photo.is_none() { None } else { Some(Zoom::at(center, 1.0, None)) };
        if self.zoom.is_some() {
            self.tool = Tool::None;
            self.view = View::After;
        }
    }

    /// Zoomed view: the preview scaled up straight away, then a sharp render of just the visible part of the
    /// full-resolution photo once the view settles. Drag, scroll with two fingers, wheel or pinch.
    fn zoom_view(&mut self, ui: &mut Ui, avail: Rect) {
        let (Some(ph), Some(z)) = (&self.photo, &mut self.zoom) else { return };
        let ppp = ui.ctx().pixels_per_point();
        let now = ui.input(|i| i.time);
        let p = Params { border: Default::default(), ..self.params.clone() };
        let (ow, oh) = develop::output_size(ph.full.width(), ph.full.height(), &p);
        let (owf, ohf) = (ow as f32, oh as f32);
        let fit = (avail.width() * ppp / owf).min(avail.height() * ppp / ohf);
        if let Some(f) = z.from_fit.take() {
            z.scale = fit * f;
        }
        let resp = ui.interact(avail, ui.scope_id().with("zoom"), Sense::click_and_drag());
        // Photo pixel under a screen position, and back.
        let mut c = [z.center[0] * owf, z.center[1] * ohf];
        if let Some(a) = z.anchor.take() {
            let d = (a - avail.center()) * ppp / z.scale;
            c = [c[0] - d.x, c[1] - d.y];
        }
        let (factor, pan, at) = view_gestures(ui, avail);
        if factor != 1.0
            && let Some(at) = at
        {
            let d = (at - avail.center()) * ppp;
            let under = [c[0] + d.x / z.scale, c[1] + d.y / z.scale];
            let ns = (z.scale * factor).clamp(fit, 16.0);
            if ns <= fit * 1.001 && factor < 1.0 {
                self.zoom = None;
                return;
            }
            z.scale = ns;
            c = [under[0] - d.x / ns, under[1] - d.y / ns];
        }
        let mut pan = pan;
        if resp.dragged() {
            pan += resp.drag_delta();
            ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
        }
        c = [c[0] - pan.x * ppp / z.scale, c[1] - pan.y * ppp / z.scale];
        // Keep the photo on screen: centred when it's smaller than the view.
        let (vw, vh) = (avail.width() * ppp / z.scale, avail.height() * ppp / z.scale);
        let keep = |c: f32, v: f32, o: f32| if v >= o { o / 2.0 } else { c.clamp(v / 2.0, o - v / 2.0) };
        c = [keep(c[0], vw, owf), keep(c[1], vh, ohf)];
        if factor != 1.0 || pan != Vec2::ZERO {
            z.moved = now;
        }
        z.center = [c[0] / owf, c[1] / ohf];
        if resp.double_clicked() {
            self.zoom = None;
            return;
        }
        let to_screen = |x: f32, y: f32| avail.center() + vec2(x - c[0], y - c[1]) * z.scale / ppp;
        let painter = ui.painter_at(avail);
        // 1. The preview, scaled: instant, if soft.
        if let Some(t) = &self.tex {
            let [cw, ch, ox, oy, ..] = self.view_map;
            let [pw, phh] = self.photo_wh;
            let uv = Rect::from_min_max(pos2(ox / cw, oy / ch), pos2((ox + pw) / cw, (oy + phh) / ch));
            painter.image(t.id(), Rect::from_min_max(to_screen(0.0, 0.0), to_screen(owf, ohf)), uv, Color32::WHITE);
        }
        // 2. The sharp render on top, wherever it was made (it slides along while you move).
        if let (Some(t), Some((sp, sw, _))) = (&z.tex, &z.shown)
            && *sp == p
        {
            let r = Rect::from_min_max(to_screen(sw[0] as f32, sw[1] as f32), to_screen((sw[0] + sw[2]) as f32, (sw[1] + sw[3]) as f32));
            painter.image(t.id(), r, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE);
        }
        // Sharp render needed? Only above the preview's own resolution.
        let preview_scale = ph.preview.width() as f32 / ph.full.width() as f32;
        let x0 = (c[0] - vw / 2.0).max(0.0).floor();
        let y0 = (c[1] - vh / 2.0).max(0.0).floor();
        let win = [x0 as u32, y0 as u32, ((c[0] + vw / 2.0).min(owf).ceil() - x0).max(1.0) as u32, ((c[1] + vh / 2.0).min(ohf).ceil() - y0).max(1.0) as u32];
        let rscale = z.scale.min(1.0);
        let settled = now - z.moved > 0.2 && !ui.input(|i| i.pointer.any_down());
        let stale = z.shown.as_ref().is_none_or(|(sp, sw, ss)| *sp != p || *ss != rscale || sw[0] > win[0] || sw[1] > win[1] || sw[0] + sw[2] < win[0] + win[2] || sw[1] + sw[3] < win[1] + win[3]);
        if z.scale > preview_scale * 1.05 && stale && !z.busy {
            if settled {
                z.busy = true;
                let (full, tx, ctx) = (ph.full.clone(), self.tx.clone(), ui.ctx().clone());
                let preview = (p.neg.enabled && p.neg.levels.is_none()).then(|| ph.preview.clone());
                let cache = self.caches[2].clone();
                std::thread::spawn(move || {
                    let mut zp = p.clone();
                    if let Some(pv) = preview {
                        // A window can't be analysed on its own: use the whole frame's film base and levels.
                        let (b, l) = negative::analyse(&develop::geometry(&pv, &zp), &zp.neg);
                        (zp.neg.base, zp.neg.levels) = (Some(b), Some(l));
                    }
                    // The same window again (a setting changed while zoomed in) starts from the stages it kept.
                    let mut cache = cache.lock().unwrap_or_else(|e| e.into_inner());
                    let img = develop::render_cached(&full, &zp, 1.0, Some(win), &mut cache);
                    let ci = if rscale < 1.0 { to_color_image(&load::fit(img, ((win[2].max(win[3]) as f32 * rscale).ceil() as u32).max(1))) } else { to_color_image(img) };
                    drop(cache);
                    let _ = tx.send(Msg::Zoomed(p, win, rscale, ci));
                    ctx.request_repaint();
                });
            } else {
                ui.ctx().request_repaint_after(std::time::Duration::from_millis(120));
            }
        }
        if !resp.dragged() && resp.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::Grab);
        }
    }

    /// Set the rating and/or flag of a photo. The open photo changes through its settings (so undo covers it).
    fn rate(&mut self, f: &Path, rating: Option<u8>, flag: Option<i8>, label: Option<u8>) {
        self.cull.burst_undo = None;
        if self.module == Module::Cull {
            let text = match (rating, flag, label) {
                (Some(0), ..) => "No stars".to_string(),
                (Some(r), ..) => "★".repeat(r as usize),
                (_, Some(1), _) => "Pick".into(),
                (_, Some(-1), _) => "Reject".into(),
                (_, Some(_), _) => "Flag cleared".into(),
                (.., Some(l)) => ["Red", "Yellow", "Green", "Blue", "Purple"].get(l.saturating_sub(1) as usize).unwrap_or(&"Label").to_string(),
                _ => String::new(),
            };
            self.cull.flash = Some((text, std::time::Instant::now()));
        }
        if let (Some(r), Some(e)) = (rating, self.search.get_mut(f)) {
            e.rating = r;
        }
        let apply = |p: &mut Params| {
            if let Some(r) = rating {
                p.rating = r;
            }
            if let Some(fl) = flag {
                p.flag = fl;
            }
            if let Some(l) = label {
                p.label = if p.label == l { 0 } else { l }; // pressing a label again clears it
            }
        };
        if self.current.as_deref() == Some(f) {
            apply(&mut self.params);
            return;
        }
        let mut p = params_for(f);
        apply(&mut p);
        crate::saver::save(f, &p);
        self.meta.insert(f.to_path_buf(), Meta::of(&p));
    }

    /// Web gallery of the selected photos (or all shown), in a new folder inside one the user picks.
    fn make_gallery(&mut self, ctx: &egui::Context) {
        let files = if self.lib_multi.len() >= 2 { let mut f = self.lib_multi.clone(); load::sort_photos(&mut f); f } else { self.lib_visible() };
        let Some(parent) = rfd::FileDialog::new().set_title("Where to put the gallery folder").pick_folder() else { return };
        let title = match (&self.collection, &self.folder) {
            (Some(c), _) => c.clone(),
            (None, Some(d)) => d.file_name().unwrap_or_default().to_string_lossy().to_string(),
            _ => "Photos".into(),
        };
        self.commit();
        self.status = format!("Making a web gallery of {} photos…", files.len());
        let (tx, ctx) = (self.tx.clone(), ctx.clone());
        std::thread::spawn(move || {
            let _job = crate::saver::job("Making a web gallery");
            let o = crate::gallery::Options { title: title.clone(), ..Default::default() };
            let r = caught(|| crate::gallery::new_folder(&parent, &title).and_then(|dir| {
                let tx2 = tx.clone();
                let c2 = ctx.clone();
                crate::gallery::make(&files, &dir, &o, &move |n, t| {
                    let _ = tx2.send(Msg::Status(format!("Web gallery: {n} of {t}…")));
                    c2.request_repaint();
                })
            }));
            let _ = tx.send(Msg::Status(match r {
                Ok((page, left_out)) => match left_out.first() {
                    None => format!("Web gallery saved: {}", page.parent().unwrap_or(&page).display()),
                    Some(e) => format!("Web gallery saved without {} that could not be read, first: {e}", left_out.len()),
                },
                Err(e) => format!("Web gallery failed: {e}"),
            }));
            ctx.request_repaint();
        });
    }

    fn make_contact_sheet(&mut self) {
        let files = self.lib_visible();
        let Some(mut out) = rfd::FileDialog::new().set_file_name("contact-sheet.jpg").add_filter("JPEG", &["jpg"]).save_file() else { return };
        if out.extension().is_none() {
            out.set_extension("jpg"); // some save dialogs (GTK) drop it
        }
        self.status = format!("Making a contact sheet of {} photos…", files.len());
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let _job = crate::saver::job("Making a contact sheet");
            let r = caught(|| save_contact_sheets(&files, 6, &out));
            let _ = tx.send(Msg::Status(match r {
                Ok(w) if w.len() == 1 => format!("Saved {}", out.file_name().unwrap_or_default().to_string_lossy()),
                Ok(w) => format!("Saved {} contact sheet pages", w.len()),
                Err(e) => format!("Contact sheet failed: {e}"),
            }));
        });
    }

    // ---------- culling ----------

    /// Ask for a photo's culling image (fast embedded preview, focus map and raw statistics), off the UI thread.
    fn request_cull(&mut self, ctx: &egui::Context, f: &Path) {
        if self.cull.cache.contains_key(f) || self.cull.failed.contains(f) || !self.cull.pending.insert(f.to_path_buf()) {
            return;
        }
        let (f, tx, ctx2, wanted) = (f.to_path_buf(), self.tx.clone(), ctx.clone(), self.cull.wanted.clone());
        std::thread::spawn(move || {
            let _one = DECODE.lock().unwrap_or_else(|e| e.into_inner());
            if !wanted.lock().is_ok_and(|w| w.contains(&f)) {
                let _ = tx.send(Msg::Cull(f, None, true)); // stepped past it while it waited
                return;
            }
            let data = (|| {
                let (img, toned) = load::load_quick_toned(&f, 2560).ok()?;
                let mut p = Params { border: Default::default(), ..params_for(&f) };
                if toned {
                    p.cam_curve.clear(); // the camera's JPEG already has it
                }
                let out = develop::render(&img, &p, 0.3);
                let raw = load::raw_stats(&f);
                let (bins, clipped) = match &raw {
                    Some(r) => (r.bins, r.clipped),
                    None => {
                        let n = out.len() as f32 / 3.0;
                        let c = [0, 1, 2].map(|k| out.pixels().filter(|p| p.0[k] >= 0.998).count() as f32 / n * 100.0);
                        (histogram_bins(&out), c)
                    }
                };
                Some(CullData { focus: focus_map(&out), sharp: crate::sharp::score(&img), img: to_color_image(&out), bins, clipped, raw: raw.is_some() })
            })();
            let _ = tx.send(Msg::Cull(f, data, false));
            ctx2.request_repaint();
        });
    }

    /// Score frames for sharpness in the background (the fast embedded preview of each), a few at a time.
    fn score_frames(&mut self, ctx: &egui::Context, files: Vec<PathBuf>) {
        let files: Vec<PathBuf> = files.into_iter().filter(|f| !self.cull.sharp.contains_key(f) && !self.cull.unscored.contains(f) && self.cull.scoring.insert(f.clone())).collect();
        if files.is_empty() {
            return;
        }
        let (tx, ctx) = (self.tx.clone(), ctx.clone());
        std::thread::spawn(move || {
            crate::sharp::score_files(&files, &|f, v| {
                let _ = tx.send(Msg::Sharp(f, v));
                ctx.request_repaint();
            });
        });
    }

    /// Pick the sharpest of each burst: find the bursts, score their frames, then flag (see `pick_sharpest_now`).
    fn pick_sharpest(&mut self, ctx: &egui::Context) {
        let key = (self.thumb_gen.load(std::sync::atomic::Ordering::Relaxed), self.files.len());
        if self.bursts_key == Some(key) && !self.bursts.is_empty() {
            let _ = self.tx.send(Msg::PickBursts(self.bursts.clone()));
            return;
        }
        self.status = "Looking for bursts…".into();
        let (files, tx, ctx) = (self.files.clone(), self.tx.clone(), ctx.clone());
        std::thread::spawn(move || {
            let _ = tx.send(Msg::PickBursts(crate::bursts::find(&files)));
            ctx.request_repaint();
        });
    }

    /// Flag the sharpest frame of each burst as a pick and the others as rejects. Frames already rated, picked
    /// or rejected keep what they have.
    fn pick_sharpest_now(&mut self) {
        let Some(groups) = self.cull.pick_groups.take() else { return };
        if groups.is_empty() {
            self.status = "No bursts found in this folder".into();
            return;
        }
        let (mut picked, mut rejected) = (0, 0);
        let mut undo: Vec<(PathBuf, i8)> = vec![];
        for g in &groups {
            // Flags and stars as saved: `meta` only holds photos whose thumbnails have loaded.
            let state: std::collections::HashMap<PathBuf, (i8, u8)> = g.iter().map(|f| {
                let m = if self.current.as_ref() == Some(f) { Some(Meta::of(&self.params)) } else { self.meta.get(f).copied().or_else(|| read_params(f).map(|p| Meta::of(&p))) };
                (f.clone(), m.map_or((0, 0), |m| (m.flag, m.rating)))
            }).collect();
            for (f, flag) in crate::sharp::plan(g, &self.cull.sharp, |f| state[f]) {
                undo.push((f.clone(), state[&f].0));
                self.rate(&f, None, Some(flag), None);
                if flag > 0 { picked += 1 } else { rejected += 1 }
            }
        }
        self.cull.flash = Some((format!("Picked {picked} \u{b7} rejected {rejected}"), std::time::Instant::now()));
        self.status = format!("{} burst{}: picked {picked} sharpest, marked {rejected} as rejects. Nothing is deleted; Ctrl+Z puts every flag back.", groups.len(), if groups.len() == 1 { "" } else { "s" });
        self.cull.burst_undo = (!undo.is_empty()).then_some(undo);
    }

    /// Put back the flags the last Pick the sharpest changed, in one step.
    fn undo_bursts(&mut self) {
        let Some(undo) = self.cull.burst_undo.take() else { return };
        for (f, flag) in &undo {
            self.rate(f, None, Some(*flag), None);
        }
        self.cull.flash = Some(("Burst picks undone".into(), std::time::Instant::now()));
        self.status = format!("Put back the flags on {} frame{}", undo.len(), if undo.len() == 1 { "" } else { "s" });
    }

    /// Where a frame ranks for sharpness: in its burst when it's in one, else against the scored frames shown.
    fn sharp_rank(&self, f: &PathBuf) -> Option<String> {
        let v = *self.cull.sharp.get(f)?;
        let burst = self.burst_of.get(f).and_then(|k| self.bursts.get(*k)).or_else(|| self.cull.groups.iter().find(|g| g.contains(f)));
        if let Some(g) = burst {
            let scored: Vec<u8> = g.iter().filter_map(|x| self.cull.sharp.get(x).copied()).collect();
            if scored.len() >= 2 {
                let rank = scored.iter().filter(|s| **s > v).count() + 1;
                return Some(if rank == 1 { format!("Sharpest of {} in burst", scored.len()) } else { format!("{} of {} in burst", ordinal(rank), scored.len()) });
            }
        }
        let vis = self.lib_visible();
        let scored: Vec<u8> = vis.iter().filter_map(|x| self.cull.sharp.get(x).copied()).collect();
        if scored.len() < 3 {
            return None;
        }
        let (n, below) = (scored.len(), scored.iter().filter(|s| **s < v).count());
        Some(if below + 1 == n { format!("Sharpest of the {n} shown") } else if below == 0 && scored.iter().any(|s| *s > v) { format!("Softest of the {n} shown") } else { format!("Sharper than {}% of the {n} shown", below * 100 / (n - 1)) })
    }

    fn cull_view(&mut self, ui: &mut Ui) {
        let vis = self.lib_visible();
        if self.lib_sel.as_ref().is_none_or(|s| !vis.contains(s)) {
            self.lib_sel = vis.first().cloned();
        }
        let Some(sel) = self.lib_sel.clone() else {
            ui.centered_and_justified(|ui| ui.label(RichText::new("No frames to cull").color(TEXT3)));
            return;
        };
        let i = vis.iter().position(|f| *f == sel).unwrap_or(0);
        // The one shown, the next two and the previous, so stepping through is instant.
        let ctx = ui.ctx().clone();
        if let Ok(mut w) = self.cull.wanted.lock() {
            *w = [i, i + 1, i.wrapping_sub(1), i + 2].iter().filter_map(|j| vis.get(*j).cloned()).collect();
        }
        for j in [i, i + 1, i.wrapping_sub(1), i + 2] {
            if let Some(f) = vis.get(j) {
                self.request_cull(&ctx, f);
            }
        }
        // Keep the cache small: only photos near the selection.
        let near: Vec<PathBuf> = vis.iter().skip(i.saturating_sub(4)).take(10).cloned().collect();
        self.cull.cache.retain(|k, _| near.contains(k));

        let avail = ui.available_rect_before_wrap().shrink(16.0);
        let shown: Vec<PathBuf> = if self.cull.compare { vis.iter().skip(i).take(2).cloned().collect() } else { vec![sel.clone()] };
        let n = shown.len().max(1) as f32;
        let slot_w = (avail.width() - 12.0 * (n - 1.0)) / n;
        for (k, f) in shown.iter().enumerate() {
            let slot = Rect::from_min_size(pos2(avail.left() + k as f32 * (slot_w + 12.0), avail.top()), vec2(slot_w, avail.height() - 30.0));
            let Some(c) = self.cull.cache.get(f) else {
                if self.cull.failed.contains(f) {
                    ui.put(slot, egui::Label::new(RichText::new(format!("Can't open {}", f.file_name().unwrap_or_default().to_string_lossy())).color(TEXT2)));
                } else {
                    ui.put(slot, egui::Spinner::new());
                }
                continue;
            };
            let s = c.tex.size_vec2();
            let r = Rect::from_center_size(slot.center(), s * (slot.width() / s.x).min(slot.height() / s.y));
            egui::Image::new(&c.tex).corner_radius(2).paint_at(ui, r);
            if self.cull.focus {
                egui::Image::new(&c.focus).paint_at(ui, r);
            }
            if self.cull.compare && *f == sel {
                ui.painter().rect_stroke(r.expand(3.0), 4.0, Stroke::new(2.0, ACCENT), egui::StrokeKind::Outside);
            }
            let resp = ui.interact(r, ui.scope_id().with(("cull", k)), Sense::click());
            if resp.clicked() {
                self.lib_sel = Some(f.clone());
            }
            if resp.double_clicked() {
                self.module = Module::Develop;
                self.select(ui.ctx(), f.clone());
            }
            // Name, stars, flag and label under the photo.
            let m = self.meta.get(f).copied().unwrap_or_default();
            let y = r.bottom() + 16.0;
            let name = f.file_name().unwrap_or_default().to_string_lossy().to_string();
            let nr = ui.painter().text(pos2(r.left(), y), Align2::LEFT_CENTER, name, FontId::proportional(12.5), if m.flag < 0 { TEXT3 } else { TEXT });
            if let Some(v) = self.cull.sharp.get(f) {
                let soft = self.cull.skip_soft && (*v as f32) < self.cull.soft_below();
                // No colour for soft: the word says it (and reads for colour-blind users too).
                ui.painter().text(pos2(nr.right() + 12.0, y), Align2::LEFT_CENTER, if soft { format!("sharpness {v} \u{b7} soft") } else { format!("sharpness {v}") }, FontId::monospace(11.5), if soft { TEXT3 } else { TEXT2 });
            }
            let mut x = r.right();
            if m.label > 0 {
                ui.painter().circle_filled(pos2(x - 6.0, y), 6.0, LABEL_COLORS[(m.label - 1).min(4) as usize]);
                x -= 22.0;
            }
            // Pick or reject in the same filled form as the panel's buttons, so the state reads at a glance.
            if m.flag != 0 {
                let t = if m.flag > 0 { "Pick" } else { "Reject" };
                let g = ui.painter().layout_no_wrap(t.into(), FontId::new(12.5, semi()), INK);
                let b = Rect::from_min_max(pos2(x - g.size().x - 16.0, y - 11.0), pos2(x, y + 11.0));
                ui.painter().rect_filled(b, 3.0, if m.flag > 0 { BONE } else { REJECT });
                ui.painter().galley(b.center() - g.size() / 2.0, g, INK);
                x = b.left() - 14.0;
            }
            if self.cull.compare {
                // Two photos side by side: each needs its own stars. All five, empty ones dim, so unrated shows.
                let (sr, first) = (7.0, x - 4.0 * 7.0 * 2.4 - 7.0);
                paint_stars(ui.painter(), pos2(first, y), 5, sr, BTN_BORDER);
                paint_stars(ui.painter(), pos2(first, y), m.rating, sr, ACCENT);
            } else {
                // One photo: its stars are in the panel, so here is how far through the roll you are.
                let rated = vis.iter().filter(|f| self.meta.get(*f).is_some_and(|m| m.rating > 0 || m.flag != 0)).count();
                let line = format!("{} of {} · {rated} rated", i + 1, vis.len());
                ui.painter().text(pos2(x, y), Align2::RIGHT_CENTER, line, FontId::monospace(11.5), TEXT2);
            }
            // What the key just did, large on the photo, fading out over a second.
            if *f == sel
                && let Some((text, t0)) = &self.cull.flash
            {
                let age = t0.elapsed().as_secs_f32();
                if age < 1.0 {
                    let a = (1.0 - (age - 0.5).max(0.0) * 2.0).clamp(0.0, 1.0);
                    let stars = text.chars().filter(|c| *c == '★').count();
                    let fill = Color32::from_rgba_unmultiplied(20, 20, 22, (210.0 * a) as u8);
                    if stars > 0 {
                        // Drawn, not typed: the brand fonts have no star.
                        let b = Rect::from_center_size(r.center(), vec2(stars as f32 * 34.0 + 30.0, 64.0));
                        ui.painter().rect_filled(b, 8.0, fill);
                        paint_stars(ui.painter(), pos2(b.left() + 32.0, b.center().y), stars as u8, 14.0, BONE.gamma_multiply(a));
                    } else {
                        let g = ui.painter().layout_no_wrap(text.clone(), FontId::new(34.0, semi()), BONE.gamma_multiply(a));
                        let b = Rect::from_center_size(r.center(), g.size() + vec2(40.0, 20.0));
                        ui.painter().rect_filled(b, 8.0, fill);
                        ui.painter().galley(b.center() - g.size() / 2.0, g, BONE);
                    }
                    ui.ctx().request_repaint();
                }
            }
        }
        ui.allocate_rect(avail, Sense::hover());
    }

    /// Cull's sharpness tools: this frame's score, skipping soft frames, and picking the sharpest of each burst.
    fn sharpness_block(&mut self, ui: &mut Ui) {
        ui.label(caps("Sharpness"));
        let sel = self.lib_sel.clone();
        let score = sel.as_ref().and_then(|f| self.cull.sharp.get(f)).copied();
        // Lead with where the frame ranks; the raw score only means something next to others.
        let rank = sel.as_ref().and_then(|f| self.sharp_rank(f));
        ui.horizontal(|ui| {
            ui.label(RichText::new(rank.unwrap_or_else(|| if score.is_some() { "This frame".into() } else { "Not scored yet".into() })).size(12.5));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.label(RichText::new(score.map(|v| v.to_string()).unwrap_or("\u{2014}".into())).monospace().size(11.5).color(TEXT3))
                    .on_hover_text("Edge strength for the picture's contrast, 0–100. Compare frames of the same scene, not across scenes.");
            });
        });
        // The bar shows this frame's score. With Skip soft frames on, its mark is the threshold: drag it.
        let skip = self.cull.skip_soft;
        let (hit, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 18.0), if skip { Sense::click_and_drag() } else { Sense::hover() });
        let bar = Rect::from_center_size(hit.center(), vec2(hit.width(), 6.0));
        ui.painter().rect_filled(bar, 3.0, hex(0x3A3A40));
        if let Some(v) = score {
            let x = bar.left() + bar.width() * v as f32 / 100.0;
            let soft = skip && (v as f32) < self.cull.soft_below();
            ui.painter().rect_filled(Rect::from_min_max(bar.min, pos2(x, bar.bottom())), 3.0, if soft { TEXT3 } else { BONE });
        }
        if skip {
            if (resp.dragged() || resp.clicked()) && let Some(p) = resp.interact_pointer_pos() {
                self.cull.soft_below = Some(((p.x - bar.left()) / bar.width() * 100.0).clamp(0.0, 100.0).round());
            }
            let t = bar.left() + bar.width() * self.cull.soft_below() / 100.0;
            let hot = resp.hovered() || resp.dragged();
            ui.painter().line_segment([pos2(t, hit.top()), pos2(t, hit.bottom())], Stroke::new(if hot { 2.5 } else { 1.5 }, TEXT));
            ui.painter().circle_filled(pos2(t, hit.top() + 2.0), if hot { 4.5 } else { 3.5 }, TEXT);
            if hot {
                ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
            }
        }
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            ui.label(RichText::new("Skip soft frames").size(12.5));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| switch(ui, &mut self.cull.skip_soft));
        });
        let vis = self.lib_visible();
        if self.cull.skip_soft {
            // Every frame, so a folder opened later is scored too; frames already scored or tried are skipped.
            self.score_frames(ui.ctx(), vis.clone());
            let scored = vis.iter().filter(|f| self.cull.sharp.contains_key(*f)).count();
            let soft = vis.iter().filter(|f| self.cull.sharp.get(*f).is_some_and(|v| (*v as f32) < self.cull.soft_below())).count();
            let line = if scored < vis.len() && !self.cull.scoring.is_empty() {
                format!("Scoring {scored} of {}…", vis.len())
            } else {
                format!("Skips below {:.0}: arrow keys step over {soft} soft frame{} of {}. Drag the mark to change it.", self.cull.soft_below(), if soft == 1 { "" } else { "s" }, vis.len())
            };
            ui.label(RichText::new(line).size(11.0).color(TEXT3));
        } else {
            ui.label(RichText::new("Arrow keys step over frames scored below a mark you set on the bar.").size(11.0).color(TEXT3));
        }
        ui.add_space(6.0);
        let busy = self.cull.pick_groups.is_some();
        if ui.add_enabled(!busy, egui::Button::new(if busy { "Scoring bursts\u{2026}" } else { "Pick the sharpest of each burst" }).min_size(vec2(ui.available_width(), 32.0)))
            .on_hover_text("Finds bursts and near-duplicates, picks the sharpest frame of each and marks the others as rejects. Frames you already rated or flagged are left alone, and nothing is deleted.")
            .clicked()
        {
            self.pick_sharpest(ui.ctx());
        }
        if self.cull.burst_undo.is_some() && ui.add(egui::Button::new("Undo burst picks").min_size(vec2(ui.available_width(), 28.0))).on_hover_text("Put back every flag the last run changed (Ctrl+Z)").clicked() {
            self.undo_bursts();
        }
        ui.add_space(14.0);
    }

    fn cull_panel(&mut self, ui: &mut Ui) {
        let sel = self.lib_sel.clone();
        let k = |id: &str| keys::display(self.keymap.key(id));
        let (pick_key, reject_key, nav) = (k("pick"), k("reject"), format!("{} {}", k("next"), k("prev")));
        // Cull's one question is keep or not, so the answer comes first, each control with its key.
        if let Some(f) = sel.clone() {
            let m = self.meta.get(&f).copied().unwrap_or_default();
            ui.label(caps("Rating"));
            ui.add_space(2.0);
            ui.horizontal(|ui| {
                let (r, resp) = ui.allocate_exact_size(vec2(5.0 * 30.0, 30.0), Sense::click());
                let hover = resp.hover_pos().map(|p| (((p.x - r.left()) / 30.0) as u8 + 1).min(5));
                let first = pos2(r.left() + 15.0, r.center().y);
                for i in 0..5u8 {
                    let lit = i < hover.unwrap_or(m.rating);
                    paint_stars(ui.painter(), first + vec2(i as f32 * 30.0, 0.0), 1, 10.0, if lit { if hover.is_some() { TEXT2 } else { ACCENT } } else { BTN_BORDER });
                }
                if resp.on_hover_text("Click a star, or press 0–5").clicked()
                    && let Some(n) = hover
                {
                    self.rate(&f, Some(if n == m.rating { 0 } else { n }), None, None);
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| ui.label(RichText::new("0–5").monospace().size(11.0).color(TEXT3)));
            });
            ui.add_space(4.0);
            ui.columns(2, |c| {
                for (i, (flag, name, key)) in [(1i8, "Pick", &pick_key), (-1, "Reject", &reject_key)].into_iter().enumerate() {
                    let on = m.flag == flag;
                    let b = egui::Button::new(RichText::new(format!("{name}   {key}")).color(if on { INK } else { TEXT }))
                        .fill(if on { if flag > 0 { BONE } else { REJECT } } else { Color32::TRANSPARENT })
                        .stroke(Stroke::new(1.0, if on { Color32::TRANSPARENT } else { BTN_BORDER }))
                        .min_size(vec2(c[i].available_width(), 32.0));
                    if c[i].add(b).clicked() {
                        self.rate(&f, None, Some(if on { 0 } else { flag }), None);
                    }
                }
            });
            ui.add_space(16.0);
        }
        let c = sel.as_ref().and_then(|f| self.cull.cache.get(f));
        ui.label(caps(if c.is_some_and(|c| c.raw) { "Raw histogram" } else { "Histogram" }));
        ui.add_space(4.0);
        if let Some(c) = c {
            histogram(ui, &c.bins);
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                ui.label(RichText::new("Clipped").size(12.0).color(TEXT3));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    for (k, n) in ["B", "G", "R"].iter().enumerate() {
                        let v = c.clipped[2 - k];
                        ui.label(RichText::new(format!("{n} {v:.2}%")).monospace().size(11.5).color(if v > 0.5 { hex(0xE5484D) } else { TEXT2 }));
                    }
                });
            });
            ui.label(RichText::new(if c.raw { "From the sensor data, so it shows what can still be recovered." } else { "From the picture as rendered." }).size(11.0).color(TEXT3));
        } else {
            ui.add_space(72.0);
        }
        ui.add_space(14.0);
        ui.label(caps("View"));
        ui.horizontal(|ui| {
            ui.label(RichText::new("Focus check").size(12.5));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| switch(ui, &mut self.cull.focus));
        });
        ui.label(RichText::new("Green marks the sharpest edges. No green on the subject means it missed focus.").size(11.0).color(TEXT3));
        ui.horizontal(|ui| {
            ui.label(RichText::new("Compare with next").size(12.5));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| switch(ui, &mut self.cull.compare));
        });
        ui.add_space(14.0);
        self.sharpness_block(ui);
        ui.label(RichText::new(format!("{nav} next / previous. Press ? for every key.")).size(11.5).color(TEXT3));
        let rejects = self.meta.values().filter(|m| m.flag < 0).count();
        // Only offered when there is something to move. It moves files on disk, so it gets its own section
        // at the foot of the panel, away from the flag-only actions.
        if rejects > 0 {
            ui.add_space(22.0);
            ui.separator();
            ui.add_space(8.0);
            ui.label(caps("Files"));
            ui.label(RichText::new(format!("Moves {rejects} rejected file{} and their settings into a _rejects folder next to this roll. Nothing is deleted.", if rejects == 1 { "" } else { "s" })).size(11.0).color(TEXT3));
            ui.add_space(4.0);
            if ui.add(egui::Button::new(format!("Move {rejects} reject{} to _rejects", if rejects == 1 { "" } else { "s" })).min_size(vec2(ui.available_width(), 32.0))).clicked() {
                self.move_rejects(ui.ctx());
            }
        }
    }

    // ---------- chrome ----------

    fn top_bar(&mut self, ui: &mut Ui) {
        ui.horizontal_centered(|ui| {
            // Brand lockup: the bare mark and the lowercase wordmark in Bricolage, both bone.
            ui.spacing_mut().item_spacing.x = 8.0;
            let (r, _) = ui.allocate_exact_size(vec2(18.0, 18.0), Sense::hover());
            paint_mark(ui.painter(), r, BONE);
            ui.label(RichText::new("ferrotype").family(display()).size(17.0).color(BONE).extra_letter_spacing(0.3));
            ui.add_space(18.0);
            ui.spacing_mut().item_spacing.x = 2.0;
            for (m, name) in [(Module::Library, "Library"), (Module::Scan, "Scan"), (Module::Cull, "Cull"), (Module::Develop, "Develop"), (Module::Negative, "Negative")] {
                if tab(ui, name, self.module == m).clicked() {
                    self.module = m;
                    self.tool = Tool::None;
                    // The editing views open the frame picked in Library or Cull, like the D key does.
                    if matches!(m, Module::Develop | Module::Negative | Module::Scan)
                        && let Some(f) = self.lib_sel.clone()
                        && self.current.as_ref() != Some(&f)
                    {
                        self.select(ui.ctx(), f);
                    }
                    self.convert_if_negative();
                }
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 10.0;
                // Shortcuts is a dialog, not a view: a small button at the end of the bar, not a tab.
                if ui.add(egui::Button::new(RichText::new("?").family(mono500()).size(13.0).color(TEXT2)).min_size(vec2(28.0, 28.0))).on_hover_text("Keyboard shortcuts").clicked() {
                    self.keys_open = true;
                }
                if ui.add(egui::Button::new(RichText::new("Settings").size(13.0).color(TEXT2)).min_size(vec2(0.0, 28.0))).on_hover_text(format!("Screen colour\nRendering: {}", crate::gpu::status())).clicked() {
                    self.settings_open = true;
                }
                // Every tab keeps the same slots (Print, Open roll, Import, search), so nothing moves when you switch.
                let browse = matches!(self.module, Module::Library | Module::Cull);
                if browse {
                    // Library and Cull print the selection, or every frame shown (never rejects).
                    let n = self.print_frames().len();
                    let label = if n == 1 { "Print 1…".to_string() } else { format!("Print {n}…") };
                    if primary(ui, &label, n > 0).on_hover_text("Print the selected frames, or every frame shown, to files (JPEG, TIFF or PNG). Rejects are left out").clicked() {
                        self.export_sel.clear();
                        self.export_dialog = Some(true);
                    }
                } else if primary(ui, "Print", self.photo.is_some()).on_hover_text("Print this frame to a file (JPEG, TIFF or PNG). It doesn't send anything to a printer").on_disabled_hover_text("Open a frame first").clicked() {
                    self.export_dialog = Some(false);
                }
                // In every view, so a new roll is always one click away.
                if ui.add(egui::Button::new("Open roll…").min_size(vec2(0.0, 28.0))).on_hover_text("Open a folder of frames").clicked()
                    && let Some(d) = rfd::FileDialog::new().pick_folder()
                {
                    self.open_path(ui.ctx(), &d);
                }
                if ui.add_enabled(!self.import_busy, egui::Button::new(if self.import_busy { "Importing…" } else { "Import…" }).min_size(vec2(0.0, 28.0))).on_hover_text("Copy photos from a memory card or camera into dated folders").clicked() {
                    self.open_import();
                }
                // Search is in every tab; typing outside Library and Cull takes you to the Library's results.
                let q = ui.add(egui::TextEdit::singleline(&mut self.lib_query).hint_text("Search keywords, camera, iso>1600").desired_width(250.0).margin(vec2(10.0, 6.0)))
                    .on_hover_text("Words match the name, keywords, camera, lens, date, roll and film notes. Put a minus in front to leave a word out (-word). You can also use iso>1600, focal<35, f<2.8, stars>=3, date:2026-05 and \"two words\".");
                if q.changed() && !browse {
                    self.module = Module::Library;
                    self.tool = Tool::None;
                }
                self.ensure_search();
                // The status shows in every tab: batch prints, contact sheets, merges and renames start in Library
                // and Cull, and their progress and errors went unseen there. Errors stand out.
                let name = if browse { String::new() } else { self.current.as_ref().and_then(|c| c.file_name()).map(|n| n.to_string_lossy().to_string()).unwrap_or_default() };
                let line = [name, self.status.clone()].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" · ");
                let err = status_is_error(&self.status);
                let text = RichText::new(&line).monospace().size(11.5).color(if err { WARN } else { TEXT3 });
                ui.add(egui::Label::new(text).truncate()).on_hover_text(line);
            });
        });
    }

    fn canvas_toolbar(&mut self, ui: &mut Ui) {
        ui.horizontal_centered(|ui| {
            let neg = self.module == Module::Negative;
            // Mockup order: Negative | Split | Positive in the Negative module.
            let (labels, order): (&[&str], &[View]) = if neg { (&["Positive", "Negative", "2-up"], &[View::After, View::Before, View::Split]) } else { (&["After", "Before", "Split", "2-up"], &[View::After, View::Before, View::Wipe, View::Split]) };
            let mut i = order.iter().position(|v| *v == self.view).unwrap_or(0);
            // A darkroom view replaces the canvas, so the view buttons do nothing while one is open.
            let darkroom = self.darkroom_view();
            ui.add_enabled_ui(darkroom == 0, |ui| segmented(ui, &mut i, labels));
            self.view = order[i];
            // Groups: views | tools ... zoom & paper. Copy, paste and reset live under the settings panel.
            let divider = |ui: &mut Ui| {
                ui.add_space(4.0);
                let (r, _) = ui.allocate_exact_size(vec2(1.0, 20.0), Sense::hover());
                ui.painter().vline(r.center().x, r.y_range(), Stroke::new(1.0, BORDER));
                ui.add_space(4.0);
            };
            if neg {
                // Choose by eye: next to the views, since they take over the canvas.
                let np = &self.params.neg;
                let can = np.enabled && negative::stock(&np.stock).kind != Kind::Slide && self.photo.is_some();
                divider(ui);
                ui.add_enabled_ui(can, |ui| {
                    for (v, name, tip) in [(1u8, "Test strip", "Five bands of print time, \u{bd} stop apart. Click the one that looks right; the next strip centres on it."),
                                           (2u8, "Ring-around", "The frame with more of each colour, lighter and darker around it. Click the one that looks right; the next ring centres on it.")] {
                        if ghost(ui, name, darkroom == v).on_hover_text(tip).on_disabled_hover_text("Turn on Convert negative first").clicked() {
                            self.darkroom = if self.darkroom == v { 0 } else { v };
                            self.view = View::After;
                        }
                    }
                    if darkroom > 0 && ghost(ui, "Done", false).on_hover_text("Close the darkroom view (Esc)").clicked() {
                        self.darkroom = 0;
                    }
                });
                // Also in the panel's Balance step; here it sits with the other click-on-the-photo tools.
                let greys_ok = self.params.neg.enabled && self.photo.is_some() && darkroom == 0;
                ui.add_enabled_ui(greys_ok, |ui| {
                    let label = if self.picking_greys { "Cancel greys" } else { "Pick greys" };
                    if ghost(ui, label, self.picking_greys).on_hover_text("Click a dark grey and a light grey on the photo to take out colour casts").on_disabled_hover_text("Turn on Convert negative first").clicked() {
                        self.picking_greys = !self.picking_greys;
                        self.picking_base = false;
                        self.view = View::After;
                    }
                });
            }
            if !neg {
                divider(ui);
                for (t, name, tip) in [(Tool::Crop, "Crop", "Drag the corners, or drag inside to move"), (Tool::Heal, "Heal", "Click a spot to heal it. Right-click a circle to remove it"),
                                       (Tool::Mask, "Mask", "Adjust part of the photo with gradients, circles, painting, or brightness and colour ranges"), (Tool::Sample, "Sample", "Click to pin a colour readout (up to 8). Right-click one to remove it"),
                                       (Tool::Target, "Target", "Drag up or down on the photo to change the colour or tone under the pointer")] {
                    if ghost(ui, name, self.tool == t).on_hover_text(tip).clicked() {
                        self.tool = if self.tool == t { Tool::None } else { t };
                        self.view = View::After;
                        self.zoom = None;
                        // Open the matching panel section.
                        match self.tool { Tool::Crop => self.open[6] = true, Tool::Heal => self.open[10] = true, Tool::Mask => self.open[11] = true, Tool::Target => self.open[if self.target_mode == 0 { 1 } else { 2 }] = true, Tool::None | Tool::Sample | Tool::Chart => {} }
                    }
                }
                if self.tool == Tool::Target {
                    ui.add_space(6.0);
                    let was = self.target_mode;
                    segmented(ui, &mut self.target_mode, &["Curve", "Hue", "Sat", "Lum"]);
                    if self.target_mode != was {
                        self.open[if self.target_mode == 0 { 1 } else { 2 }] = true;
                        if self.target_mode > 0 {
                            self.mixer_tab = self.target_mode - 1;
                        }
                    }
                }
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if !neg {
                    let papers = crate::output::PROOF_PAPERS.len();
                    let names: Vec<&str> = std::iter::once("Screen").chain(crate::output::PROOF_PAPERS.iter().map(|p| p.0)).collect();
                    let printer_name = self.printer.as_ref().map(|p| p.name.clone());
                    let shown = match (self.proof, &printer_name) {
                        (0, _) => "Proof off".to_string(),
                        (k, Some(n)) if k > papers => format!("Proof · {n}"),
                        (k, _) => format!("Proof · {}", names[k.min(papers)]),
                    };
                    let before = (self.proof, self.colour.perceptual, self.colour.paper);
                    let mut load = false;
                    egui::ComboBox::from_id_salt("proof").width(110.0).selected_text(shown).show_ui(ui, |ui| {
                        for (k, n) in names.iter().enumerate() {
                            pick(ui, &mut self.proof, k, *n);
                        }
                        ui.separator();
                        if let Some(n) = &printer_name {
                            pick(ui, &mut self.proof, papers + 1, format!("Printer: {n}"));
                            let mut warn = self.proof == papers + 2;
                            if ui.checkbox(&mut warn, "Show what it can't print").changed() {
                                self.proof = if warn { papers + 2 } else { papers + 1 };
                            }
                            ui.checkbox(&mut self.colour.perceptual, "Perceptual (else relative)");
                            ui.checkbox(&mut self.colour.paper, "Simulate paper and ink");
                        }
                        load = ui.button("Printer profile…").on_hover_text("Load the ICC profile for your printer and paper (RGB or CMYK)").clicked();
                    }).response.on_hover_text("Soft proof shows how a print will look. The papers listed are approximations, and a printer profile is exact");
                    if load
                        && let Some(f) = rfd::FileDialog::new().add_filter("ICC profile", &["icc", "icm"]).pick_file()
                    {
                        self.colour.printer = f.to_string_lossy().to_string();
                        self.load_printer();
                        if self.printer.is_some() {
                            self.proof = papers + 1;
                        }
                    }
                    if before.1 != self.colour.perceptual || before.2 != self.colour.paper {
                        self.load_printer();
                    }
                    if before != (self.proof, self.colour.perceptual, self.colour.paper) {
                        self.rendered = None;
                    }
                }
                if let Some(t) = &self.tex
                    && self.photo.is_some()
                    && self.darkroom_view() == 0
                {
                    let pct = self.shown_w / (t.size()[0] as f32 / self.tex_scale) * 100.0 * ui.ctx().pixels_per_point();
                    let label = match &self.zoom { Some(z) if z.from_fit.is_none() => format!("{:.0}%", z.scale * 100.0), Some(_) => "…".into(), None => format!("Fit {pct:.0}%") };
                    if ghost(ui, &label, self.zoom.is_some()).on_hover_text("Press Z or double-click the photo for a 100% view. Zoom with the mouse wheel or a pinch, and move around by dragging or scrolling with two fingers").clicked() {
                        self.toggle_zoom([0.5, 0.5]);
                    }
                }
            });
        });
    }

    fn filmstrip(&mut self, ui: &mut Ui) {
        let mut open = None;
        let (size, gap) = (vec2(93.0, 62.0), 6.0);
        let step = size.x + gap;
        let here = if self.module == Module::Cull { self.lib_sel.clone() } else { self.current.clone() };
        let here_i = here.as_ref().and_then(|h| self.files.iter().position(|f| f == h));
        // Bring the current frame into view when it changes (stepping with the arrow keys).
        let id = ui.scope_id().with("strip_here");
        let moved = ui.data(|d| d.get_temp::<Option<usize>>(id)) != Some(here_i);
        ui.data_mut(|d| d.insert_temp(id, here_i));
        let mut area = egui::ScrollArea::horizontal().auto_shrink([false, true]);
        if moved && let Some(i) = here_i {
            let w = ui.available_width();
            let (x, visible) = (i as f32 * step, ui.data(|d| d.get_temp::<f32>(id.with("x"))).unwrap_or(0.0));
            if x < visible || x + size.x > visible + w {
                area = area.horizontal_scroll_offset((x - (w - size.x) / 2.0).max(0.0));
            }
        }
        // Only the frames in view are drawn: a roll of thousands would otherwise touch (and reload) every thumbnail
        // each frame, far more than the texture budget holds.
        let out = area.show_viewport(ui, |ui, vp| {
            let n = self.files.len();
            let h = ui.available_height();
            ui.set_min_size(vec2((n as f32 * step - gap).max(0.0), h));
            let origin = pos2(ui.max_rect().left(), ui.max_rect().top() + ((h - size.y) / 2.0).max(0.0));
            let first = (vp.min.x / step).floor().max(0.0) as usize;
            let last = ((vp.max.x / step).ceil().max(0.0) as usize + 1).min(n);
            for i in first..last {
                let f = &self.files[i];
                let rect = Rect::from_min_size(origin + vec2(i as f32 * step, 0.0), size);
                let r = ui.interact(rect, ui.scope_id().with(("strip", i)), Sense::click());
                match self.thumb(f) {
                    Some(t) => egui::Image::new(t).uv(cover_uv(t, 1.5)).corner_radius(3).paint_at(ui, rect),
                    None => {
                        ui.painter().rect_filled(rect, 3.0, CARD);
                    }
                }
                // Marks, so a culled roll reads at a glance: stars, label dot, rejects dimmed.
                let m = self.meta.get(f).copied().unwrap_or_default();
                let p = ui.painter_at(rect);
                if m.flag < 0 {
                    p.rect_filled(rect, 3.0, Color32::from_black_alpha(150));
                    p.text(rect.center(), Align2::CENTER_CENTER, "×", FontId::proportional(20.0), TEXT2);
                }
                if m.rating > 0 {
                    let w = m.rating as f32 * 9.0 + 6.0;
                    let b = Rect::from_min_size(pos2(rect.left() + 3.0, rect.bottom() - 15.0), vec2(w, 12.0));
                    p.rect_filled(b, 3.0, Color32::from_rgba_unmultiplied(20, 20, 22, 210));
                    paint_stars(&p, pos2(b.left() + 7.5, b.center().y), m.rating, 3.5, BONE);
                }
                if m.flag > 0 {
                    let b = Rect::from_min_size(pos2(rect.left() + 3.0, rect.top() + 3.0), vec2(14.0, 14.0));
                    p.rect_filled(b, 3.0, Color32::from_rgba_unmultiplied(20, 20, 22, 210));
                    paint_flag(&p, b.center(), BONE);
                }
                if m.label > 0 {
                    p.circle_filled(pos2(rect.right() - 8.0, rect.top() + 8.0), 4.5, LABEL_COLORS[(m.label - 1).min(4) as usize]);
                    p.circle_stroke(pos2(rect.right() - 8.0, rect.top() + 8.0), 4.5, Stroke::new(1.0, INK));
                }
                if Some(i) == here_i {
                    ui.painter().rect_stroke(rect.expand(2.0), 4.0, Stroke::new(2.0, ACCENT), egui::StrokeKind::Outside);
                } else if r.hovered() {
                    ui.painter().rect_stroke(rect.expand(1.0), 4.0, Stroke::new(1.0, hex(0x55555C)), egui::StrokeKind::Outside);
                }
                if r.clicked() {
                    open = Some(f.clone());
                }
            }
        });
        ui.data_mut(|d| d.insert_temp(id.with("x"), out.state.clamped_offset().x));
        if let Some(f) = open {
            if self.module == Module::Cull {
                self.lib_sel = Some(f);
            } else {
                self.select(ui.ctx(), f);
            }
        }
    }

    fn image_view(&mut self, ui: &mut Ui) {
        let avail = ui.available_rect_before_wrap().shrink(24.0);
        let (Some(tex), Some(before)) = (self.tex.clone(), self.before_tex.clone()) else {
            ui.centered_and_justified(|ui| {
                if self.loading {
                    ui.spinner();
                } else if let Some(e) = &self.open_error {
                    ui.label(RichText::new(format!("Can't open this frame\n{e}")).color(WARN));
                } else {
                    ui.label(RichText::new("Pick a frame in the Library").color(TEXT3));
                }
            });
            return;
        };
        if self.photo.is_none() {
            ui.centered_and_justified(|ui| ui.spinner());
            return;
        }
        let fit = |t: &TextureHandle, area: egui::Vec2| {
            let s = t.size_vec2();
            s * (area.x / s.x).min(area.y / s.y)
        };
        let badge = |ui: &Ui, r: Rect, text: &str| {
            let g = ui.painter().layout_no_wrap(text.into(), FontId::new(11.0, semi()), TEXT);
            let b = Rect::from_min_size(r.min + vec2(10.0, 10.0), g.size() + vec2(16.0, 6.0));
            ui.painter().rect_filled(b, 4.0, Color32::from_rgba_unmultiplied(20, 20, 22, 215));
            ui.painter().galley(b.min + vec2(8.0, 3.0), g, TEXT);
        };
        let show_before = self.view == View::Before || self.holding_before;
        let neg = self.module == Module::Negative;
        match self.view {
            View::Split => {
                let half = vec2(avail.width() / 2.0 - 8.0, avail.height());
                let (sa, sb) = (fit(&before, half), fit(&tex, half));
                let ra = Rect::from_center_size(pos2(avail.center().x - avail.width() / 4.0 - 4.0, avail.center().y), sa);
                let rb = Rect::from_center_size(pos2(avail.center().x + avail.width() / 4.0 + 4.0, avail.center().y), sb);
                egui::Image::new(&before).corner_radius(2).paint_at(ui, ra);
                egui::Image::new(&tex).corner_radius(2).paint_at(ui, rb);
                badge(ui, ra, if neg { "Negative" } else { "Before" });
                badge(ui, rb, if neg { "Positive" } else { "After" });
                self.shown_w = sb.x;
            }
            View::Wipe if self.zoom.is_none() => {
                // "Before" here is this photo with its framing but none of the look, so both halves line up.
                let bp = Params { border: self.params.border.clone(), ..self.params.with_look_of(&Params::default()) };
                if self.wipe_tex.as_ref().is_none_or(|(k, _)| *k != bp)
                    && let Some(ph) = &self.photo
                {
                    let img = develop::add_border(develop::render(&ph.preview, &Params { border: Default::default(), ..bp.clone() }, ph.preview.width() as f32 / ph.full.width() as f32), &bp.border);
                    let t = ui.ctx().load_texture("wipe", to_color_image(&img), TextureOptions::LINEAR);
                    self.wipe_tex = Some((bp, t));
                }
                let size = fit(&tex, avail.size());
                let r = Rect::from_center_size(avail.center(), size);
                self.shown_w = size.x;
                let resp = ui.interact(r, ui.scope_id().with("wipe"), Sense::click_and_drag());
                if let Some(p) = resp.interact_pointer_pos().filter(|_| resp.dragged() || resp.clicked()) {
                    self.wipe = ((p.x - r.left()) / r.width()).clamp(0.0, 1.0);
                }
                egui::Image::new(&tex).corner_radius(2).paint_at(ui, r);
                let x = r.left() + r.width() * self.wipe;
                if let Some((_, bt)) = &self.wipe_tex {
                    let left = Rect::from_min_max(r.min, pos2(x, r.bottom()));
                    ui.painter().image(bt.id(), left, Rect::from_min_max(pos2(0.0, 0.0), pos2(self.wipe, 1.0)), Color32::WHITE);
                }
                ui.painter().line_segment([pos2(x, r.top()), pos2(x, r.bottom())], Stroke::new(2.0, Color32::WHITE));
                ui.painter().circle_filled(pos2(x, r.center().y), 9.0, Color32::WHITE);
                ui.painter().text(pos2(x, r.center().y), Align2::CENTER_CENTER, "‹›", FontId::new(11.0, semi()), hex(0x202024));
                if resp.hovered() {
                    ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
                }
                badge(ui, r, "Before");
                let g = ui.painter().layout_no_wrap("After".into(), FontId::new(11.0, semi()), TEXT);
                let b = Rect::from_min_size(pos2(r.right() - g.size().x - 26.0, r.top() + 10.0), g.size() + vec2(16.0, 6.0));
                ui.painter().rect_filled(b, 4.0, Color32::from_rgba_unmultiplied(20, 20, 22, 215));
                ui.painter().galley(b.min + vec2(8.0, 3.0), g, TEXT);
            }
            _ if self.zoom.is_some() && !show_before => self.zoom_view(ui, avail),
            _ => {
                let t = if show_before { &before } else { &tex };
                let size = fit(t, avail.size());
                let r = Rect::from_center_size(avail.center(), size);
                let resp = ui.interact(r, ui.scope_id().with("canvas"), Sense::click_and_drag());
                egui::Image::new(t).corner_radius(2).paint_at(ui, r);
                self.shown_w = size.x;
                if show_before {
                    badge(ui, r, if neg { "Negative" } else { "Before" });
                }
                // Hold on the image to compare with the original (released = back to the edit).
                let tool = if neg { Tool::None } else { self.tool };
                let picking = self.picking_base || self.picking_wb || self.picking_greys;
                self.holding_before = tool == Tool::None && !picking && self.darkroom_view() == 0 && resp.is_pointer_button_down_on();
                if tool == Tool::None
                    && !picking
                    && resp.double_clicked()
                    && let Some(p) = resp.interact_pointer_pos()
                {
                    // Canvas → fraction of the photo (without its border).
                    let [cw, ch, ox, oy, ..] = self.view_map;
                    let uv = (p - r.min) / r.size();
                    let [pw, ph] = self.photo_wh;
                    self.toggle_zoom([((uv.x * cw - ox) / pw).clamp(0.0, 1.0), ((uv.y * ch - oy) / ph).clamp(0.0, 1.0)]);
                }
                // Wheel or pinch on the fitted photo zooms in around the pointer.
                let (factor, _, at) = view_gestures(ui, r);
                if factor > 1.0
                    && let Some(at) = at
                    && self.photo.is_some()
                    && !neg
                {
                    let [cw, ch, ox, oy, ..] = self.view_map;
                    let uv = (at - r.min) / r.size();
                    let [pw, ph] = self.photo_wh;
                    let mut z = Zoom::at([((uv.x * cw - ox) / pw).clamp(0.0, 1.0), ((uv.y * ch - oy) / ph).clamp(0.0, 1.0)], 1.0, Some(at));
                    // Fit for the photo without its border is close to this canvas's; the first frame sets it exactly.
                    z.from_fit = Some(factor);
                    self.zoom = Some(z);
                    self.tool = Tool::None;
                    self.view = View::After;
                }
                if !show_before {
                    match tool {
                        Tool::Crop => self.crop_tool(ui, &resp, r),
                        Tool::Heal => self.heal_tool(ui, &resp, r),
                        Tool::Mask => self.mask_tool(ui, &resp, r),
                        Tool::Chart => self.chart_tool(ui, &resp, r),
                        Tool::Target => self.target_tool(ui, &resp, r),
                        Tool::None | Tool::Sample => {}
                    }
                    if self.darkroom_view() == 0 {
                        self.sample_marks(ui, &resp, r, tool == Tool::Sample);
                    }
                }
                // Only once the darkroom render is on screen: before that, a click would choose a version not yet seen.
                if neg && !show_before && self.darkroom_view() > 0 && self.rendered.as_ref().is_some_and(|k| k.6 == self.darkroom_view()) {
                    self.darkroom_overlay(ui, &resp, r);
                }
                self.hover_rgb = resp.hover_pos().and_then(|p| {
                    let ci = self.last_rgb.as_ref()?;
                    let uv = (p - r.min) / r.size();
                    let (x, y) = ((uv.x * ci.size[0] as f32) as usize, (uv.y * ci.size[1] as f32) as usize);
                    let c = ci.pixels.get(y.min(ci.size[1] - 1) * ci.size[0] + x.min(ci.size[0] - 1))?;
                    Some([c.r(), c.g(), c.b()])
                });
                if self.picking_wb && !show_before {
                    ui.ctx().set_cursor_icon(egui::CursorIcon::Crosshair);
                    badge(ui, r, "Click something that should be neutral grey");
                    if resp.clicked()
                        && let Some(pos) = resp.interact_pointer_pos()
                    {
                        let uv = (pos - r.min) / r.size();
                        self.pick_wb(uv.x, uv.y);
                    }
                }
                if self.picking_greys {
                    ui.ctx().set_cursor_icon(egui::CursorIcon::Crosshair);
                    badge(ui, r, if self.params.neg.greys.len() == 1 { "Now click a lighter or darker grey, or press Esc to keep one" } else { "Click something that should be grey: a road, a wall, a grey card" });
                    if resp.clicked()
                        && let Some(pos) = resp.interact_pointer_pos()
                    {
                        let uv = (pos - r.min) / r.size();
                        self.pick_grey(uv.x, uv.y);
                    }
                    if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                        self.picking_greys = false;
                    }
                }
                if self.picking_base {
                    ui.ctx().set_cursor_icon(egui::CursorIcon::Crosshair);
                    badge(ui, r, "Click the unexposed film edge");
                    if resp.clicked()
                        && let Some(pos) = resp.interact_pointer_pos()
                    {
                        let uv = (pos - r.min) / r.size();
                        self.pick_base(uv.x, uv.y);
                    }
                }
            }
        }
    }

    /// The waveform, parade or vectorscope, with a light graticule drawn over it.
    fn scope_view(&mut self, ui: &mut Ui) {
        let img = match self.scope {
            1 => &self.scopes.wave,
            2 => &self.scopes.parade,
            _ => &self.scopes.vector,
        };
        if self.scope_dirty || self.scope_tex.as_ref().is_none_or(|(m, _)| *m != self.scope) {
            match &mut self.scope_tex {
                Some((m, t)) => {
                    t.set(img.clone(), TextureOptions::LINEAR);
                    *m = self.scope;
                }
                None => self.scope_tex = Some((self.scope, ui.ctx().load_texture("scope", img.clone(), TextureOptions::LINEAR))),
            }
            self.scope_dirty = false;
        }
        let Some((_, tex)) = &self.scope_tex else { return };
        let w = ui.available_width();
        let tall = self.scope_tall;
        let size = if self.scope == 3 { vec2(w, w.min(if tall { w } else { 200.0 })) } else { vec2(w, if tall { 240.0 } else { 112.0 }) };
        let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
        if resp.double_clicked() {
            self.scope_tall = !self.scope_tall;
        }
        let more = if tall { "Double-click to make it smaller." } else { "Double-click to make it taller." };
        let p = ui.painter_at(rect);
        p.rect_filled(rect, 3.0, hex(0x101012));
        let grid = Stroke::new(1.0, hex(0x2A2A2E));
        let note = |pos: Pos2, t: &str, a: Align2| {
            p.text(pos, a, t, FontId::monospace(9.5), TEXT3);
        };
        if self.scope == 3 {
            // Square scope, centred: a ring at full saturation, colour targets and the skin-tone line.
            let side = rect.height();
            let sq = Rect::from_center_size(rect.center(), vec2(side, side));
            let n = crate::scopes::VEC_N as f32;
            let at = |x: f32, y: f32| pos2(sq.left() + x / n * side, sq.top() + y / n * side);
            let c = sq.center();
            p.circle_stroke(c, side * 0.46, grid);
            p.line_segment([pos2(sq.left() + 6.0, c.y), pos2(sq.right() - 6.0, c.y)], grid);
            p.line_segment([pos2(c.x, sq.top() + 6.0), pos2(c.x, sq.bottom() - 6.0)], grid);
            let (dx, dy) = crate::scopes::skin_dir();
            p.line_segment([c, c + vec2(dx, dy) * side * 0.46], Stroke::new(1.0, hex(0x6A5A4C)));
            note(c + vec2(dx, dy) * side * 0.46 + vec2(dx, dy).normalized() * 14.0, "skin", Align2::CENTER_CENTER);
            p.image(tex.id(), sq, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE);
            for (name, t) in crate::scopes::TARGETS {
                let (x, y) = crate::scopes::vec_pos(t);
                let q = at(x, y);
                p.rect_stroke(Rect::from_center_size(q, vec2(9.0, 9.0)), 1.0, Stroke::new(1.0, hex(0x56565C)), egui::StrokeKind::Middle);
                let out = (q - c).normalized() * 12.0;
                note(q + out, name, Align2::CENTER_CENTER);
            }
            resp.on_hover_text(format!("Colour spread: the further from the centre, the more saturated. Boxes mark red (R), yellow (Yl), green (G), cyan (Cy), blue (B) and magenta (Mg). The skin line is where skin tones sit, whatever the skin. {more}"));
        } else {
            // Level lines at 0, 25, 50, 75 and 100%.
            for k in 0..5 {
                let y = rect.bottom() - rect.height() * k as f32 / 4.0;
                p.line_segment([pos2(rect.left(), y), pos2(rect.right(), y)], grid);
            }
            if self.scope == 2 {
                for k in 1..3 {
                    let x = rect.left() + rect.width() * k as f32 / 3.0;
                    p.line_segment([pos2(x, rect.top()), pos2(x, rect.bottom())], grid);
                }
            }
            p.image(tex.id(), rect, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE);
            note(rect.left_top() + vec2(3.0, 2.0), "100", Align2::LEFT_TOP);
            note(pos2(rect.left() + 3.0, rect.center().y - 2.0), "50", Align2::LEFT_BOTTOM);
            note(rect.left_bottom() + vec2(3.0, -2.0), "0", Align2::LEFT_BOTTOM);
            resp.on_hover_text(format!("{} {more}", if self.scope == 1 {
                "Brightness across the photo, left to right as in the picture. Top is white, bottom is black."
            } else {
                "Red, green and blue levels side by side, each left to right as in the picture. Equal heights mean neutral."
            }));
        }
    }

    /// The darkroom view the preview shows now: only in Negative, on a converted negative, when not picking.
    fn darkroom_view(&self) -> u8 {
        let np = &self.params.neg;
        let slide = negative::stock(&np.stock).kind == Kind::Slide;
        if self.module == Module::Negative && np.enabled && !slide && !self.picking_base && !self.picking_greys && self.photo.is_some() { self.darkroom } else { 0 }
    }

    /// Labels on the test strip bands or ring-around cells; a click uses that version.
    fn darkroom_overlay(&mut self, ui: &mut Ui, resp: &egui::Response, r: Rect) {
        let view = self.darkroom_view();
        let n = if view == 1 { 5 } else { 9 };
        // The ring's cells sit between thin gaps: place them from the rendered size so labels line up.
        let [cw, ch] = self.photo_wh;
        let cell = |i: usize| -> Rect {
            if view == 1 {
                let w = r.width() / 5.0;
                Rect::from_min_size(pos2(r.left() + w * i as f32, r.top()), vec2(w, r.height()))
            } else {
                let g = RING_GAP as f32;
                let (sx, sy) = (r.width() / cw.max(1.0), r.height() / ch.max(1.0));
                let (w, h) = ((cw - 2.0 * g) / 3.0, (ch - 2.0 * g) / 3.0);
                let (c, row) = ((i % 3) as f32, (i / 3) as f32);
                Rect::from_min_size(pos2(r.left() + c * (w + g) * sx, r.top() + row * (h + g) * sy), vec2(w * sx, h * sy))
            }
        };
        if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
            self.darkroom = 0;
            return;
        }
        // The middle one is the print as it is now, so say what that is.
        let now = self.params.neg.print_exp;
        let as_is = if now == 0.0 { "As is".to_string() } else { format!("As is \u{b7} {}{:.1}", if now > 0.0 { "+" } else { "\u{2212}" }, now.abs()) };
        let label = |i: usize| -> String {
            if view == 1 {
                // Darkroom stops run the other way from Develop's Exposure, so say which way each band goes.
                ["\u{2212}1 stop \u{b7} lighter", "\u{2212}\u{bd} stop \u{b7} lighter", "", "+\u{bd} stop \u{b7} darker", "+1 stop \u{b7} darker"][i].to_string()
            } else {
                negative::RING[i].to_string()
            }
        };
        let label = |i: usize| -> String { if (view == 1 && i == 2) || (view == 2 && i == 4) { as_is.clone() } else { label(i) } };
        let hovered = resp.hover_pos().and_then(|p| (0..n).find(|i| cell(*i).contains(p)));
        let p = ui.painter_at(r);
        for i in 0..n {
            let c = cell(i);
            let g = p.layout_no_wrap(label(i), FontId::new(12.0, semi()), BONE);
            let b = Rect::from_min_size(c.left_bottom() + vec2(8.0, -8.0 - g.size().y - 8.0), g.size() + vec2(14.0, 8.0));
            p.rect_filled(b, 4.0, Color32::from_rgba_unmultiplied(20, 20, 22, 210));
            p.galley(b.min + vec2(7.0, 4.0), g, BONE);
            if view == 1 && i > 0 {
                p.line_segment([c.left_top(), c.left_bottom()], Stroke::new(1.0, Color32::from_rgba_unmultiplied(20, 20, 22, 160)));
            }
            if hovered == Some(i) {
                p.rect_stroke(c.shrink(1.0), 2.0, Stroke::new(2.0, BONE), egui::StrokeKind::Inside);
            }
        }
        {
            let g = p.layout_no_wrap((if view == 1 { "Click the band that looks right \u{b7} Esc when done" } else { "Click the version that looks right \u{b7} Esc when done" }).into(), FontId::new(11.0, semi()), TEXT);
            let b = Rect::from_min_size(r.min + vec2(10.0, 10.0), g.size() + vec2(16.0, 6.0));
            p.rect_filled(b, 4.0, Color32::from_rgba_unmultiplied(20, 20, 22, 215));
            p.galley(b.min + vec2(8.0, 3.0), g, TEXT);
        }
        if hovered.is_some() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        if resp.clicked()
            && let Some(i) = hovered
        {
            let np = &self.params.neg;
            self.params.neg = if view == 1 { negative::strip_variant(np, i) } else { negative::ring_variant(np, i) };
            // Stay open: the next strip or ring centres on the choice, like making another test strip.
            let e = self.params.neg.print_exp;
            let exposure_changed = view == 1 || i == 1 || i == 7;
            self.status = if exposure_changed {
                format!("Print time now {}{:.1} stop{}", if e > 0.0 { "+" } else { "" }, e, if e.abs() == 1.0 { "" } else { "s" })
            } else {
                format!("{} applied", label(i))
            };
        }
    }

    /// Eyedropper for neutral greys on a negative: the scan's colour there (before inversion). The first pick takes
    /// out a cast, the second (a lighter or darker grey) also matches each channel's contrast. The frame's base and
    /// levels are locked, so the greys keep meaning the same thing.
    fn pick_grey(&mut self, u: f32, v: f32) {
        let Some(c) = self.scan_patch(u, v) else { return };
        let np = &mut self.params.neg;
        if np.levels.is_none()
            && let Some(ph) = &self.photo
        {
            let geo = develop::geometry(&ph.preview, &Params { neg: np.clone(), profile: self.params.profile.clone(), ..Default::default() });
            let (b, l) = negative::analyse(&geo, np);
            (np.base, np.levels) = (Some(b), Some(l));
        }
        if np.greys.len() >= 2 {
            np.greys.clear();
        }
        np.greys.push(c);
        if np.greys.len() >= 2 {
            self.picking_greys = false;
        }
    }

    /// The (un-inverted) scan's average colour in a small patch around a click on the view.
    fn scan_patch(&self, u: f32, v: f32) -> Option<[f32; 3]> {
        let photo = self.photo.as_ref()?;
        let geo = develop::geometry(&photo.preview, &self.params);
        let (w, h) = geo.dimensions();
        let (cw, ch, ox, oy, _) = develop::border_layout(w, h, &self.params.border);
        let (cx, cy) = ((u * cw as f32) as i64 - ox as i64, (v * ch as f32) as i64 - oy as i64);
        let (mut acc, mut n) = ([0f32; 3], 0.0);
        for y in (cy - 3).max(0)..(cy + 4).min(h as i64) {
            for x in (cx - 3).max(0)..(cx + 4).min(w as i64) {
                let p = geo.get_pixel(x as u32, y as u32).0;
                (0..3).for_each(|c| acc[c] += p[c]);
                n += 1.0;
            }
        }
        (n > 0.0).then(|| acc.map(|a| (a / n).max(1e-4)))
    }

    /// Eyedropper for the film base: average a small patch of the (un-inverted) scan.
    fn pick_base(&mut self, u: f32, v: f32) {
        let Some(c) = self.scan_patch(u, v) else { return };
        self.params.neg.base = Some(c);
        self.params.neg.levels = None;
        self.picking_base = false;
    }

    fn histogram_block(&mut self, ui: &mut Ui) {
        let before = self.scope;
        segmented(ui, &mut self.scope, &["Histogram", "Waveform", "Parade", "Vector"]);
        if self.scope != before {
            self.scope_dirty = true;
        }
        ui.add_space(4.0);
        if self.scope == 0 {
            histogram(ui, &self.bins);
        } else {
            self.scope_view(ui);
        }
        // Pinned sample points: live readouts from the rendered photo.
        let mut remove = None;
        for (k, f) in self.samples.iter().enumerate() {
            let c = self.sample_rgb(*f);
            ui.horizontal(|ui| {
                ui.label(RichText::new(format!("{}", k + 1)).monospace().size(11.0).color(ACCENT));
                let (sw, _) = ui.allocate_exact_size(vec2(10.0, 10.0), Sense::hover());
                if let Some(c) = c {
                    ui.painter().rect_filled(sw, 2.0, Color32::from_rgb(c[0], c[1], c[2]));
                }
                let t = c.map(|c| format!("R {:>3}  G {:>3}  B {:>3}  L {:>3}%", c[0], c[1], c[2], (develop::luma(c.map(|v| v as f32 / 255.0)) * 100.0).round())).unwrap_or_default();
                ui.label(RichText::new(t).monospace().size(11.0).color(TEXT2));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui.add(egui::Label::new(RichText::new("×").size(12.0).color(TEXT3)).sense(Sense::click())).on_hover_text("Remove this sample point").clicked() {
                        remove = Some(k);
                    }
                });
            });
        }
        if let Some(k) = remove {
            self.samples.remove(k);
        }
        ui.horizontal(|ui| {
            let rgb = self.hover_rgb.map(|c| format!("R {:>3}  G {:>3}  B {:>3}", c[0], c[1], c[2])).unwrap_or_default(); // values appear while the pointer is over the photo
            ui.label(RichText::new(rgb).monospace().size(11.0).color(TEXT3));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                // A switch, like Cull's Focus check: a button reading "Clipping off" looked like a state, not a control.
                switch(ui, &mut self.clip_view).on_hover_text("Show clipped highlights and shadows on the photo (J)");
                ui.label(RichText::new("Clipping").size(12.0).color(LABEL));
            });
        });
    }

    // ---------- Library ----------

    /// Save a look to the stocks folder under a name no other stock uses ("Matte 2" when "Matte" exists), with
    /// characters Windows forbids replaced. It joins the list only once the file is written. Returns the name used.
    fn add_preset(&mut self, name: &str, p: Params) -> Result<String, String> {
        let clean: String = name.trim().chars().map(|c| if c.is_control() || "<>:\"/\\|?*".contains(c) { '-' } else { c }).collect();
        let clean = clean.trim_matches(|c: char| c == '.' || c == ' ').to_string();
        let clean = if clean.is_empty() { "Stock".to_string() } else { clean };
        let dir = user_preset_dir().ok_or("no settings folder")?;
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        let taken = |n: &str| self.presets.iter().any(|(x, _)| x.eq_ignore_ascii_case(n)) || dir.join(format!("{n}.json")).exists();
        let name = std::iter::once(clean.clone()).chain((2..).map(|k| format!("{clean} {k}"))).find(|n| !taken(n)).unwrap();
        crate::write_atomic(&dir.join(format!("{name}.json")), serde_json::to_string_pretty(&p).map_err(|e| e.to_string())?.as_bytes()).map_err(|e| e.to_string())?;
        self.presets.push((name.clone(), p));
        self.drop_looks();
        Ok(name)
    }

    /// What Print prints in Library and Cull: the selection, else what Library shows. Rejects are never printed.
    fn print_frames(&self) -> Vec<PathBuf> {
        if !self.export_sel.is_empty() {
            return self.export_sel.clone();
        }
        self.lib_visible().into_iter().filter(|f| self.meta.get(f).is_none_or(|m| m.flag >= 0)).collect()
    }

    fn lib_visible(&self) -> Vec<PathBuf> {
        let q = self.lib_query.to_lowercase();
        let mut v: Vec<PathBuf> = self.files.iter().filter(|f| {
            let real = load::copy_of(f).unwrap_or(f.to_path_buf());
            let e = ext_of(&real).to_lowercase();
            let kind = if load::is_raw(&real) { 0 } else if e == "jpg" || e == "jpeg" { 1 } else if e == "tif" || e == "tiff" { 2 } else { 3 };
            let m = self.meta.get(*f).copied().unwrap_or_default();
            let rating_ok = match self.lib_rating { 1 => m.rating >= 1 && m.flag >= 0, 2 => m.rating >= 3 && m.flag >= 0, 3 => m.flag > 0, _ => true };
            // The full search once its details are in; the file name meanwhile.
            let found = q.trim().is_empty() || match self.search.get(*f) {
                Some(e) => crate::library::matches(e, &q),
                None => f.file_name().unwrap_or_default().to_string_lossy().to_lowercase().contains(q.trim()),
            };
            let status_ok = match self.lib_status { 1 => m.edited, 2 => m.neg, 3 => m.flag < 0, _ => true };
            self.lib_filter[kind] && status_ok && rating_ok && found
        }).cloned().collect();
        if self.stack_bursts && !self.bursts.is_empty() {
            let shown: std::collections::HashSet<PathBuf> = v.iter().cloned().collect();
            // A closed stack shows one photo: its best rated, else the first.
            let tops: Vec<Option<PathBuf>> = self.bursts.iter().map(|g| {
                if self.burst_open.contains(&g[0]) {
                    return None;
                }
                g.iter().filter(|f| shown.contains(*f)).max_by_key(|f| (self.meta.get(*f).map(|m| m.rating).unwrap_or(0), std::cmp::Reverse(g.iter().position(|x| x == *f)))).cloned()
            }).collect();
            v.retain(|f| match self.burst_of.get(f) {
                Some(k) if !self.burst_open.contains(&self.bursts[*k][0]) => tops[*k].as_ref() == Some(f),
                _ => true,
            });
        }
        v
    }

    /// How many photos the closed stack topped by `f` holds (0 if it isn't the top of one), and whether `f` is in
    /// an open stack.
    fn burst_badge(&self, f: &PathBuf) -> (usize, bool) {
        if !self.stack_bursts {
            return (0, false);
        }
        match self.burst_of.get(f).map(|k| &self.bursts[*k]) {
            Some(g) if self.burst_open.contains(&g[0]) => (0, true),
            Some(g) => (g.len(), false),
            None => (0, false),
        }
    }

    /// Start finding bursts for the open folder, unless they are known or being found.
    fn want_bursts(&mut self, ctx: &egui::Context) {
        let key = (self.thumb_gen.load(std::sync::atomic::Ordering::Relaxed), self.files.len());
        if !self.stack_bursts || self.bursts_key == Some(key) {
            return;
        }
        self.bursts_key = Some(key);
        self.bursts.clear();
        self.burst_of.clear();
        self.status = "Looking for bursts and duplicates…".into();
        let (files, tx, ctx) = (self.files.clone(), self.tx.clone(), ctx.clone());
        std::thread::spawn(move || {
            let _ = tx.send(Msg::Bursts(key, crate::bursts::find(&files)));
            ctx.request_repaint();
        });
    }

    fn library_left(&mut self, ui: &mut Ui) {
        ui.label(caps("Roll"));
        ui.add_space(2.0);
        match self.folder.clone() {
            None if self.collection.is_none() => {
                ui.label(RichText::new("No roll open").color(TEXT3));
            }
            None => {
                ui.label(RichText::new("Showing a collection").size(12.0).color(TEXT2));
            }
            Some(dir) => {
                if let Some(parent) = dir.parent()
                    && ui.add(egui::Button::new(RichText::new("‹  Up one level").color(TEXT2)).fill(Color32::TRANSPARENT).stroke(Stroke::NONE)).clicked()
                {
                    self.open_path(ui.ctx(), &parent.to_path_buf());
                    return;
                }
                let name = dir.file_name().unwrap_or_default().to_string_lossy().to_string();
                list_row(ui, &name, &self.files.len().to_string(), true);
                for s in self.subdirs.clone().iter().take(40) {
                    if list_row(ui, &format!("   {}", s.file_name().unwrap_or_default().to_string_lossy()), "", false).clicked() {
                        self.open_path(ui.ctx(), s);
                        return;
                    }
                }
            }
        }
        self.collections_panel(ui);
        ui.add_space(18.0);
        // Every filter in one place: type, rating and status.
        ui.label(caps("Show"));
        ui.horizontal_wrapped(|ui| {
            for (i, n) in ["RAW", "JPEG", "TIFF", "Other"].into_iter().enumerate() {
                if filter_chip(ui, n, self.lib_filter[i]).clicked() {
                    self.lib_filter[i] = !self.lib_filter[i];
                }
            }
        });
        ui.add_space(8.0);
        segmented(ui, &mut self.lib_rating, &["All", "1+ stars", "3+ stars", "Picks"]);
        ui.add_space(8.0);
        // One status at a time; click the chosen one again to show everything.
        let counts = [self.files.len(), self.meta.values().filter(|m| m.edited).count(), self.meta.values().filter(|m| m.neg).count(), self.meta.values().filter(|m| m.flag < 0).count()];
        for (k, name) in ["Any status", "Edited", "Film scans", "Rejects"].into_iter().enumerate() {
            if list_row(ui, name, &counts[k].to_string(), self.lib_status == k).clicked() {
                self.lib_status = if self.lib_status == k { 0 } else { k };
            }
        }
        ui.add_space(18.0);
        ui.label(caps("Watch folder"));
        let toggle = |ui: &mut Ui, label: &str, v: &mut bool, tip: &str| {
            ui.horizontal(|ui| {
                ui.label(RichText::new(label).size(12.5).color(LABEL)).on_hover_text(tip);
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| switch(ui, v));
            });
        };
        toggle(ui, "Pick up new frames", &mut self.watch, "For a scanner or tethered camera that saves into this folder. New files appear within two seconds");
        if self.watch {
            toggle(ui, "Open each new photo", &mut self.watch_open, "Jump straight to the newest arrival");
            toggle(ui, "Give it these settings", &mut self.watch_apply, "New frames get the open photo's look and film conversion (handy when scanning a roll)");
        }
        // Previews progress only while it is still working.
        if self.thumb_ready.len() >= self.files.len() {
            return;
        }
        ui.add_space((ui.available_height() - 62.0).max(18.0));
        let loaded = self.thumb_ready.len() as f32 / self.files.len().max(1) as f32;
        egui::Frame::new().fill(CARD).corner_radius(8).inner_margin(10.0).show(ui, |ui| ui.vertical(|ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.label(RichText::new("Previews").size(12.0).color(TEXT2));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| ui.label(RichText::new(format!("{}/{}", self.thumb_ready.len(), self.files.len())).monospace().color(TEXT2)));
            });
            let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 4.0), Sense::hover());
            ui.painter().rect_filled(r, 2.0, BTN_BORDER);
            ui.painter().rect_filled(Rect::from_min_size(r.min, vec2(r.width() * loaded, 4.0)), 2.0, ACCENT);
        }));
    }

    fn library_toolbar(&mut self, ui: &mut Ui) {
        ui.horizontal_centered(|ui| {
            // Filters live in the left column; the toolbar holds how the grid looks and what to make from it.
            if filter_chip(ui, "Stack bursts", self.stack_bursts).on_hover_text("Show bursts and duplicate shots as one thumbnail with a count. Right-click one to open its stack").clicked() {
                self.stack_bursts = !self.stack_bursts;
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let has = !self.files.is_empty();
                ui.add_enabled_ui(has, |ui| {
                    ui.menu_button("Share & tag", |ui| {
                        if ui.button("Contact sheet…").on_hover_text("One image of every photo shown, numbered, like a darkroom contact print").clicked() {
                            self.make_contact_sheet();
                            ui.close();
                        }
                        if ui.button("Web gallery…").on_hover_text("A folder with a web page of the photos shown (or selected), ready to upload anywhere").clicked() {
                            self.make_gallery(&ui.ctx().clone());
                            ui.close();
                        }
                        if ui.button("Geotag from GPX…").on_hover_text("Place photos on the map from a GPX track (phone, watch or GPS logger). Uses the selected photos, or all shown").clicked() {
                            let mut files = if self.lib_multi.len() >= 2 { self.lib_multi.clone() } else { self.lib_visible() };
                            // A stack's hidden frames were taken at the same place: place them too.
                            let hidden: Vec<PathBuf> = files.iter().filter(|_| self.stack_bursts).filter_map(|f| self.burst_of.get(f)).flat_map(|k| self.bursts[*k].iter().cloned()).collect();
                            files.extend(hidden);
                            files.sort();
                            files.dedup();
                            self.start_geotag(&ui.ctx().clone(), files);
                            ui.close();
                        }
                    });
                });
                ui.add_space(8.0);
                plain_slider(ui, &mut self.thumb_size, 120.0, 320.0, 110.0).on_hover_text("Thumbnail size");
                ui.label(RichText::new("Size").size(12.0).color(TEXT3));
            });
        });
    }

    fn library_grid(&mut self, ui: &mut Ui) {
        self.want_bursts(&ui.ctx().clone());
        let visible = self.lib_visible();
        if self.files.is_empty() {
            ui.centered_and_justified(|ui| {
                ui.vertical_centered(|ui| {
                    ui.add_space(ui.available_height() / 2.0 - 110.0);
                    let (r, _) = ui.allocate_exact_size(vec2(56.0, 56.0), Sense::hover());
                    paint_mark(ui.painter(), r, TEXT2);
                    ui.add_space(10.0);
                    ui.label(RichText::new("No roll yet").family(display()).size(30.0).color(BONE).extra_letter_spacing(-0.4));
                    ui.label(RichText::new("Open a folder of RAW, JPEG or TIFF frames, or drop them here.").color(TEXT2));
                    ui.add_space(8.0);
                    if primary(ui, "Open roll…", true).clicked()
                        && let Some(d) = rfd::FileDialog::new().pick_folder()
                    {
                        self.open_path(ui.ctx(), &d);
                    }
                    if ui.button("Import from a memory card…").clicked() {
                        self.open_import();
                    }
                });
            });
            return;
        }
        let (mut select, mut open, mut copy, mut remove) = (None, None, None, None);
        let mut pano = None::<crate::pano::Projection>;
        let mut export_sel = false;
        let (mut rename, mut rename_one, mut undo_rename) = (None::<bool>, None::<PathBuf>, false);
        let mut hdr = None::<bool>;
        let mut focus_stack = false;
        let mut burst_toggle = None::<PathBuf>;
        let mut edit_in = None::<(PathBuf, Option<crate::editors::Editor>)>;
        let editors = self.editors.clone();
        let (mut add_to, mut add_files) = (None::<Option<usize>>, Vec::<PathBuf>::new());
        let lib_multi = self.lib_multi.clone();
        let can_undo_rename = self.folder.as_deref().is_some_and(crate::rename::can_undo);
        let (cmd, shift) = ui.input(|i| (i.modifiers.command, i.modifiers.shift));
        let gap = 12.0;
        let cols = ((ui.available_width() + gap) / (self.thumb_size + gap)).floor().max(1.0) as usize;
        let cell = (ui.available_width() - gap * (cols - 1) as f32) / cols as f32 - 0.5;
        let rows: Vec<&[PathBuf]> = visible.chunks(cols).collect();
        // Only the rows on screen are laid out, so folders of thousands of photos scroll smoothly.
        egui::ScrollArea::vertical().auto_shrink([false, false]).show_rows(ui, cell / 1.5 + 26.0, rows.len(), |ui, range| {
            ui.spacing_mut().item_spacing = vec2(gap, gap);
            for row in &rows[range] {
                ui.horizontal(|ui| {
                    for f in row.iter() {
                        ui.allocate_ui_with_layout(vec2(cell, cell / 1.5 + 26.0), Layout::top_down(Align::LEFT), |ui| {
                            ui.spacing_mut().item_spacing.y = 6.0;
                            let size = vec2(cell, cell / 1.5);
                            // The whole frame, fitted in the cell: cropped to fill it, a portrait showed only its middle.
                            let (r, resp) = ui.allocate_exact_size(size, Sense::click());
                            ui.painter().rect_filled(r, 6.0, CARD);
                            if let Some(t) = self.thumb(f) {
                                egui::Image::new(t).corner_radius(4).paint_at(ui, fit_rect(t, r));
                            }
                            let r = resp.rect;
                            // Type badge and edited mark, as in the mockup.
                            let g = ui.painter().layout_no_wrap(ext_of(load::copy_of(f).as_deref().unwrap_or(f)), FontId::monospace(10.0), TEXT);
                            let b = Rect::from_min_size(r.min + vec2(6.0, 6.0), g.size() + vec2(12.0, 4.0));
                            ui.painter().rect_filled(b, 4.0, Color32::from_rgba_unmultiplied(20, 20, 22, 215));
                            ui.painter().galley(b.min + vec2(6.0, 2.0), g, TEXT);
                            let m = self.meta.get(f).copied().unwrap_or_default();
                            if m.flag < 0 {
                                ui.painter().rect_filled(r, 6.0, Color32::from_black_alpha(150)); // rejected: dimmed
                            }
                            if m.rating > 0 || m.flag > 0 {
                                let b = Rect::from_min_size(pos2(r.left() + 6.0, r.bottom() - 22.0), vec2(m.rating as f32 * 12.0 + if m.flag > 0 { 18.0 } else { 6.0 }, 16.0));
                                ui.painter().rect_filled(b, 4.0, Color32::from_rgba_unmultiplied(20, 20, 22, 215));
                                paint_stars(ui.painter(), pos2(b.left() + 9.0, b.center().y), m.rating, 5.0, ACCENT);
                                if m.flag > 0 {
                                    paint_flag(ui.painter(), pos2(b.right() - 9.0, b.center().y), ACCENT);
                                }
                            }
                            if m.edited {
                                let c = pos2(r.right() - 14.0, r.top() + 14.0);
                                ui.painter().rect_filled(Rect::from_center_size(c, vec2(18.0, 18.0)), 4.0, Color32::from_rgba_unmultiplied(20, 20, 22, 215));
                                ui.painter().circle_filled(c, 3.5, ACCENT);
                            }
                            if m.label > 0 {
                                ui.painter().rect_filled(Rect::from_min_max(pos2(r.right() - 26.0, r.bottom() - 6.0), pos2(r.right() - 6.0, r.bottom() - 2.0)), 2.0, LABEL_COLORS[(m.label - 1).min(4) as usize]);
                            }
                            let (stacked, in_open) = self.burst_badge(f);
                            if stacked > 0 {
                                // A count over two offset cards, top right (left of the edited mark).
                                let g = ui.painter().layout_no_wrap(stacked.to_string(), FontId::monospace(10.0), TEXT);
                                let b = Rect::from_min_size(pos2(r.right() - 34.0 - g.size().x - 12.0, r.top() + 6.0), g.size() + vec2(18.0, 4.0));
                                ui.painter().rect_filled(b, 4.0, Color32::from_rgba_unmultiplied(20, 20, 22, 215));
                                for k in 0..2 {
                                    let o = k as f32 * 2.0;
                                    ui.painter().rect_stroke(Rect::from_min_size(b.min + vec2(4.0 + o, 4.0 - o + 2.0), vec2(5.0, 6.0)), 1.0, Stroke::new(1.0, TEXT), egui::StrokeKind::Inside);
                                }
                                ui.painter().galley(b.min + vec2(14.0, 2.0), g, TEXT);
                            }
                            if in_open {
                                ui.painter().hline(r.x_range(), r.bottom() + 2.0, Stroke::new(2.0, TEXT2));
                            }
                            let is_copy = load::copy_of(f).is_some();
                            let colls: Vec<String> = self.collections.iter().filter(|c| !c.is_smart()).map(|c| c.name.clone()).collect();
                            let multi = self.lib_multi.len();
                            let in_multi = self.lib_multi.contains(f);
                            let pano_busy = self.pano_busy;
                            let pano_warp = &mut self.pano_warp;
                            resp.context_menu(|ui| {
                                if stacked > 0 && ui.button(format!("Open stack ({stacked} photos)")).clicked() {
                                    burst_toggle = Some(f.clone());
                                    ui.close();
                                }
                                if in_open && ui.button("Close stack").clicked() {
                                    burst_toggle = Some(f.clone());
                                    ui.close();
                                }
                                if multi >= 2 && in_multi {
                                    if ui.button(format!("Print {multi} frames…")).clicked() {
                                        export_sel = true;
                                        ui.close();
                                    }
                                    if ui.add_enabled(!pano_busy, egui::Button::new(format!("Merge {multi} photos to HDR"))).on_hover_text("Lines up an exposure bracket of one scene and merges it into a 32-bit photo that keeps the highlight and shadow detail").clicked() {
                                        hdr = Some(true);
                                        ui.close();
                                    }
                                    if ui.add_enabled(!pano_busy, egui::Button::new(format!("Focus-stack {multi} photos"))).on_hover_text("Lines up photos of one scene focused at different distances and keeps the sharpest part of each, so everything is in focus").clicked() {
                                        focus_stack = true;
                                        ui.close();
                                    }
                                    if ui.button(format!("Rename {multi} photos…")).clicked() {
                                        rename = Some(true);
                                        ui.close();
                                    }
                                    ui.add_enabled_ui(!pano_busy, |ui| {
                                        ui.menu_button(format!("Merge {multi} photos to panorama"), |ui| {
                                            ui.checkbox(&mut *pano_warp, "Fill the edges (boundary warp)").on_hover_text("Stretch the panorama out to a full rectangle instead of cropping its uneven edges");
                                            ui.separator();
                                            for (pr, name) in crate::pano::Projection::ALL {
                                                if ui.button(name).clicked() {
                                                    pano = Some(pr);
                                                    ui.close();
                                                }
                                            }
                                        });
                                    });
                                    ui.separator();
                                }
                                ui.menu_button("Edit in", |ui| {
                                    for e in &editors {
                                        if ui.button(&e.name).on_hover_text(e.path.display().to_string()).clicked() {
                                            edit_in = Some((f.clone(), Some(e.clone())));
                                            ui.close();
                                        }
                                    }
                                    if ui.button("Choose a program…").on_hover_text("Opens a 16-bit TIFF copy with your edits in another program. Save it there and it appears next to the original").clicked() {
                                        edit_in = Some((f.clone(), None));
                                        ui.close();
                                    }
                                });
                                if !(multi >= 2 && in_multi) && !is_copy && ui.button("Rename…").clicked() {
                                    rename = Some(false);
                                    rename_one = Some(f.clone());
                                    ui.close();
                                }
                                if ui.add_enabled(!pano_busy, egui::Button::new("Find and merge HDR brackets")).on_hover_text("Finds photos taken within a few seconds at different exposures, and merges each set").clicked() {
                                    hdr = Some(false);
                                    ui.close();
                                }
                                if can_undo_rename && ui.button("Undo last rename").clicked() {
                                    undo_rename = true;
                                    ui.close();
                                }
                                ui.menu_button(if multi >= 2 && in_multi { format!("Add {multi} to collection") } else { "Add to collection".into() }, |ui| {
                                    for (k, n) in colls.iter().enumerate() {
                                        if ui.button(n).clicked() {
                                            add_to = Some(Some(k));
                                            add_files = if multi >= 2 && in_multi { lib_multi.clone() } else { vec![f.clone()] };
                                            ui.close();
                                        }
                                    }
                                    if ui.button("New collection…").clicked() {
                                        add_to = Some(None);
                                        add_files = if multi >= 2 && in_multi { lib_multi.clone() } else { vec![f.clone()] };
                                        ui.close();
                                    }
                                });
                                if ui.button("Make a virtual copy").clicked() {
                                    copy = Some(f.clone());
                                    ui.close();
                                }
                                if is_copy && ui.button("Remove this virtual copy").clicked() {
                                    remove = Some(f.clone());
                                    ui.close();
                                }
                            });
                            let sel = self.lib_sel.as_ref() == Some(f) || in_multi;
                            if sel {
                                ui.painter().rect_stroke(r.expand(2.0), 7.0, Stroke::new(2.0, ACCENT), egui::StrokeKind::Outside);
                            } else if resp.hovered() {
                                ui.painter().rect_stroke(r.expand(1.0), 7.0, Stroke::new(1.0, hex(0x55555C)), egui::StrokeKind::Outside);
                            }
                            if resp.clicked() {
                                select = Some(f.clone());
                            }
                            if resp.double_clicked() {
                                open = Some(f.clone());
                            }
                            let name = match load::copy_of(f) {
                                Some(o) => format!("{} · {}", o.file_name().unwrap_or_default().to_string_lossy(), f.extension().unwrap_or_default().to_string_lossy().replace("copy", "copy ")),
                                None => f.file_name().unwrap_or_default().to_string_lossy().to_string(),
                            };
                            ui.add(egui::Label::new(RichText::new(name).size(12.0).color(if sel { TEXT } else { LABEL })).truncate());
                        });
                    }
                });
            }
        });
        if let Some(f) = select {
            // Ctrl/Cmd-click adds or removes one photo; Shift-click selects a run (for panoramas).
            if cmd || shift {
                if self.lib_multi.is_empty()
                    && let Some(s) = &self.lib_sel
                {
                    self.lib_multi.push(s.clone());
                }
                if shift {
                    let (a, b) = (self.lib_sel.as_ref().and_then(|s| visible.iter().position(|v| v == s)), visible.iter().position(|v| *v == f));
                    if let (Some(a), Some(b)) = (a, b) {
                        for v in &visible[a.min(b)..=a.max(b)] {
                            if !self.lib_multi.contains(v) {
                                self.lib_multi.push(v.clone());
                            }
                        }
                    }
                } else if let Some(i) = self.lib_multi.iter().position(|v| *v == f) {
                    self.lib_multi.remove(i);
                } else {
                    self.lib_multi.push(f.clone());
                }
                if self.lib_multi.len() >= 2 {
                    self.status = format!("{} photos selected: right-click to merge them into a panorama", self.lib_multi.len());
                }
            } else {
                self.lib_multi.clear();
            }
            self.lib_sel = Some(f);
        }
        if let Some(sel) = hdr {
            let groups = sel.then(|| {
                let mut files = self.lib_multi.clone();
                load::sort_photos(&mut files);
                vec![files]
            });
            self.merge_hdr(ui.ctx(), groups);
        }
        if let Some((f, e)) = edit_in {
            self.edit_in(ui.ctx(), f, e);
        }
        if let Some(f) = burst_toggle
            && let Some(first) = self.burst_of.get(&f).map(|k| self.bursts[*k][0].clone())
        {
            if !self.burst_open.remove(&first) {
                self.burst_open.insert(first);
            }
        }
        if focus_stack {
            let mut files = self.lib_multi.clone();
            load::sort_photos(&mut files);
            self.focus_stack(ui.ctx(), files);
        }
        if let Some(multi) = rename {
            let mut files = if multi { self.lib_multi.clone() } else { rename_one.into_iter().collect() };
            load::sort_photos(&mut files);
            self.rename_dlg = Some(RenameDlg { files, pattern: "{date}-{n}".into(), roll: self.export.roll.clone(), preview: vec![], previewed: Default::default() });
        }
        if undo_rename && let Some(d) = self.folder.clone() {
            self.commit();
            let r = crate::rename::undo(&d);
            self.status = match &r { Ok(n) => format!("Put back {n} names"), Err(e) => format!("Could not undo: {e}") };
            if r.is_ok() {
                self.current = None;
                self.photo = None;
                self.open_path(ui.ctx(), &d);
            }
        }
        match add_to {
            Some(Some(k)) => {
                // Index among the plain collections (smart ones can't hold a hand-picked file).
                if let Some(c) = self.collections.iter_mut().filter(|c| !c.is_smart()).nth(k) {
                    let n = add_files.iter().filter(|f| !c.files.contains(f)).count();
                    for f in add_files {
                        if !c.files.contains(&f) {
                            c.files.push(f);
                        }
                    }
                    self.status = format!("Added {n} to {}", c.name);
                }
                self.save_collections();
            }
            Some(None) => self.new_coll = Some((String::new(), add_files)),
            None => {}
        }
        if export_sel {
            let mut files = self.lib_multi.clone();
            load::sort_photos(&mut files);
            self.export_sel = files;
            self.export_dialog = Some(true);
        }
        if let Some(pr) = pano {
            let mut files = self.lib_multi.clone();
            load::sort_photos(&mut files);
            self.merge_pano(ui.ctx(), files, pr);
        }
        if let Some(f) = open {
            self.select(ui.ctx(), f);
        }
        if let Some(f) = copy {
            let p = params_for(&f);
            if let Some(c) = self.virtual_copy(&f, &p) {
                self.lib_sel = Some(c);
            }
        }
        if let Some(f) = remove {
            self.remove_copy(&f);
        }
    }

    /// Collections: open one, save the search as a smart one, name a new one, delete one (right-click).
    fn collections_panel(&mut self, ui: &mut Ui) {
        ui.add_space(18.0);
        ui.horizontal(|ui| {
            ui.label(caps("Collections"));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let q = self.lib_query.trim().to_string();
                if !q.is_empty()
                    && let Some(dir) = self.folder.clone()
                    && small_action(ui, "Save search", false).on_hover_text("A smart collection runs this search over this folder and its subfolders, and stays up to date").clicked()
                {
                    let name = format!("{q} · {}", dir.file_name().unwrap_or_default().to_string_lossy());
                    self.collections.push(crate::library::Collection { name, query: q, folder: dir, ..Default::default() });
                    self.save_collections();
                }
                if self.new_coll.is_none() && small_action(ui, "+ New", false).on_hover_text("A collection of the selected photos (or an empty one)").clicked() {
                    let files = if self.lib_multi.is_empty() { self.lib_sel.clone().into_iter().collect() } else { self.lib_multi.clone() };
                    self.new_coll = Some((String::new(), files));
                }
            });
        });
        if let Some((name, files)) = &mut self.new_coll {
            let n = files.len();
            let resp = ui.add(egui::TextEdit::singleline(name).id_salt("new_coll").hint_text(format!("Name for {n} photo{}, then Enter", if n == 1 { "" } else { "s" })).desired_width(f32::INFINITY));
            // Focus it once when it appears, not every frame (that would trap the keyboard).
            let id = resp.id;
            if ui.memory(|m| m.data.get_temp::<bool>(id)).is_none() {
                resp.request_focus();
                ui.memory_mut(|m| m.data.insert_temp(id, true));
            }
            let enter = ui.input(|i| i.key_pressed(egui::Key::Enter));
            let done = (resp.has_focus() || resp.lost_focus()) && enter;
            let cancel = resp.has_focus() && ui.input(|i| i.key_pressed(egui::Key::Escape));
            if done || cancel {
                ui.memory_mut(|m| m.data.remove::<bool>(id));
            }
            if done && !name.trim().is_empty() {
                let c = crate::library::Collection { name: name.trim().to_string(), files: files.clone(), ..Default::default() };
                self.status = format!("Collection {} made", c.name);
                self.collections.push(c);
                self.new_coll = None;
                self.save_collections();
            } else if cancel || (done && name.trim().is_empty()) {
                self.new_coll = None;
            }
        }
        if self.collections.is_empty() && self.new_coll.is_none() {
            ui.label(RichText::new("Right-click photos to add them to one, or save a search.").size(11.5).color(TEXT3));
        }
        let mut open = None;
        let mut delete = None;
        for (i, c) in self.collections.iter().enumerate() {
            let on = self.collection.as_ref() == Some(&c.name);
            let count = if c.is_smart() { "smart".to_string() } else { c.files.len().to_string() };
            let resp = list_row(ui, &c.name, &count, on).on_hover_text(if c.is_smart() { format!("Search \"{}\" in {}", c.query, c.folder.display()) } else { "Right-click to delete".into() });
            if resp.clicked() {
                open = Some(i);
            }
            resp.context_menu(|ui| {
                if ui.button("Delete collection").on_hover_text("Deletes only the collection. The photos stay where they are").clicked() {
                    delete = Some(i);
                    ui.close();
                }
            });
        }
        if let Some(i) = open {
            self.open_collection(i);
        }
        if let Some(i) = delete {
            let c = self.collections.remove(i);
            if self.collection.as_ref() == Some(&c.name) {
                self.collection = None;
            }
            self.save_collections();
        }
    }

    /// Keywords of the selected photo (or of every selected photo, when several are): chips with ×, and a field.
    /// Title and caption of the selected photo, saved with its edits when a field loses focus.
    fn caption_panel(&mut self, ui: &mut Ui, f: &Path) {
        if self.info_text.0.as_deref() != Some(f) {
            let q = if self.current.as_deref() == Some(f) { self.params.clone() } else { params_for(f) };
            self.info_text = (Some(f.to_path_buf()), q.title, q.caption);
        }
        ui.add_space(12.0);
        ui.label(caps("Title and caption"));
        let t = ui.add(egui::TextEdit::singleline(&mut self.info_text.1).hint_text("Title").desired_width(f32::INFINITY));
        let c = ui.add(egui::TextEdit::multiline(&mut self.info_text.2).hint_text("Caption").desired_rows(2).desired_width(f32::INFINITY));
        if t.lost_focus() || c.lost_focus() {
            let (title, caption) = (self.info_text.1.trim().to_string(), self.info_text.2.trim().to_string());
            let mut q = params_for(f);
            if q.title != title || q.caption != caption {
                (q.title, q.caption) = (title.clone(), caption.clone());
                if write_params(f, &q).is_ok() && self.current.as_deref() == Some(f) {
                    (self.params.title, self.params.caption) = (title.clone(), caption.clone());
                    for h in &mut self.history {
                        (h.title, h.caption) = (title.clone(), caption.clone());
                    }
                }
                self.reindex(f);
            }
        }
    }

    fn keywords_panel(&mut self, ui: &mut Ui, f: &Path) {
        let targets: Vec<PathBuf> = if self.lib_multi.len() >= 2 && self.lib_multi.iter().any(|m| m == f) { self.lib_multi.clone() } else { vec![f.to_path_buf()] };
        let kws = params_for(f).keywords;
        ui.add_space(12.0);
        ui.horizontal(|ui| {
            ui.label(caps("Keywords"));
            if targets.len() > 1 {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| ui.label(RichText::new(format!("{} photos", targets.len())).size(11.0).color(TEXT3)));
            }
        });
        let mut remove = None;
        // Only take a row for chips when there are some; an empty row left a gap under the heading.
        if !kws.is_empty() { ui.horizontal_wrapped(|ui| {
            for k in &kws {
                if chip(ui, &format!("{k}  ×"), false).on_hover_text("Remove").clicked() {
                    remove = Some(k.clone());
                }
            }
        }); }
        let resp = ui.add(egui::TextEdit::singleline(&mut self.kw_text).hint_text("Add keywords, for example street, Lisbon").desired_width(f32::INFINITY));
        let add = resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
        let mut change: Option<(Vec<String>, Option<String>)> = None;
        if add {
            let new = crate::library::split_keywords(&self.kw_text);
            self.kw_text.clear();
            if !new.is_empty() {
                change = Some((new, None));
            }
            resp.request_focus();
        }
        if let Some(r) = remove {
            change = Some((vec![], Some(r)));
        }
        if let Some((add, rm)) = change {
            for t in &targets {
                let mut q = params_for(t);
                for k in &add {
                    if !q.keywords.iter().any(|o| o.eq_ignore_ascii_case(k)) {
                        q.keywords.push(k.clone());
                    }
                }
                if let Some(r) = &rm {
                    q.keywords.retain(|o| !o.eq_ignore_ascii_case(r));
                }
                if write_params(t, &q).is_ok() {
                    self.meta.insert(t.clone(), Meta::of(&q));
                    // The open photo's settings in memory must not write the old keywords back.
                    if self.current.as_deref() == Some(t.as_path()) {
                        self.params.keywords = q.keywords.clone();
                        for h in &mut self.history {
                            h.keywords = q.keywords.clone();
                        }
                    }
                }
                self.reindex(t);
            }
        }
    }

    fn library_info(&mut self, ui: &mut Ui) {
        let Some(f) = self.lib_sel.clone() else {
            ui.label(RichText::new("Select a frame").color(TEXT3));
            return;
        };
        let w = ui.available_width();
        match self.thumb(&f) {
            Some(t) => {
                let (r, _) = ui.allocate_exact_size(vec2(w, w / 1.5), Sense::hover());
                ui.painter().rect_filled(r, 6.0, CARD);
                egui::Image::new(t).corner_radius(4).paint_at(ui, fit_rect(t, r));
            }
            None => {
                let (r, _) = ui.allocate_exact_size(vec2(w, w / 1.5), Sense::hover());
                ui.painter().rect_filled(r, 6.0, CARD);
            }
        }
        ui.add_space(6.0);
        ui.add(egui::Label::new(RichText::new(f.file_name().unwrap_or_default().to_string_lossy()).family(semi()).size(14.0)).truncate());
        ui.add_space(8.0);
        let real = load::copy_of(&f).unwrap_or(f.clone());
        let meta = std::fs::metadata(&real).ok();
        let mm = self.meta.get(&f).copied();
        // The camera's details, read once for the selected photo (search already finds by them: iso>1600, f<2.8).
        if self.info_shot.as_ref().is_none_or(|(p, _)| *p != real) {
            self.info_shot = Some((real.clone(), crate::lens::shot(&real)));
        }
        let shot = self.info_shot.as_ref().and_then(|(_, s)| s.clone()).unwrap_or_default();
        let camera = [shot.make.trim(), shot.model.trim()].iter().filter(|s| !s.is_empty()).copied().collect::<Vec<_>>().join(" ");
        // "NIKON CORPORATION NIKON D3S" reads as "NIKON D3S".
        let camera = match shot.make.split_whitespace().next() { Some(m) if shot.model.to_lowercase().starts_with(&m.to_lowercase()) => shot.model.trim().to_string(), _ => camera };
        let shutter = if shot.shutter <= 0.0 { String::new() } else if shot.shutter < 0.5 { format!("1/{} s", (1.0 / shot.shutter).round()) } else { format!("{} s", (shot.shutter * 10.0).round() / 10.0) };
        let exposure = [
            if shot.focal > 0.0 { format!("{:.0} mm", shot.focal) } else { String::new() },
            if shot.fnum > 0.0 { format!("f/{}", (shot.fnum * 10.0).round() / 10.0) } else { String::new() },
            shutter,
            if shot.iso > 0.0 { format!("ISO {:.0}", shot.iso) } else { String::new() },
        ].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join("  ");
        let taken = shot.taken.get(..16).map(|t| t.replacen(':', "-", 2)).unwrap_or_default();
        let rows = [
            ("Type", if load::is_raw(&real) { format!("{} raw", ext_of(&real)) } else { ext_of(&real) }),
            ("File size", meta.as_ref().map(|m| if m.len() < 1_000_000 { format!("{:.0} KB", (m.len() as f64 / 1e3).ceil()) } else { format!("{:.1} MB", m.len() as f64 / 1e6) }).unwrap_or_default()),
            ("Status", match mm { Some(m) if m.neg => "Film scan".into(), Some(m) if m.edited => "Edited".into(), _ => if real != f { "Virtual copy".into() } else { "Unedited".into() } }),
            ("Camera", camera),
            ("Lens", shot.lens.trim().to_string()),
            ("Exposure", exposure),
            ("Taken", taken),
        ];
        let rows: Vec<_> = rows.into_iter().filter(|(_, v)| !v.is_empty()).collect();
        for (k, v) in rows {
            ui.horizontal(|ui| {
                ui.label(RichText::new(k).size(12.0).color(TEXT3));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| ui.label(RichText::new(v).size(12.0)));
            });
        }
        let gps = if self.current.as_ref() == Some(&f) { self.params.gps } else { mm.and_then(|m| m.gps) };
        if let Some(g) = gps {
            ui.horizontal(|ui| {
                ui.label(RichText::new("Location").size(12.0).color(TEXT3));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui.add(egui::Button::new(RichText::new("Map").size(12.0)).small()).on_hover_text("Open this place on OpenStreetMap").clicked() {
                        ui.ctx().open_url(egui::OpenUrl::new_tab(crate::geotag::map_url(&g.gps())));
                    }
                    ui.label(RichText::new(crate::geotag::describe(&g.gps())).size(12.0));
                });
            });
        }
        // Rating and flag, also on the keyboard: 0–5, P pick, X reject, U clear.
        let m = self.meta.get(&f).copied().unwrap_or_default();
        ui.horizontal(|ui| {
            ui.label(RichText::new("Rating").size(12.0).color(TEXT3));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                for (flag, name) in [(-1i8, "Reject"), (1, "Pick")] {
                    if chip(ui, name, m.flag == flag).on_hover_text(if flag > 0 { "P" } else { "X" }).clicked() {
                        self.rate(&f, None, Some(if m.flag == flag { 0 } else { flag }), None);
                    }
                }
                // 24 px per star: the minimum target size. Empty stars use the control border colour (3:1).
                let (r, resp) = ui.allocate_exact_size(vec2(120.0, 24.0), Sense::click());
                let hover = resp.hover_pos().map(|p| (((p.x - r.left()) / 24.0) as u8 + 1).min(5));
                for i in 0..5u8 {
                    let c = pos2(r.left() + 12.0 + i as f32 * 24.0, r.center().y);
                    let lit = i < hover.unwrap_or(m.rating);
                    paint_stars(ui.painter(), c, 1, 6.5, if lit { if hover.is_some() { TEXT2 } else { ACCENT } } else { BTN_BORDER });
                }
                if resp.clicked()
                    && let Some(p) = resp.interact_pointer_pos()
                {
                    let n = (((p.x - r.left()) / 24.0) as u8 + 1).min(5);
                    self.rate(&f, Some(if n == m.rating { 0 } else { n }), None, None);
                }
            });
        });
        ui.horizontal(|ui| {
            // The colour's name too, so the label doesn't rely on colour alone.
            let name = m.label.checked_sub(1).and_then(|k| ["Red", "Yellow", "Green", "Blue", "Purple"].get(k as usize)).map_or(String::new(), |n| format!(" · {n}"));
            ui.label(RichText::new(format!("Label{name}")).size(12.0).color(TEXT3));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                for k in (0..5u8).rev() {
                    let (r, resp) = ui.allocate_exact_size(vec2(24.0, 24.0), Sense::click());
                    let on = m.label == k + 1;
                    ui.painter().circle_filled(r.center(), if on { 6.5 } else { 5.5 }, LABEL_COLORS[k as usize].gamma_multiply(if on { 1.0 } else { 0.8 }));
                    if on {
                        ui.painter().circle_stroke(r.center(), 7.5, Stroke::new(1.0, TEXT));
                    }
                    if resp.on_hover_text(["Red", "Yellow", "Green", "Blue", "Purple"][k as usize]).clicked() {
                        self.rate(&f, None, None, Some(k + 1));
                    }
                }
            });
        });
        self.keywords_panel(ui, &f);
        self.caption_panel(ui, &f);
        ui.add_space(12.0);
        ui.columns(2, |c| {
            if c[0].add(egui::Button::new("Open as negative").min_size(vec2(c[0].available_width(), 32.0))).clicked() {
                let mut q = params_for(&f);
                q.neg.enabled = true;
                if write_params(&f, &q).is_ok() {
                    self.meta.insert(f.clone(), Meta::of(&q));
                }
                self.module = Module::Negative;
                self.select(c[0].ctx(), f.clone());
            }
            c[1].scope(|ui| {
                ui.spacing_mut().interact_size.x = ui.available_width();
                if ui.add(egui::Button::new(RichText::new("Open in Develop").color(INK).family(semi())).fill(BONE).stroke(Stroke::NONE).min_size(vec2(ui.available_width(), 32.0))).clicked() {
                    self.module = Module::Develop;
                    self.select(ui.ctx(), f.clone());
                }
            });
        });
    }

    /// Roll notes for the open folder, and the selected frame's own notes. Saved as they are typed.
    /// Roll notes as one summary line with Edit; the full form opens in place. Roll sheet always shows it open.
    fn roll_panel(&mut self, ui: &mut Ui) {
        self.roll_panel_ex(ui, false);
    }

    fn roll_panel_ex(&mut self, ui: &mut Ui, always_open: bool) {
        if self.folder.is_none() {
            return;
        }
        ui.add_space(20.0);
        let open = always_open || self.roll_open;
        ui.horizontal(|ui| {
            ui.label(caps("Roll notes"));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if always_open {
                    ui.label(RichText::new("for this folder").size(11.0).color(TEXT3));
                } else if small_action(ui, if open { "Done" } else { "Edit" }, false).on_hover_text("Camera, film and development for this folder, and this frame's settings").clicked() {
                    self.roll_open = !open;
                }
            });
        });
        ui.add_space(4.0);
        if open {
            self.roll_fields(ui);
        } else {
            self.roll_loaded();
            let line = self.roll.summary();
            let camera = self.roll.camera.trim().to_string();
            let line = [line, camera].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" · ");
            if line.is_empty() {
                ui.label(RichText::new("No notes yet").size(12.0).color(TEXT3));
            } else {
                ui.label(RichText::new(line).size(12.0).color(TEXT2));
            }
        }
    }

    /// The roll notes of the open folder, read when the folder changes.
    pub(super) fn roll_loaded(&mut self) -> Option<&crate::roll::Roll> {
        let dir = self.folder.clone()?;
        if self.roll_dir.as_ref() != Some(&dir) {
            self.roll = crate::roll::read(&dir).unwrap_or_default();
            self.roll_dir = Some(dir);
        }
        Some(&self.roll)
    }

    /// The roll notes' fields, without a heading.
    pub(super) fn roll_fields(&mut self, ui: &mut Ui) {
        let Some(dir) = self.folder.clone() else { return };
        self.roll_loaded();
        let mut changed = false;
        let r = &mut self.roll;
        let row = |ui: &mut Ui, label: &str, add: &mut dyn FnMut(&mut Ui) -> egui::Response| -> bool {
            ui.horizontal(|ui| {
                ui.allocate_ui_with_layout(vec2(78.0, 22.0), Layout::left_to_right(Align::Center), |ui| {
                    ui.set_min_width(78.0);
                    ui.label(RichText::new(label).size(12.0).color(TEXT3));
                });
                add(ui).changed()
            }).inner
        };
        // Hints are examples, not values: "e.g.", dim and italic, so an empty field never reads as filled in.
        fn text<'a>(v: &'a mut String, hint: &'a str) -> impl FnMut(&mut Ui) -> egui::Response + 'a {
            move |ui: &mut Ui| ui.add(egui::TextEdit::singleline(v).hint_text(RichText::new(hint).italics().color(TEXT3)).desired_width(f32::INFINITY))
        }
        // Number fields show a word while empty ("not noted"); draw that word dim like a hint.
        fn number(ui: &mut Ui, empty: bool, add: impl FnOnce(&mut Ui) -> egui::Response) -> egui::Response {
            ui.scope(|ui| {
                if empty {
                    ui.visuals_mut().override_text_color = Some(TEXT3);
                }
                add(ui)
            }).inner
        }
        changed |= row(ui, "Roll", &mut text(&mut r.roll, "e.g. 12"));
        changed |= row(ui, "Camera", &mut text(&mut r.camera, "e.g. Nikon FM2"));
        changed |= row(ui, "Lens", &mut text(&mut r.lens, "e.g. 50mm f/1.8"));
        // Film: one of the known stocks (so the conversion can use it), or any name.
        let known = negative::STOCKS.iter().find(|s| s.id == r.stock);
        let shown = known.map_or_else(|| if r.stock.is_empty() { RichText::new("Not noted").italics().color(TEXT3) } else { RichText::new(r.stock.clone()) }, |s| RichText::new(format!("{} {}", s.brand, s.name)));
        changed |= row(ui, "Film", &mut |ui: &mut Ui| {
            let mut resp = egui::ComboBox::from_id_salt("roll_stock").selected_text(shown.clone()).width(ui.available_width()).height(320.0).show_ui(ui, |ui| {
                let mut c = false;
                if picked(ui, r.stock.is_empty(), "Not noted").clicked() {
                    r.stock.clear();
                    c = true;
                }
                for s in STOCKS {
                    if picked(ui, r.stock == s.id, format!("{} {}", s.brand, s.name)).clicked() {
                        r.stock = s.id.to_string();
                        // Fill in the box speed from the name when it has one ("Portra 400").
                        if let Some(iso) = s.name.split_whitespace().filter_map(|w| w.trim_end_matches(['D', 'T']).parse::<f32>().ok()).last() {
                            r.iso = iso;
                        }
                        c = true;
                    }
                }
                c
            });
            if resp.inner == Some(true) {
                resp.response.mark_changed();
            }
            resp.response
        });
        if known.is_none() {
            changed |= row(ui, "", &mut text(&mut r.stock, "or type a film name"));
        }
        let iso_empty = r.iso <= 0.0;
        changed |= row(ui, "Box speed", &mut |ui: &mut Ui| number(ui, iso_empty, |ui| ui.add(egui::DragValue::new(&mut r.iso).range(0.0..=25600.0).speed(5.0).custom_formatter(|v, _| if v <= 0.0 { "Not noted".into() } else { format!("{v:.0} ISO") }).custom_parser(|t| t.trim().trim_end_matches(|c: char| c.is_alphabetic() || c == ' ').trim().parse().ok()))));
        let ei_empty = r.ei <= 0.0;
        changed |= row(ui, "Shot at", &mut |ui: &mut Ui| {
            let resp = number(ui, ei_empty, |ui| ui.add(egui::DragValue::new(&mut r.ei).range(0.0..=25600.0).speed(5.0).custom_formatter(|v, _| if v <= 0.0 { "box speed".into() } else { format!("{v:.0} EI") })));
            let p = r.push_label();
            if !p.is_empty() {
                ui.label(RichText::new(p).size(11.5).color(TEXT2));
            }
            resp
        });
        changed |= row(ui, "Developer", &mut text(&mut r.developer, "e.g. D-76 1+1"));
        changed |= row(ui, "Date", &mut text(&mut r.date, "YYYY-MM-DD"));
        ui.add_space(2.0);
        changed |= ui.add(egui::TextEdit::multiline(&mut r.notes).hint_text(RichText::new("Notes for the roll").italics().color(TEXT3)).desired_rows(2).desired_width(f32::INFINITY)).changed();
        // This frame's settings, when one is selected.
        if let Some(f) = self.lib_sel.clone() {
            let key = crate::roll::frame_key(&f);
            let mut fr = r.frame(&f);
            ui.add_space(10.0);
            ui.label(caps("This frame"));
            let mut fc = false;
            let (ap_empty, fl_empty) = (fr.aperture <= 0.0, fr.focal <= 0.0);
            fc |= row(ui, "Aperture", &mut |ui: &mut Ui| number(ui, ap_empty, |ui| ui.add(egui::DragValue::new(&mut fr.aperture).range(0.0..=64.0).speed(0.1).custom_formatter(|v, _| if v <= 0.0 { "Not noted".into() } else { format!("f/{v:.1}") }))));
            fc |= row(ui, "Shutter", &mut text(&mut fr.shutter, "e.g. 1/125"));
            fc |= row(ui, "Focal length", &mut |ui: &mut Ui| number(ui, fl_empty, |ui| ui.add(egui::DragValue::new(&mut fr.focal).range(0.0..=2000.0).speed(0.5).custom_formatter(|v, _| if v <= 0.0 { "roll's lens".into() } else { format!("{v:.0} mm") }))));
            fc |= row(ui, "Note", &mut text(&mut fr.note, ""));
            if fc {
                if fr.is_empty() {
                    r.frames.remove(&key);
                } else {
                    r.frames.insert(key, fr);
                }
                changed = true;
            }
        }
        if changed {
            if let Err(e) = crate::roll::write(&dir, &self.roll) {
                self.status = format!("Could not save the roll notes: {e}");
            }
        }
        // The film and its push set up every frame's conversion in one go.
        let usable = negative::STOCKS.iter().any(|s| s.id == self.roll.stock) || self.my_stocks.iter().any(|(_, c)| c.name == self.roll.stock.trim());
        if usable {
            ui.add_space(8.0);
            let push = self.roll.push_label();
            let label = if push.is_empty() { "Convert the roll with this film".to_string() } else { format!("Convert the roll with this film ({push})") };
            if ui.add(egui::Button::new(label).min_size(vec2(ui.available_width(), 28.0)))
                .on_hover_text("Every frame in this folder is converted as this film. A push adds contrast and a pull takes it away").clicked()
            {
                let mut n = 0;
                for f in self.files.clone() {
                    let mut q = params_for(&f);
                    let before = q.neg.clone();
                    // Re-applying shouldn't stack the push contrast: start from the stock's own contrast.
                    if q.neg.enabled && q.neg.stock == self.roll.stock {
                        q.neg.contrast = 0.0;
                    }
                    crate::roll::apply_stock(&self.roll, &mut q);
                    if q.neg != before && write_params(&f, &q).is_ok() {
                        self.meta.insert(f.clone(), Meta::of(&q));
                        n += 1;
                    }
                }
                if let Some(cur) = self.current.clone()
                    && cur.parent() == Some(dir.as_path())
                    && let Some(q) = read_params(&cur)
                {
                    self.params.neg = q.neg;
                    self.commit();
                }
                self.status = format!("{n} frame{} set to {}", if n == 1 { "" } else { "s" }, self.roll.stock_name());
            }
        }
    }

    // ---------- Develop ----------

    fn develop_left(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            ui.label(caps("Presets"));
        });
        let mut apply = None;
        let mut row = |ui: &mut Ui, i: usize| {
            let on = self.last_preset == Some(i);
            let (r, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 36.0), Sense::click());
            if on || resp.hovered() {
                ui.painter().rect_filled(r, 3.0, if on { BONE } else { CARD });
            }
            let th = Rect::from_min_size(r.min + vec2(4.0, 4.0), vec2(40.0, 28.0));
            match self.preset_tex.get(i) {
                Some(t) => egui::Image::new(t).uv(cover_uv(t, 40.0 / 28.0)).corner_radius(4).paint_at(ui, th),
                None => {
                    ui.painter().rect_filled(th, 4.0, CARD);
                }
            }
            ui.painter().text(pos2(th.right() + 10.0, r.center().y), Align2::LEFT_CENTER, &self.presets[i].0, FontId::proportional(13.0), if on { INK } else { TEXT });
            if resp.clicked() {
                apply = Some(i);
            }
        };
        // The built-in looks in their groups, then your own. Basic and your own start open.
        let mut first = 0;
        let yours = ("Yours", self.presets.len().saturating_sub(crate::presets::GROUPS.iter().map(|g| g.1).sum()));
        for (g, (title, n)) in crate::presets::GROUPS.into_iter().chain([yours]).enumerate() {
            let range = first..(first + n).min(self.presets.len());
            first = range.end;
            if range.is_empty() {
                continue;
            }
            let open = g == 0 || title == "Yours";
            disclose_from(ui, &format!("{title} ({})", range.len()), &format!("presets{g}"), open, |ui| range.for_each(|i| row(ui, i)));
        }
        // Film stocks you saved in Negative live in the same list: picking one converts this frame with it.
        let mut film = None;
        if !self.my_stocks.is_empty() {
            ui.add_space(6.0);
            ui.label(caps("My film"));
            for (k, (_, c)) in self.my_stocks.iter().enumerate() {
                let on = self.params.neg.enabled && c.apply(&self.params.neg) == self.params.neg;
                if ui.add(egui::Button::new(RichText::new(&c.name).size(13.0).color(if on { INK } else { TEXT })).fill(if on { BONE } else { Color32::TRANSPARENT }).stroke(Stroke::NONE).min_size(vec2(ui.available_width(), 30.0))).clicked() {
                    film = Some(k);
                }
            }
        }
        if let Some(k) = film {
            self.params.neg = self.my_stocks[k].1.apply(&self.params.neg);
            self.status = format!("Converting with {}", self.my_stocks[k].1.name);
        }
        if let Some(i) = apply {
            // Switching between presets starts from the same original, unless it was edited since.
            let base = match (&self.preset_mix, self.last_preset) {
                (Some((b, full)), Some(_)) if Params::blend(b, full, self.preset_amt / 100.0) == self.params => b.clone(),
                _ => self.params.clone(),
            };
            let full = preset_on(&base, i < self.builtin_presets, &self.presets[i].1);
            self.preset_amt = 100.0;
            self.params = full.clone();
            self.preset_mix = Some((base, full));
            self.last_preset = Some(i);
        }
        if self.last_preset.is_some()
            && let Some((base, full)) = &self.preset_mix
        {
            let before = self.preset_amt;
            ui.add_space(4.0);
            slider(ui, "Amount", &mut self.preset_amt, 0.0, 200.0, 100.0, None);
            if self.preset_amt != before {
                self.params = Params::blend(base, full, self.preset_amt / 100.0);
            }
        }
        let mut save = None;
        ui.horizontal(|ui| {
            ui.add(egui::TextEdit::singleline(&mut self.preset_name).hint_text("New preset").desired_width(ui.available_width() - 56.0).margin(vec2(8.0, 5.0)));
            if ui.add_enabled(!self.preset_name.trim().is_empty(), egui::Button::new("Save")).clicked() {
                save = Some(self.preset_name.clone());
            }
        });
        if let Some(name) = save {
            let p = self.params.clone();
            self.status = match self.add_preset(&name, p) {
                Ok(n) => format!("Saved stock {n}"),
                Err(e) => format!("Could not save stock: {e}"),
            };
            self.preset_name.clear();
        }
        // Outlined and full width, so its edge lines up with the preset name field above.
        if ui.add(egui::Button::new(RichText::new("Import Lightroom presets…").size(12.0).color(TEXT2)).min_size(vec2(ui.available_width(), 28.0))).clicked()
            && let Some(files) = rfd::FileDialog::new().add_filter("Lightroom preset", &["xmp"]).pick_files()
        {
            let (mut n, mut failed) = (0, 0);
            for f in files {
                match import_xmp_preset(&f).map(|(name, p)| self.add_preset(&name, p)) {
                    Some(Ok(_)) => n += 1,
                    _ => failed += 1,
                }
            }
            self.status = if failed == 0 { format!("Imported {n} stocks") } else { format!("Imported {n} stocks, {failed} could not be read or saved") };
        }
        ui.add_space(14.0);
        ui.horizontal(|ui| {
            ui.label(caps("Snapshots"));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui.add_enabled(self.current.is_some(), egui::Button::new(RichText::new("+ New").size(11.0).color(TEXT2)).fill(Color32::TRANSPARENT).stroke(Stroke::new(1.0, BTN_BORDER)).corner_radius(3).min_size(vec2(0.0, 22.0)))
                    .on_hover_text(format!("Save these settings to come back to ({})", keys::display(self.keymap.key("snapshot")))).clicked()
                {
                    self.add_snapshot();
                }
            });
        });
        let (mut restore, mut delete) = (None, None);
        for (i, sn) in self.params.snapshots.iter().enumerate() {
            let (r, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 24.0), Sense::click());
            if resp.hovered() {
                ui.painter().rect_filled(r, 5.0, hex(0x222226));
            }
            let current = Params { snapshots: vec![], ..self.params.clone() } == sn.params;
            ui.painter().text(pos2(r.left() + 6.0, r.center().y), Align2::LEFT_CENTER, &sn.name, FontId::proportional(12.0), if current { TEXT } else { TEXT2 });
            if current {
                ui.painter().circle_filled(pos2(r.right() - 10.0, r.center().y), 3.0, ACCENT);
            }
            let resp = resp.on_hover_text("Click to go back to it. Right-click to delete");
            if resp.clicked() {
                restore = Some(i);
            }
            if resp.secondary_clicked() {
                delete = Some(i);
            }
        }
        if let Some(i) = restore {
            let snaps = std::mem::take(&mut self.params.snapshots);
            let snap = snaps[i].params.clone();
            self.params = Params { snapshots: snaps, ..snap };
        }
        if let Some(i) = delete {
            self.params.snapshots.remove(i);
        }
        ui.add_space(14.0);
        ui.horizontal(|ui| {
            ui.label(caps("History"));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                // Same small outlined buttons as Snapshots' + New.
                ui.spacing_mut().item_spacing.x = 6.0;
                if ui.add_enabled(self.hist_pos + 1 < self.history.len(), egui::Button::new(RichText::new("Redo").size(11.0).color(TEXT2)).fill(Color32::TRANSPARENT).stroke(Stroke::new(1.0, BTN_BORDER)).corner_radius(3).min_size(vec2(0.0, 22.0))).clicked() {
                    self.undo(1);
                }
                if ui.add_enabled(self.hist_pos > 0, egui::Button::new(RichText::new("Undo").size(11.0).color(TEXT2)).fill(Color32::TRANSPARENT).stroke(Stroke::new(1.0, BTN_BORDER)).corner_radius(3).min_size(vec2(0.0, 22.0))).clicked() {
                    self.undo(-1);
                }
            });
        });
        let mut jump = None;
        egui::ScrollArea::vertical().id_salt("hist").auto_shrink([false, false]).show(ui, |ui| {
            if self.current.is_none() {
                ui.label(RichText::new("Changes show here once a frame is open.").size(11.0).color(TEXT3));
            }
            let rows = if self.current.is_some() { self.history.len() } else { 0 };
            for i in (0..rows).rev() {
                let (label, val) = if i == 0 { ("Opened".to_string(), String::new()) } else { describe_change(&self.history[i - 1], &self.history[i]) };
                let fg = if i == self.hist_pos { INK } else if i > self.hist_pos { TEXT3 } else { TEXT2 };
                let (r, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 24.0), Sense::click());
                if i == self.hist_pos || resp.hovered() {
                    ui.painter().rect_filled(r, 3.0, if i == self.hist_pos { BONE } else { CARD });
                }
                ui.painter().text(pos2(r.left() + 6.0, r.center().y), Align2::LEFT_CENTER, label, FontId::proportional(12.0), fg);
                ui.painter().text(pos2(r.right() - 6.0, r.center().y), Align2::RIGHT_CENTER, val, FontId::monospace(11.0), fg);
                if resp.clicked() {
                    jump = Some(i);
                }
            }
        });
        if let Some(i) = jump {
            self.goto_history(i);
        }
    }

    /// The tone curve in a large window you can move and resize.
    fn curve_window(&mut self, ctx: &egui::Context) {
        let mut open = true;
        egui::Window::new("Tone curve").open(&mut open).default_size([460.0, 470.0]).resizable(true).collapsible(false).show(ctx, |ui| {
            ui.horizontal(|ui| {
                segmented(ui, &mut self.curve_chan, &["RGB", "Red", "Green", "Blue"]);
                ui.add_space(12.0);
                ui.label(RichText::new("Brightness only").size(12.0).color(TEXT2));
                switch(ui, &mut self.params.curve_lum);
            });
            ui.add_space(6.0);
            let w = ui.available_width().max(240.0);
            let h = (ui.available_height() - 24.0).max(200.0);
            curve_editor(ui, &mut self.params, self.curve_chan, &mut self.curve_grab, Some(vec2(w, h)), &self.bins);
            ui.label(RichText::new("Click to add a point, drag to move it, double-click to remove it.").size(11.5).color(TEXT2));
        });
        if !open {
            self.curve_big = false;
        }
    }

    fn develop_right(&mut self, ui: &mut Ui) {
        if self.tool == Tool::Chart {
            self.chart_panel(ui);
            return;
        }
        if self.dcps.0 != self.current {
            let found = self.current.as_ref().and_then(|f| crate::lens::shot(&load::copy_of(f).unwrap_or(f.clone()))).map(|sh| {
                crate::dcp::for_camera(crate::dcp::all_files(), &sh.make, &sh.model).into_iter().cloned().collect()
            }).unwrap_or_default();
            self.dcps = (self.current.clone(), found);
        }
        let dcps = &self.dcps.1;
        let mut dcp_err = None;
        // Where this kind of file starts (a JPEG has no capture sharpening): reset targets and changed marks.
        let d = self.current.as_deref().map_or_else(Params::default, Params::for_file);
        let photo = &self.photo;
        let mixer_tab = &mut self.mixer_tab;
        let [o_basic, o_curve, o_mixer, o_grade, o_detail, o_lens, o_geo, o_fx, o_cal, o_border, o_spot, o_masks, _o_brush, o_lut, o_stock] = &mut self.open;
        let (curve_chan, curve_grab, curve_big) = (&mut self.curve_chan, &mut self.curve_grab, &mut self.curve_big);
        let bins = self.bins;
        let mask_ui = &mut self.mask_ui;
        let mut mask_tool_on = false;
        let profiles = &self.profiles;
        let mut chart_on = false;
        let mut pick_profile: Option<Option<crate::calib::ColorProfile>> = None;
        let p = &mut self.params;
        let (spot_size, crop_aspect) = (&mut self.spot_size, &mut self.crop_aspect);
        let (crop_guide, crop_custom, crop_portrait, straighten) = (&mut self.crop_guide, &mut self.crop_custom, &mut self.crop_portrait, &mut self.straighten);
        let mut crop_tool_on = false;
        let guided = &mut self.guided;
        let mut guides_clear = false;
        let (heal_mode, spot_sel) = (&mut self.heal_mode, &mut self.spot_sel);
        let mut set_aspect = None;
        let frame_aspect = photo.as_ref().map(|ph| {
            let (w, h) = develop::oriented(ph.preview.width(), ph.preview.height(), p);
            w as f32 / h as f32
        }).unwrap_or(1.5);
        let (mut pick_wb, mut dust, mut install_ai) = (false, false, false);
        let (mut lens_auto, mut lens_pick) = (false, None::<String>);
        let lens_query = &mut self.lens_query;
        let ai_busy = self.ai_busy;
        let picking_wb = self.picking_wb;

        // Gradients sampled from the same maths the pipeline uses.
        // Neutral ramp for ±100 tone sliders, even in perceived brightness (a, b are linear light).
        let grey_ramp = |a: f32, b: f32| move |t: f32| { let (ea, eb) = (linear_to_srgb(a), linear_to_srgb(b)); enc([ea + (eb - ea) * (t + 100.0) / 200.0; 3]) };
        let temp_g = |k: f32| neutral_through(wb_gains(k, 0.0));
        let tint_g = |t: f32| neutral_through(wb_gains(5500.0, t));
        let expo_g = |ev: f32| lin([(0.18 * 2f32.powf(ev)).min(1.0); 3]);
        let tone_g = grey_ramp(0.01, 0.8);
        let sat_ref = |k: f32| {
            // Sample: a mid orange-red, scaled like the Saturation slider does in linear light.
            let c = [0.55f32, 0.16, 0.06];
            let y = luma(c);
            lin(c.map(|v| (y + (v - y) * k).max(0.0)))
        };
        let sat_g = |t: f32| sat_ref(1.0 + t / 100.0);
        let vib_g = |t: f32| sat_ref(1.0 + t / 100.0 * 0.7);
        let dehaze_g = |t: f32| { let h = (t / 100.0 * 0.5).clamp(-0.5, 0.5); lin([0.12, 0.18, 0.28].map(|v: f32| if h > 0.0 { v * (1.0 + h) } else { v + (-h) * (0.6 - v) })) };
        let rainbow = |h: f32| hsv(h, 0.75, 0.9);

        // While the Mask tool is on, the panel is just the masks, as in Lightroom.
        if self.tool == Tool::Mask {
            let mut done = false;
            egui::ScrollArea::vertical().id_salt("develop_masks").auto_shrink([false, false]).show(ui, |ui| {
                egui::Frame::new().inner_margin(egui::Margin::symmetric(16, 12)).show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("Masks").size(14.0).family(semi()).color(TEXT));
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| done = ui.button("Done").clicked());
                    });
                    ui.add_space(6.0);
                    masks::masks_panel(ui, mask_ui, p);
                });
            });
            if done {
                self.tool = Tool::None;
            }
            return;
        }
        // Which sections hold edits (compared as saved, so every field type counts the same way). The lists that can
        // grow large (masks with thousands of brush dabs, snapshots holding whole settings) are set aside while the
        // rest is serialised, since this runs every frame; spots and masks are compared by count instead.
        let (spots, masks) = (std::mem::take(&mut p.spots), std::mem::take(&mut p.masks));
        let (snaps, brushes) = (std::mem::take(&mut p.snapshots), std::mem::take(&mut p.brushes));
        let pj = serde_json::to_value(&*p).unwrap_or_default();
        (p.spots, p.masks, p.snapshots, p.brushes) = (spots, masks, snaps, brushes);
        let dj = serde_json::to_value(&d).unwrap_or_default();
        let (has_spots, has_masks) = (!p.spots.is_empty(), !p.masks.is_empty() || !p.brushes.is_empty() || !p.grads.is_empty());
        let changed = |keys: &[&str]| keys.iter().any(|k| match *k { "spots" => has_spots, "masks" => has_masks, _ => pj.get(k) != dj.get(k) });
        egui::ScrollArea::vertical().id_salt("develop_right").auto_shrink([false, false]).show(ui, |ui| {
            section(ui, "Basic", o_basic, changed(&["temp","tint","exposure","contrast","highlights","shadows","whites","blacks","texture","clarity","dehaze","vibrance","saturation","bw","agx"]), |ui| {
                // Where Lightroom users look for black and white: the same switch as in the mixer below.
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Treatment").size(12.0).color(LABEL));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        // Listed right to left, so it reads Colour, B&W on screen.
                        let mut t = (!p.bw) as usize;
                        segmented(ui, &mut t, &["B&W", "Colour"]);
                        p.bw = t == 0;
                    });
                });
                // The eyedropper sits with "As shot" in the group's header, as Lightroom's does: an action, not a field.
                ui.horizontal(|ui| {
                    ui.label(caps("White balance"));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if small_action(ui, "As shot", false).clicked() {
                            (p.temp, p.tint) = (d.temp, d.tint);
                        }
                        if small_action(ui, "Auto", false).on_hover_text("Find white balance from the photo's neutral areas").clicked()
                            && let Some(ph) = photo
                        {
                            (p.temp, p.tint) = develop::auto_wb(&ph.preview);
                        }
                        pick_wb = small_action(ui, if picking_wb { "Cancel" } else { "Pick neutral" }, picking_wb)
                            .on_hover_text("Eyedropper (W). Click something that should be grey or white").clicked();
                    });
                });
                slider(ui, "Temp", &mut p.temp, 2000.0, 12000.0, d.temp, Some(&temp_g));
                slider(ui, "Tint", &mut p.tint, -150.0, 150.0, d.tint, Some(&tint_g));
                if group(ui, "Tone", Some("Auto"))
                    && let Some(ph) = photo
                {
                    *p = develop::auto_tone(&ph.preview, p); // only on click: it costs a full analysis
                }
                slider(ui, "Exposure", &mut p.exposure, -5.0, 5.0, 0.0, Some(&expo_g));
                slider(ui, "Contrast", &mut p.contrast, -100.0, 100.0, 0.0, None);
                slider(ui, "Highlights", &mut p.highlights, -100.0, 100.0, 0.0, Some(&grey_ramp(0.25, 0.95)));
                slider(ui, "Shadows", &mut p.shadows, -100.0, 100.0, 0.0, Some(&grey_ramp(0.005, 0.25)));
                slider(ui, "Whites", &mut p.whites, -100.0, 100.0, 0.0, Some(&grey_ramp(0.4, 1.0)));
                slider(ui, "Blacks", &mut p.blacks, -100.0, 100.0, 0.0, Some(&tone_g.clone()));
                // Standard is the Lightroom-like look; Gentle (AgX) keeps bright colours' hue and rolls highlights off softly.
                // A setting row in plain words, not a caps heading: it sits with the tone sliders it changes.
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Bright tones").size(12.0).color(LABEL))
                        .on_hover_text("Gentle uses the AgX tone mapper: bright highlights roll off to white and bright colours keep their hue (neon, sunsets, stage light). It looks flatter, so add Contrast to taste");
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let mut t = (!p.agx) as usize;
                        segmented(ui, &mut t, &["Gentle", "Standard"]);
                        p.agx = t == 0;
                    });
                });
                group(ui, "Presence", None);
                slider(ui, "Texture", &mut p.texture, -100.0, 100.0, 0.0, None);
                slider(ui, "Clarity", &mut p.clarity, -100.0, 100.0, 0.0, None);
                slider(ui, "Dehaze", &mut p.dehaze, -100.0, 100.0, 0.0, Some(&dehaze_g));
                slider(ui, "Vibrance", &mut p.vibrance, -100.0, 100.0, 0.0, Some(&vib_g));
                slider(ui, "Saturation", &mut p.saturation, -100.0, 100.0, 0.0, Some(&sat_g));
            });
            section(ui, "Tone curve", o_curve, changed(&["c_hi","c_li","c_da","c_sh","curves","curve_lum"]), |ui| {
                ui.horizontal(|ui| {
                    segmented(ui, curve_chan, &["RGB", "Red", "Green", "Blue"]);
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ghost(ui, "⛶", *curve_big).on_hover_text("Open the curve in a large window").clicked() {
                            *curve_big = !*curve_big;
                        }
                    });
                });
                if !*curve_big {
                    curve_editor(ui, p, *curve_chan, curve_grab, None, &bins);
                } else {
                    ui.label(RichText::new("The curve is open in its own window.").size(11.5).color(TEXT2));
                }
                switch_row(ui, "Brightness only", &mut p.curve_lum).on_hover_text("In luminosity mode the RGB curve changes brightness without shifting colours or saturation");
                ui.label(RichText::new("Click to add a point, drag to move it, double-click to remove it.").size(11.5).color(TEXT2));
                group(ui, "Regions", None);
                slider(ui, "Highlights", &mut p.c_hi, -100.0, 100.0, 0.0, None);
                slider(ui, "Lights", &mut p.c_li, -100.0, 100.0, 0.0, None);
                slider(ui, "Darks", &mut p.c_da, -100.0, 100.0, 0.0, None);
                slider(ui, "Shadows", &mut p.c_sh, -100.0, 100.0, 0.0, None);
            });
            section(ui, if p.bw { "B&W mixer" } else { "Colour mixer" }, o_mixer, changed(&["hsl", "bw", "bw_mix", "bw_sens"]), |ui| {
                switch_row(ui, "Black & white", &mut p.bw).on_hover_text("Turn the photo grey. The mixer below then sets how light each colour becomes, like a coloured filter on black-and-white film");
                if p.bw {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("Film sees").size(12.0).color(LABEL)).on_hover_text("The colours the black-and-white film is sensitive to, from the datasheets' spectral sensitivity curves. Orthochromatic film is blind to red (lips and skin blemishes go dark, blue skies white); extended-red film (SFX, Retro 80S) sees into the near infrared, so foliage and skin go light");
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            egui::ComboBox::from_id_salt("bw_sens").width(190.0).selected_text(p.bw_sens.label()).show_ui(ui, |ui| {
                                for s in crate::spectral::BwSens::ALL {
                                    if picked(ui, p.bw_sens == s, s.label()).clicked() {
                                        p.bw_sens = s;
                                    }
                                }
                            });
                        });
                    });
                    for (b, name) in ["Red", "Orange", "Yellow", "Green", "Aqua", "Blue", "Purple", "Magenta"].into_iter().enumerate() {
                        let h = HUE_CENTERS[b];
                        // The grey this colour becomes, as bw_grey makes it.
                        let g = move |t: f32| { let c = develop::hsv_to_rgb(h, 0.75, 0.8).map(crate::load::srgb_to_linear); let mut m = [0.0; 8]; m[b] = t; let y = develop::bw_grey(c, &m); lin([y.min(1.0); 3]) };
                        slider_ex(ui, name, Some(hsv(h, 0.7, 0.9)), &mut p.bw_mix[b], -100.0, 100.0, 0.0, Some(&g));
                    }
                    // Drop-downs that name what is set now ("Custom" once a slider moves), so the state is never a guess.
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("Filter").size(12.0).color(LABEL)).on_hover_text("The coloured filters used on black-and-white film, as starting points for the mixer");
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            let cur = develop::BW_FILTERS.iter().find(|f| f.1 == p.bw_mix).map_or("Custom", |f| f.0);
                            egui::ComboBox::from_id_salt("bw_filter").width(150.0).selected_text(cur).show_ui(ui, |ui| {
                                for (name, mix) in develop::BW_FILTERS {
                                    if picked(ui, cur == name, name).clicked() {
                                        p.bw_mix = mix;
                                    }
                                }
                            });
                        });
                    });
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("Toner").size(12.0).color(LABEL)).on_hover_text("Sets the shadows and highlights of Colour grading, so it can be fine-tuned there");
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            let cur = develop::toner_of(p).map_or("Custom", |i| develop::TONERS[i].0);
                            egui::ComboBox::from_id_salt("bw_toner").width(150.0).selected_text(cur).show_ui(ui, |ui| {
                                for (i, t) in develop::TONERS.iter().enumerate() {
                                    if picked(ui, cur == t.0, t.0).clicked() {
                                        develop::apply_toner(p, i);
                                    }
                                }
                            });
                        });
                    });
                    return;
                }
                ui.horizontal(|ui| segmented(ui, mixer_tab, &["Hue", "Saturation", "Luminance"]));
                for (b, name) in ["Red", "Orange", "Yellow", "Green", "Aqua", "Blue", "Purple", "Magenta"].into_iter().enumerate() {
                    let h = HUE_CENTERS[b];
                    // Same mappings as the mixer in develop.rs: ±100 hue = ±30°, saturation ×(1±1), luminance ×(1±0.4·s).
                    let g: Box<dyn Fn(f32) -> Color32> = match *mixer_tab {
                        0 => Box::new(move |t| hsv(h + t * 0.3, 0.8, 0.92)),
                        1 => Box::new(move |t| hsv(h, 0.6 * (1.0 + t / 100.0), 0.85)),
                        _ => Box::new(move |t| hsv(h, 0.7, 0.62 * (1.0 + t / 100.0 * 0.4 * 0.7) + t.max(0.0) / 100.0 * 0.2)),
                    };
                    slider_ex(ui, name, Some(hsv(h, 0.7, 0.9)), &mut p.hsl[b][*mixer_tab], -100.0, 100.0, 0.0, Some(&*g));
                }
            });
            section(ui, "Colour grading", o_grade, changed(&["grade","g_blend","g_bal"]), |ui| {
                grading_wheels(ui, p);
                for (z, name) in ["Shadows", "Midtones", "Highlights", "Global"].into_iter().enumerate() {
                    group(ui, name, None);
                    let h = p.grade[z][0];
                    slider_ex(ui, "Hue", Some(hsv(h, (p.grade[z][1] / 100.0).max(0.15), 0.9)), &mut p.grade[z][0], 0.0, 360.0, 0.0, Some(&rainbow));
                    slider(ui, "Saturation", &mut p.grade[z][1], 0.0, 100.0, 0.0, Some(&move |t: f32| hsv(h, t / 100.0, 0.85)));
                    slider(ui, "Luminance", &mut p.grade[z][2], -100.0, 100.0, 0.0, Some(&grey_ramp(0.03, 0.75)));
                }
                group(ui, "Blend", None);
                slider(ui, "Blending", &mut p.g_blend, 0.0, 100.0, d.g_blend, None);
                slider(ui, "Balance", &mut p.g_bal, -100.0, 100.0, 0.0, None);
            });
            section(ui, "Detail", o_detail, changed(&["sh_amt","sh_rad","sh_det","sh_mask","nr_lum","nr_det","nr_col","ai_nr"]), |ui| {
                group(ui, "Sharpening", None);
                slider(ui, "Amount", &mut p.sh_amt, 0.0, 150.0, d.sh_amt, None);
                slider(ui, "Radius", &mut p.sh_rad, 0.5, 3.0, d.sh_rad, None);
                slider(ui, "Detail", &mut p.sh_det, 0.0, 100.0, d.sh_det, None);
                slider(ui, "Masking", &mut p.sh_mask, 0.0, 100.0, d.sh_mask, None);
                group(ui, "Noise reduction", None);
                slider(ui, "Luminance", &mut p.nr_lum, 0.0, 100.0, 0.0, None);
                slider(ui, "Detail", &mut p.nr_det, 0.0, 100.0, d.nr_det, None);
                slider(ui, "Colour", &mut p.nr_col, 0.0, 100.0, d.nr_col, None);
                group(ui, "AI denoise", None);
                if denoise::installed() {
                    slider(ui, "Strength", &mut p.ai_nr, 0.0, 100.0, 0.0, None);
                    ui.label(RichText::new(if ai_busy { "Working… The first run on a photo takes a while, and the result is kept for next time." } else { "Removes noise with a neural network (RawNIND for RAW files, SCUNet for the rest). The sliders above fine-tune the result." }).size(11.5).color(TEXT2));
                } else {
                    install_ai = ui.add_enabled(!ai_busy, egui::Button::new(if ai_busy { "Downloading…" } else { "Download AI denoise (about 140 MB)" }).min_size(vec2(ui.available_width(), 28.0))).clicked();
                    ui.label(RichText::new("Optional. Downloads ONNX Runtime and the RawNIND and SCUNet models once, so ferrotype itself stays small.").size(11.5).color(TEXT2));
                }
            });
            section(ui, "Lens corrections", o_lens, changed(&["o_dist","o_vig","o_fringe","lens","lens_dist","lens_vig"]), |ui| {
                group(ui, "Profile", None);
                if p.lens.is_empty() {
                    lens_auto = ui.add(egui::Button::new("Enable profile corrections").min_size(vec2(ui.available_width(), 28.0)))
                        .on_hover_text("Find this lens in the lensfun database (about 1,500 lenses) from the photo's EXIF").clicked();
                } else {
                    ui.horizontal(|ui| {
                        ui.add(egui::Label::new(RichText::new(&p.lens).size(12.0).color(TEXT)).truncate());
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if ui.small_button("Off").clicked() {
                                p.lens.clear();
                            }
                        });
                    });
                    if p.lens_focal > 0.0 {
                        ui.label(RichText::new(format!("{:.0} mm{}", p.lens_focal, if p.lens_f > 0.0 { format!(" · f/{:.1}", p.lens_f) } else { String::new() })).size(11.5).color(TEXT2));
                    } else {
                        slider(ui, "Focal length", &mut p.lens_focal, 8.0, 300.0, 0.0, None);
                    }
                    slider(ui, "Distortion", &mut p.lens_dist, 0.0, 200.0, 100.0, None);
                    slider(ui, "Vignetting", &mut p.lens_vig, 0.0, 200.0, 100.0, None);
                }
                ui.add(egui::TextEdit::singleline(lens_query).hint_text("Search lenses…").desired_width(f32::INFINITY));
                let q = lens_query.to_lowercase();
                if q.len() >= 2 {
                    let words: Vec<&str> = q.split_whitespace().collect();
                    let mut shown = 0;
                    for l in &crate::lens::db().lenses {
                        let name = l.name();
                        let low = name.to_lowercase();
                        if words.iter().all(|w| low.contains(w)) {
                            if ui.selectable_label(p.lens == name, RichText::new(&name).size(12.0).color(if p.lens == name { INK } else { TEXT })).clicked() {
                                lens_pick = Some(name);
                            }
                            shown += 1;
                            if shown == 8 {
                                break;
                            }
                        }
                    }
                    if shown == 0 {
                        ui.label(RichText::new("No lens with that name").size(11.5).color(TEXT3));
                    }
                }
                group(ui, "Manual", None);
                slider(ui, "Distortion", &mut p.o_dist, -100.0, 100.0, 0.0, None);
                slider(ui, "Vignetting", &mut p.o_vig, -100.0, 100.0, 0.0, Some(&grey_ramp(0.05, 0.6)));
                slider(ui, "Defringe", &mut p.o_fringe, 0.0, 20.0, 0.0, None);
            });
            section(ui, "Crop & transform", o_geo, changed(&["t_vert","t_hor","t_rot","t_scale","flip_h","crop","rot90"]), |ui| {
                // Upright: found from the photo's straight lines, then written into the three sliders below, so
                // the result stays adjustable by hand.
                // "Off" is the group's action, like Crop's Reset, so the five ways to straighten fit on one row.
                if group(ui, "Upright", Some("Off")) {
                    (p.t_rot, p.t_vert, p.t_hor, p.t_scale) = (0.0, 0.0, 0.0, 100.0);
                }
                ui.horizontal(|ui| {
                    for (m, name) in crate::upright::Mode::ALL.iter() {
                        let tip = match m {
                            crate::upright::Mode::Auto => "Level, plus a gentle fix for leaning verticals when the photo clearly has them",
                            crate::upright::Mode::Level => "Level the horizon from the photo's straight lines",
                            crate::upright::Mode::Vertical => "Level and make converging verticals parallel (buildings)",
                            crate::upright::Mode::Full => "Level and straighten verticals and horizontals",
                        };
                        if small_action(ui, name, false).on_hover_text(tip).clicked()
                            && let Some(ph) = photo
                        {
                            *p = crate::upright::apply(&ph.preview, p, *m);
                        }
                    }
                    if small_action(ui, "Guided", *guided).on_hover_text("Draw two to four lines along edges that should be upright or level").clicked() {
                        *guided = !*guided;
                        crop_tool_on = *guided;
                        guides_clear = true;
                    }
                });
                if *guided {
                    ui.label(RichText::new("Drag along edges that should be upright (blue) or level (amber). From two guides on, the photo straightens to match. Right-click a guide to remove it.").size(11.5).color(TEXT2));
                }
                slider(ui, "Vertical", &mut p.t_vert, -100.0, 100.0, 0.0, None);
                slider(ui, "Horizontal", &mut p.t_hor, -100.0, 100.0, 0.0, None);
                slider(ui, "Rotate", &mut p.t_rot, -45.0, 45.0, 0.0, None);
                slider(ui, "Scale", &mut p.t_scale, 50.0, 150.0, 100.0, None);
                ui.columns(2, |c| {
                    if c[0].add(egui::Button::new("Rotate left").min_size(vec2(c[0].available_width(), 26.0))).on_hover_text("[").clicked() {
                        p.rotate(false);
                    }
                    if c[1].add(egui::Button::new("Rotate right").min_size(vec2(c[1].available_width(), 26.0))).on_hover_text("]").clicked() {
                        p.rotate(true);
                    }
                });
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Flip horizontal").size(12.0).color(LABEL));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| switch(ui, &mut p.flip_h));
                });
                if group(ui, "Crop", Some("Reset")) {
                    p.crop = [0.0; 4];
                }
                let mut a = *crop_aspect;
                segmented(ui, &mut a, &ASPECTS[..ASPECTS.len() - 1].iter().map(|x| x.0).collect::<Vec<_>>());
                ui.horizontal(|ui| {
                    let custom = *crop_aspect == ASPECTS.len() - 1;
                    if ui.selectable_label(custom, "Custom").on_hover_text("Type your own ratio, for example 5 by 7").clicked() {
                        a = ASPECTS.len() - 1;
                    }
                    let edit = |ui: &mut Ui, v: &mut f32| {
                        let r = ui.add(egui::DragValue::new(v).range(0.1..=100.0).speed(0.05).max_decimals(2));
                        r.changed() || r.gained_focus()
                    };
                    let [mut w, mut h] = *crop_custom;
                    // The sides only show for Custom, so they never look like the ratio of another preset.
                    let changed = custom && (edit(ui, &mut w) | { ui.label("×"); edit(ui, &mut h) });
                    if changed {
                        *crop_custom = [w, h];
                        a = ASPECTS.len() - 1;
                        set_aspect = Some(0.0);
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if small_action(ui, "Turn", *crop_portrait).on_hover_text("Swap the ratio's sides, landscape to portrait (Shift+X)").clicked() {
                            *crop_portrait = !*crop_portrait;
                            set_aspect = Some(0.0);
                        }
                    });
                });
                if a != *crop_aspect {
                    *crop_aspect = a;
                    set_aspect = Some(0.0);
                }
                let c = p.crop;
                let (cw, ch) = (1.0 - c[0] - c[2], 1.0 - c[1] - c[3]);
                ui.label(RichText::new(format!("Ratio {:.2} · {:.0}% of the frame. Use Crop in the toolbar to drag the corners.", cw * frame_aspect / ch.max(1e-3), cw * ch * 100.0)).size(11.5).color(TEXT2));
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Guide").size(12.0).color(LABEL));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        egui::ComboBox::from_id_salt("crop_guide").width(150.0).selected_text(CROP_GUIDES[*crop_guide]).show_ui(ui, |ui| {
                            for (i, g) in CROP_GUIDES.iter().enumerate() {
                                if picked(ui, *crop_guide == i, *g).clicked() {
                                    *crop_guide = i;
                                }
                            }
                        });
                    });
                });
                ui.horizontal(|ui| {
                    if ui.add(egui::Button::new(if *straighten { "Drag a line on the photo…" } else { "Straighten by a line" }).selected(*straighten).min_size(vec2(ui.available_width(), 26.0)))
                        .on_hover_text("Drag along a horizon or an edge that should be level or upright, and the photo turns to match").clicked()
                    {
                        *straighten = !*straighten;
                        crop_tool_on = *straighten;
                    }
                });
            });
            section(ui, "Heal", o_spot, changed(&["spots"]), |ui| {
                group(ui, "New marks", None);
                segmented(ui, heal_mode, &["Heal", "Clone", "Fill", "Red eye", "Avoid"]);
                slider(ui, "Size", spot_size, 0.5, 10.0, 2.0, None);
                ui.label(RichText::new(match *heal_mode {
                    0 => "Heal copies texture from nearby and blends it into the colour around the spot.",
                    1 => "Clone copies the source exactly, colour and all.",
                    2 => "Fill rebuilds the area from texture around it, for larger things like a sign, a branch or a stain.",
                    3 => "Click each red pupil with a circle a little larger than the pupil.",
                    _ => "Avoid marks what Fill must never copy from, like a person next to the area. It changes nothing by itself.",
                }).size(11.5).color(TEXT2));
                if let Some(sp) = spot_sel.and_then(|i| p.spots.get_mut(i)) {
                    group(ui, "Selected spot", None);
                    let mut m = if sp.avoid { 4 } else if sp.red_eye { 3 } else if sp.fill { 2 } else { sp.clone as usize };
                    segmented(ui, &mut m, &["Heal", "Clone", "Fill", "Red eye", "Avoid"]);
                    (sp.clone, sp.fill, sp.red_eye, sp.avoid) = (m == 1, m == 2, m == 3, m == 4);
                    if m < 2 {
                        slider(ui, "Source angle", &mut sp.angle, -180.0, 180.0, 0.0, None);
                    }
                    if m == 2 && ui.add(egui::Button::new("Try another fill").min_size(vec2(ui.available_width(), 28.0)))
                        .on_hover_text("Build this fill again from different matches; undo goes back").clicked() {
                        sp.variant = sp.variant.wrapping_add(1);
                    }
                }
                ui.horizontal(|ui| {
                    ui.label(RichText::new(format!("{} spots", p.spots.len())).size(12.0).color(LABEL));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui.add_enabled(!p.spots.is_empty(), egui::Button::new("Remove all")).clicked() {
                            p.spots.clear();
                        }
                        dust = ui.button("Find dust").on_hover_text("Marks small dark specks (dust on the scan or sensor) for healing").clicked();
                    });
                });
                ui.label(RichText::new("Choose Heal in the toolbar, then click a spot or paint over a larger area. Drag the thin source circle to take texture from somewhere else, and right-click a spot to remove it.").size(11.5).color(TEXT2));
            });
            section(ui, "Masks", o_masks, changed(&["masks"]), |ui| {
                mask_tool_on = masks::masks_panel(ui, mask_ui, p);
            });
            section(ui, "Film stock", o_stock, changed(&["fs_stock","fs_print","fs_dir","fs_scatter"]), |ui| {
                let name = |id: &str| crate::spectral::profile(id).map_or("None".to_string(), |f| f.name.clone());
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Stock").size(12.0).color(LABEL)).on_hover_text("Develop the photo as this film would: its spectral sensitivities, characteristic curves and dyes, from the manufacturer's datasheets");
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        egui::ComboBox::from_id_salt("fs_stock").width(190.0).selected_text(if p.fs_stock.is_empty() { "None".to_string() } else { name(&p.fs_stock) }).show_ui(ui, |ui| {
                            if picked(ui, p.fs_stock.is_empty(), "None").clicked() {
                                p.fs_stock.clear();
                            }
                            for f in crate::spectral::films() {
                                if picked(ui, p.fs_stock == f.id, &f.name).clicked() {
                                    p.fs_stock = f.id.clone();
                                    // The same stock's grain and halation, where Ferrotype knows it.
                                    if let Some(st) = STOCKS.iter().find(|s| negative::spectral_id(s) == Some(f.id.as_str())) {
                                        negative::film_look(st, p);
                                    }
                                }
                            }
                        });
                    });
                });
                if let Some(f) = crate::spectral::profile(&p.fs_stock) {
                    if f.positive {
                        ui.label(RichText::new("Slide film: viewed directly on a light box, no print.").size(11.5).color(TEXT2));
                    } else {
                        ui.label(RichText::new("Printed on").size(12.0).color(LABEL)).on_hover_text("The paper (or cine print film) the negative is printed on, with the enlarger's filtration set so mid grey prints neutral. Scan: the negative's own densities, inverted, as a flat scan would give before any grading");
                        {
                            {
                                let own = f.target_print.as_deref().map(|t| format!("{} (its own)", name(t))).unwrap_or_else(|| "Its own".into());
                                let shown = if p.fs_print.is_empty() { own.clone() } else if p.fs_print == crate::spectral::SCAN { "Scan (no print)".into() } else { name(&p.fs_print) };
                                egui::ComboBox::from_id_salt("fs_print").width(ui.available_width()).selected_text(shown).show_ui(ui, |ui| {
                                    if picked(ui, p.fs_print.is_empty(), own).clicked() {
                                        p.fs_print.clear();
                                    }
                                    for pp in crate::spectral::papers() {
                                        if picked(ui, p.fs_print == pp.id, &pp.name).clicked() {
                                            p.fs_print = pp.id.clone();
                                        }
                                    }
                                    if picked(ui, p.fs_print == crate::spectral::SCAN, "Scan (no print)").clicked() {
                                        p.fs_print = crate::spectral::SCAN.into();
                                    }
                                });
                            }
                        }
                    }
                    slider(ui, "DIR couplers", &mut p.fs_dir, 0.0, 100.0, d.fs_dir, None);
                    switch_row(ui, "Emulsion scatter", &mut p.fs_scatter).on_hover_text("Light spreading sideways in the emulsion before it is caught, most in the red layer at the bottom");
                    if p.neg.enabled {
                        ui.label(RichText::new("Off for scanned negatives: they already went through a film.").size(11.5).color(WARN));
                    }
                }
                ui.label(RichText::new("Film data: spektrafilm by Andrea Volpato, CC BY-SA 4.0.").size(11.0).color(TEXT2));
            });
            section(ui, "Effects", o_fx, changed(&["vig","vig_mid","vig_round","vig_fea","vig_hi","gr_amt","gr_size","gr_rough","gr_hi","gr_type","gr_color","hal_amt","hal_size","hal_thr","hal_film","hal_remjet","format"]), |ui| {
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Film format").size(12.0).color(LABEL)).on_hover_text("The film the picture is taken to be on. Grain, halation, emulsion scatter and DIR edges have a fixed size on the film, so they are finer on a bigger negative");
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        egui::ComboBox::from_id_salt("format").width(190.0).selected_text(p.format.label()).show_ui(ui, |ui| {
                            for fm in crate::spectral::Format::ALL {
                                if picked(ui, p.format == fm, fm.label()).clicked() {
                                    p.format = fm;
                                }
                            }
                        });
                    });
                });
                group(ui, "Vignette", None);
                slider(ui, "Amount", &mut p.vig, -100.0, 100.0, 0.0, Some(&grey_ramp(0.0, 0.85)));
                slider(ui, "Midpoint", &mut p.vig_mid, 0.0, 100.0, d.vig_mid, None);
                slider(ui, "Roundness", &mut p.vig_round, -100.0, 100.0, 0.0, None);
                slider(ui, "Feather", &mut p.vig_fea, 0.0, 100.0, d.vig_fea, None);
                slider(ui, "Highlights", &mut p.vig_hi, 0.0, 100.0, 0.0, None);
                group(ui, "Halation", None);
                // Classic: a red glow around highlights. Film layers: light reflected off the back of the base
                // into the red and green layers, held back by the remjet (anti-halation) backing.
                let mut hm = p.hal_film as usize;
                segmented(ui, &mut hm, &["Classic", "Film layers"]);
                p.hal_film = hm == 1;
                if p.hal_film {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("Remjet backing").size(12.5).color(LABEL)).on_hover_text("The anti-halation backing of cine film (an undercoat on still film). Off: removed, as on CineStill or Vision3 with the remjet washed off, for about 20 times more glow");
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| switch(ui, &mut p.hal_remjet));
                    });
                }
                slider(ui, "Amount", &mut p.hal_amt, 0.0, 100.0, 0.0, Some(&|t: f32| lin([0.05 + t / 100.0 * 0.7, 0.03 + t / 100.0 * 0.15, 0.03])));
                slider(ui, "Size", &mut p.hal_size, 0.0, 100.0, d.hal_size, None);
                slider(ui, "Threshold", &mut p.hal_thr, 0.0, 100.0, d.hal_thr, Some(&grey_ramp(0.15, 1.0)));
                egui::ComboBox::from_id_salt("match_stock").width(ui.available_width()).selected_text("Match a film stock's grain and halation…").show_ui(ui, |ui| {
                    for st in STOCKS {
                        if picked(ui, false, format!("{} {}", st.brand, st.name)).clicked() {
                            negative::film_look(st, p);
                        }
                    }
                });
                group(ui, "Grain", None);
                egui::ComboBox::from_id_salt("grain_type").width(ui.available_width()).selected_text(p.gr_type.label()).show_ui(ui, |ui| {
                    for t in crate::film::GrainType::ALL {
                        if picked(ui, p.gr_type == t, t.label()).clicked() {
                            p.gr_type = t;
                        }
                    }
                }).response.on_hover_text("Film types simulate the emulsion layer by layer: each colour layer has a coarse fast and a fine slow sublayer, so grain changes size and colour with exposure");
                slider(ui, "Amount", &mut p.gr_amt, 0.0, 100.0, 0.0, None);
                slider(ui, "Size", &mut p.gr_size, 0.0, 100.0, d.gr_size, None);
                slider(ui, "Roughness", &mut p.gr_rough, 0.0, 100.0, d.gr_rough, None);
                slider(ui, "Highlight grain", &mut p.gr_hi, 0.0, 100.0, d.gr_hi, None);
                if p.gr_type.colour() {
                    slider(ui, "Colour", &mut p.gr_color, 0.0, 100.0, d.gr_color, None);
                }
            });
            section(ui, "Border", o_border, changed(&["border"]), |ui| {
                group(ui, "Colour", None);
                let mut c = p.border.white as usize;
                segmented(ui, &mut c, &["Black", "White"]);
                p.border.white = c == 1;
                slider(ui, "Width", &mut p.border.width, 0.0, 20.0, 0.0, None);
                group(ui, "Canvas", None);
                let aspects = [0.0, 1.0, 0.8, 0.5625, 1.5];
                let mut a = aspects.iter().position(|v| (*v - p.border.aspect).abs() < 1e-3).unwrap_or(0);
                segmented(ui, &mut a, &["Photo", "1:1", "4:5", "9:16", "3:2"]);
                p.border.aspect = aspects[a];
                group(ui, "Caption", None);
                ui.add(egui::TextEdit::singleline(&mut p.border.caption).id(egui::Id::NULL.with("caption")).hint_text("Optional, for example Portra 400 · Lisbon").desired_width(f32::INFINITY).margin(vec2(8.0, 5.0)));
                ui.label(RichText::new("Width is a share of the long side. Canvas pads the frame out to a fixed shape, such as 4:5 for Instagram posts. A caption adds a band under the photo.").size(11.5).color(TEXT2));
            });
            section(ui, "Colour look (LUT)", o_lut, changed(&["lut","lut_amt"]), |ui| {
                let name = std::path::Path::new(&p.lut).file_name().map(|n| n.to_string_lossy().to_string());
                ui.horizontal(|ui| {
                    ui.label(RichText::new(name.as_deref().unwrap_or("None")).size(12.0).color(LABEL));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if !p.lut.is_empty() && ui.button("Remove").clicked() {
                            p.lut.clear();
                        }
                        if ui.button("Load .cube…").clicked()
                            && let Some(f) = rfd::FileDialog::new().add_filter("3D LUT", &["cube"]).pick_file()
                        {
                            p.lut = f.to_string_lossy().into();
                        }
                    });
                });
                if !p.lut.is_empty() {
                    if develop::load_cube(&p.lut).is_none() {
                        ui.label(RichText::new("Could not read this file. Only 3D .cube LUTs with a 0–1 range are supported.").size(11.5).color(WARN));
                    }
                    slider(ui, "Amount", &mut p.lut_amt, 0.0, 100.0, 100.0, None);
                }
                ui.label(RichText::new("Applied after the tone and colour settings, on display-ready colours (Rec.709 / sRGB LUTs).").size(11.5).color(TEXT2));
            });
            section(ui, "Calibration", o_cal, changed(&["cal_sh","cal","profile","dcp","dcp_tone"]), |ui| {
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Profile").size(12.0));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if small_action(ui, "From chart…", false).on_hover_text("Build a camera or scanner profile from a photo of a ColorChecker or IT8 chart").clicked() {
                            chart_on = true;
                        }
                        let shown = p.profile.as_ref().map_or("Standard", |c| c.name.as_str());
                        egui::ComboBox::from_id_salt("cal_profile").width(ui.available_width() - 8.0).selected_text(shown).show_ui(ui, |ui| {
                            if picked(ui, p.profile.is_none(), "Standard").clicked() {
                                pick_profile = Some(None);
                            }
                            for c in profiles {
                                if picked(ui, p.profile.as_ref().is_some_and(|x| x.name == c.name), &c.name).clicked() {
                                    pick_profile = Some(Some(c.clone()));
                                }
                            }
                        });
                    });
                });
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Camera profile").size(12.0)).on_hover_text("A DNG camera profile (.dcp), such as Adobe Standard or Camera Matching, from Lightroom, the free Adobe DNG Converter or RawTherapee");
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if small_action(ui, "Load…", false).on_hover_text("Choose a .dcp file").clicked()
                            && let Some(f) = rfd::FileDialog::new().add_filter("DNG camera profile", &["dcp"]).pick_file()
                        {
                            let path = f.to_string_lossy().to_string();
                            match std::fs::read(&f).map_err(|e| e.to_string()).and_then(|b| crate::dcp::parse(&b)) {
                                Ok(_) => p.dcp = path,
                                Err(e) => dcp_err = Some(e),
                            }
                        }
                        let shown = if p.dcp.is_empty() { "Ferrotype colour".to_string() } else { crate::dcp::label(Path::new(&p.dcp)) };
                        egui::ComboBox::from_id_salt("dcp").width(ui.available_width() - 8.0).selected_text(shown).show_ui(ui, |ui| {
                            if picked(ui, p.dcp.is_empty(), "Ferrotype colour").clicked() {
                                p.dcp.clear();
                            }
                            for f in dcps {
                                let fs = f.to_string_lossy().to_string();
                                if picked(ui, p.dcp == fs, crate::dcp::label(f)).on_hover_text(&fs).clicked() {
                                    p.dcp = fs;
                                }
                            }
                            if dcps.is_empty() {
                                ui.label(RichText::new("No profiles found for this camera. Install the free Adobe DNG Converter or RawTherapee, or use Load….").size(11.5).color(TEXT3));
                            }
                        });
                    });
                });
                if !p.dcp.is_empty() {
                    match crate::dcp::load(&p.dcp) {
                        Some(r) if r.has_tone() => { switch_row(ui, "Use the profile's tone curve", &mut p.dcp_tone).on_hover_text("Off keeps the camera's own tone, matched from its JPEG. On uses the contrast the profile was made with"); }
                        Some(_) => {}
                        None => { ui.label(RichText::new("This profile can't be read.").size(11.5).color(WARN)); }
                    }
                }
                if profiles.is_empty() && p.profile.is_none() {
                    ui.label(RichText::new("Profiles correct a camera's or scanner's colours. Build one from a chart shot under your light.").size(11.5).color(TEXT2));
                }
                ui.add_space(4.0);
                slider(ui, "Shadows tint", &mut p.cal_sh, -100.0, 100.0, 0.0, Some(&|t: f32| lin([0.12, 0.12 + t / 100.0 * 0.06, 0.12])));
                for (j, name) in ["Red", "Green", "Blue"].into_iter().enumerate() {
                    let mut e = [0.0f32; 3];
                    e[j] = 1.0;
                    // Same as calibration_matrix: hue rotates the primary around the grey axis by t·0.3°.
                    let hue_g = move |t: f32| { let c = hue_rotate(e, t * 0.3).map(|v| v.max(0.0)); let m = c[0].max(c[1]).max(c[2]).max(1e-3); lin(c.map(|v| v / m * 0.75)) };
                    let sat_g = move |t: f32| { let y = luma(e); lin(e.map(|v| (y + (v - y) * (1.0 + t / 100.0)).clamp(0.0, 1.0) * 0.75)) };
                    slider_ex(ui, &format!("{name} primary hue"), Some(lin(e.map(|v| v * 0.8))), &mut p.cal[j][0], -100.0, 100.0, 0.0, Some(&hue_g));
                    slider(ui, "Saturation", &mut p.cal[j][1], -100.0, 100.0, 0.0, Some(&sat_g));
                }
            });
        });
        if set_aspect.is_some() {
            if let Some(a) = self.crop_ratio() {
                self.set_crop_aspect(a);
            }
        }
        if self.tool != Tool::Crop && !crop_tool_on {
            (self.guided, self.straighten) = (false, false);
        }
        if guides_clear {
            self.guides.clear();
            self.straighten = false;
        }
        if crop_tool_on && self.tool != Tool::Crop {
            self.tool = Tool::Crop;
            self.zoom = None;
            self.view = View::After;
        }
        if let Some(pr) = pick_profile {
            self.set_profile(pr);
        }
        if let Some(e) = dcp_err {
            self.status = format!("Could not use that profile: {e}");
        }
        if chart_on {
            self.tool = Tool::Chart;
            self.chart.fit = None;
            self.zoom = None;
            self.view = View::After;
        }
        if mask_tool_on && self.tool != Tool::Mask {
            self.tool = Tool::Mask;
            self.zoom = None;
            self.view = View::After;
        }
        if pick_wb {
            self.picking_wb = !self.picking_wb;
            self.tool = Tool::None;
            self.zoom = None;
            self.view = View::After;
        }
        if dust {
            self.find_dust();
        }
        if lens_auto {
            self.auto_lens();
        }
        if let Some(name) = lens_pick {
            self.set_lens(name);
            self.lens_query.clear();
        }
        if install_ai {
            self.install_ai(ui.ctx());
        }
    }

    /// Turn on the lens profile matching this photo's EXIF.
    fn auto_lens(&mut self) {
        let Some(cur) = self.current.clone() else { return };
        match crate::lens::detect(&cur) {
            Some((name, focal, fnum, crop)) => {
                self.status = format!("Lens profile: {name}");
                (self.params.lens, self.params.lens_focal, self.params.lens_f, self.params.lens_crop) = (name, focal, fnum, crop);
            }
            None => {
                self.status = match crate::lens::shot(&cur) {
                    Some(s) if !s.lens.is_empty() => format!("No profile for \"{}\". Search for the lens by name", s.lens),
                    _ => "This photo doesn't say which lens took it. Search for the lens by name".into(),
                };
            }
        }
    }

    /// Use a lens profile picked by name, with the focal length and aperture from EXIF when there are any.
    fn set_lens(&mut self, name: String) {
        let shot = self.current.as_ref().and_then(|c| crate::lens::shot(c)).unwrap_or_default();
        let own = crate::lens::db().lenses.iter().find(|l| l.name() == name).map(|l| l.crop);
        self.params.lens_crop = crate::lens::camera_crop(&shot).or(own).unwrap_or(1.0);
        (self.params.lens_focal, self.params.lens_f) = (shot.focal, shot.fnum);
        self.params.lens = name;
    }

    /// Merge the selected photos into a panorama in the background.
    fn merge_pano(&mut self, ctx: &egui::Context, files: Vec<PathBuf>, proj: crate::pano::Projection) {
        if self.pano_busy {
            return;
        }
        self.pano_busy = true;
        let warp = self.pano_warp;
        self.status = format!("Merging {} photos…", files.len());
        let (tx, ctx2) = (self.tx.clone(), ctx.clone());
        std::thread::spawn(move || {
            let _job = crate::saver::job("Merging a panorama");
            let tx2 = tx.clone();
            let c3 = ctx2.clone();
            let r = caught(|| crate::make_pano(&files, proj, warp, &move |m| {
                let _ = tx2.send(Msg::Status(format!("Panorama: {m}…")));
                c3.request_repaint();
            }));
            let _ = tx.send(Msg::Pano(r));
            ctx2.request_repaint();
        });
    }

    /// Merge exposure brackets into HDR photos: the given groups, or (None) every bracket found in the folder.
    fn merge_hdr(&mut self, ctx: &egui::Context, groups: Option<Vec<Vec<PathBuf>>>) {
        if self.pano_busy {
            return;
        }
        self.pano_busy = true;
        self.status = "Merging to HDR…".into();
        let all = self.files.clone();
        let (tx, ctx2) = (self.tx.clone(), ctx.clone());
        std::thread::spawn(move || {
            let _job = crate::saver::job("Merging to HDR");
            let groups = groups.unwrap_or_else(|| crate::hdrmerge::brackets(&all));
            let mut outs = vec![];
            for (k, g) in groups.iter().enumerate() {
                let (tx2, c3, n) = (tx.clone(), ctx2.clone(), groups.len());
                let r = caught(|| crate::hdrmerge::merge_files(g, &move |m| {
                    let _ = tx2.send(Msg::Status(format!("HDR {}/{n}: {m}…", k + 1)));
                    c3.request_repaint();
                }));
                match r {
                    Ok(o) => outs.push(o),
                    Err(e) => {
                        let _ = tx.send(Msg::Hdr(Err(e)));
                        ctx2.request_repaint();
                        return;
                    }
                }
            }
            let _ = tx.send(Msg::Hdr(Ok(outs)));
            ctx2.request_repaint();
        });
    }

    /// Focus-stack `files` (in focus order) on a worker thread.
    fn focus_stack(&mut self, ctx: &egui::Context, files: Vec<PathBuf>) {
        if self.pano_busy {
            return;
        }
        self.pano_busy = true;
        self.status = "Focus stacking…".into();
        let (tx, ctx2) = (self.tx.clone(), ctx.clone());
        std::thread::spawn(move || {
            let _job = crate::saver::job("Focus stacking");
            let (tx2, c3) = (tx.clone(), ctx2.clone());
            let r = caught(|| crate::focus::stack_files(&files, &move |m| {
                let _ = tx2.send(Msg::Status(format!("Focus stack: {m}…")));
                c3.request_repaint();
            }));
            let _ = tx.send(Msg::Stacked(r));
            ctx2.request_repaint();
        });
    }

    /// Render `photo` with its edits to a 16-bit TIFF beside it and open that in `editor` (None: ask for a program
    /// and remember it).
    fn edit_in(&mut self, ctx: &egui::Context, photo: PathBuf, editor: Option<crate::editors::Editor>) {
        let editor = match editor {
            Some(e) => e,
            None => {
                let mut d = rfd::FileDialog::new().set_title("Choose an image editor");
                if cfg!(windows) {
                    d = d.add_filter("Programs", &["exe"]);
                }
                let Some(p) = d.pick_file() else { return };
                match crate::editors::remember(&p) {
                    Ok(_) => self.editors = crate::editors::all(),
                    Err(e) => self.status = format!("Could not save the program list: {e}"),
                }
                crate::editors::Editor { name: p.file_stem().unwrap_or_default().to_string_lossy().to_string(), path: p }
            }
        };
        if self.current.as_ref() == Some(&photo) {
            self.commit(); // the copy shows the edits as they are now
        }
        self.status = format!("Preparing a copy for {}…", editor.name);
        let (tx, ctx2, space) = (self.tx.clone(), ctx.clone(), self.export.space);
        std::thread::spawn(move || {
            let _job = crate::saver::job("Preparing a copy for another program");
            let r = caught(|| crate::editors::render_for_editing(&photo, space).and_then(|out| {
                crate::editors::launch(&editor.path, &out)?;
                Ok((out, editor.name.clone()))
            }));
            let _ = tx.send(Msg::EditOut(r));
            ctx2.request_repaint();
        });
    }

    /// Every two seconds: an edit copy saved in its program gets a fresh thumbnail (and reloads if it is open).
    fn watch_edits(&mut self, ctx: &egui::Context) {
        let now = ctx.input(|i| i.time);
        if self.edit_watch.is_empty() || now - self.edit_watch_at < 2.0 {
            if !self.edit_watch.is_empty() {
                ctx.request_repaint_after(std::time::Duration::from_secs(2));
            }
            return;
        }
        self.edit_watch_at = now;
        let mut changed = vec![];
        for (f, t) in &mut self.edit_watch {
            let m = std::fs::metadata(&*f).and_then(|m| m.modified()).ok();
            if m.is_some() && m != *t {
                *t = m;
                changed.push(f.clone());
            }
        }
        for f in changed {
            self.thumbs.remove(&f);
            self.thumb_pending.remove(&f);
            self.status = format!("{} was updated", f.file_name().unwrap_or_default().to_string_lossy());
            if self.current.as_ref() == Some(&f) {
                self.select(ctx, f);
            }
        }
    }

    fn install_ai(&mut self, ctx: &egui::Context) {
        self.ai_busy = true;
        let (tx, ctx2) = (self.tx.clone(), ctx.clone());
        std::thread::spawn(move || {
            let tx2 = tx.clone();
            let r = denoise::install(&|f, what| {
                let _ = tx2.send(Msg::Status(format!("Downloading {what}… {:.0}%", f * 100.0)));
                ctx2.request_repaint();
            });
            let _ = tx.send(Msg::AiInstalled(r));
            ctx2.request_repaint();
        });
    }

    fn develop_footer(&mut self, ui: &mut Ui) {
        // Everything that moves settings between frames in one place, Reset last and quiet: it throws work away.
        // One button style for the whole footer (outlined, like Paste previous and Sync settings below).
        let btn = |t: &str| egui::Button::new(t).min_size(vec2(0.0, 28.0));
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            if ui.add(btn("Copy")).on_hover_text("Copy these settings (Ctrl/Cmd+C)").clicked() {
                self.copied = Some(self.params.clone());
            }
            if ui.add_enabled(self.copied.is_some(), btn("Paste"))
                .on_hover_text("Paste the copied settings (Ctrl/Cmd+V), the groups chosen under Paste some…").clicked() {
                self.params = self.params.with_parts_of(self.copied.as_ref().unwrap(), &self.paste_groups);
            }
            if ui.add_enabled(self.copied.is_some(), btn("Paste some…"))
                .on_hover_text("Choose which settings to paste (Ctrl/Cmd+Shift+V)").clicked() {
                self.paste_dlg = Some(false);
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui.add(btn("Reset")).on_hover_text("Clear this photo's Develop settings (undo brings them back)").clicked() {
                    // The conversion and the profile it was measured with stay together.
                    let start = self.current.as_deref().map_or_else(Params::default, Params::for_file);
                    self.params = Params { neg: self.params.neg.clone(), profile: self.params.profile.clone(), ..start };
                }
            });
        });
        ui.add_space(6.0);
        ui.columns(2, |c| {
            if c[0].add_enabled(self.prev_params.is_some(), egui::Button::new("Paste previous").min_size(vec2(c[0].available_width(), 32.0))).on_hover_text("Apply the settings of the frame you edited before this one").clicked() {
                let prev = self.prev_params.clone().unwrap();
                self.params = self.params.with_look_of(&prev);
            }
            if c[1].add(egui::Button::new("Sync settings…").min_size(vec2(c[1].available_width(), 32.0))).on_hover_text("Choose which of these settings to copy to every photo in the folder").clicked() {
                self.paste_dlg = Some(true);
            }
        });
    }

    // ---------- Negative ----------

    fn negative_left(&mut self, ui: &mut Ui) {
        egui::Frame::new().inner_margin(egui::Margin { left: 12, right: 12, top: 16, bottom: 10 }).show(ui, |ui| {
            ui.label(caps("Film stock"));
            ui.add(egui::TextEdit::singleline(&mut self.stock_query).hint_text(format!("Search {} stocks", STOCKS.len())).desired_width(f32::INFINITY).margin(vec2(10.0, 7.0)));
            // One choice at a time, so a segmented control on one row rather than chips.
            ui.scope(|ui| {
                ui.spacing_mut().button_padding = vec2(8.0, 4.0);
                segmented(ui, &mut self.stock_tab, &["All", "Colour", "B&W", "Cine", "Slide"]);
            });
        });
        let y = ui.cursor().top();
        ui.painter().hline(ui.max_rect().x_range(), y, Stroke::new(1.0, DIVIDER));
        let q = self.stock_query.to_lowercase();
        let tab = self.stock_tab;
        let keep = |s: &&negative::Stock| {
            let kind_ok = match tab { 1 => s.kind == Kind::Color, 2 => s.kind == Kind::Bw, 3 => s.kind == Kind::Cine, 4 => s.kind == Kind::Slide, _ => true };
            kind_ok && (q.is_empty() || format!("{} {}", s.brand, s.name).to_lowercase().contains(&q))
        };
        let mut stock_clicked = false;
        egui::ScrollArea::vertical().id_salt("negative_left").auto_shrink([false, false]).show(ui, |ui| {
            egui::Frame::new().inner_margin(egui::Margin { left: 12, right: 12, top: 4, bottom: 16 }).show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 2.0;
                // Your own profiles first.
                ui.add_space(8.0);
                ui.label(caps("My film"));
                ui.add_space(4.0);
                let mut apply = None;
                let mut remove = None;
                let mut share = None;
                for (k, (_, c)) in self.my_stocks.iter().enumerate() {
                    if !q.is_empty() && !c.name.to_lowercase().contains(&q) {
                        continue;
                    }
                    let base = STOCKS.iter().find(|s| s.id == c.neg.stock);
                    let (r, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 34.0), Sense::click());
                    if resp.hovered() {
                        ui.painter().rect_filled(r, 6.0, hex(0x222226));
                    }
                    ui.painter().text(pos2(r.left() + 10.0, r.center().y), Align2::LEFT_CENTER, &c.name, FontId::proportional(13.0), TEXT);
                    let resp = resp.on_hover_text(format!("Based on {}. Right-click to share or delete.", base.map_or(String::new(), |b| format!("{} {}", b.brand, b.name))));
                    if resp.clicked() {
                        apply = Some(k);
                    }
                    resp.context_menu(|ui| {
                        if ui.button("Share as file…").clicked() {
                            share = Some(k);
                            ui.close();
                        }
                        if ui.button("Delete").clicked() {
                            remove = Some(k);
                            ui.close();
                        }
                    });
                }
                ui.horizontal(|ui| {
                    ui.add(egui::TextEdit::singleline(&mut self.my_stock_name).hint_text("Name this profile").desired_width(ui.available_width() - 64.0).margin(vec2(8.0, 5.0)));
                    let can = !self.my_stock_name.trim().is_empty() && self.params.neg.enabled;
                    if ui.add_enabled(can, egui::Button::new("Save")).on_hover_text("Save this photo's stock and adjustments as your own profile").on_disabled_hover_text("Convert a negative first, then name the profile").clicked() {
                        match negative::CustomStock::new(&self.my_stock_name, &self.params.neg).install() {
                            Ok(_) => {
                                self.status = format!("Saved stock profile {}", self.my_stock_name.trim());
                                self.my_stock_name.clear();
                                self.my_stocks = negative::custom_stocks();
                            }
                            Err(e) => self.status = format!("Could not save: {e}"),
                        }
                    }
                });
                // Its own row, so the name field keeps its width.
                ui.horizontal(|ui| {
                    if small_action(ui, "Import profile…", false).on_hover_text("Add a .ferrostock film profile someone shared").clicked()
                        && let Some(f) = rfd::FileDialog::new().add_filter("Film stock profile", &[negative::CUSTOM_EXT]).pick_file()
                    {
                        self.status = match negative::CustomStock::from_file(&f).and_then(|c| c.install().map(|_| c.name)) {
                            Ok(n) => format!("Added stock profile {n}"),
                            Err(e) => format!("Could not import: {e}"),
                        };
                        self.my_stocks = negative::custom_stocks();
                    }
                });
                // Room before the stock list, so the save row doesn't run into its first heading.
                ui.add_space(14.0);
                if let Some(k) = apply {
                    self.params.neg = self.my_stocks[k].1.apply(&self.params.neg);
                }
                if let Some(k) = share {
                    let c = self.my_stocks[k].1.clone();
                    if let Some(f) = rfd::FileDialog::new().set_file_name(format!("{}.{}", c.name, negative::CUSTOM_EXT)).save_file() {
                        self.status = match c.to_file(&f) { Ok(()) => format!("Saved {}", f.display()), Err(e) => format!("Could not save: {e}") };
                    }
                }
                if let Some(k) = remove {
                    let _ = std::fs::remove_file(&self.my_stocks[k].0);
                    self.my_stocks = negative::custom_stocks();
                }
                let mut last_brand = "";
                for s in STOCKS.iter().filter(keep) {
                    if s.brand != last_brand {
                        ui.add_space(8.0);
                        ui.label(caps(s.brand));
                        last_brand = s.brand;
                    }
                    // Marked only while converting: a highlighted stock on an unconverted frame read as "in use".
                    let on = self.params.neg.enabled && self.params.neg.stock == s.id;
                    let (r, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 34.0), Sense::click());
                    if on || resp.hovered() {
                        ui.painter().rect_filled(r, 3.0, if on { BONE } else { CARD });
                    }
                    ui.painter().text(pos2(r.left() + 10.0, r.center().y), Align2::LEFT_CENTER, s.name, FontId::proportional(13.0), if on { INK } else { TEXT });
                    ui.painter().text(pos2(r.right() - 8.0, r.center().y), Align2::RIGHT_CENTER, stock_iso(s), FontId::monospace(11.0), if on { ON_BONE } else { TEXT3 });
                    if resp.clicked() {
                        self.params.neg.stock = s.id.into();
                        self.params.neg.enabled = true;
                        stock_clicked = true;
                    }
                }
            });
        });
        if stock_clicked {
            self.stock_picked();
        }
    }

    fn negative_right(&mut self, ui: &mut Ui) {
        let auto_base = self.auto_base();
        let profile = self.params.profile.clone();
        let ir_clean = self.params.ir_clean;
        let roll_film = self.roll_stock_mismatch();
        let mut use_roll_film = false;
        let np = &mut self.params.neg;
        let st = negative::stock(&np.stock);
        let mut add_character = false;
        let mut open_scan = false;
        egui::ScrollArea::vertical().id_salt("negative_right").auto_shrink([false, false]).show(ui, |ui| {
            egui::Frame::new().inner_margin(16.0).show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 10.0;
                ui.horizontal(|ui| {
                    // Until the frame is converted the stock is only a choice, so the header says so.
                    let on = np.enabled;
                    let (r, _) = ui.allocate_exact_size(vec2(44.0, 44.0), Sense::hover());
                    ui.painter().rect_filled(r, 6.0, if on { stock_chip(st) } else { stock_chip(st).gamma_multiply(0.35) });
                    ui.painter().rect_stroke(r, 6.0, Stroke::new(1.0, hex(0x3A3A40)), egui::StrokeKind::Inside);
                    ui.vertical(|ui| {
                        ui.spacing_mut().item_spacing.y = 2.0;
                        ui.label(RichText::new(format!("{} {}", st.brand, st.name)).family(semi()).size(15.0).color(if on { TEXT } else { TEXT2 }));
                        let iso = stock_iso(st);
                        let what = if iso.is_empty() { kind_label(st) } else { format!("ISO {iso} · {}", kind_label(st)) };
                        ui.label(RichText::new(if on { what } else { format!("Not converted · {what}") }).size(12.0).color(TEXT2));
                    });
                });
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Convert negative").size(12.0).color(LABEL));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| switch(ui, &mut np.enabled));
                });
                if let Some(name) = &roll_film {
                    ui.horizontal_wrapped(|ui| {
                        ui.label(RichText::new(format!("The roll notes say {name}.")).size(11.5).color(TEXT2));
                        use_roll_film = ui.button(format!("Use {name}")).on_hover_text("Convert this frame as the film in the roll notes").clicked();
                    });
                }
                // Steps 1–3 do nothing until the frame is converted: say so, and grey them out.
                if !np.enabled {
                    ui.label(RichText::new("Off. Turn on, or pick a stock, to convert this frame.").size(11.5).color(TEXT2));
                    // egui reads this when the ui is disabled, so it goes first. 0.75 keeps dim captions above 3:1
                    // and labels near 5:1 (egui's 0.5 gave 2:1), so you can still read what turning it on gives.
                    ui.visuals_mut().disabled_alpha = 0.75;
                    ui.disable();

                }
                ui.add_space(6.0);

                ui.label(caps("1 · Film base"));
                egui::Frame::new().fill(CARD).corner_radius(8).inner_margin(10.0).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal(|ui| {
                        let base = np.base.or(auto_base);
                        let (r, _) = ui.allocate_exact_size(vec2(32.0, 32.0), Sense::hover());
                        ui.painter().rect_filled(r, 4.0, base.map(lin).unwrap_or(hex(0x3A3A40)));
                        ui.vertical(|ui| {
                            ui.spacing_mut().item_spacing.y = 2.0;
                            ui.label(RichText::new(if np.base.is_some() { "Sampled from rebate" } else { "Auto · brightest area" }).size(12.0));
                            let rgb = base.map(|b| b.map(|v| (linear_to_srgb(v) * 255.0) as u8)).map(|c| format!("R {}  G {}  B {}", c[0], c[1], c[2])).unwrap_or("—".into());
                            ui.label(RichText::new(rgb).monospace().size(11.0).color(TEXT2));
                        });
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if np.base.is_some() && ghost(ui, "Auto", false).clicked() {
                                np.base = None;
                                np.levels = None;
                            }
                            if ui.add(egui::Button::new(RichText::new(if self.picking_base { "Cancel" } else { "Resample" }).size(11.5)).min_size(vec2(0.0, 26.0))).clicked() {
                                self.picking_base = !self.picking_base;
                                self.view = View::After;
                            }
                        });
                    });
                    // Auto takes the brightest part of the scan for clear film. On a frame cropped tight there is
                    // none, and a highlight of the picture is taken instead: the colours come out cast, with no
                    // other sign of why.
                    let colour_neg = matches!(negative::stock(&np.stock).kind, negative::Kind::Color | negative::Kind::Cine);
                    if np.enabled && np.base.is_none() && colour_neg && auto_base.is_some_and(|b| !negative::orange_mask(b)) {
                        ui.add_space(4.0);
                        ui.label(RichText::new("No clear film edge found, so the colours may be off. Resample on the rebate, or use a blank-frame shot.").size(11.5).color(WARN));
                    }
                });
                ui.add_space(6.0);

                ui.label(caps("2 · Look"));
                let w = (ui.available_width() - 4.0) / 2.0;
                for row in [[(Look::Neutral, "Neutral"), (Look::Frontier, "Frontier")], [(Look::Noritsu, "Noritsu"), (Look::Linear, "Linear")]] {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 4.0;
                        for (l, n) in row {
                            // Nothing looks chosen while conversion is off; picking one turns it on, like a stock.
                            if tile(ui, n, np.enabled && np.look == l, w).clicked() {
                                np.look = l;
                                np.enabled = true;
                            }
                        }
                    });
                }
                ui.add_space(6.0);

                add_character = ui.button(format!("Add {}'s grain and halation", st.name)).on_hover_text("Sets Grain and Halation in Develop's Effects").clicked();
                ui.add_space(6.0);

                ui.label(caps("3 · Paper"));
                // Darkroom controls: a paper grade and the enlarger time. ("Print" stays the export button's word.)
                slider_step(ui, "Paper grade", None, &mut np.grade, 0.0, 5.0, negative::NEUTRAL_GRADE, None, Some(0.5));
                // "Print time", not "Exposure": more time is a darker print, the other way from Develop's Exposure.
                slider(ui, "Print time", &mut np.print_exp, -3.0, 3.0, 0.0, None);
                ui.label(RichText::new(format!("Grade {} {}. Print time is in stops: more time, darker print. Try a test strip or ring-around above the photo.", fmt_grade(np.grade), grade_words(np.grade))).size(11.5).color(TEXT2))
                    .on_hover_text(format!("Paper range ISO R {:.0}", negative::iso_r(np.grade)));
                ui.add_space(6.0);

                ui.label(caps("4 · Balance"));
                // Neutral greys: RawTherapee's way of calibrating a roll, in density.
                let mut pick_greys = false;
                ui.horizontal(|ui| {
                    let n = np.greys.len();
                    ui.label(RichText::new(match n { 0 => "No greys picked", 1 => "One grey picked", _ => "Two greys picked" }).size(12.0));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if n > 0 && ghost(ui, "Clear", false).clicked() {
                            np.greys.clear();
                        }
                        pick_greys = ui.add(egui::Button::new(RichText::new(if self.picking_greys { "Cancel" } else if n == 1 { "Add a second" } else { "Pick greys" }).size(11.5)).min_size(vec2(0.0, 26.0)))
                            .on_hover_text("Click a dark grey and a light grey on the photo. One takes out a colour cast. Two also make shadows and highlights match, which fixes casts that change with brightness").clicked();
                    });
                });
                ui.label(RichText::new(if np.greys.len() >= 2 { "Shadows and highlights are balanced to your greys. Apply to roll to use them on every frame." } else { "Pick a dark and a light grey to balance the whole tonal range." }).size(11.5).color(TEXT2));
                if pick_greys {
                    self.picking_greys = !self.picking_greys;
                    self.picking_base = false;
                    self.view = View::After;
                }
                ui.add_space(4.0);
                let d = negative::NegParams::default();
                // Balance shifts one print channel; tracks show that shift on mid grey (×3 so the hue reads).
                let shift = |ch: usize, sign: f32| move |t: f32| { let mut c = [0.5f32; 3]; c[ch] += sign * t / 100.0 * 0.3; enc(c) };
                slider(ui, "Density", &mut np.density, -100.0, 100.0, 0.0, Some(&|t: f32| enc([0.5 - t / 100.0 * 0.3; 3])));
                slider(ui, "Contrast", &mut np.contrast, -100.0, 100.0, 0.0, None);
                slider(ui, "Cyan–Red", &mut np.cy, -100.0, 100.0, 0.0, Some(&shift(0, 1.0)));
                slider(ui, "Magenta–Green", &mut np.mg, -100.0, 100.0, 0.0, Some(&shift(1, 1.0)));
                slider(ui, "Yellow–Blue", &mut np.yb, -100.0, 100.0, 0.0, Some(&shift(2, 1.0)));
                slider(ui, "Shadow roll-off", &mut np.toe, 0.0, 100.0, d.toe, None);
                slider(ui, "Highlight roll-off", &mut np.shoulder, 0.0, 100.0, d.shoulder, None);
                ui.add_space(6.0);

                ui.label(caps("5 · Roll"));
                let mut locked = np.levels.is_some();
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Lock balance across roll").size(12.0));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| switch(ui, &mut locked));
                });
                ui.label(RichText::new(if np.levels.is_some() { "Base and levels come from this frame. Use Apply to roll so every frame matches." } else { "Each frame is balanced on its own." }).size(12.0).color(TEXT2));
                if locked != np.levels.is_some() {
                    if locked {
                        if let Some(ph) = &self.photo {
                            let geo = develop::geometry(&ph.preview, &Params { neg: np.clone(), profile: profile.clone(), ..Default::default() });
                            let (b, l) = negative::analyse(&geo, np);
                            (np.base, np.levels) = (Some(b), Some(l));
                        }
                    } else {
                        np.levels = None;
                    }
                }
                if ui.button("Apply to roll").on_hover_text("Copy this conversion and colour profile to every photo in the folder").clicked() {
                    let neg = np.clone();
                    let cur = self.current.clone();
                    let mut n = 0;
                    for f in self.files.iter().filter(|f| Some(*f) != cur.as_ref()) {
                        let q = Params { neg: neg.clone(), profile: profile.clone(), ..params_for(f) };
                        if write_params(f, &q).is_ok() {
                            self.meta.insert(f.clone(), Meta::of(&q));
                            n += 1;
                        }
                    }
                    self.status = format!("Applied to {n} frames");
                }
                ui.add_space(6.0);

                // Frames, film base from a blank shot, dust and infrared clean all live in Scan, under one set of names.
                ui.label(caps("6 · Scanning"));
                ui.label(RichText::new(if ir_clean > 0.0 { "Frames, film base, dust and infrared clean are set in Scan. Infrared clean is on for this frame." } else { "Frames, film base, dust and infrared clean are set in Scan." }).size(11.5).color(TEXT2));
                if ui.add(egui::Button::new("Edit in Scan").min_size(vec2(ui.available_width(), 28.0))).on_hover_text("Open this frame on Scan's light table").clicked() {
                    open_scan = true;
                }
            });
        });
        if use_roll_film {
            let r = self.roll.clone();
            crate::roll::apply_stock(&r, &mut self.params);
        }
        if open_scan {
            self.module = Module::Scan;
            self.scan.page = 0;
            self.tool = Tool::None;
        }
        if add_character {
            negative::film_look(st, &mut self.params);
        }
    }

    fn scan_base_from_shot(&mut self) {
        let Some(f) = rfd::FileDialog::new().set_title("Photo of blank film").pick_file() else { return };
        match load::load_quick(&f, 800) {
            Ok(img) => {
                // Average the middle of the frame: it is all film base.
                let (w, h) = img.dimensions();
                let (mut acc, mut n) = ([0f32; 3], 0f32);
                for y in h / 4..h * 3 / 4 {
                    for x in w / 4..w * 3 / 4 {
                        let p = img.get_pixel(x, y).0;
                        (0..3).for_each(|k| acc[k] += p[k]);
                        n += 1.0;
                    }
                }
                // The blank frame is read without a profile; the scans it applies to go through this photo's.
                self.params.neg.base = Some(crate::calib::reprofile(acc.map(|a| (a / n.max(1.0)).max(1e-4)), None, self.params.profile.as_ref()));
                self.params.neg.levels = None;
                self.status = format!("Film base taken from {}", f.file_name().unwrap_or_default().to_string_lossy());
            }
            Err(e) => self.status = format!("Could not open: {e}"),
        }
    }

    fn negative_footer(&mut self, ui: &mut Ui) {
        ui.columns(2, |c| {
            if c[0].add(egui::Button::new("Reset conversion").min_size(vec2(c[0].available_width(), 32.0))).on_hover_text("Back to this stock's defaults").clicked() {
                self.params.neg = negative::NegParams { enabled: true, stock: self.params.neg.stock.clone(), ..Default::default() };
            }
            // Secondary: Print in the top bar is this view's one filled button.
            if c[1].add(egui::Button::new("Open in Develop").min_size(vec2(c[1].available_width(), 32.0))).clicked() {
                self.module = Module::Develop;
            }
        });
    }

    fn shortcuts(&mut self, ctx: &egui::Context) {
        // Setting a shortcut in the editor: the next key press is the new binding.
        if let Some(id) = self.binding {
            let pressed = ctx.input(|i| i.events.iter().find_map(|e| match e {
                egui::Event::Key { key, pressed: true, modifiers, .. } => Some((*key, modifiers.shift)),
                _ => None,
            }));
            if let Some((key, shift)) = pressed {
                if key != egui::Key::Escape {
                    let combo = keys::combo(key, shift);
                    if let Some(lost) = self.keymap.set(id, combo.clone()) {
                        let name = keys::ACTIONS.iter().find(|a| a.0 == id).map_or("", |a| a.1);
                        self.status = format!("{} was {lost}; it is now {name}, and {lost} has no key", keys::display(&combo));
                    }
                    if let Err(e) = self.keymap.save() {
                        self.status = format!("Could not save shortcuts: {e}");
                    }
                }
                self.binding = None;
            }
            return;
        }
        if ctx.egui_wants_keyboard_input() {
            return;
        }
        let km = &self.keymap;
        let hit: Vec<&'static str> = ctx.input(|i| keys::ACTIONS.iter().map(|a| a.0).filter(|id| km.pressed(i, id)).collect());
        let browsing = matches!(self.module, Module::Library | Module::Cull);
        // Ratings and labels work on the selection while browsing, or on the open photo.
        let target = if browsing { self.lib_sel.clone() } else { self.current.clone() };
        for id in hit {
            let (stars, flag, label) = match id {
                "rate0" | "rate1" | "rate2" | "rate3" | "rate4" | "rate5" => (Some(id[4..].parse::<u8>().unwrap_or(0)), None, None),
                "pick" => (None, Some(1i8), None),
                "reject" => (None, Some(-1), None),
                "unflag" => (None, Some(0), None),
                "red" => (None, None, Some(1u8)),
                "yellow" => (None, None, Some(2)),
                "green" => (None, None, Some(3)),
                "blue" => (None, None, Some(4)),
                "purple" => (None, None, Some(5)),
                _ => (None, None, None),
            };
            if stars.is_some() || flag.is_some() || label.is_some() {
                if let Some(f) = &target {
                    self.rate(f, stars, flag, label);
                    self.status = match (stars, flag, label) {
                        (Some(n), ..) => format!("Rated {n} stars"),
                        (_, Some(1), _) => "Picked".into(),
                        (_, Some(-1), _) => "Rejected".into(),
                        (_, Some(_), _) => "Flag cleared".into(),
                        _ => "Label set".into(),
                    };
                }
                continue;
            }
            match id {
                "next" | "prev" => {
                    let d = if id == "next" { 1 } else { -1 };
                    if browsing {
                        self.step_selection(d);
                    } else if self.pointer_over_canvas(ctx) && self.tool == Tool::None && self.zoom.is_none() {
                        // Over the photo, as in Lightroom; over the panels the arrows nudge the slider under the mouse.
                        self.step(ctx, d);
                    }
                }
                "cull" => {
                    self.module = if self.module == Module::Cull { Module::Library } else { Module::Cull };
                }
                "compare" => self.cull.compare = !self.cull.compare,
                "focus" => self.cull.focus = !self.cull.focus,
                "library" => self.module = Module::Library,
                "develop" => {
                    if let Some(f) = self.lib_sel.clone()
                        && browsing
                    {
                        self.module = Module::Develop;
                        if self.current.as_ref() != Some(&f) {
                            self.select(ctx, f);
                        }
                    } else {
                        self.module = Module::Develop;
                    }
                }
                "vcopy" => self.new_copy_of_current(),
                "edit_in" => {
                    let f = if self.module == Module::Library { self.lib_sel.clone() } else { self.current.clone() };
                    if let Some(f) = f {
                        let first = self.editors.first().cloned();
                        self.edit_in(ctx, f, first);
                    }
                }
                _ if browsing => {}
                "zoom" => self.toggle_zoom([0.5, 0.5]),
                "before" => self.view = if self.view == View::Before { View::After } else { View::Before },
                "clipping" => self.clip_view = !self.clip_view,
                "crop" | "heal" | "gradient" | "brush" | "target" if self.module == Module::Develop => {
                    let t = match id { "crop" => Tool::Crop, "heal" => Tool::Heal, "target" => Tool::Target, _ => Tool::Mask };
                    if t == Tool::Target {
                        self.open[if self.target_mode == 0 { 1 } else { 2 }] = true;
                    }
                    if t == Tool::Mask {
                        self.mask_ui.draw = if id == "brush" { Draw::Brush } else { Draw::Linear };
                    }
                    self.tool = if self.tool == t { Tool::None } else { t };
                    self.zoom = None;
                    self.view = View::After;
                }
                "wb" => {
                    self.picking_wb = !self.picking_wb;
                    self.tool = Tool::None;
                    self.zoom = None;
                }
                "crop_guide" if self.tool == Tool::Crop => self.crop_guide = (self.crop_guide + 1) % CROP_GUIDES.len(),
                "crop_turn" if self.tool == Tool::Crop => {
                    self.crop_portrait = !self.crop_portrait;
                    if let Some(a) = self.crop_ratio() {
                        self.set_crop_aspect(a);
                    } else {
                        // Free: turn the frame itself, keeping its centre.
                        let [l, t, r, b] = self.params.crop;
                        let (cx, cy, w, h) = ((l + 1.0 - r) / 2.0, (t + 1.0 - b) / 2.0, 1.0 - l - r, 1.0 - t - b);
                        let fa = self.photo.as_ref().map_or(1.5, |ph| { let (w, h) = develop::oriented(ph.preview.width(), ph.preview.height(), &self.params); w as f32 / h as f32 });
                        let (nw, nh) = ((h / fa).min(1.0), (w * fa).min(1.0));
                        let (cx, cy) = (cx.clamp(nw / 2.0, 1.0 - nw / 2.0), cy.clamp(nh / 2.0, 1.0 - nh / 2.0));
                        self.params.crop = [cx - nw / 2.0, cy - nh / 2.0, 1.0 - cx - nw / 2.0, 1.0 - cy - nh / 2.0];
                    }
                }
                "rot_left" => self.params.rotate(false),
                "rot_right" => self.params.rotate(true),
                "snapshot" => self.add_snapshot(),
                _ => {}
            }
        }
        let (esc, enter, help) = ctx.input(|i| (i.key_pressed(egui::Key::Escape), i.key_pressed(egui::Key::Enter),
            i.events.iter().any(|e| matches!(e, egui::Event::Text(t) if t == "?"))));
        if help {
            self.keys_open = true;
        }
        // Esc steps back out of whatever is on: a picker, then a tool, then 1:1 zoom. Dialogs and the darkroom
        // views handle their own.
        let dialog = self.export_dialog.is_some() || self.keys_open || self.settings_open || self.paste_dlg.is_some() || self.rename_dlg.is_some();
        if esc && !dialog && self.darkroom == 0 {
            if self.picking_wb || self.picking_base || self.picking_greys {
                (self.picking_wb, self.picking_base, self.picking_greys) = (false, false, false);
            } else if self.tool != Tool::None {
                self.tool = Tool::None;
            } else if self.zoom.is_some() {
                self.zoom = None;
            }
        }
        // Enter finishes a crop.
        if enter && !dialog && self.tool == Tool::Crop {
            self.tool = Tool::None;
        }
        let (undo, redo, prev, next, copy, paste) = ctx.input(|i| {
            let cmd = i.modifiers.command;
            // The windowing layer turns Ctrl/Cmd+C and V into Copy and Paste events, not key presses (and sends
            // Paste only when the clipboard holds text), so both are looked for.
            let copy = i.events.iter().any(|e| matches!(e, egui::Event::Copy)) || (cmd && !i.modifiers.shift && i.key_pressed(egui::Key::C));
            let paste = i.events.iter().find_map(|e| match e { egui::Event::Paste(t) => Some(Some(t.clone())), _ => None })
                .or_else(|| (cmd && !i.modifiers.shift && i.key_pressed(egui::Key::V)).then_some(None));
            (cmd && !i.modifiers.shift && i.key_pressed(egui::Key::Z), cmd && i.modifiers.shift && i.key_pressed(egui::Key::Z),
             i.key_pressed(egui::Key::ArrowLeft) && cmd, i.key_pressed(egui::Key::ArrowRight) && cmd, copy, paste)
        });
        // Right after Pick the sharpest, in Cull, undo puts back all of its flags at once.
        if undo { if self.module == Module::Cull && self.cull.burst_undo.is_some() { self.undo_bursts() } else { self.undo(-1) } }
        if redo { self.undo(1); }
        if prev { if browsing { self.step_selection(-1) } else { self.step(ctx, -1) } }
        if next { if browsing { self.step_selection(1) } else { self.step(ctx, 1) } }
        if copy {
            // In Library and Cull, the selected photo's settings; elsewhere the open one's.
            let from = if browsing { self.lib_sel.as_ref().map(|f| if Some(f) == self.current.as_ref() { self.params.clone() } else { params_for(f) }) } else { Some(self.params.clone()) };
            if let Some(p) = from {
                // Also as text on the clipboard, so the next Ctrl/Cmd+V comes through as a paste (and settings can
                // go from one Ferrotype window to another).
                if let Ok(t) = serde_json::to_string(&p) {
                    ctx.copy_text(t);
                }
                self.copied = Some(p);
                self.status = "Settings copied".into();
            }
        }
        // Settings copied in another window arrive as text.
        if let Some(Some(t)) = &paste
            && let Ok(mut p) = serde_json::from_str::<Params>(t)
        {
            p.sanitize();
            self.copied = Some(p);
        }
        let paste_choose = ctx.input(|i| i.modifiers.command && i.modifiers.shift && i.key_pressed(egui::Key::V));
        if paste_choose && self.copied.is_some() {
            self.paste_dlg = Some(false);
        } else if paste.is_some() && self.copied.is_some() {
            self.paste_settings(browsing);
        }
    }

    /// Paste the copied settings (the chosen groups): onto the Library or Cull selection while browsing, or the
    /// open photo. (Browsing, it used to change the photo last open in Develop, out of sight.)
    fn paste_settings(&mut self, browsing: bool) {
        let Some(c) = self.copied.clone() else { return };
        let groups = self.paste_groups.clone();
        if browsing {
            let files = if self.lib_multi.is_empty() { self.lib_sel.iter().cloned().collect() } else { self.lib_multi.clone() };
            if !files.is_empty() {
                self.sync_files(files, move |p| p.with_parts_of(&c, &groups));
            }
        } else {
            self.params = self.params.with_parts_of(&c, &self.paste_groups);
        }
    }

    /// The pointer is over the photo in Develop or Negative, not over a side panel.
    fn pointer_over_canvas(&self, ctx: &egui::Context) -> bool {
        let r = ctx.content_rect();
        ctx.input(|i| i.pointer.hover_pos()).is_some_and(|p| p.x > r.left() + 260.0 && p.x < r.right() - RIGHT_W && p.y > r.top() + 50.0)
    }

    /// Move the Library / culling selection through the photos shown.
    fn step_selection(&mut self, d: isize) {
        let vis = self.lib_visible();
        if vis.is_empty() {
            return;
        }
        let cur = self.lib_sel.as_ref().and_then(|s| vis.iter().position(|f| f == s));
        if self.module == Module::Cull && self.cull.skip_soft
            && let Some(c) = cur
        {
            // The next frame that isn't known to be soft; stay put when there is none that way.
            let mut j = c as isize + d;
            while (0..vis.len() as isize).contains(&j) {
                let f = &vis[j as usize];
                if self.cull.sharp.get(f).is_none_or(|v| *v as f32 >= self.cull.soft_below()) {
                    self.lib_sel = Some(f.clone());
                    return;
                }
                j += d;
            }
            return;
        }
        let i = cur.map_or(0, |i| (i as isize + d).clamp(0, vis.len() as isize - 1) as usize);
        self.lib_sel = Some(vis[i].clone());
    }

    fn new_copy_of_current(&mut self) {
        let (f, p) = match self.module {
            Module::Library | Module::Cull => match &self.lib_sel { Some(f) => (f.clone(), params_for(f)), None => return },
            _ => match &self.current { Some(f) => (f.clone(), self.params.clone()), None => return },
        };
        if let Some(c) = self.virtual_copy(&f, &p) {
            self.status = format!("Made {}", c.file_name().unwrap_or_default().to_string_lossy());
            self.lib_sel = Some(c);
        }
    }

    fn add_snapshot(&mut self) {
        if self.current.is_none() {
            return;
        }
        let name = format!("Snapshot {}", self.params.snapshots.len() + 1);
        let params = Params { snapshots: vec![], ..self.params.clone() };
        self.params.snapshots.push(develop::Snapshot { name: name.clone(), params });
        self.status = format!("Saved {name}");
    }

    /// The shortcut editor: click a key, press the new one.
    /// (Re)load the printer profile for soft proofing from the settings, and save them.
    fn load_printer(&mut self) {
        self.printer = None;
        if !self.colour.printer.is_empty() {
            match crate::colour::load_proof(&self.colour.printer, self.colour.perceptual, self.colour.paper) {
                Ok(p) => self.printer = Some(Arc::new(p)),
                Err(e) => self.status = format!("Printer profile: {e}"),
            }
        }
        let _ = self.colour.save();
        self.rendered = None;
    }

    /// Apply the screen colour setting to every picture shown from now on, and save it.
    fn apply_screen(&mut self) {
        let name = crate::colour::set_screen(&self.colour.screen);
        // The Before pictures of photos kept decoded were made for the screen as it was.
        if let Ok(mut k) = self.kept.lock() {
            *k = Kept::default();
        }
        if self.colour.screen.profile.trim().is_empty() || self.colour.screen.profile == "srgb" {
            self.status = "Screen colour: sRGB".into();
        } else {
            self.status = match name { Some(n) => format!("Screen colour: {n}"), None => "That screen profile can't be used, so colours are shown as sRGB".into() };
        }
        if let Err(e) = self.colour.save() {
            self.status = format!("Could not save the colour settings: {e}");
        }
        // Everything on screen was made for the old screen setting.
        self.rendered = None;
        self.thumbs.clear();
        self.thumb_ready.clear();
        self.drop_looks();
    }

    /// Settings that belong to this computer rather than a photo. Screen colour is the only one so far.
    fn settings_window(&mut self, ctx: &egui::Context) {
        if !self.settings_open {
            return;
        }
        let (mut screen_changed, mut rights_changed) = (false, false);
        let open = dialog(ctx, "settings", "Settings", 380.0, |ui| {
            ui.label(caps("Screen colour"));
            let cur = self.colour.screen.profile.clone();
            let shown = match cur.as_str() {
                "" | "srgb" => "sRGB (as is)".to_string(),
                "p3" => "Display P3".into(),
                "adobe" => "Adobe RGB".into(),
                "auto" => "System profile".into(),
                p => Path::new(p).file_name().map_or(p.to_string(), |n| n.to_string_lossy().to_string()),
            };
            egui::ComboBox::from_id_salt("screen").width(ui.available_width()).selected_text(shown).show_ui(ui, |ui| {
                for (v, n) in [("", "sRGB (as is)"), ("p3", "Display P3"), ("adobe", "Adobe RGB"), ("auto", "System profile")] {
                    if picked(ui, cur == v, n).clicked() {
                        self.colour.screen.profile = v.into();
                        screen_changed = true;
                    }
                }
                if ui.button("Profile file…").clicked()
                    && let Some(f) = rfd::FileDialog::new().add_filter("ICC profile", &["icc", "icm"]).pick_file()
                {
                    self.colour.screen.profile = f.to_string_lossy().to_string();
                    screen_changed = true;
                }
            });
            ui.label(RichText::new("If colours look too strong on a wide-gamut monitor, choose its profile here. macOS usually manages colour itself, so keep sRGB there unless photos look oversaturated.").size(11.5).color(TEXT2));
            ui.add_space(10.0);
            ui.label(caps("Your details"));
            let r = &mut self.rights;
            let before = r.clone();
            egui::Grid::new("rights").num_columns(2).spacing(vec2(10.0, 6.0)).show(ui, |ui| {
                for (label, v, hint) in [("Name", &mut r.creator, "Your name"), ("Copyright", &mut r.copyright, "© {year} Your name"), ("Email", &mut r.email, "you@example.com"), ("Website", &mut r.url, "https://…"), ("Usage terms", &mut r.usage, "All rights reserved")] {
                    ui.label(RichText::new(label).size(12.0).color(LABEL));
                    ui.add(egui::TextEdit::singleline(v).hint_text(hint).desired_width(f32::INFINITY));
                    ui.end_row();
                }
            });
            ui.label(RichText::new("Written into every export as the creator, copyright and contact, the way Lightroom and Bridge read them. {year} becomes the current year. Switch it off for one export under File names & details.").size(11.5).color(TEXT2));
            if *r != before {
                rights_changed = true;
            }
            ui.add_space(4.0);
        });
        if rights_changed && let Err(e) = self.rights.save() {
            self.status = format!("Could not save your details: {e}");
        }
        if screen_changed {
            self.apply_screen();
        }
        if !open {
            self.settings_open = false;
        }
    }

    fn keys_window(&mut self, ctx: &egui::Context) {
        if !self.keys_open {
            return;
        }
        // Esc while waiting for a key cancels the binding, not the dialog.
        let binding = self.binding.is_some();
        let open = dialog(ctx, "keys", "Keyboard shortcuts", 380.0, |ui| {
            ui.label(RichText::new("Click a shortcut, then press the new key (Esc cancels). The ones under Fixed, at the end, stay as they are.").size(11.5).color(TEXT2));
            ui.add_space(4.0);
            ui.add(egui::TextEdit::singleline(&mut self.keys_query).hint_text("Find a shortcut").desired_width(f32::INFINITY));
            ui.add_space(4.0);
            let q = self.keys_query.trim().to_lowercase();
            egui::ScrollArea::vertical().max_height(460.0).show(ui, |ui| {
                egui::Grid::new("keys").num_columns(2).spacing(vec2(16.0, 4.0)).show(ui, |ui| {
                    for (id, name, _) in keys::ACTIONS {
                        if !q.is_empty() && !name.to_lowercase().contains(&q) {
                            continue;
                        }
                        if q.is_empty()
                            && let Some((_, g)) = keys::GROUPS.iter().find(|(first, _)| first == id)
                        {
                            ui.label(caps(g));
                            ui.end_row();
                        }
                        ui.label(RichText::new(*name).size(12.5));
                        let waiting = self.binding == Some(*id);
                        let text = if waiting { "Press a key…".to_string() } else { keys::display(self.keymap.key(id)) };
                        if ui.add(egui::Button::new(RichText::new(text).monospace().size(12.0)).min_size(vec2(120.0, 24.0)).selected(waiting)).clicked() {
                            self.binding = Some(id);
                        }
                        ui.end_row();
                    }
                    let fixed: Vec<_> = keys::FIXED.iter().filter(|(k, n)| q.is_empty() || n.to_lowercase().contains(&q) || k.to_lowercase().contains(&q)).collect();
                    if !fixed.is_empty() {
                        ui.label(caps("Fixed"));
                        ui.end_row();
                    }
                    for (k, n) in fixed {
                        ui.label(RichText::new(*n).size(12.5));
                        ui.label(RichText::new(*k).monospace().size(12.0).color(TEXT2));
                        ui.end_row();
                    }
                });
            });
            ui.add_space(6.0);
            if ui.button("Reset to defaults").clicked() {
                self.keymap.reset();
                let _ = self.keymap.save();
            }
            ui.add_space(4.0);
        });
        if !open && !(binding && ctx.input(|i| i.key_pressed(egui::Key::Escape))) {
            self.keys_open = false;
            self.binding = None;
        }
    }

}

const ASPECTS: [(&str, Option<f32>); 7] = [("Free", None), ("1:1", Some(1.0)), ("4:5", Some(0.8)), ("2:3", Some(2.0 / 3.0)), ("3:2", Some(1.5)), ("16:9", Some(16.0 / 9.0)), ("Custom", None)];
struct ImportDlg {
    src: String,
    opts: crate::import::ImportOpts,
    /// The plan, and the source and settings it was made for.
    plan: Option<((String, crate::import::ImportOpts), Vec<crate::import::Job>)>,
    /// Camera details of the photos on the card, read once (shared with the planning thread).
    shots: std::sync::Arc<std::sync::Mutex<std::collections::HashMap<PathBuf, crate::lens::Shot>>>,
    /// A plan being made on a thread, and what it is for.
    planning: Option<((String, crate::import::ImportOpts), std::sync::mpsc::Receiver<Vec<crate::import::Job>>)>,
    /// The source and settings last seen, and when they changed, so planning waits for typing to pause.
    seen: (String, crate::import::ImportOpts),
    changed: f64,
    /// Cards plugged in, and when that was last looked at.
    cards: (f64, Vec<PathBuf>),
}

/// How far to turn the photo (degrees, positive = clockwise on screen) so the line a→b becomes level, or upright
/// when it is steeper than 45°. None for a line too short to mean anything.
fn straighten_angle(a: Pos2, b: Pos2) -> Option<f32> {
    let d = b - a;
    if d.length() < 12.0 {
        return None;
    }
    let mut deg = d.y.atan2(d.x).to_degrees(); // screen y points down, so positive = sloping down to the right
    // Fold into -90..90 (direction doesn't matter), then measure against the nearest of level and upright.
    if deg > 90.0 { deg -= 180.0 } else if deg < -90.0 { deg += 180.0 }
    Some(if deg > 45.0 { deg - 90.0 } else if deg < -45.0 { deg + 90.0 } else { deg })
}

/// Draw crop guide `kind` (an index into CROP_GUIDES) inside `sel`.
fn draw_guide(pt: &egui::Painter, sel: Rect, kind: usize, col: Color32) {
    let st = Stroke::new(1.0, col);
    let at = |fx: f32, fy: f32| pos2(sel.left() + sel.width() * fx, sel.top() + sel.height() * fy);
    let (v, h) = (|pt: &egui::Painter, f: f32| pt.vline(sel.left() + sel.width() * f, sel.y_range(), st), |pt: &egui::Painter, f: f32| pt.hline(sel.x_range(), sel.top() + sel.height() * f, st));
    const PHI: f32 = 0.618_034;
    match kind {
        0 => [1.0 / 3.0, 2.0 / 3.0].into_iter().for_each(|f| { v(pt, f); h(pt, f); }),
        1 => (1..8).map(|i| i as f32 / 8.0).for_each(|f| { v(pt, f); h(pt, f); }),
        2 => [1.0 - PHI, PHI].into_iter().for_each(|f| { v(pt, f); h(pt, f); }),
        3 => {
            // Corner diagonals at 45°, from each corner, as far as the frame allows.
            let s = sel.width().min(sel.height());
            for (c, dx, dy) in [(sel.left_top(), 1.0, 1.0), (sel.right_top(), -1.0, 1.0), (sel.left_bottom(), 1.0, -1.0), (sel.right_bottom(), -1.0, -1.0)] {
                pt.line_segment([c, c + vec2(dx * s, dy * s)], st);
            }
        }
        4 => {
            // Golden spiral: quarter arcs in ever smaller golden rectangles, starting from the left.
            let (mut x0, mut y0, mut x1, mut y1) = (0.0f32, 0.0f32, 1.0f32, 1.0f32);
            for i in 0..8 {
                let (w, hh) = (x1 - x0, y1 - y0);
                // Square cut off one side in turn (left, top, right, bottom); the arc runs across that square.
                let (sq, centre, start) = match i % 4 {
                    0 => { let sx = x0 + w * PHI; let r = (x0, y0, sx, y1); x0 = sx; (r, (sx, y1), 180.0f32) }
                    1 => { let sy = y0 + hh * PHI; let r = (x0, y0, x1, sy); y0 = sy; (r, (x0, sy), 270.0) }
                    2 => { let sx = x1 - w * PHI; let r = (sx, y0, x1, y1); x1 = sx; (r, (sx, y0), 0.0) }
                    _ => { let sy = y1 - hh * PHI; let r = (x0, sy, x1, y1); y1 = sy; (r, (x1, sy), 90.0) }
                };
                let (rx, ry) = (sq.2 - sq.0, sq.3 - sq.1);
                let pts: Vec<Pos2> = (0..=16).map(|k| {
                    let a = (start + k as f32 / 16.0 * 90.0).to_radians();
                    at(centre.0 + rx * a.cos(), centre.1 + ry * a.sin())
                }).collect();
                pt.add(egui::Shape::line(pts, st));
                pt.rect_stroke(Rect::from_min_max(at(sq.0, sq.1), at(sq.2, sq.3)), 0.0, Stroke::new(1.0, col.gamma_multiply(0.5)), egui::StrokeKind::Inside);
            }
        }
        _ => {}
    }
}

/// Guides over the crop frame, as in Lightroom's crop overlays.
const CROP_GUIDES: [&str; 6] = ["Thirds", "Grid", "Golden ratio", "Diagonals", "Golden spiral", "None"];

/// `n` five-point stars in a row starting at `c` (centre of the first), each `r` in radius.
fn paint_stars(p: &egui::Painter, c: egui::Pos2, n: u8, r: f32, col: Color32) {
    for i in 0..n {
        let c = c + vec2(i as f32 * r * 2.4, 0.0);
        let pt = |k: usize, rad: f32| {
            let a = -std::f32::consts::FRAC_PI_2 + k as f32 * std::f32::consts::PI / 5.0;
            c + vec2(a.cos(), a.sin()) * rad
        };
        // Inner pentagon plus five tips: all convex pieces, which egui fills cleanly.
        p.add(egui::Shape::convex_polygon((0..5).map(|k| pt(2 * k + 1, r * 0.42)).collect(), col, Stroke::NONE));
        for k in 0..5 {
            p.add(egui::Shape::convex_polygon(vec![pt((2 * k + 9) % 10, r * 0.42), pt(2 * k, r), pt(2 * k + 1, r * 0.42)], col, Stroke::NONE));
        }
    }
}

fn paint_flag(p: &egui::Painter, c: egui::Pos2, col: Color32) {
    p.line_segment([c + vec2(-3.0, -5.0), c + vec2(-3.0, 6.0)], Stroke::new(1.5, col));
    p.add(egui::Shape::convex_polygon(vec![c + vec2(-3.0, -5.0), c + vec2(4.0, -2.5), c + vec2(-3.0, 0.5)], col, Stroke::NONE));
}

/// Plain list row with a right-aligned count, like the mockup's folder list.
fn list_row(ui: &mut Ui, text: &str, count: &str, on: bool) -> egui::Response {
    let (r, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 28.0), Sense::click());
    if on || resp.hovered() {
        ui.painter().rect_filled(r, 3.0, if on { BONE } else { CARD });
    }
    ui.painter().text(pos2(r.left() + 8.0, r.center().y), Align2::LEFT_CENTER, text, FontId::proportional(13.0), if on { INK } else { TEXT });
    ui.painter().text(pos2(r.right() - 8.0, r.center().y), Align2::RIGHT_CENTER, count, FontId::monospace(11.5), if on { ON_BONE } else { TEXT3 });
    resp
}

/// Point curve editor for one channel (0 = RGB, 1–3 = R, G, B). The parametric curve shows faintly under RGB.
/// Point-curve editor over the photo's histogram; `size` overrides the default (panel width, 4:5).
fn curve_editor(ui: &mut Ui, p: &mut Params, chan: usize, grab: &mut Option<usize>, size: Option<egui::Vec2>, bins: &[[f32; 128]; 3]) {
    let w = ui.available_width();
    let (r, resp) = ui.allocate_exact_size(size.unwrap_or(vec2(w, w * 0.8)), Sense::click_and_drag());
    let pt = ui.painter_at(r.expand(4.0));
    pt.rect_filled(r, 4.0, BG);
    // Histogram of the channel being edited (all three for RGB), faint, behind the grid.
    let hist: Vec<f32> = (0..128).map(|i| if chan == 0 { (bins[0][i] + bins[1][i] + bins[2][i]) / 3.0 } else { bins[chan - 1][i] }).collect();
    let top = hist.iter().cloned().fold(1e-6, f32::max);
    for (i, v) in hist.iter().enumerate() {
        let x = r.left() + r.width() * i as f32 / 127.0;
        pt.vline(x, (r.bottom() - r.height() * 0.9 * (v / top).sqrt())..=r.bottom(), Stroke::new(r.width() / 127.0 + 0.5, Color32::from_white_alpha(14)));
    }
    for i in 1..4 {
        let f = i as f32 / 4.0;
        pt.vline(r.left() + r.width() * f, r.y_range(), Stroke::new(1.0, DIVIDER));
        pt.hline(r.x_range(), r.top() + r.height() * f, Stroke::new(1.0, DIVIDER));
    }
    pt.line_segment([r.left_bottom(), r.right_top()], Stroke::new(1.0, hex(0x3A3A40)));
    let to_s = |q: [f32; 2]| pos2(r.left() + r.width() * q[0], r.bottom() - r.height() * q[1]);
    let to_q = |s: egui::Pos2| [((s.x - r.left()) / r.width()).clamp(0.0, 1.0), ((r.bottom() - s.y) / r.height()).clamp(0.0, 1.0)];
    let col = [TEXT, hex(0xE0605A), hex(0x5DBB6E), hex(0x5C8DE0)][chan];
    if chan == 0 {
        let q = Params { c_hi: p.c_hi, c_li: p.c_li, c_da: p.c_da, c_sh: p.c_sh, ..Default::default() };
        let pts: Vec<_> = (0..=64).map(|i| { let x = i as f32 / 64.0; to_s([x, develop::tone_curve(x, &q).clamp(0.0, 1.0)]) }).collect();
        pt.add(egui::Shape::line(pts, Stroke::new(1.0, hex(0x55555C))));
    }
    // Interaction.
    let pts = &mut p.curves[chan];
    let near = |pts: &Vec<[f32; 2]>, s: egui::Pos2| pts.iter().position(|q| to_s(*q).distance(s) < 10.0);
    if resp.double_clicked()
        && let Some(s) = resp.interact_pointer_pos()
        && let Some(i) = near(pts, s)
        && pts.len() > 2
    {
        pts.remove(i);
    } else if resp.drag_started() || resp.clicked() {
        if let Some(s) = ui.input(|i| i.pointer.press_origin()).or(resp.interact_pointer_pos()) {
            if pts.len() < 2 {
                *pts = vec![[0.0, 0.0], [1.0, 1.0]];
            }
            *grab = near(pts, s).or_else(|| {
                pts.push(to_q(s));
                pts.sort_by(|a, b| a[0].total_cmp(&b[0]));
                pts.iter().position(|q| *q == to_q(s))
            });
        }
    }
    if resp.dragged()
        && let (Some(i), Some(s)) = (*grab, resp.interact_pointer_pos())
        && i < pts.len()
    {
        let mut q = to_q(s);
        // Points keep their order; end points stay at the edges.
        let lo = if i == 0 { 0.0 } else { pts[i - 1][0] + 0.01 };
        let hi = if i + 1 == pts.len() { 1.0 } else { pts[i + 1][0] - 0.01 };
        q[0] = if i == 0 { 0.0 } else if i + 1 == pts.len() { 1.0 } else { q[0].clamp(lo, hi) };
        pts[i] = q;
    }
    if resp.drag_stopped() {
        *grab = None;
    }
    let t = develop::curve_table(pts);
    let line: Vec<_> = (0..=128).map(|i| { let x = i as f32 / 128.0; to_s([x, develop::table(&t, x)]) }).collect();
    pt.add(egui::Shape::line(line, Stroke::new(2.0, col)));
    for q in pts.iter() {
        pt.circle(to_s(*q), 4.5, BG, Stroke::new(1.5, col));
    }
}

/// Three colour-grading wheels showing hue and saturation of shadows, midtones and highlights. Drag a wheel to set both.
fn grading_wheels(ui: &mut Ui, p: &mut Params) {
    let w = ui.available_width();
    let size = ((w - 16.0) / 3.0).min(84.0);
    let (area, _) = ui.allocate_exact_size(vec2(w, size + 20.0), Sense::hover());
    let gap = (w - size * 3.0) / 2.0;
    for (z, name) in ["Shadows", "Midtones", "Highlights"].into_iter().enumerate() {
        let r = Rect::from_min_size(pos2(area.left() + z as f32 * (size + gap), area.top()), vec2(size, size));
        let resp = ui.interact(r, ui.scope_id().with(("wheel", z)), Sense::click_and_drag());
        let c = r.center();
        let rad = size / 2.0;
        paint_color_wheel(ui, r);
        if resp.double_clicked() {
            p.grade[z][0] = 0.0;
            p.grade[z][1] = 0.0;
        } else if let Some(pos) = resp.interact_pointer_pos().filter(|_| resp.dragged() || resp.clicked()) {
            let v = pos - c;
            p.grade[z][0] = (-v.y).atan2(v.x).to_degrees().rem_euclid(360.0);
            p.grade[z][1] = (v.length() / rad * 100.0).clamp(0.0, 100.0).round();
        }
        let (sin, cos) = p.grade[z][0].to_radians().sin_cos();
        let k = p.grade[z][1] / 100.0 * rad;
        ui.painter().circle_stroke(pos2(c.x + cos * k, c.y - sin * k), 4.0, Stroke::new(2.0, Color32::WHITE));
        ui.painter().text(pos2(c.x, r.bottom() + 11.0), Align2::CENTER_CENTER, name, FontId::proportional(11.0), TEXT2);
    }
}

impl eframe::App for App {
    /// A caption still being typed is not saved until its field loses focus: save it when the window closes.
    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.commit();
        crate::saver::at_exit();
    }

    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.poll(&ctx);
        self.scan_poll(&ctx);
        self.watch_folder(&ctx);
        self.watch_edits(&ctx);
        self.disk_poll(&ctx);
        self.shortcuts(&ctx);
        if self.module != self.shown_module {
            // Work still running ("Printing…") keeps its line; finished messages belong to the tab they came from.
            if !self.status.ends_with('…') {
                self.status.clear();
            }
            self.shown_module = self.module;
        }
        // Only Develop, Negative and Capture render the photo in full, which is where a thumbnail is normally
        // refreshed. An edit made elsewhere (Scan's light table converting a negative) rebuilds it from the
        // edits file instead, so every filmstrip shows the same frame.
        let renders = matches!(self.module, Module::Develop | Module::Negative) || (self.module == Module::Scan && self.scan.page == 1);
        if self.thumb_due && !renders
            && let Some(cur) = self.current.clone()
        {
            self.thumbs.remove(&cur);
            self.thumb_pending.remove(&cur);
            self.thumb_due = false;
        }
        if let Some(f) = ctx.input(|i| i.raw.dropped_files.first().map(|f| f.path().to_path_buf())) {
            self.open_path(&ctx, &f);
        }
        let side = |fill| egui::Frame::new().fill(fill).stroke(Stroke::new(1.0, BORDER));
        let pad = |fill, x: i8, y: i8| egui::Frame::new().fill(fill).inner_margin(egui::Margin::symmetric(x, y));

        egui::Panel::top("top").exact_size(48.0).frame(pad(PANEL, 16, 0)).show(ui, |ui| self.top_bar(ui));
        match self.module {
            Module::Cull => {
                egui::Panel::right("cull_right").exact_size(280.0).resizable(false).frame(pad(PANEL, 16, 16)).show(ui, |ui| self.cull_panel(ui));
                egui::CentralPanel::default().frame(egui::Frame::new().fill(CANVAS)).show(ui, |ui| {
                    egui::Panel::bottom("cull_strip").exact_size(84.0).frame(pad(BAR, 12, 10)).show(ui, |ui| self.filmstrip(ui));
                    egui::CentralPanel::default().frame(egui::Frame::new().fill(CANVAS)).show(ui, |ui| self.cull_view(ui));
                });
            }
            Module::Scan => self.scan_module(ui),
            Module::Library => {
                egui::Panel::left("lib_left").exact_size(260.0).resizable(false).frame(pad(PANEL, 12, 16)).show(ui, |ui| self.library_left(ui));
                egui::Panel::right("lib_right").exact_size(320.0).resizable(false).frame(pad(PANEL, 16, 16)).show(ui, |ui| {
                    egui::ScrollArea::vertical().id_salt("lib_info").auto_shrink([false, false]).show(ui, |ui| {
                        self.library_info(ui);
                        self.roll_panel(ui);
                    });
                });
                egui::CentralPanel::default().frame(egui::Frame::new().fill(BG)).show(ui, |ui| {
                    if !self.files.is_empty() { egui::Panel::top("lib_tools").exact_size(48.0).frame(pad(BG, 16, 0)).show(ui, |ui| self.library_toolbar(ui)); }
                    egui::CentralPanel::default().frame(pad(BG, 16, 16)).show(ui, |ui| self.library_grid(ui));
                });
            }
            m => {
                let neg = m == Module::Negative;
                egui::Panel::left("left").exact_size(260.0).resizable(false)
                    .frame(if neg { side(PANEL) } else { pad(PANEL, 12, 16) })
                    .show(ui, |ui| if neg { self.negative_left(ui) } else { self.develop_left(ui) });
                // With no frame open the controls would edit nothing, so they are shown dimmed.
                let open = self.current.is_some();
                egui::Panel::right("right").exact_size(RIGHT_W).resizable(false).frame(side(PANEL)).show(ui, |ui| {
                    egui::Panel::bottom("right_footer").frame(pad(PANEL, 16, 10)).show(ui, |ui| ui.add_enabled_ui(open, |ui| if neg { self.negative_footer(ui) } else { self.develop_footer(ui) }));
                    egui::Panel::top("hist").frame(pad(PANEL, 16, 12)).show(ui, |ui| self.histogram_block(ui));
                    egui::CentralPanel::default().frame(egui::Frame::new()).show(ui, |ui| ui.add_enabled_ui(open, |ui| if neg { self.negative_right(ui) } else { self.develop_right(ui) }));
                });
                if !neg && self.curve_big {
                    self.curve_window(&ctx);
                }
                self.refresh_render(&ctx);
                egui::CentralPanel::default().frame(egui::Frame::new().fill(CANVAS)).show(ui, |ui| {
                    egui::Panel::top("tools").exact_size(44.0).frame(pad(BAR, 12, 0)).show(ui, |ui| self.canvas_toolbar(ui));
                    egui::Panel::bottom("strip").exact_size(84.0).frame(pad(BAR, 12, 10)).show(ui, |ui| self.filmstrip(ui));
                    egui::CentralPanel::default().frame(egui::Frame::new().fill(CANVAS)).show(ui, |ui| self.image_view(ui));
                });
            }
        }
        self.export_window(&ctx);
        self.rename_window(&ctx);
        self.paste_window(&ctx);
        self.import_window(&ctx);
        self.geotag_window(&ctx);
        self.keys_window(&ctx);
        self.settings_window(&ctx);
        // One history step (and one sidecar write) per caption, not per keystroke.
        if !ctx.input(|i| i.pointer.any_down()) && !ctx.memory(|m| m.has_focus(egui::Id::NULL.with("caption"))) {
            self.commit();
        }
        self.closing_window(&ctx);
    }
}

#[cfg(test)]
mod lr_gap_tests {
    use super::*;

    #[test]
    fn straighten_line_finds_the_turn() {
        // A horizon sloping down to the right by 5° needs turning back 5°.
        let (a, b) = (pos2(0.0, 0.0), pos2(100.0, 100.0 * 5f32.to_radians().tan()));
        assert!((straighten_angle(a, b).unwrap() - 5.0).abs() < 0.01);
        // Drawn right to left, the same.
        assert!((straighten_angle(b, a).unwrap() - 5.0).abs() < 0.01);
        // A wall leaning 3° is made upright.
        let w = straighten_angle(pos2(0.0, 0.0), pos2(100.0 * 3f32.to_radians().tan(), 100.0)).unwrap();
        assert!((w + 3.0).abs() < 0.01, "{w}");
        assert!(straighten_angle(pos2(0.0, 0.0), pos2(3.0, 2.0)).is_none());
    }
}

#[cfg(test)]
mod kept_tests {
    use super::*;

    fn photo(px: u32) -> Opened {
        let img = |n: u32| Arc::new(Rgb32FImage::new(n, 1));
        Opened { full: img(px), delta: Some(Arc::new(vec![0.0; 4])), preview: img(1), draft: img(1), before: Arc::new(ColorImage::filled([1, 1], Color32::BLACK)), auto_base: [1.0; 3], cam: vec![], warm: None, short: false }
    }

    fn names(k: &Kept) -> Vec<&str> {
        k.items.iter().map(|(p, ..)| p.to_str().unwrap()).collect()
    }

    #[test]
    fn a_kept_photo_comes_back_until_its_file_changes() {
        let (then, now) = ((None, 10), (None, 11));
        let mut k = Kept::default();
        let o = photo(100);
        k.put("a".into(), then, o.clone(), None);
        let back = k.get(Path::new("a"), then).expect("kept");
        assert!(Arc::ptr_eq(&back.full, &o.full), "the same picture, not a copy");
        assert!(back.delta.is_none(), "a denoise result belongs to the photo's settings, not to the file");
        assert!(k.has(Path::new("a"), then) && !k.has(Path::new("a"), now) && !k.has(Path::new("b"), then));
        // The file was written again: the old picture is not it, and is forgotten.
        assert!(k.get(Path::new("a"), now).is_none());
        assert!(k.get(Path::new("a"), then).is_none());
        assert!(k.get(Path::new("b"), then).is_none());
    }

    #[test]
    fn the_longest_unused_photos_go_first_and_the_one_on_screen_stays() {
        let at = (None, 0);
        let one = photo(100).bytes();
        let mut k = Kept::default();
        for name in ["a", "b", "c"] {
            k.put_within(name.into(), at, photo(100), None, one * 3);
        }
        assert_eq!(names(&k), ["c", "b", "a"]);
        // Opening one makes it the newest.
        k.get(Path::new("a"), at).unwrap();
        assert_eq!(names(&k), ["a", "c", "b"]);
        // One more than fits: the longest unused goes.
        k.put_within("d".into(), at, photo(100), None, one * 3);
        assert_eq!(names(&k), ["d", "a", "c"]);
        // The photo on screen costs nothing here (the app holds it anyway) and stays whatever its age.
        k.put_within("e".into(), at, photo(100), Some(Path::new("c")), one * 2);
        assert_eq!(names(&k), ["e", "d", "c"]);
        // A photo too big to keep is not kept, and pushes nothing out that fits.
        k.put_within("big".into(), at, photo(1000), Some(Path::new("c")), one * 2);
        assert_eq!(names(&k), ["e", "d", "c"]);
        // Putting a photo again replaces it.
        k.put_within("d".into(), (None, 5), photo(100), Some(Path::new("c")), one * 2);
        assert_eq!(names(&k), ["d", "e", "c"]);
        assert!(k.has(Path::new("d"), (None, 5)));
    }
}
