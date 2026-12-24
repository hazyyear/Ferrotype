//! Settings: what belongs to this computer rather than to a photo. Each part has its own file in the settings
//! folder; the ones without an older home (interface size, graphics card, storage) are in `settings.json`.
use super::*;
use super::print::file_size;

/// The smallest window the app is laid out for, in points. A larger interface needs a larger window.
const LEAST: Vec2 = vec2(1100.0, 640.0);

#[derive(Clone, PartialEq, Debug, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub(super) struct Prefs {
    /// Interface size, 1 = 100%.
    scale: f32,
    /// Render on the processor only.
    gpu_off: bool,
    /// Most the thumbnail cache may take, in gigabytes.
    thumbs_gb: u32,
    /// Colour space of the copies "Edit in" makes ("" = the one Print uses).
    edit_space: String,
}

impl Default for Prefs {
    fn default() -> Self {
        Prefs { scale: 1.0, gpu_off: false, thumbs_gb: 1, edit_space: String::new() }
    }
}

impl Prefs {
    pub(super) fn load() -> Self {
        Self::read(&crate::keys::dirs_config().and_then(|d| std::fs::read_to_string(d.join("settings.json")).ok()).unwrap_or_default())
    }

    /// Settings from the file's text: a setting it lacks (or a file that can't be read) gives the usual one, and a
    /// value out of range is brought back into it, so a slip in the file can't leave the interface unusable.
    fn read(text: &str) -> Self {
        let mut p: Prefs = serde_json::from_str(text).unwrap_or_default();
        p.scale = if p.scale.is_finite() { p.scale.clamp(0.8, 2.0) } else { 1.0 };
        p.thumbs_gb = p.thumbs_gb.clamp(1, 100);
        p
    }

    fn save(&self) -> Result<(), String> {
        let d = crate::keys::dirs_config().ok_or("no settings folder")?;
        std::fs::create_dir_all(&d).map_err(|e| e.to_string())?;
        crate::write_atomic(&d.join("settings.json"), serde_json::to_string_pretty(self).unwrap_or_default().as_bytes()).map_err(|e| e.to_string())
    }

    pub(super) fn thumbs_max(&self) -> u64 {
        (self.thumbs_gb as u64) << 30
    }
}

/// Bytes on disk: thumbnails, AI denoise results, the AI denoise download.
type Sizes = Option<[u64; 3]>;

pub(super) struct SettingsUi {
    p: Prefs,
    tab: usize,
    /// Measured on a thread when the dialog opens and after something is cleared.
    sizes: Arc<Mutex<Sizes>>,
    asked: bool,
    /// The "Edit in" programs added by hand, which can be taken off the list again.
    own: Vec<PathBuf>,
}

impl Default for SettingsUi {
    fn default() -> Self {
        SettingsUi { p: Prefs::load(), tab: 0, sizes: Default::default(), asked: false, own: crate::editors::saved().into_iter().map(|e| e.path).collect() }
    }
}

impl SettingsUi {
    /// Put the saved settings to work when the app starts.
    pub(super) fn start(&self, ctx: &egui::Context) {
        crate::gpu::switch_off(self.p.gpu_off);
        // Ctrl/Cmd with + and - changed the interface size by accident, without a limit, and forgot it.
        ctx.options_mut(|o| o.zoom_with_keyboard = false);
    }

    /// The largest interface the window has room for: beyond it the side panels leave no space for the photo and
    /// the top bar's buttons cover each other.
    fn room(ctx: &egui::Context) -> f32 {
        let s = ctx.content_rect().size() * ctx.zoom_factor() / LEAST;
        s.x.min(s.y).max(1.0)
    }

    /// Keep the interface at the chosen size, as far as the window has room.
    pub(super) fn fit_scale(&self, ctx: &egui::Context) {
        let z = if self.p.scale > 1.0 { self.p.scale.min(Self::room(ctx)) } else { self.p.scale };
        if (z - ctx.zoom_factor()).abs() > 0.004 {
            ctx.set_zoom_factor(z);
        }
    }

    pub(super) fn edit_space(&self) -> Option<crate::colour::Space> {
        crate::colour::Space::parse(&self.p.edit_space)
    }

