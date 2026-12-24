//! The dialogs that bring photos in (Import), name them (Rename) and place them on the map (Geotag). Each says what
//! it is about to do, and why its button is off when it can't.
use super::*;
use crate::import::{ImportOpts, Job};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::mpsc::Receiver;

fn count(n: usize, one: &str) -> String {
    format!("{n} {one}{}", if n == 1 { "" } else { "s" })
}

fn name_of(p: &Path) -> String {
    p.file_name().map_or_else(|| p.display().to_string(), |n| n.to_string_lossy().to_string())
}

fn note(ui: &mut Ui, text: impl Into<String>, color: Color32) {
    ui.label(RichText::new(text).size(11.5).color(color));
}

/// A folder path to type, with a button to choose it instead.
fn folder_field(ui: &mut Ui, path: &mut String, hint: &str) {
    ui.allocate_ui_with_layout(vec2(ui.available_width(), 28.0), Layout::right_to_left(Align::Center), |ui| {
        if ui.button("Choose…").clicked()
            && let Some(f) = rfd::FileDialog::new().pick_folder()
        {
            *path = f.display().to_string();
        }
        ui.add(egui::TextEdit::singleline(path).hint_text(hint).desired_width(f32::INFINITY));
    });
}

/// Something in braces that isn't one of the name pieces: it would stay in the names as plain text.
fn unknown_piece(pattern: &str) -> Option<&str> {
    let mut rest = pattern;
    while let Some(a) = rest.find('{') {
        rest = &rest[a..];
        let Some(b) = rest.find('}') else { return Some(rest) };
        if !crate::output::NAME_TOKENS.iter().any(|(t, _)| *t == &rest[..=b]) {
            return Some(&rest[..=b]);
        }
        rest = &rest[b + 1..];
    }
    None
}

/// What to know about a name pattern before using it.
fn pattern_note(ui: &mut Ui, pattern: &str) {
    if let Some(p) = unknown_piece(pattern) {
        note(ui, format!("{p} isn't one of the pieces above: it stays as text."), TEXT);
    } else if !pattern.trim().is_empty() && !["{n}", "{name}", "{time}"].iter().any(|t| pattern.contains(t)) {
        note(ui, "Names that come out the same get -2, -3 and so on.", TEXT2);
    }
}

// ---------- import ----------

type ImportKey = (String, ImportOpts);

pub(super) struct ImportDlg {
    src: String,
    opts: ImportOpts,
    /// The plan, and the source and settings it was made for.
    plan: Option<(ImportKey, ImportPlan)>,
    /// Camera details of the photos on the card, read once (shared with the planning thread).
    shots: Arc<Mutex<HashMap<PathBuf, crate::lens::Shot>>>,
    /// A plan being made on a thread, and what it is for.
    planning: Option<(ImportKey, Receiver<ImportPlan>)>,
    /// The disks may have changed: plan again, showing the last plan meanwhile.
    again: bool,
    /// The source and settings last seen, and when they changed, so planning waits for typing to pause.
    seen: ImportKey,
    changed: f64,
    /// Cards plugged in, and when that was last looked at.
    cards: (f64, Vec<PathBuf>),
}

/// What an import would do.
#[derive(Default)]
struct ImportPlan {
    jobs: Vec<Job>,
    /// How many of them are still to copy, and their size.
    new: usize,
    bytes: u64,
    /// Why it can't start.
    problem: Option<String>,
    /// The photo folder doesn't exist yet.
    makes_dest: bool,
}

/// The source and settings as typed, without stray spaces and with ~ spelled out.
fn tidied(src: &str, o: &ImportOpts) -> ImportKey {
    let home = std::env::var(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).unwrap_or_default();
    let path = |s: &str| match s.trim().strip_prefix('~') {
        Some(rest) if !home.is_empty() && (rest.is_empty() || rest.starts_with(['/', '\\'])) => format!("{home}{rest}"),
        _ => s.trim().to_string(),
    };
    (path(src), ImportOpts { dest: path(&o.dest), backup: path(&o.backup), ..o.clone() })
}

