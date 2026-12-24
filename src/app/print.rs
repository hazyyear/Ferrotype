//! Print: the dialog, the work that runs behind it (with its progress, Stop and what went wrong), and the two
//! other things made from a set of frames, the contact sheet and the web gallery.
use super::*;
use crate::{ExportPreset, SheetOpts, output};
use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed};
use std::time::Instant;

/// Name of the folder made beside the photos when prints go "Next to the photos".
const BESIDE: &str = "Prints";

/// What Print remembers besides the print settings themselves (`print.json` in the settings folder).
#[derive(Clone, PartialEq, Debug, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub(super) struct PrintPrefs {
    /// The file type of the last print ("" = JPEG); `export.json` has never held it.
    ext: String,
    /// The folder prints go to ("" = none chosen yet), or a `Prints` folder beside each photo.
    dir: String,
    beside: bool,
    /// When a file of that name is there: 0 add a number, 1 replace it, 2 leave the photo out.
    taken: u8,
    /// Make the ticked sets (see `output::SETS`) instead of one file per frame.
    use_sets: bool,
    sets: [bool; 3],
    /// Something was printed with these settings, so "print again" has something to repeat.
    used: bool,
    sheet: SheetOpts,
    /// Long edge of a web gallery's photos, and whether it shows the camera and film details.
    gallery_px: u32,
    gallery_details: bool,
    /// Where the last contact sheet or gallery went.
    share_dir: String,
}

impl Default for PrintPrefs {
    fn default() -> Self {
        PrintPrefs {
            ext: String::new(), dir: String::new(), beside: false, taken: 0, use_sets: false, sets: [true, false, false], used: false,
            sheet: SheetOpts::default(), gallery_px: 2048, gallery_details: true, share_dir: String::new(),
        }
    }
}

impl PrintPrefs {
    fn load() -> Self {
        crate::keys::dirs_config().and_then(|d| std::fs::read_to_string(d.join("print.json")).ok()).and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
    }

    fn save(&self) {
        if let Some(d) = crate::keys::dirs_config() {
            let _ = std::fs::create_dir_all(&d);
            let _ = crate::write_atomic(&d.join("print.json"), serde_json::to_string_pretty(self).unwrap_or_default().as_bytes());
        }
    }
}

/// The Print dialog, the jobs running, and the contact sheet and gallery dialogs.
pub(super) struct PrintUi {
    prefs: PrintPrefs,
    /// The preset last picked or saved; the name being typed for one (true = renaming it); one just deleted.
    preset: Option<String>,
    naming: Option<(bool, String)>,
    deleted: Option<ExportPreset>,
    /// Running and finished work, oldest first, and the job whose failures are being shown.
    jobs: Vec<Job>,
    why: Option<Arc<JobState>>,
    /// Whether the chosen folder is there, looked up off the UI thread (a network folder can take seconds).
    folder: Arc<Mutex<(String, Option<bool>)>>,
    /// Size of the open photo as a JPEG with these settings.
    weight: Arc<Mutex<Weight>>,
    /// The file name the settings give the first frame, and what it was worked out for.
    sample: Option<(PathBuf, String)>,
    /// The watermark's logo file, and whether it can be found.
    logo: (String, bool),
    sheet_open: bool,
    gallery: Option<String>,
    /// Why the name picked for a file can't be used, shown in the dialog until another is picked.
    oops: String,
    /// The window was closed while something was still being made: ask first, then stop and close.
    quit: Option<bool>,
}

impl Default for PrintUi {
    fn default() -> Self {
        PrintUi {
            prefs: PrintPrefs::load(), preset: None, naming: None, deleted: None, jobs: vec![], why: None, folder: Default::default(), weight: Default::default(),
            sample: None, logo: (String::new(), true), sheet_open: false, gallery: None, oops: String::new(), quit: None,
        }
    }
}

/// One piece of work in the background, shown as a card until it is done and seen.
struct Job {
    st: Arc<JobState>,
    /// What to run again for the frames that failed (prints only).
    plan: Option<Arc<Plan>>,
    /// When the finished card was first seen by someone at the computer.
    seen: Option<Instant>,
}

/// What a job's thread and its card share.
struct JobState {
    /// "Printing" while it runs, "Printed" when it is done.
    doing: &'static str,
    did: &'static str,
    /// What is counted: "frame", "file", or "" for a download (then `done` and `total` are thousandths).
    unit: &'static str,
    total: AtomicUsize,
    done: AtomicUsize,
    skipped: AtomicUsize,
    stop: AtomicBool,
    started: Mutex<Option<Instant>>,
    failed: Mutex<Vec<(usize, PathBuf, String)>>,
    /// Where the result is, and what "Open" opens when that isn't the folder (a gallery's page).
    folder: Mutex<PathBuf>,
    open: Mutex<Option<PathBuf>>,
    /// What went wrong with the job as a whole.
    end: Mutex<Option<Result<(), String>>>,
}

impl JobState {
    fn new(doing: &'static str, did: &'static str, unit: &'static str, total: usize, folder: PathBuf) -> Arc<Self> {
        Arc::new(JobState {
            doing, did, unit, total: total.into(), done: 0.into(), skipped: 0.into(), stop: false.into(), started: Mutex::new(None),
            failed: Mutex::new(vec![]), folder: Mutex::new(folder), open: Mutex::new(None), end: Mutex::new(None),
        })
    }

    fn fail(&self, n: usize, f: &Path, why: String) {
        self.failed.lock().unwrap().push((n, f.to_path_buf(), why));
    }

    fn over(&self) -> bool {
        self.end.lock().unwrap().is_some()
    }

    /// "3 of 12 frames", or the whole count once it is done.
    fn count(&self, n: usize) -> String {
        format!("{n} {}{}", self.unit, if n == 1 { "" } else { "s" })
    }

    /// One line for the card and the status bar: what it is doing, or how it ended. True = something went wrong.
    fn line(&self) -> (String, bool) {
        let (done, total) = (self.done.load(Relaxed), self.total.load(Relaxed));
        let (failed, skipped, stopped) = (self.failed.lock().unwrap().len(), self.skipped.load(Relaxed), self.stop.load(Relaxed));
        let end = self.end.lock().unwrap().clone();
        let bad = if failed > 0 { format!(", {failed} failed") } else { String::new() };
        match end {
            None if stopped => (format!("Stopping after this {}…", if self.unit.is_empty() { "file" } else { self.unit }), false),
            None if self.started.lock().unwrap().is_none() => (format!("{} {} next…", self.doing, self.count(total)), false),
            None if self.unit.is_empty() => (format!("{}… {:.0}%", self.doing, done as f32 / 10.0), false),
            None if total == 0 => ("Finding the frames…".into(), false),
            None => (format!("{} {} of {}{bad}…", self.doing, (done + 1).min(total), self.count(total)), failed > 0),
            Some(Err(_)) if stopped => (format!("{} stopped", self.doing), false),
            Some(Err(e)) => (format!("{} failed: {e}", self.doing), true),
            Some(Ok(())) if self.unit.is_empty() => (self.did.to_string(), false),
            Some(Ok(())) => {
                let good = done.saturating_sub(failed + skipped);
                let dir = self.folder.lock().unwrap().file_name().map(|n| n.to_string_lossy().into_owned());
                let to = |word: &str| dir.as_ref().map(|d| format!(" {word} {d}")).unwrap_or_default();
                let there = if skipped > 0 && good + failed > 0 { format!(". {skipped} already there") } else { String::new() };
                let s = if stopped {
                    format!("Stopped. {} {good} of {}{}{bad}{there}", self.did, self.count(total), to("to"))
                } else if good == 0 && failed > 0 {
                    format!("{} failed{there}", self.count(failed))
                } else if good == 0 && skipped > 0 {
                    format!("{} already{}", if skipped == 1 { format!("The {} is", self.unit) } else { format!("All {} are", self.count(skipped)) }, dir.as_ref().map_or(" there".into(), |d| format!(" in {d}")))
                } else {
                    format!("{} {}{}{bad}{there}", self.did, self.count(good), to("to"))
                };
                (s, failed > 0)
            }
        }
    }
}

/// Where prints go.
#[derive(Clone)]
enum Place {
    Folder(PathBuf),
    /// A `Prints` folder beside each photo.
    Beside,
}

impl Place {
    fn dir(&self, photo: &Path) -> PathBuf {
        match self {
            Place::Folder(d) => d.clone(),
            Place::Beside => load::copy_of(photo).as_deref().unwrap_or(photo).parent().unwrap_or(Path::new(".")).join(BESIDE),
        }
    }
}

/// A photo being edited: printed as it is on screen, whatever has reached its edits file.
#[derive(Clone)]
struct Live {
    path: PathBuf,
    params: Params,
    /// Its picture and AI denoise result, already in memory.
    orig: Arc<Rgb32FImage>,
    delta: Option<Arc<Vec<f32>>>,
}

/// Everything a print needs, so the job never looks back at the window.
struct Plan {
    /// The photos with their numbers in the batch (for {n}).
    files: Vec<(usize, PathBuf)>,
    /// Print this folder and its subfolders instead, keeping the folder tree.
    tree: Option<PathBuf>,
    place: Place,
    /// Each file made of a photo: the subfolder it goes into ("" = none) and its settings.
    outs: Vec<(String, ExportOpts)>,
    taken: u8,
    live: Option<Live>,
}

/// The file for `stem.ext` in `dir`, by the rule for names already there: Some(None) leaves the photo out.
/// "Replace" replaces only what can't be a photo of yours: never a file in a folder photos are being printed
/// from (`from`), never one with edits or a Lightroom sidecar of its own, and never one this same print has just
/// made (`mine`: a RAW and its JPEG share a name). Those get a number instead.
fn output_file(dir: &Path, stem: &str, ext: &str, taken: u8, from: &HashSet<PathBuf>, mine: &HashSet<PathBuf>) -> Result<Option<PathBuf>, String> {
    let out = dir.join(format!("{stem}.{ext}"));
    if taken == 0 || !out.exists() || mine.contains(&out) {
        return crate::claim_output(dir, stem, ext).map(Some);
    }
    if taken == 2 {
        return Ok(None);
    }
    let real = dir.canonicalize().unwrap_or_else(|_| dir.to_path_buf());
    if from.contains(&real) || crate::sidecar(&out).exists() || out.with_extension("xmp").exists() {
        return crate::claim_output(dir, stem, ext).map(Some);
    }
    Ok(Some(out))
}

