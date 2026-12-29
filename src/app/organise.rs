//! The Library's working parts: the order of the photos, the selection and the keys that move it, what the info
//! panel shows and saves for one photo or several, the folder list and the empty states.
use super::*;
use crate::library::{Prefs, Rolls, Sort};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::rc::Rc;
use std::sync::atomic::Ordering::Relaxed;

/// Above this many photos selected, the info panel goes by what was read with the thumbnails.
const READ_NOW: usize = 64;
const LABEL_NAMES: [&str; 5] = ["Red", "Yellow", "Green", "Blue", "Purple"];

/// The words saved with a photo.
#[derive(Clone, Default, PartialEq)]
pub(super) struct Texts {
    title: String,
    caption: String,
    keywords: Vec<String>,
}

impl Texts {
    fn of(p: &Params) -> Self {
        Texts { title: p.title.clone(), caption: p.caption.clone(), keywords: p.keywords.clone() }
    }

    /// The words of a photo that has any.
    pub(super) fn any(p: &Params) -> Option<Self> {
        Some(Self::of(p)).filter(|t| *t != Self::default())
    }
}

/// Everything about a photo that is organising rather than editing.
#[derive(Clone, PartialEq)]
struct Marks {
    rating: u8,
    flag: i8,
    label: u8,
    texts: Texts,
    place: Option<crate::geotag::Location>,
}

impl Marks {
    fn of(p: &Params) -> Self {
        Marks { rating: p.rating, flag: p.flag, label: p.label, texts: Texts::of(p), place: p.gps }
    }

    /// Put into `p` what changed between `self` and `to`, and leave the rest as it is now.
    fn step(&self, to: &Marks, p: &mut Params) {
        fn set<T: Clone + PartialEq>(from: &T, to: &T, v: &mut T) {
            if from != to {
                *v = to.clone();
            }
        }
        set(&self.rating, &to.rating, &mut p.rating);
        set(&self.flag, &to.flag, &mut p.flag);
        set(&self.label, &to.label, &mut p.label);
        set(&self.texts.title, &to.texts.title, &mut p.title);
        set(&self.texts.caption, &to.texts.caption, &mut p.caption);
        set(&self.texts.keywords, &to.texts.keywords, &mut p.keywords);
        set(&self.place, &to.place, &mut p.gps);
    }
}

/// Where the grid is scrolled to and how it was laid out last frame.
#[derive(Default)]
struct Grid {
    offset: f32,
    height: f32,
    pitch: f32,
    cols: usize,
    /// The selection last brought into view, and its place among the photos shown.
    seen: Option<PathBuf>,
    index: usize,
    /// How many photos the filters let through.
    shown: usize,
}

/// What the info panel is about: its photos (the selected one first), the title and caption as saved ("" when
/// they differ), whether they differ, and the keywords with how many of the photos have each.
#[derive(Default)]
struct Info {
    /// Shared, not copied: the panel hands them on for every frame it draws.
    files: Rc<Vec<PathBuf>>,
    /// A number of its own for this list of photos (`lists::stamp`).
    list: u64,
    /// The selection `files` was read from: the photo the panel shows and the stamp of those selected with it.
    /// While both stay as they were, so do `files`.
    from: Option<(PathBuf, u64)>,
    was: [String; 2],
    mixed: [bool; 2],
    keywords: Vec<(String, usize)>,
    /// Something changed on disk or in memory: read them again.
    stale: bool,
}

/// What a photo's file says about itself, read off the UI thread.
#[derive(Default)]
pub(super) struct Details {
    shot: Option<crate::lens::Shot>,
    bytes: u64,
    size: Option<(u32, u32)>,
}

#[derive(Default)]
pub(super) struct Lib {
    pub(super) prefs: Prefs,
    /// The order the photos are in now (folder generation, photo count, order, backwards), and what they were
    /// ordered by, so turning the order round needs no reading.
    sorted: Option<(usize, usize, Sort, bool)>,
    sort_vals: Option<((usize, usize, Sort), HashMap<PathBuf, i64>)>,
    /// The first photo is selected only because the folder was just opened.
    pub(super) fresh: bool,
    /// Where a Shift-click range starts.
    anchor: Option<PathBuf>,
    grid: Grid,
    /// Colour labels shown (none on: all).
    pub(super) labels: [bool; 5],
    /// Photos whose file can't be read, so have no thumbnail.
    pub(super) failed: HashSet<PathBuf>,
    /// Photos whose thumbnail (the camera's own JPEG inside a RAW) reads, but whose picture didn't when opened.
    pub(super) damaged: HashSet<PathBuf>,
    /// Photos on screen without a thumbnail yet: made first.
    pub(super) first: Arc<Mutex<Vec<PathBuf>>>,
    texts: HashMap<PathBuf, Texts>,
    /// Keywords met in the folders opened, by lower case.
    known: BTreeMap<String, String>,
    info: Info,
    /// Whether a field had the keyboard when this frame began, and the one before: the Enter or Esc that leaves a
    /// field isn't meant for the grid as well.
    typing: [bool; 2],
    /// Said at the start of the next frame, so what the key press itself reports doesn't cover it.
    say: Option<String>,
    /// The folders beside the open one (in this parent), and whether a long folder list is shown in full.
    siblings: (Option<PathBuf>, Vec<PathBuf>),
    all_folders: bool,
    /// The folder open before a collection, to go back to.
    back: Option<PathBuf>,
    details_busy: bool,
}

/// What the Library's worker threads send back.
pub(super) enum LibMsg {
    /// What the photos are ordered by, for this folder generation, photo count and order.
    SortVals((usize, usize, Sort), HashMap<PathBuf, i64>),
    /// Words saved with a photo, read with its thumbnail.
    Texts(usize, PathBuf, Texts),
    Details(PathBuf, Box<Details>),
    /// The folders in this parent.
    Siblings(PathBuf, Vec<PathBuf>),
    /// The folder open last time is still there.
    Reopen(PathBuf),
}

/// Thumbnails left to make: the ones on screen first, then the rest in order.
pub(super) struct ThumbQueue {
    order: std::collections::VecDeque<PathBuf>,
    left: HashSet<PathBuf>,
    /// How many more pictures the window has room to hold (`THUMB_KEEP`). None: every one is wanted.
    room: Option<usize>,
}

impl ThumbQueue {
    pub(super) fn new(files: Vec<PathBuf>) -> Self {
        ThumbQueue { left: files.iter().cloned().collect(), order: files.into(), room: None }
    }

    /// For a whole folder: the window holds `room` more pictures, and drops the rest as they arrive unless they
    /// are on screen. So the rest needn't be read from the cache at all.
    pub(super) fn with_room(files: Vec<PathBuf>, room: usize) -> Self {
        ThumbQueue { room: Some(room), ..ThumbQueue::new(files) }
    }

    /// `next`, and whether the window will want the picture: it is on screen, or there is room for it.
    pub(super) fn next_wanted(&mut self, first: &[PathBuf]) -> Option<(PathBuf, bool)> {
        if let Some(f) = first.iter().find(|f| self.left.contains(*f)) {
            return self.left.take(f).map(|f| (f, true));
        }
        let f = self.next(first)?;
        let wanted = match &mut self.room {
            None => true,
            Some(0) => false,
            Some(n) => {
                *n -= 1;
                true
            }
        };
        Some((f, wanted))
    }

    pub(super) fn next(&mut self, first: &[PathBuf]) -> Option<PathBuf> {
        if let Some(f) = first.iter().find(|f| self.left.contains(*f)) {
            return self.left.take(f);
        }
        while let Some(f) = self.order.pop_front() {
            if self.left.remove(&f) {
                return Some(f);
            }
        }
        None
    }
}

/// `f` of every file, on a few threads when there are many. Not on the shared workers: the window waits for this,
/// and they may be busy with a photo.
fn side_by_side<R: Send>(files: &[PathBuf], f: impl Fn(&PathBuf) -> R + Sync) -> Vec<R> {
    if files.len() < 8 {
        return files.iter().map(f).collect();
    }
    let f = &f;
    std::thread::scope(|s| {
        let parts: Vec<_> = files.chunks(files.len().div_ceil(8)).map(|c| s.spawn(move || c.iter().map(f).collect::<Vec<R>>())).collect();
        // Never a shorter list: the results are matched to the files by place.
        parts.into_iter().flat_map(|h| h.join().unwrap_or_else(|e| std::panic::resume_unwind(e))).collect()
    })
}

/// The keywords of several photos: each once, with how many photos have it, in the order met.
fn merge_keywords(all: &[Texts]) -> Vec<(String, usize)> {
    let mut out: Vec<(String, usize)> = vec![];
    for k in all.iter().flat_map(|t| &t.keywords) {
        match out.iter_mut().find(|(o, _)| o.eq_ignore_ascii_case(k)) {
            Some(o) => o.1 += 1,
            None => out.push((k.clone(), 1)),
        }
    }
    out
}

fn photos(n: usize) -> String {
    format!("{n} photo{}", if n == 1 { "" } else { "s" })
}

fn name_of(p: &Path) -> String {
    p.file_name().map_or_else(|| p.display().to_string(), |n| n.to_string_lossy().to_string())
}

/// What a folder shown together with its folders is called.
fn tree_name(dir: &Path) -> String {
    format!("{} and its folders", name_of(dir))
}

