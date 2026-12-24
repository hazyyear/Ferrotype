//! The photo on the canvas: zooming and panning, before and after, the strip of tool options above the photo, and
//! the keys that act on the photo itself.
use super::*;
use egui::{Key, Modifiers, PointerButton};

/// The levels Ctrl/Cmd + and - step through, in screen pixels per photo pixel (1 = 100%).
const LEVELS: [f32; 8] = [0.125, 0.25, 0.5, 1.0, 2.0, 4.0, 8.0, 16.0];
const MAX_ZOOM: f32 = 16.0;
/// Height of the tool options above the photo.
const STRIP_H: f32 = 38.0;

/// A picture on the canvas, in full-size pixels: the photo (`ow`×`oh`) at (`ox`, `oy`) inside its border.
#[derive(Clone, Copy, Debug)]
pub(super) struct Sheet {
    pub w: f32,
    pub h: f32,
    pub ox: f32,
    pub oy: f32,
    pub ow: f32,
    pub oh: f32,
}

/// Where a zoomed view looks: the photo point in the middle (as fractions of the photo) and the scale.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) struct Eye {
    pub center: [f32; 2],
    /// Screen pixels per photo pixel (1 = 100%).
    pub scale: f32,
    /// Keep the view filled, whatever the photo's or the window's shape: `scale` follows.
    pub fill: bool,
}

impl Eye {
    pub fn at(center: [f32; 2], scale: f32) -> Eye {
        Eye { center, scale, fill: false }
    }
}

impl Sheet {
    /// A picture without a border.
    pub fn plain(w: f32, h: f32) -> Sheet {
        Sheet { w, h, ox: 0.0, oy: 0.0, ow: w, oh: h }
    }

    /// The scale at which the whole sheet fits in `room` (points).
    pub fn fit(&self, room: Vec2, ppp: f32) -> f32 {
        (room.x * ppp / self.w).min(room.y * ppp / self.h).max(1e-4)
    }

    /// The scale at which the sheet covers `room`.
    pub fn fill(&self, room: Vec2, ppp: f32) -> f32 {
        (room.x * ppp / self.w).max(room.y * ppp / self.h).clamp(1e-4, MAX_ZOOM)
    }

    /// Where the sheet goes on screen for `eye`, and the eye's centre kept in reach: the sheet stays centred where it
    /// is smaller than `pane`, and its edges stop at the pane's. The top `inset` points of the pane are covered (by
    /// the tool options), so the photo can be pulled down from under them.
    pub fn place(&self, pane: Rect, inset: f32, eye: &Eye, ppp: f32) -> (Rect, [f32; 2]) {
        let s = eye.scale;
        let (vw, vh, top) = (pane.width() * ppp / s, pane.height() * ppp / s, inset * ppp / s);
        let keep = |c: f32, v: f32, size: f32, top: f32| if v - top >= size { (size - top) / 2.0 } else { c.clamp(v / 2.0 - top, size - v / 2.0) };
        let c = [keep(self.ox + eye.center[0] * self.ow, vw, self.w, 0.0), keep(self.oy + eye.center[1] * self.oh, vh, self.h, top)];
        let min = pane.center() - vec2(c[0], c[1]) * s / ppp;
        // The photo starts on a whole screen pixel: half a pixel off, a 100% view is blurred by the texture filter.
        let photo = min + vec2(self.ox, self.oy) * s / ppp;
        let snapped = pos2((photo.x * ppp).round() / ppp, (photo.y * ppp).round() / ppp);
        (Rect::from_min_size(min + (snapped - photo), vec2(self.w, self.h) * s / ppp), [(c[0] - self.ox) / self.ow, (c[1] - self.oy) / self.oh])
    }

    /// The photo point (as fractions) under a screen position, for a sheet shown at `r`.
    pub fn point(&self, r: Rect, at: Pos2) -> [f32; 2] {
        let uv = (at - r.min) / r.size();
        [(uv.x * self.w - self.ox) / self.ow, (uv.y * self.h - self.oy) / self.oh]
    }

    /// The photo without its border, for a sheet shown at `r`.
    pub fn photo(&self, r: Rect) -> Rect {
        let k = r.width() / self.w;
        Rect::from_min_size(r.min + vec2(self.ox, self.oy) * k, vec2(self.ow, self.oh) * k)
    }

    /// The eye that shows photo point `pt` at screen position `at` in `pane`, at `scale`.
    pub fn eye_on(&self, pane: Rect, pt: [f32; 2], at: Pos2, scale: f32, ppp: f32) -> Eye {
        let d = (at - pane.center()) * ppp / scale;
        Eye::at([pt[0] - d.x / self.ow, pt[1] - d.y / self.oh], scale)
    }

    /// The view after this frame's wheel, pinch and drag: `now` is the current one (None = the whole photo), shown
    /// at `r`. Zooming keeps the photo point under the pointer where it is; zoomed out to the whole photo it is
    /// None again.
    pub fn steer(&self, now: Option<Eye>, pane: Rect, r: Rect, fit: f32, g: &Gesture, drag: Vec2, ppp: f32) -> Option<Eye> {
        let mut eye = now;
        if g.zoom != 1.0
            && let Some(at) = g.at
        {
            let was = now.map_or(fit, |e| e.scale);
            let s = (was * g.zoom).clamp(fit.min(was), MAX_ZOOM);
            if s <= fit * 1.001 && g.zoom < 1.0 {
                return None;
            }
            eye = Some(self.eye_on(pane, self.point(r, at), at, s, ppp));
        }
        let pan = g.pan + drag;
        if pan != Vec2::ZERO
            && let Some(e) = &mut eye
        {
            e.center = [e.center[0] - pan.x * ppp / e.scale / self.ow, e.center[1] - pan.y * ppp / e.scale / self.oh];
        }
        eye
    }
}

/// The level above (or below) `scale`, stopping at the whole photo on the way: None is Fit. A photo smaller than the
/// view can still go down to 100%.
fn next_level(scale: f32, fit: f32, up: bool) -> Option<f32> {
    let other = LEVELS.iter().copied().filter(|l| if up { *l > scale * 1.01 } else { *l < scale * 0.99 && *l >= fit.min(1.0) * 0.999 });
    let next = if up { other.reduce(f32::min).unwrap_or(MAX_ZOOM) } else { other.reduce(f32::max).unwrap_or(fit) };
    let fit_between = if up { scale < fit * 0.99 && fit <= next } else { scale > fit * 1.01 && fit >= next };
    if fit_between || next == fit { None } else { Some(next) }
}

/// This frame's wheel, pinch and trackpad input over the canvas.
pub(super) struct Gesture {
    /// Zoom factor from pinching, or Ctrl/Cmd with the wheel.
    pub zoom: f32,
    /// Two fingers moving on a trackpad, in points.
    pub pan: Vec2,
    /// Notches of a mouse wheel, up is positive.
    pub wheel: f32,
    pub at: Option<Pos2>,
}

impl Gesture {
    pub fn read(ui: &Ui, area: Rect) -> Gesture {
        let mut g = Gesture { zoom: 1.0, pan: Vec2::ZERO, wheel: 0.0, at: None };
        // Not through a menu or dialog open over the photo.
        let Some(pos) = ui.input(|i| i.pointer.hover_pos()).filter(|p| area.contains(*p) && ui.ctx().layer_id_at(*p) == Some(ui.layer_id())) else { return g };
        g.at = Some(pos);
        ui.input(|i| {
            use egui::{MouseWheelSource, MouseWheelUnit};
            g.zoom = i.zoom_delta();
            for e in &i.events {
                if let egui::Event::MouseWheel { unit, delta, source, modifiers, .. } = e {
                    if modifiers.ctrl || modifiers.command {
                        continue; // already in zoom_delta
                    }
                    let wheel = match source {
                        MouseWheelSource::Wheel => true,
                        MouseWheelSource::Unknown => *unit != MouseWheelUnit::Point,
                        _ => false,
                    };
                    if wheel {
                        g.wheel += match unit { MouseWheelUnit::Point => delta.y / 40.0, MouseWheelUnit::Line => delta.y, MouseWheelUnit::Page => delta.y * 4.0 };
                    } else {
                        g.pan += if *unit == MouseWheelUnit::Point { *delta } else { *delta * 40.0 };
                    }
                }
            }
        });
        g
    }

    /// A mouse wheel zooms.
    pub fn wheel_zooms(mut self) -> Gesture {
        self.zoom *= 1.2f32.powf(self.wheel);
        self.wheel = 0.0;
        self
    }
}

