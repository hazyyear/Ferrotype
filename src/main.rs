mod app;
mod denoise;
mod develop;
mod load;
mod negative;
mod output;
mod widgets;
mod hdr;
mod heif;
mod lens;
mod pano;
mod keys;
mod scan;
mod scanfile;
mod scanner;
mod xmp;
mod rename;
mod hdrmerge;
mod gpu;
mod calib;
mod upright;
mod roll;
mod colour;
mod demosaic;
mod library;
mod focus;
mod bursts;
mod editors;
mod geotag;
mod gallery;
mod scopes;
mod sharp;
mod fill;
mod dcp;
mod import;
mod presets;
mod film;
mod spectral;
mod jpeg;
mod bench;
mod cpu;
mod saver;

use develop::Params;
use image::Rgb32FImage;
use std::path::{Path, PathBuf};

/// Edits live next to the photo: `IMG_0001.NEF.ferrotype.json`.
pub fn sidecar(path: &Path) -> PathBuf {
    let mut s = path.as_os_str().to_owned();
    s.push(".ferrotype.json");
    s.into()
}

/// The photo's saved edits; without a Ferrotype sidecar, what a Lightroom `photo.xmp` next to it (or another app's
/// `photo.NEF.xmp`, or the photo itself) says.
pub fn read_params(path: &Path) -> Option<Params> {
    // Edits still on their way to the disk are newer than what is there.
    saver::held(path).or_else(|| read_edits(path).0)
}

/// A text file that may hold stray non-UTF-8 bytes (a Latin-1 keyword in an XMP): read anyway, for reading only.
fn read_lossy(path: &Path) -> Option<String> {
    std::fs::read(path).ok().map(|b| String::from_utf8(b).unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned()))
}

/// A sidecar as it is saved: the edits, and what the photo's XMP said when Ferrotype last wrote both. Something that
/// is different in the XMP later was changed there, in Lightroom, darktable or Bridge.
#[derive(serde::Serialize)]
struct Saved<'a> {
    #[serde(flatten)]
    edits: &'a Params,
    #[serde(skip_serializing_if = "Option::is_none")]
    xmp_seen: Option<xmp::Meta>,
    /// Made on a RAW that opened the way the camera was held (see `keep_as_seen`). Only written where it matters.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    raw_upright: bool,
}

/// What a saved sidecar holds besides the edits (see `Saved`).
#[derive(serde::Deserialize, Default)]
#[serde(default)]
struct Notes {
    xmp_seen: Option<xmp::Meta>,
    raw_upright: bool,
}

/// The edits in a sidecar of `path`, None when they can't be read.
fn parse_edits(path: &Path, json: &[u8]) -> Option<(Params, Notes)> {
    let mut p = serde_json::from_slice::<Params>(json).ok()?;
    let notes = serde_json::from_slice::<Notes>(json).unwrap_or_default();
    // Saved before the camera curve: its settings were made on the flat look (see `wants_cam_curve`).
    if !json.windows(9).any(|w| w == b"\"process\"") {
        p.process = 1;
    }
    if !notes.raw_upright {
        keep_as_seen(path, &mut p);
    }
    Some((p, notes))
}

/// Older versions opened every RAW but a DNG as the sensor lay, so one taken upright lay on its side. Edits made
/// then keep the picture as it was left: turned by hand, or lying as it was cropped and masked.
fn keep_as_seen(path: &Path, p: &mut Params) {
    if !p.is_edited() && p.snapshots.is_empty() {
        return;
    }
    let turns = load::raw_turns(path);
    if turns == 0 {
        return;
    }
    let as_seen = |q: &mut Params| if q.is_edited() { q.rot90 = (q.rot90 % 4 + 4 - turns) % 4 };
    as_seen(p);
    p.snapshots.iter_mut().for_each(|s| as_seen(&mut s.params));
}

/// The edits on disk (None: there are none, or they can't be read) and the sidecar file as it was read.
fn read_edits(path: &Path) -> (Option<Params>, std::io::Result<Vec<u8>>) {
    let file = std::fs::read(sidecar(path));
    let mut p = match &file {
        Ok(b) => parse_edits(path, b).map(|(mut p, notes)| {
            // Ratings, labels, keywords, titles and captions set in Lightroom, darktable or Bridge since win over ours.
            if let Some(x) = read_lossy(&xmp_path(path)) {
                xmp::Meta::read(&x).merge(notes.xmp_seen.as_ref(), &mut p);
            }
            p.migrate();
            p
        }),
        // Only a missing sidecar means "no Ferrotype edits": one that can't be read (bad bytes, a locked or
        // offline file) mustn't open as Lightroom's or default settings, which the next edit would save over it.
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => from_other_apps(path),
        Err(_) => None,
    };
    if let Some(p) = &mut p {
        p.sanitize();
    }
    (p, file)
}

/// The settings of a photo Ferrotype has no edits for, from the first of these that there is: Lightroom's
/// `IMG_1.xmp`, darktable's and digiKam's `IMG_1.NEF.xmp`, the XMP inside the photo itself.
fn from_other_apps(path: &Path) -> Option<Params> {
    if load::copy_of(path).is_some() {
        return None;
    }
    let mut beside = path.as_os_str().to_owned();
    beside.push(".xmp");
    let x = read_lossy(&xmp_path(path)).or_else(|| read_lossy(Path::new(&beside))).or_else(|| load::embedded_xmp(path))?;
    Some(xmp::parse_with(&x, Params::for_file(path), &|| load::orientation(path), &|| load::shot_wb(path)).1)
}

/// The photo's saved edits, or where an unedited one starts (`Params::for_file`).
pub fn params_for(path: &Path) -> Params {
    read_params(path).unwrap_or_else(|| Params::for_file(path))
}

/// `params_for` for the photo the window is opening, and whether its sidecar is damaged. What was read is noted, so
/// that another window or a sync service writing the same file later is noticed.
pub fn open_params(path: &Path) -> (Params, bool) {
    if let Some(p) = saver::held(path) {
        saver::settle(path);
        saver::opened(path, saver::Seen::of(&std::fs::read(sidecar(path))));
        return (p, false);
    }
    let (p, file) = read_edits(path);
    saver::opened(path, saver::Seen::of(&file));
    let damaged = p.is_none() && file.is_ok();
    (p.unwrap_or_else(|| Params::for_file(path)), damaged)
}

/// Whether a photo should get the camera's tone curve now: it has none yet, and its settings weren't made on the
/// flat look of older versions (`Params::process`; those would change under it). Lightroom settings imported from
/// an XMP assume Lightroom's own base curve, so they get it.
pub fn wants_cam_curve(p: &Params) -> bool {
    p.cam_curve.is_empty() && p.process >= 2
}

/// A sidecar that exists but can't be read (damaged, or written by a much newer version).
pub fn sidecar_damaged(path: &Path) -> bool {
    saver::held(path).is_none() && std::fs::read(sidecar(path)).is_ok_and(|b| serde_json::from_slice::<Params>(&b).is_err())
}

/// `IMG_0001.xmp`, as Lightroom names it, for RAW files only. A RAW+JPEG pair would otherwise share one file, so
/// rejecting the JPEG rejected the RAW too (Lightroom keeps a JPEG's rating inside the JPEG). Virtual copies have
/// none (they share the photo's).
pub fn xmp_path(path: &Path) -> PathBuf {
    if load::copy_of(path).is_some() || !load::is_raw(path) { PathBuf::new() } else { path.with_extension("xmp") }
}

/// Lightroom presets (.xmp) as named Ferrotype settings.
pub fn import_xmp_preset(path: &Path) -> Option<(String, Params)> {
    let (name, p) = xmp::parse(&read_lossy(path)?);
    Some((name.unwrap_or_else(|| path.file_stem().unwrap_or_default().to_string_lossy().into()), p))
}

/// Frames per contact sheet page: 10 rows of 6. A JPEG can be at most 65,535 px tall (about 760 frames), and a
/// page keeps memory to one page of frames at a time.
const CONTACT_PAGE_ROWS: u32 = 10;

/// How a contact sheet looks. Remembered between sessions by the app.
#[derive(Clone, Copy, PartialEq, Debug, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct SheetOpts {
    pub cols: u32,
    /// White paper instead of black.
    pub white: bool,
    /// Under each frame: 0 its number and file name, 1 its number, 2 nothing.
    pub caption: u8,
}

impl Default for SheetOpts {
    fn default() -> Self {
        SheetOpts { cols: 6, white: false, caption: 0 }
    }
}

/// Contact sheets of `files` saved to `out`, or to `<out>-p1.jpg`, `-p2`… when they need more than one page.
/// Frames are numbered across the pages. Returns the files written.
pub fn save_contact_sheets(files: &[PathBuf], cols: u32, out: &Path) -> Result<Vec<PathBuf>, String> {
    save_contact_sheets_with(files, SheetOpts { cols, ..Default::default() }, out, &|| true)
}

/// `save_contact_sheets` with its look. `frame` is called after each frame, from several threads; once it returns
/// false the rest is left out and the pages finished so far are returned.
pub fn save_contact_sheets_with(files: &[PathBuf], o: SheetOpts, out: &Path, frame: &(dyn Fn() -> bool + Sync)) -> Result<Vec<PathBuf>, String> {
    let cols = o.cols.clamp(1, files.len().max(1) as u32);
    let per_page = (cols * CONTACT_PAGE_ROWS) as usize;
    let pages = files.len().div_ceil(per_page).max(1);
    let mut written = vec![];
    for (n, chunk) in files.chunks(per_page.max(1)).enumerate() {
        let Some(sheet) = contact_sheet(chunk, SheetOpts { cols, ..o }, n * per_page, frame) else { break };
        let path = if pages == 1 {
            out.to_path_buf()
        } else {
            // Pages never replace a file already there (a `roll-p2.jpg` from an earlier run): the next free name.
            let stem = out.file_stem().unwrap_or_default().to_string_lossy();
            let ext = out.extension().map(|e| e.to_string_lossy().into_owned()).unwrap_or_else(|| "jpg".into());
            claim_output(out.parent().filter(|d| !d.as_os_str().is_empty()).unwrap_or(Path::new(".")), &format!("{stem}-p{}", n + 1), &ext)?
        };
        save_output(sheet, &path, 90)?;
        written.push(path);
    }
    if pages > 1 && std::fs::metadata(out).is_ok_and(|m| m.len() == 0) {
        let _ = std::fs::remove_file(out); // the empty name claimed for a single sheet
    }
    Ok(written)
}

/// One image of some frames: numbered (from `first` + 1) on black, like a darkroom contact print. None when
/// `frame` says to stop.
fn contact_sheet(files: &[PathBuf], SheetOpts { cols, white, caption }: SheetOpts, first: usize, frame: &(dyn Fn() -> bool + Sync)) -> Option<Rgb32FImage> {
    use rayon::prelude::*;
    let cell = 600u32; // each frame fits a 600 × 400 box
    let (fw, fh) = (cell, cell * 2 / 3);
    let (gap, label) = (cell / 12, if caption == 2 { 0 } else { cell / 9 });
    let cols = cols.clamp(1, files.len().max(1) as u32);
    let rows = (files.len() as u32).div_ceil(cols).max(1);
    let (w, h) = (cols * (fw + gap) + gap, rows * (fh + label + gap) + gap);
    let stop = std::sync::atomic::AtomicBool::new(false);
    let frames: Vec<Option<Rgb32FImage>> = files.par_iter().map(|f| {
        if stop.load(std::sync::atomic::Ordering::Relaxed) {
            return None;
        }
        let made = load::load_quick_toned(f, cell);
        if !frame() {
            stop.store(true, std::sync::atomic::Ordering::Relaxed);
        }
        let (img, toned) = made.ok()?;
        let mut p = Params { border: Default::default(), ..params_for(f) };
        if toned {
            p.cam_curve.clear(); // the camera's JPEG already has it
        }
        Some(load::fit(&develop::render(&img, &p, 0.15), cell))
    }).collect();
    if stop.into_inner() {
        return None;
    }
    let mut sheet = Rgb32FImage::from_pixel(w, h, image::Rgb([if white { 1.0 } else { 0.04 }; 3]));
    for (i, (f, img)) in files.iter().zip(frames).enumerate() {
        let (c, r) = (i as u32 % cols, i as u32 / cols);
        let (x0, y0) = (gap + c * (fw + gap), gap + r * (fh + label + gap));
        if let Some(img) = img {
            // Fit inside the frame box, keeping the photo's shape.
            let k = (fw as f32 / img.width() as f32).min(fh as f32 / img.height() as f32).min(1.0);
            let img = load::fit(&img, (img.width().max(img.height()) as f32 * k) as u32);
            let (iw, ih) = img.dimensions();
            image::imageops::replace(&mut sheet, &img, (x0 + (fw - iw.min(fw)) / 2) as i64, (y0 + (fh - ih.min(fh)) / 2) as i64);
        }
        let name = f.file_name().unwrap_or_default().to_string_lossy();
        let text = match caption { 0 => format!("{}   {name}", first + i + 1), 1 => format!("{}", first + i + 1), _ => continue };
        develop::draw_text(&mut sheet, &text, (x0 + fw / 2) as f32, (y0 + fh + label / 2) as f32, label as f32 * 0.32, if white { 0.2 } else { 0.8 });
    }
    Some(sheet)
}

/// Save a photo's edits now (atomically) and mirror its rating, label, keywords, title and caption into its XMP.
/// The window's own edits go through `saver::save`, which doesn't make it wait.
pub fn write_params(path: &Path, p: &Params) -> std::io::Result<()> {
    saver::write(path, p)
}