/// The folders in `dir`, by name, without hidden ones.
pub(super) fn folders_in(dir: &Path) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = std::fs::read_dir(dir).into_iter().flatten().flatten().filter(is_folder).map(|e| e.path()).collect();
    v.sort_by(|a, b| crate::library::natural(&name_of(a), &name_of(b)));
    v
}

pub(super) fn is_folder(e: &std::fs::DirEntry) -> bool {
    !e.file_name().to_string_lossy().starts_with('.') && e.file_type().is_ok_and(|t| t.is_dir() || (t.is_symlink() && e.path().is_dir()))
}

/// Row of the folder list: a name cut to fit, a count on the right.
fn folder_row(ui: &mut Ui, name: &str, count: &str, indent: f32, on: bool) -> egui::Response {
    let (r, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 26.0), Sense::click());
    if on || resp.hovered() {
        ui.painter().rect_filled(r, 3.0, if on { BONE } else { CARD });
    }
    let g = ui.painter().layout_no_wrap(count.to_string(), FontId::monospace(11.5), if on { ON_BONE } else { TEXT3 });
    let left = r.left() + 8.0 + indent;
    let room = r.right() - 8.0 - if count.is_empty() { 0.0 } else { g.size().x + 8.0 } - left;
    ui.painter().galley(pos2(r.right() - 8.0 - g.size().x, r.center().y - g.size().y / 2.0), g, TEXT3);
    let mut job = egui::text::LayoutJob::simple_singleline(name.to_string(), FontId::proportional(13.0), if on { INK } else { TEXT });
    job.wrap = egui::text::TextWrapping::truncate_at_width(room);
    let g = ui.fonts_mut(|f| f.layout_job(job));
    let cut = g.elided;
    ui.painter().galley(pos2(left, r.center().y - g.size().y / 2.0), g, TEXT);
    resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, on, name));
    if cut { resp.on_hover_text(name) } else { resp }
}

impl App {
    /// The Library as it was left: its order and layout, and (with `reopen`) the folder open last time.
    pub(super) fn restore_library(&mut self, ctx: &egui::Context, reopen: bool) {
        self.lib.prefs = Prefs::load();
        self.thumb_size = self.lib.prefs.thumb;
        self.stack_bursts = self.lib.prefs.stack;
        if reopen
            && self.lib.prefs.closed
            && let Some(d) = self.lib.prefs.recent.first().cloned()
        {
            // Asked on a thread: a drive that's gone can take half a minute to say so.
            let (tx, ctx) = (self.tx.clone(), ctx.clone());
            std::thread::spawn(move || {
                if std::fs::read_dir(&d).is_ok() {
                    let _ = tx.send(Msg::Lib(LibMsg::Reopen(d)));
                    ctx.request_repaint();
                }
            });
        }
        self.lib.prefs.closed = false;
        self.lib.prefs.save();
    }

    /// Save what is still being typed, and how the Library was left.
    pub(super) fn close_library(&mut self) {
        self.flush_info();
        (self.lib.prefs.thumb, self.lib.prefs.stack, self.lib.prefs.closed) = (self.thumb_size, self.stack_bursts, true);
        self.lib.prefs.save();
    }

    pub(super) fn library_msg(&mut self, ctx: &egui::Context, m: LibMsg) {
        match m {
            LibMsg::SortVals(key, vals) => {
                if key.0 == self.thumb_gen.load(Relaxed) && key.2 == self.lib.prefs.sort {
                    self.lib.sort_vals = Some((key, vals));
                    self.sort_now();
                    self.status.clear();
                }
            }
            LibMsg::Texts(generation, f, t) => {
                if generation == self.thumb_gen.load(Relaxed) {
                    for k in &t.keywords {
                        self.lib.known.entry(k.to_lowercase()).or_insert_with(|| k.clone());
                    }
                    self.lib.info.stale |= self.lib.info.files.contains(&f);
                    self.lib.texts.entry(f).or_insert(t);
                }
            }
            LibMsg::Details(f, d) => {
                self.lib.details_busy = false;
                self.info_shot = Some((f, *d));
            }
            LibMsg::Siblings(parent, v) => {
                if self.folder.as_deref().and_then(Path::parent) == Some(parent.as_path()) {
                    self.lib.siblings = (Some(parent), v);
                }
            }
            LibMsg::Reopen(d) => {
                if self.folder.is_none() && self.files.is_empty() && self.collection.is_none() {
                    self.open_path(ctx, &d);
                }
            }
        }
    }

    /// Start of a frame: say what the last frame couldn't, save words typed in a tab that was left, keep the order.
    pub(super) fn library_poll(&mut self, ctx: &egui::Context) {
        if let Some(s) = self.lib.say.take() {
            self.status = s;
        }
        self.lib.typing = [ctx.egui_wants_keyboard_input(), self.lib.typing[0]];
        if self.module != Module::Library {
            self.flush_info();
        }
        self.keep_sorted(ctx);
    }

    /// A folder (Some) or a collection was opened: `same` when it is the one that was open already.
    pub(super) fn library_opened(&mut self, ctx: &egui::Context, dir: Option<&Path>, same: bool) {
        self.lib.failed.clear();
        self.lib.texts.clear();
        self.lib.sorted = None;
        self.lib.sort_vals = None;
        self.lib.info = Info::default();
        if !same {
            self.lib.grid = Grid::default();
            self.lib.anchor = None;
            self.burst_open.clear();
        }
        let Some(dir) = dir else { return };
        self.lib.back = Some(dir.to_path_buf());
        if !same {
            self.lib.all_folders = false;
            // Under its full path: `ferrotype .` is another folder next time.
            if !(self.files.is_empty() && self.subdirs.is_empty()) && let Ok(d) = std::path::absolute(dir) {
                self.lib.prefs.opened(&d);
                self.lib.prefs.save();
            }
        }
        // The folders beside it, for the list on the left.
        if let Some(parent) = dir.parent().filter(|p| !p.as_os_str().is_empty()).map(Path::to_path_buf) {
            if self.lib.siblings.0.as_ref() != Some(&parent) {
                self.lib.siblings = (None, vec![]);
            }
            let (tx, ctx) = (self.tx.clone(), ctx.clone());
            std::thread::spawn(move || {
                let v = folders_in(&parent);
                let _ = tx.send(Msg::Lib(LibMsg::Siblings(parent, v)));
                ctx.request_repaint();
            });
        }
    }

    /// The collection on screen is gone: back to the folder it was opened from.
    pub(super) fn leave_collection(&mut self, ctx: &egui::Context) {
        self.collection = None;
        match self.lib.back.clone() {
            Some(d) => self.open_path(ctx, &d),
            None => self.show_files(ctx, vec![], None),
        }
    }

    /// The folder has folders of photos in it. (Its rejects aren't part of the roll.)
    pub(super) fn has_folders(&self) -> bool {
        self.subdirs.iter().any(|d| !d.ends_with("_rejects"))
    }

    /// The folder whose photos are shown together with those in its folders, if that is what is on screen.
    pub(super) fn tree_of(&self) -> Option<&PathBuf> {
        self.lib.back.as_ref().filter(|d| self.collection.as_ref().is_some_and(|c| *c == tree_name(d)))
    }

    /// Show the folder's photos and every photo in its subfolders together, as a collection is shown.
    pub(super) fn open_tree(&mut self, ctx: &egui::Context) {
        let Some(dir) = self.folder.clone() else { return };
        self.status = format!("Looking through {}…", name_of(&dir));
        let (tx, ctx, gen_, mine) = (self.tx.clone(), ctx.clone(), self.thumb_gen.clone(), self.thumb_gen.load(Relaxed));
        let (subdirs, mut files) = (self.subdirs.clone(), self.files.clone());
        std::thread::spawn(move || {
            for d in subdirs.iter().filter(|d| !d.ends_with("_rejects")) {
                if gen_.load(Relaxed) != mine {
                    return; // something else was opened meanwhile
                }
                files.extend(crate::photos_under(d).into_iter().map(|(_, p)| p));
            }
            let _ = tx.send(Msg::Collection(tree_name(&dir), files));
            ctx.request_repaint();
        });
    }

    // ---------- order ----------

    /// Keep the photos in the chosen order as folders open and photos come and go. What to order by is read on a
    /// thread. The Scan tab numbers a roll's frames, so there they are always by name.
    pub(super) fn keep_sorted(&mut self, ctx: &egui::Context) {
        let (generation, n) = (self.thumb_gen.load(Relaxed), self.files.len());
        let (sort, back) = if self.module == Module::Scan { (Sort::Name, false) } else { (self.lib.prefs.sort, self.lib.prefs.reversed) };
        let key = Some((generation, n, sort, back));
        if self.lib.sorted == key || n == 0 {
            return;
        }
        self.lib.sorted = key;
        let want = (generation, n, sort);
        if sort == Sort::Name || self.lib.sort_vals.as_ref().is_some_and(|(k, _)| *k == want) {
            self.sort_now();
            return;
        }
        let (files, tx, ctx) = (self.files.clone(), self.tx.clone(), ctx.clone());
        std::thread::spawn(move || {
            let rolls = Rolls::default();
            let vals = files.par_iter().filter_map(|f| Some((f.clone(), rolls.sort_value(sort, f)?))).collect();
            let _ = tx.send(Msg::Lib(LibMsg::SortVals(want, vals)));
            ctx.request_repaint();
        });
    }

