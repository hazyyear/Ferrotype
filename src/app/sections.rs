//! The sections of Develop's settings panel: their headers (reset, compare, solo), which are open, and the small
//! pieces they are built from.
use super::*;
use std::collections::{BTreeMap, HashSet};

/// How many sections `App::open` keeps (one slot is unused).
pub(super) const N: usize = 15;
pub(super) const BASIC: usize = 0;
pub(super) const CURVE: usize = 1;
pub(super) const MIXER: usize = 2;
pub(super) const GRADE: usize = 3;
pub(super) const DETAIL: usize = 4;
pub(super) const LENS: usize = 5;
pub(super) const GEO: usize = 6;
pub(super) const FX: usize = 7;
pub(super) const CAL: usize = 8;
pub(super) const BORDERS: usize = 9;
pub(super) const HEAL: usize = 10;
pub(super) const MASKS: usize = 11;
pub(super) const LUT: usize = 13;
pub(super) const STOCK: usize = 14;

pub(super) const TITLES: [&str; N] = ["Basic", "Tone curve", "Colour mixer", "Colour grading", "Detail", "Lens corrections", "Crop & transform", "Effects", "Calibration", "Border", "Heal", "Masks", "", "Colour look", "Film stock"];

/// The settings each section holds: what its dot, Reset and eye go by.
pub(super) const SECTION_KEYS: [&[&str]; N] = [
    &["temp", "tint", "exposure", "contrast", "highlights", "shadows", "whites", "blacks", "texture", "clarity", "dehaze", "vibrance", "saturation", "bw", "agx"],
    &["c_hi", "c_li", "c_da", "c_sh", "curves", "curve_lum"],
    &["hsl", "bw_mix", "bw_sens"],
    &["grade", "g_blend", "g_bal"],
    &["sh_amt", "sh_rad", "sh_det", "sh_mask", "nr_lum", "nr_det", "nr_col", "ai_nr"],
    &["o_dist", "o_vig", "o_fringe", "lens", "lens_dist", "lens_vig", "lens_focal", "lens_f", "lens_crop"],
    &["t_vert", "t_hor", "t_rot", "t_scale", "flip_h", "crop"],
    &["vig", "vig_mid", "vig_round", "vig_fea", "vig_hi", "gr_amt", "gr_size", "gr_rough", "gr_hi", "gr_type", "gr_color", "hal_amt", "hal_size", "hal_thr", "hal_film", "hal_remjet", "format"],
    &["cal_sh", "cal", "profile", "dcp", "dcp_tone"],
    &["border"],
    &["spots"],
    &["masks", "grads", "brushes"],
    &[],
    &["lut", "lut_amt"],
    &["fs_stock", "fs_print", "fs_dir", "fs_scatter"],
];

/// Which settings differ from where the photo started, worked out again only when either changes.
#[derive(Default)]
pub(super) struct Changed {
    of: Option<(Params, Params)>,
    keys: HashSet<String>,
}

impl Changed {
    pub fn update(&mut self, p: &Params, start: &Params) {
        if self.of.as_ref().is_some_and(|(a, b)| a == p && b == start) {
            return;
        }
        let map = |p: &Params| match serde_json::to_value(p) { Ok(serde_json::Value::Object(m)) => m, _ => Default::default() };
        let (a, b) = (map(p), map(start));
        self.keys = a.keys().chain(b.keys()).filter(|k| a.get(*k) != b.get(*k)).cloned().collect();
        self.of = Some((p.clone(), start.clone()));
    }

    pub fn any(&self, keys: &[&str]) -> bool {
        keys.iter().any(|k| self.keys.contains(*k))
    }
}

/// How the panels are left, kept between sessions (`panels.json`).
#[derive(Clone, PartialEq, Default, serde::Serialize, serde::Deserialize)]
#[serde(default)]
struct Kept {
    /// The open sections, by title.
    open: Vec<String>,
    /// Opening a section closes the others.
    solo: bool,
    /// Groups of presets opened or closed by hand.
    presets: BTreeMap<String, bool>,
}

pub(super) struct SectionsUi {
    kept: Kept,
    saved: Kept,
    /// A section to bring into view on the next frame, once the panel is laid out with it open.
    pub goto: Option<usize>,
    /// The tool (and Target's mode) the panel last followed.
    pub followed: (Tool, usize),
    pub changed: Changed,
}

fn file() -> Option<PathBuf> {
    Some(crate::keys::dirs_config()?.join("panels.json"))
}

