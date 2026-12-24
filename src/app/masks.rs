//! Masks: the panel (list, shapes, settings) and the Mask tool on the photo.
use super::*;
use crate::develop::{Mask, MaskOp, MaskPart, Shape};

/// What a drag on the photo draws when it doesn't grab a handle.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum Draw {
    Linear,
    Radial,
    Brush,
}

/// Mask panel and tool state.
pub(super) struct MaskUi {
    pub sel: usize,
    pub draw: Draw,
    /// How the next shape combines with the mask.
    pub op: MaskOp,
    pub overlay: bool,
    /// Next click on the photo picks the colour for a colour-range shape.
    pub pick: bool,
    pub size: f32,
    pub erase: bool,
    /// Auto mask: brush strokes stay on colours like the one under the brush's centre, so they stop at edges.
    pub auto: bool,
    tab: usize,
    curve_chan: usize,
    curve_grab: Option<usize>,
    /// Dragging: (part, handle) where handle 0 = new shape, 1 = point a / centre, 2 = point b / x radius, 3 = y radius,
    /// 4 = the whole gradient, 5 and 6 = the radii's far sides, 7 = the angle.
    drag: Option<(usize, u8)>,
    /// The overlay stands aside since a setting of the mask was changed: the red covers what is being judged. It
    /// comes back when the mask's shape changes, another mask is chosen, or its name is pointed at.
    resting: bool,
    pointed: bool,
    /// The mask being renamed, its name so far, and whether its field has had the keyboard.
    rename: Option<(usize, String, bool)>,
    /// The shape last drawn or touched on the photo, in the mask that is chosen: what Delete removes.
    pub part: Option<usize>,
    /// Where the pointer last was while a whole gradient is dragged (frame fractions).
    last: [f32; 2],
}

impl Default for MaskUi {
    fn default() -> Self {
        MaskUi {
            sel: 0, draw: Draw::Linear, op: MaskOp::Add, overlay: true, pick: false, size: 4.0, erase: false, auto: false, tab: 0, curve_chan: 0, curve_grab: None, drag: None,
            resting: false, pointed: false, rename: None, part: None, last: [0.0; 2],
        }
    }
}

impl MaskUi {
    /// Whether the photo shows the mask in red now.
    pub fn overlay_on(&self) -> bool {
        self.overlay && (!self.resting || self.pointed)
    }
}

const OPS: [(MaskOp, &str, &str); 3] = [
    (MaskOp::Add, "Add", "Another shape: the mask covers both"),
    (MaskOp::Subtract, "Subtract", "A shape to take out of the mask"),
    (MaskOp::Intersect, "Intersect", "Keep only what is inside the new shape too"),
];

/// A new shape of `kind` that needs no drawing, or None for drawn shapes.
fn instant(kind: usize) -> Option<Shape> {
    match kind {
        3 => Some(Shape::Luminance { lo: 0.6, hi: 1.0, soft: 0.1 }),
        // Range 0 until a colour is picked: a grey target at 30 already changed every mid-grey in the photo.
        4 => Some(Shape::Color { rgb: [0.5, 0.5, 0.5], range: 0.0 }),
        5 => Some(Shape::All),
        _ => None,
    }
}

const KINDS: [(&str, &str); 6] = [
    ("Linear", "Fades across the photo from a line you drag, for a sky or a foreground"),
    ("Radial", "An ellipse you drag, for a face or a light in a corner"),
    ("Brush", "Painted by hand"),
    ("Luminance", "A range of brightness, for example only the bright clouds"),
    ("Colour", "Everything near a colour you click"),
    ("Whole photo", "All of it, to subtract other shapes from"),
];

/// Add a shape of `kind` to the mask, or get ready to draw one.
fn add_shape(st: &mut MaskUi, m: &mut Mask, kind: usize, op: MaskOp) {
    st.op = op;
    st.resting = false;
    match instant(kind) {
        Some(shape) => {
            m.parts.push(MaskPart { shape, op: if m.parts.is_empty() { MaskOp::Add } else { op }, invert: false });
            st.pick = kind == 4;
        }
        None => (st.draw, st.pick) = ([Draw::Linear, Draw::Radial, Draw::Brush][kind], false),
    }
}

/// The first "Mask N" not taken: after deleting one of three, the next used to be a second "Mask 3".
fn new_name(masks: &[Mask]) -> String {
    (1..).map(|k| format!("Mask {k}")).find(|n| masks.iter().all(|m| m.name != *n)).unwrap()
}

/// "Sky" copied is "Sky 2", then "Sky 3".
fn copy_name(masks: &[Mask], of: &str) -> String {
    let stem = of.trim_end_matches(|c: char| c.is_ascii_digit()).trim_end();
    let stem = if stem.is_empty() { of } else { stem };
    (2..).map(|k| format!("{stem} {k}")).find(|n| masks.iter().all(|m| m.name != *n)).unwrap()
}

/// What to do with a mask, from the menu on its row.
#[derive(Clone, Copy)]
enum Act {
    Rename,
    Duplicate,
    Inverted,
    Hide,
    Up,
    Down,
    Delete,
}

