//! Saves edits on a thread of its own, so a network drive, a cloud folder or a sleeping disk never holds up the
//! window. What keeps the edits safe:
//! - An edit that isn't in its file yet is still the photo's: `read_params` asks here first (`held`), so nothing in
//!   the app (opening, printing, thumbnails, syncing) sees older ones or builds on them.
//! - One thread at a time writes a photo's edits, in the order they were made; of those waiting only the newest.
//! - A write that fails is kept, tried again and reported. It is dropped only once written, or when you choose to
//!   quit without it.
//! - A change made from the edits a photo has (`change`) starts again when others are saved meanwhile.
//! - Renaming, moving rejects and deleting a copy move or remove edits files, so they wait for the writes first.
//! - The window closes when everything is written (`app/disk.rs`), and `finish` waits on every other way out.
use crate::develop::{Params, Snapshot};
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

#[derive(Clone)]
struct Edit {
    path: PathBuf,
    params: Arc<Params>,
}

/// What the window should tell.
pub enum News {
    /// Edits that could not be written (which photo, and why). They are kept and tried again.
    Refused(PathBuf, String),
    /// Everything refused before is written now.
    Caught,
    /// The photo's edits were changed by something else while it was open here: what that had is kept with the
    /// edits, as these snapshots.
    Clash(PathBuf, Vec<Snapshot>),
    /// The edits are saved, but the rating and so on didn't reach the photo's XMP.
    Xmp(PathBuf, String),
}

/// A file as this window last read or wrote it, to notice when something else changes it.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Seen {
    Missing,
    Unreadable,
    Is(u64),
}

impl Seen {
    pub fn of(r: &std::io::Result<Vec<u8>>) -> Seen {
        match r {
            Ok(b) => Seen::bytes(b),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Seen::Missing,
            Err(_) => Seen::Unreadable,
        }
    }

    pub fn bytes(b: &[u8]) -> Seen {
        let mut h = DefaultHasher::new();
        b.hash(&mut h);
        Seen::Is(h.finish())
    }
}

struct Queue {
    /// The newest edits of each photo that has some to write, longest waiting first.
    waiting: Vec<Edit>,
    writing: Vec<Edit>,
    refused: Vec<(Edit, String)>,
    /// When to try the refused ones again, and how often that failed so far.
    retry: Option<Instant>,
    tries: u32,
    running: bool,
    /// Folders whose photos are being renamed: nothing is written there until the edits know their new names.
    paused: Vec<PathBuf>,
    /// Photos `change` is at work on, and whether their edits were saved again since it read them.
    changing: Vec<(u64, PathBuf, bool)>,
    /// The photo open in the window and its edits file as last read or written.
    open: Option<(PathBuf, Seen)>,
    news: Vec<News>,
}

static QUEUE: Mutex<Queue> = Mutex::new(Queue { waiting: vec![], writing: vec![], refused: vec![], retry: None, tries: 0, running: false, paused: vec![], changing: vec![], open: None, news: vec![] });
static CHANGED: Condvar = Condvar::new();
/// The window, to draw it again when there is something to show.
static WINDOW: OnceLock<eframe::egui::Context> = OnceLock::new();

fn queue() -> MutexGuard<'static, Queue> {
    QUEUE.lock().unwrap_or_else(|e| e.into_inner())
}

