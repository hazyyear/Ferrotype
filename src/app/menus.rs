//! Every command in the app, once: the menu bar, the right-click menus and the keyboard shortcuts all go through
//! `Cmd`, so a thing is called the same, works the same and is greyed out for the same reason wherever you reach it.
//!
//! To add a command: a `Cmd`, its line in `name` (and `label` if it carries a count), when it can't run in `why`,
//! what it does in `run`, and its place in `bar`. A key goes in `KEYED` (one that can be changed) or `CHORDS`.
use super::*;
use crate::library::Sort;
use egui::{Key, Popup, PopupCloseBehavior};
use egui::containers::menu::{MenuBar, MenuButton, MenuConfig, SubMenu};

/// Height of the top bar: the menus and the status on one line, the tabs and the everyday buttons on the next.
pub(super) const TOP_H: f32 = 62.0;
/// Photos the Library's undo steps may hold in all (their settings before and after), so memory stays small.
const UNDO_PHOTOS: usize = 5000;
/// The undo step of Pick the sharpest of each burst.
pub(super) const BURST_PICKS: &str = "burst picks";
/// What Undo calls settings copied to several photos.
pub(super) const SYNC: &str = "sync";
const PASTE: &str = "paste";
const SOURCE: &str = "https://github.com/hazyyear/ferrotype";

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Cmd {
    // File
    OpenRoll,
    Recent(usize),
    ForgetRecent,
    Import,
    /// What the Print button prints: the open frame, or in Library and Cull the selection or all that's shown.
    Print,
    /// Again with the last print's settings and folder, without the dialog.
    PrintAgain,
    /// Exactly the frames a right-click menu is for.
    PrintThese,
    EditIn(usize),
    EditOther,
    ContactSheet,
    Gallery,
    Rename,
    UndoRename,
    Folder,
    Quit,
    // Edit
    Undo,
    Redo,
    Copy,
    Paste,
    PasteSome,
    PastePrevious,
    Sync,
    Reset,
    All,
    Nothing,
    Find,
    Settings,
    // Photo
    OpenDevelop,
    OpenNegative,
    Rate(u8),
    Flag(i8),
    Label(u8),
    Rotate(bool),
    /// Top to bottom, or left to right.
    Flip(bool),
    SavePreset,
    Snapshot,
    VirtualCopy,
    RemoveCopy,
    AddTo(usize),
    NewCollection,
    TakeOut,
    Geotag,
    // View
    Go(Module),
    Show(View),
    /// 100%, or back to the whole photo.
    Zoom,
    ZoomIn,
    ZoomOut,
    ZoomFit,
    ZoomFill,
    Clipping,
    Scope(usize),
    Compare,
    FocusCheck,
    StackBursts,
    OpenStack,
    Sort(Sort),
    /// The other way round.
    SortTurn,
    ClearFilters,
    /// The photos in the folder's folders too.
    Tree,
    Next,
    Prev,
    Panels,
    FullScreen,
    // Tools
    Crop,
    CropGuide,
    CropTurn,
    CropPicture,
    Heal,
    Mask(Draw),
    ShowMask,
    Target,
    Sample,
    PickWb,
    FindDust,
    Hdr,
    HdrFind,
    Pano(crate::pano::Projection),
    PanoWarp,
    FocusStack,
    PickSharpest,
    MoveRejects,
    // Collections
    OpenCollection(usize),
    AddSelected(usize),
    RenameCollection(usize),
    DeleteCollection(usize),
    // Help
    Keys,
    Source,
    About,
}

/// Commands on a key of their own that can be changed, by the id it is saved under (`keys::ACTIONS`).
const KEYED: &[(&str, Cmd)] = &[
    ("rate0", Cmd::Rate(0)),
    ("rate1", Cmd::Rate(1)),
    ("rate2", Cmd::Rate(2)),
    ("rate3", Cmd::Rate(3)),
    ("rate4", Cmd::Rate(4)),
    ("rate5", Cmd::Rate(5)),
    ("pick", Cmd::Flag(1)),
    ("reject", Cmd::Flag(-1)),
    ("unflag", Cmd::Flag(0)),
    ("red", Cmd::Label(1)),
    ("yellow", Cmd::Label(2)),
    ("green", Cmd::Label(3)),
    ("blue", Cmd::Label(4)),
    ("purple", Cmd::Label(5)),
    ("next", Cmd::Next),
    ("prev", Cmd::Prev),
    ("library", Cmd::Go(Module::Library)),
    ("cull", Cmd::Go(Module::Cull)),
    ("develop", Cmd::Go(Module::Develop)),
    ("negative", Cmd::Go(Module::Negative)),
    ("compare", Cmd::Compare),
    ("focus", Cmd::FocusCheck),
    ("panels", Cmd::Panels),
    ("zoom", Cmd::Zoom),
    ("before", Cmd::Show(View::Before)),
    ("side", Cmd::Show(View::Split)),
    ("clipping", Cmd::Clipping),
    ("crop", Cmd::Crop),
    ("crop_guide", Cmd::CropGuide),
    ("crop_turn", Cmd::CropTurn),
    ("heal", Cmd::Heal),
    ("gradient", Cmd::Mask(Draw::Linear)),
    ("radial", Cmd::Mask(Draw::Radial)),
    ("brush", Cmd::Mask(Draw::Brush)),
    ("target", Cmd::Target),
    ("wb", Cmd::PickWb),
    ("rot_left", Cmd::Rotate(false)),
    ("rot_right", Cmd::Rotate(true)),
    ("vcopy", Cmd::VirtualCopy),
    ("edit_in", Cmd::EditIn(0)),
    ("snapshot", Cmd::Snapshot),
];

/// The keys held down with a fixed shortcut. `Cmd` is Ctrl on Windows and Linux.
#[derive(Clone, Copy, PartialEq)]
enum Held {
    None,
    Cmd,
    CmdShift,
    CmdAlt,
    CmdAltShift,
    /// Ctrl and Cmd together: only a Mac has both.
    CtrlCmd,
}

/// The fixed shortcuts, Lightroom's where it has one. The first line for a command is the one menus show.
/// Copy and Paste are here for the menus; `shortcuts` finds them by the clipboard events they arrive as.
const CHORDS: &[(Cmd, Held, Key)] = &[
    (Cmd::OpenRoll, Held::Cmd, Key::O),
    (Cmd::Import, Held::CmdShift, Key::I),
    (Cmd::Print, Held::CmdShift, Key::E),
    (Cmd::Print, Held::Cmd, Key::P),
    (Cmd::PrintAgain, Held::CmdAltShift, Key::E),
    (Cmd::Rename, Held::None, Key::F2),
    (Cmd::Folder, Held::Cmd, Key::R),
    (Cmd::Quit, Held::Cmd, Key::Q),
    (Cmd::Undo, Held::Cmd, Key::Z),
    (Cmd::Redo, Held::CmdShift, Key::Z),
    (Cmd::Redo, Held::Cmd, Key::Y),
    (Cmd::Copy, Held::Cmd, Key::C),
    (Cmd::Paste, Held::Cmd, Key::V),
    (Cmd::PasteSome, Held::CmdShift, Key::V),
    (Cmd::PastePrevious, Held::CmdAlt, Key::V),
    (Cmd::Sync, Held::CmdShift, Key::S),
    (Cmd::Reset, Held::CmdShift, Key::R),
    (Cmd::All, Held::Cmd, Key::A),
    (Cmd::Nothing, Held::Cmd, Key::D),
    (Cmd::Find, Held::Cmd, Key::F),
    (Cmd::Settings, Held::Cmd, Key::Comma),
    // Over the photo `zoom_keys` takes these first.
    (Cmd::ZoomIn, Held::Cmd, Key::Plus),
    (Cmd::ZoomIn, Held::Cmd, Key::Equals),
    (Cmd::ZoomOut, Held::Cmd, Key::Minus),
    (Cmd::ZoomFit, Held::Cmd, Key::Num0),
    (Cmd::Next, Held::Cmd, Key::ArrowRight),
    (Cmd::Prev, Held::Cmd, Key::ArrowLeft),
    (Cmd::FullScreen, if cfg!(target_os = "macos") { Held::CtrlCmd } else { Held::None }, if cfg!(target_os = "macos") { Key::F } else { Key::F11 }),
    (Cmd::Keys, Held::None, Key::Questionmark),
    (Cmd::Keys, Held::None, Key::F1),
];

impl Held {
    fn matches(self, m: &egui::Modifiers) -> bool {
        // `ctrl` alone counts only on a Mac, where it isn't `command`.
        let ctrl = m.ctrl && !m.command || m.ctrl && m.mac_cmd;
        (m.command, m.shift, m.alt, ctrl) == match self {
            Held::None => (false, false, false, false),
            Held::Cmd => (true, false, false, false),
            Held::CmdShift => (true, true, false, false),
            Held::CmdAlt => (true, false, true, false),
            Held::CmdAltShift => (true, true, true, false),
            Held::CtrlCmd => (true, false, false, true),
        }
    }

    /// The shortcut in words: Ctrl+Shift+E, or Shift+Cmd+E on a Mac (in Apple's order; `paint_key` draws ⇧⌘E).
    fn text(self, key: Key, mac: bool) -> String {
        let key = keys::display(key.name());
        let held = match (self, mac) {
            (Held::None, _) => "",
            (Held::Cmd, true) => "Cmd+",
            (Held::CmdShift, true) => "Shift+Cmd+",
            (Held::CmdAlt, true) => "Option+Cmd+",
            (Held::CmdAltShift, true) => "Option+Shift+Cmd+",
            (Held::CtrlCmd, _) => "Ctrl+Cmd+",
            (Held::Cmd, false) => "Ctrl+",
            (Held::CmdShift, false) => "Ctrl+Shift+",
            (Held::CmdAlt, false) => "Ctrl+Alt+",
            (Held::CmdAltShift, false) => "Ctrl+Alt+Shift+",
        };
        format!("{held}{key}")
    }
}

const BAR: [&str; 6] = ["File", "Edit", "Photo", "View", "Tools", "Help"];

/// A line of a menu.
enum Row {
    Do(Cmd),
    Sub(String, Vec<Row>),
    /// What the menu is for: the frame's name, or how many are selected.
    Head(String),
    Line,
}

/// Where a right-click menu was opened.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum Place {
    /// A Library thumbnail.
    Grid,
    Filmstrip,
    /// The photo in Develop, Negative and Capture.
    Canvas,
    /// The photo in Cull.
    Cull,
}

/// How a batch works out one photo's new settings.
type Change = Arc<dyn Fn(&Path, &Params) -> Params + Send + Sync>;

/// What to say when it is done, given how many photos changed.
type Say = Box<dyn Fn(usize) -> String + Send>;

/// A change to several photos, as its thread reports it back.
pub(super) struct Batch {
    /// Photos changed, with their settings before and after.
    done: Vec<(PathBuf, Params, Params)>,
    /// Photos that already were as asked.
    same: usize,
    failed: Vec<(PathBuf, Params, String)>,
    /// How many photos had been opened when it began. One opened since may have been read after its file was changed.
    opened: usize,
    change: Change,
    /// What Undo calls it (None: this was an undo).
    undo: Option<&'static str>,
    say: Say,
}

/// One change to frames' saved settings, for Undo.
struct Step {
    what: &'static str,
    photos: Vec<(PathBuf, Params, Params)>,
    /// The open photo and where its own history was then: when it is there (again), this change is the latest one.
    at: (Option<PathBuf>, usize),
    /// What was said when it was done.
    said: String,
}

/// A question before something that can't be taken back.
struct Ask {
    title: String,
    text: String,
    /// The button that does it.
    verb: String,
    cmd: Cmd,
    on: Vec<PathBuf>,
}

/// What the menus and shortcuts keep between frames.
pub(super) struct MenuUi {
    ctx: Option<egui::Context>,
    /// Chosen in a menu, run at the start of the next frame: menus are drawn while the app is borrowed.
    chosen: std::cell::RefCell<Option<(Cmd, Vec<PathBuf>)>>,
    /// Changes made while browsing, and how many of them are done (Undo steps back, Redo forward).
    steps: Vec<Step>,
    step_at: usize,
    /// Changes to photos' saved settings run one after another on one thread, so two quick ones (3 stars, then 5)
    /// can't finish in the wrong order.
    jobs: mpsc::Sender<Box<dyn FnOnce() + Send>>,
    /// Batches still running, and how many of them change the roll.
    running: usize,
    roll_running: usize,
    /// How many of those running will be a step for Undo when they are done.
    unlisted: usize,
    /// The marks each frame was given while more batches ran, for frames whose own weren't known yet.
    late: std::collections::HashMap<PathBuf, Meta>,
    /// Photos the window saved while one ran, from what was on screen.
    pub saved: Vec<PathBuf>,
    /// Only the photo: side panels, toolbar and filmstrip are hidden.
    pub bare: bool,
    /// Put the cursor in the search field.
    find: bool,
    /// The frames Paste some… was chosen for.
    paste_on: Vec<PathBuf>,
    about: bool,
    ask: Option<Ask>,
    /// The collection being renamed, and its new name.
    rename: Option<(usize, String)>,
    /// What the last change in the shortcuts dialog did, and the keys as they were before a reset.
    keys_note: String,
    keys_before: Option<Keymap>,
}

impl Default for MenuUi {
    fn default() -> Self {
        let (jobs, rx) = mpsc::channel::<Box<dyn FnOnce() + Send>>();
        std::thread::spawn(move || {
            for job in rx {
                let _ = caught(|| { job(); Ok(()) });
            }
        });
        MenuUi {
            ctx: None, chosen: Default::default(),
            steps: vec![], step_at: 0, jobs, running: 0, roll_running: 0, unlisted: 0, late: Default::default(), saved: vec![], bare: false, find: false, paste_on: vec![], about: false, ask: None, rename: None, keys_note: String::new(), keys_before: None,
        }
    }
}

fn plural(n: usize, one: &str, many: &str) -> String {
    if n == 1 { format!("1 {one}") } else { format!("{n} {many}") }
}

fn frames(n: usize) -> String {
    plural(n, "frame", "frames")
}

/// A photo's name as shown everywhere. A virtual copy is named after its photo: "DSC_1.NEF copy 2".
pub(super) fn file_name(f: &Path) -> String {
    match load::copy_of(f) {
        Some(o) => format!("{} {}", o.file_name().unwrap_or_default().to_string_lossy(), f.extension().unwrap_or_default().to_string_lossy().replace("copy", "copy ")),
        None => f.file_name().unwrap_or_default().to_string_lossy().to_string(),
    }
}

/// `now` with a change (from `from` to `to`) taken back, setting by setting. A setting changed again since keeps
/// its newer value, so undoing a rating in the Library never throws away edits made in Develop after it.
/// The second value says whether any did.
fn take_back(now: &Params, from: &Params, to: &Params) -> (Params, bool) {
    let (mut n, a, b) = (fields(now), fields(from), fields(to));
    let mut kept = false;
    for k in changed(&a, &b) {
        if n.get(k) == a.get(k) {
            continue;
        }
        if n.get(k) != b.get(k) {
            kept = true;
            continue;
        }
        match a.get(k) {
            Some(v) => n.insert(k.clone(), v.clone()),
            None => n.remove(k),
        };
    }
    match serde_json::from_value(serde_json::Value::Object(n)) {
        Ok(p) => (p, kept),
        Err(_) => (now.clone(), true),
    }
}

/// Whether `p` already holds what changed between `from` and `to` (a photo opened after its file was written).
fn has_change(p: &Params, from: &Params, to: &Params) -> bool {
    let (n, a, b) = (fields(p), fields(from), fields(to));
    changed(&a, &b).into_iter().all(|k| n.get(k) == b.get(k))
}

type Fields = serde_json::Map<String, serde_json::Value>;

fn fields(p: &Params) -> Fields {
    match serde_json::to_value(p) {
        Ok(serde_json::Value::Object(m)) => m,
        _ => Default::default(),
    }
}

/// The settings that differ. One at its default isn't written at all, so both sides are looked through.
fn changed<'a>(a: &'a Fields, b: &'a Fields) -> std::collections::BTreeSet<&'a String> {
    a.keys().chain(b.keys()).filter(|k| a.get(*k) != b.get(*k)).collect()
}

/// Whether two settings differ in more than stars, flag and label, so the picture has to be drawn again.
fn looks_differ(a: &Params, b: &Params) -> bool {
    Params { rating: b.rating, flag: b.flag, label: b.label, ..a.clone() } != *b
}

/// Open the folder `f` is in, with the file marked where the system can.
fn show_in_folder(f: &Path) -> Result<(), String> {
    let real = load::copy_of(f).unwrap_or(f.to_path_buf());
    let real = std::path::absolute(&real).unwrap_or(real);
    #[cfg(windows)]
    let mut cmd = {
        use std::os::windows::process::CommandExt;
        let mut c = std::process::Command::new("explorer");
        // Explorer reads its own command line: the quotes go around the path, not around the whole argument.
        c.raw_arg(format!("/select,\"{}\"", real.display()));
        c
    };
    #[cfg(target_os = "macos")]
    let mut cmd = {
        let mut c = std::process::Command::new("open");
        c.arg("-R").arg(&real);
        c
    };
    #[cfg(not(any(windows, target_os = "macos")))]
    let mut cmd = {
        let mut c = std::process::Command::new("xdg-open");
        c.arg(if real.is_dir() { &real } else { real.parent().unwrap_or(Path::new("/")) });
        c
    };
    let mut child = cmd.spawn().map_err(|e| e.to_string())?;
    std::thread::spawn(move || child.wait());
    Ok(())
}

/// "undo" or "redo", when that is what this key press asks for.
pub(super) fn undo_key(key: Key, held: &egui::Modifiers) -> Option<&'static str> {
    match CHORDS.iter().find(|(_, h, k)| *k == key && h.matches(held))?.0 {
        Cmd::Undo => Some("undo"),
        Cmd::Redo => Some("redo"),
        _ => None,
    }
}

impl App {
    // ---------- what a command is called, and whether it can run ----------

