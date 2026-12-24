//! Changing many frames of a roll at once, and taking that back.
//!
//! Applying a conversion to the roll, or turning, cropping or matching frames on the Roll sheet, writes other
//! photos' edits, which the open photo's undo can't reach. So every such change goes through `change_frames`: it
//! runs on one worker thread, in the order asked for, and keeps what each frame had before for `undo_roll`.
use super::*;

/// One frame's settings before and after a change to the roll.
#[derive(Clone)]
struct Change {
    file: PathBuf,
    before: Params,
    after: Params,
}

/// A finished change to the roll.
struct Done {
    folder: Option<PathBuf>,
    said: String,
    changes: Vec<Change>,
    /// What was done to each frame, for a frame opened while it ran (its settings were read before the change).
    how: Arc<dyn Fn(&Path, &Params) -> Params + Send + Sync>,
    failed: usize,
    /// This was `undo_roll`, so there is nothing further to take back.
    undone: bool,
}

/// Changes to the roll: the worker they run on, and the last one, for Undo.
pub(super) struct RollEdits {
    jobs: mpsc::Sender<Box<dyn FnOnce() + Send>>,
    tx: mpsc::Sender<Done>,
    rx: mpsc::Receiver<Done>,
    running: usize,
    last: Option<Done>,
    /// Frames changed while their old thumbnail was still being made: made again once it lands.
    stale: Vec<PathBuf>,
}

impl Default for RollEdits {
    fn default() -> Self {
        let (tx, rx) = mpsc::channel();
        let (jobs, todo) = mpsc::channel::<Box<dyn FnOnce() + Send>>();
        // One thread, so two changes to the same frames never overlap and always land in order. It sleeps until
        // there is something to do and ends with the app.
        std::thread::spawn(move || todo.into_iter().for_each(|job| job()));
        RollEdits { jobs, tx, rx, running: 0, last: None, stale: vec![] }
    }
}

fn fields(p: &Params) -> serde_json::Map<String, serde_json::Value> {
    match serde_json::to_value(p) {
        Ok(serde_json::Value::Object(m)) => m,
        _ => Default::default(),
    }
}

/// `now` with each setting that went from `before` to `after` put back, unless it was changed again since: that is
/// newer than the change being taken back, so it stays. The second value says whether any stayed.
fn put_back(now: &Params, before: &Params, after: &Params) -> (Params, bool) {
    let (mut n, b, a) = (fields(now), fields(before), fields(after));
    let keys: std::collections::BTreeSet<&String> = b.keys().chain(a.keys()).filter(|k| a.get(*k) != b.get(*k)).collect();
    let mut kept = false;
    for k in keys {
        if n.get(k) == b.get(k) {
            continue;
        }
        if n.get(k) != a.get(k) {
            kept = true;
            continue;
        }
        match b.get(k) {
            Some(v) => n.insert(k.clone(), v.clone()),
            None => n.remove(k),
        };
    }
    match serde_json::from_value(serde_json::Value::Object(n)) {
        Ok(p) => (p, kept),
        Err(_) => (now.clone(), true),
    }
}

/// Whether `p` already holds what the change set (a frame opened after its file was written).
fn has_change(p: &Params, c: &Change) -> bool {
    let (n, b, a) = (fields(p), fields(&c.before), fields(&c.after));
    a.keys().chain(b.keys()).filter(|k| a.get(*k) != b.get(*k)).all(|k| n.get(k) == a.get(k))
}

pub(super) fn frames(n: usize) -> String {
    format!("{n} frame{}", if n == 1 { "" } else { "s" })
}

impl App {
    /// Change `files` with `how` (given each frame's settings, returns the new ones) and say so with `say`, given
    /// how many changed. The open photo changes at once, as a step in its own history; the others on a thread.
    pub(super) fn change_frames(&mut self, files: Vec<PathBuf>, how: impl Fn(&Path, &Params) -> Params + Send + Sync + 'static, say: impl Fn(usize) -> String + Send + 'static) {
        self.change_frames_as(files, Arc::new(how), say, false);
    }