fn wait(q: MutexGuard<'static, Queue>) -> MutexGuard<'static, Queue> {
    CHANGED.wait(q).unwrap_or_else(|e| e.into_inner())
}

pub fn set_window(ctx: &eframe::egui::Context) {
    let _ = WINDOW.set(ctx.clone());
}

/// Draw the window again: a message from a thread shows when it arrives, not at the next mouse move.
pub fn wake() {
    if let Some(w) = WINDOW.get() {
        w.request_repaint();
    }
}

impl Queue {
    fn tell(&mut self, n: News) {
        if WINDOW.get().is_none() {
            // The command line has no status line. Failures are the caller's to report there.
            if let News::Xmp(p, e) = n {
                eprintln!("{}: {e}", p.display());
            }
            return;
        }
        self.news.push(n);
        wake();
    }
}

pub fn news() -> Vec<News> {
    std::mem::take(&mut queue().news)
}

/// Why a file could not be written, in words.
pub fn why(e: &std::io::Error) -> String {
    use std::io::ErrorKind::*;
    match e.kind() {
        StorageFull | QuotaExceeded => "the disk is full".into(),
        PermissionDenied | ReadOnlyFilesystem => "the folder is read-only".into(),
        NotFound => "its folder is gone".into(),
        InvalidFilename => "its name is too long for one more ending".into(),
        _ => e.to_string(),
    }
}

/// Write `p` as the photo's edits, soon. Returns at once.
pub fn save(path: &Path, p: &Params) {
    let mut q = queue();
    q.touched(path);
    q.refused.retain(|(e, _)| e.path != path);
    let e = Edit { path: path.to_path_buf(), params: Arc::new(p.clone()) };
    match q.waiting.iter_mut().find(|w| w.path == path) {
        Some(w) => *w = e,
        None => q.waiting.push(e),
    }
    if !q.running {
        q.running = std::thread::Builder::new().name("saver".into()).spawn(run).is_ok();
    }
    let running = q.running;
    drop(q);
    CHANGED.notify_all();
    if !running {
        while write_next() {} // no thread to be had
    }
}

fn run() {
    loop {
        if write_next() {
            continue;
        }
        let mut q = queue();
        if q.next().is_some() {
            continue; // came in between
        }
        match q.retry.filter(|_| !q.refused.is_empty()) {
            Some(at) if at <= Instant::now() => q.try_again(),
            Some(at) => drop(CHANGED.wait_timeout(q, at - Instant::now()).unwrap_or_else(|e| e.into_inner())),
            None => drop(wait(q)),
        }
    }
}

impl Queue {
    /// The photo to write next: the one that has waited longest and isn't being written.
    fn next(&self) -> Option<usize> {
        self.waiting.iter().position(|e| !self.renaming(&e.path) && !self.writing.iter().any(|w| w.path == e.path))
    }

    fn renaming(&self, photo: &Path) -> bool {
        self.paused.iter().any(|d| Some(d.as_path()) == photo.parent())
    }

    /// The photo has other edits now than a `change` may have read.
    fn touched(&mut self, photo: &Path) {
        self.changing.iter_mut().filter(|c| c.1 == photo).for_each(|c| c.2 = true);
    }

    fn try_again(&mut self) {
        self.retry = None;
        let refused = std::mem::take(&mut self.refused);
        self.waiting.extend(refused.into_iter().map(|r| r.0));
    }
}

/// Write the photo that has waited longest. False when none waits.
fn write_next() -> bool {
    let mut q = queue();
    let Some(i) = q.next() else { return false };
    let e = q.waiting.remove(i);
    q.writing.push(e.clone());
    drop(q);
    // Flushed to the disk itself: this thread has the time, and it is work done by hand.
    let r = attempt(&e, true);
    let mut q = queue();
    q.writing.retain(|w| w.path != e.path);
    match r {
        Ok(()) if q.refused.is_empty() && q.waiting.is_empty() && q.tries > 0 => {
            q.tries = 0;
            q.tell(News::Caught);
        }
        Ok(()) => {}
        Err(err) => {
            let why = why(&err);
            q.tell(News::Refused(e.path.clone(), why.clone()));
            // Newer edits of it made meanwhile are the ones to keep.
            if !q.waiting.iter().any(|w| w.path == e.path) {
                q.refused.push((e, why));
            }
            q.retry = Some(Instant::now() + Duration::from_secs(3 << q.tries.min(4)));
            q.tries += 1;
        }
    }
    drop(q);
    CHANGED.notify_all();
    true
}

fn attempt(e: &Edit, durable: bool) -> std::io::Result<()> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| crate::write_sidecar(&e.path, &e.params, durable)))
        .unwrap_or_else(|p| Err(std::io::Error::other(crate::app::panic_text(&*p))))
}

/// The queue once nobody is writing this photo's edits.
fn free(path: &Path) -> MutexGuard<'static, Queue> {
    let mut q = queue();
    while q.writing.iter().any(|w| w.path == path) {
        q = wait(q);
    }
    q
}

/// Write the photo's edits now, on this thread, in place of any still waiting (`p` was made from those: see `held`).
/// While its folder's photos are being renamed they wait, as `save`'s do.
pub fn write(path: &Path, p: &Params) -> std::io::Result<()> {
    let mut q = free(path);
    if q.renaming(path) {
        drop(q);
        save(path, p);
        return Ok(());
    }
    q.touched(path);
    write_now(q, path, p)
}