    /// What the command is called where it stands alone (the shortcuts list).
    fn name(&self, c: Cmd) -> String {
        match c {
            Cmd::Print => "Print".into(),
            Cmd::EditIn(_) => "Edit in another program".into(),
            Cmd::Go(Module::Library) => "Library".into(),
            Cmd::Rate(0) => "Clear stars".into(),
            Cmd::Flag(1) => "Pick".into(),
            Cmd::Flag(-1) => "Reject".into(),
            Cmd::Flag(_) => "Clear flag".into(),
            Cmd::Label(l) => format!("{} label", self.label(Cmd::Label(l), &[])),
            Cmd::Undo => "Undo".into(),
            Cmd::Redo => "Redo".into(),
            Cmd::Show(View::Before) => "Before and after".into(),
            Cmd::Show(View::Split) => "Before and after, side by side".into(),
            Cmd::Mask(_) => format!("{} mask", self.label(c, &[])),
            Cmd::ZoomFit => "Zoom to fit".into(),
            Cmd::Compare => "Compare two frames (Cull)".into(),
            Cmd::FocusCheck => "Focus check (Cull)".into(),
            _ => self.label(c, &[]).trim_end_matches('…').to_string(),
        }
    }

    /// What a menu calls the command for these frames: with a count when it acts on several.
    fn label(&self, c: Cmd, on: &[PathBuf]) -> String {
        let n = on.len();
        let many = n > 1;
        let count = |one: &str, verb: &str, end: &str| if many { format!("{verb} {n} frames{end}") } else { format!("{one}{end}") };
        let neg = self.module == Module::Negative;
        match c {
            Cmd::OpenRoll => "Open roll…".into(),
            Cmd::Recent(i) => self.lib.prefs.recent.get(i).map_or(String::new(), |d| d.file_name().map_or_else(|| d.display().to_string(), |n| n.to_string_lossy().to_string())),
            Cmd::ForgetRecent => "Clear this list".into(),
            Cmd::Import => "Import from a card…".into(),
            Cmd::Print if self.browsing() => format!("Print {}…", frames(self.print_count())),
            Cmd::Print => "Print…".into(),
            Cmd::PrintAgain => "Print with last settings".into(),
            // Rejects aren't printed, so they aren't counted.
            Cmd::PrintThese if many => format!("Print {}…", frames(self.not_rejects(on))),
            Cmd::PrintThese => "Print…".into(),
            Cmd::EditIn(i) => self.editors.get(i).map_or("Edit in another program…".into(), |e| e.name.clone()),
            Cmd::EditOther => "Choose a program…".into(),
            Cmd::ContactSheet => "Contact sheet…".into(),
            Cmd::Gallery => "Web gallery…".into(),
            Cmd::Rename => count("Rename", "Rename", "…"),
            Cmd::UndoRename => "Undo last rename".into(),
            Cmd::Folder => if cfg!(target_os = "macos") { "Show in Finder" } else if cfg!(windows) { "Show in Explorer" } else { "Show in folder" }.into(),
            Cmd::Quit => "Quit".into(),
            Cmd::Undo => match self.undo_name(true) { Some(w) => format!("Undo {w}"), None => "Undo".into() },
            Cmd::Redo => match self.undo_name(false) { Some(w) => format!("Redo {w}"), None => "Redo".into() },
            Cmd::Copy => "Copy settings".into(),
            Cmd::Paste => count("Paste settings", "Paste settings to", ""),
            Cmd::PasteSome => "Paste some…".into(),
            Cmd::PastePrevious => "Paste previous".into(),
            Cmd::Sync => "Sync settings…".into(),
            Cmd::Reset => count("Reset Develop settings", "Reset", ""),
            Cmd::All => "Select all".into(),
            Cmd::Nothing => "Select none".into(),
            Cmd::Find => "Find".into(),
            Cmd::Settings => "Settings…".into(),
            Cmd::OpenDevelop => "Open in Develop".into(),
            Cmd::OpenNegative => "Open as negative".into(),
            Cmd::Rate(0) => "No stars".into(),
            Cmd::Rate(r) => plural(r as usize, "star", "stars"),
            Cmd::Flag(1) => "Pick".into(),
            Cmd::Flag(-1) => "Reject".into(),
            Cmd::Flag(_) => "No flag".into(),
            Cmd::Label(l) => ["Red", "Yellow", "Green", "Blue", "Purple"].get(l.saturating_sub(1) as usize).unwrap_or(&"").to_string(),
            Cmd::Rotate(cw) => if cw { "Rotate right" } else { "Rotate left" }.into(),
            Cmd::Flip(v) => if v { "Flip vertical" } else { "Flip horizontal" }.into(),
            Cmd::SavePreset => "Save preset…".into(),
            Cmd::Snapshot => "New snapshot".into(),
            Cmd::VirtualCopy => if many { format!("Make {n} virtual copies") } else { "Make a virtual copy".into() },
            Cmd::RemoveCopy => if many { format!("Remove {n} virtual copies…") } else { "Remove this virtual copy…".into() },
            Cmd::AddTo(i) => self.collections.get(i).map_or(String::new(), |c| c.name.clone()),
            Cmd::NewCollection => "New collection…".into(),
            Cmd::TakeOut => "Take out of this collection".into(),
            Cmd::Geotag => "Geotag from GPX…".into(),
            Cmd::Go(m) => match m { Module::Library => "Library", Module::Scan => "Scan", Module::Cull => "Cull", Module::Develop => "Develop", Module::Negative => "Negative" }.into(),
            Cmd::Show(View::After) => if neg { "Positive" } else { "After" }.into(),
            Cmd::Show(View::Before) => if neg { "Negative" } else { "Before" }.into(),
            Cmd::Show(View::Wipe) => "Split".into(),
            Cmd::Show(View::Split) => "2-up".into(),
            Cmd::Zoom => "Zoom to 100%".into(),
            Cmd::ZoomIn => "Zoom in".into(),
            Cmd::ZoomOut => "Zoom out".into(),
            Cmd::ZoomFit => "Fit".into(),
            Cmd::ZoomFill => "Fill".into(),
            Cmd::Clipping => "Show clipping".into(),
            Cmd::Scope(k) => ["Histogram", "Waveform", "Parade", "Vector"][k.min(3)].into(),
            Cmd::Compare => "Compare two frames".into(),
            Cmd::FocusCheck => "Focus check".into(),
            Cmd::StackBursts => "Stack bursts".into(),
            Cmd::OpenStack => match on.first().map(|f| self.burst_badge(f)) { Some((k, _)) if k > 0 => format!("Open stack ({k} frames)"), _ => "Close stack".into() },
            Cmd::Sort(s) => Sort::ALL.iter().find(|x| x.0 == s).map_or("", |x| x.1).into(),
            Cmd::SortTurn => {
                let (now, back) = (self.lib.prefs.sort, self.lib.prefs.reversed);
                Sort::ALL.iter().find(|x| x.0 == now).map_or("", |x| x.2[!back as usize]).into()
            }
            Cmd::ClearFilters => "Clear filters".into(),
            Cmd::Tree => "Show photos in its folders too".into(),
            Cmd::Next => "Next frame".into(),
            Cmd::Prev => "Previous frame".into(),
            Cmd::Panels => "Hide panels".into(),
            Cmd::FullScreen => "Full screen".into(),
            Cmd::Crop => "Crop".into(),
            Cmd::CropGuide => "Next crop guide".into(),
            Cmd::CropTurn => "Turn the crop ratio".into(),
            Cmd::CropPicture => "Crop to the picture".into(),
            Cmd::ShowMask => "Show the mask".into(),
            Cmd::Heal => "Heal".into(),
            Cmd::Mask(d) => match d { Draw::Linear => "Linear", Draw::Radial => "Radial", Draw::Brush => "Brush" }.into(),
            Cmd::Target => "Targeted adjustment".into(),
            Cmd::Sample => "Colour samples".into(),
            Cmd::PickWb => "White balance picker".into(),
            Cmd::FindDust => "Find dust".into(),
            Cmd::Hdr => if many { format!("Merge {n} frames to HDR") } else { "Merge to HDR".into() },
            Cmd::HdrFind => "Find and merge HDR brackets".into(),
            Cmd::Pano(p) => crate::pano::Projection::ALL.iter().find(|x| x.0 == p).map_or("", |x| x.1).into(),
            Cmd::PanoWarp => "Fill the edges".into(),
            Cmd::FocusStack => count("Focus-stack", "Focus-stack", ""),
            Cmd::PickSharpest => "Pick the sharpest of each burst".into(),
            Cmd::MoveRejects => match self.reject_count() { 0 => "Move rejects to _rejects…".into(), k => format!("Move {} to _rejects…", plural(k, "reject", "rejects")) },
            Cmd::OpenCollection(_) => "Open".into(),
            Cmd::AddSelected(_) => match self.selection().len() { 0 | 1 => "Add the selected frame".into(), k => format!("Add the {k} selected frames") },
            Cmd::RenameCollection(_) => "Rename…".into(),
            Cmd::DeleteCollection(_) => "Delete collection…".into(),
            Cmd::Keys => "Keyboard shortcuts".into(),
            Cmd::Source => "Guide and source code".into(),
            Cmd::About => "About Ferrotype".into(),
        }
    }

