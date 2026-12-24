//! Moving settings between photos: Copy, Paste, Paste previous, Sync and Reset, and taking the last Sync back.
use super::*;
use crate::presets;

/// Photos changed together: each with its settings before and after.
pub(super) struct SyncUndo {
    photos: Vec<(PathBuf, Params, Params)>,
    /// "Synced 12 photos"
    what: String,
    /// The photo open when it was done.
    from: Option<PathBuf>,
}

/// "1 photo", "12 photos"
fn photos(n: usize) -> String {
    format!("{n} photo{}", if n == 1 { "" } else { "s" })
}

/// `p` back to where the photo started. What isn't its look stays: the rating and words (`keep_own`), which way up
/// it is, and a negative's conversion with the profile it was measured with.
fn reset(p: &Params, start: Params) -> Params {
    keep_own(Params { neg: p.neg.clone(), ir_clean: p.ir_clean, profile: p.profile.clone(), rot90: p.rot90, ..start }, p)
}

/// Which paste groups hold something other than where a photo starts (a RAW or a JPEG).
fn groups_set(p: &Params) -> Vec<bool> {
    let from = |start: Params| { let mut c = sections::Changed::default(); c.update(p, &start); c };
    let (raw, jpeg) = (from(Params::default()), from(Params::rendered_default()));
    develop::PASTE_GROUPS.iter().map(|g| g.1.iter().any(|k| raw.any(&[k]) && jpeg.any(&[k]))).collect()
}

/// Mirror the photo as you see it, with its crop and straightening. Toggling the flip alone left the crop where it
/// was, over another part of the picture, and tilted a straightened horizon the other way twice over.
/// Spots and masks follow when the change is recorded (`move_marks`).
fn mirror(p: &mut Params) {
    p.flip_h = !p.flip_h;
    p.crop.swap(0, 2);
    (p.t_rot, p.t_hor) = (0.0 - p.t_rot, 0.0 - p.t_hor);
}

impl App {
    /// The photos Sync goes to: the ones selected in the Library with this one, or the rest of the folder.
    fn sync_targets(&self, all: bool) -> Vec<PathBuf> {
        let from = if all { &self.files } else { &self.lib_multi };
        from.iter().filter(|f| Some(*f) != self.current.as_ref()).cloned().collect()
    }

    /// Copy the open photo's settings, or while browsing the selected one's. Also as text on the clipboard, so the
    /// next Ctrl/Cmd+V comes through as a paste, and settings can go to another Ferrotype window.
    pub(super) fn copy_settings(&mut self, ctx: &egui::Context) {
        let browsing = matches!(self.module, Module::Library | Module::Cull);
        let from = match &self.lib_sel {
            Some(f) if browsing && Some(f) != self.current.as_ref() => Some(params_for(f)),
            None if browsing => None,
            _ => self.current.is_some().then(|| self.params.clone()),
        };
        let Some(p) = from else { return };
        if let Ok(t) = serde_json::to_string(&p) {
            ctx.copy_text(t);
        }
        self.copied = Some(p);
        self.status = "Settings copied".into();
    }

    /// Paste the copied settings (the chosen groups): onto the Library or Cull selection while browsing, or the
    /// open photo. (Browsing, it used to change the photo last open in Develop, out of sight.)
    pub(super) fn paste_settings(&mut self, browsing: bool) {
        let Some(c) = self.copied.clone() else { return };
        let groups = self.paste_groups.clone();
        if browsing {
            let files = if self.lib_multi.is_empty() { self.lib_sel.iter().cloned().collect() } else { self.lib_multi.clone() };
            if !files.is_empty() {
                self.sync_files(files, move |p| p.with_parts_of(&c, &groups));
            }
        } else {
            self.params = self.params.with_parts_of(&c, &groups);
            self.applied = None;
            self.name_step("Paste settings");
        }
    }

    /// The settings of the photo opened before this one, but not its crop, spots or lens.
    pub(super) fn paste_previous(&mut self) {
        let Some(prev) = &self.prev_params else { return };
        self.params = self.params.with_look_of(prev);
        self.applied = None;
        self.name_step("Paste previous");
    }

