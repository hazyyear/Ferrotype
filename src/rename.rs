//! Batch rename from a pattern, moving each photo's sidecars along, with one level of undo.
//! Photos that share a name (a RAW+JPEG pair) keep sharing one; the undo list is kept in the folder.
use std::collections::HashSet;
use std::path::{Path, PathBuf};

const LOG: &str = ".ferrotype-renames.json";

/// Old and new path for every file that moves: the photos themselves and their companions
/// (`IMG_1.NEF.ferrotype.json`, virtual copies `IMG_1.NEF.copy2.ferrotype.json`, `IMG_1.xmp`).
pub fn plan(files: &[PathBuf], pattern: &str, roll: &str) -> Vec<(PathBuf, PathBuf)> {
    // Group by folder + stem so RAW+JPEG pairs get the same new name; virtual copies travel with their photo.
    let mut groups: Vec<(PathBuf, String, Vec<PathBuf>)> = vec![];
    for f in files.iter().filter(|f| crate::load::copy_of(f).is_none()) {
        let (dir, stem) = (f.parent().unwrap_or(Path::new("")).to_path_buf(), f.file_stem().unwrap_or_default().to_string_lossy().to_string());
        match groups.iter_mut().find(|g| g.0 == dir && g.1 == stem) {
            Some(g) => g.2.push(f.clone()),
            None => groups.push((dir, stem, vec![f.clone()])),
        }
    }
    let mut taken: HashSet<PathBuf> = HashSet::new();
    let moving: HashSet<PathBuf> = groups.iter().flat_map(|g| g.2.iter().cloned()).collect();
    let mut out = vec![];
    // Each folder is listed once: listing it again for every photo made big rolls (and network folders) slow.
    // With it go the stems of the photos in it that stay.
    let mut listings: std::collections::HashMap<PathBuf, (Listing, HashSet<String>)> = Default::default();
    for (n, (dir, stem, members)) in groups.iter().enumerate() {
        let first = &members[0];
        let p = crate::params_for(first);
        let shot = crate::lens::shot(first).unwrap_or_default();
        let base = crate::output::file_name(pattern, first, n + 1, roll, &p, &shot);
        // A free stem: no member's new name may clash with a file that stays, or with another new name. Two photos that
        // only differ in their ending may not get the same stem either: they would pass for a RAW+JPEG pair, and
        // two RAWs would share one Lightroom XMP file.
        let (listing, staying) = listings.entry(dir.clone()).or_insert_with(|| {
            let all = list(dir);
            let staying = all.iter().filter(|(_, f)| crate::load::is_supported(f) && !moving.contains(f)).filter_map(|(_, f)| Some(f.file_stem()?.to_string_lossy().into_owned())).collect();
            (all, staying)
        });
        let mut new_stem = base.clone();
        for k in 2.. {
            let clash = taken.contains(&dir.join(&new_stem))
                || members.iter().any(|m| {
                    let t = dir.join(with_stem(m, &new_stem));
                    t.exists() && !moving.contains(&t)
                })
                || (new_stem != *stem && staying.contains(&new_stem));
            if !clash {
                break;
            }
            new_stem = format!("{base}-{k}");
        }
        taken.insert(dir.join(&new_stem));
        if new_stem == *stem {
            continue;
        }
        let mut xmp_done = false;
        for m in members {
            let to = dir.join(with_stem(m, &new_stem));
            out.push((m.clone(), to.clone()));
            out.extend(companions(listing, m, &to));
            // Only a RAW owns `IMG_1.xmp` (see `xmp_path`): renaming the JPEG of a pair must leave the RAW's alone.
            let xmp = crate::xmp_path(m);
            if !xmp_done && !xmp.as_os_str().is_empty() && xmp.exists() {
                out.push((xmp, dir.join(format!("{new_stem}.xmp"))));
                xmp_done = true;
            }
        }
    }
    out
}

/// The names in a folder, with their paths.
type Listing = Vec<(String, PathBuf)>;

fn list(dir: &Path) -> Listing {
    std::fs::read_dir(dir).into_iter().flatten().flatten().map(|e| (e.file_name().to_string_lossy().to_string(), e.path())).collect()
}

