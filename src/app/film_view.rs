//! What the film screens (Negative, the light table, the Roll sheet) share: when a frame is converted without being
//! asked, the list of stocks with its search, the looks and what they are, trying a stock on the photo before
//! choosing it, and the check on the film base.
use super::*;
use crate::negative::{NegParams, Stock};

/// Recently used stocks shown and kept.
const RECENT: usize = 5;

/// The film base, and whether the open photo is a colour negative, worked out once per photo.
#[derive(Clone, Copy)]
struct Clearest {
    generation: usize,
    base: [f32; 3],
    negative: bool,
}

pub(super) struct FilmUi {
    clearest: Option<Clearest>,
    /// The conversion under the pointer (a stock or a look, with its name), shown on the photo while it is there.
    trying: Option<(NegParams, String)>,
    /// Stocks used lately, newest first. Read from the settings folder when first shown.
    recent: Option<Vec<String>>,
    /// The films listed first, for the photo (`App::photo_gen`) they were put together for.
    first: Option<(usize, Vec<First>)>,
    /// The photo that was converted without being asked, so the panel can say so.
    unasked: Option<usize>,
    /// Naming a film of your own.
    naming: bool,
    /// A film of your own to delete, once confirmed.
    deleting: Option<(PathBuf, String)>,
    /// Photos the Capture page has cropped to their frame, so taking the crop off again lasts.
    pub cropped: std::collections::HashSet<PathBuf>,
}

/// A film at the top of the list: the roll's own (its name, and its push or else its speed), or one used lately.
#[derive(Clone)]
enum First {
    Roll(String, String),
    Lately(&'static Stock),
}

impl Default for FilmUi {
    fn default() -> Self {
        FilmUi { clearest: None, trying: None, recent: None, first: None, unasked: None, naming: false, deleting: None, cropped: Default::default() }
    }
}

/// The four looks and what each does to the print (see `negative::convert`).
pub(super) const LOOKS: [(Look, &str, &str); 4] = [
    (Look::Neutral, "Neutral", "The stock's own colour and contrast, with nothing added."),
    (Look::Frontier, "Frontier", "Like prints from a Fujifilm Frontier, a lab scanner: a little warmer, with more contrast and colour."),
    (Look::Noritsu, "Noritsu", "Like prints from a Noritsu, the other common lab scanner: close to neutral, with slightly softer colour."),
    (Look::Linear, "Linear", "Flat, with no print curve. A start for grading by hand in Develop."),
];

/// What a stock's profile does to the picture, in a few words, for its tooltip.
pub(super) fn stock_words(s: &Stock) -> String {
    if s.kind == Kind::Slide {
        return "Already a positive, so nothing is inverted.".into();
    }
    let contrast = if s.contrast < 0.96 { "Soft contrast" } else if s.contrast <= 1.06 { "Normal contrast" } else if s.contrast < 1.15 { "Firm contrast" } else { "Hard contrast" };
    if s.kind == Kind::Bw {
        return format!("{contrast}, black and white.");
    }
    let colour = if s.sat < 0.93 { "muted colour" } else if s.sat <= 1.08 { "natural colour" } else if s.sat < 1.25 { "strong colour" } else { "very strong colour" };
    let cast = if s.green <= -0.03 { ", towards purple" } else if s.warm <= -0.05 { ", towards turquoise" } else if s.warm >= 0.025 { ", warm" } else if s.warm <= -0.01 { ", cool" } else { "" };
    format!("{contrast}, {colour}{cast}.")
}

/// Letters and digits only, in lower case: "Tri-X", "tri x" and "TRIX" are the same thing to look for.
fn plain(s: &str) -> String {
    s.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).collect()
}

/// Whether a film called `name` (with other words it goes by) is what was typed: every word has to be in it
/// somewhere, or the whole thing run together.
fn matches(words: &str, typed: &str) -> bool {
    let name = plain(words);
    name.contains(&plain(typed)) || typed.split_whitespace().map(plain).all(|w| name.contains(&w))
}