/// What stands in the way of an import, as the dialog says it. It asks the disks, so it runs on the planning thread.
fn import_problem(src: &str, o: &ImportOpts) -> Option<String> {
    let real = |p: &Path| p.ancestors().find_map(|a| Some(std::fs::canonicalize(a).ok()?.join(p.strip_prefix(a).ok()?))).unwrap_or_else(|| p.to_path_buf());
    let (from, to, second) = (Path::new(src), Path::new(&o.dest), Path::new(&o.backup));
    let whole = "Give the whole path, or use Choose…";
    if src.is_empty() {
        Some("Choose a card or folder to import from.".into())
    } else if !from.is_dir() {
        Some(format!("There is no folder {src}. Is the card still in?"))
    } else if o.dest.is_empty() {
        Some("Choose the folder the photos go to.".into())
    } else if !to.is_absolute() {
        Some(format!("{} isn't a full folder path. {whole}", o.dest))
    } else if to.is_file() {
        Some(format!("{} is a file. The photos need a folder to go to.", o.dest))
    } else if real(to).starts_with(real(from)) {
        Some("The photos would go into the folder they come from. Choose another folder under To.".into())
    } else if o.backup.is_empty() {
        None
    } else if !second.is_dir() {
        // Made by itself it could land on this computer's own disk, where the drive usually shows up.
        Some(format!("The folder for the second copy, {}, isn't there. Connect its drive, choose another, or switch the second copy off.", o.backup))
    } else if real(second) == real(to) {
        Some("The second copy would go to the same folder as the photos. Choose another folder for it.".into())
    } else if real(second).starts_with(real(from)) {
        Some("The second copy would go into the folder the photos come from. Choose another folder for it.".into())
    } else {
        None
    }
}

fn plan_import(key: &ImportKey, shots: &mut HashMap<PathBuf, crate::lens::Shot>) -> ImportPlan {
    let (src, o) = tidied(&key.0, &key.1);
    if let Some(p) = import_problem(&src, &o) {
        return ImportPlan { problem: Some(p), ..Default::default() };
    }
    let jobs = crate::import::plan_cached(Path::new(&src), &o, shots);
    let bytes = jobs.iter().filter(|j| !j.known).filter_map(|j| Some(std::fs::metadata(&j.from).ok()?.len())).sum();
    ImportPlan { new: jobs.iter().filter(|j| !j.known).count(), jobs, bytes, problem: None, makes_dest: !Path::new(&o.dest).is_dir() }
}

/// "840 MB", "12.3 GB".
fn size_text(bytes: u64) -> String {
    let mb = bytes as f64 / 1e6;
    if mb >= 1000.0 { format!("{:.1} GB", mb / 1000.0) } else { format!("{:.0} MB", mb.ceil()) }
}

impl ImportPlan {
    /// What the import will do, or why it can't.
    fn text(&self, o: &ImportOpts) -> String {
        if let Some(p) = &self.problem {
            return p.clone();
        }
        let n = self.jobs.len();
        let Some(first) = self.jobs.iter().find(|j| !j.known) else {
            return match (n, o.skip_known) {
                (0, _) => "No photos in that folder or the folders in it.".into(),
                (_, true) => format!("Nothing new: {} imported before.", if n == 1 { "the one photo there was".into() } else { format!("all {n} photos there were") }),
                (_, false) => "Nothing to do: these photos are in the folder under To already.".into(),
            };
        };
        let to = first.to.strip_prefix(&tidied("", o).1.dest).unwrap_or(&first.to).display().to_string();
        let which = if self.new == n { count(n, "photo") } else { format!("{} of {n} photos (the rest are imported already)", self.new) };
        format!("{which}, {}. The first becomes {to}.{}", size_text(self.bytes), if self.makes_dest { " The folder under To will be made." } else { "" })
    }
}

impl App {
    pub(super) fn open_import(&mut self) {
        // The source is filled in with the first card found, when the window first looks.
        self.import_dlg = Some(ImportDlg { src: String::new(), opts: ImportOpts::load(), plan: None, shots: Default::default(), planning: None, again: false, seen: Default::default(), changed: 0.0, cards: (f64::NEG_INFINITY, vec![]) });
    }