/// The list of masks: a dot that shows or hides each one's effect, its name, and a menu. Returns what was asked.
fn mask_list(ui: &mut Ui, st: &mut MaskUi, masks: &mut [Mask]) -> (Option<usize>, Option<(usize, Act)>) {
    let (mut chosen, mut act) = (None, None);
    let n = masks.len();
    ui.spacing_mut().item_spacing.y = 2.0;
    for (i, m) in masks.iter_mut().enumerate() {
        let (r, row) = ui.allocate_exact_size(vec2(ui.available_width(), 28.0), Sense::click());
        if let Some((k, text, seen)) = &mut st.rename
            && *k == i
        {
            let te = ui.put(r.shrink2(vec2(0.0, 1.0)), egui::TextEdit::singleline(text).margin(vec2(8.0, 5.0)));
            if !*seen {
                *seen = true;
                te.request_focus();
                let mut state = egui::text_edit::TextEditState::load(ui.ctx(), te.id).unwrap_or_default();
                state.cursor.set_char_range(Some(egui::text_selection::CCursorRange::select_all_str(text)));
                state.store(ui.ctx(), te.id);
            } else if !te.has_focus() {
                if !ui.input(|i| i.key_pressed(egui::Key::Escape)) && !text.trim().is_empty() {
                    m.name = text.trim().to_string();
                }
                st.rename = None;
            }
            continue;
        }
        let on = i == st.sel;
        if on || row.contains_pointer() {
            ui.painter().rect_filled(r, 3.0, if on { BONE } else { CARD });
        }
        st.pointed |= row.contains_pointer() && on;
        // Show/hide: a filled dot when on, a ring when hidden.
        let spot = Rect::from_center_size(pos2(r.left() + 14.0, r.center().y), vec2(26.0, 26.0));
        let dot = ui.interact(spot, row.id.with("dot"), Sense::click());
        let fg = if on { INK } else { TEXT };
        if m.hidden {
            ui.painter().circle_stroke(spot.center(), 4.5, Stroke::new(1.5, if on { ON_BONE } else { TEXT3 }));
        } else {
            ui.painter().circle_filled(spot.center(), 5.0, fg);
        }
        dot.widget_info(|| egui::WidgetInfo::selected(egui::Role::CheckBox, true, !m.hidden, format!("{} is on", m.name)));
        if dot.on_hover_text(if m.hidden { "Hidden: click to show this mask's effect" } else { "Hide this mask's effect" }).clicked() {
            m.hidden = !m.hidden;
        }
        let what = if m.parts.is_empty() { "empty".to_string() } else { m.parts.iter().map(|p| p.shape.name().split(' ').next().unwrap_or("")).collect::<Vec<_>>().join(", ") };
        let g = one_line(ui, &m.name, FontId::proportional(12.5), if m.hidden && !on { TEXT2 } else { fg }, r.width() - 70.0);
        let w = g.size().x;
        ui.painter().galley(pos2(r.left() + 30.0, r.center().y - g.size().y / 2.0), g, fg);
        let left = r.width() - 30.0 - w - 48.0;
        if left > 40.0 {
            let g = one_line(ui, &what, FontId::proportional(11.0), if on { ON_BONE } else { TEXT3 }, left);
            ui.painter().galley(pos2(r.left() + 40.0 + w, r.center().y - g.size().y / 2.0), g, fg);
        }
        row.widget_info(|| egui::WidgetInfo::selected(egui::Role::RadioButton, true, on, &m.name));
        let hidden = m.hidden;
        let hit = dots_menu(ui, r, &row, on, |ui| {
            let mut hit = None;
            for (a, text, ok) in [
                (Act::Rename, "Rename", true), (Act::Duplicate, "Duplicate", true), (Act::Inverted, "Duplicate and invert", true),
                (Act::Hide, if hidden { "Show" } else { "Hide" }, true), (Act::Up, "Move up", i > 0), (Act::Down, "Move down", i + 1 < n), (Act::Delete, "Delete", true),
            ] {
                if ui.add_enabled(ok, egui::Button::new(text)).clicked() {
                    hit = Some(a);
                    ui.close();
                }
            }
            hit
        });
        if let Some(a) = hit {
            act = Some((i, a));
        }
        if row.double_clicked() {
            act = Some((i, Act::Rename));
        }
        if row.clicked() {
            chosen = Some(i);
        }
    }
    (chosen, act)
}