    /// Photos came and went: put them in order again, by what is on disk now.
    pub(super) fn sort_again(&mut self) {
        (self.lib.sorted, self.lib.sort_vals) = (None, None);
    }

    fn sort_now(&mut self) {
        let (sort, back) = self.lib.sorted.map_or((Sort::Name, false), |s| (s.2, s.3));
        let none = HashMap::new();
        crate::library::order(&mut self.files, sort, back, self.lib.sort_vals.as_ref().map_or(&none, |v| &v.1));
        if self.lib.fresh {
            self.lib_sel = self.files.first().cloned();
        }
        self.lib.grid.seen = None;
    }

    /// Order the photos by `sort` (again, when it is chosen already: photos rated since stay put until then).
    pub(super) fn sort_by(&mut self, sort: Sort, reversed: bool) {
        if sort != self.lib.prefs.sort || reversed == self.lib.prefs.reversed {
            self.lib.sort_vals = None;
            if sort != Sort::Name {
                self.status = "Sorting…".into();
            }
        }
        (self.lib.prefs.sort, self.lib.prefs.reversed) = (sort, reversed);
        self.lib.sorted = None;
        self.lib.fresh = false;
        self.lib.prefs.save();
    }

    pub(super) fn sort_menu(&mut self, ui: &mut Ui) {
        let (now, back) = (self.lib.prefs.sort, self.lib.prefs.reversed);
        let (_, name, ways) = Sort::ALL.into_iter().find(|s| s.0 == now).unwrap_or(Sort::ALL[0]);
        let way = if now == Sort::Name { ways[back as usize].to_string() } else { ways[back as usize].to_lowercase() };
        let r = egui::ComboBox::from_id_salt("lib_sort").width(186.0).height(320.0).selected_text(format!("{name}, {way}"))
            .show_ui(ui, |ui| {
                for (s, n, _) in Sort::ALL {
                    if picked(ui, s == now, n).clicked() {
                        self.sort_by(s, false);
                    }
                }
                ui.separator();
                for (k, w) in ways.into_iter().enumerate() {
                    if picked(ui, back as usize == k, w).clicked() && back as usize != k {
                        self.sort_by(now, k == 1);
                    }
                }
            });
        r.response.on_hover_text("The order of the photos here, in the filmstrip and in what you print. Photos you rate or edit stay where they are until you choose the order again");
    }

    // ---------- selection ----------

    /// The selected photos, the one the panels show first: what a rating, a keyword or a caption goes to.
    pub(super) fn selected_files(&self) -> Vec<PathBuf> {
        let Some(sel) = &self.lib_sel else { return vec![] };
        let mut v = vec![sel.clone()];
        if self.lib_multi.len() >= 2 && self.lib_multi.contains(sel) {
            v.extend(self.lib_multi.iter().filter(|f| *f != sel).cloned());
        }
        v
    }

    /// `files` in the order the Library shows them.
    pub(super) fn in_shown_order(&self, files: &[PathBuf]) -> Vec<PathBuf> {
        let set: HashSet<&PathBuf> = files.iter().collect();
        self.files.iter().filter(|f| set.contains(f)).cloned().collect()
    }

    pub(super) fn click_photo(&mut self, shown: &[PathBuf], f: &Path, toggle: bool, range: bool) {
        self.lib.fresh = false;
        crate::library::click(shown, &mut self.lib_sel, &mut self.lib_multi, &mut self.lib.anchor, f, toggle, range);
        // It is under the pointer already: scrolling now would move it from under a double-click.
        self.lib.grid.seen = self.lib_sel.clone();
    }

    pub(super) fn select_all(&mut self) {
        let shown = self.lib_visible();
        if shown.len() >= 2 {
            if self.lib_sel.as_ref().is_none_or(|s| !shown.contains(s)) {
                self.lib_sel = shown.first().cloned();
            }
            self.lib_multi = shown;
            self.lib.fresh = false;
        }
    }

    /// Only the photo the panels show stays selected.
    pub(super) fn select_one(&mut self) {
        self.lib_multi.clear();
        self.lib.anchor = self.lib_sel.clone();
    }

    /// The selection follows what the filters show: a photo that left the grid (rated out of the filter, say)
    /// hands over to the one that took its place, so a rating never goes to a photo out of sight.
    pub(super) fn keep_selection_shown(&mut self, list: &super::lists::Shown) {
        let shown = &list.files;
        self.lib.grid.shown = shown.len();
        // Ratings and search details still being read hide photos for a moment only.
        if self.search_busy || self.previews_left() > 0 {
            return;
        }
        match self.lib_sel.as_ref().and_then(|s| list.place(s)) {
            Some(i) => self.lib.grid.index = i,
            None => self.lib_sel = shown.get(self.lib.grid.index.min(shown.len().saturating_sub(1))).cloned(),
        }
        // Held against the list when either changed: with nothing changed, nothing would be taken out again.
        if !self.lib_multi.is_empty() && self.multi_to_hold(list) {
            let set: HashSet<&PathBuf> = shown.iter().collect();
            self.lib_multi.retain(|f| set.contains(f));
            if self.lib_multi.len() < 2 || self.lib_sel.as_ref().is_none_or(|s| !self.lib_multi.contains(s)) {
                self.lib_multi.clear();
            }
            self.multi_held(list);
        }
    }

    /// Up, down, Home, End and Page Up and Down in the grid, Shift to select on the way, Esc back to one.
    /// (Left and right are the Next and Previous frame shortcuts.)
    pub(super) fn grid_keys(&mut self, ctx: &egui::Context, list: &super::lists::Shown, cols: usize) {
        use egui::Key;
        let shown = &list.files;
        if shown.is_empty() || self.lib.typing != [false; 2] || ctx.egui_wants_keyboard_input() || ctx.memory(|m| m.top_modal_layer().is_some()) || egui::Popup::is_any_open(ctx) {
            return;
        }
        let page = (self.lib.grid.height / self.lib.grid.pitch.max(1.0)).floor().max(1.0) as isize * cols as isize;
        let (last, cols) = (shown.len() as isize - 1, cols as isize);
        // The modifiers of each key press itself: by the end of a slow frame Ctrl may be up again.
        let keys: Vec<(Key, egui::Modifiers)> = ctx.input(|i| i.events.iter().filter_map(|e| match e {
            egui::Event::Key { key, pressed: true, modifiers, .. } => Some((*key, *modifiers)),
            _ => None,
        }).collect());
        for (key, m) in keys {
            let at = self.lib_sel.as_ref().and_then(|s| list.place(s)).unwrap_or(0) as isize;
            let to = match key {
                _ if m.command || m.alt => continue,
                // Down from the row above a short last row goes to its last photo.
                Key::ArrowDown if at + cols <= last => at + cols,
                Key::ArrowDown => if at / cols < last / cols { last } else { at },
                Key::ArrowUp => if at >= cols { at - cols } else { at },
                Key::Home => 0,
                Key::End => last,
                Key::PageDown => (at + page).min(last),
                Key::PageUp => (at - page).max(0),
                Key::ArrowRight if m.shift => (at + 1).min(last),
                Key::ArrowLeft if m.shift => (at - 1).max(0),
                Key::Escape => {
                    self.select_one();
                    continue;
                }
                Key::Enter => {
                    if let Some(f) = self.lib_sel.clone() {
                        self.select(ctx, f);
                    }
                    return;
                }
                _ => continue,
            };
            self.click_photo(shown, &shown[to as usize], false, m.shift);
            self.lib.grid.seen = None; // bring it into view
        }
    }

    /// Where to scroll the grid to this frame, when it has to move: to keep the selected photo in view after the
    /// keys (or another tab) moved it, or to keep the same photos on screen when the thumbnails change size.
    pub(super) fn grid_scroll(&mut self, shown: &super::lists::Shown, cols: usize, pitch: f32) -> Option<f32> {
        let sel = self.lib_sel.as_ref().and_then(|s| shown.place(s));
        let g = &mut self.lib.grid;
        if g.height <= 0.0 {
            return None; // not shown yet
        }
        let mut to = None;
        if g.cols > 0 && (g.cols != cols || (g.pitch - pitch).abs() > 0.5) {
            let top = |i: usize| (i / g.cols) as f32 * g.pitch;
            let keep = sel.filter(|i| top(*i) + g.pitch > g.offset && top(*i) < g.offset + g.height).unwrap_or((g.offset / g.pitch.max(1.0)) as usize * g.cols);
            to = Some(((keep / cols) as f32 * pitch + g.offset - top(keep)).max(0.0));
        }
        if g.seen != self.lib_sel && let Some(i) = sel {
            let (top, off) = ((i / cols) as f32 * pitch, to.unwrap_or(g.offset));
            if top < off {
                to = Some(top);
            } else if top + pitch > off + g.height {
                to = Some(top + pitch - g.height);
            }
            g.seen = self.lib_sel.clone();
        }
        to
    }

    pub(super) fn grid_drawn(&mut self, offset: f32, height: f32, cols: usize, pitch: f32) {
        let g = &mut self.lib.grid;
        (g.offset, g.height, g.cols, g.pitch) = (offset, height, cols, pitch);
    }

    // ---------- ratings, labels, keywords, captions ----------

    /// Change the marks of `files` (ratings, flags, labels, words), save each photo's, and keep how they were for
    /// undo. The open photo's edits in memory follow. Returns how many changed.
    pub(super) fn organise(&mut self, what: &'static str, files: &[PathBuf], change: impl Fn(&mut Params) + Sync) -> usize {
        self.organise_each(what, files, |_, p| change(p))
    }