/// A stock against the search box: by brand, name, speed, or kind of film ("kodak 400", "tri x", "c41", "b&w").
pub(super) fn stock_matches(s: &Stock, typed: &str) -> bool {
    let kind = match s.kind { Kind::Color => "colour color", Kind::Cine => "cine movie", Kind::Bw => "bw black white", Kind::Slide => "slide reversal" };
    matches(&format!("{} {} {} {kind} {}", s.brand, s.name, stock_iso(s), negative::process(s)), typed)
}

/// What is wrong with the film base a colour conversion is measured from.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) enum BaseNote {
    /// Nothing in the scan is the orange of a colour negative.
    NoOrange,
    /// The colour set is darker than the scan's clearest film, so it was picked from the picture.
    Picture,
    /// The colour set is the light source, with no film in front of it.
    Light,
}

/// Check the film base in use against the clearest film found on the whole scan.
fn base_note(np: &NegParams, clearest: [f32; 3], is_negative: bool) -> Option<BaseNote> {
    let st = negative::stock(&np.stock);
    // Black and white and slide film have no orange to go by, and nor have a few colour films.
    if !np.enabled || !matches!(st.kind, Kind::Color | Kind::Cine) || matches!(st.id, "aerocolor" | "phoenix200" | "phoenix2") {
        return None;
    }
    let orange = negative::orange_mask(clearest);
    match np.base {
        None => (!orange || !is_negative).then_some(BaseNote::NoOrange),
        Some(b) => {
            let (lo, hi) = (b[0].min(b[1]).min(b[2]), b[0].max(b[1]).max(b[2]));
            if lo > 0.4 && hi < lo * 1.3 {
                Some(BaseNote::Light)
            } else if orange && (0..3).any(|k| b[k] < clearest[k] * 0.75) {
                Some(BaseNote::Picture)
            } else {
                None
            }
        }
    }
}

/// The four looks as tiles, and under them what the chosen one is. True when one was picked; `hovered` gets the one
/// under the pointer.
pub(super) fn look_tiles(ui: &mut Ui, np: &mut NegParams, hovered: &mut Option<Look>) -> bool {
    let w = (ui.available_width() - 4.0) / 2.0;
    let mut hit = false;
    for row in LOOKS.chunks(2) {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            for &(l, name, tip) in row {
                // Nothing looks chosen while conversion is off; picking one turns it on, like a stock.
                let r = tile(ui, name, np.enabled && np.look == l, w).on_hover_text(tip);
                if r.hovered() {
                    *hovered = Some(l);
                }
                if r.clicked() {
                    (np.look, np.enabled, np.kept_off) = (l, true, false);
                    hit = true;
                }
            }
        });
    }
    if np.enabled && let Some((.., what)) = LOOKS.iter().find(|x| x.0 == np.look) {
        ui.label(RichText::new(*what).size(11.5).color(TEXT2));
    }
    hit
}

/// One film in the list.
fn stock_row(ui: &mut Ui, name: &str, speed: &str, on: bool) -> egui::Response {
    let (r, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 34.0), Sense::click());
    if on || resp.hovered() {
        ui.painter().rect_filled(r, 3.0, if on { BONE } else { CARD });
    }
    let p = ui.painter_at(r);
    let g = p.layout_no_wrap(speed.into(), FontId::monospace(11.0), if on { ON_BONE } else { TEXT3 });
    let room = r.width() - 26.0 - g.size().x;
    p.galley(pos2(r.right() - 8.0 - g.size().x, r.center().y - g.size().y / 2.0), g, TEXT3);
    p.with_clip_rect(Rect::from_min_size(r.min, vec2(10.0 + room, r.height())))
        .text(pos2(r.left() + 10.0, r.center().y), Align2::LEFT_CENTER, name, FontId::proportional(13.0), if on { INK } else { TEXT });
    resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, on, name));
    resp
}

/// Settings that say where the picture is and how the scan was cleaned, but not how it looks: such a frame can be
/// converted without upsetting any work. One that has a look was edited as the positive it is.
fn no_look_yet(p: &Params) -> bool {
    let look = Params::default().with_parts_of(&Params { ai_nr: 0.0, ..p.clone() }, &develop::paste_defaults());
    !look.is_edited()
}

