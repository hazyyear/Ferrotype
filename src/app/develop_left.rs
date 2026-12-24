//! Develop's left panel: presets, snapshots and history. Pointing at any of them shows it on the photo.
use super::history::{Applied, carry_edits, keep_own};
use super::*;
use crate::presets::{self, Preset};

/// Something the photo is shown with for as long as you point at it (or hold a section's eye), without changing it.
#[derive(Clone, PartialEq)]
pub(super) enum Peek {
    Preset(usize),
    Snapshot(usize),
    Step(usize),
    /// The photo without one section of the settings panel.
    Without(usize),
}

#[derive(Default)]
pub(super) struct PeekUi {
    /// What is pointed at this frame, and since when anything has been.
    pub want: Option<Peek>,
    since: Option<f64>,
    /// What is shown, the photo's own settings it was worked out from, and the settings to show.
    on: Option<(Peek, Params, Params)>,
}

impl PeekUi {
    /// The settings on screen: the ones being looked at, else the photo's own.
    pub fn look<'a>(&'a self, own: &'a Params) -> &'a Params {
        self.on.as_ref().map_or(own, |o| &o.2)
    }

    pub fn is_on(&self) -> bool {
        self.on.is_some()
    }
}

/// How long to rest on a row before it shows, so crossing the list on the way elsewhere doesn't flicker the photo.
const PEEK_AFTER: f64 = 0.15;

#[derive(Default)]
pub(super) struct LeftUi {
    /// The row being renamed, the text so far, and whether its field has had the keyboard yet.
    rename: Option<(Named, String, bool)>,
    save: Option<SaveDlg>,
    /// A group just opened, or a preset just saved, to bring into view.
    show_group: Option<&'static str>,
    show_preset: Option<String>,
    /// The last change to the preset files: what it was, and each file as it was before (None: not there).
    undo: Option<(String, Vec<(PathBuf, Option<Vec<u8>>)>)>,
    /// The photo whose snapshot was deleted last, its name, and the snapshots before.
    snap_undo: Option<(PathBuf, String, Vec<develop::Snapshot>)>,
}

#[derive(Clone, PartialEq)]
enum Named {
    Preset(String),
    Snapshot(usize),
}

/// The Save preset window: the name, and which groups of settings go in.
struct SaveDlg {
    name: String,
    on: Vec<bool>,
}

/// What a row's … menu asked for.
#[derive(Clone, Copy)]
enum RowDo {
    Rename,
    Update,
    Delete,
}

/// The groups a preset can hold: Paste's, with exposure on its own, as it belongs to the photo more often than to a look.
fn preset_groups() -> Vec<(&'static str, Vec<&'static str>)> {
    let look: Vec<&str> = presets::look_keys().collect();
    let mut out = vec![];
    for (name, keys, _) in develop::PASTE_GROUPS.iter().filter(|g| look.contains(&g.1[0])) {
        if *name == "Tone" {
            out.push(("Exposure", vec!["exposure"]));
            out.push(("Contrast and tones", keys.iter().copied().filter(|k| *k != "exposure").collect()));
        } else {
            out.push((*name, keys.to_vec()));
        }
    }
    out
}

/// A preset's name as a file name: characters Windows forbids are replaced.
fn file_name(name: &str) -> String {
    let clean: String = name.trim().chars().map(|c| if c.is_control() || "<>:\"/\\|?*".contains(c) { '-' } else { c }).collect();
    let clean = clean.trim_matches(|c: char| c == '.' || c == ' ').to_string();
    if clean.is_empty() { "Preset".to_string() } else { clean }
}

/// The presets saved in the settings folder, by name.
pub(super) fn user_presets() -> Vec<Preset> {
    let Some(dir) = user_preset_dir() else { return vec![] };
    let mut all: Vec<Preset> = std::fs::read_dir(dir).into_iter().flatten().flatten().filter_map(|e| {
        let p = e.path();
        if p.extension()? != "json" {
            return None;
        }
        Preset::from_json(p.file_stem()?.to_str()?.to_string(), &std::fs::read_to_string(&p).ok()?)
    }).collect();
    all.sort_by_key(|p| p.name.to_lowercase());
    all
}

/// One line of text cut to `w` with an ellipsis.
pub(super) fn one_line(ui: &Ui, text: &str, font: FontId, col: Color32, w: f32) -> Arc<egui::Galley> {
    let mut job = egui::text::LayoutJob::simple_singleline(text.to_string(), font, col);
    job.wrap = egui::text::TextWrapping::truncate_at_width(w.max(20.0));
    ui.fonts_mut(|f| f.layout_job(job))
}