    /// `organise` with a change that depends on the photo.
    pub(super) fn organise_each(&mut self, what: &'static str, files: &[PathBuf], change: impl Fn(&Path, &mut Params) + Sync) -> usize {
        let done = self.write_marks(files, change);
        let n = done.len();
        if n > 0 {
            self.add_step(what, done);
        }
        n
    }

    /// Change the marks of `files` and save them. Returns the photos that changed, with their settings before and
    /// after; what could not be saved is said, and stays as it was.
    fn write_marks(&mut self, files: &[PathBuf], change: impl Fn(&Path, &mut Params) + Sync) -> Vec<(PathBuf, Params, Params)> {
        self.commit(); // an edit still being made comes first
        if self.batch_running() {
            self.finish_batches(); // or its older copy of these photos' settings would win, and its undo step come after this one's
        }
        let open = self.current.clone().map(|c| (c, self.params.clone()));
        let results = side_by_side(files, |f| {
            let new = |was: &Params| {
                let mut now = was.clone();
                change(f, &mut now);
                if Marks::of(was) == Marks::of(&now) { was.clone() } else { now }
            };
            let r = match &open {
                Some((c, was)) if c == f => {
                    let now = new(was);
                    if now == *was { Ok(()) } else { write_params(f, &now).map_err(|e| crate::saver::why(&e)) }.map(|()| (was.clone(), now))
                }
                _ => crate::saver::change(f, |was| Ok(new(was))),
            };
            Some(r).filter(|r| !matches!(r, Ok((was, now)) if was == now))
        });
        let (mut done, mut failed) = (vec![], vec![]);
        for (f, r) in files.iter().zip(results) {
            match r {
                None => {}
                Some(Err(e)) => failed.push(e),
                Some(Ok((was, now))) => {
                    self.meta.insert(f.clone(), Meta::of(&now));
                    // The open photo's settings in memory (and its whole history) must not write the old ones back.
                    if self.current.as_ref() == Some(f) {
                        self.take_marks(&was, &now);
                    }
                    done.push((f.clone(), was, now));
                }
            }
        }
        if let Some(e) = failed.first() {
            self.lib.say = Some(format!("Could not save {}: {e}", photos(failed.len())));
        }
        self.marks_saved(&done);
        done
    }

    /// The open photo's marks changed while browsing. They are the photo's, not one of its edits: its whole history
    /// takes them, as it does when it is opened again (`start_history`), so Undo in Develop never brings old ones back.
    pub(super) fn take_marks(&mut self, was: &Params, now: &Params) {
        let (was, now) = (Marks::of(was), Marks::of(now));
        was.step(&now, &mut self.params);
        self.history.iter_mut().for_each(|h| was.step(&now, h));
    }

    /// These photos' saved settings changed (before, after): the info panel, the search and the keyword list follow.
    pub(super) fn marks_saved(&mut self, done: &[(PathBuf, Params, Params)]) {
        self.lib.info.stale = true;
        let mut words = vec![];
        for (f, was, now) in done {
            let (was, now) = (Marks::of(was), Marks::of(now));
            if let Some(e) = self.search.get_mut(f) {
                e.rating = now.rating;
            }
            if was.texts != now.texts || was.label != now.label {
                words.push(f.clone());
            }
            if was.texts != now.texts {
                self.lib.texts.insert(f.clone(), now.texts);
            }
        }
        self.search_again(words);
    }

