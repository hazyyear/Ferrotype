//! Speed of the app around the picture: starting, opening a folder, and one frame of each screen.
//!
//! `BENCH_PHOTOS=2000 cargo test --release bench_screens -- --ignored --nocapture --test-threads=1`
//!
//! The screens are run without a window: egui lays the frame out and turns it into triangles, as it does for
//! every frame the app shows, and only the hand-over to the graphics card is left out. Each screen is timed
//! with the pointer moving over it (a frame is drawn for every move), and the wait egui was asked for after a
//! frame with nothing going on is printed beside it: anything but "none" there means the app draws frames
//! while nobody touches it.
use super::*;
use std::time::Instant;

const SIZE: [f32; 2] = [1440.0, 900.0];

/// A window that is never shown.
pub(crate) struct Screen {
    pub ctx: egui::Context,
    frame: eframe::Frame,
    time: f64,
    pointer: Pos2,
}

/// What one frame cost (ms): the app's own code with egui's layout, turning the shapes into triangles, and how
/// soon egui was asked to draw the next one (None: when something happens).
pub(crate) struct Cost {
    pub ui: f64,
    pub mesh: f64,
    pub again: Option<f64>,
    pub shapes: usize,
    pub vertices: usize,
}

impl Screen {
    pub fn new() -> Self {
        let ctx = egui::Context::default();
        crate::widgets::install_style(&ctx);
        Screen { ctx, frame: eframe::Frame::_new_kittest(), time: 0.0, pointer: pos2(700.0, 450.0) }
    }

    pub fn run(&mut self, app: &mut App, events: Vec<egui::Event>) -> Cost {
        self.time += 1.0 / 60.0;
        let input = egui::RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(SIZE[0], SIZE[1]))), time: Some(self.time), events, focused: true, ..Default::default() };
        let start = Instant::now();
        let frame = &mut self.frame;
        let out = self.ctx.run_ui(input, |ui| {
            eframe::App::logic(app, ui.ctx(), frame);
            eframe::App::ui(app, ui, frame);
        });
        let ui = start.elapsed().as_secs_f64() * 1e3;
        let again = out.viewport_output.get(&egui::ViewportId::ROOT).map(|v| v.repaint_delay).filter(|d| *d < std::time::Duration::from_secs(3600)).map(|d| d.as_secs_f64() * 1e3);
        let shapes = out.shapes.len();
        let start = Instant::now();
        let meshes = self.ctx.tessellate(out.shapes, out.pixels_per_point);
        let mesh = start.elapsed().as_secs_f64() * 1e3;
        let vertices = meshes.iter().map(|m| match &m.primitive { egui::epaint::Primitive::Mesh(m) => m.vertices.len(), _ => 0 }).sum();
        Cost { ui, mesh, again, shapes, vertices }
    }

    /// The pointer moved a little: what makes egui draw a frame while you look around.
    pub fn moved(&mut self, app: &mut App) -> Cost {
        self.pointer.x = 500.0 + (self.pointer.x - 500.0 + 7.0) % 300.0;
        self.run(app, vec![egui::Event::PointerMoved(self.pointer)])
    }

    /// Frames until `done`, for at most `secs`: background work reports back through the app's own messages.
    pub fn until(&mut self, app: &mut App, secs: f64, done: impl Fn(&App) -> bool) -> f64 {
        let start = Instant::now();
        loop {
            self.run(app, vec![]);
            if done(app) || start.elapsed().as_secs_f64() > secs {
                return start.elapsed().as_secs_f64() * 1e3;
            }
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
    }

    /// `n` frames with the pointer moving: the median frame, and what an untouched frame asks for.
    pub fn timed(&mut self, app: &mut App, name: &str, n: usize) {
        for _ in 0..10 {
            self.moved(app);
        }
        let costs: Vec<Cost> = (0..n).map(|_| self.moved(app)).collect();
        let med = |f: fn(&Cost) -> f64| {
            let mut v: Vec<f64> = costs.iter().map(f).collect();
            v.sort_by(f64::total_cmp);
            (v[v.len() / 2], v[0])
        };
        let (ui, ui_min) = med(|c| c.ui);
        let (mesh, _) = med(|c| c.mesh);
        // Nothing happening: three frames to let hover effects end, then what the fourth asks for.
        let mut idle = None;
        for _ in 0..4 {
            idle = self.run(app, vec![]).again;
        }
        let idle = idle.map_or("none".to_string(), |ms| format!("{ms:.0} ms"));
        let last = costs.last().unwrap();
        eprintln!("{name:<46} {:>9.3} ms   (min {ui_min:>8.3})  layout {ui:.3} + triangles {mesh:.3}; {} shapes, {} vertices; redraw when idle: {idle}", ui + mesh, last.shapes, last.vertices);
    }
}