    /// Import from a card: where from, where to, folders and names, a backup copy, then copy on a thread.
    pub(super) fn import_window(&mut self, ctx: &egui::Context) {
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
            let cards = crate::import::cards();
            // A folder that wasn't there may be now: the card or the backup drive has just been connected.
            if d.cards.1 != cards || d.plan.as_ref().is_some_and(|p| p.1.problem.is_some()) {
                d.again = true;
            }
            d.cards = (now, cards);
            if first && d.src.is_empty() && let Some(c) = d.cards.1.first() {
                d.src = c.display().to_string();
            }
        }
        ctx.request_repaint_after(std::time::Duration::from_secs(2));
        if let Some((k, rx)) = &d.planning
            && let Ok(plan) = rx.try_recv()
        {
            d.plan = Some((k.clone(), plan));
            d.planning = None;
        }
        let looking = d.plan.as_ref().is_none_or(|p| p.0 != want);
        if (looking || d.again) && d.planning.is_none() {
            let wait = 0.4 - (now - d.changed);
            if wait > 0.0 {
                ctx.request_repaint_after(std::time::Duration::from_secs_f64(wait));
            } else {
                d.again = false;
                let (tx, rx) = mpsc::channel();
                let (key, shots, c2) = (want.clone(), d.shots.clone(), ctx.clone());
                std::thread::spawn(move || {
                    let mut cache = std::mem::take(&mut *shots.lock().unwrap());
                    let plan = plan_import(&key, &mut cache);
                    *shots.lock().unwrap() = cache;
                    let _ = tx.send(plan);
                    c2.request_repaint();
                });
                d.planning = Some((want.clone(), rx));
            }
        }
        let mut go = false;
        let busy = self.import_busy;
        let open = dialog(ctx, "import", "Import photos", 420.0, |ui| {
            ui.spacing_mut().item_spacing.y = 8.0;
            ui.label(caps("From"));
            folder_field(ui, &mut d.src, "A memory card's DCIM folder, or any folder");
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
            folder_field(ui, &mut d.opts.dest, "Your photo folder");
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
                pattern_note(ui, &d.opts.name);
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
            ui.add_space(4.0);
            let plan = d.plan.as_ref().filter(|_| !looking).map(|p| &p.1);
            // Room for two lines, so the window doesn't move about while a path is typed.
            ui.allocate_ui_with_layout(vec2(ui.available_width(), 32.0), Layout::top_down(Align::Min), |ui| {
                ui.set_min_size(vec2(ui.available_width(), 32.0));
                match plan {
                    None => note(ui, "Looking for photos…", TEXT2),
                    Some(p) => note(ui, p.text(&d.opts), if p.problem.is_some() { TEXT } else { TEXT2 }),
                }
            });
            note(ui, "Nothing on the card is changed or deleted.", TEXT3);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let new = plan.map_or(0, |p| p.new);
                let verb = if new > 0 { format!("Import {}", count(new, "photo")) } else { "Import".into() };
                go = primary(ui, &verb, new > 0 && !busy).on_disabled_hover_text(if busy { "Another import is still running" } else { "The line above says what is missing" }).clicked();
            });
        });
        if go && let Some(d) = self.import_dlg.take() {
            d.opts.save();
            let jobs: Vec<Job> = d.plan.map(|p| p.1.jobs).unwrap_or_default().into_iter().filter(|j| !j.known).collect();
            self.import_busy = true;
            let (tx, ctx2, o) = (self.tx.clone(), ctx.clone(), tidied("", &d.opts).1);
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

    /// An import finished: say how it went, and show the photos. Someone who went on editing meanwhile isn't taken
    /// away from it.
    pub(super) fn imported(&mut self, ctx: &egui::Context, done: Vec<PathBuf>, errs: &[String]) {
        self.import_busy = false;
        let folders: BTreeSet<PathBuf> = done.iter().filter_map(|f| f.parent()).map(Path::to_path_buf).collect();
        let shown = self.module == Module::Library || self.files.is_empty();
        match folders.first() {
            Some(d) if shown && folders.len() == 1 => self.open_path(ctx, d),
            Some(_) if shown => {
                self.show_files(ctx, done.clone(), None);
                self.collection = Some("Just imported".into());
            }
            _ => {}
        }
        self.status = import_result(done.len(), &folders, errs);
    }
}

fn import_result(n: usize, folders: &BTreeSet<PathBuf>, errs: &[String]) -> String {
    let mut s = match folders.first() {
        None => "Nothing was imported".to_string(),
        Some(d) if folders.len() == 1 => format!("Imported {} into {}", count(n, "photo"), d.display()),
        Some(_) => format!("Imported {} into {} folders", count(n, "photo"), folders.len()),
    };
    // The second copy's troubles are their own: those photos did arrive.
    let (second, first): (Vec<&String>, Vec<&String>) = errs.iter().partition(|e| e.starts_with("backup: "));
    if let Some(e) = first.first() {
        s += &format!(". {} could not be copied: {e}", first.len());
    }
    if let Some(e) = second.first() {
        s += &format!(". {} no second copy: {}", if second.len() == 1 { "1 has".into() } else { format!("{} have", second.len()) }, e.trim_start_matches("backup: "));
    }
    s
}

