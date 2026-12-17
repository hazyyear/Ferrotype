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
        times.sort_by(f64::total_cmp);
        let med = times[times.len() / 2];
        let mut diff = String::new();
        if let Some(dir) = &self.out {
            let v = check(&r);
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
        eprintln!("{name:<32} {med:>9.1} ms   (min {:>8.1})  {diff}", times[0]);
        Some(r)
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
    let prev = b.case("fit 1400", || crate::load::fit(&full, 1400), px).unwrap_or_else(|| crate::load::fit(&full, 1400));
    let draft = crate::load::fit(&full, 700);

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

/// The benchmark measures the CPU pipeline: the GPU path depends on the machine.
fn develop_on_cpu() {
    // SAFETY: set before any other thread reads the environment in this test.
    unsafe { std::env::set_var("FERROTYPE_GPU", "off") };
}
