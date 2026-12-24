//! Moving settings between photos: Copy, Paste, Paste previous, Sync and Reset. Undo for the ones that change
//! several photos is in `menus` (`batch`), with the rest of what Ctrl/Cmd+Z takes back while browsing.
use super::*;
use crate::presets;

/// "1 photo", "12 photos"
fn photos(n: usize) -> String {
    format!("{n} photo{}", if n == 1 { "" } else { "s" })
}

/// `p` back to where the photo started. What isn't its look stays: the rating and words (`keep_own`), which way up
/// it is, and a negative's conversion with the profile it was measured with.
pub(super) fn reset(p: &Params, start: Params) -> Params {
    keep_own(Params { neg: p.neg.clone(), ir_clean: p.ir_clean, profile: p.profile.clone(), rot90: p.rot90, ..start }, p)
}

/// Which paste groups hold something other than where a photo starts (a RAW or a JPEG).
fn groups_set(p: &Params) -> Vec<bool> {
    let from = |start: Params| { let mut c = sections::Changed::default(); c.update(p, &start); c };
    let (raw, jpeg) = (from(Params::default()), from(Params::rendered_default()));
    develop::PASTE_GROUPS.iter().map(|g| g.1.iter().any(|k| raw.any(&[k]) && jpeg.any(&[k]))).collect()
}

/// `now`, the settings copied onto the photo `f`, with `f`'s own heal spots and masks still on the same part of its
/// picture: a transform or a lens profile that came along moves the photo under them. (The open photo's follow when
/// the change is recorded.)
pub(super) fn with_own_marks(f: &Path, was: &Params, mut now: Params) -> Params {
    let marks = !(now.spots.is_empty() && now.masks.is_empty() && now.grads.is_empty() && now.brushes.is_empty());
    if marks && was.geometry_key() != now.geometry_key() && let Some((w, h)) = load::full_size(f) {
        let (w, h) = if load::orientation(f) >= 5 { (h, w) } else { (w, h) };
        move_marks(was, &mut now, w, h);
    }
    now
}

impl App {
    /// The photos Sync goes to: the ones chosen with this one in the filmstrip or the Library, or the rest of the
    /// folder.
    fn sync_targets(&self, all: bool) -> Vec<PathBuf> {
        let Some(cur) = &self.current else { return vec![] };
        let from: &[PathBuf] = if all { &self.files } else if self.lib_multi.contains(cur) { &self.lib_multi } else { &[] };
        from.iter().filter(|f| *f != cur).cloned().collect()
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
        self.name_step(if i == sections::MIXER && self.params.bw { "Reset B&W mixer".into() } else { format!("Reset {}", sections::TITLES[i].to_lowercase()) });
    }

    /// Turn the photo over, left to right or top to bottom, as you see it.
    pub(super) fn flip(&mut self, vertical: bool) {
        self.params.mirror();
        if vertical {
            self.params.rotate(true);
            self.params.rotate(true);
        }
        self.name_step(if vertical { "Flip vertical" } else { "Flip horizontal" });
    }

    /// Apply `f` to the saved settings of `files` on the jobs thread, as one undo step.
    pub(super) fn sync_files(&mut self, files: Vec<PathBuf>, f: impl Fn(&Params) -> Params + Send + Sync + 'static) {
        let say = format!("Synced {}", photos(files.len()));
        self.batch(Some(menus::SYNC), say, files, Arc::new(move |path, p| with_own_marks(path, p, f(p))));
    }