/// What is named after the whole file name of photo `a` (its sidecar, a damaged one, virtual copies), and where each
/// goes when the photo becomes `b`.
fn companions(listing: &Listing, a: &Path, b: &Path) -> Vec<(PathBuf, PathBuf)> {
    let prefix = format!("{}.", a.file_name().unwrap_or_default().to_string_lossy());
    let new = b.file_name().unwrap_or_default().to_string_lossy();
    listing.iter().filter_map(|(n, path)| Some((path.clone(), b.with_file_name(format!("{new}.{}", n.strip_prefix(&prefix)?))))).collect()
}

/// `plan`, with what came to belong to its photos after it was made: a rating given or a virtual copy made since the
/// preview, or since the rename that is being undone. Left behind, it would be lost to the photo.
fn complete(plan: &[(PathBuf, PathBuf)]) -> Vec<(PathBuf, PathBuf)> {
    let mut have: HashSet<PathBuf> = plan.iter().map(|(a, _)| a.clone()).collect();
    let mut listings: std::collections::HashMap<PathBuf, Listing> = Default::default();
    let mut out = plan.to_vec();
    for (a, b) in plan.iter().filter(|(a, _)| crate::load::is_supported(a)) {
        let dir = a.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
        let mut more = companions(listings.entry(dir.to_path_buf()).or_insert_with(|| list(dir)), a, b);
        let xmp = crate::xmp_path(a);
        if !xmp.as_os_str().is_empty() && xmp.exists() {
            more.push((xmp, b.with_extension("xmp")));
        }
        out.extend(more.into_iter().filter(|(a, _)| have.insert(a.clone())));
    }
    out
}

fn with_stem(f: &Path, stem: &str) -> String {
    match f.extension() {
        Some(e) => format!("{stem}.{}", e.to_string_lossy()),
        None => stem.to_string(),
    }
}

/// Rename everything in `plan` (in two steps, so names can swap) and remember it for `undo`.
pub fn apply(plan: &[(PathBuf, PathBuf)]) -> Result<usize, String> {
    if plan.is_empty() {
        return Ok(0);
    }
    let plan = &complete(plan);
    refuse_clash(plan)?;
    if let Some((a, _)) = plan.iter().find(|(a, _)| !a.exists()) {
        return Err(format!("{} is not there any more", a.display()));
    }
    // Full paths: the undo may be asked for from another folder.
    let full = |p: &Path| std::path::absolute(p).unwrap_or(p.to_path_buf()).to_string_lossy().into_owned();
    let log: Vec<(String, String)> = plan.iter().map(|(a, b)| (full(a), full(b))).collect();
    let text = serde_json::to_string_pretty(&log).map_err(|e| e.to_string())?;
    // Every folder involved gets the whole list, so undo works from any of them. It is there before anything moves,
    // and if the rename fails the list of the one before comes back.
    let mut lists: Vec<(PathBuf, Option<Vec<u8>>)> = vec![];
    let put_back = |lists: &[(PathBuf, Option<Vec<u8>>)]| for (log, old) in lists {
        let _ = match old {
            Some(old) => crate::write_atomic(log, old),
            None => std::fs::remove_file(log),
        };
    };
    for dir in folders(plan.iter().map(|(a, _)| a.as_path())) {
        let log = dir.join(LOG);
        lists.push((log.clone(), std::fs::read(&log).ok()));
        if let Err(e) = crate::write_atomic(&log, text.as_bytes()) {
            put_back(&lists);
            return Err(format!("could not save the undo list: {}", crate::saver::why(&e)));
        }
    }
    let n = move_all(plan).inspect_err(|_| put_back(&lists))?;
    follow(plan);
    Ok(n)
}

/// The new name of `name` when `from` is renamed to `to`: the photo itself, or one of its virtual copies
/// (`A.NEF.copy2` → `roll-001.NEF.copy2`).
fn renamed(name: &str, from: &str, to: &str) -> Option<String> {
    if name == from {
        return Some(to.to_string());
    }
    let n = name.strip_prefix(from)?.strip_prefix(".copy")?;
    (!n.is_empty() && n.bytes().all(|b| b.is_ascii_digit())).then(|| format!("{to}.copy{n}"))
}

/// Where photo `f` (or a virtual copy of it, `A.NEF.copy2`, which moves only as its sidecar) went in `plan`.
pub fn moved_to(plan: &[(PathBuf, PathBuf)], f: &Path) -> Option<PathBuf> {
    let name = f.file_name()?.to_str()?;
    plan.iter().filter(|(a, _)| a.parent() == f.parent()).find_map(|(a, b)| {
        let n = renamed(name, a.file_name()?.to_str()?, b.file_name()?.to_str()?)?;
        Some(f.with_file_name(n))
    })
}

