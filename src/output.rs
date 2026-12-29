//! Finishing an export: exact canvas sizes (print, social), watermark, file names from a pattern,
//! and the small set of camera and film details written into exports when asked.
use crate::develop::Params;
use crate::lens::Shot;
use image::Rgb32FImage;
use std::path::Path;

mod png_rows;
mod scale;

/// Paper sizes in inches (short side, long side).
pub const PAPERS: &[(&str, f32, f32)] = &[
    ("4 × 6 in", 4.0, 6.0),
    ("5 × 7 in", 5.0, 7.0),
    ("8 × 10 in", 8.0, 10.0),
    ("8.5 × 11 in", 8.5, 11.0),
    ("11 × 14 in", 11.0, 14.0),
    ("13 × 19 in", 13.0, 19.0),
    ("A5", 5.83, 8.27),
    ("A4", 8.27, 11.69),
    ("A3", 11.69, 16.54),
    ("A3+", 13.0, 19.0),
    ("30 × 40 cm", 11.81, 15.75),
    ("50 × 70 cm", 19.69, 27.56),
];

/// Paper preview (soft proof): how a print on this paper roughly looks. Paper white and ink black
/// (display sRGB, 0–1) and how much colour the paper holds. An approximation, not an ICC printer profile.
pub const PROOF_PAPERS: &[(&str, [f32; 3], f32, f32)] = &[
    ("Glossy", [0.97, 0.97, 0.98], 0.03, 1.0),
    ("Lustre", [0.95, 0.95, 0.94], 0.05, 0.95),
    ("Matte", [0.94, 0.93, 0.91], 0.11, 0.85),
    ("Fine-art rag", [0.95, 0.93, 0.88], 0.13, 0.82),
    ("Newsprint", [0.86, 0.85, 0.80], 0.22, 0.55),
];

/// Squeeze display pixels into the paper's range: lifted blacks, paper-tinted whites, less saturation.
pub fn proof(px: &mut [f32], paper: usize) {
    use rayon::prelude::*;
    let Some(&(_, white, black, sat)) = PROOF_PAPERS.get(paper) else { return };
    px.par_chunks_mut(3).for_each(|p| {
        let y = 0.2126 * p[0] + 0.7152 * p[1] + 0.0722 * p[2];
        for c in 0..3 {
            let v = (y + (p[c] - y) * sat).clamp(0.0, 1.0);
            p[c] = black + v * (white[c] - black);
        }
    });
}

/// One-click export sets: name, canvas (0 = keep the photo's shape), long edge, JPEG quality.
pub const SETS: &[(&str, [u32; 2], u32, u8)] = &[
    ("Instagram", [1080, 1350], 0, 90),
    ("Story", [1080, 1920], 0, 90),
    ("Portfolio", [0, 0], 2048, 90),
];

/// Fit `img` inside a `w`×`h` canvas (turned to match the photo's orientation when `turn`), on white or black;
/// with `fill`, crop to cover the canvas instead.
pub fn fit_canvas(img: Rgb32FImage, mut w: u32, mut h: u32, turn: bool, white: bool, fill: bool) -> Rgb32FImage {
    let (iw, ih) = img.dimensions();
    if turn && (iw > ih) != (w > h) && w != h {
        std::mem::swap(&mut w, &mut h);
    }
    let k = if fill { (w as f32 / iw as f32).max(h as f32 / ih as f32) } else { (w as f32 / iw as f32).min(h as f32 / ih as f32) };
    let (sw, sh) = (((iw as f32 * k).round() as u32).max(1), ((ih as f32 * k).round() as u32).max(1));
    // A long panorama filling a small print is mostly cut off: do that first, or the whole of it is enlarged.
    if fill && sw as u64 * sh as u64 > 8 * w as u64 * h as u64 {
        let (cw, ch) = (((w as f32 / k).ceil() as u32).clamp(1, iw), ((h as f32 / k).ceil() as u32).clamp(1, ih));
        // Cut down to nothing smaller (a picture of a pixel or two on a long canvas): scaled as it is, or this
        // came back here for ever.
        if (cw, ch) != (iw, ih) {
            let part = image::imageops::crop_imm(&img, (iw - cw) / 2, (ih - ch) / 2, cw, ch).to_image();
            return fit_canvas(part, w, h, false, white, fill);
        }
    }
    let scaled = scale::catmull_rom(&img, sw, sh);
    scale::laid_on(w, h, [if white { 1.0 } else { 0.0 }; 3], &scaled, (w as i64 - sw as i64) / 2, (h as i64 - sh as i64) / 2)
}

/// `fit_canvas` as it was, with the `image` crate's resize on one core: what the tests hold the new one to.
#[cfg(test)]
fn fit_canvas_plain(img: Rgb32FImage, mut w: u32, mut h: u32, turn: bool, white: bool, fill: bool) -> Rgb32FImage {
    let (iw, ih) = img.dimensions();
    if turn && (iw > ih) != (w > h) && w != h {
        std::mem::swap(&mut w, &mut h);
    }
    let k = if fill { (w as f32 / iw as f32).max(h as f32 / ih as f32) } else { (w as f32 / iw as f32).min(h as f32 / ih as f32) };
    let (sw, sh) = (((iw as f32 * k).round() as u32).max(1), ((ih as f32 * k).round() as u32).max(1));
    if fill && sw as u64 * sh as u64 > 8 * w as u64 * h as u64 {
        let (cw, ch) = (((w as f32 / k).ceil() as u32).clamp(1, iw), ((h as f32 / k).ceil() as u32).clamp(1, ih));
        let part = image::imageops::crop_imm(&img, (iw - cw) / 2, (ih - ch) / 2, cw, ch).to_image();
        return fit_canvas_plain(part, w, h, false, white, fill);
    }
    let scaled = image::imageops::resize(&img, sw, sh, image::imageops::FilterType::CatmullRom);
    let mut out = Rgb32FImage::from_pixel(w, h, image::Rgb([if white { 1.0 } else { 0.0 }; 3]));
    image::imageops::replace(&mut out, &scaled, (w as i64 - sw as i64) / 2, (h as i64 - sh as i64) / 2);
    out
}

/// The watermark's logo, if there is one, can be read. Without this a mistyped name printed a whole roll unmarked.
pub fn check_logo(logo: &str) -> Result<(), String> {
    let logo = logo.trim();
    if logo.is_empty() {
        return Ok(());
    }
    let r = image::ImageReader::open(logo).and_then(|r| r.with_guessed_format()).map_err(|e| e.to_string()).and_then(|r| r.into_dimensions().map_err(|e| e.to_string()));
    r.map(drop).map_err(|e| format!("the watermark's logo {logo} can't be read ({e})"))
}