/// What a zoomed window was rendered from.
#[derive(Clone, PartialEq)]
pub(super) struct SharpKey {
    /// The photo (`App::photo_gen`) and its source picture (the denoised one replaces it in place).
    photo: (usize, usize),
    p: Params,
    clip: [bool; 2],
    overlay: Option<usize>,
    proof: usize,
}

/// A window of the photo rendered at the size it is shown.
struct Sharp {
    tex: TextureHandle,
    key: SharpKey,
    /// x, y, w, h in output pixels, and the scale it was rendered at (at most 1).
    win: [u32; 4],
    scale: f32,
}

/// A zoomed window that finished rendering (or failed: no picture).
pub(super) struct SharpDone {
    before: bool,
    key: SharpKey,
    win: [u32; 4],
    scale: f32,
    took: f32,
    img: Option<ColorImage>,
}

/// The zoomed view: the preview scaled up straight away, then a sharp render of just the visible part of the
/// full-size photo.
pub(super) struct Zoom {
    pub eye: Eye,
    /// The sharp windows on screen: the photo as edited, and before.
    sharp: [Option<Sharp>; 2],
    /// A render is running in the background, and how long the last one took.
    busy: bool,
    took: f32,
    /// When the view last moved; the sharp render waits until it settles.
    moved: f64,
}

impl Zoom {
    pub fn new(eye: Eye) -> Zoom {
        Zoom { eye, sharp: [None, None], busy: false, took: 0.0, moved: 0.0 }
    }

    /// The sharp windows are out of date in a way their key can't tell (another printer profile).
    pub fn stale(&mut self) {
        self.sharp = [None, None];
    }
}

/// The selected mask in red, as Lightroom's overlay, and clipping marks (highlights red, shadows blue) on a render of
/// the photo alone. None when there is nothing to draw. `full` and `off`: the whole output's size and where `out`
/// sits in it.
pub(super) fn marked(out: &Rgb32FImage, shown: &Params, overlay: Option<usize>, clip: [bool; 2], full: (u32, u32), off: (usize, usize)) -> Option<Rgb32FImage> {
    let mask = overlay.and_then(|i| shown.masks.get(i));
    if mask.is_none() && clip == [false; 2] {
        return None;
    }
    let mut img = out.clone();
    if let Some(m) = mask {
        let wts = develop::mask_weights(m, shown, out, full, off);
        img.par_chunks_mut(3).zip(wts.par_iter()).for_each(|(px, wt)| {
            let a = wt * 0.5;
            for (k, red) in [0.95, 0.15, 0.15].into_iter().enumerate() {
                px[k] = px[k] * (1.0 - a) + red * a;
            }
        });
    }
    if clip != [false; 2] {
        img.par_chunks_mut(3).for_each(|p| {
            if clip[1] && p.iter().any(|v| *v >= CLIP_HI) {
                p.copy_from_slice(&[1.0, 0.16, 0.16]);
            } else if clip[0] && p.iter().all(|v| *v < CLIP_LO) {
                p.copy_from_slice(&[0.16, 0.35, 1.0]);
            }
        });
    }
    Some(img)
}

/// A pixel with any channel here is a clipped highlight, one with every channel below `CLIP_LO` a clipped shadow.
const CLIP_HI: f32 = 254.5 / 255.0;
const CLIP_LO: f32 = 0.5 / 255.0;

/// The share of a render's pixels that are clipped: shadows, highlights.
pub(super) fn clipped_share(out: &Rgb32FImage) -> [f32; 2] {
    let n = out.par_chunks(3 * 4096).map(|c| {
        let mut n = [0u32; 2];
        for p in c.chunks_exact(3) {
            n[1] += (p[0] >= CLIP_HI || p[1] >= CLIP_HI || p[2] >= CLIP_HI) as u32;
            n[0] += (p[0] < CLIP_LO && p[1] < CLIP_LO && p[2] < CLIP_LO) as u32;
        }
        n
    }).reduce(|| [0; 2], |a, b| [a[0] + b[0], a[1] + b[1]]);
    n.map(|n| n as f32 / (out.len() / 3).max(1) as f32)
}

/// The paper or printer proof on the finished picture (`drawn`, or `out` when nothing has been drawn on it yet).
/// `proof` past the papers: the printer profile (+1), with the gamut warning (+2).
pub(super) fn proofed(drawn: &mut Option<Rgb32FImage>, out: &Rgb32FImage, proof: usize, printer: Option<Arc<crate::colour::Proof>>) {
    let papers = crate::output::PROOF_PAPERS.len();
    if let Some(pr) = printer.filter(|_| proof > papers) {
        let img = drawn.get_or_insert_with(|| out.clone());
        // Through the printer profile; the gamut warning marks what the print can't hold in grey-blue.
        let off = (proof == papers + 2).then(|| pr.out_of_gamut(img));
        pr.apply(img);
        if let Some(off) = off {
            img.par_chunks_mut(3).zip(off.par_iter()).for_each(|(p, o)| {
                if *o {
                    p.copy_from_slice(&[0.45, 0.55, 0.75]);
                }
            });
        }
    } else if proof > 0 && proof <= papers {
        crate::output::proof(drawn.get_or_insert_with(|| out.clone()), proof - 1);
    }
}

/// A drag of the crop's edge or corner. `c` is the crop as (left, top, right, bottom) fractions of the frame, `h` the
/// handle (-1 left or top, 1 right or bottom, 0 neither), `to` the pointer as a fraction, and `ratio` the width of
/// a crop as high as it is wide in those fractions, when the shape is fixed. A corner keeps the opposite corner
/// where it is; an edge keeps the opposite edge, and grows evenly to both sides when the shape is fixed.
pub(super) fn drag_crop(c: [f32; 4], h: (i8, i8), to: [f32; 2], ratio: Option<f32>) -> [f32; 4] {
    const MIN: f32 = 0.05;
    let [mut x0, mut y0, mut x1, mut y1] = c;
    match h.0 { -1 => x0 = to[0].clamp(0.0, x1 - MIN), 1 => x1 = to[0].clamp(x0 + MIN, 1.0), _ => {} }
    match h.1 { -1 => y0 = to[1].clamp(0.0, y1 - MIN), 1 => y1 = to[1].clamp(y0 + MIN, 1.0), _ => {} }
    let Some(k) = ratio else { return [x0, y0, x1, y1] };
    // How far each side may grow from what stays put.
    let (cx, cy) = ((c[0] + c[2]) / 2.0, (c[1] + c[3]) / 2.0);
    let room = |h: i8, lo: f32, hi: f32, mid: f32| match h { -1 => hi, 1 => 1.0 - lo, _ => 2.0 * mid.min(1.0 - mid) };
    let (rw, rh) = (room(h.0, x0, x1, cx), room(h.1, y0, y1, cy));
    let (w, ht) = (x1 - x0, y1 - y0);
    // The bigger pull wins, so the frame follows the pointer whichever way it goes.
    let w = match h { (0, _) => ht * k, (_, 0) => w, _ => w.max(ht * k) };
    let w = w.max(MIN).max(MIN * k).min(rw).min(rh * k);
    let ht = w / k;
    match h.0 { -1 => x0 = x1 - w, 1 => x1 = x0 + w, _ => (x0, x1) = (cx - w / 2.0, cx + w / 2.0) }
    match h.1 { -1 => y0 = y1 - ht, 1 => y1 = y0 + ht, _ => (y0, y1) = (cy - ht / 2.0, cy + ht / 2.0) }
    [x0, y0, x1, y1]
}

/// The two settings put every point of the photo in the same place.
fn same_place(a: &Params, b: &Params) -> bool {
    let key = |p: &Params| (p.crop, p.rot90, p.flip_h, [p.t_vert, p.t_hor, p.t_rot, p.t_scale], [p.o_dist, p.lens_focal, p.lens_crop, p.lens_dist]);
    key(a) == key(b) && a.lens == b.lens
}

/// The angle (degrees, clockwise on screen) from `a` to `b` as seen from `c`, the short way round.
pub(super) fn turn_between(c: Pos2, a: Pos2, b: Pos2) -> f32 {
    let (a, b) = (a - c, b - c);
    (a.x * b.y - a.y * b.x).atan2(a.x * b.x + a.y * b.y).to_degrees()
}

