//! The point curve editor and the colour grading wheels.
use super::*;

/// Nearest two points of a curve may come along the bottom edge: closer than this they fight over the same tones.
const GAP: f32 = 0.02;

/// The two ends of a curve that changes nothing.
const STRAIGHT: [[f32; 2]; 2] = [[0.0, 0.0], [1.0, 1.0]];

/// Put a point at `q`, or take hold of the one already there. Returns which point it is.
fn add_point(pts: &mut Vec<[f32; 2]>, q: [f32; 2]) -> usize {
    if let Some(i) = pts.iter().position(|p| (p[0] - q[0]).abs() < GAP) {
        return i;
    }
    let i = pts.iter().position(|p| p[0] > q[0]).unwrap_or(pts.len());
    pts.insert(i, q);
    i
}

/// Move point `i` to `q`, between its neighbours. Points can end up closer than `GAP` in settings from Lightroom
/// or an older version; those keep their place sideways (there is no room, and a clamp there used to crash).
fn move_point(pts: &mut [[f32; 2]], i: usize, q: [f32; 2]) {
    let lo = if i == 0 { 0.0 } else { pts[i - 1][0] + GAP / 2.0 };
    let hi = if i + 1 >= pts.len() { 1.0 } else { pts[i + 1][0] - GAP / 2.0 };
    pts[i] = [if lo <= hi { q[0].clamp(lo, hi) } else { pts[i][0] }, q[1].clamp(0.0, 1.0)];
}

/// Point curve editor for one channel (0 = RGB, 1–3 = R, G, B) over the photo's histogram; `size` overrides the
/// default (panel width, 4:5). The parametric curve shows faintly under RGB.
pub(super) fn curve_editor(ui: &mut Ui, p: &mut Params, chan: usize, grab: &mut Option<usize>, size: Option<egui::Vec2>, bins: &[[f32; 128]; 3]) {
    let w = ui.available_width();
    let (r, resp) = ui.allocate_exact_size(size.unwrap_or(vec2(w, w * 0.8)), Sense::click_and_drag());
    let pt = ui.painter_at(r.expand(7.0));
    pt.rect_filled(r, 4.0, BG);
    // Histogram of the channel being edited (all three for RGB), faint, behind the grid.
    let hist: Vec<f32> = (0..128).map(|i| if chan == 0 { (bins[0][i] + bins[1][i] + bins[2][i]) / 3.0 } else { bins[chan - 1][i] }).collect();
    let top = hist.iter().cloned().fold(1e-6, f32::max);
    for (i, v) in hist.iter().enumerate() {
        let x = r.left() + r.width() * i as f32 / 127.0;
        pt.vline(x, (r.bottom() - r.height() * 0.9 * (v / top).sqrt())..=r.bottom(), Stroke::new(r.width() / 127.0 + 0.5, Color32::from_white_alpha(14)));
    }
    for i in 1..4 {
        let f = i as f32 / 4.0;
        pt.vline(r.left() + r.width() * f, r.y_range(), Stroke::new(1.0, DIVIDER));
        pt.hline(r.x_range(), r.top() + r.height() * f, Stroke::new(1.0, DIVIDER));
    }
    pt.line_segment([r.left_bottom(), r.right_top()], Stroke::new(1.0, hex(0x3A3A40)));
    let to_s = |q: [f32; 2]| pos2(r.left() + r.width() * q[0], r.bottom() - r.height() * q[1]);
    let to_q = |s: Pos2| [((s.x - r.left()) / r.width()).clamp(0.0, 1.0), ((r.bottom() - s.y) / r.height()).clamp(0.0, 1.0)];
    let col = [TEXT, hex(0xE0605A), hex(0x5DBB6E), hex(0x5C8DE0)][chan];
    if chan == 0 {
        let q = Params { c_hi: p.c_hi, c_li: p.c_li, c_da: p.c_da, c_sh: p.c_sh, ..Default::default() };
        let pts: Vec<_> = (0..=64).map(|i| { let x = i as f32 / 64.0; to_s([x, develop::tone_curve(x, &q).clamp(0.0, 1.0)]) }).collect();
        pt.add(egui::Shape::line(pts, Stroke::new(1.0, hex(0x55555C))));
    }
    // Interaction.
    let pts = &mut p.curves[chan];
    let near = |pts: &[[f32; 2]], s: Pos2| {
        let d = |q: &[f32; 2]| to_s(*q).distance(s);
        (0..pts.len()).filter(|i| d(&pts[*i]) < 10.0).min_by(|a, b| d(&pts[*a]).total_cmp(&d(&pts[*b])))
    };
    let shift = ui.input(|i| i.modifiers.shift);
    if (resp.double_clicked() || resp.secondary_clicked())
        && let Some(s) = resp.interact_pointer_pos()
        && let Some(i) = near(pts, s)
    {
        pts.remove(i);
        if pts.len() < 2 {
            pts.clear();
        }
        *grab = None;
    } else if (resp.drag_started_by(egui::PointerButton::Primary) || resp.clicked())
        && !resp.double_clicked()
        && let Some(s) = ui.input(|i| i.pointer.press_origin()).or(resp.interact_pointer_pos())
    {
        if pts.len() < 2 {
            *pts = STRAIGHT.to_vec();
        }
        *grab = near(pts, s).or_else(|| Some(add_point(pts, to_q(s))));
    }
    if resp.dragged_by(egui::PointerButton::Primary)
        && let (Some(i), Some(s)) = (*grab, resp.interact_pointer_pos())
        && i < pts.len()
    {
        if shift {
            let (d, [x, y]) = (resp.drag_delta() * 0.15, pts[i]);
            move_point(pts, i, [x + d.x / r.width(), y - d.y / r.height()]);
        } else {
            move_point(pts, i, to_q(s));
        }
    }
    let held = grab.filter(|i| resp.is_pointer_button_down_on() && *i < pts.len());
    if resp.drag_stopped() || resp.clicked() {
        *grab = None;
    }
    // A straight line is no curve: a click on an end that moves nothing isn't an edit.
    if held.is_none() && *pts == STRAIGHT {
        pts.clear();
    }
    let ends = STRAIGHT.to_vec();
    let pts = if pts.len() < 2 { &ends } else { &*pts };
    let t = develop::curve_table(pts);
    let line: Vec<_> = (0..=128).map(|i| { let x = i as f32 / 128.0; to_s([x, develop::table(&t, x)]) }).collect();
    pt.add(egui::Shape::line(line, Stroke::new(2.0, col)));
    let over = held.or_else(|| resp.hover_pos().and_then(|s| near(pts, s)));
    for (i, q) in pts.iter().enumerate() {
        pt.circle(to_s(*q), if over == Some(i) { 5.5 } else { 4.5 }, if over == Some(i) { col } else { BG }, Stroke::new(1.5, col));
    }
    // Which tone is under the pointer, and what the curve makes of it (0–255, as in the histogram and samples).
    if let Some(x) = held.map(|i| pts[i][0]).or_else(|| resp.hover_pos().map(|s| over.map_or(to_q(s)[0], |i| pts[i][0]))) {
        let y = develop::table(&t, x);
        if over.is_none() {
            pt.circle_filled(to_s([x, y]), 2.5, col);
        }
        pt.text(r.left_top() + vec2(8.0, 6.0), Align2::LEFT_TOP, format!("In {:.0}  Out {:.0}", x * 255.0, y * 255.0), FontId::monospace(11.0), TEXT2);
    }
    if over.is_some() {
        ui.ctx().set_cursor_icon(if held.is_some() { egui::CursorIcon::Grabbing } else { egui::CursorIcon::Grab });
    }
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Image, true, "Tone curve"));
}