/// Text or logo in a corner (0 bottom right, 1 bottom left, 2 top right, 3 top left, 4 centre).
/// `size` is the mark's height as a percentage of the photo's short side; `opacity` 0–100.
pub fn watermark(img: &mut Rgb32FImage, text: &str, logo: &str, pos: u8, size: f32, opacity: f32) {
    let (w, h) = img.dimensions();
    let short = w.min(h) as f32;
    let mark_h = (short * size / 100.0).max(8.0);
    let a = (opacity / 100.0).clamp(0.0, 1.0);
    // The mark as (rgb, alpha) rows.
    let mark: Option<(u32, u32, Vec<[f32; 4]>)> = if !logo.trim().is_empty() {
        image::open(logo.trim()).ok().map(|l| {
            let l = l.to_rgba32f();
            let mw = ((l.width() as f32 * mark_h / l.height() as f32).round() as u32).max(1);
            let l = image::imageops::resize(&l, mw, mark_h as u32, image::imageops::FilterType::CatmullRom);
            (l.width(), l.height(), l.pixels().map(|p| p.0).collect())
        })
    } else if !text.trim().is_empty() {
        let px = mark_h;
        let cw = (px * 0.62 * text.chars().count() as f32 + px) as u32;
        let ch = (px * 1.4) as u32;
        let mut canvas = Rgb32FImage::new(cw, ch);
        crate::develop::draw_text(&mut canvas, text.trim(), cw as f32 / 2.0, ch as f32 / 2.0, px, 1.0);
        // Trim to the ink so corners line up with the margin.
        let cov = |x: u32, y: u32| canvas.get_pixel(x, y).0[0];
        let cols: Vec<u32> = (0..cw).filter(|x| (0..ch).any(|y| cov(*x, y) > 0.0)).collect();
        let rows: Vec<u32> = (0..ch).filter(|y| (0..cw).any(|x| cov(x, *y) > 0.0)).collect();
        match (cols.first(), cols.last(), rows.first(), rows.last()) {
            (Some(&x0), Some(&x1), Some(&y0), Some(&y1)) => {
                let (mw, mh) = (x1 - x0 + 1, y1 - y0 + 1);
                Some((mw, mh, (0..mh).flat_map(|y| (0..mw).map(move |x| (x, y))).map(|(x, y)| { let c = cov(x + x0, y + y0); [1.0, 1.0, 1.0, c] }).collect()))
            }
            _ => None,
        }
    } else {
        None
    };
    let Some((mw, mh, px)) = mark else { return };
    let m = (short * 0.03) as i64;
    let (x0, y0) = match pos {
        1 => (m, h as i64 - mh as i64 - m),
        2 => (w as i64 - mw as i64 - m, m),
        3 => (m, m),
        4 => ((w as i64 - mw as i64) / 2, (h as i64 - mh as i64) / 2),
        _ => (w as i64 - mw as i64 - m, h as i64 - mh as i64 - m),
    };
    for y in 0..mh {
        for x in 0..mw {
            let (tx, ty) = (x0 + x as i64, y0 + y as i64);
            if tx < 0 || ty < 0 || tx >= w as i64 || ty >= h as i64 {
                continue;
            }
            let s = px[(y * mw + x) as usize];
            let k = s[3] * a;
            if k > 0.0 {
                let d = img.get_pixel_mut(tx as u32, ty as u32);
                d.0 = [0, 1, 2].map(|c| d.0[c] + (s[c].clamp(0.0, 1.0) - d.0[c]) * k);
            }
        }
    }
}

/// The film stock's full name when the photo is a converted negative.
pub fn stock_name(p: &Params) -> Option<String> {
    p.neg.enabled.then(|| crate::negative::STOCKS.iter().find(|s| s.id == p.neg.stock).map(crate::negative::full_name)).flatten()
}

/// Tokens for file-name patterns, with what each one gives.
pub const NAME_TOKENS: &[(&str, &str)] = &[
    ("{name}", "original name"), ("{n}", "number 001, 002…"), ("{date}", "date taken 2026-10-26"), ("{time}", "time taken 142530"),
    ("{camera}", "camera"), ("{lens}", "lens"), ("{iso}", "ISO"), ("{focal}", "focal length 35mm"), ("{aperture}", "f-number f2.8"),
    ("{shutter}", "shutter 1-250s"), ("{roll}", "roll"), ("{stock}", "film stock"),
];

/// A file name (no extension) from a pattern using `NAME_TOKENS`.
/// An empty pattern keeps the original name.
pub fn file_name(pattern: &str, path: &Path, n: usize, roll: &str, p: &Params, shot: &Shot) -> String {
    let base = crate::export_stem(path);
    if pattern.trim().is_empty() {
        return base;
    }
    // Date taken from EXIF; the file's date when the photo has none.
    let taken: Vec<&str> = shot.taken.split([':', ' ', 'T', '-']).collect();
    let exif_date = (taken.len() >= 6 && taken[0].len() == 4).then(|| format!("{}-{}-{}", taken[0], taken[1], taken[2]));
    let time = if taken.len() >= 6 { format!("{}{}{}", taken[3], taken[4], taken[5].chars().take(2).collect::<String>()) } else { String::new() };
    let date = exif_date.unwrap_or_else(|| file_date(path));
    let num = |v: f32, pre: &str, post: &str| if v > 0.0 { format!("{pre}{}{post}", (v * 10.0).round() / 10.0) } else { String::new() };
    let shutter = if shot.shutter <= 0.0 { String::new() } else if shot.shutter < 0.5 { format!("1-{}s", (1.0 / shot.shutter).round()) } else { format!("{}s", (shot.shutter * 10.0).round() / 10.0) };
    let camera = if shot.model.to_lowercase().starts_with(&shot.make.to_lowercase()) { shot.model.clone() } else { format!("{} {}", shot.make, shot.model) };
    let out = pattern
        .replace("{name}", &base)
        .replace("{n}", &format!("{n:03}"))
        .replace("{date}", &date)
        .replace("{time}", &time)
        .replace("{roll}", roll.trim())
        .replace("{stock}", &stock_name(p).unwrap_or_default())
        .replace("{camera}", camera.trim())
        .replace("{lens}", shot.lens.trim())
        .replace("{iso}", &num(shot.iso, "ISO", ""))
        .replace("{focal}", &num(shot.focal, "", "mm"))
        .replace("{aperture}", &num(shot.fnum, "f", ""))
        .replace("{shutter}", &shutter);
    // Safe on every file system; collapse what empty fields leave behind.
    let clean: String = out.chars().map(|c| if c.is_alphanumeric() || " -_.()+".contains(c) { c } else { '-' }).collect();
    let mut s = clean.split_whitespace().collect::<Vec<_>>().join(" ");
    while s.contains("--") {
        s = s.replace("--", "-");
    }
    let s = s.trim_matches(|c: char| c == '-' || c == ' ' || c == '_').to_string();
    if s.is_empty() { base } else { s }
}

/// The file's modification date, YYYY-MM-DD.
pub(crate) fn file_date(path: &Path) -> String {
    std::fs::metadata(crate::load::copy_of(path).as_deref().unwrap_or(path)).and_then(|m| m.modified()).ok()
        .map(|t| {
            let days = t.duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() / 86400).unwrap_or(0) as i64;
            // Civil date from days since 1970 (Howard Hinnant's algorithm).
            let z = days + 719468;
            let era = z.div_euclid(146097);
            let doe = z - era * 146097;
            let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
            let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
            let mp = (5 * doy + 2) / 153;
            let d = doy - (153 * mp + 2) / 5 + 1;
            let m = if mp < 10 { mp + 3 } else { mp - 9 };
            format!("{:04}-{:02}-{:02}", yoe + era * 400 + if m <= 2 { 1 } else { 0 }, m, d)
        }).unwrap_or_default()
}

/// What an export carries besides pixels. Camera details only when asked for (`ExportOpts::meta`); never GPS
/// or serial numbers. The colour profile always, when the export isn't plain sRGB.
#[derive(Clone, Default)]
pub struct Embed {
    /// A TIFF-structured EXIF block (see `exif_tiff`), empty = none.
    pub exif: Vec<u8>,
    /// An XMP packet (see `xmp_packet`), empty = none.
    pub xmp: String,
    /// An ICC profile, empty = sRGB, untagged.
    pub icc: Vec<u8>,
    pub dpi: Option<u16>,
}

enum Val {
    Ascii(String),
    Short(u16),
    Long(u32),
    Rational(u32, u32),
    Rationals(Vec<(u32, u32)>),
    Bytes(Vec<u8>),
}

/// n/d with small integers, as cameras write them: 1/125 s, 28/10 for f/2.8.
fn rational(v: f32) -> (u32, u32) {
    if v <= 0.0 {
        return (0, 1);
    }
    if v < 1.0 {
        let inv = 1.0 / v;
        if (inv - inv.round()).abs() < 0.02 * inv {
            return (1, inv.round() as u32);
        }
    }
    ((v * 1000.0).round() as u32, 1000)
}

/// The camera details as a TIFF-structured EXIF block (little-endian): description, make, model and software in
/// IFD0; exposure time, f-number, ISO, date taken, focal length and lens in the Exif IFD. For a JPEG APP1 segment
/// (after "Exif\0\0") or a PNG eXIf chunk.
#[cfg(test)]
pub fn exif_tiff(shot: &Shot, description: &str) -> Vec<u8> {
    exif_tiff_with(shot, description, &Rights::default())
}

/// Who made the photo and who may use it: the photographer's details (saved once, in Metadata) and the photo's
/// own title and caption. Written into exports as EXIF Artist and Copyright and as XMP / IPTC Core fields.
#[derive(Clone, Default, PartialEq, Debug, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Rights {
    pub creator: String,
    pub copyright: String,
    pub email: String,
    pub url: String,
    pub usage: String,
    #[serde(skip)]
    pub title: String,
    #[serde(skip)]
    pub caption: String,
}