// ---------- rename ----------

/// The rename window's plan: worked out on a thread for the whole selection, since it reads every photo's date and
/// a preview of a few photos alone would guess wrong about names that are taken.
#[derive(Default)]
pub(super) struct Naming {
    ready: bool,
    /// The files are moving. The window stays until they have their new names.
    running: bool,
    /// Virtual copies chosen: they have no file to rename.
    copies: usize,
    seen: (String, String),
    changed: f64,
    planning: Option<((String, String), Receiver<Vec<(PathBuf, PathBuf)>>)>,
    plan: Option<((String, String), Vec<(PathBuf, PathBuf)>)>,
}

impl App {
    /// Batch rename: pattern with tokens, a live preview, then rename on a background thread.
    pub(super) fn rename_window(&mut self, ctx: &egui::Context) {
        let Some(mut d) = self.rename_dlg.take() else { return };
        if d.previewed.running {
            // Over the page, so that nothing is done to the photos meanwhile: a star given to one now would be saved
            // as all the edits it has, since its own are on their way to another name.
            dialog(ctx, "rename", "Renaming…", 380.0, |ui| {
                ui.horizontal(|ui| {
                    ui.spinner();
                    note(ui, "The photos and their edits are getting their new names.", TEXT2);
                });
            });
            self.rename_dlg = Some(d);
            return;
        }
        let first = !d.previewed.ready;
        if first {
            d.previewed.ready = true;
            // Numbered in the order on screen.
            let mut files = self.in_shown_order(&d.files);
            files.extend(d.files.iter().filter(|f| !self.files.contains(f)).cloned());
            let all = files.len();
            files.retain(|f| load::copy_of(f).is_none());
            d.previewed.copies = all - files.len();
            d.files = files;
            if d.pattern.is_empty() {
                d.pattern = self.lib.prefs.rename.clone();
            }
        }
        let key = (d.pattern.clone(), d.roll.clone());
        let now = ctx.input(|i| i.time);
        let s = &mut d.previewed;
        if s.seen != key {
            (s.seen, s.changed) = (key.clone(), now);
        }
        if let Some((k, rx)) = &s.planning
            && let Ok(plan) = rx.try_recv()
        {
            let photos: HashSet<&PathBuf> = d.files.iter().collect();
            d.preview = plan.iter().filter(|(a, _)| photos.contains(a)).map(|(a, b)| (name_of(a), name_of(b))).collect();
            s.plan = Some((k.clone(), plan));
            s.planning = None;
        }
        let blank = d.pattern.trim().is_empty();
        let planned = s.plan.as_ref().is_some_and(|p| p.0 == key);
        if !planned && !blank && s.planning.is_none() && !d.files.is_empty() {
            let wait = 0.25 - (now - s.changed);
            if wait > 0.0 && s.plan.is_some() {
                ctx.request_repaint_after(std::time::Duration::from_secs_f64(wait));
            } else {
                let (tx, rx) = mpsc::channel();
                let (files, k, c2) = (d.files.clone(), key.clone(), ctx.clone());
                std::thread::spawn(move || {
                    let _ = tx.send(crate::rename::plan(&files, &k.0, &k.1));
                    c2.request_repaint();
                });
                s.planning = Some((key.clone(), rx));
            }
        }
        let copies = s.copies;
        let mut go = false;
        let open = dialog(ctx, "rename", &format!("Rename {}", count(d.files.len(), "photo")), 380.0, |ui| {
            ui.spacing_mut().item_spacing.y = 6.0;
            ui.label(caps("New name"));
            let field = ui.add(egui::TextEdit::singleline(&mut d.pattern).hint_text("For example {date}-{n}").desired_width(f32::INFINITY));
            if first {
                field.request_focus();
            }
            token_chips(ui, &mut d.pattern);
            ui.allocate_ui_with_layout(vec2(ui.available_width(), 16.0), Layout::top_down(Align::Min), |ui| {
                ui.set_min_height(16.0);
                pattern_note(ui, &d.pattern);
            });
            if d.pattern.contains("{roll}") {
                ui.add(egui::TextEdit::singleline(&mut d.roll).hint_text("Roll number, for {roll}").desired_width(f32::INFINITY));
            }
            ui.add_space(4.0);
            ui.label(caps("Preview"));
            let line = |ui: &mut Ui, (a, b): &(String, String)| ui.add(egui::Label::new(RichText::new(format!("{a}  →  {b}")).monospace().size(11.5).color(if planned { TEXT2 } else { TEXT3 })).truncate());
            // Always as tall as a full preview, so the window doesn't move about while a name is typed.
            let ok = ui.allocate_ui_with_layout(vec2(ui.available_width(), 126.0), Layout::top_down(Align::Min), |ui| {
                ui.set_min_size(vec2(ui.available_width(), if d.files.len() > 1 { 126.0 } else { 32.0 }));
                if d.files.is_empty() {
                    note(ui, "A virtual copy has no file of its own. Rename its photo, and the copy follows.", TEXT);
                    return false;
                }
                if blank {
                    note(ui, "Type a name, or put one together from the pieces above.", TEXT);
                    return false;
                }
                if d.preview.is_empty() {
                    note(ui, if planned { "Nothing to rename: the photos have these names already." } else { "Working out the names…" }, if planned { TEXT } else { TEXT2 });
                    return false;
                }
                // The last names worked out stay, dimmed, until the new ones are ready.
                for p in d.preview.iter().take(4) {
                    line(ui, p);
                }
                if let Some(last) = d.preview.get(4..).and_then(|r| r.last()) {
                    if d.preview.len() > 5 {
                        note(ui, "…", TEXT3);
                    }
                    line(ui, last);
                }
                planned
            }).inner;
            if ok && d.preview.len() < d.files.len() {
                note(ui, format!("{} of {} change; the rest have these names already.", d.preview.len(), d.files.len()), TEXT2);
            }
            ui.add_space(4.0);
            if copies > 0 && !d.files.is_empty() {
                note(ui, "Virtual copies take the new name of their photo.", TEXT2);
            }
            note(ui, "Edits, Lightroom .xmp files and virtual copies are renamed too, and RAW+JPEG pairs keep matching names. Undo last rename, under File, puts the names back.", TEXT2);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                go = primary(ui, "Rename", ok).on_disabled_hover_text("There is nothing to rename yet").clicked();
            });
            go |= ok && field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
        });
        if go && self.ready_to_move() && let Some((_, plan)) = d.previewed.plan.take() {
            self.lib.prefs.rename = d.pattern.clone();
            self.lib.prefs.save();
            d.previewed.running = true;
            self.rename_dlg = Some(d);
            self.start_rename(ctx, plan);
        } else if open {
            self.rename_dlg = Some(d);
        }
    }

    /// Rename on a thread; `Msg::Renamed` ends it.
    fn start_rename(&mut self, ctx: &egui::Context, plan: Vec<(PathBuf, PathBuf)>) {
        let (tx, ctx) = (self.tx.clone(), ctx.clone());
        self.status = "Renaming…".into();
        std::thread::spawn(move || {
            let _job = crate::saver::job("Renaming");
            // Until `Msg::Renamed` is taken in: an edit saved while the files move would land under an old name.
            let dirs: Vec<PathBuf> = plan.iter().filter_map(|(f, _)| f.parent()).collect::<BTreeSet<_>>().into_iter().map(Path::to_path_buf).collect();
            dirs.iter().for_each(|d| crate::saver::pause(d));
            let r = caught(|| crate::rename::apply(&plan).map(|_| plan));
            let _ = tx.send(Msg::Renamed(dirs, r));
            ctx.request_repaint();
        });
    }

    pub(super) fn renaming(&self) -> bool {
        self.rename_dlg.as_ref().is_some_and(|d| d.previewed.running)
    }

    /// The files have moved, or not: edits that waited go to the names the photos have now.
    pub(super) fn renamed(&mut self, dirs: &[PathBuf], r: &Result<Vec<(PathBuf, PathBuf)>, String>) {
        crate::saver::renamed(dirs, |f| crate::rename::moved_to(r.as_ref().ok()?, f));
        self.rename_dlg = None;
    }

    /// Closing the window: a rename under way ends first, or photos would be left without either name.
    pub(super) fn finish_rename(&mut self) {
        let until = std::time::Instant::now() + std::time::Duration::from_secs(60);
        while self.renaming() && let Ok(m) = self.rx.recv_timeout(until.saturating_duration_since(std::time::Instant::now())) {
            if let Msg::Renamed(dirs, r) = m {
                self.renamed(&dirs, &r);
            }
        }
    }
}

