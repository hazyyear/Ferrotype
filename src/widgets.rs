//! Look and feel: palette, fonts, and the custom controls (slider, section, chips, segmented, switch, histogram).
use eframe::egui;
use egui::{Align2, Color32, CornerRadius, FontFamily, FontId, Rect, Response, RichText, Sense, Stroke, Ui, pos2, vec2};

// Brand palette (ferrotype brand kit, direction F). There is no accent colour: emphasis is bone,
// selection is shown by inverting (ink on bone). Colour belongs to the photograph.
pub const INK: Color32 = hex(0x141416);
pub const BONE: Color32 = hex(0xECE8E1);
pub const BG: Color32 = INK;
pub const PANEL: Color32 = hex(0x1C1C1F);
pub const CANVAS: Color32 = hex(0x0E0E10);
pub const BAR: Color32 = PANEL;
pub const BORDER: Color32 = hex(0x2A2A2E); // "line"
pub const DIVIDER: Color32 = BORDER;
pub const CARD: Color32 = hex(0x242428); // "raised"
pub const SEL: Color32 = hex(0x2E2E33); // hover surface
pub const BTN_BORDER: Color32 = hex(0x75726C); // 3.5:1 on the panel, 3.2:1 on raised cards (WCAG 1.4.11)
pub const TEXT: Color32 = BONE;
pub const TEXT2: Color32 = hex(0xB5B1AA); // "mid"
pub const TEXT3: Color32 = hex(0x8A877F); // "dim": secondary labels and metadata only
pub const LABEL: Color32 = TEXT2;
/// Kept as a name for "emphasis"; in this brand it is bone, never a hue.
pub const ACCENT: Color32 = BONE;
/// A rejected frame: the brand has no accent colour, so reject is ink on dim, next to pick's ink on bone.
pub const REJECT: Color32 = TEXT3;
/// Warnings and errors only: the one hue in the interface, so a problem never reads as ordinary help text.
pub const WARN: Color32 = hex(0xE0A458);
/// Secondary text on a bone (selected) surface.
pub const ON_BONE: Color32 = hex(0x5A5752);
const TRACK: Color32 = hex(0x3A3A40); // unfilled part of a slider track; the bone thumb carries the 3:1
const FILL: Color32 = hex(0xD9D5CE); // track between the default and the value
const PRESSED: Color32 = hex(0x38383D); // a control held down
const BONE_PRESSED: Color32 = hex(0xC4C0B8); // an inverted control held down

pub const fn hex(rgb: u32) -> Color32 {
    Color32::from_rgb((rgb >> 16) as u8, (rgb >> 8) as u8, rgb as u8)
}

/// Colour from linear-light RGB (what the pipeline works in), so swatches match rendered pixels.
pub fn lin(c: [f32; 3]) -> Color32 {
    let e = c.map(|v| (crate::load::linear_to_srgb(v) * 255.0 + 0.5) as u8);
    Color32::from_rgb(e[0], e[1], e[2])
}

/// Colour from display-encoded (sRGB) 0..1 values.
pub fn enc(c: [f32; 3]) -> Color32 {
    let e = c.map(|v| (v.clamp(0.0, 1.0) * 255.0 + 0.5) as u8);
    Color32::from_rgb(e[0], e[1], e[2])
}

pub fn hsv(h: f32, s: f32, v: f32) -> Color32 {
    enc(crate::develop::hsv_to_rgb(h, s.clamp(0.0, 1.0), v.clamp(0.0, 1.0)))
}

pub fn install_style(ctx: &egui::Context) {
    let mut fonts = egui::FontDefinitions::default();
    for (name, bytes) in [
        ("plex", &include_bytes!("../assets/fonts/IBMPlexSans-400.ttf")[..]),
        ("plex-500", &include_bytes!("../assets/fonts/IBMPlexSans-500.ttf")[..]),
        ("plex-mono", &include_bytes!("../assets/fonts/IBMPlexMono-400.ttf")[..]),
        ("plex-mono-500", &include_bytes!("../assets/fonts/IBMPlexMono-500.ttf")[..]),
        ("bricolage", &include_bytes!("../assets/fonts/BricolageGrotesque-700.ttf")[..]),
    ] {
        fonts.font_data.insert(name.into(), std::sync::Arc::new(egui::FontData::from_static(bytes)));
    }
    let fallback = fonts.families[&FontFamily::Proportional].clone();
    let mono_fallback = fonts.families[&FontFamily::Monospace].clone();
    fonts.families.get_mut(&FontFamily::Proportional).unwrap().insert(0, "plex".into());
    fonts.families.get_mut(&FontFamily::Monospace).unwrap().insert(0, "plex-mono".into());
    fonts.families.insert(FontFamily::Name("semi".into()), [vec!["plex-500".to_string()], fallback.clone()].concat());
    fonts.families.insert(FontFamily::Name("mono-500".into()), [vec!["plex-mono-500".to_string()], mono_fallback].concat());
    fonts.families.insert(FontFamily::Name("display".into()), [vec!["bricolage".to_string()], fallback].concat());
    ctx.set_fonts(fonts);

    ctx.options_mut(|o| o.theme_preference = egui::ThemePreference::Dark);
    ctx.all_styles_mut(|s| {
        use egui::TextStyle::*;
        s.text_styles = [
            (Heading, FontId::new(15.0, semi())),
            (Body, FontId::proportional(13.0)),
            (Button, FontId::proportional(12.5)),
            (Small, FontId::proportional(11.0)),
            (Monospace, FontId::monospace(11.5)),
        ].into();
        s.spacing.item_spacing = vec2(6.0, 6.0);
        s.spacing.button_padding = vec2(12.0, 5.0);
        s.spacing.interact_size.y = 28.0;
        s.spacing.scroll.bar_width = 6.0;
        s.spacing.scroll.floating = true;
        let v = &mut s.visuals;
        *v = egui::Visuals::dark();
        v.panel_fill = PANEL;
        v.window_fill = PANEL;
        v.extreme_bg_color = DIVIDER; // text fields
        v.faint_bg_color = CARD;
        v.override_text_color = Some(TEXT);
        v.window_stroke = Stroke::new(1.0, BORDER);
        v.window_shadow = egui::Shadow::NONE; // flat, 1 px, no shadows
        v.popup_shadow = egui::Shadow::NONE;
        // Selected text and selected widgets invert: ink on bone.
        v.selection.bg_fill = BONE;
        v.selection.stroke = Stroke::new(1.0, INK);
        v.text_cursor.stroke = Stroke::new(1.5, BONE);
        v.hyperlink_color = BONE;
        v.window_corner_radius = CornerRadius::same(4);
        // Disabled controls must look clearly off, not just a shade darker.
        v.disabled_alpha = 0.35;
        v.menu_corner_radius = CornerRadius::same(4);
        let r = CornerRadius::same(3);
        let w = &mut v.widgets;
        w.noninteractive.bg_stroke = Stroke::new(1.0, BORDER);
        w.noninteractive.fg_stroke = Stroke::new(1.0, TEXT2);
        for (st, fill, border) in [(&mut w.inactive, CARD, BTN_BORDER), (&mut w.hovered, SEL, TEXT3), (&mut w.active, PRESSED, TEXT2), (&mut w.open, SEL, BTN_BORDER)] {
            st.bg_fill = fill;
            st.weak_bg_fill = fill;
            st.bg_stroke = Stroke::new(1.0, border);
            st.corner_radius = r;
            st.expansion = 0.0;
            st.fg_stroke = Stroke::new(1.0, TEXT);
        }
        w.inactive.fg_stroke = Stroke::new(1.0, LABEL);
    });
}

/// The bare brand mark (assets/brand/mark.svg): a filled frame and an outlined frame, offset down and right.
/// Axis-aligned, two frames, one colour, at any size.
pub fn paint_mark(p: &egui::Painter, r: Rect, color: Color32) {
    let k = r.width().min(r.height()) / 72.0;
    let at = |x: f32, y: f32, w: f32| Rect::from_min_size(r.min + vec2(x, y) * k, vec2(w, w) * k);
    let rad = 9.0 * k;
    p.rect_filled(at(2.0, 2.0, 44.0), rad, color);
    let stroke = (4.0 * k).max(1.25);
    p.rect_stroke(at(26.0, 26.0, 44.0), rad, Stroke::new(stroke, color), egui::StrokeKind::Middle);
}

/// IBM Plex Sans 500: emphasised labels and dialog titles.
pub fn semi() -> FontFamily {
    FontFamily::Name("semi".into())
}

/// IBM Plex Mono 500: section labels, values.
pub fn mono500() -> FontFamily {
    FontFamily::Name("mono-500".into())
}