    fn change_frames_as(&mut self, files: Vec<PathBuf>, how: Arc<dyn Fn(&Path, &Params) -> Params + Send + Sync>, say: impl Fn(usize) -> String + Send + 'static, undone: bool) {
        self.commit();
        let mut changes = vec![];
        if let Some(cur) = self.current.clone()
            && files.contains(&cur)
        {
            let before = self.params.clone();
            self.params = how(&cur, &before);
            self.commit();
            if self.params != before {
                changes.push(Change { file: cur, before, after: self.params.clone() });
            }
        }
        let others: Vec<PathBuf> = files.into_iter().filter(|f| Some(f) != self.current.as_ref()).collect();
        let (tx, folder) = (self.roll_edits.tx.clone(), self.folder.clone());
        self.roll_edits.running += 1;
        let _ = self.roll_edits.jobs.send(Box::new(move || {
            let mut failed = 0;
            for file in others {
                let before = params_for(&file);
                let after = how(&file, &before);
                if after == before {
                    continue;
                }
                match write_params(&file, &after) {
                    Ok(()) => changes.push(Change { file, before, after }),
                    Err(_) => failed += 1,
                }
            }
            let _ = tx.send(Done { folder, said: say(changes.len()), changes, how, failed, undone });
        }));
    }

    /// Take in finished changes. Called every frame; does nothing when there are none.
    pub(super) fn poll_roll_edits(&mut self, ctx: &egui::Context) {
        if self.roll_edits.running > 0 {
            ctx.request_repaint_after(std::time::Duration::from_millis(100));
        }
        if !self.roll_edits.stale.is_empty() {
            let (waiting, landed): (Vec<_>, Vec<_>) = std::mem::take(&mut self.roll_edits.stale).into_iter().partition(|f| self.thumb_pending.contains(f));
            self.roll_edits.stale = waiting;
            landed.iter().for_each(|f| drop(self.thumbs.remove(f)));
        }
        while let Ok(done) = self.roll_edits.rx.try_recv() {
            self.roll_edits.running = self.roll_edits.running.saturating_sub(1);
            for c in &done.changes {
                let open = self.current.as_ref() == Some(&c.file);
                // Opened while this ran, with its settings from before: they would be saved over the change.
                if open && !has_change(&self.params, c) && self.history.first().is_some_and(|h| !has_change(h, c)) {
                    self.params = (done.how)(&c.file, &self.params);
                    self.commit();
                }
                self.frame_changed(&c.file, if open { None } else { Some(&c.after) });
            }
            self.status = if done.failed > 0 { format!("{}. {} could not be saved", done.said, frames(done.failed)) } else { done.said.clone() };
            // Kept when it was the undo too, for its words; there is nothing further to take back then.
            if done.undone || !done.changes.is_empty() {
                self.roll_edits.last = Some(done);
            }
        }
    }

    /// A frame's edits changed outside the photo view: refresh what the lists show of it.
    pub(super) fn frame_changed(&mut self, f: &Path, saved: Option<&Params>) {
        let p = saved.unwrap_or(&self.params);
        let m = Meta::of(p);
        self.scan.note_frame(f, p);
        // A rating, flag or label set while the change ran is newer than what the change read.
        let e = self.meta.entry(f.to_path_buf()).or_insert(m);
        (e.edited, e.neg) = (m.edited, m.neg);
        if let Some(p) = saved {
            self.scan.frame_changed(f, p);
            // The thumbnail cache goes by the sidecar's time: dropping the texture makes a fresh one.
            self.thumbs.remove(f);
            if self.thumb_pending.contains(f) {
                self.roll_edits.stale.push(f.to_path_buf());
            }
        }
    }

    /// Whether `undo_roll` has something to take back in this folder.
    pub(super) fn can_undo_roll(&self) -> bool {
        self.roll_edits.running == 0 && self.roll_edits.last.as_ref().is_some_and(|d| !d.undone && d.folder == self.folder)
    }