// ---------- geotag ----------

/// The geotag window: a GPX track, the photos to place (with their camera-clock capture times) and the camera
/// clock's offset from UTC in minutes.
pub(super) struct GeoDlg {
    name: String,
    track: Vec<crate::geotag::Point>,
    files: Vec<(PathBuf, Option<i64>)>,
    offset: i32,
    /// Those that have a place already.
    had: HashSet<PathBuf>,
}

/// "2026-05-04 12:00" for seconds since 2000-01-01.
fn when(t: i64) -> String {
    // The day is found by counting on from an estimate that is never too late.
    let (days, secs) = (t.div_euclid(86400), t.rem_euclid(86400));
    let start = |y: i64, m: i64| crate::geotag::civil_seconds(y, m, 1, 0, 0, 0).div_euclid(86400);
    let mut y = 2000 + days.div_euclid(366);
    while start(y + 1, 1) <= days {
        y += 1;
    }
    let m = (1..=12).rev().find(|m| start(y, *m) <= days).unwrap_or(1);
    format!("{y}-{m:02}-{:02} {:02}:{:02}", days - start(y, m) + 1, secs / 3600, secs / 60 % 60)
}

/// "2026-05-04 12:00 to 13:10", with the second date when it differs.
fn span(a: i64, b: i64) -> String {
    let (a, b) = (when(a), when(b));
    if a == b {
        return a;
    }
    let same = a[..a.len() - 5] == b[..b.len() - 5];
    format!("{a} to {}", if same { &b[b.len() - 5..] } else { &b })
}

