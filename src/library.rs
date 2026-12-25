//! Finding photos: a search over what we know about each one (name, keywords, camera, lens, date, roll and film
//! notes, rating), and collections, kept in the settings folder without a catalog: a smart collection is a saved
//! search over a folder and its subfolders; a plain one is a hand-picked list of files from anywhere.

use crate::develop::Params;
use serde::{Deserialize, Serialize};
use std::cmp::Ordering;
use std::path::{Path, PathBuf};

/// What a search looks at for one photo.
#[derive(Clone, Default, Debug)]
pub struct Entry {
    /// Lower-case words to match: file name, keywords, camera, lens, date, roll, film, developer, notes.
    pub text: String,
    pub iso: f32,
    pub focal: f32,
    pub fnum: f32,
    pub rating: u8,
    /// When taken, YYYY-MM-DD ("" if unknown).
    pub date: String,
}

/// Gather the searchable details of `path` (reads its EXIF, so do it off the UI thread), with the roll notes of its
/// folder already read (`Rolls` reads each folder's once).
fn entry_in(path: &Path, p: &Params, roll: Option<&crate::roll::Roll>) -> Entry {
    let mut shot = crate::lens::shot(path).unwrap_or_default();
    if let Some(r) = roll {
        crate::roll::fill_shot_from(r, &r.frame(path), &mut shot);
    }
    let mut words = vec![path.file_name().unwrap_or_default().to_string_lossy().to_string()];
    words.extend(p.keywords.iter().cloned());
    words.extend([&p.title, &p.caption].iter().flat_map(|t| t.split_whitespace().map(String::from)));
    words.extend([shot.make.clone(), shot.model.clone(), shot.lens.clone()]);
    if let Some((r, f)) = roll.map(|r| (r, r.frame(path))) {
        words.extend([r.roll.clone(), r.stock_name(), r.developer.clone(), r.notes.clone(), f.note.clone()]);
        if !r.roll.trim().is_empty() {
            words.push(format!("roll {}", r.roll.trim()));
        }
        let push = r.push_label();
        if !push.is_empty() {
            words.push(push);
        }
    }
    if p.neg.enabled {
        if let Some(s) = crate::output::stock_name(p) {
            words.push(s);
        }
        words.push("negative film scan".into());
    }
    let date = crate::roll::date_ymd(&shot.taken).map_or_else(String::new, |(y, m, d)| format!("{y:04}-{m:02}-{d:02}"));
    words.push(date.clone());
    if p.label > 0 {
        words.push(crate::xmp::LABELS[p.label.min(5) as usize].to_string());
    }
    Entry { text: words.join(" \u{1f} ").to_lowercase(), iso: shot.iso, focal: shot.focal, fnum: shot.fnum, rating: p.rating, date }
}

/// One condition of a search.
#[derive(Debug, PartialEq)]
enum Term {
    /// Must appear somewhere (or must not, with a leading `-`).
    Word(String, bool),
    /// iso, focal, f, stars or date compared with a value: `iso>=1600`, `focal<35`, `f<2.8`, `stars>=3`, `date>2026-05`
    /// (or, with a leading `-`, not so).
    Cmp(String, String, String, bool),
}

/// What can be compared with a number (or, for date, with a day, a month or a year).
const FIELDS: [&str; 6] = ["iso", "focal", "f", "stars", "rating", "date"];
const OPS: [&str; 6] = [">=", "<=", "=", ">", "<", ":"];

/// The words of a search. "Quoted phrases" stay together, and "iso > 1600" reads as "iso>1600".
fn tokens(q: &str) -> Vec<(String, bool)> {
    let mut raw: Vec<(String, bool)> = vec![];
    let mut rest = q.trim();
    while !rest.is_empty() {
        // -"two words" leaves out a phrase.
        let (minus, body) = match rest.strip_prefix("-\"") {
            Some(r) => ("-", Some(r)),
            None => ("", rest.strip_prefix('"')),
        };
        let (tok, next) = match body {
            Some(r) => r.find('"').map_or((r, ""), |e| (&r[..e], &r[e + 1..])),
            None => rest.find(char::is_whitespace).map_or((rest, ""), |e| (&rest[..e], &rest[e..])),
        };
        rest = next.trim_start();
        let t = tok.trim().to_lowercase();
        if !t.is_empty() {
            raw.push((format!("{minus}{t}"), body.is_some()));
        }
    }
    let mut out: Vec<(String, bool)> = vec![];
    for (t, quoted) in raw {
        // A comparison typed with spaces: "iso", ">", "1600".
        if !quoted && let Some((prev, false)) = out.last_mut() {
            let field = |s: &str| FIELDS.contains(&s.trim_start_matches('-'));
            let open = OPS.iter().any(|o| prev.strip_suffix(o).is_some_and(field));
            if open || (field(prev) && OPS.iter().any(|o| t.starts_with(o))) {
                prev.push_str(&t);
                continue;
            }
        }
        out.push((t, quoted));
    }
    out
}