    /// Why the command can't run now, or None when it can.
    fn why(&self, c: Cmd, on: &[PathBuf]) -> Option<&'static str> {
        let no = |cond: bool, why: &'static str| cond.then_some(why);
        let browsing = self.browsing();
        let one_open = !browsing && self.current.is_some();
        // Scan's Roll sheet and Scanner pages don't show the open photo, and only Capture shows it as Develop does.
        let page = (self.module == Module::Scan).then_some(self.scan.page);
        let shown = one_open && page.is_none_or(|p| p < 2);
        let elsewhere = page.is_some_and(|p| p != 1);
        const FIRST: &str = "Open a roll first";
        const FRAME: &str = "Select a frame first";
        const EDITING: &str = "Open a frame in Develop first";
        const CANVAS: &str = "Only in Develop and Negative";
        const SEVERAL: &str = "Select two or more frames in the Library first (Ctrl/Cmd-click or Shift-click)";
        const MERGING: &str = "Another merge is still running";
        // A frame that could not be read has no picture to edit, and its settings were never seen to copy.
        if one_open
            && self.open_error.is_some()
            && matches!(c, Cmd::Copy | Cmd::Reset | Cmd::Rotate(_) | Cmd::Paste | Cmd::PasteSome | Cmd::PastePrevious | Cmd::Sync | Cmd::Snapshot | Cmd::Flip(_)
                | Cmd::SavePreset | Cmd::CropPicture | Cmd::Crop | Cmd::Heal | Cmd::Mask(_) | Cmd::Target | Cmd::Sample | Cmd::PickWb | Cmd::FindDust)
        {
            return Some("This frame could not be opened");
        }
        match c {
            Cmd::ForgetRecent => no(self.lib.prefs.recent.is_empty(), "No rolls opened yet"),
            Cmd::Import => no(self.import_busy, "An import is still running"),
            Cmd::Print | Cmd::PrintAgain if browsing => no(self.files.is_empty(), FIRST).or_else(|| no(self.print_count() == 0, "Every frame shown is a reject, and rejects aren't printed")),
            Cmd::Print | Cmd::PrintAgain => no(self.photo.is_none(), "Open a frame first"),
            Cmd::PrintThese if browsing && !on.is_empty() => no(self.not_rejects(on) == 0, if on.len() > 1 { "Every one of these is a reject, and rejects aren't printed" } else { "This frame is a reject, and rejects aren't printed" }),
            Cmd::ContactSheet | Cmd::Gallery | Cmd::Geotag | Cmd::PickSharpest | Cmd::StackBursts => no(self.files.is_empty(), FIRST),
            Cmd::EditIn(_) | Cmd::EditOther => no(on.is_empty(), FRAME).or_else(|| no(on.len() > 1, "One frame at a time")),
            Cmd::Rename => no(on.is_empty(), FRAME).or_else(|| no(on.iter().all(|f| load::copy_of(f).is_some()), "A virtual copy goes by its photo's name")),
            Cmd::UndoRename => no(!self.folder.as_deref().is_some_and(crate::rename::can_undo), "Nothing was renamed in this folder"),
            Cmd::Folder => no(on.is_empty() && self.folder.is_none(), FIRST),
            Cmd::Undo => no(self.undo_name(true).is_none(), if browsing { "Nothing to undo here. Edits to one frame are undone in Develop" } else { "Nothing to undo" }),
            Cmd::Redo => no(self.undo_name(false).is_none(), "Nothing to redo"),
            Cmd::Paste | Cmd::PasteSome => no(self.copied.is_none(), "Copy a frame's settings first").or_else(|| no(on.is_empty(), FRAME)),
            Cmd::PastePrevious => no(!shown, EDITING).or_else(|| no(self.prev_params.is_none(), "No frame was open before this one")),
            Cmd::Sync => no(!shown, "Open the frame to copy from in Develop first"),
            Cmd::Snapshot | Cmd::Flip(_) | Cmd::SavePreset | Cmd::CropPicture => no(!shown || self.photo.is_none(), EDITING),
            Cmd::ShowMask => no(self.module != Module::Develop || self.tool != Tool::Mask, "Choose a mask tool first"),
            Cmd::Scope(_) => no(!matches!(self.module, Module::Develop | Module::Negative), EDITING),
            Cmd::Show(View::Wipe) => no(self.module != Module::Develop, "Only in Develop").or_else(|| no(self.current.is_none(), EDITING)),
            Cmd::Clipping | Cmd::Show(_) | Cmd::Zoom | Cmd::ZoomIn | Cmd::ZoomOut | Cmd::ZoomFit | Cmd::ZoomFill if elsewhere => Some(CANVAS),
            Cmd::Clipping => no(!one_open || self.photo.is_none(), EDITING),
            Cmd::Show(_) => no(!one_open, EDITING),
            Cmd::Zoom | Cmd::ZoomIn | Cmd::ZoomOut | Cmd::ZoomFit | Cmd::ZoomFill if self.module == Module::Cull => no(self.lib_sel.is_none(), FIRST),
            Cmd::Zoom | Cmd::ZoomIn | Cmd::ZoomOut | Cmd::ZoomFit | Cmd::ZoomFill => no(!one_open || self.photo.is_none(), EDITING).or_else(|| no(self.darkroom_view() != 0, "Close the darkroom view first")),
            Cmd::Sort(_) | Cmd::SortTurn => no(self.files.is_empty(), FIRST),
            Cmd::ClearFilters => no(!self.filters_on(), "No filter is on"),
            Cmd::Tree if self.tree_of().is_some() => None,
            Cmd::Tree => no(self.folder.is_none(), FIRST).or_else(|| no(!self.has_folders(), "This folder has no other folders in it")),
            Cmd::CropGuide | Cmd::CropTurn => no(self.tool != Tool::Crop || self.module != Module::Develop, "Choose the Crop tool first"),
            Cmd::All => no(self.module != Module::Library && !self.on_sheet(), "Only in the Library").or_else(|| no(self.files.is_empty(), FIRST)),
            Cmd::Nothing => no(self.module != Module::Library && !self.on_sheet(), "Only in the Library").or_else(|| no(on.len() < 2, "Only one frame is selected")),
            Cmd::Copy | Cmd::Reset | Cmd::OpenDevelop | Cmd::OpenNegative | Cmd::Rate(_) | Cmd::Flag(_) | Cmd::Label(_) | Cmd::Rotate(_) | Cmd::VirtualCopy | Cmd::PrintThese | Cmd::AddTo(_)
                | Cmd::Crop | Cmd::Heal | Cmd::Mask(_) | Cmd::Target | Cmd::Sample | Cmd::PickWb | Cmd::FindDust => no(on.is_empty(), if browsing { FRAME } else { "Open a frame first" }),
            Cmd::RemoveCopy => no(on.is_empty() || on.iter().any(|f| load::copy_of(f).is_none()), "Only for virtual copies"),
            Cmd::TakeOut => no(self.open_plain_collection().is_none(), "Open a collection you filled by hand first").or_else(|| no(on.is_empty(), FRAME)),
            Cmd::Compare | Cmd::FocusCheck => no(!matches!(self.module, Module::Cull | Module::Library), "Only in Library and Cull").or_else(|| no(self.files.is_empty(), FIRST)),
            Cmd::Panels => no(self.module == Module::Scan, "Not in Scan"),
            Cmd::Hdr | Cmd::FocusStack | Cmd::Pano(_) => no(self.pano_busy, MERGING).or_else(|| no(on.len() < 2, SEVERAL)),
            Cmd::HdrFind => no(self.files.is_empty(), FIRST).or_else(|| no(self.pano_busy, MERGING)),
            Cmd::MoveRejects => no(self.folder.is_none(), "Open the roll's own folder first").or_else(|| no(self.reject_count() == 0, "No frame is marked as a reject")),
            Cmd::AddSelected(i) => no(self.selection().is_empty(), FRAME).or_else(|| no(self.collections.get(i).is_some_and(|c| c.is_smart()), "A smart collection fills itself from its search")),
            _ => None,
        }
    }

    /// Whether a view or setting is on (None: not something that is on or off).
    fn ticked(&self, c: Cmd, on: &[PathBuf]) -> Option<bool> {
        let all = |f: &dyn Fn(&Meta) -> bool| !on.is_empty() && on.iter().all(|p| f(&self.meta.get(p).copied().unwrap_or_default()));
        let tool = |t: Tool| Some(self.module == Module::Develop && self.tool == t);
        match c {
            Cmd::Rate(r) => Some(all(&|m| m.rating == r)),
            Cmd::Flag(f) => Some(all(&|m| m.flag == f)),
            Cmd::Label(l) => Some(all(&|m| m.label == l)),
            Cmd::Go(m) => Some(self.module == m),
            Cmd::Show(v) => Some(!self.browsing() && self.view == v),
            Cmd::Zoom => Some(self.eye().is_some_and(|e| !e.fill && e.scale == 1.0)),
            Cmd::ZoomFit => Some((!self.browsing() || self.module == Module::Cull) && self.eye().is_none()),
            Cmd::ZoomFill => Some(self.eye().is_some_and(|e| e.fill)),
            Cmd::Sort(s) => Some(self.lib.prefs.sort == s),
            Cmd::Tree => Some(self.tree_of().is_some()),
            Cmd::ShowMask => Some(self.mask_ui.overlay_on()),
            Cmd::Clipping => Some(self.clip_view),
            Cmd::Scope(k) => Some(self.scope == k),
            Cmd::Compare => Some(self.module == Module::Cull && self.cull.compare),
            Cmd::FocusCheck => Some(self.module == Module::Cull && self.cull.focus),
            Cmd::StackBursts => Some(self.stack_bursts),
            Cmd::Panels => Some(self.menu.bare),
            Cmd::FullScreen => Some(self.menu.ctx.as_ref().is_some_and(|c| c.input(|i| i.viewport().fullscreen == Some(true)))),
            Cmd::Crop => tool(Tool::Crop),
            Cmd::Heal => tool(Tool::Heal),
            Cmd::Mask(d) => Some(self.module == Module::Develop && self.tool == Tool::Mask && self.mask_ui.draw == d),
            Cmd::Target => tool(Tool::Target),
            Cmd::Sample => tool(Tool::Sample),
            Cmd::PickWb => Some(self.picking_wb),
            Cmd::PanoWarp => Some(self.pano_warp),
            _ => None,
        }
    }

    /// The command's shortcut as shown, "" when it has none.
    fn key_text(&self, c: Cmd, on: &[PathBuf]) -> String {
        let c = match c {
            Cmd::OpenDevelop => Cmd::Go(Module::Develop),
            // For one frame while browsing the key does something else: it prints all that are shown.
            Cmd::PrintThese if !self.browsing() || on.len() > 1 => Cmd::Print,
            c => c,
        };
        if let Some((id, _)) = KEYED.iter().find(|(_, k)| *k == c) {
            return match self.keymap.key(id) { "" => String::new(), k => keys::display(k) };
        }
        CHORDS.iter().find(|(k, ..)| *k == c).map_or(String::new(), |(_, held, key)| held.text(*key, cfg!(target_os = "macos")))
    }

    /// More about commands whose name can't say it all.
    fn tip(&self, c: Cmd) -> Option<String> {
        Some(match c {
            Cmd::Recent(i) => return self.lib.prefs.recent.get(i).map(|d| d.display().to_string()),
            Cmd::EditIn(i) => format!("Opens a 16-bit TIFF copy with your edits in {}. Save it there and it appears next to the original", self.editors.get(i)?.path.display()),
            Cmd::EditOther => "Opens a 16-bit TIFF copy with your edits in another program. Save it there and it appears next to the original".into(),
            Cmd::PrintAgain => "The same frames as Print…, straight to the last folder with the last settings".into(),
            Cmd::Hdr => "Lines up an exposure bracket of one scene and merges it into a 32-bit photo that keeps the highlight and shadow detail".into(),
            Cmd::HdrFind => "Finds photos taken within a few seconds at different exposures, and merges each set".into(),
            Cmd::FocusStack => "Lines up photos of one scene focused at different distances and keeps the sharpest part of each, so everything is in focus".into(),
            Cmd::PanoWarp => "Stretch the panorama out to a full rectangle instead of cropping its uneven edges".into(),
            Cmd::ContactSheet => "One image of the selected frames, or every frame shown, numbered like a darkroom contact print".into(),
            Cmd::Gallery => "A folder with a web page of the selected frames, or every frame shown, ready to upload anywhere".into(),
            Cmd::Geotag => "Place frames on the map from a GPX track (phone, watch or GPS logger). Uses the selected frames, or every frame shown".into(),
            Cmd::PickSharpest => "Picks the sharpest frame of each burst and marks the others as rejects. Frames you already rated or flagged are left alone, and nothing is deleted".into(),
            Cmd::StackBursts => "Show bursts and duplicate shots as one thumbnail with a count".into(),
            Cmd::PastePrevious => "The settings of the frame that was open before this one".into(),
            Cmd::Reset => "Stars, flags, keywords, snapshots and the film conversion stay".into(),
            Cmd::VirtualCopy => "A second set of edits for the same photo. The file isn't copied".into(),
            Cmd::DeleteCollection(_) => "Deletes only the collection. The photos stay where they are".into(),
            _ => return None,
        })
    }

    // ---------- the menus ----------

    fn recent_rows(&self) -> Vec<Row> {
        let mut v: Vec<Row> = (0..self.lib.prefs.recent.len()).map(|i| Row::Do(Cmd::Recent(i))).collect();
        if !v.is_empty() {
            v.push(Row::Line);
        }
        v.push(Row::Do(Cmd::ForgetRecent));
        v
    }

    fn edit_in_rows(&self) -> Row {
        Row::Sub("Edit in".into(), (0..self.editors.len()).map(Cmd::EditIn).chain([Cmd::EditOther]).map(Row::Do).collect())
    }

    fn mark_rows() -> [Row; 3] {
        [Row::Sub("Stars".into(), (0..=5).map(|r| Row::Do(Cmd::Rate(r))).collect()),
         Row::Sub("Flag".into(), [1, -1, 0].map(|f| Row::Do(Cmd::Flag(f))).into()),
         Row::Sub("Label".into(), (1..=5).map(|l| Row::Do(Cmd::Label(l))).collect())]
    }

    fn collection_rows(&self, n: usize) -> Row {
        let mut v: Vec<Row> = self.collections.iter().enumerate().filter(|(_, c)| !c.is_smart()).map(|(i, _)| Row::Do(Cmd::AddTo(i))).collect();
        if !v.is_empty() {
            v.push(Row::Line);
        }
        v.push(Row::Do(Cmd::NewCollection));
        Row::Sub(if n > 1 { format!("Add {n} frames to collection") } else { "Add to collection".into() }, v)
    }

    fn pano_rows(n: usize) -> Row {
        let mut v = vec![Row::Do(Cmd::PanoWarp), Row::Line];
        v.extend(crate::pano::Projection::ALL.map(|(p, _)| Row::Do(Cmd::Pano(p))));
        Row::Sub(if n > 1 { format!("Merge {n} frames to panorama") } else { "Merge to panorama".into() }, v)
    }

    /// The menu bar's menus, in the order of `BAR`: every command that isn't about one row of a list.
    fn bar(&self, on: &[PathBuf]) -> [Vec<Row>; 6] {
        use Row::*;
        let n = on.len();
        let [stars, flag, label] = Self::mark_rows();
        [
            // File
            vec![
                Do(Cmd::OpenRoll), Sub("Open recent".into(), self.recent_rows()), Do(Cmd::Import), Line,
                Do(Cmd::Print), Do(Cmd::PrintAgain), self.edit_in_rows(), Do(Cmd::ContactSheet), Do(Cmd::Gallery), Line,
                Do(Cmd::Rename), Do(Cmd::UndoRename), Do(Cmd::Folder), Line,
                Do(Cmd::Quit),
            ],
            // Edit
            vec![
                Do(Cmd::Undo), Do(Cmd::Redo), Line,
                Do(Cmd::Copy), Do(Cmd::Paste), Do(Cmd::PasteSome), Do(Cmd::PastePrevious), Do(Cmd::Sync), Do(Cmd::Reset), Line,
                Do(Cmd::All), Do(Cmd::Nothing), Do(Cmd::Find), Line,
                Do(Cmd::Settings),
            ],
            // Photo
            vec![
                Do(Cmd::OpenDevelop), Do(Cmd::OpenNegative), Line,
                stars, flag, label, Line,
                Do(Cmd::Rotate(false)), Do(Cmd::Rotate(true)), Do(Cmd::Flip(false)), Do(Cmd::Flip(true)), Line,
                Do(Cmd::SavePreset), Do(Cmd::Snapshot), Do(Cmd::VirtualCopy), Do(Cmd::RemoveCopy), Line,
                self.collection_rows(n), Do(Cmd::TakeOut), Do(Cmd::Geotag),
            ],
            // View
            vec![
                Do(Cmd::Go(Module::Library)), Do(Cmd::Go(Module::Scan)), Do(Cmd::Go(Module::Cull)), Do(Cmd::Go(Module::Develop)), Do(Cmd::Go(Module::Negative)), Line,
                Do(Cmd::Show(View::After)), Do(Cmd::Show(View::Before)), Do(Cmd::Show(View::Wipe)), Do(Cmd::Show(View::Split)), Line,
                Do(Cmd::Zoom), Sub("Zoom".into(), vec![Do(Cmd::ZoomIn), Do(Cmd::ZoomOut), Line, Do(Cmd::ZoomFit), Do(Cmd::ZoomFill)]), Do(Cmd::Clipping), Sub("Histogram".into(), (0..4).map(|k| Do(Cmd::Scope(k))).collect()), Line,
                Do(Cmd::Compare), Do(Cmd::FocusCheck), Do(Cmd::StackBursts), Line,
                Sub("Sort by".into(), Sort::ALL.iter().map(|s| Do(Cmd::Sort(s.0))).chain([Line, Do(Cmd::SortTurn)]).collect()), Do(Cmd::ClearFilters), Do(Cmd::Tree), Line,
                Do(Cmd::Panels), Do(Cmd::FullScreen),
            ],
            // Tools
            vec![
                Do(Cmd::Crop), Do(Cmd::CropPicture), Do(Cmd::Heal), Sub("Mask".into(), vec![Do(Cmd::Mask(Draw::Linear)), Do(Cmd::Mask(Draw::Radial)), Do(Cmd::Mask(Draw::Brush)), Line, Do(Cmd::ShowMask)]),
                Do(Cmd::Target), Do(Cmd::Sample), Do(Cmd::PickWb), Do(Cmd::FindDust), Line,
                Do(Cmd::Hdr), Self::pano_rows(n), Do(Cmd::FocusStack), Do(Cmd::HdrFind), Line,
                Do(Cmd::PickSharpest), Do(Cmd::MoveRejects),
            ],
            // Help
            vec![Do(Cmd::Keys), Do(Cmd::Source), Line, Do(Cmd::About)],
        ]
    }

    /// The right-click menu of a frame or of the photo on screen.
    fn frame_rows(&self, on: &[PathBuf], place: Place) -> Vec<Row> {
        use Row::*;
        let n = on.len();
        let mut v = vec![];
        // Which frames this is for: the one under the pointer may not be the one that is selected or open.
        if place != Place::Canvas {
            v.extend([Head(if n == 1 { file_name(&on[0]) } else { format!("{n} frames selected") }), Line]);
        }
        if place == Place::Grid && on.len() == 1 && self.burst_badge(&on[0]) != (0, false) {
            v.push(Do(Cmd::OpenStack));
        }
        if place == Place::Canvas {
            v.extend([Do(Cmd::Show(View::Before)), Do(Cmd::Zoom), Do(Cmd::Clipping), Line]);
        } else {
            v.extend([Do(Cmd::OpenDevelop), Do(Cmd::OpenNegative), Line]);
        }
        if place == Place::Cull {
            v.extend([Do(Cmd::Compare), Do(Cmd::FocusCheck), Line]);
        }
        v.extend(Self::mark_rows());
        v.extend([Line, Do(Cmd::Copy), Do(Cmd::Paste)]);
        if place == Place::Canvas {
            v.extend([Do(Cmd::PasteSome), Do(Cmd::PastePrevious)]);
        }
        v.extend([Do(Cmd::Reset), Line]);
        if place == Place::Canvas {
            v.push(Do(Cmd::Snapshot));
        }
        v.push(Do(if n > 0 && on.iter().all(|f| load::copy_of(f).is_some()) { Cmd::RemoveCopy } else { Cmd::VirtualCopy }));
        v.push(self.collection_rows(n));
        if place == Place::Grid && self.open_plain_collection().is_some() {
            v.push(Do(Cmd::TakeOut));
        }
        if n > 1 {
            v.push(Sub("Merge".into(), vec![Do(Cmd::Hdr), Self::pano_rows(n), Do(Cmd::FocusStack)]));
        }
        v.push(Line);
        if n == 1 {
            v.push(self.edit_in_rows());
        }
        v.push(Do(Cmd::PrintThese));
        if place == Place::Grid {
            v.push(Do(Cmd::Rename));
        }
        v.push(Do(Cmd::Folder));
        v
    }

    /// Draw a menu's rows. What is chosen runs at the start of the next frame.
    fn menu_rows(&self, ui: &mut Ui, rows: &[Row], on: &[PathBuf]) {
        const H: f32 = 26.0;
        ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
        let font = FontId::proportional(12.5);
        let wide = |t: String, f: &FontId| ui.painter().layout_no_wrap(t, f.clone(), TEXT).size().x;
        // Ticks and colour dots get a column of their own, only in menus that have any.
        let marks = rows.iter().any(|r| matches!(r, Row::Do(c) if self.ticked(*c, on).is_some()));
        let left = if marks { 28.0 } else { 10.0 };
        let width = rows.iter().map(|r| match r {
            Row::Do(c) => {
                let k = self.key_text(*c, on);
                let dot = if matches!(c, Cmd::Label(_)) { 18.0 } else { 0.0 };
                left + dot + wide(self.label(*c, on), &font) + if k.is_empty() { 10.0 } else { 34.0 + key_width(ui.painter(), &k) }
            }
            Row::Sub(t, _) => left + wide(t.clone(), &font) + 34.0,
            Row::Head(t) => (wide(t.clone(), &font) + 20.0).min(320.0),
            Row::Line => 0.0,
        }).fold(170.0f32, f32::max).ceil();
        ui.set_min_width(width);
        ui.set_max_width(width);
        for r in rows {
            match r {
                Row::Line => {
                    let (r, _) = ui.allocate_exact_size(vec2(width, 9.0), Sense::hover());
                    ui.painter().hline(r.x_range(), r.center().y, Stroke::new(1.0, BORDER));
                }
                Row::Head(t) => {
                    let (r, _) = ui.allocate_exact_size(vec2(width, H), Sense::hover());
                    ui.painter().with_clip_rect(r.shrink2(vec2(10.0, 0.0))).text(pos2(r.left() + 10.0, r.center().y), Align2::LEFT_CENTER, t, font.clone(), TEXT2);
                }
                Row::Sub(t, inner) => {
                    let resp = menu_row(ui, vec2(width, H), true, t, "›", left, None, None);
                    let config = MenuConfig::new().close_behavior(PopupCloseBehavior::CloseOnClickOutside);
                    SubMenu::new().config(config).show(ui, &resp, |ui| self.menu_rows(ui, inner, on));
                }
                Row::Do(c) => {
                    let why = self.why(*c, on);
                    let dot = match c { Cmd::Label(l) => Some(LABEL_COLORS[(*l as usize - 1).min(4)]), _ => None };
                    let mut resp = menu_row(ui, vec2(width, H), why.is_none(), &self.label(*c, on), &self.key_text(*c, on), left, self.ticked(*c, on), dot);
                    if let Some(t) = self.tip(*c) {
                        resp = resp.on_hover_text(t);
                    }
                    if let Some(w) = why {
                        resp = resp.on_disabled_hover_text(w);
                    }
                    if resp.clicked() {
                        *self.menu.chosen.borrow_mut() = Some((*c, on.to_vec()));
                        ui.ctx().request_repaint();
                        // A setting of the merge below it: stay open for that.
                        if *c != Cmd::PanoWarp {
                            ui.close();
                        }
                    }
                }
            }
        }
    }

    /// A button that opens a menu. `rows` are worked out only while it is open. Returns whether it is.
    fn menu_button(&self, ui: &mut Ui, button: egui::Button, rows: impl FnOnce() -> (Vec<Row>, Vec<PathBuf>)) -> bool {
        let config = MenuConfig::new().close_behavior(PopupCloseBehavior::CloseOnClickOutside);
        MenuButton::from_button(button).config(config).ui(ui, |ui| {
            let (rows, on) = rows();
            self.menu_rows(ui, &rows, &on);
        }).1.is_some()
    }

    fn context_menu(&self, resp: &egui::Response, rows: impl FnOnce() -> (Vec<Row>, Vec<PathBuf>)) -> bool {
        Popup::context_menu(resp).close_behavior(PopupCloseBehavior::CloseOnClickOutside).show(|ui| {
            let (rows, on) = rows();
            self.menu_rows(ui, &rows, &on);
        }).is_some()
    }

    /// The right-click menu of frame `f`: for all the selected ones when it is one of several selected.
    pub(super) fn frame_menu(&self, resp: &egui::Response, f: &Path, place: Place) {
        self.context_menu(resp, || {
            let on = if place == Place::Grid { self.selection_with(f) } else { vec![f.to_path_buf()] };
            (self.frame_rows(&on, place), on)
        });
    }

    /// The right-click menu of the photo in Develop and Negative. The tools that take a right-click themselves
    /// (heal, masks, samples, upright guides) keep it.
    pub(super) fn canvas_menu(&mut self, resp: &egui::Response) {
        let busy = self.module == Module::Develop && self.tool != Tool::None || self.darkroom_view() > 0 || self.guided || self.picking_wb || self.picking_base || self.picking_greys;
        let Some(cur) = self.current.clone().filter(|_| !busy) else { return };
        let open = self.context_menu(resp, || {
            let on = vec![cur];
            (self.frame_rows(&on, Place::Canvas), on)
        });
        // Holding the left button shows Before; a right-click isn't that.
        if open || resp.ctx.input(|i| i.pointer.secondary_down()) {
            self.holding_before = false;
        }
    }

    /// The right-click menu of a collection in the list.
    pub(super) fn collection_menu(&self, resp: &egui::Response, i: usize) {
        self.context_menu(resp, || {
            let mut v = vec![Row::Do(Cmd::OpenCollection(i))];
            if self.collections.get(i).is_some_and(|c| !c.is_smart()) {
                v.push(Row::Do(Cmd::AddSelected(i)));
            }
            v.extend([Row::Do(Cmd::RenameCollection(i)), Row::Line, Row::Do(Cmd::DeleteCollection(i))]);
            (v, vec![])
        });
    }

    /// The Library toolbar's Share & tag menu.
    pub(super) fn share_menu(&self, ui: &mut Ui) {
        ui.add_enabled_ui(!self.files.is_empty(), |ui| {
            self.menu_button(ui, egui::Button::new("Share & tag"), || ([Cmd::ContactSheet, Cmd::Gallery, Cmd::Geotag].map(Row::Do).into(), vec![]));
        });
    }

    pub(super) fn top_bar(&mut self, ui: &mut Ui) {
        let r = ui.max_rect();
        // Brand lockup: the bare mark and the lowercase wordmark in Bricolage, both bone, beside the two lines.
        let mark = Rect::from_center_size(pos2(r.left() + 10.0, r.center().y), vec2(20.0, 20.0));
        paint_mark(ui.painter(), mark, BONE);
        ui.painter().text(pos2(mark.right() + 8.0, r.center().y), Align2::LEFT_CENTER, "ferrotype", FontId::new(17.0, display()), BONE);
        let line = |x: f32, y: f32, h: f32| Rect::from_min_max(pos2(r.left() + x, r.top() + y), pos2(r.right(), r.top() + y + h));
        let row = |rect| egui::UiBuilder::new().max_rect(rect).layout(Layout::left_to_right(Align::Center));
        let bar_open = ui.scope_builder(row(line(120.0, 4.0, 24.0)), |ui| self.menu_bar(ui)).inner;
        ui.scope_builder(row(line(116.0, 29.0, 30.0)), |ui| self.tab_row(ui));
        if bar_open {
            // While a menu is open the page under it holds still: the click that closes the menu must not also land
            // on the photo (and heal a spot there), and arrow keys must not move the slider the pointer is on.
            let page = ui.ctx().content_rect().with_min_y(TOP_H);
            egui::Area::new(egui::Id::unique("menu_shield")).order(egui::Order::Middle).fixed_pos(page.min).show(ui.ctx(), |ui| {
                ui.allocate_exact_size(page.size(), Sense::click_and_drag());
            });
        }
    }

    /// The menus, and the status at the end of their line. Returns whether a menu is open.
    fn menu_bar(&mut self, ui: &mut Ui) -> bool {
        let mut open = false;
        MenuBar::new().ui(ui, |ui| {
            ui.spacing_mut().item_spacing.x = 0.0;
            ui.spacing_mut().button_padding = vec2(8.0, 0.0);
            for (i, name) in BAR.into_iter().enumerate() {
                let b = egui::Button::new(RichText::new(name).size(12.5)).min_size(vec2(0.0, 24.0));
                open |= self.menu_button(ui, b, || {
                    let on = self.targets();
                    (std::mem::take(&mut self.bar(&on)[i]), on)
                });
            }
            // The status shows in every tab: batch prints, contact sheets, merges and renames start in Library and
            // Cull, and their progress and errors went unseen there. Errors stand out.
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let name = if self.browsing() { String::new() } else { self.current.as_deref().map(file_name).unwrap_or_default() };
                let line = [name, self.status.clone()].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" · ");
                let err = status_is_error(&self.status);
                let text = RichText::new(&line).monospace().size(11.5).color(if err { WARN } else { TEXT2 });
                ui.add(egui::Label::new(text).truncate()).on_hover_text(line);
            });
        });
        open
    }

    /// The tabs, search, and the buttons used every day.
    fn tab_row(&mut self, ui: &mut Ui) {
        ui.spacing_mut().item_spacing.x = 2.0;
        for m in [Module::Library, Module::Scan, Module::Cull, Module::Develop, Module::Negative] {
            if tab(ui, &self.label(Cmd::Go(m), &[]), self.module == m).clicked() {
                self.go(ui.ctx(), m);
            }
        }
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = 10.0;
            // Every tab keeps the same slots (Print, Open roll, Import, search), so nothing moves when you switch.
            let browse = self.browsing();
            // The count and the reason are asked for together, so the lists they come from are looked at once.
            let ((label, can), why) = self.still(|| {
                let button = if browse { let n = self.print_count(); (format!("Print {n}…"), n > 0) } else { ("Print…".into(), self.photo.is_some()) };
                (button, self.why(Cmd::Print, &[]).unwrap_or_default())
            });
            let tip = if browse { "Print the selected frames, or every frame shown, to files (JPEG, TIFF or PNG). Rejects are left out" } else { "Print this frame to a file (JPEG, TIFF or PNG). It doesn't send anything to a printer" };
            let mut run = None;
            if primary(ui, &label, can).on_hover_text(format!("{tip} ({})", self.key_text(Cmd::Print, &[]))).on_disabled_hover_text(why).clicked() {
                run = Some(Cmd::Print);
            }
            // In every view, so a new roll is always one click away.
            if ui.add(egui::Button::new("Open roll…").min_size(vec2(0.0, 28.0))).on_hover_text(format!("Open a folder of frames ({})", self.key_text(Cmd::OpenRoll, &[]))).clicked() {
                run = Some(Cmd::OpenRoll);
            }
            if ui.add_enabled(!self.import_busy, egui::Button::new(if self.import_busy { "Importing…" } else { "Import…" }).min_size(vec2(0.0, 28.0)))
                .on_hover_text(format!("Copy photos from a memory card or camera into dated folders ({})", self.key_text(Cmd::Import, &[]))).clicked()
            {
                run = Some(Cmd::Import);
            }
            // Search is in every tab; typing outside Library and Cull takes you to the Library's results.
            let q = ui.add(egui::TextEdit::singleline(&mut self.lib_query).hint_text("Search keywords, camera, iso>1600").desired_width(ui.available_width().min(270.0) - 30.0).margin(vec2(10.0, 6.0)))
                .on_hover_text("Words match the name, keywords, camera, lens, date, roll and film notes. Put a minus in front to leave a word out (-word). You can also use iso>1600, focal<35, f<2.8, stars>=3, date:2026-05 and \"two words\".");
            if std::mem::take(&mut self.menu.find) {
                q.request_focus();
                // What was searched for before is selected, so a new search replaces it.
                if let Some(mut st) = egui::text_edit::TextEditState::load(ui.ctx(), q.id) {
                    st.cursor.set_char_range(Some(egui::text_selection::CCursorRange::select_all_str(&self.lib_query)));
                    st.store(ui.ctx(), q.id);
                }
            }
            if q.changed() && !browse {
                self.go(ui.ctx(), Module::Library);
            }
            self.ensure_search();
            if let Some(c) = run {
                let on = self.targets();
                self.run(ui.ctx(), c, on);
            }
        });
    }

    // ---------- what commands act on ----------

    /// Library or Cull: looking through frames rather than editing one.
    pub(super) fn browsing(&self) -> bool {
        matches!(self.module, Module::Library | Module::Cull)
    }

    /// Scan's Roll sheet, which has a selection of its own.
    fn on_sheet(&self) -> bool {
        self.module == Module::Scan && self.scan.page == 2
    }

    /// The frames selected in the Library, in the order shown: several, or the one. Frames the filters hide aren't
    /// counted: what can't be seen isn't changed.
    pub(super) fn selection(&self) -> Vec<PathBuf> {
        if self.lib_multi.len() < 2 && self.lib_sel.is_none() {
            return vec![];
        }
        // A set: Select all on a big roll would otherwise compare every frame with every other, each time it's drawn.
        let on: std::collections::HashSet<&PathBuf> = if self.lib_multi.len() >= 2 { self.lib_multi.iter().collect() } else { self.lib_sel.iter().collect() };
        self.lib_visible().into_iter().filter(|f| on.contains(f)).collect()
    }

    /// The selection when `f` is one of several selected, else `f` alone.
    fn selection_with(&self, f: &Path) -> Vec<PathBuf> {
        if self.lib_multi.len() >= 2 && self.lib_multi.iter().any(|m| m == f) { self.selection() } else { vec![f.to_path_buf()] }
    }

    /// The frames a menu or a key acts on in this tab.
    fn targets(&self) -> Vec<PathBuf> {
        match self.module {
            Module::Library => self.selection(),
            // Past the last frame none is on screen.
            Module::Cull if self.cull.end => vec![],
            Module::Cull => self.lib_sel.iter().cloned().collect(),
            Module::Scan if self.scan.page == 2 => {
                let on: std::collections::HashSet<&PathBuf> = self.scan.sel.iter().collect();
                self.files.iter().filter(|f| on.contains(f)).cloned().collect()
            }
            // The Scanner page shows the scanner, not the open photo.
            Module::Scan if self.scan.page == 3 => vec![],
            _ => self.current.iter().cloned().collect(),
        }
    }

    /// The frames selected, when there are several, else every frame shown: what contact sheets, galleries and
    /// geotagging work on.
    pub(super) fn selected_or_shown(&self) -> Vec<PathBuf> {
        if self.lib_multi.len() >= 2 && self.module == Module::Library { self.selection() } else { self.cull_listed().unwrap_or_else(|| self.lib_visible()) }
    }

    /// How many of these frames Print would print.
    fn not_rejects(&self, on: &[PathBuf]) -> usize {
        on.iter().filter(|f| self.meta.get(*f).is_none_or(|m| m.flag >= 0)).count()
    }

    fn reject_count(&self) -> usize {
        self.counts().rejects
    }

    /// The collection shown, when it is one filled by hand.
    pub(super) fn open_plain_collection(&self) -> Option<usize> {
        let name = self.collection.as_ref()?;
        self.collections.iter().position(|c| c.name == *name && !c.is_smart())
    }

    /// The settings of a frame as they are now, saved or not.
    fn settings_of(&self, f: &Path) -> Params {
        if self.current.as_deref() == Some(f) { self.params.clone() } else { params_for(f) }
    }

    // ---------- running them ----------

    /// Switch tab. The editing views open the frame picked in Library or Cull.
    pub(super) fn go(&mut self, ctx: &egui::Context, m: Module) {
        self.module = m;
        self.tool = Tool::None;
        if matches!(m, Module::Develop | Module::Negative | Module::Scan)
            && let Some(f) = self.lib_sel.clone()
            && self.current.as_ref() != Some(&f)
        {
            self.select(ctx, f);
        }
        self.convert_if_negative();
    }

    /// Run a command on these frames, or say why it can't.
    fn run(&mut self, ctx: &egui::Context, c: Cmd, on: Vec<PathBuf>) {
        if matches!(c, Cmd::Undo | Cmd::Redo) {
            return self.undo_or_redo(c == Cmd::Undo);
        }
        if let Some(why) = self.why(c, &on) {
            self.status = why.into();
            return;
        }
        // What can't be undone asks first, and so does what is easy to do by accident to a whole roll.
        let (title, text, verb) = match c {
            Cmd::MoveRejects => {
                let n = self.reject_count();
                (format!("Move {}?", plural(n, "reject", "rejects")), "They go into a _rejects folder inside this roll's folder, with their settings. Nothing is deleted, but they leave the roll.".to_string(), format!("Move {n}"))
            }
            Cmd::VirtualCopy if on.len() > 20 => (format!("Make {} virtual copies?", on.len()), "Each is a second set of edits for the same photo. The photo files aren't copied.".into(), format!("Make {}", on.len())),
            Cmd::RemoveCopy if on.len() > 1 => (format!("Remove {}?", plural(on.len(), "virtual copy", "virtual copies")), "The edits made on them are lost. The photos themselves stay as they are.".into(), "Remove".into()),
            Cmd::RemoveCopy => ("Remove this virtual copy?".into(), "The edits made on it are lost. The photo itself stays as it is.".into(), "Remove".into()),
            Cmd::DeleteCollection(i) => {
                let Some(c) = self.collections.get(i) else { return };
                (format!("Delete {}?", c.name), "Only the collection goes. The photos and their edits stay where they are.".into(), "Delete".into())
            }
            _ => return self.run_now(ctx, c, on),
        };
        self.menu.ask = Some(Ask { title, text, verb, cmd: c, on });
    }

    fn run_now(&mut self, ctx: &egui::Context, c: Cmd, on: Vec<PathBuf>) {
        let sole = on.first().cloned();
        // From another tab a tool opens the frame in Develop, as Lightroom's keys do.
        let edit = |app: &mut App, t: Tool| {
            if app.module != Module::Develop {
                app.go(ctx, Module::Develop);
            }
            app.use_tool(t);
        };
        match c {
            Cmd::OpenRoll => {
                if let Some(d) = rfd::FileDialog::new().pick_folder() {
                    self.open_roll(ctx, &d);
                }
            }
            Cmd::Recent(i) => {
                let Some(d) = self.lib.prefs.recent.get(i).cloned() else { return };
                if d.is_dir() {
                    self.open_roll(ctx, &d);
                } else {
                    self.status = format!("Can't find {}. It may have been moved, or its drive isn't connected", d.display());
                }
            }
            Cmd::ForgetRecent => {
                self.lib.prefs.recent.clear();
                self.lib.prefs.save();
            }
            Cmd::Import => self.open_import(),
            Cmd::Print => self.open_print(),
            Cmd::PrintAgain => self.print_again(ctx),
            Cmd::PrintThese => {
                let open = !self.browsing() && on.first() == self.current.as_ref() && self.photo.is_some();
                self.export_sel = if open { vec![] } else { on };
                self.export_dialog = Some(!open);
            }
            Cmd::EditIn(i) => if let Some(f) = sole {
                let e = self.editors.get(i).cloned();
                self.edit_in(ctx, f, e);
            }
            Cmd::EditOther => if let Some(f) = sole { self.edit_in(ctx, f, None) }
            Cmd::ContactSheet => self.make_contact_sheet(),
            Cmd::Gallery => self.make_gallery(ctx),
            Cmd::Rename => if self.ready_to_move() {
                self.rename_dlg = Some(RenameDlg { files: on, pattern: String::new(), roll: self.export.roll.clone(), preview: vec![], previewed: Default::default() });
            }
            Cmd::UndoRename => {
                let Some(d) = self.folder.clone() else { return };
                if !self.ready_to_move() {
                    return;
                }
                self.status = match crate::rename::undo(&d) {
                    Ok(moved) => {
                        // The names are kept as full paths; a folder opened as `.` knows its photos by shorter ones.
                        let full = std::path::absolute(&d).unwrap_or(d.clone());
                        let here = |p: PathBuf| if p.parent() == Some(full.as_path()) { d.join(p.file_name().unwrap_or_default()) } else { p };
                        let moved: Vec<_> = moved.into_iter().map(|(a, b)| (here(a), here(b))).collect();
                        self.photos_renamed(ctx, &moved);
                        "The old names are back".into()
                    }
                    Err(e) => format!("Could not undo: {e}"),
                };
            }
            Cmd::Folder => {
                let f = sole.or_else(|| self.folder.clone());
                if let Some(Err(e)) = f.map(|f| show_in_folder(&f)) {
                    self.status = format!("Could not open the folder: {e}");
                }
            }
            Cmd::Quit => ctx.send_viewport_cmd(egui::ViewportCommand::Close),
            Cmd::Undo | Cmd::Redo => self.undo_or_redo(c == Cmd::Undo),
            Cmd::Copy => {
                // The frame last clicked, when several are selected.
                let Some(f) = self.lib_sel.clone().filter(|f| on.contains(f)).or(sole) else { return };
                let p = self.settings_of(&f);
                // Also as text on the clipboard, so the next Ctrl/Cmd+V comes through as a paste (and settings can
                // go from one Ferrotype window to another).
                if let Ok(t) = serde_json::to_string(&p) {
                    ctx.copy_text(t);
                }
                self.copied = Some(p);
                self.status = format!("Copied the settings of {}", file_name(&f));
            }
            Cmd::Paste => {
                self.menu.paste_on = on;
                self.paste_settings();
            }
            Cmd::PasteSome => {
                self.menu.paste_on = on;
                self.paste_dlg = Some(false);
            }
            Cmd::PastePrevious => self.paste_previous(),
            Cmd::Sync => self.paste_dlg = Some(true),
            Cmd::Reset if self.is_open(&on) => self.reset_settings(),
            Cmd::Reset => self.change("reset", "Reset", on, |f, p| copying::reset(p, Params::for_file(f))),
            Cmd::All => {
                if self.on_sheet() {
                    self.scan.sel = self.files.clone();
                } else {
                    self.select_all();
                }
                self.status = format!("{} selected", frames(self.targets().len()));
            }
            Cmd::Nothing => {
                if self.on_sheet() {
                    self.scan.sel.clear();
                } else {
                    self.select_one();
                }
                self.status.clear();
            }
            Cmd::Find => {
                ctx.memory_mut(|m| m.stop_text_input());
                self.menu.find = true;
            }
            Cmd::Settings => self.settings_open = true,
            Cmd::OpenDevelop => {
                self.lib_sel = self.lib_sel.clone().filter(|f| on.contains(f)).or(sole);
                self.go(ctx, Module::Develop);
            }
            Cmd::OpenNegative => {
                let Some(f) = self.lib_sel.clone().filter(|f| on.contains(f)).or(sole) else { return };
                if self.current.as_ref() != Some(&f) {
                    self.module = Module::Negative;
                    self.select(ctx, f);
                }
                self.module = Module::Negative;
                self.tool = Tool::None;
                self.auto_negative();
            }
            Cmd::Rate(r) => self.mark(on, Some(r), None, None),
            Cmd::Flag(f) => self.mark(on, None, Some(f), None),
            Cmd::Label(l) => self.mark(on, None, None, Some(l)),
            Cmd::Rotate(cw) => self.change("rotation", "Rotated", on, move |_, p| {
                let mut p = p.clone();
                p.rotate(cw);
                p
            }),
            Cmd::Flip(v) => self.flip(v),
            Cmd::SavePreset => self.open_save_preset(),
            Cmd::Snapshot => self.add_snapshot(),
            Cmd::VirtualCopy => {
                let mut made = vec![];
                for f in &on {
                    made.extend(self.virtual_copy(f, &self.settings_of(f)));
                }
                self.status = match made.as_slice() { [] => "Could not make a virtual copy: the folder can't be written to".into(), [c] => format!("Made {}", file_name(c)), v => format!("Made {} virtual copies", v.len()) };
                if let Some(c) = made.last() {
                    self.lib_sel = Some(c.clone());
                    self.lib_multi.clear();
                }
            }
            Cmd::RemoveCopy => {
                for f in &on {
                    self.remove_copy(f);
                }
                self.lib_multi.clear();
                // Its photo is next to it: stay there.
                self.lib_sel = on.first().and_then(|f| load::copy_of(f)).filter(|o| self.files.contains(o)).or(self.lib_sel.take());
                self.status = format!("Removed {}", plural(on.len(), "virtual copy", "virtual copies"));
            }
            Cmd::AddTo(i) => self.add_to_collection(i, on),
            Cmd::AddSelected(i) => {
                let on = self.selection();
                self.add_to_collection(i, on);
            }
            Cmd::NewCollection => {
                // Its name is typed in the Library's list.
                self.module = Module::Library;
                self.menu.bare = false;
                self.new_coll = Some((String::new(), on));
            }
            Cmd::TakeOut => self.remove_from_collection(&on),
            Cmd::Geotag => {
                let mut files = self.selected_or_shown();
                // A stack's hidden frames were taken at the same place: place them too.
                let hidden: Vec<PathBuf> = files.iter().filter(|_| self.stack_bursts).filter_map(|f| self.burst_of.get(f)).flat_map(|k| self.bursts[*k].iter().cloned()).collect();
                files.extend(hidden);
                files.sort();
                files.dedup();
                self.start_geotag(ctx, files);
            }
            Cmd::Go(m) => self.go(ctx, m),
            Cmd::Show(v) => {
                self.view = if self.view == v { View::After } else { v };
            }
            Cmd::Zoom => self.toggle_zoom([0.5, 0.5]),
            Cmd::ZoomIn => self.zoom_step(true),
            Cmd::ZoomOut => self.zoom_step(false),
            Cmd::ZoomFit => self.zoom_fit(),
            Cmd::ZoomFill => self.zoom_fill(),
            Cmd::Sort(s) => self.sort_by(s, false),
            Cmd::SortTurn => self.sort_by(self.lib.prefs.sort, !self.lib.prefs.reversed),
            Cmd::ClearFilters => self.clear_filters(),
            Cmd::Tree => match self.tree_of().cloned() {
                Some(d) => {
                    self.status.clear();
                    self.open_path(ctx, &d);
                }
                None => self.open_tree(ctx),
            },
            Cmd::Clipping => self.clip_view = !self.clip_view,
            Cmd::Scope(k) => self.scope = k,
            Cmd::Compare | Cmd::FocusCheck => {
                let here = self.module == Module::Cull;
                let v = if c == Cmd::Compare { &mut self.cull.compare } else { &mut self.cull.focus };
                *v = !here || !*v;
                self.module = Module::Cull;
            }
            Cmd::StackBursts => {
                self.stack_bursts = !self.stack_bursts;
                if !self.browsing() {
                    self.go(ctx, Module::Library);
                }
            }
            Cmd::OpenStack => if let Some(f) = sole { self.toggle_stack(&f) },
            Cmd::Next | Cmd::Prev => {
                let d = if c == Cmd::Next { 1 } else { -1 };
                if self.browsing() {
                    self.lib_multi.clear();
                    self.step_selection(d);
                } else {
                    self.step(ctx, d);
                }
            }
            Cmd::Panels => {
                self.menu.bare = !self.menu.bare;
                self.status = if self.menu.bare { format!("Panels hidden. {} or Esc brings them back", self.key_text(Cmd::Panels, &[])) } else { String::new() };
            }
            Cmd::FullScreen => {
                let on = ctx.input(|i| i.viewport().fullscreen == Some(true));
                ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(!on));
            }
            Cmd::Crop => edit(self, Tool::Crop),
            Cmd::CropPicture => self.crop_to_picture(),
            Cmd::ShowMask => self.toggle_mask_overlay(),
            Cmd::Heal => edit(self, Tool::Heal),
            Cmd::Target => edit(self, Tool::Target),
            Cmd::Sample => edit(self, Tool::Sample),
            Cmd::Mask(d) => {
                // Another kind of mask switches to it; the same one again puts the tool away.
                if self.tool == Tool::Mask && self.mask_ui.draw != d {
                    self.tool = Tool::None;
                }
                self.mask_ui.draw = d;
                edit(self, Tool::Mask);
            }
            Cmd::PickWb => {
                if self.browsing() {
                    self.go(ctx, Module::Develop);
                }
                let on = !self.picking_wb;
                self.set_tool(Tool::None);
                self.picking_wb = on;
            }
            Cmd::FindDust => {
                if self.browsing() {
                    self.go(ctx, Module::Develop);
                }
                if self.photo.is_some() { self.find_dust() } else { self.status = "The frame is still opening. Try again in a moment".into() }
            }
            Cmd::CropGuide => self.crop_guide = (self.crop_guide + 1) % CROP_GUIDES.len(),
            Cmd::CropTurn => self.turn_crop(),
            Cmd::Hdr => self.merge_hdr(ctx, Some(vec![sorted(on)])),
            Cmd::HdrFind => self.merge_hdr(ctx, None),
            Cmd::Pano(p) => self.merge_pano(ctx, sorted(on), p),
            Cmd::PanoWarp => self.pano_warp = !self.pano_warp,
            Cmd::FocusStack => self.focus_stack(ctx, sorted(on)),
            Cmd::PickSharpest => self.pick_sharpest(ctx),
            Cmd::MoveRejects => self.move_rejects(ctx),
            Cmd::OpenCollection(i) => self.open_collection(i),
            Cmd::RenameCollection(i) => self.menu.rename = self.collections.get(i).map(|c| (i, c.name.clone())),
            Cmd::DeleteCollection(i) => {
                let c = self.collections.remove(i);
                if self.collection.as_ref() == Some(&c.name) {
                    self.leave_collection(ctx);
                }
                self.status = format!("Deleted the collection {}", c.name);
                self.save_collections();
            }
            Cmd::Keys => self.keys_open = true,
            Cmd::Source => ctx.open_url(egui::OpenUrl::new_tab(SOURCE)),
            Cmd::About => self.menu.about = true,
        }
    }

    /// Open a folder, wherever it was chosen.
    pub(super) fn open_roll(&mut self, ctx: &egui::Context, d: &Path) {
        self.commit();
        self.status.clear();
        self.open_path(ctx, d);
        // Develop would go on showing a frame of the roll before.
        if matches!(self.module, Module::Develop | Module::Negative) {
            self.go(ctx, Module::Library);
        }
    }

    fn add_to_collection(&mut self, i: usize, on: Vec<PathBuf>) {
        let Some(c) = self.collections.get_mut(i).filter(|c| !c.is_smart()) else { return };
        let before = c.files.len();
        let has: std::collections::HashSet<PathBuf> = c.files.iter().cloned().collect();
        c.files.extend(on.into_iter().filter(|f| !has.contains(f)));
        self.status = match c.files.len() - before { 0 => format!("Already in {}", c.name), n => format!("Added {} to {}", frames(n), c.name) };
        self.save_collections();
    }

    /// Paste the copied settings (the chosen groups) onto the frames it was chosen for: the Library selection, the
    /// frame in Cull, the one right-clicked, or the open photo.
    pub(super) fn paste_settings(&mut self) {
        let Some(c) = self.copied.clone() else { return };
        let groups = self.paste_groups.clone();
        let on = self.paste_targets();
        self.menu.paste_on.clear();
        if self.is_open(&on) {
            self.applied = None;
            self.name_step("Paste settings");
        }
        self.change(PASTE, "Pasted settings to", on, move |f, p| copying::with_own_marks(f, p, p.with_parts_of(&c, &groups)));
    }

    /// The frames Paste is for.
    pub(super) fn paste_targets(&self) -> Vec<PathBuf> {
        if self.menu.paste_on.is_empty() { self.targets() } else { self.menu.paste_on.clone() }
    }

    /// Whether `on` is just the photo open for editing: changed on screen, as a step of its own history.
    fn is_open(&self, on: &[PathBuf]) -> bool {
        !self.browsing() && matches!(on, [one] if Some(one) == self.current.as_ref())
    }

    /// New stars, flag or colour label for these frames, as one undo step. A label they all have already is taken
    /// off, as in Lightroom.
    pub(super) fn mark(&mut self, on: Vec<PathBuf>, stars: Option<u8>, flag: Option<i8>, label: Option<u8>) {
        let n = on.len();
        let what = match (stars, flag, label) {
            (Some(r), ..) => self.label(Cmd::Rate(r), &[]),
            (_, Some(f), _) => match f { 1 => "Picked".into(), -1 => "Rejected".into(), _ => "Flag cleared".into() },
            (.., Some(l)) if on.iter().all(|f| self.meta.get(f).is_some_and(|m| m.label == l)) => "Label cleared".into(),
            (.., l) => format!("{} label", self.label(Cmd::Label(l.unwrap_or(0)), &[])),
        };
        if let [f] = on.as_slice() {
            self.status = what;
            self.rate(f, stars, flag, label);
            return;
        }
        let label = label.map(|l| if what == "Label cleared" { 0 } else { l });
        for f in &on {
            self.show_marks(f, stars, flag, label);
        }
        self.batch(Some(if stars.is_some() { "stars" } else if flag.is_some() { "flags" } else { "labels" }), format!("{what} on {}", frames(n)), on, Arc::new(move |_, p| {
            Params { rating: stars.unwrap_or(p.rating), flag: flag.unwrap_or(p.flag), label: label.unwrap_or(p.label), ..p.clone() }
        }));
    }

    /// Show new marks on a frame's thumbnail straight away; the file follows.
    pub(super) fn show_marks(&mut self, f: &Path, stars: Option<u8>, flag: Option<i8>, label: Option<u8>) {
        // A frame whose thumbnail hasn't come in yet has no marks to change here: they arrive with it.
        if let Some(m) = self.meta.get_mut(f) {
            (m.rating, m.flag, m.label) = (stars.unwrap_or(m.rating), flag.unwrap_or(m.flag), label.unwrap_or(m.label));
        }
        if let (Some(r), Some(e)) = (stars, self.search.get_mut(f)) {
            e.rating = r;
        }
    }

    /// Change the settings of these frames: the open photo in place, others in their files.
    fn change(&mut self, undo: &'static str, verb: &str, on: Vec<PathBuf>, f: impl Fn(&Path, &Params) -> Params + Send + Sync + 'static) {
        if self.is_open(&on) {
            self.params = f(&on[0], &self.params);
            return;
        }
        let say = format!("{verb} {}", if let [one] = on.as_slice() { file_name(one) } else { frames(on.len()) });
        self.batch(Some(undo), say, on, Arc::new(f));
    }

    /// Change the saved settings of `files` on the jobs thread: a cloud or network folder of a thousand frames is
    /// thousands of slow file operations. The open photo among them is changed on screen too, when the result arrives.
    pub(super) fn batch(&mut self, undo: Option<&'static str>, say: String, files: Vec<PathBuf>, change: Change) {
        self.batch_saying(undo, Box::new(move |_| say.clone()), files, change);
    }

    pub(super) fn batch_saying(&mut self, undo: Option<&'static str>, say: Say, files: Vec<PathBuf>, change: Change) {
        self.commit();
        self.menu.running += 1;
        self.menu.unlisted += undo.is_some() as usize;
        self.menu.roll_running += (undo == Some(roll_apply::ROLL)) as usize;
        if files.len() > 50 {
            self.status = format!("Changing {} frames…", files.len());
        }
        let (tx, ctx, opened) = (self.tx.clone(), self.menu.ctx.clone(), self.opened());
        let _ = self.menu.jobs.send(Box::new(move || {
            let _job = crate::saver::job("Changing frames");
            let mut b = Batch { done: vec![], same: 0, failed: vec![], opened, change, undo, say };
            for f in files {
                // "Stop and quit": what is done stays.
                if crate::saver::stopping() {
                    break;
                }
                // One frame that can't be changed or saved doesn't end the rest.
                let r = caught(|| crate::saver::change(&f, |was| {
                    // Moved away since: its edits must not be written beside nothing.
                    if !load::copy_of(&f).unwrap_or_else(|| f.clone()).exists() {
                        return Err("the file isn't there any more".into());
                    }
                    Ok((b.change)(&f, was))
                }));
                match r {
                    Ok((was, now)) if now == was => b.same += 1,
                    Ok((was, now)) => b.done.push((f, was, now)),
                    Err(e) => {
                        let is = params_for(&f);
                        b.failed.push((f, is, e));
                    }
                }
            }
            let _ = tx.send(Msg::Synced(Box::new(b)));
            if let Some(c) = ctx {
                c.request_repaint();
            }
        }));
    }

    /// Wait until every batch has written its files. False when one is still at it after half a minute.
    pub(super) fn finish_jobs(&self) -> bool {
        let (tx, rx) = mpsc::channel();
        self.menu.jobs.send(Box::new(move || { let _ = tx.send(()); })).is_err() || rx.recv_timeout(std::time::Duration::from_secs(30)).is_ok()
    }

    /// Before files move: everything typed and every change under way is saved, so it goes with them. Says so and
    /// returns false when that can't be.
    pub(super) fn ready_to_move(&mut self) -> bool {
        self.flush_info();
        self.commit();
        let ready = self.finish_batches();
        if !ready {
            self.status = "Frames are still being changed. Try again when that is done".into();
        }
        ready
    }

    /// How many photos were opened so far: the same number later means the same photo is still open.
    fn opened(&self) -> usize {
        self.load_gen.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// Wait for the batches, and take in what they did.
    pub(super) fn finish_batches(&mut self) -> bool {
        let done = self.finish_jobs();
        for m in self.rx.try_iter().collect::<Vec<_>>() {
            match m {
                Msg::Synced(b) => self.batch_done(*b),
                m => { let _ = self.tx.send(m); }
            }
        }
        done
    }

    /// A batch finished.
    pub(super) fn batch_done(&mut self, b: Batch) {
        self.menu.running = self.menu.running.saturating_sub(1);
        self.menu.unlisted = self.menu.unlisted.saturating_sub(b.undo.is_some() as usize);
        self.menu.roll_running = self.menu.roll_running.saturating_sub((b.undo == Some(roll_apply::ROLL)) as usize);
        let said = (b.say)(b.done.len());
        self.status = match b.failed.first() {
            None => said.clone(),
            Some((f, _, e)) => format!("Could not change {} of {}. First: {}: {e}", b.failed.len(), frames(b.failed.len() + b.done.len() + b.same), file_name(f)),
        };
        // A frame opened while it ran: its file may hold the change without the edits made on screen since, or the
        // reverse. Applying the change to what's on screen keeps both.
        if let Some(cur) = self.current.clone()
            && let Some((_, was, now)) = b.done.iter().find(|(p, ..)| *p == cur)
            // Opened since, with the change already in its file: turning it again would turn it twice.
            && (b.opened == self.opened() || !has_change(&self.params, was, now) && self.history.first().is_none_or(|h| !has_change(h, was, now)))
        {
            let after = (b.change)(&cur, &self.params);
            self.take_marks(&self.params.clone(), &after);
            // Undone or done again: a step along its history when that is where it leads, or Undo in Develop would
            // bring back what was just taken back.
            let step = [self.hist_pos.checked_sub(1), Some(self.hist_pos + 1)].into_iter().flatten().find(|i| b.undo.is_none() && self.history.get(*i) == Some(&after));
            if self.params == after {
                self.save();
            } else if let Some(i) = step {
                let said = self.status.clone();
                self.goto_history(i);
                self.status = said;
            } else {
                self.params = after;
                if matches!(b.undo, Some(SYNC | PASTE)) {
                    self.applied = None;
                    self.name_step(if b.undo == Some(SYNC) { "Sync settings" } else { "Paste settings" });
                }
                self.commit();
            }
        }
        self.marks_saved(&b.done);
        for (p, was, _) in &b.failed {
            if let Some(m) = self.meta.get_mut(p) {
                *m = Meta::of(was);
            }
        }
        // While another batch is waiting its marks are already on screen, and newer than this one's copy of the file.
        // (Move rejects reads this list.)
        let last = self.menu.running == 0;
        if last {
            self.meta.extend(self.menu.late.drain());
        }
        for (p, was, now) in &b.done {
            if self.current.as_ref() == Some(p) {
                self.scan.note_frame(p, &self.params);
                continue;
            }
            self.scan.note_frame(p, now);
            self.scan.frame_changed(p, now);
            let m = Meta::of(now);
            if !last && (self.menu.late.contains_key(p) || !self.meta.contains_key(p)) {
                self.menu.late.insert(p.clone(), m);
            }
            let e = self.meta.entry(p.clone()).or_insert(m);
            if last { *e = m } else { (e.edited, e.neg) = (m.edited, m.neg) }
            if looks_differ(was, now) {
                // Drawn again from the new settings when next in view.
                self.thumbs.remove(p);
                self.thumb_pending.remove(p);
                self.cull.forget_look(p);
            }
        }
        // One edited and left while it ran was saved as it was on screen, without the change.
        for p in std::mem::take(&mut self.menu.saved) {
            if self.current.as_ref() != Some(&p)
                && let Some((_, was, now)) = b.done.iter().find(|d| d.0 == p)
            {
                let is = params_for(&p);
                let changed = take_back(&is, now, was).0;
                if changed != is {
                    crate::saver::save(&p, &changed);
                }
                self.meta.insert(p.clone(), Meta::of(&changed));
            }
            if !last {
                self.menu.saved.push(p); // the next one may need it too
            }
        }
        if let Some(what) = b.undo && !b.done.is_empty() {
            self.add_step(what, b.done);
            if let Some(s) = self.menu.steps.last_mut() {
                s.said = said;
            }
        }
    }

    // ---------- undo while browsing ----------

    fn history_at(&self) -> (Option<PathBuf>, usize) {
        (self.current.clone(), self.hist_pos)
    }

    /// The open photo is edited: a change to other frames undone just before isn't what Redo is about any more.
    pub(super) fn drop_redo(&mut self) {
        if !self.browsing() && self.step_for(false).is_some() {
            self.menu.steps.truncate(self.menu.step_at);
        }
    }

    /// The change to frames that Undo (or Redo) is about, or None when it is about the open photo's edits. While
    /// browsing it is always the frames: it used to undo the last Develop edit of the photo last open, out of sight.
    /// With a photo open, only a change to other frames made since its last edit (Sync, or a frame marked in the
    /// filmstrip): a change to the photo itself is in its own history.
    fn step_for(&self, back: bool) -> Option<usize> {
        // Not for a roll that isn't open now: photos out of sight would change.
        let here = |s: &Step| s.photos.iter().any(|p| self.files.contains(&p.0));
        let at = self.menu.step_at;
        if self.browsing() || self.on_sheet() {
            // Changes to another roll, or to frames moved to _rejects since, are passed over.
            return if back { (0..at).rev().find(|i| here(&self.menu.steps[*i])) } else { (at..self.menu.steps.len()).find(|i| here(&self.menu.steps[*i])) };
        }
        let i = if back { at.checked_sub(1)? } else { at };
        let s = self.menu.steps.get(i)?;
        (s.at == self.history_at() && !s.photos.iter().any(|p| Some(&p.0) == self.current.as_ref()) && here(s)).then_some(i)
    }

    pub(super) fn add_step(&mut self, what: &'static str, photos: Vec<(PathBuf, Params, Params)>) {
        self.menu.steps.truncate(self.menu.step_at);
        self.menu.steps.push(Step { what, photos, at: self.history_at(), said: String::new() });
        while self.menu.steps.len() > 1 && self.menu.steps.iter().map(|s| s.photos.len()).sum::<usize>() > UNDO_PHOTOS {
            self.menu.steps.remove(0);
        }
        self.menu.step_at = self.menu.steps.len();
        // Any other change since hides Cull's Undo burst picks.
        self.cull.burst_undo = (what == BURST_PICKS).then(|| self.menu.step_at - 1);
    }

    pub(super) fn batch_running(&self) -> bool {
        self.menu.running > 0
    }

    /// Whether frames are being changed from the panels that change the whole roll.
    pub(super) fn roll_running(&self) -> bool {
        self.menu.roll_running > 0
    }

    /// The Sync or paste onto other photos that Undo would take back now: the step, and what was done.
    pub(super) fn last_sync(&self) -> Option<(usize, String)> {
        let i = self.step_for(true).filter(|_| !self.browsing())?;
        let s = &self.menu.steps[i];
        matches!(s.what, SYNC | PASTE).then(|| (i, s.said.clone()))
    }

    /// The last change to frames, when that was to this roll as a whole: what was done, and the step to undo. No
    /// step when it was just taken back.
    pub(super) fn last_roll_change(&self) -> Option<(String, Option<usize>)> {
        let at = self.menu.step_at;
        let of = |i: usize| self.menu.steps.get(i).filter(|s| s.what == roll_apply::ROLL && s.photos.first().is_some_and(|p| self.files.contains(&p.0)));
        if let Some(s) = of(at) {
            return Some((format!("Put {} back as before", frames(s.photos.len())), None));
        }
        let i = at.checked_sub(1)?;
        of(i).map(|s| (s.said.clone(), Some(i)))
    }

    /// Run a command from a button in a panel: the same as choosing it in a menu.
    pub(super) fn choose(&self, c: Cmd) {
        *self.menu.chosen.borrow_mut() = Some((c, self.targets()));
        if let Some(ctx) = &self.menu.ctx {
            ctx.request_repaint();
        }
    }

    /// Files were renamed: the undo steps and the collections find them under their new names. (The collections file
    /// was updated with the rename; the list in memory wasn't, and its next save put the old names back.)
    pub(super) fn names_moved(&mut self, moved: &[(PathBuf, PathBuf)]) {
        let steps = self.menu.steps.iter_mut().flat_map(|s| &mut s.photos).map(|p| &mut p.0);
        for f in steps.chain(self.past.iter_mut().map(|h| &mut h.photo)).chain(self.collections.iter_mut().flat_map(|c| &mut c.files)) {
            if let Some(new) = crate::rename::moved_to(moved, f) {
                *f = new;
            }
        }
    }

    /// What Undo (or Redo) would take back, or None when there is nothing.
    fn undo_name(&self, back: bool) -> Option<String> {
        if let Some(i) = self.step_for(back) {
            let s = &self.menu.steps[i];
            return Some(format!("{} ({})", s.what, if let [(f, ..)] = s.photos.as_slice() { file_name(f) } else { frames(s.photos.len()) }));
        }
        self.current.as_ref().filter(|_| !self.browsing())?;
        let i = if back { self.hist_pos } else { self.hist_pos + 1 };
        let what = self.steps.get(i).filter(|_| i > 0)?.name.clone();
        // "Undo exposure", but "Undo AI denoise".
        let mut it = what.chars();
        Some(match (it.next(), it.next()) { (Some(x), Some(y)) if y.is_lowercase() => x.to_lowercase().to_string() + &what[x.len_utf8()..], _ => what })
    }

    pub(super) fn undo_or_redo(&mut self, back: bool) {
        // Typed right after a change still being saved: that is the one meant, not the one before it.
        if self.menu.unlisted > 0 {
            self.finish_batches();
        }
        if let Some(why) = self.why(if back { Cmd::Undo } else { Cmd::Redo }, &[]) {
            self.status = why.into();
        } else if let Some(i) = self.step_for(back) {
            self.undo_step(i, back);
        } else {
            self.undo(if back { -1 } else { 1 });
        }
    }

    pub(super) fn undo_step(&mut self, i: usize, back: bool) {
        let at = self.menu.step_at;
        // Those passed over (`step_for`) are of other frames: they can wait on the side they are on.
        let i = match back {
            true if i < at => { self.menu.steps[i..at].rotate_left(1); at - 1 }
            false if i < self.menu.steps.len() => { self.menu.steps[at..=i].rotate_right(1); at }
            _ => return,
        };
        let s = &self.menu.steps[i];
        self.menu.step_at = if back { i } else { i + 1 };
        self.cull.burst_undo = None;
        let n = s.photos.len();
        let what = format!("{} on {}", s.what, frames(n));
        let say = format!("{} {what}", if back { "Undid" } else { "Redid" });
        // From the settings after the change to those before it (or the reverse for Redo).
        let map: std::collections::HashMap<PathBuf, (Params, Params)> = s.photos.iter().map(|(f, was, now)| (f.clone(), if back { (was.clone(), now.clone()) } else { (now.clone(), was.clone()) })).collect();
        for (f, (to, from)) in &map {
            let m = self.meta.get(f).copied().unwrap_or_default();
            let one = |now: u8, from: u8, to: u8| (from != to && now == from).then_some(to);
            let flag = (from.flag != to.flag && m.flag == from.flag).then_some(to.flag);
            self.show_marks(f, one(m.rating, from.rating, to.rating), flag, one(m.label, from.label, to.label));
        }
        if self.browsing() {
            let all: Vec<PathBuf> = map.keys().cloned().collect();
            // Back to the frame it was on, so you see what changed.
            if let [f] = all.as_slice() && self.files.contains(f) {
                self.lib_sel = Some(f.clone());
            }
            self.cull.changed(if back { "Undone" } else { "Redone" }, &all);
        }
        let kept = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let count = kept.clone();
        let say = move |n| match kept.load(std::sync::atomic::Ordering::Relaxed) {
            // The open photo's own Undo got there first.
            0 if n == 0 => format!("Already {} in Develop: {what}", if back { "undone" } else { "redone" }),
            0 => say.clone(),
            k => format!("{say}. {} changed since, so what you set there stays", frames(k)),
        };
        self.batch_saying(None, Box::new(say), map.keys().cloned().collect(), Arc::new(move |f, p| {
            let Some((to, from)) = map.get(f) else { return p.clone() };
            let (q, newer) = take_back(p, to, from);
            count.fetch_add(newer as usize, std::sync::atomic::Ordering::Relaxed);
            q
        }));
    }

    // ---------- keys ----------

    pub(super) fn shortcuts(&mut self, ctx: &egui::Context) {
        if self.menu.ctx.is_none() {
            self.menu.ctx = Some(ctx.clone());
        }
        let chosen = self.menu.chosen.borrow_mut().take();
        if let Some((c, on)) = chosen {
            self.run(ctx, c, on);
        }
        if self.binding.is_some() {
            self.bind_key(ctx);
            return;
        }
        if Popup::is_any_open(ctx) {
            // An open menu or list has the keyboard. Esc closes it and nothing else, and the arrows don't also move
            // the slider or the frame behind it.
            if !ctx.text_edit_focused() {
                if ctx.input(|i| i.key_pressed(Key::Escape)) {
                    Popup::close_all(ctx);
                }
                ctx.input_mut(|i| i.events.retain(|e| !matches!(e, egui::Event::Key { key: Key::Escape | Key::ArrowLeft | Key::ArrowRight | Key::ArrowUp | Key::ArrowDown, .. })));
            }
            return;
        }
        // A dialog covers the page: its keys are its own.
        if ctx.memory(|m| m.top_modal_layer().is_some()) {
            return;
        }
        // The fixed shortcuts. While you type in a field, only the ones a text field has no use for.
        let typing = ctx.egui_wants_keyboard_input();
        let own = |c: &Cmd| matches!(c, Cmd::OpenRoll | Cmd::Import | Cmd::Print | Cmd::PrintAgain | Cmd::Find | Cmd::Settings | Cmd::Quit | Cmd::FullScreen);
        // And the keys you can choose. All in the order they were typed: several can land in one slow frame, and Undo
        // before the mark it was for took back another one.
        let keyed: Vec<((Key, bool), Cmd)> = if typing { vec![] } else { KEYED.iter().filter_map(|(id, c)| Some((self.key_of(id)?, *c))).collect() };
        let mut hit: Vec<Cmd> = ctx.input(|i| i.events.iter().filter_map(|e| match e {
            egui::Event::Key { key, pressed: true, repeat, modifiers: m, .. } => Some(CHORDS.iter().find(|(c, held, k)| {
                k == key && held.matches(m) && !matches!(c, Cmd::Copy | Cmd::Paste)
                    // Held down, a key repeats: only stepping should.
                    && (!repeat || matches!(c, Cmd::Undo | Cmd::Redo | Cmd::Next | Cmd::Prev))
                    // A key of your own (F2, set before it renamed) comes first.
                    && (*held != Held::None || keys::ACTIONS.iter().all(|(id, _)| self.keymap.key(id) != k.name()))
            }).map(|c| c.0).into_iter().chain(keyed.iter().filter(|k| k.0 == (*key, m.shift) && !m.command && !m.alt).map(|k| k.1))),
            _ => None,
        }).flatten().filter(|c| !typing || own(c)).collect());
        if typing {
            for c in hit {
                // A caption half typed is saved before its frame is printed or left.
                ctx.memory_mut(|m| m.stop_text_input());
                let on = self.targets();
                self.run(ctx, c, on);
            }
            return;
        }
        let (esc, enter, help) = ctx.input(|i| (i.key_pressed(Key::Escape), i.key_pressed(Key::Enter), i.events.iter().any(|e| matches!(e, egui::Event::Text(t) if t == "?"))));
        if help && !hit.contains(&Cmd::Keys) {
            hit.push(Cmd::Keys);
        }
        // The windowing layer turns Ctrl/Cmd+C and V into Copy and Paste events, not key presses (and sends Paste
        // only when the clipboard holds text), so both are looked for.
        let (copy, paste) = ctx.input(|i| {
            let plain = Held::Cmd.matches(&i.modifiers);
            (i.events.iter().any(|e| matches!(e, egui::Event::Copy)) || (plain && i.key_pressed(Key::C)),
             i.events.iter().find_map(|e| match e { egui::Event::Paste(t) => Some(Some(t.clone())), egui::Event::PasteImage(_) => Some(None), _ => None }).or_else(|| (plain && i.key_pressed(Key::V)).then_some(None)))
        });
        if copy {
            hit.push(Cmd::Copy);
        }
        if let Some(text) = paste {
            // Settings copied in another window arrive as text.
            if let Some(Ok(mut p)) = text.map(|t| serde_json::from_str::<Params>(&t)) {
                p.sanitize();
                self.copied = Some(p);
            }
            hit.push(Cmd::Paste);
        }
        for c in hit {
            match c {
                // The bare arrow keys: over the photo, as in Lightroom; over the panels they nudge the slider under the
                // mouse. With Ctrl or Cmd they step anywhere.
                Cmd::Next | Cmd::Prev if !self.browsing() && !ctx.input(|i| i.modifiers.command) && (!self.pointer_over_canvas(ctx) || self.tool != Tool::None || self.zoom.is_some()) => continue,
                // The crop's own keys do nothing without it; saying so on every O would be noise.
                Cmd::CropGuide | Cmd::CropTurn if self.tool != Tool::Crop => continue,
                // C and Cull's button go there and back.
                Cmd::Go(Module::Cull) if self.module == Module::Cull => {
                    self.go(ctx, Module::Library);
                    continue;
                }
                _ => {}
            }
            let on = self.targets();
            self.run(ctx, c, on);
        }
        // Esc steps back out of whatever is on: a picker, then a tool, then 1:1 zoom, then hidden panels. The darkroom
        // views handle their own.
        if esc && self.darkroom == 0 {
            if self.picking_wb || self.picking_base || self.picking_greys {
                (self.picking_wb, self.picking_base, self.picking_greys) = (false, false, false);
            } else if self.tool != Tool::None {
                self.tool = Tool::None;
            } else if self.zoom.is_some() {
                self.zoom_fit();
            } else if self.menu.bare {
                self.menu.bare = false;
                self.status.clear();
            }
        }
        // Enter finishes a crop.
        if enter && self.tool == Tool::Crop {
            self.tool = Tool::None;
        }
    }

    /// The pointer is over the photo in Develop or Negative, not over a side panel.
    pub(super) fn pointer_over_canvas(&self, ctx: &egui::Context) -> bool {
        let r = ctx.content_rect();
        let (left, right) = if self.menu.bare { (0.0, 0.0) } else { (260.0, RIGHT_W) };
        ctx.input(|i| i.pointer.hover_pos()).is_some_and(|p| p.x > r.left() + left && p.x < r.right() - right && p.y > r.top() + TOP_H)
    }

    // ---------- the shortcuts dialog ----------

    /// The next key press becomes the shortcut being set.
    fn bind_key(&mut self, ctx: &egui::Context) {
        let Some(id) = self.binding else { return };
        let Some((key, held)) = ctx.input(|i| i.events.iter().find_map(|e| match e {
            egui::Event::Key { key, pressed: true, modifiers, .. } => Some((*key, *modifiers)),
            // Ctrl/Cmd+C, X and V arrive as these.
            egui::Event::Copy | egui::Event::Cut | egui::Event::Paste(_) => Some((Key::C, egui::Modifiers::COMMAND)),
            _ => None,
        })) else { return };
        if key == Key::Escape {
            self.binding = None;
            return;
        }
        // Shift, Ctrl, Alt and Cmd arrive as keys of their own, before the one they are held for.
        if matches!(key, Key::ShiftLeft | Key::ShiftRight | Key::ControlLeft | Key::ControlRight | Key::AltLeft | Key::AltRight | Key::SuperLeft | Key::SuperRight) {
            return;
        }
        if held.command || held.ctrl || held.alt {
            // Still waiting: the next key can be a good one.
            self.menu.keys_note = "Use a key on its own, or with Shift. Ctrl, Cmd and Alt shortcuts are fixed.".into();
            return;
        }
        if let Some(why) = keys::reserved(key, held.shift) {
            self.menu.keys_note = format!("{why}, so it can't be changed. Press another key.");
            return;
        }
        let combo = if matches!(key, Key::Backspace | Key::Delete) { String::new() } else { keys::combo(key, held.shift) };
        let lost = self.keymap.set(id, combo.clone());
        let of = |id: &str| KEYED.iter().find(|k| k.0 == id).map_or(String::new(), |k| self.name(k.1));
        self.menu.keys_note = match (combo.is_empty(), lost) {
            (true, _) => format!("{} has no key now.", of(id)),
            (_, Some(lost)) => format!("{} is now {}. It was {}, which has no key now.", keys::display(&combo), of(id), of(lost)),
            _ => format!("{} is now {}.", keys::display(&combo), of(id)),
        };
        self.menu.keys_before = None;
        self.binding = None;
        self.save_keys();
    }

    fn save_keys(&mut self) {
        if let Err(e) = self.keymap.save() {
            self.menu.keys_note = format!("Could not save the shortcuts: {e}");
        }
    }

    pub(super) fn keys_window(&mut self, ctx: &egui::Context) {
        if !self.keys_open {
            return;
        }
        // Esc while waiting for a key cancels the binding, not the dialog.
        let binding = self.binding.is_some();
        let open = dialog(ctx, "keys", "Keyboard shortcuts", 980.0, |ui| {
            // One size whatever the search leaves, so the field stays where you are typing.
            ui.set_min_height((ctx.content_rect().height() - 140.0).min(740.0));
            ui.horizontal(|ui| {
                ui.add(egui::TextEdit::singleline(&mut self.keys_query).hint_text("Find a shortcut or a key").desired_width(220.0));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if let Some(before) = self.menu.keys_before.take() {
                        // A reset is one click, so taking it back is too.
                        if ui.button("Put my keys back").clicked() {
                            self.keymap = before;
                            self.menu.keys_note = "Your keys are back.".into();
                            self.save_keys();
                        } else {
                            self.menu.keys_before = Some(before);
                        }
                    } else if ui.add_enabled(!self.keymap.is_default(), egui::Button::new("Reset to defaults")).on_disabled_hover_text("Every key is as it came").clicked() {
                        self.menu.keys_before = Some(std::mem::replace(&mut self.keymap, Keymap::defaults()));
                        self.menu.keys_note = "Every key is back to its default.".into();
                        self.binding = None;
                        self.save_keys();
                    }
                    let note = if self.menu.keys_note.is_empty() { "Click a key to change it: then press the new one, Backspace for none, or Esc to leave it." } else { &self.menu.keys_note };
                    let note = egui::Label::new(RichText::new(note).size(11.5).color(if self.menu.keys_note.is_empty() { TEXT2 } else { TEXT })).truncate();
                    ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                        ui.add_space(6.0);
                        ui.add(note);
                    });
                });
            });
            ui.add_space(8.0);
            let q = self.keys_query.trim().to_lowercase();
            let fits = |name: &str, key: &str| q.is_empty() || name.to_lowercase().contains(&q) || key.to_lowercase() == q || (q.len() > 1 && key.to_lowercase().contains(&q));
            // Each group, the column it is in, and its rows: (name, key, id when it can be changed).
            type Line = (String, String, Option<&'static str>);
            let mut groups: Vec<(&str, usize, Vec<Line>)> = vec![];
            for (id, _) in keys::ACTIONS {
                if let Some((_, g)) = keys::GROUPS.iter().find(|(first, _)| first == id) {
                    groups.push((g, (groups.len() > 1) as usize, vec![]));
                }
                let name = KEYED.iter().find(|k| k.0 == *id).map_or(String::new(), |k| self.name(k.1));
                let key = keys::display(self.keymap.key(id));
                if fits(&name, &key) && let Some(g) = groups.last_mut() {
                    g.2.push((name, key, Some(id)));
                }
            }
            let mut fixed: Vec<Line> = vec![];
            for (i, (c, held, key)) in CHORDS.iter().enumerate() {
                let key = held.text(*key, cfg!(target_os = "macos"));
                // A command's second shortcut goes on the same line.
                if i > 0 && CHORDS[i - 1].0 == *c && let Some(l) = fixed.last_mut() {
                    l.1 += &format!(" or {key}");
                } else {
                    fixed.push((self.name(*c), key, None));
                }
            }
            fixed.retain(|(n, k, _)| fits(n, k));
            groups.push(("Always the same", 2, fixed));
            groups.push(("Mouse and other keys", 1, keys::GESTURES.iter().filter(|(k, n)| fits(n, k)).map(|(k, n)| (n.to_string(), k.to_string(), None)).collect()));
            if groups.iter().all(|g| g.2.is_empty()) {
                ui.label(RichText::new("No shortcut matches that.").color(TEXT3));
            }
            // Three columns, so the whole list can be taken in at a glance.
            ui.spacing_mut().item_spacing.x = 32.0;
            ui.columns(3, |cols| {
                for (g, col, rows) in groups.iter().filter(|g| !g.2.is_empty()) {
                    let ui = &mut cols[*col];
                    ui.spacing_mut().item_spacing.y = 0.0;
                    ui.spacing_mut().button_padding = vec2(4.0, 0.0);
                    ui.label(caps(g));
                    ui.add_space(4.0);
                    for (name, key, id) in rows {
                        let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), if id.is_some() { 26.0 } else { 22.0 }), Sense::hover());
                        ui.painter().text(pos2(r.left(), r.center().y), Align2::LEFT_CENTER, name, FontId::proportional(12.5), TEXT);
                        let Some(id) = id else {
                            paint_key(ui.painter(), pos2(r.right(), r.center().y), Align::Max, key, TEXT2);
                            continue;
                        };
                        let waiting = self.binding == Some(*id);
                        let text = if waiting { "Press a key…" } else { key };
                        let b = Rect::from_min_max(pos2(r.right() - 96.0, r.top() + 1.0), pos2(r.right(), r.bottom() - 1.0));
                        let resp = ui.put(b, egui::Button::new("").min_size(b.size()).fill(if waiting { BONE } else { CARD }));
                        paint_key(ui.painter(), b.center(), Align::Center, text, if waiting { INK } else { TEXT });
                        resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, format!("{name}: {text}")));
                        let default = keys::ACTIONS.iter().find(|a| a.0 == *id).map_or("", |a| a.1);
                        if resp.on_hover_text(format!("Click, then press the new key. It starts as {}", keys::display(default))).clicked() {
                            self.binding = Some(id);
                            self.menu.keys_note.clear();
                        }
                    }
                    ui.add_space(14.0);
                }
            });
        });
        if !open && !(binding && ctx.input(|i| i.key_pressed(Key::Escape))) {
            self.keys_open = false;
            self.binding = None;
            self.keys_query.clear();
            self.menu.keys_note.clear();
            self.menu.keys_before = None;
        }
    }

    // ---------- small dialogs ----------

    /// The question before something that can't be undone, a collection's new name, and About.
    pub(super) fn menu_windows(&mut self, ctx: &egui::Context) {
        if let Some(a) = self.menu.ask.take() {
            let (mut go, mut cancel) = (false, false);
            let open = dialog(ctx, "ask", &a.title, 340.0, |ui| {
                ui.add(egui::Label::new(RichText::new(&a.text).size(12.5).color(TEXT2)).wrap());
                ui.add_space(10.0);
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    go = primary(ui, &a.verb, true).clicked();
                    cancel = ui.button("Cancel").clicked();
                });
            });
            if go {
                self.run_now(ctx, a.cmd, a.on);
            } else if open && !cancel {
                self.menu.ask = Some(a);
            }
        }
        if let Some((i, mut name)) = self.menu.rename.take() {
            let mut go = false;
            let taken = self.collections.iter().enumerate().any(|(k, c)| k != i && c.name == name.trim());
            let ok = !name.trim().is_empty() && !taken;
            let open = dialog(ctx, "rename_coll", "Rename collection", 320.0, |ui| {
                let r = ui.add(egui::TextEdit::singleline(&mut name).desired_width(f32::INFINITY));
                let enter = r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
                if !r.has_focus() && !r.lost_focus() {
                    r.request_focus();
                }
                if taken {
                    ui.label(RichText::new("Another collection has this name.").size(11.5).color(WARN));
                }
                ui.add_space(8.0);
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| go = primary(ui, "Rename", ok).clicked() || (enter && ok));
            });
            if go && let Some(c) = self.collections.get_mut(i) {
                let old = std::mem::replace(&mut c.name, name.trim().to_string());
                if self.collection.as_ref() == Some(&old) {
                    self.collection = Some(c.name.clone());
                }
                self.save_collections();
            } else if open {
                self.menu.rename = Some((i, name));
            }
        }
        if self.menu.about {
            let version = env!("CARGO_PKG_VERSION");
            let open = dialog(ctx, "about", "About Ferrotype", 340.0, |ui| {
                ui.horizontal(|ui| {
                    let (r, _) = ui.allocate_exact_size(vec2(36.0, 36.0), Sense::hover());
                    paint_mark(ui.painter(), r, BONE);
                    ui.vertical(|ui| {
                        ui.spacing_mut().item_spacing.y = 2.0;
                        ui.label(RichText::new("ferrotype").family(display()).size(20.0).color(BONE));
                        ui.label(RichText::new(format!("Version {version}")).monospace().size(11.5).color(TEXT2));
                    });
                });
                ui.add_space(8.0);
                ui.add(egui::Label::new(RichText::new("A light photo editor with film-negative conversion. Your photos are never changed: edits are saved next to them.").size(12.5).color(TEXT2)).wrap());
                ui.add_space(4.0);
                ui.label(RichText::new(format!("Rendering on the {}", crate::gpu::status())).size(12.0).color(TEXT2));
                ui.label(RichText::new("Free software under the GPL-3.0 licence").size(12.0).color(TEXT2));
                ui.add_space(10.0);
                ui.horizontal(|ui| {
                    if ui.button("Guide and source code").on_hover_text(SOURCE).clicked() {
                        ctx.open_url(egui::OpenUrl::new_tab(SOURCE));
                    }
                    if ui.button("Copy details").on_hover_text("The version, system and renderer as text, for a bug report").clicked() {
                        ctx.copy_text(format!("Ferrotype {version}, {} {}, {}", std::env::consts::OS, std::env::consts::ARCH, crate::gpu::status()));
                        self.status = "Details copied".into();
                    }
                });
            });
            self.menu.about = open;
        }
    }
}