/// `write_params` itself. Only `saver` calls this: it sees to it that one thread at a time writes a photo.
fn write_sidecar(path: &Path, p: &Params, durable: bool) -> std::io::Result<()> {
    let dest = sidecar(path);
    let file = std::fs::read(&dest);
    let at = saver::Seen::of(&file);
    let mut p = std::borrow::Cow::Borrowed(p);
    let mut before = None;
    match file {
        Ok(b) => match parse_edits(path, &b) {
            Some((old, notes)) => {
                // Another window or a sync service wrote these since the photo was opened here: keep them too.
                if saver::known(path).is_some_and(|k| k != at) {
                    let kept = keep_version(p.to_mut(), &old);
                    if !kept.is_empty() {
                        saver::tell(saver::News::Clash(path.to_path_buf(), kept));
                    }
                }
                before = Some((xmp::Meta::of(&old), notes.xmp_seen));
            }
            // Never write over edits we couldn't read: keep them as `….ferrotype.json.damaged` (or `.damaged-2`…, so
            // an earlier damaged copy isn't replaced) for repair by hand.
            None => {
                let keep = (1..).map(|k| {
                    let mut s = dest.clone().into_os_string();
                    s.push(if k == 1 { ".damaged".to_string() } else { format!(".damaged-{k}") });
                    PathBuf::from(s)
                }).find(|p| !p.exists()).unwrap();
                std::fs::rename(&dest, &keep)?;
            }
        },
        // Can't tell what's there (locked by a sync client, a share gone offline): don't write over it.
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e),
        // A card or share that went away can leave an empty folder in its place: edits written there would be out
        // of reach once it is back.
        Err(_) if matches!(load::copy_of(path).as_deref().unwrap_or(path).try_exists(), Ok(false)) => return Err(std::io::Error::other("the photo isn't there any more")),
        Err(_) => {}
    }
    // The XMP first: what it says afterwards is noted in the sidecar (`xmp_seen`).
    let xmp_seen = write_xmp(path, &p, before.as_ref());
    let json = serde_json::to_vec_pretty(&Saved { edits: &p, xmp_seen, raw_upright: load::raw_turns(path) != 0 })?;
    write_atomic_as(&dest, &json, durable)?;
    saver::wrote(path, &json);
    Ok(())
}

/// Add another version of a photo's edits to `p` as a snapshot, with the snapshots it has that `p` doesn't. Returns
/// what was added.
fn keep_version(p: &mut Params, other: &Params) -> Vec<develop::Snapshot> {
    let bare = |p: &Params| Params { snapshots: vec![], ..p.clone() };
    let mut add: Vec<develop::Snapshot> = other.snapshots.iter().filter(|s| !p.snapshots.contains(s)).cloned().collect();
    if bare(other) != bare(p) {
        add.push(develop::Snapshot { name: "Changed elsewhere".into(), params: bare(other) });
    }
    p.snapshots.extend(add.iter().cloned());
    add
}

/// Rating, reject, colour label, keywords, title and caption also go to the standard XMP sidecar, so other apps see
/// them. Lightroom keeps all its edits for the photo in that file: everything else in it stays as it is, and one we
/// can't read as text is left alone. A failure here doesn't lose anything of the photo's edits, so it is only
/// reported. `before`: what the edits file says before this save, and its `xmp_seen`. Returns the new `xmp_seen`.
fn write_xmp(path: &Path, p: &Params, before: Option<&(xmp::Meta, Option<xmp::Meta>)>) -> Option<xmp::Meta> {
    let xp = xmp_path(path);
    if xp.as_os_str().is_empty() {
        return None;
    }
    let old = match std::fs::read(&xp) {
        Ok(b) => Some(String::from_utf8(b).map_err(|e| String::from_utf8_lossy(e.as_bytes()).into_owned())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => {
            saver::tell(saver::News::Xmp(xp, saver::why(&e)));
            return before.and_then(|b| b.1.clone());
        }
    };
    let there = match &old {
        Some(Ok(t) | Err(t)) => xmp::Meta::read(t),
        None => xmp::Meta::default(),
    };
    let before = before.filter(|_| old.is_some()).and_then(|(ours, seen)| Some((ours, seen.as_ref()?)));
    let text = match &old {
        Some(Err(_)) => None,
        Some(Ok(t)) => xmp::update(Some(t), p, before),
        None => xmp::update(None, p, None),
    };
    let now = match text.map(|x| (write_atomic(&xp, x.as_bytes()), x)) {
        None => there,
        Some((Ok(()), x)) => xmp::Meta::read(&x),
        Some((Err(e), _)) => {
            saver::tell(saver::News::Xmp(xp, saver::why(&e)));
            there
        }
    };
    Some(match before {
        Some((ours, seen)) => now.keeping_changes(ours, seen, p),
        None => now,
    })
}

/// Move rejected photos into `dest` (`_rejects`) with their edits, RAW `.xmp` and virtual copies. Never replaces a
/// file already there: a second `DSC_0001.NEF` lands as `DSC_0001-2.NEF`, its sidecars renamed to match. A virtual
/// copy is only shown next to its photo, so a rejected copy whose photo isn't moving stays where it is (still
/// marked rejected). Returns photos moved.
pub fn move_to_rejects(dest: &Path, files: &[PathBuf]) -> std::io::Result<usize> {
    for dir in files.iter().filter_map(|f| f.parent()).collect::<std::collections::BTreeSet<_>>() {
        saver::settle_folder(dir).map_err(std::io::Error::other)?;
    }
    std::fs::create_dir_all(dest)?;
    let free = |p: &Path| !p.exists() && !sidecar(p).exists();
    let mut listings: std::collections::HashMap<PathBuf, Vec<String>> = Default::default();
    let mut moved = 0;
    for f in files.iter().filter(|f| load::copy_of(f).is_none()) {
        let name = f.file_name().unwrap_or_default().to_string_lossy().to_string();
        let (stem, ext) = (f.file_stem().unwrap_or_default().to_string_lossy().to_string(), f.extension().map(|e| format!(".{}", e.to_string_lossy())).unwrap_or_default());
        let to = std::iter::once(dest.join(&name)).chain((2..).map(|k| dest.join(format!("{stem}-{k}{ext}")))).find(|p| free(p) && (xmp_path(p).as_os_str().is_empty() || !xmp_path(p).exists())).unwrap();
        let mut parts = vec![(f.clone(), to.clone()), (sidecar(f), sidecar(&to))];
        let x = xmp_path(f);
        if !x.as_os_str().is_empty() {
            parts.push((x, xmp_path(&to)));
        }
        // Its virtual copies (`<name>.copyN.ferrotype.json`) go with it, under its new name.
        let dir = f.parent().unwrap_or(Path::new("")).to_path_buf();
        let listing = listings.entry(dir.clone()).or_insert_with(|| {
            std::fs::read_dir(if dir.as_os_str().is_empty() { Path::new(".") } else { &dir }).into_iter().flatten().flatten().map(|e| e.file_name().to_string_lossy().to_string()).collect()
        });
        let to_name = to.file_name().unwrap_or_default().to_string_lossy().to_string();
        for entry in listing.iter() {
            let Some(copy) = entry.strip_suffix(".ferrotype.json").map(|c| dir.join(c)) else { continue };
            if load::copy_of(&copy).as_deref() != Some(f.as_path()) {
                continue;
            }
            let n = copy.file_name().and_then(|c| c.to_str()).and_then(|c| c.rsplit_once(".copy")).map_or("2", |(_, n)| n).to_string();
            // Nothing has moved yet: a name picked for this photo's previous copy still looks free on disk.
            let target = std::iter::once(n.clone()).chain((2..).map(|k| k.to_string())).map(|k| dest.join(format!("{to_name}.copy{k}"))).find(|p| free(p) && !parts.iter().any(|(_, b)| *b == sidecar(p))).unwrap();
            parts.push((sidecar(&copy), sidecar(&target)));
        }
        let mut any = false;
        for (a, b) in parts.into_iter().filter(|(a, _)| a.exists()) {
            std::fs::rename(&a, &b)?;
            any = true;
        }
        moved += any as usize;
    }
    Ok(moved)
}

/// Before a settings file (roll notes, collections) is saved over: if what is there now can't be read as `T`, keep
/// it as `<name>.damaged` for repair by hand, as sidecars are, instead of replacing it with what the app shows.
pub fn keep_if_damaged<T: serde::de::DeserializeOwned>(path: &Path) -> std::io::Result<()> {
    match std::fs::read_to_string(path) {
        Ok(t) if serde_json::from_str::<T>(&t).is_err() => {
            let mut keep = path.as_os_str().to_owned();
            keep.push(".damaged");
            std::fs::rename(path, keep)
        }
        _ => Ok(()),
    }
}

/// Write to a temp file beside `path`, then rename over `path`, so a crash or full disk never leaves a half-written file.
pub fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    write_atomic_as(path, bytes, false)
}

/// `write_atomic`; `durable`: the bytes are on the disk itself before they take the old ones' place, so not even a
/// power cut in the seconds after leaves an empty file.
fn write_atomic_as(path: &Path, bytes: &[u8], durable: bool) -> std::io::Result<()> {
    use std::io::Write;
    // A file kept elsewhere through a link stays there: the rename would replace the link.
    let real = std::fs::symlink_metadata(path).is_ok_and(|m| m.is_symlink()).then(|| std::fs::canonicalize(path).ok()).flatten();
    let path = real.as_deref().unwrap_or(path);
    // A temp name of its own per write: the sync thread and a rating click can save the same sidecar at once. Not
    // the file's name with an ending: that is too long where the file's own only just fits.
    static N: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let tmp = path.with_file_name(format!(".ferrotype-{}-{n}.tmp", std::process::id()));
    std::fs::File::create(&tmp).and_then(|mut f| {
        f.write_all(bytes)?;
        if durable { f.sync_all() } else { Ok(()) }
    }).and_then(|()| std::fs::rename(&tmp, path)).inspect_err(|_| {
        let _ = std::fs::remove_file(&tmp);
    })
}

/// Export settings: file type, size, quality, and the finishing touches. Remembered between sessions.
#[derive(Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct ExportOpts {
    #[serde(skip)]
    pub ext: &'static str,
    /// Long edge in pixels, 0 = full size.
    pub long_edge: u32,
    pub quality: u8,
    /// JPEG only: add an HDR gain map so HDR screens show brighter highlights.
    pub hdr: bool,
    /// Exact output canvas in pixels (photo fitted inside, padded), 0 = off. Set by print sizes and export sets.
    #[serde(skip)]
    pub canvas: [u32; 2],
    /// Print size: paper short side, long side (inches) and dots per inch; 0 = not printing.
    pub print: [f32; 3],
    /// Print: crop to fill the paper instead of fitting with white margins.
    pub print_fill: bool,
    pub wm_text: String,
    pub wm_logo: String,
    pub wm_pos: u8,
    pub wm_size: f32,
    pub wm_opacity: f32,
    /// File name pattern ({name} {n} {date} {roll} {stock} {camera} {lens}); empty = the photo's own name.
    pub name: String,
    pub roll: String,
    /// JPEG: write camera, lens, roll and film stock (never GPS or serial numbers).
    pub meta: bool,
    /// Write the photo's location (from a GPX track, or the camera's own) into the file. Off unless asked for.
    pub gps: bool,
    /// Exporting a folder: include its subfolders and recreate the folder tree in the destination.
    pub tree: bool,
    /// Colour space of the file (sRGB, Display P3, Adobe RGB, ProPhoto), with its ICC profile embedded.
    pub space: colour::Space,
    /// Command line: straighten each photo with Upright before exporting.
    #[serde(skip)]
    pub upright: Option<upright::Mode>,
    /// Size by the short edge or by megapixels instead of the long edge (0 = not used).
    pub short_edge: u32,
    pub megapixels: f32,
    /// JPEG: lower the quality until the file is at most this many kilobytes (0 = no limit).
    pub max_kb: u32,
    /// Output sharpening for where the picture is going: 0 none, 1 screen, 2 matte paper, 3 glossy paper;
    /// strength 0 low, 1 standard, 2 high. Applied after resizing, so it suits the final pixel size.
    pub out_sharp: u8,
    pub out_sharp_amt: u8,
    /// Write the creator, copyright and contact details from Metadata (and the photo's title and caption).
    pub copyright: bool,
}

/// A saved set of export settings, with the file type (which `ExportOpts` itself doesn't save).
#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub struct ExportPreset {
    pub name: String,
    pub ext: String,
    pub opts: ExportOpts,
}

impl ExportPreset {
    fn path() -> Option<PathBuf> {
        Some(keys::dirs_config()?.join("export-presets.json"))
    }

    pub fn load_all() -> Vec<ExportPreset> {
        Self::path().and_then(|p| std::fs::read_to_string(p).ok()).and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
    }

    pub fn save_all(list: &[ExportPreset]) -> Result<(), String> {
        let p = Self::path().ok_or("no settings folder")?;
        let _ = std::fs::create_dir_all(p.parent().unwrap_or(&p));
        keep_if_damaged::<Vec<ExportPreset>>(&p).map_err(|e| e.to_string())?;
        write_atomic(&p, serde_json::to_string_pretty(list).unwrap_or_default().as_bytes()).map_err(|e| e.to_string())
    }

    pub fn of(name: &str, o: &ExportOpts) -> ExportPreset {
        ExportPreset { name: name.trim().to_string(), ext: o.ext.to_string(), opts: o.clone() }
    }

    /// The settings to export with (the file type put back).
    pub fn opts(&self) -> ExportOpts {
        ExportOpts { ext: match self.ext.as_str() { "tif" => "tif", "png" => "png", _ => "jpg" }, ..self.opts.clone() }
    }
}

impl Default for ExportOpts {
    fn default() -> Self {
        Self {
            ext: "jpg", long_edge: 0, quality: 92, hdr: false, canvas: [0, 0], print: [0.0, 0.0, 300.0], print_fill: false,
            wm_text: String::new(), wm_logo: String::new(), wm_pos: 0, wm_size: 4.0, wm_opacity: 70.0,
            name: String::new(), roll: String::new(), meta: false, gps: false, tree: false, upright: None, space: colour::Space::Srgb,
            short_edge: 0, megapixels: 0.0, max_kb: 0, out_sharp: 0, out_sharp_amt: 1, copyright: true,
        }
    }
}