impl Rights {
    fn path() -> Option<std::path::PathBuf> {
        Some(crate::keys::dirs_config()?.join("metadata.json"))
    }

    /// The photographer's saved details.
    pub fn load() -> Rights {
        Self::path().and_then(|p| std::fs::read_to_string(p).ok()).and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
    }

    pub fn save(&self) -> Result<(), String> {
        let p = Self::path().ok_or("no settings folder")?;
        let _ = std::fs::create_dir_all(p.parent().unwrap_or(&p));
        crate::keep_if_damaged::<Rights>(&p).map_err(|e| e.to_string())?;
        crate::write_atomic(&p, serde_json::to_string_pretty(self).unwrap_or_default().as_bytes()).map_err(|e| e.to_string())
    }

    /// The saved details plus this photo's title and caption. `{year}` in the copyright becomes this year.
    pub fn for_photo(p: &Params) -> Rights {
        let mut r = Rights::load();
        r.copyright = r.copyright.replace("{year}", &crate::output::this_year());
        (r.title, r.caption) = (p.title.trim().to_string(), p.caption.trim().to_string());
        r
    }

    pub fn is_empty(&self) -> bool {
        [&self.creator, &self.copyright, &self.email, &self.url, &self.usage, &self.title, &self.caption].iter().all(|v| v.trim().is_empty())
    }
}

/// The current year, from the system clock (UTC).
pub fn this_year() -> String {
    let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
    // Days since 1970 → civil year (Howard Hinnant's algorithm, year part only).
    let z = (secs / 86_400) as i64 + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let y = yoe + era * 400 + if mp >= 10 { 1 } else { 0 };
    y.to_string()
}

/// Output sharpening for the medium: an unsharp mask whose radius suits a screen (0) or a print at `dpi`
/// (matte paper spreads ink more, so it gets a wider radius than glossy). `kind` 1 screen, 2 matte, 3 glossy;
/// `amt` 0 low, 1 standard, 2 high.
pub fn sharpen_for_output(img: &mut Rgb32FImage, kind: u8, amt: u8, dpi: f32) {
    let k = (dpi / 300.0).clamp(0.5, 2.0);
    let (sigma, amounts) = match kind {
        1 => (0.6, [0.25, 0.45, 0.7]),
        2 => (1.1 * k, [0.5, 0.8, 1.2]),
        _ => (0.8 * k, [0.4, 0.65, 1.0]),
    };
    let a = amounts[amt.min(2) as usize];
    let (w, h) = (img.width() as usize, img.height() as usize);
    if w < 3 || h < 3 {
        return;
    }
    // Sharpen brightness only, so edges don't pick up colour fringes. Not clipped here: a wide-gamut export
    // still holds colours outside sRGB (as values below 0 or above 1) until it is converted to its space.
    use rayon::prelude::*;
    let mut y = vec![0f32; w * h];
    y.par_chunks_mut(w).zip(img.par_chunks(w * 3)).for_each(|(y, row)| {
        for (y, p) in y.iter_mut().zip(row.chunks_exact(3)) {
            *y = crate::develop::luma([p[0], p[1], p[2]]);
        }
    });
    let b = gauss(&y, w, h, sigma);
    let rows = (&mut **img).par_chunks_mut(w * 3).zip(y.par_chunks(w)).zip(b.par_chunks(w));
    rows.for_each(|((row, y), b)| {
        for ((px, y), b) in row.chunks_exact_mut(3).zip(y).zip(b) {
            let d = (*y - *b) * a;
            px[0] += d;
            px[1] += d;
            px[2] += d;
        }
    });
}

/// A small Gaussian blur (the pipeline's `blur` is built for wide radii): along the rows, then down the columns,
/// with the row's (or column's) end repeated past the edge.
///
/// Every number is the same sum in the same order as when each was worked out on its own (`gauss_plain`, which
/// the tests hold this to): the weights are gone through one at a time, each over a whole row at once.
fn gauss(v: &[f32], w: usize, h: usize, sigma: f32) -> Vec<f32> {
    let r = (sigma * 3.0).ceil().max(1.0) as usize;
    let k: Vec<f32> = (-(r as i64)..=r as i64).map(|i| (-(i * i) as f32 / (2.0 * sigma * sigma)).exp()).collect();
    let sum: f32 = k.iter().sum();
    let k: Vec<f32> = k.iter().map(|x| x / sum).collect();
    // What a sum starts from.
    let nothing: f32 = std::iter::empty::<f32>().sum();
    use rayon::prelude::*;
    // (Each sum's first step is written without a look at what is there: fresh memory that is read before it is
    // written is paid for twice.)
    let mut across = vec![0f32; w * h];
    across.par_chunks_mut(w.max(1)).zip(v.par_chunks(w.max(1))).for_each(|(out, src)| {
        // Away from the ends no place is past an edge.
        if w > 2 * r {
            let inner = w - 2 * r;
            for (j, kv) in k.iter().enumerate() {
                if j == 0 {
                    for (o, s) in out[r..r + inner].iter_mut().zip(&src[j..j + inner]) {
                        *o = nothing + *s * *kv;
                    }
                } else {
                    for (o, s) in out[r..r + inner].iter_mut().zip(&src[j..j + inner]) {
                        *o += *s * *kv;
                    }
                }
            }
        }
        for x in (0..r.min(w)).chain(w.saturating_sub(r).max(r.min(w))..w) {
            let mut t = nothing;
            for (j, kv) in k.iter().enumerate() {
                t += src[(x + j).saturating_sub(r).min(w - 1)] * *kv;
            }
            out[x] = t;
        }
    });
    let mut out = vec![0f32; w * h];
    out.par_chunks_mut(w.max(1)).enumerate().for_each(|(y, out)| {
        for (j, kv) in k.iter().enumerate() {
            let from = (y + j).saturating_sub(r).min(h - 1) * w;
            if j == 0 {
                for (o, s) in out.iter_mut().zip(&across[from..from + w]) {
                    *o = nothing + *s * *kv;
                }
            } else {
                for (o, s) in out.iter_mut().zip(&across[from..from + w]) {
                    *o += *s * *kv;
                }
            }
        }
    });
    out
}

/// `sharpen_for_output` and its blur as they were, one number at a time: what the tests hold the new ones to.
#[cfg(test)]
fn sharpen_for_output_plain(img: &mut Rgb32FImage, kind: u8, amt: u8, dpi: f32) {
    let k = (dpi / 300.0).clamp(0.5, 2.0);
    let (sigma, amounts) = match kind {
        1 => (0.6, [0.25, 0.45, 0.7]),
        2 => (1.1 * k, [0.5, 0.8, 1.2]),
        _ => (0.8 * k, [0.4, 0.65, 1.0]),
    };
    let a = amounts[amt.min(2) as usize];
    let (w, h) = (img.width() as usize, img.height() as usize);
    if w < 3 || h < 3 {
        return;
    }
    let y: Vec<f32> = img.pixels().map(|p| crate::develop::luma(p.0)).collect();
    let b = gauss_plain(&y, w, h, sigma);
    for (i, px) in img.pixels_mut().enumerate() {
        let d = (y[i] - b[i]) * a;
        px.0 = px.0.map(|v| v + d);
    }
}

#[cfg(test)]
fn gauss_plain(v: &[f32], w: usize, h: usize, sigma: f32) -> Vec<f32> {
    let r = (sigma * 3.0).ceil().max(1.0) as i64;
    let k: Vec<f32> = (-r..=r).map(|i| (-(i * i) as f32 / (2.0 * sigma * sigma)).exp()).collect();
    let sum: f32 = k.iter().sum();
    let k: Vec<f32> = k.iter().map(|x| x / sum).collect();
    use rayon::prelude::*;
    let pass = |src: &[f32], horiz: bool| -> Vec<f32> {
        (0..w * h).into_par_iter().map(|i| {
            let (x, y) = ((i % w) as i64, (i / w) as i64);
            k.iter().enumerate().map(|(j, kv)| {
                let d = j as i64 - r;
                let (xx, yy) = if horiz { ((x + d).clamp(0, w as i64 - 1), y) } else { (x, (y + d).clamp(0, h as i64 - 1)) };
                src[yy as usize * w + xx as usize] * kv
            }).sum()
        }).collect()
    };
    pass(&pass(v, true), false)
}

