//! Culling: going through a roll one frame at a time, or two side by side, and marking what to keep.
use super::canvas::{Eye, Gesture, Sheet, badge};
use super::*;
use super::lists::{Counted, Finder};
use egui::{Key, Modifiers, PointerButton};
use std::collections::{HashMap, HashSet};
use std::sync::Mutex;

/// One photo ready for culling: the picture and where it is in focus.
struct Look {
    tex: TextureHandle,
    /// The focus marks, sent to the graphics card the first time they are shown.
    focus: ColorImage,
    focus_tex: Option<TextureHandle>,
    /// The size of the whole photo, which 100% is measured against.
    full: [f32; 2],
    bins: [[f32; 128]; 3],
    /// Clipped share of the picture per channel, in percent.
    clipped: [f32; 3],
    /// Made from the camera's own JPEG inside the RAW, whose brightest tones Develop's picture doesn't match.
    camera: bool,
}

/// Pixels for a `Look`, made off the UI thread.
pub(super) struct LookData {
    img: ColorImage,
    focus: ColorImage,
    full: [f32; 2],
    sharp: u8,
    bins: [[f32; 128]; 3],
    clipped: [f32; 3],
    camera: bool,
}

/// A whole photo at full size, for looking at it closely. Only the part in view is on the graphics card.
struct Whole {
    img: ColorImage,
    tex: Option<(TextureHandle, [usize; 4], TextureOptions)>,
}

/// Work done off the UI thread, for one frame.
#[derive(Clone, PartialEq, Debug)]
enum Job {
    /// The picture (quick: from the camera's own preview), its focus marks and its sharpness.
    Look(PathBuf),
    /// What the sensor recorded: a full RAW read.
    Stats(PathBuf),
    /// The photo at full size.
    Whole(PathBuf),
}

/// What a job, or reading the roll's marks, brought back.
pub(super) enum Done {
    Look(PathBuf, Option<LookData>),
    Stats(PathBuf, Option<load::RawStats>),
    Whole(PathBuf, Option<ColorImage>),
    Marks(usize, Vec<(PathBuf, Meta)>),
}

/// Jobs for a few background threads, the most wanted first. The list is replaced every frame, so stepping fast through a
/// card never piles up reads of frames already passed.
#[derive(Default)]
struct Lane {
    jobs: Vec<Job>,
    /// Being done, or done and not yet taken in.
    out: Vec<Job>,
    /// Threads at work.
    running: usize,
}

#[derive(Default)]
pub(super) struct CullState {
    /// Cull is the tab on screen, and the roll it was last on (`App::thumb_gen`).
    here: bool,
    roll: Option<usize>,
    /// The frames gone through, in order: what the Library shows, narrowed by `only`.
    pub frames: Arc<Vec<PathBuf>>,
    /// 0 all, 1 not rated or flagged yet, 2 picks, 3 rejects.
    only: usize,
    /// Where the selected frame was last found in `frames`.
    found: super::lists::Placed,
    /// Frames marked since the list was made. They stay in it, or the photo would vanish as you rate it.
    touched: Counted<HashSet<PathBuf>>,
    /// Picked, rejected, rated without a flag, and neither; and frames the Library's filters hide.
    count: [usize; 4],
    hidden: usize,
    /// Stepped past the last frame.
    pub end: bool,
    /// Go to the next frame after marking one.
    advance: bool,
    cache: HashMap<PathBuf, Look>,
    stats: HashMap<PathBuf, Option<load::RawStats>>,
    whole: HashMap<PathBuf, Option<Whole>>,
    /// Pictures, and slow work that reads the whole file.
    lanes: [Arc<Mutex<Lane>>; 2],
    /// The frame selected, and since when.
    since: Option<(PathBuf, std::time::Instant)>,
    /// The size of the last photo seen, which the next one most likely has too.
    last_full: [f32; 2],
    /// Zoomed in: kept from frame to frame, and the same for both photos when comparing.
    pub eye: Option<Eye>,
    /// Where the photo under the pointer (or the selected one) is on screen, and the room it has.
    at: Option<(Rect, Rect)>,
    pub compare: bool,
    /// When comparing: the frame that stays, on the left, and the one the arrow keys change.
    base: Option<PathBuf>,
    cand: Option<PathBuf>,
    pub focus: bool,
    /// What the last key did ("★★★", "Reject") and when, shown large on the photo for a moment, and on which frame.
    flash: Option<(String, std::time::Instant)>,
    flash_on: Option<PathBuf>,
    /// Frames that could not be read: shown as such, never retried every frame.
    pub failed: HashSet<PathBuf>,
    /// Sharpness scores (0–100) found so far, from culling or a background scan of the folder.
    pub sharp: Counted<HashMap<PathBuf, u8>>,
    /// Frames being scored in the background, and frames that couldn't be.
    pub scoring: HashSet<PathBuf>,
    pub unscored: HashSet<PathBuf>,
    /// Arrow keys step over frames scoring below `soft_below` (unset: `SOFT_BELOW`).
    skip_soft: bool,
    soft_below: Option<f32>,
    /// Bursts waiting for their scores before the sharpest of each is picked.
    pub pick_groups: Option<Vec<Vec<PathBuf>>>,
    /// The bursts last used by Pick the sharpest, so the panel can say where a frame ranks in its burst.
    pub groups: Vec<Vec<PathBuf>>,
    /// The undo step of the last Pick the sharpest, while nothing has changed since: the panel then offers to undo it.
    pub burst_undo: Option<usize>,
}

/// The frames Cull goes through and how many are marked each way, as `cull_frames` works them out. Kept
/// (`lists::Lists::culled`) while what the Library shows, the frames marked here and the list chosen stay as
/// they are: it was worked out for every frame drawn, from every photo of the folder.
pub(super) struct Listed {
    frames: Arc<Vec<PathBuf>>,
    count: [usize; 4],
    hidden: usize,
    found: Finder,
}

/// The soft-frame threshold until you set one.
const SOFT_BELOW: f32 = 35.0;

/// How Cull was last set up, kept between sessions.
#[derive(serde::Serialize, serde::Deserialize, Default)]
#[serde(default)]
struct Kept {
    advance: bool,
}

impl CullState {
    fn soft_below(&self) -> f32 {
        self.soft_below.unwrap_or(SOFT_BELOW)
    }

    fn is_soft(&self, f: &PathBuf) -> bool {
        self.sharp.get(f).is_some_and(|v| (*v as f32) < self.soft_below())
    }

    /// Another tab is on screen: let go of the pictures (an edit there may change them) and start afresh next time.
    pub fn leave(&mut self) {
        if self.here {
            (self.here, self.end, self.eye, self.flash) = (false, false, None, None);
            self.touched.clear();
            self.forget_looks();
        }
    }

    /// Drop every picture, so they are made again from the photos' settings as they are now.
    pub fn forget_looks(&mut self) {
        self.cache.clear();
        self.whole.clear();
    }

    /// The same for one photo.
    pub fn forget_look(&mut self, f: &Path) {
        self.cache.remove(f);
        self.whole.remove(f);
    }

    /// Marks came back or changed all at once: say so, and keep the frames in the list however they are marked now.
    pub fn changed(&mut self, text: &str, frames: &[PathBuf]) {
        self.touched.extend(frames.iter().cloned());
        self.end = false;
        self.say(text, if let [f] = frames { Some(f.clone()) } else { None });
    }

    fn show_only(&mut self, only: usize) {
        self.only = only;
        self.touched.clear();
        self.end = false;
    }

    fn say(&mut self, text: impl Into<String>, on: Option<PathBuf>) {
        self.flash = Some((text.into(), std::time::Instant::now()));
        self.flash_on = on;
    }
}

/// The next index from `i` in direction `d` that isn't stepped over, or None past the end.
fn step_over(n: usize, i: usize, d: isize, skip: impl Fn(usize) -> bool) -> Option<usize> {
    let mut j = i as isize + d;
    while (0..n as isize).contains(&j) {
        if !skip(j as usize) {
            return Some(j as usize);
        }
        j += d;
    }
    None
}

/// Whether a frame with these marks is in the list `only` asks for.
fn wanted(only: usize, m: Meta) -> bool {
    match only {
        1 => m.flag == 0 && m.rating == 0,
        2 => m.flag > 0,
        3 => m.flag < 0,
        _ => true,
    }
}

/// The rating, flag or label the action `id` sets, if it is one of those.
fn mark_of(id: &str) -> Option<(Option<u8>, Option<i8>, Option<u8>)> {
    Some(match id {
        "rate0" | "rate1" | "rate2" | "rate3" | "rate4" | "rate5" => (id[4..].parse().ok(), None, None),
        "pick" => (None, Some(1), None),
        "reject" => (None, Some(-1), None),
        "unflag" => (None, Some(0), None),
        "red" => (None, None, Some(1)),
        "yellow" => (None, None, Some(2)),
        "green" => (None, None, Some(3)),
        "blue" => (None, None, Some(4)),
        "purple" => (None, None, Some(5)),
        _ => return None,
    })
}