/// Four corners pulled apart: open the curve in a window of its own. (The character for it is in none of our fonts.)
pub(super) fn enlarge(ui: &mut Ui, on: bool) -> egui::Response {
    let (r, resp) = ui.allocate_exact_size(vec2(26.0, 26.0), Sense::click());
    if on || resp.hovered() {
        ui.painter().rect_filled(r, 3.0, if on { BONE } else { CARD });
    }
    let st = Stroke::new(1.3, if on { INK } else if resp.hovered() { TEXT } else { TEXT2 });
    for (x, y) in [(-1.0, -1.0), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)] {
        let c = r.center() + vec2(x, y) * 6.0;
        ui.painter().line_segment([c, c - vec2(x * 4.0, 0.0)], st);
        ui.painter().line_segment([c, c - vec2(0.0, y * 4.0)], st);
    }
    resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, on, "Large curve"));
    resp
}

/// How to use it, said once under the curve.
pub(super) const CURVE_HELP: &str = "Click to add a point and drag to move it, slowly with Shift. Double-click or right-click a point to remove it.";

/// Which channel is edited, with a dot on the ones that have a curve, and Reset for the one shown.
pub(super) fn curve_channels(ui: &mut Ui, p: &mut Params, chan: &mut usize) {
    let names: [String; 4] = std::array::from_fn(|i| format!("{}{}", ["RGB", "Red", "Green", "Blue"][i], if p.curves[i].len() >= 2 { " •" } else { "" }));
    segmented(ui, chan, &names.each_ref().map(|s| s.as_str()));
    if p.curves[*chan].len() >= 2 && small_action(ui, "Reset", false).on_hover_text(format!("Straighten the {} curve", ["RGB", "red", "green", "blue"][*chan])).clicked() {
        p.curves[*chan].clear();
    }
}

pub(super) const ZONES: [&str; 4] = ["Shadows", "Midtones", "Highlights", "Global"];