    /// Take back the last change made to many frames at once (Apply to roll, Convert the roll, the Roll sheet's
    /// buttons). Only the settings that change set are put back, and not where they were changed again since.
    pub(crate) fn undo_roll(&mut self) {
        if !self.can_undo_roll() {
            return;
        }
        let Some(done) = self.roll_edits.last.take() else { return };
        let here: std::collections::HashSet<&PathBuf> = self.files.iter().collect();
        let files: Vec<PathBuf> = done.changes.iter().map(|c| c.file.clone()).filter(|f| here.contains(f)).collect();
        let by_file: std::collections::HashMap<PathBuf, Change> = done.changes.into_iter().map(|c| (c.file.clone(), c)).collect();
        let kept = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let count = kept.clone();
        self.change_frames_as(files, Arc::new(move |f, now| {
            let Some(c) = by_file.get(f) else { return now.clone() };
            let (p, newer) = put_back(now, &c.before, &c.after);
            if newer {
                count.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            }
            p
        }), move |n| match kept.load(std::sync::atomic::Ordering::Relaxed) {
            0 => format!("Put {} back as before", frames(n)),
            k => format!("Put {} back as before. {} changed since, so what you set there stays", frames(n), frames(k)),
        }, true);
    }

    /// The last change to the roll, in words, with Undo beside it. Nothing when there is none.
    pub(super) fn roll_undo_row(&mut self, ui: &mut Ui) {
        if self.roll_edits.running > 0 {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(RichText::new("Saving to the frames…").size(12.0).color(TEXT2));
            });
        } else if let Some(said) = self.roll_edits.last.as_ref().filter(|d| d.undone && d.folder == self.folder).map(|d| d.said.clone()) {
            ui.label(RichText::new(said).size(12.0).color(TEXT2));
        } else if self.can_undo_roll() {
            let said = self.roll_edits.last.as_ref().map(|d| d.said.clone()).unwrap_or_default();
            ui.horizontal(|ui| {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if small_action(ui, "Undo", false).on_hover_text("Put every frame back as it was before this. What you changed on a frame since stays").clicked() {
                        self.undo_roll();
                    }
                    ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                        ui.add(egui::Label::new(RichText::new(said).size(12.0).color(TEXT2)).truncate());
                    });
                });
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn undoing_a_roll_change_keeps_what_was_edited_since() {
        let before = Params { exposure: 0.5, ..Default::default() };
        let mut after = before.clone();
        after.neg.enabled = true;
        after.neg.stock = "gold200".into();
        // Nothing touched since: all of it goes back.
        assert!(put_back(&after, &before, &after) == (before.clone(), false));
        // Another setting changed since: that stays, the conversion goes.
        let now = Params { exposure: 1.0, rating: 4, ..after.clone() };
        let (p, kept) = put_back(&now, &before, &after);
        assert!(p == Params { exposure: 1.0, rating: 4, ..before.clone() } && !kept);
        // The conversion itself changed since: it stays, and is counted.
        let mut now = after.clone();
        now.neg.density = 20.0;
        let (p, kept) = put_back(&now, &before, &after);
        assert!(p == now && kept);
        // Already as before (undone by hand on that frame): nothing to do, nothing to count.
        assert!(put_back(&before, &before, &after) == (before.clone(), false));
    }

    #[test]
    fn a_setting_left_out_of_the_file_goes_back_too() {
        // Settings at their default aren't written at all: taking them back means taking the key away.
        let before = Params::default();
        let after = Params { strip_frame: true, flip_h: true, ..before.clone() };
        assert!(put_back(&after, &before, &after).0 == before);
    }

    #[test]
    fn a_frame_opened_meanwhile_is_told_apart() {
        let before = Params::default();
        let after = Params { rot90: 1, ..before.clone() };
        let c = Change { file: "a.tif".into(), before: before.clone(), after: after.clone() };
        assert!(!has_change(&before, &c), "read before the turn: it must be turned on screen");
        assert!(has_change(&Params { exposure: 1.0, ..after }, &c), "read after the turn: turning again would be twice");
    }
}