/// The quick picture of a frame, as edited.
fn look(f: &Path) -> Result<LookData, String> {
    let (img, toned) = load::load_quick_toned(f, crate::sharp::PREVIEW)?;
    let mut p = Params { border: Default::default(), ..params_for(f) };
    if toned {
        p.cam_curve.clear(); // the camera's JPEG already has it
    }
    let out = develop::render(&img, &p, 0.3);
    let n = out.len() as f32 / 3.0;
    let clipped = [0, 1, 2].map(|k| out.pixels().filter(|p| p.0[k] >= 0.998).count() as f32 / n * 100.0);
    // Lying the way the picture does, whichever way the header has it.
    let (w, h) = load::full_size(f).unwrap_or(img.dimensions());
    let (w, h) = if (w > h) == (img.width() > img.height()) { (w, h) } else { (h, w) };
    let (w, h) = develop::output_size(w, h, &p);
    Ok(LookData { focus: focus_map(&out), sharp: crate::sharp::score(&img), full: [w as f32, h as f32], bins: histogram_bins(&out), clipped, camera: toned, img: to_color_image(&out) })
}

/// A frame at full size, as edited.
fn whole(f: &Path) -> Result<ColorImage, String> {
    let (img, toned) = load::load_whole_toned(f)?;
    let mut p = Params { border: Default::default(), ..params_for(f) };
    if toned {
        p.cam_curve.clear();
    } else if load::is_raw_photo(f) && crate::wants_cam_curve(&p) {
        p.cam_curve = load::camera_curve(f, &img);
    }
    Ok(to_color_image(&develop::render(&img, &p, 1.0)))
}

impl Job {
    fn run(&self) -> Done {
        match self {
            Job::Look(f) => Done::Look(f.clone(), caught(|| look(f)).ok()),
            Job::Stats(f) => Done::Stats(f.clone(), caught(|| Ok(load::raw_stats(f))).ok().flatten()),
            Job::Whole(f) => Done::Whole(f.clone(), caught(|| whole(f)).ok()),
        }
    }
}

impl App {
    // ---------- marks ----------

    /// A frame was marked while browsing: say so, and go on to the next when asked to.
    pub(super) fn marked_frame(&mut self, f: &Path, text: String, clears: bool) {
        if self.module == Module::Cull {
            self.cull.touched.insert(f.to_path_buf());
            self.cull.say(text, Some(f.to_path_buf()));
            // Comparing, a mark on the one that stays changes nothing beside it.
            if self.cull.advance && !clears && self.lib_sel.as_deref() == Some(f) && self.cull.base.as_deref() != Some(f) {
                self.cull_step(1);
            }
        }
    }

    // ---------- going through the frames ----------

    /// The frames of the list chosen in Cull (unrated, picks or rejects), when that is the one on screen.
    pub(super) fn cull_listed(&self) -> Option<Vec<PathBuf>> {
        (self.module == Module::Cull && self.cull.only > 0).then(|| self.cull.frames.to_vec())
    }

    /// Where `f` is among the frames Cull goes through (`position`, with the place kept for the next frame drawn).
    fn cull_place(&self, f: &Path) -> Option<usize> {
        self.cull.found.place(self.cull_stamp(), &self.cull.frames, f)
    }

    /// `cull_listed` without a copy of the list.
    pub(super) fn cull_list(&self) -> Option<&[PathBuf]> {
        (self.module == Module::Cull && self.cull.only > 0).then(|| self.cull.frames.as_slice())
    }

    /// Work out the frames Cull goes through and the one it is on, before its panel, strip and picture are drawn.
    fn cull_frames(&mut self) {
        let generation = self.thumb_gen.load(std::sync::atomic::Ordering::Relaxed);
        if self.cull.roll != Some(generation) {
            if self.cull.roll.is_none() {
                let kept: Kept = keys::dirs_config().and_then(|d| std::fs::read_to_string(d.join("cull.json")).ok()).and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
                self.cull.advance = kept.advance;
            }
            self.cull.show_only(0);
            let c = &mut self.cull;
            (c.roll, c.base, c.cand, c.eye, c.burst_undo) = (Some(generation), None, None, None, None);
            c.forget_looks();
            c.stats.clear();
            // Marks arrive with each thumbnail, which can take minutes for a new card. The counts and the filter
            // need them all now.
            let (files, tx) = (self.files.clone(), self.tx.clone());
            std::thread::spawn(move || {
                let marks = files.into_iter().filter_map(|f| read_params(&f).map(|p| (f, Meta::of(&p)))).collect();
                let _ = tx.send(Msg::Cull(Box::new(Done::Marks(generation, marks))));
            });
        }
        self.cull.here = true;
        let shown = self.shown();
        let listed = self.lists.culled.get((shown.stamp, self.cull.touched.stamp(), self.cull.only), || self.cull_listed_now(&shown));
        // The selected frame left the list: go to the next one that is in it, not back to the first.
        if self.lib_sel.as_ref().is_none_or(|s| listed.found.place(&listed.frames, s).is_none()) {
            let here = self.lib_sel.as_ref().and_then(|s| super::lists::position(&self.files, s)).unwrap_or(0);
            let set: HashSet<&PathBuf> = listed.frames.iter().collect();
            self.lib_sel = self.files[here.min(self.files.len())..].iter().find(|f| set.contains(f)).or(listed.frames.last()).cloned();
        }
        let c = &mut self.cull;
        (c.count, c.hidden) = (listed.count, listed.hidden);
        // The same names are the same list already (`cull_listed_now`); a list of other names takes its place.
        if !Arc::ptr_eq(&c.frames, &listed.frames) {
            c.frames = listed.frames.clone();
        }
        self.cull_pair();
    }

    /// The frames Cull goes through, from every photo of the folder.
    fn cull_listed_now(&self, shown: &super::lists::Shown) -> Listed {
        // What the Library shows is some of `files`, in the same order: walked along with them, each photo is
        // the next one shown or isn't shown. (A photo that isn't shown can't have the name of one that is.)
        let mut next = shown.files.iter().peekable();
        let any_touched = !self.cull.touched.is_empty();
        let (mut count, mut hidden) = ([0; 4], 0);
        let mut frames = vec![];
        for f in &self.files {
            let is_shown = next.next_if(|g| g.as_os_str().as_encoded_bytes() == f.as_os_str().as_encoded_bytes()).is_some();
            let touched = any_touched && self.cull.touched.contains(f);
            if !touched && !is_shown {
                hidden += 1;
                continue;
            }
            let m = self.meta.get(f).copied().unwrap_or_default();
            count[if m.flag > 0 { 0 } else if m.flag < 0 { 1 } else if m.rating > 0 { 2 } else { 3 }] += 1;
            if touched || wanted(self.cull.only, m) {
                frames.push(f.clone());
            }
        }
        // The list Cull has stays the one it has while the names are the same.
        let frames = if self.cull.frames.as_slice() == frames.as_slice() { self.cull.frames.clone() } else { Arc::new(frames) };
        Listed { frames, count, hidden, found: Finder::default() }
    }

    /// Keep the two frames being compared in step with the list and the selection.
    fn cull_pair(&mut self) {
        let c = &mut self.cull;
        let Some(sel) = self.lib_sel.clone().filter(|_| c.compare && c.frames.len() > 1) else {
            (c.base, c.cand) = (None, None);
            return;
        };
        let listed = |f: &Option<PathBuf>| f.as_ref().is_some_and(|f| c.frames.contains(f));
        if !listed(&c.base) {
            c.base = Some(sel.clone());
        }
        // A frame chosen in the strip is the next to compare with the one that stays.
        if c.base.as_ref() != Some(&sel) {
            c.cand = Some(sel);
        } else if !listed(&c.cand) || c.cand == c.base {
            let i = c.frames.iter().position(|f| *f == sel).unwrap_or(0);
            let j = if i + 1 < c.frames.len() { i + 1 } else { i - 1 };
            c.cand = Some(c.frames[j].clone());
            self.lib_sel = c.cand.clone();
        }
    }

    /// Go `d` frames along. Past the last one is the end of the roll.
    pub(super) fn cull_step(&mut self, d: isize) {
        let c = &mut self.cull;
        if c.end {
            c.end = d > 0;
            return;
        }
        // Comparing, the arrow keys change the frame on the right.
        let from = if c.cand.is_some() { &c.cand } else { &self.lib_sel };
        let Some(i) = from.as_ref().and_then(|s| c.frames.iter().position(|f| f == s)) else { return };
        let over = |j: usize| (c.skip_soft && c.is_soft(&c.frames[j])) || c.base.as_ref() == Some(&c.frames[j]);
        match step_over(c.frames.len(), i, d, over) {
            Some(j) => self.lib_sel = Some(c.frames[j].clone()),
            None => c.end = d > 0,
        }
    }

    /// Comparing: the selected frame is the better one. It moves to the left, with the next frame beside it.
    pub(super) fn keep_candidate(&mut self) {
        if self.cull.cand.is_none() || self.cull.end {
            return;
        }
        if self.lib_sel == self.cull.cand {
            std::mem::swap(&mut self.cull.base, &mut self.cull.cand);
            // On from the frame just kept.
            self.cull.cand = self.cull.base.clone();
        }
        self.cull_step(1);
        if self.cull.end {
            self.cull.cand = None; // nothing further on: `cull_pair` finds another
        }
    }

