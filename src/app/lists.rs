//! Lists worked out from the open folder, kept until what they were worked out from changes.
//!
//! The Library worked out which photos pass its filters several times for every frame it drew: the grid, the
//! Print button and its tooltip, the selection. With 20,000 photos that was most of a 25 ms frame. Here each
//! answer is kept with a note of what it depended on, and worked out again only when that changed.
//!
//! Two ways of knowing what changed, both exact. The maps only the app's own code changes (`meta`, the search
//! details, the bursts) are `Counted`: every way to change one goes through `deref_mut`, which gives it a new
//! stamp. The lists of photos themselves (`files`, the selection) stay plain `Vec`s that any code may assign, so
//! they are compared with a copy, name by name (`Seen`): a few nanoseconds a photo, where working the list out
//! again took a microsecond.
use super::*;
use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::ops::{Deref, DerefMut};
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

/// A new number each time: two different states never share one, whichever value they belong to.
pub(super) fn stamp() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Relaxed)
}

/// A value that knows when it may have changed. Reading leaves its stamp alone; anything that could change it
/// has to borrow it mutably, and that gives it a new one first.
pub(super) struct Counted<T> {
    value: T,
    stamp: u64,
}

impl<T> Counted<T> {
    pub(super) fn stamp(&self) -> u64 {
        self.stamp
    }
}

impl<T: Default> Default for Counted<T> {
    fn default() -> Self {
        Counted { value: T::default(), stamp: stamp() }
    }
}

impl<T> Deref for Counted<T> {
    type Target = T;
    fn deref(&self) -> &T {
        &self.value
    }
}

impl<T> DerefMut for Counted<T> {
    fn deref_mut(&mut self) -> &mut T {
        self.stamp = stamp();
        &mut self.value
    }
}

/// Whether two lists hold the same names in the same order, byte for byte. (`==` on paths walks their parts,
/// which is ten times slower and also calls `a//b` and `a/b` equal: here that only means working a list out
/// once more than needed.)
pub(super) fn same(a: &[PathBuf], b: &[PathBuf]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(x, y)| x.as_os_str().as_encoded_bytes() == y.as_os_str().as_encoded_bytes())
}

/// A list of photos as it was when last looked at, with a stamp that changes when the list does. The names are
/// kept end to end in one buffer, so holding the list against them reads one of the two sides straight through.
#[derive(Default)]
pub(super) struct Seen {
    bytes: Vec<u8>,
    /// Where each name ends in `bytes`.
    ends: Vec<usize>,
    stamp: u64,
}

impl Seen {
    fn same(&self, now: &[PathBuf]) -> bool {
        if self.ends.len() != now.len() {
            return false;
        }
        let mut from = 0;
        now.iter().zip(&self.ends).all(|(f, end)| {
            let was = &self.bytes[from..*end];
            from = *end;
            was == f.as_os_str().as_encoded_bytes()
        })
    }

    pub(super) fn look(&mut self, now: &[PathBuf]) -> u64 {
        if self.stamp == 0 || !self.same(now) {
            self.bytes.clear();
            self.ends.clear();
            for f in now {
                self.bytes.extend_from_slice(f.as_os_str().as_encoded_bytes());
                self.ends.push(self.bytes.len());
            }
            self.stamp = stamp();
        }
        self.stamp
    }
}

/// A shared list as it was when last looked at. While it is held here nobody can change it in place (it has
/// two owners), so the same pointer is the same list, and no name needs comparing.
#[derive(Default)]
pub(super) struct SeenShared {
    was: Option<Arc<Vec<PathBuf>>>,
    stamp: u64,
}

impl SeenShared {
    pub(super) fn look(&mut self, now: &Arc<Vec<PathBuf>>) -> u64 {
        match &self.was {
            Some(was) if Arc::ptr_eq(was, now) => {}
            Some(was) if same(was, now) => self.was = Some(now.clone()),
            _ => {
                self.was = Some(now.clone());
                self.stamp = stamp();
            }
        }
        self.stamp
    }
}

/// One answer, kept with what it was worked out from.
pub(super) struct Memo<K, V> {
    made: RefCell<Option<(K, Rc<V>)>>,
}

impl<K, V> Default for Memo<K, V> {
    fn default() -> Self {
        Memo { made: RefCell::new(None) }
    }
}

impl<K: PartialEq, V> Memo<K, V> {
    /// The answer for `key`: the one kept if it was made for the same key, else `make`'s.
    pub(super) fn get(&self, key: K, make: impl FnOnce() -> V) -> Rc<V> {
        if let Some((k, v)) = &*self.made.borrow()
            && *k == key
        {
            return v.clone();
        }
        // Not borrowed while `make` runs: it may ask for other answers, or for this one.
        let v = Rc::new(make());
        *self.made.borrow_mut() = Some((key, v.clone()));
        v
    }
}

/// `a == b` for two paths, sooner. Paths are compared part by part, which takes a while to say no; here two names
/// whose last eight bytes differ, with no separator among them, are known to be different files at once (those
/// bytes are inside each path's last part, so the last parts differ). Anything else is compared as before.
pub(super) fn same_path(a: &Path, b: &Path) -> bool {
    let (x, y) = (a.as_os_str().as_encoded_bytes(), b.as_os_str().as_encoded_bytes());
    if x == y {
        return true;
    }
    if x.len() >= 8 && y.len() >= 8 {
        let (s, t) = (&x[x.len() - 8..], &y[y.len() - 8..]);
        let plain = |s: &[u8]| !s.iter().any(|c| matches!(c, b'/' | b'\\' | b':'));
        if s != t && plain(s) && plain(t) {
            return false;
        }
    }
    a == b
}

/// `list.iter().position(|g| g == f)`, sooner (see `same_path`).
pub(super) fn position(list: &[PathBuf], f: &Path) -> Option<usize> {
    list.iter().position(|g| same_path(g, f))
}