impl SectionsUi {
    /// The panels as they were left, and which sections are open (Basic, the first time).
    pub fn load() -> (Self, [bool; N]) {
        let kept: Option<Kept> = file().and_then(|f| std::fs::read_to_string(f).ok()).and_then(|t| serde_json::from_str(&t).ok());
        let kept = kept.unwrap_or_else(|| Kept { open: vec![TITLES[BASIC].into()], ..Default::default() });
        let open = std::array::from_fn(|i| !TITLES[i].is_empty() && kept.open.iter().any(|o| o == TITLES[i]));
        (SectionsUi { saved: kept.clone(), kept, goto: None, followed: (Tool::None, 0), changed: Default::default() }, open)
    }

    /// Remember how things are left, when that changed. A panel that can't be remembered is not worth a message.
    fn save(&mut self, open: &[bool; N]) {
        self.kept.open = TITLES.iter().zip(open).filter(|(t, o)| **o && !t.is_empty()).map(|(t, _)| t.to_string()).collect();
        if self.kept == self.saved {
            return;
        }
        self.saved = self.kept.clone();
        if let Some(f) = file()
            && let Ok(t) = serde_json::to_string_pretty(&self.kept)
        {
            let _ = f.parent().map(std::fs::create_dir_all);
            let _ = crate::write_atomic(&f, t.as_bytes());
        }
    }

    /// Whether a group of presets is open; `first` until it has been clicked.
    pub fn group(&self, name: &str, first: bool) -> bool {
        self.kept.presets.get(name).copied().unwrap_or(first)
    }

    pub fn set_group(&mut self, name: &str, open: bool) {
        self.kept.presets.insert(name.into(), open);
    }
}

/// The panel's headers while it is drawn, and what was asked of them.
pub(super) struct Heads<'a> {
    open: &'a mut [bool; N],
    ui: &'a mut SectionsUi,
    /// Reset this section; show the photo without this one.
    pub reset: Option<usize>,
    pub without: Option<usize>,
}

impl<'a> Heads<'a> {
    pub fn new(open: &'a mut [bool; N], ui: &'a mut SectionsUi) -> Self {
        Heads { open, ui, reset: None, without: None }
    }