/// Field, comparison and value of "iso>=1600", when `tok` is one (the value may be missing or wrong).
fn comparison(tok: &str) -> Option<(&'static str, &'static str, String)> {
    FIELDS.iter().find_map(|f| {
        let r = tok.strip_prefix(f)?;
        let op = OPS.iter().find(|o| r.starts_with(**o))?;
        Some((*f, *op, r[op.len()..].trim_end_matches("mm").trim_start_matches("f/").to_string()))
    })
}

fn parse(q: &str) -> Vec<Term> {
    tokens(q).into_iter().filter_map(|(tok, quoted)| {
        let (want, word) = match tok.strip_prefix('-') {
            Some(w) if !w.is_empty() => (false, w),
            _ => (true, tok.as_str()),
        };
        match comparison(word).filter(|_| !quoted) {
            // Still being typed ("iso>"): it says nothing yet, so it hides nothing.
            Some((_, _, v)) if v.is_empty() => None,
            Some((f, op, v)) => Some(Term::Cmp(f.to_string(), op.to_string(), v, want)),
            None => Some(Term::Word(word.to_string(), want)),
        }
    }).collect()
}

/// What is wrong with a search, in words, when it can never find anything: a number that isn't one.
pub fn search_problem(q: &str) -> Option<String> {
    parse(q).into_iter().find_map(|t| match t {
        Term::Cmp(f, _, v, _) if f == "date" => (!v.starts_with(|c: char| c.is_ascii_digit())).then(|| "A date is a year, a month or a day, for example date:2026-05 or date>2026-05-04.".to_string()),
        Term::Cmp(f, _, v, _) => v.parse::<f32>().is_err().then(|| {
            let example = match f.as_str() { "iso" => "iso>1600", "focal" => "focal<35", "f" => "f<2.8", _ => "stars>=3" };
            format!("\u{201c}{v}\u{201d} isn't a number. Try {example}.")
        }),
        Term::Word(..) => None,
    })
}

/// Whether `e` matches the search `q` (every condition must hold; empty matches everything).
pub fn matches(e: &Entry, q: &str) -> bool {
    parse(q).iter().all(|t| match t {
        Term::Word(w, want) => e.text.contains(w.as_str()) == *want,
        Term::Cmp(f, op, v, want) => compares(e, f, op, v).is_some_and(|m| m == *want),
    })
}

/// `matches` for one search and many photos: the search is read once, not once for each photo.
pub fn matcher(q: &str) -> impl Fn(&Entry) -> bool {
    let terms = parse(q);
    move |e| terms.iter().all(|t| match t {
        Term::Word(w, want) => e.text.contains(w.as_str()) == *want,
        Term::Cmp(f, op, v, want) => compares(e, f, op, v).is_some_and(|m| m == *want),
    })
}

/// Whether a comparison holds; None when the photo doesn't say, or the value isn't one.
fn compares(e: &Entry, f: &str, op: &str, v: &str) -> Option<bool> {
    if f == "date" {
        // Compare as text: 2026-05 is before 2026-05-04, which is before 2026-06.
        if e.date.is_empty() {
            return None;
        }
        let d = &e.date[..e.date.len().min(v.len())];
        return Some(match op {
            ">" => d > v,
            ">=" => d >= v,
            "<" => d < v,
            "<=" => d <= v,
            _ => d == v,
        });
    }
    let v = v.parse::<f32>().ok()?;
    let x = match f {
        "iso" => e.iso,
        "focal" => e.focal,
        "f" => e.fnum,
        _ => e.rating as f32,
    };
    if f != "stars" && f != "rating" && x <= 0.0 {
        return None; // unknown: doesn't match a number
    }
    Some(match op {
        ">" => x > v,
        ">=" => x >= v,
        "<" => x < v,
        "<=" => x <= v,
        _ => (x - v).abs() < 0.05 * v.abs().max(1.0),
    })
}

/// What the Library's photos are ordered by.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
pub enum Sort {
    #[default]
    Name,
    Taken,
    Rating,
    Edited,
}

impl Sort {
    /// Every order: its name, and what it's called forwards and backwards.
    pub const ALL: [(Sort, &'static str, [&'static str; 2]); 4] = [
        (Sort::Name, "Name", ["A to Z", "Z to A"]),
        (Sort::Taken, "Capture time", ["Oldest first", "Newest first"]),
        (Sort::Rating, "Rating", ["Highest first", "Lowest first"]),
        (Sort::Edited, "Last edited", ["Latest first", "Earliest first"]),
    ];
}

/// Width and height of a photo in pixels, as it is shown (turned upright), without decoding it.
pub fn pixel_size(path: &Path) -> Option<(u32, u32)> {
    if !crate::load::is_raw(path) {
        use image::ImageDecoder;
        let mut d = image::ImageReader::open(path).ok()?.with_guessed_format().ok()?.into_decoder().ok()?;
        let turned = d.orientation().is_ok_and(|o| matches!(o.to_exif(), 5..=8));
        let (w, h) = d.dimensions();
        return Some(if turned { (h, w) } else { (w, h) });
    }
    use rawler::{decoders::RawDecodeParams, rawsource::RawSource};
    let src = RawSource::new(path).ok()?;
    // `true`: only the frame's size, not its pixels.
    let raw = rawler::get_decoder(&src).ok()?.raw_image(&src, &RawDecodeParams::default(), true).ok()?;
    let (w, h) = raw.crop_area.or(raw.active_area).map_or((raw.width, raw.height), |r| (r.d.w, r.d.h));
    let turned = matches!(raw.orientation.to_u16(), 5..=8);
    Some(if turned { (h as u32, w as u32) } else { (w as u32, h as u32) })
}