fn sorted(mut files: Vec<PathBuf>) -> Vec<PathBuf> {
    load::sort_photos(&mut files);
    files
}

/// Whether shortcuts are drawn with the Mac's signs for its keys.
const SIGNS: bool = cfg!(target_os = "macos");

/// A shortcut in words, split where a sign goes: "Shift+Cmd+E" is ⇧, ⌘, "E".
fn key_pieces(mut t: &str) -> Vec<Result<char, &str>> {
    let mut v = vec![];
    while !t.is_empty() {
        if let Some((rest, sign)) = [("Ctrl+", '⌃'), ("Option+", '⌥'), ("Shift+", '⇧'), ("Cmd+", '⌘')].into_iter().find_map(|(w, s)| Some((t.strip_prefix(w)?, s))) {
            v.push(Ok(sign));
            t = rest;
        } else {
            let (word, rest) = t.split_at(t.find(' ').map_or(t.len(), |i| i + 1));
            v.push(Err(word));
            t = rest;
        }
    }
    v
}

const SIGN_W: f32 = 12.0;

fn key_width(p: &egui::Painter, text: &str) -> f32 {
    let wide = |t: &str| p.layout_no_wrap(t.into(), FontId::monospace(11.0), TEXT).size().x;
    if SIGNS { key_pieces(text).into_iter().map(|k| k.map_or_else(wide, |_| SIGN_W)).sum() } else { wide(text) }
}