    fn measure(&mut self, ctx: &egui::Context) {
        self.asked = true;
        let (slot, ctx) = (self.sizes.clone(), ctx.clone());
        std::thread::spawn(move || {
            let size = |d: Option<PathBuf>| d.and_then(|d| std::fs::read_dir(d).ok()).into_iter().flatten().flatten().filter_map(|e| e.metadata().ok()).filter(|m| m.is_file()).map(|m| m.len()).sum();
            let cache = crate::keys::dirs_cache();
            let s = [size(cache.as_ref().map(|d| d.join("thumbs"))), size(cache.map(|d| d.join("denoise"))), size(denoise::dir())];
            *slot.lock().unwrap() = Some(s);
            ctx.request_repaint();
        });
    }
}

fn hint(ui: &mut Ui, text: impl Into<String>) {
    ui.label(RichText::new(text).size(11.5).color(TEXT2));
}

/// A row with a label on the left and its control on the right.
fn row<R>(ui: &mut Ui, label: &str, add: impl FnOnce(&mut Ui) -> R) -> R {
    ui.horizontal(|ui| {
        ui.label(RichText::new(label).size(12.0).color(LABEL));
        ui.with_layout(Layout::right_to_left(Align::Center), add).inner
    }).inner
}

impl App {
    pub(super) fn settings_window(&mut self, ctx: &egui::Context) {
        if !self.settings_open {
            return;
        }
        if !self.prefs.asked {
            self.prefs.measure(ctx);
        }
        let (prefs, rights, screen) = (self.prefs.p.clone(), self.rights.clone(), self.colour.screen.clone());
        let open = dialog(ctx, "settings", "Settings", 440.0, |ui| {
            ui.spacing_mut().item_spacing.y = 8.0;
            segmented(ui, &mut self.prefs.tab, &["General", "Colour", "Your details", "Storage"]);
            ui.add_space(6.0);
            match self.prefs.tab {
                0 => self.settings_general(ui),
                1 => self.settings_colour(ui),
                2 => self.settings_details(ui),
                _ => self.settings_storage(ui),
            }
            // About as tall as the tallest part, so the dialog doesn't jump as you look through them.
            let short = 330.0 - ui.min_rect().height();
            if short > 0.0 {
                ui.add_space(short);
            }
        });
        if self.prefs.p != prefs {
            crate::gpu::switch_off(self.prefs.p.gpu_off);
            if self.prefs.p.gpu_off != prefs.gpu_off {
                self.rendered = None; // show the photo rendered the new way straight away
                self.drop_stages();
            }
            if let Err(e) = self.prefs.p.save() {
                self.status = format!("Could not save the settings: {e}");
            }
        }
        if self.rights != rights && let Err(e) = self.rights.save() {
            self.status = format!("Could not save your details: {e}");
        }
        if self.colour.screen != screen {
            self.apply_screen();
        }
        if !open {
            self.settings_open = false;
            self.prefs.asked = false;
        }
    }