/// `exif_tiff`, plus the creator (Artist) and copyright from `r`.
pub fn exif_tiff_with(shot: &Shot, description: &str, r: &Rights) -> Vec<u8> {
    let mut ifd0: Vec<(u16, Val)> = vec![];
    for (tag, v) in [(0x010Eu16, description), (0x010F, shot.make.as_str()), (0x0110, shot.model.as_str()), (0x0131, "Ferrotype"), (0x013B, r.creator.as_str()), (0x8298, r.copyright.as_str())] {
        if !v.trim().is_empty() {
            // A JPEG has room for 64 KB of all this together. The XMP next to it holds the long version.
            let v = v.trim();
            ifd0.push((tag, Val::Ascii(v[..v.floor_char_boundary(8000)].to_string())));
        }
    }
    let mut exif: Vec<(u16, Val)> = vec![];
    if shot.shutter > 0.0 {
        let (n, d) = rational(shot.shutter);
        exif.push((0x829A, Val::Rational(n, d)));
    }
    if shot.fnum > 0.0 {
        exif.push((0x829D, Val::Rational((shot.fnum * 10.0).round() as u32, 10)));
    }
    if shot.iso > 0.0 {
        exif.push((0x8827, Val::Short(shot.iso.round().min(65535.0) as u16)));
    }
    if shot.taken.trim().len() >= 10 {
        exif.push((0x9003, Val::Ascii(shot.taken.trim().to_string())));
    }
    if shot.focal > 0.0 {
        exif.push((0x920A, Val::Rational((shot.focal * 10.0).round() as u32, 10)));
    }
    if !shot.lens.trim().is_empty() {
        exif.push((0xA434, Val::Ascii(shot.lens.trim().to_string())));
    }
    // GPS IFD: version 2.3, latitude and longitude as degrees, minutes, seconds, and altitude.
    let mut gps: Vec<(u16, Val)> = vec![];
    if let Some(g) = shot.gps.filter(|g| g.lat.is_finite() && g.lon.is_finite()) {
        let dms = |v: f64| {
            let a = v.abs();
            let (d, m) = (a.floor(), (a - a.floor()) * 60.0);
            vec![(d as u32, 1), (m.floor() as u32, 1), (((m - m.floor()) * 60.0 * 10000.0).round() as u32, 10000)]
        };
        gps.push((0x0000, Val::Bytes(vec![2, 3, 0, 0])));
        gps.push((0x0001, Val::Ascii(if g.lat >= 0.0 { "N" } else { "S" }.into())));
        gps.push((0x0002, Val::Rationals(dms(g.lat))));
        gps.push((0x0003, Val::Ascii(if g.lon >= 0.0 { "E" } else { "W" }.into())));
        gps.push((0x0004, Val::Rationals(dms(g.lon))));
        if let Some(e) = g.ele.filter(|e| e.is_finite()) {
            gps.push((0x0005, Val::Bytes(vec![(e < 0.0) as u8])));
            gps.push((0x0006, Val::Rationals(vec![((e.abs() * 10.0).round() as u32, 10)])));
        }
    }
    let has_exif = !exif.is_empty();
    let has_gps = !gps.is_empty();
    if has_exif {
        ifd0.push((0x8769, Val::Long(0))); // offset filled in below
    }
    if has_gps {
        ifd0.push((0x8825, Val::Long(0)));
    }
    let ifd_size = |n: usize| 2 + 12 * n + 4;
    let exif_at = 8 + ifd_size(ifd0.len());
    let gps_at = exif_at + if has_exif { ifd_size(exif.len()) } else { 0 };
    let mut data_at = gps_at + if has_gps { ifd_size(gps.len()) } else { 0 };
    let (mut head, mut data) = (b"II*\0".to_vec(), vec![]);
    head.extend_from_slice(&8u32.to_le_bytes());
    let mut write_ifd = |head: &mut Vec<u8>, entries: &[(u16, Val)]| {
        head.extend_from_slice(&(entries.len() as u16).to_le_bytes());
        for (tag, v) in entries {
            head.extend_from_slice(&tag.to_le_bytes());
            let (typ, count, bytes): (u16, u32, Vec<u8>) = match v {
                Val::Ascii(t) => {
                    let mut b = t.as_bytes().to_vec();
                    b.push(0);
                    (2, b.len() as u32, b)
                }
                Val::Short(x) => (3, 1, x.to_le_bytes().to_vec()),
                Val::Long(x) => (4, 1, match *tag {
                    0x8769 => (exif_at as u32).to_le_bytes().to_vec(),
                    0x8825 => (gps_at as u32).to_le_bytes().to_vec(),
                    _ => x.to_le_bytes().to_vec(),
                }),
                Val::Rational(n, d) => (5, 1, [n.to_le_bytes(), d.to_le_bytes()].concat()),
                Val::Rationals(v) => (5, v.len() as u32, v.iter().flat_map(|(n, d)| [n.to_le_bytes(), d.to_le_bytes()].concat()).collect()),
                Val::Bytes(b) => (1, b.len() as u32, b.clone()),
            };
            head.extend_from_slice(&typ.to_le_bytes());
            head.extend_from_slice(&count.to_le_bytes());
            if bytes.len() <= 4 {
                let mut val = [0u8; 4];
                val[..bytes.len()].copy_from_slice(&bytes);
                head.extend_from_slice(&val);
            } else {
                head.extend_from_slice(&(data_at as u32).to_le_bytes());
                data_at += bytes.len() + bytes.len() % 2;
                data.extend_from_slice(&bytes);
                if bytes.len() % 2 == 1 {
                    data.push(0); // offsets stay even, as TIFF asks
                }
            }
        }
        head.extend_from_slice(&0u32.to_le_bytes());
    };
    // Tags in ascending order within each IFD.
    ifd0.sort_by_key(|e| e.0);
    write_ifd(&mut head, &ifd0);
    if has_exif {
        write_ifd(&mut head, &exif);
    }
    if has_gps {
        write_ifd(&mut head, &gps);
    }
    head.extend(data);
    head
}

/// An EXIF APP1 segment for a JPEG: see `exif_tiff`.
#[cfg(test)]
pub fn exif_segment(shot: &Shot, description: &str) -> Vec<u8> {
    let mut body = b"Exif\0\0".to_vec();
    body.extend(exif_tiff(shot, description));
    segment(0xE1, &body)
}

/// The same details as an XMP packet, plus keywords: what TIFF and PNG exports carry (and what Lightroom, Bridge
/// and exiftool read from them).
#[cfg(test)]
pub fn xmp_packet(shot: &Shot, description: &str, keywords: &[String]) -> String {
    xmp_packet_with(shot, description, keywords, &Rights::default())
}