    /// Marks, steps and undo, one press at a time and in the order they were typed. Culling fast, several land in one
    /// frame: taken all at once, a second press was lost and "next, pick" picked the frame before it.
    fn cull_typed(&mut self, ctx: &egui::Context) {
        let map: Vec<((Key, bool), &str)> = keys::ACTIONS.iter().filter(|a| matches!(a.0, "next" | "prev") || mark_of(a.0).is_some()).filter_map(|a| Some((self.key_of(a.0)?, a.0))).collect();
        let mut typed = vec![];
        ctx.input_mut(|i| i.events.retain(|e| {
            let egui::Event::Key { key, pressed: true, modifiers: m, .. } = e else { return true };
            let hit = if m.command || m.alt { menus::undo_key(*key, m) } else { map.iter().find(|a| a.0 == (*key, m.shift)).map(|a| a.1) };
            typed.extend(hit);
            hit.is_none()
        }));
        for id in typed {
            if matches!(id, "undo" | "redo") {
                self.undo_or_redo(id == "undo");
                continue;
            }
            match mark_of(id) {
                Some((rating, flag, label)) => {
                    if let Some(f) = self.lib_sel.clone().filter(|_| !self.cull.frames.is_empty()) {
                        self.rate(&f, rating, flag, label);
                    }
                }
                None => self.cull_step(if id == "next" { 1 } else { -1 }),
            }
            self.cull_pair();
        }
    }

    /// Keys of the culling view.
    pub(super) fn cull_keys(&mut self, ctx: &egui::Context) {
        // A key held down steps through frames, but never marks a whole run of them.
        ctx.input_mut(|i| i.events.retain(|e| !matches!(e, egui::Event::Key { key, repeat: true, .. } if !matches!(key, Key::ArrowLeft | Key::ArrowRight | Key::Plus | Key::Equals | Key::Minus))));
        self.cull_typed(ctx);
        let take = |m: Modifiers, k: Key| ctx.input_mut(|i| i.consume_key(m, k));
        let ends = [take(Modifiers::NONE, Key::Home), take(Modifiers::NONE, Key::End)];
        if ends != [false; 2] {
            self.cull.end = false;
            self.lib_sel = if ends[0] { self.cull.frames.first() } else { self.cull.frames.last() }.cloned();
        }
        if self.cull.end {
            if take(Modifiers::NONE, Key::Escape) {
                self.cull.end = false;
            }
            return;
        }
        if self.cull.cand.is_some() && take(Modifiers::NONE, Key::ArrowUp) {
            self.keep_candidate();
        }
        self.zoom_keys(ctx);
        if self.take_key(ctx, "zoom") || take(Modifiers::NONE, Key::Space) {
            // At the pointer, so what you point at is what you see at 100%.
            let c = ctx.input(|i| i.pointer.hover_pos()).zip(self.cull.at).filter(|(p, (r, pane))| r.contains(*p) && pane.contains(*p))
                .map_or([0.5, 0.5], |(p, (r, _))| { let v = (p - r.min) / r.size(); [v.x, v.y] });
            self.toggle_zoom(c);
        }
        if (self.cull.eye.is_some() || self.cull.compare) && take(Modifiers::NONE, Key::Escape) {
            if self.cull.eye.is_some() { self.cull.eye = None } else { self.cull.compare = false }
        }
    }

    // ---------- pictures ----------

    /// Ask for what the view needs: the frames shown, then the next two and the one before, so stepping is instant.
    fn cull_ask(&mut self, ctx: &egui::Context, shown: &[PathBuf]) {
        let c = &mut self.cull;
        let Some(sel) = self.lib_sel.clone() else { return };
        let at = c.cand.as_ref().unwrap_or(&sel);
        let i = c.frames.iter().position(|f| f == at).unwrap_or(0);
        let near = |j: Option<usize>| j.and_then(|j| c.frames.get(j)).filter(|f| !shown.contains(f)).cloned();
        let next = near(Some(i + 1));
        let mut looks = shown.to_vec();
        looks.extend([next.clone(), near(Some(i + 2)), near(i.checked_sub(1))].into_iter().flatten());
        // Keep only the photos around the selection.
        let around: HashSet<&PathBuf> = c.frames[i.saturating_sub(2)..(i + 4).min(c.frames.len())].iter().chain(shown).collect();
        c.cache.retain(|f, _| around.contains(f));
        c.stats.retain(|f, _| around.contains(f));
        let looks = looks.into_iter().filter(|f| !c.cache.contains_key(f) && !c.failed.contains(f)).map(Job::Look).collect();

        // Zoomed in further than the quick picture goes: the whole photo, and the next one's.
        let close = |f: &PathBuf| c.eye.is_some_and(|e| c.cache.get(f).is_some_and(|l| e.scale > l.tex.size()[0] as f32 / l.full[0] * 1.05));
        let mut wholes: Vec<PathBuf> = if c.eye.is_some() { shown.iter().filter(|f| close(f)).cloned().collect() } else { vec![] };
        let first = wholes.len();
        wholes.extend(next.filter(close));
        c.whole.retain(|f, _| wholes.contains(f));
        let mut slow: Vec<Job> = wholes.into_iter().map(Job::Whole).collect();
        // The sensor's own histogram needs the whole RAW, so it waits until you stay on a frame.
        if c.since.as_ref().is_none_or(|s| s.0 != sel) {
            c.since = Some((sel.clone(), std::time::Instant::now()));
        }
        if load::is_raw_photo(&sel) && !c.stats.contains_key(&sel) && !c.failed.contains(&sel) {
            let wait = 0.25 - c.since.as_ref().map_or(0.0, |s| s.1.elapsed().as_secs_f32());
            if wait > 0.0 {
                ctx.request_repaint_after(std::time::Duration::from_secs_f32(wait + 0.01));
            } else {
                slow.insert(first, Job::Stats(sel));
            }
        }
        slow.retain(|j| !matches!(j, Job::Whole(f) if c.whole.contains_key(f)));
        self.cull_work(ctx, 0, looks);
        self.cull_work(ctx, 1, slow);
    }

    /// Replace the jobs waiting in a lane, and start its threads when they aren't running.
    fn cull_work(&self, ctx: &egui::Context, lane: usize, jobs: Vec<Job>) {
        let lock = &self.cull.lanes[lane];
        // Two pictures at once, so the frame you step to doesn't wait for the one being read ahead. Whole files are
        // read one at a time.
        let most = if lane == 0 { 2 } else { 1 };
        let start = {
            let mut l = lock.lock().unwrap_or_else(|e| e.into_inner());
            l.jobs = jobs.into_iter().filter(|j| !l.out.contains(j)).collect();
            let n = l.jobs.len().min(most - l.running);
            l.running += n;
            n
        };
        for _ in 0..start {
            let (lock, tx, ctx) = (lock.clone(), self.tx.clone(), ctx.clone());
            std::thread::spawn(move || loop {
                // One whole file at a time, here and in Develop: each can take several hundred MB.
                let _one = (lane == 1).then(|| DECODE.lock().unwrap_or_else(|e| e.into_inner()));
                let job = {
                    let mut l = lock.lock().unwrap_or_else(|e| e.into_inner());
                    if l.jobs.is_empty() {
                        l.running -= 1;
                        return;
                    }
                    let job = l.jobs.remove(0);
                    l.out.push(job.clone());
                    job
                };
                // On threads of their own: a new card's thumbnails keep the shared ones busy for minutes.
                static POOL: std::sync::OnceLock<Option<rayon::ThreadPool>> = std::sync::OnceLock::new();
                let done = match POOL.get_or_init(|| rayon::ThreadPoolBuilder::new().build().ok()) {
                    Some(pool) => pool.install(|| job.run()),
                    None => job.run(),
                };
                let _ = tx.send(Msg::Cull(Box::new(done)));
                ctx.request_repaint();
            });
        }
    }

    /// Take in what a background thread made.
    pub(super) fn cull_done(&mut self, ctx: &egui::Context, d: Done) {
        let c = &mut self.cull;
        let received = |lane: usize, j: Job| c.lanes[lane].lock().unwrap_or_else(|e| e.into_inner()).out.retain(|o| *o != j);
        match d {
            Done::Look(f, d) => {
                received(0, Job::Look(f.clone()));
                let Some(d) = d else {
                    c.failed.insert(f);
                    return;
                };
                c.sharp.insert(f.clone(), d.sharp);
                c.last_full = d.full;
                if c.here {
                    let tex = ctx.load_texture(format!("cull {}", f.display()), d.img, TextureOptions::LINEAR);
                    c.cache.insert(f, Look { tex, focus: d.focus, focus_tex: None, full: d.full, bins: d.bins, clipped: d.clipped, camera: d.camera });
                }
            }
            Done::Stats(f, s) => {
                received(1, Job::Stats(f.clone()));
                c.stats.insert(f, s);
            }
            Done::Whole(f, img) => {
                received(1, Job::Whole(f.clone()));
                if c.here {
                    if let (Some(l), Some(i)) = (c.cache.get_mut(&f), &img) {
                        l.full = [i.size[0] as f32, i.size[1] as f32];
                    }
                    c.whole.insert(f, img.map(|img| Whole { img, tex: None }));
                }
            }
            Done::Marks(generation, marks) => {
                if generation == self.thumb_gen.load(std::sync::atomic::Ordering::Relaxed) {
                    for (f, m) in marks {
                        self.meta.entry(f).or_insert(m);
                    }
                }
            }
        }
    }

    // ---------- sharpness ----------

