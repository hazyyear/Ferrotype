//! Speed benchmark of the app's hot paths, and a check that a speed-up didn't change any output.
//!
//! `BENCH_FILE=photo.NEF cargo test --release bench_all -- --ignored --nocapture --test-threads=1`
//!
//! Each case runs once to warm up, then `BENCH_RUNS` times (default 5); the median is printed. With
//! `BENCH_OUT=dir`, every case's output is written there the first time and compared on later runs (largest
//! difference per value), so a faster build can be checked against the outputs of the old one.
#![cfg(test)]

use crate::develop::{self, Params};
use image::Rgb32FImage;
use std::path::{Path, PathBuf};
use std::time::Instant;

fn heavy() -> Params {
    let mut p = Params::default();
    p.exposure = 0.5; p.contrast = 20.0; p.highlights = -40.0; p.shadows = 30.0; p.texture = 20.0; p.clarity = 30.0; p.dehaze = 15.0;
    p.vibrance = 20.0; p.sh_amt = 60.0; p.nr_lum = 30.0; p.nr_col = 25.0; p.gr_amt = 30.0; p.hal_amt = 30.0; p.vig = -20.0; p.t_rot = 2.0;
    p.hsl[0] = [10.0, 10.0, 0.0]; p.grade[0] = [200.0, 20.0, 0.0];
    p
}

struct Bench {
    runs: usize,
    out: Option<PathBuf>,
    only: Option<String>,
}

impl Bench {
    fn case<T>(&self, name: &str, mut f: impl FnMut() -> T, check: impl Fn(&T) -> Vec<f32>) -> Option<T> {
        if self.only.as_ref().is_some_and(|o| !name.contains(o.as_str())) {
            return None;
        }
        let mut r = f();
        let mut times = vec![];
        for _ in 0..self.runs {
            let s = Instant::now();
            r = f();
            times.push(s.elapsed().as_secs_f64() * 1e3);
        }
        self.report(name, times, || check(&r));
        Some(r)
    }

    /// A case made of steps, as when a slider is dragged: `f(i)` is step `i`, each one a change from the one
    /// before. Step 0 warms up, and is run once more after the timing for the output check, so what is
    /// checked doesn't depend on how many steps were timed.
    fn steps<T>(&self, name: &str, mut f: impl FnMut(usize) -> T, check: impl Fn(&T) -> Vec<f32>) {
        if self.only.as_ref().is_some_and(|o| !name.contains(o.as_str())) {
            return;
        }
        f(0);
        let mut times = vec![];
        for i in 1..=self.runs {
            let s = Instant::now();
            let r = f(i);
            times.push(s.elapsed().as_secs_f64() * 1e3);
            drop(r);
        }
        self.report(name, times, || check(&f(0)));
    }

    fn report(&self, name: &str, mut times: Vec<f64>, check: impl FnOnce() -> Vec<f32>) {
        times.sort_by(f64::total_cmp);
        let med = times[times.len() / 2];
        let mut diff = String::new();
        if let Some(dir) = &self.out {
            let v = check();
            let file = dir.join(format!("{}.f32", name.replace([' ', '/'], "_")));
            match std::fs::read(&file) {
                Ok(b) => {
                    let old: Vec<f32> = b.chunks_exact(4).map(|c| f32::from_le_bytes(c.try_into().unwrap())).collect();
                    if old.len() != v.len() {
                        diff = format!("SIZE CHANGED {} -> {}", old.len(), v.len());
                    } else {
                        let d = old.iter().zip(&v).map(|(a, b)| if a == b { 0.0 } else { (a - b).abs() }).fold(0f32, f32::max);
                        let n = old.iter().zip(&v).filter(|(a, b)| a != b).count();
                        diff = if n == 0 { "identical".into() } else { format!("max diff {d:.2e} ({n} of {} values)", v.len()) };
                    }
                }
                Err(_) => {
                    std::fs::create_dir_all(dir).unwrap();
                    std::fs::write(&file, v.iter().flat_map(|x| x.to_le_bytes()).collect::<Vec<u8>>()).unwrap();
                    diff = "saved".into();
                }
            }
        }
        eprintln!("{name:<46} {med:>11.4} ms   (min {:>10.4})  {diff}", times[0]);
    }
}

fn px(i: &Rgb32FImage) -> Vec<f32> {
    i.as_raw().clone()
}