/// Paint a shortcut, centred on `at` or ending there (`Align::Max`). The Mac's key signs are drawn, not typed: the
/// app's fonts don't have them.
fn paint_key(p: &egui::Painter, at: Pos2, align: Align, text: &str, color: Color32) {
    let w = key_width(p, text);
    let mut x = if align == Align::Max { at.x - w } else { at.x - w / 2.0 };
    let font = FontId::monospace(11.0);
    if !SIGNS {
        p.text(pos2(x, at.y), Align2::LEFT_CENTER, text, font, color);
        return;
    }
    let pen = Stroke::new(1.1, color);
    for k in key_pieces(text) {
        let c = pos2(x + SIGN_W / 2.0 - 0.5, at.y);
        let line = |v: &[[f32; 2]]| { p.line(v.iter().map(|[x, y]| c + vec2(*x, *y)).collect(), pen); };
        match k {
            Err(t) => x = p.text(pos2(x, at.y), Align2::LEFT_CENTER, t, font.clone(), color).right(),
            Ok(sign) => {
                x += SIGN_W;
                match sign {
                    '⌘' => {
                        // A square whose sides run on into a loop at each corner.
                        let (a, r) = (1.6, 1.5);
                        for (sx, sy) in [(1.0, 1.0), (-1.0, 1.0), (-1.0, -1.0), (1.0, -1.0)] {
                            let arc = (0..=12).map(|i| std::f32::consts::PI * (1.0 - 1.5 * i as f32 / 12.0)).map(|t| [sx * (a + r + r * t.cos()), sy * (a + r + r * t.sin())]);
                            line(&[[sx * a, 0.0]].into_iter().chain(arc).chain([[0.0, sy * a]]).collect::<Vec<_>>());
                        }
                    }
                    '⇧' => line(&[[0.0, -4.5], [4.5, 0.0], [2.0, 0.0], [2.0, 4.0], [-2.0, 4.0], [-2.0, 0.0], [-4.5, 0.0], [0.0, -4.5]]),
                    '⌥' => {
                        line(&[[-4.5, -3.0], [-1.5, -3.0], [1.5, 3.5], [4.5, 3.5]]);
                        line(&[[1.5, -3.0], [4.5, -3.0]]);
                    }
                    _ => line(&[[-3.5, 1.0], [0.0, -2.5], [3.5, 1.0]]),
                }
            }
        }
    }
}