/// "scan 2" before "scan 10": runs of digits compare as numbers, and capitals don't matter.
pub fn natural(a: &str, b: &str) -> Ordering {
    if a == b {
        return Ordering::Equal;
    }
    natural_low(&low(a), &low(b)).then_with(|| a.cmp(b))
}

/// A name's letters in lower case, as `natural` compares them.
fn low(s: &str) -> Vec<char> {
    s.chars().flat_map(char::to_lowercase).collect()
}

/// `natural` for two names that differ, given in lower case (`low`), up to its last resort (the names as they
/// are written). Sorting a folder asks this a few hundred thousand times: the lower case is made once per name
/// there, not twice per question.
fn natural_low(x: &[char], y: &[char]) -> Ordering {
    let digits = |s: &[char]| s.iter().take_while(|c| c.is_ascii_digit()).count();
    let (mut i, mut j) = (0, 0);
    while i < x.len() && j < y.len() {
        let (n, m) = (digits(&x[i..]), digits(&y[j..]));
        let o = if n > 0 && m > 0 {
            let bare = |s: &'_ [char]| -> usize { s.iter().take_while(|c| **c == '0').count() };
            let (p, q) = (&x[i..i + n][bare(&x[i..i + n])..], &y[j..j + m][bare(&y[j..j + m])..]);
            (i, j) = (i + n, j + m);
            p.len().cmp(&q.len()).then(p.cmp(q))
        } else {
            (i, j) = (i + 1, j + 1);
            x[i - 1].cmp(&y[j - 1])
        };
        if o != Ordering::Equal {
            return o;
        }
    }
    (x.len() - i).cmp(&(y.len() - j))
}

/// Put photos in order. `vals` holds what each is ordered by (`Rolls::sort_value`; not used for Name): photos
/// without a value come last either way round, and equal ones go by name. Virtual copies follow their photo in
/// number order.
pub fn order(files: &mut Vec<PathBuf>, sort: Sort, reversed: bool, vals: &std::collections::HashMap<PathBuf, i64>) {
    struct Key {
        val: Option<i64>,
        /// The folder, as a place in `dirs`: most photos share one.
        dir: usize,
        name: String,
        name_low: Vec<char>,
        copy: u64,
    }
    let text = |s: &std::ffi::OsStr| s.to_string_lossy().to_string();
    // Each folder once, with its lower case.
    let mut dirs: Vec<(String, Vec<char>)> = vec![];
    let mut dir_at: std::collections::HashMap<String, usize> = Default::default();
    let mut keyed: Vec<(Key, PathBuf)> = std::mem::take(files).into_iter().map(|p| {
        let real = crate::load::copy_of(&p);
        let copy = if real.is_some() { p.extension().and_then(|e| e.to_str()?.strip_prefix("copy")?.parse().ok()).unwrap_or(1) } else { 0 };
        let real = real.as_deref().unwrap_or(&p);
        let dir = text(real.parent().unwrap_or(Path::new("")).as_os_str());
        let dir = match dir_at.get(&dir) {
            Some(at) => *at,
            None => {
                dirs.push((dir.clone(), low(&dir)));
                dir_at.insert(dir, dirs.len() - 1);
                dirs.len() - 1
            }
        };
        let name = text(real.file_name().unwrap_or_default());
        let k = Key { val: vals.get(&p).copied(), dir, name_low: low(&name), name, copy };
        (k, p)
    }).collect();
    // `natural` of two folders, then of two names, with the lower case of each made once (above).
    let natural_kept = |a: &str, x: &[char], b: &str, y: &[char]| if a == b { Ordering::Equal } else { natural_low(x, y).then_with(|| a.cmp(b)) };
    keyed.sort_by(|(a, _), (b, _)| {
        let turn = |o: Ordering, back: bool| if back { o.reverse() } else { o };
        let name = || {
            let folders = if a.dir == b.dir { Ordering::Equal } else { natural_kept(&dirs[a.dir].0, &dirs[a.dir].1, &dirs[b.dir].0, &dirs[b.dir].1) };
            folders.then_with(|| natural_kept(&a.name, &a.name_low, &b.name, &b.name_low))
        };
        if sort == Sort::Name {
            return turn(name(), reversed).then(a.copy.cmp(&b.copy));
        }
        // Capture time runs upwards; ratings and edits start from the highest and the latest.
        let by_value = match (a.val, b.val) {
            (Some(x), Some(y)) => turn(x.cmp(&y), (sort != Sort::Taken) != reversed),
            (x, y) => y.is_some().cmp(&x.is_some()),
        };
        by_value.then_with(name).then(a.copy.cmp(&b.copy))
    });
    files.extend(keyed.into_iter().map(|(_, p)| p));
}