    /// Back to where the photo started. The step can be undone.
    pub(super) fn reset_settings(&mut self) {
        let Some(cur) = &self.current else { return };
        self.params = reset(&self.params, Params::for_file(cur));
        self.applied = None;
        self.guides.clear();
        self.name_step("Reset");
    }

    /// One section of the panel back to where the photo started.
    pub(super) fn reset_section(&mut self, i: usize) {
        let start = self.current.as_deref().map_or_else(Params::default, Params::for_file);
        if i == sections::CAL {
            self.set_profile(None); // a negative's film base is measured with it, and changes with it
        }
        if i == sections::GEO {
            self.guides.clear();
        }
        self.params = presets::with_keys(&self.params, &start, sections::SECTION_KEYS[i]);
        self.name_step(format!("Reset {}", sections::TITLES[i].to_lowercase()));
    }

    /// Turn the photo over, left to right or top to bottom, as you see it.
    pub(super) fn flip(&mut self, vertical: bool) {
        mirror(&mut self.params);
        if vertical {
            // The spots and masks have to follow the mirror before the turn moves them too.
            self.name_step("Flip vertical");
            self.commit();
            self.params.rotate(true);
            self.params.rotate(true);
            self.join_step();
        } else {
            self.name_step("Flip horizontal");
        }
    }

    /// Apply `f` to the saved settings of `files`, on a thread: a cloud or network folder of a thousand frames is
    /// thousands of slow file operations. (The open photo among them is changed on screen too, when the result
    /// arrives.) Every photo's settings before are kept, for `undo_sync`.
    pub(super) fn sync_files(&mut self, files: Vec<PathBuf>, f: impl Fn(&Params) -> Params + Send + Sync + 'static) {
        self.commit();
        let (tx, undo, from) = (self.tx.clone(), self.sync_undo.clone(), self.current.clone());
        self.status = format!("Syncing {}…", photos(files.len()));
        let f = Arc::new(f);
        std::thread::spawn(move || {
            let (mut done, mut kept) = (vec![], vec![]);
            for p in files {
                let was = params_for(&p);
                let q = f(&was);
                if write_params(&p, &q).is_ok() {
                    done.push((p.clone(), Meta::of(&q)));
                    kept.push((p, was, q));
                }
            }
            *undo.lock().unwrap() = Some(SyncUndo { what: format!("Synced {}", photos(kept.len())), photos: kept, from });
            let _ = tx.send(Msg::Synced(done, f));
        });
    }

    /// The last Sync or paste onto several photos, if it can still be taken back: "Synced 12 photos".
    pub(super) fn sync_undo_label(&self) -> Option<String> {
        self.sync_undo.lock().ok()?.as_ref().map(|u| u.what.clone())
    }