    /// Score frames for sharpness in the background (the fast embedded preview of each), a few at a time.
    pub(super) fn score_frames(&mut self, ctx: &egui::Context, files: Vec<PathBuf>) {
        let files: Vec<PathBuf> = files.into_iter().filter(|f| !self.cull.sharp.contains_key(f) && !self.cull.unscored.contains(f) && self.cull.scoring.insert(f.clone())).collect();
        if files.is_empty() {
            return;
        }
        let (tx, ctx) = (self.tx.clone(), ctx.clone());
        std::thread::spawn(move || {
            crate::sharp::score_files(&files, &|f, v| {
                let _ = tx.send(Msg::Sharp(f, v));
                ctx.request_repaint();
            });
        });
    }

    /// Pick the sharpest of each burst: find the bursts, score their frames, then flag (see `pick_sharpest_now`).
    pub(super) fn pick_sharpest(&mut self, ctx: &egui::Context) {
        let key = (self.thumb_gen.load(std::sync::atomic::Ordering::Relaxed), self.files.len());
        if self.bursts_key == Some(key) && !self.bursts.is_empty() {
            let _ = self.tx.send(Msg::PickBursts(self.bursts.clone()));
            return;
        }
        self.status = "Looking for bursts…".into();
        let (files, tx, ctx) = (self.files.clone(), self.tx.clone(), ctx.clone());
        std::thread::spawn(move || {
            let _ = tx.send(Msg::PickBursts(crate::bursts::find(&files)));
            ctx.request_repaint();
        });
    }

    /// Flag the sharpest frame of each burst as a pick and the others as rejects. Frames already rated, picked
    /// or rejected keep what they have.
    pub(super) fn pick_sharpest_now(&mut self) {
        let Some(groups) = self.cull.pick_groups.take() else { return };
        if groups.is_empty() {
            self.status = "No bursts found in this folder".into();
            return;
        }
        let (mut picked, mut rejected) = (0, 0);
        let mut set: HashMap<PathBuf, i8> = HashMap::new();
        for g in &groups {
            // Flags and stars as saved: `meta` only holds photos whose thumbnails have loaded.
            let state: HashMap<PathBuf, (i8, u8)> = g.iter().map(|f| {
                let m = if self.current.as_ref() == Some(f) { Some(Meta::of(&self.params)) } else { self.meta.get(f).copied().or_else(|| read_params(f).map(|p| Meta::of(&p))) };
                (f.clone(), m.map_or((0, 0), |m| (m.flag, m.rating)))
            }).collect();
            for (f, flag) in crate::sharp::plan(g, &self.cull.sharp, |f| state[f]) {
                self.show_marks(&f, None, Some(flag), None);
                if flag > 0 { picked += 1 } else { rejected += 1 }
                self.cull.touched.insert(f.clone());
                set.insert(f, flag);
            }
        }
        self.cull.say(format!("Picked {picked} \u{b7} rejected {rejected}"), None);
        let say = format!("{} burst{}: picked {picked} sharpest, marked {rejected} as rejects. Nothing is deleted; Ctrl+Z puts every flag back.", groups.len(), if groups.len() == 1 { "" } else { "s" });
        // One change, so one undo puts every flag back.
        self.batch(Some(menus::BURST_PICKS), say, set.keys().cloned().collect(), Arc::new(move |f, p| Params { flag: set.get(f).copied().unwrap_or(p.flag), ..p.clone() }));
    }

    /// Put back the flags the last Pick the sharpest changed, in one step.
    pub(super) fn undo_bursts(&mut self) {
        if let Some(i) = self.cull.burst_undo.take() {
            self.undo_step(i, true);
        }
    }

    /// Where a frame ranks for sharpness: in its burst when it's in one, else against the scored frames shown.
    fn sharp_rank(&self, f: &PathBuf) -> Option<String> {
        let v = *self.cull.sharp.get(f)?;
        let burst = self.burst_of.get(f).and_then(|k| self.bursts.get(*k)).or_else(|| self.cull.groups.iter().find(|g| g.contains(f)));
        if let Some(g) = burst {
            let scored: Vec<u8> = g.iter().filter_map(|x| self.cull.sharp.get(x).copied()).collect();
            if scored.len() >= 2 {
                let rank = scored.iter().filter(|s| **s > v).count() + 1;
                return Some(if rank == 1 { format!("Sharpest of {} in burst", scored.len()) } else { format!("{} of {} in burst", ordinal(rank), scored.len()) });
            }
        }
        // How many frames have each score, kept while the frames and the scores stay as they are.
        let scored = self.sharp_counts();
        let count = |r: &[u32]| r.iter().map(|k| *k as usize).sum::<usize>();
        let (n, below, above) = (count(&scored[..]), count(&scored[..v as usize]), count(&scored[v as usize + 1..]));
        if n < 3 {
            return None;
        }
        // Frames are measured as they are reached.
        let of = if n == self.cull.frames.len() { format!("of the {n} shown") } else { format!("of {n} measured") };
        Some(if below + 1 == n { format!("Sharpest {of}") } else if below == 0 { format!("{} {of}", if above > 0 { "Softest" } else { "As sharp as the rest" }) } else { format!("Sharper than {}% {of}", below * 100 / (n - 1)) })
    }

    // ---------- the view ----------

    pub(super) fn cull_view(&mut self, ui: &mut Ui) {
        let area = ui.available_rect_before_wrap();
        ui.allocate_rect(area, Sense::hover());
        self.cull.at = None;
        let Some(sel) = self.lib_sel.clone().filter(|_| !self.cull.frames.is_empty()) else {
            self.cull_nothing(ui, area);
            return;
        };
        if self.cull.end {
            self.cull_end(ui, area);
            return;
        }
        let ctx = ui.ctx().clone();
        let shown: Vec<PathBuf> = match (&self.cull.base, &self.cull.cand) {
            (Some(a), Some(b)) => vec![a.clone(), b.clone()],
            _ => vec![sel.clone()],
        };
        self.cull_ask(&ctx, &shown);

        // Each photo's room, with a line below it for its name and marks.
        let ppp = ctx.pixels_per_point();
        let (inner, gap) = (area.shrink(8.0), 14.0);
        let w = (inner.width() - gap * (shown.len() - 1) as f32) / shown.len() as f32;
        let panes: Vec<Rect> = (0..shown.len()).map(|k| Rect::from_min_size(inner.min + vec2(k as f32 * (w + gap), 0.0), vec2(w, inner.height() - 26.0))).collect();
        let resps: Vec<egui::Response> = panes.iter().enumerate().map(|(k, r)| ui.interact(*r, ui.scope_id().with(("cull", k)), Sense::click_and_drag())).collect();
        let pics: Vec<Option<(Sheet, egui::TextureId)>> = shown.iter().map(|f| self.cull_picture(f)).collect();

        // Zoom and pan: one view for both photos.
        let fit = |k: usize| pics[k].as_ref().map(|(s, _)| s.fit(panes[k].size() - vec2(16.0, 16.0), ppp));
        let place = |k: usize, eye: Option<Eye>| {
            let (s, _) = pics[k].as_ref()?;
            Some(match eye {
                Some(e) => s.place(panes[k], 0.0, &e, ppp),
                None => (Rect::from_center_size(panes[k].center(), vec2(s.w, s.h) * fit(k)? / ppp), [0.5; 2]),
            })
        };
        let hovered = ctx.input(|i| i.pointer.hover_pos()).and_then(|p| panes.iter().position(|r| r.contains(p)));
        let on = hovered.or(shown.iter().position(|f| *f == sel)).filter(|k| pics[*k].is_some());
        let mut eye = self.cull.eye;
        if let Some(k) = on
            && let (Some((sheet, _)), Some(fit)) = (&pics[k], fit(k))
        {
            if let Some(e) = &mut eye
                && e.fill
            {
                e.scale = sheet.fill(panes[k].size(), ppp);
            }
            let g = Gesture::read(ui, panes[k]).wheel_zooms();
            let drag = resps.iter().find(|r| r.dragged_by(PointerButton::Primary) || r.dragged_by(PointerButton::Middle)).map_or(Vec2::ZERO, |r| r.drag_delta());
            if let Some((r, _)) = place(k, eye) {
                eye = sheet.steer(eye, panes[k], r, fit, &g, drag, ppp);
            }
            // Its edges stop at the pane's, so the next drag starts from what is on screen.
            if let (Some((r, c)), Some(e)) = (place(k, eye), &mut eye) {
                e.center = c;
                self.cull.at = Some((r, panes[k]));
            }
            if eye.is_none() {
                self.cull.at = place(k, None).map(|(r, _)| (r, panes[k]));
            }
            self.canvas_fit = fit;
        }
        self.cull.eye = eye;

        for (k, f) in shown.iter().enumerate() {
            let Some((r, _)) = place(k, eye) else {
                if self.cull.failed.contains(f) {
                    let name = menus::file_name(f);
                    ui.put(panes[k], egui::Label::new(RichText::new(format!("Can't open {name}")).color(TEXT2)));
                } else {
                    ui.put(panes[k], egui::Spinner::new());
                }
                continue;
            };
            let seen = r.intersect(panes[k]);
            let painter = ui.painter_at(panes[k]);
            let all = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
            if let Some((_, t)) = &pics[k] {
                painter.image(*t, r, all, Color32::WHITE);
            }
            let sharp = eye.is_none_or(|e| self.paint_whole(&painter, f, r, panes[k], e.scale));
            if self.cull.focus && let Some(l) = self.cull.cache.get_mut(f) {
                let t = l.focus_tex.get_or_insert_with(|| ctx.load_texture("focus", std::mem::take(&mut l.focus), TextureOptions::LINEAR));
                painter.image(t.id(), r, all, Color32::WHITE);
            }
            if shown.len() > 1 && *f == sel {
                ui.painter().rect_stroke(seen.expand(3.0), 2.0, Stroke::new(2.0, ACCENT), egui::StrokeKind::Outside);
            }
            self.cull_caption(ui, f, seen, &sel, shown.len() > 1);
            if self.cull_flash(ui, f, seen, *f == sel) {
                // The badge has the corner.
            } else if self.cull.failed.contains(f) {
                badge(&painter, seen.min, false, "Can't open this frame. This is its thumbnail");
            } else if !sharp {
                badge(&painter, seen.min, false, "Loading at full size…");
            }
            let resp = &resps[k];
            self.frame_menu(resp, f, Place::Cull);
            if resp.clicked() {
                self.lib_sel = Some(f.clone());
            }
            if resp.double_clicked()
                && let Some(p) = resp.interact_pointer_pos()
            {
                let v = ((p - r.min) / r.size()).clamp(Vec2::ZERO, vec2(1.0, 1.0));
                self.toggle_zoom([v.x, v.y]);
            }
            if eye.is_some() && resp.hovered() {
                ctx.set_cursor_icon(if resp.is_pointer_button_down_on() { egui::CursorIcon::Grabbing } else { egui::CursorIcon::Grab });
            }
        }
    }