impl ExportOpts {
    /// Export settings saved by the app last time.
    pub fn load() -> Self {
        keys::dirs_config().and_then(|d| std::fs::read_to_string(d.join("export.json")).ok()).and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
    }

    pub fn save(&self) {
        if let Some(d) = keys::dirs_config() {
            let _ = std::fs::create_dir_all(&d);
            let _ = write_atomic(&d.join("export.json"), serde_json::to_string_pretty(self).unwrap_or_default().as_bytes());
        }
    }

    /// Output canvas: an export set's, else the print size at its resolution.
    fn canvas_px(&self) -> Option<(u32, u32, bool)> {
        if self.canvas[0] > 0 {
            return Some((self.canvas[0], self.canvas[1], false));
        }
        (self.print[0] > 0.0).then(|| ((self.print[0] * self.print[2]).round() as u32, (self.print[1] * self.print[2]).round() as u32, true))
    }
}

/// Render at the requested size. A smaller export renders from a downscaled source (much faster),
/// and radii scale with it so it looks like the full-size render.
pub fn render_export(full: &Rgb32FImage, p: &Params, o: &ExportOpts) -> Rgb32FImage {
    if o.space == colour::Space::Srgb {
        return render_export_with(full, p, o, develop::render);
    }
    // Wide gamut: render keeping the colours sRGB can't hold, then convert into the export's space.
    let mut out = render_export_with(full, p, o, develop::render_wide);
    colour::to_space(&mut out, o.space);
    out
}

fn render_export_with(full: &Rgb32FImage, p: &Params, o: &ExportOpts, render: impl Fn(&Rgb32FImage, &Params, f32) -> Rgb32FImage) -> Rgb32FImage {
    // The long edge is for the finished picture: size the source so the cropped photo still reaches it.
    let [l, t, r, b] = develop::crop_of(p);
    let (w, h) = develop::oriented(full.width(), full.height(), p);
    let (cw0, ch0) = (w as f32 * (1.0 - l - r), h as f32 * (1.0 - t - b));
    let crop_long = cw0.max(ch0);
    // Short edge and megapixels become a long edge for this photo's shape.
    let ratio = crop_long / cw0.min(ch0).max(1.0);
    let long = if o.short_edge > 0 {
        (o.short_edge as f32 * ratio).round() as u32
    } else if o.megapixels > 0.0 {
        (o.megapixels * 1e6 * ratio).sqrt().round() as u32
    } else {
        o.long_edge
    };
    // A canvas only needs the photo at about the canvas's long side.
    let want = o.canvas_px().map_or(long, |(cw, ch, _)| cw.max(ch));
    let o = &ExportOpts { long_edge: long, ..o.clone() };
    let o = &ExportOpts { long_edge: if o.long_edge == 0 { want } else { o.long_edge.min(want.max(1)) }, ..o.clone() };
    let out = if o.long_edge == 0 || o.long_edge as f32 >= crop_long {
        render(full, p, 1.0)
    } else {
        let src = load::fit(full, (full.width().max(full.height()) as f32 * o.long_edge as f32 / crop_long).ceil() as u32);
        render(&src, p, src.width() as f32 / full.width() as f32)
    };
    let mut out = if o.long_edge == 0 { out } else { load::fit(&out, o.long_edge) }; // the border made it larger
    if o.out_sharp > 0 {
        output::sharpen_for_output(&mut out, o.out_sharp, o.out_sharp_amt, if o.print[0] > 0.0 { o.print[2] } else { 300.0 });
    }
    if let Some((w, h, print)) = o.canvas_px() {
        // Social sizes pad with the border's colour (black unless it's white); prints with white paper.
        let white = print || p.border.white || p.border.width <= 0.0;
        out = output::fit_canvas(out, w, h, print, white, print && o.print_fill);
    }
    if !o.wm_text.trim().is_empty() || !o.wm_logo.trim().is_empty() {
        output::watermark(&mut out, &o.wm_text, &o.wm_logo, o.wm_pos, o.wm_size, o.wm_opacity);
    }
    out
}

/// Camera and lens details of `src` for an export, with the folder's roll notes filling in what a film scan
/// lacks (camera, lens, speed, date, and the frame's aperture, shutter and focal length).
pub fn export_shot(src: &Path) -> lens::Shot {
    let mut s = lens::shot(src).unwrap_or_default();
    roll::fill_shot(src, &mut s);
    s
}

/// The one-line description written with the camera details: roll, film stock (and push), developer, frame note.
pub fn export_description(p: &Params, o: &ExportOpts, src: &Path) -> String {
    match roll::for_photo(src) {
        Some((mut r, f)) => {
            if !o.roll.trim().is_empty() {
                r.roll = o.roll.trim().to_string();
            }
            if p.neg.enabled {
                r.stock = p.neg.stock.clone();
            }
            [r.summary(), f.note.trim().to_string()].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" · ")
        }
        None => [(!o.roll.trim().is_empty()).then(|| format!("Roll {}", o.roll.trim())), output::stock_name(p)].into_iter().flatten().collect::<Vec<_>>().join(" · "),
    }
}

/// What the export of `src` carries besides pixels: camera details when `o.meta` asks for them, print DPI.
pub fn export_embed(p: &Params, o: &ExportOpts, src: &Path) -> output::Embed {
    let mut e = output::Embed { dpi: (o.print[0] > 0.0 && o.canvas[0] == 0).then(|| o.print[2].round() as u16), icc: o.space.icc(), ..Default::default() };
    let location = if o.gps { p.gps.or_else(|| lens::shot(src).and_then(|s| s.gps)) } else { None };
    let rights = if o.copyright { output::Rights::for_photo(p) } else { output::Rights::default() };
    if o.meta || location.is_some() || !rights.is_empty() {
        let mut shot = if o.meta { export_shot(src) } else { lens::Shot::default() };
        shot.gps = location;
        let mut desc = if o.meta { export_description(p, o, src) } else { String::new() };
        // The photo's own caption comes first; the roll details follow it.
        if !rights.caption.is_empty() {
            desc = [rights.caption.clone(), desc].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" · ");
        }
        // Keywords are photo details: only with Details on, never because your copyright is on.
        let kws: &[String] = if o.meta { &p.keywords } else { &[] };
        e.exif = output::exif_tiff_with(&shot, &desc, &rights);
        e.xmp = output::xmp_packet_with(&shot, &desc, kws, &rights);
    }
    e
}

/// Largest print, in megapixels: 6 GB while it is made. A 40 × 60 in poster at 300 dpi is 216.
const PRINT_MAX_MP: f32 = 500.0;

/// Export one rendered photo to `out`, as an HDR gain-map JPEG when asked. `src` is the original file (for the
/// camera and lens details written with `o.meta`).
pub fn write_export(full: &Rgb32FImage, p: &Params, o: &ExportOpts, out: &Path, src: &Path) -> Result<(), String> {
    // 8 × 10 in at 4800 dpi would take 22 GB of memory, and end the app.
    if let Some(mp) = o.canvas_px().map(|(w, h, _)| w as f32 * h as f32 / 1e6).filter(|mp| *mp > PRINT_MAX_MP) {
        return Err(format!("this print size is {mp:.0} megapixels at {} dpi, and {PRINT_MAX_MP:.0} is the most: choose fewer dots per inch", o.print[2]));
    }
    output::check_logo(&o.wm_logo)?;
    // Replacing a file the user chose to replace: write beside it and swap, so a full disk or a crash midway
    // leaves the old file rather than neither. (A name `claim_output` just reserved is still empty.)
    if std::fs::metadata(out).is_ok_and(|m| m.len() > 0) {
        let stem = out.file_stem().unwrap_or_default().to_string_lossy();
        let ext = out.extension().unwrap_or_default().to_string_lossy();
        let tmp = out.with_file_name(format!(".{stem}.part-{}.{ext}", std::process::id()));
        let r = write_export_to(full, p, o, &tmp, src).and_then(|()| std::fs::rename(&tmp, out).map_err(|e| e.to_string()));
        if r.is_err() {
            let _ = std::fs::remove_file(&tmp);
        }
        return r.map_err(full_disk);
    }
    write_export_to(full, p, o, out, src).map_err(full_disk)
}

/// The writers' errors come as text: say the one that happens in words.
fn full_disk(e: String) -> String {
    if e.contains("(os error 28)") || cfg!(windows) && e.contains("(os error 112)") { "the disk is full".into() } else { e }
}

fn write_export_to(full: &Rgb32FImage, p: &Params, o: &ExportOpts, out: &Path, src: &Path) -> Result<(), String> {
    let _out = saver::output(out);
    let e = export_embed(p, o, src);
    if o.hdr && o.ext == "jpg" {
        // The gain map is defined on sRGB here: HDR exports stay sRGB.
        let o = &ExportOpts { space: colour::Space::Srgb, ..o.clone() };
        let e = output::Embed { icc: vec![], ..e };
        let sdr = render_export(full, p, o);
        jpeg_fits(&sdr)?;
        let low = render_export(full, &Params { exposure: p.exposure - hdr::HEADROOM, ..p.clone() }, o);
        let segs = output::jpeg_segments(&output::Embed { xmp: String::new(), ..e.clone() });
        let bytes = hdr::encode_ultrahdr(&sdr, &hdr::gain_map(&sdr, &low), o.quality.clamp(1, 100), &segs, e.dpi)?;
        return std::fs::write(out, bytes).map_err(|e| e.to_string());
    }
    if o.max_kb > 0 && o.ext == "jpg" {
        let img = render_export(full, p, o);
        jpeg_fits(&img)?;
        let rgb = output::rgb8(&img);
        return std::fs::write(out, jpeg_within(&rgb, o.quality, o.max_kb, &e)?).map_err(|e| e.to_string());
    }
    save_output_with(render_export(full, p, o), out, o.quality, &e)
}

/// Save a rendered (sRGB-encoded) image. `.tif` → 16-bit TIFF, `.png` → 8-bit PNG, anything else → JPEG.
/// Nothing but pixels is written, so exports never carry the camera's GPS location or other metadata.
pub fn save_output(img: Rgb32FImage, out: &Path, quality: u8) -> Result<(), String> {
    save_output_with(img, out, quality, &output::Embed::default())
}

/// `save_output`, plus what `e` holds (camera details, colour profile, DPI) in whichever format it is.
pub fn save_output_with(img: Rgb32FImage, out: &Path, quality: u8, e: &output::Embed) -> Result<(), String> {
    let _out = saver::output(out);
    let ext = out.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
    match ext.as_str() {
        "tif" | "tiff" => output::write_tiff(&output::rgb16(&img), out, e),
        "png" => output::write_png(&output::rgb8(&img), out, e),
        _ => {
            jpeg_fits(&img)?;
            let rgb = output::rgb8(&img);
            std::fs::write(out, encode_jpeg(&rgb, quality, e)?).map_err(|e| e.to_string())
        }
    }
}

/// A JPEG of `rgb` at `quality`, with what `e` holds.
fn encode_jpeg(rgb: &image::RgbImage, quality: u8, e: &output::Embed) -> Result<Vec<u8>, String> {
    let mut bytes = jpeg::encode(rgb.as_raw(), rgb.width(), rgb.height(), 3, quality.clamp(1, 100), e.dpi)?;
    let segs = output::jpeg_segments(e);
    if !segs.is_empty() {
        bytes = output::insert_segment(&bytes, &segs);
    }
    Ok(bytes)
}

/// The JPEG at the highest quality (up to `quality`) that fits in `max_kb` kilobytes, found by halving the range.
/// When even quality 10 is too big, that smallest one is returned: the limit can't be met without resizing.
pub fn jpeg_within(rgb: &image::RgbImage, quality: u8, max_kb: u32, e: &output::Embed) -> Result<Vec<u8>, String> {
    let limit = max_kb as usize * 1000;
    let best = encode_jpeg(rgb, quality, e)?;
    if best.len() <= limit {
        return Ok(best);
    }
    let (mut lo, mut hi) = (10u8, quality.saturating_sub(1).max(10));
    let mut found = encode_jpeg(rgb, lo, e)?;
    if found.len() > limit {
        return Ok(found);
    }
    while lo < hi {
        let mid = (lo + hi).div_ceil(2);
        let b = encode_jpeg(rgb, mid, e)?;
        if b.len() <= limit {
            (lo, found) = (mid, b);
        } else {
            hi = mid - 1;
        }
    }
    Ok(found)
}

/// JPEG stores width and height in 16 bits: say so plainly instead of the encoder's error.
fn jpeg_fits(img: &Rgb32FImage) -> Result<(), String> {
    if img.width().max(img.height()) > 65_535 {
        return Err(format!("{} × {} px is too big for JPEG (65,535 px at most): print it as TIFF or PNG, or set a long edge", img.width(), img.height()));
    }
    Ok(())
}

/// Claim `dir/stem.ext`, or `stem-2.ext`, `stem-3.ext`… when taken. Never replaces a file (an original
/// JPEG, or the other half of a RAW+JPEG pair), and parallel exports can't pick the same name.
pub fn claim_output(dir: &Path, stem: &str, ext: &str) -> Result<PathBuf, String> {
    for i in 1..10_000 {
        let out = dir.join(if i == 1 { format!("{stem}.{ext}") } else { format!("{stem}-{i}.{ext}") });
        match std::fs::OpenOptions::new().write(true).create_new(true).open(&out) {
            Ok(_) => return Ok(out),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e.to_string()),
        }
    }
    Err("no free file name".into())
}