    /// Take the last Sync back. A photo changed since keeps what it has now: putting its old settings back would
    /// throw that work away.
    pub(super) fn undo_sync(&mut self) {
        let Some(u) = self.sync_undo.lock().unwrap().take() else { return };
        self.commit();
        // `now` as it was before the sync, or None when it has been changed since. A rating or a keyword given
        // since isn't part of the sync either way.
        let before = |now: &Params, was: Params, after: Params| (keep_own(after, now) == *now).then(|| keep_own(was, now));
        let (mine, others): (Vec<_>, Vec<_>) = u.photos.into_iter().partition(|p| Some(&p.0) == self.current.as_ref());
        let (mut back, mut left) = (0, 0);
        for (_, was, after) in mine {
            match before(&self.params, was, after) {
                Some(p) => {
                    self.params = p;
                    self.applied = None;
                    self.name_step("Sync undone");
                    self.commit();
                    back += 1;
                }
                None => left += 1,
            }
        }
        self.status = format!("Putting {} back…", photos(others.len() + back));
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let mut done = vec![];
            for (f, was, after) in others {
                match before(&params_for(&f), was, after) {
                    Some(p) if write_params(&f, &p).is_ok() => done.push((f, Meta::of(&p))),
                    _ => left += 1,
                }
            }
            back += done.len();
            let _ = tx.send(Msg::Synced(done, Arc::new(|p: &Params| p.clone())));
            let rest = if left == 0 { String::new() } else { format!(". {} changed since, so left alone", photos(left)) };
            let _ = tx.send(Msg::Status(format!("{} back as before{rest}", photos(back))));
        });
    }

    /// Choose what Paste or Sync copies, then do it.
    pub(super) fn paste_window(&mut self, ctx: &egui::Context) {
        let Some(sync) = self.paste_dlg else { return };
        let browsing = matches!(self.module, Module::Library | Module::Cull);
        let (selected, folder) = (self.sync_targets(false).len(), self.sync_targets(true).len());
        let all = self.sync_all || selected == 0;
        let n = if sync { if all { folder } else { selected } } else if browsing { self.lib_multi.len().max(1) } else { 1 };
        let from = if sync { Some(&self.params) } else { self.copied.as_ref() };
        let (groups, sync_all) = (&mut self.paste_groups, &mut self.sync_all);
        let mut go = false;
        let open = dialog(ctx, "paste", if sync { "Sync settings" } else { "Paste settings" }, 380.0, |ui| {
            if sync {
                if selected > 0 {
                    let mut k = all as usize;
                    segmented(ui, &mut k, &[&format!("{selected} selected"), &format!("Whole folder ({folder})")]);
                    *sync_all = k == 1;
                    ui.add_space(6.0);
                }
                ui.label(RichText::new(format!("Copies the ticked settings of this photo to {}. Their other settings stay as they are.", if all { format!("the other {} in the folder", photos(folder)) } else { format!("the other {} selected in the Library", photos(selected)) })).size(12.0).color(TEXT2));
            } else {
                ui.label(RichText::new(if browsing { format!("Pastes the ticked settings onto {}.", photos(n)) } else { "Pastes the ticked settings onto this photo. Ctrl/Cmd+V pastes the same ones.".into() }).size(12.0).color(TEXT2));
            }
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                if small_action(ui, "All", false).clicked() {
                    groups.fill(true);
                }
                if small_action(ui, "None", false).clicked() {
                    groups.fill(false);
                }
                if small_action(ui, "Look only", false).on_hover_text("Everything except crop, transform, healing and the film conversion").clicked() {
                    *groups = develop::paste_defaults();
                }
                if small_action(ui, "Changed only", false).on_hover_text(if sync { "Just the settings changed on this photo" } else { "Just the settings changed on the photo they were copied from" }).clicked()
                    && let Some(p) = from
                {
                    *groups = groups_set(p);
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
                // Many files at once: the button says how many.
                let verb = if sync { format!("Sync {}", photos(n)) } else if browsing { format!("Paste onto {}", photos(n)) } else { "Paste".into() };
                go = primary(ui, &verb, groups.iter().any(|g| *g) && n > 0).clicked();
            });
        });
        if go {
            if sync {
                let (me, on) = (self.params.clone(), self.paste_groups.clone());
                let files = self.sync_targets(self.sync_all || selected == 0);
                self.sync_files(files, move |other| other.with_parts_of(&me, &on));
            } else {
                self.paste_settings(browsing);
            }
        }
        if go || !open {
            self.sync_all = false; // the selection first, next time: the whole folder is a choice to make each time
            self.paste_dlg = None;
        }
    }

    pub(super) fn develop_footer(&mut self, ui: &mut Ui) {
        // Everything that moves settings between frames in one place, Reset last and apart: it throws work away.
        let btn = |t: &str| egui::Button::new(t).min_size(vec2(0.0, 28.0));
        let copied = self.copied.is_some();
        let changed = sections::SECTION_KEYS.iter().any(|k| self.sections.changed.any(k));
        // Taking a Sync back is offered only while the photo it came from is open: later on it is no longer the
        // last thing you did. On top, so the buttons below stay where they are.
        let here = self.sync_undo.lock().is_ok_and(|u| u.as_ref().is_some_and(|u| u.from == self.current));
        if let Some(what) = self.sync_undo_label().filter(|_| here) {
            if ui.horizontal(|ui| develop_left::undo_tail(ui, &what)).inner {
                self.undo_sync();
            }
            ui.add_space(4.0);
        }
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            if ui.add(btn("Copy")).on_hover_text("Copy this photo's settings (Ctrl/Cmd+C)").clicked() {
                self.copy_settings(&ui.ctx().clone());
            }
            if ui.add_enabled(copied, btn("Paste"))
                .on_hover_text("Paste the copied settings (Ctrl/Cmd+V): the ones ticked under Paste some…, which leave out crop, transform and healing until you tick them")
                .on_disabled_hover_text("Copy a photo's settings first").clicked()
            {
                self.paste_settings(false);
            }
            if ui.add_enabled(copied, btn("Paste some…"))
                .on_hover_text("Choose which settings to paste (Ctrl/Cmd+Shift+V)")
                .on_disabled_hover_text("Copy a photo's settings first").clicked()
            {
                self.paste_dlg = Some(false);
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui.add_enabled(changed, btn("Reset"))
                    .on_hover_text("Put every setting back to where the photo started. The rating, keywords and snapshots stay, and Undo brings the settings back")
                    .on_disabled_hover_text("Nothing has been changed on this photo").clicked()
                {
                    self.reset_settings();
                }
            });
        });
        ui.add_space(6.0);
        let others = self.files.iter().any(|f| Some(f) != self.current.as_ref());
        ui.columns(2, |c| {
            if c[0].add_enabled(self.prev_params.is_some(), egui::Button::new("Paste previous").min_size(vec2(c[0].available_width(), 32.0)))
                .on_hover_text("Give this photo the look of the one you had open before it. Its own crop, healing and lens stay")
                .on_disabled_hover_text("No other photo has been open yet").clicked()
            {
                self.paste_previous();
            }
            if c[1].add_enabled(others, egui::Button::new("Sync settings…").min_size(vec2(c[1].available_width(), 32.0)))
                .on_hover_text("Copy this photo's settings to the photos selected in the Library, or to the whole folder")
                .on_disabled_hover_text("There is no other photo in this folder").clicked()
            {
                self.paste_dlg = Some(true);
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reset_keeps_what_isnt_the_look() {
        let p = Params {
            exposure: 1.0, crop: [0.1; 4], rating: 4, rot90: 1, ir_clean: 40.0, keywords: vec!["harbour".into()], cam_curve: vec![[0.0, 0.0], [1.0, 1.0]],
            snapshots: vec![develop::Snapshot { name: "First".into(), params: Params::default() }], ..Default::default()
        };
        let r = reset(&p, Params::rendered_default());
        assert_eq!((r.exposure, r.crop, r.sh_amt), (0.0, [0.0; 4], 0.0));
        assert_eq!((r.rating, r.rot90, r.ir_clean, r.keywords.len(), r.cam_curve.len(), r.snapshots.len()), (4, 1, 40.0, 1, 2, 1));
    }

    #[test]
    fn changed_groups_are_the_ones_moved_by_hand() {
        let name = |p: &Params| groups_set(p).iter().zip(develop::PASTE_GROUPS).filter(|(on, _)| **on).map(|(_, g)| g.0).collect::<Vec<_>>();
        assert!(name(&Params::default()).is_empty() && name(&Params::rendered_default()).is_empty());
        assert_eq!(name(&Params { exposure: 0.5, crop: [0.1, 0.0, 0.0, 0.0], ..Params::rendered_default() }), ["Tone", "Crop"]);
    }

    #[test]
    fn a_flip_mirrors_exactly_what_you_see() {
        let src = Rgb32FImage::from_fn(120, 80, |x, y| image::Rgb([(x as f32 / 120.0), y as f32 / 80.0, ((x + 2 * y) % 40) as f32 / 40.0 * 0.2 + 0.4]));
        let p = Params { t_rot: 4.0, t_vert: 20.0, t_hor: -15.0, crop: [0.3, 0.1, 0.05, 0.0], ..Default::default() };
        let mut q = p.clone();
        mirror(&mut q);
        let (a, b) = (develop::geometry(&src, &p), develop::geometry(&src, &q));
        assert_eq!(a.dimensions(), b.dimensions());
        let (w, h) = a.dimensions();
        let off: f32 = (0..h).flat_map(|y| (0..w).map(move |x| (x, y))).map(|(x, y)| (a.get_pixel(x, y).0[0] - b.get_pixel(w - 1 - x, y).0[0]).abs()).fold(0.0, f32::max);
        assert!(off < 0.03, "{off}");
        mirror(&mut q);
        assert!(q == p);
    }
}