/// Run a print: each photo read once for everything made of it, the next one read meanwhile.
fn run(plan: &Plan, st: &JobState, tick: &dyn Fn()) -> Result<(), String> {
    let mut jobs: Vec<(usize, PathBuf, PathBuf)> = match &plan.tree {
        // Rejected frames stay out, as they do from every other print, and so do earlier prints.
        Some(src) => {
            let base = |f: &Path| plan.place.dir(f);
            crate::photos_under(src).into_iter()
                .filter(|(rel, f)| !rel.components().any(|c| c.as_os_str() == BESIDE) && read_params(f).is_none_or(|p| p.flag >= 0)).enumerate()
                .map(|(i, (rel, f))| (i + 1, if matches!(plan.place, Place::Folder(_)) { base(&f).join(rel) } else { base(&f) }, f)).collect()
        }
        None => plan.files.iter().map(|(n, f)| (*n, plan.place.dir(f), f.clone())).collect(),
    };
    st.total.store(jobs.len() * plan.outs.len(), Relaxed);
    tick();
    if jobs.is_empty() {
        return Err("there are no frames to print".into());
    }
    let from: HashSet<PathBuf> = jobs.iter().filter_map(|(_, _, f)| load::copy_of(f).as_deref().unwrap_or(f).parent()?.canonicalize().ok()).collect();
    let live = |f: &Path| plan.live.as_ref().filter(|l| l.path == f);
    if plan.taken == 2 {
        // Known before a photo is read: skipping 800 frames printed yesterday takes a moment, not an hour.
        let mut names: std::collections::HashMap<PathBuf, usize> = Default::default();
        jobs.retain(|(n, dir, f)| {
            let p = live(f).map(|l| l.params.clone()).unwrap_or_else(|| params_for(f));
            let there = plan.outs.iter().fold(true, |all, (sub, o)| {
                let stem = dir.join(sub).join(crate::export_name(f, &p, o, *n));
                // The second photo of a name (a RAW and its JPEG) was printed with a number, so that is looked for.
                let k = names.entry(stem.clone()).and_modify(|k| *k += 1).or_insert(1);
                let mut name = stem.into_os_string();
                name.push(if *k == 1 { format!(".{}", o.ext) } else { format!("-{k}.{}", o.ext) });
                all & PathBuf::from(name).exists()
            });
            if there {
                st.skipped.fetch_add(plan.outs.len(), Relaxed);
                st.done.fetch_add(plan.outs.len(), Relaxed);
            }
            !there
        });
        tick();
    }
    let mut mine: HashSet<PathBuf> = HashSet::new();
    let mut one = |n: usize, dir: &Path, f: &Path, src: Result<&(Params, Rgb32FImage), String>| {
        for (sub, o) in &plan.outs {
            let r = src.clone().map_err(|e| format!("this file can't be read as a photo. It may be damaged, or not all there yet ({e})")).and_then(|(p, img)| caught(|| {
                let dir = dir.join(sub);
                std::fs::create_dir_all(&dir).map_err(|e| format!("could not make {}: {e}", dir.display()))?;
                let stem = crate::export_name(f, p, o, n);
                let Some(out) = output_file(&dir, &stem, o.ext, plan.taken, &from, &mine)? else { return Ok(None) };
                let had = std::fs::metadata(&out).is_ok_and(|m| m.len() > 0);
                write_export(img, p, o, &out, f).inspect_err(|_| {
                    // An earlier print that was to be replaced is still whole: only a name just taken goes.
                    if !had {
                        let _ = std::fs::remove_file(&out);
                    }
                })?;
                Ok(Some(out))
            }));
            match r {
                Ok(Some(out)) => {
                    mine.insert(out.clone());
                    *st.open.lock().unwrap() = Some(out);
                }
                Ok(None) => {
                    st.skipped.fetch_add(1, Relaxed);
                }
                Err(e) => st.fail(n, f, e),
            }
            st.done.fetch_add(1, Relaxed);
            tick();
        }
    };
    if let [(n, dir, f)] = &jobs[..]
        && let Some(l) = live(f)
    {
        // The open photo is already decoded, and denoised if it is.
        let src = caught(|| {
            let base = scan::prepare_ir((*l.orig).clone(), f, &l.params);
            Ok((l.params.clone(), match (&l.delta, l.params.ai_nr > 0.0) {
                (Some(d), true) => denoise::apply_delta(&base, d, l.params.ai_nr / 100.0),
                (None, true) => denoise::prepare(base, f, &l.params)?,
                _ => base,
            }))
        });
        one(*n, dir, f, src.as_ref().map_err(Clone::clone));
        return Ok(());
    }
    // One photo at a time: each render already uses every core, and full-size renders of 45 MP RAWs side by side
    // need several GB each. (The next photo is read while this one is encoded, which leaves most cores idle.)
    let files: Vec<PathBuf> = jobs.iter().map(|j| j.2.clone()).collect();
    let own = |i: usize, p: &mut Params| if let Some(l) = live(&files[i]) { *p = l.params.clone() };
    crate::export_sources_until(&files, &st.stop, own, |i, f, src| one(jobs[i].0, &jobs[i].1, f, src.as_ref().map_err(Clone::clone)));
    Ok(())
}

/// Pixel size of the file print settings `o` make of a photo of `full` pixels with edits `p`: the arithmetic of
/// `render_export`, without rendering. A side can be one pixel off.
pub(super) fn print_size(full: (u32, u32), p: &Params, o: &ExportOpts) -> (u32, u32) {
    let (w, h) = develop::oriented(full.0, full.1, p);
    let [l, t, r, b] = develop::crop_of(p);
    let (cw, ch) = ((w as f32 * (1.0 - l - r)).round().max(1.0), (h as f32 * (1.0 - t - b)).round().max(1.0));
    let (bw, bh, ..) = develop::border_layout(cw as u32, ch as u32, &p.border);
    let (bw, bh) = if p.border.width <= 0.0 && p.border.aspect <= 0.0 && p.border.caption.trim().is_empty() { (cw as u32, ch as u32) } else { (bw, bh) };
    if let Some((mut a, mut b, turn)) = o.canvas_px() {
        if turn && (bw > bh) != (a > b) && a != b {
            std::mem::swap(&mut a, &mut b);
        }
        return (a, b);
    }
    let ratio = cw.max(ch) / cw.min(ch);
    let long = if o.short_edge > 0 { o.short_edge as f32 * ratio } else if o.megapixels > 0.0 { (o.megapixels * 1e6 * ratio).sqrt() } else { o.long_edge as f32 }.round();
    let k = if long > 0.0 { (long / bw.max(bh) as f32).min(1.0) } else { 1.0 };
    ((bw as f32 * k).round() as u32, (bh as f32 * k).round() as u32)
}

/// The last size measured for the open photo: what it was for, the pixels it was measured on (and how many times
/// their bytes the whole file has), and the answer. A new quality measures the same pixels again.
#[derive(Default)]
struct Weight {
    of: Option<(std::sync::Weak<Rgb32FImage>, Params, ExportOpts)>,
    pixels: Option<(image::RgbImage, f64)>,
    bytes: Option<u64>,
    busy: bool,
}

/// Pixels to work out a JPEG's size from: the print itself when it is small, or pieces of it from all over the
/// photo, and how many times their bytes the whole file has. None for a large sheet of paper, where the photo is
/// enlarged and its size says little.
fn weigh(full: &Rgb32FImage, preview: &Rgb32FImage, p: &Params, o: &ExportOpts) -> Option<(image::RgbImage, f64)> {
    const SMALL: f64 = 2.5e6;
    const PIECE: u32 = 192;
    const ACROSS: u32 = 4;
    let (w, h) = print_size(full.dimensions(), p, o);
    if w as f64 * h as f64 <= SMALL {
        return Some((output::rgb8(&crate::render_export(full, p, o)), 1.0));
    }
    if o.canvas_px().is_some() {
        return None;
    }
    // The finished picture's scale, with its border; the border itself weighs next to nothing.
    let (cw, ch) = develop::output_size(full.width(), full.height(), p);
    let bordered = print_size(full.dimensions(), p, &ExportOpts { long_edge: 0, short_edge: 0, megapixels: 0.0, ..o.clone() });
    let k = (w as f32 / bordered.0 as f32).min(1.0);
    let small;
    let src = if k < 1.0 {
        small = load::fit(full, (full.width().max(full.height()) as f32 * k).ceil() as u32);
        &small
    } else {
        full
    };
    let mut p = Params { border: Default::default(), ..p.clone() };
    if p.neg.enabled {
        // A piece can't be analysed on its own: use the whole frame's film base and levels.
        let (b, l) = negative::analyse(&develop::geometry(preview, &p), &p.neg);
        (p.neg.base, p.neg.levels) = (Some(b), Some(p.neg.levels.unwrap_or(l)));
    }
    let (ow, oh) = develop::output_size(src.width(), src.height(), &p);
    let (pw, ph) = (PIECE.min(ow), PIECE.min(oh));
    let mut all = image::RgbImage::new(pw, ph * ACROSS * ACROSS);
    for i in 0..ACROSS * ACROSS {
        let at = |i: u32, size: u32, piece: u32| ((size * (2 * i + 1) / (2 * ACROSS)).saturating_sub(piece / 2)).min(size - piece);
        let win = [at(i % ACROSS, ow, pw), at(i / ACROSS, oh, ph), pw, ph];
        let mut img = develop::render_window(src, &p, src.width() as f32 / full.width() as f32, Some(win));
        if o.out_sharp > 0 {
            output::sharpen_for_output(&mut img, o.out_sharp, o.out_sharp_amt, 300.0);
        }
        image::imageops::replace(&mut all, &output::rgb8(&img), 0, (i * ph) as i64);
    }
    let times = (cw as f64 * k as f64) * (ch as f64 * k as f64) / (all.width() as f64 * all.height() as f64);
    Some((all, times))
}

/// Pixels per inch of the photo itself on the chosen paper, before it is enlarged or shrunk to fit.
fn paper_ppi(full: (u32, u32), p: &Params, o: &ExportOpts) -> f32 {
    let (w, h) = print_size(full, p, &ExportOpts { print: [0.0; 3], canvas: [0, 0], long_edge: 0, short_edge: 0, megapixels: 0.0, ..o.clone() });
    let (long, short) = (w.max(h) as f32 / o.print[1].max(0.1), w.min(h) as f32 / o.print[0].max(0.1));
    if o.print_fill { long.min(short) } else { long.max(short) }
}

/// "640 KB", "1.4 MB", "2.1 GB".
pub(super) fn file_size(bytes: u64) -> String {
    match bytes {
        0..1_000_000 => format!("{:.0} KB", (bytes as f64 / 1e3).ceil()),
        1_000_000..1_000_000_000 => format!("{:.1} MB", bytes as f64 / 1e6),
        _ => format!("{:.1} GB", bytes as f64 / 1e9),
    }
}

/// A folder's path with its middle cut out when it is long: where it starts and what it ends in both matter.
fn short_path(p: &str, most: usize) -> String {
    let home = std::env::var(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).unwrap_or_default();
    let p = if !home.is_empty() && p.starts_with(&home) { format!("~{}", &p[home.len()..]) } else { p.to_string() };
    let c: Vec<char> = p.chars().collect();
    if c.len() <= most {
        return p;
    }
    let head = most / 3;
    format!("{}…{}", c[..head].iter().collect::<String>(), c[c.len() - (most - head - 1)..].iter().collect::<String>())
}

/// "about 40 s left", "about 3 min left".
fn time_left(started: Instant, done: usize, total: usize) -> Option<String> {
    let t = started.elapsed().as_secs_f32();
    if done < 2 || t < 4.0 || done >= total {
        return None;
    }
    let s = t / done as f32 * (total - done) as f32;
    Some(if s < 55.0 { format!("about {:.0} s left", (s / 5.0).ceil() * 5.0) } else if s < 5400.0 { format!("about {:.0} min left", (s / 60.0).ceil()) } else { format!("about {:.1} h left", s / 3600.0) })
}

fn hint(ui: &mut Ui, text: impl Into<String>) {
    ui.label(RichText::new(text).size(11.5).color(TEXT2));
}

fn warn(ui: &mut Ui, text: impl Into<String>) {
    ui.label(RichText::new(text).size(11.5).color(WARN));
}

impl App {
    /// The file type of the last print, which `export.json` doesn't hold.
    pub(super) fn restore_print(&mut self) {
        self.export.ext = match self.print.prefs.ext.as_str() { "tif" => "tif", "png" => "png", _ => "jpg" };
        self.export_sets = self.print.prefs.sets;
    }