/// Change the photo's edits and write them now. `f` makes the new ones from those the photo has, in its file or not.
/// It is asked again when others were saved while it was at it: the window may save an edit of a photo that a batch
/// is changing, and neither may undo the other. Returns the edits before and after.
pub fn change(path: &Path, f: impl Fn(&Params) -> Result<Params, String>) -> Result<(Params, Params), String> {
    static N: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    struct Mine(u64);
    impl Drop for Mine {
        fn drop(&mut self) {
            queue().changing.retain(|c| c.0 != self.0);
        }
    }
    let mine = Mine(N.fetch_add(1, std::sync::atomic::Ordering::Relaxed));
    queue().changing.push((mine.0, path.to_path_buf(), false));
    loop {
        let was = crate::params_for(path);
        let now = f(&was)?;
        if now == was {
            return Ok((was, now));
        }
        let mut q = free(path);
        if q.renaming(path) {
            return Err("the photos there are being renamed".into());
        }
        let me = q.changing.iter().position(|c| c.0 == mine.0);
        if me.is_some_and(|i| std::mem::take(&mut q.changing[i].2)) {
            continue;
        }
        q.touched(path);
        me.into_iter().for_each(|i| q.changing[i].2 = false);
        return write_now(q, path, &now).map(|()| (was, now)).map_err(|e| why(&e));
    }
}

fn write_now(mut q: MutexGuard<'static, Queue>, path: &Path, p: &Params) -> std::io::Result<()> {
    let e = Edit { path: path.to_path_buf(), params: Arc::new(p.clone()) };
    let n = q.waiting.len() + q.refused.len();
    q.waiting.retain(|w| w.path != path);
    q.refused.retain(|(w, _)| w.path != path);
    let unsaved = n > q.waiting.len() + q.refused.len();
    q.writing.push(e.clone());
    drop(q);
    let r = attempt(&e, false);
    let mut q = queue();
    q.writing.retain(|w| w.path != path);
    // The caller reports the failure, but edits that were waiting before must not go with it.
    if let Err(err) = &r
        && unsaved
        && !q.waiting.iter().any(|w| w.path == path)
    {
        q.refused.push((e, why(err)));
        q.retry.get_or_insert(Instant::now() + Duration::from_secs(3));
        q.tries = q.tries.max(1);
    }
    drop(q);
    CHANGED.notify_all();
    r
}

/// The photo's newest edits, when they aren't in its file (yet).
pub fn held(path: &Path) -> Option<Params> {
    let q = queue();
    let e = q.waiting.iter().chain(q.refused.iter().map(|r| &r.0)).chain(&q.writing).find(|e| e.path == path)?;
    let p = e.params.clone();
    drop(q);
    Some((*p).clone())
}

/// Wait until the photo's edits file is up to date (or can't be). Not while photos are renamed: that ends on the
/// window's thread, which may be the one asking.
pub fn settle(path: &Path) {
    let mut q = queue();
    while !q.renaming(path) && q.waiting.iter().chain(&q.writing).any(|e| e.path == path) {
        q = wait(q);
    }
}

/// Before files in `dir` are renamed or moved: every edit there written, or an error that names one that can't be.
pub fn settle_folder(dir: &Path) -> Result<(), String> {
    let here = |e: &Edit| e.path.parent() == Some(dir);
    let mut q = queue();
    if q.running && q.refused.iter().any(|r| here(&r.0)) {
        q.try_again();
        CHANGED.notify_all();
    }
    while !q.paused.iter().any(|d| d == dir) && q.waiting.iter().chain(&q.writing).any(here) {
        q = wait(q);
    }
    if q.paused.iter().any(|d| d == dir) {
        return Err("photos there are still being renamed".into());
    }
    match q.refused.iter().find(|r| here(&r.0)) {
        None => Ok(()),
        Some((e, why)) => Err(format!("the edits to {} are not saved yet ({why})", e.path.file_name().unwrap_or_default().to_string_lossy())),
    }
}

/// Hold the writes in `dir` while its photos are renamed, once those under way are done. Edits made meanwhile wait
/// for `renamed`.
pub fn pause(dir: &Path) {
    let mut q = queue();
    q.paused.push(dir.to_path_buf());
    CHANGED.notify_all();
    while q.writing.iter().any(|e| e.path.parent() == Some(dir)) {
        q = wait(q);
    }
}

/// The rename in these folders is over: `to` gives a photo's new path, if it has one. Edits still waiting go to the
/// new names.
pub fn renamed(dirs: &[PathBuf], to: impl Fn(&Path) -> Option<PathBuf>) {
    let mut q = queue();
    q.paused.retain(|d| !dirs.contains(d));
    let q2 = &mut *q;
    for p in q2.waiting.iter_mut().map(|e| &mut e.path).chain(q2.refused.iter_mut().map(|r| &mut r.0.path)).chain(q2.open.iter_mut().map(|o| &mut o.0)) {
        if let Some(new) = to(p) {
            *p = new;
        }
    }
    drop(q);
    CHANGED.notify_all();
}