/// The Library's selection after a click (or a move with the keys) on `f`, one of the photos `shown`: the photo
/// the panels show, the others selected with it (empty when there is only one), and where a range starts.
/// `toggle` adds or takes away one photo; `range` selects everything from the start of the range to `f`.
pub fn click(shown: &[PathBuf], active: &mut Option<PathBuf>, multi: &mut Vec<PathBuf>, anchor: &mut Option<PathBuf>, f: &Path, toggle: bool, range: bool) {
    let mut all = if multi.is_empty() { active.iter().cloned().collect() } else { std::mem::take(multi) };
    let at = |p: &Path| shown.iter().position(|s| s == p);
    let mut now = f.to_path_buf();
    if range {
        let from = anchor.as_deref().and_then(at).or_else(|| active.as_deref().and_then(at)).or_else(|| at(f)).unwrap_or(0);
        let to = at(f).unwrap_or(from);
        *anchor = shown.get(from).cloned();
        if !toggle {
            all.clear();
        }
        for p in shown.get(from.min(to)..=from.max(to)).unwrap_or_default() {
            if !all.contains(p) {
                all.push(p.clone());
            }
        }
    } else if toggle {
        *anchor = Some(now.clone());
        match all.iter().position(|p| p == f) {
            // The last one stays selected.
            Some(i) if all.len() > 1 => {
                all.remove(i);
                now = match active { Some(a) if a.as_path() != f => a.clone(), _ => all[i.min(all.len() - 1)].clone() };
            }
            Some(_) => {}
            None => all.push(now.clone()),
        }
    } else {
        *anchor = Some(now.clone());
        all.clear();
    }
    *active = Some(now);
    if all.len() >= 2 {
        *multi = all;
    }
}

/// Keywords to offer while `typed` is in the keyword field (its last word, after a comma, is the one being
/// typed): ones used `lately` first, then the others `known`, leaving out those the photos `have`.
pub fn suggest(typed: &str, lately: &[String], known: &std::collections::BTreeMap<String, String>, have: &[String], most: usize) -> Vec<String> {
    let part = typed.rsplit([',', ';']).next().unwrap_or("").trim().to_lowercase();
    let taken: Vec<String> = split_keywords(typed).iter().chain(have).map(|k| k.to_lowercase()).filter(|k| *k != part).collect();
    let mut out: Vec<String> = vec![];
    let mut offer = |k: &String, fits: bool| {
        let l = k.to_lowercase();
        if fits && l != part && !taken.contains(&l) && out.len() < most && !out.iter().any(|o| o.to_lowercase() == l) {
            out.push(k.clone());
        }
    };
    if part.is_empty() {
        lately.iter().for_each(|k| offer(k, true));
        return out;
    }
    // Keywords that start with it, then ones with a later word that does ("bridge" finds "Tower Bridge").
    let starts = |k: &String| k.to_lowercase().starts_with(&part);
    let word = |k: &String| k.to_lowercase().split_whitespace().skip(1).any(|w| w.starts_with(&part));
    lately.iter().chain(known.values()).for_each(|k| offer(k, starts(k)));
    lately.iter().chain(known.values()).for_each(|k| offer(k, word(k)));
    out
}

/// How the Library was left, for next time (`library.json` in the settings folder).
#[derive(Clone, PartialEq, Serialize, Deserialize, Debug)]
#[serde(default)]
pub struct Prefs {
    pub sort: Sort,
    pub reversed: bool,
    /// Thumbnail width, and whether bursts are stacked.
    pub thumb: f32,
    pub stack: bool,
    /// Folders opened lately, the last one first.
    pub recent: Vec<PathBuf>,
    /// Keywords added lately, the last one first, offered while typing.
    pub keywords: Vec<String>,
    /// The last name pattern used in Rename.
    pub rename: String,
    /// The app was closed properly. After a crash the last folder isn't opened by itself, in case it's to blame.
    pub closed: bool,
}

impl Default for Prefs {
    fn default() -> Self {
        Prefs { sort: Sort::Name, reversed: false, thumb: 190.0, stack: false, recent: vec![], keywords: vec![], rename: "{date}-{n}".into(), closed: false }
    }
}

/// Put `x` at the front of a list of things used lately.
fn lately<T: PartialEq>(list: &mut Vec<T>, x: T, most: usize) {
    list.retain(|o| *o != x);
    list.insert(0, x);
    list.truncate(most);
}

impl Prefs {
    fn path() -> Option<PathBuf> {
        Some(crate::keys::dirs_config()?.join("library.json"))
    }

    pub fn load() -> Prefs {
        let mut p: Prefs = Self::path().and_then(|p| std::fs::read_to_string(p).ok()).and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
        p.thumb = if p.thumb.is_finite() { p.thumb.clamp(120.0, 320.0) } else { 190.0 };
        p
    }

    /// Best effort: losing it only loses the layout.
    pub fn save(&self) {
        if let Some(p) = Self::path() {
            let _ = std::fs::create_dir_all(p.parent().unwrap_or(&p));
            let _ = crate::write_atomic(&p, serde_json::to_string_pretty(self).unwrap_or_default().as_bytes());
        }
    }

