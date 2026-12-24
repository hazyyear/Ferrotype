//! The app and the disk: telling you when edits can't be saved, closing the window without losing any, and catching
//! up with what other programs did to the folder while you were in them.
use super::*;
use crate::saver::{self, News};
use std::collections::HashMap;
use std::time::Duration;

#[derive(Default)]
pub(super) struct DiskUi {
    /// The open photo's edits file could not be read, so it started fresh.
    pub damaged: bool,
    /// Whether the window was the active one at the last frame.
    active: Option<bool>,
    /// What the folder held when the window was left (made on a thread).
    left: Arc<Mutex<Option<(PathBuf, Listing)>>>,
    /// The window was asked to close, and something is still to be done first.
    closing: bool,
    /// Running work was told to end early.
    stopping: bool,
    quit: bool,
}

/// The photos of a folder and their edits files, with the time and size of each.
type Listing = HashMap<PathBuf, Stamp>;

/// What other programs changed in the folder.
pub(super) struct Away {
    dir: PathBuf,
    added: Vec<PathBuf>,
    gone: Vec<PathBuf>,
    /// Photos whose picture or edits changed.
    changed: Vec<PathBuf>,
    /// The open photo's file was written.
    repainted: bool,
    /// The open photo's edits as something else saved them.
    edits: Option<(PathBuf, Params)>,
    /// The folder can't be read any more, and why.
    unreadable: Option<String>,
}

fn listing(dir: &Path) -> std::io::Result<Listing> {
    let mut out = Listing::new();
    for e in std::fs::read_dir(dir)?.flatten() {
        let p = e.path();
        let edits = p.extension().is_some_and(|x| x.eq_ignore_ascii_case("json") || x.eq_ignore_ascii_case("xmp"));
        if (edits || load::is_supported(&p))
            && let Ok(m) = std::fs::metadata(&p)
            && m.is_file()
        {
            out.insert(p, (m.modified().ok(), m.len()));
        }
    }
    Ok(out)
}

/// The photos in `l`, virtual copies included, with the stamps of everything their picture and edits come from.
fn photos(l: &Listing) -> HashMap<PathBuf, [Option<Stamp>; 3]> {
    let at = |p: &Path| l.get(p).copied();
    l.keys().filter_map(|f| {
        if load::is_supported(f) {
            return Some((f.clone(), [at(f), at(&crate::sidecar(f)), at(&crate::xmp_path(f))]));
        }
        let copy = PathBuf::from(f.to_str()?.strip_suffix(".ferrotype.json")?);
        let orig = load::copy_of(&copy)?;
        l.contains_key(&orig).then(|| (copy, [at(&orig), at(f), None]))
    }).collect()
}

/// Compare the folder with what it held. Files still being copied into it are waited for (half a minute at most;
/// one that takes longer is left for the next time).
fn since(dir: PathBuf, before: &Listing, open: Option<PathBuf>) -> Option<Away> {
    let nothing = |dir| Away { dir, added: vec![], gone: vec![], changed: vec![], repainted: false, edits: None, unreadable: None };
    let mut now = match listing(&dir) {
        Ok(l) => l,
        Err(e) => return Some(Away { unreadable: Some(saver::why(&e)), ..nothing(dir) }),
    };
    let moving = |a: &Listing, b: &Listing| -> Vec<PathBuf> { b.iter().filter(|(p, s)| a.get(*p) != Some(s) && before.get(*p) != Some(s) && load::is_supported(p)).map(|(p, _)| p.clone()).collect() };
    let mut unfinished = moving(before, &now);
    for _ in 0..30 {
        if unfinished.is_empty() {
            break;
        }
        std::thread::sleep(Duration::from_secs(1));
        let Ok(next) = listing(&dir) else { break };
        unfinished = moving(&now, &next);
        now = next;
    }
    unfinished.iter().for_each(|f| { now.remove(f); });
    let (old, new) = (photos(before), photos(&now));
    let mut added: Vec<PathBuf> = new.keys().filter(|f| !old.contains_key(*f)).cloned().collect();
    load::sort_photos(&mut added);
    let gone: Vec<PathBuf> = old.keys().filter(|f| !new.contains_key(*f) && !unfinished.contains(f)).cloned().collect();
    let changed: Vec<PathBuf> = new.iter().filter(|(f, s)| old.get(*f).is_some_and(|o| o != *s)).map(|(f, _)| f.clone()).collect();
    let open = open.filter(|f| changed.contains(f));
    let repainted = open.as_ref().is_some_and(|f| old[f][0] != new[f][0]);
    // This window's own saves are changes of the file too: only another's count.
    let edits = open.filter(|f| saver::held(f).is_none()).and_then(|f| {
        let file = std::fs::read(crate::sidecar(&f));
        let xmp_changed = old[&f][2] != new[&f][2];
        if saver::known(&f).is_none_or(|k| k == saver::Seen::of(&file)) && !xmp_changed {
            return None;
        }
        let p = read_params(&f)?;
        Some((f, p))
    });
    let any = !(added.is_empty() && gone.is_empty() && changed.is_empty());
    any.then(|| Away { added, gone, changed, repainted, edits, ..nothing(dir) })
}