    fn settings_general(&mut self, ui: &mut Ui) {
        ui.label(caps("Interface size"));
        let sizes = [0.9, 1.0, 1.1, 1.25, 1.5, 2.0];
        let mut i = sizes.iter().position(|s| (s - self.prefs.p.scale).abs() < 0.01).unwrap_or(1);
        segmented(ui, &mut i, &["90%", "100%", "110%", "125%", "150%", "200%"]);
        if (sizes[i] - self.prefs.p.scale).abs() >= 0.01 {
            self.prefs.p.scale = sizes[i];
        }
        let room = SettingsUi::room(ui.ctx());
        if self.prefs.p.scale > room + 0.01 {
            hint(ui, format!("This window has room for {:.0}%. The rest comes when you make it larger.", room * 100.0));
        }
        ui.add_space(6.0);
        ui.label(caps("Graphics card"));
        let mut on = !self.prefs.p.gpu_off;
        switch_row(ui, "Use the graphics card (GPU)", &mut on);
        self.prefs.p.gpu_off = !on;
        hint(ui, format!("Renders on the {}. Switch it off if photos show wrong colours or blocks, or after a driver update.", crate::gpu::status()));
        ui.add_space(6.0);
        ui.label(caps("Edit in"));
        if self.editors.is_empty() {
            hint(ui, "No image editor found on this computer. Add yours to open photos in it with E.");
        }
        let (mut first, mut remove) = (None, None);
        for (k, e) in self.editors.iter().enumerate() {
            row(ui, "", |ui| {
                if self.prefs.own.contains(&e.path) && small_action(ui, "Remove", false).on_hover_text("Take it off this list. The program itself stays").clicked() {
                    remove = Some(e.path.clone());
                }
                if k > 0 && small_action(ui, "Use for E", false).on_hover_text("Make this the one the E key opens").clicked() {
                    first = Some(e.path.clone());
                }
                ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                    ui.label(RichText::new(&e.name).size(12.5)).on_hover_text(e.path.display().to_string());
                    if k == 0 {
                        hint(ui, "opened by E");
                    }
                });
            });
        }
        let r = match (first, remove) {
            (Some(p), _) => crate::editors::remember(&p).map(|_| true),
            (_, Some(p)) => crate::editors::forget(&p).map(|()| true),
            _ => Ok(false),
        };
        let mut changed = r.unwrap_or_else(|e| { self.status = format!("Could not save the program list: {e}"); false });
        if small_action(ui, "Add a program…", false).clicked() {
            let mut d = rfd::FileDialog::new().set_title("Choose an image editor");
            if cfg!(windows) {
                d = d.add_filter("Programs", &["exe"]);
            }
            if let Some(p) = d.pick_file() {
                match crate::editors::remember(&p) { Ok(_) => changed = true, Err(e) => self.status = format!("Could not save the program list: {e}") }
            }
        }
        if changed {
            self.editors = crate::editors::all();
            self.prefs.own = crate::editors::saved().into_iter().map(|e| e.path).collect();
        }
        row(ui, "Colour space of the copies", |ui| {
            let cur = self.prefs.edit_space();
            let shown = cur.map_or_else(|| format!("As in Print ({})", self.export.space.name()), |s| s.name().to_string());
            egui::ComboBox::from_id_salt("edit_space").width(180.0).selected_text(shown).show_ui(ui, |ui| {
                if picked(ui, cur.is_none(), "As in Print").clicked() {
                    self.prefs.p.edit_space.clear();
                }
                for (s, n) in crate::colour::Space::ALL {
                    if picked(ui, cur == Some(s), n).on_hover_text(s.hint()).clicked() {
                        self.prefs.p.edit_space = n.into();
                    }
                }
            });
        });
    }

    fn settings_colour(&mut self, ui: &mut Ui) {
        ui.label(caps("Screen colour"));
        let cur = self.colour.screen.profile.clone();
        let shown = match cur.as_str() {
            "" | "srgb" => "sRGB (as is)".to_string(),
            "p3" => "Display P3".into(),
            "adobe" => "Adobe RGB".into(),
            "auto" => "System profile".into(),
            p => Path::new(p).file_name().map_or(p.to_string(), |n| n.to_string_lossy().to_string()),
        };
        egui::ComboBox::from_id_salt("screen").width(ui.available_width()).selected_text(shown).show_ui(ui, |ui| {
            for (v, n) in [("", "sRGB (as is)"), ("p3", "Display P3"), ("adobe", "Adobe RGB"), ("auto", "System profile")] {
                if picked(ui, cur == v, n).clicked() {
                    self.colour.screen.profile = v.into();
                }
            }
            if ui.button("Profile file…").clicked()
                && let Some(f) = rfd::FileDialog::new().add_filter("ICC profile", &["icc", "icm"]).pick_file()
            {
                self.colour.screen.profile = f.to_string_lossy().to_string();
            }
        });
        hint(ui, "If colours look too strong on a wide-gamut monitor, choose its profile here. macOS usually manages colour itself, so keep sRGB there unless photos look oversaturated.");
        hint(ui, "This changes only what you see. Prints carry the colour space chosen in the Print dialog.");
    }

    fn settings_details(&mut self, ui: &mut Ui) {
        let r = &mut self.rights;
        egui::Grid::new("rights").num_columns(2).spacing(vec2(10.0, 8.0)).show(ui, |ui| {
            for (k, (label, v, hint)) in [("Name", &mut r.creator, "Your name"), ("Copyright", &mut r.copyright, "© {year} Your name"), ("Email", &mut r.email, "you@example.com"), ("Website", &mut r.url, "https://…"), ("Usage terms", &mut r.usage, "All rights reserved")].into_iter().enumerate() {
                let l = ui.label(RichText::new(label).size(12.0).color(LABEL));
                let f = ui.add(egui::TextEdit::singleline(v).hint_text(hint).desired_width(f32::INFINITY)).labelled_by(l.id);
                if k == 0 {
                    focus_first(ui, "rights", &f);
                }
                ui.end_row();
            }
        });
        if r.copyright.contains("{year}") {
            hint(ui, format!("Your copyright reads: {}", r.copyright.replace("{year}", &crate::output::this_year())));
        }
        if !r.email.trim().is_empty() && !r.email.contains('@') {
            ui.label(RichText::new("That email address has no @ in it.").size(11.5).color(WARN));
        }
        hint(ui, "Written into every print as the creator, copyright and contact, the way Lightroom and Bridge read them. {year} becomes the current year. Switch it off for one print under Details in the file.");
    }

    fn settings_storage(&mut self, ui: &mut Ui) {
        let sizes = *self.prefs.sizes.lock().unwrap();
        let size = |k: usize| sizes.map_or("…".to_string(), |s| if s[k] == 0 { "empty".into() } else { file_size(s[k]) });
        let some = |k: usize| sizes.is_some_and(|s| s[k] > 0);
        let mut clear: Option<&str> = None;
        ui.label(caps("Thumbnails"));
        row(ui, &format!("Kept so folders open at once: {}", size(0)), |ui| {
            if ui.add_enabled_ui(some(0), |ui| small_action(ui, "Clear", false)).inner.on_hover_text("They are made again as you open folders").clicked() {
                clear = Some("thumbs");
            }
        });
        row(ui, "Keep at most", |ui| {
            let gb = [1, 2, 5, 10];
            let mut i = gb.iter().position(|g| *g == self.prefs.p.thumbs_gb).unwrap_or(0);
            segmented(ui, &mut i, &["1 GB", "2 GB", "5 GB", "10 GB"]);
            self.prefs.p.thumbs_gb = gb[i];
        });
        hint(ui, "1 GB holds about 50,000 thumbnails. The oldest go first.");
        ui.add_space(6.0);
        ui.label(caps("AI denoise"));
        if denoise::installed() {
            row(ui, &format!("Program and models: {}", size(2)), |ui| {
                if ui.add_enabled_ui(!self.ai_busy, |ui| small_action(ui, "Remove", false)).inner.on_hover_text("Frees the space. Photos that use AI denoise need it again to show it or to print").clicked() {
                    clear = Some("ai");
                }
            });
        } else {
            row(ui, "Not downloaded", |ui| {
                if ui.add_enabled_ui(!self.ai_busy, |ui| small_action(ui, if self.ai_busy { "Downloading…" } else { "Download (about 140 MB)" }, false)).inner.clicked() {
                    self.install_ai(ui.ctx());
                }
            });
        }
        row(ui, &format!("Results kept for photos: {}", size(1)), |ui| {
            if ui.add_enabled_ui(some(1), |ui| small_action(ui, "Clear", false)).inner.on_hover_text("They are worked out again when a photo needs them, which can take minutes each").clicked() {
                clear = Some("denoise");
            }
        });
        ui.add_space(6.0);
        ui.label(caps("Settings folder"));
        if let Some(d) = crate::keys::dirs_config() {
            row(ui, "Presets, shortcuts, film stocks, print settings", |ui| {
                if small_action(ui, "Open folder", false).on_hover_text(d.display().to_string()).clicked() {
                    let _ = std::fs::create_dir_all(&d);
                    if let Err(e) = crate::editors::open_with_system(&d) {
                        self.status = format!("Could not open the folder: {e}");
                    }
                }
            });
            hint(ui, "Copy this folder to move them to another computer. Your edits aren't in it: they are beside each photo.");
        }
        match clear {
            Some("ai") => {
                self.status = match denoise::uninstall() { Ok(()) => "AI denoise removed".into(), Err(e) => format!("Could not remove AI denoise: {e}") };
                self.prefs.asked = false;
            }
            Some(sub) => {
                if let Some(d) = crate::keys::dirs_cache() {
                    crate::keys::trim_cache(&d.join(sub), 0);
                }
                self.prefs.asked = false;
            }
            None => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::Prefs;

    #[test]
    fn odd_settings_files_leave_a_usable_app() {
        let usual = Prefs::default();
        for t in ["", "{}", "[1", r#"{"scale":"big"}"#] {
            assert!(Prefs::read(t) == usual, "{t}");
        }
        let p = Prefs::read(r#"{"scale":40,"thumbs_gb":0,"gpu_off":true,"later":1}"#);
        assert!(p.scale == 2.0 && p.thumbs_gb == 1 && p.gpu_off);
    }
}