/// Bricolage Grotesque 700: the wordmark, one title per view and empty-state headlines. Never in a panel, button or menu.
pub fn display() -> FontFamily {
    FontFamily::Name("display".into())
}

/// Section label in the brand's mono caps, e.g. "WHITE BALANCE".
pub fn caps(text: &str) -> RichText {
    RichText::new(text.to_uppercase()).size(11.0).color(TEXT3).family(mono500()).extra_letter_spacing(1.4)
}

/// How a flat button looks at rest. Hover, press and focus are worked out from it in `flat`.
struct Rest {
    fill: Color32,
    border: Color32,
    text: Color32,
}

/// The flat button every small control is made of. Setting a colour on `egui::Button` itself fixes it for every
/// state, which left chips, tiles, segments and even the primary button looking the same under the mouse, held
/// down and at rest; the colours are given per state here instead. `on` (or `rest` in bone) is ink on bone.
fn flat(ui: &mut Ui, text: RichText, on: Option<bool>, rest: Rest, min_size: egui::Vec2, radius: u8, sense: Sense) -> Response {
    let saved = ui.style().clone();
    let v = ui.visuals_mut();
    v.override_text_color = None;
    let bone = on == Some(true) || rest.fill == BONE;
    let line = |c: Color32| if c == Color32::TRANSPARENT { Stroke::NONE } else { Stroke::new(1.0, c) };
    let outlined = rest.border != Color32::TRANSPARENT;
    let edge = |c: Color32| line(if outlined { c } else { Color32::TRANSPARENT });
    let mut states = if bone {
        [(BONE, line(BONE), INK), (FILL, line(FILL), INK), (BONE_PRESSED, line(BONE_PRESSED), INK)]
    } else {
        [(rest.fill, line(rest.border), rest.text), (SEL, edge(TEXT3), TEXT), (PRESSED, edge(TEXT2), TEXT)]
    };
    if !ui.input(|i| i.pointer.any_down()) {
        // egui draws a control that only has the keyboard as if it were held down; the focus ring says that already.
        states[2] = states[if bone { 0 } else { 1 }];
    }
    let v = ui.visuals_mut();
    for (w, (fill, stroke, text)) in [&mut v.widgets.inactive, &mut v.widgets.hovered, &mut v.widgets.active].into_iter().zip(states) {
        (w.bg_fill, w.weak_bg_fill, w.bg_stroke, w.fg_stroke) = (fill, fill, stroke, Stroke::new(1.0, text));
    }
    let name = text.text().to_string();
    // Text in the middle, also when the button is wider than its text.
    let r = ui.add(egui::Button::new((egui::Atom::grow(), text, egui::Atom::grow())).gap(0.0).corner_radius(radius).min_size(min_size).sense(sense));
    ui.set_style(saved);
    if let Some(on) = on {
        let enabled = ui.is_enabled();
        r.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, enabled, on, &name));
    }
    keep_in_view(&r);
    r
}

/// Tab moves to controls below the fold: scroll them into view, or the focus is somewhere you can't see.
fn keep_in_view(r: &Response) {
    if r.gained_focus() {
        r.scroll_to_me(None);
    }
}

/// The screen's one primary action: inverted, ink on bone.
pub fn primary(ui: &mut Ui, text: &str, enabled: bool) -> egui::Response {
    ui.add_enabled_ui(enabled, |ui| flat(ui, RichText::new(text).size(13.0).family(semi()), None, Rest { fill: BONE, border: BONE, text: INK }, vec2(0.0, 28.0), 3, Sense::click())).inner
}

/// Whether a control had the keyboard when this frame's dialog began. A field gives it up on Enter, before the
/// button at the bottom looks: the Enter that ended the typing is not also a press of that button.
fn typing_id() -> egui::Id {
    egui::Id::unique("dialog_typing")
}

/// The primary action of a dialog: `primary`, also pressed by Enter while no other control has the keyboard.
pub fn primary_enter(ui: &mut Ui, text: &str, enabled: bool) -> bool {
    let clicked = primary(ui, text, enabled).clicked();
    clicked || (enabled && !ui.data(|d| d.get_temp(typing_id())).unwrap_or(false) && ui.memory(|m| m.focused().is_none()) && !egui::Popup::is_any_open(ui.ctx()) && ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Enter)))
}

/// Small action inside a panel ("As shot", "Auto", "+ New"): raised like every button that does something, where a
/// `chip` (clear inside) is something that is on or off. `on` inverts it while its mode is running ("Cancel").
pub fn small_action(ui: &mut Ui, text: &str, on: bool) -> egui::Response {
    flat(ui, RichText::new(text).size(11.0), on.then_some(true), Rest { fill: CARD, border: BTN_BORDER, text: TEXT2 }, vec2(0.0, 24.0), 3, Sense::click())
}

/// Borderless text button; `on` inverts it (ink on bone).
pub fn ghost(ui: &mut Ui, text: &str, on: bool) -> egui::Response {
    flat(ui, RichText::new(text), Some(on), Rest { fill: Color32::TRANSPARENT, border: Color32::TRANSPARENT, text: TEXT2 }, vec2(0.0, 28.0), 3, Sense::click())
}

/// Top-bar view tab, as in the brand UI: dim text, the current one bone with a 2 px bone underline.
pub fn tab(ui: &mut Ui, text: &str, on: bool) -> egui::Response {
    let resp = ui.add(egui::Button::new(RichText::new(text).size(13.0).color(if on { BONE } else { TEXT3 }))
        .fill(Color32::TRANSPARENT).stroke(Stroke::NONE).min_size(vec2(0.0, 28.0)));
    let r = resp.rect;
    if on {
        ui.painter().hline(r.x_range().shrink(4.0), r.bottom() + 1.0, Stroke::new(2.0, BONE));
    } else if resp.hovered() {
        ui.painter().hline(r.x_range().shrink(4.0), r.bottom() + 1.0, Stroke::new(1.0, TEXT3));
    }
    resp
}

/// Multi-select filter chip (several can be on). The same control as `chip`; the name says how it is used.
pub fn filter_chip(ui: &mut Ui, text: &str, on: bool) -> egui::Response {
    chip(ui, text, on)
}

/// A vertical scroll area as tall as its content, up to `max_h`. egui can't size a
/// scroll area to content inside a Modal, so this uses last frame's content height.
pub fn fit_scroll<R>(ui: &mut Ui, salt: &str, max_h: f32, body: impl FnOnce(&mut Ui) -> R) -> R {
    let key = egui::Id::unique(("fit_scroll", salt));
    let last: f32 = ui.ctx().data(|d| d.get_temp(key)).unwrap_or(max_h);
    // A solid bar takes its own space, so it never covers switches at the right edge.
    let out = ui.scope(|ui| { ui.spacing_mut().scroll = egui::style::ScrollStyle::solid(); egui::ScrollArea::vertical().id_salt(salt).max_height(max_h).min_scrolled_height(last.min(max_h))
        .auto_shrink([false, true]).show(ui, |ui| { let r = body(ui); follow_focus(ui); r }) }).inner;
    let h = out.content_size.y;
    if (h - last).abs() > 0.5 { ui.ctx().data_mut(|d| d.insert_temp(key, h)); ui.ctx().request_repaint(); }
    out.inner
}

/// Inside a scroll area, after its contents: when Tab has just moved to a control in it that is scrolled out of
/// view (a plain button or text field; the controls here do it themselves), scroll to it.
pub fn follow_focus(ui: &Ui) {
    let Some(id) = ui.memory(|m| m.focused()) else { return };
    let last = egui::Id::unique("follow_focus");
    if ui.data(|d| d.get_temp(last)) == Some(id) {
        return;
    }
    if let Some(r) = ui.ctx().read_response(id).filter(|r| r.layer_id == ui.layer_id() && ui.min_rect().intersects(r.rect)) {
        ui.data_mut(|d| d.insert_temp(last, id));
        ui.scroll_to_rect(r.rect.expand(8.0), None);
    }
}

/// Where the field holding something that can't be read is kept, for its outline.
fn wrong_id() -> egui::Id {
    egui::Id::unique("field_wrong")
}

/// The outline around the control the keyboard is on, the same for every control in the app. Called once a frame,
/// after everything is drawn. Buttons only have the focus after Tab, so nobody who works by mouse sees it there.
pub fn focus_ring(ctx: &egui::Context) {
    let Some(r) = ctx.memory(|m| m.focused()).and_then(|id| ctx.read_response(id)) else { return };
    // Only the part in view: a control scrolled half out of its panel isn't outlined over what is next to it.
    let clip = r.interact_rect.expand(3.0);
    let p = egui::Painter::new(ctx.clone(), r.layer_id, clip);
    let wrong = ctx.data(|d| d.get_temp::<Option<egui::Id>>(wrong_id())).flatten() == Some(r.id);
    p.rect_stroke(r.rect.expand(1.0), 4.0, Stroke::new(1.5, if wrong { WARN } else { BONE }), egui::StrokeKind::Outside);
}