/// The Masks section of the Develop panel. Returns true when the Mask tool should be switched on (to draw), and
/// what the history should call a step that isn't a change of settings.
pub(super) fn masks_panel(ui: &mut Ui, st: &mut MaskUi, p: &mut Params) -> (bool, Option<String>) {
    let (mut want_tool, mut step) = (false, None);
    ui.spacing_mut().item_spacing.y = 8.0;
    st.pointed = false;
    let mut kind = None;
    let empty = p.masks.is_empty();
    // Three across, all six in view. Below the first mask they fold into one button, so the settings stay near.
    let mut grid = |ui: &mut Ui| {
        for row in 0..2 {
            ui.columns(3, |c| {
                for (k, c) in c.iter_mut().enumerate() {
                    let (name, tip) = KINDS[row * 3 + k];
                    if c.add(egui::Button::new(RichText::new(name).size(12.0)).min_size(vec2(c.available_width(), 28.0))).on_hover_text(tip).clicked() {
                        kind = Some(row * 3 + k);
                    }
                }
            });
        }
    };
    if empty {
        ui.label(RichText::new("A mask limits settings to part of the photo. Start with a shape, or with a range of brightness or colour. You can add and subtract more of them after.").size(11.5).color(TEXT2));
        grid(ui);
    } else {
        st.sel = st.sel.min(p.masks.len() - 1);
        ui.scope(|ui| {
            let (chosen, act) = mask_list(ui, st, &mut p.masks);
            if let Some(i) = chosen {
                (st.sel, st.resting, st.pick) = (i, false, false);
                want_tool = true;
            }
            if chosen.is_some() || act.is_some() {
                st.part = None; // counted in the mask that was chosen: Delete would take a shape of another one
            }
            if let Some((i, a)) = act {
                let name = p.masks[i].name.clone();
                match a {
                    Act::Rename => st.rename = Some((i, name, false)),
                    Act::Duplicate | Act::Inverted => {
                        let mut m = p.masks[i].clone();
                        m.name = copy_name(&p.masks, &name);
                        // The rest of the photo, ready for settings of its own.
                        if matches!(a, Act::Inverted) {
                            m.invert = !m.invert;
                            m.adj = Params::default();
                        }
                        step = Some(format!("{name} copied"));
                        p.masks.insert(i + 1, m);
                        (st.sel, st.resting) = (i + 1, false);
                    }
                    Act::Hide => p.masks[i].hidden = !p.masks[i].hidden,
                    Act::Up | Act::Down => {
                        let j = if matches!(a, Act::Up) { i - 1 } else { i + 1 };
                        p.masks.swap(i, j);
                        st.sel = j;
                        step = Some(format!("{name} moved"));
                    }
                    Act::Delete => {
                        p.masks.remove(i);
                        if i < st.sel || st.sel >= p.masks.len() {
                            st.sel = st.sel.saturating_sub(1);
                        }
                        step = Some(format!("{name} deleted"));
                    }
                }
            }
        });
        ui.menu_button("New mask", |ui| {
            for (k, (name, tip)) in KINDS.iter().enumerate() {
                if ui.button(*name).on_hover_text(*tip).clicked() {
                    kind = Some(k);
                    ui.close();
                }
            }
        });
    }
    if let Some(k) = kind {
        let mut m = Mask { name: new_name(&p.masks), ..Default::default() };
        add_shape(st, &mut m, k, MaskOp::Add);
        step = Some(format!("New {}", m.name));
        p.masks.push(m);
        (st.sel, st.part) = (p.masks.len() - 1, None);
        return (true, step);
    }
    let Some(m) = p.masks.get_mut(st.sel) else { return (want_tool, step) };

    // Its shapes, and three ways to add one.
    let before = (m.parts.clone(), m.invert, m.feather);
    ui.add_space(4.0);
    ui.label(caps(&format!("Shapes in {}", m.name)));
    let mut remove_part = None;
    for (k, part) in m.parts.iter_mut().enumerate() {
        ui.horizontal(|ui| {
            ui.label(RichText::new(part.shape.name()).size(12.0).color(LABEL));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ghost(ui, "×", false).on_hover_text("Remove this shape").clicked() {
                    remove_part = Some(k);
                }
                ui.checkbox(&mut part.invert, "Invert");
                if k > 0 {
                    egui::ComboBox::from_id_salt(("op", k)).width(84.0).selected_text(OPS.iter().find(|o| o.0 == part.op).map_or("", |o| o.1)).show_ui(ui, |ui| {
                        for (op, name, _) in OPS {
                            pick(ui, &mut part.op, op, name);
                        }
                    });
                }
            });
        });
        match &mut part.shape {
            Shape::Luminance { lo, hi, soft } => {
                let (mut a, mut b, mut c) = (*lo * 100.0, *hi * 100.0, *soft * 100.0);
                slider(ui, "From", &mut a, 0.0, 100.0, 60.0, Some(&|t: f32| enc([t / 100.0; 3])));
                slider(ui, "To", &mut b, 0.0, 100.0, 100.0, Some(&|t: f32| enc([t / 100.0; 3])));
                slider(ui, "Smoothness", &mut c, 0.0, 50.0, 10.0, None);
                (*lo, *hi, *soft) = (a.min(b) / 100.0, b.max(a) / 100.0, c / 100.0);
            }
            Shape::Color { rgb, range } => {
                ui.horizontal(|ui| {
                    let (sw, _) = ui.allocate_exact_size(vec2(18.0, 18.0), Sense::hover());
                    ui.painter().rect_filled(sw, 4.0, enc(*rgb));
                    if ghost(ui, if st.pick { "Click the photo…" } else { "Pick colour" }, st.pick).clicked() {
                        st.pick = !st.pick;
                        want_tool = true;
                    }
                });
                gated(ui, *range > 0.0 || !st.pick, "Click a colour on the photo first", |ui| slider(ui, "Range", range, 0.0, 100.0, 30.0, None));
            }
            Shape::Radial { feather, angle, .. } => {
                slider(ui, "Feather", feather, 0.0, 100.0, 50.0, None);
                slider(ui, "Angle", angle, -180.0, 180.0, 0.0, None);
            }
            _ => {}
        }
    }
    if let Some(k) = remove_part {
        step = Some(format!("{}: {} removed", m.name, m.parts[k].shape.name().to_lowercase()));
        m.parts.remove(k);
        st.part = None;
    }
    if m.parts.is_empty() {
        ui.label(RichText::new("Nothing in it yet.").size(11.5).color(TEXT2));
    }
    ui.horizontal(|ui| {
        for (op, name, tip) in if m.parts.is_empty() { &OPS[..1] } else { &OPS[..] } {
            let r = ui.menu_button(*name, |ui| {
                for (k, (kind, tip)) in KINDS.iter().enumerate() {
                    if ui.button(*kind).on_hover_text(*tip).clicked() {
                        add_shape(st, m, k, *op);
                        want_tool = true;
                        ui.close();
                    }
                }
            });
            r.response.on_hover_text(*tip);
        }
    });
    let op = if m.parts.is_empty() { MaskOp::Add } else { st.op };
    let kind = if st.draw == Draw::Linear { "a linear gradient" } else { "a radial gradient" };
    ui.label(RichText::new(match (st.draw, op) {
        _ if st.pick => "Click the photo to pick the colour.".to_string(),
        (Draw::Brush, MaskOp::Add) => "Paint on the photo to add to the mask.".into(),
        (Draw::Brush, MaskOp::Subtract) => "Paint on the photo to take away from the mask.".into(),
        (Draw::Brush, MaskOp::Intersect) => "Paint on the photo to keep only what you paint over.".into(),
        (_, MaskOp::Add) => format!("Drag on the photo to add {kind}, or drag a handle to change one."),
        (_, MaskOp::Subtract) => format!("Drag on the photo to subtract {kind}, or drag a handle to change one."),
        (_, MaskOp::Intersect) => format!("Drag on the photo to keep only what {kind} covers, or drag a handle to change one."),
    }).size(11.5).color(TEXT2));
    if st.draw == Draw::Brush && !st.pick {
        slider_step(ui, "Brush size", None, &mut st.size, 0.5, 20.0, 4.0, None, Some(0.1));
        switch_row(ui, "Erase", &mut st.erase).on_hover_text("Paint away what the brush covered");
        switch_row(ui, "Auto mask", &mut st.auto).on_hover_text("Keeps the stroke to colours like the one under the centre of the brush, so it stops at edges such as a skyline");
    }
    ui.add_space(2.0);
    slider(ui, "Opacity", &mut m.opacity, 0.0, 100.0, 100.0, None);
    slider(ui, "Feather", &mut m.feather, 0.0, 100.0, 0.0, None);
    switch_row(ui, "Invert mask", &mut m.invert).on_hover_text("Cover everything but these shapes");
    if switch_row(ui, "Show in red", &mut st.overlay).on_hover_text("Tint the photo red where the mask covers it. The tint steps aside while you change the mask's settings; point at the mask's name to see it").clicked() {
        st.resting = false;
    }
    if (&m.parts, m.invert, m.feather) != (&before.0, before.1, before.2) {
        st.resting = false;
    }

    // The mask's own settings, as changes to the photo's.
    let was = m.adj.clone();
    let start = Params::default();
    if group_row(ui, "Light and colour", &[], m.adj != start).is_some() {
        step = Some(format!("{}: settings reset", m.name));
        m.adj = start.clone();
    }
    let a = &mut m.adj;
    let mut t = (a.temp - 5500.0) / 30.0;
    slider(ui, "Temp", &mut t, -100.0, 100.0, 0.0, Some(&|t: f32| neutral_through(wb_gains(5500.0 + t * 30.0, 0.0))));
    a.temp = 5500.0 + t * 30.0;
    slider(ui, "Tint", &mut a.tint, -100.0, 100.0, 0.0, Some(&|t: f32| neutral_through(wb_gains(5500.0, t))));
    slider(ui, "Exposure", &mut a.exposure, -4.0, 4.0, 0.0, Some(&|ev: f32| lin([(0.18 * 2f32.powf(ev)).min(1.0); 3])));
    for (name, v) in [("Contrast", &mut a.contrast), ("Highlights", &mut a.highlights), ("Shadows", &mut a.shadows), ("Whites", &mut a.whites), ("Blacks", &mut a.blacks)] {
        slider(ui, name, v, -100.0, 100.0, 0.0, None);
    }
    for (name, v) in [("Texture", &mut a.texture), ("Clarity", &mut a.clarity), ("Dehaze", &mut a.dehaze), ("Vibrance", &mut a.vibrance), ("Saturation", &mut a.saturation)] {
        slider(ui, name, v, -100.0, 100.0, 0.0, None);
    }
    let dot = |name: &str, on: bool| if on { format!("{name} •") } else { name.to_string() };
    disclose(ui, &dot("Colour mixer", a.hsl != start.hsl), "mask_mixer", |ui| {
        segmented(ui, &mut st.tab, &["Hue", "Saturation", "Luminance"]);
        for (b, name) in ["Red", "Orange", "Yellow", "Green", "Aqua", "Blue", "Purple", "Magenta"].into_iter().enumerate() {
            slider_ex(ui, name, Some(hsv(HUE_CENTERS[b], 0.7, 0.9)), &mut a.hsl[b][st.tab], -100.0, 100.0, 0.0, None);
        }
    });
    disclose(ui, &dot("Tone curve", a.curves != start.curves), "mask_curve", |ui| {
        ui.horizontal(|ui| curve_channels(ui, a, &mut st.curve_chan));
        curve_editor(ui, a, st.curve_chan, &mut st.curve_grab, None, &[[0.0; 128]; 3]);
        ui.label(RichText::new("Applied after the photo's own curve.").size(11.5).color(TEXT2));
    });
    disclose(ui, &dot("Detail", (a.sh_amt, a.nr_lum, a.nr_col, a.o_fringe) != (start.sh_amt, start.nr_lum, start.nr_col, start.o_fringe)), "mask_detail", |ui| {
        let mut sharp = a.sh_amt - start.sh_amt;
        slider(ui, "Sharpness", &mut sharp, -100.0, 100.0, 0.0, None);
        a.sh_amt = start.sh_amt + sharp;
        slider(ui, "Noise reduction", &mut a.nr_lum, 0.0, 100.0, 0.0, None);
        let mut col = a.nr_col - start.nr_col;
        slider(ui, "Colour noise", &mut col, -25.0, 75.0, 0.0, None);
        a.nr_col = start.nr_col + col;
        slider_step(ui, "Defringe", None, &mut a.o_fringe, 0.0, 20.0, 0.0, None, Some(0.1));
    });
    // The red covers just what a setting is judged by, so it stands aside from the first change.
    if m.adj != was {
        st.resting = true;
    }
    (want_tool, step)
}