    /// Bring these photos' search details up to date, off the UI thread (it reads their camera details).
    fn search_again(&self, files: Vec<PathBuf>) {
        let generation = self.thumb_gen.load(Relaxed);
        if files.is_empty() || self.search_gen != generation || self.search.is_empty() {
            return;
        }
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let rolls = Rolls::default();
            let entries = files.into_iter().map(|f| { let e = rolls.entry(&f, &params_for(&f)); (f, e) }).collect();
            let _ = tx.send(Msg::Indexed(generation, entries));
        });
    }

    /// Photos were renamed (from, to): everything here that knows them by name follows. A name left behind would
    /// send the next rating to a file that isn't there, and the next save of the collections would lose the photo.
    pub(super) fn photos_renamed(&mut self, ctx: &egui::Context, moved: &[(PathBuf, PathBuf)]) {
        let new: HashMap<&Path, &Path> = moved.iter().map(|(a, b)| (a.as_path(), b.as_path())).collect();
        let follow = |f: &mut PathBuf| {
            if let Some(n) = new.get(f.as_path()) {
                *f = n.to_path_buf();
            } else if load::copy_of(f).is_some_and(|o| new.contains_key(o.as_path()))
                // A virtual copy moves only as its sidecar.
                && let Some(n) = crate::rename::moved_to(moved, f)
            {
                *f = n;
            }
        };
        self.current.iter_mut().chain(&mut self.lib_sel).chain(&mut self.lib.anchor).for_each(follow);
        self.lib.info.from = None;
        self.lib.info.list = super::lists::stamp();
        self.lib_multi.iter_mut().chain(&mut self.files).chain(Rc::make_mut(&mut self.lib.info.files)).for_each(follow);
        self.names_moved(moved);
        // The roll notes on disk now use the new frame names: read them again.
        self.roll_dir = None;
        if let Some(d) = self.folder.clone() {
            self.open_path(ctx, &d);
        } else if !self.files.is_empty() {
            // A collection, or the photos just imported: the same ones again, where they were.
            let (sel, multi, name) = (self.lib_sel.take(), std::mem::take(&mut self.lib_multi), self.collection.take());
            let grid = std::mem::take(&mut self.lib.grid);
            self.show_files(ctx, self.files.clone(), None);
            (self.lib_sel, self.lib_multi, self.collection) = (sel, multi, name);
            self.lib.grid = grid;
        }
    }

    // ---------- the info panel ----------

    /// Save a title or caption that was changed, to the photos the panel is about.
    fn commit_words(&mut self) {
        let files = self.lib.info.files.clone();
        let typed = [self.info_text.1.trim().to_string(), self.info_text.2.trim().to_string()];
        if files.is_empty() {
            return;
        }
        for (k, name) in ["title", "caption"].into_iter().enumerate() {
            if typed[k] != self.lib.info.was[k] {
                let t = &typed[k];
                self.organise(name, &files, |p| *(if k == 0 { &mut p.title } else { &mut p.caption }) = t.clone());
                // Not saved (a full disk): it stays in the field, and is tried again.
                if self.lib.say.is_none() {
                    self.lib.info.was[k] = t.clone();
                }
            }
        }
    }

    /// Add keywords to the photos the panel is about.
    fn add_keywords(&mut self, new: Vec<String>) {
        if new.is_empty() {
            return;
        }
        self.lib.prefs.used(&new);
        for k in &new {
            self.lib.known.entry(k.to_lowercase()).or_insert_with(|| k.clone());
        }
        let files = self.lib.info.files.clone();
        self.organise("keywords", &files, |p| {
            for k in &new {
                if !p.keywords.iter().any(|o| o.eq_ignore_ascii_case(k)) {
                    p.keywords.push(k.clone());
                }
            }
        });
        // Not saved: back in the field, to try again.
        if self.lib.say.is_some() {
            self.kw_text = new.join(", ");
        }
    }

    /// The panel is about to show other photos (or the Library is being left): save what was typed for these.
    pub(super) fn flush_info(&mut self) {
        if self.lib.info.files.is_empty() {
            return;
        }
        self.commit_words();
        let typed = std::mem::take(&mut self.kw_text);
        self.add_keywords(crate::library::split_keywords(&typed));
        self.kw_text.clear(); // not for the next photo
        self.lib.info = Info::default();
        self.info_text = (None, String::new(), String::new());
    }

    /// Read what the panel shows for the selected photos, when the selection or what is saved has changed.
    fn load_info(&mut self) {
        // The same selection gives the same photos: nothing to work out, or to hold against what the panel has.
        let from = self.lib_sel.clone().map(|s| (s, self.multi_stamp()));
        let same = |a: &(PathBuf, u64), b: &(PathBuf, u64)| a.1 == b.1 && a.0.as_os_str().as_encoded_bytes() == b.0.as_os_str().as_encoded_bytes();
        if !self.lib.info.stale && matches!((&from, &self.lib.info.from), (Some(a), Some(b)) if same(a, b)) {
            return;
        }
        let files = self.selected_files();
        let new = *self.lib.info.files != files;
        if new {
            self.flush_info();
        } else if !self.lib.info.stale {
            return;
        }
        let now = files.len() <= READ_NOW;
        let all = side_by_side(&files, |f| match &self.current {
            Some(c) if c == f => Texts::of(&self.params),
            _ if now => Texts::of(&params_for(f)),
            _ => self.lib.texts.get(f).cloned().unwrap_or_default(),
        });
        let common = |get: fn(&Texts) -> &String| {
            let first = all.first().map(get).cloned().unwrap_or_default();
            if all.iter().all(|t| *get(t) == first) { (first, false) } else { (String::new(), true) }
        };
        let ((title, a), (caption, b)) = (common(|t| &t.title), common(|t| &t.caption));
        // A field still being typed in keeps its text.
        let dirty = [self.info_text.1.trim() != self.lib.info.was[0], self.info_text.2.trim() != self.lib.info.was[1]];
        if new || !dirty[0] {
            self.info_text.1 = title.clone();
        }
        if new || !dirty[1] {
            self.info_text.2 = caption.clone();
        }
        self.info_text.0 = files.first().cloned();
        self.lib.info = Info { files: Rc::new(files), list: super::lists::stamp(), from, was: [title.trim().into(), caption.trim().into()], mixed: [a, b], keywords: merge_keywords(&all), stale: false };
    }

    pub(super) fn library_info(&mut self, ui: &mut Ui) {
        let Some(f) = self.lib_sel.clone() else {
            self.flush_info();
            ui.label(RichText::new(if self.files.is_empty() { "The photo you select shows here" } else { "Select a photo" }).color(TEXT3));
            return;
        };
        self.load_info();
        let files = self.lib.info.files.clone();
        let several = files.len() > 1;
        let w = ui.available_width();
        let (r, _) = ui.allocate_exact_size(vec2(w, w / 1.5), Sense::hover());
        ui.painter().rect_filled(r, 6.0, CARD);
        if let Some(t) = self.thumb(&f) {
            egui::Image::new(t).corner_radius(4).paint_at(ui, fit_rect(t, r));
        }
        ui.add_space(6.0);
        let heading = if several { format!("{} photos selected", files.len()) } else { menus::file_name(&f) };
        ui.add(egui::Label::new(RichText::new(heading).family(semi()).size(14.0)).truncate());
        if several {
            ui.label(RichText::new("Ratings, labels, keywords and captions go to all of them.").size(12.0).color(TEXT2));
        }
        ui.add_space(6.0);
        self.rating_rows(ui, &files);
        self.keywords_panel(ui, &f);
        self.caption_panel(ui, &f);
        ui.add_space(12.0);
        ui.columns(2, |c| {
            if c[0].add(egui::Button::new("Open as negative").min_size(vec2(c[0].available_width(), 32.0))).on_hover_text("Turn the film conversion on and open it in Negative").clicked() {
                if self.current.as_ref() == Some(&f) {
                    self.params.neg.enabled = true;
                } else {
                    let mut q = params_for(&f);
                    q.neg.enabled = true;
                    crate::saver::save(&f, &q);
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
        if self.open_plain_collection().is_some() {
            ui.add_space(4.0);
            if ui.add(egui::Button::new("Take out of this collection").min_size(vec2(ui.available_width(), 28.0))).on_hover_text("The file stays where it is").clicked() {
                self.remove_from_collection(&files);
                return;
            }
        }
        self.details_rows(ui, &f, several);
    }

    /// Rating, flag and label of the selected photos, also on the keyboard: 0 to 5, P pick, X reject, U clear.
    fn rating_rows(&mut self, ui: &mut Ui, files: &[PathBuf]) {
        // Kept while these photos and their marks stay as they are: with a whole roll selected, every frame drawn
        // asked for each photo's marks.
        let super::lists::Marked { stars, flag, label } = self.marks_of(self.lib.info.list, files);
        let head = |ui: &mut Ui, name: &str, detail: Option<&str>| {
            let t = match detail { Some(d) => format!("{name} · {d}"), None => name.to_string() };
            ui.label(RichText::new(t).size(12.0).color(TEXT2));
        };
        ui.horizontal(|ui| {
            // No room for more beside the stars.
            head(ui, if stars.is_none() { "Mixed" } else { "Rating" }, None);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                for (v, name) in [(-1i8, "Reject"), (1, "Pick")] {
                    if chip(ui, name, flag == Some(v)).on_hover_text(if v > 0 { "Pick (P). Click again to clear" } else { "Reject (X). Click again to clear" }).clicked() {
                        self.mark(files.to_vec(), None, Some(if flag == Some(v) { 0 } else { v }), None);
                    }
                }
                // 24 px per star: the minimum target size. Empty stars use the control border colour (3:1).
                let (r, resp) = ui.allocate_exact_size(vec2(120.0, 24.0), Sense::click());
                let hover = resp.hover_pos().map(|p| (((p.x - r.left()) / 24.0) as u8 + 1).min(5));
                for i in 0..5u8 {
                    let c = pos2(r.left() + 12.0 + i as f32 * 24.0, r.center().y);
                    let lit = i < hover.or(stars).unwrap_or(0);
                    paint_stars(ui.painter(), c, 1, 6.5, if lit { if hover.is_some() { TEXT2 } else { ACCENT } } else { BTN_BORDER });
                }
                if resp.clicked()
                    && let Some(p) = resp.interact_pointer_pos()
                {
                    let n = (((p.x - r.left()) / 24.0) as u8 + 1).min(5);
                    self.mark(files.to_vec(), Some(if Some(n) == stars { 0 } else { n }), None, None);
                }
            });
        });
        ui.horizontal(|ui| {
            // The colour's name too, so the label doesn't rely on colour alone.
            head(ui, "Label", match label { None => Some("mixed"), Some(l) => l.checked_sub(1).and_then(|k| LABEL_NAMES.get(k as usize)).copied() });
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                for k in (0..5u8).rev() {
                    if label_dot(ui, k as usize, label == Some(k + 1)).on_hover_text(LABEL_NAMES[k as usize]).clicked() {
                        self.mark(files.to_vec(), None, None, Some(k + 1));
                    }
                }
            });
        });
    }

    /// Keywords of the selected photo, or of every selected photo when several are: chips with ×, a field, and
    /// keywords used before.
    fn keywords_panel(&mut self, ui: &mut Ui, f: &Path) {
        let (kws, n) = (self.lib.info.keywords.clone(), self.lib.info.files.len());
        ui.add_space(12.0);
        ui.label(caps("Keywords"));
        let mut remove = None;
        // Only take a row for chips when there are some; an empty row left a gap under the heading.
        if !kws.is_empty() { ui.horizontal_wrapped(|ui| {
            for (k, on) in &kws {
                let (text, tip) = if *on == n { (format!("{k}  ×"), "Remove".to_string()) } else { (format!("{k} ({on})  ×"), format!("On {on} of {n} photos. Click to remove it from them")) };
                if chip(ui, &text, false).on_hover_text(tip).clicked() {
                    remove = Some(k.clone());
                }
            }
        }); }
        let id = egui::Id::unique(("keywords", f));
        let resp = ui.add(egui::TextEdit::singleline(&mut self.kw_text).id(id).hint_text("Add keywords, for example street, Lisbon").desired_width(f32::INFINITY));
        if resp.lost_focus() {
            let (enter, esc) = ui.input(|i| (i.key_pressed(egui::Key::Enter), i.key_pressed(egui::Key::Escape)));
            if enter {
                let new = crate::library::split_keywords(&std::mem::take(&mut self.kw_text));
                self.add_keywords(new);
                resp.request_focus();
            } else if esc {
                self.kw_text.clear();
            }
        }
        // Offered while the field is in use, so a panel you only look at stays quiet.
        if resp.has_focus() || !self.kw_text.trim().is_empty() {
            let have: Vec<String> = kws.iter().filter(|k| k.1 == n).map(|k| k.0.clone()).collect();
            let offers = crate::library::suggest(&self.kw_text, &self.lib.prefs.keywords, &self.lib.known, &have, 6);
            if !offers.is_empty() {
                let mut take = None;
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new(if self.kw_text.trim().is_empty() { "Used lately" } else { "Used before" }).size(11.5).color(TEXT3));
                    for k in offers {
                        if chip(ui, &k, false).on_hover_text("Add this keyword").clicked() {
                            take = Some(k);
                        }
                    }
                });
                if let Some(k) = take {
                    // What was typed before the last comma goes in too; the half-typed word is what this replaces.
                    let typed = std::mem::take(&mut self.kw_text);
                    let mut new = crate::library::split_keywords(typed.rsplit_once([',', ';']).map_or("", |t| t.0));
                    new.push(k);
                    self.add_keywords(new);
                    resp.request_focus();
                }
            }
        }
        if let Some(r) = remove {
            let files = self.lib.info.files.clone();
            self.organise("keywords", &files, |p| p.keywords.retain(|o| !o.eq_ignore_ascii_case(&r)));
        }
    }

    /// Title and caption of the selected photos, saved with their edits when a field loses focus, and by
    /// `flush_info` when the panel moves on to another photo or the Library is left with a field still in use.
    fn caption_panel(&mut self, ui: &mut Ui, f: &Path) {
        ui.add_space(12.0);
        ui.label(caps("Title and caption"));
        let hint = |mixed: bool, name: &str| if mixed { format!("{name}s differ: type to replace all") } else { name.to_string() };
        let [a, b] = self.lib.info.mixed;
        // An id per photo: a shared one let undo in the field bring back the words of the photo before.
        let t = ui.add(egui::TextEdit::singleline(&mut self.info_text.1).id(egui::Id::unique(("title", f))).hint_text(hint(a, "Title")).desired_width(f32::INFINITY));
        let c = ui.add(egui::TextEdit::multiline(&mut self.info_text.2).id(egui::Id::unique(("caption", f))).hint_text(hint(b, "Caption")).desired_rows(2).desired_width(f32::INFINITY));
        if t.lost_focus() || c.lost_focus() {
            self.commit_words();
        }
    }

    /// Camera and file details of the photo the panel shows, read off the UI thread.
    fn details_rows(&mut self, ui: &mut Ui, f: &Path, several: bool) {
        let real = load::copy_of(f).unwrap_or(f.to_path_buf());
        if self.info_shot.as_ref().is_none_or(|(p, _)| *p != real) && !self.lib.details_busy {
            self.lib.details_busy = true;
            let (tx, ctx, p) = (self.tx.clone(), ui.ctx().clone(), real.clone());
            std::thread::spawn(move || {
                let d = caught(|| Ok(Details { shot: crate::lens::shot(&p), bytes: std::fs::metadata(&p).map_or(0, |m| m.len()), size: crate::library::pixel_size(&p) })).unwrap_or_default();
                let _ = tx.send(Msg::Lib(LibMsg::Details(p, Box::new(d))));
                ctx.request_repaint();
            });
        }
        ui.add_space(20.0);
        ui.label(caps("Details"));
        if several {
            ui.add(egui::Label::new(RichText::new(menus::file_name(f)).size(12.0).color(TEXT2)).truncate());
        }
        let none = Details::default();
        let d = self.info_shot.as_ref().filter(|(p, _)| *p == real).map_or(&none, |d| &d.1);
        let shot = d.shot.clone().unwrap_or_default();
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
        let bytes = if d.bytes == 0 { String::new() } else if d.bytes < 1_000_000 { format!("{:.0} KB", (d.bytes as f64 / 1e3).ceil()) } else { format!("{:.1} MB", d.bytes as f64 / 1e6) };
        let mm = self.meta.get(f).copied();
        let rows = [
            ("Type", if load::is_raw(&real) { format!("{} raw", ext_of(&real)) } else { ext_of(&real) }),
            ("Size", [d.size.map_or(String::new(), |(w, h)| format!("{w} × {h}")), bytes].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join("  ")),
            ("Status", match mm { _ if self.lib.damaged.contains(f) || self.cull.failed.contains(f) => "Damaged: its picture can't be read".into(), Some(m) if m.neg => "Film scan".into(), Some(m) if m.edited => "Edited".into(), _ => if real != f { "Virtual copy".into() } else { "Unedited".into() } }),
            ("Camera", camera),
            ("Lens", shot.lens.trim().to_string()),
            ("Exposure", exposure),
            ("Taken", shot.taken.get(..16).map(|t| t.replacen(':', "-", 2)).unwrap_or_default()),
        ];
        for (k, v) in rows.into_iter().filter(|(_, v)| !v.is_empty()) {
            ui.horizontal(|ui| {
                ui.label(RichText::new(k).size(12.0).color(TEXT3));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| ui.add(egui::Label::new(RichText::new(v).size(12.0)).truncate()));
            });
        }
        // Placed from a track, else where the camera itself says.
        let saved = if self.current.as_deref() == Some(f) { self.params.gps } else { mm.and_then(|m| m.gps) };
        if let Some(g) = saved.or(shot.gps) {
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
    }

    // ---------- the left column ----------

    /// Thumbnails still being made.
    pub(super) fn previews_left(&self) -> usize {
        self.thumb_pending.len()
    }

    /// "900 photos", "12 of 900 photos", "3 of 900 selected".
    pub(super) fn shown_count(&self) -> String {
        let (n, shown) = (self.files.len(), self.lib.grid.shown);
        match self.lib_multi.len() {
            0 | 1 if shown == n => photos(n),
            0 | 1 => format!("{shown} of {}", photos(n)),
            k if k == shown => format!("All {k} selected"),
            k => format!("{k} of {} selected", photos(shown)),
        }
    }

    /// The open folder, its subfolders and the folders beside it, or the way back from a collection.
    pub(super) fn folder_list(&mut self, ui: &mut Ui) {
        let mut open = None::<PathBuf>;
        let mut tree = false;
        ui.spacing_mut().item_spacing.y = 2.0;
        match self.folder.clone() {
            None => {
                if let Some(b) = self.lib.back.clone().filter(|_| self.collection.is_some())
                    && folder_row(ui, &format!("‹  Back to {}", name_of(&b)), "", 0.0, false).on_hover_text(b.display().to_string()).clicked()
                {
                    open = Some(b);
                }
                match self.collection.clone() {
                    Some(c) => { folder_row(ui, &c, &self.files.len().to_string(), 0.0, true); }
                    None => { ui.label(RichText::new("No roll open").color(TEXT3)); }
                }
            }
            Some(dir) => {
                if let Some(parent) = dir.parent().filter(|p| !p.as_os_str().is_empty())
                    && folder_row(ui, &format!("‹  {}", name_of(parent)), "", 0.0, false).on_hover_text(format!("Up one level, to {}", parent.display())).clicked()
                {
                    open = Some(parent.to_path_buf());
                }
                let beside = self.lib.siblings.1.clone();
                let here = beside.iter().position(|s| *s == dir);
                let (before, after) = here.map_or((&[][..], &[][..]), |i| (&beside[..i], &beside[i + 1..]));
                // A long list shows the folder's neighbours and its first subfolders until it's asked for in full.
                let all = self.lib.all_folders;
                let (near, inside) = if all { (usize::MAX, usize::MAX) } else { (3, 8) };
                let row = |ui: &mut Ui, p: &PathBuf, indent: f32, open: &mut Option<PathBuf>| {
                    if folder_row(ui, &name_of(p), "", indent, false).clicked() {
                        *open = Some(p.clone());
                    }
                };
                for s in &before[before.len().saturating_sub(near)..] {
                    row(ui, s, 8.0, &mut open);
                }
                folder_row(ui, &name_of(&dir), &self.files.len().to_string(), 8.0, true);
                for s in self.subdirs.iter().take(inside) {
                    row(ui, s, 24.0, &mut open);
                }
                for s in after.iter().take(near) {
                    row(ui, s, 8.0, &mut open);
                }
                let hidden = before.len().saturating_sub(near) + after.len().saturating_sub(near) + self.subdirs.len().saturating_sub(inside);
                if (hidden > 0 || all) && ui.add(egui::Button::new(RichText::new(if all { "Show fewer folders".to_string() } else { format!("Show {hidden} more folder{}", if hidden == 1 { "" } else { "s" }) }).size(12.0).color(TEXT2)).fill(Color32::TRANSPARENT).stroke(Stroke::NONE)).clicked() {
                    self.lib.all_folders = !all;
                }
                if !self.files.is_empty() && self.has_folders() && ui.add(egui::Button::new(RichText::new("Show photos in its folders too").size(12.0).color(TEXT2)).fill(Color32::TRANSPARENT).stroke(Stroke::NONE)).clicked() {
                    tree = true;
                }
            }
        }
        ui.spacing_mut().item_spacing.y = 6.0;
        if let Some(d) = open {
            self.status.clear(); // it was about the photos shown before
            self.open_path(ui.ctx(), &d);
        } else if tree {
            self.open_tree(ui.ctx());
        }
    }

    /// Whether anything is hidden on purpose, and switching all of that off.
    pub(super) fn filters_on(&self) -> bool {
        self.lib_filter != [true; 4] || self.lib_rating > 0 || self.lib_status > 0 || self.lib.labels != [false; 5]
    }

    pub(super) fn clear_filters(&mut self) {
        (self.lib_filter, self.lib_rating, self.lib_status, self.lib.labels) = ([true; 4], 0, 0, [false; 5]);
    }

    /// Every filter in one place: type, stars, colour label and status.
    pub(super) fn filters_panel(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            ui.set_min_height(24.0);
            ui.label(caps("Show"));
            if self.filters_on() {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if small_action(ui, "Clear", false).on_hover_text("Switch every filter off").clicked() {
                        self.clear_filters();
                    }
                });
            }
        });
        ui.horizontal_wrapped(|ui| {
            for (i, n) in ["RAW", "JPEG", "TIFF", "Other"].into_iter().enumerate() {
                if filter_chip(ui, n, self.lib_filter[i]).clicked() {
                    self.lib_filter[i] = !self.lib_filter[i];
                }
            }
        });
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 0.0;
            let (r, resp) = ui.allocate_exact_size(vec2(120.0, 24.0), Sense::click());
            let at = |x: f32| (((x - r.left()) / 24.0) as usize + 1).min(5);
            let hover = resp.hover_pos().map(|p| at(p.x));
            for i in 0..5 {
                let col = if i < hover.unwrap_or(self.lib_rating) { if hover.is_some() { TEXT2 } else { BONE } } else { BTN_BORDER };
                paint_stars(ui.painter(), pos2(r.left() + 12.0 + i as f32 * 24.0, r.center().y), 1, 6.5, col);
            }
            if resp.clicked() && let Some(p) = resp.interact_pointer_pos() {
                self.lib_rating = if at(p.x) == self.lib_rating { 0 } else { at(p.x) };
            }
            resp.on_hover_text("Only photos with this many stars or more. Click the same star again to show all");
            ui.add_space(6.0);
            ui.label(RichText::new(match self.lib_rating { 0 => "Any rating", 5 => "5 stars", _ => "and up" }).size(12.0).color(TEXT2));
        });
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 0.0;
            for k in 0..5 {
                if label_dot(ui, k, self.lib.labels[k]).on_hover_text(format!("Only photos with a {} label", LABEL_NAMES[k].to_lowercase())).clicked() {
                    self.lib.labels[k] = !self.lib.labels[k];
                }
            }
            ui.add_space(6.0);
            let on: Vec<&str> = (0..5).filter(|k| self.lib.labels[*k]).map(|k| LABEL_NAMES[k]).collect();
            ui.label(RichText::new(if on.is_empty() { "Any label".to_string() } else { on.join(", ") }).size(12.0).color(TEXT2));
        });
        ui.spacing_mut().item_spacing.y = 2.0;
        // One status at a time; click the chosen one again to show everything.
        // Counted when a mark changes, not for every frame drawn.
        let count = self.counts();
        for (k, name, n) in [
            (0, "Any status", self.files.len()),
            (4, "Picks", count.picks),
            (3, "Rejects", count.rejects),
            (5, "No rating or flag", self.files.len().saturating_sub(count.marked)),
            (1, "Edited", count.edited),
            (2, "Film scans", count.scans),
        ] {
            if folder_row(ui, name, &n.to_string(), 0.0, self.lib_status == k).clicked() {
                self.lib_status = if self.lib_status == k { 0 } else { k };
            }
        }
        ui.spacing_mut().item_spacing.y = 6.0;
    }

    // ---------- nothing to show ----------

    /// What the grid says when it has no photos: nothing open yet, an empty folder, or everything filtered out.
    pub(super) fn library_empty(&mut self, ui: &mut Ui) {
        let query = self.lib_query.trim().to_string();
        let hidden = !self.files.is_empty();
        if hidden && self.search_busy {
            self.empty_text(ui, "Searching…", "Reading what each photo says about itself.");
            return;
        }
        let mut open = None::<PathBuf>;
        ui.vertical_centered(|ui| {
            ui.add_space((ui.available_height() / 2.0 - 130.0).max(12.0));
            let (r, _) = ui.allocate_exact_size(vec2(56.0, 56.0), Sense::hover());
            paint_mark(ui.painter(), r, TEXT2);
            ui.add_space(10.0);
            let head = |ui: &mut Ui, t: &str| ui.label(RichText::new(t).family(display()).size(30.0).color(BONE).extra_letter_spacing(-0.4));
            let text = |ui: &mut Ui, t: &str| ui.add(egui::Label::new(RichText::new(t).color(TEXT2)).wrap());
            if hidden {
                head(ui, "No photos match");
                let n = photos(self.files.len());
                let (filters, one) = (self.filters_on(), self.files.len() == 1);
                let why = match (query.is_empty(), filters) {
                    (false, true) => "the search and the filters on the left",
                    (false, false) => "the search",
                    _ => "the filters on the left",
                };
                match crate::library::search_problem(&query) {
                    Some(p) => text(ui, &p),
                    None => text(ui, &format!("The {n} here {} hidden by {why}.", if one { "is" } else { "are" })),
                };
                if !query.is_empty() {
                    text(ui, "Words match names, keywords, camera, lens, film and notes. Also: iso>1600, focal<35, f<2.8, stars>=3, date:2026-05, -word.");
                }
                ui.add_space(8.0);
                if primary(ui, &format!("Show {}", if one { "it".to_string() } else { format!("all {n}") }), true).clicked() {
                    self.clear_filters();
                    self.lib_query.clear();
                }
                return;
            }
            let picker = |ui: &mut Ui, main: bool| {
                let b = if main { primary(ui, "Open roll…", true) } else { ui.button("Open roll…") };
                if b.clicked() { rfd::FileDialog::new().pick_folder() } else { None }
            };
            if let Some(dir) = self.folder.clone() {
                head(ui, "No photos here");
                let n = self.subdirs.iter().filter(|d| !d.ends_with("_rejects")).count();
                if n > 0 {
                    text(ui, &format!("{} has no photos of its own, but there {} inside. Open one on the left, or see all their photos together.", name_of(&dir), if n == 1 { "is a folder".to_string() } else { format!("are {n} folders") }));
                    ui.add_space(8.0);
                    if primary(ui, "Show photos in its folders", true).clicked() {
                        self.open_tree(ui.ctx());
                    }
                    open = picker(ui, false);
                } else {
                    text(ui, &format!("{} has no RAW, JPEG, TIFF, PNG or HEIC files. Switch on Watch folder to see them as they arrive.", name_of(&dir)));
                    ui.add_space(8.0);
                    open = picker(ui, true);
                }
                return;
            }
            if let Some(name) = &self.collection {
                head(ui, "Nothing in here");
                text(ui, &match self.collections.iter().find(|c| c.name == *name) {
                    Some(c) if c.is_smart() => format!("Nothing in {} matches \"{}\" now.", name_of(&c.folder), c.query),
                    Some(c) if c.files.is_empty() => "Open a folder and right-click photos to add them.".into(),
                    Some(c) => format!("{} can't be found: moved, or on a drive that isn't connected.", photos(c.files.len())),
                    None => "No photos were found.".into(),
                });
                return;
            }
            head(ui, "No roll yet");
            text(ui, "Open a folder of RAW, JPEG or TIFF frames, or drop one here.");
            ui.add_space(8.0);
            open = picker(ui, true);
            if ui.button("Import from a memory card…").clicked() {
                self.open_import();
            }
            // Folders open before, one click away.
            let recent: Vec<PathBuf> = self.lib.prefs.recent.iter().take(5).cloned().collect();
            if !recent.is_empty() {
                ui.add_space(18.0);
                ui.label(caps("Opened lately"));
                ui.spacing_mut().item_spacing.y = 2.0;
                for d in recent {
                    ui.allocate_ui(vec2(280.0, 26.0), |ui| {
                        let up = d.parent().map(name_of).unwrap_or_default();
                        if folder_row(ui, &name_of(&d), &up.chars().take(14).collect::<String>(), 0.0, false).on_hover_text(d.display().to_string()).clicked() {
                            open = Some(d.clone());
                        }
                    });
                }
            }
        });
        if let Some(d) = open {
            self.open_path(ui.ctx(), &d);
        }
    }

    fn empty_text(&self, ui: &mut Ui, head: &str, text: &str) {
        ui.vertical_centered(|ui| {
            ui.add_space((ui.available_height() / 2.0 - 60.0).max(12.0));
            ui.label(RichText::new(head).family(display()).size(30.0).color(BONE).extra_letter_spacing(-0.4));
            ui.label(RichText::new(text).color(TEXT2));
        });
    }

    /// A file or folder is held over the window: say what dropping it does.
    pub(super) fn drop_hint(&self, ui: &Ui, area: Rect) {
        let Some(path) = ui.input(|i| i.raw.hovered_files.first().map(|h| h.path.clone())) else { return };
        let what = match &path {
            Some(p) if p.extension().is_none() || !load::is_supported(p) => format!("Drop to open {}", name_of(p)),
            Some(p) => format!("Drop to open {} and its folder", name_of(p)),
            None => "Drop to open".into(),
        };
        let p = ui.painter();
        p.rect_filled(area, 6.0, Color32::from_rgba_unmultiplied(20, 20, 22, 225));
        p.rect_stroke(area.shrink(8.0), 6.0, Stroke::new(1.0, BONE), egui::StrokeKind::Inside);
        p.text(area.center(), Align2::CENTER_CENTER, what, FontId::new(26.0, display()), BONE);
    }

    /// Take the selected photos out of the collection being shown (never a smart one). The files stay.
    pub(super) fn remove_from_collection(&mut self, files: &[PathBuf]) {
        let Some(i) = self.open_plain_collection() else { return };
        let c = &mut self.collections[i];
        let was = c.files.len();
        c.files.retain(|f| !files.contains(f));
        self.status = format!("Took {} out of {}. The files stay where they are", photos(was - c.files.len()), c.name);
        self.files.retain(|f| !files.contains(f));
        self.lib_multi.clear();
        self.save_collections();
    }

}