#[test]
#[ignore]
fn bench_all() {
    let Some(file) = std::env::var_os("BENCH_FILE").map(PathBuf::from) else { return };
    let b = Bench {
        runs: std::env::var("BENCH_RUNS").ok().and_then(|v| v.parse().ok()).unwrap_or(5),
        out: std::env::var_os("BENCH_OUT").map(PathBuf::from),
        only: std::env::var("BENCH_ONLY").ok(),
    };
    develop_on_cpu();
    eprintln!("threads {}", rayon::current_num_threads());
    let full = crate::load::load(&file).unwrap();
    eprintln!("{} : {}x{}", file.display(), full.width(), full.height());
    let sc = |img: &Rgb32FImage| img.width() as f32 / full.width() as f32;
    let tmp = std::env::temp_dir().join("ferrotype-bench");
    std::fs::create_dir_all(&tmp).unwrap();

    // Opening and browsing.
    b.case("open RAW (decode+demosaic)", || crate::load::load(&file).unwrap(), px);
    b.case("thumbnail RAW 320", || crate::load::load_quick(&file, 320).unwrap(), px);
    b.case("camera curve", || crate::load::camera_curve(&file, &full), |c| c.iter().flatten().copied().collect());
    if b.only.as_ref().is_none_or(|o| "open JPEG open 16-bit TIFF".contains(o.as_str())) {
        // Made with the benchmark's own build: the files only need to be the same size each time.
        let jpg = tmp.join("big.jpg");
        crate::save_output(develop::render(&full, &Params::default(), 1.0), &jpg, 92).unwrap();
        b.case("open JPEG", || crate::load::load(&jpg).unwrap(), px);
        let tif = tmp.join("big.tif");
        crate::save_output(develop::render(&full, &Params::default(), 1.0), &tif, 92).unwrap();
        b.case("open 16-bit TIFF", || crate::load::load(&tif).unwrap(), px);
    }
    // Opening a photo in the app: the decode, the preview sizes, the camera's curve and the Before picture.
    b.case("open a photo", || crate::app::Opened::read(&file).unwrap(), |o| o.check());
    if b.only.as_ref().is_none_or(|o| "open a photo kept decoded".contains(o.as_str())) {
        // One that is kept decoded: opened lately, or read ahead while its neighbour was on screen.
        let mut kept = crate::app::Kept::default();
        kept.put(file.clone(), crate::app::stamp(&file).unwrap(), crate::app::Opened::read(&file).unwrap(), None);
        b.case("open a photo kept decoded", || kept.get(&file, crate::app::stamp(&file).unwrap()).unwrap(), |o| o.check());
    }
    // Stepping to the next photo in the folder, up to its first picture. It was read ahead, and its preview
    // rendered with its saved settings, while the photo before was on screen.
    for (name, p) in [("unedited", Params::default()), ("heavy edits", heavy())] {
        let name = format!("step to the next photo, {name}");
        if b.only.as_ref().is_some_and(|o| !name.contains(o.as_str())) {
            continue;
        }
        let at = crate::app::stamp(&file).unwrap();
        let mut o = crate::app::Opened::read(&file).unwrap();
        let p = o.with_cam_curve(p);
        o.warm_up(&p);
        let mut kept = crate::app::Kept::default();
        kept.put(file.clone(), at, o, None);
        b.case(&name, || {
            let o = kept.get(&file, crate::app::stamp(&file).unwrap()).unwrap();
            let r = o.first_picture(&p);
            kept.put(file.clone(), at, o, None); // back for the next run
            r
        }, |r| r.check());
    }
    let prev = b.case("fit 1400", || crate::load::fit(&full, 1400), px).unwrap_or_else(|| crate::load::fit(&full, 1400));
    let draft = crate::load::fit(&full, 700);
    // The looks panel: every preset rendered small, each time a photo opens.
    if b.only.as_ref().is_none_or(|o| "preset thumbnails, all looks".contains(o.as_str())) {
        let small = crate::load::fit(&prev, 96);
        let looks = crate::presets::builtin();
        eprintln!("{} looks", looks.len());
        b.case("preset thumbnails, all looks", || looks.iter().map(|(_, p)| develop::render(&small, &Params::default().with_look_of(&Params { border: Default::default(), ..p.clone() }), 0.05)).collect::<Vec<_>>(), |v| v.iter().flat_map(|i| i.as_raw().iter().copied()).collect());
    }

    // Develop.
    let p0 = Params::default();
    let ph = heavy();
    let mut pn = Params::default();
    pn.neg.enabled = true;
    let mut pa = heavy();
    pa.agx = true;
    b.case("preview 1400 default", || develop::render(&prev, &p0, sc(&prev)), px);
    let shown = b.case("preview 1400 heavy", || develop::render(&prev, &ph, sc(&prev)), px).unwrap_or_else(|| develop::render(&prev, &ph, sc(&prev)));
    b.case("draft 700 heavy (slider drag)", || develop::render(&draft, &ph, sc(&draft)), px);
    b.case("preview 1400 negative", || develop::render(&prev, &pn, sc(&prev)), px);
    b.case("preview 1400 heavy AgX", || develop::render(&prev, &pa, sc(&prev)), px);
    b.case("full default", || develop::render(&full, &p0, 1.0), px);
    b.case("full heavy", || develop::render(&full, &ph, 1.0), px);
    b.case("full negative", || develop::render(&full, &pn, 1.0), px);
    // Film-layer grain (colour, three layers) and halation with the remjet off, on top of the heavy edit.
    let mut pf = heavy();
    (pf.gr_type, pf.hal_film, pf.hal_remjet) = (crate::film::GrainType::Colour, true, false);
    let mut ps = heavy();
    ps.gr_type = crate::film::GrainType::Cubic;
    b.case("preview 1400 heavy film", || develop::render(&prev, &pf, sc(&prev)), px);
    b.case("draft 700 heavy film", || develop::render(&draft, &pf, sc(&draft)), px);
    b.case("full heavy film", || develop::render(&full, &pf, 1.0), px);
    b.case("full heavy silver grain", || develop::render(&full, &ps, 1.0), px);
    b.case("auto tone", || develop::auto_tone(&prev, &p0), |p| vec![p.exposure, p.contrast, p.highlights, p.shadows, p.whites, p.blacks]);
    b.case("auto WB", || develop::auto_wb(&prev), |w| vec![w.0, w.1]);
    b.case("scopes", || crate::scopes::build(&shown), |s| s.wave.pixels.iter().chain(&s.parade.pixels).chain(&s.vector.pixels).flat_map(|c| c.to_array().map(f32::from)).collect());

    // One frame of the preview as the app makes it: the render (through the stage cache, as the app's are), the
    // histogram and the texture pixels. While a slider is dragged that is the 700 px draft, once per step; when
    // it is let go, the 1400 px preview. Each step changes the one setting, as a drag does.
    {
        use std::sync::Arc;
        let (prev, draft) = (Arc::new(prev.clone()), Arc::new(draft.clone()));
        let fw = full.width();
        let frame = |src: &Arc<Rgb32FImage>, p: &Params, c: &mut develop::Cache| crate::app::render_preview(src, fw, p, None, false, 0, None, false, c);
        let part = |shape| vec![develop::MaskPart { shape, op: develop::MaskOp::Add, invert: false }];
        let mut pm = heavy();
        pm.masks = vec![
            develop::Mask { parts: part(develop::Shape::Linear { a: [0.5, 0.2], b: [0.5, 0.7] }), adj: Params { exposure: -0.6, ..Params::default() }, ..Default::default() },
            develop::Mask { parts: part(develop::Shape::Radial { c: [0.4, 0.5], rx: 0.25, ry: 0.2, angle: 0.0, feather: 50.0 }), adj: Params { exposure: 0.5, clarity: 20.0, ..Params::default() }, ..Default::default() },
        ];
        let mut pneg = Params::default();
        pneg.neg.enabled = true;
        (pneg.contrast, pneg.clarity) = (10.0, 10.0);
        type Set = fn(&mut Params, f32);
        let drags: [(&str, &Params, Set); 11] = [
            ("Exposure", &ph, |p, d| p.exposure += d * 0.02),
            ("Contrast", &ph, |p, d| p.contrast += d),
            ("Clarity", &ph, |p, d| p.clarity += d),
            ("Vignette", &ph, |p, d| p.vig += d),
            ("Sharpening", &ph, |p, d| p.sh_amt += d),
            ("Rotate", &ph, |p, d| p.t_rot += d * 0.1),
            ("Exposure, unedited photo", &p0, |p, d| p.exposure += d * 0.02),
            ("Contrast, unedited photo", &p0, |p, d| p.contrast += d),
            ("Contrast, negative", &pneg, |p, d| p.contrast += d),
            ("Contrast, 2 masks", &pm, |p, d| p.contrast += d),
            ("a mask's Exposure, 2 masks", &pm, |p, d| p.masks[1].adj.exposure += d * 0.02),
        ];
        for (name, base, set) in drags {
            let at = |i: usize| {
                let mut q = base.clone();
                set(&mut q, (i % 2) as f32);
                q
            };
            let mut c = develop::Cache::default();
            b.steps(&format!("drag {name}"), |i| frame(&draft, &at(i), &mut c), |r| r.check());
        }
        // Letting go: the 1400 px preview, whose cache holds the picture from before the drag.
        for (name, base, set) in drags.into_iter().filter(|d| ["Exposure", "Contrast", "Sharpening", "Contrast, unedited photo"].contains(&d.0)) {
            let at = |i: usize| {
                let mut q = base.clone();
                set(&mut q, (i % 2) as f32);
                q
            };
            let mut c = develop::Cache::default();
            b.steps(&format!("let go of {name}"), |i| frame(&prev, &at(i), &mut c), |r| r.check());
        }
        // Opening a photo: nothing kept yet.
        b.case("first frame, 1400 heavy", || frame(&prev, &ph, &mut develop::Cache::default()), |r| r.check());
        // Stepping to the next photo: nothing kept of this picture, but the buffers of the one before.
        let twins = [prev.clone(), Arc::new(prev.as_ref().clone())];
        let mut c = develop::Cache::default();
        b.steps("first frame of the next photo, 1400 heavy", |i| frame(&twins[i % 2], &ph, &mut c), |r| r.check());
    }

    // Building blocks, on a full-size luminance plane.
    let lum: Vec<f32> = full.as_raw().chunks(3).map(|c| develop::luma([c[0], c[1], c[2]])).collect();
    let (fw, fh) = (full.width() as usize, full.height() as usize);
    b.case("blur full-size sigma 1", || develop::blur(&lum, fw, fh, 1.0), |v| v.clone());
    b.case("blur full-size sigma 3", || develop::blur(&lum, fw, fh, 3.0), |v| v.clone());
    b.case("blur full-size sigma 70", || develop::blur(&lum, fw, fh, 70.0), |v| v.clone());

    // Export.
    let o = crate::ExportOpts::default();
    let out = tmp.join("out.jpg");
    let read = |p: &Path| std::fs::read(p).unwrap().iter().map(|v| *v as f32).collect::<Vec<f32>>();
    b.case("export full JPEG heavy", || { let _ = std::fs::remove_file(&out); crate::write_export(&full, &ph, &o, &out, &file).unwrap() }, |_| read(&out));
    let o2 = crate::ExportOpts { long_edge: 2048, ..crate::ExportOpts::default() };
    b.case("export 2048 JPEG heavy", || { let _ = std::fs::remove_file(&out); crate::write_export(&full, &ph, &o2, &out, &file).unwrap() }, |_| read(&out));
    let outt = tmp.join("out.tif");
    let o3 = crate::ExportOpts { ext: "tif", ..crate::ExportOpts::default() };
    b.case("export full TIFF default", || { let _ = std::fs::remove_file(&outt); crate::write_export(&full, &p0, &o3, &outt, &file).unwrap() }, |_| read(&outt));
}