/// A folder of `n` photos of this benchmark's own (one JPEG, `px` wide, under `n` names), a quarter of them rated
/// or edited as a roll in use would be.
pub(crate) fn roll(n: usize, px: u32) -> (PathBuf, Vec<PathBuf>) {
    let d = std::env::temp_dir().join(format!("ferrotype-bench-roll-{n}-{px}"));
    let files: Vec<PathBuf> = (0..n).map(|i| d.join(format!("DSC_{:05}.jpg", i + 1))).collect();
    if !files.iter().all(|f| f.exists()) {
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let (w, h) = (px, px * 2 / 3);
        let img = Rgb32FImage::from_fn(w, h, |x, y| {
            let (u, v) = (x as f32 / w as f32, y as f32 / h as f32);
            let n = ((x.wrapping_mul(7919) ^ y.wrapping_mul(104729)) % 97) as f32 / 97.0 * 0.04;
            image::Rgb([u * 0.8 + n, (0.5 + 0.5 * (v * 9.0).sin()) * 0.6 + n, (1.0 - u) * v + n])
        });
        crate::save_output(img, &files[0], 92).unwrap();
        let bytes = std::fs::read(&files[0]).unwrap();
        for f in &files[1..] {
            std::fs::write(f, &bytes).unwrap();
        }
    }
    for (i, f) in files.iter().enumerate() {
        let _ = std::fs::remove_file(crate::sidecar(f));
        if i % 4 == 1 {
            let mut p = Params::default();
            (p.rating, p.exposure, p.contrast) = ((i % 5) as u8 + 1, 0.3, 10.0);
            if i % 8 == 1 {
                p.flag = 1;
            }
            crate::write_params(f, &p).unwrap();
        }
    }
    (d, files)
}

/// Settings and caches of this benchmark's own, so it neither reads nor changes the ones of the person running it.
pub(crate) fn own_home(name: &str) -> PathBuf {
    let home = std::env::temp_dir().join(format!("ferrotype-bench-home-{name}"));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(&home).unwrap();
    // SAFETY: set before any other thread reads the environment in this test.
    unsafe {
        for k in ["HOME", "XDG_CONFIG_HOME", "XDG_CACHE_HOME", "APPDATA", "LOCALAPPDATA"] {
            std::env::set_var(k, &home);
        }
        std::env::set_var("FERROTYPE_GPU", "off");
    }
    home
}

fn ms(s: Instant) -> f64 {
    s.elapsed().as_secs_f64() * 1e3
}

fn line(name: &str, t: f64, note: &str) {
    eprintln!("{name:<46} {t:>9.3} ms   {note}");
}