impl App {
    /// Show or hide the red where the selected mask covers the photo.
    pub(super) fn toggle_mask_overlay(&mut self) {
        // While it stands aside for a setting, the key brings it back rather than turning it off unseen.
        self.mask_ui.overlay = !self.mask_ui.overlay_on();
        self.mask_ui.resting = false;
    }

    /// The Mask tool on the photo: draw shapes into the selected mask, move their handles, pick colours.
    pub(super) fn mask_tool(&mut self, ui: &Ui, resp: &egui::Response, r: Rect) {
        let [cw, ch, ox, oy, fw, fh, ..] = self.view_map;
        let to_px = r.width() / cw * fw.max(fh); // fraction of the frame's long side → screen points
        let vm = self.view_map;
        // Frame fraction → screen (as `to_screen`, without borrowing self).
        let scr = move |f: [f32; 2]| r.min + vec2((f[0] * vm[4] - vm[6] + vm[2]) / vm[0] * r.width(), (f[1] * vm[5] - vm[7] + vm[3]) / vm[1] * r.height());
        let frame_at = |s: &Self, pos: Pos2| s.to_frame((pos - r.min) / r.size());
        // Make sure a mask is selected to draw into.
        let ensure = |s: &mut Self| {
            if s.params.masks.is_empty() || s.mask_ui.sel >= s.params.masks.len() {
                s.params.masks.push(Mask { name: new_name(&s.params.masks), ..Default::default() });
                s.mask_ui.sel = s.params.masks.len() - 1;
            }
        };
        // Colour pick.
        if self.mask_ui.pick && resp.clicked()
            && let Some(pos) = resp.interact_pointer_pos()
        {
            let uv = (pos - r.min) / r.size();
            let [pw, ph] = self.photo_wh;
            let f = [(uv.x * cw - ox) / pw, (uv.y * ch - oy) / ph];
            if let Some(c) = self.sample_rgb(f) {
                ensure(self);
                let rgb = c.map(|v| v as f32 / 255.0);
                let op = self.mask_ui.op;
                let m = &mut self.params.masks[self.mask_ui.sel];
                match m.parts.iter_mut().rev().find_map(|p| if let Shape::Color { rgb, range } = &mut p.shape { Some((rgb, range)) } else { None }) {
                    Some((t, range)) => {
                        *t = rgb;
                        // A new colour range starts at 0 (nothing picked yet): picking gives it the usual width.
                        if *range == 0.0 {
                            *range = 30.0;
                        }
                    }
                    None => {
                        let op = if m.parts.is_empty() { MaskOp::Add } else { op };
                        m.parts.push(MaskPart { shape: Shape::Color { rgb, range: 30.0 }, op, invert: false });
                    }
                }
            }
            self.mask_ui.pick = false;
            return;
        }
        if self.mask_ui.pick {
            ui.ctx().set_cursor_icon(egui::CursorIcon::Crosshair);
        }
        // Pins of the other masks: click one to work on that mask.
        let sel = self.mask_ui.sel;
        let pins: Vec<(usize, Pos2)> = self.params.masks.iter().enumerate().filter(|(i, _)| *i != sel).filter_map(|(i, m)| m.parts.iter().find_map(|p| match &p.shape {
            Shape::Linear { a, b } => Some([(a[0] + b[0]) / 2.0, (a[1] + b[1]) / 2.0]),
            Shape::Radial { c, .. } => Some(*c),
            Shape::Brush { dabs } => dabs.first().map(|d| [d[0], d[1]]),
            _ => None,
        }).map(|f| (i, scr(f)))).collect();
        let pin_at = |p: Pos2| pins.iter().find(|(_, c)| c.distance(p) < 10.0).map(|(i, _)| *i);
        // Handles of the selected mask's shapes, on screen: (part, handle, position).
        let handles: Vec<(usize, u8, Pos2)> = self.params.masks.get(self.mask_ui.sel).map(|m| m.parts.iter().enumerate().flat_map(|(k, part)| match &part.shape {
            Shape::Linear { a, b } => {
                let (a, b) = (scr(*a), scr(*b));
                // The middle moves the whole gradient, once there is room for it between the ends.
                [(k, 1, a), (k, 2, b)].into_iter().chain((a.distance(b) > 36.0).then_some((k, 4, a + (b - a) / 2.0))).collect()
            }
            Shape::Radial { c, rx, ry, angle, .. } => {
                let cs = scr(*c);
                let (sn, co) = angle.to_radians().sin_cos();
                let (x, y) = (vec2(co, sn), vec2(-sn, co));
                let (rx, ry) = (*rx * to_px, *ry * to_px);
                vec![(k, 1, cs), (k, 2, cs + x * rx), (k, 5, cs - x * rx), (k, 3, cs + y * ry), (k, 6, cs - y * ry), (k, 7, cs + x * (rx + 22.0))]
            }
            _ => vec![],
        }).collect()).unwrap_or_default();
        let hit = |pos: Pos2| handles.iter().filter(|h| h.2.distance(pos) < 10.0).min_by(|a, b| a.2.distance(pos).total_cmp(&b.2.distance(pos))).map(|h| (h.0, h.1));
        if resp.secondary_clicked()
            && let Some((k, _)) = resp.interact_pointer_pos().and_then(hit)
        {
            self.params.masks[self.mask_ui.sel].parts.remove(k);
            self.mask_ui.part = None;
            return;
        }
        if resp.clicked()
            && let Some(p) = resp.interact_pointer_pos()
        {
            if let Some((k, _)) = hit(p) {
                self.mask_ui.part = Some(k);
                return;
            }
            if let Some(i) = pin_at(p) {
                self.mask_ui.sel = i;
                self.mask_ui.part = None;
                return;
            }
        }
        let rad = self.mask_ui.size / 100.0;
        let primary = egui::PointerButton::Primary;
        // Drawing: the red shows where.
        if resp.drag_started_by(primary) || resp.clicked() {
            self.mask_ui.resting = false;
        }
        if resp.drag_started_by(primary)
            && let Some(pos) = ui.input(|i| i.pointer.press_origin())
        {
            if let Some(h) = hit(pos) {
                self.mask_ui.drag = Some(h);
                self.mask_ui.part = Some(h.0);
                self.mask_ui.last = frame_at(self, pos);
            } else if self.mask_ui.draw != Draw::Brush && r.contains(pos) {
                ensure(self);
                let f = frame_at(self, pos);
                let m = &mut self.params.masks[self.mask_ui.sel];
                let op = if m.parts.is_empty() { MaskOp::Add } else { self.mask_ui.op };
                let shape = if self.mask_ui.draw == Draw::Linear { Shape::Linear { a: f, b: f } } else { Shape::Radial { c: f, rx: 0.0, ry: 0.0, angle: 0.0, feather: 50.0 } };
                m.parts.push(MaskPart { shape, op, invert: false });
                self.mask_ui.drag = Some((m.parts.len() - 1, 0));
                self.mask_ui.part = Some(m.parts.len() - 1);
            }
        }
        if resp.dragged_by(primary)
            && let Some(pos) = resp.interact_pointer_pos()
            && let Some((k, h)) = self.mask_ui.drag
        {
            let f = frame_at(self, pos);
            let (origin, shift) = ui.input(|i| (i.pointer.press_origin().unwrap_or(pos), i.modifiers.shift));
            let by = [f[0] - self.mask_ui.last[0], f[1] - self.mask_ui.last[1]];
            self.mask_ui.last = f;
            if let Some(part) = self.params.masks.get_mut(self.mask_ui.sel).and_then(|m| m.parts.get_mut(k)) {
                match (&mut part.shape, h) {
                    (Shape::Linear { b, .. }, 0 | 2) => *b = f,
                    (Shape::Linear { a, .. }, 1) => *a = f,
                    (Shape::Linear { a, b }, 4) => {
                        *a = [a[0] + by[0], a[1] + by[1]];
                        *b = [b[0] + by[0], b[1] + by[1]];
                    }
                    (Shape::Radial { rx, ry, .. }, 0) => {
                        let d = pos - origin;
                        (*rx, *ry) = (d.x.abs().max(d.length() * 0.2) / to_px, d.y.abs().max(d.length() * 0.2) / to_px);
                        if shift {
                            // Shift draws a circle, as everywhere else.
                            (*rx, *ry) = (rx.max(*ry), rx.max(*ry));
                        }
                    }
                    (Shape::Radial { c, .. }, 1) => *c = f,
                    (Shape::Radial { c, angle, .. }, 7) => {
                        let deg = (pos - scr(*c)).angle().to_degrees();
                        *angle = if shift { (deg / 15.0).round() * 15.0 } else { deg };
                    }
                    (Shape::Radial { c, rx, ry, angle, .. }, 2 | 3 | 5 | 6) => {
                        let d = pos - scr(*c);
                        let (sn, co) = angle.to_radians().sin_cos();
                        if h == 2 || h == 5 {
                            *rx = (d.x * co + d.y * sn).abs() / to_px;
                        } else {
                            *ry = (-d.x * sn + d.y * co).abs() / to_px;
                        }
                    }
                    _ => {}
                }
            }
        }
        if resp.drag_stopped() {
            // A click-sized drag draws nothing.
            if let Some((k, 0)) = self.mask_ui.drag
                && let Some(m) = self.params.masks.get_mut(self.mask_ui.sel)
                && let Some(part) = m.parts.get(k)
            {
                let tiny = match &part.shape {
                    Shape::Linear { a, b } => scr(*a).distance(scr(*b)) < 8.0,
                    Shape::Radial { rx, ry, .. } => rx.max(*ry) * to_px < 6.0,
                    _ => false,
                };
                if tiny {
                    m.parts.remove(k);
                    self.mask_ui.part = None;
                }
            }
            self.mask_ui.drag = None;
        }
        // Brush: paint into this mask's last brush shape of the chosen kind (add or subtract), or a new one.
        if self.mask_ui.draw == Draw::Brush
            && self.mask_ui.drag.is_none()
            && (resp.dragged_by(primary) || resp.clicked())
            && let Some(pos) = resp.interact_pointer_pos()
        {
            ensure(self);
            let f = frame_at(self, pos);
            let (op, erase, auto) = (self.mask_ui.op, self.mask_ui.erase != ui.input(|i| i.modifiers.alt), self.mask_ui.auto);
            let m = &mut self.params.masks[self.mask_ui.sel];
            let op = if m.parts.is_empty() { MaskOp::Add } else { op };
            if !matches!(m.parts.last(), Some(MaskPart { shape: Shape::Brush { .. }, op: o, .. }) if *o == op) {
                m.parts.push(MaskPart { shape: Shape::Brush { dabs: vec![] }, op, invert: false });
            }
            self.mask_ui.part = Some(m.parts.len() - 1);
            if let Some(MaskPart { shape: Shape::Brush { dabs }, .. }) = m.parts.last_mut() {
                // A dab every third of a radius along the stroke keeps it smooth however fast the mouse moves.
                // ±1 paints or erases; ±2 does the same with Auto mask (see develop::mask_weights).
                let sign = if erase { -1.0 } else { 1.0 } * if auto { 2.0 } else { 1.0 };
                let step = rad * fw.max(fh) * 0.33;
                match dabs.last().copied().filter(|_| !resp.drag_started() && !resp.clicked()) {
                    Some(d) => {
                        let n = (((d[0] - f[0]) * fw).hypot((d[1] - f[1]) * fh) / step).floor() as usize;
                        for k in 1..=n.min(200) {
                            let t = k as f32 / n as f32;
                            dabs.push([d[0] + (f[0] - d[0]) * t, d[1] + (f[1] - d[1]) * t, rad, sign]);
                        }
                    }
                    None => dabs.push([f[0], f[1], rad, sign]),
                }
            }
        }
        // Draw the shapes and their handles, white on a dark edge so they read on any photo.
        let pt = ui.painter_at(r);
        let line = |pts: &[Pos2], w: f32, col: Color32| {
            pt.add(egui::Shape::line(pts.to_vec(), Stroke::new(w + 2.0, Color32::from_black_alpha(90))));
            pt.add(egui::Shape::line(pts.to_vec(), Stroke::new(w, col)));
        };
        if let Some(m) = self.params.masks.get(self.mask_ui.sel) {
            for (k, part) in m.parts.iter().enumerate() {
                let col = if part.op == MaskOp::Subtract { Color32::from_rgb(120, 170, 255) } else { Color32::WHITE };
                let w = if self.mask_ui.part == Some(k) { 2.0 } else { 1.25 };
                match &part.shape {
                    Shape::Linear { a, b } => {
                        let (a, b) = (scr(*a), scr(*b));
                        let d = (b - a).normalized();
                        let n = vec2(-d.y, d.x) * 4000.0;
                        line(&[a - n, a + n], w, col);
                        line(&[b - n, b + n], 1.0, col.gamma_multiply(0.6));
                        line(&[a, b], 1.0, col.gamma_multiply(0.6));
                    }
                    Shape::Radial { c, rx, ry, angle, feather } => {
                        let cs = scr(*c);
                        let (sn, co) = angle.to_radians().sin_cos();
                        for (k, lw) in [(1.0, w), (1.0 - feather / 100.0, 1.0)] {
                            let ring: Vec<Pos2> = (0..=64).map(|i| {
                                let t = i as f32 / 64.0 * std::f32::consts::TAU;
                                let (x, y) = (t.cos() * rx * k * to_px, t.sin() * ry * k * to_px);
                                cs + vec2(x * co - y * sn, x * sn + y * co)
                            }).collect();
                            line(&ring, lw, col.gamma_multiply(if lw > 1.2 { 1.0 } else { 0.5 }));
                        }
                        // The stalk of the turning handle.
                        let x = vec2(co, sn) * (rx * to_px);
                        line(&[cs + x, cs + x + vec2(co, sn) * 22.0], 1.0, col.gamma_multiply(0.6));
                    }
                    _ => {}
                }
            }
            for (_, h, c) in &handles {
                pt.circle_filled(*c, 6.0, Color32::from_black_alpha(150));
                match h {
                    // The end with the full effect, a circle's middle and a gradient's: filled. The rest: rings.
                    1 | 4 => pt.circle_filled(*c, 4.5, ACCENT),
                    _ => pt.circle_stroke(*c, 4.0, Stroke::new(1.5, ACCENT)),
                };
            }
        }
        let hover = resp.hover_pos();
        for (i, c) in &pins {
            pt.circle_filled(*c, 7.0, Color32::from_black_alpha(170));
            pt.circle_stroke(*c, 6.0, Stroke::new(1.5, TEXT2));
            if hover.is_some_and(|p| p.distance(*c) < 10.0) {
                pt.text(*c + vec2(12.0, 0.0), Align2::LEFT_CENTER, &self.params.masks[*i].name, FontId::new(12.0, semi()), Color32::WHITE);
            }
        }
        if let Some(hp) = hover.or(resp.interact_pointer_pos()) {
            use egui::CursorIcon as C;
            let icon = if self.mask_ui.pick {
                Some(C::Crosshair)
            } else if self.mask_ui.drag.is_some() {
                Some(C::Grabbing)
            } else if hit(hp).is_some() {
                Some(C::Grab)
            } else if pin_at(hp).is_some() {
                Some(C::PointingHand)
            } else {
                None
            };
            if let Some(i) = icon {
                ui.ctx().set_cursor_icon(i);
            } else if r.contains(hp) {
                if self.mask_ui.draw == Draw::Brush {
                    // The brush as it will land: its reach, and the part with the full effect.
                    pt.circle_stroke(hp, rad * to_px, Stroke::new(3.0, Color32::from_black_alpha(110)));
                    pt.circle_stroke(hp, rad * to_px, Stroke::new(1.0, Color32::WHITE));
                    pt.circle_stroke(hp, rad * to_px * 0.4, Stroke::new(1.0, Color32::from_white_alpha(110)));
                    if self.mask_ui.erase != ui.input(|i| i.modifiers.alt) {
                        pt.line_segment([hp - vec2(4.0, 0.0), hp + vec2(4.0, 0.0)], Stroke::new(1.5, Color32::WHITE));
                    }
                }
                ui.ctx().set_cursor_icon(C::Crosshair);
            }
        }
    }