/// The … button at the right end of a row, and the same menu on a right-click. `on`: the row is the chosen one.
pub(super) fn dots_menu<T>(ui: &Ui, r: Rect, row: &egui::Response, on: bool, mut items: impl FnMut(&mut Ui) -> Option<T>) -> Option<T> {
    let at = Rect::from_center_size(pos2(r.right() - 14.0, r.center().y), vec2(24.0, 24.0));
    let dots = ui.interact(at, row.id.with("dots"), Sense::click());
    let menu = egui::Popup::menu(&dots);
    if row.contains_pointer() || dots.hovered() || dots.has_focus() || menu.is_open() {
        if dots.hovered() || menu.is_open() {
            ui.painter().rect_filled(at, 3.0, if on { hex(0xD0CCC4) } else { SEL });
        }
        for k in -1..=1 {
            ui.painter().circle_filled(at.center() + vec2(k as f32 * 4.5, 0.0), 1.4, if on { INK } else { TEXT });
        }
    }
    dots.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, "More"));
    let mut hit = None;
    menu.show(|ui| hit = items(ui));
    row.context_menu(|ui| hit = items(ui));
    hit
}

/// The menu of a preset or a snapshot.
fn row_menu(ui: &Ui, r: Rect, row: &egui::Response, on: bool, update: &str) -> Option<RowDo> {
    dots_menu(ui, r, row, on, |ui| {
        let mut hit = None;
        for (what, text) in [(RowDo::Rename, "Rename"), (RowDo::Update, update), (RowDo::Delete, "Delete")] {
            if ui.button(text).clicked() {
                hit = Some(what);
                ui.close();
            }
        }
        hit
    })
}

impl App {
    pub(super) fn develop_left(&mut self, ui: &mut Ui) {
        // Presets scroll above; snapshots and history keep the lower part, so opening a group of presets never
        // pushes them (or the rest of the presets) off the bottom of the window.
        let h = ui.available_height();
        egui::Panel::bottom("left_history").resizable(true).default_size((h * 0.42).clamp(150.0, 360.0)).size_range(110.0..=(h - 300.0).max(140.0))
            .frame(egui::Frame::new().inner_margin(egui::Margin { left: 0, right: 0, top: 10, bottom: 0 }))
            .show(ui, |ui| {
                self.snapshots(ui);
                self.history_list(ui);
            });
        egui::Panel::bottom("left_preset_actions").show_separator_line(false).frame(egui::Frame::new().inner_margin(egui::Margin { left: 0, right: 0, top: 6, bottom: 12 }))
            .show(ui, |ui| self.preset_actions(ui));
        egui::CentralPanel::no_frame().show(ui, |ui| {
            // Undo sits beside the title, where it moves nothing: a row of its own pushed the list up as it came, and
            // the next click landed on another preset.
            ui.horizontal(|ui| {
                ui.set_min_height(26.0);
                ui.label(caps("Presets"));
                if let Some(what) = self.left.undo.as_ref().map(|u| u.0.clone())
                    && undo_tail(ui, &what)
                {
                    self.undo_presets();
                }
            });
            egui::ScrollArea::vertical().id_salt("presets").auto_shrink([false, false]).show(ui, |ui| self.preset_list(ui));
        });
        self.save_preset_window(&ui.ctx().clone());
    }

    /// Show `what` on the photo while the pointer rests here.
    fn peek_at(&mut self, ui: &Ui, resp: &egui::Response, what: Peek) {
        if resp.hovered() && !ui.input(|i| i.pointer.any_down()) && !egui::Popup::is_any_open(ui.ctx()) {
            self.peek.want = Some(what);
        }
    }

    /// The settings to show in place of the photo's own, when something is pointed at. Called once a frame, after
    /// the panels.
    pub(super) fn peeked(&mut self, ctx: &egui::Context) {
        let Some(want) = self.peek.want.take() else {
            (self.peek.since, self.peek.on) = (None, None);
            return;
        };
        let now = ctx.input(|i| i.time);
        let since = *self.peek.since.get_or_insert(now);
        if !matches!(want, Peek::Without(_)) && now - since < PEEK_AFTER {
            ctx.request_repaint_after(std::time::Duration::from_secs_f64(PEEK_AFTER));
            return;
        }
        if self.peek.on.as_ref().is_some_and(|(w, own, _)| *w == want && *own == self.params) {
            return;
        }
        let mut look = match want {
            Peek::Preset(i) if i < self.presets.len() => self.with_preset(i).1.full.as_ref().clone(),
            Peek::Snapshot(i) => match self.params.snapshots.get(i) { Some(s) => keep_own(s.params.clone(), &self.params), None => return },
            Peek::Step(i) if i < self.history.len() => self.history[i].clone(),
            Peek::Without(i) => {
                let start = self.current.as_deref().map_or_else(Params::default, Params::for_file);
                presets::with_keys(&self.params, &start, sections::SECTION_KEYS[i])
            }
            _ => return,
        };
        if let Some(ph) = &self.photo {
            move_marks(&self.params, &mut look, ph.preview.width(), ph.preview.height());
        }
        self.peek.on = Some((want, self.params.clone(), look));
    }