/// `xmp_packet`, plus title, creator, copyright, usage terms and contact details (IPTC Core), as Lightroom writes them.
pub fn xmp_packet_with(shot: &Shot, description: &str, keywords: &[String], r: &Rights) -> String {
    let mut attrs = vec![("xmp:CreatorTool", "Ferrotype".to_string())];
    let mut add = |k: &'static str, v: String| {
        if !v.trim().is_empty() {
            attrs.push((k, v));
        }
    };
    add("tiff:Make", shot.make.trim().to_string());
    add("tiff:Model", shot.model.trim().to_string());
    add("exifEX:LensModel", shot.lens.trim().to_string());
    add("aux:Lens", shot.lens.trim().to_string());
    let rat = |v: f32| { let (n, d) = rational(v); format!("{n}/{d}") };
    if shot.shutter > 0.0 {
        add("exif:ExposureTime", rat(shot.shutter));
    }
    if shot.fnum > 0.0 {
        add("exif:FNumber", format!("{}/10", (shot.fnum * 10.0).round()));
    }
    if shot.focal > 0.0 {
        add("exif:FocalLength", format!("{}/10", (shot.focal * 10.0).round()));
    }
    // "2026:05:04 12:00:00" → "2026-05-04T12:00:00"
    let t = shot.taken.trim();
    if t.len() >= 19 && t.is_ascii() {
        add("exif:DateTimeOriginal", format!("{}T{}", t[..10].replace(':', "-"), &t[11..19]));
    }
    if let Some(g) = shot.gps.filter(|g| g.lat.is_finite() && g.lon.is_finite()) {
        // XMP writes GPS as "DDD,MM.mmmmmmK".
        let dm = |v: f64, pos: char, neg: char| { let a = v.abs(); format!("{},{:.6}{}", a.floor(), (a - a.floor()) * 60.0, if v >= 0.0 { pos } else { neg }) };
        add("exif:GPSVersionID", "2.3.0.0".into());
        add("exif:GPSLatitude", dm(g.lat, 'N', 'S'));
        add("exif:GPSLongitude", dm(g.lon, 'E', 'W'));
        if let Some(e) = g.ele.filter(|e| e.is_finite()) {
            add("exif:GPSAltitudeRef", if e < 0.0 { "1" } else { "0" }.into());
            add("exif:GPSAltitude", format!("{}/10", (e.abs() * 10.0).round()));
        }
    }
    let mut x = String::from("<?xpacket begin=\"\u{feff}\" id=\"W5M0MpCehiHzreSzNTczkc9d\"?>\n<x:xmpmeta xmlns:x=\"adobe:ns:meta/\">\n<rdf:RDF xmlns:rdf=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\">\n");
    x += "<rdf:Description rdf:about=\"\" xmlns:xmp=\"http://ns.adobe.com/xap/1.0/\" xmlns:dc=\"http://purl.org/dc/elements/1.1/\" xmlns:tiff=\"http://ns.adobe.com/tiff/1.0/\" xmlns:exif=\"http://ns.adobe.com/exif/1.0/\" xmlns:exifEX=\"http://cipa.jp/exif/1.0/\" xmlns:aux=\"http://ns.adobe.com/exif/1.0/aux/\" xmlns:xmpRights=\"http://ns.adobe.com/xap/1.0/rights/\" xmlns:Iptc4xmpCore=\"http://iptc.org/std/Iptc4xmpCore/1.0/xmlns/\"";
    for (k, v) in &attrs {
        x += &format!("\n  {k}=\"{}\"", crate::xmp::escape(v));
    }
    x += ">\n";
    if shot.iso > 0.0 {
        x += &format!("<exif:ISOSpeedRatings><rdf:Seq><rdf:li>{}</rdf:li></rdf:Seq></exif:ISOSpeedRatings>\n", shot.iso.round());
    }
    let alt = |tag: &str, v: &str| format!("<{tag}><rdf:Alt><rdf:li xml:lang=\"x-default\">{}</rdf:li></rdf:Alt></{tag}>\n", crate::xmp::escape(v.trim()));
    if !r.title.trim().is_empty() {
        x += &alt("dc:title", &r.title);
    }
    if !r.creator.trim().is_empty() {
        x += &format!("<dc:creator><rdf:Seq><rdf:li>{}</rdf:li></rdf:Seq></dc:creator>\n", crate::xmp::escape(r.creator.trim()));
    }
    if !r.copyright.trim().is_empty() {
        x += &alt("dc:rights", &r.copyright);
        x += "<xmpRights:Marked>True</xmpRights:Marked>\n";
    }
    if !r.usage.trim().is_empty() {
        x += &alt("xmpRights:UsageTerms", &r.usage);
    }
    if !r.email.trim().is_empty() || !r.url.trim().is_empty() {
        x += "<Iptc4xmpCore:CreatorContactInfo rdf:parseType=\"Resource\">";
        if !r.email.trim().is_empty() {
            x += &format!("<Iptc4xmpCore:CiEmailWork>{}</Iptc4xmpCore:CiEmailWork>", crate::xmp::escape(r.email.trim()));
        }
        if !r.url.trim().is_empty() {
            x += &format!("<Iptc4xmpCore:CiUrlWork>{}</Iptc4xmpCore:CiUrlWork>", crate::xmp::escape(r.url.trim()));
        }
        x += "</Iptc4xmpCore:CreatorContactInfo>\n";
    }
    if !description.trim().is_empty() {
        x += &format!("<dc:description><rdf:Alt><rdf:li xml:lang=\"x-default\">{}</rdf:li></rdf:Alt></dc:description>\n", crate::xmp::escape(description.trim()));
    }
    let kws: Vec<&String> = keywords.iter().filter(|k| !k.trim().is_empty()).collect();
    if !kws.is_empty() {
        x += "<dc:subject><rdf:Bag>";
        for k in kws {
            x += &format!("<rdf:li>{}</rdf:li>", crate::xmp::escape(k.trim()));
        }
        x += "</rdf:Bag></dc:subject>\n";
    }
    x += "</rdf:Description>\n</rdf:RDF>\n</x:xmpmeta>\n<?xpacket end=\"w\"?>";
    x
}

/// JPEG APP segments for everything in `e` except the DPI (the encoder writes that): EXIF, XMP and the ICC
/// profile (split over several APP2 segments when it is larger than one can hold).
pub fn jpeg_segments(e: &Embed) -> Vec<u8> {
    let mut out = vec![];
    if !e.exif.is_empty() {
        let mut body = b"Exif\0\0".to_vec();
        body.extend_from_slice(&e.exif);
        out.extend(segment(0xE1, &body));
    }
    if !e.xmp.is_empty() && e.xmp.len() < 65_000 {
        let mut body = b"http://ns.adobe.com/xap/1.0/\0".to_vec();
        body.extend_from_slice(e.xmp.as_bytes());
        out.extend(segment(0xE1, &body));
    }
    // (No profile is over 16 MB; the pieces are numbered in one byte.)
    if !e.icc.is_empty() && e.icc.len() <= 255 * 65_519 {
        let chunks: Vec<&[u8]> = e.icc.chunks(65_519).collect();
        for (i, c) in chunks.iter().enumerate() {
            let mut body = b"ICC_PROFILE\0".to_vec();
            body.push(i as u8 + 1);
            body.push(chunks.len() as u8);
            body.extend_from_slice(c);
            out.extend(segment(0xE2, &body));
        }
    }
    out
}

/// A 16-bit TIFF with the XMP packet (camera details and keywords) and ICC profile from `e`.
pub fn write_tiff(img: &image::ImageBuffer<image::Rgb<u16>, Vec<u16>>, path: &Path, e: &Embed) -> Result<(), String> {
    use tiff::encoder::{Rational, TiffEncoder, colortype::RGB16};
    use tiff::tags::{ResolutionUnit, Tag};
    let mut f = std::io::BufWriter::new(std::fs::File::create(path).map_err(|e| e.to_string())?);
    let mut enc = TiffEncoder::new(&mut f).map_err(|e| e.to_string())?;
    let mut im = enc.new_image::<RGB16>(img.width(), img.height()).map_err(|e| e.to_string())?;
    let err = |e: tiff::TiffError| e.to_string();
    {
        let d = im.encoder();
        d.write_tag(Tag::Software, "Ferrotype").map_err(err)?;
        if !e.xmp.is_empty() {
            d.write_tag(Tag::Unknown(700), e.xmp.as_bytes()).map_err(err)?;
        }
        if !e.icc.is_empty() {
            d.write_tag(Tag::Unknown(34675), &e.icc[..]).map_err(err)?;
        }
    }
    if let Some(dpi) = e.dpi {
        im.resolution(ResolutionUnit::Inch, Rational { n: dpi as u32, d: 1 });
    }
    im.write_data(img.as_raw()).map_err(err)?;
    // What is still in the buffer may be what a full disk has no room for: dropping it would say nothing.
    std::io::Write::flush(&mut f).map_err(|e| e.to_string())
}

/// A 32-bit float EXR, what merged photos are kept as. A file that can't be finished is removed.
pub fn write_exr(img: Rgb32FImage, path: &Path) -> Result<(), String> {
    let _out = crate::saver::output(path);
    let write = || {
        let mut f = std::io::BufWriter::new(std::fs::File::create(path)?);
        image::DynamicImage::ImageRgb32F(img).write_to(&mut f, image::ImageFormat::OpenExr).map_err(std::io::Error::other)?;
        std::io::Write::flush(&mut f)
    };
    write().map_err(|e| {
        let _ = std::fs::remove_file(path);
        crate::saver::why(&e)
    })
}