fn name(p: &Path) -> String {
    p.file_name().unwrap_or_default().to_string_lossy().into_owned()
}

fn photos_n(n: usize) -> String {
    format!("{n} photo{}", if n == 1 { "" } else { "s" })
}

impl App {
    /// Every frame: say what the saver has to say.
    pub(super) fn disk_poll(&mut self) {
        for n in saver::news() {
            self.status = match n {
                News::Refused(p, why) => format!("Edits not saved: {why} ({}). Ferrotype keeps them and tries again", name(&p)),
                News::Caught => "Your edits are saved now".into(),
                News::Xmp(p, why) => format!("The edits are saved, but {} (for Lightroom) could not be updated: {why}", name(&p)),
                News::Clash(p, kept) => {
                    if self.current.as_ref() == Some(&p) {
                        // They are in the file already: part of the photo, not an edit to undo.
                        for q in self.history.iter_mut().chain([&mut self.params]) {
                            q.snapshots.extend(kept.iter().cloned());
                        }
                    }
                    format!("The edits to {} were also changed outside this window. That version is kept under Snapshots", name(&p))
                }
            };
        }
    }

    /// Notice the window being left and returned to. Called from `App::logic`: minimised, the window draws no frames.
    pub(super) fn window_left(&mut self, ctx: &egui::Context) {
        let active = ctx.input(|i| i.raw.focused);
        let was = self.disk.active.replace(active);
        if was == Some(active) || was.is_none() {
            return;
        }
        let Some(dir) = self.folder.clone() else { return };
        let left = self.disk.left.clone();
        if !active {
            std::thread::spawn(move || {
                // Edits on their way to the disk belong to before.
                let _ = saver::settle_folder(&dir);
                let l = listing(&dir).ok().map(|l| (dir, l));
                *left.lock().unwrap_or_else(|e| e.into_inner()) = l;
            });
            return;
        }
        let (tx, open) = (self.tx.clone(), self.current.clone());
        std::thread::spawn(move || {
            let Some((d, before)) = left.lock().unwrap_or_else(|e| e.into_inner()).take() else { return };
            if d == dir
                && let Some(a) = since(dir, &before, open)
            {
                let _ = tx.send(Msg::Away(Box::new(a)));
                saver::wake();
            }
        });
    }

    /// Take over what other programs did to the folder.
    pub(super) fn catch_up(&mut self, ctx: &egui::Context, a: Away) {
        if self.folder.as_ref() != Some(&a.dir) {
            return;
        }
        if let Some(why) = a.unreadable {
            self.status = format!("This folder can't be read any more: {why}. It shows what was in it");
            return;
        }
        let gone: std::collections::HashSet<&PathBuf> = a.gone.iter().filter(|f| self.files.contains(f)).collect();
        let known: std::collections::HashSet<&PathBuf> = self.files.iter().collect();
        let added: Vec<PathBuf> = a.added.iter().filter(|f| !known.contains(f)).cloned().collect();
        let changed: Vec<PathBuf> = a.changed.iter().filter(|f| known.contains(f)).cloned().collect();
        let mut said = vec![];
        if !added.is_empty() {
            said.push(format!("{} added", photos_n(added.len())));
        }
        if !gone.is_empty() {
            said.push(format!("{} gone", photos_n(gone.len())));
        }
        if !gone.is_empty() || !added.is_empty() {
            let at = self.lib_sel.as_ref().and_then(|s| self.files.iter().position(|f| f == s));
            self.files.retain(|f| !gone.contains(f));
            self.lib_multi.retain(|f| !gone.contains(f));
            if self.lib_sel.as_ref().is_some_and(|f| gone.contains(f)) {
                self.lib_sel = self.files.get(at.unwrap_or(0)).or(self.files.last()).cloned();
            }
            for f in gone {
                self.meta.remove(f);
                self.thumbs.remove(f);
                self.thumb_ready.remove(f);
            }
            self.files.extend(added.iter().cloned());
            self.sort_again();
        }
        for f in &changed {
            self.meta.remove(f); // it comes with the new thumbnail
        }
        // Searches read keywords and dates again.
        self.search_gen = usize::MAX;
        self.spawn_thumbs(ctx, added.into_iter().chain(changed).collect(), self.thumb_gen.load(std::sync::atomic::Ordering::Relaxed));
        if a.repainted && let Some(cur) = self.current.clone() {
            self.select(ctx, cur.clone());
            said.push(format!("{} was opened again, because its file changed", name(&cur)));
        } else if let Some((f, mut p)) = a.edits
            && self.current.as_ref() == Some(&f)
            && self.history.get(self.hist_pos) == Some(&self.params)
            && saver::held(&f).is_none()
        {
            if crate::wants_cam_curve(&p) {
                p.cam_curve = self.params.cam_curve.clone();
            }
            if p != self.params {
                // A step of its own: undo brings back what was here.
                self.history.truncate(self.hist_pos + 1);
                self.history.push(p.clone());
                self.hist_pos = self.history.len() - 1;
                self.params = p;
                self.thumb_due = true;
                said.insert(0, "Now with the edits another program made (undo brings yours back)".into());
            }
            crate::saver::opened(&f, saver::Seen::of(&std::fs::read(crate::sidecar(&f))));
        }
        if !said.is_empty() {
            self.status = said.join(". ");
        }
    }