impl App {
    /// Convert the open frame without being asked: only when `g` (its uncropped picture) is plainly a colour
    /// negative, nothing was done to its look, and the conversion was never turned off by hand. True when it did.
    pub(super) fn convert_unasked(&mut self, g: &Rgb32FImage) -> bool {
        self.may_convert_unasked() && scan::is_colour_negative(g) && {
            self.convert_for_you();
            true
        }
    }

    pub(super) fn may_convert_unasked(&self) -> bool {
        !self.params.neg.enabled && !self.params.neg.kept_off && no_look_yet(&self.params)
    }

    /// Turn the conversion on as something the app did: undoing it is an answer, so it isn't done again the next
    /// time the frame opens.
    pub(super) fn convert_for_you(&mut self) {
        for h in self.history.iter_mut().filter(|h| !h.neg.enabled) {
            h.neg.kept_off = true;
        }
        self.auto_negative();
        // Notes that say slide film are wrong about a scan that is a negative: a slide isn't inverted.
        if negative::stock(&self.params.neg.stock).kind == Kind::Slide {
            self.params.neg = NegParams { enabled: true, ..Default::default() };
        }
        self.film.unasked = Some(self.photo_gen);
    }

    /// Under the switch: that the app turned it on, and how it knew.
    pub(super) fn unasked_note(&self, ui: &mut Ui) {
        if self.params.neg.enabled && self.film.unasked == Some(self.photo_gen) && negative::stock(&self.params.neg.stock).kind != Kind::Slide {
            ui.label(RichText::new("Turned on for you, as this scan is a negative. Turn it off and it stays off.").size(11.5).color(TEXT2));
        }
    }

    /// The films worth listing first. Put together when a photo opens and left alone until the next: a list that
    /// grew at the top as you picked from it would move under the pointer.
    fn first_films(&mut self) -> Vec<First> {
        if let Some((generation, v)) = &self.film.first
            && *generation == self.photo_gen
        {
            return v.clone();
        }
        let mut v = vec![];
        let roll = (self.roll_matches_current() && self.roll_stock_usable()).then(|| self.roll.stock.clone());
        if roll.is_some() {
            let push = self.roll.push_label();
            let speed = STOCKS.iter().find(|s| s.id == self.roll.stock).map(stock_iso).unwrap_or_default();
            v.push(First::Roll(self.roll.stock_name(), if push.is_empty() { speed } else { push }));
        }
        let recent = self.film.recent.get_or_insert_with(load_recent);
        v.extend(recent.iter().filter(|id| roll.as_ref() != Some(*id)).filter_map(|id| STOCKS.iter().find(|s| s.id == *id)).map(First::Lately));
        self.film.first = Some((self.photo_gen, v.clone()));
        v
    }

    /// The clearest film on the open scan and whether it is a colour negative.
    pub(super) fn clearest(&mut self) -> Option<([f32; 3], bool)> {
        let ph = self.photo.as_ref()?;
        if self.film.clearest.is_none_or(|c| c.generation != self.photo_gen) {
            // The small copy will do: both only need the scan's areas, not its detail.
            self.film.clearest = Some(Clearest { generation: self.photo_gen, base: scan::film_base(&ph.draft), negative: scan::is_colour_negative(&ph.draft) });
        }
        let c = self.film.clearest?;
        Some((crate::calib::reprofile(c.base, None, self.params.profile.as_ref()), c.negative))
    }

    /// The photo's settings with the stock or look under the pointer, while there is one.
    pub(super) fn trying(&self) -> Option<&NegParams> {
        // (With the panels hidden there is no list to point at.)
        if self.module != Module::Negative || self.menu.bare || self.darkroom_view() > 0 || self.picking_base || self.picking_greys || self.view == View::Before {
            return None;
        }
        self.film.trying.as_ref().map(|t| &t.0)
    }

    /// The name of what is being tried, for the label on the photo.
    pub(super) fn trying_name(&self) -> Option<&str> {
        self.trying()?;
        self.film.trying.as_ref().map(|t| t.1.as_str())
    }

    pub(super) fn stop_trying(&mut self) {
        self.film.trying = None;
    }