    /// One section: a 40 px header that opens and closes it, and its controls. A changed section has a dot, and,
    /// open or under the pointer, Reset and an eye to hold for the photo without it.
    pub fn show(&mut self, ui: &mut Ui, i: usize, title: &str, body: impl FnOnce(&mut Ui, &Changed)) {
        let arrive = self.ui.goto == Some(i);
        let changed = self.ui.changed.any(SECTION_KEYS[i]);
        let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 40.0), Sense::click());
        let over = resp.contains_pointer();
        if resp.gained_focus() {
            resp.scroll_to_me(None);
        }
        let p = ui.painter().clone();
        if over {
            p.rect_filled(rect, 0.0, hex(0x202024));
        }
        let is_open = self.open[i];
        let t = p.text(pos2(rect.left() + 16.0, rect.center().y), Align2::LEFT_CENTER, title, FontId::new(13.0, semi()), if is_open || over { TEXT } else { TEXT2 });
        if changed {
            p.circle_filled(pos2(t.right() + 8.0, rect.center().y), 3.0, BONE);
        }
        p.text(pos2(rect.right() - 16.0, rect.center().y), Align2::RIGHT_CENTER, if is_open { "−" } else { "+" }, FontId::proportional(14.0), TEXT3);
        resp.widget_info(|| {
            let mut w = egui::WidgetInfo::labeled(egui::Role::DisclosureTriangle, true, if changed { format!("{title}, changed") } else { title.to_string() });
            w.selected = Some(is_open);
            w
        });
        if changed && (is_open || over) && ui.is_enabled() {
            let eye = Rect::from_center_size(pos2(rect.right() - 46.0, rect.center().y), vec2(26.0, 24.0));
            let e = ui.interact(eye, resp.id.with("eye"), Sense::click());
            paint_eye(&p, eye.center(), if e.hovered() { TEXT } else { TEXT2 });
            if e.is_pointer_button_down_on() {
                self.without = Some(i);
            }
            e.on_hover_text("Hold to see the photo without this section");
            let re = Rect::from_center_size(pos2(rect.right() - 82.0, rect.center().y), vec2(42.0, 24.0));
            let r = ui.interact(re, resp.id.with("reset"), Sense::click());
            p.text(re.center(), Align2::CENTER_CENTER, "Reset", FontId::proportional(11.5), if r.hovered() { TEXT } else { TEXT2 });
            if r.hovered() {
                p.hline(re.x_range().shrink(6.0), re.center().y + 8.0, Stroke::new(1.0, TEXT3));
            }
            if r.on_hover_text(format!("Put {} back to where the photo started", title.to_lowercase())).clicked() {
                self.reset = Some(i);
            }
        }
        resp.context_menu(|ui| {
            if ui.add_enabled(changed, egui::Button::new(format!("Reset {}", title.to_lowercase()))).clicked() {
                self.reset = Some(i);
                ui.close();
            }
            ui.separator();
            if ui.checkbox(&mut self.ui.kept.solo, "Solo mode").on_hover_text("Opening a section closes the others").clicked() {
                self.keep_one(i);
                ui.close();
            }
            if ui.button("Open all").clicked() {
                self.ui.kept.solo = false;
                self.open.fill(true);
                ui.close();
            }
            if ui.button("Close all").clicked() {
                self.open.fill(false);
                ui.close();
            }
        });
        if resp.clicked() {
            // Alt-click turns Solo mode on and off, as in Lightroom.
            if ui.input(|i| i.modifiers.alt) {
                self.ui.kept.solo = !self.ui.kept.solo;
            }
            let to = !is_open;
            if self.ui.kept.solo {
                self.open.fill(false);
            }
            self.open[i] = to;
            if to {
                self.ui.goto = Some(i);
                ui.ctx().request_repaint();
            }
        }
        if is_open {
            egui::Frame::new().inner_margin(egui::Margin { left: 16, right: 16, top: 0, bottom: 14 }).show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 10.0;
                body(ui, &self.ui.changed);
            });
        }
        let y = ui.cursor().top();
        ui.painter().hline(ui.max_rect().x_range(), y, Stroke::new(1.0, DIVIDER));
        // Opened: bring it into view, all of it if it fits, or from its header down. Opening one low in the list
        // used to show nothing but a changed sign.
        if arrive {
            self.ui.goto = None;
            let all = Rect::from_min_max(rect.min, pos2(rect.right(), y));
            if all.height() <= ui.clip_rect().height() { ui.scroll_to_rect(all, None) } else { ui.scroll_to_rect(rect, Some(Align::Min)) }
        }
    }

    fn keep_one(&mut self, i: usize) {
        if self.ui.kept.solo {
            let was = self.open[i];
            self.open.fill(false);
            self.open[i] = was;
        }
    }

    /// Under the last section: how the sections open.
    pub fn foot(&mut self, ui: &mut Ui) {
        egui::Frame::new().inner_margin(egui::Margin::symmetric(16, 10)).show(ui, |ui| {
            switch_row(ui, "Solo mode", &mut self.ui.kept.solo).on_hover_text("Opening a section closes the others. Alt-click a section's title turns this on and off too");
        });
    }

    /// A tool was turned on: open the section with its settings and bring it into view, whichever way it was
    /// turned on (a key used to leave the section closed).
    pub fn follow(&mut self, tool: Tool, target: usize) {
        if self.ui.followed == (tool, target) {
            return;
        }
        self.ui.followed = (tool, target);
        let i = match tool {
            Tool::Crop => GEO,
            Tool::Heal => HEAL,
            Tool::Target => if target == 0 { CURVE } else { MIXER },
            Tool::Mask | Tool::None | Tool::Sample | Tool::Chart => return,
        };
        if self.ui.kept.solo {
            self.open.fill(false);
        }
        self.open[i] = true;
        self.ui.goto = Some(i);
    }

    pub fn remember(&mut self) {
        self.ui.save(self.open);
    }
}

fn paint_eye(p: &egui::Painter, c: Pos2, col: Color32) {
    let lid = |s: f32| (0..=12).map(move |k| { let t = k as f32 / 12.0; c + vec2(-7.0 + 14.0 * t, s * 4.6 * (t * std::f32::consts::PI).sin()) });
    p.add(egui::Shape::closed_line(lid(-1.0).chain(lid(1.0).collect::<Vec<_>>().into_iter().rev()).collect(), Stroke::new(1.2, col)));
    p.circle_filled(c, 2.0, col);
}