/// The GPU path, timed apart from `bench_all` (which runs with the GPU off, so what it checks doesn't depend on
/// the machine). `FERROTYPE_GPU=force` is set, so a software GPU (lavapipe) counts. Each case prints the whole
/// render and the same without the time spent waiting for the GPU: what is left is our own work, including
/// handing the picture over and fetching it back.
#[test]
#[ignore]
fn bench_gpu() {
    let Some(file) = std::env::var_os("BENCH_FILE").map(PathBuf::from) else { return };
    // SAFETY: set before any other thread reads the environment in this test.
    unsafe { std::env::set_var("FERROTYPE_GPU", "force") };
    let b = Bench {
        runs: std::env::var("BENCH_RUNS").ok().and_then(|v| v.parse().ok()).unwrap_or(5),
        out: std::env::var_os("BENCH_OUT").map(PathBuf::from),
        only: std::env::var("BENCH_ONLY").ok(),
    };
    let full = crate::load::load(&file).unwrap();
    let sc = |img: &Rgb32FImage| img.width() as f32 / full.width() as f32;
    let (prev, draft) = (crate::load::fit(&full, 1400), crate::load::fit(&full, 700));
    let ph = heavy();
    let waited = || crate::gpu::WAITED_NS.swap(0, std::sync::atomic::Ordering::Relaxed) as f64 / 1e6;
    for (name, img) in [("GPU: draft 700 heavy", &draft), ("GPU: preview 1400 heavy", &prev), ("GPU: full heavy", &full)] {
        if b.only.as_ref().is_some_and(|o| !name.contains(o.as_str())) {
            continue;
        }
        let mut r = develop::render(img, &ph, sc(img));
        waited();
        let (mut whole, mut ours) = (vec![], vec![]);
        for _ in 0..b.runs {
            let s = Instant::now();
            r = develop::render(img, &ph, sc(img));
            let t = s.elapsed().as_secs_f64() * 1e3;
            whole.push(t);
            ours.push(t - waited());
        }
        b.report(name, whole, || px(&r));
        b.report(&format!("{name}, without the wait for the GPU"), ours, || px(&r));
    }
    eprintln!("{}", crate::gpu::status());
}

/// The benchmark measures the CPU pipeline: the GPU path depends on the machine.
fn develop_on_cpu() {
    // SAFETY: set before any other thread reads the environment in this test.
    unsafe { std::env::set_var("FERROTYPE_GPU", "off") };
}