    /// Show `np` on the photo while the pointer rests on `resp`. Not on the way past: a list crossed on the way to
    /// something else would set the photo flickering.
    fn try_on(&mut self, ui: &Ui, np: NegParams, name: String) {
        if self.photo.is_none() || np == self.params.neg || ui.input(|i| i.pointer.any_down()) {
            return;
        }
        let rested = ui.input(|i| i.pointer.time_since_last_movement());
        // Already showing one: the next one follows at once.
        if rested < 0.12 && self.rendered.as_ref().is_none_or(|r| r.0.neg == self.params.neg) {
            ui.ctx().request_repaint_after(std::time::Duration::from_millis(130));
            return;
        }
        self.film.trying = Some((np, name));
    }

    pub(super) fn try_look(&mut self, ui: &Ui, l: Look) {
        let name = LOOKS.iter().find(|x| x.0 == l).map_or(String::new(), |x| format!("{} look.", x.1));
        self.try_on(ui, NegParams { look: l, enabled: true, kept_off: false, ..self.params.neg.clone() }, name);
    }

    /// Remember that `id` was used.
    pub(super) fn used_stock(&mut self, id: &str) {
        let v = self.film.recent.get_or_insert_with(load_recent);
        if v.first().is_some_and(|x| x == id) {
            return;
        }
        v.retain(|x| x != id);
        v.insert(0, id.to_string());
        v.truncate(RECENT);
        if let Some(f) = recent_file() {
            let _ = f.parent().map(std::fs::create_dir_all);
            let _ = crate::write_atomic(&f, serde_json::to_string(v).unwrap_or_default().as_bytes());
        }
    }