/// Give the keyboard to `r` when its dialog opens (`id` names the dialog), with the text in it selected, so you can
/// type straight away. Call it every frame with the field that should have it.
pub fn focus_first(ui: &Ui, id: &str, r: &Response) {
    let key = egui::Id::unique(("focus_first", id));
    let frame = ui.ctx().cumulative_frame_nr();
    // (first, last) frame it was drawn. Not drawn last frame: the dialog, or the field, has just come up.
    let first = ui.data(|d| d.get_temp::<(u64, u64)>(key)).filter(|(_, last)| last + 1 >= frame).map_or(frame, |(first, _)| first);
    // Asked for twice: the click that brings a field up counts as a click elsewhere, which takes the keyboard away.
    if frame <= first + 1 {
        r.request_focus();
        let id = r.id;
        if let Some(mut st) = egui::text_edit::TextEditState::load(ui.ctx(), id) {
            let all = egui::text_selection::CCursorRange::two(egui::text::CCursor::new(0), egui::text::CCursor::new(usize::MAX));
            st.cursor.set_char_range(Some(all));
            st.store(ui.ctx(), id);
        }
        ui.ctx().request_repaint();
    }
    ui.data_mut(|d| d.insert_temp(key, (first, frame)));
}

/// A dialog: one at a time, over a dimmed page, closed by Esc, a click outside or ×.
/// Title in Plex Sans 500 on the left, as panels are. Returns false once it should close.
pub fn dialog(ctx: &egui::Context, id: &str, title: &str, width: f32, body: impl FnOnce(&mut Ui)) -> bool {
    dialog_with(ctx, id, title, width, body, None::<fn(&mut Ui)>)
}

/// `dialog` with a part at the bottom that stays in view while the body scrolls (the button that does it).
pub fn dialog_footer(ctx: &egui::Context, id: &str, title: &str, width: f32, body: impl FnOnce(&mut Ui), footer: impl FnOnce(&mut Ui)) -> bool {
    dialog_with(ctx, id, title, width, body, Some(footer))
}

fn dialog_with(ctx: &egui::Context, id: &str, title: &str, width: f32, body: impl FnOnce(&mut Ui), footer: Option<impl FnOnce(&mut Ui)>) -> bool {
    let frame = egui::Frame::new().fill(PANEL).stroke(Stroke::new(1.0, BORDER)).corner_radius(6).inner_margin(egui::Margin::same(18));
    let typing = ctx.memory(|m| m.focused().is_some());
    ctx.data_mut(|d| d.insert_temp(typing_id(), typing));
    let r = egui::Modal::new(egui::Id::unique(("dialog", id))).frame(frame).backdrop_color(Color32::from_rgba_unmultiplied(8, 8, 9, 160)).show(ctx, |ui| {
        let room = ui.ctx().content_rect().size();
        ui.set_width(width.min(room.x - 60.0));
        let mut close = false;
        ui.horizontal(|ui| {
            ui.label(RichText::new(title).size(15.0).family(semi()).color(TEXT));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let x = flat(ui, RichText::new("×").size(16.0), None, Rest { fill: Color32::TRANSPARENT, border: Color32::TRANSPARENT, text: TEXT2 }, vec2(24.0, 24.0), 3, Sense::click());
                let enabled = ui.is_enabled();
                x.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled, "Close"));
                close = x.on_hover_text("Close (Esc)").clicked();
            });
        });
        ui.add_space(8.0);
        // Tall dialogs (Print with every section open) scroll instead of running off a small screen. The footer's
        // height is last frame's.
        let foot_id = egui::Id::unique(("dialog_foot", id));
        let foot: f32 = if footer.is_some() { ui.data(|d| d.get_temp(foot_id)).unwrap_or(60.0) } else { 0.0 };
        let max_h = (room.y - 120.0 - foot).max(120.0);
        fit_scroll(ui, id, max_h, body);
        if let Some(footer) = footer {
            let top = ui.cursor().top();
            ui.add_space(4.0);
            ui.painter().hline(ui.max_rect().x_range(), ui.cursor().top(), Stroke::new(1.0, BORDER));
            ui.add_space(12.0);
            footer(ui);
            let h = ui.min_rect().bottom() - top;
            if (h - foot).abs() > 0.5 {
                ui.data_mut(|d| d.insert_temp(foot_id, h));
                ui.ctx().request_repaint();
            }
        }
        close
    });
    menus_on_top(ctx, r.response.layer_id);
    !(r.inner || r.should_close())
}

/// Keep an open menu or combo list above the dialog it belongs to. A quick click presses the dialog and opens the
/// menu in one frame: both then ask to be on top, and egui leaves them as they were, with the menu behind.
fn menus_on_top(ctx: &egui::Context, dialog: egui::LayerId) {
    if !egui::Popup::is_any_open(ctx) {
        return;
    }
    let below: Vec<egui::LayerId> = ctx.memory(|m| m.layer_ids().take_while(|l| *l != dialog).filter(|l| l.order == dialog.order).collect());
    for l in below.into_iter().filter(|l| egui::Popup::is_id_open(ctx, l.id)) {
        ctx.move_to_top(l);
        ctx.request_repaint();
    }
}

/// A number typed or dragged in a dialog. Esc cancels the typing and leaves the dialog open.
pub fn number<N: egui::emath::Numeric>(ui: &mut Ui, name: &str, v: &mut N, range: std::ops::RangeInclusive<N>, speed: f64, decimals: usize, unit: &str) -> Response {
    let suffix = if unit.is_empty() { String::new() } else { format!(" {unit}") };
    let r = ui.add(egui::DragValue::new(v).range(range).speed(speed).max_decimals(decimals).suffix(suffix)
        // "3000", "3000 px" and "2,5" are all fine; anything else keeps the old number.
        .custom_parser(|t| parse_number(t).map(f64::from)))
        .on_hover_text("Click to type, or drag");
    if r.has_focus() || r.lost_focus() {
        ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape));
    }
    let enabled = ui.is_enabled();
    let now = v.to_f64();
    r.widget_info(|| {
        let mut i = egui::WidgetInfo::drag_value(enabled, now);
        i.label = Some(name.to_string());
        i
    });
    r
}

/// Something that is on or off: outlined and clear inside, inverted (ink on bone) when on.
pub fn chip(ui: &mut Ui, text: &str, on: bool) -> egui::Response {
    flat(ui, RichText::new(text).size(11.5), Some(on), Rest { fill: Color32::TRANSPARENT, border: BTN_BORDER, text: TEXT2 }, vec2(0.0, 24.0), 3, Sense::click())
}

/// Toggle button used in grids (looks, sources): fills the given width; inverted when on.
pub fn tile(ui: &mut Ui, text: &str, on: bool, width: f32) -> egui::Response {
    flat(ui, RichText::new(text).size(12.0), Some(on), Rest { fill: Color32::TRANSPARENT, border: BTN_BORDER, text: TEXT2 }, vec2(width, 30.0), 3, Sense::click())
}

/// Segmented control: one flat well with the active option inverted. Tab goes to the active option, and the
/// arrow keys choose the one beside it. Padding tightens when the options are wider than the panel.
pub fn segmented(ui: &mut Ui, value: &mut usize, options: &[&str]) {
    let font = FontId::proportional(12.0);
    let text_w: f32 = ui.fonts_mut(|f| options.iter().map(|o| f.layout_no_wrap(o.to_string(), font.clone(), TEXT).size().x).sum());
    let room = (ui.available_width() - 8.0 - text_w) / (2 * options.len().max(1)) as f32 - 1.0;
    let pad = ui.spacing().button_padding.x.min(room.floor()).max(5.0);
    let w = text_w + (2.0 * pad + 2.0) * options.len() as f32 - 2.0;
    egui::Frame::new().fill(INK).stroke(Stroke::new(1.0, BORDER)).corner_radius(3).inner_margin(2.0).show(ui, |ui| {
        ui.spacing_mut().item_spacing.x = 2.0;
        ui.spacing_mut().interact_size.y = 24.0;
        ui.spacing_mut().button_padding = vec2(pad, 3.0); // 30 px high in all, level with the labels and buttons beside it
        // In reading order also at the right of a row, where the layout around it runs from right to left.
        ui.allocate_ui_with_layout(vec2(w, 24.0), egui::Layout::left_to_right(egui::Align::Center), |ui| {
            let mut shown: Vec<Response> = Vec::with_capacity(options.len());
            let mut to = None;
            for (i, o) in options.iter().enumerate() {
                let on = *value == i;
                // One stop for Tab, as a row of radio buttons has; a click still reaches every option.
                let sense = if on { Sense::click() } else { Sense::CLICK };
                let r = flat(ui, RichText::new(*o).size(12.0), Some(on), Rest { fill: Color32::TRANSPARENT, border: Color32::TRANSPARENT, text: TEXT2 }, vec2(0.0, 24.0), 2, sense);
                if r.clicked() {
                    *value = i;
                }
                if on && r.has_focus() {
                    let step = arrow_steps(ui, r.id);
                    let next = (i as i32 + step).clamp(0, options.len() as i32 - 1) as usize;
                    to = (next != i).then_some(next);
                }
                shown.push(r);
            }
            if let Some(i) = to {
                *value = i;
                shown[i].request_focus();
            }
        });
    });
}