    fn preset_list(&mut self, ui: &mut Ui) {
        // The built-in looks in their groups, then your own. Basic and your own start open.
        let mut first = 0;
        let yours = ("Yours", self.presets.len().saturating_sub(self.builtin_presets));
        for (g, (title, n)) in crate::presets::GROUPS.into_iter().chain([yours]).enumerate() {
            let range = first..(first + n).min(self.presets.len());
            first = range.end;
            if range.is_empty() {
                continue;
            }
            let open = self.sections.group(title, g == 0 || title == "Yours");
            let (r, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 28.0), Sense::click());
            let col = if open || resp.hovered() { TEXT } else { TEXT2 };
            // A closed group still says that the preset on the photo is in it.
            let on = !open && self.applied.as_ref().is_some_and(|a| self.presets[range.clone()].iter().any(|p| p.name == a.name));
            let t = ui.painter().text(pos2(r.left(), r.center().y), Align2::LEFT_CENTER, format!("{title} ({})", range.len()), FontId::proportional(12.5), col);
            if on {
                ui.painter().circle_filled(pos2(t.right() + 8.0, r.center().y), 3.0, BONE);
            }
            ui.painter().text(pos2(r.right() - 4.0, r.center().y), Align2::RIGHT_CENTER, if open { "−" } else { "+" }, FontId::proportional(14.0), TEXT3);
            if resp.clicked() {
                self.sections.set_group(title, !open);
                self.left.show_group = (!open).then_some(title);
            }
            resp.on_hover_cursor(egui::CursorIcon::PointingHand).widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, open, title));
            if open {
                range.for_each(|i| self.preset_row(ui, i));
                // Opened low in the list, a group used to show nothing but a changed sign.
                if self.left.show_group == Some(title) {
                    self.left.show_group = None;
                    ui.scroll_to_rect(r, Some(Align::Min));
                }
            }
        }
        // Film stocks you saved in Negative live in the same list: picking one converts this frame with it.
        let mut film = None;
        if !self.my_stocks.is_empty() {
            ui.add_space(6.0);
            ui.label(caps("My film"));
            for (k, (_, c)) in self.my_stocks.iter().enumerate() {
                let on = self.params.neg.enabled && c.apply(&self.params.neg) == self.params.neg;
                if ui.add(egui::Button::new(RichText::new(&c.name).size(13.0).color(if on { INK } else { TEXT })).fill(if on { BONE } else { Color32::TRANSPARENT }).stroke(Stroke::NONE).min_size(vec2(ui.available_width(), 30.0)))
                    .on_hover_text("Convert this negative with the film stock you saved in Negative").clicked()
                {
                    film = Some(k);
                }
            }
        }
        if let Some(k) = film {
            let name = self.my_stocks[k].1.name.clone();
            self.params.neg = self.my_stocks[k].1.apply(&self.params.neg);
            self.name_step(format!("Film {name}"));
            self.status = format!("Converting with {name}");
        }
    }

    fn preset_row(&mut self, ui: &mut Ui, i: usize) {
        let name = self.presets[i].name.clone();
        let mine = i >= self.builtin_presets;
        if mine && self.left.rename.as_ref().is_some_and(|r| r.0 == Named::Preset(name.clone())) {
            if let Some(to) = self.rename_field(ui, 36.0) {
                self.rename_preset(&name, &to);
            }
            return;
        }
        let on = self.applied.as_ref().is_some_and(|a| a.name == name);
        let (r, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 36.0), Sense::click());
        if self.left.show_preset.as_ref() == Some(&name) {
            self.left.show_preset = None;
            resp.scroll_to_me(None);
        }
        if !ui.is_rect_visible(r) {
            return;
        }
        if on || resp.contains_pointer() {
            ui.painter().rect_filled(r, 3.0, if on { BONE } else { CARD });
        }
        let th = Rect::from_min_size(r.min + vec2(4.0, 4.0), vec2(40.0, 28.0));
        match self.preset_tex.get(i) {
            Some(t) => egui::Image::new(t).uv(cover_uv(t, 40.0 / 28.0)).corner_radius(4).paint_at(ui, th),
            None => {
                ui.painter().rect_filled(th, 4.0, if on { hex(0xD0CCC4) } else { CARD });
            }
        }
        let g = one_line(ui, &name, FontId::proportional(13.0), if on { INK } else { TEXT }, r.right() - th.right() - 14.0 - if mine { 24.0 } else { 0.0 });
        ui.painter().galley(pos2(th.right() + 10.0, r.center().y - g.size().y / 2.0), g, TEXT);
        resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, on, &name));
        let hit = if mine { row_menu(ui, r, &resp, on, "Update with this photo's settings") } else { None };
        self.peek_at(ui, &resp, Peek::Preset(i));
        if resp.clicked() && self.current.is_some() {
            self.apply_preset(i);
        }
        match hit {
            Some(RowDo::Rename) => self.left.rename = Some((Named::Preset(name.clone()), name, false)),
            Some(RowDo::Update) => {
                let p = Preset { params: self.params.clone(), ..self.presets[i].clone() };
                self.write_presets(format!("Updated {name}"), vec![(name, Some(p))]);
            }
            Some(RowDo::Delete) => {
                self.write_presets(format!("Deleted {name}"), vec![(name, None)]);
            }
            None => {}
        }
    }

    /// The name field standing in for a row. Returns the new name once it is entered; Esc keeps the old one.
    fn rename_field(&mut self, ui: &mut Ui, h: f32) -> Option<String> {
        let (_, text, seen) = self.left.rename.as_mut()?;
        let te = ui.add_sized(vec2(ui.available_width(), h - 4.0), egui::TextEdit::singleline(text).margin(vec2(8.0, 5.0)).align(Align2::LEFT_CENTER));
        if !*seen {
            te.request_focus();
            let mut st = egui::text_edit::TextEditState::load(ui.ctx(), te.id).unwrap_or_default();
            st.cursor.set_char_range(Some(egui::text_selection::CCursorRange::select_all_str(text)));
            st.store(ui.ctx(), te.id);
            *seen = true;
            return None;
        }
        if te.has_focus() {
            return None;
        }
        let text = text.trim().to_string();
        self.left.rename = None;
        (!text.is_empty() && !ui.input(|i| i.key_pressed(egui::Key::Escape))).then_some(text)
    }

    /// Where presets are applied from: the photo without the preset it has now (if the new one replaces it) but
    /// with everything done by hand since, and that with preset `i` on it.
    fn with_preset(&self, i: usize) -> (Params, Applied) {
        let p = &self.presets[i];
        let base = match &self.applied {
            Some(a) if self.presets.iter().find(|q| q.name == a.name).is_none_or(|q| q.overlaps(p)) => carry_edits(&a.mixed(a.amt), &self.params, &a.base),
            _ => self.params.clone(),
        };
        // The look that sets nothing goes back to where this kind of file starts (a JPEG has no capture sharpening).
        let full = match (&p.keys, &self.current) {
            (None, Some(f)) if i < self.builtin_presets => Preset { params: Params::for_file(f), ..p.clone() }.on(&base),
            _ => p.on(&base),
        };
        (base.clone(), Applied { name: p.name.clone(), base: Arc::new(base), full: Arc::new(full), amt: 100.0 })
    }

    pub(super) fn apply_preset(&mut self, i: usize) {
        let (_, a) = self.with_preset(i);
        self.params = a.full.as_ref().clone();
        self.name_step(format!("Preset {}", a.name));
        self.applied = Some(a);
    }

    /// Under the list: how much of the preset is on, saving one, bringing some in, and undoing the last change to them.
    fn preset_actions(&mut self, ui: &mut Ui) {
        let mut amt = self.applied.as_ref().map_or(100.0, |a| a.amt);
        let on = self.applied.is_some();
        sections::gated(ui, on, "Pick a preset first. Amount then sets how much of it is on, from none to twice as strong", |ui| slider(ui, "Amount", &mut amt, 0.0, 200.0, 100.0, None));
        if let Some(a) = &mut self.applied
            && amt != a.amt
        {
            self.params = carry_edits(&a.mixed(a.amt), &self.params, &a.mixed(amt));
            a.amt = amt;
            self.step_name = Some((format!("Preset {}", a.name), format!("{amt:.0}%")));
        }
        ui.columns(2, |c| {
            let btn = |t: &str, w: f32| egui::Button::new(RichText::new(t).size(12.0)).min_size(vec2(w, 28.0));
            let w = c[0].available_width();
            if c[0].add_enabled(self.current.is_some(), btn("Save preset…", w)).on_hover_text("Save this photo's settings, or some of them, to use on other photos").on_disabled_hover_text("Open a photo first").clicked() {
                self.open_save_preset();
            }
            if c[1].add(btn("Import…", w)).on_hover_text("Bring in Lightroom presets (.xmp files)").clicked()
                && let Some(files) = rfd::FileDialog::new().add_filter("Lightroom preset", &["xmp"]).pick_files()
            {
                self.import_presets(&files);
            }
        });
    }

    pub(super) fn open_save_preset(&mut self) {
        let start = self.current.as_deref().map_or_else(Params::default, Params::for_file);
        let changed = presets::changed_keys(&start, &self.params);
        let mut on: Vec<bool> = preset_groups().iter().map(|g| g.1.iter().any(|k| changed.contains(k))).collect();
        if !on.contains(&true) {
            on.fill(true);
        }
        self.left.save = Some(SaveDlg { name: String::new(), on });
    }

    fn save_preset_window(&mut self, ctx: &egui::Context) {
        let Some(d) = &mut self.left.save else { return };
        let groups = preset_groups();
        let file = file_name(&d.name);
        let taken = self.presets.iter().position(|p| p.name.eq_ignore_ascii_case(&file)).filter(|_| !d.name.trim().is_empty());
        let builtin = taken.is_some_and(|i| i < self.builtin_presets);
        let mut go = false;
        let open = dialog(ctx, "save_preset", "Save preset", 380.0, |ui| {
            let te = ui.add(egui::TextEdit::singleline(&mut d.name).hint_text("Name").desired_width(f32::INFINITY).margin(vec2(8.0, 6.0)));
            if ui.memory(|m| m.focused().is_none()) && d.name.is_empty() {
                te.request_focus();
            }
            let enter = te.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            ui.add_space(6.0);
            ui.label(RichText::new("It sets the groups ticked here and leaves the rest of a photo alone. Ticked to begin with are the ones you changed on this photo.").size(12.0).color(TEXT2));
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                if small_action(ui, "All", false).clicked() {
                    d.on.fill(true);
                }
                if small_action(ui, "None", false).clicked() {
                    d.on.fill(false);
                }
            });
            ui.add_space(4.0);
            ui.columns(2, |c| {
                let half = groups.len().div_ceil(2);
                for (i, (name, _)) in groups.iter().enumerate() {
                    c[i / half].checkbox(&mut d.on[i], RichText::new(*name).size(12.0));
                }
            });
            ui.add_space(10.0);
            if builtin {
                ui.label(RichText::new("A built-in preset has this name. Choose another.").size(12.0).color(WARN));
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let can = !d.name.trim().is_empty() && d.on.contains(&true) && !builtin;
                go = (primary(ui, if taken.is_some() && !builtin { "Replace preset" } else { "Save preset" }, can).clicked() || enter) && can;
            });
        });
        if go {
            let keys: Vec<String> = groups.iter().zip(&d.on).filter(|(_, on)| **on).flat_map(|(g, _)| g.1.iter().map(|k| k.to_string())).collect();
            // Replacing keeps the old file's own capitals, so it is the same file everywhere.
            let name = taken.map_or(file, |i| self.presets[i].name.clone());
            let p = Preset { name: name.clone(), params: self.params.clone(), keys: Some(keys) };
            self.write_presets(format!("{} {name}", if taken.is_some() { "Replaced" } else { "Saved" }), vec![(name.clone(), Some(p))]);
            self.sections.set_group("Yours", true);
            self.left.show_preset = Some(name);
        }
        if go || !open {
            self.left.save = None;
        }
    }

    fn import_presets(&mut self, files: &[PathBuf]) {
        let (mut add, mut failed): (Vec<(String, Option<Preset>)>, _) = (vec![], 0);
        for f in files {
            let Some((name, p)) = import_xmp_preset(f) else { failed += 1; continue };
            // A name no other preset has: "Matte 2" when "Matte" exists.
            let clean = file_name(&name);
            let taken = |n: &str| self.presets.iter().any(|p| p.name.eq_ignore_ascii_case(n)) || add.iter().any(|a| a.0.eq_ignore_ascii_case(n));
            let name = std::iter::once(clean.clone()).chain((2..).map(|k| format!("{clean} {k}"))).find(|n| !taken(n)).unwrap();
            // Only what the file sets apart from the defaults: a Lightroom preset for grain is not one for exposure.
            add.push((name.clone(), Some(Preset::of_changes(name, p))));
        }
        let n = add.len();
        let what = format!("Imported {n} preset{}", if n == 1 { "" } else { "s" });
        if n > 0 && self.write_presets(what.clone(), add) {
            self.sections.set_group("Yours", true);
        }
        if failed > 0 {
            self.status = format!("{what}. {failed} could not be read");
        }
    }

    fn rename_preset(&mut self, from: &str, to: &str) {
        let to = file_name(to);
        if to == from {
            return;
        }
        if self.presets.iter().any(|p| p.name.eq_ignore_ascii_case(&to) && !p.name.eq_ignore_ascii_case(from)) {
            self.status = format!("Could not rename it: there is already a preset called {to}");
            return;
        }
        let Some(p) = self.presets.iter().find(|p| p.name == from).cloned() else { return };
        // The old file goes first: on a disk that ignores capitals, "matte" and "Matte" are one file.
        if self.write_presets(format!("Renamed {from} to {to}"), vec![(from.to_string(), None), (to.clone(), Some(Preset { name: to.clone(), ..p }))])
            && let Some(a) = &mut self.applied
            && a.name == from
        {
            a.name = to;
        }
    }

    /// Save (or, with None, delete) preset files, and remember them as they were for Undo.
    fn write_presets(&mut self, what: String, edits: Vec<(String, Option<Preset>)>) -> bool {
        let files: Result<Vec<_>, String> = (|| {
            let dir = user_preset_dir().ok_or("no settings folder")?;
            edits.into_iter().map(|(n, p)| Ok((dir.join(format!("{n}.json")), p.map(|p| p.to_json()).transpose()?.map(String::into_bytes)))).collect()
        })();
        match files.and_then(|f| swap_files(&f)) {
            Ok(before) => {
                self.status = what.clone();
                self.left.undo = Some((what, before));
                self.reload_presets();
                true
            }
            Err(e) => {
                self.status = format!("Could not save presets: {e}");
                self.reload_presets();
                false
            }
        }
    }

    fn undo_presets(&mut self) {
        let Some((what, files)) = self.left.undo.take() else { return };
        self.status = match swap_files(&files) {
            Ok(_) => format!("Undid: {what}"),
            Err(e) => format!("Could not undo it: {e}"),
        };
        self.reload_presets();
    }

    fn reload_presets(&mut self) {
        self.presets.truncate(self.builtin_presets);
        self.presets.extend(user_presets());
        self.drop_looks();
    }

    // ---------- snapshots ----------

    fn snapshots(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            ui.label(caps("Snapshots"));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let key = keys::display(self.keymap.key("snapshot"));
                if ui.add_enabled_ui(self.current.is_some(), |ui| small_action(ui, "+ New", false)).inner.on_hover_text(format!("Keep these settings to come back to ({key})")).on_disabled_hover_text("Open a photo first").clicked() {
                    self.add_snapshot();
                    let i = self.params.snapshots.len() - 1;
                    self.left.rename = Some((Named::Snapshot(i), self.params.snapshots[i].name.clone(), false));
                }
                if let Some((_, what, before)) = self.left.snap_undo.clone().filter(|u| Some(&u.0) == self.current.as_ref())
                    && small_action(ui, "Undo", false).on_hover_text(&what).clicked()
                {
                    self.set_snapshots(before);
                    self.left.snap_undo = None;
                    self.status = format!("Undid: {what}");
                }
            });
        });
        let (mut go, mut act, mut name_it) = (None, None, None);
        if !self.params.snapshots.is_empty() {
            let bare = Params { snapshots: vec![], ..self.params.clone() };
            // A few in view, the rest by scrolling, so the history below keeps its place.
            egui::ScrollArea::vertical().id_salt("snaps").max_height(26.0 * 4.0 + 18.0).auto_shrink([false, true]).show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 2.0;
                for i in 0..self.params.snapshots.len() {
                    if self.left.rename.as_ref().is_some_and(|r| r.0 == Named::Snapshot(i)) {
                        if let Some(to) = self.rename_field(ui, 30.0) {
                            name_it = Some((i, to));
                        }
                        continue;
                    }
                    let sn = &self.params.snapshots[i];
                    let current = keep_own(sn.params.clone(), &bare) == bare;
                    let (r, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 26.0), Sense::click());
                    if current || resp.contains_pointer() {
                        ui.painter().rect_filled(r, 3.0, if current { BONE } else { CARD });
                    }
                    let g = one_line(ui, &sn.name, FontId::proportional(12.0), if current { INK } else { TEXT2 }, r.width() - 40.0);
                    ui.painter().galley(pos2(r.left() + 6.0, r.center().y - g.size().y / 2.0), g, TEXT);
                    if let Some(a) = row_menu(ui, r, &resp, current, "Update with these settings") {
                        act = Some((i, a));
                    }
                    self.peek_at(ui, &resp, Peek::Snapshot(i));
                    if resp.clicked() {
                        go = Some(i);
                    }
                }
            });
        }
        if let Some(i) = go {
            let s = self.params.snapshots[i].clone();
            // Its settings, with the rating, keywords and snapshots the photo has now.
            self.params = keep_own(s.params, &self.params);
            self.applied = None;
            // The names given by "+ New" say it already.
            self.name_step(if s.name.starts_with("Snapshot") { s.name } else { format!("Snapshot {}", s.name) });
        }
        if let Some((i, to)) = name_it {
            let mut all = self.params.snapshots.clone();
            all[i].name = to;
            self.set_snapshots(all);
        }
        if let Some((i, a)) = act {
            let mut all = self.params.snapshots.clone();
            let name = all[i].name.clone();
            match a {
                RowDo::Rename => self.left.rename = Some((Named::Snapshot(i), name, false)),
                RowDo::Update | RowDo::Delete => {
                    let before = all.clone();
                    let what = if matches!(a, RowDo::Delete) {
                        all.remove(i);
                        format!("Deleted {name}")
                    } else {
                        all[i].params = Params { snapshots: vec![], ..self.params.clone() };
                        format!("Updated {name}")
                    };
                    self.set_snapshots(all);
                    self.status = what.clone();
                    self.left.snap_undo = self.current.clone().map(|f| (f, what, before));
                }
            }
        }
        ui.add_space(12.0);
    }

    // ---------- history ----------

    fn history_list(&mut self, ui: &mut Ui) {
        let (mut back, mut on) = (false, false);
        ui.horizontal(|ui| {
            ui.label(caps("History"));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                on = ui.add_enabled_ui(self.hist_pos + 1 < self.history.len(), |ui| small_action(ui, "Redo", false)).inner.on_hover_text("Shift+Ctrl/Cmd+Z").on_disabled_hover_text("Nothing has been undone").clicked();
                back = ui.add_enabled_ui(self.hist_pos > 0, |ui| small_action(ui, "Undo", false)).inner.on_hover_text("Ctrl/Cmd+Z").on_disabled_hover_text("Nothing to undo on this photo").clicked();
            });
        });
        if back || on {
            self.undo(if on { 1 } else { -1 });
        }
        let mut jump = None;
        egui::ScrollArea::vertical().id_salt("hist").auto_shrink([false, false]).show(ui, |ui| {
            if self.current.is_none() {
                ui.label(RichText::new("Changes show here once a frame is open.").size(11.0).color(TEXT3));
                return;
            }
            ui.spacing_mut().item_spacing.y = 2.0;
            for i in (0..self.history.len()).rev() {
                let (r, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 24.0), Sense::click());
                if !ui.is_rect_visible(r) {
                    continue;
                }
                let Some(s) = self.steps.get(i) else { continue };
                let here = i == self.hist_pos;
                // Steps undone are dim until something new replaces them.
                let fg = if here { INK } else if i > self.hist_pos { TEXT3 } else { TEXT2 };
                if here || resp.hovered() {
                    ui.painter().rect_filled(r, 3.0, if here { BONE } else { CARD });
                }
                let v = one_line(ui, &s.val, FontId::monospace(11.0), fg, 110.0);
                let vw = v.size().x;
                ui.painter().galley(pos2(r.right() - 6.0 - vw, r.center().y - v.size().y / 2.0), v, fg);
                let g = one_line(ui, &s.name, FontId::proportional(12.0), fg, r.width() - 20.0 - vw);
                let cut = g.elided;
                ui.painter().galley(pos2(r.left() + 6.0, r.center().y - g.size().y / 2.0), g, fg);
                let resp = if cut { resp.on_hover_text(&s.name) } else { resp };
                self.peek_at(ui, &resp, Peek::Step(i));
                if resp.clicked() {
                    jump = Some(i);
                }
            }
        });
        if let Some(i) = jump {
            self.goto_history(i);
        }
    }
}