/// A small dark label on the photo, at its top left (or top right) corner.
pub(super) fn badge(p: &egui::Painter, corner: Pos2, right: bool, text: &str) {
    let g = p.layout_no_wrap(text.into(), FontId::new(11.0, semi()), TEXT);
    let size = g.size() + vec2(16.0, 6.0);
    let min = corner + vec2(if right { -10.0 - size.x } else { 10.0 }, 10.0);
    let b = Rect::from_min_size(min, size);
    p.rect_filled(b, 4.0, Color32::from_rgba_unmultiplied(20, 20, 22, 215));
    p.galley(b.min + vec2(8.0, 3.0), g, TEXT);
}

impl App {
    // ---------- zoom ----------

    /// The picture on the canvas, sized from the render on screen, so it always belongs to what is drawn.
    fn sheet(&self) -> Option<Sheet> {
        let ph = self.photo.as_ref()?;
        let [cw, ch, ox, oy, ..] = self.view_map;
        let [pw, phh] = self.photo_wh;
        if pw < 1.0 || phh < 1.0 {
            return None;
        }
        let (ow, oh) = if self.darkroom_view() > 0 {
            (pw / self.tex_scale, phh / self.tex_scale)
        } else {
            let (w, h) = develop::output_size(ph.full.width(), ph.full.height(), self.rendered.as_ref().map_or(&self.params, |k| &k.0));
            (w as f32, h as f32)
        };
        let (kx, ky) = (ow / pw, oh / phh);
        Some(Sheet { w: cw * kx, h: ch * ky, ox: ox * kx, oy: oy * ky, ow, oh })
    }

    /// The photo point under the pointer, if it is over the photo: where Z and double-click zoom in.
    fn pointer_point(&self, ctx: &egui::Context) -> Option<[f32; 2]> {
        let p = ctx.input(|i| i.pointer.hover_pos())?;
        let (r, clip) = self.canvas_at;
        let f = self.sheet()?.point(r, p);
        (clip.contains(p) && f.iter().all(|v| (0.0..=1.0).contains(v))).then_some(f)
    }

    /// Look at the photo through `eye` (None: the whole photo). The tools stay on, except Crop and the chart, which
    /// need the whole frame.
    fn set_eye(&mut self, eye: Option<Eye>) {
        if self.module == Module::Cull {
            self.cull.eye = eye;
            return;
        }
        if self.photo.is_none() {
            return;
        }
        if eye.is_some() && matches!(self.tool, Tool::Crop | Tool::Chart) {
            self.tool = Tool::None;
        }
        match (&mut self.zoom, eye) {
            (Some(z), Some(e)) => z.eye = e,
            (z, e) => *z = e.map(Zoom::new),
        }
    }

    /// Where the zoomed view looks, in Cull or on the canvas. None: the whole photo shows.
    fn eye(&self) -> Option<Eye> {
        if self.module == Module::Cull { self.cull.eye } else { self.zoom.as_ref().map(|z| z.eye) }
    }

    /// Switch between the whole photo and 100% with `center` in the middle.
    pub(super) fn toggle_zoom(&mut self, center: [f32; 2]) {
        self.set_eye(if self.eye().is_some() { None } else { Some(Eye::at(center, 1.0)) });
    }

    /// The middle of the view, or of the photo when all of it shows.
    fn view_center(&self) -> [f32; 2] {
        self.eye().map_or([0.5, 0.5], |e| e.center)
    }

    pub(super) fn zoom_fit(&mut self) {
        self.set_eye(None);
    }

    pub(super) fn zoom_fill(&mut self) {
        let c = self.view_center();
        self.set_eye(Some(Eye { center: c, scale: self.canvas_fit, fill: true }));
    }

    /// Zoom to `scale` screen pixels per photo pixel (1 = 100%).
    pub(super) fn zoom_to(&mut self, scale: f32) {
        self.set_eye(Some(Eye::at(self.view_center(), scale)));
    }

    /// The next zoom level up or down.
    pub(super) fn zoom_step(&mut self, up: bool) {
        let now = self.eye().map_or(self.canvas_fit, |e| e.scale);
        match next_level(now, self.canvas_fit, up) {
            Some(s) => self.zoom_to(s),
            None => self.zoom_fit(),
        }
    }

    /// The zoom level, shown and picked in the toolbar. `short` leaves out the words Fit and Fill.
    pub(super) fn zoom_menu(&mut self, ui: &mut Ui, short: bool) {
        let pct = |s: f32| format!("{:.0}%", s * 100.0);
        let on = self.eye();
        let label = match &on {
            None if short => pct(self.canvas_fit),
            None => format!("Fit {}", pct(self.canvas_fit)),
            Some(e) if e.fill && !short => format!("Fill {}", pct(e.scale)),
            Some(e) => pct(e.scale),
        };
        egui::ComboBox::from_id_salt("zoom").width(if short { 54.0 } else { 78.0 }).height(400.0).selected_text(label).show_ui(ui, |ui| {
            ui.set_min_width(120.0);
            if picked(ui, on.is_none(), "Fit").clicked() {
                self.zoom_fit();
            }
            if picked(ui, on.is_some_and(|e| e.fill), "Fill").clicked() {
                self.zoom_fill();
            }
            for s in [0.25, 0.5, 1.0, 2.0, 4.0] {
                if picked(ui, on.is_some_and(|e| !e.fill && (e.scale - s).abs() < 0.005), pct(s)).clicked() {
                    self.zoom_to(s);
                }
            }
        }).response.on_hover_text("Zoom. The mouse wheel or a pinch zooms at the pointer; Ctrl/Cmd with + and - steps, Ctrl/Cmd+0 fits the photo, and Z or a double-click switches to 100%. Drag to move around, or hold Space and drag while a tool is on");
    }

    // ---------- keys ----------

    fn dialog_open(&self) -> bool {
        self.export_dialog.is_some() || self.keys_open || self.settings_open || self.paste_dlg.is_some() || self.rename_dlg.is_some() || self.import_dlg.is_some() || self.geo_dlg.is_some()
    }

    /// The key for action `id`, and whether Shift goes with it. Not to be compared as text: the arrows are saved under
    /// another name than egui gives them.
    pub(super) fn key_of(&self, id: &str) -> Option<(Key, bool)> {
        let combo = self.keymap.key(id);
        let name = combo.strip_prefix("Shift+");
        Some((Key::from_name(name.unwrap_or(combo))?, name.is_some()))
    }

    /// True when the key for action `id` was pressed; the press is used up.
    pub(super) fn take_key(&self, ctx: &egui::Context, id: &str) -> bool {
        let Some(want) = self.key_of(id) else { return false };
        ctx.input_mut(|i| {
            let n = i.events.len();
            i.events.retain(|e| !matches!(e, egui::Event::Key { key, pressed: true, modifiers: m, .. } if !m.command && !m.alt && (*key, m.shift) == want));
            i.events.len() < n
        })
    }

    /// Ctrl/Cmd with + and - (a level in or out), 0 (the whole photo) and 1 (100%).
    pub(super) fn zoom_keys(&mut self, ctx: &egui::Context) {
        let take = |k: Key| ctx.input_mut(|i| i.consume_key(Modifiers::COMMAND, k));
        if take(Key::Plus) || take(Key::Equals) {
            self.zoom_step(true);
        }
        if take(Key::Minus) {
            self.zoom_step(false);
        }
        if take(Key::Num0) {
            self.zoom_fit();
        }
        if take(Key::Num1) {
            self.zoom_to(1.0);
        }
    }