    /// Asked to close: at once when nothing is left to write, which is nearly always. Otherwise say what is left,
    /// and close when it is done.
    pub(super) fn closing_window(&mut self, ctx: &egui::Context) {
        if self.disk.quit {
            return;
        }
        if ctx.input(|i| i.viewport().close_requested()) {
            self.commit();
            if saver::jobs().is_empty() && saver::finish(Duration::from_millis(700)) {
                return;
            }
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.disk.closing = true;
        }
        if !self.disk.closing {
            return;
        }
        let (jobs, (unsaved, why)) = (saver::jobs(), saver::unsaved());
        let (mut quit, mut again) = (jobs.is_empty() && unsaved.is_empty(), false);
        ctx.request_repaint_after(Duration::from_millis(300));
        let text = |ui: &mut Ui, s: String| ui.add(egui::Label::new(RichText::new(s).size(12.5).color(TEXT2)).wrap());
        let (mut stay, mut stop) = (false, false);
        let open = quit || if let Some(first) = unsaved.first() {
            let whose = if unsaved.len() == 1 { name(first) } else { format!("{} and {} more", name(first), unsaved.len() - 1) };
            dialog(ctx, "closing", "Some edits are not saved yet", 420.0, |ui| {
                match &why {
                    Some(why) => text(ui, format!("The edits to {whose} could not be saved: {why}.")),
                    None => text(ui, format!("Still writing the edits to {whose}.")),
                };
                text(ui, "Ferrotype keeps trying, and closes by itself once they are saved.".into());
                ui.add_space(12.0);
                ui.horizontal(|ui| {
                    if why.is_some() {
                        again = primary(ui, "Try again", true).clicked();
                    }
                    stay = ui.button("Keep the window open").clicked();
                    if ui.button("Quit without saving").on_hover_text("These edits are lost").clicked() {
                        saver::forget_all();
                        quit = jobs.is_empty();
                    }
                });
            })
        } else {
            let lines = self.job_lines();
            let stopping = self.disk.stopping;
            dialog(ctx, "closing", "Ferrotype is still working", 420.0, |ui| {
                // Prints say how far they are; other work only what it is.
                for l in if lines.is_empty() { &jobs } else { &lines } {
                    text(ui, l.clone());
                }
                text(ui, if stopping { "The window closes as soon as the one in hand is finished." } else { "The window closes by itself when that is done." }.into());
                ui.add_space(12.0);
                ui.horizontal(|ui| {
                    if stopping {
                        quit = ui.button("Quit now").on_hover_text("Stops here. The file being written is removed, the finished ones stay").clicked();
                        return;
                    }
                    stay = primary_enter(ui, "Keep the window open", true);
                    stop = ui.button("Stop and quit").on_hover_text("Finishes the one in hand first. What is done stays").clicked();
                });
            })
        };
        if stop {
            // Loops over many files end after the one they are at.
            self.stop_print_jobs();
            saver::stop();
            self.disk.stopping = true;
        }
        if again {
            saver::retry_now();
        }
        if (stay || !open) && !self.disk.stopping {
            self.disk.closing = false;
        }
        if quit {
            saver::stop();
            self.disk.quit = true;
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
    }
}