/// A colour label's dot, 24 px to click.
fn label_dot(ui: &mut Ui, k: usize, on: bool) -> egui::Response {
    let (r, resp) = ui.allocate_exact_size(vec2(24.0, 24.0), Sense::click());
    ui.painter().circle_filled(r.center(), if on { 6.5 } else { 5.5 }, LABEL_COLORS[k].gamma_multiply(if on { 1.0 } else { 0.8 }));
    if on || resp.hovered() {
        ui.painter().circle_stroke(r.center(), 7.5 + on as u8 as f32, Stroke::new(1.0 + on as u8 as f32 * 0.5, if on { TEXT } else { TEXT3 }));
    }
    resp
}

#[cfg(test)]
mod tests {
    use super::*;

    fn paths(names: &[&str]) -> Vec<PathBuf> {
        names.iter().map(PathBuf::from).collect()
    }

    /// An app showing a folder of `n` empty photos of this test's own.
    fn roll(name: &str, n: usize) -> (App, Vec<PathBuf>, PathBuf) {
        let d = std::env::temp_dir().join(format!("ferrotype-organise-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let files: Vec<PathBuf> = (0..n).map(|i| d.join(format!("a{i}.jpg"))).collect();
        files.iter().for_each(|f| std::fs::write(f, b"").unwrap());
        let mut app = App::new();
        app.files = files.clone();
        app.lib_sel = files.first().cloned();
        (app, files, d)
    }

    #[test]
    fn an_open_photo_stays_the_chosen_one_when_the_folder_is_sorted_again() {
        let (mut app, files, d) = roll("fresh", 3);
        app.lib.fresh = true;
        app.sort_now();
        app.select(&egui::Context::default(), files[2].clone());
        app.sort_now();
        assert_eq!(app.lib_sel, Some(files[2].clone()));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn a_folder_shown_with_its_folders_has_its_own_photos_too() {
        let (mut app, files, d) = roll("tree", 2);
        app.folder = Some(d.clone());
        std::fs::create_dir_all(d.join("_rejects")).unwrap();
        std::fs::write(d.join("_rejects/no.jpg"), b"").unwrap();
        app.subdirs = vec![d.join("_rejects")];
        assert!(!app.has_folders(), "the rejects aren't part of the roll");
        std::fs::create_dir_all(d.join("day 2")).unwrap();
        std::fs::write(d.join("day 2/b.jpg"), b"").unwrap();
        app.subdirs.push(d.join("day 2"));
        assert!(app.has_folders());
        app.open_tree(&egui::Context::default());
        let Ok(Msg::Collection(_, got)) = app.rx.recv_timeout(std::time::Duration::from_secs(10)) else { panic!("no photos came") };
        assert_eq!(got, [files, vec![d.join("day 2/b.jpg")]].concat());
        (app.lib.back, app.collection) = (Some(d.clone()), Some(tree_name(&d)));
        assert_eq!(app.tree_of(), Some(&d));
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn words_go_to_the_photo_they_were_typed_for() {
        let (mut app, files, d) = roll("words", 3);
        app.load_info();
        app.info_text.2 = "harbour at dusk".into();
        app.kw_text = "Lisbon, tram".into(); // no Enter
        app.lib_sel = Some(files[1].clone());
        app.load_info();
        let p = params_for(&files[0]);
        assert_eq!((p.caption.as_str(), p.keywords), ("harbour at dusk", vec!["Lisbon".to_string(), "tram".into()]));
        assert_eq!((app.info_text.2.as_str(), app.kw_text.as_str()), ("", ""));
        assert!(read_params(&files[1]).is_none(), "the next photo is untouched");
        // Leaving the Library, or closing the app, saves them too.
        app.info_text.1 = "Tram 28".into();
        app.flush_info();
        assert_eq!(params_for(&files[1]).title, "Tram 28");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn marks_go_to_every_selected_photo_and_back() {
        let (mut app, files, d) = roll("marks", 12);
        app.lib_multi = files[..10].to_vec();
        app.mark(files[..10].to_vec(), Some(4), None, None);
        app.settle();
        app.load_info();
        app.add_keywords(vec!["trip".into()]);
        let state = |f: &PathBuf| (params_for(f).rating, params_for(f).keywords.len());
        assert!(files[..10].iter().all(|f| state(f) == (4, 1)));
        assert!(files[10..].iter().all(|f| read_params(f).is_none()));
        app.undo_frames(true);
        assert!(files[..10].iter().all(|f| state(f) == (4, 0)));
        app.undo_frames(true);
        assert!(files[..10].iter().all(|f| state(f) == (0, 0)));
        app.undo_frames(false);
        app.undo_frames(false);
        assert!(files[..10].iter().all(|f| state(f) == (4, 1)));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn a_rename_is_followed_everywhere() {
        let (mut app, files, d) = roll("renamed", 3);
        let new = |f: &Path| PathBuf::from(f.to_string_lossy().replace("/a", "/trip-").replace("\\a", "\\trip-"));
        let copy = |f: &Path| PathBuf::from(format!("{}.copy2", f.display()));
        app.rate(&files[1], Some(3), None, None);
        // A collection is open: it has no folder to read again.
        app.files.push(copy(&files[1]));
        app.collection = Some("Best".into());
        app.collections = vec![crate::library::Collection { name: "Best".into(), files: app.files.clone(), query: String::new(), folder: PathBuf::new() }];
        app.lib_sel = Some(files[1].clone());
        app.lib_multi = files[1..].to_vec();
        let want = vec![new(&files[0]), new(&files[1]), files[2].clone(), copy(&new(&files[1]))];
        // The last one keeps its name.
        let moved: Vec<_> = files[..2].iter().map(|f| (f.clone(), new(f))).collect();
        assert_eq!(crate::rename::moved_to(&moved, &copy(&files[1])), Some(copy(&new(&files[1]))));
        crate::saver::settle(&files[1]);
        for (a, b) in &moved {
            std::fs::rename(a, b).unwrap();
        }
        std::fs::rename(crate::sidecar(&files[1]), crate::sidecar(&want[1])).unwrap();
        app.photos_renamed(&egui::Context::default(), &moved);
        let sorted = |v: &[PathBuf]| v.iter().cloned().collect::<std::collections::BTreeSet<_>>();
        assert_eq!(sorted(&app.files), sorted(&want));
        assert_eq!(app.collections[0].files, want);
        assert_eq!((app.collection.as_deref(), app.lib_sel.clone()), (Some("Best"), Some(want[1].clone())));
        assert_eq!(app.lib_multi, want[1..3]);
        app.undo_frames(true);
        assert_eq!((params_for(&want[1]).rating, crate::sidecar(&files[1]).exists()), (0, false), "undo knows the new name");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn words_that_could_not_be_saved_stay_in_the_field() {
        let (mut app, files, d) = roll("full", 1);
        // Something in the way of the photo's edits file.
        std::fs::create_dir(crate::sidecar(&files[0])).unwrap();
        app.load_info();
        app.info_text.2 = "precious".into();
        app.commit_words();
        app.load_info();
        assert_eq!(app.info_text.2, "precious");
        assert!(app.lib.say.take().is_some_and(|s| s.starts_with("Could not save 1 photo")));
        std::fs::remove_dir(crate::sidecar(&files[0])).unwrap();
        app.flush_info();
        assert_eq!(params_for(&files[0]).caption, "precious");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn thumbnails_on_screen_come_first_and_each_once() {
        let mut q = ThumbQueue::new(paths(&["a", "b", "c", "d", "e"]));
        assert_eq!(q.next(&[]), Some("a".into()));
        let screen = paths(&["d", "e", "gone"]);
        assert_eq!([q.next(&screen), q.next(&screen), q.next(&screen)], [Some("d".into()), Some("e".into()), Some("b".into())]);
        assert_eq!([q.next(&screen), q.next(&screen)], [Some("c".into()), None]);
    }

    #[test]
    fn undo_puts_back_only_what_the_change_changed() {
        let was = Params { rating: 1, caption: "old".into(), ..Params::default() };
        let now = Params { rating: 4, ..was.clone() };
        // Edited and captioned since: undoing the stars leaves both.
        let mut later = Params { exposure: 1.5, caption: "new".into(), ..now.clone() };
        Marks::of(&now).step(&Marks::of(&was), &mut later);
        assert_eq!((later.rating, later.exposure, later.caption.as_str()), (1, 1.5, "new"));
    }

    #[test]
    fn keywords_of_several_photos_are_counted() {
        let t = |k: &[&str]| Texts { keywords: k.iter().map(|k| k.to_string()).collect(), ..Default::default() };
        assert_eq!(merge_keywords(&[t(&["Lisbon", "tram"]), t(&["lisbon"]), t(&[])]), [("Lisbon".to_string(), 2), ("tram".to_string(), 1)]);
    }

    #[test]
    fn results_keep_the_order_of_the_files() {
        let files: Vec<PathBuf> = (0..100).map(|i| PathBuf::from(i.to_string())).collect();
        assert_eq!(side_by_side(&files, |f| f.clone()), files);
    }

    #[test]
    fn a_cull_does_not_remake_thumbnails() {
        let f = std::env::temp_dir().join("ferrotype-thumb-key.jpg");
        let key = |p: Option<Params>| super::super::thumb_cache(&f, &p);
        let base = Params::for_file(&f);
        let rated = Params { rating: 5, flag: 1, label: 2, keywords: vec!["x".into()], caption: "c".into(), ..base.clone() };
        assert_eq!(key(Some(rated)), key(None));
        assert_ne!(key(Some(Params { exposure: 1.0, ..base })), key(None));
    }

    #[test]
    fn the_queue_wants_what_is_on_screen_and_as_many_more_as_there_is_room_for() {
        let files: Vec<PathBuf> = (0..10).map(|i| PathBuf::from(format!("{i}.jpg"))).collect();
        let on_screen = [files[7].clone()];
        let order: Vec<PathBuf> = [7, 0, 1, 2, 3, 4, 5, 6, 8, 9].iter().map(|i| files[*i].clone()).collect();
        // No room said: every picture is wanted, the one on screen first and the rest in the folder's order.
        let mut q = ThumbQueue::new(files.clone());
        let got: Vec<(PathBuf, bool)> = std::iter::from_fn(|| q.next_wanted(&on_screen)).collect();
        assert_eq!(got, order.iter().map(|f| (f.clone(), true)).collect::<Vec<_>>());
        // Room for three: the one on screen, the next three, and no more. Every photo is still handed out, once.
        let mut q = ThumbQueue::with_room(files.clone(), 3);
        let got: Vec<(PathBuf, bool)> = std::iter::from_fn(|| q.next_wanted(&on_screen)).collect();
        assert_eq!(got.iter().map(|g| g.0.clone()).collect::<Vec<_>>(), order);
        assert_eq!(got.iter().map(|g| g.1).collect::<Vec<_>>(), [true, true, true, true, false, false, false, false, false, false]);
        // No room at all: nothing is wanted but what comes on screen, whenever it does.
        let mut q = ThumbQueue::with_room(files.clone(), 0);
        assert_eq!(q.next_wanted(&[]), Some((files[0].clone(), false)));
        assert_eq!(q.next_wanted(&[files[5].clone()]), Some((files[5].clone(), true)));
        assert_eq!(q.next_wanted(&[files[5].clone()]), Some((files[1].clone(), false)));
    }
}