/// How many steps ← and → ask of the focused control `id`, which keeps those keys: without this egui also moves
/// the focus to the control beside it. Screen readers' "increase" and "decrease" count too.
fn arrow_steps(ui: &Ui, id: egui::Id) -> i32 {
    use egui::accesskit::Action;
    ui.memory_mut(|m| m.set_focus_lock_filter(id, egui::EventFilter { horizontal_arrows: true, ..Default::default() }));
    ui.input(|i| {
        let keys = if i.modifiers.command { 0 } else { i.num_presses(egui::Key::ArrowRight) as i32 - i.num_presses(egui::Key::ArrowLeft) as i32 };
        keys + i.num_accesskit_action_requests(id, Action::Increment) as i32 - i.num_accesskit_action_requests(id, Action::Decrement) as i32
    })
}

/// On/off switch: a hairline well that fills with bone when on.
pub fn switch(ui: &mut Ui, on: &mut bool) -> egui::Response {
    switch_named(ui, "", on)
}

/// `switch` with the name a screen reader says for it (the label beside it is only text).
pub fn switch_named(ui: &mut Ui, name: &str, on: &mut bool) -> egui::Response {
    // 24 px tall hit area (the minimum target size), 17 px tall drawing.
    let (hit, mut resp) = ui.allocate_exact_size(vec2(30.0, 24.0), Sense::click());
    let rect = Rect::from_center_size(hit.center(), vec2(30.0, 17.0));
    if resp.clicked() {
        *on = !*on;
        resp.mark_changed();
    }
    let (enabled, now) = (ui.is_enabled(), *on);
    resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::Switch, enabled, now, name));
    keep_in_view(&resp);
    let t = ui.ctx().animate_bool(resp.id, *on);
    let p = ui.painter();
    let (over, down) = (resp.hovered(), resp.is_pointer_button_down_on());
    let well = if down { PRESSED } else if over { SEL } else { INK };
    let edge = if down { TEXT2 } else if over { TEXT3 } else { BTN_BORDER };
    p.rect_filled(rect, 8.5, well.lerp_to_gamma(if over || down { FILL } else { BONE }, t));
    p.rect_stroke(rect, 8.5, Stroke::new(1.0, edge.lerp_to_gamma(BONE, t)), egui::StrokeKind::Inside);
    p.circle_filled(pos2(rect.left() + 8.5 + t * 13.0, rect.center().y), 5.5, (if over { TEXT } else { TEXT2 }).lerp_to_gamma(INK, t));
    resp
}

/// Collapsible panel section: 40 px header, "+"/"−" on the right, hairline below.
/// A bone dot after the title marks settings that differ from the defaults, so a collapsed panel still shows
/// where the edits are.
pub fn section(ui: &mut Ui, title: &str, open: &mut bool, changed: bool, body: impl FnOnce(&mut Ui)) {
    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 40.0), Sense::click());
    if resp.clicked() {
        *open = !*open;
    }
    let (enabled, now) = (ui.is_enabled(), *open);
    resp.widget_info(|| {
        let mut i = egui::WidgetInfo::labeled(egui::Role::DisclosureTriangle, enabled, if changed { format!("{title}, changed") } else { title.to_string() });
        i.selected = Some(now);
        i
    });
    keep_in_view(&resp);
    let p = ui.painter();
    if resp.hovered() {
        p.rect_filled(rect, 0.0, if resp.is_pointer_button_down_on() { SEL } else { hex(0x202024) });
    }
    // Panel titles in Plex Sans 500; the mono caps are kept for the groups inside.
    let t = p.text(pos2(rect.left() + 16.0, rect.center().y), Align2::LEFT_CENTER, title, FontId::new(13.0, semi()), if *open || resp.hovered() { TEXT } else { TEXT2 });
    if changed {
        p.circle_filled(pos2(t.right() + 8.0, rect.center().y), 3.0, BONE);
    }
    p.text(pos2(rect.right() - 16.0, rect.center().y), Align2::RIGHT_CENTER, if *open { "−" } else { "+" }, FontId::proportional(14.0), TEXT3);
    if *open {
        egui::Frame::new().inner_margin(egui::Margin { left: 16, right: 16, top: 0, bottom: 14 }).show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 10.0;
            body(ui);
        });
    }
    let y = ui.cursor().top();
    ui.painter().hline(ui.max_rect().x_range(), y, Stroke::new(1.0, DIVIDER));
}

/// Optional part of a dialog or panel: a title row with "+"/"−" on the right, as in `section`, but inline.
pub fn disclose(ui: &mut Ui, title: &str, id: &str, body: impl FnOnce(&mut Ui)) {
    disclose_from(ui, title, id, false, body)
}

/// `disclose`, open or closed to begin with (until the first click, which is remembered).
pub fn disclose_from(ui: &mut Ui, title: &str, id: &str, open_at_first: bool, body: impl FnOnce(&mut Ui)) {
    let id = ui.make_persistent_id(("disclose", id));
    let mut open = ui.data_mut(|d| *d.get_persisted_mut_or(id, open_at_first));
    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 28.0), Sense::click());
    if resp.clicked() {
        open = !open;
        ui.data_mut(|d| d.insert_persisted(id, open));
    }
    let col = if open || resp.hovered() { TEXT } else { TEXT2 };
    ui.painter().text(pos2(rect.left(), rect.center().y), Align2::LEFT_CENTER, title, FontId::proportional(12.5), col);
    ui.painter().text(pos2(rect.right(), rect.center().y), Align2::RIGHT_CENTER, if open { "−" } else { "+" }, FontId::proportional(14.0), TEXT3);
    keep_in_view(&resp);
    resp.on_hover_cursor(egui::CursorIcon::PointingHand).widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, open, title));
    if open {
        body(ui);
    }
}

/// `disclose` that shows what the part is set to beside its title, so it can stay closed.
pub fn disclose_with(ui: &mut Ui, title: &str, summary: &str, id: &str, body: impl FnOnce(&mut Ui)) {
    let top = ui.cursor().min;
    let w = ui.available_width();
    disclose(ui, title, id, body);
    let title_w = ui.fonts_mut(|f| f.layout_no_wrap(title.to_string(), FontId::proportional(12.5), TEXT).size().x);
    let mut job = egui::text::LayoutJob::simple_singleline(summary.into(), FontId::proportional(11.5), TEXT2);
    job.wrap = egui::text::TextWrapping::truncate_at_width((w - title_w - 40.0).max(20.0));
    let g = ui.fonts_mut(|f| f.layout_job(job));
    ui.painter().galley(pos2(top.x + w - 20.0 - g.size().x, top.y + 14.0 - g.size().y / 2.0), g, TEXT2);
}

/// Group title row with an optional small action on the right ("Auto", "As shot").
pub fn group(ui: &mut Ui, title: &str, action: Option<&str>) -> bool {
    let mut clicked = false;
    ui.horizontal(|ui| {
        ui.label(caps(title));
        if let Some(a) = action {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                clicked = small_action(ui, a, false).clicked();
            });
        }
    });
    clicked
}

pub type Grad<'a> = &'a dyn Fn(f32) -> Color32;

/// Slider in the brand kit's one-line row: label (92 px), track, value (44 px), 30 px tall.
/// `grad` maps a slider value to the colour that value produces, sampled densely so the track is smooth.
/// Drag on the label or track; double-click resets; ←/→ nudge while hovered or focused; Shift for fine steps.
/// Click the value, or press Enter on a focused slider, to type an exact number (Enter sets it, Esc cancels).
pub fn slider(ui: &mut Ui, label: &str, v: &mut f32, min: f32, max: f32, default: f32, grad: Option<Grad>) -> bool {
    slider_ex(ui, label, None, v, min, max, default, grad)
}

const SLIDER_LABEL_W: f32 = 92.0;
const SLIDER_VALUE_W: f32 = 44.0;