/// Where a photo was last found in one list that doesn't change, tried first the next time: the selection is
/// asked about every frame. The place given is always the first the photo has in the list, as `position` gives:
/// the place kept was found that way, and a path with the same bytes is the same path.
#[derive(Default)]
pub(super) struct Finder(Cell<usize>);

impl Finder {
    pub(super) fn place(&self, list: &[PathBuf], f: &Path) -> Option<usize> {
        let at = self.0.get();
        // Only for a place a search gave (or the first, which is first for whatever is there).
        if list.get(at).is_some_and(|g| g.as_os_str().as_encoded_bytes() == f.as_os_str().as_encoded_bytes()) {
            return Some(at);
        }
        let i = position(list, f)?;
        self.0.set(i);
        Some(i)
    }
}

/// A `Finder` for a list that may change: the place kept is forgotten when the list's stamp is another.
#[derive(Default)]
pub(super) struct Placed {
    list: Cell<u64>,
    found: Finder,
}

impl Placed {
    pub(super) fn place(&self, stamp: u64, list: &[PathBuf], f: &Path) -> Option<usize> {
        if self.list.replace(stamp) != stamp {
            self.found.0.set(0);
        }
        self.found.place(list, f)
    }
}

/// The photos the Library shows: those of `files` that pass its filters, in order, closed stacks as one.
pub(super) struct Shown {
    pub files: Vec<PathBuf>,
    /// How many of them aren't rejects: what Print prints when nothing is selected.
    pub prints: usize,
    /// A new number for every list made.
    pub stamp: u64,
    found: Finder,
}

impl Shown {
    fn new(files: Vec<PathBuf>, prints: usize) -> Self {
        Shown { files, prints, stamp: stamp(), found: Finder::default() }
    }

    /// The place of `f` among the photos shown.
    pub(super) fn place(&self, f: &Path) -> Option<usize> {
        self.found.place(&self.files, f)
    }
}

/// What the Library's filters were set to when a list was made.
#[derive(PartialEq, Clone)]
struct Filters {
    stamps: [u64; 6],
    query: String,
    rating: usize,
    status: usize,
    kinds: [bool; 4],
    labels: [bool; 5],
    stack: bool,
}

/// What the Print button's count was worked out from.
#[derive(PartialEq, Clone, Copy)]
struct PrintKey {
    /// 0 the frames picked for export, 1 the Library's selection, 2 Cull's list, 3 what the Library shows.
    from: u8,
    list: u64,
    files: u64,
    meta: u64,
}

/// How many of the folder's photos are marked each way.
#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub(super) struct Counts {
    /// Flagged or rated.
    pub marked: usize,
    pub picks: usize,
    pub rejects: usize,
    pub edited: usize,
    pub scans: usize,
}

/// What several photos are marked with, where they agree.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) struct Marked {
    pub stars: Option<u8>,
    pub flag: Option<i8>,
    pub label: Option<u8>,
}

#[derive(Default)]
pub(super) struct Lists {
    files: RefCell<Seen>,
    multi: RefCell<Seen>,
    export: RefCell<Seen>,
    cull: RefCell<SeenShared>,
    /// What Cull goes through, from what the Library shows, the frames marked there and the list chosen.
    pub(super) culled: Memo<(u64, u64, usize), super::cull::Listed>,
    /// How many of Cull's frames have each sharpness score.
    sharp: Memo<(u64, u64), [u32; 256]>,
    counts: Memo<u64, Counts>,
    roll: Memo<(u64, u64), Vec<PathBuf>>,
    others: Memo<(u64, u64, Option<PathBuf>), (usize, usize)>,
    /// RAW, JPEG, TIFF or other, for each of `files`.
    kinds: Memo<u64, Vec<u8>>,
    shown: Memo<Filters, Shown>,
    selected: Memo<u64, HashSet<PathBuf>>,
    prints: Memo<PrintKey, usize>,
    marks: Memo<(u64, u64), Marked>,
    /// The list and the selection as they were when the selection was last held against the list.
    pub(super) kept: Option<(u64, u64)>,
    /// How many `still` calls are running, and the stamps of `files` and the selection looked at since the
    /// first of them began (0: not yet).
    still: Cell<u32>,
    looked: Cell<[u64; 2]>,
}

/// 0 RAW, 1 JPEG, 2 TIFF, 3 other: the Library's file type filter. A virtual copy counts as its original.
fn kind_of(f: &Path) -> u8 {
    let real = load::copy_of(f).unwrap_or(f.to_path_buf());
    let e = ext_of(&real).to_lowercase();
    if load::is_raw(&real) { 0 } else if e == "jpg" || e == "jpeg" { 1 } else if e == "tif" || e == "tiff" { 2 } else { 3 }
}

/// `kind_of` for each photo. Most photos of a folder end alike, and the kind only depends on the ending, so the
/// last answer is used again while the ending stays the same.
fn kinds_of(files: &[PathBuf]) -> Vec<u8> {
    let mut last: Option<(Vec<u8>, u8)> = None;
    files.iter().map(|f| {
        // The ending as `Path::extension` gives it, without building a path: a name that isn't plain (a
        // virtual copy, no dot, a dot first) is worked out in full.
        let name = f.file_name().map(|n| n.as_encoded_bytes()).unwrap_or_default();
        let dot = name.iter().rposition(|b| *b == b'.');
        let plain = dot.filter(|d| *d > 0 && !name[*d + 1..].starts_with(b"copy")).map(|d| &name[d + 1..]);
        match (plain, &last) {
            (Some(e), Some((was, kind))) if e == was.as_slice() => *kind,
            (Some(e), _) => {
                let kind = kind_of(f);
                last = Some((e.to_vec(), kind));
                kind
            }
            (None, _) => kind_of(f),
        }
    }).collect()
}