    /// The picture to show for a frame: the quick one, or its thumbnail scaled up until that is ready.
    fn cull_picture(&self, f: &PathBuf) -> Option<(Sheet, egui::TextureId)> {
        if let Some(l) = self.cull.cache.get(f) {
            return Some((Sheet::plain(l.full[0], l.full[1]), l.tex.id()));
        }
        let t = self.thumb(f)?;
        let s = t.size_vec2();
        // Most likely as large as the last one, which keeps a zoomed view in place from frame to frame.
        let [w, h] = self.cull.last_full;
        let (w, h) = if (w > h) == (s.x > s.y) { (w, h) } else { (h, w) };
        let same = w > 0.0 && ((w / h) / (s.x / s.y) - 1.0).abs() < 0.03;
        let (w, h) = if same { (w, h) } else { (s.x * 2560.0 / s.max_elem(), s.y * 2560.0 / s.max_elem()) };
        Some((Sheet::plain(w, h), t.id()))
    }

    /// Draw the part of the full-size photo that shows. False while it is still being read.
    fn paint_whole(&mut self, painter: &egui::Painter, f: &PathBuf, r: Rect, pane: Rect, scale: f32) -> bool {
        let Some(l) = self.cull.cache.get(f) else { return self.cull.failed.contains(f) };
        if scale <= l.tex.size()[0] as f32 / l.full[0] * 1.05 {
            return true;
        }
        let w = match self.cull.whole.get_mut(f) {
            Some(Some(w)) => w,
            Some(None) => return true, // can't be read: the quick picture stays
            None => return false,
        };
        let k = r.width() / w.img.size[0] as f32;
        let v = r.intersect(pane);
        if v.width() <= 0.0 || v.height() <= 0.0 {
            return true;
        }
        let span = |lo: f32, hi: f32, size: usize, pad: usize| {
            let a = ((lo / k).floor().max(0.0) as usize).min(size - 1).saturating_sub(pad);
            (a, (((hi / k).ceil() as usize) + pad).clamp(a + 1, size))
        };
        let part = |pad: usize| {
            let (x0, x1) = span(v.min.x - r.min.x, v.max.x - r.min.x, w.img.size[0], pad);
            let (y0, y1) = span(v.min.y - r.min.y, v.max.y - r.min.y, w.img.size[1], pad);
            [x0, y0, x1, y1]
        };
        let need = part(0);
        // Pixels stay crisp when magnified, and small detail doesn't shimmer when reduced.
        let opts = if scale > 1.5 { TextureOptions::NEAREST } else if scale < 0.95 { TextureOptions { mipmap_mode: Some(egui::TextureFilter::Linear), ..TextureOptions::LINEAR } } else { TextureOptions::LINEAR };
        if w.tex.as_ref().is_none_or(|(_, t, o)| *o != opts || t[0] > need[0] || t[1] > need[1] || t[2] < need[2] || t[3] < need[3]) {
            // With a margin, so that small moves need nothing new.
            let t = part((200.0 / scale) as usize);
            let img = w.img.region_by_pixels([t[0], t[1]], [t[2] - t[0], t[3] - t[1]]);
            let tex = match w.tex.take() {
                Some((mut h, ..)) => { h.set(img, opts); h }
                None => painter.ctx().load_texture("cull whole", img, opts),
            };
            w.tex = Some((tex, t, opts));
        }
        if let Some((tex, t, _)) = &w.tex {
            let at = |x: usize, y: usize| r.min + vec2(x as f32, y as f32) * k;
            painter.image(tex.id(), Rect::from_min_max(at(t[0], t[1]), at(t[2], t[3])), Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE);
        }
        true
    }

    /// Name, sharpness and marks on the line under a photo shown at `r`.
    fn cull_caption(&self, ui: &Ui, f: &PathBuf, r: Rect, sel: &PathBuf, two: bool) {
        let p = ui.painter();
        let m = self.meta.get(f).copied().unwrap_or_default();
        let y = r.bottom() + 16.0;
        // A narrow upright photo gives its line some room to either side.
        let half = (r.width() / 2.0).max(if two { 150.0 } else { 200.0 });
        let (left, mut x) = (r.center().x - half, r.center().x + half);
        if m.label > 0 {
            p.circle_filled(pos2(x - 6.0, y), 6.0, LABEL_COLORS[(m.label - 1).min(4) as usize]);
            x -= 22.0;
        }
        // Pick or reject in the same filled form as the panel's buttons, so the state reads at a glance.
        if m.flag != 0 {
            let g = p.layout_no_wrap(if m.flag > 0 { "Pick" } else { "Reject" }.into(), FontId::new(12.5, semi()), INK);
            let b = Rect::from_min_max(pos2(x - g.size().x - 16.0, y - 11.0), pos2(x, y + 11.0));
            p.rect_filled(b, 3.0, if m.flag > 0 { BONE } else { REJECT });
            p.galley(b.center() - g.size() / 2.0, g, INK);
            x = b.left() - 14.0;
        }
        if two {
            // Side by side, each needs its own stars. All five, empty ones dim, so unrated shows.
            let (sr, first) = (7.0, x - 4.0 * 7.0 * 2.4 - 7.0);
            paint_stars(p, pos2(first, y), 5, sr, BTN_BORDER);
            paint_stars(p, pos2(first, y), m.rating, sr, ACCENT);
            x = first - 18.0;
        } else {
            // One photo: its stars are in the panel, so here is how far through the roll you are.
            let frames = &self.cull.frames;
            let i = self.cull_place(sel).unwrap_or(0);
            let t = p.text(pos2(x, y), Align2::RIGHT_CENTER, format!("{} of {}", i + 1, frames.len()), FontId::monospace(11.5), TEXT2);
            x = t.left() - 14.0;
        }
        let mut name = egui::text::LayoutJob::simple_singleline(menus::file_name(f), FontId::proportional(12.5), if m.flag < 0 { TEXT3 } else { TEXT });
        name.wrap = egui::text::TextWrapping::truncate_at_width((x - left).max(40.0));
        let name = p.layout_job(name);
        let end = left + name.size().x;
        p.galley(pos2(left, y - name.size().y / 2.0), name, TEXT);
        let mut end = end;
        // Said, so a frame that looks brighter here than in Develop isn't a surprise.
        if self.cull.cache.get(f).is_some_and(|l| l.camera) {
            let g = p.layout_no_wrap("camera preview".into(), FontId::monospace(11.5), TEXT3);
            if end + 12.0 + g.size().x < x {
                let w = g.size().x;
                p.galley(pos2(end + 12.0, y - g.size().y / 2.0), g, TEXT3);
                end += 12.0 + w;
            }
        }
        if let Some(v) = self.cull.sharp.get(f) {
            let soft = self.cull.skip_soft && self.cull.is_soft(f);
            // No colour for soft: the word says it (and reads for colour-blind users too).
            let g = p.layout_no_wrap(if soft { format!("sharpness {v} \u{b7} soft") } else { format!("sharpness {v}") }, FontId::monospace(11.5), if soft { TEXT3 } else { TEXT2 });
            if end + 12.0 + g.size().x < x {
                p.galley(pos2(end + 12.0, y - g.size().y / 2.0), g, TEXT2);
            }
        }
    }