#[test]
#[ignore]
fn bench_screens() {
    let n: usize = std::env::var("BENCH_PHOTOS").ok().and_then(|v| v.parse().ok()).unwrap_or(2000);
    let frames: usize = std::env::var("BENCH_RUNS").ok().and_then(|v| v.parse().ok()).unwrap_or(120);
    let only = std::env::var("BENCH_ONLY").ok();
    let want = |name: &str| only.as_ref().is_none_or(|o| name.contains(o.as_str()));
    own_home("screens");
    crate::cpu::start_workers();
    let px: u32 = std::env::var("BENCH_PHOTO_PX").ok().and_then(|v| v.parse().ok()).unwrap_or(1500);
    let (dir, files) = roll(n, px);
    eprintln!("{n} photos {px} px wide, window {} x {}, {} threads", SIZE[0], SIZE[1], rayon::current_num_threads());

    // Starting: the app's own state, the fonts and colours, and the first frame (which also builds the letters).
    let s = Instant::now();
    let mut app = App::new();
    line("start: the app's settings and presets", ms(s), "");
    let s = Instant::now();
    let mut sc = Screen::new();
    line("start: fonts and colours", ms(s), "");
    let s = Instant::now();
    app.restore_library(&sc.ctx, true);
    line("start: the Library as it was left", ms(s), "");
    let c = sc.run(&mut app, vec![]);
    line("start: first frame, no folder", c.ui + c.mesh, "");
    let c = sc.run(&mut app, vec![]);
    line("start: second frame, no folder", c.ui + c.mesh, "");

    // Opening the folder: until the grid is there, and until every thumbnail is (made the first time, read
    // from the cache the second).
    let s = Instant::now();
    app.open_path(&sc.ctx, &dir);
    line(&format!("open a folder of {n}: the list"), ms(s), "");
    let c = sc.run(&mut app, vec![]);
    line(&format!("open a folder of {n}: first frame"), c.ui + c.mesh, "");
    let t = sc.until(&mut app, 600.0, |a| a.thumb_pending.is_empty());
    line(&format!("open a folder of {n}: all thumbnails, new"), t, &format!("{:.2} ms a photo", t / n as f64));
    // A second time, as when the folder is opened on another day.
    let mut app = App::new();
    let s = Instant::now();
    app.open_path(&sc.ctx, &dir);
    let t = sc.until(&mut app, 600.0, |a| a.thumb_pending.is_empty());
    line(&format!("open a folder of {n}: all thumbnails, kept"), ms(s), &format!("{:.2} ms a photo", t / n as f64));

    if want("Library") {
        sc.timed(&mut app, "frame: Library", frames);
        app.lib_query = "DSC_0001".into();
        sc.until(&mut app, 60.0, |a| !a.search_busy);
        sc.timed(&mut app, "frame: Library, searching", frames);
        app.lib_query.clear();
        app.lib_rating = 3;
        sc.timed(&mut app, "frame: Library, 3 stars and up", frames);
        app.lib_rating = 0;
        app.lib_multi = files.clone();
        sc.timed(&mut app, "frame: Library, every photo selected", frames);
        app.lib_multi.clear();
    }
    // A photo open.
    app.select(&sc.ctx, files[1].clone());
    let t = sc.until(&mut app, 60.0, |a| a.photo.is_some() && !a.render_busy && a.tex.is_some());
    line("open a photo: until its picture shows", t, "");
    // More photos, far from each other (so none is one read ahead for its neighbour), for an average.
    let opens: usize = std::env::var("BENCH_OPENS").ok().and_then(|v| v.parse().ok()).unwrap_or(0);
    if opens > 0 && files.len() > 40 {
        let mut times = vec![];
        for k in 0..opens {
            app.select(&sc.ctx, files[(20 + k * 37) % files.len()].clone());
            times.push(sc.until(&mut app, 60.0, |a| a.photo.is_some() && !a.loading && !a.render_busy && a.tex.is_some()));
        }
        let least = times.iter().copied().fold(f64::MAX, f64::min);
        line("open a photo: others, far apart", times.iter().sum::<f64>() / opens as f64, &format!("(min {least:8.3})"));
        app.select(&sc.ctx, files[1].clone());
        sc.until(&mut app, 60.0, |a| a.photo.is_some() && !a.loading && !a.render_busy && a.tex.is_some());
    }
    for (name, module) in [("Develop", Module::Develop), ("Negative", Module::Negative), ("Cull", Module::Cull), ("Scan", Module::Scan), ("Library", Module::Library)] {
        if !want(name) {
            continue;
        }
        app.module = module;
        sc.until(&mut app, 20.0, |a| !a.render_busy && !a.loading);
        sc.timed(&mut app, &format!("frame: {name}, a photo open"), frames);
    }
    // Every panel section open in Develop: the longest column of sliders the app has.
    if want("Develop") {
        app.module = Module::Develop;
        app.open = [true; 15];
        sc.until(&mut app, 20.0, |a| !a.render_busy);
        sc.timed(&mut app, "frame: Develop, every section open", frames);
    }
    app.finish_jobs();
    crate::saver::at_exit();
    // The open again, a step at a time with nothing else running: where its time goes.
    if want("open") && files.len() > 9 {
        let f = &files[9];
        let least = |name: &str, step: &mut dyn FnMut()| {
            let t = (0..15).map(|_| { let s = Instant::now(); step(); ms(s) }).fold(f64::MAX, f64::min);
            line(name, t, "(least of 15)");
        };
        least("open, a step alone: the file to linear light", &mut || { load::load(f).unwrap(); });
        let full = load::load(f).unwrap();
        least("open, a step alone: the preview and the draft", &mut || { load::fit(&load::fit(&full, PREVIEW), DRAFT); });
        let preview = load::fit(&full, PREVIEW);
        least("open, a step alone: the camera's curve", &mut || { load::camera_curve_from(&full, None); });
        let cam = load::camera_curve_from(&full, None);
        least("open, a step alone: the Before picture", &mut || {
            let mut shown = preview.clone();
            develop::apply_cam_curve(&mut shown, &cam);
            to_color_image(&encode(&shown));
        });
        least("open, a step alone: the film base", &mut || { negative::auto_base(&preview); });
        least("open, every step: all of the above", &mut || { Opened::read(f).unwrap(); });
        let o = Opened::read(f).unwrap();
        let p = o.first_settings(f);
        least("open, a step alone: the first picture", &mut || { o.first_picture(&p); });
    }
}