#[allow(clippy::too_many_arguments)]
pub fn slider_ex(ui: &mut Ui, label: &str, swatch: Option<Color32>, v: &mut f32, min: f32, max: f32, default: f32, grad: Option<Grad>) -> bool {
    slider_step(ui, label, swatch, v, min, max, default, grad, None)
}

/// `slider_ex` that moves in steps of `step` (Paper grade's half grades) instead of the one its range gives.
#[allow(clippy::too_many_arguments)]
pub fn slider_step(ui: &mut Ui, label: &str, swatch: Option<Color32>, v: &mut f32, min: f32, max: f32, default: f32, grad: Option<Grad>, step: Option<f32>) -> bool {
    let before = *v;
    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 30.0), Sense::click_and_drag());
    let step = step.unwrap_or(if max - min <= 20.0 { if max - min <= 4.0 { 0.01 } else { 0.05 } } else { 1.0 });
    // White balance in Kelvin is relative: 5500 is "as shot", whatever the camera used, so it reads as As shot
    // and as a change from there (+800 K), not as a colour temperature it isn't.
    let kelvin = max > 1000.0;
    let snap = |x: f32| ((x.clamp(min, max)) / step).round() * step;

    let value_r = Rect::from_min_max(pos2(rect.right() - SLIDER_VALUE_W, rect.top()), rect.max);
    let track = Rect::from_min_max(pos2(rect.left() + SLIDER_LABEL_W + 6.0, rect.center().y - 2.0), pos2(value_r.left() - 10.0, rect.center().y + 2.0));
    let frac = |x: f32| ((x - min) / (max - min)).clamp(0.0, 1.0);
    let edit_id = resp.id.with("typed");
    let mut editing: Option<String> = ui.data(|d| d.get_temp(edit_id));
    let on_value = resp.interact_pointer_pos().is_some_and(|p| value_r.contains(p));
    keep_in_view(&resp);

    // Input first so the frame paints the new value.
    let mut opened = false;
    let by_key = editing.is_none() && resp.has_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
    if editing.is_none() && (resp.clicked() && on_value || by_key) {
        // Typing started from the keyboard hands the focus back to the slider when it is done.
        ui.data_mut(|d| d.insert_temp(edit_id.with("by_key"), by_key));
        editing = Some(fmt_plain(if kelvin { *v - default } else { *v }, step));
        opened = true;
    } else if resp.double_clicked() {
        *v = default;
    } else if resp.dragged() && !(resp.drag_started() && on_value) {
        let fine = ui.input(|i| i.modifiers.shift);
        let dx = resp.drag_delta().x / track.width() * (max - min);
        if resp.drag_started() && !fine {
            if let Some(p) = resp.interact_pointer_pos()
                && p.x >= track.left()
            {
                *v = min + ((p.x - track.left()) / track.width()).clamp(0.0, 1.0) * (max - min);
            }
        } else {
            // The unsnapped value is kept while dragging: snapped every frame, a slow drag's small moves were
            // each rounded away, so the slider stuck (Paper grade's half steps most of all).
            let raw_id = resp.id.with("raw");
            let raw = ui.data(|d| d.get_temp::<f32>(raw_id)).filter(|r| snap(*r) == *v).unwrap_or(*v) + if fine { dx * 0.15 } else { dx };
            ui.data_mut(|d| d.insert_temp(raw_id, raw.clamp(min, max)));
            *v = raw;
        }
        *v = snap(*v);
    } else if resp.clicked() && let Some(p) = resp.interact_pointer_pos()
        && p.x >= track.left() - 4.0
    {
        *v = snap(min + ((p.x - track.left()) / track.width()).clamp(0.0, 1.0) * (max - min));
    }
    // Tab focuses a slider; arrows then nudge it, like hovering does. Hovering counts only while no other control
    // has the keyboard: moving the cursor in a caption used to change the slider that happened to be under the mouse.
    let n = if editing.is_some() {
        0
    } else if resp.has_focus() {
        arrow_steps(ui, resp.id)
    } else if resp.hovered() && ui.memory(|m| m.focused().is_none()) {
        // Cmd/Ctrl+arrows switch photos; don't also nudge the slider under the mouse.
        ui.input(|i| if i.modifiers.command { 0 } else { i.key_pressed(egui::Key::ArrowRight) as i32 - i.key_pressed(egui::Key::ArrowLeft) as i32 })
    } else {
        0
    };
    if n != 0 {
        let big = ui.input(|i| i.modifiers.shift);
        *v = (*v + n as f32 * step * if big { 10.0 } else { 1.0 }).clamp(min, max);
    }
    // A value set by a screen reader or another assistive tool.
    if let Some(x) = ui.input(|i| i.accesskit_action_requests(resp.id, egui::accesskit::Action::SetValue).filter_map(|r| match r.data { Some(egui::accesskit::ActionData::NumericValue(x)) => Some(x as f32), _ => None }).last())
        && x.is_finite()
    {
        *v = snap(x);
    }
    let changed = (*v - default).abs() > step * 0.5;

    let p = ui.painter_at(rect.expand(2.0));
    let mut x = rect.left();
    if let Some(c) = swatch {
        p.circle_filled(pos2(x + 4.0, rect.center().y), 4.0, c);
        x += 14.0;
    }
    let active = resp.hovered() || resp.dragged();
    let label_clip = p.with_clip_rect(Rect::from_min_max(rect.min, pos2(rect.left() + SLIDER_LABEL_W, rect.bottom())));
    label_clip.text(pos2(x, rect.center().y), Align2::LEFT_CENTER, label, FontId::proportional(12.0), if active { TEXT } else { LABEL });

    if let Some(mut text) = editing.take() {
        let mut child = ui.new_child(egui::UiBuilder::new().max_rect(value_r.shrink2(vec2(0.0, 3.0))));
        let te = child.add(egui::TextEdit::singleline(&mut text).id(edit_id.with("field")).font(FontId::monospace(11.0)).align(Align2::RIGHT_CENTER)
            .margin(vec2(4.0, 2.0)).desired_width(SLIDER_VALUE_W));
        if !te.has_focus() && !te.lost_focus() {
            te.request_focus();
        }
        if opened {
            // Whole number selected, so typing replaces it. Set after the field has seen the opening click.
            let mut st = egui::text_edit::TextEditState::load(ui.ctx(), te.id).unwrap_or_default();
            st.cursor.set_char_range(Some(egui::text_selection::CCursorRange::select_all_str(&text)));
            st.store(ui.ctx(), te.id);
        }
        // Esc is used up here: it cancels the typing, not the dialog the slider is in.
        // The Enter that opened the field from the keyboard doesn't close it again.
        let (enter, esc) = ui.input_mut(|i| (!by_key && i.key_pressed(egui::Key::Enter), i.consume_key(egui::Modifiers::NONE, egui::Key::Escape)));
        let typed = parse_number(&text);
        // Not a number (nor the start of one): the outline turns amber.
        let wrong = typed.is_none() && !text.trim().trim_start_matches(['-', '−', '+', '.', ',']).is_empty();
        ui.data_mut(|d| d.insert_temp(wrong_id(), wrong.then_some(te.id)));
        if enter && !esc && typed.is_none() {
            // Not a number: stay in the field with everything selected, rather than quietly keep the old value.
            te.request_focus();
            let mut st = egui::text_edit::TextEditState::load(ui.ctx(), te.id).unwrap_or_default();
            st.cursor.set_char_range(Some(egui::text_selection::CCursorRange::select_all_str(&text)));
            st.store(ui.ctx(), te.id);
            ui.data_mut(|d| d.insert_temp(edit_id, text));
        } else if te.lost_focus() || enter || esc {
            if !esc && let Some(n) = typed {
                *v = snap(if kelvin { default + n } else { n });
            }
            ui.data_mut(|d| d.remove::<String>(edit_id));
            if (enter || esc) && ui.data(|d| d.get_temp(edit_id.with("by_key"))).unwrap_or(false) {
                resp.request_focus();
            }
        } else {
            ui.data_mut(|d| d.insert_temp(edit_id, text));
        }
    } else {
        let shown = if kelvin && !changed { "As shot".to_string() } else if kelvin { format!("{:+.0} K", *v - default) } else if step < 1.0 && min < 0.0 { format!("{:+.2}", *v) } else if step < 1.0 { format!("{:.1}", *v) } else if min < 0.0 { format!("{:+.0}", *v) } else { format!("{:.0}", *v) };
        let shown = if !changed && min < 0.0 && max <= 1000.0 { shown.trim_start_matches('+').to_string() } else { shown };
        let hover_value = resp.hover_pos().is_some_and(|h| value_r.contains(h));
        // A changed value is inverted (ink on bone), the kit's sign for "this one is set".
        let font = FontId::monospace(11.0);
        let w = ui.fonts_mut(|f| f.layout_no_wrap(shown.clone(), font.clone(), TEXT).size().x);
        let pill = Rect::from_min_max(pos2((rect.right() - w - 10.0).max(value_r.left() - 6.0), rect.center().y - 9.0), pos2(rect.right(), rect.center().y + 9.0));
        if changed {
            p.rect_filled(pill, 2.0, BONE);
        }
        if hover_value {
            p.rect_stroke(if changed { pill.expand(2.0) } else { value_r.shrink2(vec2(0.0, 4.0)) }, 3.0, Stroke::new(1.0, BTN_BORDER), egui::StrokeKind::Inside);
        }
        p.text(pos2(rect.right() - 5.0, rect.center().y), Align2::RIGHT_CENTER, shown, font, if changed { INK } else if hover_value { ACCENT } else { TEXT3 });
    }

    // Grey (tone) gradients get the plain filled track; only colour tracks (temp, tint, HSL) keep their colour.
    let neutral = |c: Color32| c.r().max(c.g()).max(c.b()) - c.r().min(c.g()).min(c.b()) < 24;
    let grad = grad.filter(|g| ![min, (min + max) / 2.0, max].iter().all(|&x| neutral(g(x))));
    match grad {
        Some(g) => paint_gradient_track(ui, track, min, max, g),
        None => {
            // 4 px rounded track, filled in bone from the default to the value.
            p.rect_filled(track, 2.0, TRACK);
            let (a, b) = (track.left() + track.width() * frac(default.clamp(min, max)), track.left() + track.width() * frac(*v));
            if changed {
                p.rect_filled(Rect::from_x_y_ranges(a.min(b)..=a.max(b), track.y_range()), 2.0, FILL);
            } else if default > min && default < max {
                // Tick at the default when it is not an end.
                p.vline(a, (track.center().y - 4.0)..=(track.center().y + 4.0), Stroke::new(1.0, TEXT3));
            }
        }
    }
    let knob = pos2(track.left() + track.width() * frac(*v), track.center().y);
    paint_thumb(&p, knob, resp.dragged(), active);

    let (enabled, val) = (ui.is_enabled(), *v as f64);
    resp.widget_info(|| egui::WidgetInfo::slider(enabled, val, label));
    describe_slider(ui, resp.id, val, min, max, step);
    let over_value = resp.hover_pos().is_some_and(|h| value_r.contains(h));
    let resp = resp.on_hover_cursor(if over_value { egui::CursorIcon::Text } else { egui::CursorIcon::ResizeHorizontal });
    if over_value {
        resp.on_hover_text("Click to type a value");
    } else {
        // The fine control is otherwise invisible; name the label too when it was cut short.
        let tip = "Hold Shift while dragging for fine steps · double-click to reset · ← → nudge";
        if label_overflows(ui, label, x - rect.left()) { resp.on_hover_text(format!("{label}\n{tip}")) } else { resp.on_hover_text(tip) };
    }
    *v != before
}