/// "UTC", "UTC+5:30", "UTC−0:30".
fn zone(minutes: i32) -> String {
    match minutes {
        0 => "UTC".into(),
        m => format!("UTC{}{}:{:02}", if m < 0 { '−' } else { '+' }, m.abs() / 60, m.abs() % 60),
    }
}

impl App {
    /// Pick a GPX track, then read it and the capture times of `files` off the UI thread.
    pub(super) fn start_geotag(&mut self, ctx: &egui::Context, files: Vec<PathBuf>) {
        let Some(gpx) = rfd::FileDialog::new().set_title("Choose a GPX track").add_filter("GPX track", &["gpx", "GPX"]).pick_file() else { return };
        self.read_track(ctx, gpx, files);
    }

    fn read_track(&mut self, ctx: &egui::Context, gpx: PathBuf, files: Vec<PathBuf>) {
        self.status = "Reading the track…".into();
        let (tx, ctx) = (self.tx.clone(), ctx.clone());
        std::thread::spawn(move || {
            let r = crate::geotag::read_gpx(&gpx).map_err(|e| format!("{}: {e}", name_of(&gpx))).map(|track| {
                let files: Vec<(PathBuf, Option<i64>)> = files.par_iter().filter(|f| load::copy_of(f).is_none())
                    .map(|f| (f.clone(), crate::lens::shot(f).and_then(|s| crate::geotag::camera_seconds(&s.taken)))).collect();
                let had = files.par_iter().filter(|(f, _)| read_params(f).is_some_and(|p| p.gps.is_some())).map(|(f, _)| f.clone()).collect();
                let times: Vec<i64> = files.iter().filter_map(|f| f.1).collect();
                let offset = crate::geotag::guess_offset(&track, &times);
                GeoDlg { name: name_of(&gpx), track, files, offset, had }
            });
            let _ = tx.send(Msg::Geo(r));
            ctx.request_repaint();
        });
    }