/// An 8-bit PNG with an eXIf chunk, the XMP packet (iTXt) and the ICC profile from `e` (an sRGB chunk when none).
pub fn write_png(img: &image::RgbImage, path: &Path, e: &Embed) -> Result<(), String> {
    let f = std::fs::File::create(path).map_err(|e| e.to_string())?;
    let mut info = png::Info::with_size(img.width(), img.height());
    info.color_type = png::ColorType::Rgb;
    info.bit_depth = png::BitDepth::Eight;
    if e.icc.is_empty() {
        info.srgb = Some(png::SrgbRenderingIntent::Perceptual);
    } else {
        info.icc_profile = Some(std::borrow::Cow::Owned(e.icc.clone()));
    }
    if !e.exif.is_empty() {
        info.exif_metadata = Some(std::borrow::Cow::Owned(e.exif.clone()));
    }
    if let Some(dpi) = e.dpi {
        let ppm = (dpi as f32 / 0.0254).round() as u32;
        info.pixel_dims = Some(png::PixelDimensions { xppu: ppm, yppu: ppm, unit: png::Unit::Meter });
    }
    let mut enc = png::Encoder::with_info(std::io::BufWriter::new(f), info).map_err(|e| e.to_string())?;
    if !e.xmp.is_empty() {
        enc.add_itxt_chunk("XML:com.adobe.xmp".into(), e.xmp.clone()).map_err(|e| e.to_string())?;
    }
    let mut w = enc.write_header().map_err(|e| e.to_string())?;
    // The picture's rows as the crate's own `write_image_data` filters them, compressed on every core
    // (`png_rows`): the same pixels for a reader, other bytes in the file.
    let data = png_rows::idat(img.as_raw(), img.width() as usize)?;
    for part in data.chunks(i32::MAX as usize) {
        w.write_chunk(png::chunk::IDAT, part).map_err(|e| e.to_string())?;
    }
    w.finish().map_err(|e| e.to_string())
}

/// `write_png` as it was, the picture filtered and compressed by the `png` crate as one stream on one core: what
/// the tests hold the new one to.
#[cfg(test)]
fn write_png_plain(img: &image::RgbImage, path: &Path, e: &Embed) -> Result<(), String> {
    let f = std::fs::File::create(path).map_err(|e| e.to_string())?;
    let mut info = png::Info::with_size(img.width(), img.height());
    info.color_type = png::ColorType::Rgb;
    info.bit_depth = png::BitDepth::Eight;
    if e.icc.is_empty() {
        info.srgb = Some(png::SrgbRenderingIntent::Perceptual);
    } else {
        info.icc_profile = Some(std::borrow::Cow::Owned(e.icc.clone()));
    }
    if !e.exif.is_empty() {
        info.exif_metadata = Some(std::borrow::Cow::Owned(e.exif.clone()));
    }
    if let Some(dpi) = e.dpi {
        let ppm = (dpi as f32 / 0.0254).round() as u32;
        info.pixel_dims = Some(png::PixelDimensions { xppu: ppm, yppu: ppm, unit: png::Unit::Meter });
    }
    let mut enc = png::Encoder::with_info(std::io::BufWriter::new(f), info).map_err(|e| e.to_string())?;
    if !e.xmp.is_empty() {
        enc.add_itxt_chunk("XML:com.adobe.xmp".into(), e.xmp.clone()).map_err(|e| e.to_string())?;
    }
    let mut w = enc.write_header().map_err(|e| e.to_string())?;
    w.write_image_data(img.as_raw()).map_err(|e| e.to_string())?;
    w.finish().map_err(|e| e.to_string())
}

/// What `image` does to turn a float sample into an integer one (`normalize_float`): NaN and anything from 1 up
/// is white, below 0 black, rounded half away from zero.
#[inline]
fn quantize(v: f32, max: f32) -> i32 {
    #[allow(clippy::neg_cmp_op_on_partial_ord)]
    let c = if !(v < 1.0) { 1.0 } else { v.max(0.0) };
    // `(c * max).round()`, spelled out so that it runs on all SIMD lanes: plain x86-64 has no instruction for
    // `round`, and a checked float-to-integer cast is done one value at a time.
    let x = c * max;
    // SAFETY: c is from 0 to 1 and never NaN, so x is from 0 to `max` (65535 at most).
    let whole = unsafe { x.to_int_unchecked::<i32>() };
    // Taking the whole part away is exact.
    whole + (x - whole as f32 >= 0.5) as i32
}

/// `DynamicImage::ImageRgb32F(img).to_rgb8()`, the same values, on every core (that runs on one: a sixth of a
/// full-size JPEG export).
pub fn rgb8(img: &image::Rgb32FImage) -> image::RgbImage {
    use rayon::prelude::*;
    let mut out = vec![0u8; img.len()];
    out.par_chunks_mut(1 << 16).zip(img.par_chunks(1 << 16)).for_each(|(o, s)| o.iter_mut().zip(s).for_each(|(o, v)| *o = quantize(*v, 255.0) as u8));
    image::RgbImage::from_raw(img.width(), img.height(), out).expect("size matches")
}

/// `DynamicImage::ImageRgb32F(img).to_rgb16()`, the same values, on every core.
pub fn rgb16(img: &image::Rgb32FImage) -> image::ImageBuffer<image::Rgb<u16>, Vec<u16>> {
    use rayon::prelude::*;
    let mut out = vec![0u16; img.len()];
    out.par_chunks_mut(1 << 16).zip(img.par_chunks(1 << 16)).for_each(|(o, s)| o.iter_mut().zip(s).for_each(|(o, v)| *o = quantize(*v, 65535.0) as u16));
    image::ImageBuffer::from_raw(img.width(), img.height(), out).expect("size matches")
}

/// A JPEG marker segment: FF, marker, big-endian length (which counts itself), body.
pub fn segment(marker: u8, body: &[u8]) -> Vec<u8> {
    let mut s = vec![0xFF, marker];
    s.extend_from_slice(&((body.len() + 2) as u16).to_be_bytes());
    s.extend_from_slice(body);
    s
}

/// Where new segments go: right after the start marker, and after a JFIF header, which must come first.
pub fn insert_at(jpeg: &[u8]) -> usize {
    if jpeg.get(2..4) == Some(&[0xFF, 0xE0]) { 4 + u16::from_be_bytes([jpeg[4], jpeg[5]]) as usize } else { 2 }
}

/// Put segments (one or several, back to back) at `insert_at`.
pub fn insert_segment(jpeg: &[u8], seg: &[u8]) -> Vec<u8> {
    let at = insert_at(jpeg);
    [&jpeg[..at], seg, &jpeg[at..]].concat()
}

#[cfg(test)]
mod tests {
    #[test]
    fn integer_conversion_matches_image() {
        // Every rounding edge of both depths, the specials, and a dense sweep past both ends.
        let mut v: Vec<f32> = vec![f32::NAN, f32::INFINITY, f32::NEG_INFINITY, -0.0, 0.0, 1.0, f32::MIN_POSITIVE, 1e-40, -1e-40, f32::MAX, f32::MIN];
        for k in 0..=65535u32 {
            for d in [255.0f32, 65535.0] {
                let edge = (k as f32 + 0.5) / d;
                v.extend([edge, f32::from_bits(edge.to_bits() - 1), f32::from_bits(edge.to_bits() + 1), k as f32 / d]);
            }
        }
        v.extend((0..200_000).map(|i| i as f32 / 100_000.0 - 0.5));
        v.truncate(v.len() / 3 * 3);
        let img = image::Rgb32FImage::from_raw(v.len() as u32 / 3, 1, v).unwrap();
        assert_eq!(super::rgb8(&img), image::DynamicImage::ImageRgb32F(img.clone()).to_rgb8());
        assert_eq!(super::rgb16(&img), image::DynamicImage::ImageRgb32F(img.clone()).to_rgb16());
    }

    use super::*;

    /// A tiny picture filling a long canvas once came back to `fit_canvas` for ever: cutting it down left it as it was.
    #[test]
    fn fill_of_a_tiny_picture_ends() {
        for (iw, ih, w, h) in [(1, 1, 43, 5), (2, 1, 49, 2), (1, 1, 3, 32), (2, 1, 23, 1)] {
            let img = Rgb32FImage::from_pixel(iw, ih, image::Rgb([0.5, 0.25, 0.125]));
            let out = fit_canvas(img, w, h, false, false, true);
            assert_eq!(out.dimensions(), (w, h));
            assert!(out.pixels().all(|p| (p.0[0] - 0.5).abs() < 1e-3), "{iw}x{ih} on {w}x{h}");
        }
    }