/// Round bone thumb with a panel-coloured ring, so it reads on the bone fill and on colour tracks.
/// 12 px at rest, 14 px on hover, 16 px while dragging.
fn paint_thumb(p: &egui::Painter, c: egui::Pos2, dragging: bool, hovered: bool) {
    let r = if dragging { 8.0 } else if hovered { 7.0 } else { 6.0 };
    p.circle_filled(c, r, if dragging { INK } else { PANEL });
    p.circle_filled(c, r - 2.0, BONE);
}

fn label_overflows(ui: &Ui, label: &str, indent: f32) -> bool {
    let w = ui.fonts_mut(|f| f.layout_no_wrap(label.to_string(), FontId::proportional(12.0), TEXT).size().x);
    indent + w > SLIDER_LABEL_W
}

/// The value as you would type it: no sign padding, no unit.
fn fmt_plain(v: f32, step: f32) -> String {
    if step < 1.0 { format!("{:.2}", v).trim_end_matches('0').trim_end_matches('.').to_string() } else { format!("{:.0}", v) }
}

/// A typed number: a decimal comma and a unit after it ("30 %", "+800 K") are fine. None for anything else, also
/// "nan" and "inf", which Rust reads as numbers and which would black out the photo.
pub fn parse_number(text: &str) -> Option<f32> {
    let t = text.trim().replace(',', ".").replace('−', "-");
    let t = t.trim_end_matches(|c: char| c.is_alphabetic() || c.is_whitespace() || "%°".contains(c));
    t.parse::<f32>().ok().filter(|v| v.is_finite())
}

/// What a screen reader needs beyond a slider's name and value: its range, its step, and that it can be moved.
fn describe_slider(ui: &Ui, id: egui::Id, v: f64, min: f32, max: f32, step: f32) {
    use egui::accesskit::Action;
    ui.ctx().accesskit_node_builder(id, |b| {
        b.set_min_numeric_value(min as f64);
        b.set_max_numeric_value(max as f64);
        b.set_numeric_value_step(step as f64);
        b.add_action(Action::SetValue);
        if v < max as f64 {
            b.add_action(Action::Increment);
        }
        if v > min as f64 {
            b.add_action(Action::Decrement);
        }
    });
}

/// Plain one-line slider for app settings (thumbnail size): same look, no value, no reset.
pub fn plain_slider(ui: &mut Ui, v: &mut f32, min: f32, max: f32, width: f32) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(vec2(width, 24.0), Sense::click_and_drag());
    keep_in_view(&resp);
    if resp.has_focus() {
        *v = (*v + arrow_steps(ui, resp.id) as f32 * (max - min) / 20.0).clamp(min, max);
    }
    if let Some(p) = resp.interact_pointer_pos()
        && (resp.dragged() || resp.clicked())
    {
        *v = min + ((p.x - rect.left()) / rect.width()).clamp(0.0, 1.0) * (max - min);
    }
    let track = Rect::from_center_size(rect.center(), vec2(rect.width() - 16.0, 4.0));
    let p = ui.painter();
    p.rect_filled(track, 2.0, TRACK);
    let x = track.left() + track.width() * ((*v - min) / (max - min)).clamp(0.0, 1.0);
    p.rect_filled(Rect::from_x_y_ranges(track.left()..=x, track.y_range()), 2.0, FILL);
    paint_thumb(p, pos2(x, track.center().y), resp.dragged(), resp.hovered());
    let (enabled, val) = (ui.is_enabled(), *v as f64);
    resp.widget_info(|| egui::WidgetInfo::slider(enabled, val, "Size"));
    describe_slider(ui, resp.id, val, min, max, (max - min) / 20.0);
    resp.on_hover_cursor(egui::CursorIcon::ResizeHorizontal)
}

/// Smooth RGB histogram as overlapping translucent areas, like the mockup.
/// Smooth RGB histogram, drawn per device pixel: anti-aliased tops, channels mixed additively
/// (red + green reads yellow, all three read neutral grey, like Lightroom).
pub fn histogram(ui: &mut Ui, bins: &[[f32; 128]; 3]) {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 72.0), Sense::hover());
    let ppp = ui.ctx().pixels_per_point();
    let (w, h) = ((rect.width() * ppp).round().max(2.0) as usize, (rect.height() * ppp).round().max(2.0) as usize);
    // One texture, redrawn only when the histogram or its size changes.
    let id = egui::Id::NULL.with("ferrotype-histogram");
    let bytes: Vec<u8> = bins.iter().flatten().flat_map(|v| v.to_le_bytes()).collect();
    let key = hash_of(&[&bytes, &(w as u32).to_le_bytes(), &(h as u32).to_le_bytes()]);
    let stored = ui.ctx().memory(|m| m.data.get_temp::<(u64, egui::TextureHandle)>(id));
    if let Some((k, t)) = &stored
        && *k == key
    {
        ui.painter().image(t.id(), rect, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE);
        return;
    }
    let cols = [[0.78f32, 0.27, 0.23], [0.27, 0.62, 0.36], [0.27, 0.43, 0.78]];
    // Column heights in pixels, linearly interpolated between bins.
    let heights: Vec<[f32; 3]> = (0..w).map(|x| {
        let f = x as f32 / (w - 1) as f32 * 127.0;
        let (i, t) = (f.floor() as usize, f.fract());
        [0, 1, 2].map(|c| (bins[c][i] * (1.0 - t) + bins[c][(i + 1).min(127)] * t).min(1.0) * h as f32 * 0.95)
    }).collect();
    let mut img = egui::ColorImage::filled([w, h], Color32::TRANSPARENT);
    for y in 0..h {
        let from_bottom = (h - y) as f32 - 0.5;
        for x in 0..w {
            let cov = heights[x].map(|top| (top - from_bottom + 0.5).clamp(0.0, 1.0));
            let a = cov[0].max(cov[1]).max(cov[2]);
            if a <= 0.0 {
                continue;
            }
            let rgb = [0, 1, 2].map(|k| ((cov[0] * cols[0][k] + cov[1] * cols[1][k] + cov[2] * cols[2][k]) / a).min(0.85));
            img.pixels[y * w + x] = Color32::from_rgba_unmultiplied((rgb[0] * 255.0) as u8, (rgb[1] * 255.0) as u8, (rgb[2] * 255.0) as u8, (a * 0.8 * 255.0) as u8);
        }
    }
    let tex = match stored {
        Some((_, mut t)) => {
            t.set(img, egui::TextureOptions::LINEAR);
            t
        }
        None => ui.ctx().load_texture("histogram", img, egui::TextureOptions::LINEAR),
    };
    ui.ctx().memory_mut(|m| m.data.insert_temp(id, (key, tex.clone())));
    ui.painter().image(tex.id(), rect, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE);
}