/// "Deleted Matte" with an Undo button, at the right end of a row. True when it is pressed.
pub(super) fn undo_tail(ui: &mut Ui, what: &str) -> bool {
    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
        let hit = small_action(ui, "Undo", false).on_hover_text(what).clicked();
        ui.add(egui::Label::new(RichText::new(what).size(11.5).color(TEXT2)).truncate());
        hit
    }).inner
}

/// Write each file (None: delete it), and return them as they were, so the same call with that puts them back.
fn swap_files(files: &[(PathBuf, Option<Vec<u8>>)]) -> Result<Vec<(PathBuf, Option<Vec<u8>>)>, String> {
    let before: Vec<_> = files.iter().map(|(p, _)| (p.clone(), std::fs::read(p).ok())).rev().collect();
    let put = |(p, to): &(PathBuf, Option<Vec<u8>>)| match to {
        Some(b) => p.parent().map_or(Ok(()), std::fs::create_dir_all).and_then(|()| crate::write_atomic(p, b)),
        None if p.exists() => std::fs::remove_file(p),
        None => Ok(()),
    };
    if let Err(e) = files.iter().try_for_each(put) {
        // Renaming removes the old file first: with the new one not written, the preset was gone.
        let _ = before.iter().try_for_each(put);
        return Err(e.to_string());
    }
    Ok(before)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preset_files_come_back_after_a_delete_or_a_rename() {
        let dir = std::env::temp_dir().join(format!("ferrotype-presets-{}", std::process::id()));
        let (a, b) = (dir.join("Matte.json"), dir.join("Faded.json"));
        assert!(swap_files(&[(a.clone(), Some(b"one".to_vec()))]).unwrap()[0].1.is_none());
        // Renamed: the old name goes, the new one comes, and undo turns that round.
        let before = swap_files(&[(a.clone(), None), (b.clone(), Some(b"one".to_vec()))]).unwrap();
        assert!(!a.exists() && b.exists());
        swap_files(&before).unwrap();
        assert!(std::fs::read(&a).unwrap() == b"one" && !b.exists());
        // The new one can't be written (its folder's name is a file's): the old one is still there.
        std::fs::write(dir.join("taken"), b"").unwrap();
        assert!(swap_files(&[(a.clone(), None), (dir.join("taken").join("Faded.json"), Some(b"one".to_vec()))]).is_err());
        assert!(std::fs::read(&a).unwrap() == b"one");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_preset_can_hold_every_group_of_the_look_and_exposure_stands_alone() {
        let g = preset_groups();
        let keys: Vec<&str> = g.iter().flat_map(|g| g.1.iter().copied()).collect();
        assert!(presets::look_keys().all(|k| keys.contains(&k)) && keys.len() == presets::look_keys().count());
        assert!(g.iter().any(|g| g.0 == "Exposure" && g.1 == ["exposure"]));
        assert_eq!(file_name(" a/b: c. "), "a-b- c");
        assert_eq!(file_name("..."), "Preset");
    }

    /// Presses "+ New" the way a hand (or a trackpad's tap, all in one frame) does, then types a name.
    #[test]
    fn a_new_snapshot_takes_the_name_typed_after_the_click() {
        for tap in [false, true] {
            let ctx = egui::Context::default();
            install_style(&ctx);
            let mut app = App::new();
            app.current = Some("a.jpg".into());
            let frame = |app: &mut App, events: Vec<egui::Event>| {
                let input = egui::RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(260.0, 800.0))), events, ..Default::default() };
                let _ = ctx.run_ui(input, |ui| {
                    app.snapshots(ui);
                    focus_ring(ui.ctx());
                });
            };
            frame(&mut app, vec![]);
            frame(&mut app, vec![]);
            let pos = pos2(240.0, 20.0);
            let button = |pressed| egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE };
            if tap {
                frame(&mut app, vec![egui::Event::PointerMoved(pos), button(true), button(false)]);
            } else {
                frame(&mut app, vec![egui::Event::PointerMoved(pos), button(true)]);
                frame(&mut app, vec![button(false)]);
            }
            assert_eq!(app.params.snapshots.len(), 1, "the button was pressed");
            frame(&mut app, vec![]);
            frame(&mut app, vec![egui::Event::Text("Warm".into())]);
            let enter = |pressed| egui::Event::Key { key: egui::Key::Enter, physical_key: None, pressed, repeat: false, modifiers: egui::Modifiers::NONE };
            frame(&mut app, vec![enter(true)]);
            frame(&mut app, vec![enter(false)]);
            assert_eq!(app.params.snapshots[0].name, "Warm", "tap: {tap}");
        }
    }
}