/// What other files know a photo by its name follows the rename: the roll's frame notes and hand-picked
/// collections. Best effort: the photos have already moved, and a note that can't be saved is only a note.
fn follow(plan: &[(PathBuf, PathBuf)]) {
    let new_path = |f: &Path| moved_to(plan, f);
    let dirs: std::collections::BTreeSet<&Path> = plan.iter().filter_map(|(a, _)| a.parent()).collect();
    for dir in dirs {
        let Some(mut r) = crate::roll::read(dir) else { continue };
        let mut moved = false;
        r.frames = std::mem::take(&mut r.frames).into_iter().map(|(k, f)| {
            match new_path(&dir.join(&k)).and_then(|n| Some(n.file_name()?.to_string_lossy().to_string())) {
                Some(n) => {
                    moved = true;
                    (n, f)
                }
                None => (k, f),
            }
        }).collect();
        if moved {
            let _ = crate::roll::write(dir, &r);
        }
    }
    let mut cols = crate::library::load();
    let mut changed = false;
    for f in cols.iter_mut().flat_map(|c| c.files.iter_mut()) {
        if let Some(n) = new_path(f) {
            *f = n;
            changed = true;
        }
    }
    if changed {
        let _ = crate::library::save(&cols);
    }
}

/// Err when a move would land on a file that exists and isn't itself moving out of the way.
fn refuse_clash(plan: &[(PathBuf, PathBuf)]) -> Result<(), String> {
    // Two files can't both have one name: the second would replace the first.
    let mut names = HashSet::new();
    if let Some((_, to)) = plan.iter().find(|(_, to)| !names.insert(to)) {
        return Err(format!("two files would both be called {}", to.display()));
    }
    // On Windows and macOS `img.jpg` → `IMG.jpg` names the same file: that is a rename, not a clash.
    let same = |a: &Path, b: &Path| a == b || std::fs::canonicalize(a).ok().is_some_and(|x| std::fs::canonicalize(b).ok() == Some(x));
    match plan.iter().find(|(from, to)| to.exists() && !plan.iter().any(|(f, _)| f == to) && !same(from, to)) {
        Some((_, to)) => Err(format!("{} already exists", to.display())),
        None => Ok(()),
    }
}

fn folders<'a>(files: impl Iterator<Item = &'a Path>) -> std::collections::BTreeSet<PathBuf> {
    files.map(|f| f.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new(".")).to_path_buf()).collect()
}

fn move_all(plan: &[(PathBuf, PathBuf)]) -> Result<usize, String> {
    let tmp: Vec<PathBuf> = plan.iter().enumerate().map(|(i, (a, _))| a.with_file_name(format!(".ferrotype-renaming-{i}-{}", std::process::id()))).collect();
    for (i, (a, _)) in plan.iter().enumerate() {
        if let Err(e) = std::fs::rename(a, &tmp[i]) {
            // Put back what already moved.
            for (j, (b, _)) in plan.iter().enumerate().take(i) {
                let _ = std::fs::rename(&tmp[j], b);
            }
            return Err(format!("{}: {e}", a.display()));
        }
    }
    let mut failed = vec![];
    for (i, (_, b)) in plan.iter().enumerate() {
        if let Err(e) = std::fs::rename(&tmp[i], b) {
            let _ = std::fs::rename(&tmp[i], &plan[i].0);
            failed.push(format!("{}: {e}", b.display()));
        }
    }
    if failed.is_empty() { Ok(plan.len()) } else { Err(failed.join("; ")) }
}

/// Whether `dir` has a rename that can be undone.
pub fn can_undo(dir: &Path) -> bool {
    dir.join(LOG).exists()
}