    pub fn opened(&mut self, dir: &Path) {
        lately(&mut self.recent, dir.to_path_buf(), 8);
    }

    pub fn used(&mut self, keywords: &[String]) {
        for k in keywords.iter().rev() {
            self.keywords.retain(|o| !o.eq_ignore_ascii_case(k));
            lately(&mut self.keywords, k.clone(), 200);
        }
    }
}

/// A collection: hand-picked files, or (with a query) a saved search over `folder` and its subfolders.
#[derive(Clone, PartialEq, Serialize, Deserialize, Default, Debug)]
#[serde(default)]
pub struct Collection {
    pub name: String,
    pub files: Vec<PathBuf>,
    pub query: String,
    pub folder: PathBuf,
}

impl Collection {
    pub fn is_smart(&self) -> bool {
        !self.query.trim().is_empty()
    }
}

fn file() -> Option<PathBuf> {
    crate::keys::dirs_config().map(|d| d.join("collections.json"))
}

pub fn load() -> Vec<Collection> {
    file().and_then(|f| std::fs::read_to_string(f).ok()).and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
}

pub fn save(c: &[Collection]) -> Result<(), String> {
    let f = file().ok_or("no settings folder")?;
    if let Some(d) = f.parent() {
        std::fs::create_dir_all(d).map_err(|e| e.to_string())?;
    }
    crate::keep_if_damaged::<Vec<Collection>>(&f).map_err(|e| e.to_string())?;
    crate::write_atomic(&f, serde_json::to_string_pretty(c).unwrap_or_default().as_bytes()).map_err(|e| e.to_string())
}

/// The photos of a collection that still exist: its own list, or for a smart one every photo under its folder
/// that matches (reads sidecars and EXIF: run it off the UI thread).
pub fn members(c: &Collection) -> Vec<PathBuf> {
    if !c.is_smart() {
        return c.files.iter().filter(|f| f.exists() || crate::load::copy_of(f).is_some_and(|o| o.exists())).cloned().collect();
    }
    let rolls = Rolls::default();
    let mut out: Vec<PathBuf> = crate::photos_under(&c.folder).into_iter().map(|(_, p)| p).filter(|p| {
        let params = crate::params_for(p);
        matches(&rolls.entry(p, &params), &c.query)
    }).collect();
    out.sort();
    out
}

/// Roll notes read once per folder while a search indexes many photos (it used to read the file once per photo).
#[derive(Default)]
pub struct Rolls(std::sync::Mutex<std::collections::HashMap<PathBuf, Option<std::sync::Arc<crate::roll::Roll>>>>);

impl Rolls {
    pub fn entry(&self, path: &Path, p: &Params) -> Entry {
        entry_in(path, p, self.of(path).as_deref())
    }

    /// What `path` is ordered by (`order`): capture time in seconds, stars (rejects lowest, a pick just above the
    /// same stars), or when its edits were last saved. None when there is nothing to go by.
    pub fn sort_value(&self, sort: Sort, path: &Path) -> Option<i64> {
        let secs = |f: &Path| Some(std::fs::metadata(f).ok()?.modified().ok()?.duration_since(std::time::UNIX_EPOCH).ok()?.as_millis() as i64);
        match sort {
            Sort::Name => None,
            Sort::Taken => {
                let mut shot = crate::lens::shot(path).unwrap_or_default();
                if let Some(r) = self.of(path) {
                    crate::roll::fill_shot_from(&r, &r.frame(path), &mut shot);
                }
                // A scan or a drawing says nothing about when: go by the file's date, on the same clock (from 2000).
                crate::geotag::camera_seconds(&shot.taken).or_else(|| Some(secs(crate::load::copy_of(path).as_deref().unwrap_or(path))? / 1000 - 946_684_800))
            }
            Sort::Rating => Some(crate::read_params(path).map_or(0, |p| if p.flag < 0 { -1 } else { p.rating as i64 * 2 + (p.flag > 0) as i64 })),
            Sort::Edited => crate::read_params(path).filter(Params::is_edited).and_then(|_| secs(&crate::sidecar(path))),
        }
    }

    fn of(&self, path: &Path) -> Option<std::sync::Arc<crate::roll::Roll>> {
        let dir = path.parent().unwrap_or(Path::new("")).to_path_buf();
        let mut m = self.0.lock().unwrap_or_else(|e| e.into_inner());
        m.entry(dir).or_insert_with_key(|d| crate::roll::read(d).map(std::sync::Arc::new)).clone()
    }
}