    /// Open the Print dialog (for a menu or a key): for the open frame, or in Library and Cull for the selection or every frame shown.
    #[allow(dead_code)]
    pub(super) fn open_print(&mut self) {
        if matches!(self.module, Module::Library | Module::Cull) {
            self.export_sel.clear();
            if !self.print_frames().is_empty() {
                self.export_dialog = Some(true);
            }
        } else if self.photo.is_some() {
            self.export_dialog = Some(false);
        } else {
            self.status = "Open a frame first, then print it".into();
        }
    }

    /// Print straight away with the settings and folder of the last print, for the same frames `open_print` would
    /// ask about. Before anything was printed, that is the dialog.
    #[allow(dead_code)]
    pub(super) fn print_again(&mut self, ctx: &egui::Context) {
        let all = matches!(self.module, Module::Library | Module::Cull);
        if !self.print.prefs.used || self.print_place().is_none() {
            self.open_print();
            return;
        }
        self.export_sel.clear();
        let any = if all { !self.print_frames().is_empty() } else { self.photo.is_some() };
        if any && let Some(place) = self.print_place() {
            self.start_print(ctx, all, place);
        }
    }

    /// Where prints go, once that is known.
    fn print_place(&self) -> Option<Place> {
        if self.print.prefs.beside {
            return Some(Place::Beside);
        }
        (!self.print.prefs.dir.is_empty()).then(|| Place::Folder(self.print.prefs.dir.clone().into()))
    }

    /// Print the frames the dialog is about (`all`: the selection or every frame shown, else the open one).
    fn start_print(&mut self, ctx: &egui::Context, all: bool, place: Place) {
        self.commit();
        let files: Vec<PathBuf> = if all { self.print_frames() } else { self.current.iter().cloned().collect() };
        let tree = (all && self.can_print_tree() && self.export.tree).then(|| self.folder.clone()).flatten();
        let live = self.photo.as_ref().zip(self.current.clone()).map(|(ph, path)| Live { path, params: self.params.clone(), orig: ph.orig.clone(), delta: ph.delta.clone() });
        let outs = if self.print.prefs.use_sets {
            output::SETS.iter().zip(self.export_sets).filter(|(_, on)| *on).map(|((name, canvas, long, q), _)| {
                (name.to_lowercase(), ExportOpts { ext: "jpg", hdr: false, canvas: *canvas, long_edge: *long, short_edge: 0, megapixels: 0.0, max_kb: 0, quality: *q, print: [0.0, 0.0, 300.0], ..self.export.clone() })
            }).collect()
        } else {
            vec![(String::new(), self.export.clone())]
        };
        self.print.prefs = PrintPrefs { ext: self.export.ext.into(), sets: self.export_sets, used: true, ..self.print.prefs.clone() };
        self.print.prefs.save();
        self.export.save();
        self.export_sel.clear();
        let files = files.into_iter().enumerate().map(|(i, f)| (i + 1, f)).collect();
        self.queue_print(ctx, Plan { files, tree, place, outs, taken: self.print.prefs.taken, live });
    }

    fn queue_print(&mut self, ctx: &egui::Context, plan: Plan) {
        let total = if plan.tree.is_some() { 0 } else { plan.files.len() * plan.outs.len() };
        let folder = match (&plan.place, plan.files.first(), &plan.tree) {
            (Place::Folder(d), ..) => d.clone(),
            (Place::Beside, _, Some(t)) => t.clone(),
            (Place::Beside, Some((_, f)), _) => plan.place.dir(f),
            _ => PathBuf::new(),
        };
        let st = JobState::new("Printing", "Printed", if plan.outs.len() > 1 { "file" } else { "frame" }, total, folder);
        let plan = Arc::new(plan);
        let p = plan.clone();
        self.spawn_job(ctx, st, Some(plan), move |st, tick| run(&p, st, tick));
    }

    /// Run `work` on a thread, with a card that shows its progress. Jobs run one after the other: two full-size
    /// renders at once need twice the memory and take as long.
    fn spawn_job(&mut self, ctx: &egui::Context, st: Arc<JobState>, plan: Option<Arc<Plan>>, work: impl FnOnce(&JobState, &dyn Fn()) -> Result<(), String> + Send + 'static) {
        static TURN: Mutex<()> = Mutex::new(());
        // A finished card makes room for the new one, unless it still has something to say.
        self.print.jobs.retain(|j| !j.st.over() || j.st.line().1);
        self.print.why = None;
        self.print.jobs.push(Job { st: st.clone(), plan, seen: None });
        let (ctx, tx) = (ctx.clone(), self.tx.clone());
        std::thread::spawn(move || {
            // A download costs neither memory nor processor time, so it doesn't wait.
            let turn = (!st.unit.is_empty()).then(|| TURN.lock().unwrap_or_else(|e| e.into_inner()));
            *st.started.lock().unwrap() = Some(Instant::now());
            ctx.request_repaint();
            let r = if st.stop.load(Relaxed) && turn.is_some() { Err("stopped".into()) } else { caught(|| work(&st, &|| ctx.request_repaint())) };
            *st.end.lock().unwrap() = Some(r);
            drop(turn);
            let _ = tx.send(Msg::Status(st.line().0));
            // A long job ends while you are in another window: the taskbar says so.
            if st.started.lock().unwrap().is_some_and(|t| t.elapsed().as_secs() > 20) {
                ctx.send_viewport_cmd(egui::ViewportCommand::RequestUserAttention(egui::UserAttentionType::Informational));
            }
            ctx.request_repaint();
        });
    }

    /// Subfolders can be printed along when the whole folder is: not for a selection, a filter or a collection.
    fn can_print_tree(&self) -> bool {
        self.folder.is_some() && self.collection.is_none() && self.export_sel.is_empty() && self.lib_multi.len() < 2 && !self.subdirs.is_empty()
            && self.lib_query.trim().is_empty() && self.lib_rating == 0 && self.lib_status == 0 && self.lib_filter == [true; 4]
    }

    // ---------- the dialog ----------