    /// Negative's left panel: find a film, see it on the photo, pick it.
    pub(super) fn stock_panel(&mut self, ui: &mut Ui) {
        self.stop_trying();
        let mut enter = false;
        egui::Frame::new().inner_margin(egui::Margin { left: 12, right: 12, top: 16, bottom: 10 }).show(ui, |ui| {
            ui.label(caps("Film stock"));
            let r = ui.add(egui::TextEdit::singleline(&mut self.stock_query).hint_text(format!("Search {} stocks", STOCKS.len())).desired_width(f32::INFINITY).margin(vec2(10.0, 7.0)))
                .on_hover_text("By name, brand, speed or process, such as tri x, kodak 400 or c-41. Enter picks the first, Esc clears the box");
            enter = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) && !self.stock_query.trim().is_empty();
            if r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                self.stock_query.clear();
            }
            // One choice at a time, so a segmented control on one row rather than chips.
            ui.scope(|ui| {
                ui.spacing_mut().button_padding = vec2(8.0, 4.0);
                segmented(ui, &mut self.stock_tab, &["All", "Colour", "B&W", "Cine", "Slide"]);
            });
        });
        let y = ui.cursor().top();
        ui.painter().hline(ui.max_rect().x_range(), y, Stroke::new(1.0, DIVIDER));
        let q = self.stock_query.trim().to_string();
        let tab = self.stock_tab;
        let of_tab = |s: &Stock| match tab { 1 => s.kind == Kind::Color, 2 => s.kind == Kind::Bw, 3 => s.kind == Kind::Cine, 4 => s.kind == Kind::Slide, _ => true };
        let found: Vec<&'static Stock> = STOCKS.iter().filter(|s| of_tab(s) && (q.is_empty() || stock_matches(s, &q))).collect();
        let mine: Vec<usize> = (0..self.my_stocks.len()).filter(|k| {
            let c = &self.my_stocks[*k].1;
            of_tab(negative::stock(&c.neg.stock)) && (q.is_empty() || matches(&c.name, &q))
        }).collect();
        let first = if q.is_empty() && tab == 0 { self.first_films() } else { vec![] };
        let (mut stock, mut film, mut use_roll) = (None, None, false);
        let (mut remove, mut share) = (None, None);
        let mut hover: Option<(NegParams, String)> = None;
        let np = self.params.neg.clone();
        let with = |s: &Stock| NegParams { stock: s.id.into(), enabled: true, kept_off: false, ..np.clone() };
        // What the profile does is told on the photo, beside its effect: a tooltip would cover the films below.
        let told = |s: &Stock| format!("{}: {}", negative::full_name(s), stock_words(s));
        egui::ScrollArea::vertical().id_salt("negative_left").auto_shrink([false, false]).show(ui, |ui| {
            egui::Frame::new().inner_margin(egui::Margin { left: 12, right: 12, top: 4, bottom: 16 }).show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 2.0;
                if self.photo.is_none() {
                    ui.add_space(8.0);
                    ui.label(RichText::new("Open a frame, then pick the film it was shot on.").size(12.0).color(TEXT2));
                    ui.disable();
                }
                // The film the roll notes name comes first: it is the likely one.
                let mut lately = false;
                for f in &first {
                    match f {
                        First::Roll(name, push) => {
                            ui.add_space(8.0);
                            ui.label(caps("This roll"));
                            let r = stock_row(ui, name, push, np.enabled && self.roll_stock_mismatch().is_none());
                            if r.hovered() {
                                let mut p = self.params.clone();
                                crate::roll::apply_stock(&self.roll, &mut p);
                                hover = Some((p.neg, format!("{name}, from the roll notes.")));
                            }
                            use_roll = r.clicked();
                        }
                        &First::Lately(s) => {
                            if !std::mem::replace(&mut lately, true) {
                                ui.add_space(8.0);
                                ui.label(caps("Used lately"));
                            }
                            let r = stock_row(ui, &negative::full_name(s), &stock_iso(s), np.enabled && np.stock == s.id);
                            if r.hovered() {
                                hover = Some((with(s), told(s)));
                            }
                            if r.clicked() {
                                stock = Some(s);
                            }
                        }
                    }
                }
                if q.is_empty() || !mine.is_empty() {
                    ui.add_space(8.0);
                    self.my_film_heading(ui);
                }
                for &k in &mine {
                    let c = &self.my_stocks[k].1;
                    let base = negative::stock(&c.neg.stock);
                    let r = stock_row(ui, &c.name, "", np.enabled && c.apply(&np) == np);
                    if r.hovered() {
                        hover = Some((c.apply(&np), format!("{}, based on {}. Right-click it to share or delete.", c.name, negative::full_name(base))));
                    }
                    if r.clicked() {
                        film = Some(k);
                    }
                    r.context_menu(|ui| {
                        if ui.button("Share as file…").clicked() {
                            share = Some(k);
                            ui.close();
                        }
                        if ui.button("Delete…").clicked() {
                            remove = Some(k);
                            ui.close();
                        }
                    });
                }
                if found.is_empty() && mine.is_empty() {
                    ui.add_space(8.0);
                    ui.label(RichText::new(if q.is_empty() { "No stocks here.".to_string() } else { format!("No film called “{q}”{}.", if tab > 0 { " under this heading" } else { "" }) }).size(12.5).color(TEXT));
                    ui.add_space(4.0);
                    ui.label(RichText::new("Pick the closest one, adjust it on the right, then save it under My film.").size(12.0).color(TEXT2));
                    ui.add_space(8.0);
                    if ui.button("Clear search").clicked() {
                        self.stock_query.clear();
                        self.stock_tab = 0;
                    }
                }
                let mut last_brand = "";
                for s in found.iter().copied() {
                    if s.brand != last_brand {
                        ui.add_space(8.0);
                        ui.label(caps(s.brand));
                        last_brand = s.brand;
                    }
                    // Marked only while converting: a highlighted stock on an unconverted frame read as "in use".
                    let r = stock_row(ui, s.name, &stock_iso(s), np.enabled && np.stock == s.id);
                    if r.hovered() {
                        hover = Some((with(s), told(s)));
                    }
                    if r.clicked() {
                        stock = Some(s);
                    }
                }
            });
        });
        if enter && self.photo.is_some() {
            match mine.first() {
                Some(k) => film = Some(*k),
                None => stock = found.first().copied(),
            }
        }
        if let Some((n, name)) = hover {
            self.try_on(ui, n, name);
        }
        if use_roll {
            let r = self.roll.clone();
            crate::roll::apply_stock(&r, &mut self.params);
            self.params.neg.kept_off = false;
        }
        if let Some(k) = film {
            self.params.neg = self.my_stocks[k].1.apply(&self.params.neg);
            self.status = format!("Converting as {}", self.my_stocks[k].1.name);
        }
        if let Some(s) = stock {
            self.params.neg = NegParams { stock: s.id.into(), enabled: true, kept_off: false, ..self.params.neg.clone() };
            self.used_stock(s.id);
            self.stock_picked();
        }
        if let Some(k) = share {
            let c = self.my_stocks[k].1.clone();
            if let Some(f) = rfd::FileDialog::new().set_file_name(format!("{}.{}", c.name, negative::CUSTOM_EXT)).save_file() {
                self.status = match c.to_file(&f) { Ok(()) => format!("Saved {}", f.display()), Err(e) => format!("Could not save: {e}") };
            }
        }
        if let Some(k) = remove {
            self.film.deleting = Some((self.my_stocks[k].0.clone(), self.my_stocks[k].1.name.clone()));
        }
        self.delete_film_window(ui.ctx());
    }

    /// My film's heading, with Save and Import beside it and the name field when saving.
    fn my_film_heading(&mut self, ui: &mut Ui) {
        let mut opened = false;
        ui.horizontal(|ui| {
            ui.label(caps("My film"));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if small_action(ui, "Import…", false).on_hover_text("Add a .ferrostock film profile someone shared").clicked()
                    && let Some(f) = rfd::FileDialog::new().add_filter("Film stock profile", &[negative::CUSTOM_EXT]).pick_file()
                {
                    // Under a name of its own: one already here with the same name used to be replaced unasked.
                    self.status = match negative::CustomStock::from_file(&f).map(|c| c.unused_name(&self.my_stocks)).and_then(|c| c.install().map(|_| c.name)) {
                        Ok(n) => format!("Added {n} to My film"),
                        Err(e) => format!("Could not import: {e}"),
                    };
                    self.my_stocks = negative::custom_stocks();
                }
                ui.add_enabled_ui(self.params.neg.enabled, |ui| {
                    if small_action(ui, "Save", self.film.naming).on_hover_text("Keep this photo's stock and adjustments as a film of your own").on_disabled_hover_text("Convert a negative first").clicked() {
                        self.film.naming = !self.film.naming;
                        opened = self.film.naming;
                    }
                });
            });
        });
        ui.add_space(2.0);
        if self.film.naming && self.params.neg.enabled {
            let name = self.my_stock_name.trim().to_string();
            let taken = self.my_stocks.iter().any(|(f, _)| negative::custom_file(&name).as_deref() == Some(f.as_path()));
            let mut go = false;
            ui.horizontal(|ui| {
                let r = ui.add(egui::TextEdit::singleline(&mut self.my_stock_name).hint_text("Name this film").desired_width(ui.available_width() - 86.0).margin(vec2(8.0, 5.0)));
                // Ready to type: letters typed anywhere else are shortcuts, and P would pick the frame.
                if opened {
                    r.request_focus();
                }
                // Enter saves a new film. Replacing one of yours takes the button.
                go = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) && !name.is_empty() && !taken;
                if r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                    self.film.naming = false;
                }
                go |= ui.add_enabled(!name.is_empty(), egui::Button::new(if taken { "Replace" } else { "Save" })).on_disabled_hover_text("Type a name first").clicked();
            });
            if taken {
                ui.label(RichText::new(format!("You already have {name}. Replace puts this photo's settings in it.")).size(11.5).color(WARN));
            }
            if go {
                match negative::CustomStock::new(&name, &self.params.neg).install() {
                    Ok(_) => {
                        self.status = format!("Saved {name} under My film");
                        self.my_stock_name.clear();
                        self.film.naming = false;
                        self.my_stocks = negative::custom_stocks();
                    }
                    Err(e) => self.status = format!("Could not save: {e}"),
                }
            }
        } else if self.my_stocks.is_empty() {
            ui.label(RichText::new("Conversions you save show here.").size(11.5).color(TEXT3));
        }
    }

    /// Ask before deleting a film of your own: its file is gone for good.
    fn delete_film_window(&mut self, ctx: &egui::Context) {
        let Some((file, name)) = self.film.deleting.clone() else { return };
        let mut done = false;
        let open = dialog(ctx, "delete_film", "Delete this film?", 340.0, |ui| {
            ui.label(RichText::new(format!("{name} is taken out of My film for good. Frames already converted with it keep their look.")).color(TEXT2));
            ui.add_space(12.0);
            ui.horizontal(|ui| {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if primary(ui, "Delete", true).clicked() {
                        self.status = match std::fs::remove_file(&file) {
                            Ok(()) => format!("Deleted {name}"),
                            Err(e) => format!("Could not delete {name}: {e}"),
                        };
                        self.my_stocks = negative::custom_stocks();
                        done = true;
                    }
                    if ui.button("Keep it").clicked() {
                        done = true;
                    }
                });
            });
        });
        if done || !open {
            self.film.deleting = None;
        }
    }

    /// Under the film base: what is wrong with it, if anything, and the way out.
    pub(super) fn base_warning(&mut self, ui: &mut Ui) {
        if !self.params.neg.enabled {
            return;
        }
        let Some((clear, is_negative)) = self.clearest() else { return };
        let Some(note) = base_note(&self.params.neg, clear, is_negative) else { return };
        let text = match note {
            BaseNote::NoOrange => "No clear orange film found, so the colours may be off. Pick it from the frame's edge or a scan of clear film. If this photo is already a positive, turn the conversion off.",
            BaseNote::Picture => "This is darker than the clearest film on the scan, so it was picked from the picture. The brightest parts of the negative will come out solid black.",
            BaseNote::Light => "This is bare light, not film. Pick the orange film beside the picture instead.",
        };
        ui.label(RichText::new(text).size(11.5).color(WARN));
        if note == BaseNote::NoOrange {
            if ui.button("Turn off").on_hover_text("Show this photo as it is, without converting it").clicked() {
                (self.params.neg.enabled, self.params.neg.kept_off) = (false, true);
            }
        } else if ui.button("Use the clearest film").on_hover_text("Take the film base from the brightest orange film on the scan").clicked() {
            (self.params.neg.base, self.params.neg.levels) = (Some(clear), None);
        }
    }

    /// The open photo is one frame of a strip scan, whose box is set on the light table.
    pub(super) fn is_strip_frame(&self) -> bool {
        let Some(cur) = &self.current else { return false };
        // Copies are listed right after their scan.
        let copied = || self.files.iter().position(|f| f == cur).and_then(|i| self.files.get(i + 1)).and_then(|f| load::copy_of(f));
        self.params.strip_frame || copied().as_ref() == Some(cur)
    }

    /// The film in the roll notes as people say it, when it is one there is a conversion for.
    pub(super) fn roll_film(&self) -> Option<String> {
        let known = negative::STOCKS.iter().any(|s| s.id == self.roll.stock) || self.my_stocks.iter().any(|(_, c)| c.name == self.roll.stock.trim());
        known.then(|| self.roll.stock_name())
    }

    /// Converts every frame as the film in the roll notes, with the roll's push or pull.
    pub(super) fn convert_roll_button(&mut self, ui: &mut Ui, on: bool) {
        let film = self.roll_film();
        let push = self.roll.push_label();
        let label = if push.is_empty() { "Convert the roll with this film".to_string() } else { format!("Convert the roll with this film ({push})") };
        if ui.add_enabled(on && film.is_some(), egui::Button::new(label).min_size(vec2(ui.available_width(), 28.0)))
            .on_hover_text("Every frame in this folder, except rejected ones, is converted as this film. A push adds contrast and a pull takes it away. The rest of each frame's settings stay")
            .on_disabled_hover_text(if film.is_none() { "Choose the film in the roll notes first" } else { "Wait for the roll to finish" }).clicked()
        {
            let (roll, name) = (self.roll.clone(), film.unwrap_or_default());
            self.change_frames(self.roll_frames(), move |_, p| {
                let mut q = p.clone();
                crate::roll::apply_stock(&roll, &mut q);
                q.neg.kept_off = false;
                q
            }, move |n| format!("{} set to {name}", roll_apply::frames(n)));
        }
    }

    /// Crop the open frame to its picture, leaving out the rebate and the holder.
    pub(super) fn crop_to_picture(&mut self) {
        let Some(ph) = &self.photo else { return };
        match scan::auto_crop(&scan::frame(&ph.preview, &self.params), self.params.neg.enabled) {
            Some(c) => {
                self.params.crop = c;
                self.status = "Cropped to the picture".into();
            }
            None => self.status = "No film edge or holder found around this picture, so there is nothing to crop".into(),
        }
    }
}