/// Keywords as typed ("street, Lisbon; night") → a clean list without duplicates (case-insensitive).
pub fn split_keywords(s: &str) -> Vec<String> {
    let mut out: Vec<String> = vec![];
    for k in s.split([',', ';', '\n']) {
        let k = k.split_whitespace().collect::<Vec<_>>().join(" ");
        if !k.is_empty() && !out.iter().any(|o| o.eq_ignore_ascii_case(&k)) {
            out.push(k);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `natural` and `order` as they were before the lower case of each name was made once, word for word.
    fn natural_plain(a: &str, b: &str) -> Ordering {
        if a == b {
            return Ordering::Equal;
        }
        let digits = |s: &[char]| s.iter().take_while(|c| c.is_ascii_digit()).count();
        let (x, y): (Vec<char>, Vec<char>) = (a.chars().flat_map(char::to_lowercase).collect(), b.chars().flat_map(char::to_lowercase).collect());
        let (mut i, mut j) = (0, 0);
        while i < x.len() && j < y.len() {
            let (n, m) = (digits(&x[i..]), digits(&y[j..]));
            let o = if n > 0 && m > 0 {
                let bare = |s: &[char]| s[s.iter().take_while(|c| **c == '0').count()..].to_vec();
                let (p, q) = (bare(&x[i..i + n]), bare(&y[j..j + m]));
                (i, j) = (i + n, j + m);
                p.len().cmp(&q.len()).then(p.cmp(&q))
            } else {
                (i, j) = (i + 1, j + 1);
                x[i - 1].cmp(&y[j - 1])
            };
            if o != Ordering::Equal {
                return o;
            }
        }
        (x.len() - i).cmp(&(y.len() - j)).then_with(|| a.cmp(b))
    }

    fn order_plain(files: &mut Vec<PathBuf>, sort: Sort, reversed: bool, vals: &std::collections::HashMap<PathBuf, i64>) {
        struct Key {
            val: Option<i64>,
            dir: String,
            name: String,
            copy: u64,
        }
        let text = |s: &std::ffi::OsStr| s.to_string_lossy().to_string();
        let mut keyed: Vec<(Key, PathBuf)> = std::mem::take(files).into_iter().map(|p| {
            let real = crate::load::copy_of(&p);
            let copy = if real.is_some() { p.extension().and_then(|e| e.to_str()?.strip_prefix("copy")?.parse().ok()).unwrap_or(1) } else { 0 };
            let real = real.as_deref().unwrap_or(&p);
            let k = Key { val: vals.get(&p).copied(), dir: text(real.parent().unwrap_or(Path::new("")).as_os_str()), name: text(real.file_name().unwrap_or_default()), copy };
            (k, p)
        }).collect();
        keyed.sort_by(|(a, _), (b, _)| {
            let turn = |o: Ordering, back: bool| if back { o.reverse() } else { o };
            let name = || natural_plain(&a.dir, &b.dir).then_with(|| natural_plain(&a.name, &b.name));
            if sort == Sort::Name {
                return turn(name(), reversed).then(a.copy.cmp(&b.copy));
            }
            let by_value = match (a.val, b.val) {
                (Some(x), Some(y)) => turn(x.cmp(&y), (sort != Sort::Taken) != reversed),
                (x, y) => y.is_some().cmp(&x.is_some()),
            };
            by_value.then_with(name).then(a.copy.cmp(&b.copy))
        });
        files.extend(keyed.into_iter().map(|(_, p)| p));
    }

    /// Numbers that look random and are the same on every run.
    fn rng(seed: u64) -> impl FnMut(usize) -> usize {
        let mut s = seed | 1;
        move |n| {
            s ^= s << 13;
            s ^= s >> 7;
            s ^= s << 17;
            (s % n as u64) as usize
        }
    }

    #[test]
    fn names_compare_as_they_did_when_the_lower_case_was_made_for_every_question() {
        // Short names from few pieces, so many pairs agree for a while: digits with and without leading zeros,
        // capitals, letters whose lower case is two letters or another length in bytes.
        let pieces = ["a", "A", "b", "B", "0", "00", "1", "2", "10", "007", "7", " ", "_", ".", "é", "É", "İ", "ß", "ǅ", "scan", "Scan", "9", "99"];
        let mut r = rng(17);
        let names: Vec<String> = (0..260).map(|_| (0..r(6)).map(|_| pieces[r(pieces.len())]).collect()).collect();
        let (mut less, mut equal) = (0, 0);
        for a in &names {
            for b in &names {
                let o = natural(a, b);
                assert_eq!(o, natural_plain(a, b), "{a:?} and {b:?}");
                less += (o == Ordering::Less) as usize;
                equal += (o == Ordering::Equal) as usize;
            }
        }
        assert!(less > 20_000 && equal >= names.len());
    }

    #[test]
    fn photos_are_put_in_the_order_they_were_before() {
        let dirs = ["/p/Roll 2", "/p/roll 10", "/p/roll 2", "/p", "", "/p/Roll 2/sub", "/q"];
        let ends = ["NEF", "nef", "jpg", "NEF.copy2", "NEF.copy10", "NEF.copy", "jpg.copy3", "tif"];
        for seed in 1..=30u64 {
            let mut r = rng(seed * 7919);
            let mut files: Vec<PathBuf> = (0..40 + r(120)).map(|_| Path::new(dirs[r(dirs.len())]).join(format!("{}{}.{}", ["DSC_", "dsc_", "Scan ", "IMG"][r(4)], [1, 2, 10, 2, 100, 7, 7][r(7)] * (1 + r(3)), ends[r(ends.len())]))).collect();
            // The same photo twice now and then: they stay in the order they came in.
            let twice = files[r(files.len())].clone();
            files.push(twice);
            let vals: std::collections::HashMap<PathBuf, i64> = files.iter().filter_map(|f| (r(4) > 0).then(|| (f.clone(), r(6) as i64 - 2))).collect();
            for sort in [Sort::Name, Sort::Taken, Sort::Rating, Sort::Edited] {
                for back in [false, true] {
                    let (mut a, mut b) = (files.clone(), files.clone());
                    order(&mut a, sort, back, &vals);
                    order_plain(&mut b, sort, back, &vals);
                    assert_eq!(a, b, "seed {seed}, {sort:?}, reversed {back}");
                    assert_eq!(a.iter().map(|f| f.as_os_str().to_owned()).collect::<Vec<_>>(), b.iter().map(|f| f.as_os_str().to_owned()).collect::<Vec<_>>());
                }
            }
        }
    }

    fn e() -> Entry {
        Entry { text: "dsc_0042.nef \u{1f} street \u{1f} lisbon \u{1f} nikon \u{1f} z 6 \u{1f} 35mm f/1.8 \u{1f} 2026-05-04".into(), iso: 3200.0, focal: 35.0, fnum: 1.8, rating: 4, date: "2026-05-04".into() }
    }

    #[test]
    fn words_and_numbers() {
        let e = e();
        assert!(matches(&e, ""));
        assert!(matches(&e, "lisbon street"));
        assert!(matches(&e, "Lisbon -porto"));
        assert!(!matches(&e, "lisbon -street"));
        assert!(matches(&e, "iso>=1600 focal<50 f<2"));
        assert!(!matches(&e, "iso<800"));
        assert!(matches(&e, "stars>=3"));
        assert!(!matches(&e, "stars>4"));
        assert!(matches(&e, "focal:35mm"));
        assert!(matches(&e, "date>=2026-05 date<2026-06"));
        assert!(!matches(&e, "date:2025"));
        assert!(matches(&e, "\"z 6\""));
        assert!(!matches(&e, "\"z 7\""));
    }

    #[test]
    fn searches_as_people_type_them() {
        let e = e();
        // Spaces around the sign, a phrase left out, a comparison left out.
        assert!(matches(&e, "iso > 1600 lisbon"));
        assert!(!matches(&e, "iso < 1600"));
        assert!(matches(&e, "iso >= 1600 focal <50"));
        assert!(!matches(&e, "-\"z 6\"") && matches(&e, "-\"z 7\""));
        assert!(!matches(&e, "-iso>1600") && matches(&e, "-iso>6400"));
        assert!(matches(&e, "f<f/2"));
        // Half-typed, it hides nothing; a wrong number is named.
        assert!(matches(&e, "iso>") && search_problem("iso>").is_none());
        assert!(search_problem("iso>high").unwrap().contains("isn't a number"));
        assert!(search_problem("date:may").is_some());
        assert!(search_problem("lisbon iso>1600 date:2026-05 \"iso>high\"").is_none());
        // A photo that doesn't say its ISO matches neither way.
        assert!(!matches(&Entry::default(), "iso>100") && !matches(&Entry::default(), "-iso>100"));
    }

    #[test]
    fn names_sort_by_number() {
        let mut v = vec!["IMG_10.jpg", "img_9.jpg", "IMG_2.jpg", "a.jpg", "IMG_002.jpg", "B.jpg"];
        v.sort_by(|a, b| natural(a, b));
        assert_eq!(v, ["a.jpg", "B.jpg", "IMG_002.jpg", "IMG_2.jpg", "img_9.jpg", "IMG_10.jpg"]);
    }

    #[test]
    fn photos_are_ordered_both_ways() {
        let p = |n: &str| PathBuf::from("/r").join(n);
        let files = ["b2.jpg", "b10.jpg", "b2.jpg.copy10", "b2.jpg.copy2", "a.jpg"].map(p).to_vec();
        let names = |v: &[PathBuf]| v.iter().map(|f| f.file_name().unwrap().to_string_lossy().to_string()).collect::<Vec<_>>();
        let go = |sort, rev, vals: &[(&str, i64)]| {
            let mut f = files.clone();
            order(&mut f, sort, rev, &vals.iter().map(|(n, v)| (p(n), *v)).collect());
            names(&f)
        };
        assert_eq!(go(Sort::Name, false, &[]), ["a.jpg", "b2.jpg", "b2.jpg.copy2", "b2.jpg.copy10", "b10.jpg"]);
        assert_eq!(go(Sort::Name, true, &[]), ["b10.jpg", "b2.jpg", "b2.jpg.copy2", "b2.jpg.copy10", "a.jpg"]);
        let taken = [("a.jpg", 30), ("b2.jpg", 20), ("b2.jpg.copy2", 20), ("b2.jpg.copy10", 20), ("b10.jpg", 10)];
        assert_eq!(go(Sort::Taken, false, &taken), ["b10.jpg", "b2.jpg", "b2.jpg.copy2", "b2.jpg.copy10", "a.jpg"]);
        assert_eq!(go(Sort::Taken, true, &taken), ["a.jpg", "b2.jpg", "b2.jpg.copy2", "b2.jpg.copy10", "b10.jpg"]);
        // Never edited: last, whichever way round.
        let edited = [("b10.jpg", 5), ("a.jpg", 9)];
        assert_eq!(go(Sort::Edited, false, &edited)[..2], ["a.jpg", "b10.jpg"]);
        assert_eq!(go(Sort::Edited, true, &edited)[..3], ["b10.jpg", "a.jpg", "b2.jpg"]);
    }

    #[test]
    fn clicks_select_as_in_a_file_manager() {
        let p = |n: &str| PathBuf::from(n);
        let shown = ["a", "b", "c", "d", "e"].map(p).to_vec();
        let (mut active, mut multi, mut anchor) = (Some(p("b")), vec![], None);
        let mut go = |f: &str, toggle, range| {
            click(&shown, &mut active, &mut multi, &mut anchor, Path::new(f), toggle, range);
            (active.clone().unwrap().display().to_string(), multi.iter().map(|m| m.display().to_string()).collect::<String>())
        };
        // A range from the selected photo, then a shorter one from the same start.
        assert_eq!(go("e", false, true), ("e".into(), "bcde".into()));
        assert_eq!(go("c", false, true), ("c".into(), "bc".into()));
        assert_eq!(go("a", false, true), ("a".into(), "ab".into()));
        // Ctrl adds and takes away one; taking away down to one leaves a plain selection.
        assert_eq!(go("d", true, false), ("d".into(), "abd".into()));
        assert_eq!(go("a", true, false), ("d".into(), "bd".into()));
        assert_eq!(go("d", true, false), ("b".into(), "".into()));
        assert_eq!(go("b", true, false), ("b".into(), "".into()), "the last one stays selected");
        assert_eq!(go("c", true, false), ("c".into(), "bc".into()));
        assert_eq!(go("e", true, true), ("e".into(), "bcde".into()), "Ctrl+Shift adds a range");
        assert_eq!(go("c", false, false), ("c".into(), "".into()));
    }

    #[test]
    fn keywords_used_before_are_offered() {
        let known: std::collections::BTreeMap<String, String> = ["Lisbon", "Tower Bridge", "light", "night"].iter().map(|k| (k.to_lowercase(), k.to_string())).collect();
        let lately = vec!["Lisa".to_string(), "street".to_string()];
        assert_eq!(suggest("", &lately, &known, &["street".into()], 6), ["Lisa"]);
        assert_eq!(suggest("street, li", &lately, &known, &[], 6), ["Lisa", "light", "Lisbon"]);
        assert_eq!(suggest("bri", &lately, &known, &[], 6), ["Tower Bridge"]);
        assert!(suggest("lisbon", &lately, &known, &[], 6).is_empty(), "typed in full already");
        assert!(suggest("li", &lately, &known, &["lisbon".into(), "LIGHT".into(), "lisa".into()], 6).is_empty());
    }

    #[test]
    fn layout_settings_load_whatever_is_in_the_file() {
        let p: Prefs = serde_json::from_str("{}").unwrap();
        assert_eq!(p, Prefs::default());
        let mut p: Prefs = serde_json::from_str(r#"{"sort":"Taken","recent":["/a","/b"],"unknown":1}"#).unwrap();
        p.opened(Path::new("/b"));
        assert_eq!((p.sort, p.recent.clone()), (Sort::Taken, vec![PathBuf::from("/b"), PathBuf::from("/a")]));
        p.used(&["Lisbon".into(), "street".into()]);
        p.used(&["lisbon".into()]);
        assert_eq!(p.keywords, ["lisbon", "street"]);
    }

    #[test]
    fn keyword_lists_are_cleaned() {
        assert_eq!(split_keywords(" street, Lisbon ;night,  street , LISBON"), vec!["street", "Lisbon", "night"]);
        assert!(split_keywords(" , ;").is_empty());
    }

    #[test]
    fn entries_include_roll_notes_and_keywords() {
        let dir = std::env::temp_dir().join(format!("ferro-lib-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let photo = dir.join("scan_01.tif");
        image::RgbImage::new(4, 4).save(&photo).unwrap();
        crate::roll::write(&dir, &crate::roll::Roll { roll: "7".into(), stock: "trix400".into(), iso: 400.0, ei: 1600.0, ..Default::default() }).unwrap();
        let p = Params { keywords: vec!["Harbour".into()], rating: 5, ..Default::default() };
        let en = Rolls::default().entry(&photo, &p);
        assert!(matches(&en, "harbour tri-x \"roll 7\" stars:5"), "{}", en.text);
        assert!(matches(&en, "push"));
        // A smart collection over the folder finds it once its sidecar has the keyword.
        crate::write_params(&photo, &p).unwrap();
        let c = Collection { name: "Harbour".into(), query: "harbour".into(), folder: dir.clone(), ..Default::default() };
        assert_eq!(members(&c), vec![photo.clone()]);
        let plain = Collection { name: "Picks".into(), files: vec![photo.clone(), dir.join("gone.tif")], ..Default::default() };
        assert_eq!(members(&plain), vec![photo]);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