    pub(super) fn geotag_window(&mut self, ctx: &egui::Context) {
        let Some(d) = &mut self.geo_dlg else { return };
        let placed: HashMap<PathBuf, crate::geotag::Gps> = d.files.iter()
            .filter_map(|(f, t)| Some((f.clone(), crate::geotag::locate(&d.track, (*t)? - d.offset as i64 * 60)?))).collect();
        let times: Vec<i64> = d.files.iter().filter_map(|f| f.1).collect();
        let mut go = false;
        let open = dialog(ctx, "geotag", "Geotag from a GPX track", 380.0, |ui| {
            ui.spacing_mut().item_spacing.y = 6.0;
            // Both times side by side: the commonest mistake is the track of another day.
            egui::Grid::new("geo_times").num_columns(2).spacing(vec2(12.0, 4.0)).show(ui, |ui| {
                let mut row = |a: &str, b: String| {
                    ui.label(RichText::new(a).size(12.0).color(LABEL));
                    ui.label(RichText::new(b).monospace().size(12.0).color(TEXT2));
                    ui.end_row();
                };
                if let (Some(a), Some(b)) = (d.track.first(), d.track.last()) {
                    row("Track", format!("{} UTC", span(a.t, b.t)));
                }
                if let (Some(a), Some(b)) = (times.iter().min(), times.iter().max()) {
                    row("Photos", format!("{} camera", span(*a, *b)));
                }
            });
            note(ui, format!("{}, {}", d.name, count(d.track.len(), "point")), TEXT3);
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.label(RichText::new("Camera clock").size(12.0).color(LABEL));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui.add_enabled(!times.is_empty(), egui::Button::new("Guess")).on_hover_text("Finds the time zone that puts the most photos on the track").clicked() {
                        d.offset = crate::geotag::guess_offset(&d.track, &times);
                    }
                    if ui.add(egui::Button::new("+").min_size(vec2(24.0, 24.0))).on_hover_text("A quarter of an hour later").clicked() {
                        d.offset = (d.offset + 15).min(14 * 60);
                    }
                    ui.label(RichText::new(zone(d.offset)).monospace().size(12.0));
                    if ui.add(egui::Button::new("−").min_size(vec2(24.0, 24.0))).on_hover_text("A quarter of an hour earlier").clicked() {
                        d.offset = (d.offset - 15).max(-14 * 60);
                    }
                });
            });
            note(ui, "The time zone the camera's clock was set to. A camera an hour fast in UTC+1 is UTC+2.", TEXT2);
            ui.add_space(6.0);
            let no_time = d.files.len() - times.len();
            let mut msg = if d.files.is_empty() {
                "There are no photos to place. A virtual copy has the place of its photo.".into()
            } else if times.is_empty() {
                "None of these photos say when they were taken, so they can't be matched to the track.".into()
            } else if placed.is_empty() {
                "No photo was taken during the track. Is it from the same day, and is the camera clock right?".into()
            } else {
                format!("{} of {} fall on the track.", placed.len(), count(d.files.len(), "photo"))
            };
            if no_time > 0 && !times.is_empty() {
                msg += &format!(" {no_time} {} no capture time.", if no_time == 1 { "has" } else { "have" });
            }
            let again = d.had.iter().filter(|f| placed.contains_key(*f)).count();
            if again > 0 {
                msg += &format!(" {again} {} a place already, which this replaces.", if again == 1 { "has" } else { "have" });
            }
            ui.label(RichText::new(msg).size(12.0));
            note(ui, "Places are saved with the edits. Prints include them only when you switch on Location in Print.", TEXT2);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let verb = if placed.is_empty() { "Place photos".into() } else { format!("Place {}", count(placed.len(), "photo")) };
                go = primary(ui, &verb, !placed.is_empty()).clicked();
            });
        });
        if go {
            let files: Vec<PathBuf> = d.files.iter().map(|f| f.0.clone()).filter(|f| placed.contains_key(f)).collect();
            self.organise_each("places", &files, |f, p| p.gps = placed.get(f).map(|g| (*g).into()));
            self.status = format!("Placed {} on the map", count(files.len(), "photo"));
        }
        if go || !open {
            self.geo_dlg = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_page_is_covered_until_renamed_photos_have_their_names() {
        let d = std::env::temp_dir().join(format!("ferrotype-dialogs-rename-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let (a, b) = (d.join("a.jpg"), d.join("b.jpg"));
        std::fs::write(&a, b"").unwrap();
        crate::write_params(&a, &Params { exposure: 1.0, ..Default::default() }).unwrap();
        let (mut app, ctx) = (App::new(), egui::Context::default());
        app.files = vec![a.clone()];
        app.rename_dlg = Some(RenameDlg { files: vec![a.clone()], pattern: "b".into(), roll: String::new(), preview: vec![], previewed: Naming { running: true, ..Default::default() } });
        app.start_rename(&ctx, crate::rename::plan(std::slice::from_ref(&a), "b", ""));
        let esc = egui::Event::Key { key: egui::Key::Escape, physical_key: None, pressed: true, repeat: false, modifiers: Default::default() };
        for events in [vec![], vec![], vec![esc], vec![]] {
            let _ = ctx.run_ui(egui::RawInput { events, ..Default::default() }, |ui| app.rename_window(ui.ctx()));
            assert!(app.renaming());
        }
        assert!(ctx.memory(|m| m.top_modal_layer().is_some()), "no star or edit can be given meanwhile");
        app.finish_rename();
        assert!(!app.renaming());
        assert_eq!(crate::params_for(&b).exposure, 1.0);
        assert!(!a.exists() && !crate::sidecar(&a).exists());
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn times_and_zones_read_well() {
        use crate::geotag::civil_seconds;
        for (y, m, d) in [(1999, 12, 31), (2000, 1, 1), (2000, 2, 29), (2024, 12, 31), (2026, 5, 4), (2027, 1, 1), (2060, 3, 1)] {
            assert_eq!(when(civil_seconds(y, m, d, 9, 5, 59)), format!("{y}-{m:02}-{d:02} 09:05"));
        }
        let t = civil_seconds(2026, 5, 4, 12, 0, 0);
        assert_eq!(span(t, t + 4200), "2026-05-04 12:00 to 13:10");
        assert_eq!(span(t, t + 20), "2026-05-04 12:00");
        assert_eq!(span(t, t + 86400), "2026-05-04 12:00 to 2026-05-05 12:00");
        assert_eq!([zone(0), zone(330), zone(-30), zone(-570)], ["UTC", "UTC+5:30", "UTC−0:30", "UTC−9:30"]);
    }

    #[test]
    fn unknown_name_pieces_are_noticed() {
        assert_eq!(unknown_piece("{date}-{n}"), None);
        assert_eq!(unknown_piece("trip"), None);
        assert_eq!(unknown_piece("{date}-{number}"), Some("{number}"));
        assert_eq!(unknown_piece("{date}-{n"), Some("{n"));
    }

    #[test]
    fn an_import_that_would_go_wrong_says_why() {
        let dir = std::env::temp_dir().join(format!("ft-import-why-{}", std::process::id()));
        for d in ["card/DCIM", "photos", "drive"] {
            std::fs::create_dir_all(dir.join(d)).unwrap();
        }
        let at = |s: &str| dir.join(s).display().to_string();
        let o = |dest: &str, backup: &str| ImportOpts { dest: dest.into(), backup: backup.into(), ..Default::default() };
        let why = |src: &str, o: &ImportOpts| import_problem(src, o).unwrap_or_default();
        assert_eq!(why(&at("card"), &o(&at("photos"), "")), "");
        assert_eq!(why(&at("card"), &o(&at("photos/new/deep"), &at("drive"))), "", "a folder to be made is fine");
        assert!(why("", &o(&at("photos"), "")).starts_with("Choose a card"));
        assert!(why(&at("gone"), &o(&at("photos"), "")).starts_with("There is no folder"));
        assert!(why(&at("card"), &o("", "")).starts_with("Choose the folder"));
        assert!(why(&at("card"), &o("Pictures", "")).contains("isn't a full folder path"));
        assert!(why(&at("card"), &o(&at("card/DCIM/new"), "")).starts_with("The photos would go into"));
        // A backup beside the photos would quietly be no backup at all.
        assert!(why(&at("card"), &o(&at("photos"), &at("photos"))).contains("same folder"));
        assert!(why(&at("card"), &o(&at("photos"), &at("unplugged"))).contains("isn't there"));
        assert!(why(&at("card"), &o(&at("photos"), &at("card"))).contains("come from"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_import_reports_what_happened() {
        let one: BTreeSet<PathBuf> = [PathBuf::from("/p/a")].into();
        let two: BTreeSet<PathBuf> = [PathBuf::from("/p/a"), PathBuf::from("/p/b")].into();
        assert_eq!(import_result(1, &one, &[]), "Imported 1 photo into /p/a");
        assert_eq!(import_result(12, &two, &["x.jpg: full".into()]), "Imported 12 photos into 2 folders. 1 could not be copied: x.jpg: full");
        assert_eq!(import_result(2, &one, &["backup: d: full".into(), "backup: e: full".into()]), "Imported 2 photos into /p/a. 2 have no second copy: d: full");
        assert_eq!(import_result(0, &BTreeSet::new(), &["x: gone".into()]), "Nothing was imported. 1 could not be copied: x: gone");
    }
}
