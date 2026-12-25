//! The parts of the app `bench_all` leaves out: small copies for thumbnails, settings files, search and
//! sorting, scanning, the tools (panorama, HDR, focus stack, healing, upright) and the other export formats.
//!
//! `BENCH_FILE=photo.NEF cargo test --release bench_parts -- --ignored --nocapture --test-threads=1`
//!
//! `BENCH_RUNS`, `BENCH_OUT` and `BENCH_ONLY` as for `bench_all`.
use super::{Bench, px};
use crate::develop::{self, Params};
use image::Rgb32FImage;
use std::path::{Path, PathBuf};

/// A part of `img`, as its own picture.
fn part(img: &Rgb32FImage, x: u32, y: u32, w: u32, h: u32) -> Rgb32FImage {
    image::imageops::crop_imm(img, x, y, w, h).to_image()
}

/// The bytes of a file, as numbers to compare.
fn bytes(p: &Path) -> Vec<f32> {
    std::fs::read(p).unwrap_or_default().iter().map(|v| *v as f32).collect()
}

#[test]
#[ignore]
fn bench_parts() {
    let Some(file) = std::env::var_os("BENCH_FILE").map(PathBuf::from) else { return };
    let b = Bench {
        runs: std::env::var("BENCH_RUNS").ok().and_then(|v| v.parse().ok()).unwrap_or(5),
        out: std::env::var_os("BENCH_OUT").map(PathBuf::from),
        only: std::env::var("BENCH_ONLY").ok(),
    };
    let on = |names: &str| b.only.as_ref().is_none_or(|o| names.contains(o.as_str()));
    super::develop_on_cpu();
    crate::cpu::start_workers();
    let full = crate::load::load(&file).unwrap();
    let (fw, fh) = full.dimensions();
    eprintln!("{} : {fw}x{fh}, {} threads", file.display(), rayon::current_num_threads());
    let tmp = std::env::temp_dir().join("ferrotype-bench-parts");
    std::fs::create_dir_all(&tmp).unwrap();
    let small = crate::load::fit(&full, 1400);
    let p0 = Params::default();

    // ---------- small copies, for thumbnails and everything that looks at a folder ----------
    // Two files of each kind, turn about: the last one read is kept, and a real folder never asks for it twice.
    let made = |name: &str| {
        let f = tmp.join(name);
        if !f.exists() {
            crate::save_output(develop::render(&full, &p0, 1.0), &f, 92).unwrap();
        }
        let twin = tmp.join(format!("twin-{name}"));
        if !twin.exists() {
            std::fs::copy(&f, &twin).unwrap();
        }
        [f, twin]
    };
    if on("small copy of a JPEG small copy of a 16-bit TIFF small copy of a PNG sharpness score of a JPEG burst details of a JPEG floor: decode the JPEG, TIFF, PNG and nothing else") {
        let (jpg, tif, png) = (made("big.jpg"), made("big.tif"), made("big.png"));
        let turn = std::cell::Cell::new(0usize);
        let next = |pair: &[PathBuf; 2]| {
            turn.set(turn.get() + 1);
            pair[turn.get() % 2].clone()
        };
        b.case("small copy of a JPEG (320 px)", || crate::load::load_quick_toned(&next(&jpg), 320).unwrap().0, px);
        b.case("small copy of a 16-bit TIFF (320 px)", || crate::load::load_quick_toned(&next(&tif), 320).unwrap().0, px);
        b.case("small copy of a PNG (320 px)", || crate::load::load_quick_toned(&next(&png), 320).unwrap().0, px);
        b.case("sharpness score of a JPEG", || crate::sharp::score_file(&next(&jpg)).unwrap(), |v| vec![*v as f32]);
        b.case("burst details of a JPEG", || crate::bursts::info(&next(&jpg)).unwrap().hash, |v| vec![(*v & 0xFFFF) as f32, (*v >> 48) as f32]);
        // What the decoders take on their own (one core each): no small copy, score or thumbnail of the same
        // pixels can be had for less.
        b.case("floor: decode the JPEG and nothing else", || image::open(next(&jpg)).unwrap().width(), |v| vec![*v as f32]);
        b.case("floor: decode the TIFF and nothing else", || image::open(next(&tif)).unwrap().width(), |v| vec![*v as f32]);
        b.case("floor: decode the PNG and nothing else", || image::open(next(&png)).unwrap().width(), |v| vec![*v as f32]);
    }
    b.case("small copy of a RAW (320 px)", || crate::load::load_quick_toned(&file, 320).unwrap().0, px);
    let thumb = crate::load::fit(&full, 320);
    b.case("thumbnail render, default edits", || develop::render(&thumb, &p0, 0.05), px);
    b.case("thumbnail render, heavy edits", || develop::render(&thumb, &super::heavy(), 0.05), px);
    b.case("sharpness score of a RAW", || crate::sharp::score_file(&file).unwrap(), |v| vec![*v as f32]);
    b.case("size of a RAW from its header", || crate::load::full_size(&file).unwrap(), |v| vec![v.0 as f32, v.1 as f32]);
    b.case("camera details of a RAW", || crate::lens::shot(&file).unwrap(), |s| vec![s.focal, s.fnum, s.iso, s.shutter]);

    // ---------- settings files ----------
    if on("write a photo's settings read a photo's settings read 2,000 photos' settings write XMP read XMP") {
        let dir = tmp.join("settings");
        std::fs::create_dir_all(&dir).unwrap();
        let photos: Vec<PathBuf> = (0..2000).map(|i| dir.join(format!("DSC_{i:05}.NEF"))).collect();
        let mut edits = super::heavy();
        (edits.rating, edits.keywords, edits.title) = (3, vec!["harbour".into(), "blue hour".into()], "Evening at the quay".into());
        if !crate::sidecar(&photos[1999]).exists() {
            for f in &photos {
                // Settings are only written beside a photo that is there.
                std::fs::write(f, b"").unwrap();
                crate::write_params(f, &edits).unwrap();
            }
        }
        let one = &photos[7];
        b.case("write a photo's settings", || crate::write_params(one, &edits).unwrap(), |_| bytes(&crate::sidecar(one)));
        b.case("read a photo's settings", || crate::read_params(one).unwrap(), |p| vec![p.exposure, p.contrast, p.rating as f32]);
        b.case("read 2,000 photos' settings", || photos.iter().map(|f| crate::read_params(f).unwrap().rating as f32).collect::<Vec<f32>>(), |v| v.clone());
        let text = crate::xmp::update(None, &edits, None).unwrap();
        b.case("write XMP", || crate::xmp::update(None, &edits, None).unwrap(), |t| t.bytes().map(|c| c as f32).collect());
        b.case("read XMP", || crate::xmp::parse(&text).1, |p| vec![p.exposure, p.contrast, p.rating as f32]);
    }

    // ---------- the Library's lists ----------
    if on("sort 20,000 names search 20,000 photos search details of 2,000 photos plan new names for 2,000 photos") {
        use crate::library::{Entry, Rolls, Sort};
        let names: Vec<PathBuf> = (0..20_000u32).map(|i| PathBuf::from(format!("/photos/2026/roll {}/DSC_{:05}.NEF", i % 37, i.wrapping_mul(7919) % 20_000))).collect();
        let none = std::collections::HashMap::new();
        b.case("sort 20,000 names", || { let mut v = names.clone(); crate::library::order(&mut v, Sort::Name, false, &none); v }, |v| v.iter().step_by(997).map(|f| f.as_os_str().len() as f32).collect());
        let entries: Vec<Entry> = names.iter().enumerate().map(|(i, f)| Entry { text: f.to_string_lossy().to_lowercase(), rating: (i % 6) as u8, iso: [100.0, 400.0, 1600.0][i % 3], ..Default::default() }).collect();
        b.case("search 20,000 photos", || { let found = crate::library::matcher("roll 3 stars>=3 -dsc_00007"); entries.iter().filter(|e| found(e)).count() }, |n| vec![*n as f32]);
        b.case("search 20,000 photos, each asked on its own", || entries.iter().filter(|e| crate::library::matches(e, "roll 3 stars>=3 -dsc_00007")).count(), |n| vec![*n as f32]);
        // Real files: the details come from each photo's own header.
        let dir = tmp.join("details");
        std::fs::create_dir_all(&dir).unwrap();
        let photos: Vec<PathBuf> = (0..2000).map(|i| dir.join(format!("DSC_{i:05}.NEF"))).collect();
        for f in &photos {
            if !f.exists() {
                std::fs::hard_link(&file, f).or_else(|_| std::fs::copy(&file, f).map(|_| ())).unwrap();
            }
        }
        b.case("search details of 2,000 photos", || { let rolls = Rolls::default(); photos.iter().map(|f| rolls.entry(f, &p0).text.len() as f32).collect::<Vec<f32>>() }, |v| v.clone());
        b.case("plan new names for 2,000 photos", || crate::rename::plan(&photos, "{date}_{n:04}", "Roll 12"), |v| v.iter().step_by(97).map(|(_, to)| to.as_os_str().len() as f32).collect());
        b.case("find the photos under a folder of 2,000", || crate::photos_under(&dir).len(), |n| vec![*n as f32]);
    }

    // ---------- scanning ----------
    b.case("scan: film base", || crate::scan::film_base(&full), |v| v.to_vec());
    b.case("scan: colour negative or not", || crate::scan::is_colour_negative(&full) as u8, |v| vec![*v as f32]);
    b.case("scan: crop to the frame", || crate::scan::auto_crop(&full, true), |v| v.unwrap_or_default().to_vec());
    b.case("scan: split a strip into frames", || crate::scan::split_strip(&full, true), |v| v.iter().flatten().copied().collect());
    b.case("scan: find dust", || crate::scan::find_dust(&full, [0.0, 0.0, 1.0, 1.0], 200).len(), |n| vec![*n as f32]);
    let np = crate::negative::NegParams { enabled: true, ..Default::default() };
    b.case("negative: read the frame (base and levels)", || crate::negative::analyse(&full, &np), |v| v.0.iter().copied().chain(v.1.iter().flatten().copied()).collect());
    b.case("negative: convert the whole frame", || { let mut i = full.clone(); crate::negative::convert(&mut i, &np); i }, px);

    // ---------- the tools ----------
    b.case("upright: find the lines (1400 px)", || crate::upright::solve(&small, &p0, crate::upright::Mode::Auto), |v| vec![v.0, v.1, v.2]);
    b.case("heal one spot, whole photo", || { let mut i = full.clone(); crate::fill::fill(&mut i, &[[0.5, 0.5]], 0.02, 1); i }, px);
    b.case("heal one spot, 1400 px", || { let mut i = small.clone(); crate::fill::fill(&mut i, &[[0.5, 0.5]], 0.02, 1); i }, px);
    if on("panorama of 3 frames") {
        // Three frames of one scene, each sharing a third with its neighbour.
        let w = fw * 5 / 9;
        let frames: Vec<Rgb32FImage> = (0..3).map(|k| part(&full, (fw - w) * k / 2, 0, w, fh)).collect();
        b.case("panorama of 3 frames", || crate::pano::stitch(&frames, None, crate::pano::Projection::Auto, 40.0, false, &|_| {}).unwrap().0, px);
    }
    if on("HDR merge of 3 frames") {
        let shot = |shutter: f32| crate::lens::Shot { fnum: 8.0, iso: 100.0, shutter, ..Default::default() };
        let scaled = |k: f32| { let mut i = full.clone(); i.iter_mut().for_each(|v| *v = (*v * k).min(1.0)); i };
        let shots = [shot(1.0 / 400.0), shot(1.0 / 100.0), shot(1.0 / 25.0)];
        let frames = [scaled(0.25), full.clone(), scaled(4.0)];
        b.case("HDR merge of 3 frames", || crate::hdrmerge::merge(frames.to_vec(), &shots, &|_| {}).unwrap(), px);
    }
    if on("focus stack of 3 frames") {
        // The same picture, each frame sharp in another third.
        let soft: Vec<f32> = {
            let (w, h) = (fw as usize, fh as usize);
            let planes: Vec<Vec<f32>> = (0..3).map(|c| develop::blur_exact(&full.as_raw().iter().skip(c).step_by(3).copied().collect::<Vec<f32>>(), w, h, 4.0)).collect();
            (0..w * h).flat_map(|i| [planes[0][i], planes[1][i], planes[2][i]]).collect()
        };
        let frames: Vec<Rgb32FImage> = (0..3u32).map(|k| {
            let mut i = Rgb32FImage::from_raw(fw, fh, soft.clone()).unwrap();
            let (x0, x1) = (fw * k / 3, fw * (k + 1) / 3);
            for y in 0..fh {
                for x in x0..x1 {
                    i.put_pixel(x, y, *full.get_pixel(x, y));
                }
            }
            i
        }).collect();
        b.case("focus stack of 3 frames", || crate::focus::stack(frames.clone(), &|_| {}).unwrap(), px);
    }

    // ---------- the other ways out ----------
    let done = develop::render(&full, &p0, 1.0);
    let o = crate::ExportOpts::default();
    // The next cases start from a copy of the photo (they change it in place, or take it for their own).
    b.case("floor: copy the whole photo in memory", || done.clone(), |i| vec![i.width() as f32]);
    for ext in ["png", "tif"] {
        let out = tmp.join(format!("out.{ext}"));
        b.case(&format!("write a {} file, whole photo", ext.to_uppercase()), || crate::save_output(done.clone(), &out, 92).unwrap(), |_| bytes(&out));
    }
    b.case("watermark, whole photo", || { let mut i = done.clone(); crate::output::watermark(&mut i, "\u{a9} 2026 Ferrotype", "", 0, 0.03, 0.6); i }, px);
    b.case("sharpen for print, whole photo", || { let mut i = done.clone(); crate::output::sharpen_for_output(&mut i, 1, 2, 300.0); i }, px);
    b.case("fit on a canvas, whole photo", || crate::output::fit_canvas(done.clone(), 3000, 3000, false, true, false), px);
    if on("contact sheet of 36 frames web gallery of 4 photos") {
        let dir = tmp.join("sheet");
        std::fs::create_dir_all(&dir).unwrap();
        let jpg = made("big.jpg");
        let frames: Vec<PathBuf> = (0..36).map(|i| dir.join(format!("frame{i:02}.jpg"))).collect();
        for f in &frames {
            if !f.exists() {
                std::fs::hard_link(&jpg[0], f).or_else(|_| std::fs::copy(&jpg[0], f).map(|_| ())).unwrap();
            }
        }
        let sheet = tmp.join("sheet.jpg");
        b.case("contact sheet of 36 frames", || crate::save_contact_sheets(&frames, 6, &sheet).unwrap(), |v| v.iter().flat_map(|f| bytes(f)).collect());
        let web = tmp.join("web");
        b.case("web gallery of 4 photos", || {
            let _ = std::fs::remove_dir_all(&web);
            std::fs::create_dir_all(&web).unwrap();
            crate::gallery::make(&frames[..4], &web, &crate::gallery::Options::default(), &|_, _| {}).unwrap().0
        }, |index| bytes(index));
    }
    let _ = o;

    // ---------- small things asked for often ----------
    if on("read a GPX track of 20,000 points place 2,000 photos on a track") {
        let xml: String = std::iter::once("<gpx><trk><trkseg>".to_string())
            .chain((0..20_000).map(|i| format!("<trkpt lat=\"{:.6}\" lon=\"{:.6}\"><time>2026-06-01T{:02}:{:02}:{:02}Z</time></trkpt>", 59.0 + i as f64 * 1e-5, 10.0 + i as f64 * 2e-5, i / 3600, i / 60 % 60, i % 60)))
            .chain(std::iter::once("</trkseg></trk></gpx>".to_string())).collect();
        let track = crate::geotag::parse_gpx(&xml);
        b.case("read a GPX track of 20,000 points", || crate::geotag::parse_gpx(&xml).len(), |n| vec![*n as f32]);
        let t0 = track.first().map_or(0, |p| p.t);
        b.case("place 2,000 photos on a track", || (0..2000).filter_map(|i| crate::geotag::locate(&track, t0 + i * 9)).count(), |n| vec![*n as f32]);
    }
    b.case("lens profile for a shot", || crate::lens::shot(&file).and_then(|s| crate::lens::find(&s).map(|l| l.name().len())).unwrap_or(0), |n| vec![*n as f32]);
}