    pub(super) fn export_window(&mut self, ctx: &egui::Context) {
        self.sheet_window(ctx);
        self.gallery_window(ctx);
        self.job_cards(ctx);
        self.failures_window(ctx);
        self.quit_window(ctx);
        let Some(all) = self.export_dialog else { return };
        let frames = if all { self.print_frames() } else { self.current.iter().cloned().collect() };
        let n = frames.len();
        // Print here means a file (JPEG, TIFF, PNG), not paper: the words say so, since the Proof menu talks about printers.
        let title = match (n, frames.first()) {
            (1, Some(f)) => format!("Print {} to a file", f.file_name().unwrap_or_default().to_string_lossy()),
            _ if all && self.export.tree && self.can_print_tree() => "Print this folder and its subfolders to files".into(),
            _ => format!("Print {n} frames to files"),
        };
        let (mut go, mut save_as) = (None, false);
        // Both halves of the dialog work on the app: the body first, then the footer.
        let app = std::cell::RefCell::new(&mut *self);
        let open = dialog_footer(ctx, "print", &title, 440.0, |ui| app.borrow_mut().print_body(ui, all, &frames), |ui| {
            let app = &mut *app.borrow_mut();
            hint(ui, app.print_summary(ui.ctx(), all, &frames));
            if !app.print.oops.is_empty() {
                warn(ui, app.print.oops.as_str());
            }
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                let nothing = n == 0 || (app.print.prefs.use_sets && !app.export_sets.iter().any(|b| *b));
                let tree = all && app.export.tree && app.can_print_tree();
                let label = match app.print_place() {
                    None => "Choose a folder and print…".to_string(),
                    Some(_) if tree => "Print with subfolders".into(),
                    Some(_) if n == 1 => "Print".into(),
                    Some(_) => format!("Print {n} frames"),
                };
                // Enter belongs to the preset's name while one is asked for.
                let naming = app.print.naming.is_some();
                if (naming && primary(ui, &label, !nothing).clicked()) || (!naming && primary_enter(ui, &label, !nothing)) {
                    go = Some(app.print_place());
                }
                if n == 0 {
                    warn(ui, "Every selected frame is a reject");
                } else if nothing {
                    warn(ui, "Tick at least one set");
                } else if !all && !app.print.prefs.use_sets && ui.button("Save as…").on_hover_text("Choose the name and folder for this one file").clicked() {
                    save_as = true;
                }
            });
        });
        if let Some(place) = go {
            // A folder that isn't there any more (a drive that was unplugged) is asked for again.
            let missing = self.folder_missing(ctx);
            let place = if missing { None } else { place }.or_else(|| self.choose_print_folder().then(|| self.print_place()).flatten());
            if let Some(place) = place {
                self.export_dialog = None;
            self.print.oops.clear();
                self.start_print(ctx, all, place);
            }
        } else if save_as {
            if self.save_print_as(ctx) {
                self.export_dialog = None;
            self.print.oops.clear();
            }
        } else if !open {
            self.export_dialog = None;
            self.print.oops.clear();
            self.export_sel.clear();
            // Settings changed and then closed are there next time too.
            self.print.prefs = PrintPrefs { ext: self.export.ext.into(), sets: self.export_sets, ..self.print.prefs.clone() };
            self.print.prefs.save();
            self.export.save();
        }
        if self.export_dialog.is_none() {
            (self.print.naming, self.print.deleted, self.print.sample) = (None, None, None);
        }
    }

    fn print_body(&mut self, ui: &mut Ui, all: bool, frames: &[PathBuf]) {
        ui.spacing_mut().item_spacing.y = 8.0;
        self.print_presets(ui);
        ui.add_space(2.0);
        let mut sets = self.print.prefs.use_sets as usize;
        segmented(ui, &mut sets, &["One file per frame", "Sets for sharing"]);
        self.print.prefs.use_sets = sets == 1;
        if sets == 1 {
            hint(ui, "Each set you tick goes into its own subfolder, as JPEG, padded to its shape with the border colour.");
            for (k, (name, canvas, long, _)) in output::SETS.iter().enumerate() {
                let what = if canvas[0] > 0 { format!("{name}, {} × {} px", canvas[0], canvas[1]) } else { format!("{name}, {long} px on the long edge") };
                switch_row(ui, &what, &mut self.export_sets[k]);
            }
        } else {
            self.print_format(ui, !all);
        }
        ui.add_space(2.0);
        let sets = sets == 1;
        let o = &mut self.export;
        // The rest is set once and then left alone: closed, with what it is set to beside the name.
        let sharp = ["no sharpening", "sharpened for screens", "sharpened for matte paper", "sharpened for glossy paper"][o.out_sharp.min(3) as usize];
        let hdr = !sets && o.ext == "jpg" && o.hdr;
        disclose_with(ui, "Colour space and sharpening", &format!("{}, {sharp}", if hdr { "sRGB" } else { o.space.name() }), "print_colour", |ui| {
            if hdr {
                hint(ui, "HDR JPEGs are always sRGB.");
            } else {
                let mut si = crate::colour::Space::ALL.iter().position(|x| x.0 == o.space).unwrap_or(0);
                segmented(ui, &mut si, &crate::colour::Space::ALL.map(|x| x.1));
                o.space = crate::colour::Space::ALL[si].0;
                if o.space == crate::colour::Space::ProPhoto && (sets || o.ext != "tif") {
                    warn(ui, "ProPhoto is too wide for 8 bits, so smooth skies may show bands. Use 16-bit TIFF instead.");
                } else {
                    hint(ui, format!("{}.{}", o.space.hint(), if o.space == crate::colour::Space::Srgb { "" } else { " The profile is embedded in the file." }));
                }
            }
            ui.add_space(4.0);
            ui.label(caps("Sharpening for"));
            let mut k = o.out_sharp as usize;
            segmented(ui, &mut k, &["None", "Screen", "Matte paper", "Glossy paper"]);
            o.out_sharp = k as u8;
            if k > 0 {
                let mut a = o.out_sharp_amt as usize;
                segmented(ui, &mut a, &["Low", "Standard", "High"]);
                o.out_sharp_amt = a as u8;
                hint(ui, if k == 1 { "A light touch for the final pixel size, for screens and the web." } else { "Made for the paper and its resolution, so it looks a little crisp on screen and right on paper." });
            }
        });
        let logo = Path::new(&o.wm_logo).file_name().map(|n| n.to_string_lossy().to_string());
        let mark = logo.clone().or_else(|| (!o.wm_text.trim().is_empty()).then(|| o.wm_text.trim().to_string()));
        disclose_with(ui, "Watermark", mark.as_deref().unwrap_or("none"), "print_wm", |ui| {
            ui.horizontal(|ui| {
                ui.add_enabled(logo.is_none(), egui::TextEdit::singleline(&mut o.wm_text).hint_text("Text, for example © Your name").desired_width(ui.available_width() - 130.0))
                    .on_disabled_hover_text("The logo is used instead. Remove it to use text");
                if ui.button("Logo image…").on_hover_text("A PNG with transparency works best. It replaces the text").clicked()
                    && let Some(f) = rfd::FileDialog::new().add_filter("Image", &["png", "jpg", "jpeg", "webp"]).pick_file()
                {
                    o.wm_logo = f.display().to_string();
                }
            });
            if let Some(name) = &logo {
                // Looked up when it changes, not every frame.
                if self.print.logo.0 != o.wm_logo {
                    self.print.logo = (o.wm_logo.clone(), Path::new(&o.wm_logo).is_file());
                }
                ui.horizontal(|ui| {
                    ui.label(RichText::new(name).size(12.0)).on_hover_text(&o.wm_logo);
                    if small_action(ui, "Remove", false).clicked() {
                        o.wm_logo.clear();
                    }
                });
                if !self.print.logo.1 {
                    warn(ui, "This logo file isn't there any more, so prints would have no watermark. Choose it again.");
                }
            }
            if mark.is_some() {
                let mut pos = o.wm_pos as usize;
                segmented(ui, &mut pos, &["Bottom right", "Bottom left", "Top right", "Top left", "Centre"]);
                o.wm_pos = pos as u8;
                slider(ui, "Size", &mut o.wm_size, 1.0, 20.0, 4.0, None);
                slider(ui, "Opacity", &mut o.wm_opacity, 10.0, 100.0, 70.0, None);
            }
        });
        // The first frame's name as it will be, so a pattern never has to be guessed.
        let ext = if sets { "jpg" } else { o.ext };
        let sample = frames.first().map(|f| {
            let key = format!("{}|{}|{ext}", o.name, o.roll);
            if self.print.sample.as_ref().is_none_or(|(p, k)| p != f || !k.starts_with(&format!("{key}\n"))) {
                let p = if self.current.as_ref() == Some(f) { self.params.clone() } else { params_for(f) };
                self.print.sample = Some((f.clone(), format!("{key}\n{}.{ext}", crate::export_name(f, &p, o, 1))));
            }
            self.print.sample.as_ref().and_then(|(_, k)| k.split_once('\n')).map(|(_, n)| n.to_string()).unwrap_or_default()
        }).unwrap_or_default();
        disclose_with(ui, "File names", &sample, "print_names", |ui| {
            ui.add(egui::TextEdit::singleline(&mut o.name).hint_text("Pattern, for example Roll {roll}-{n}. Empty keeps the name").desired_width(f32::INFINITY));
            token_chips(ui, &mut o.name);
            if o.name.contains("{roll}") {
                ui.add(egui::TextEdit::singleline(&mut o.roll).hint_text("Roll, if not the one in the roll notes").desired_width(f32::INFINITY));
            }
            // Words in braces that mean nothing are printed as they are, which is never what was meant.
            if let Some(t) = unknown_token(&o.name) {
                warn(ui, format!("{t} isn't one of the names above, so it goes into the file name as it is."));
            }
        });
        let details = [(o.copyright, if self.rights.is_empty() { "title and caption" } else { "copyright" }), (o.meta, "camera and film"), (o.gps, "location")].iter().filter(|d| d.0).map(|d| d.1).collect::<Vec<_>>().join(", ");
        disclose_with(ui, "Details in the file", if details.is_empty() { "none" } else { &details }, "print_details", |ui| {
            switch_row(ui, "Your name, copyright and contact", &mut o.copyright).on_hover_text("From Settings › Your details, plus each photo's title and caption");
            if o.copyright && self.rights.is_empty() {
                hint(ui, "You haven't filled in your details yet. They are in Settings › Your details.");
            }
            switch_row(ui, "Camera, lens, roll and film stock", &mut o.meta).on_hover_text("Also the photo's keywords. Serial numbers are never included");
            switch_row(ui, "Location (GPS), if the photo has one", &mut o.gps).on_hover_text("Off by default, so shared photos don't show where they were taken");
        });
        ui.add_space(2.0);
        self.print_to(ui, all);
    }

    /// Saved presets: pick one, save the settings as one, and update, rename or delete the one in use.
    fn print_presets(&mut self, ui: &mut Ui) {
        // The one these settings are, else the one they came from, changed since.
        let same = |x: &ExportPreset, o: &ExportOpts| x.ext == o.ext && x.opts() == *o;
        let from = self.print.preset.as_ref().and_then(|n| self.export_presets.iter().position(|x| x.name == *n));
        let cur = from.filter(|i| same(&self.export_presets[*i], &self.export)).or_else(|| self.export_presets.iter().position(|x| same(x, &self.export))).or(from);
        let changed = cur.is_some_and(|i| !same(&self.export_presets[i], &self.export));
        let mut act: Option<&str> = None;
        ui.horizontal(|ui| {
            ui.label(caps("Preset"));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if let Some(i) = cur {
                    ui.menu_button("Edit", |ui| {
                        if changed && ui.button(format!("Update {}", self.export_presets[i].name)).on_hover_text("Save these settings over the preset").clicked() {
                            act = Some("update");
                        }
                        if ui.button("Rename…").clicked() {
                            act = Some("rename");
                        }
                        if ui.button("Delete").clicked() {
                            act = Some("delete");
                        }
                    });
                }
                if ui.button("Save preset…").on_hover_text("Save the settings below as a preset").clicked() {
                    act = Some("save");
                }
                let shown = cur.map_or("None".to_string(), |i| format!("{}{}", self.export_presets[i].name, if changed { " (changed)" } else { "" }));
                egui::ComboBox::from_id_salt("export_preset").width(ui.available_width() - 8.0).selected_text(shown).truncate().show_ui(ui, |ui| {
                    if self.export_presets.is_empty() {
                        ui.label(RichText::new("No presets yet. Choose your settings, then Save preset.").size(11.5).color(TEXT3));
                    }
                    for x in &self.export_presets {
                        if picked(ui, cur.is_some_and(|i| self.export_presets[i].name == x.name), &x.name).clicked() {
                            self.export = x.opts();
                            self.print.preset = Some(x.name.clone());
                            (self.print.prefs.use_sets, self.print.naming, self.print.deleted) = (false, None, None);
                        }
                    }
                });
            });
        });
        let mut save = false;
        match (act, cur) {
            (Some("save"), _) => self.print.naming = Some((false, String::new())),
            (Some("rename"), Some(i)) => {
                self.print.preset = Some(self.export_presets[i].name.clone());
                self.print.naming = Some((true, self.export_presets[i].name.clone()));
            }
            (Some("update"), Some(i)) => {
                self.export_presets[i] = ExportPreset::of(&self.export_presets[i].name, &self.export);
                save = true;
            }
            (Some("delete"), Some(i)) => {
                self.print.deleted = Some(self.export_presets.remove(i));
                (self.print.preset, self.print.naming) = (None, None);
                save = true;
            }
            _ => {}
        }
        if let Some((renaming, mut name)) = self.print.naming.take() {
            let mut done = false;
            let clean = name.trim().to_string();
            let old = self.print.preset.clone().filter(|_| renaming);
            // Saving under a name that is there replaces that preset, and says so first. Renaming onto one can't.
            let clash = !clean.is_empty() && self.export_presets.iter().any(|x| x.name.eq_ignore_ascii_case(&clean) && old.as_ref().is_none_or(|o| *o != x.name));
            let ok = !clean.is_empty() && !(renaming && clash);
            ui.horizontal(|ui| {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let cancel = ui.button("Cancel").clicked();
                    let press = ui.add_enabled(ok, egui::Button::new(if renaming { "Rename" } else if clash { "Replace" } else { "Save" })).clicked();
                    let r = ui.add(egui::TextEdit::singleline(&mut name).hint_text("Name, for example Lab prints").desired_width(f32::INFINITY));
                    focus_first(ui, "preset_name", &r);
                    let (enter, esc) = if r.has_focus() || r.lost_focus() { ui.input_mut(|i| (i.consume_key(egui::Modifiers::NONE, egui::Key::Enter), i.consume_key(egui::Modifiers::NONE, egui::Key::Escape))) } else { (false, false) };
                    if (press || enter) && ok {
                        match old.and_then(|o| self.export_presets.iter_mut().find(|x| x.name == o)) {
                            Some(x) => x.name = clean.clone(),
                            None => {
                                self.export_presets.retain(|x| !x.name.eq_ignore_ascii_case(&clean));
                                self.export_presets.push(ExportPreset::of(&clean, &self.export));
                            }
                        }
                        self.print.preset = Some(clean.clone());
                        (save, done) = (true, true);
                    } else if enter {
                        r.request_focus();
                    }
                    done |= cancel || esc;
                });
            });
            if clash {
                warn(ui, if renaming { format!("There is already a preset called {clean}.") } else { format!("Replaces the settings saved as {clean}.") });
            }
            if !done {
                self.print.naming = Some((renaming, name));
            }
        }
        if let Some(x) = self.print.deleted.clone() {
            ui.horizontal(|ui| {
                hint(ui, format!("Deleted {}.", x.name));
                if small_action(ui, "Undo", false).clicked() {
                    self.export = x.opts();
                    self.print.preset = Some(x.name.clone());
                    self.export_presets.push(x);
                    self.print.deleted = None;
                    save = true;
                }
            });
        }
        if save {
            self.export_presets.sort_by_key(|x| x.name.to_lowercase());
            if let Err(e) = ExportPreset::save_all(&self.export_presets) {
                self.status = format!("Could not save presets: {e}");
            }
        }
    }

    /// File type, size in pixels and how much the file is squeezed.
    fn print_format(&mut self, ui: &mut Ui, one: bool) {
        let full = self.photo.as_ref().filter(|_| one).map(|ph| ph.orig.dimensions());
        let o = &mut self.export;
        ui.add_space(4.0);
        ui.label(caps("Format"));
        let exts = ["jpg", "tif", "png"];
        let mut i = exts.iter().position(|e| *e == o.ext).unwrap_or(0);
        segmented(ui, &mut i, &["JPEG", "TIFF 16-bit", "PNG"]);
        o.ext = exts[i];
        if o.ext == "jpg" {
            let mut q = o.quality as f32;
            if slider(ui, "Quality", &mut q, 50.0, 100.0, 92.0, None) {
                o.quality = q as u8;
            }
            switch_row(ui, "HDR (gain map)", &mut o.hdr).on_hover_text("Adds a gain map to the JPEG. HDR screens (recent phones, Macs, Chrome) show brighter highlights; every other viewer shows the normal picture");
            if o.hdr {
                hint(ui, "Highlights glow up to 2 stops brighter on HDR screens, such as recent phones, Macs and Chrome. Everywhere else it shows as a normal JPEG. A file size limit doesn't apply to HDR.");
            } else {
                let mut on = o.max_kb > 0;
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Limit file size").size(12.0).color(LABEL)).on_hover_text("Lowers the quality until each file fits, for sites and forms with an upload limit");
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        switch_named(ui, "Limit file size", &mut on);
                        if on {
                            o.max_kb = if o.max_kb == 0 { 1000 } else { o.max_kb };
                            number(ui, "Largest file, in kilobytes", &mut o.max_kb, 20..=100_000, 10.0, 0, "KB");
                        }
                    });
                });
                if !on {
                    o.max_kb = 0;
                }
            }
        }
        ui.add_space(4.0);
        ui.label(caps("Size"));
        let sizes = [0, 4096, 2048, 1080];
        let printing = o.print[0] > 0.0;
        let custom = o.short_edge > 0 || o.megapixels > 0.0 || !sizes.contains(&o.long_edge);
        let mut j = if printing { 5 } else if custom { 4 } else { sizes.iter().position(|v| *v == o.long_edge).unwrap_or(0) };
        segmented(ui, &mut j, &["Full", "4096", "2048", "1080", "Custom", "Paper"]);
        if j == 4 {
            o.print[0] = 0.0;
            // Custom: long edge, short edge or megapixels, typed in.
            let mut by = if o.short_edge > 0 { 1 } else if o.megapixels > 0.0 { 2 } else { 0 };
            let was = by;
            segmented(ui, &mut by, &["Long edge", "Short edge", "Megapixels"]);
            if by != was || !custom {
                let px = [o.long_edge, o.short_edge].into_iter().find(|v| *v > 0 && !sizes.contains(v)).unwrap_or(3000);
                (o.long_edge, o.short_edge, o.megapixels) = match by { 1 => (0, px.min(20000), 0.0), 2 => (0, 0, 12.0), _ => (px.max(1), 0, 0.0) };
            }
            ui.horizontal(|ui| {
                match by {
                    1 => number(ui, "Short edge in pixels", &mut o.short_edge, 16..=60000, 10.0, 0, "px"),
                    2 => number(ui, "Megapixels", &mut o.megapixels, 0.1..=400.0, 0.1, 1, "MP"),
                    _ => number(ui, "Long edge in pixels", &mut o.long_edge, 16..=60000, 10.0, 0, "px"),
                };
                hint(ui, match by { 1 => "on the shorter side", 2 => "in total, keeping the shape", _ => "on the longer side" });
            });
        } else if j == 5 {
            (o.short_edge, o.megapixels, o.long_edge) = (0, 0.0, 0);
            if !printing {
                let (_, a, b) = output::PAPERS[2];
                o.print = [a, b, o.print[2].max(72.0)];
            }
            let cur = output::PAPERS.iter().position(|p| (p.1 - o.print[0]).abs() < 0.01 && (p.2 - o.print[1]).abs() < 0.01).unwrap_or(2);
            let mut pi = cur;
            ui.horizontal(|ui| {
                egui::ComboBox::from_id_salt("paper").width(130.0).selected_text(output::PAPERS[pi].0).show_ui(ui, |ui| {
                    for (k, p) in output::PAPERS.iter().enumerate() {
                        pick(ui, &mut pi, k, p.0);
                    }
                });
                let dpis = [240.0, 300.0, 360.0];
                let mut di = dpis.iter().position(|d| *d == o.print[2]).unwrap_or(1);
                segmented(ui, &mut di, &["240 dpi", "300 dpi", "360 dpi"]);
                o.print[2] = dpis[di];
            });
            if pi != cur {
                (o.print[0], o.print[1]) = (output::PAPERS[pi].1, output::PAPERS[pi].2);
            }
            switch_row(ui, "Fill the paper (crop)", &mut o.print_fill);
            hint(ui, if o.print_fill { "Turned to match the photo, which is cropped to the paper's shape." } else { "Turned to match the photo. White margins fill the difference in shape." });
            if let Some(full) = full {
                let ppi = paper_ppi(full, &self.params, o);
                if ppi < 150.0 {
                    warn(ui, format!("This frame has only {ppi:.0} pixels per inch at that size, so it will look soft. 200 or more is safe."));
                }
            }
        } else {
            (o.short_edge, o.megapixels) = (0, 0.0);
            o.print[0] = 0.0;
            o.long_edge = sizes[j];
        }
    }

    /// Where the files go, and what happens when one is already there.
    fn print_to(&mut self, ui: &mut Ui, all: bool) {
        ui.add_space(4.0);
        ui.label(caps("Print to"));
        let mut place = self.print.prefs.beside as usize;
        segmented(ui, &mut place, &["A folder", "Next to the photos"]);
        self.print.prefs.beside = place == 1;
        if place == 1 {
            hint(ui, format!("Into a folder called {BESIDE}, beside each photo. It is made if it isn't there."));
        } else {
            let dir = self.print.prefs.dir.clone();
            ui.horizontal(|ui| {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui.button(if dir.is_empty() { "Choose…" } else { "Change…" }).clicked() {
                        self.choose_print_folder();
                    }
                    ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                        if dir.is_empty() {
                            ui.label(RichText::new("No folder chosen yet").size(12.5).color(TEXT3));
                        } else {
                            ui.add(egui::Label::new(RichText::new(short_path(&dir, 44)).size(12.5)).truncate()).on_hover_text(&dir);
                        }
                    });
                });
            });
            if self.folder_missing(ui.ctx()) {
                warn(ui, "This folder isn't there now. Choose another, or plug its drive back in.");
            }
        }
        if all && self.can_print_tree() {
            switch_row(ui, "Include subfolders, keeping the folder tree", &mut self.export.tree);
        }
        ui.horizontal(|ui| {
            ui.label(RichText::new("If the name is taken").size(12.0).color(LABEL));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let mut t = self.print.prefs.taken.min(2) as usize;
                segmented(ui, &mut t, &["Add a number", "Replace", "Skip"]);
                self.print.prefs.taken = t as u8;
            });
        });
        match self.print.prefs.taken {
            1 => hint(ui, "Replaces files of the same name in that folder. Your originals, and anything in a folder you print from, are never replaced."),
            2 => hint(ui, "Frames already printed there are left out, so an interrupted print can carry on."),
            _ => {}
        }
    }

    /// One line above the button: how many, how big.
    fn print_summary(&mut self, ctx: &egui::Context, all: bool, frames: &[PathBuf]) -> String {
        let o = &self.export;
        let sets = self.print.prefs.use_sets;
        // How many frames the subfolders hold isn't known until they are read, so no number is given.
        let tree = all && o.tree && self.can_print_tree();
        let kind = match (sets, o.ext) { (true, _) | (_, "jpg") => "JPEG", (_, "tif") => "16-bit TIFF", _ => "PNG" };
        if sets {
            let k = self.export_sets.iter().filter(|b| **b).count();
            if tree {
                return format!("Every frame in this folder and its subfolders but rejects, {k} JPEG file{} for each", if k == 1 { "" } else { "s" });
            }
            return format!("{} JPEG file{}, {k} for each frame", frames.len() * k, if frames.len() * k == 1 { "" } else { "s" });
        }
        let rejects = if all { self.print_rejects() } else { 0 };
        let rejects = if rejects > 0 { format!(". {rejects} reject{} left out", if rejects == 1 { "" } else { "s" }) } else { String::new() };
        if !all && let Some(full) = self.photo.as_ref().map(|ph| ph.orig.dimensions()) {
            let (w, h) = print_size(full, &self.params, o);
            let px = w as usize * h as usize;
            let size = match o.ext {
                "tif" => Some(px as u64 * 6),
                "jpg" if !o.hdr => self.jpeg_weight(ctx).map(|b| if o.max_kb > 0 { b.min(o.max_kb as u64 * 1000) } else { b }),
                _ => None,
            };
            return format!("{kind}, {w} × {h} px{}", size.map(|b| format!(", about {}", file_size(b))).unwrap_or_default());
        }
        let size = if o.print[0] > 0.0 {
            format!("{:.0} × {:.0} px", o.print[0] * o.print[2], o.print[1] * o.print[2])
        } else if o.megapixels > 0.0 {
            format!("{} megapixels at most", (o.megapixels * 10.0).round() / 10.0)
        } else if o.short_edge > 0 {
            format!("{} px on the short edge at most", o.short_edge)
        } else if o.long_edge > 0 {
            format!("{} px on the long edge at most", o.long_edge)
        } else {
            "full size".into()
        };
        if tree {
            return format!("Every frame in this folder and its subfolders but rejects. {kind}, {size}");
        }
        format!("{} {kind} file{}, {size}{rejects}", frames.len(), if frames.len() == 1 { "" } else { "s" })
    }

    /// The open photo's size in bytes as a JPEG with these settings, measured in the background (`weigh`). While a
    /// new one is measured the last stays on show.
    fn jpeg_weight(&self, ctx: &egui::Context) -> Option<u64> {
        let ph = self.photo.as_ref()?;
        let mut w = self.print.weight.lock().unwrap();
        let photo = Arc::downgrade(&ph.full);
        let same_photo = w.of.as_ref().is_some_and(|o| o.0.ptr_eq(&photo) && o.1 == self.params);
        if !w.busy && !(same_photo && w.of.as_ref().is_some_and(|o| o.2 == self.export)) {
            w.busy = true;
            let key = (photo, self.params.clone(), self.export.clone());
            let same = same_photo && w.of.as_ref().is_some_and(|o| o.2 == ExportOpts { quality: o.2.quality, max_kb: o.2.max_kb, ..key.2.clone() });
            let pixels = w.pixels.take().filter(|_| same);
            let (slot, ctx, full, preview) = (self.print.weight.clone(), ctx.clone(), ph.full.clone(), ph.preview.clone());
            std::thread::spawn(move || {
                let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    let px = pixels.or_else(|| weigh(&full, &preview, &key.1, &key.2));
                    let bytes = px.as_ref().and_then(|(img, times)| {
                        let b = crate::jpeg::encode(img.as_raw(), img.width(), img.height(), 3, key.2.quality.clamp(1, 100), None).ok()?;
                        Some((b.len() as f64 * times) as u64)
                    });
                    (px, bytes)
                }));
                let (pixels, bytes) = r.unwrap_or_default();
                *slot.lock().unwrap() = Weight { of: Some(key), pixels, bytes, busy: false };
                ctx.request_repaint();
            });
        }
        w.bytes.filter(|_| same_photo)
    }

    /// Rejected frames among those that would be printed.
    fn print_rejects(&self) -> usize {
        let rejected = |f: &&PathBuf| self.meta.get(*f).is_some_and(|m| m.flag < 0);
        if !self.export_sel.is_empty() { self.export_sel.iter().filter(rejected).count() } else if self.lib_multi.len() >= 2 { self.lib_multi.iter().filter(rejected).count() } else { self.lib_visible().iter().filter(rejected).count() }
    }

    /// Whether the chosen folder is known to be gone (looked up on a thread, once per folder and dialog).
    fn folder_missing(&self, ctx: &egui::Context) -> bool {
        let dir = &self.print.prefs.dir;
        if self.print.prefs.beside || dir.is_empty() {
            return false;
        }
        let mut f = self.print.folder.lock().unwrap();
        if f.0 != *dir {
            *f = (dir.clone(), None);
            let (slot, dir, ctx) = (self.print.folder.clone(), dir.clone(), ctx.clone());
            std::thread::spawn(move || {
                let there = Path::new(&dir).is_dir();
                let mut f = slot.lock().unwrap();
                if f.0 == dir {
                    f.1 = Some(there);
                }
                ctx.request_repaint();
            });
        }
        f.1 == Some(false)
    }

    /// Ask for the folder prints go to. False = cancelled.
    fn choose_print_folder(&mut self) -> bool {
        let mut d = rfd::FileDialog::new().set_title("Where to put the prints");
        if !self.print.prefs.dir.is_empty() {
            d = d.set_directory(&self.print.prefs.dir);
        }
        let Some(dir) = d.pick_folder() else { return false };
        self.print.prefs.dir = dir.to_string_lossy().to_string();
        self.print.prefs.beside = false;
        self.print.prefs.save();
        true
    }

    /// Print the open frame to a name and folder picked in the system's save dialog. False = cancelled.
    fn save_print_as(&mut self, ctx: &egui::Context) -> bool {
        let Some(cur) = self.current.clone() else { return false };
        let ext = self.export.ext;
        let mut stem = crate::export_name(&cur, &self.params, &self.export, 1);
        // A JPEG, PNG or TIFF would be offered its own name: suggest "-edit", so one click can't replace it.
        if self.export.name.trim().is_empty() && !load::is_raw(load::copy_of(&cur).as_deref().unwrap_or(&cur)) {
            stem += "-edit";
        }
        let mut d = rfd::FileDialog::new().set_file_name(format!("{stem}.{ext}")).add_filter(ext.to_uppercase(), &[ext]);
        if !self.print.prefs.dir.is_empty() {
            d = d.set_directory(&self.print.prefs.dir);
        }
        self.print.oops.clear();
        let Some(out) = d.save_file() else { return false };
        match save_target(&out, &[&self.files[..], std::slice::from_ref(&cur)].concat(), ext) {
            Ok(out) => {
                let dir = out.parent().unwrap_or(Path::new(".")).to_path_buf();
                self.commit();
                self.export.save();
                let Some(ph) = &self.photo else { return false };
                let (live, o) = (Live { path: cur.clone(), params: self.params.clone(), orig: ph.orig.clone(), delta: ph.delta.clone() }, self.export.clone());
                let st = JobState::new("Printing", "Printed", "frame", 1, dir);
                self.spawn_job(ctx, st, None, move |st, tick| {
                    let base = scan::prepare_ir((*live.orig).clone(), &live.path, &live.params);
                    let src = match (&live.delta, live.params.ai_nr > 0.0) {
                        (Some(d), true) => denoise::apply_delta(&base, d, live.params.ai_nr / 100.0),
                        (None, true) => denoise::prepare(base, &live.path, &live.params)?,
                        _ => base,
                    };
                    write_export(&src, &live.params, &o, &out, &live.path)?;
                    *st.open.lock().unwrap() = Some(out);
                    st.done.store(1, Relaxed);
                    tick();
                    Ok(())
                });
                true
            }
            Err(e) => {
                self.print.oops = e;
                false
            }
        }
    }

    // ---------- progress ----------

    /// The work running and just finished, over the bottom of the picture: how far, how long still, Stop; then
    /// where it went. A card leaves by itself once someone has been back at the computer for a while, unless
    /// something failed.
    fn job_cards(&mut self, ctx: &egui::Context) {
        if self.print.jobs.is_empty() {
            return;
        }
        let now_used = ctx.input(|i| i.pointer.is_moving() || !i.events.is_empty());
        for j in &mut self.print.jobs {
            if j.st.over() && now_used && j.seen.is_none() {
                j.seen = Some(Instant::now());
            }
        }
        self.print.jobs.retain(|j| j.st.line().1 || j.seen.is_none_or(|t| t.elapsed().as_secs() < 12));
        if self.print.jobs.iter().any(|j| j.seen.is_some()) {
            ctx.request_repaint_after(std::time::Duration::from_secs(2));
        }
        // Between the side panels, above the filmstrip where there is one.
        let (left, right) = match self.module { Module::Library => (260.0, 320.0), Module::Cull => (0.0, 280.0), _ => (260.0, RIGHT_W) };
        let up = if matches!(self.module, Module::Library) { 16.0 } else { 100.0 };
        let (mut close, mut why, mut open) = (None, None, None);
        egui::Area::new(egui::Id::unique("job_cards")).anchor(Align2::CENTER_BOTTOM, vec2((left - right) / 2.0, -up)).order(egui::Order::Middle).show(ctx, |ui| {
            for (k, j) in self.print.jobs.iter().enumerate() {
                let st = &j.st;
                egui::Frame::new().fill(PANEL).stroke(Stroke::new(1.0, BTN_BORDER)).corner_radius(4).inner_margin(egui::Margin::symmetric(14, 10)).show(ui, |ui| {
                    ui.set_width(400.0);
                    let (line, bad) = st.line();
                    let over = st.over();
                    ui.horizontal(|ui| {
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if over {
                                if ghost(ui, "×", false).on_hover_text("Close").clicked() {
                                    close = Some(k);
                                }
                                let to = st.folder.lock().unwrap().clone();
                                let page = st.open.lock().unwrap().clone().filter(|p| p.extension().is_some_and(|e| e == "html"));
                                // Not after a failure, nor for a download: there is nothing in it to look at.
                                let made = !st.unit.is_empty() && !matches!(*st.end.lock().unwrap(), Some(Err(_)));
                                if made && to.is_dir() && ui.button("Open folder").on_hover_text(to.display().to_string()).clicked() {
                                    open = Some(to);
                                }
                                if let Some(p) = page
                                    && ui.button("Open page").clicked()
                                {
                                    open = Some(p);
                                }
                                if !st.failed.lock().unwrap().is_empty() && ui.button("See why…").clicked() {
                                    why = Some(st.clone());
                                }
                            } else if !st.stop.load(Relaxed) && ui.button("Stop").on_hover_text("Finish the one in hand and stop. What is done stays").clicked() {
                                st.stop.store(true, Relaxed);
                                if st.unit.is_empty() {
                                    denoise::STOP_DOWNLOAD.store(true, Relaxed);
                                }
                            }
                            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                                ui.add(egui::Label::new(RichText::new(&line).size(12.5).color(if bad { WARN } else { TEXT })).wrap());
                            });
                        });
                    });
                    if !over {
                        let (done, total) = (st.done.load(Relaxed), st.total.load(Relaxed).max(1));
                        let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 3.0), Sense::hover());
                        ui.painter().rect_filled(r, 0.0, BORDER);
                        ui.painter().rect_filled(Rect::from_min_size(r.min, vec2(r.width() * (done as f32 / total as f32).min(1.0), r.height())), 0.0, BONE);
                        let started = *st.started.lock().unwrap();
                        if let Some(t) = started.and_then(|t| {
                            // Frames that were already there took no time and say nothing about the rest.
                            let skipped = st.skipped.load(Relaxed);
                            time_left(t, done.saturating_sub(skipped), total.saturating_sub(skipped))
                        }) {
                            hint(ui, t);
                        }
                    }
                });
                ui.add_space(6.0);
            }
        });
        if let Some(p) = open
            && let Err(e) = crate::editors::open_with_system(&p)
        {
            self.status = format!("Could not open the folder: {e}");
        }
        if why.is_some() {
            self.print.why = why;
        }
        if let Some(k) = close {
            self.print.jobs.remove(k);
        }
    }

    /// Which frames failed and why, with a way to try only those again.
    fn failures_window(&mut self, ctx: &egui::Context) {
        let Some(st) = self.print.why.clone() else { return };
        let plan = self.print.jobs.iter().find(|j| Arc::ptr_eq(&j.st, &st)).and_then(|j| j.plan.clone());
        let failed = st.failed.lock().unwrap().clone();
        let name = |f: &Path| f.file_name().unwrap_or_default().to_string_lossy().to_string();
        let mut again = false;
        let open = dialog_footer(ctx, "print_failed", &format!("{} failed", st.count(failed.len())), 440.0, |ui| {
            // Hundreds of frames usually fail for one reason (a full disk): said once, with the frames under it.
            let mut reasons: Vec<(&str, Vec<String>)> = vec![];
            for (_, f, why) in &failed {
                match reasons.iter_mut().find(|(w, _)| w == why) { Some((_, v)) => v.push(name(f)), None => reasons.push((why, vec![name(f)])) }
            }
            for (why, files) in reasons {
                let mut w = why.to_string();
                if let Some(c) = w.get(..1) {
                    w = c.to_uppercase() + &w[1..];
                }
                ui.label(RichText::new(w).size(12.5).color(TEXT));
                let more = files.len().saturating_sub(20);
                hint(ui, format!("{}{}", files.iter().take(20).cloned().collect::<Vec<_>>().join(", "), if more > 0 { format!(" and {more} more") } else { String::new() }));
                ui.add_space(6.0);
            }
        }, |ui| {
            ui.horizontal(|ui| {
                if plan.is_some() && primary(ui, "Try these again", true).clicked() {
                    again = true;
                }
                if ui.button("Copy the list").clicked() {
                    ctx.copy_text(failed.iter().map(|(_, f, w)| format!("{}: {w}", f.display())).collect::<Vec<_>>().join("\n"));
                }
            });
        });
        if again && let Some(p) = plan {
            let mut files: Vec<(usize, PathBuf)> = vec![];
            for (n, f, _) in failed {
                if !files.iter().any(|(_, x)| *x == f) {
                    files.push((n, f));
                }
            }
            self.print.jobs.retain(|j| !Arc::ptr_eq(&j.st, &st));
            let live = self.photo.as_ref().zip(self.current.clone()).map(|(ph, path)| Live { path, params: self.params.clone(), orig: ph.orig.clone(), delta: ph.delta.clone() });
            // Into the folder the first try used; for a folder tree that is the photo's own subfolder.
            if let (Some(src), Place::Folder(d)) = (&p.tree, &p.place) {
                for (rel, group) in files.into_iter().fold(Vec::<(PathBuf, Vec<(usize, PathBuf)>)>::new(), |mut v, (n, f)| {
                    let rel = f.parent().and_then(|x| x.strip_prefix(src).ok()).unwrap_or(Path::new("")).to_path_buf();
                    match v.iter_mut().find(|(r, _)| *r == rel) { Some((_, g)) => g.push((n, f)), None => v.push((rel, vec![(n, f)])) }
                    v
                }) {
                    self.queue_print(ctx, Plan { files: group, tree: None, place: Place::Folder(d.join(rel)), outs: p.outs.clone(), taken: p.taken, live: live.clone() });
                }
            } else {
                self.queue_print(ctx, Plan { files, tree: None, place: p.place.clone(), outs: p.outs.clone(), taken: p.taken, live });
            }
            self.print.why = None;
        }
        if !open {
            self.print.why = None;
        }
    }

    /// Closing the window while something is being made would leave half of it: ask, and stop cleanly.
    fn quit_window(&mut self, ctx: &egui::Context) {
        let busy = self.print.jobs.iter().any(|j| !j.st.over());
        if ctx.input(|i| i.viewport().close_requested()) && busy {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.print.quit.get_or_insert(false);
        }
        let Some(stopping) = self.print.quit else { return };
        if !busy {
            // Done, or stopped cleanly. Without an answer yet the app stays: closing it can be asked for again.
            self.print.quit = None;
            if stopping {
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
            return;
        }
        let mut stop = false;
        let lines: Vec<String> = self.print.jobs.iter().filter(|j| !j.st.over()).map(|j| j.st.line().0).collect();
        let keep = dialog(ctx, "quit", "Still working", 360.0, |ui| {
            for l in &lines {
                ui.label(RichText::new(l).size(12.5));
            }
            ui.add_space(8.0);
            if stopping {
                hint(ui, "Ferrotype closes as soon as this one is finished.");
                return;
            }
            ui.horizontal(|ui| {
                if ui.button("Stop and quit").on_hover_text("Finishes the one in hand first. What is done stays").clicked() {
                    stop = true;
                }
                if primary_enter(ui, "Keep working", true) {
                    ui.close();
                }
            });
        });
        if stop {
            for j in &self.print.jobs {
                j.st.stop.store(true, Relaxed);
            }
            denoise::STOP_DOWNLOAD.store(true, Relaxed);
            self.print.quit = Some(true);
        } else if !keep && !stopping {
            self.print.quit = None;
        }
    }

    // ---------- contact sheet, web gallery, downloads ----------

    /// The frames a contact sheet or gallery is made of: the selection, else every frame shown.
    fn share_frames(&self) -> Vec<PathBuf> {
        if self.lib_multi.len() < 2 {
            return self.lib_visible();
        }
        let mut f = self.lib_multi.clone();
        load::sort_photos(&mut f);
        f
    }

    /// What this roll or collection is called, for a title or a file name.
    fn share_title(&self) -> String {
        match (&self.collection, &self.folder) {
            (Some(c), _) => c.clone(),
            (None, Some(d)) => d.file_name().unwrap_or_default().to_string_lossy().to_string(),
            _ => "Photos".into(),
        }
    }

    pub(super) fn make_contact_sheet(&mut self) {
        self.print.sheet_open = true;
    }

    fn sheet_window(&mut self, ctx: &egui::Context) {
        if !self.print.sheet_open {
            return;
        }
        let files = self.share_frames();
        let mut go = false;
        let o = &mut self.print.prefs.sheet;
        let open = dialog(ctx, "sheet", "Contact sheet", 380.0, |ui| {
            hint(ui, "One JPEG of the frames in rows, like a darkroom contact print. Edits, crops and conversions show.");
            ui.add_space(4.0);
            let mut cols = o.cols.clamp(3, 10) as f32;
            if slider_step(ui, "Frames a row", None, &mut cols, 3.0, 10.0, 6.0, None, Some(1.0)) {
                o.cols = cols as u32;
            }
            ui.horizontal(|ui| {
                ui.label(RichText::new("Paper").size(12.0).color(LABEL));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let mut w = o.white as usize;
                    segmented(ui, &mut w, &["Black", "White"]);
                    o.white = w == 1;
                });
            });
            ui.horizontal(|ui| {
                ui.label(RichText::new("Under each frame").size(12.0).color(LABEL));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let mut c = o.caption.min(2) as usize;
                    segmented(ui, &mut c, &["Number and name", "Number", "Nothing"]);
                    o.caption = c as u8;
                });
            });
            ui.add_space(4.0);
            let pages = files.len().div_ceil((o.cols.clamp(1, files.len().max(1) as u32) * 10) as usize).max(1);
            hint(ui, format!("{} frame{} on {pages} page{}{}", files.len(), if files.len() == 1 { "" } else { "s" }, if pages == 1 { "" } else { "s" }, if pages > 1 { ", saved as separate files" } else { "" }));
            ui.add_space(4.0);
            if !self.print.oops.is_empty() {
                warn(ui, self.print.oops.as_str());
            }
            go = primary_enter(ui, "Save contact sheet…", !files.is_empty());
        });
        if go {
            self.print.oops.clear();
            let name = format!("{}-contact.jpg", crate::gallery::slug(&self.share_title()));
            let mut d = rfd::FileDialog::new().set_file_name(name).add_filter("JPEG", &["jpg"]);
            if !self.print.prefs.share_dir.is_empty() {
                d = d.set_directory(&self.print.prefs.share_dir);
            }
            match d.save_file().map(|out| save_target(&out, &[&self.files[..], &files[..]].concat(), "jpg")) {
                Some(Ok(out)) => {
                    self.print.sheet_open = false;
                    self.start_sheet(ctx, files, out);
                }
                Some(Err(e)) => self.print.oops = e,
                None => {}
            }
        } else if !open {
            self.print.oops.clear();
            self.print.sheet_open = false;
            self.print.prefs.save();
        }
    }

    fn start_sheet(&mut self, ctx: &egui::Context, files: Vec<PathBuf>, out: PathBuf) {
        self.commit(); // the open frame's edits show on the sheet
        let dir = out.parent().unwrap_or(Path::new(".")).to_path_buf();
        self.print.prefs.share_dir = dir.to_string_lossy().to_string();
        self.print.prefs.save();
        let st = JobState::new("Contact sheet: frame", "Contact sheet saved with", "frame", files.len(), dir);
        let o = self.print.prefs.sheet;
        let ctx2 = ctx.clone();
        self.spawn_job(ctx, st, None, move |st, _| {
            let made = crate::save_contact_sheets_with(&files, o, &out, &|| {
                st.done.fetch_add(1, Relaxed);
                ctx2.request_repaint();
                !st.stop.load(Relaxed)
            })?;
            if made.is_empty() {
                return Err("stopped".into());
            }
            *st.open.lock().unwrap() = made.first().cloned();
            Ok(())
        });
    }

    pub(super) fn make_gallery(&mut self, _ctx: &egui::Context) {
        self.print.gallery = Some(self.share_title());
    }

    fn gallery_window(&mut self, ctx: &egui::Context) {
        let Some(mut title) = self.print.gallery.take() else { return };
        let files = self.share_frames();
        let mut go = false;
        let p = &mut self.print.prefs;
        let open = dialog(ctx, "gallery", "Web gallery", 380.0, |ui| {
            hint(ui, "A folder with a web page, the photos and their thumbnails. Upload the folder to any web host, or open the page from your disk.");
            ui.add_space(4.0);
            ui.label(caps("Title"));
            let r = ui.add(egui::TextEdit::singleline(&mut title).desired_width(f32::INFINITY));
            focus_first(ui, "gallery", &r);
            let enter = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            ui.label(caps("Photo size"));
            let sizes = [1600, 2048, 3000];
            let mut i = sizes.iter().position(|s| *s == p.gallery_px).unwrap_or(1);
            segmented(ui, &mut i, &["1600 px", "2048 px", "3000 px"]);
            p.gallery_px = sizes[i];
            switch_row(ui, "Show the camera, lens, roll and film stock", &mut p.gallery_details).on_hover_text("Under each photo on the page, and written into the JPEGs. Location is never included");
            ui.add_space(4.0);
            hint(ui, format!("{} photo{}, into a new folder called {}-gallery", files.len(), if files.len() == 1 { "" } else { "s" }, crate::gallery::slug(&title)));
            ui.add_space(4.0);
            go = primary_enter(ui, "Choose where and make it…", !files.is_empty()) || (enter && !files.is_empty());
        });
        if go {
            let mut d = rfd::FileDialog::new().set_title("Where to put the gallery folder");
            if !p.share_dir.is_empty() {
                d = d.set_directory(&p.share_dir);
            }
            if let Some(parent) = d.pick_folder() {
                self.start_gallery(ctx, files, parent, title);
                return;
            }
        } else if !open {
            self.print.prefs.save();
            return;
        }
        self.print.gallery = Some(title);
    }

    fn start_gallery(&mut self, ctx: &egui::Context, files: Vec<PathBuf>, parent: PathBuf, title: String) {
        self.commit();
        self.print.prefs.share_dir = parent.to_string_lossy().to_string();
        self.print.prefs.save();
        let title = if title.trim().is_empty() { "Photos".to_string() } else { title.trim().to_string() };
        let o = crate::gallery::Options { title, size: self.print.prefs.gallery_px, details: self.print.prefs.gallery_details, ..Default::default() };
        let st = JobState::new("Web gallery: photo", "Web gallery saved with", "photo", files.len(), parent.clone());
        self.spawn_job(ctx, st, None, move |st, tick| {
            let dir = crate::gallery::new_folder(&parent, &o.title)?;
            *st.folder.lock().unwrap() = dir.clone();
            let (page, failed) = crate::gallery::make_until(&files, &dir, &o, &st.stop, &|_| {
                st.done.fetch_add(1, Relaxed);
                tick();
            })?;
            for (f, e) in failed {
                st.fail(0, &f, e);
            }
            *st.open.lock().unwrap() = Some(page);
            Ok(())
        });
    }

    /// Download AI denoise, with a card that shows how far it is and can stop it.
    pub(super) fn install_ai(&mut self, ctx: &egui::Context) {
        if self.ai_busy {
            return;
        }
        self.ai_busy = true;
        denoise::STOP_DOWNLOAD.store(false, Relaxed);
        let st = JobState::new("Downloading AI denoise", "AI denoise is ready to use", "", 1000, denoise::dir().unwrap_or_default());
        let tx = self.tx.clone();
        self.spawn_job(ctx, st, None, move |st, tick| {
            let r = denoise::install(&|f, _| {
                st.done.store((f * 1000.0) as usize, Relaxed);
                tick();
            });
            let _ = tx.send(Msg::AiInstalled(r.clone()));
            r.map_err(|e| e.trim_start_matches("download failed: ").to_string())
        });
    }
}