    #[test]
    fn copyright_and_contact_are_written() {
        let r = Rights { creator: "Ana Silva".into(), copyright: "© 2026 Ana Silva".into(), email: "ana@example.com".into(), url: "https://ana.example".into(), usage: "All rights reserved".into(), title: "Harbour at dusk".into(), caption: String::new() };
        let x = xmp_packet_with(&Shot::default(), "", &[], &r);
        for want in ["<dc:creator><rdf:Seq><rdf:li>Ana Silva</rdf:li>", "<dc:rights><rdf:Alt><rdf:li xml:lang=\"x-default\">© 2026 Ana Silva", "<Iptc4xmpCore:CiEmailWork>ana@example.com", "<dc:title>", "xmpRights:UsageTerms"] {
            assert!(x.contains(want), "missing {want} in {x}");
        }
        let e = exif_tiff_with(&Shot::default(), "", &r);
        let has = |s: &str| e.windows(s.len()).any(|w| w == s.as_bytes());
        assert!(has("Ana Silva") && has("© 2026 Ana Silva"));
        assert!(Rights::default().is_empty());
        assert_eq!(this_year().len(), 4);
    }

    #[test]
    fn output_sharpening_adds_edge_contrast() {
        let mut img = Rgb32FImage::from_fn(32, 8, |x, _| image::Rgb([if x < 16 { 0.3 } else { 0.6 }; 3]));
        sharpen_for_output(&mut img, 1, 1, 300.0);
        assert!(img.get_pixel(15, 4).0[0] < 0.3 && img.get_pixel(16, 4).0[0] > 0.6, "{:?} {:?}", img.get_pixel(15, 4), img.get_pixel(16, 4));
        assert!((img.get_pixel(2, 4).0[0] - 0.3).abs() < 1e-4, "flat areas are left alone");
        // A colour outside sRGB (a negative channel, as a wide-gamut render holds it) survives sharpening.
        let mut wide = Rgb32FImage::from_pixel(16, 16, image::Rgb([0.9, -0.2, 0.1]));
        sharpen_for_output(&mut wide, 1, 2, 300.0);
        assert!(wide.get_pixel(8, 8).0[1] < -0.19, "{:?}", wide.get_pixel(8, 8));
    }

    #[test]
    fn names_from_a_pattern() {
        let p = Params { neg: crate::negative::NegParams { enabled: true, stock: "portra400".into(), ..Default::default() }, ..Default::default() };
        let shot = Shot { make: "Nikon".into(), model: "F3".into(), ..Default::default() };
        let n = file_name("Roll {roll} - {n} - {stock} {lens}", Path::new("/x/scan_0007.tif"), 7, "12", &p, &shot);
        assert_eq!(n, "Roll 12 - 007 - Kodak Portra 400");
        assert_eq!(file_name("", Path::new("/x/IMG_1.NEF"), 1, "", &p, &shot), "IMG_1");
        assert_eq!(file_name("{camera}/{name}", Path::new("/x/a.jpg"), 1, "", &Params::default(), &shot), "Nikon F3-a");
        // A broken byte in the EXIF date became a 3-byte replacement character, and cutting it panicked.
        let odd = Shot { taken: "2024:05:06 12:34:\u{FFFD}7".into(), ..Default::default() };
        assert_eq!(file_name("{time}", Path::new("/x/a.jpg"), 1, "", &Params::default(), &odd), "1234-7");
    }

    #[test]
    fn exif_has_the_camera_and_lens() {
        let shot = Shot { make: "Sony".into(), model: "ILCE-7M3".into(), lens: "FE 35mm F1.8".into(), ..Default::default() };
        let seg = exif_segment(&shot, "Roll 3 · Kodak Gold 200");
        let back = crate::lens::parse_exif(&seg[10..]).unwrap();
        assert_eq!((back.make.as_str(), back.model.as_str(), back.lens.as_str()), ("Sony", "ILCE-7M3", "FE 35mm F1.8"));
        assert!(String::from_utf8_lossy(&seg).contains("Kodak Gold 200"));
    }

    #[test]
    fn exif_carries_capture_settings() {
        let shot = Shot { make: String::new(), model: "Nikon FM2".into(), lens: "50mm f/1.8".into(), fnum: 2.8, shutter: 1.0 / 125.0, iso: 1600.0, focal: 50.0, taken: "2026:05:04 12:00:00".into(), ..Default::default() };
        let back = crate::lens::parse_exif(&exif_tiff(&shot, "Roll 12 · Kodak Tri-X 400 at 1600 (+2 push)")).unwrap();
        assert_eq!((back.model.as_str(), back.lens.as_str(), back.taken.as_str()), ("Nikon FM2", "50mm f/1.8", "2026:05:04 12:00:00"));
        assert_eq!((back.fnum, back.iso, back.focal), (2.8, 1600.0, 50.0));
        assert!((back.shutter - 0.008).abs() < 1e-6);
        let x = xmp_packet(&shot, "Roll <12>", &["street".into(), "Lisbon".into()]);
        assert!(x.contains("exif:FNumber=\"28/10\"") && x.contains("<rdf:li>1600</rdf:li>") && x.contains("Roll &lt;12&gt;"));
        assert!(x.contains("<rdf:li>Lisbon</rdf:li>") && x.contains("2026-05-04T12:00:00"));
    }

    #[test]
    fn exif_and_xmp_carry_a_location() {
        let at = crate::geotag::Location { lat: -33.856784, lon: 151.215297, ele: Some(12.5) };
        let shot = Shot { model: "X100V".into(), iso: 200.0, gps: Some(at), ..Default::default() };
        let back = crate::lens::parse_exif(&exif_tiff(&shot, "")).unwrap();
        let g = back.gps.unwrap();
        assert!((g.lat - at.lat).abs() < 1e-6 && (g.lon - at.lon).abs() < 1e-6 && g.ele == Some(12.5), "{g:?}");
        assert_eq!((back.model.as_str(), back.iso), ("X100V", 200.0), "the other IFDs still read");
        let x = xmp_packet(&shot, "", &[]);
        assert!(x.contains("exif:GPSLatitude=\"33,51.407040S\"") && x.contains("exif:GPSLongitude=\"151,12.917820E\""), "{x}");
        assert!(crate::lens::parse_exif(&exif_tiff(&Shot { gps: None, ..shot }, "")).unwrap().gps.is_none());
    }