/// One row of a menu: tick or colour dot, name, and its shortcut (or a submenu's arrow) at the right.
#[allow(clippy::too_many_arguments)]
fn menu_row(ui: &mut Ui, size: Vec2, enabled: bool, text: &str, key: &str, left: f32, tick: Option<bool>, dot: Option<Color32>) -> egui::Response {
    ui.add_enabled(enabled, |ui: &mut Ui| {
        let (r, resp) = ui.allocate_exact_size(size, Sense::click());
        let p = ui.painter();
        if enabled && (resp.hovered() || resp.has_focus()) {
            p.rect_filled(r, 3.0, SEL);
        }
        let y = r.center().y;
        if tick == Some(true) {
            // Drawn, not typed: the brand fonts have no tick.
            let c = pos2(r.left() + 14.0, y);
            p.line(vec![c + vec2(-4.5, 0.0), c + vec2(-1.5, 3.5), c + vec2(4.5, -4.0)], Stroke::new(1.5, TEXT));
        }
        let mut x = r.left() + left;
        if let Some(col) = dot {
            p.circle_filled(pos2(x + 5.0, y), 5.0, col);
            x += 18.0;
        }
        p.text(pos2(x, y), Align2::LEFT_CENTER, text, FontId::proportional(12.5), TEXT);
        paint_key(p, pos2(r.right() - 10.0, y), Align::Max, key, TEXT3);
        resp.widget_info(|| match tick {
            Some(t) => egui::WidgetInfo::selected(egui::Role::CheckBox, enabled, t, text),
            None => egui::WidgetInfo::labeled(egui::Role::Button, enabled, text),
        });
        resp
    })
}