/// Put back the names from the last rename in `dir`. Returns what moved (from, to).
pub fn undo(dir: &Path) -> Result<Vec<(PathBuf, PathBuf)>, String> {
    crate::saver::settle_folder(dir)?;
    let text = std::fs::read_to_string(dir.join(LOG)).map_err(|_| "nothing to undo".to_string())?;
    let log: Vec<(String, String)> = serde_json::from_str(&text).map_err(|e| e.to_string())?;
    let log: Vec<(PathBuf, PathBuf)> = log.into_iter().rev().map(|(a, b)| (PathBuf::from(b), PathBuf::from(a))).collect();
    let mut back: Vec<(PathBuf, PathBuf)> = log.iter().filter(|(from, _)| from.exists()).cloned().collect();
    // The folder itself was moved or renamed since (or its drive has another letter): look for the files in it.
    if back.is_empty() && folders(log.iter().map(|l| l.0.as_path())).len() == 1 {
        let here = |p: &Path| dir.join(p.file_name().unwrap_or_default());
        back = log.iter().map(|(from, to)| (here(from), here(to))).filter(|(from, _)| from.exists()).collect();
    }
    if back.is_empty() {
        return Err("none of the renamed files are here any more".into());
    }
    let back = complete(&back);
    // A new photo may have taken an old name since (cameras restart numbering): never rename over it.
    refuse_clash(&back).map_err(|e| format!("{e}, so the rename can't be undone"))?;
    move_all(&back)?;
    follow(&back);
    for d in folders(back.iter().map(|(_, a)| a.as_path())).into_iter().chain([dir.to_path_buf()]) {
        let _ = std::fs::remove_file(d.join(LOG));
    }
    Ok(back)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rename_moves_sidecars_keeps_pairs_and_undoes() {
        let dir = std::env::temp_dir().join(format!("ferrotype-rename-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        for f in ["A.NEF", "A.JPG", "A.NEF.ferrotype.json", "A.NEF.copy2.ferrotype.json", "A.xmp", "B.JPG", "roll-002.JPG"] {
            std::fs::write(dir.join(f), f).unwrap();
        }
        let files = vec![dir.join("A.NEF"), dir.join("A.JPG"), dir.join("B.JPG")];
        let plan = plan(&files, "roll-{n}", "");
        let names: HashSet<String> = plan.iter().map(|(_, b)| b.file_name().unwrap().to_string_lossy().to_string()).collect();
        // The pair shares roll-001; B would be roll-002, which exists and isn't moving, so it becomes roll-002-2.
        for n in ["roll-001.NEF", "roll-001.JPG", "roll-001.NEF.ferrotype.json", "roll-001.NEF.copy2.ferrotype.json", "roll-001.xmp", "roll-002-2.JPG"] {
            assert!(names.contains(n), "{n} in {names:?}");
        }
        assert_eq!(apply(&plan).unwrap(), 6);
        assert_eq!(std::fs::read_to_string(dir.join("roll-001.NEF.ferrotype.json")).unwrap(), "A.NEF.ferrotype.json");
        assert_eq!(std::fs::read_to_string(dir.join("roll-002.JPG")).unwrap(), "roll-002.JPG");
        assert!(can_undo(&dir));
        // A new photo took B.JPG's old name: undo must refuse rather than rename over it.
        std::fs::write(dir.join("B.JPG"), "new card").unwrap();
        assert!(undo(&dir).unwrap_err().contains("already exists"));
        assert_eq!(std::fs::read_to_string(dir.join("B.JPG")).unwrap(), "new card");
        std::fs::remove_file(dir.join("B.JPG")).unwrap();
        undo(&dir).unwrap();
        assert_eq!(std::fs::read_to_string(dir.join("A.xmp")).unwrap(), "A.xmp");
        assert!(!dir.join("roll-001.NEF").exists() && !can_undo(&dir));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn frame_notes_follow_a_rename_and_its_undo() {
        let dir = std::env::temp_dir().join(format!("ferrotype-rename3-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("scan.tif"), "x").unwrap();
        std::fs::write(dir.join("scan.tif.copy2.ferrotype.json"), "{}").unwrap();
        let note = |a: f32| crate::roll::Frame { aperture: a, ..Default::default() };
        let mut r = crate::roll::Roll { roll: "12".into(), ..Default::default() };
        r.frames.insert("scan.tif".into(), note(2.8));
        r.frames.insert("scan.tif.copy2".into(), note(8.0));
        r.frames.insert("other.tif".into(), note(4.0));
        crate::roll::write(&dir, &r).unwrap();
        apply(&plan(&[dir.join("scan.tif")], "roll-{n}", "")).unwrap();
        let keys = |d: &Path| crate::roll::read(d).unwrap().frames.into_iter().map(|(k, f)| (k, f.aperture)).collect::<Vec<_>>();
        assert_eq!(keys(&dir), vec![("other.tif".into(), 4.0), ("roll-001.tif".into(), 2.8), ("roll-001.tif.copy2".into(), 8.0)]);
        undo(&dir).unwrap();
        assert_eq!(keys(&dir), vec![("other.tif".into(), 4.0), ("scan.tif".into(), 2.8), ("scan.tif.copy2".into(), 8.0)]);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn what_is_added_after_the_preview_or_the_rename_moves_too() {
        let dir = std::env::temp_dir().join(format!("ferrotype-rename5-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let put = |n: &str| std::fs::write(dir.join(n), n).unwrap();
        let has = |n: &str| dir.join(n).exists();
        put("A.NEF");
        put("B.jpg");
        let plan = plan(&[dir.join("A.NEF"), dir.join("B.jpg")], "trip-{n}", "");
        // Rated after the preview was made.
        put("A.NEF.ferrotype.json");
        apply(&plan).unwrap();
        assert!(has("trip-001.NEF.ferrotype.json") && !has("A.NEF.ferrotype.json"));
        // Rated, and a virtual copy made, after the rename.
        ["trip-002.jpg.ferrotype.json", "trip-001.NEF.copy2.ferrotype.json", "trip-001.xmp"].into_iter().for_each(put);
        undo(&dir).unwrap();
        assert!(["A.NEF", "A.NEF.ferrotype.json", "A.NEF.copy2.ferrotype.json", "A.xmp", "B.jpg", "B.jpg.ferrotype.json"].into_iter().all(has));
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 6);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn renaming_the_jpeg_of_a_pair_leaves_the_raw_xmp() {
        let dir = std::env::temp_dir().join(format!("ferrotype-rename4-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        for f in ["IMG_1.NEF", "IMG_1.JPG", "IMG_1.xmp"] {
            std::fs::write(dir.join(f), f).unwrap();
        }
        let plan = plan(&[dir.join("IMG_1.JPG")], "trip-{n}", "");
        apply(&plan).unwrap();
        assert!(dir.join("trip-001.JPG").exists() && dir.join("IMG_1.xmp").exists() && !dir.join("trip-001.xmp").exists());
        // The open virtual copy of a renamed photo follows it too.
        let copy = moved_to(&[(dir.join("A.NEF"), dir.join("B.NEF"))], &dir.join("A.NEF.copy3"));
        assert_eq!(copy, Some(dir.join("B.NEF.copy3")));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn photos_that_differ_only_in_their_ending_do_not_become_a_pair() {
        let dir = std::env::temp_dir().join(format!("ferrotype-rename5-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        for f in ["a.NEF", "a.xmp", "b.DNG", "b.xmp", "c.jpg", "trip-2.png"] {
            std::fs::write(dir.join(f), f).unwrap();
        }
        // Everything asks for the name "trip"; the photo "trip-2" stays where it is.
        let plan = plan(&["a.NEF", "b.DNG", "c.jpg"].map(|f| dir.join(f)), "trip", "");
        apply(&plan).unwrap();
        for (f, was) in [("trip.NEF", "a.NEF"), ("trip.xmp", "a.xmp"), ("trip-3.DNG", "b.DNG"), ("trip-3.xmp", "b.xmp"), ("trip-4.jpg", "c.jpg"), ("trip-2.png", "trip-2.png")] {
            assert_eq!(std::fs::read_to_string(dir.join(f)).unwrap(), was, "{f}");
        }
        assert!(refuse_clash(&[(dir.join("1.xmp"), dir.join("x.xmp")), (dir.join("2.xmp"), dir.join("x.xmp"))]).unwrap_err().contains("both"));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn undo_works_from_either_folder() {
        let root = std::env::temp_dir().join(format!("ferrotype-rename2-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let (a, b) = (root.join("a"), root.join("b"));
        for d in [&a, &b] {
            std::fs::create_dir_all(d).unwrap();
        }
        std::fs::write(a.join("x.jpg"), "x").unwrap();
        std::fs::write(b.join("y.jpg"), "y").unwrap();
        apply(&[(a.join("x.jpg"), a.join("x1.jpg")), (b.join("y.jpg"), b.join("y1.jpg"))]).unwrap();
        assert!(can_undo(&a) && can_undo(&b));
        assert_eq!(undo(&b).unwrap().len(), 2);
        assert!(a.join("x.jpg").exists() && b.join("y.jpg").exists());
        assert!(!can_undo(&a) && !can_undo(&b));
        std::fs::remove_dir_all(&root).unwrap();
    }
}