    /// Choose what Paste or Sync copies, then do it.
    pub(super) fn paste_window(&mut self, ctx: &egui::Context) {
        let Some(sync) = self.paste_dlg else { return };
        let (selected, folder) = (self.sync_targets(false).len(), self.sync_targets(true).len());
        let all = self.sync_all || selected == 0;
        let onto = self.paste_targets();
        let open_one = onto.as_slice() == self.current.as_slice() && !self.browsing();
        let n = if sync { if all { folder } else { selected } } else { onto.len() };
        let from = if sync { Some(&self.params) } else { self.copied.as_ref() };
        let (groups, sync_all) = (&mut self.paste_groups, &mut self.sync_all);
        let mut go = false;
        let open = dialog(ctx, "paste", if sync { "Sync settings" } else { "Paste settings" }, 380.0, |ui| {
            if sync {
                if selected > 0 {
                    let mut k = all as usize;
                    segmented(ui, &mut k, &[&format!("{selected} chosen"), &format!("Whole folder ({folder})")]);
                    *sync_all = k == 1;
                    ui.add_space(6.0);
                }
                ui.label(RichText::new(format!("Copies the ticked settings of this photo to {}. Their other settings stay as they are.", if all { format!("the other {} in the folder", photos(folder)) } else { format!("the other {} chosen with it", photos(selected)) })).size(12.0).color(TEXT2));
            } else {
                ui.label(RichText::new(if open_one { "Pastes the ticked settings onto this photo. Ctrl/Cmd+V pastes the same ones.".into() } else { format!("Pastes the ticked settings onto {}. Ctrl/Cmd+V pastes the same ones.", photos(n)) }).size(12.0).color(TEXT2));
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
                let verb = if sync { format!("Sync {}", photos(n)) } else if open_one { "Paste".into() } else { format!("Paste onto {}", photos(n)) };
                go = primary_enter(ui, &verb, groups.iter().any(|g| *g) && n > 0);
            });
        });
        if go {
            if sync {
                let (me, on) = (self.params.clone(), self.paste_groups.clone());
                let files = self.sync_targets(self.sync_all || selected == 0);
                self.sync_files(files, move |other| other.with_parts_of(&me, &on));
            } else {
                self.paste_settings();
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
        // Taking a Sync back is offered only while it is the last thing you did. On top, so the buttons below stay
        // where they are.
        if let Some((i, what)) = self.last_sync() {
            if ui.horizontal(|ui| develop_left::undo_tail(ui, &what)).inner {
                self.undo_step(i, true);
            }
            ui.add_space(4.0);
        }
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            if ui.add(btn("Copy")).on_hover_text("Copy this photo's settings (Ctrl/Cmd+C)").clicked() {
                self.choose(Cmd::Copy);
            }
            if ui.add_enabled(copied, btn("Paste"))
                .on_hover_text("Paste the copied settings (Ctrl/Cmd+V): the ones ticked under Paste some…, which leave out crop, transform and healing until you tick them")
                .on_disabled_hover_text("Copy a photo's settings first").clicked()
            {
                self.choose(Cmd::Paste);
            }
            if ui.add_enabled(copied, btn("Paste some…"))
                .on_hover_text("Choose which settings to paste (Ctrl/Cmd+Shift+V)")
                .on_disabled_hover_text("Copy a photo's settings first").clicked()
            {
                self.choose(Cmd::PasteSome);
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
                .on_hover_text("Copy this photo's settings to the photos chosen with it, or to the whole folder. Ctrl/Cmd-click frames in the filmstrip to choose them")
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
    fn a_pasted_transform_carries_the_photos_own_marks() {
        let dir = std::env::temp_dir().join(format!("ferrotype-marks-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("a.png");
        image::RgbImage::new(300, 200).save(&f).unwrap();
        let spot = develop::Spot { x: 0.8, y: 0.2, r: 0.02, sx: 0.7, sy: 0.2, ..Default::default() };
        let own = Params { spots: vec![spot.clone()], ..Default::default() };
        let from = Params { t_rot: 8.0, exposure: 1.0, ..Default::default() };
        let on: Vec<bool> = develop::PASTE_GROUPS.iter().map(|g| g.1.contains(&"t_rot") || g.1.contains(&"exposure")).collect();
        let got = with_own_marks(&f, &own, own.with_parts_of(&from, &on));
        let mut want = Params { t_rot: 8.0, exposure: 1.0, ..own.clone() };
        develop::remap_marks(&own, &mut want, 300, 200);
        assert!(got.t_rot == 8.0 && got.spots == want.spots && got.spots[0] != spot);
        // Spots that are pasted along come placed for that transform already.
        let healed = Params { spots: vec![develop::Spot { x: 0.5, ..spot }], ..from };
        let all = vec![true; develop::PASTE_GROUPS.len()];
        assert!(with_own_marks(&f, &own, own.with_parts_of(&healed, &all)).spots == healed.spots);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_flip_mirrors_exactly_what_you_see() {
        let src = Rgb32FImage::from_fn(120, 80, |x, y| image::Rgb([(x as f32 / 120.0), y as f32 / 80.0, ((x + 2 * y) % 40) as f32 / 40.0 * 0.2 + 0.4]));
        let p = Params { t_rot: 4.0, t_vert: 20.0, t_hor: -15.0, crop: [0.3, 0.1, 0.05, 0.0], ..Default::default() };
        let mut q = p.clone();
        q.mirror();
        let (a, b) = (develop::geometry(&src, &p), develop::geometry(&src, &q));
        assert_eq!(a.dimensions(), b.dimensions());
        let (w, h) = a.dimensions();
        let off: f32 = (0..h).flat_map(|y| (0..w).map(move |x| (x, y))).map(|(x, y)| (a.get_pixel(x, y).0[0] - b.get_pixel(w - 1 - x, y).0[0]).abs()).fold(0.0, f32::max);
        assert!(off < 0.03, "{off}");
        q.mirror();
        assert!(q == p);
    }
}