/// `IMG_0001` for `IMG_0001.NEF`, `IMG_0001-copy2` for its virtual copy.
pub fn export_stem(path: &Path) -> String {
    let stem = |p: &Path| p.file_stem().and_then(|s| s.to_str()).unwrap_or("export").to_string();
    match load::copy_of(path) {
        Some(orig) => format!("{}-{}", stem(&orig), path.extension().and_then(|e| e.to_str()).unwrap_or("copy")),
        None => stem(path),
    }
}

/// Render one file with its sidecar edits. `n` is its number in the batch (for `{n}` in the name pattern).
pub fn export_file(path: &Path, out_dir: &Path, o: &ExportOpts, n: usize, overrides: impl Fn(&mut Params)) -> Result<PathBuf, String> {
    export_prepared(path, &export_source(path, overrides)?, out_dir, o, n)
}

/// `load::load`, naming the photo when it can't be read: for work on several at once.
pub fn load_named(path: &Path) -> Result<Rgb32FImage, String> {
    load::load(path).map_err(|e| format!("{}: {e}", path.file_name().unwrap_or_default().to_string_lossy()))
}

/// Largest decoded photo (bytes) beside which the next one is read while it is exported. Above this, one photo
/// at a time as before: full-size renders of big files take several GB each.
const AHEAD_BYTES: usize = 400 << 20;

/// The export sources of `files`, in order, each handed to `each` (with its place and file). While `each`
/// renders and encodes one photo, the next is already being read: encoding a JPEG keeps one core busy and
/// leaves the rest idle, and so does part of reading a RAW, so the two overlap. `overrides` is given the
/// photo's place in `files`. The files written are the same.
pub fn export_sources<T>(files: &[PathBuf], overrides: impl Fn(usize, &mut Params) + Sync, each: impl FnMut(usize, &Path, Result<(Params, Rgb32FImage), String>) -> T) -> Vec<T> {
    export_sources_until(files, &Default::default(), overrides, each)
}

/// `export_sources`, ending before the next photo once `stop` is set (Stop on a print that is running).
pub fn export_sources_until<T>(files: &[PathBuf], stop: &std::sync::atomic::AtomicBool, overrides: impl Fn(usize, &mut Params) + Sync, mut each: impl FnMut(usize, &Path, Result<(Params, Rgb32FImage), String>) -> T) -> Vec<T> {
    let overrides = &overrides;
    std::thread::scope(|s| {
        let mut ahead: Option<std::thread::ScopedJoinHandle<Result<(Params, Rgb32FImage), String>>> = None;
        let mut out = Vec::with_capacity(files.len());
        for (i, f) in files.iter().enumerate() {
            if stop.load(std::sync::atomic::Ordering::Relaxed) || saver::stopping() {
                break;
            }
            let src = match ahead.take() {
                Some(h) => h.join().unwrap_or_else(|_| Err("could not be read".into())),
                None => app::caught(|| export_source(f, |p| overrides(i, p))),
            };
            if let (Ok((_, img)), Some(next)) = (&src, files.get(i + 1))
                && img.as_raw().len() * 4 <= AHEAD_BYTES
            {
                ahead = Some(s.spawn(move || export_source(next, |p| overrides(i + 1, p))));
            }
            out.push(each(i, f, src));
        }
        out
    })
}

/// A photo ready to export: its edits, and its picture after infrared clean and AI denoise. Several exports of one
/// photo (export sets) share it rather than decoding the RAW again for each.
pub fn export_source(path: &Path, overrides: impl Fn(&mut Params)) -> Result<(Params, Rgb32FImage), String> {
    // A damaged edits file would otherwise print the frame unedited, which looks like a success.
    if sidecar_damaged(path) {
        return Err("its edits file is damaged, so it was not printed unedited (open it in the app to start fresh)".into());
    }
    let mut p = params_for(path);
    overrides(&mut p);
    let raw = load::load(path)?;
    // A RAW never opened in the app has no camera curve yet: measure it, as opening it would.
    if load::is_raw_photo(path) && wants_cam_curve(&p) {
        p.cam_curve = load::camera_curve(path, &raw);
    }
    let raw = scan::prepare_ir(raw, path, &p);
    let img = denoise::prepare(raw, path, &p)?;
    Ok((p, img))
}

/// Write one export of a prepared photo (see `export_source`) into `out_dir`.
pub fn export_prepared(path: &Path, (p, img): &(Params, Rgb32FImage), out_dir: &Path, o: &ExportOpts, n: usize) -> Result<PathBuf, String> {
    let p = match o.upright {
        Some(m) => upright::apply(img, p, m),
        None => p.clone(),
    };
    let out = claim_output(out_dir, &export_name(path, &p, o, n), o.ext)?;
    write_export(img, &p, o, &out, path).inspect_err(|_| {
        let _ = std::fs::remove_file(&out);
    })?;
    Ok(out)
}

/// The file name (without its extension) that export settings `o` give a photo, as number `n` of the batch.
pub fn export_name(path: &Path, p: &Params, o: &ExportOpts, n: usize) -> String {
    let shot = if !o.name.trim().is_empty() && o.name != "{name}" { export_shot(path) } else { Default::default() };
    // {roll}: the one given for this export, else the folder's roll notes.
    let roll = if o.roll.trim().is_empty() { roll::for_photo(path).map(|r| r.0.roll).unwrap_or_default() } else { o.roll.clone() };
    output::file_name(&o.name, path, n, &roll, p, &shot)
}

/// The photos among one folder's `entries`, with their virtual copies (`IMG.NEF.copy2`, kept only as
/// `IMG.NEF.copy2.ferrotype.json`; the Scan tab makes a strip's frames this way), in library order.
pub fn photos_in(entries: &[PathBuf]) -> Vec<PathBuf> {
    let mut files: Vec<PathBuf> = entries.iter().filter(|p| load::is_supported(p) && p.is_file()).cloned().collect();
    let real: std::collections::HashSet<&Path> = files.iter().map(PathBuf::as_path).collect();
    let copies: Vec<PathBuf> = entries.iter().filter_map(|e| {
        let v = PathBuf::from(e.to_str()?.strip_suffix(".ferrotype.json")?);
        load::copy_of(&v).is_some_and(|o| real.contains(o.as_path())).then_some(v)
    }).collect();
    files.extend(copies);
    load::sort_photos(&mut files);
    files
}

/// Every photo (and virtual copy) in `dir` and its subfolders, with the subfolder it's in (relative to `dir`).
/// Hidden folders and `_rejects` are left out.
pub fn photos_under(dir: &Path) -> Vec<(PathBuf, PathBuf)> {
    let mut out = vec![];
    let mut stack = vec![PathBuf::new()];
    while let Some(rel) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(dir.join(&rel)) else { continue };
        let entries: Vec<_> = rd.flatten().map(|e| e.path()).filter(|p| !p.file_name().unwrap_or_default().to_string_lossy().starts_with('.')).collect();
        // (A link that leads back up would be followed for ever.)
        let mut subdirs: Vec<&PathBuf> = entries.iter().filter(|p| p.is_dir() && p.file_name().is_some_and(|n| n != "_rejects") && !(p.is_symlink() && import::leads_up(p, &dir.join(&rel)))).collect();
        subdirs.sort();
        stack.extend(subdirs.into_iter().rev().map(|p| rel.join(p.file_name().unwrap_or_default())));
        out.extend(photos_in(&entries).into_iter().map(|p| (rel.clone(), p)));
    }
    out
}

/// Megapixels all panorama frames may take together once loaded (about 2.4 GB), and the largest result (1.8 GB).
const PANO_INPUT_MP: f64 = 200.0;
const PANO_MAX_MP: f64 = 150.0;

/// Merge photos into a panorama next to the first one (`IMG_0001-pano.tif`, 16-bit), with a crop that trims the
/// empty edges saved as its edits. Each photo's lens profile (or one found from its EXIF) is applied first.
pub fn make_pano(files: &[PathBuf], proj: pano::Projection, warp: bool, progress: &dyn Fn(&str)) -> Result<PathBuf, String> {
    use rayon::prelude::*;
    progress("Loading photos");
    // Memory: 12 bytes a pixel. Six 45 MP frames at full size are 3.2 GB before blending, so the frames share a
    // budget and each is shrunk as soon as it is loaded; two load at a time so full-size copies don't pile up.
    let per_frame = PANO_INPUT_MP * 1e6 / files.len().max(1) as f64;
    let mut imgs: Vec<Rgb32FImage> = Vec::with_capacity(files.len());
    // The camera's tone curve, from the first photo: with it a panorama of RAWs looks like the RAWs.
    let curve = std::sync::OnceLock::new();
    for pair in files.chunks(2) {
        let done: Vec<Rgb32FImage> = pair.par_iter().map(|f| {
            let img = load_named(f)?;
            if *f == files[0] {
                curve.get_or_init(|| hdrmerge::curve_of(f, &img));
            }
            let prof = read_params(f).filter(|p| !p.lens.is_empty()).map(|p| (p.lens, p.lens_focal, p.lens_f, p.lens_crop)).or_else(|| lens::detect(f));
            let img = match prof {
                Some((lens, lens_focal, lens_f, lens_crop)) => develop::geometry(&img, &Params { lens, lens_focal, lens_f, lens_crop, ..Default::default() }),
                None => img,
            };
            let px = img.width() as f64 * img.height() as f64;
            Ok(if px > per_frame { load::fit(&img, (img.width().max(img.height()) as f64 * (per_frame / px).sqrt()) as u32) } else { img })
        }).collect::<Result<_, String>>()?;
        imgs.extend(done);
    }
    // Focal length in pixels from EXIF (35 mm-equivalent width is 36 mm); the alignment refines it.
    let long = imgs[0].width().max(imgs[0].height()) as f64;
    let hint = lens::shot(&files[0]).filter(|s| s.focal > 0.0).and_then(|s| Some(s.focal as f64 * lens::camera_crop(&s)? as f64 / 36.0 * long));
    let (pano, crop) = pano::stitch(&imgs, hint, proj, PANO_MAX_MP, warp, progress)?;
    progress("Saving");
    let dir = files[0].parent().unwrap_or(Path::new("."));
    let out = claim_output(dir, &format!("{}-pano", export_stem(&files[0])), "tif")?;
    let mut enc = pano;
    enc.par_iter_mut().for_each(|v| *v = load::linear_to_srgb(*v));
    save_output(enc, &out, 100).inspect_err(|_| { let _ = std::fs::remove_file(&out); })?;
    write_params(&out, &Params { crop, cam_curve: curve.into_inner().unwrap_or_default(), ..Default::default() }).map_err(|e| e.to_string())?;
    Ok(out)
}

/// Text for the command line's output. A reader that has seen enough (`ferrotype stocks | head`) closes it, and
/// `println!` ends the program with an internal error then.
macro_rules! say {
    ($($t:tt)*) => {{ let _ = std::io::Write::write_fmt(&mut std::io::stdout(), format_args!("{}\n", format_args!($($t)*))); }};
}

/// Progress and problems, on standard error.
macro_rules! note {
    ($($t:tt)*) => {{ let _ = std::io::Write::write_fmt(&mut std::io::stderr(), format_args!("{}\n", format_args!($($t)*))); }};
}

/// Why a command ended early: a command line that can't be used (exit code 2, as most tools do), or work that failed
/// (1).
#[derive(Debug)]
enum Stop {
    Usage(String),
    Failed(String),
}

/// What is said about an option is a fixed text; what goes wrong while working is made up on the spot.
impl From<&'static str> for Stop {
    fn from(s: &'static str) -> Stop {
        Stop::Usage(s.into())
    }
}

impl From<String> for Stop {
    fn from(s: String) -> Stop {
        Stop::Failed(s)
    }
}

const USAGE: &str = "ferrotype                      open the editor
ferrotype FOLDER|PHOTO          open the editor on a folder or a photo
ferrotype export [OPTIONS] FILES...
                                print photos with their saved edits. A FOLDER is printed with its subfolders in
                                the same tree, rejected frames left out. Never replaces a file.
      --out DIR                 where to (default: the current folder)
      --tif, --png              16-bit TIFF or 8-bit PNG (default: JPEG)
      --hdr                     JPEG with an HDR gain map
      --size PX                 long edge in pixels (default: full size)
      --short PX, --mp N        short edge in pixels, or megapixels, instead
      --quality Q               JPEG quality, 1 to 100 (default 92)
      --max-kb KB               lower the JPEG quality until the file fits
      --sharpen KIND            screen, matte or glossy, with :low or :high after it for less or more
      --space SPACE             srgb, p3, adobe or prophoto
      --print SIZE              paper size: 8x10 (inches) or 20x30cm
      --dpi N                   dots per inch for --print (default 300)
      --set NAME                instagram, story or portfolio
      --preset NAME             a print preset saved in the editor; other options change it
      --name PATTERN            file name from {name} {n} {date} {time} {camera} {lens} {iso} {focal} {aperture}
                                {shutter} {roll} {stock}
      --roll N                  the roll number for {roll}
      --meta                    write camera, lens, roll and film stock into the file
      --gps                     write the location into the file
      --no-copyright            leave out your name and copyright (Settings, Your details)
      --watermark TEXT          text in the corner
      --logo IMAGE              a logo in the corner
      --neg STOCK               convert as this film stock (see ferrotype stocks)
      --lens                    use the lens profile found for each photo
      --upright MODE            straighten: auto, level, vertical or full
ferrotype rename --name PATTERN [--roll N] [--dry-run] FILES...
                                rename photos and their edits from a pattern ({name} {n} {date}… as for export)
ferrotype rename --undo FOLDER  put back the names from the last rename in FOLDER
ferrotype import [--to DIR] [--folders {yyyy}/{date}] [--name PATTERN] [--backup DIR] [--all] [--dry-run] [CARD]
                                copy photos from a memory card (found by its DCIM folder) or any folder into
                                dated folders; photos imported before are left out unless --all