    /// Keys that act on the photo itself or on the culling view, before the general shortcuts see them.
    pub(super) fn canvas_keys(&mut self, ctx: &egui::Context) {
        if self.module != Module::Cull {
            self.cull.leave();
        }
        if self.binding.is_some() || ctx.egui_wants_keyboard_input() || self.dialog_open() {
            return;
        }
        let take = |k: Key| ctx.input_mut(|i| i.consume_key(Modifiers::NONE, k));
        if self.module == Module::Cull {
            self.cull_keys(ctx);
            return;
        }
        let capture = self.module == Module::Scan && self.scan.page == 1;
        if !matches!(self.module, Module::Develop | Module::Negative) && !capture {
            return;
        }
        if self.photo.is_some() && self.darkroom_view() == 0 {
            self.zoom_keys(ctx);
            if self.take_key(ctx, "zoom") {
                // At the pointer, so what you point at is what you see at 100%.
                let c = self.pointer_point(ctx).unwrap_or([0.5, 0.5]);
                self.toggle_zoom(c);
            }
        }
        // The arrows change photo while zoomed in too, so a detail can be checked from frame to frame.
        if self.zoom.is_some() && self.tool == Tool::None && self.pointer_over_canvas(ctx) {
            for (id, d) in [("next", 1), ("prev", -1)] {
                if self.take_key(ctx, id) {
                    self.step(ctx, d);
                }
            }
        }
        if self.module != Module::Develop {
            return;
        }
        if self.brushing() {
            // As in Lightroom, [ and ] size the brush while one is in hand (they turn the photo otherwise).
            if take(Key::OpenBracket) {
                self.size_brush(1.0 / 1.15);
            }
            if take(Key::CloseBracket) {
                self.size_brush(1.15);
            }
        }
        if matches!(self.tool, Tool::Heal | Tool::Mask) && (take(Key::Delete) || take(Key::Backspace)) {
            self.delete_mark();
        }
        for (id, t) in [("crop", Tool::Crop), ("heal", Tool::Heal), ("gradient", Tool::Mask), ("brush", Tool::Mask), ("target", Tool::Target)] {
            if self.take_key(ctx, id) {
                if t == Tool::Mask {
                    let draw = if id == "brush" { Draw::Brush } else { Draw::Linear };
                    let switch = self.tool == Tool::Mask && self.mask_ui.draw != draw;
                    self.mask_ui.draw = draw;
                    if switch {
                        continue; // from one kind of mask to the other, the tool stays on
                    }
                }
                self.use_tool(t);
            }
        }
        if self.take_key(ctx, "wb") {
            let on = !self.picking_wb;
            self.set_tool(Tool::None);
            self.picking_wb = on;
        }
        // Esc leaves a crop as it was; Enter (in `shortcuts`) keeps it.
        if self.tool == Tool::Crop && !self.picking_wb && take(Key::Escape) {
            if self.straighten || self.guided {
                (self.straighten, self.guided, self.straighten_line) = (false, false, None);
            } else {
                self.cancel_crop();
            }
        }
    }

    // ---------- tools ----------

    /// Turn a tool on, or off when it is on already.
    pub(super) fn use_tool(&mut self, t: Tool) {
        self.set_tool(if self.tool == t { Tool::None } else { t });
    }

    /// Put `t` in hand and open the section of the panel that goes with it.
    pub(super) fn set_tool(&mut self, t: Tool) {
        self.tool = t;
        self.view = View::After;
        (self.picking_wb, self.picking_base, self.picking_greys) = (false, false, false);
        match t {
            Tool::Crop => self.open[6] = true,
            Tool::Heal => self.open[10] = true,
            Tool::Mask => self.open[11] = true,
            Tool::Target => self.open[if self.target_mode == 0 { 1 } else { 2 }] = true,
            Tool::None | Tool::Sample | Tool::Chart => {}
        }
    }

    /// A tool with a round brush is in hand.
    fn brushing(&self) -> bool {
        self.module != Module::Negative && (self.tool == Tool::Heal || (self.tool == Tool::Mask && self.mask_ui.draw == Draw::Brush && !self.mask_ui.pick))
    }

    /// Make the brush larger or smaller. Over the selected healing spot, the spot changes with it.
    fn size_brush(&mut self, k: f32) {
        if self.tool == Tool::Mask {
            self.mask_ui.size = (self.mask_ui.size * k).clamp(0.2, 20.0);
            return;
        }
        self.spot_size = (self.spot_size * k).clamp(0.1, 10.0);
        if self.spot_over.is_some() && self.spot_over == self.spot_sel
            && let Some(s) = self.spot_sel.and_then(|i| self.params.spots.get_mut(i))
        {
            s.r = (s.r * k).clamp(0.001, 0.2);
        }
    }

    /// Delete the selected healing spot, or the mask shape last touched.
    pub(super) fn delete_mark(&mut self) {
        match self.tool {
            Tool::Heal => {
                if let Some(i) = self.spot_sel.take().filter(|i| *i < self.params.spots.len()) {
                    self.params.spots.remove(i);
                }
            }
            Tool::Mask => self.delete_mask_shape(),
            _ => {}
        }
    }

    /// Put the crop, angle and turns back as they were when the Crop tool was picked, and leave it.
    pub(super) fn cancel_crop(&mut self) {
        if let Some((photo, was)) = self.crop_was.take()
            && photo == self.photo_gen
        {
            // Quarter turns carry the healing spots and masks along, so they are taken back the same way.
            for _ in 0..(self.params.rot90 + 4 - was.rot90) % 4 {
                self.params.rotate(self.params.flip_h);
            }
            let p = &mut self.params;
            (p.crop, p.t_rot, p.t_vert, p.t_hor, p.t_scale, p.flip_h) = (was.crop, was.t_rot, was.t_vert, was.t_hor, was.t_scale, was.flip_h);
        }
        self.guides.clear();
        self.tool = Tool::None;
    }