/// A word in braces in a file name pattern that isn't one of the tokens.
fn unknown_token(pattern: &str) -> Option<String> {
    let mut rest = pattern;
    while let Some(i) = rest.find('{') {
        let end = rest[i..].find('}').map(|k| i + k + 1)?;
        let t = &rest[i..end];
        if !output::NAME_TOKENS.iter().any(|(n, _)| *n == t) {
            return Some(t.to_string());
        }
        rest = &rest[end..];
    }
    None
}

/// The file a save dialog's answer means: with its extension put back when the dialog dropped it (the format is
/// chosen from it, so a TIFF would otherwise come out as a JPEG), and never one of `photos`.
fn save_target(out: &Path, photos: &[PathBuf], ext: &str) -> Result<PathBuf, String> {
    let mut out = out.to_path_buf();
    let known = |e: &std::ffi::OsStr| ["jpg", "jpeg", "tif", "tiff", "png"].iter().any(|k| e.eq_ignore_ascii_case(k));
    let right = |e: &std::ffi::OsStr| e.eq_ignore_ascii_case(ext) || (ext == "jpg" && e.eq_ignore_ascii_case("jpeg")) || (ext == "tif" && e.eq_ignore_ascii_case("tiff"));
    if !out.extension().is_some_and(right) {
        // "Roll 1.5" gets ".jpg" after it; "photo.png" printed as JPEG becomes "photo.jpg".
        if out.extension().is_some_and(known) {
            out.set_extension(ext);
        } else {
            let mut n = out.into_os_string();
            n.push(format!(".{ext}"));
            out = n.into();
        }
        if out.exists() {
            // The dialog only asked about replacing the name it saw.
            return Err(format!("{} already exists: print again under another name", out.file_name().unwrap_or_default().to_string_lossy()));
        }
    }
    // A virtual copy (`IMG.jpg.copy2`) is no file of its own: the frame it shows is the original.
    let same = |p: &PathBuf| {
        let orig = load::copy_of(p).unwrap_or_else(|| p.clone());
        orig.file_name().is_some_and(|n| out.file_name().is_some_and(|o| o.eq_ignore_ascii_case(n))) && orig.canonicalize().ok() == out.canonicalize().ok()
    };
    if out.exists() && photos.iter().any(same) {
        return Err("That name belongs to one of your frames. Pick a different one".into());
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("ferrotype-print-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn photo(path: &Path) {
        image::RgbImage::from_fn(60, 40, |x, y| image::Rgb([(x * 4) as u8, (y * 6) as u8, 90])).save(path).unwrap();
    }

    fn jpg() -> ExportOpts {
        ExportOpts { ext: "jpg", ..Default::default() }
    }

    #[test]
    fn a_name_already_there_follows_the_rule_and_never_costs_a_photo() {
        let d = dir("names");
        let none = HashSet::new();
        let first = d.join("a.jpg");
        std::fs::write(&first, "print").unwrap();
        assert_eq!(output_file(&d, "new", "jpg", 2, &none, &none).unwrap(), Some(d.join("new.jpg")));
        assert_eq!(output_file(&d, "a", "jpg", 0, &none, &none).unwrap(), Some(d.join("a-2.jpg")));
        assert_eq!(output_file(&d, "a", "jpg", 1, &none, &none).unwrap(), Some(first.clone()));
        assert_eq!(output_file(&d, "a", "jpg", 2, &none, &none).unwrap(), None);
        // Replace: not what this print has just made, not a file among the photos, not one with edits.
        let mine = HashSet::from([first.clone()]);
        assert_eq!(output_file(&d, "a", "jpg", 1, &none, &mine).unwrap(), Some(d.join("a-3.jpg")));
        let from = HashSet::from([d.canonicalize().unwrap()]);
        assert_eq!(output_file(&d, "a", "jpg", 1, &from, &none).unwrap(), Some(d.join("a-4.jpg")));
        std::fs::write(crate::sidecar(&first), "{}").unwrap();
        assert_eq!(output_file(&d, "a", "jpg", 1, &none, &none).unwrap(), Some(d.join("a-5.jpg")));
        assert_eq!(std::fs::read(&first).unwrap(), b"print");
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn a_print_goes_on_after_a_bad_frame_and_skips_what_is_there() {
        let (src, out) = (dir("run-src"), dir("run-out"));
        for n in ["a.png", "c.png"] {
            photo(&src.join(n));
        }
        std::fs::write(src.join("b.png"), "not a picture").unwrap();
        let files: Vec<(usize, PathBuf)> = ["a.png", "b.png", "c.png"].iter().enumerate().map(|(i, n)| (i + 1, src.join(n))).collect();
        let small = ExportOpts { long_edge: 30, ..jpg() };
        let mut plan = Plan { files, tree: None, place: Place::Folder(out.clone()), outs: vec![(String::new(), jpg()), ("Small".into(), small)], taken: 0, live: None };
        let go = |plan: &Plan| {
            let st = JobState::new("Printing", "Printed", "file", 0, out.clone());
            run(plan, &st, &|| {}).unwrap();
            *st.end.lock().unwrap() = Some(Ok(()));
            (st.done.load(Relaxed), st.skipped.load(Relaxed), st.failed.lock().unwrap().iter().map(|f| f.0).collect::<Vec<_>>())
        };
        assert_eq!(go(&plan), (6, 0, vec![2, 2]));
        assert_eq!(image::image_dimensions(out.join("a.jpg")).unwrap(), (60, 40));
        assert_eq!(image::image_dimensions(out.join("Small/c.jpg")).unwrap(), (30, 20));
        assert!(!out.join("b.jpg").exists(), "a failed frame leaves no empty file");
        // Again, leaving out what is there: only the bad one is tried.
        plan.taken = 2;
        std::fs::remove_file(out.join("Small/c.jpg")).unwrap();
        assert_eq!(go(&plan), (6, 3, vec![2, 2]), "a.jpg twice and c.jpg are there, Small/c.jpg is made again");
        assert!(out.join("Small/c.jpg").exists() && !out.join("c-2.jpg").exists());
        // With numbers, nothing is overwritten.
        plan.taken = 0;
        go(&plan);
        assert!(out.join("a-2.jpg").exists() && out.join("Small/a-2.jpg").exists());
        // Stop before the first: nothing more is made.
        let st = JobState::new("Printing", "Printed", "file", 0, out.clone());
        st.stop.store(true, Relaxed);
        run(&plan, &st, &|| {}).unwrap();
        assert!(!out.join("a-3.jpg").exists());
        std::fs::remove_dir_all(&src).unwrap();
        std::fs::remove_dir_all(&out).unwrap();
    }

    #[test]
    fn beside_puts_prints_in_a_folder_by_each_photo_and_leaves_them_out_next_time() {
        let src = dir("beside");
        std::fs::create_dir_all(src.join("day 2")).unwrap();
        photo(&src.join("a.png"));
        photo(&src.join("day 2/b.png"));
        let plan = Plan { files: vec![], tree: Some(src.clone()), place: Place::Beside, outs: vec![(String::new(), jpg())], taken: 0, live: None };
        for made in ["a.jpg", "a-2.jpg"] {
            let st = JobState::new("Printing", "Printed", "frame", 0, src.clone());
            run(&plan, &st, &|| {}).unwrap();
            assert_eq!(st.total.load(Relaxed), 2, "earlier prints are not printed");
            assert!(src.join(BESIDE).join(made).exists());
        }
        assert!(src.join("day 2").join(BESIDE).join("b.jpg").exists());
        std::fs::remove_dir_all(&src).unwrap();
    }

    #[test]
    fn the_size_shown_is_the_size_made() {
        let img = Rgb32FImage::from_pixel(300, 200, image::Rgb([0.4, 0.3, 0.2]));
        let plain = Params::default();
        let cropped = Params { crop: [0.1, 0.2, 0.05, 0.0], ..Params::default() };
        let turned = Params { rot90: 1, crop: [0.0, 0.1, 0.0, 0.0], ..Params::default() };
        let mut framed = Params::default();
        framed.border.width = 6.0;
        let sizes = [
            jpg(),
            ExportOpts { long_edge: 120, ..jpg() },
            ExportOpts { long_edge: 9000, ..jpg() },
            ExportOpts { short_edge: 90, ..jpg() },
            ExportOpts { megapixels: 0.02, ..jpg() },
            ExportOpts { print: [4.0, 6.0, 50.0], ..jpg() },
            ExportOpts { print: [4.0, 6.0, 50.0], print_fill: true, ..jpg() },
            ExportOpts { canvas: [108, 135], ..jpg() },
        ];
        for (i, p) in [plain, cropped, turned, framed].iter().enumerate() {
            for (k, o) in sizes.iter().enumerate() {
                let (w, h) = print_size((300, 200), p, o);
                let (rw, rh) = crate::render_export(&img, p, o).dimensions();
                assert!(w.abs_diff(rw) <= 1 && h.abs_diff(rh) <= 1, "photo {i}, size {k}: says {w} × {h}, is {rw} × {rh}");
            }
        }
    }

    #[test]
    fn the_jpeg_size_shown_is_close() {
        // Smooth sky above, noisy ground below: the part that decides the size is not everywhere.
        let mut seed = 7u32;
        let img = Rgb32FImage::from_fn(2600, 1700, |x, y| {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            let n = if y > 900 { (seed >> 16) as f32 / 65536.0 * 0.2 } else { 0.0 };
            image::Rgb([0.2 + n, 0.3 + n + x as f32 / 9000.0, 0.5 - n])
        });
        let preview = load::fit(&img, 1400);
        for (p, o) in [
            (Params::default(), ExportOpts { quality: 90, ..jpg() }),
            (Params { crop: [0.0, 0.05, 0.03, 0.0], ..Params::default() }, ExportOpts { quality: 60, long_edge: 2300, ..jpg() }),
            (Params::default(), ExportOpts { quality: 80, long_edge: 1200, ..jpg() }),
        ] {
            let bytes = |i: &image::RgbImage| crate::jpeg::encode(i.as_raw(), i.width(), i.height(), 3, o.quality, None).unwrap().len() as f64;
            let real = bytes(&output::rgb8(&crate::render_export(&img, &p, &o)));
            let (px, times) = weigh(&img, &preview, &p, &o).unwrap();
            let said = bytes(&px) * times;
            assert!((said / real - 1.0).abs() < 0.2, "says {said}, is {real}");
        }
    }

    #[test]
    fn what_a_job_says() {
        let st = JobState::new("Printing", "Printed", "frame", 12, PathBuf::from("/x/out"));
        assert_eq!(st.line().0, "Printing 12 frames next…");
        *st.started.lock().unwrap() = Some(Instant::now());
        st.done.store(3, Relaxed);
        assert_eq!(st.line(), ("Printing 4 of 12 frames…".into(), false));
        st.fail(2, Path::new("b.jpg"), "why".into());
        assert_eq!(st.line(), ("Printing 4 of 12 frames, 1 failed…".into(), true));
        st.done.store(12, Relaxed);
        *st.end.lock().unwrap() = Some(Ok(()));
        assert_eq!(st.line(), ("Printed 11 frames to out, 1 failed".into(), true));
        st.done.store(5, Relaxed);
        st.stop.store(true, Relaxed);
        assert_eq!(st.line().0, "Stopped. Printed 4 of 12 frames to out, 1 failed");
        st.stop.store(false, Relaxed);
        st.done.store(12, Relaxed);
        st.skipped.store(5, Relaxed);
        assert_eq!(st.line().0, "Printed 6 frames to out, 1 failed. 5 already there");
        st.failed.lock().unwrap().clear();
        st.skipped.store(12, Relaxed);
        assert_eq!(st.line(), ("All 12 frames are already in out".into(), false));
        *st.end.lock().unwrap() = Some(Err("the disk is full".into()));
        st.stop.store(false, Relaxed);
        assert_eq!(st.line(), ("Printing failed: the disk is full".into(), true));
    }

    #[test]
    fn names_and_words() {
        assert_eq!(unknown_token("{name}-{n}"), None);
        assert_eq!(unknown_token("{name}-{nmae}").as_deref(), Some("{nmae}"));
        assert_eq!(unknown_token("a { b"), None);
        assert_eq!(file_size(1_400_000), "1.4 MB");
        let p = short_path("/a/very/long/way/down/to/the/folder", 20);
        assert!(p.chars().count() == 20 && p.starts_with("/a/") && p.ends_with("folder"), "{p}");
        let d = dir("save-as");
        let me = d.join("me.jpg");
        std::fs::write(&me, "x").unwrap();
        assert_eq!(save_target(&d.join("Roll 1.5"), std::slice::from_ref(&me), "jpg").unwrap(), d.join("Roll 1.5.jpg"));
        assert_eq!(save_target(&d.join("a.png"), std::slice::from_ref(&me), "jpg").unwrap(), d.join("a.jpg"));
        assert_eq!(save_target(&d.join("a.JPEG"), std::slice::from_ref(&me), "jpg").unwrap(), d.join("a.JPEG"));
        assert!(save_target(&me, std::slice::from_ref(&me), "jpg").is_err(), "never over the photo itself");
        assert!(save_target(&d.join("me"), std::slice::from_ref(&me), "jpg").is_err(), "a name the file dialog never asked about");
        assert!(save_target(&me, &[d.join("other.jpg"), d.join("me.jpg.copy2")], "jpg").is_err(), "a virtual copy is the same photo");
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn older_and_half_settings_still_load() {
        let p: PrintPrefs = serde_json::from_str(r#"{"dir":"/x","later":1}"#).unwrap();
        assert!(p.dir == "/x" && p.taken == 0 && !p.used);
        let old = r#"[{"name":"Web","ext":"jpg","opts":{"long_edge":2048,"quality":80}}]"#;
        let v: Vec<ExportPreset> = serde_json::from_str(old).unwrap();
        assert!(v[0].opts.long_edge == 2048 && v[0].opts.megapixels == 0.0);
    }
}