impl App {
    /// Run `f` with each list of photos looked at once, however often `f` asks about it. Nothing can change a
    /// list meanwhile: this call holds the app by `&self` for as long as `f` runs, and the lists are plain
    /// fields, which only `&mut self` can change.
    pub(super) fn still<R>(&self, f: impl FnOnce() -> R) -> R {
        struct Out<'a>(&'a Lists);
        impl Drop for Out<'_> {
            fn drop(&mut self) {
                let n = self.0.still.get() - 1;
                self.0.still.set(n);
                if n == 0 {
                    self.0.looked.set([0; 2]);
                }
            }
        }
        self.lists.still.set(self.lists.still.get() + 1);
        let _out = Out(&self.lists);
        f()
    }

    /// The stamp of one of the lists `still` knows: looked at, unless a `still` call running has looked already.
    fn looked(&self, k: usize, seen: &RefCell<Seen>, now: &[PathBuf]) -> u64 {
        let l = &self.lists;
        let still = l.still.get() > 0;
        if still && l.looked.get()[k] != 0 {
            return l.looked.get()[k];
        }
        let at = seen.borrow_mut().look(now);
        if still {
            let mut all = l.looked.get();
            all[k] = at;
            l.looked.set(all);
        }
        at
    }

    /// The stamp of `files` as they are now.
    fn files_stamp(&self) -> u64 {
        self.looked(0, &self.lists.files, &self.files)
    }

    /// The photos the Library shows. Kept from call to call while the folder, the marks and the filters stay as
    /// they are.
    pub(super) fn shown(&self) -> Rc<Shown> {
        let files = self.files_stamp();
        let stamps = [files, self.meta.stamp(), self.search.stamp(), self.bursts.stamp(), self.burst_of.stamp(), self.burst_open.stamp()];
        // Looked at before a key is built: the search text is the only part that asks for memory.
        if let Some((k, v)) = &*self.lists.shown.made.borrow()
            && k.stamps == stamps && k.query == self.lib_query && k.rating == self.lib_rating && k.status == self.lib_status
            && k.kinds == self.lib_filter && k.labels == self.lib.labels && k.stack == self.stack_bursts
        {
            return v.clone();
        }
        let key = Filters { stamps, query: self.lib_query.clone(), rating: self.lib_rating, status: self.lib_status, kinds: self.lib_filter, labels: self.lib.labels, stack: self.stack_bursts };
        self.lists.shown.get(key, || {
            let kinds = self.lists.kinds.get(files, || kinds_of(&self.files));
            self.shown_now(&kinds)
        })
    }

    /// `lib_visible_plain` with what doesn't depend on the photo worked out once: the search is read once, and
    /// each photo's kind comes from `kinds`.
    fn shown_now(&self, kinds: &[u8]) -> Shown {
        let q = self.lib_query.to_lowercase();
        let (any, word) = (q.trim().is_empty(), q.trim());
        let found = crate::library::matcher(&q);
        let all_labels = self.lib.labels == [false; 5];
        let mut prints = 0;
        let mut v: Vec<PathBuf> = Vec::with_capacity(self.files.len());
        for (f, kind) in self.files.iter().zip(kinds) {
            if !self.lib_filter[*kind as usize] {
                continue;
            }
            let m = self.meta.get(f).copied().unwrap_or_default();
            let rating_ok = self.lib_rating == 0 || (m.rating as usize >= self.lib_rating && (m.flag >= 0 || self.lib_status == 3));
            let label_ok = all_labels || m.label.checked_sub(1).is_some_and(|k| self.lib.labels[(k as usize).min(4)]);
            let status_ok = match self.lib_status { 1 => m.edited, 2 => m.neg, 3 => m.flag < 0, 4 => m.flag > 0, 5 => m.flag == 0 && m.rating == 0, _ => true };
            if !(status_ok && rating_ok && label_ok) {
                continue;
            }
            // The full search once its details are in; the file name meanwhile.
            let hit = any || match self.search.get(f) {
                Some(e) => found(e),
                None => f.file_name().unwrap_or_default().to_string_lossy().to_lowercase().contains(word),
            };
            if hit {
                prints += (m.flag >= 0) as usize;
                v.push(f.clone());
            }
        }
        if self.stack_bursts && !self.bursts.is_empty() {
            let shown: HashSet<&PathBuf> = v.iter().collect();
            // A closed stack shows one photo: its best rated, else the first.
            let tops: Vec<Option<PathBuf>> = self.bursts.iter().map(|g| {
                if self.burst_open.contains(&g[0]) {
                    return None;
                }
                g.iter().filter(|f| shown.contains(*f)).max_by_key(|f| (self.meta.get(*f).map(|m| m.rating).unwrap_or(0), std::cmp::Reverse(g.iter().position(|x| x == *f)))).cloned()
            }).collect();
            v.retain(|f| match self.burst_of.get(f) {
                Some(k) if !self.burst_open.contains(&self.bursts[*k][0]) => tops[*k].as_ref() == Some(f),
                _ => true,
            });
            prints = self.not_rejected(&v);
        }
        Shown::new(v, prints)
    }

    fn not_rejected(&self, files: &[PathBuf]) -> usize {
        files.iter().filter(|f| self.meta.get(*f).is_none_or(|m| m.flag >= 0)).count()
    }

    /// The photos selected together as a set, once there are enough of them for one to pay: with a whole roll
    /// selected, looking through the list for each thumbnail drawn compared every frame with every other. `None`
    /// means the list itself is short enough to look through.
    pub(super) fn multi_set(&self) -> Option<Rc<HashSet<PathBuf>>> {
        if self.lib_multi.len() < 16 {
            return None;
        }
        let at = self.multi_stamp();
        Some(self.lists.selected.get(at, || self.lib_multi.iter().cloned().collect()))
    }

    /// Whether `f` is one of the photos selected together. (The window asks the set itself; the tests ask this.)
    #[cfg(test)]
    pub(super) fn in_multi(&self, f: &PathBuf) -> bool {
        match self.multi_set() {
            Some(set) => set.contains(f),
            None => self.lib_multi.contains(f),
        }
    }

    /// The stamp of the photos selected together as they are now.
    pub(super) fn multi_stamp(&self) -> u64 {
        self.looked(1, &self.lists.multi, &self.lib_multi)
    }

    /// What the first of these photos is marked with, and for the stars, the flag and the label whether all of
    /// them are marked the same (`None` when they differ). `list` is the stamp of `files`.
    pub(super) fn marks_of(&self, list: u64, files: &[PathBuf]) -> Marked {
        *self.lists.marks.get((list, self.meta.stamp()), || {
            let of = |f: &PathBuf| self.meta.get(f).copied().unwrap_or_default();
            let m = of(&files[0]);
            let (mut stars, mut flag, mut label) = (true, true, true);
            for x in files[1..].iter().map(of) {
                stars &= x.rating == m.rating;
                flag &= x.flag == m.flag;
                label &= x.label == m.label;
                if !(stars || flag || label) {
                    break;
                }
            }
            Marked { stars: stars.then_some(m.rating), flag: flag.then_some(m.flag), label: label.then_some(m.label) }
        })
    }

    /// How many frames `print_frames` holds, without making the list: the Print button asks for every frame drawn.
    pub(super) fn print_count(&self) -> usize {
        self.still(|| self.print_count_now())
    }

    fn print_count_now(&self) -> usize {
        let (files, meta) = (self.files_stamp(), self.meta.stamp());
        if !self.export_sel.is_empty() {
            let list = self.lists.export.borrow_mut().look(&self.export_sel);
            return *self.lists.prints.get(PrintKey { from: 0, list, files, meta }, || self.not_rejected(&self.export_sel));
        }
        if self.module == Module::Library && self.lib_multi.len() >= 2 {
            let list = self.multi_stamp();
            return *self.lists.prints.get(PrintKey { from: 1, list, files, meta }, || self.not_rejected(&self.in_shown_order(&self.lib_multi)));
        }
        if let Some(frames) = self.cull_list() {
            let list = self.cull_stamp();
            return *self.lists.prints.get(PrintKey { from: 2, list, files, meta }, || self.not_rejected(frames));
        }
        self.shown().prints
    }

    /// The stamp of the frames Cull goes through as they are now.
    pub(super) fn cull_stamp(&self) -> u64 {
        self.lists.cull.borrow_mut().look(&self.cull.frames)
    }

    /// How many of the folder's photos are marked each way: the Library's filters and Cull's panel show the
    /// numbers in every frame they draw.
    pub(super) fn counts(&self) -> Counts {
        *self.lists.counts.get(self.meta.stamp(), || {
            let mut c = Counts::default();
            for m in self.meta.values() {
                c.marked += (m.flag != 0 || m.rating > 0) as usize;
                c.picks += (m.flag > 0) as usize;
                c.rejects += (m.flag < 0) as usize;
                c.edited += m.edited as usize;
                c.scans += m.neg as usize;
            }
            c
        })
    }

    /// The folder's frames that aren't rejects (`roll_frames`), kept while the folder and the marks stay as they are.
    pub(super) fn roll_kept(&self) -> Rc<Vec<PathBuf>> {
        self.lists.roll.get((self.files_stamp(), self.meta.stamp()), || self.files.iter().filter(|f| self.meta.get(*f).is_none_or(|m| m.flag >= 0)).cloned().collect())
    }

    /// Beside the open photo: how many of the folder's frames aren't rejects, and how many of those are converted
    /// negatives. The Negative tab's "Apply to 35 other frames" says so in every frame it draws.
    pub(super) fn roll_others(&self) -> (usize, usize) {
        *self.lists.others.get((self.files_stamp(), self.meta.stamp(), self.current.clone()), || {
            let cur = self.current.as_ref();
            let (mut others, mut converted) = (0, 0);
            for f in self.files.iter().filter(|f| Some(*f) != cur) {
                let m = self.meta.get(f).copied().unwrap_or_default();
                if m.flag >= 0 {
                    others += 1;
                    converted += m.neg as usize;
                }
            }
            (others, converted)
        })
    }

    /// How many of Cull's frames have each sharpness score.
    pub(super) fn sharp_counts(&self) -> Rc<[u32; 256]> {
        self.lists.sharp.get((self.cull_stamp(), self.cull.sharp.stamp()), || {
            let mut n = [0u32; 256];
            for f in self.cull.frames.iter() {
                if let Some(v) = self.cull.sharp.get(f) {
                    n[*v as usize] += 1;
                }
            }
            n
        })
    }

    /// The selection follows what the filters show (see `keep_selection_shown`): whether that needs looking at
    /// again, which it does when the list or the selection changed since it last was. Call `multi_held` after.
    pub(super) fn multi_to_hold(&self, shown: &Shown) -> bool {
        self.lists.kept != Some((shown.stamp, self.multi_stamp()))
    }

    pub(super) fn multi_held(&mut self, shown: &Shown) {
        self.lists.kept = Some((shown.stamp, self.multi_stamp()));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Numbers that look random and are the same on every run.
    struct Rng(u64);
    impl Rng {
        fn next(&mut self) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0
        }
        fn below(&mut self, n: usize) -> usize {
            (self.next() % n as u64) as usize
        }
    }

    const ENDS: [&str; 14] = ["NEF", "nef", "jpg", "JPG", "jpeg", "tif", "TIFF", "png", "dng", "CR3", "", "NEF.copy2", "jpg.copy10", "tif.copyx"];

    fn name(i: usize, r: &mut Rng) -> PathBuf {
        let end = ENDS[r.below(ENDS.len())];
        let stem = ["DSC_", ".hidden", "roll 4 ", "a.b."][r.below(4)];
        PathBuf::from("/photos/roll").join(if end.is_empty() { format!("{stem}{i:04}") } else { format!("{stem}{i:04}.{end}") })
    }

    #[test]
    fn a_counted_value_gets_a_new_stamp_when_it_is_borrowed_to_change_and_not_when_read() {
        let mut m: Counted<std::collections::HashMap<u8, u8>> = Counted::default();
        let other: Counted<Vec<u8>> = Counted::default();
        assert_ne!(m.stamp(), other.stamp(), "two values never share a stamp");
        let s0 = m.stamp();
        assert_eq!(m.get(&1), None);
        assert_eq!(m.len(), 0);
        assert_eq!(m.stamp(), s0, "reading changes nothing");
        m.insert(1, 2);
        let s1 = m.stamp();
        assert_ne!(s1, s0);
        m.clear();
        assert_ne!(m.stamp(), s1);
        // Borrowed to change, even if nothing is changed after all: a list is worked out once too often, never
        // once too seldom.
        let s2 = m.stamp();
        let _ = m.get_mut(&9);
        assert_ne!(m.stamp(), s2);
    }

    #[test]
    fn a_list_seen_again_keeps_its_stamp_and_any_change_gives_a_new_one() {
        let mut r = Rng(7);
        let files: Vec<PathBuf> = (0..40).map(|i| name(i, &mut r)).collect();
        let mut seen = Seen::default();
        let s0 = seen.look(&files);
        assert_eq!(seen.look(&files), s0);
        assert_eq!(seen.look(&files.clone()), s0, "another copy with the same names is the same list");
        let mut last = s0;
        let mut step = |seen: &mut Seen, list: &[PathBuf], what: &str| {
            let s = seen.look(list);
            assert_ne!(s, last, "{what}");
            assert_eq!(seen.look(list), s, "{what}: seen twice");
            last = s;
        };
        let mut l = files.clone();
        l.swap(3, 4);
        step(&mut seen, &l, "two photos changed places");
        l.pop();
        step(&mut seen, &l, "one fewer");
        l.push("/photos/roll/new.jpg".into());
        step(&mut seen, &l, "one more");
        // A name of the same length in the same buffer: nothing but its letters says so.
        let s = l[5].to_string_lossy().replace("0005", "0006");
        l[5] = PathBuf::from(s);
        step(&mut seen, &l, "one renamed");
        step(&mut seen, &[], "empty");
        step(&mut seen, &files, "back to the first");
        // An empty list is a list too: the first look gives a stamp, the second the same one.
        let mut none = Seen::default();
        let e = none.look(&[]);
        assert!(e != 0 && none.look(&[]) == e);
    }

    #[test]
    fn names_that_join_to_the_same_letters_are_still_other_lists() {
        // The names are kept end to end: where one ends is part of what is compared.
        let list = |names: &[&str]| names.iter().map(PathBuf::from).collect::<Vec<_>>();
        let mut seen = Seen::default();
        let mut stamps = vec![];
        for names in [&["ab", "c"][..], &["a", "bc"], &["abc"], &["abc", ""], &["", "abc"], &["a", "b", "c"], &["ab", "c"]] {
            let s = seen.look(&list(names));
            assert_eq!(seen.look(&list(names)), s);
            assert_ne!(stamps.last(), Some(&s), "{names:?}");
            stamps.push(s);
        }
        stamps.sort();
        stamps.dedup();
        assert_eq!(stamps.len(), 7);
    }

    #[test]
    fn a_stretch_that_only_reads_looks_once_and_sees_what_changed_before_and_after_it() {
        let (mut a, mut r) = app(4, 50);
        let before = (a.files_stamp(), a.multi_stamp());
        // The same answers inside as outside, also one stretch inside another.
        let inside = a.still(|| {
            let once = (a.files_stamp(), a.multi_stamp());
            let again = a.still(|| (a.files_stamp(), a.multi_stamp()));
            assert_eq!(once, again);
            assert_eq!(a.print_count(), a.print_frames().len());
            (a.files_stamp(), a.multi_stamp())
        });
        assert_eq!(inside, before);
        assert_eq!(a.lists.still.get(), 0);
        assert_eq!(a.lists.looked.get(), [0; 2], "nothing is remembered once the stretch is over");
        // A change between two stretches is seen by the second, whichever list it is in.
        for round in 0..40 {
            let i = r.below(a.files.len());
            let which = round % 4;
            match which {
                0 => a.files.swap(i, 0),
                1 => a.lib_multi = a.files.iter().take(1 + r.below(30)).cloned().collect(),
                2 => a.files[i] = name(3000 + round, &mut r),
                _ => {}
            }
            let was = (a.files_stamp(), a.multi_stamp());
            let now = a.still(|| (a.files_stamp(), a.multi_stamp(), a.shown().files.clone(), a.print_count()));
            assert_eq!((now.0, now.1), was, "round {round}");
            assert!(same(&now.2, &a.lib_visible_plain()), "round {round}");
            assert_eq!(now.3, a.print_frames().len(), "round {round}");
            if which == 0 && i != 0 || which == 2 {
                assert_ne!(was.0, before.0, "round {round}: the folder changed");
            }
        }
        // A panic inside ends the stretch too.
        let caught = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| a.still(|| { a.files_stamp(); panic!("stop") })));
        assert!(caught.is_err());
        assert_eq!((a.lists.still.get(), a.lists.looked.get()), (0, [0; 2]));
    }

    #[test]
    fn a_kept_answer_is_given_again_for_the_same_key_only() {
        let m: Memo<(u8, u8), usize> = Memo::default();
        let made = Cell::new(0);
        let get = |k| *m.get(k, || { made.set(made.get() + 1); made.get() });
        assert_eq!(get((1, 1)), 1);
        assert_eq!(get((1, 1)), 1);
        assert_eq!(get((1, 2)), 2);
        assert_eq!(get((1, 1)), 3, "one answer is kept, the last");
        // An answer that asks for its own memo while it is made doesn't trip over it.
        let inner = *m.get((9, 9), || *m.get((8, 8), || 80) + 1);
        assert_eq!(inner, 81);
    }

    #[test]
    fn the_kind_of_each_photo_is_the_same_worked_out_once_or_one_by_one() {
        let mut r = Rng(99);
        let mut files: Vec<PathBuf> = (0..3000).map(|i| name(i, &mut r)).collect();
        // Runs of the same ending, as in a real folder, and odd names between them.
        files.extend((0..200).map(|i| PathBuf::from(format!("/x/IMG_{i}.CR2"))));
        files.extend(["/x/.nef", "/x/nef", "/x/a.", "/x/a.copy3", "/x/a.NEF.copy", "/x/a.jpg.copy7", "/x/b.JPEG", "", "/", "/x/..", "/x/a.tar.nef", "/x/a.nef.jpg"].map(PathBuf::from));
        files.extend((0..50).map(|i| PathBuf::from(format!("/x/s{i}.tif.copy{i}"))));
        let fast = kinds_of(&files);
        for (f, k) in files.iter().zip(&fast) {
            assert_eq!(*k, kind_of(f), "{}", f.display());
        }
        assert!(fast.contains(&0) && fast.contains(&1) && fast.contains(&2) && fast.contains(&3));
    }

    /// An app with photos, marks, search details and bursts made from `seed`, and the filters set from it too.
    fn app(seed: u64, n: usize) -> (App, Rng) {
        let mut r = Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
        let mut a = App::new();
        a.files = (0..n).map(|i| name(i, &mut r)).collect();
        for f in a.files.clone() {
            if r.below(3) > 0 {
                let m = Meta { edited: r.below(2) == 0, neg: r.below(3) == 0, rating: r.below(6) as u8, flag: r.below(3) as i8 - 1, label: r.below(7) as u8, gps: None };
                a.meta.insert(f.clone(), m);
            }
            if r.below(4) > 0 {
                let e = crate::library::Entry { text: f.to_string_lossy().to_lowercase(), rating: r.below(6) as u8, iso: [0.0, 100.0, 400.0][r.below(3)], ..Default::default() };
                a.search.insert(f, e);
            }
        }
        // Bursts: runs of two to four neighbours.
        let mut i = 0;
        let mut groups = vec![];
        while i + 4 < n {
            let k = 2 + r.below(3);
            if r.below(3) == 0 {
                groups.push(a.files[i..i + k].to_vec());
            }
            i += k;
        }
        *a.burst_of = groups.iter().enumerate().flat_map(|(k, g)| g.iter().map(move |f| (f.clone(), k))).collect();
        for g in &groups {
            if r.below(3) == 0 {
                a.burst_open.insert(g[0].clone());
            }
        }
        *a.bursts = groups;
        (a, r)
    }

    fn set_filters(a: &mut App, r: &mut Rng) {
        a.lib_query = ["", "", "dsc", "0001", "roll 4", " JPG ", "stars>=3", "iso:400 -dsc", "nothing has this"][r.below(9)].to_string();
        a.lib_rating = [0, 0, 1, 3, 5][r.below(5)];
        a.lib_status = r.below(6);
        a.lib_filter = if r.below(2) == 0 { [true; 4] } else { [0, 1, 2, 3].map(|_| r.below(3) > 0) };
        a.lib.labels = if r.below(2) == 0 { [false; 5] } else { [0, 1, 2, 3, 4].map(|_| r.below(3) == 0) };
        a.stack_bursts = r.below(2) == 0;
    }

    fn check(a: &App, what: &str) {
        let plain = a.lib_visible_plain();
        let shown = a.shown();
        assert!(same(&shown.files, &plain), "{what}: {} shown, {} the plain way", shown.files.len(), plain.len());
        assert_eq!(shown.prints, plain.iter().filter(|f| a.meta.get(*f).is_none_or(|m| m.flag >= 0)).count(), "{what}: frames to print");
        assert!(same(&a.lib_visible(), &plain), "{what}");
        // Asked again with nothing changed: the same list, not another one like it.
        assert!(Rc::ptr_eq(&shown, &a.shown()), "{what}: made twice");
        for f in plain.iter().step_by(7).chain(a.files.iter().step_by(11)) {
            assert_eq!(shown.place(f), plain.iter().position(|g| g == f), "{what}: place of {}", f.display());
            assert_eq!(shown.place(f), plain.iter().position(|g| g == f), "{what}: asked twice");
        }
        assert_eq!(shown.place(Path::new("/not/here.jpg")), None);
        assert_eq!(a.print_count(), a.print_frames().len(), "{what}: print count");
        let kept: Vec<PathBuf> = a.files.iter().filter(|f| a.meta.get(*f).is_none_or(|m| m.flag >= 0)).cloned().collect();
        assert!(same(&a.roll_kept(), &kept) && same(&a.roll_frames(), &kept), "{what}: the roll's frames");
        let others: Vec<&PathBuf> = kept.iter().filter(|f| Some(*f) != a.current.as_ref()).collect();
        assert_eq!(a.roll_others(), (others.len(), others.iter().filter(|f| a.meta.get(**f).is_some_and(|m| m.neg)).count()), "{what}: the other frames of the roll");
        let count = |f: fn(&Meta) -> bool| a.meta.values().filter(|m| f(m)).count();
        let plain = Counts { marked: count(|m| m.flag != 0 || m.rating > 0), picks: count(|m| m.flag > 0), rejects: count(|m| m.flag < 0), edited: count(|m| m.edited), scans: count(|m| m.neg) };
        assert_eq!(a.counts(), plain, "{what}: counts");
    }

    /// Cull's list, counts and selection, and where frames rank for sharpness, against the plain ways.
    fn check_cull(a: &mut App, what: &str) {
        let plain = a.cull_frames_plain();
        let kept = a.cull_frames_kept();
        assert_eq!(kept, plain, "{what}: Cull's frames");
        assert_eq!(a.cull_frames_kept(), a.cull_frames_plain(), "{what}: Cull's frames, the next frame drawn");
        let frames = a.cull.frames.clone();
        for f in frames.iter().step_by(3).chain(a.files.iter().step_by(5)) {
            assert_eq!(a.sharp_rank_kept(f), a.sharp_rank_plain(f), "{what}: sharpness rank of {}", f.display());
            assert_eq!(a.cull_place_kept(f), frames.iter().position(|g| g == f), "{what}: place of {}", f.display());
        }
        assert_eq!(a.print_count(), a.print_frames().len(), "{what}: print count in Cull");
    }

    #[test]
    fn the_photos_shown_are_the_ones_the_plain_way_finds_for_every_filter() {
        for seed in 1..=60 {
            let (mut a, mut r) = app(seed, 30 + (seed as usize * 7) % 90);
            for round in 0..12 {
                set_filters(&mut a, &mut r);
                check(&a, &format!("seed {seed} round {round}"));
            }
        }
    }

    #[test]
    fn every_change_to_what_the_list_depends_on_gives_the_new_list() {
        for seed in 1..=25 {
            let (mut a, mut r) = app(seed, 60);
            set_filters(&mut a, &mut r);
            check(&a, "start");
            for step in 0..60 {
                let i = r.below(a.files.len());
                let f = a.files[i].clone();
                let what = match r.below(17) {
                    0 => { a.meta.insert(f, Meta { rating: r.below(6) as u8, flag: r.below(3) as i8 - 1, label: r.below(6) as u8, neg: r.below(2) == 0, ..Default::default() }); "marked" }
                    1 => { a.meta.remove(&f); "marks gone" }
                    2 => { if let Some(m) = a.meta.get_mut(&f) { m.flag = -m.flag; m.edited = !m.edited; } "flag turned" }
                    3 => { a.files.swap(i, 0); "order" }
                    4 => { a.files.remove(i); "one fewer" }
                    5 => { let n = name(1000 + step, &mut r); a.files.insert(i, n); "one more" }
                    6 => { a.files[i] = name(i, &mut r); "renamed" }
                    7 => { a.search.remove(&f); "search details gone" }
                    8 => { a.search.insert(f.clone(), crate::library::Entry { text: "dsc roll 4".into(), rating: 4, iso: 400.0, ..Default::default() }); "search details" }
                    9 => { a.toggle_stack(&f); "stack opened or closed" }
                    10 => { a.burst_open.clear(); "stacks closed" }
                    11 => { a.bursts.clear(); a.burst_of.clear(); "no bursts" }
                    12 => { a.lib_multi = a.files.iter().filter(|_| r.below(2) == 0).cloned().collect(); "selection" }
                    13 => { a.export_sel = a.files.iter().filter(|_| r.below(4) == 0).cloned().collect(); "picked for export" }
                    14 => { a.module = [Module::Library, Module::Cull, Module::Develop][r.below(3)]; "tab" }
                    15 => { a.current = [Some(f), None, Some("/not/in/the/folder.jpg".into())][r.below(3)].clone(); "the open photo" }
                    _ => { set_filters(&mut a, &mut r); "filters" }
                };
                check(&a, &format!("seed {seed} step {step}: {what}"));
            }
        }
    }

    #[test]
    fn culls_list_is_the_one_the_plain_way_finds_after_every_change() {
        for seed in 1..=25 {
            let (mut a, mut r) = app(seed, 70);
            set_filters(&mut a, &mut r);
            a.module = Module::Cull;
            let (mut only, mut touched) = (0, vec![]);
            for step in 0..80 {
                let i = r.below(a.files.len());
                let f = a.files[i].clone();
                let what = match r.below(18) {
                    0 => { a.meta.insert(f, Meta { rating: r.below(6) as u8, flag: r.below(3) as i8 - 1, ..Default::default() }); "marked" }
                    1 => { a.meta.remove(&f); "marks gone" }
                    2 => { a.files.swap(i, 0); "order" }
                    3 => { a.files.remove(i); "one fewer" }
                    4 => { let n = name(2000 + step, &mut r); a.files.insert(i, n); "one more" }
                    5 => { only = r.below(4); touched.clear(); "another list" }
                    6 | 7 => { touched.push(f); "a frame marked here" }
                    8 => { touched.clear(); "none marked here" }
                    9 => { a.lib_sel = Some(f); "selected" }
                    10 => { a.lib_sel = None; "none selected" }
                    11 => { a.lib_sel = Some(PathBuf::from("/gone/away.jpg")); "a frame that left" }
                    12 | 13 => { a.cull.sharp.insert(f, r.below(101) as u8); "scored" }
                    14 => { for f in a.files.clone() { let v = r.below(4) as u8 * 30; a.cull.sharp.insert(f, v); } "all scored" }
                    15 => { a.cull.sharp.clear(); "no scores" }
                    16 => { a.cull.frames = Arc::new(a.files.iter().filter(|_| r.below(2) == 0).cloned().collect()); "a list from elsewhere" }
                    _ => { set_filters(&mut a, &mut r); "filters" }
                };
                a.cull_set(only, &touched);
                check_cull(&mut a, &format!("seed {seed} step {step}: {what}"));
                check(&a, &format!("seed {seed} step {step}: {what}, the Library"));
            }
        }
    }

    #[test]
    fn two_paths_are_the_same_exactly_when_comparing_them_says_so() {
        let odd = [
            "", "/", ".", "..", "a.jpg", "./a.jpg", "/p/a.jpg", "/p//a.jpg", "/p/./a.jpg", "/p/a.jpg/", "/p/a.jpg/.", "/p/a.jpg//", "/p/x/../a.jpg",
            "/p/DSC_0001.jpg", "/p/DSC_0002.jpg", "/q/DSC_0001.jpg", "/p/DSC_0001.jpg/", "/p/DSC_0001.jpg/.", "/p//DSC_0001.jpg", "/p/./DSC_0001.jpg",
            "/p/DSC_0001.JPG", "/p/DSC_0001.jpg.", "/p/DSC_0001.jpg..", "/p/..DSC_0001.jpg", "DSC_0001.jpg", "./DSC_0001.jpg", "p/DSC_0001.jpg",
            "C:\\p\\DSC_0001.jpg", "C:\\p\\DSC_0002.jpg", "C:/p/DSC_0001.jpg", "c:/p/DSC_0001.jpg", "C:DSC_0001.jpg", "c:DSC_0001.jpg", "C:0001.jpg", "c:0001.jpg",
            "/p/DSC:0001.jpg", "/p/DSC\\0001.jpg", "/p/DSC\\0002.jpg", "abcdefgh", "abcdefgi", "/abcdefgh", "//abcdefgh", "abcdefg", "12345678/", "12345678/.", "12345678",
            "\\\\server\\share\\DSC_0001.jpg", "\\\\?\\C:\\p\\DSC_0001.jpg",
        ];
        let mut r = Rng(3);
        let mut all: Vec<PathBuf> = odd.iter().map(PathBuf::from).collect();
        all.extend((0..60).map(|i| name(i % 20, &mut r)));
        let mut same_count = 0;
        for a in &all {
            for b in &all {
                assert_eq!(same_path(a, b), a == b, "{:?} and {:?}", a, b);
                same_count += (a == b) as usize;
            }
        }
        // Some pairs are the same path spelled differently, so both answers were asked for.
        assert!(same_count > all.len());
    }

    #[test]
    fn a_photo_is_found_at_its_first_place_in_the_list_however_often_it_is_asked() {
        let pool: Vec<PathBuf> = ["/p/a0000001.jpg", "/p//a0000001.jpg", "/p/a0000002.jpg", "/p/a0000002.jpg/", "/p/a0000003.jpg", "/p/b.jpg", "/p/./b.jpg", "/q/a0000001.jpg", "/p/a0000004.jpg"].iter().map(PathBuf::from).collect();
        let mut r = Rng(11);
        for round in 0..300 {
            // Lists with names twice and with one path spelled two ways: the first place is still the answer.
            let list: Vec<PathBuf> = (0..r.below(14)).map(|_| pool[r.below(pool.len())].clone()).collect();
            let found = Finder::default();
            for _ in 0..30 {
                let f = &pool[r.below(pool.len())];
                assert_eq!(found.place(&list, f), list.iter().position(|g| g == f), "round {round}: {:?} in {:?}", f, list);
                assert_eq!(position(&list, f), list.iter().position(|g| g == f));
            }
            // A finder used for a list that changes forgets its place with the list's stamp.
            let placed = Placed::default();
            let other: Vec<PathBuf> = list.iter().rev().cloned().collect();
            for k in 0..20 {
                let (l, stamp) = if k % 3 == 0 { (&other, 2) } else { (&list, 1) };
                let f = &pool[r.below(pool.len())];
                assert_eq!(placed.place(stamp, l, f), l.iter().position(|g| g == f), "round {round}");
            }
        }
    }

    #[test]
    fn a_shared_list_keeps_its_stamp_while_it_holds_the_same_names() {
        let mut r = Rng(21);
        let files: Vec<PathBuf> = (0..30).map(|i| name(i, &mut r)).collect();
        let mut seen = SeenShared::default();
        let mut a = Arc::new(files.clone());
        let s0 = seen.look(&a);
        assert!(s0 != 0 && seen.look(&a) == s0);
        // Held here too, so it can't be changed where it is: a change makes another list.
        assert!(Arc::get_mut(&mut a).is_none());
        assert_eq!(seen.look(&Arc::new(files.clone())), s0, "another list of the same names");
        assert_eq!(seen.look(&a), s0);
        Arc::make_mut(&mut a).swap(1, 2);
        let s1 = seen.look(&a);
        assert_ne!(s1, s0, "two names changed places");
        assert_eq!(seen.look(&a), s1);
        let s2 = seen.look(&Arc::new(vec![]));
        assert_ne!(s2, s1);
        assert_ne!(seen.look(&Arc::new(files)), s2, "back to the first");
        let mut none = SeenShared::default();
        let e = none.look(&Arc::new(vec![]));
        assert!(e != 0 && none.look(&Arc::new(vec![])) == e);
    }

    #[test]
    fn what_several_photos_are_marked_with_is_the_same_kept_or_counted() {
        let (mut a, mut r) = app(8, 120);
        for round in 0..200 {
            let k = 1 + r.below(if round % 4 == 0 { 3 } else { 40 });
            let from = r.below(a.files.len() - k);
            let files: Vec<PathBuf> = a.files[from..from + k].to_vec();
            // Often all alike in one way or all three, so that "the same" is asked for as well as "mixed".
            let m = Meta { rating: r.below(6) as u8, flag: r.below(3) as i8 - 1, label: r.below(6) as u8, ..Default::default() };
            for f in &files {
                let mut x = m;
                match r.below(12) { 0 => x.rating = (x.rating + 1) % 6, 1 => x.flag = -x.flag, 2 => x.label = (x.label + 1) % 6, _ => {} }
                if r.below(9) > 0 || x.rating + x.label > 0 || x.flag != 0 { a.meta.insert(f.clone(), x); } else { a.meta.remove(f); }
            }
            let marks: Vec<Meta> = files.iter().map(|f| a.meta.get(f).copied().unwrap_or_default()).collect();
            let m = marks[0];
            let same = |get: fn(&Meta) -> i16| marks.iter().all(|x| get(x) == get(&m));
            let plain = Marked { stars: same(|m| m.rating as i16).then_some(m.rating), flag: same(|m| m.flag as i16).then_some(m.flag), label: same(|m| m.label as i16).then_some(m.label) };
            let list = stamp();
            assert_eq!(a.marks_of(list, &files), plain, "round {round}");
            assert_eq!(a.marks_of(list, &files), plain, "round {round}: asked twice");
        }
    }

    #[test]
    fn a_big_selection_is_looked_up_the_same_as_a_small_one() {
        let (mut a, mut r) = app(5, 400);
        for round in 0..30 {
            let k = [0, 1, 2, 15, 16, 17, 200, 400][round % 8];
            a.lib_multi = a.files.iter().take(k).cloned().collect();
            if round % 3 == 0 {
                a.lib_multi.reverse();
            }
            for _ in 0..40 {
                let f = a.files[r.below(a.files.len())].clone();
                assert_eq!(a.in_multi(&f), a.lib_multi.contains(&f), "{k} selected");
            }
            assert!(!a.in_multi(&PathBuf::from("/elsewhere.jpg")));
        }
    }
}