    /// What the last key did, for a moment: large on the frame it was about, or in the corner of the next one when
    /// that is already up. True when it drew in the corner.
    fn cull_flash(&self, ui: &Ui, f: &PathBuf, r: Rect, selected: bool) -> bool {
        let Some((text, t0)) = &self.cull.flash else { return false };
        let age = t0.elapsed().as_secs_f32();
        let about = self.cull.flash_on.as_ref();
        let here = about.is_none_or(|a| a == f);
        // On a frame that isn't shown any more, the selected one tells.
        let gone = about.is_some_and(|a| self.cull.base.as_ref() != Some(a) && self.lib_sel.as_ref() != Some(a) && self.cull.cand.as_ref() != Some(a));
        if age >= 1.4 || !(here && (selected || about.is_some()) || (gone && selected)) {
            return false;
        }
        let stars = text.chars().filter(|c| *c == '★').count();
        if !here {
            let name = about.map(|a| menus::file_name(a)).unwrap_or_default();
            let what = if stars > 0 { format!("{stars} star{}", if stars == 1 { "" } else { "s" }) } else { text.clone() };
            badge(ui.painter(), r.min, false, &format!("{name}: {what}"));
            ui.ctx().request_repaint_after(std::time::Duration::from_secs_f32(1.41 - age));
            return true;
        }
        if age < 1.0 {
            let a = (1.0 - (age - 0.5).max(0.0) * 2.0).clamp(0.0, 1.0);
            let fill = Color32::from_rgba_unmultiplied(20, 20, 22, (210.0 * a) as u8);
            if stars > 0 {
                // Drawn, not typed: the brand fonts have no star.
                let b = Rect::from_center_size(r.center(), vec2(stars as f32 * 34.0 + 30.0, 64.0));
                ui.painter().rect_filled(b, 8.0, fill);
                paint_stars(ui.painter(), pos2(b.left() + 32.0, b.center().y), stars as u8, 14.0, BONE.gamma_multiply(a));
            } else {
                let g = ui.painter().layout_no_wrap(text.clone(), FontId::new(34.0, semi()), BONE.gamma_multiply(a));
                let b = Rect::from_center_size(r.center(), g.size() + vec2(40.0, 20.0));
                ui.painter().rect_filled(b, 8.0, fill);
                ui.painter().galley(b.center() - g.size() / 2.0, g, BONE);
            }
            ui.ctx().request_repaint();
        }
        false
    }

    /// Nothing to go through: say why, and how to get the frames back.
    fn cull_nothing(&mut self, ui: &mut Ui, area: Rect) {
        let (title, why) = if self.files.is_empty() {
            ("No frames to cull", "Open a folder in the Library first.".to_string())
        } else {
            match self.cull.only {
                1 => ("Nothing left to rate", "Every frame has stars or a flag.".into()),
                2 => ("No picks yet", format!("Press {} on a frame to pick it.", keys::display(self.keymap.key("pick")))),
                3 => ("No rejects", format!("Press {} on a frame to reject it.", keys::display(self.keymap.key("reject")))),
                _ => ("No frames to cull", if self.filters_on() { "The Library's filters hide every frame. Change them there.".into() } else { "The Library's search hides every frame. Change it there.".into() }),
            }
        };
        let mut all = false;
        ui.scope_builder(egui::UiBuilder::new().max_rect(Rect::from_center_size(area.center(), vec2(area.width().min(460.0), 130.0))), |ui| {
            ui.vertical_centered(|ui| {
                ui.label(RichText::new(title).family(display()).size(22.0).color(TEXT));
                ui.add_space(6.0);
                ui.label(RichText::new(why).size(13.0).color(TEXT2));
                if self.cull.only > 0 && !self.files.is_empty() {
                    ui.add_space(12.0);
                    all = ui.add(egui::Button::new("Show every frame").min_size(vec2(0.0, 28.0))).clicked();
                }
            });
        });
        if all {
            self.cull.show_only(0);
        }
    }

    /// Past the last frame: what was kept, and what is left to do.
    fn cull_end(&mut self, ui: &mut Ui, area: Rect) {
        let [picked, rejected, rated, left] = self.cull.count;
        let title = ["End of the roll", "End of the unrated frames", "End of the picks", "End of the rejects"][self.cull.only.min(3)];
        let line = |n: usize, what: &str| format!("{n} {what}");
        let mut sums = vec![line(picked, "picked"), line(rejected, "rejected")];
        if rated > 0 {
            sums.push(line(rated, "rated"));
        }
        sums.push(line(left, "left"));
        let back = format!("{} goes back to the last frame", keys::display(self.keymap.key("prev")));
        let (mut go, mut first, mut away) = (false, false, false);
        ui.scope_builder(egui::UiBuilder::new().max_rect(Rect::from_center_size(area.center(), vec2(area.width().min(520.0), 230.0))), |ui| {
            ui.vertical_centered(|ui| {
                ui.label(RichText::new(title).family(display()).size(28.0).color(TEXT));
                ui.add_space(8.0);
                ui.label(RichText::new(sums.join("  \u{b7}  ")).size(14.0).color(TEXT2));
                ui.add_space(18.0);
                let main = if left > 0 { Some(format!("Go through the {left} left")) } else if picked > 0 && self.cull.only != 2 { Some(format!("See the {picked} picked")) } else { None };
                let other = "Back to the first frame";
                // Both buttons on one line, centred.
                let wide = |ui: &Ui, t: &str| ui.painter().layout_no_wrap(t.into(), FontId::new(13.0, semi()), TEXT).size().x + 2.0 * ui.spacing().button_padding.x;
                let w = main.as_ref().map_or(0.0, |t| wide(ui, t) + 8.0) + wide(ui, other);
                ui.allocate_ui_with_layout(vec2(w, 32.0), Layout::left_to_right(Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    ui.spacing_mut().interact_size.y = 32.0;
                    if let Some(t) = &main {
                        go = primary(ui, t, true).clicked();
                    }
                    first = ui.button(other).clicked();
                });
                if rejected > 0 && self.folder.is_some() {
                    ui.add_space(8.0);
                    away = ui.add(egui::Button::new(format!("Move {rejected} reject{} to _rejects…", if rejected == 1 { "" } else { "s" })).min_size(vec2(0.0, 32.0)))
                        .on_hover_text("Moves the rejected files and their settings into a _rejects folder inside this roll's folder. Nothing is deleted").clicked();
                }
                ui.add_space(12.0);
                ui.label(RichText::new(back).size(12.0).color(TEXT3));
            });
        });
        if go {
            self.cull.show_only(if left > 0 { 1 } else { 2 });
            self.lib_sel = self.files.first().cloned();
        }
        if away {
            self.choose(menus::Cmd::MoveRejects);
        }
        if first {
            self.cull.end = false;
            self.lib_sel = self.cull.frames.first().cloned();
        }
    }

    // ---------- the panel ----------