/// The photo's edits are to be deleted: write none of them any more.
pub fn forget(path: &Path) {
    let mut q = queue();
    loop {
        q.waiting.retain(|e| e.path != path);
        q.refused.retain(|(e, _)| e.path != path);
        if !q.writing.iter().any(|e| e.path == path) {
            return;
        }
        q = wait(q);
    }
}

/// Give up on the edits that can't be saved: quitting without them was chosen.
pub fn forget_all() {
    let mut q = queue();
    q.waiting.clear();
    q.refused.clear();
}

/// Photos whose edits are not in their files, and why the first could not be written (None: still at it).
pub fn unsaved() -> (Vec<PathBuf>, Option<String>) {
    let q = queue();
    let all = q.refused.iter().map(|r| &r.0).chain(&q.waiting).chain(&q.writing);
    (all.map(|e| e.path.clone()).collect(), q.refused.first().map(|r| r.1.clone()))
}

/// Wait up to `most` for the writes under way. True when every edit is in its file.
pub fn finish(most: Duration) -> bool {
    let until = Instant::now() + most;
    let mut q = queue();
    while !(q.waiting.is_empty() && q.writing.is_empty()) {
        let now = Instant::now();
        if now >= until {
            return false;
        }
        q = CHANGED.wait_timeout(q, until - now).unwrap_or_else(|e| e.into_inner()).0;
    }
    q.refused.is_empty()
}

/// Try the refused edits again now.
pub fn retry_now() {
    queue().try_again();
    CHANGED.notify_all();
}

// ---------- the open photo ----------

/// The window opened `path`, whose edits file was `at`.
pub fn opened(path: &Path, at: Seen) {
    queue().open = Some((path.to_path_buf(), at));
}

/// The open photo's edits file as this window knows it. None: it isn't the open photo.
pub fn known(path: &Path) -> Option<Seen> {
    queue().open.as_ref().filter(|o| o.0 == path).map(|o| o.1)
}

pub(crate) fn wrote(path: &Path, bytes: &[u8]) {
    if let Some(o) = queue().open.as_mut().filter(|o| o.0 == path) {
        o.1 = Seen::bytes(bytes);
    }
}

pub(crate) fn tell(n: News) {
    queue().tell(n);
}

// ---------- work that must end before the window closes ----------

static JOBS: Mutex<Vec<(u64, String)>> = Mutex::new(vec![]);
static OUTPUTS: Mutex<Vec<PathBuf>> = Mutex::new(vec![]);
static STOP: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Work that writes files, such as a print: closing the window asks first while one of these is held.
pub struct Job(u64);

/// `what` ends the sentence "Ferrotype is still …".
pub fn job(what: &str) -> Job {
    static N: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    JOBS.lock().unwrap_or_else(|e| e.into_inner()).push((n, what.into()));
    Job(n)
}

impl Drop for Job {
    fn drop(&mut self) {
        JOBS.lock().unwrap_or_else(|e| e.into_inner()).retain(|j| j.0 != self.0);
        wake();
    }
}

/// What is being done, one entry for each kind of work.
pub fn jobs() -> Vec<String> {
    let mut all: Vec<String> = JOBS.lock().unwrap_or_else(|e| e.into_inner()).iter().map(|j| j.1.clone()).collect();
    all.dedup();
    all
}

/// Quitting now: loops over many files end after the one they are at.
pub fn stop() {
    STOP.store(true, std::sync::atomic::Ordering::Relaxed);
}

pub fn stopping() -> bool {
    STOP.load(std::sync::atomic::Ordering::Relaxed)
}

/// A new file being written. If the window is closed without waiting for it, what there is of it is removed: half a
/// print looks like a whole one in a folder.
pub struct Output(PathBuf);

pub fn output(path: &Path) -> Output {
    OUTPUTS.lock().unwrap_or_else(|e| e.into_inner()).push(path.to_path_buf());
    Output(path.to_path_buf())
}

impl Drop for Output {
    fn drop(&mut self) {
        let mut all = OUTPUTS.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(i) = all.iter().position(|p| *p == self.0) {
            all.remove(i);
        }
    }
}

/// The last thing the window does: the edits are written, and no half-written print stays behind.
pub fn at_exit() {
    queue().paused.clear();
    CHANGED.notify_all();
    // A share that no longer answers can't hold the process for ever; asking about it came before this.
    finish(Duration::from_secs(20));
    stop();
    for p in OUTPUTS.lock().unwrap_or_else(|e| e.into_inner()).iter() {
        let _ = std::fs::remove_file(p);
    }
}

/// `at_exit` on every way out, a crash in the drawing code included.
pub struct AtExit;

impl Drop for AtExit {
    fn drop(&mut self) {
        at_exit();
    }
}