pub fn histogram_bins(img: &image::Rgb32FImage) -> [[f32; 128]; 3] {
    // Every second pixel, counted on every core. A part holds an even number of pixels, so the same pixels are
    // counted as in one pass over the picture. The counts are whole numbers; as `f32` they stop at 2^24, as
    // adding one at a time did.
    use rayon::prelude::*;
    let counts = img.par_chunks(3 * 2 * 8192).map(|part| {
        let mut n = [[0u32; 128]; 3];
        for px in part.chunks(3).step_by(2) {
            for c in 0..3 {
                n[c][((px[c] * 127.99) as usize).min(127)] += 1;
            }
        }
        n
    }).reduce(|| [[0u32; 128]; 3], |mut a, b| {
        for c in 0..3 {
            for i in 0..128 {
                a[c][i] += b[c][i];
            }
        }
        a
    });
    let raw = counts.map(|b| b.map(|n| n.min(1 << 24) as f32));
    // Light smoothing, then normalise to the tallest bin (the square root below keeps small bins visible).
    let smooth = raw.map(|b| std::array::from_fn::<f32, 128, _>(|i| {
        let (a, z) = (i.saturating_sub(2), (i + 2).min(127));
        b[a..=z].iter().sum::<f32>() / (z - a + 1) as f32
    }));
    let top = smooth.iter().flatten().fold(1.0f32, |m, v| m.max(*v));
    smooth.map(|b| b.map(|v| (v / top).sqrt().min(1.0) * 0.98))
}

// ---------- smooth, anti-aliased gradient images (meshes are not anti-aliased in egui) ----------

type TexCache = std::collections::HashMap<u64, egui::TextureHandle>;

/// Texture built once per distinct content and reused; the cache is dropped when it grows large.
fn cached(ctx: &egui::Context, key: u64, make: impl FnOnce() -> egui::ColorImage) -> egui::TextureHandle {
    let id = egui::Id::NULL.with("ferrotype-gradient-cache");
    if let Some(t) = ctx.memory_mut(|m| m.data.get_temp_mut_or_default::<TexCache>(id).get(&key).cloned()) {
        return t;
    }
    let t = ctx.load_texture(format!("grad{key}"), make(), egui::TextureOptions::LINEAR);
    ctx.memory_mut(|m| {
        let c = m.data.get_temp_mut_or_default::<TexCache>(id);
        if c.len() > 400 {
            c.clear();
        }
        c.insert(key, t.clone());
    });
    t
}

fn hash_of(parts: &[&[u8]]) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    parts.hash(&mut h);
    h.finish()
}

/// Paint a capsule-shaped track whose colour at each device pixel is `g` of the slider value there.
fn paint_gradient_track(ui: &Ui, track: Rect, min: f32, max: f32, g: Grad) {
    let ppp = ui.ctx().pixels_per_point();
    let (w, h) = ((track.width() * ppp).round().max(2.0) as usize, (track.height() * ppp).round().max(2.0) as usize);
    let cols: Vec<Color32> = (0..w).map(|x| g(min + (x as f32 + 0.5) / w as f32 * (max - min))).collect();
    let bytes: Vec<u8> = cols.iter().flat_map(|c| c.to_array()).collect();
    let key = hash_of(&[&bytes, &(w as u32).to_le_bytes(), &(h as u32).to_le_bytes()]);
    let tex = cached(ui.ctx(), key, || {
        let r = h as f32 / 2.0;
        let mut img = egui::ColorImage::filled([w, h], Color32::TRANSPARENT);
        for y in 0..h {
            for x in 0..w {
                let (px, py) = (x as f32 + 0.5, y as f32 + 0.5);
                let cx = px.clamp(r, w as f32 - r);
                let d = ((px - cx).powi(2) + (py - r).powi(2)).sqrt();
                let a = (r - d + 0.5).clamp(0.0, 1.0);
                let mut c = cols[x];
                // Dark-to-light tone tracks read as half filled at 0: dim them, keep colour tracks as they are.
                if c.r().max(c.g()).max(c.b()) - c.r().min(c.g()).min(c.b()) < 24 {
                    c = c.gamma_multiply(0.62);
                }
                img.pixels[y * w + x] = Color32::from_rgba_unmultiplied(c.r(), c.g(), c.b(), (a * 255.0) as u8);
            }
        }
        img
    });
    ui.painter().image(tex.id(), track, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE);
}

/// Smooth hue/saturation wheel (hue around, saturation outwards), anti-aliased rim.
pub fn paint_color_wheel(ui: &Ui, rect: Rect) {
    let ppp = ui.ctx().pixels_per_point();
    let n = (rect.width() * ppp * 2.0).round().max(8.0) as usize; // 2x supersampled, filtered down by the GPU
    let tex = cached(ui.ctx(), hash_of(&[b"wheel", &(n as u32).to_le_bytes()]), || {
        let r = n as f32 / 2.0;
        let mut img = egui::ColorImage::filled([n, n], Color32::TRANSPARENT);
        for y in 0..n {
            for x in 0..n {
                let (dx, dy) = (x as f32 + 0.5 - r, r - (y as f32 + 0.5));
                let d = (dx * dx + dy * dy).sqrt();
                let a = (r - d).clamp(0.0, 1.5) / 1.5;
                if a > 0.0 {
                    let hue = dy.atan2(dx).to_degrees().rem_euclid(360.0);
                    let c = hsv(hue, (d / r).min(1.0) * 0.85, 0.82);
                    img.pixels[y * n + x] = Color32::from_rgba_unmultiplied(c.r(), c.g(), c.b(), (a * 255.0) as u8);
                }
            }
        }
        img
    });
    ui.painter().image(tex.id(), rect, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE);
}

/// A label with an on/off switch at the right edge of the row.
pub fn switch_row(ui: &mut Ui, label: &str, on: &mut bool) -> egui::Response {
    ui.horizontal(|ui| {
        ui.label(egui::RichText::new(label).size(12.0).color(LABEL));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| switch_named(ui, label, on)).inner
    }).inner
}

/// Clickable file-name tokens that add themselves to `pattern`.
pub fn token_chips(ui: &mut Ui, pattern: &mut String) {
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = egui::vec2(4.0, 4.0);
        for (t, what) in crate::output::NAME_TOKENS {
            if flat(ui, RichText::new(*t).monospace().size(11.0), None, Rest { fill: CARD, border: BTN_BORDER, text: TEXT2 }, vec2(0.0, 24.0), 3, Sense::click()).on_hover_text(*what).clicked() {
                if !pattern.is_empty() && !pattern.ends_with(['-', '_', ' ']) {
                    pattern.push('-');
                }
                pattern.push_str(t);
            }
        }
    });
}

/// A choice in a list or combo box. Like `selectable_value`, but the chosen one's text is ink on its bone fill
/// (the app-wide text colour would otherwise paint it bone on bone).
pub fn pick<V: PartialEq>(ui: &mut Ui, current: &mut V, value: V, text: impl Into<String>) -> Response {
    let mut r = picked(ui, *current == value, text);
    if r.clicked() && *current != value {
        *current = value;
        r.mark_changed();
    }
    r
}