    /// Cull's sharpness tools: this frame's score, skipping soft frames, and picking the sharpest of each burst.
    fn sharpness_block(&mut self, ui: &mut Ui) {
        ui.label(caps("Sharpness"));
        let sel = self.lib_sel.clone();
        let score = sel.as_ref().and_then(|f| self.cull.sharp.get(f)).copied();
        // Lead with where the frame ranks; the raw score only means something next to others.
        let rank = sel.as_ref().and_then(|f| self.sharp_rank(f));
        ui.horizontal(|ui| {
            ui.label(RichText::new(rank.unwrap_or_else(|| if score.is_some() { "This frame".into() } else { "Not scored yet".into() })).size(12.5));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.label(RichText::new(score.map(|v| v.to_string()).unwrap_or("\u{2014}".into())).monospace().size(11.5).color(TEXT3))
                    .on_hover_text("Edge strength for the picture's contrast, 0–100. Compare frames of the same scene, not across scenes.");
            });
        });
        // The bar shows this frame's score. With Skip soft frames on, its mark is the threshold: drag it.
        let skip = self.cull.skip_soft;
        let (hit, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 18.0), if skip { Sense::click_and_drag() } else { Sense::hover() });
        let bar = Rect::from_center_size(hit.center(), vec2(hit.width(), 6.0));
        ui.painter().rect_filled(bar, 3.0, hex(0x3A3A40));
        if let Some(v) = score {
            let x = bar.left() + bar.width() * v as f32 / 100.0;
            let soft = skip && (v as f32) < self.cull.soft_below();
            ui.painter().rect_filled(Rect::from_min_max(bar.min, pos2(x, bar.bottom())), 3.0, if soft { TEXT3 } else { BONE });
        }
        if skip {
            if (resp.dragged() || resp.clicked()) && let Some(p) = resp.interact_pointer_pos() {
                self.cull.soft_below = Some(((p.x - bar.left()) / bar.width() * 100.0).clamp(0.0, 100.0).round());
            }
            let t = bar.left() + bar.width() * self.cull.soft_below() / 100.0;
            let hot = resp.hovered() || resp.dragged();
            ui.painter().line_segment([pos2(t, hit.top()), pos2(t, hit.bottom())], Stroke::new(if hot { 2.5 } else { 1.5 }, TEXT));
            ui.painter().circle_filled(pos2(t, hit.top() + 2.0), if hot { 4.5 } else { 3.5 }, TEXT);
            if hot {
                ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
            }
        }
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            ui.label(RichText::new("Skip soft frames").size(12.5)).on_hover_text("Arrow keys step over frames scored below a mark you set on the bar");
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| switch(ui, &mut self.cull.skip_soft));
        });
        let frames = self.cull.frames.clone();
        if self.cull.skip_soft {
            // Every frame, so a folder opened later is scored too; frames already scored or tried are skipped.
            let c = &self.cull;
            let want = frames.iter().filter(|f| !c.sharp.contains_key(*f) && !c.unscored.contains(*f) && !c.scoring.contains(*f)).cloned().collect();
            self.score_frames(ui.ctx(), want);
            let scored = frames.iter().filter(|f| self.cull.sharp.contains_key(*f)).count();
            let soft = frames.iter().filter(|f| self.cull.is_soft(f)).count();
            let line = if scored < frames.len() && !self.cull.scoring.is_empty() {
                format!("Scoring {scored} of {}…", frames.len())
            } else {
                format!("Skips below {:.0}: arrow keys step over {soft} soft frame{} of {}. Drag the mark to change it.", self.cull.soft_below(), if soft == 1 { "" } else { "s" }, frames.len())
            };
            ui.label(RichText::new(line).size(11.0).color(TEXT3));
        }
        ui.add_space(6.0);
        let busy = self.cull.pick_groups.is_some();
        if ui.add_enabled(!busy, egui::Button::new(if busy { "Scoring bursts\u{2026}" } else { "Pick the sharpest of each burst" }).min_size(vec2(ui.available_width(), 32.0)))
            .on_hover_text("Finds bursts and near-duplicates, picks the sharpest frame of each and marks the others as rejects. Frames you already rated or flagged are left alone, and nothing is deleted.")
            .clicked()
        {
            self.pick_sharpest(ui.ctx());
        }
        if self.cull.burst_undo.is_some() && ui.add(egui::Button::new("Undo burst picks").min_size(vec2(ui.available_width(), 28.0))).on_hover_text("Put back every flag the last run changed (Ctrl+Z)").clicked() {
            self.undo_bursts();
        }
        ui.add_space(14.0);
    }

    pub(super) fn cull_panel(&mut self, ui: &mut Ui) {
        self.cull_frames();
        // In a low window the panel scrolls, with the bar in its margin rather than over the switches.
        let r = ui.available_rect_before_wrap();
        let mut wide = ui.new_child(egui::UiBuilder::new().max_rect(Rect::from_min_max(r.min, r.max + vec2(14.0, 12.0))));
        egui::ScrollArea::vertical().id_salt("cull_panel").auto_shrink([false, false]).show(&mut wide, |ui| {
            ui.set_max_width(r.width());
            self.cull_controls(ui);
        });
        ui.allocate_rect(r, Sense::hover());
    }

    /// How far through the roll you are, and which of its frames to go through.
    fn progress_block(&mut self, ui: &mut Ui) {
        ui.label(caps("Progress"));
        ui.add_space(2.0);
        let [picked, rejected, rated, left] = self.cull.count;
        let total = (picked + rejected + rated + left).max(1) as f32;
        let (hit, _) = ui.allocate_exact_size(vec2(ui.available_width(), 8.0), Sense::hover());
        let bar = Rect::from_center_size(hit.center(), vec2(hit.width(), 4.0));
        ui.painter().rect_filled(bar, 0.0, hex(0x3A3A40));
        let mut x = bar.left();
        for (n, c) in [(picked, BONE), (rated, TEXT2), (rejected, TEXT3)] {
            let w = bar.width() * n as f32 / total;
            ui.painter().rect_filled(Rect::from_min_size(pos2(x, bar.top()), vec2(w, 4.0)), 0.0, c);
            x += w;
        }
        let rated = if rated > 0 { format!(" \u{b7} {rated} rated") } else { String::new() };
        ui.label(RichText::new(format!("{picked} picked{rated} \u{b7} {rejected} rejected \u{b7} {left} left")).size(12.0).color(TEXT2));
        ui.add_space(4.0);
        let was = self.cull.only;
        segmented(ui, &mut self.cull.only, &["All", "Unrated", "Picks", "Rejects"]);
        if self.cull.only != was {
            if self.cull.end {
                self.lib_sel = self.files.first().cloned(); // from the end, start the new list at its beginning
            }
            self.cull.show_only(self.cull.only);
        }
        if self.cull.hidden > 0 {
            let n = self.cull.hidden;
            let why = if self.filters_on() { format!("The Library's filters hide {n} more") } else if !self.lib_query.trim().is_empty() { format!("The Library's search hides {n} more") } else { format!("{n} more in closed stacks") };
            ui.label(RichText::new(why).size(11.0).color(TEXT3));
        }
        ui.add_space(14.0);
    }

    fn cull_controls(&mut self, ui: &mut Ui) {
        self.progress_block(ui);
        let sel = self.lib_sel.clone();
        let k = |id: &str| keys::display(self.keymap.key(id));
        let (pick_key, reject_key, zoom_key, compare_key) = (k("pick"), k("reject"), k("zoom"), k("compare"));
        let hint = format!("{} {} step, Ctrl+Z takes back a mark, ? shows every key", k("next"), k("prev"));
        // Cull's one question is keep or not, so the answer comes first, each control with its key.
        if let Some(f) = sel.clone().filter(|_| !self.cull.end) {
            let m = self.meta.get(&f).copied().unwrap_or_default();
            ui.label(caps("Rating"));
            ui.add_space(2.0);
            ui.horizontal(|ui| {
                let (r, resp) = ui.allocate_exact_size(vec2(5.0 * 30.0, 30.0), Sense::click());
                let hover = resp.hover_pos().map(|p| (((p.x - r.left()) / 30.0) as u8 + 1).min(5));
                let first = pos2(r.left() + 15.0, r.center().y);
                for i in 0..5u8 {
                    let lit = i < hover.unwrap_or(m.rating);
                    paint_stars(ui.painter(), first + vec2(i as f32 * 30.0, 0.0), 1, 10.0, if lit { if hover.is_some() { TEXT2 } else { ACCENT } } else { BTN_BORDER });
                }
                if resp.on_hover_text("Click a star, or press 0–5").clicked()
                    && let Some(n) = hover
                {
                    self.rate(&f, Some(if n == m.rating { 0 } else { n }), None, None);
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| ui.label(RichText::new("0–5").monospace().size(11.0).color(TEXT3)));
            });
            ui.add_space(4.0);
            ui.columns(2, |c| {
                for (i, (flag, name, key)) in [(1i8, "Pick", &pick_key), (-1, "Reject", &reject_key)].into_iter().enumerate() {
                    let on = m.flag == flag;
                    let b = egui::Button::new(RichText::new(format!("{name}   {key}")).color(if on { INK } else { TEXT }))
                        .fill(if on { if flag > 0 { BONE } else { REJECT } } else { Color32::TRANSPARENT })
                        .stroke(Stroke::new(1.0, if on { Color32::TRANSPARENT } else { BTN_BORDER }))
                        .min_size(vec2(c[i].available_width(), 32.0));
                    if c[i].add(b).clicked() {
                        self.rate(&f, None, Some(if on { 0 } else { flag }), None);
                    }
                }
            });
        }
        ui.horizontal(|ui| {
            ui.label(RichText::new("Next frame after marking").size(12.5)).on_hover_text("Rating, flagging or labelling a frame goes straight on to the next one");
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if switch(ui, &mut self.cull.advance).changed()
                    && let Some(d) = keys::dirs_config()
                {
                    let kept = serde_json::to_string(&Kept { advance: self.cull.advance }).unwrap_or_default();
                    if let Err(e) = std::fs::create_dir_all(&d).and_then(|_| crate::write_atomic(&d.join("cull.json"), kept.as_bytes())) {
                        self.status = format!("Could not save this setting: {e}");
                    }
                }
            });
        });
        ui.add_space(14.0);
        ui.label(caps("View"));
        ui.horizontal(|ui| {
            ui.label(RichText::new("Zoom").size(12.5));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                self.zoom_menu(ui, false);
                ui.label(RichText::new(&zoom_key).monospace().size(11.0).color(TEXT3));
            });
        });
        ui.horizontal(|ui| {
            ui.label(RichText::new("Compare two").size(12.5));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                switch(ui, &mut self.cull.compare);
                ui.label(RichText::new(&compare_key).monospace().size(11.0).color(TEXT3));
            });
        });
        if self.cull.compare {
            ui.label(RichText::new("The left one stays and the arrow keys change the right one. ↑ keeps the outlined one on the left. Click a photo to outline and mark it.").size(11.0).color(TEXT3));
        }
        ui.horizontal(|ui| {
            ui.label(RichText::new("Focus check").size(12.5));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| switch(ui, &mut self.cull.focus));
        });
        if self.cull.focus {
            ui.label(RichText::new("Green marks the sharpest edges. No green on the subject means it missed focus.").size(11.0).color(TEXT3));
        }
        ui.add_space(14.0);
        let stats = sel.as_ref().and_then(|f| self.cull.stats.get(f)).and_then(|s| s.as_ref());
        ui.label(caps(if stats.is_some() { "Raw histogram" } else { "Histogram" }));
        ui.add_space(4.0);
        let look = sel.as_ref().and_then(|f| self.cull.cache.get(f));
        if let Some((bins, clipped)) = stats.map(|s| (&s.bins, s.clipped)).or(look.map(|l| (&l.bins, l.clipped))) {
            histogram(ui, bins);
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                ui.label(RichText::new("Clipped").size(12.0).color(TEXT3));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    for (k, n) in ["B", "G", "R"].iter().enumerate() {
                        let v = clipped[2 - k];
                        ui.label(RichText::new(format!("{n} {v:.2}%")).monospace().size(11.5).color(if v > 0.5 { WARN } else { TEXT2 }));
                    }
                });
            });
            let raw = sel.as_ref().is_some_and(|f| load::is_raw_photo(f) && !self.cull.stats.contains_key(f));
            ui.label(RichText::new(if stats.is_some() { "From the sensor data" } else if raw { "From the camera's picture. Reading the sensor…" } else { "From the picture as rendered" }).size(11.0).color(TEXT3))
                .on_hover_text("The sensor data of a RAW shows what can still be recovered. The picture of a JPEG or TIFF is all there is");
        } else {
            ui.add_space(96.0);
        }
        ui.add_space(14.0);
        self.sharpness_block(ui);
        ui.label(RichText::new(hint).size(11.0).color(TEXT3));
        let rejects = self.counts().rejects;
        // Only offered when there is something to move. It moves files on disk, so it gets its own section
        // at the foot of the panel, away from the flag-only actions.
        if rejects > 0 {
            ui.add_space(22.0);
            ui.separator();
            ui.add_space(8.0);
            ui.label(caps("Files"));
            ui.label(RichText::new(format!("Moves {rejects} rejected file{} and their settings into a _rejects folder inside this roll's folder. Nothing is deleted.", if rejects == 1 { "" } else { "s" })).size(11.0).color(TEXT3));
            ui.add_space(4.0);
            if ui.add(egui::Button::new(format!("Move {rejects} reject{} to _rejects…", if rejects == 1 { "" } else { "s" })).min_size(vec2(ui.available_width(), 32.0))).clicked() {
                self.choose(menus::Cmd::MoveRejects);
            }
        }
    }
}