/// A group's title, its own actions on the right, and Reset beside them once something in the group is changed.
/// Returns the action pressed, counted from 0, with Reset after the last. Double-clicking the title resets too.
pub(super) fn group_row(ui: &mut Ui, title: &str, actions: &[(&str, &str)], changed: bool) -> Option<usize> {
    let mut hit = None;
    ui.horizontal(|ui| {
        let t = ui.add(egui::Label::new(caps(title)).selectable(false).sense(if changed { Sense::click() } else { Sense::hover() }));
        if changed && t.on_hover_text("Double-click to reset this group").double_clicked() {
            hit = Some(actions.len());
        }
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if changed && small_action(ui, "Reset", false).clicked() {
                hit = Some(actions.len());
            }
            for (k, (name, tip)) in actions.iter().enumerate().rev() {
                if small_action(ui, name, false).on_hover_text(*tip).clicked() {
                    hit = Some(k);
                }
            }
        });
    });
    hit
}

/// Controls that change nothing until something else is set: dimmed, and pointing at them says what to do first.
pub(super) fn gated<R>(ui: &mut Ui, on: bool, why: &str, body: impl FnOnce(&mut Ui) -> R) {
    let r = ui.add_enabled_ui(on, body).response.rect;
    if !on {
        let id = ui.next_auto_id().with("gated");
        ui.interact(r, id, Sense::hover()).on_hover_text(why);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_setting_of_the_look_is_in_one_section() {
        // Reset and the dot go by this list: a setting in none of them would be left behind by both.
        for k in crate::presets::look_keys() {
            assert_eq!(SECTION_KEYS.iter().filter(|s| s.contains(&k)).count(), 1, "{k}");
        }
        let d = Params::default();
        let p = Params { exposure: 1.0, sh_rad: 2.0, rating: 3, ..d.clone() };
        let mut c = Changed::default();
        c.update(&p, &d);
        let on: Vec<&str> = (0..N).filter(|i| c.any(SECTION_KEYS[*i])).map(|i| TITLES[i]).collect();
        assert_eq!(on, ["Basic", "Detail"]);
        // One section put back leaves the others.
        let q = crate::presets::with_keys(&p, &d, SECTION_KEYS[DETAIL]);
        assert_eq!((q.sh_rad, q.exposure, q.rating), (1.0, 1.0, 3));
    }

    /// Alt-click can't be tried under the test display: its window manager moves the window with it.
    #[test]
    fn solo_mode_and_the_headers() {
        let ctx = egui::Context::default();
        crate::widgets::install_style(&ctx);
        let mut ui_state = SectionsUi { kept: Kept::default(), saved: Kept::default(), goto: None, followed: (Tool::None, 0), changed: Default::default() };
        let mut open = [false; N];
        open[BASIC] = true;
        let mut click = |row: f32, modifiers: egui::Modifiers, open: &mut [bool; N]| {
            let pos = pos2(100.0, row * 40.0 + 20.0);
            let press = |pressed| egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers };
            for events in [vec![egui::Event::ModifiersChanged(modifiers)], vec![egui::Event::PointerMoved(pos)], vec![press(true)], vec![press(false)], vec![]] {
                let input = egui::RawInput { screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(340.0, 800.0))), events, ..Default::default() };
                let _ = ctx.run_ui(input, |ui| {
                    ui.spacing_mut().item_spacing.y = 0.0;
                    let mut h = Heads::new(open, &mut ui_state);
                    for i in [BASIC, CURVE, MIXER] {
                        h.show(ui, i, TITLES[i], |_, _| {});
                    }
                });
            }
            ui_state.kept.solo
        };
        let is_open = |o: &[bool; N]| (0..N).filter(|i| o[*i]).collect::<Vec<_>>();
        // Basic is open and empty but for its margin, so the headers under it sit a little lower than their row.
        assert!(!click(1.4, egui::Modifiers::NONE, &mut open));
        assert_eq!(is_open(&open), [BASIC, CURVE]);
        assert!(!click(0.0, egui::Modifiers::NONE, &mut open));
        assert_eq!(is_open(&open), [CURVE]);
        // Alt-click: Solo mode goes on, and only the section clicked is left open.
        assert!(click(0.0, egui::Modifiers::ALT, &mut open));
        assert_eq!(is_open(&open), [BASIC]);
        assert!(click(1.4, egui::Modifiers::NONE, &mut open));
        assert_eq!(is_open(&open), [CURVE]);
        // And off again.
        assert!(!click(0.0, egui::Modifiers::ALT, &mut open));
        assert!(!click(1.4, egui::Modifiers::NONE, &mut open));
        assert!(open[BASIC]);
    }
}