ferrotype pano [--projection auto|cylindrical|spherical|perspective] [--warp] FILES...
                                merge overlapping photos into FIRST-pano.tif; --warp fills the
                                empty edges by stretching instead of cropping them off
ferrotype hdr FILES...          merge an exposure bracket into FIRST-hdr.exr (32-bit, opens like any photo)
ferrotype hdr --auto FOLDER     find brackets (by capture time and exposure) and merge each
ferrotype stack FILES...        focus-stack photos focused at different distances into FIRST-stack.exr
ferrotype geotag --gpx TRACK.gpx [--offset HOURS] [--dry-run] FILES...
                                give photos the GPX track's position when they were taken; --offset is the
                                camera clock's time zone (+2 = UTC+2), guessed from the track when left out
ferrotype gallery [--out FOLDER] [--title TEXT] [--size PX] [--no-details] FILES...
                                a web gallery (index.html, photos, thumbnails) to upload anywhere
ferrotype contact [--out FILE] [--cols N] FILES...
                                one contact sheet image of all FILES (default contact.jpg, 6 columns)
ferrotype lens FILES...         show which lens profile each photo gets
ferrotype stocks                list film stock ids
ferrotype ai-setup              download the optional AI denoise (ONNX Runtime, RawNIND and SCUNet, about 140 MB)
ferrotype --version             show the version

FILES can be folders: every photo in them is used. ferrotype COMMAND --help shows one command.
Exit code: 0 done, 1 something failed, 2 the command line can't be used.";

/// A file or folder given on the command line. Anything else that looks like an option is a typo, caught before any
/// work is done: `--qualty 80` used to export at the default quality and report two failed "files".
fn operand(a: &str, cmd: &str) -> Result<PathBuf, Stop> {
    if a.starts_with("--") || (a.starts_with('-') && a.len() == 2 && a.as_bytes()[1].is_ascii_alphabetic()) {
        return Err(Stop::Usage(format!("unknown option {a} (see ferrotype {cmd} --help)")));
    }
    Ok(PathBuf::from(a))
}

/// The lines of USAGE about one command.
fn usage_of(cmd: &str) -> String {
    let mut out = vec![];
    let mut on = false;
    for l in USAGE.lines() {
        if !l.starts_with(' ') {
            on = l.split_whitespace().nth(1) == Some(cmd);
        }
        if on {
            out.push(l);
        }
    }
    if out.is_empty() { USAGE.to_string() } else { out.join("\n") }
}

/// `ferrotype pano` with too little after it: what is missing, and how the command goes.
fn missing(cmd: &str, what: &str) -> Stop {
    Stop::Usage(format!("ferrotype {cmd} needs {what}\n\n{}", usage_of(cmd)))
}

/// The value after an option, which mustn't be the next option.
fn value<'a>(it: &mut std::slice::Iter<'a, String>, or: &'static str) -> Result<&'a String, Stop> {
    it.next().filter(|v| !v.starts_with("--")).ok_or(Stop::from(or))
}

/// A number after an option, from `least` up.
fn number<T: std::str::FromStr + PartialOrd>(it: &mut std::slice::Iter<String>, least: T, or: &'static str) -> Result<T, Stop> {
    value(it, or)?.parse().ok().filter(|v| *v >= least).ok_or(Stop::from(or))
}

/// The photos named on the command line, those of folders included. One that isn't there stops the command before it
/// writes anything.
fn photos_named(args: &[PathBuf]) -> Result<Vec<PathBuf>, Stop> {
    let gone: Vec<String> = args.iter().filter(|f| !load::copy_of(f).unwrap_or(f.to_path_buf()).exists()).map(|f| format!("{}: no such file or folder", f.display())).collect();
    if !gone.is_empty() {
        return Err(Stop::Failed(gone.join("\n")));
    }
    let files: Vec<PathBuf> = args.iter().flat_map(|f| if f.is_dir() { photos_under(f).into_iter().map(|p| p.1).collect() } else { vec![f.clone()] }).collect();
    if files.is_empty() && !args.is_empty() {
        return Err(Stop::Failed(format!("no photos in {}", args[0].display())));
    }
    Ok(files)
}

/// `ferrotype import`: copy photos from a card into dated folders.
fn cli_import(args: &[String]) -> Result<(), Stop> {
    let mut o = import::ImportOpts::load();
    let (mut src, mut dry) = (None::<PathBuf>, false);
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--to" => o.dest = value(&mut it, "--to needs a folder")?.clone(),
            "--folders" => o.folders = value(&mut it, "--folders needs a pattern like {yyyy}/{date}")?.clone(),
            "--name" => o.name = value(&mut it, "--name needs a pattern like {date}-{n}")?.clone(),
            "--backup" => o.backup = value(&mut it, "--backup needs a folder")?.clone(),
            "--all" => o.skip_known = false,
            "--dry-run" => dry = true,
            f if src.is_some() => return Err(Stop::Usage(format!("one card or folder at a time: {f} is a second one"))),
            f => src = Some(operand(f, "import")?),
        }
    }
    let src = match src {
        Some(s) => s,
        None => import::cards().into_iter().next().ok_or_else(|| "no memory card found: name the folder to import from".to_string())?,
    };
    if o.dest.trim().is_empty() {
        return Err("--to needs a folder".into());
    }
    if !src.is_dir() {
        return Err(Stop::Failed(format!("{}: {}", src.display(), if src.exists() { "not a folder" } else { "no such folder" })));
    }
    let jobs = import::plan(&src, &o);
    let new: Vec<&import::Job> = jobs.iter().filter(|j| !(o.skip_known && j.known)).collect();
    note!("{} photos on {}, {} to import", jobs.len(), src.display(), new.len());
    if dry {
        for j in new {
            say!("{} -> {}", j.from.display(), j.to.display());
        }
        return Ok(());
    }
    if new.is_empty() {
        return Ok(());
    }
    let (done, errs) = import::run(&jobs, &o, &|i, n| if n > 0 && (i % 10 == 0 || i == n) { note!("{i}/{n}") });
    for e in &errs {
        note!("{e}");
    }
    say!("Imported {} {} into {}", done.len(), if done.len() == 1 { "file" } else { "files" }, o.dest);
    if errs.is_empty() { Ok(()) } else { Err(Stop::Failed(format!("{} files could not be copied", errs.len()))) }
}