fn recent_file() -> Option<PathBuf> {
    Some(crate::keys::dirs_config()?.join("recent-stocks.json"))
}

fn load_recent() -> Vec<String> {
    recent_file().and_then(|f| std::fs::read_to_string(f).ok()).and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn found(q: &str) -> Vec<&'static str> {
        STOCKS.iter().filter(|s| stock_matches(s, q)).map(|s| s.id).collect()
    }

    #[test]
    fn stocks_are_found_however_they_are_typed() {
        for q in ["Tri-X", "trix", "tri x", "TRI X 400", "400 tri-x"] {
            assert_eq!(found(q), ["trix400"], "{q}");
        }
        assert!(found("hp5").contains(&"hp5"));
        let kodak: Vec<_> = found("kodak 400");
        assert!(kodak.contains(&"portra400") && kodak.contains(&"trix400") && !kodak.contains(&"portra160"));
        assert!(found("e6").iter().all(|id| negative::stock(id).kind == Kind::Slide) && !found("e-6").is_empty());
        assert!(found("b&w").contains(&"foma100"));
        assert!(found("agfa vista").is_empty());
    }

    #[test]
    fn every_stock_says_what_it_does() {
        assert_eq!(stock_words(negative::stock("portra160")), "Soft contrast, muted colour.");
        assert_eq!(stock_words(negative::stock("ektar100")), "Firm contrast, very strong colour.");
        assert_eq!(stock_words(negative::stock("cs800t")), "Normal contrast, strong colour, cool.");
        assert_eq!(stock_words(negative::stock("trix400")), "Hard contrast, black and white.");
        assert_eq!(stock_words(negative::stock("lomo_purple")), "Normal contrast, strong colour, towards purple.");
    }

    #[test]
    fn a_film_base_picked_in_the_wrong_place_is_noticed() {
        let clear = [0.75, 0.42, 0.22];
        let np = |base| NegParams { enabled: true, stock: "portra400".into(), base, ..Default::default() };
        assert_eq!(base_note(&np(None), clear, true), None);
        assert_eq!(base_note(&np(Some(clear)), clear, true), None);
        // A little darker (light falling off to the corner, noise) is still clear film.
        assert_eq!(base_note(&np(Some(clear.map(|v| v * 0.85))), clear, true), None);
        assert_eq!(base_note(&np(Some([0.3, 0.12, 0.08])), clear, true), Some(BaseNote::Picture));
        assert_eq!(base_note(&np(Some([0.98, 0.97, 0.95])), clear, true), Some(BaseNote::Light));
        assert_eq!(base_note(&np(None), [0.9, 0.88, 0.85], false), Some(BaseNote::NoOrange));
        // Black and white film has no orange, and a frame that isn't converted has nothing to warn about.
        assert_eq!(base_note(&NegParams { stock: "hp5".into(), ..np(None) }, [0.8; 3], false), None);
        assert_eq!(base_note(&NegParams { enabled: false, ..np(None) }, [0.9; 3], false), None);
    }

    #[test]
    fn only_frames_without_a_look_are_converted_unasked() {
        let tiff = Params::rendered_default();
        assert!(no_look_yet(&tiff) && no_look_yet(&Params::default()));
        // Where the picture is, its stars and its dust are not a look.
        assert!(no_look_yet(&Params { crop: [0.1; 4], rot90: 1, rating: 4, ir_clean: 60.0, ..tiff.clone() }));
        assert!(!no_look_yet(&Params { exposure: 0.3, ..tiff.clone() }));
        assert!(!no_look_yet(&Params { temp: 4000.0, ..tiff }));
    }
}