    /// The options of the tool in hand, above the photo: what it draws, its size, and how to finish.
    fn tool_strip(&mut self, ui: &mut Ui) {
        let wide = ui.available_width() > 620.0;
        let hint = |ui: &mut Ui, t: &str| ui.add(egui::Label::new(RichText::new(t).size(12.0).color(TEXT2)).truncate());
        let (mut done, mut cancel) = (false, false);
        ui.horizontal_centered(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            // The way out sits at the right whatever the tool, and keeps its room in a small window.
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                done = primary(ui, "Done", true).on_hover_text(if self.tool == Tool::Crop { "Keep this crop (Enter, or double-click the photo)" } else { "Put the tool away (Esc)" }).clicked();
                if self.tool == Tool::Crop {
                    cancel = ghost(ui, "Cancel", false).on_hover_text("Put the crop back as it was (Esc)").clicked();
                }
                ui.with_layout(Layout::left_to_right(Align::Center), |ui| match self.tool {
                    Tool::Crop => {
                        let mut a = self.crop_aspect;
                        egui::ComboBox::from_id_salt("strip_ratio").width(70.0).selected_text(ASPECTS[a].0).show_ui(ui, |ui| {
                            for (i, (name, _)) in ASPECTS.iter().enumerate() {
                                pick(ui, &mut a, i, *name);
                            }
                        }).response.on_hover_text("The crop's shape. With Free, hold Shift to keep the shape it has");
                        let turned = ui.add_enabled(self.crop_aspect > 1 || self.crop_aspect == 0, egui::Button::new("Turn").min_size(vec2(0.0, 24.0))).on_hover_text("Turn the crop between landscape and portrait (Shift+X)").clicked();
                        if a != self.crop_aspect {
                            self.crop_aspect = a;
                            if let Some(k) = self.crop_ratio() {
                                self.set_crop_aspect(k);
                            }
                        }
                        if turned {
                            self.turn_crop();
                        }
                        if ghost(ui, "Straighten", self.straighten).on_hover_text("Drag along a horizon, or an edge that should be upright, and the photo turns to match").clicked() {
                            self.straighten = !self.straighten;
                            self.guided = false;
                        }
                        let (w, h) = self.crop_size();
                        hint(ui, &if self.straighten { "Drag along something that should be level or upright".to_string() } else if wide { format!("{w} × {h} px · {:+.1}°. Drag outside the frame to turn the photo", self.params.t_rot) } else { format!("{w} × {h}") });
                    }
                    Tool::Heal => {
                        let names = ["Heal", "Clone", "Fill", "Red eye", "Avoid"];
                        egui::ComboBox::from_id_salt("strip_heal").width(76.0).selected_text(names[self.heal_mode.min(4)]).show_ui(ui, |ui| {
                            for (i, n) in names.iter().enumerate() {
                                pick(ui, &mut self.heal_mode, i, *n);
                            }
                        }).response.on_hover_text("What a new spot does. Heal and Clone copy from the thin circle, Fill rebuilds the area, and Avoid keeps Fill from copying there");
                        ui.label(RichText::new("Size").size(12.0).color(LABEL));
                        plain_slider(ui, &mut self.spot_size, 0.1, 10.0, 90.0).on_hover_text("The brush's size. The mouse wheel, or [ and ], change it too");
                        if ghost(ui, "Marks", !self.marks_hidden).on_hover_text("Show the circles around healed spots").clicked() {
                            self.marks_hidden = !self.marks_hidden;
                        }
                        if wide {
                            hint(ui, if self.spot_sel.is_some() { "Drag a circle to move it, its edge to resize it. Delete removes it" } else { "Click a spot, or paint over a larger one" });
                        }
                    }
                    Tool::Mask => {
                        let names = [(Draw::Linear, "Linear"), (Draw::Radial, "Radial"), (Draw::Brush, "Brush")];
                        let mut i = names.iter().position(|n| n.0 == self.mask_ui.draw).unwrap_or(0);
                        egui::ComboBox::from_id_salt("strip_mask").width(72.0).selected_text(names[i].1).show_ui(ui, |ui| {
                            for (k, n) in names.iter().enumerate() {
                                pick(ui, &mut i, k, n.1);
                            }
                        }).response.on_hover_text("What dragging on the photo draws");
                        self.mask_ui.draw = names[i].0;
                        if self.mask_ui.draw == Draw::Brush {
                            ui.label(RichText::new("Size").size(12.0).color(LABEL));
                            plain_slider(ui, &mut self.mask_ui.size, 0.2, 20.0, 90.0).on_hover_text("The brush's size. The mouse wheel, or [ and ], change it too");
                            if ghost(ui, "Erase", self.mask_ui.erase).on_hover_text("Paint the mask away. Holding Alt does the same").clicked() {
                                self.mask_ui.erase = !self.mask_ui.erase;
                            }
                        }
                        if ghost(ui, "Overlay", self.mask_ui.overlay).on_hover_text("Show the mask in red").clicked() {
                            self.mask_ui.overlay = !self.mask_ui.overlay;
                        }
                        if wide {
                            hint(ui, if self.mask_ui.pick { "Click the colour to mask" } else if self.mask_ui.draw == Draw::Brush { "Paint on the photo. Hold Alt to erase" } else { "Drag on the photo to draw, or drag a handle. Delete removes the shape" });
                        }
                    }
                    Tool::Target => {
                        let was = self.target_mode;
                        segmented(ui, &mut self.target_mode, &["Curve", "Hue", "Sat", "Lum"]);
                        if self.target_mode != was {
                            self.open[if self.target_mode == 0 { 1 } else { 2 }] = true;
                            if self.target_mode > 0 {
                                self.mixer_tab = self.target_mode - 1;
                            }
                        }
                        hint(ui, "Drag up or down on a tone or colour");
                    }
                    Tool::Sample => {
                        if ui.add_enabled(!self.samples.is_empty(), egui::Button::new("Clear all").min_size(vec2(0.0, 24.0))).on_disabled_hover_text("No pins yet").clicked() {
                            self.samples.clear();
                        }
                        hint(ui, "Click to pin a colour readout, up to 8. They show under the histogram");
                    }
                    Tool::Chart => {
                        hint(ui, "Drag the four corners onto the chart, then build the profile in the panel");
                    }
                    Tool::None => {}
                });
            });
        });
        if cancel {
            self.cancel_crop();
        } else if done {
            self.tool = Tool::None;
        }
    }

    /// The size the crop gives, in pixels.
    fn crop_size(&self) -> (u32, u32) {
        self.photo.as_ref().map_or((0, 0), |ph| develop::output_size(ph.full.width(), ph.full.height(), &self.params))
    }

    /// Turn the crop between landscape and portrait: the fixed ratio, or the frame itself when it is free.
    pub(super) fn turn_crop(&mut self) {
        self.crop_portrait = !self.crop_portrait;
        if let Some(a) = self.crop_ratio() {
            self.set_crop_aspect(a);
            return;
        }
        // Free: turn the frame itself, keeping its centre.
        let [l, t, r, b] = self.params.crop;
        let (cx, cy, w, h) = ((l + 1.0 - r) / 2.0, (t + 1.0 - b) / 2.0, 1.0 - l - r, 1.0 - t - b);
        let fa = self.photo.as_ref().map_or(1.5, |ph| { let (w, h) = develop::oriented(ph.preview.width(), ph.preview.height(), &self.params); w as f32 / h as f32 });
        let (nw, nh) = ((h / fa).min(1.0), (w * fa).min(1.0));
        let (cx, cy) = (cx.clamp(nw / 2.0, 1.0 - nw / 2.0), cy.clamp(nh / 2.0, 1.0 - nh / 2.0));
        self.params.crop = [cx - nw / 2.0, cy - nh / 2.0, 1.0 - cx - nw / 2.0, 1.0 - cy - nh / 2.0];
    }

    // ---------- the photo ----------

    /// Settings as a render sees them: without the rating, keywords and other notes, so changing those doesn't render
    /// the zoomed view again, and without the border, which is around the photo.
    fn picture_params(p: &Params) -> Params {
        Params { rating: 0, flag: 0, label: 0, snapshots: vec![], keywords: vec![], title: String::new(), caption: String::new(), gps: None, border: Default::default(), ..p.clone() }
    }

    /// The photo before its edits, but framed as it is now (crop, turn, lens, border), so before and after line up.
    /// In Negative, the scan before it was converted.
    fn before_params(&self) -> Params {
        let start = self.current.as_deref().map_or_else(Params::default, Params::for_file);
        let mut p = self.params.with_look_of(&start);
        p.spots.clear();
        if self.module == Module::Negative {
            p.neg.enabled = false;
        }
        Params { border: self.params.border.clone(), ..Self::picture_params(&p) }
    }

    /// The preview of the photo before its edits. Framing that differs from the file's is rendered off the UI thread;
    /// until that lands there is none.
    fn before_view(&mut self, ctx: &egui::Context) -> Option<TextureHandle> {
        let ph = self.photo.as_ref()?;
        let bp = self.before_params();
        if bp.crop == [0.0; 4] && bp.rot90 % 4 == 0 && develop::Mapper::is_identity(&bp) && bp.border == Default::default() && !bp.neg.enabled && bp.ir_clean == 0.0 {
            return self.before_tex.clone();
        }
        let key = (self.photo_gen, bp);
        if let Some((k, t)) = &self.wipe_tex
            && *k == key
        {
            return Some(t.clone());
        }
        if !self.before_busy {
            self.before_busy = true;
            let (src, full_w, key, tx, ctx2) = (ph.preview.clone(), ph.full.width(), key.clone(), self.tx.clone(), ctx.clone());
            std::thread::spawn(move || {
                let img = caught(|| {
                    let p = &key.1;
                    let out = develop::render(&src, &Params { border: Default::default(), ..p.clone() }, src.width() as f32 / full_w as f32);
                    Ok(to_color_image(&develop::add_border(out, &p.border)))
                });
                let _ = tx.send(Msg::Framed(key, img.ok()));
                ctx2.request_repaint();
            });
        }
        // The last one of this photo stands in while a new framing renders.
        self.wipe_tex.as_ref().filter(|(k, _)| k.0 == key.0).map(|(_, t)| t.clone())
    }

    pub(super) fn before_rendered(&mut self, ctx: &egui::Context, key: (usize, Params), img: Option<ColorImage>) {
        self.before_busy = false;
        if let Some(img) = img.filter(|_| key.0 == self.photo_gen) {
            self.wipe_tex = Some((key, ctx.load_texture("before framed", img, TextureOptions::LINEAR)));
        }
    }

    /// Draw the photo (or what it was before) at `r`, inside `clip`: the preview at once, and on top the sharp render
    /// of the part of it in `pane` when zoomed in past the preview's own size.
    fn paint_photo(&mut self, ui: &Ui, before: bool, sheet: &Sheet, r: Rect, pane: Rect, clip: Rect) {
        let under = if before { self.before_view(ui.ctx()) } else { self.tex.clone() };
        let whole = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
        let painter = ui.painter_at(clip);
        if let Some(t) = under.or_else(|| self.tex.clone()) {
            painter.image(t.id(), r, whole, Color32::WHITE);
        }
        let (Some(ph), Some(z)) = (&self.photo, &self.zoom) else { return };
        let scale = z.eye.scale;
        let preview_scale = ph.preview.width() as f32 / ph.full.width() as f32;
        if scale <= preview_scale * 1.05 {
            return;
        }
        let overlay = (!before && self.tool == Tool::Mask && self.mask_ui.overlay && self.mask_ui.sel < self.params.masks.len()).then_some(self.mask_ui.sel);
        let p = Params { border: Default::default(), ..if before { self.before_params() } else { Self::picture_params(&self.params) } };
        let key = SharpKey { photo: (self.photo_gen, Arc::as_ptr(&ph.full) as usize), p, clip: if before { [false; 2] } else { self.clip_shown() }, overlay, proof: if before { 0 } else { self.proof } };
        // The whole picture's pixels that show, and where they go.
        let photo = sheet.photo(r);
        let k = scale / ui.ctx().pixels_per_point();
        let vis = photo.intersect(pane);
        if vis.width() <= 0.0 || vis.height() <= 0.0 {
            return;
        }
        let (x0, y0) = (((vis.min.x - photo.min.x) / k).floor().max(0.0), ((vis.min.y - photo.min.y) / k).floor().max(0.0));
        let (x1, y1) = (((vis.max.x - photo.min.x) / k).ceil().min(sheet.ow), ((vis.max.y - photo.min.y) / k).ceil().min(sheet.oh));
        let win = [x0 as u32, y0 as u32, (x1 - x0).max(1.0) as u32, (y1 - y0).max(1.0) as u32];
        let rscale = scale.min(1.0);
        let shown = z.sharp[before as usize].as_ref();
        if let Some(s) = shown {
            // One made a moment ago stands in while the next renders, as long as the photo hasn't moved under it
            // and the next one is quick: otherwise a slider would show nothing until it was let go.
            let same_place = s.key.photo == key.photo && same_place(&s.key.p, &key.p);
            if s.key == key || (same_place && z.took < 0.25) {
                let at = |x: u32, y: u32| photo.min + vec2(x as f32, y as f32) * k;
                painter.image(s.tex.id(), Rect::from_min_max(at(s.win[0], s.win[1]), at(s.win[0] + s.win[2], s.win[1] + s.win[3])), whole, Color32::WHITE);
            }
        }
        let covers = |s: &Sharp| s.key == key && s.scale == rscale && s.win[0] <= win[0] && s.win[1] <= win[1] && s.win[0] + s.win[2] >= win[0] + win[2] && s.win[1] + s.win[3] >= win[1] + win[3];
        if z.busy || shown.is_some_and(covers) {
            return;
        }
        let wait = 0.08 - (ui.input(|i| i.time) - z.moved);
        if wait > 0.0 {
            ui.ctx().request_repaint_after(std::time::Duration::from_secs_f64(wait + 0.01));
            return;
        }
        let (full, tx, ctx) = (ph.full.clone(), self.tx.clone(), ui.ctx().clone());
        let analyse = (key.p.neg.enabled && key.p.neg.levels.is_none()).then(|| ph.preview.clone());
        let (cache, printer) = (self.caches[2].clone(), self.printer.clone());
        if let Some(z) = &mut self.zoom {
            z.busy = true;
        }
        std::thread::spawn(move || {
            let t0 = std::time::Instant::now();
            let img = caught(|| {
                let mut p = key.p.clone();
                if let Some(pv) = analyse {
                    // A window can't be analysed on its own: use the whole frame's film base and levels.
                    let (b, l) = negative::analyse(&develop::geometry(&pv, &p), &p.neg);
                    (p.neg.base, p.neg.levels) = (Some(b), Some(l));
                }
                let whole = develop::output_size(full.width(), full.height(), &p);
                let finish = |out: &Rgb32FImage| {
                    let mut drawn = marked(out, &p, key.overlay, key.clip, whole, (win[0] as usize, win[1] as usize));
                    proofed(&mut drawn, out, key.proof, printer.clone());
                    let img = drawn.as_ref().unwrap_or(out);
                    if rscale < 1.0 { to_color_image(&load::fit(img, ((win[2].max(win[3]) as f32 * rscale).ceil() as u32).max(1))) } else { to_color_image(img) }
                };
                Ok(if before {
                    finish(&develop::render_window(&full, &p, 1.0, Some(win)))
                } else {
                    // The same window again (a setting changed while zoomed in) starts from the stages it kept.
                    let mut cache = cache.lock().unwrap_or_else(|e| e.into_inner());
                    finish(develop::render_cached(&full, &p, 1.0, Some(win), &mut cache))
                })
            });
            if img.is_err() {
                // The stage cache may be half written.
                *cache.lock().unwrap_or_else(|e| e.into_inner()) = Default::default();
            }
            let _ = tx.send(Msg::Zoomed(Box::new(SharpDone { before, key, win, scale: rscale, took: t0.elapsed().as_secs_f32(), img: img.ok() })));
            ctx.request_repaint();
        });
    }

    /// A zoomed window finished rendering.
    pub(super) fn zoom_rendered(&mut self, ctx: &egui::Context, d: SharpDone) {
        let Some(z) = self.zoom.as_mut().filter(|_| d.key.photo.0 == self.photo_gen) else { return };
        z.busy = false;
        z.took = d.took;
        let Some(img) = d.img else {
            self.status = "This part of the photo could not be drawn at full size".into();
            z.moved = f64::MAX; // not again until the view moves
            return;
        };
        // Pixels stay crisp when magnified; smooth when shown at or below their size.
        let filter = if d.scale >= 1.0 && z.eye.scale > 1.5 { TextureOptions::NEAREST } else { TextureOptions::LINEAR };
        let slot = &mut z.sharp[d.before as usize];
        let tex = match slot.take() {
            Some(mut s) => {
                s.tex.set(img, filter);
                s.tex
            }
            None => ctx.load_texture("zoom", img, filter),
        };
        *slot = Some(Sharp { tex, key: d.key, win: d.win, scale: d.scale });
    }

    /// Which clipping marks show on the photo: shadows, highlights.
    pub(super) fn clip_shown(&self) -> [bool; 2] {
        if self.clip_view { self.clip_ends } else { [false; 2] }
    }

    /// What stands in for the photo while it opens, when it can't be, and when there is none.
    fn no_photo(&mut self, ui: &mut Ui, area: Rect) {
        let cur = self.current.clone();
        let name = cur.as_ref().and_then(|c| c.file_name()).map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
        if let (Some(e), Some(cur)) = (self.open_error.clone(), cur.as_ref()) {
            let mut again = false;
            ui.scope_builder(egui::UiBuilder::new().max_rect(Rect::from_center_size(area.center(), vec2(area.width().min(460.0), 170.0))), |ui| {
                ui.vertical_centered(|ui| {
                    ui.label(RichText::new(format!("Can't open {name}")).family(display()).size(22.0).color(TEXT));
                    ui.add_space(6.0);
                    ui.label(RichText::new(e).size(13.0).color(WARN));
                    ui.add_space(4.0);
                    ui.label(RichText::new("It may be damaged, or still being copied. The other frames still open.").size(13.0).color(TEXT2));
                    ui.add_space(12.0);
                    again = ui.add(egui::Button::new("Try again").min_size(vec2(0.0, 28.0))).clicked();
                });
            });
            if again {
                self.select(ui.ctx(), cur.clone());
            }
        } else if let Some(cur) = cur.filter(|_| self.loading || self.photo.is_some()) {
            // Its thumbnail, scaled up, so stepping through a roll never goes black.
            if let Some(t) = self.thumb(&cur).cloned() {
                let r = fit_rect(&t, area.shrink(24.0));
                ui.painter().image(t.id(), r, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE);
                badge(ui.painter(), r.min, false, "Opening…");
            } else {
                ui.put(area, egui::Spinner::new());
            }
        } else {
            ui.put(area, egui::Label::new(RichText::new("Pick a frame in the Library").color(TEXT2)));
        }
    }

    pub(super) fn image_view(&mut self, ui: &mut Ui) {
        let area = ui.available_rect_before_wrap();
        let ctx = ui.ctx().clone();
        let neg = self.module == Module::Negative;
        let tool = if neg { Tool::None } else { self.tool };
        if tool != Tool::Crop {
            self.crop_was = None;
        }
        self.hover_rgb = None;
        if self.photo.is_none() || self.tex.is_none() {
            self.holding_before = false;
            self.no_photo(ui, area);
            return;
        }
        let darkroom = self.darkroom_view();
        // These show the whole frame.
        let whole_only = darkroom > 0 || matches!(tool, Tool::Crop | Tool::Chart);
        if whole_only {
            self.zoom = None;
        }
        // The tool's options, over the top of the canvas. The photo keeps its place where there is room, so it doesn't
        // jump from under the pointer when a tool is picked.
        let inset = if tool == Tool::None { 0.0 } else { STRIP_H };
        if tool != Tool::None {
            let strip = Rect::from_min_size(area.min, vec2(area.width(), STRIP_H));
            ui.painter().rect_filled(strip, 0.0, BAR);
            ui.painter().hline(strip.x_range(), strip.top(), Stroke::new(1.0, BORDER));
            ui.scope_builder(egui::UiBuilder::new().max_rect(strip.shrink2(vec2(12.0, 0.0))), |ui| self.tool_strip(ui));
        }
        let open = Rect::from_min_max(area.min + vec2(0.0, inset), area.max);
        let resp = ui.interact(open, ui.scope_id().with("canvas"), Sense::click_and_drag());
        let Some(sheet) = self.sheet() else { return };
        let ppp = ctx.pixels_per_point();
        let now = ui.input(|i| i.time);

        // One view, or two side by side that move together.
        let two = self.view == View::Split && darkroom == 0;
        let panes = if two {
            let half = vec2(area.width() / 2.0 - 4.0, area.height());
            [Rect::from_min_size(area.min, half), Rect::from_min_size(pos2(area.max.x - half.x, area.min.y), half)]
        } else {
            [area; 2]
        };
        let margin = if two { 12.0 } else { 24.0 };
        let top = if inset > 0.0 { inset + 12.0 } else { margin };
        let fit = sheet.fit(vec2(panes[0].width() - 2.0 * margin, panes[0].height() - margin - top), ppp);
        self.canvas_fit = fit;
        let place = |eye: Option<Eye>, pane: Rect| match eye {
            Some(e) => sheet.place(pane, inset, &e, ppp),
            None => {
                let mut r = Rect::from_center_size(pane.center(), vec2(sheet.w, sheet.h) * fit / ppp);
                r = r.translate(vec2(0.0, (pane.top() + top - r.top()).max(0.0)));
                (r, [0.5, 0.5])
            }
        };
        if let Some(z) = &mut self.zoom
            && z.eye.fill
        {
            z.eye.scale = sheet.fill(panes[0].size() - vec2(0.0, inset), ppp);
        }
        let mut eye = self.zoom.as_ref().map(|z| z.eye);

        // Wheel, pinch, and dragging the photo around.
        let picking = self.picking_base || self.picking_wb || self.picking_greys;
        let space = ui.input(|i| i.key_down(Key::Space)) && !ctx.egui_wants_keyboard_input();
        let mut g = Gesture::read(ui, open);
        if self.brushing() {
            if g.wheel != 0.0 {
                self.size_brush(1.1f32.powf(g.wheel));
            }
        } else {
            g = g.wheel_zooms();
        }
        if whole_only {
            (g.zoom, g.pan) = (1.0, Vec2::ZERO);
        }
        let press = ui.input(|i| i.pointer.press_origin());
        // The before/after line, and whether this drag has hold of it.
        let across = |r: Rect| r.intersect(open);
        let wipe = self.view == View::Wipe && darkroom == 0;
        if resp.drag_started_by(PointerButton::Primary) || (resp.clicked() && eye.is_none()) {
            let v = across(place(eye, area).0);
            let x = v.left() + v.width() * self.wipe;
            self.wipe_grab = wipe && !space && press.or(resp.interact_pointer_pos()).is_some_and(|p| v.contains(p) && (eye.is_none() || (p.x - x).abs() < 14.0));
        }
        let hand = eye.is_some() && !self.wipe_grab && (space || resp.dragged_by(PointerButton::Middle) || (tool == Tool::None && !picking));
        let drag = if hand && (resp.dragged_by(PointerButton::Primary) || resp.dragged_by(PointerButton::Middle)) { resp.drag_delta() } else { Vec2::ZERO };
        let under = ui.input(|i| i.pointer.hover_pos()).filter(|p| two && panes[1].contains(*p)).map_or(panes[0], |_| panes[1]);
        let next = sheet.steer(eye, under, place(eye, under).0, fit, &g, drag, ppp);
        if next != eye {
            eye = next;
            self.set_eye(eye);
            if let Some(z) = &mut self.zoom {
                z.moved = now;
            }
        }
        let (r, center) = place(eye, panes[1]);
        if let Some(z) = &mut self.zoom {
            z.eye.center = center;
        }
        self.canvas_at = (r, open.intersect(panes[1]));
        let over = |p: Pos2| r.contains(p) && open.contains(p);

        // Hold the photo still for a moment to see it before the edits. Not at once: a double-click would flash it.
        let held = tool == Tool::None && !picking && darkroom == 0 && self.view == View::After && !space && resp.is_pointer_button_down_on() && ui.input(|i| i.pointer.primary_down());
        let since = ui.input(|i| i.pointer.press_start_time()).map_or(0.0, |t| now - t);
        if held && !self.holding_before && press.is_some_and(over) {
            let still = press.zip(resp.interact_pointer_pos()).is_some_and(|(a, b)| a.distance(b) < 4.0);
            self.holding_before = still && since > 0.2;
            if since <= 0.2 {
                ctx.request_repaint_after(std::time::Duration::from_secs_f64(0.22 - since));
            }
        }
        self.holding_before &= held;
        let show_before = self.view == View::Before || self.holding_before;

        // The picture.
        let (was, is) = if neg { ("Negative", "Positive") } else { ("Before", "After") };
        let corner = |r: Rect, pane: Rect| r.intersect(pane.intersect(open));
        if two {
            let left = place(eye, panes[0]).0;
            self.paint_photo(ui, true, &sheet, left, panes[0].intersect(open), panes[0].intersect(open));
            self.paint_photo(ui, false, &sheet, r, panes[1].intersect(open), panes[1].intersect(open));
            badge(ui.painter(), corner(left, panes[0]).min, false, was);
            badge(ui.painter(), corner(r, panes[1]).min, false, is);
        } else if wipe {
            let v = across(r);
            if self.wipe_grab
                && let Some(p) = resp.interact_pointer_pos()
            {
                self.wipe = ((p.x - v.left()) / v.width().max(1.0)).clamp(0.0, 1.0);
            }
            let x = v.left() + v.width() * self.wipe;
            self.paint_photo(ui, false, &sheet, r, open, open);
            self.paint_photo(ui, true, &sheet, r, open, Rect::from_min_max(open.min, pos2(x, open.max.y)));
            let p = ui.painter();
            p.line_segment([pos2(x, v.top()), pos2(x, v.bottom())], Stroke::new(2.0, Color32::WHITE));
            p.circle_filled(pos2(x, v.center().y), 9.0, Color32::WHITE);
            p.text(pos2(x, v.center().y), Align2::CENTER_CENTER, "‹›", FontId::new(11.0, semi()), hex(0x202024));
            badge(p, v.min, false, was);
            badge(p, v.right_top(), true, is);
            if resp.hover_pos().is_some_and(|p| (p.x - x).abs() < 14.0) || (self.wipe_grab && resp.dragged()) {
                ctx.set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
            }
        } else {
            self.paint_photo(ui, show_before, &sheet, r, open, open);
            if show_before {
                badge(ui.painter(), corner(r, area).min, false, was);
            }
        }
        if resp.drag_stopped() || resp.clicked() {
            self.wipe_grab = false;
        }

        if tool == Tool::None && !picking && darkroom == 0
            && resp.double_clicked()
            && let Some(p) = resp.interact_pointer_pos()
        {
            let pane = if two && panes[0].contains(p) { panes[0] } else { panes[1] };
            let at = place(eye, pane).0;
            if self.zoom.is_some() || at.contains(p) {
                let f = sheet.point(at, p).map(|v| v.clamp(0.0, 1.0));
                self.toggle_zoom(f);
            }
        }

        // The tools, on the edited photo. While it is being moved around they keep still.
        let clip = ui.clip_rect();
        ui.set_clip_rect(open.intersect(clip)); // zoomed in, handles would otherwise run over the tool options
        if self.view == View::After && !show_before {
            let moving = space || resp.dragged_by(PointerButton::Middle);
            let mine = if moving { ui.interact(Rect::NOTHING, ui.scope_id().with("canvas idle"), Sense::hover()) } else { resp.clone() };
            // The crop is drawn on the whole frame: wait for that render, or its handles land on the cropped picture.
            let whole = self.rendered.as_ref().is_some_and(|k| k.0.crop == [0.0; 4]);
            match tool {
                Tool::Crop if whole => self.crop_tool(ui, &mine, r),
                Tool::Heal => self.heal_tool(ui, &mine, r),
                Tool::Mask => self.mask_tool(ui, &mine, r),
                Tool::Chart if whole => self.chart_tool(ui, &mine, r),
                Tool::Target => self.target_tool(ui, &mine, r),
                _ => {}
            }
            if darkroom == 0 {
                self.sample_marks(ui, &mine, r, tool == Tool::Sample && !moving);
            } else if self.rendered.as_ref().is_some_and(|k| k.6 == darkroom) {
                // Only once the darkroom render is on screen: before that, a click would choose a version not yet seen.
                self.darkroom_overlay(ui, &resp, r);
            }
        }
        ui.set_clip_rect(clip);
        self.hover_rgb = resp.hover_pos().filter(|p| over(*p) && !show_before).and_then(|p| {
            let ci = self.last_rgb.as_ref()?;
            let uv = (p - r.min) / r.size();
            let (x, y) = ((uv.x * ci.size[0] as f32) as usize, (uv.y * ci.size[1] as f32) as usize);
            let c = ci.pixels.get(y.min(ci.size[1] - 1) * ci.size[0] + x.min(ci.size[0] - 1))?;
            Some([c.r(), c.g(), c.b()])
        });

        // Eyedroppers.
        if picking && !show_before {
            let hint = if self.picking_wb { "Click something that should be neutral grey. Esc cancels" } else if self.picking_base { "Click the unexposed film edge. Esc cancels" } else if self.params.neg.greys.len() == 1 { "Now click a lighter or darker grey, or press Esc to keep one" } else { "Click something that should be grey: a road, a wall, a grey card" };
            badge(ui.painter(), corner(r, area).min, false, hint);
            if resp.hover_pos().is_some_and(over) && !space {
                ctx.set_cursor_icon(egui::CursorIcon::Crosshair);
            }
            if resp.clicked()
                && let Some(pos) = resp.interact_pointer_pos().filter(|p| over(*p))
            {
                let uv = (pos - r.min) / r.size();
                if self.picking_wb {
                    self.pick_wb(uv.x, uv.y);
                } else if self.picking_base {
                    self.pick_base(uv.x, uv.y);
                } else {
                    self.pick_grey(uv.x, uv.y);
                }
            }
        }
        if hand && resp.hovered() {
            ctx.set_cursor_icon(if drag != Vec2::ZERO || resp.dragged() { egui::CursorIcon::Grabbing } else { egui::CursorIcon::Grab });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pane() -> Rect {
        Rect::from_min_size(pos2(260.0, 90.0), vec2(800.0, 600.0))
    }

    #[test]
    fn zooming_keeps_the_point_under_the_pointer() {
        let s = Sheet { w: 6200.0, h: 4200.0, ox: 100.0, oy: 100.0, ow: 6000.0, oh: 4000.0 };
        for ppp in [1.0, 1.25, 2.0] {
            let fit = s.fit(pane().size(), ppp);
            let r = Rect::from_center_size(pane().center(), vec2(s.w, s.h) * fit / ppp);
            let at = pos2(500.0, 300.0);
            let before = s.point(r, at);
            let wheel = |z: f32| Gesture { zoom: z, pan: Vec2::ZERO, wheel: 0.0, at: Some(at) };
            let eye = s.steer(None, pane(), r, fit, &wheel(12.0), Vec2::ZERO, ppp).expect("zoomed in");
            let (r2, _) = s.place(pane(), 0.0, &eye, ppp);
            let after = s.point(r2, at);
            // Within a screen pixel, which the photo is snapped to.
            assert!((before[0] - after[0]).abs() * s.ow * eye.scale <= 1.0 && (before[1] - after[1]).abs() * s.oh * eye.scale <= 1.0, "{before:?} {after:?}");
            // All the way out is the whole photo again.
            assert_eq!(s.steer(Some(eye), pane(), r2, fit, &wheel(0.01), Vec2::ZERO, ppp), None);
        }
    }

    #[test]
    fn a_dragged_photo_stops_at_its_edges_and_sits_on_whole_pixels() {
        let s = Sheet::plain(6000.0, 4000.0);
        let eye = Eye::at([-3.0, 9.0], 1.0);
        let (r, c) = s.place(pane(), 0.0, &eye, 1.25);
        assert_eq!((r.min.x, r.max.y.round()), (pane().min.x, pane().max.y));
        assert!((c[0] - 500.0 / 6000.0).abs() < 1e-4, "{c:?}");
        assert!((r.min.y * 1.25).fract().abs() < 1e-3 || (r.min.y * 1.25).fract() > 0.999);
        // A strip over the top of the pane: the photo comes down from under it.
        let (r, _) = s.place(pane(), 40.0, &Eye::at([0.5, -3.0], 1.0), 1.0);
        assert_eq!(r.min.y, pane().min.y + 40.0);
        // Smaller than the pane: centred.
        let (r, _) = s.place(pane(), 0.0, &Eye::at([0.9, 0.9], 0.1), 1.0);
        assert!((r.center() - pane().center()).length() <= 1.0);
    }

    #[test]
    fn zoom_steps_pass_through_the_whole_photo() {
        // A large photo that fits at 18%.
        assert_eq!(next_level(0.18, 0.18, true), Some(0.25));
        assert_eq!(next_level(0.5, 0.18, true), Some(1.0));
        assert_eq!(next_level(0.7, 0.18, false), Some(0.5));
        assert_eq!(next_level(0.25, 0.18, false), None);
        assert_eq!(next_level(0.18, 0.18, false), None);
        assert_eq!(next_level(16.0, 0.18, true), Some(16.0));
        // A small one that fits at 157% can go down to 100%, and up again.
        assert_eq!(next_level(1.57, 1.57, false), Some(1.0));
        assert_eq!(next_level(1.0, 1.57, false), None);
        assert_eq!(next_level(1.0, 1.57, true), None);
    }

    #[test]
    fn dragging_a_crop_keeps_its_ratio_and_stays_in_the_frame() {
        let near = |a: [f32; 4], b: [f32; 4]| a.iter().zip(&b).all(|(x, y)| (x - y).abs() < 1e-5);
        // Free: only the dragged sides move.
        assert!(near(drag_crop([0.0, 0.0, 1.0, 1.0], (1, 0), [0.8, 0.1], None), [0.0, 0.0, 0.8, 1.0]));
        assert!(near(drag_crop([0.2, 0.2, 0.8, 0.8], (-1, -1), [0.9, -4.0], None), [0.75, 0.0, 0.8, 0.8]));
        // A fixed ratio: a corner keeps the opposite one, an edge grows evenly to both sides.
        assert!(near(drag_crop([0.2, 0.2, 0.6, 0.6], (1, 1), [0.8, 0.3], Some(1.0)), [0.2, 0.2, 0.8, 0.8]));
        assert!(near(drag_crop([0.2, 0.4, 0.4, 0.6], (1, 0), [0.6, 0.0], Some(1.0)), [0.2, 0.3, 0.6, 0.7]));
        // Pulled past the frame, it stops at the edge without losing its shape.
        for h in [(1, 1), (-1, 1), (1, -1), (-1, -1), (1, 0), (0, -1)] {
            for to in [[2.0, 2.0], [-1.0, 0.4], [0.5, 0.5], [0.1, -3.0]] {
                let c = drag_crop([0.3, 0.2, 0.7, 0.5], h, to, Some(4.0 / 3.0));
                assert!(c[0] >= -1e-5 && c[1] >= -1e-5 && c[2] <= 1.00001 && c[3] <= 1.00001, "{h:?} {to:?} {c:?}");
                assert!(((c[2] - c[0]) / (c[3] - c[1]) - 4.0 / 3.0).abs() < 1e-3, "{h:?} {to:?} {c:?}");
            }
        }
    }

    #[test]
    fn turning_outside_the_crop_follows_the_pointer() {
        let c = pos2(100.0, 100.0);
        assert!((turn_between(c, pos2(200.0, 100.0), pos2(100.0, 200.0)) - 90.0).abs() < 1e-3);
        // Across the left side, where the angle wraps from 180 to -180.
        assert!((turn_between(c, pos2(0.0, 101.0), pos2(0.0, 99.0)) - 1.1459).abs() < 1e-2);
    }

    #[test]
    fn clipping_marks_only_the_end_asked_for() {
        let img = Rgb32FImage::from_fn(3, 1, |x, _| image::Rgb([[0.0; 3], [0.5; 3], [1.0, 0.4, 0.4]][x as usize]));
        let p = Params::default();
        assert!(marked(&img, &p, None, [false; 2], (3, 1), (0, 0)).is_none());
        let hi = marked(&img, &p, None, [false, true], (3, 1), (0, 0)).unwrap();
        assert_eq!((hi.get_pixel(0, 0).0, hi.get_pixel(2, 0).0), ([0.0; 3], [1.0, 0.16, 0.16]));
        let lo = marked(&img, &p, None, [true, false], (3, 1), (0, 0)).unwrap();
        assert_eq!((lo.get_pixel(0, 0).0, lo.get_pixel(2, 0).0), ([0.16, 0.35, 1.0], [1.0, 0.4, 0.4]));
        assert_eq!(clipped_share(&img), [1.0 / 3.0; 2]);
    }
}