fn cli_export(args: &[String]) -> Result<(), Stop> {
    let (mut out, mut o, mut neg, mut files) = (PathBuf::from("."), ExportOpts::default(), None::<String>, vec![]);
    let mut lens_auto = false;
    // A saved preset is the starting point, wherever it is given: options next to it change it, before or after.
    if let Some(i) = args.iter().position(|a| a == "--preset") {
        let v = args.get(i + 1).ok_or("--preset needs the name of a saved export preset")?;
        let all = ExportPreset::load_all();
        let saved = if all.is_empty() { "none are saved".to_string() } else { format!("saved: {}", all.iter().map(|x| x.name.as_str()).collect::<Vec<_>>().join(", ")) };
        let pr = all.iter().find(|x| x.name.eq_ignore_ascii_case(v)).ok_or_else(|| Stop::Usage(format!("no print preset called {v} ({saved})")))?;
        o = pr.opts();
    }
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--out" => out = value(&mut it, "--out needs a folder")?.into(),
            "--tif" => o.ext = "tif",
            "--png" => o.ext = "png",
            "--hdr" => o.hdr = true,
            "--size" => o.long_edge = number(&mut it, 1, "--size needs the long edge in pixels")?,
            "--quality" => o.quality = Some(number(&mut it, 1, "--quality needs a number from 1 to 100")?).filter(|q| *q <= 100).ok_or("--quality needs a number from 1 to 100")?,
            "--short" => o.short_edge = number(&mut it, 1, "--short needs the short edge in pixels")?,
            "--mp" => o.megapixels = number(&mut it, 0.0001, "--mp needs megapixels, for example 12")?,
            "--max-kb" => o.max_kb = number(&mut it, 1, "--max-kb needs a size in kilobytes")?,
            "--sharpen" => {
                let v = value(&mut it, "--sharpen needs screen, matte or glossy (add :low or :high)")?;
                let (kind, amt) = v.split_once(':').unwrap_or((v, "standard"));
                o.out_sharp = match kind { "screen" => 1, "matte" => 2, "glossy" => 3, _ => return Err("--sharpen is screen, matte or glossy".into()) };
                o.out_sharp_amt = match amt { "low" => 0, "standard" => 1, "high" => 2, _ => return Err("--sharpen takes :low or :high after the kind".into()) };
            }
            "--preset" => {
                it.next(); // applied first, above
            }
            "--no-copyright" => o.copyright = false,
            "--neg" => neg = Some(value(&mut it, "--neg needs a stock id")?.clone()),
            "--lens" => lens_auto = true,
            "--space" => {
                let v = value(&mut it, "--space needs srgb, p3, adobe or prophoto")?;
                o.space = colour::Space::parse(v).ok_or("--space is srgb, p3, adobe or prophoto")?;
            }
            "--upright" => {
                let v = value(&mut it, "--upright needs auto, level, vertical or full")?;
                o.upright = Some(upright::Mode::parse(v).ok_or("--upright is auto, level, vertical or full")?);
            }
            "--name" => o.name = value(&mut it, "--name needs a pattern like \"{roll}-{n}\"")?.clone(),
            "--roll" => o.roll = value(&mut it, "--roll needs a roll number")?.clone(),
            "--meta" => o.meta = true,
            "--gps" => o.gps = true,
            "--watermark" => o.wm_text = value(&mut it, "--watermark needs text")?.clone(),
            "--logo" => o.wm_logo = value(&mut it, "--logo needs an image file")?.clone(),
            "--print" => {
                let v = value(&mut it, "--print needs a paper size like 8x10 (inches) or 20x30cm")?;
                let cm = v.ends_with("cm");
                let (a, b) = v.trim_end_matches("cm").trim_end_matches("in").split_once('x').ok_or("--print size looks like 8x10 or 20x30cm")?;
                let side = |v: &str| v.trim().parse::<f32>().ok().filter(|v| v.is_finite() && *v > 0.0).ok_or("--print size looks like 8x10 or 20x30cm");
                let (a, b) = (side(a)?, side(b)?);
                let k = if cm { 1.0 / 2.54 } else { 1.0 };
                o.print = [a.min(b) * k, a.max(b) * k, o.print[2]];
            }
            "--dpi" => o.print[2] = it.next().and_then(|v| v.parse().ok()).filter(|d: &f32| (1.0..=4800.0).contains(d)).ok_or("--dpi needs a number from 1 to 4800")?,
            "--set" => {
                let v = value(&mut it, "--set needs instagram, story or portfolio")?;
                let (_, canvas, long, q) = output::SETS.iter().find(|s| s.0.eq_ignore_ascii_case(v)).ok_or("--set is instagram, story or portfolio")?;
                (o.canvas, o.long_edge, o.quality, o.ext) = (*canvas, *long, *q, "jpg");
            }
            f => files.push(operand(f, "export")?),
        }
    }
    if files.is_empty() {
        return Err(missing("export", "photos to print"));
    }
    if o.hdr && o.ext != "jpg" {
        return Err("--hdr makes a JPEG: leave out --tif or --png".into());
    }
    if o.print[0] > 0.0 && o.canvas[0] > 0 {
        return Err("--print and --set both give the size: choose one".into());
    }
    output::check_logo(&o.wm_logo)?;
    // Folders: every photo inside, into the same tree under --out (named after the folder).
    let jobs: Vec<(PathBuf, PathBuf)> = files.iter().flat_map(|f| {
        if f.is_dir() {
            let top = PathBuf::from(f.file_name().unwrap_or_default());
            // Like Print in the Library: frames marked rejected stay out of a folder's export.
            photos_under(f).into_iter().filter(|(_, p)| read_params(p).is_none_or(|q| q.flag >= 0)).map(|(rel, p)| (out.join(&top).join(rel), p)).collect()
        } else {
            vec![(out.clone(), f.clone())]
        }
    }).collect();
    if let Some(s) = &neg
        && !negative::STOCKS.iter().any(|st| st.id == s)
    {
        return Err(Stop::Usage(format!("unknown film stock {s} (ferrotype stocks lists them)")));
    }
    if jobs.is_empty() {
        return Err(Stop::Failed(format!("no photos to print in {}", files[0].display())));
    }
    let mut failed = 0;
    // A folder that can't be made stops the export there, as it always did.
    let mut stopped: Option<String> = None;
    let files: Vec<PathBuf> = jobs.iter().map(|j| j.1.clone()).collect();
    // The lens of each photo, looked up when its turn comes (the next photo is read while this one is exported).
    let lens_of = |n: usize| if lens_auto { lens::detect(&files[n]) } else { None };
    export_sources(&files, |n, p| {
        if let Some(s) = &neg {
            p.neg.enabled = true;
            p.neg.stock = s.clone();
        }
        if p.lens.is_empty()
            && let Some((l, focal, fnum, crop)) = lens_of(n)
        {
            (p.lens, p.lens_focal, p.lens_f, p.lens_crop) = (l, focal, fnum, crop);
        }
    }, |n, f, src| {
        if stopped.is_some() {
            return;
        }
        let out = &jobs[n].0;
        if let Err(e) = std::fs::create_dir_all(out) {
            stopped = Some(format!("{}: {}", out.display(), saver::why(&e)));
            return;
        }
        if lens_auto && lens_of(n).is_none() {
            note!("{}: no lens profile found", f.display());
        }
        match src.and_then(|src| export_prepared(f, &src, out, &o, n + 1)) {
            Ok(o) => {
                say!("{} -> {}", f.display(), o.display());
                if load::cut_short(f) {
                    note!("{}: this file is cut short, so part of the picture is missing", f.display());
                }
            }
            Err(e) => {
                failed += 1;
                note!("{}: {e}", f.display());
            }
        }
    });
    if let Some(e) = stopped {
        return Err(Stop::Failed(e));
    }
    if failed > 0 { Err(Stop::Failed(format!("{failed} of {} could not be printed", files.len()))) } else { Ok(()) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn jpeg_size_limit_lowers_quality_until_it_fits() {
        // Noise compresses badly, so quality has to come down to meet a tight limit.
        let mut n = 1u32;
        let img = image::RgbImage::from_fn(256, 256, |_, _| { n = n.wrapping_mul(1_103_515_245).wrapping_add(12_345); image::Rgb([(n >> 16) as u8, (n >> 8) as u8, n as u8]) });
        let e = output::Embed::default();
        let full = encode_jpeg(&img, 95, &e).unwrap().len();
        let limit = (full / 3 / 1000) as u32;
        let small = jpeg_within(&img, 95, limit, &e).unwrap();
        assert!(small.len() <= limit as usize * 1000, "{} > {} KB", small.len(), limit);
        assert!(small.len() > limit as usize * 1000 / 2, "not far below the limit either: {}", small.len());
        // A limit already met keeps the asked-for quality.
        assert_eq!(jpeg_within(&img, 95, (full / 1000 + 10) as u32, &e).unwrap().len(), full);
    }

    #[test]
    fn short_edge_and_megapixels_size_the_export() {
        let full = Rgb32FImage::new(600, 400);
        let p = Params { sh_amt: 0.0, ..Default::default() };
        let by_short = render_export(&full, &p, &ExportOpts { short_edge: 200, ..Default::default() });
        assert_eq!(by_short.dimensions(), (300, 200));
        let by_mp = render_export(&full, &p, &ExportOpts { megapixels: 0.06, ..Default::default() });
        assert_eq!(by_mp.dimensions(), (300, 200));
    }

    #[test]
    fn keywords_need_details_on_not_just_copyright() {
        let p = Params { keywords: vec!["grandma".into()], title: "Harbour".into(), ..Default::default() };
        let src = Path::new("/nowhere/IMG_1.jpg");
        let off = export_embed(&p, &ExportOpts { meta: false, copyright: true, ..Default::default() }, src);
        assert!(off.xmp.contains("Harbour"), "the title rides on the copyright switch");
        assert!(!off.xmp.contains("grandma"), "keywords stay out with Details off");
        let on = export_embed(&p, &ExportOpts { meta: true, copyright: true, ..Default::default() }, src);
        assert!(on.xmp.contains("grandma"));
    }

    #[test]
    fn a_damaged_settings_file_is_kept_not_replaced() {
        let dir = std::env::temp_dir().join(format!("ferrotype-damaged-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("export-presets.json");
        std::fs::write(&f, "[{\"name\": \"Lab prints\", oops").unwrap();
        keep_if_damaged::<Vec<ExportPreset>>(&f).unwrap();
        assert!(!f.exists());
        assert!(dir.join("export-presets.json.damaged").is_file());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn export_presets_keep_their_file_type() {
        let o = ExportOpts { ext: "tif", long_edge: 2048, out_sharp: 2, ..Default::default() };
        let pr = ExportPreset::of("  Lab prints ", &o);
        let back: ExportPreset = serde_json::from_str(&serde_json::to_string(&pr).unwrap()).unwrap();
        assert_eq!(back.name, "Lab prints");
        assert!(back.opts() == o, "same settings, TIFF included");
    }

    #[test]
    fn export_never_overwrites() {
        let dir = std::env::temp_dir().join(format!("ferrotype-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let original = dir.join("IMG_1.jpg");
        std::fs::write(&original, b"camera jpeg").unwrap();
        // A RAW+JPEG pair exported into its own folder: the RAW's export must not replace the camera JPEG.
        let a = claim_output(&dir, "IMG_1", "jpg").unwrap();
        let b = claim_output(&dir, "IMG_1", "jpg").unwrap();
        assert_eq!(std::fs::read(&original).unwrap(), b"camera jpeg");
        assert_eq!((a.file_name().unwrap(), b.file_name().unwrap()), ("IMG_1-2.jpg".as_ref(), "IMG_1-3.jpg".as_ref()));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn damaged_sidecar_is_kept_not_overwritten() {
        let dir = std::env::temp_dir().join(format!("ferrotype-dmg-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let photo = dir.join("b.NEF");
        std::fs::write(sidecar(&photo), "{ \"exposure\": 1.5, oops").unwrap();
        assert!(sidecar_damaged(&photo) && read_params(&photo).is_none());
        // Printing it must fail rather than quietly print the frame unedited.
        assert!(export_file(&photo, &dir, &ExportOpts::default(), 1, |_| {}).unwrap_err().contains("damaged"));
        write_params(&photo, &Params::default()).unwrap();
        let kept = std::fs::read_to_string(dir.join("b.NEF.ferrotype.json.damaged")).unwrap();
        assert!(kept.contains("oops") && !sidecar_damaged(&photo));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn unreadable_sidecars_and_xmps_are_never_written_over() {
        let dir = std::env::temp_dir().join(format!("ferrotype-utf8-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let photo = dir.join("c.NEF");
        // One stray byte: damaged, kept, not taken for "no edits".
        std::fs::write(sidecar(&photo), b"{\"exposure\": 1.5, \"title\": \"\xff\"}").unwrap();
        assert!(sidecar_damaged(&photo) && read_params(&photo).is_none());
        // Lightroom's XMP with a Latin-1 keyword: its develop settings must survive a rating.
        let lr = b"<x:xmpmeta><rdf:RDF><rdf:Description crs:Exposure2012=\"+0.50\" xmp:Rating=\"2\"><dc:subject><rdf:Bag><rdf:li>caf\xe9</rdf:li></rdf:Bag></dc:subject></rdf:Description></rdf:RDF></x:xmpmeta>";
        std::fs::write(photo.with_extension("xmp"), lr).unwrap();
        write_params(&photo, &Params { rating: 4, ..Default::default() }).unwrap();
        assert_eq!(std::fs::read(photo.with_extension("xmp")).unwrap(), lr.to_vec());
        assert!(dir.join("c.NEF.ferrotype.json.damaged").is_file());
        // A second damaged file doesn't replace the first copy.
        std::fs::write(sidecar(&photo), "oops").unwrap();
        write_params(&photo, &Params::default()).unwrap();
        assert!(dir.join("c.NEF.ferrotype.json.damaged-2").is_file());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn settings_from_files_are_kept_in_range() {
        let x = r#"<x:xmpmeta><rdf:Description crs:SharpenRadius="1e9" crs:ColorNoiseReduction="1000000000" crs:Exposure2012="NaN" crs:Sharpness="40"/></x:xmpmeta>"#;
        let (_, p) = xmp::parse(x);
        assert!(p.sh_rad <= 3.0 && p.nr_col <= 100.0 && p.exposure.is_finite());
        // And they render (a tiny frame; this asked for a 24 GB blur and aborted).
        let img = Rgb32FImage::from_pixel(64, 48, image::Rgb([0.3, 0.3, 0.3]));
        let mut q = Params { sh_rad: -1e9, nr_lum: 1e30, nr_col: f32::INFINITY, border: develop::Border { aspect: 1e-9, width: 1e9, ..Default::default() }, ..Default::default() };
        q.sanitize();
        let out = develop::add_border(develop::render(&img, &q, 1.0), &q.border);
        assert!(out.width() < 1000 && out.height() < 1000);
    }

    #[test]
    fn rendered_files_start_without_capture_sharpening() {
        assert_eq!(Params::for_file(Path::new("a.jpg")).sh_amt, 0.0);
        assert_eq!(Params::for_file(Path::new("a.tif")).nr_col, 0.0);
        assert_eq!(Params::for_file(Path::new("a.NEF")).sh_amt, Params::default().sh_amt);
        // Neither start counts as an edit.
        assert!(!Params::for_file(Path::new("a.jpg")).is_edited() && !Params::default().is_edited());
    }

    #[test]
    fn contact_pages_never_replace_a_file() {
        let dir = std::env::temp_dir().join(format!("ferrotype-pages-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("roll-p2.jpg"), "keep").unwrap();
        // One column, 10 rows a page: 11 frames make two pages.
        let files: Vec<PathBuf> = (0..11).map(|i| dir.join(format!("missing{i}.jpg"))).collect();
        let written = save_contact_sheets(&files, 1, &dir.join("roll.jpg")).unwrap();
        assert_eq!(written, vec![dir.join("roll-p1.jpg"), dir.join("roll-p2-2.jpg")]);
        assert_eq!(std::fs::read_to_string(dir.join("roll-p2.jpg")).unwrap(), "keep");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn command_line_typos_are_caught() {
        assert!(matches!(operand("--qualty", "export"), Err(Stop::Usage(e)) if e.contains("unknown option --qualty")));
        assert!(operand("-q", "export").is_err());
        assert_eq!(operand("IMG_1.NEF", "export").unwrap(), PathBuf::from("IMG_1.NEF"));
        assert!(usage_of("contact").starts_with("ferrotype contact") && !usage_of("contact").contains("ferrotype export"));
    }

    #[test]
    fn a_contact_sheet_never_replaces_a_photo() {
        let dir = std::env::temp_dir().join(format!("ferrotype-sheet-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for n in ["a.png", "b.png"] {
            image::RgbImage::from_pixel(8, 8, image::Rgb([90; 3])).save(dir.join(n)).unwrap();
        }
        let sheet = |out: &str| cli_contact(&["--out".into(), dir.join(out).display().to_string(), dir.join("a.png").display().to_string()]);
        let photo = std::fs::read(dir.join("a.png")).unwrap();
        assert!(matches!(sheet("a.png"), Err(Stop::Failed(e)) if e.contains("one of your photos")));
        // Not on this sheet, but it has edits: a photo all the same.
        write_params(&dir.join("b.png"), &Params { rating: 4, ..Default::default() }).unwrap();
        assert!(sheet("b.png").is_err());
        assert_eq!(std::fs::read(dir.join("a.png")).unwrap(), photo);
        assert_eq!(std::fs::read(dir.join("b.png")).unwrap(), photo);
        std::fs::write(dir.join("sheet.jpg"), "last time's").unwrap();
        assert!(sheet("sheet.jpg").is_ok());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn rejecting_the_jpeg_of_a_pair_leaves_the_raw_alone() {
        let dir = std::env::temp_dir().join(format!("ferrotype-pair-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (raw, jpg) = (dir.join("P.NEF"), dir.join("P.JPG"));
        std::fs::write(&raw, "photo").unwrap();
        std::fs::write(&jpg, "photo").unwrap();
        write_params(&raw, &Params { rating: 4, ..Default::default() }).unwrap();
        write_params(&jpg, &Params { flag: -1, ..Default::default() }).unwrap();
        let back = read_params(&raw).unwrap();
        assert_eq!((back.rating, back.flag), (4, 0));
        assert_eq!(xmp::Meta::read(&std::fs::read_to_string(dir.join("P.xmp")).unwrap()).rating, 4);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn rejects_never_replace_a_file_already_in_rejects() {
        let dir = std::env::temp_dir().join(format!("ferrotype-rej-{}", std::process::id()));
        let dest = dir.join("_rejects");
        std::fs::create_dir_all(&dest).unwrap();
        std::fs::write(dest.join("D.NEF"), "first card").unwrap();
        std::fs::write(dest.join("D.NEF.ferrotype.json"), "{}").unwrap();
        let photo = dir.join("D.NEF");
        std::fs::write(&photo, "second card").unwrap();
        write_params(&photo, &Params { flag: -1, ..Default::default() }).unwrap();
        assert_eq!(move_to_rejects(&dest, &[photo.clone()]).unwrap(), 1);
        assert_eq!(std::fs::read_to_string(dest.join("D.NEF")).unwrap(), "first card");
        assert_eq!(std::fs::read_to_string(dest.join("D-2.NEF")).unwrap(), "second card");
        assert!(dest.join("D-2.NEF.ferrotype.json").exists() && dest.join("D-2.xmp").exists() && !photo.exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn rejects_take_their_copies_and_leave_lone_copies_visible() {
        let dir = std::env::temp_dir().join(format!("ferrotype-rejc-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let dest = dir.join("_rejects");
        std::fs::create_dir_all(&dest).unwrap();
        std::fs::write(dest.join("s.tif"), "older s.tif").unwrap();
        for f in ["s.tif", "keep.tif"] {
            std::fs::write(dir.join(f), f).unwrap();
        }
        for c in ["s.tif.copy2", "s.tif.copy3", "keep.tif.copy2"] {
            write_params(&dir.join(c), &Params { flag: -1, ..Default::default() }).unwrap();
        }
        // The scan and one of its frames are rejected; a frame of another scan is rejected on its own.
        let rejects = [dir.join("s.tif"), dir.join("s.tif.copy2"), dir.join("keep.tif.copy2")];
        assert_eq!(move_to_rejects(&dest, &rejects).unwrap(), 1);
        // Both of the scan's frames went with it, under its new name; the lone copy stayed next to its photo.
        let in_rejects: Vec<PathBuf> = photos_in(&std::fs::read_dir(&dest).unwrap().flatten().map(|e| e.path()).collect::<Vec<_>>());
        assert_eq!(in_rejects, ["s-2.tif", "s-2.tif.copy2", "s-2.tif.copy3", "s.tif"].map(|n| dest.join(n)));
        let left: Vec<PathBuf> = photos_in(&std::fs::read_dir(&dir).unwrap().flatten().map(|e| e.path()).collect::<Vec<_>>());
        assert_eq!(left, [dir.join("keep.tif"), dir.join("keep.tif.copy2")]);
        // A folder export of the tree sees the frames too.
        assert_eq!(photos_under(&dir).len(), 2);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn rejects_never_give_two_copies_one_name() {
        let dir = std::env::temp_dir().join(format!("ferrotype-rejn-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let dest = dir.join("_rejects");
        std::fs::create_dir_all(&dest).unwrap();
        // A frame left behind when its photo was dragged back out of _rejects by hand.
        std::fs::write(sidecar(&dest.join("a.tif.copy2")), r#"{"rating": 1}"#).unwrap();
        std::fs::write(dir.join("a.tif"), "a").unwrap();
        for k in [2, 3] {
            write_params(&dir.join(format!("a.tif.copy{k}")), &Params { rating: k, ..Default::default() }).unwrap();
        }
        assert_eq!(move_to_rejects(&dest, &[dir.join("a.tif")]).unwrap(), 1);
        let mut ratings: Vec<u8> = (2..=4).filter_map(|k| read_params(&dest.join(format!("a.tif.copy{k}"))).map(|p| p.rating)).collect();
        ratings.sort();
        assert_eq!(ratings, [1, 2, 3], "every frame's edits survive");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn sidecar_round_trip() {
        let dir = std::env::temp_dir().join(format!("ferrotype-sc-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let photo = dir.join("a.NEF");
        std::fs::write(&photo, "photo").unwrap();
        let p = Params { exposure: 1.25, ..Default::default() };
        write_params(&photo, &p).unwrap();
        assert!(read_params(&photo) == Some(p));
        // Edits saved before the camera curve keep the flat look they were made on; new ones get the curve.
        std::fs::write(sidecar(&photo), r#"{"exposure":1.25}"#).unwrap();
        let old = read_params(&photo).unwrap();
        assert!(old.process == 1 && !wants_cam_curve(&old));
        assert!(wants_cam_curve(&Params::default()));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}

fn cli_hdr(args: &[String]) -> Result<(), Stop> {
    let auto = args.iter().any(|a| a == "--auto");
    let given: Vec<PathBuf> = args.iter().filter(|a| *a != "--auto").map(|a| operand(a, "hdr")).collect::<Result<_, _>>()?;
    if given.is_empty() {
        return Err(missing("hdr", "the photos of a bracket"));
    }
    if !auto && let Some(d) = given.iter().find(|f| f.is_dir()) {
        return Err(Stop::Usage(format!("{} is a folder: ferrotype hdr --auto finds the brackets in it", d.display())));
    }
    let files = photos_named(&given)?;
    let groups = if auto {
        let g = hdrmerge::brackets(&files);
        say!("Found {} bracket{}", g.len(), if g.len() == 1 { "" } else { "s" });
        g
    } else {
        vec![files]
    };
    let mut failed = 0;
    for g in &groups {
        let names = g.iter().map(|f| f.display().to_string()).collect::<Vec<_>>().join(" + ");
        match hdrmerge::merge_files(g, &|s| note!("{s}…")) {
            Ok(out) => say!("{names} -> {}", out.display()),
            Err(e) if groups.len() == 1 => return Err(e.into()),
            // One bad bracket doesn't stop the rest.
            Err(e) => {
                failed += 1;
                note!("{names}: {e}");
            }
        }
    }
    if failed > 0 { Err(Stop::Failed(format!("{failed} of {} brackets could not be merged", groups.len()))) } else { Ok(()) }
}

fn cli_geotag(args: &[String]) -> Result<(), Stop> {
    let (mut gpx, mut offset, mut dry, mut files) = (None::<PathBuf>, None::<i32>, false, vec![]);
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--gpx" => gpx = Some(value(&mut it, "--gpx needs a track file")?.into()),
            "--offset" => {
                let hours = it.next().and_then(|v| v.parse::<f32>().ok()).filter(|h| (-14.0..=14.0).contains(h));
                offset = Some((hours.ok_or("--offset needs hours, like +2 or -5.5")? * 60.0).round() as i32);
            }
            "--dry-run" => dry = true,
            f => files.push(operand(f, "geotag")?),
        }
    }
    let gpx = gpx.ok_or_else(|| missing("geotag", "--gpx and a track file"))?;
    if files.is_empty() {
        return Err(missing("geotag", "photos"));
    }
    let files = photos_named(&files)?;
    let track = geotag::read_gpx(&gpx)?;
    let times: Vec<(PathBuf, Option<i64>)> = files.iter().map(|f| (f.clone(), lens::shot(f).and_then(|s| geotag::camera_seconds(&s.taken)))).collect();
    let minutes = offset.unwrap_or_else(|| geotag::guess_offset(&track, &times.iter().filter_map(|t| t.1).collect::<Vec<_>>()));
    say!("Camera clock at UTC{}{}:{:02}", if minutes < 0 { "-" } else { "+" }, minutes.abs() / 60, minutes.abs() % 60);
    let (mut n, mut failed) = (0, 0);
    for (f, t) in times {
        let at = t.and_then(|t| geotag::locate(&track, t - minutes as i64 * 60));
        match at {
            Some(g) => {
                if !dry {
                    // The photo would start without its edits, and be saved that way.
                    if sidecar_damaged(&f) {
                        failed += 1;
                        note!("{}: its edits file is damaged, so nothing was saved to it", f.display());
                        continue;
                    }
                    let mut p = params_for(&f);
                    p.gps = Some(g.into());
                    if let Err(e) = write_params(&f, &p) {
                        failed += 1;
                        note!("{}: {}", f.display(), saver::why(&e));
                        continue;
                    }
                }
                n += 1;
                say!("{}  {}", f.display(), geotag::describe(&g));
            }
            None => say!("{}  ({})", f.display(), if t.is_none() { "no capture time" } else { "not on the track" }),
        }
    }
    say!("{n} of {} photos placed{}", files.len(), if dry { " (dry run, nothing saved)" } else { "" });
    if failed > 0 { Err(Stop::Failed(format!("{failed} could not be saved"))) } else { Ok(()) }
}

fn cli_gallery(args: &[String]) -> Result<(), Stop> {
    let (mut out, mut o, mut files) = (None::<PathBuf>, gallery::Options::default(), vec![]);
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--out" => out = Some(value(&mut it, "--out needs a folder")?.into()),
            "--title" => o.title = value(&mut it, "--title needs a title")?.clone(),
            "--size" => o.size = number(&mut it, 1, "--size needs the long edge in pixels")?,
            "--no-details" => o.details = false,
            f => files.push(operand(f, "gallery")?),
        }
    }
    if files.is_empty() {
        return Err(missing("gallery", "photos"));
    }
    let mut files = photos_named(&files)?;
    load::sort_photos(&mut files);
    let dir = match out {
        Some(d) => {
            std::fs::create_dir_all(&d).map_err(|e| format!("{}: {}", d.display(), saver::why(&e)))?;
            if d.join("index.html").exists() {
                return Err(Stop::Failed(format!("{} already has a gallery: choose another folder", d.display())));
            }
            d
        }
        None => gallery::new_folder(Path::new("."), &o.title)?,
    };
    let (page, left_out) = gallery::make(&files, &dir, &o, &|n, t| note!("{n}/{t}"))?;
    say!("{}", page.display());
    for e in &left_out {
        note!("{e}");
    }
    if left_out.is_empty() { Ok(()) } else { Err(Stop::Failed(format!("{} of {} photos could not be read and are not in the gallery", left_out.len(), files.len()))) }
}

fn cli_stack(args: &[String]) -> Result<(), Stop> {
    let files: Vec<PathBuf> = args.iter().map(|a| operand(a, "stack")).collect::<Result<_, _>>()?;
    let mut files = photos_named(&files)?;
    if files.len() < 2 {
        return Err(missing("stack", "two photos or more"));
    }
    load::sort_photos(&mut files);
    let out = focus::stack_files(&files, &|s| note!("{s}…"))?;
    say!("{} photos -> {}", files.len(), out.display());
    Ok(())
}

fn cli_rename(args: &[String]) -> Result<(), Stop> {
    let (mut pattern, mut roll, mut dry, mut files) = (String::new(), String::new(), false, vec![]);
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--name" => pattern = value(&mut it, "--name needs a pattern like \"{date}-{n}\"")?.clone(),
            "--roll" => roll = value(&mut it, "--roll needs a roll number")?.clone(),
            "--dry-run" => dry = true,
            "--undo" => {
                let dir = value(&mut it, "--undo needs the folder")?;
                let n = rename::undo(Path::new(dir))?.len();
                say!("Put back {n} names");
                return Ok(());
            }
            f => files.push(operand(f, "rename")?),
        }
    }
    if files.is_empty() {
        return Err(missing("rename", "photos"));
    }
    if pattern.trim().is_empty() {
        return Err(missing("rename", "--name and a pattern"));
    }
    let files = photos_named(&files)?;
    let plan = rename::plan(&files, &pattern, &roll);
    for (a, b) in &plan {
        say!("{} -> {}", a.display(), b.file_name().unwrap_or_default().to_string_lossy());
    }
    if !dry {
        let n = rename::apply(&plan)?;
        say!("Renamed {n} files{}", if n > 0 { " (undo with: ferrotype rename --undo FOLDER)" } else { "" });
    }
    Ok(())
}

fn cli_pano(args: &[String]) -> Result<(), Stop> {
    let (mut proj, mut files, mut warp) = (pano::Projection::Auto, vec![], false);
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--warp" => warp = true,
            "--projection" => proj = it.next().and_then(|v| pano::Projection::parse(v)).ok_or("--projection is auto, cylindrical, spherical or perspective")?,
            f => files.push(operand(f, "pano")?),
        }
    }
    let files = photos_named(&files)?;
    if files.len() < 2 {
        return Err(missing("pano", "two photos or more"));
    }
    let out = make_pano(&files, proj, warp, &|m| note!("{m}…"))?;
    say!("{}", out.display());
    Ok(())
}

fn cli_contact(args: &[String]) -> Result<(), Stop> {
    let (mut out, mut cols, mut files) = (None::<PathBuf>, 6, vec![]);
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--out" => {
                let o = PathBuf::from(value(&mut it, "--out needs a file name")?);
                let ext = o.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
                out = Some(o).filter(|_| ["jpg", "jpeg", "png", "tif", "tiff"].contains(&ext.as_str()));
                if out.is_none() {
                    return Err("--out needs a file name that ends in .jpg, .png or .tif".into());
                }
            }
            "--cols" => cols = number(&mut it, 1, "--cols needs a number")?,
            f => files.push(operand(f, "contact")?),
        }
    }
    if files.is_empty() {
        return Err(missing("contact", "photos"));
    }
    let files = photos_named(&files)?;
    // An --out you name is yours to replace, unless it is a photo; the default never replaces an earlier sheet
    // (contact-2.jpg…).
    let (out, new) = match out {
        Some(o) => {
            if let Ok(real) = o.canonicalize()
                && (sidecar(&o).exists() || files.iter().any(|f| load::copy_of(f).as_ref().unwrap_or(f).canonicalize().is_ok_and(|f| f == real)))
            {
                return Err(format!("{} is one of your photos: choose another name for the sheet", o.display()).into());
            }
            if let Some(d) = o.parent().filter(|d| !d.as_os_str().is_empty()) {
                std::fs::create_dir_all(d).map_err(|e| format!("{}: {}", d.display(), saver::why(&e)))?;
            }
            (o, false)
        }
        None => (claim_output(Path::new("."), "contact", "jpg")?, true),
    };
    let written = save_contact_sheets(&files, cols, &out).inspect_err(|_| if new {
        let _ = std::fs::remove_file(&out); // the empty name claimed above
    })?;
    for p in written {
        say!("{}", p.display());
    }
    Ok(())
}

fn cli_lens(args: &[String]) -> Result<(), Stop> {
    let files: Vec<PathBuf> = args.iter().map(|a| operand(a, "lens")).collect::<Result<_, _>>()?;
    if files.is_empty() {
        return Err(missing("lens", "photos"));
    }
    for f in photos_named(&files)? {
        let Some(shot) = lens::shot(&f).filter(|s| !s.model.is_empty() || !s.lens.is_empty()) else {
            say!("{}: no camera details", f.display());
            continue;
        };
        let found = lens::find(&shot).map(|l| l.name()).unwrap_or_else(|| "no profile".into());
        say!("{}: {} {} / {} {:.0} mm f/{:.1} -> {found}", f.display(), shot.make, shot.model, shot.lens, shot.focal, shot.fnum);
    }
    Ok(())
}

fn main() {
    cpu::start_workers();
    let args: Vec<String> = std::env::args_os().skip(1).map(|a| a.to_string_lossy().into_owned()).collect();
    const COMMANDS: [&str; 12] = ["export", "contact", "pano", "import", "rename", "hdr", "stack", "geotag", "gallery", "lens", "stocks", "ai-setup"];
    // `ferrotype export --help`: that command's part of the help, and nothing done (contact used to write a sheet
    // captioned "--help", gallery to make an empty folder).
    if let Some(cmd) = args.first().filter(|c| COMMANDS.contains(&c.as_str()))
        && args[1..].iter().any(|a| a == "-h" || a == "--help")
    {
        say!("{}", usage_of(cmd));
        return;
    }
    let rest = args.get(1..).unwrap_or_default();
    let nothing_after = |cmd: &str| rest.first().map_or(Ok(()), |a| Err(Stop::Usage(format!("ferrotype {cmd} takes nothing after it, but got {a}"))));
    let window = |path: Option<PathBuf>| app::run(path).map_err(|e| Stop::Failed(e.to_string()));
    let result = match args.first().map(String::as_str) {
        Some("export") => cli_export(rest),
        Some("contact") => cli_contact(rest),
        Some("pano") => cli_pano(rest),
        Some("import") => cli_import(rest),
        Some("rename") => cli_rename(rest),
        Some("hdr") => cli_hdr(rest),
        Some("stack") => cli_stack(rest),
        Some("geotag") => cli_geotag(rest),
        Some("gallery") => cli_gallery(rest),
        Some("lens") => cli_lens(rest),
        Some("stocks") => nothing_after("stocks").map(|()| {
            // "Generic C-41", not "Generic Generic C-41".
            negative::STOCKS.iter().for_each(|s| if s.name.starts_with(s.brand) { say!("{:<16} {}", s.id, s.name) } else { say!("{:<16} {} {}", s.id, s.brand, s.name) });
        }),
        Some("ai-setup") => nothing_after("ai-setup").and_then(|()| {
            denoise::install(&|f, what| eprint!("\rDownloading {what}… {:.0}%   ", f * 100.0))?;
            note!("\nAI denoise installed in {}", denoise::dir().unwrap_or_default().display());
            Ok(())
        }),
        Some("-h" | "--help") => {
            say!("{USAGE}");
            Ok(())
        }
        Some("-V" | "--version") => {
            say!("ferrotype {}", env!("CARGO_PKG_VERSION"));
            Ok(())
        }
        // A typo (`ferrotype exprot`) or a missing file says so instead of opening an empty window.
        // (Old macOS launches pass a process serial number, -psn_…: that opens the editor as usual.)
        Some(other) if other.starts_with("-psn_") => window(None),
        // The name itself, not the readable form of it: that differs when it isn't text (an old Latin-1 folder).
        Some(other) => match std::env::args_os().nth(1).map(PathBuf::from).filter(|p| p.exists()) {
            Some(p) => window(Some(p)),
            None if other.starts_with('-') => Err(Stop::Usage(format!("unknown option {other} (see ferrotype --help)"))),
            None => Err(Stop::Usage(format!("{other}: no such file, folder or command (see ferrotype --help)"))),
        },
        None => window(None),
    };
    let (code, text) = match result {
        Ok(()) => return,
        Err(Stop::Usage(e)) => (2, e),
        Err(Stop::Failed(e)) => (1, e),
    };
    note!("{text}");
    std::process::exit(code);
}

#[cfg(test)]
mod save_tests {
    use super::*;

    fn dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("ferrotype-save-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn stars_given_in_lightroom_are_taken_and_ours_reach_it() {
        let d = dir("xmp");
        let (raw, xmp) = (d.join("A.NEF"), d.join("A.xmp"));
        let stars = |n: u8| format!(r#"<x:xmpmeta xmlns:x="adobe:ns:meta/"><rdf:RDF xmlns:rdf="r"><rdf:Description xmlns:xmp="http://ns.adobe.com/xap/1.0/" xmlns:crs="c" xmp:Rating="{n}" crs:Exposure2012="+1.00"/></rdf:RDF></x:xmpmeta>"#);
        std::fs::write(&raw, "photo").unwrap();
        std::fs::write(&xmp, stars(2)).unwrap();
        let mut p = read_params(&raw).unwrap();
        assert_eq!((p.rating, p.exposure), (2, 1.0));
        p.contrast = 10.0;
        write_params(&raw, &p).unwrap();
        // Lightroom makes it 5 while the photo is open here; the next edit here must not put the 2 back.
        std::fs::write(&xmp, stars(5)).unwrap();
        p.contrast = 20.0;
        write_params(&raw, &p).unwrap();
        assert_eq!(std::fs::read_to_string(&xmp).unwrap(), stars(5));
        let mut p = read_params(&raw).unwrap();
        assert_eq!((p.rating, p.contrast), (5, 20.0));
        // Ours next.
        p.rating = 1;
        write_params(&raw, &p).unwrap();
        assert_eq!((xmp::Meta::read(&std::fs::read_to_string(&xmp).unwrap()).rating, read_params(&raw).unwrap().rating), (1, 1));
        // A JPEG has no XMP beside it, and none is noted.
        std::fs::write(d.join("B.jpg"), "photo").unwrap();
        write_params(&d.join("B.jpg"), &p).unwrap();
        assert!(!std::fs::read_to_string(sidecar(&d.join("B.jpg"))).unwrap().contains("xmp_seen"));
        std::fs::remove_dir_all(&d).unwrap();
    }

    /// The start of a RAW: a TIFF directory with only the camera's orientation in it.
    fn raw_held(o: u16) -> Vec<u8> {
        let mut b = b"II*\0\x08\0\0\0\x01\0\x12\x01\x03\0\x01\0\0\0".to_vec();
        b.extend(o.to_le_bytes());
        b.extend([0; 12]);
        b
    }

    #[test]
    fn edits_from_before_raws_opened_upright_keep_their_picture() {
        let d = dir("upright");
        let raw = |name: &str, o: u16, edits: &str| {
            let f = d.join(name);
            std::fs::write(&f, raw_held(o)).unwrap();
            std::fs::write(sidecar(&f), edits).unwrap();
            f
        };
        let turns = |f: &Path| read_params(f).unwrap().rot90;
        // Turned by hand to stand upright, as the camera was held: nothing is left to do.
        let f = raw("a.NEF", 6, r#"{"exposure": 0.5, "rot90": 1, "process": 2, "snapshots": [{"name": "lying", "params": {"contrast": 9.0}}]}"#);
        let p = read_params(&f).unwrap();
        assert_eq!((p.rot90, p.snapshots[0].params.rot90), (0, 3));
        // Saved again and read again, by this version's rules.
        write_params(&f, &p).unwrap();
        assert!(std::fs::read_to_string(sidecar(&f)).unwrap().contains("raw_upright") && read_params(&f).unwrap() == p);
        // Edited but left lying: it stays so. Only rated: upright.
        assert_eq!(turns(&raw("b.NEF", 8, r#"{"exposure": 0.5, "process": 2}"#)), 1);
        assert_eq!(turns(&raw("c.NEF", 8, r#"{"rating": 4, "keywords": ["x"], "process": 2}"#)), 0);
        // A DNG always opened upright, and a RAW held level doesn't need the note.
        assert_eq!(turns(&raw("d.dng", 6, r#"{"exposure": 0.5, "rot90": 1, "process": 2}"#)), 1);
        let f = raw("e.NEF", 1, r#"{"exposure": 0.5, "rot90": 1, "process": 2}"#);
        write_params(&f, &read_params(&f).unwrap()).unwrap();
        assert!(turns(&f) == 1 && !std::fs::read_to_string(sidecar(&f)).unwrap().contains("raw_upright"));
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn a_star_that_cannot_reach_a_latin1_xmp_still_sticks() {
        let d = dir("latin");
        let raw = d.join("C.NEF");
        std::fs::write(&raw, "photo").unwrap();
        std::fs::write(d.join("C.xmp"), b"<x:xmpmeta><rdf:RDF><rdf:Description xmp:Rating=\"2\"><dc:subject><rdf:Bag><rdf:li>caf\xe9</rdf:li></rdf:Bag></dc:subject></rdf:Description></rdf:RDF></x:xmpmeta>").unwrap();
        let mut p = read_params(&raw).unwrap();
        p.rating = 4;
        write_params(&raw, &p).unwrap();
        assert_eq!(read_params(&raw).unwrap().rating, 4);
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn other_apps_ratings_are_read_without_an_xmp_of_lightrooms() {
        let d = dir("beside");
        let body = r#"<rdf:RDF><rdf:Description xmp:Rating="4"><dc:subject><rdf:Bag><rdf:li>cat</rdf:li></rdf:Bag></dc:subject></rdf:Description></rdf:RDF>"#;
        // darktable and digiKam: `photo.jpg.xmp`.
        image::RgbImage::new(4, 4).save(d.join("a.jpg")).unwrap();
        std::fs::write(d.join("a.jpg.xmp"), body).unwrap();
        // Lightroom and cameras: inside the JPEG.
        let jpg = std::fs::read(d.join("a.jpg")).unwrap();
        let mut packet = b"http://ns.adobe.com/xap/1.0/\0".to_vec();
        packet.extend(body.as_bytes());
        let mut with = jpg[..2].to_vec();
        with.extend([0xff, 0xe1]);
        with.extend((packet.len() as u16 + 2).to_be_bytes());
        with.extend(&packet);
        with.extend(&jpg[2..]);
        std::fs::write(d.join("b.jpg"), &with).unwrap();
        for f in ["a.jpg", "b.jpg"] {
            let p = params_for(&d.join(f));
            assert_eq!((p.rating, p.keywords.as_slice()), (4, &["cat".to_string()][..]), "{f}");
            assert!(!p.is_edited(), "a finished picture's start, with its stars");
            // Once Ferrotype has saved the photo, its own edits count.
            write_params(&d.join(f), &Params { rating: 1, ..p }).unwrap();
            assert_eq!(params_for(&d.join(f)).rating, 1);
        }
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn a_linked_edits_file_stays_a_link() {
        let d = dir("link");
        let photo = d.join("L.jpg");
        std::fs::write(&photo, "photo").unwrap();
        std::fs::write(d.join("elsewhere.json"), "{}").unwrap();
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(d.join("elsewhere.json"), sidecar(&photo)).unwrap();
            write_params(&photo, &Params { rating: 3, ..Default::default() }).unwrap();
            assert!(std::fs::symlink_metadata(sidecar(&photo)).unwrap().is_symlink());
            assert!(std::fs::read_to_string(d.join("elsewhere.json")).unwrap().contains("\"rating\": 3"));
        }
        // A name so long that only the edits file's own just fits.
        let long = d.join(format!("{}.jpg", "n".repeat(255 - ".jpg.ferrotype.json".len())));
        std::fs::write(&long, "photo").unwrap();
        write_params(&long, &Params { rating: 2, ..Default::default() }).unwrap();
        assert_eq!(params_for(&long).rating, 2);
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn edits_changed_by_another_window_are_kept_as_a_snapshot() {
        let d = dir("clash");
        let photo = d.join("W.jpg");
        std::fs::write(&photo, "photo").unwrap();
        write_params(&photo, &Params { exposure: 1.0, ..Default::default() }).unwrap();
        let (mine, _) = open_params(&photo);
        // Another window (or a sync service) writes the file.
        std::fs::write(sidecar(&photo), r#"{"exposure": 3.0, "process": 2}"#).unwrap();
        write_params(&photo, &Params { contrast: 5.0, ..mine }).unwrap();
        let p = read_params(&photo).unwrap();
        assert_eq!((p.exposure, p.contrast), (1.0, 5.0));
        assert_eq!((p.snapshots.len(), p.snapshots[0].params.exposure), (1, 3.0));
        // Our own next save is no clash.
        write_params(&photo, &Params { contrast: 6.0, ..p.clone() }).unwrap();
        assert_eq!(read_params(&photo).unwrap().snapshots.len(), 1);
        std::fs::remove_dir_all(&d).unwrap();
    }

    /// The saver's queue is one for the process, so its tests are one test.
    #[test]
    fn the_saver_keeps_the_newest_edits_until_they_are_on_disk() {
        let d = dir("saver");
        let photo = d.join("S.jpg");
        std::fs::write(&photo, "photo").unwrap();
        let p = |e: f32| Params { exposure: e, ..Default::default() };
        // Many quick saves: whatever is on disk by now, reading gives the newest, and that is what ends up there.
        for i in 0..200 {
            saver::save(&photo, &p(i as f32 / 100.0));
            assert_eq!(read_params(&photo).unwrap().exposure, i as f32 / 100.0);
        }
        saver::settle(&photo);
        assert!(saver::held(&photo).is_none());
        assert_eq!(serde_json::from_slice::<Params>(&std::fs::read(sidecar(&photo)).unwrap()).unwrap().exposure, 1.99);

        // The folder goes away (a card pulled out): the edits are kept, and written when it is back.
        let away = d.with_extension("away");
        std::fs::rename(&d, &away).unwrap();
        saver::save(&photo, &p(3.0));
        saver::settle(&photo);
        let (left, why) = saver::unsaved();
        assert!(left.contains(&photo) && why.is_some_and(|w| w.contains("isn't there")));
        assert_eq!(read_params(&photo).unwrap().exposure, 3.0, "still the photo's edits");
        // The empty folder some systems leave where a card was mounted must not get them.
        std::fs::create_dir(&d).unwrap();
        saver::retry_now();
        saver::settle(&photo);
        assert!(saver::held(&photo).is_some() && !sidecar(&photo).exists());
        std::fs::remove_dir(&d).unwrap();
        std::fs::rename(&away, &d).unwrap();
        saver::retry_now();
        saver::settle(&photo);
        assert!(saver::held(&photo).is_none());
        assert_eq!(read_params(&photo).unwrap().exposure, 3.0);

        // A write in place replaces the waiting one, and failing it doesn't lose what was waiting.
        std::fs::rename(&d, &away).unwrap();
        saver::save(&photo, &p(4.0));
        saver::settle(&photo);
        assert!(write_params(&photo, &Params { rating: 5, ..read_params(&photo).unwrap() }).is_err());
        let held = read_params(&photo).unwrap();
        assert_eq!((held.exposure, held.rating), (4.0, 5));
        std::fs::rename(&away, &d).unwrap();

        // Photos renamed while edits wait: they go to the new name.
        saver::pause(&d);
        saver::save(&photo, &p(2.0));
        write_params(&photo, &p(2.5)).unwrap();
        assert!(saver::change(&photo, |p| Ok(Params { rating: 1, ..p.clone() })).is_err_and(|e| e.contains("renamed")));
        let new = d.join("roll-001.jpg");
        std::fs::rename(&photo, &new).unwrap();
        std::fs::rename(sidecar(&photo), sidecar(&new)).unwrap_or(());
        saver::renamed(std::slice::from_ref(&d), |f| (f == photo).then(|| new.clone()));
        saver::settle(&new);
        assert_eq!(read_params(&new).unwrap().exposure, 2.5);
        assert!(!sidecar(&photo).exists(), "nothing under the old name");

        // Deleting a copy's edits: a save on its way doesn't bring them back.
        saver::save(&new, &p(1.0));
        saver::forget(&new);
        let _ = std::fs::remove_file(sidecar(&new));
        saver::settle(&new);
        assert!(!sidecar(&new).exists() && saver::held(&new).is_none());
        std::fs::remove_dir_all(&d).unwrap();
    }
}