/// A choice that is `on` or not, readable when on (see `pick`).
pub fn picked(ui: &mut Ui, on: bool, text: impl Into<String>) -> Response {
    let t = RichText::new(text);
    ui.selectable_label(on, if on { t.color(INK) } else { t })
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{Event, Key, Modifiers};

    /// Runs `ui` one frame for each step, with that step's keys (or text) pressed in it.
    fn keys(ctx: &egui::Context, steps: &[&str], mut ui: impl FnMut(&mut Ui)) {
        for (n, step) in ["", ""].iter().chain(steps).enumerate() {
            let key = |key, modifiers| vec![Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers }];
            let mut events = match *step {
                "" => vec![],
                "Tab" => key(Key::Tab, Modifiers::NONE),
                "Enter" => key(Key::Enter, Modifiers::NONE),
                "Esc" => key(Key::Escape, Modifiers::NONE),
                "Space" => key(Key::Space, Modifiers::NONE),
                "Left" => key(Key::ArrowLeft, Modifiers::NONE),
                "Right" => key(Key::ArrowRight, Modifiers::NONE),
                "Shift+Right" => key(Key::ArrowRight, Modifiers::SHIFT),
                "Wheel" => vec![Event::MouseWheel { unit: egui::MouseWheelUnit::Line, delta: vec2(0.0, 3.0), phase: egui::TouchPhase::Move, modifiers: Modifiers::NONE, source: egui::MouseWheelSource::Unknown }],
                click if click.starts_with("Click ") => {
                    let (x, y) = click[6..].split_once(',').unwrap();
                    let pos = pos2(x.parse().unwrap(), y.parse().unwrap());
                    let button = |pressed| Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
                    vec![Event::PointerMoved(pos), button(true), button(false)]
                }
                text => vec![Event::Text(text.into())],
            };
            events.insert(0, Event::ModifiersChanged(if step.starts_with("Shift+") { Modifiers::SHIFT } else { Modifiers::NONE }));
            let input = egui::RawInput { screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(400.0, 300.0))), time: Some(n as f64 / 10.0), events, ..Default::default() };
            let _ = ctx.run_ui(input, &mut ui);
        }
    }

    fn ctx() -> egui::Context {
        let ctx = egui::Context::default();
        install_style(&ctx);
        ctx
    }

    #[test]
    fn a_slider_from_the_keyboard() {
        for (steps, want) in [
            (&["Tab", "Right", "Right", "Left"][..], 51.0),
            (&["Tab", "Shift+Right"], 60.0),
            (&["Tab", "Enter", "", "75 %", "Enter"], 75.0),
            // A slip stays in the field, all selected, so the next thing typed replaces it.
            (&["Tab", "Enter", "", "abc", "Enter", "", "20", "Enter"], 20.0),
            (&["Tab", "Enter", "", "abc", "Enter", "", "Esc"], 50.0),
            (&["Tab", "Enter", "", "20", "Esc"], 50.0),
            (&["Tab", "Enter", "", "900", "Enter"], 100.0),
            // Afterwards the slider has the keyboard again.
            (&["Tab", "Enter", "", "75", "Enter", "", "Right"], 76.0),
            (&["Tab", "Wheel", "Wheel"], 50.0),
        ] {
            let (ctx, mut v) = (ctx(), 50.0);
            keys(&ctx, steps, |ui| {
                slider(ui, "Quality", &mut v, 0.0, 100.0, 50.0, None);
            });
            assert_eq!(v, want, "{steps:?}");
        }
    }

    #[test]
    fn esc_while_typing_stays_in_the_dialog() {
        let (ctx, mut v, mut seen) = (ctx(), 50.0, 0);
        keys(&ctx, &["Tab", "Enter", "", "20", "Esc", "", "Esc"], |ui| {
            slider(ui, "Quality", &mut v, 0.0, 100.0, 50.0, None);
            seen += ui.input(|i| i.key_pressed(Key::Escape)) as u32;
        });
        assert_eq!((v, seen), (50.0, 1), "only the second Esc reaches the dialog");
        let (mut n, mut seen) = (2000u32, 0);
        let ctx = super::tests::ctx();
        keys(&ctx, &["Tab", "", "3000 px", "Esc", "", "Esc"], |ui| {
            number(ui, "Long edge", &mut n, 16..=20000, 10.0, 0, "px");
            seen += ui.input(|i| i.key_pressed(Key::Escape)) as u32;
        });
        assert_eq!(seen, 1);
    }

    #[test]
    fn segments_and_switches_from_the_keyboard() {
        let (ctx, mut v, mut on, mut changed) = (ctx(), 0, false, 0);
        keys(&ctx, &["Tab", "Right", "Right", "Right", "Left", "Tab", "Space", "Space", "Enter"], |ui| {
            segmented(ui, &mut v, &["A", "B", "C"]);
            changed += switch_named(ui, "HDR", &mut on).changed() as u32;
        });
        assert_eq!((v, on, changed), (1, true, 3), "one Tab stop for the segments, then the switch");
    }

    #[test]
    fn enter_presses_the_dialogs_button_unless_something_else_has_the_keyboard() {
        for (steps, want) in [(&["Enter"][..], (1, 0)), (&["Tab", "Enter"], (0, 1)), (&["Tab", "Tab", "Enter"], (1, 0))] {
            let (ctx, mut ok, mut other) = (ctx(), 0, 0);
            keys(&ctx, steps, |ui| {
                other += small_action(ui, "Change…", false).clicked() as u32;
                ok += primary_enter(ui, "Print", true) as u32;
            });
            assert_eq!((ok, other), want, "{steps:?}");
        }
    }

    #[test]
    fn a_field_that_a_click_brings_up_has_the_keyboard() {
        let (ctx, mut name, at) = (ctx(), None::<String>, std::cell::Cell::new(egui::Pos2::ZERO));
        let mut draw = |ui: &mut Ui| {
            dialog(ui.ctx(), "t", "Print", 300.0, |ui| {
                let b = ui.button("Save preset…");
                at.set(b.rect.center());
                if b.clicked() {
                    name = Some("old".into());
                }
                if let Some(n) = &mut name {
                    let r = ui.text_edit_singleline(n);
                    focus_first(ui, "t", &r);
                }
            });
        };
        keys(&ctx, &["", ""], &mut draw);
        let click = format!("Click {},{}", at.get().x, at.get().y);
        keys(&ctx, &[&click, "", "Lab"], &mut draw);
        assert_eq!(name.as_deref(), Some("Lab"), "typing replaces the name");
    }

    #[test]
    fn enter_that_ends_typing_does_not_press_the_dialogs_button() {
        let (ctx, mut long, mut quality, mut pressed) = (ctx(), 3000u32, 50.0, 0);
        let mut draw = |ui: &mut Ui| {
            dialog_footer(ui.ctx(), "t", "Print", 300.0, |ui| {
                number(ui, "Long edge", &mut long, 16..=20000, 10.0, 0, "px");
                slider(ui, "Quality", &mut quality, 0.0, 100.0, 50.0, None);
            }, |ui| pressed += primary_enter(ui, "Print", true) as u32);
        };
        // × first, then the number.
        keys(&ctx, &["Tab", "Tab", "", "2500", "Enter", ""], &mut draw);
        keys(&ctx, &["Enter", ""], &mut draw);
        assert_eq!((long, pressed), (2500, 1), "the first Enter is the number's, the second the button's");
    }

    #[test]
    fn a_menu_opens_above_its_dialog_every_time() {
        use std::cell::Cell;
        let (ctx, open, hits) = (ctx(), Cell::new(true), Cell::new(0));
        let (button, item) = (Cell::new(egui::Pos2::ZERO), Cell::new(egui::Pos2::ZERO));
        let mut draw = |ui: &mut Ui| {
            if open.get() {
                dialog(ui.ctx(), "t", "Print", 300.0, |ui| {
                    let r = ui.menu_button("Edit", |ui| {
                        let b = ui.button("Rename…");
                        item.set(b.rect.center());
                        hits.set(hits.get() + b.clicked() as u32);
                    });
                    button.set(r.response.rect.center());
                });
            }
        };
        for n in 1..=3 {
            open.set(true);
            keys(&ctx, &["", ""], &mut draw);
            keys(&ctx, &[&format!("Click {},{}", button.get().x, button.get().y), "", ""], &mut draw);
            keys(&ctx, &[&format!("Click {},{}", item.get().x, item.get().y)], &mut draw);
            assert_eq!(hits.get(), n, "time {n}: the menu was behind the dialog");
            open.set(false);
            keys(&ctx, &["", ""], &mut draw);
        }
    }

    #[test]
    fn typed_numbers() {
        for (t, v) in [("30", 30.0), (" 30 % ", 30.0), ("+0,5", 0.5), ("-12", -12.0), ("−12", -12.0), ("5500 K", 5500.0), ("1.5 px", 1.5), (".5", 0.5)] {
            assert_eq!(parse_number(t), Some(v), "{t}");
        }
        for t in ["", " ", "abc", "nan", "inf", "-inf", "1e99", "1,000.5", "12-3", "%", "NaN %"] {
            assert_eq!(parse_number(t), None, "{t}");
        }
    }
}