/// The plain ways `cull_frames` and `sharp_rank` worked before their answers were kept, word for word, for the
/// tests to hold the kept answers against.
#[cfg(test)]
impl App {
    /// As if Cull had been opened on this roll already, with this list chosen and these frames marked since.
    pub(super) fn cull_set(&mut self, only: usize, touched: &[PathBuf]) {
        self.cull.roll = Some(self.thumb_gen.load(std::sync::atomic::Ordering::Relaxed));
        self.cull.only = only;
        if self.cull.touched.len() != touched.len() || touched.iter().any(|f| !self.cull.touched.contains(f)) {
            *self.cull.touched = touched.iter().cloned().collect();
        }
    }

    /// What `cull_frames` leaves: the counts, the hidden frames, the list and the frame selected.
    pub(super) fn cull_frames_kept(&mut self) -> ([usize; 4], usize, Vec<PathBuf>, Option<PathBuf>) {
        self.cull_frames();
        (self.cull.count, self.cull.hidden, self.cull.frames.to_vec(), self.lib_sel.clone())
    }

    pub(super) fn cull_frames_plain(&self) -> ([usize; 4], usize, Vec<PathBuf>, Option<PathBuf>) {
        let shown: HashSet<PathBuf> = self.lib_visible_plain().into_iter().collect();
        let (mut count, mut hidden) = ([0; 4], 0);
        let mut frames = vec![];
        for f in &self.files {
            let touched = self.cull.touched.contains(f);
            if !touched && !shown.contains(f) {
                hidden += 1;
                continue;
            }
            let m = self.meta.get(f).copied().unwrap_or_default();
            count[if m.flag > 0 { 0 } else if m.flag < 0 { 1 } else if m.rating > 0 { 2 } else { 3 }] += 1;
            if touched || wanted(self.cull.only, m) {
                frames.push(f.clone());
            }
        }
        let mut sel = self.lib_sel.clone();
        if self.lib_sel.as_ref().is_none_or(|s| !frames.contains(s)) {
            let here = self.lib_sel.as_ref().and_then(|s| self.files.iter().position(|f| f == s)).unwrap_or(0);
            let listed: HashSet<&PathBuf> = frames.iter().collect();
            sel = self.files[here.min(self.files.len())..].iter().find(|f| listed.contains(f)).or(frames.last()).cloned();
        }
        (count, hidden, frames, sel)
    }

    pub(super) fn sharp_rank_kept(&self, f: &PathBuf) -> Option<String> {
        self.sharp_rank(f)
    }

    pub(super) fn sharp_rank_plain(&self, f: &PathBuf) -> Option<String> {
        let v = *self.cull.sharp.get(f)?;
        let burst = self.burst_of.get(f).and_then(|k| self.bursts.get(*k)).or_else(|| self.cull.groups.iter().find(|g| g.contains(f)));
        if let Some(g) = burst {
            let scored: Vec<u8> = g.iter().filter_map(|x| self.cull.sharp.get(x).copied()).collect();
            if scored.len() >= 2 {
                let rank = scored.iter().filter(|s| **s > v).count() + 1;
                return Some(if rank == 1 { format!("Sharpest of {} in burst", scored.len()) } else { format!("{} of {} in burst", ordinal(rank), scored.len()) });
            }
        }
        let scored: Vec<u8> = self.cull.frames.iter().filter_map(|x| self.cull.sharp.get(x).copied()).collect();
        if scored.len() < 3 {
            return None;
        }
        let (n, below) = (scored.len(), scored.iter().filter(|s| **s < v).count());
        // Frames are measured as they are reached.
        let of = if n == self.cull.frames.len() { format!("of the {n} shown") } else { format!("of {n} measured") };
        Some(if below + 1 == n { format!("Sharpest {of}") } else if below == 0 { format!("{} {of}", if scored.iter().any(|s| *s > v) { "Softest" } else { "As sharp as the rest" }) } else { format!("Sharper than {}% {of}", below * 100 / (n - 1)) })
    }

    /// The frame's place in Cull's list, as the strip's "3 of 40" has it.
    pub(super) fn cull_place_kept(&self, f: &Path) -> Option<usize> {
        self.cull_place(f)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stepping_passes_over_frames_and_ends_past_the_last() {
        assert_eq!(step_over(5, 1, 1, |_| false), Some(2));
        assert_eq!(step_over(5, 1, 1, |j| j == 2 || j == 3), Some(4));
        assert_eq!(step_over(5, 1, 1, |j| j > 1), None);
        assert_eq!(step_over(5, 4, 1, |_| false), None);
        assert_eq!(step_over(5, 0, -1, |_| false), None);
        assert_eq!(step_over(5, 4, -1, |j| j == 3), Some(2));
    }

    #[test]
    fn undo_keeps_its_place_among_the_keys_typed() {
        let d = std::env::temp_dir().join(format!("ferrotype-cull-order-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let files: Vec<PathBuf> = (0..2).map(|i| d.join(format!("a{i}.jpg"))).collect();
        files.iter().for_each(|f| std::fs::write(f, b"").unwrap());
        let mut app = App::new();
        (app.files, app.lib_sel, app.module) = (files.clone(), Some(files[0].clone()), Module::Cull);
        app.cull.frames = Arc::new(files.clone());
        // Reject, no: pick, and the next one. All in one slow frame.
        let press = |key, modifiers| egui::Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers };
        let events = vec![press(Key::X, Modifiers::NONE), press(Key::Z, Modifiers::CTRL | Modifiers::COMMAND), press(Key::P, Modifiers::NONE), press(Key::ArrowRight, Modifiers::NONE)];
        let _ = egui::Context::default().run_ui(egui::RawInput { events, ..Default::default() }, |ui| app.cull_typed(ui.ctx()));
        app.settle();
        assert_eq!((params_for(&files[0]).flag, app.lib_sel.as_ref()), (1, Some(&files[1])));
        // On and on, faster than the files are written: each undo is for the mark before it, and the screen says what
        // the files do. (The marks of these frames, without a file, aren't known.)
        let more: Vec<PathBuf> = (2..8).map(|i| d.join(format!("a{i}.jpg"))).collect();
        more.iter().for_each(|f| std::fs::write(f, b"").unwrap());
        app.files.extend(more.clone());
        app.cull.frames = Arc::new(app.files.clone());
        app.lib_sel = Some(more[0].clone());
        let events: Vec<_> = more.iter().flat_map(|_| [press(Key::X, Modifiers::NONE), press(Key::Num3, Modifiers::NONE), press(Key::Z, Modifiers::CTRL | Modifiers::COMMAND), press(Key::ArrowRight, Modifiers::NONE)]).collect();
        let _ = egui::Context::default().run_ui(egui::RawInput { events, ..Default::default() }, |ui| app.cull_typed(ui.ctx()));
        app.settle();
        for f in &more {
            let (p, m) = (params_for(f), app.meta[f]);
            assert_eq!((p.flag, p.rating, m.flag, m.rating), (-1, 0, -1, 0));
        }
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn every_mark_has_a_key() {
        let marks = keys::ACTIONS.iter().filter_map(|a| mark_of(a.0)).count();
        assert_eq!(marks, 14); // 0 to 5 stars, pick, reject and clear, five labels
        assert_eq!(mark_of("rate3"), Some((Some(3), None, None)));
        assert_eq!(mark_of("next"), None);
    }

    #[test]
    fn the_lists_hold_what_their_names_say() {
        let m = |rating, flag| Meta { rating, flag, ..Default::default() };
        let all = [m(0, 0), m(3, 0), m(0, 1), m(5, 1), m(0, -1), m(2, -1)];
        let list = |only: usize| all.iter().map(|m| wanted(only, *m)).collect::<Vec<_>>();
        assert_eq!(list(0), [true; 6]);
        assert_eq!(list(1), [true, false, false, false, false, false]);
        assert_eq!(list(2), [false, false, true, true, false, false]);
        assert_eq!(list(3), [false, false, false, false, true, true]);
        // A label alone doesn't count as rated.
        assert!(wanted(1, Meta { label: 2, ..Default::default() }));
    }
}