    #[test]
    fn tiff_and_png_keep_their_metadata() {
        let dir = std::env::temp_dir().join(format!("ferro-meta-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let shot = Shot { model: "Leica M6".into(), iso: 400.0, ..Default::default() };
        let e = Embed { exif: exif_tiff(&shot, "Roll 3"), xmp: xmp_packet(&shot, "Roll 3", &["film".into()]), icc: vec![], dpi: Some(300) };
        let img = image::ImageBuffer::from_pixel(8, 6, image::Rgb([30000u16, 20000, 10000]));
        write_tiff(&img, &dir.join("a.tif"), &e).unwrap();
        let t = std::fs::read(dir.join("a.tif")).unwrap();
        assert!(String::from_utf8_lossy(&t).contains("Leica M6"));
        assert_eq!(image::open(dir.join("a.tif")).unwrap().to_rgb16().get_pixel(3, 3).0, [30000, 20000, 10000]);
        let rgb8 = image::RgbImage::from_pixel(8, 6, image::Rgb([200, 100, 50]));
        write_png(&rgb8, &dir.join("a.png"), &e).unwrap();
        let p = std::fs::read(dir.join("a.png")).unwrap();
        let s = String::from_utf8_lossy(&p);
        assert!(s.contains("eXIf") && s.contains("XML:com.adobe.xmp") && s.contains("Leica M6"));
        assert_eq!(image::open(dir.join("a.png")).unwrap().to_rgb8().get_pixel(1, 1).0, [200, 100, 50]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Numbers that look random and are the same on every run, from 0 up to 1.
    fn rng(seed: u64) -> impl FnMut() -> f32 {
        let mut s = seed | 1;
        move || {
            s ^= s << 13;
            s ^= s >> 7;
            s ^= s << 17;
            (s >> 40) as f32 / (1u64 << 24) as f32
        }
    }

    fn bits(i: &Rgb32FImage) -> Vec<u32> {
        i.as_raw().iter().map(|v| v.to_bits()).collect()
    }

    #[test]
    fn the_small_blur_is_the_one_worked_out_a_number_at_a_time() {
        let mut r = rng(7);
        // Sizes narrower and lower than the blur reaches, and wide ones; zeros of both signs.
        for (w, h) in [(1usize, 1usize), (2, 5), (5, 2), (3, 3), (7, 4), (8, 9), (13, 1), (1, 13), (40, 27), (129, 65)] {
            let v: Vec<f32> = (0..w * h).map(|i| match i % 7 { 0 => 0.0, 1 => -0.0, 2 => -r(), _ => r() * 1.5 }).collect();
            for sigma in [0.4f32, 0.6, 0.8, 1.1, 1.6, 2.2] {
                let (new, old) = (gauss(&v, w, h, sigma), gauss_plain(&v, w, h, sigma));
                assert!(new.iter().map(|x| x.to_bits()).eq(old.iter().map(|x| x.to_bits())), "{w}x{h}, sigma {sigma}");
            }
        }
    }

    #[test]
    fn print_sharpening_gives_the_picture_it_gave_before() {
        let mut r = rng(23);
        let mut changed = 0;
        for (w, h) in [(3u32, 3u32), (2, 9), (9, 2), (4, 7), (33, 20), (130, 61)] {
            let img = Rgb32FImage::from_fn(w, h, |x, y| image::Rgb([if (x / 4 + y / 3) % 2 == 0 { 0.3 } else { r() }, r() * 1.4 - 0.2, if x % 5 == 0 { -0.0 } else { r() }]));
            for kind in 0..=3u8 {
                for amt in 0..=3u8 {
                    for dpi in [72.0f32, 300.0, 600.0] {
                        let (mut new, mut old) = (img.clone(), img.clone());
                        sharpen_for_output(&mut new, kind, amt, dpi);
                        sharpen_for_output_plain(&mut old, kind, amt, dpi);
                        assert!(bits(&new) == bits(&old), "{w}x{h}, kind {kind}, amount {amt}, {dpi} dpi");
                        changed += (bits(&new) != bits(&img)) as usize;
                    }
                }
            }
        }
        assert!(changed > 100);
    }

    #[test]
    fn a_photo_is_fitted_on_its_canvas_as_before() {
        let mut r = rng(5);
        let mut seen = 0;
        for (iw, ih) in [(60u32, 40u32), (40, 60), (50, 50), (400, 20), (1, 1), (7, 90)] {
            let img = Rgb32FImage::from_fn(iw, ih, |x, _| image::Rgb([r() * 1.3 - 0.1, if x % 3 == 0 { 0.0 } else { r() }, r()]));
            for (w, h) in [(108u32, 135u32), (135, 108), (60, 40), (40, 60), (30, 30), (9, 5), (61, 41), (200, 30)] {
                for (turn, white, fill) in [(false, true, false), (true, false, false), (false, false, true), (true, true, true)] {
                    let (new, old) = (fit_canvas(img.clone(), w, h, turn, white, fill), fit_canvas_plain(img.clone(), w, h, turn, white, fill));
                    assert!(new.dimensions() == old.dimensions() && bits(&new) == bits(&old), "{iw}x{ih} on {w}x{h}, turn {turn}, white {white}, fill {fill}");
                    seen += 1;
                }
            }
        }
        assert_eq!(seen, 6 * 8 * 4);
    }

    #[test]
    fn canvas_and_watermark() {
        let img = Rgb32FImage::from_pixel(300, 200, image::Rgb([0.2; 3]));
        let c = fit_canvas(img, 1080, 1350, false, true, false);
        assert_eq!(c.dimensions(), (1080, 1350));
        assert_eq!(c.get_pixel(5, 5).0, [1.0; 3]); // padded white
        assert!((c.get_pixel(540, 675).0[0] - 0.2).abs() < 0.01);
        let mut m = Rgb32FImage::from_pixel(400, 300, image::Rgb([0.0; 3]));
        watermark(&mut m, "© Ferrotype", "", 0, 6.0, 80.0);
        let lit = m.pixels().filter(|p| p.0[0] > 0.3).count();
        assert!(lit > 50);
        assert!(m.get_pixel(10, 10).0[0] == 0.0); // only the bottom-right corner
    }

    /// A PNG file's parts in order: each one's four-letter name and what it holds.
    fn png_parts(file: &[u8]) -> Vec<(String, Vec<u8>)> {
        assert_eq!(&file[..8], &[0x89, b'P', b'N', b'G', 13, 10, 26, 10]);
        let (mut at, mut parts) = (8, vec![]);
        while at < file.len() {
            let n = u32::from_be_bytes(file[at..at + 4].try_into().unwrap()) as usize;
            parts.push((String::from_utf8_lossy(&file[at + 4..at + 8]).to_string(), file[at + 8..at + 8 + n].to_vec()));
            at += 12 + n;
        }
        assert_eq!(at, file.len());
        parts
    }

    #[test]
    fn a_png_made_on_every_core_is_the_same_file_but_for_how_its_picture_is_packed() {
        use std::io::Read;
        let dir = std::env::temp_dir().join(format!("ferro-png-rows-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let shot = Shot { model: "Leica M6".into(), iso: 400.0, ..Default::default() };
        let full = Embed { exif: exif_tiff(&shot, "Roll 3"), xmp: xmp_packet(&shot, "Roll 3", &["film".into()]), icc: vec![], dpi: Some(300) };
        let profiled = Embed { exif: vec![], xmp: String::new(), icc: (0..600u32).map(|i| (i * 7 % 251) as u8).collect(), dpi: None };
        let bare = Embed { exif: vec![], xmp: String::new(), icc: vec![], dpi: None };
        let mut r = rng(11);
        // The last is large enough to be packed in more than one piece.
        for (k, (w, h)) in [(1, 1), (8, 6), (3, 50), (257, 19), (640, 480), (1300, 900)].into_iter().enumerate() {
            let noisy = k % 2 == 0;
            let img = image::RgbImage::from_fn(w, h, |x, y| {
                let n = if noisy { (r() * 256.0) as u32 } else { (r() * 4.0) as u32 };
                image::Rgb([(x / 3 + n) as u8, (y / 2 + n) as u8, ((x + y) / 5 + n) as u8])
            });
            for (e, name) in [(&full, "full"), (&profiled, "profiled"), (&bare, "bare")] {
                let (new, old) = (dir.join("new.png"), dir.join("old.png"));
                write_png(&img, &new, e).unwrap();
                write_png_plain(&img, &old, e).unwrap();
                let (new_file, old_file) = (std::fs::read(&new).unwrap(), std::fs::read(&old).unwrap());
                let (new_parts, old_parts) = (png_parts(&new_file), png_parts(&old_file));
                // Every part but the picture is the same, in the same place.
                let around = |parts: &[(String, Vec<u8>)]| parts.iter().map(|(n, d)| (n.clone(), if n == "IDAT" { vec![] } else { d.clone() })).collect::<Vec<_>>();
                assert_eq!(around(&new_parts), around(&old_parts), "{w} x {h}, {name}");
                // The picture unpacks to the same rows, and its check at the end holds.
                let rows = |parts: &[(String, Vec<u8>)]| {
                    let packed: Vec<u8> = parts.iter().filter(|p| p.0 == "IDAT").flat_map(|p| p.1.clone()).collect();
                    let mut out = vec![];
                    flate2::read::ZlibDecoder::new(&packed[..]).read_to_end(&mut out).unwrap();
                    out
                };
                assert_eq!(rows(&new_parts), rows(&old_parts), "{w} x {h}, {name}");
                // And a reader gets the picture that was written.
                assert_eq!(image::open(&new).unwrap().to_rgb8(), img, "{w} x {h}, {name}");
                // No larger than a hundredth more: a piece starts with nothing before it to look back at.
                assert!(new_file.len() <= old_file.len() + old_file.len() / 100 + 64, "{w} x {h}, {name}: {} against {}", new_file.len(), old_file.len());
            }
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