    /// Delete the shape last drawn or touched in the selected mask.
    pub(super) fn delete_mask_shape(&mut self) {
        if let (Some(k), Some(m)) = (self.mask_ui.part.take(), self.params.masks.get_mut(self.mask_ui.sel))
            && k < m.parts.len()
        {
            m.parts.remove(k);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn masks_get_names_of_their_own() {
        let named = |n: &[&str]| n.iter().map(|n| Mask { name: n.to_string(), ..Default::default() }).collect::<Vec<_>>();
        assert_eq!(new_name(&[]), "Mask 1");
        assert_eq!(new_name(&named(&["Mask 1", "Mask 3"])), "Mask 2");
        assert_eq!(copy_name(&named(&["Sky"]), "Sky"), "Sky 2");
        assert_eq!(copy_name(&named(&["Sky", "Sky 2"]), "Sky 2"), "Sky 3");
        assert_eq!(copy_name(&named(&["7"]), "7"), "7 2");
    }

    #[test]
    fn auto_mask_strokes_are_still_auto_when_the_photo_is_opened_again() {
        let dabs = vec![[0.2, 0.2, 0.05, 2.0], [0.3, 0.2, 0.05, -2.0], [0.4, 0.2, 0.05, 1.0], [0.5, 0.2, 0.05, -1.0], [0.6, 0.2, 0.05, 9.0]];
        let mut p = Params { masks: vec![Mask { parts: vec![MaskPart { shape: Shape::Brush { dabs }, op: MaskOp::Add, invert: false }], ..Default::default() }], ..Default::default() };
        p.sanitize();
        let Shape::Brush { dabs } = &p.masks[0].parts[0].shape else { panic!() };
        assert_eq!(dabs.iter().map(|d| d[3]).collect::<Vec<_>>(), [2.0, -2.0, 1.0, -1.0, 2.0]);
    }

    #[test]
    fn the_red_stands_aside_for_settings_and_comes_back() {
        let mut st = MaskUi::default();
        assert!(st.overlay_on());
        st.resting = true;
        assert!(!st.overlay_on());
        st.pointed = true;
        assert!(st.overlay_on());
        (st.overlay, st.pointed) = (false, true);
        assert!(!st.overlay_on(), "switched off stays off");
    }
}