/// The colour grading wheels: the angle is the hue, the distance from the middle the saturation. The one touched
/// last is `zone`, whose sliders show below.
pub(super) fn grading_wheels(ui: &mut Ui, p: &mut Params, zone: &mut usize) {
    let w = ui.available_width();
    let gap = 10.0;
    let size = ((w - 3.0 * gap) / 4.0).min(90.0);
    let (area, _) = ui.allocate_exact_size(vec2(w, size + 28.0), Sense::hover());
    let left = area.left() + (w - size * 4.0 - gap * 3.0) / 2.0;
    for (z, name) in ZONES.into_iter().enumerate() {
        let r = Rect::from_min_size(pos2(left + z as f32 * (size + gap), area.top()), vec2(size, size));
        let resp = ui.interact(r, ui.scope_id().with(("wheel", z)), Sense::click_and_drag());
        let (c, rad) = (r.center(), size / 2.0);
        paint_color_wheel(ui, r);
        let at = |g: &[f32; 3]| { let (sin, cos) = g[0].to_radians().sin_cos(); let k = g[1] / 100.0 * rad; vec2(cos * k, -sin * k) };
        if resp.double_clicked() {
            (p.grade[z][0], p.grade[z][1]) = (0.0, 0.0);
        } else if (resp.dragged() || resp.clicked()) && let Some(pos) = resp.interact_pointer_pos() {
            // Where the pointer is, or with Shift a sixth of the way it moved. That is kept unrounded while
            // dragging: a slow drag's small moves would each round away to nothing.
            let id = resp.id.with("raw");
            let v = if ui.input(|i| i.modifiers.shift) {
                ui.data(|d| d.get_temp::<egui::Vec2>(id)).filter(|v| (*v - at(&p.grade[z])).length() < 1.5).unwrap_or(at(&p.grade[z])) + resp.drag_delta() * 0.15
            } else {
                pos - c
            };
            ui.data_mut(|d| d.insert_temp(id, v));
            let sat = (v.length() / rad * 100.0).clamp(0.0, 100.0).round();
            // At the very middle there is no direction to read a hue from.
            if sat > 0.0 {
                p.grade[z][0] = (-v.y).atan2(v.x).to_degrees().rem_euclid(360.0).round() % 360.0;
            }
            p.grade[z][1] = sat;
        }
        if resp.is_pointer_button_down_on() || resp.clicked() {
            *zone = z;
        }
        ui.painter().circle_stroke(c + at(&p.grade[z]), 4.0, Stroke::new(2.0, Color32::WHITE));
        let tag = Rect::from_min_size(pos2(r.left() - gap / 2.0 + 1.0, r.bottom() + 4.0), vec2(size + gap - 2.0, 24.0));
        let t = ui.interact(tag, ui.scope_id().with(("zone", z)), Sense::click());
        if t.clicked() {
            *zone = z;
        }
        let on = *zone == z;
        if on || t.hovered() {
            ui.painter().rect_filled(tag, 2.0, if on { BONE } else { CARD });
        }
        let text = if p.grade[z] != [0.0; 3] { format!("{name} •") } else { name.to_string() };
        ui.painter().text(tag.center(), Align2::CENTER_CENTER, text, FontId::proportional(11.0), if on { INK } else { TEXT2 });
        t.widget_info(|| egui::WidgetInfo::selected(egui::Role::RadioButton, true, on, name));
        t.on_hover_text(format!("Show the {} sliders below", name.to_lowercase()));
        let g = p.grade[z];
        resp.on_hover_text(format!("{name}: hue {:.0}°, saturation {:.0}\nDrag to tint, slowly with Shift. Double-click to clear", g[0], g[1]));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn curve_points_keep_their_order_and_never_crash() {
        let mut pts = vec![[0.0, 0.0], [1.0, 1.0]];
        assert_eq!(add_point(&mut pts, [0.5, 0.6]), 1);
        assert_eq!(add_point(&mut pts, [0.51, 0.9]), 1, "a click beside a point takes hold of it");
        assert_eq!(pts.len(), 3);
        move_point(&mut pts, 1, [2.0, 2.0]);
        assert!(pts[1][0] < 1.0 && pts[1][1] == 1.0);
        // The ends move in along the bottom, to set a black or white point.
        move_point(&mut pts, 0, [0.1, 0.0]);
        assert_eq!(pts[0], [0.1, 0.0]);
        // Points right beside each other, as an imported curve can have them.
        let mut pts = vec![[0.0, 0.0], [0.5, 0.5], [0.505, 0.6], [0.51, 0.7], [1.0, 1.0]];
        move_point(&mut pts, 2, [0.9, 0.2]);
        assert_eq!(pts[2], [0.505, 0.2]);
        for i in 0..5 {
            move_point(&mut pts, i, [0.0, 0.0]);
            assert!(pts.windows(2).all(|w| w[0][0] <= w[1][0]), "{pts:?}");
        }
    }
}