#[cfg(test)]
impl App {
    /// Let the batches finish and hand their results in, as `poll` does.
    pub(super) fn settle(&mut self) {
        self.finish_jobs();
        while let Ok(m) = self.rx.try_recv() {
            if let Msg::Synced(b) = m {
                self.batch_done(*b);
            }
        }
        assert_eq!(self.menu.running, 0);
        // The open photo's edits too, before the test takes its folder away: the saver would go on trying to write them.
        self.current.iter().for_each(|f| crate::saver::settle(f));
    }

    pub(super) fn undo_frames(&mut self, back: bool) {
        let i = self.step_for(back).expect("something to undo");
        self.undo_step(i, back);
        self.settle();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn all(rows: &[Row], into: &mut Vec<Cmd>) {
        for r in rows {
            match r {
                Row::Do(c) => into.push(*c),
                Row::Sub(_, inner) => all(inner, into),
                Row::Head(_) | Row::Line => {}
            }
        }
    }

    /// A folder of `n` empty photos of this test's own, and an app showing it.
    fn roll(name: &str, n: usize) -> (App, Vec<PathBuf>, PathBuf) {
        let d = std::env::temp_dir().join(format!("ferrotype-menus-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let files: Vec<PathBuf> = (0..n).map(|i| d.join(format!("a{i}.jpg"))).collect();
        for f in &files {
            std::fs::write(f, b"").unwrap();
        }
        let mut app = App::new();
        app.files = files.clone();
        app.lib_sel = files.first().cloned();
        (app, files, d)
    }


    #[test]
    fn every_key_has_one_command_and_is_in_a_menu() {
        for (id, _) in keys::ACTIONS {
            assert_eq!(KEYED.iter().filter(|k| k.0 == *id).count(), 1, "{id}");
        }
        assert_eq!(KEYED.len(), keys::ACTIONS.len());
        for (i, (_, held, key)) in CHORDS.iter().enumerate() {
            assert!(!CHORDS[..i].iter().any(|c| c.1 == *held && c.2 == *key), "{key:?} twice");
            // A key without Ctrl or Cmd must be one that can't be given away.
            assert!(*held != Held::None || keys::reserved(*key, false).is_some(), "{key:?}");
        }
        let app = App::new();
        let mut shown = vec![];
        app.bar(&[]).iter().for_each(|m| all(m, &mut shown));
        // Stepping and the crop's own keys only make sense as keys.
        for c in KEYED.iter().map(|k| k.1).chain(CHORDS.iter().map(|c| c.0)).filter(|c| !matches!(c, Cmd::Next | Cmd::Prev | Cmd::CropGuide | Cmd::CropTurn)) {
            // The first program is listed only when one is installed; Choose a program… always is.
            assert!(shown.contains(&c) || c == Cmd::EditIn(0), "{} isn't in the menus", app.name(c));
        }
        for c in shown {
            assert!(!app.label(c, &[]).is_empty());
        }
    }

    #[test]
    fn shortcuts_read_the_way_each_system_writes_them() {
        assert_eq!(Held::CmdShift.text(Key::E, true), "Shift+Cmd+E");
        assert_eq!(key_pieces("Shift+Cmd+Z or Cmd+Y"), [Ok('⇧'), Ok('⌘'), Err("Z "), Err("or "), Ok('⌘'), Err("Y")]);
        assert_eq!(key_pieces("Press a key…"), [Err("Press "), Err("a "), Err("key…")]);
        assert_eq!(Held::CmdShift.text(Key::E, false), "Ctrl+Shift+E");
        assert_eq!(Held::Cmd.text(Key::Comma, false), "Ctrl+,");
        assert_eq!(Held::None.text(Key::Questionmark, true), "?");
        let m = |command, shift, alt| egui::Modifiers { ctrl: command, command, shift, alt, mac_cmd: false };
        assert!(Held::Cmd.matches(&m(true, false, false)) && !Held::Cmd.matches(&m(true, true, false)));
        assert!(Held::CmdAlt.matches(&m(true, false, true)) && !Held::CtrlCmd.matches(&m(true, false, false)));
        // Ctrl alone on a Mac is no shortcut of ours.
        assert!(!Held::None.matches(&egui::Modifiers { ctrl: true, ..Default::default() }));
    }

    #[test]
    fn the_fonts_have_every_sign_the_menus_use() {
        let ctx = egui::Context::default();
        install_style(&ctx);
        let _ = ctx.run_ui(Default::default(), |_| {});
        for c in "→←↑↓\\[]›…".chars() {
            let c = c.to_string();
            assert!(ctx.fonts_mut(|f| f.has_glyphs(&FontId::monospace(11.0), &c)), "no {c} in the shortcut font");
        }
    }

    #[test]
    fn taking_a_change_back_keeps_what_was_done_since() {
        let was = Params::default();
        let now = Params { rating: 4, ..was.clone() };
        let later = Params { exposure: 1.0, ..now.clone() };
        assert!(take_back(&later, &was, &now) == (Params { exposure: 1.0, ..was.clone() }, false));
        // Rated again since: that rating stays, and is counted.
        let again = Params { rating: 2, ..now.clone() };
        let (p, kept) = take_back(&again, &was, &now);
        assert!(p.rating == 2 && kept);
        // Already as before: nothing to do, nothing to count.
        assert!(take_back(&was, &was, &now) == (was.clone(), false));
        // Settings at their default aren't written at all: taking them back means taking the key away.
        let turned = Params { strip_frame: true, flip_h: true, ..was.clone() };
        assert!(take_back(&turned, &was, &turned).0 == was);
    }

    #[test]
    fn a_frame_opened_meanwhile_is_told_apart() {
        let was = Params::default();
        let now = Params { rot90: 1, ..was.clone() };
        assert!(!has_change(&was, &was, &now), "read before the turn: it must be turned on screen");
        assert!(has_change(&Params { exposure: 1.0, ..now.clone() }, &was, &now), "read after the turn: turning again would be twice");
    }

    #[test]
    fn a_change_to_the_roll_is_undone_from_its_panel_or_with_the_key() {
        let (mut app, files, d) = roll("roll-change", 3);
        let turn = |app: &mut App| {
            app.change_frames(app.files.clone(), |_, p| Params { rot90: (p.rot90 + 1) % 4, ..p.clone() }, |n| format!("Turned {n}"));
            app.settle();
        };
        turn(&mut app);
        assert_eq!(app.last_roll_change(), Some(("Turned 3".into(), Some(0))));
        assert!(files.iter().all(|f| params_for(f).rot90 == 1));
        app.undo_frames(true);
        assert_eq!(app.last_roll_change(), Some(("Put 3 frames back as before".into(), None)));
        assert!(files.iter().all(|f| params_for(f).rot90 == 0));
        // Another change to frames since: the row no longer offers to take back something older.
        turn(&mut app);
        app.rate(&files[0], Some(3), None, None);
        app.settle();
        assert!(app.last_roll_change().is_none() && !app.can_undo_roll());
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn reset_clears_the_edit_and_keeps_the_photos_own_details() {
        let p = Params {
            exposure: 1.5, rating: 3, flag: 1, label: 2, keywords: vec!["sea".into()], title: "Pier".into(), cam_curve: vec![[0.0, 0.0], [1.0, 1.0]],
            snapshots: vec![develop::Snapshot { name: "One".into(), params: Params::default() }], ..Default::default()
        };
        let r = copying::reset(&p, Params::for_file(Path::new("a.NEF")));
        assert_eq!(r.exposure, Params::for_file(Path::new("a.NEF")).exposure);
        assert_eq!((r.rating, r.flag, r.label, r.keywords, r.title, r.cam_curve, r.snapshots.len()), (p.rating, p.flag, p.label, p.keywords, p.title, p.cam_curve, 1));
    }

    #[test]
    fn marks_go_to_every_selected_frame_and_undo_as_one() {
        let (mut app, files, d) = roll("marks", 4);
        app.lib_multi = files[..3].to_vec();
        app.lib_sel = Some(files[2].clone());
        let on = app.targets();
        assert_eq!(on, files[..3]);
        app.mark(on, Some(4), None, None);
        app.settle();
        assert_eq!(files.iter().map(|f| params_for(f).rating).collect::<Vec<_>>(), [4, 4, 4, 0]);
        // An edit made in Develop after it outlives the undo.
        write_params(&files[0], &Params { exposure: 0.5, ..params_for(&files[0]) }).unwrap();
        app.undo_frames(true);
        assert_eq!((params_for(&files[0]).rating, params_for(&files[0]).exposure, params_for(&files[1]).rating), (0, 0.5, 0));
        app.undo_frames(false);
        assert_eq!(params_for(&files[2]).rating, 4);
        // The same label again takes it off, on all of them.
        for want in [2, 0] {
            let on = app.targets();
            app.mark(on, None, None, Some(2));
            app.settle();
            assert!(files[..3].iter().all(|f| params_for(f).label == want && app.meta[f].label == want));
        }
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn undo_in_develop_is_about_the_open_photo() {
        let (mut app, files, d) = roll("open", 3);
        app.current = Some(files[0].clone());
        (app.history, app.steps) = (vec![Params::default()], vec![history::Step::opened()]);
        app.params.exposure = 0.5;
        app.commit();
        app.mark(files.clone(), Some(4), None, None);
        app.settle();
        // The open photo has it on screen, but not as one of its edits: Undo there is about those.
        assert_eq!((app.params.rating, app.history.len()), (4, 2));
        app.module = Module::Develop;
        assert!(app.step_for(true).is_none());
        app.undo(-1);
        assert_eq!((app.params.exposure, app.params.rating, params_for(&files[1]).rating), (0.0, 4, 4));
        // A sync to the other frames is the last thing done: undo takes that back.
        app.sync_files(files[1..].to_vec(), |p| Params { exposure: 1.0, ..p.clone() });
        app.settle();
        assert_eq!(params_for(&files[2]).exposure, 1.0);
        app.undo_frames(true);
        assert_eq!((params_for(&files[2]).exposure, params_for(&files[2]).rating), (0.0, 4));
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn what_was_undone_while_browsing_stays_undone_in_develop() {
        let (mut app, files, d) = roll("undone", 2);
        app.current = Some(files[0].clone());
        (app.history, app.steps) = (vec![Params::default()], vec![history::Step::opened()]);
        app.params.exposure = 0.5;
        app.commit();
        // Stars, and then a turn, given in the Library and taken back there.
        app.mark(files[..1].to_vec(), Some(4), None, None);
        app.settle();
        assert_eq!((app.params.rating, params_for(&files[0]).rating), (4, 4));
        app.undo_frames(true);
        let turn = |app: &mut App| {
            app.change("rotation", "Rotated", files[..1].to_vec(), |_, p| Params { rot90: 1, ..p.clone() });
            app.settle();
        };
        turn(&mut app);
        app.undo_frames(true);
        assert_eq!((app.params.rating, app.params.rot90, app.params.exposure), (0, 0, 0.5));
        app.undo(-1);
        assert_eq!((app.params.rating, app.params.rot90, app.params.exposure), (0, 0, 0.0));
        // Taken back in Develop already: the Library says so rather than claim to have done it.
        app.undo(1);
        turn(&mut app);
        app.undo(-1);
        app.undo_frames(true);
        assert_eq!((app.status.as_str(), params_for(&files[0]).rot90), ("Already undone in Develop: rotation on 1 frame", 0));
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn scan_acts_on_what_its_page_shows() {
        let (mut app, files, d) = roll("scan-pages", 3);
        (app.module, app.current) = (Module::Scan, Some(files[0].clone()));
        app.scan.sel = vec![files[2].clone()];
        app.scan.page = 0;
        assert_eq!(app.targets(), files[..1]);
        assert!(app.why(Cmd::Sync, &[]).is_none() && app.why(Cmd::Show(View::Before), &[]).is_some());
        app.scan.page = 1;
        assert!(app.why(Cmd::Show(View::Before), &[]).is_none());
        // The roll sheet: the frames selected, never the open one behind it.
        app.scan.page = 2;
        assert_eq!(app.targets(), files[2..]);
        assert!([Cmd::Flip(false), Cmd::Sync, Cmd::PastePrevious, Cmd::Snapshot, Cmd::Clipping].into_iter().all(|c| app.why(c, &files[2..]).is_some()));
        // The scanner: no photo on screen.
        app.scan.page = 3;
        assert!(app.targets().is_empty());
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn undo_in_develop_goes_on_past_an_edit_to_the_change_before_it() {
        let (mut app, files, d) = roll("past-edit", 2);
        (app.current, app.module) = (Some(files[0].clone()), Module::Develop);
        (app.history, app.steps) = (vec![Params::default()], vec![history::Step::opened()]);
        // Stars for a frame of the filmstrip, then an edit.
        app.mark(vec![files[1].clone()], Some(4), None, None);
        app.settle();
        app.params.exposure = 0.5;
        app.commit();
        let mut go = |back: bool| {
            app.undo_or_redo(back);
            app.settle();
            (app.params.exposure, params_for(&files[1]).rating)
        };
        assert_eq!([go(true), go(true), go(false), go(false)], [(0.0, 4), (0.0, 0), (0.0, 4), (0.5, 4)]);
        // Undone before the edit: Redo is about the edit.
        assert_eq!([go(true), go(true)], [(0.0, 4), (0.0, 0)]);
        app.params.exposure = 1.0;
        app.commit();
        app.undo_or_redo(true);
        app.undo_or_redo(false);
        app.settle();
        assert_eq!((app.params.exposure, params_for(&files[1]).rating), (1.0, 0));
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn edits_from_another_program_can_be_undone() {
        let (mut app, files, d) = roll("outside", 1);
        (app.current, app.module) = (Some(files[0].clone()), Module::Develop);
        app.params.exposure = 1.0;
        app.commit();
        app.params.contrast = 5.0;
        app.commit();
        app.undo(-1);
        app.step_from_outside(Params { exposure: 2.0, ..Default::default() });
        assert_eq!((app.history.len(), app.steps.len()), (3, 3));
        assert_eq!(app.undo_name(true).as_deref(), Some("edits from another program"));
        assert_eq!(app.undo_name(false), None, "the step undone before it is gone");
        app.undo(-1);
        assert_eq!(app.params.exposure, 1.0);
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn a_folder_opened_from_develop_shows_its_photos() {
        // (Empty, so it isn't added to the folders opened lately.)
        let (mut app, files, d) = roll("dropped", 1);
        let empty = d.join("empty");
        std::fs::create_dir_all(&empty).unwrap();
        (app.current, app.module) = (Some(files[0].clone()), Module::Develop);
        app.open_roll(&egui::Context::default(), &empty);
        assert!(app.module == Module::Library && app.folder.as_ref() == Some(&empty));
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn keys_typed_in_one_slow_frame_act_in_order() {
        let (mut app, files, d) = roll("in-order", 2);
        app.lib_sel = Some(files[0].clone());
        app.mark(files[..1].to_vec(), Some(1), None, None);
        let press = |key, modifiers| egui::Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers };
        let undo = || press(Key::Z, egui::Modifiers::CTRL | egui::Modifiers::COMMAND);
        let events = vec![press(Key::A, egui::Modifiers::CTRL | egui::Modifiers::COMMAND), press(Key::Num3, egui::Modifiers::NONE), undo(), press(Key::Num4, egui::Modifiers::NONE), press(Key::P, egui::Modifiers::NONE), undo()];
        let _ = egui::Context::default().run_ui(egui::RawInput { events, ..Default::default() }, |ui| app.shortcuts(ui.ctx()));
        app.settle();
        let got: Vec<_> = files.iter().map(|f| params_for(f)).map(|p| (p.rating, p.flag)).collect();
        assert_eq!(got, [(4, 0), (4, 0)]);
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn undo_passes_over_changes_to_another_roll() {
        let (mut app, files, d) = roll("two-rolls", 4);
        let (one, two) = (files[..2].to_vec(), files[2..].to_vec());
        app.files = one.clone();
        app.mark(vec![one[0].clone()], Some(1), None, None);
        app.mark(vec![one[1].clone()], Some(2), None, None);
        app.files = two.clone();
        app.mark(vec![two[0].clone()], Some(3), None, None);
        app.settle();
        let stars = || files[..3].iter().map(|f| params_for(f).rating).collect::<Vec<_>>();
        // Back at the first roll, with the change to the second not undone.
        app.files = one;
        app.undo_frames(true);
        assert_eq!(stars(), [1, 0, 3]);
        app.undo_frames(true);
        assert_eq!(stars(), [0, 0, 3]);
        assert!(app.step_for(true).is_none(), "the other roll's change is out of sight");
        app.files = two;
        app.undo_frames(true);
        assert!(app.step_for(false).is_some());
        app.undo_frames(false);
        assert_eq!(stars(), [0, 0, 3]);
        app.files = files[..2].to_vec();
        app.undo_frames(false);
        app.undo_frames(false);
        assert_eq!(stars(), [1, 2, 3]);
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn undo_of_a_rename_keeps_the_open_photo_and_the_undo_list() {
        let (mut app, files, d) = roll("rename-undo", 2);
        app.folder = Some(d.clone());
        let new = d.join("b.jpg");
        let moved = vec![(files[0].clone(), new.clone())];
        crate::rename::apply(&moved).unwrap();
        app.photos_renamed(&egui::Context::default(), &moved);
        app.current = Some(new.clone());
        app.mark(vec![new.clone()], Some(3), None, None);
        app.settle();
        app.run(&egui::Context::default(), Cmd::UndoRename, vec![]);
        assert_eq!((app.current.as_ref(), app.status.as_str()), (Some(&files[0]), "The old names are back"));
        assert_eq!((params_for(&files[0]).rating, crate::sidecar(&new).exists()), (3, false));
        app.undo_frames(true);
        assert_eq!((params_for(&files[0]).rating, crate::sidecar(&new).exists()), (0, false));
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn delete_takes_no_mask_shape_that_was_not_touched() {
        use crate::develop::{Mask, MaskOp, MaskPart, Shape};
        let (mut app, files, d) = roll("maskpart", 2);
        let part = || MaskPart { shape: Shape::Brush { dabs: vec![[0.2, 0.2, 0.05, 1.0]] }, op: MaskOp::Add, invert: false };
        let masks = vec![Mask { parts: vec![part(), part()], ..Default::default() }];
        crate::write_params(&files[1], &Params { masks: masks.clone(), ..Default::default() }).unwrap();
        let ctx = egui::Context::default();
        app.select(&ctx, files[0].clone());
        app.params.masks = masks;
        app.mask_ui.part = Some(1);
        app.select(&ctx, files[1].clone());
        app.delete_mask_shape();
        assert_eq!(app.params.masks[0].parts.len(), 2);
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn a_menu_on_an_unselected_frame_is_for_that_frame_alone() {
        let (mut app, files, d) = roll("which", 5);
        app.lib_multi = files[..3].to_vec();
        assert_eq!(app.selection_with(&files[1]), files[..3]);
        assert_eq!(app.selection_with(&files[4]), files[4..]);
        assert_eq!(app.label(Cmd::PrintThese, &files[..3]), "Print 3 frames…");
        assert_eq!(app.label(Cmd::PrintThese, &files[4..]), "Print…");
        // The key would print the whole roll, and rejects aren't printed.
        assert_eq!(app.key_text(Cmd::PrintThese, &files[4..]), "");
        assert_eq!(app.key_text(Cmd::PrintThese, &files[..3]), "Ctrl+Shift+E".replace("Ctrl+Shift", if cfg!(target_os = "macos") { "Shift+Cmd" } else { "Ctrl+Shift" }));
        app.meta.insert(files[0].clone(), Meta { flag: -1, ..Default::default() });
        assert_eq!(app.label(Cmd::PrintThese, &files[..3]), "Print 2 frames…");
        assert!(app.why(Cmd::PrintThese, &files[..1]).is_some() && app.why(Cmd::PrintThese, &files[..2]).is_none());
        // What a filter hides isn't changed.
        app.lib_query = "a1".into();
        assert_eq!(app.selection(), files[1..2]);
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn a_rename_is_followed_by_undo_and_by_collections() {
        let (mut app, files, d) = roll("renamed", 2);
        app.collections = vec![crate::library::Collection { name: "Trip".into(), files: files.clone(), ..Default::default() }];
        app.mark(files.clone(), Some(3), None, None);
        app.settle();
        let new = d.join("b.jpg");
        std::fs::rename(&files[0], &new).unwrap();
        std::fs::rename(crate::sidecar(&files[0]), crate::sidecar(&new)).unwrap();
        app.names_moved(&[(files[0].clone(), new.clone())]);
        assert_eq!(app.collections[0].files, [new.clone(), files[1].clone()]);
        app.undo_frames(true);
        assert_eq!((params_for(&new).rating, params_for(&files[1]).rating), (0, 0));
        assert!(!crate::sidecar(&files[0]).exists());
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn an_edit_saved_while_a_batch_works_on_the_photo_is_kept() {
        let (mut app, files, d) = roll("between", 1);
        let first = std::sync::atomic::AtomicBool::new(true);
        app.batch(Some("stars"), "Done".into(), files.clone(), Arc::new(move |f, p| {
            // The window saves the frame after the batch read it, and before the batch writes it.
            if first.swap(false, std::sync::atomic::Ordering::Relaxed) {
                crate::saver::save(f, &Params { exposure: 1.0, ..p.clone() });
            }
            Params { rating: 3, ..p.clone() }
        }));
        app.settle();
        let p = params_for(&files[0]);
        assert_eq!((p.exposure, p.rating), (1.0, 3));
        // Undo takes back the stars only.
        app.undo_frames(true);
        let p = params_for(&files[0]);
        assert_eq!((p.exposure, p.rating), (1.0, 0));
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn a_batch_reaches_a_photo_edited_and_left_while_it_ran() {
        let (mut app, files, d) = roll("left", 2);
        let ctx = egui::Context::default();
        app.module = Module::Develop;
        app.select(&ctx, files[0].clone());
        app.change_frames(files.clone(), |_, p| Params { rot90: (p.rot90 + 1) % 4, ..p.clone() }, |n| format!("Turned {n}"));
        app.finish_jobs();
        // The files are turned, but the window doesn't know yet: this edit is made on the frame as it was.
        app.params.exposure = 1.0;
        app.select(&ctx, files[1].clone());
        app.settle();
        let p = params_for(&files[0]);
        assert_eq!((p.exposure, p.rot90), (1.0, 1), "the frame left");
        assert_eq!((app.params.rot90, params_for(&files[1]).rot90), (1, 1), "the frame opened since");
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn a_batch_changes_a_photo_opened_again_meanwhile_once() {
        let (mut app, files, d) = roll("again", 2);
        let ctx = egui::Context::default();
        app.module = Module::Develop;
        app.select(&ctx, files[0].clone());
        app.change_frames(files.clone(), |_, p| Params { rot90: (p.rot90 + 1) % 4, ..p.clone() }, |n| format!("Turned {n}"));
        app.finish_jobs();
        app.select(&ctx, files[1].clone());
        app.select(&ctx, files[0].clone());
        app.settle();
        assert_eq!((app.params.rot90, params_for(&files[0]).rot90, params_for(&files[1]).rot90), (1, 1, 1));
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn rejects_moved_right_away_keep_what_was_just_changed() {
        let (mut app, files, d) = roll("away", 3);
        app.folder = Some(d.clone());
        for f in &files {
            app.meta.insert(f.clone(), Meta::default());
        }
        // The thread that writes the marks has something else to do first.
        app.menu.jobs.send(Box::new(|| std::thread::sleep(std::time::Duration::from_millis(300)))).unwrap();
        app.mark(files[..2].to_vec(), None, Some(-1), None);
        app.move_rejects(&egui::Context::default());
        for n in ["a0.jpg", "a1.jpg"] {
            assert_eq!(params_for(&d.join("_rejects").join(n)).flag, -1, "{n}");
        }
        assert!(files[2].exists());
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn a_frame_that_is_gone_gets_no_settings_file() {
        let (mut app, files, d) = roll("gone", 2);
        std::fs::remove_file(&files[1]).unwrap();
        app.mark(files.clone(), Some(5), None, None);
        app.settle();
        assert_eq!(params_for(&files[0]).rating, 5);
        assert!(!crate::sidecar(&files[1]).exists());
        assert!(status_is_error(&app.status), "{}", app.status);
        let _ = std::fs::remove_dir_all(d);
    }
}
