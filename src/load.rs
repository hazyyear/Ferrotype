//! Decoding: RAW via rawler, everything else via the `image` crate. Output is linear sRGB-primaries f32.
use image::{DynamicImage, ImageDecoder, ImageReader, Rgb32FImage, metadata::Orientation};
use rawler::{decoders::RawDecodeParams, imgop::develop::{ProcessingStep, RawDevelop}, rawsource::RawSource};
use std::path::Path;

pub const OTHER_EXT: &[&str] = &["jpg", "jpeg", "png", "tif", "tiff", "webp", "bmp", "exr", "hdr", "tga", "qoi", "pnm", "jxl", "heic", "heif", "hif", "avif"];

fn ext(path: &Path) -> String {
    path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase()
}

pub fn is_raw(path: &Path) -> bool {
    let e = ext(path);
    // tif/dng are both TIFF containers: DNG goes to rawler, plain TIFF scans to `image`.
    e != "tif" && e != "tiff" && rawler::decoders::supported_extensions().iter().any(|s| s.eq_ignore_ascii_case(&e))
}

/// `is_raw` for a photo or a virtual copy of one (`IMG_0001.NEF.copy2`).
pub fn is_raw_photo(path: &Path) -> bool {
    is_raw(copy_of(path).as_deref().unwrap_or(path))
}

pub fn is_supported(path: &Path) -> bool {
    is_raw(path) || OTHER_EXT.contains(&ext(path).as_str())
}

/// A virtual copy is `IMG_0001.NEF.copy2`: its own sidecar, the original's pixels. Returns the original.
pub fn copy_of(path: &Path) -> Option<std::path::PathBuf> {
    let name = path.file_name()?.to_str()?;
    let (orig, n) = name.rsplit_once(".copy")?;
    (!n.is_empty() && n.bytes().all(|b| b.is_ascii_digit())).then(|| path.with_file_name(orig))
}

/// Sort photos by name, each one's virtual copies right after it in number order (`copy2` … `copy10`; a plain
/// sort put `copy10` before `copy2`, which scrambled strips of ten frames or more).
pub fn sort_photos(files: &mut [std::path::PathBuf]) {
    files.sort_by_cached_key(|p| match copy_of(p) {
        Some(orig) => {
            let n = p.file_name().and_then(|f| f.to_str()).and_then(|f| f.rsplit_once(".copy")).and_then(|(_, n)| n.parse::<u64>().ok());
            (orig, n.unwrap_or(0))
        }
        None => (p.clone(), 0),
    });
}

/// Largest picture `load_other` decodes, as f32: 6 GB, room for a 500 MP scan or our biggest panorama (150 MP).
pub const MAX_DECODE_BYTES: u64 = 6 << 30;

/// Full-quality decode, linear light.
pub fn load(path: &Path) -> Result<Rgb32FImage, String> {
    load_fitted(path, None)
}

/// `load`, or with a size `fit(&load(path)?, size)`: the same picture, value for value, without holding the whole
/// photo as floats on the way when the file is an ordinary 8- or 16-bit one (`small_rgb`).
fn load_fitted(path: &Path, size: Option<u32>) -> Result<Rgb32FImage, String> {
    let real = copy_of(path);
    let path = real.as_deref().unwrap_or(path);
    if std::fs::metadata(path).map_err(unreadable)?.len() == 0 {
        return Err("the file is empty".into());
    }
    // Some decoders give up on a damaged file by panicking.
    let img = crate::app::caught(|| if is_raw(path) { load_raw(path) } else { load_other_fitted(path, true, size) })?;
    if img.is_empty() {
        return Err(damaged("the picture has no size"));
    }
    // (Small already where `load_other_fitted` could do it on the way: then this changes nothing.)
    Ok(match size { Some(s) if img.width().max(img.height()) > s => fit(&img, s), _ => img })
}

fn unreadable(e: std::io::Error) -> String {
    if e.kind() == std::io::ErrorKind::NotFound { "the file isn't there".into() } else { e.to_string() }
}

/// A decoder's complaint, after what it means.
fn damaged(e: impl std::fmt::Display) -> String {
    format!("the file is damaged, or isn't the kind of picture its name says ({e})")
}

fn raw_error(e: rawler::RawlerError) -> String {
    match e {
        rawler::RawlerError::Unsupported { what, make, model, .. } if !make.is_empty() || !model.is_empty() => format!("this kind of RAW file isn't supported yet: {make} {model} ({what})"),
        rawler::RawlerError::Unsupported { .. } => damaged("no picture found in it"),
        rawler::RawlerError::DecoderFailed(e) => damaged(e),
    }
}

fn picture_error(e: image::ImageError) -> String {
    use image::ImageError::*;
    match e {
        // The file ended early, or its contents made no sense.
        IoError(e) if matches!(e.kind(), std::io::ErrorKind::UnexpectedEof | std::io::ErrorKind::InvalidData) => damaged(e),
        Decoding(e) => damaged(e),
        IoError(e) => unreadable(e),
        Unsupported(e) if matches!(e.format_hint(), image::error::ImageFormatHint::Unknown | image::error::ImageFormatHint::PathExtension(_)) => damaged("no picture found in it"),
        // Palette, Lab, 32-bit float greyscale and a few more.
        Unsupported(e) if matches!(e.format_hint(), image::error::ImageFormatHint::Exact(image::ImageFormat::Tiff)) => "this kind of TIFF isn't supported yet: save it again as 8 or 16 bit RGB or greyscale".into(),
        e => e.to_string(),
    }
}

/// Whether a JPEG ends in the middle of its picture: a copy that was cut off. It opens all the same, with the rest
/// of the picture grey.
pub fn cut_short(path: &Path) -> bool {
    let real = copy_of(path);
    let Ok(b) = std::fs::read(real.as_deref().unwrap_or(path)) else { return false };
    if !b.starts_with(&[0xff, 0xd8]) {
        return false;
    }
    // Past the segments before the picture, where a thumbnail has an end of its own.
    let mut at = 2;
    while let Some(m) = b.get(at..at + 4).filter(|m| m[1] != 0xda) {
        if m[0] != 0xff {
            return false;
        }
        at += if m[1] == 0xff { 1 } else { 2 + u16::from_be_bytes([m[2], m[3]]) as usize };
    }
    !b.get(at..).unwrap_or(&[]).windows(2).rev().any(|w| w == [0xff, 0xd9])
}

/// A damaged RAW whose header claims a tag or a picture of many gigabytes ended the app: rawler reserves the
/// memory before it looks for the data. So did one whose list of directories leads back to its start, which rawler
/// follows until the memory is full. This walks the TIFF directories most RAW formats are made of, as rawler does,
/// and refuses what can't be real. Other formats pass.
fn plausible(b: &[u8]) -> Result<(), String> {
    let le = match b.get(..2) { Some(b"II") => true, Some(b"MM") => false, _ => return Ok(()) };
    let u16_ = |i: usize| b.get(i..i + 2).map(|v| if le { u16::from_le_bytes([v[0], v[1]]) } else { u16::from_be_bytes([v[0], v[1]]) } as u64);
    let u32_ = |i: usize| b.get(i..i + 4).map(|v| if le { u32::from_le_bytes([v[0], v[1], v[2], v[3]]) } else { u32::from_be_bytes([v[0], v[1], v[2], v[3]]) } as u64);
    // Checks one directory; returns the ones its tags point at and the one that follows it.
    let directory = |at: usize| -> Result<(Vec<u64>, u64), String> {
        let Some(n) = u16_(at) else { return Ok((vec![], 0)) };
        let mut inner = vec![];
        let (mut w, mut h) = (0, 0);
        for i in 0..n as usize {
            let e = at + 2 + i * 12;
            let (Some(tag), Some(kind), Some(count), Some(long)) = (u16_(e), u16_(e + 2), u32_(e + 4), u32_(e + 8)) else { break };
            let size = match kind { 3 | 8 => 2, 4 | 9 | 11 => 4, 5 | 10 | 12 => 8, _ => 1 };
            if count * size > (4 << 30) {
                return Err(damaged(format!("tag {tag} claims {} GB", (count * size) >> 30)));
            }
            // The first value, which is in the tag itself when they all fit there.
            let first = if count * size <= 4 { e + 8 } else { long as usize };
            let value = match kind { 3 => u16_(first), 4 => u32_(first), _ => None }.unwrap_or(0);
            match tag {
                256 => w = w.max(value),
                257 => h = h.max(value),
                // The other pictures in the file, and the EXIF and GPS directories.
                330 | 34665 | 34853 if kind == 4 => inner.extend((0..count.min(256) as usize).filter_map(|k| u32_(first + k * 4))),
                _ => {}
            }
        }
        if w * h * 12 > MAX_DECODE_BYTES {
            return Err(format!("{w} × {h} px is too big to open"));
        }
        Ok((inner, u32_(at + 2 + n as usize * 12).unwrap_or(0)))
    };
    let mut at = u32_(4).unwrap_or(0);
    let mut seen = vec![];
    while at != 0 {
        if seen.contains(&at) {
            return Err(damaged("its contents go round in a circle"));
        }
        seen.push(at);
        let (inner, next) = directory(at as usize)?;
        for i in inner {
            directory(i as usize)?;
        }
        at = next;
    }
    Ok(())
}

/// A RAW file for its thumbnail or its details, which are a small part of it.
pub(crate) fn raw_source(path: &Path) -> Result<RawSource, String> {
    let src = RawSource::new(path).map_err(unreadable)?;
    plausible(&src).map(|()| src)
}

/// A whole RAW file, read into memory: a file mapped into it, as `raw_source` does, ends the app when a card is
/// pulled out or another program shortens the file halfway through a decode.
fn whole_raw(path: &Path) -> Result<RawSource, String> {
    let b = std::fs::read(path).map_err(unreadable)?;
    plausible(&b)?;
    Ok(RawSource::new_from_shared_vec(b.into()).with_path(path))
}

fn load_raw(path: &Path) -> Result<Rgb32FImage, String> {
    let src = whole_raw(path)?;
    let dec = rawler::get_decoder(&src).map_err(raw_error)?;
    // rawler stops with a panic when the data runs out or makes no sense (a file cut short by a pulled card, a bad
    // copy): that is a damaged file, not a fault in the app, and is said so in words.
    let raw = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| dec.raw_image(&src, &RawDecodeParams::default(), false)))
        .map_err(|_| "the RAW data is damaged or cut short".to_string())?
        .map_err(raw_error)?;
    let orient = upright(orientation(path));
    // Our own demosaicing (RCD, X-Trans) and colour where we handle the sensor; rawler's develop otherwise.
    if let Some(img) = crate::demosaic::develop(&raw) {
        let mut img = DynamicImage::ImageRgb32F(img);
        img.apply_orientation(orient);
        return Ok(img.into_rgb32f());
    }
    // Default steps minus the sRGB gamma: we want linear data.
    let steps: Vec<_> = RawDevelop::default().steps.into_iter().filter(|s| *s != ProcessingStep::SRgb).collect();
    let img = RawDevelop::new_with(&steps).develop_intermediate(&raw).map_err(|e| e.to_string())?;
    let mut img = img.to_dynamic_image().ok_or("unsupported raw layout")?;
    img.apply_orientation(orient);
    Ok(img.into_rgb32f())
}

/// A photo that isn't a RAW. With a size, an ordinary 8- or 16-bit file comes back made small already
/// (`small_rgb`); the others at full size, as without one.
fn load_other_fitted(path: &Path, linearize: bool, size: Option<u32>) -> Result<Rgb32FImage, String> {
    if crate::heif::is(path) {
        return crate::heif::load(path).map(|r| r.0).map_err(|e| if e.starts_with("Invalid input") { damaged(e) } else { e });
    }
    jxl_hook();
    let mut r = ImageReader::open(path).map_err(unreadable)?.with_guessed_format().map_err(unreadable)?;
    // The default 512 MB cap refuses our own panoramas and HDR merges, so the size is checked here instead: with
    // no check, a damaged file whose header claims 60,000 × 60,000 px aborted the whole app reserving 21 GB.
    r.no_limits();
    let mut dec = r.into_decoder().map_err(picture_error)?;
    let (w, h) = dec.dimensions();
    // What it takes once decoded and turned into f32 RGB (12 bytes a pixel), the larger of the two.
    if w as u64 * h as u64 * dec.color_type().bytes_per_pixel().max(12) as u64 > MAX_DECODE_BYTES {
        return Err(format!("{w} × {h} px is too big to open"));
    }
    let orient = dec.orientation().unwrap_or(Orientation::NoTransforms);
    let icc = dec.icc_profile().ok().flatten();
    let mut img = DynamicImage::from_decoder(dec).map_err(picture_error)?;
    img.apply_orientation(orient);
    let hdr = matches!(img, DynamicImage::ImageRgb32F(_) | DynamicImage::ImageRgba32F(_));
    let eight_bit = matches!(img, DynamicImage::ImageRgb8(_) | DynamicImage::ImageRgba8(_) | DynamicImage::ImageLuma8(_) | DynamicImage::ImageLumaA8(_));
    let grey = matches!(img, DynamicImage::ImageLuma8(_) | DynamicImage::ImageLumaA8(_) | DynamicImage::ImageLuma16(_) | DynamicImage::ImageLumaA16(_));
    // The usual case, an 8- or 16-bit sRGB file: straight from the integers to linear through a table, on every
    // core. The same values as converting to float and then linearizing (`linear_rgb` says why).
    if linearize && icc.is_none() && !crate::scanfile::is_linear(path)
        && let Some(out) = size.and_then(|s| small_rgb(&img, s)).or_else(|| linear_rgb(&img, true))
    {
        return Ok(out);
    }
    let mut out = img.into_rgb32f();
    if hdr {
        finite(&mut out);
    }
    if linearize && !hdr {
        // An embedded profile says how to read the values (a scanner's own, Adobe RGB, ProPhoto, a linear one);
        // an untagged raw scan is linear already; everything else is taken as sRGB.
        if icc.as_deref().is_some_and(|icc| crate::colour::input_to_linear(&mut out, icc, grey)) {
            return Ok(out);
        }
        if !crate::scanfile::is_linear(path) {
            linearize_srgb(&mut out, eight_bit);
        }
    }
    Ok(out)
}

/// Renderers' EXRs and some HDR tools leave NaN or infinite pixels; every wide effect (Clarity, Dehaze, masks
/// that read brightness) spread one into a black hole across the picture. NaN becomes black and infinity the
/// largest half-float.
pub(crate) fn finite(img: &mut Rgb32FImage) {
    use rayon::prelude::*;
    img.par_chunks_mut(1 << 14).for_each(|c| {
        for v in c {
            if !v.is_finite() {
                *v = if v.is_nan() { 0.0 } else { v.signum() * 65504.0 };
            }
        }
    });
}

/// JPEG XL through jxl-oxide, registered with the `image` crate once.
fn jxl_hook() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        jxl_oxide::integration::register_image_decoding_hook();
    });
}

/// The EXIF block (TIFF structure) of a non-RAW file, for lens detection.
pub fn exif_block(path: &Path) -> Option<Vec<u8>> {
    if crate::heif::is(path) {
        return crate::heif::exif(path);
    }
    jxl_hook();
    let mut dec = ImageReader::open(path).ok()?.with_guessed_format().ok()?.into_decoder().ok()?;
    dec.exif_metadata().ok()?
}

fn upright(o: u16) -> Orientation {
    Orientation::from_exif(o as u8).unwrap_or(Orientation::NoTransforms)
}

/// How the file says the camera was held: the EXIF orientation, 1 to 8 (1 when it doesn't say). Remembered for
/// each file: opening a photo asks, and so does reading its settings.
pub fn orientation(path: &Path) -> u16 {
    type Known = std::collections::HashMap<std::path::PathBuf, (Option<crate::app::Stamp>, u16)>;
    static KNOWN: std::sync::LazyLock<std::sync::Mutex<Known>> = std::sync::LazyLock::new(Default::default);
    let known = || KNOWN.lock().unwrap_or_else(|e| e.into_inner());
    let real = copy_of(path);
    let path = real.as_deref().unwrap_or(path);
    let at = crate::app::stamp(path);
    if let Some((_, o)) = known().get(path).filter(|k| k.0 == at) {
        return *o;
    }
    let raw = is_raw(path);
    let read = || {
        if raw {
            // The first directory has it in most formats, a few hundred bytes into the file.
            if let Some((Some(o), _)) = tiff_tag(path, 274) {
                return Some(o);
            }
            let src = raw_source(path).ok()?;
            return rawler::get_decoder(&src).ok()?.raw_metadata(&src, &RawDecodeParams::default()).ok()?.exif.orientation;
        }
        Orientation::from_exif_chunk(&exif_block(path)?).map(|o| o.to_exif() as u16)
    };
    // No camera mirrors its RAWs.
    let real = |o: &u16| if raw { matches!(o, 3 | 6 | 8) } else { (1..=8).contains(o) };
    let o = std::panic::catch_unwind(read).ok().flatten().filter(real).unwrap_or(1);
    known().insert(path.to_path_buf(), (at, o));
    o
}

/// The quarter turns clockwise a RAW gets when it opens that it did not get in older versions: they passed the
/// camera's orientation on for DNGs only.
pub fn raw_turns(path: &Path) -> u8 {
    let real = copy_of(path);
    let path = real.as_deref().unwrap_or(path);
    if !is_raw(path) || matches!(ext(path).as_str(), "dng" | "qtk") {
        return 0;
    }
    match orientation(path) { 3 => 2, 6 => 1, 8 => 3, _ => 0 }
}

/// A tag of the first directory of a TIFF or a RAW built like one: its value when it is one short number, and its
/// bytes (none when there are more than 8 MB). Only the file's start and that directory are read.
fn tiff_tag(path: &Path, tag: u16) -> Option<(Option<u16>, Vec<u8>)> {
    use std::io::{Read, Seek, SeekFrom};
    /// Far more than any XMP packet there is.
    const MOST: u64 = 8 << 20;
    let mut f = std::io::BufReader::with_capacity(4096, std::fs::File::open(path).ok()?);
    let mut take = |at: SeekFrom, n: u64| {
        f.seek(at).ok()?;
        let mut b = vec![];
        (&mut f).take(n).read_to_end(&mut b).ok().filter(|_| b.len() as u64 == n)?;
        Some(b)
    };
    let head = take(SeekFrom::Start(0), 8)?;
    // TIFF, then Panasonic's and Olympus's own numbers for it.
    let le = match &head[..4] { b"II*\0" | b"IIU\0" | b"IIRO" | b"IIRS" => true, b"MM\0*" | b"MMOR" => false, _ => return None };
    let u16_ = |b: &[u8]| if le { u16::from_le_bytes([b[0], b[1]]) } else { u16::from_be_bytes([b[0], b[1]]) };
    let u32_ = |b: &[u8]| if le { u32::from_le_bytes([b[0], b[1], b[2], b[3]]) } else { u32::from_be_bytes([b[0], b[1], b[2], b[3]]) };
    let ifd = u32_(&head[4..]) as u64;
    let n = u16_(&take(SeekFrom::Start(ifd), 2)?) as u64;
    let entries = take(SeekFrom::Start(ifd + 2), n * 12)?;
    let e = entries.chunks_exact(12).find(|e| u16_(e) == tag)?;
    let (kind, len) = (u16_(&e[2..]), u32_(&e[4..]) as u64);
    if kind == 3 && len == 1 {
        return Some((Some(u16_(&e[8..])), vec![]));
    }
    Some((None, Some(len).filter(|l| (5..=MOST).contains(l)).and_then(|l| take(SeekFrom::Start(u32_(&e[8..]) as u64), l)).unwrap_or_default()))
}

/// The XMP packet inside a photo, where Lightroom and Bridge keep a JPEG's, TIFF's or DNG's rating, keywords and
/// caption. Only the file's start and index are read.
pub fn embedded_xmp(path: &Path) -> Option<String> {
    use std::io::{Read, Seek, SeekFrom};
    const NAME: &[u8] = b"http://ns.adobe.com/xap/1.0/\0";
    let mut f = std::io::BufReader::with_capacity(4096, std::fs::File::open(path).ok()?);
    let mut take = |at: u64, n: usize| {
        f.seek(SeekFrom::Start(at)).ok()?;
        let mut b = vec![0; n];
        f.read_exact(&mut b).ok().map(|()| b)
    };
    let bytes = if take(0, 2)? == [0xff, 0xd8] {
        let mut at = 2u64;
        loop {
            let m = take(at, 4)?;
            // The segments before the picture; it starts at SOS.
            if m[0] != 0xff || m[1] == 0xda || m[1] == 0xd9 {
                return None;
            }
            let len = u16::from_be_bytes([m[2], m[3]]) as usize;
            if m[1] == 0xe1 && len > 2 + NAME.len() {
                let b = take(at + 4, len - 2)?;
                if b.starts_with(NAME) {
                    break b[NAME.len()..].to_vec();
                }
            }
            at += 2 + len.max(2) as u64;
        }
    } else {
        tiff_tag(path, 700).map(|t| t.1).filter(|b| !b.is_empty())?
    };
    Some(String::from_utf8_lossy(&bytes).into_owned())
}

/// The JPEG a camera stores inside a RAW file (its own rendering), or a smaller thumbnail, upright.
fn embedded_preview(path: &Path) -> Option<DynamicImage> {
    let (mut img, turn) = stored_preview(path)?;
    img.apply_orientation(turn);
    Some(img)
}

/// `embedded_preview` as it is stored, which is as the sensor saw it, and the turn that puts it upright.
fn stored_preview(path: &Path) -> Option<(DynamicImage, Orientation)> {
    let read = || {
        let src = raw_source(path).ok()?;
        let dec = rawler::get_decoder(&src).ok()?;
        let p = RawDecodeParams::default();
        dec.preview_image(&src, &p).ok().flatten().or_else(|| dec.thumbnail_image(&src, &p).ok().flatten())
    };
    let img = std::panic::catch_unwind(read).ok().flatten()?;
    let o = orientation(path);
    // One that is taller than wide although the camera was turned is upright already.
    let done = matches!(o, 5..=8) && img.height() > img.width();
    Some((img, if done { Orientation::NoTransforms } else { upright(o) }))
}

/// Fast small decode for thumbnails: the embedded JPEG preview for RAW files when there is one.
pub fn load_quick(path: &Path, size: u32) -> Result<Rgb32FImage, String> {
    load_quick_toned(path, size).map(|r| r.0)
}

/// `load_quick`, and whether the picture is the camera's own JPEG (already tone-mapped, so a RAW's camera curve
/// must not be applied to it again).
pub fn load_quick_toned(path: &Path, size: u32) -> Result<(Rgb32FImage, bool), String> {
    let real = copy_of(path);
    let path = real.as_deref().unwrap_or(path);
    if is_raw(path)
        && let Some((img, turn)) = stored_preview(path).filter(|i| i.0.width() >= size.min(160))
    {
        let mut img = img.thumbnail(size, size);
        img.apply_orientation(turn);
        return Ok((linear_small(&img), true));
    }
    Ok((quick_full(path, size)?, false))
}

/// The camera's as-shot white balance of a RAW, as kelvin and Adobe-style tint: the colour its white balance makes
/// neutral, through the camera's colour matrix. Read from the header (nothing is decoded) and kept, as it never
/// changes. None for other files and cameras without the numbers.
pub fn shot_wb(path: &Path) -> Option<(f32, f32)> {
    use std::collections::HashMap;
    use std::sync::Mutex;
    static KEPT: Mutex<Option<HashMap<std::path::PathBuf, Option<(f32, f32)>>>> = Mutex::new(None);
    if let Some(v) = KEPT.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert_default().get(path) {
        return *v;
    }
    let v = (|| {
        let real = copy_of(path);
        let file = real.as_deref().unwrap_or(path);
        if !is_raw(file) {
            return None;
        }
        let src = raw_source(file).ok()?;
        let raw = rawler::get_decoder(&src).ok()?.raw_image(&src, &RawDecodeParams::default(), true).ok()?;
        crate::demosaic::shot_xyz(&raw).and_then(crate::develop::temp_tint_of_xyz)
    })();
    KEPT.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert_default().insert(path.to_path_buf(), v);
    v
}

/// The size of the whole photo, from the file's header: nothing is decoded. An upright photo may come out lying down.
pub fn full_size(path: &Path) -> Option<(u32, u32)> {
    let real = copy_of(path);
    let path = real.as_deref().unwrap_or(path);
    if is_raw(path) {
        let src = raw_source(path).ok()?;
        let raw = rawler::get_decoder(&src).ok()?.raw_image(&src, &RawDecodeParams::default(), true).ok()?;
        return Some((raw.width as u32, raw.height as u32));
    }
    jxl_hook();
    ImageReader::open(path).ok()?.with_guessed_format().ok()?.into_dimensions().ok()
}

/// The whole photo, for looking at closely: the JPEG inside a RAW when it is about as large as the photo, which is
/// several times quicker than developing the RAW. And whether it is that JPEG (see `load_quick_toned`).
pub fn load_whole_toned(path: &Path) -> Result<(Rgb32FImage, bool), String> {
    let real = copy_of(path);
    let path = real.as_deref().unwrap_or(path);
    if is_raw(path)
        && let Some((w, h)) = full_size(path)
        && let Some(img) = embedded_preview(path).filter(|i| i.width().max(i.height()) as f32 >= w.max(h) as f32 * 0.9)
    {
        return Ok((linear_small(&img), true));
    }
    Ok((load(path)?, false))
}

/// The last full-size decode that `quick_full` made small: (file, its modified time, long edge, picture).
type Quick = Option<(std::path::PathBuf, Option<std::time::SystemTime>, u32, std::sync::Arc<Rgb32FImage>)>;
static QUICK: std::sync::Mutex<Quick> = std::sync::Mutex::new(None);

/// Bytes of full-size decodes in flight in `quick_full`, and the wait for room.
static IN_FLIGHT: (std::sync::Mutex<u64>, std::sync::Condvar) = (std::sync::Mutex::new(0), std::sync::Condvar::new());
/// How much the decodes running at once may hold.
const QUICK_BUDGET: u64 = 2 << 30;

/// About what decoding `path` at full size holds: the f32 picture and the decoder's own copy. A file whose size
/// can't be read from its header (a RAW without a preview) counts as the whole budget.
fn decode_cost(path: &Path) -> u64 {
    image::ImageReader::open(path).ok().and_then(|r| r.with_guessed_format().ok()).and_then(|r| r.into_dimensions().ok())
        .map_or(QUICK_BUDGET, |(w, h)| w as u64 * h as u64 * 16)
}

fn quick_cached(path: &Path, modified: Option<std::time::SystemTime>, size: u32) -> Option<Rgb32FImage> {
    let last = QUICK.lock().unwrap_or_else(|e| e.into_inner());
    let (p, m, s, img) = last.as_ref()?;
    (p == path && *m == modified && *s >= size).then(|| fit(img, size))
}

/// A small copy of a photo that has no preview (TIFF scans, PNG…), from a full-size decode. Thumbnails and batch
/// jobs run on every core. Decodes run side by side while they fit in `QUICK_BUDGET` together (a folder of camera
/// JPEGs used to decode one at a time); a big one waits until it is alone, which keeps memory to one scan (a
/// 300 MP strip is about 3.5 GB as f32), and the frames of one strip (virtual copies) then share a single decode
/// instead of one each.
fn quick_full(path: &Path, size: u32) -> Result<Rgb32FImage, String> {
    let modified = std::fs::metadata(path).and_then(|m| m.modified()).ok();
    if let Some(img) = quick_cached(path, modified, size) {
        return Ok(img);
    }
    let cost = decode_cost(path).min(QUICK_BUDGET);
    let (lock, room) = &IN_FLIGHT;
    {
        let mut used = lock.lock().unwrap_or_else(|e| e.into_inner());
        while *used > 0 && *used + cost > QUICK_BUDGET {
            used = room.wait(used).unwrap_or_else(|e| e.into_inner());
        }
        *used += cost;
    }
    // Hands the room back however the decode ends.
    struct Release(u64);
    impl Drop for Release {
        fn drop(&mut self) {
            let (lock, room) = &IN_FLIGHT;
            *lock.lock().unwrap_or_else(|e| e.into_inner()) -= self.0;
            room.notify_all();
        }
    }
    let _release = Release(cost);
    // Another copy of the same strip may have decoded it while this one waited.
    if let Some(img) = quick_cached(path, modified, size) {
        return Ok(img);
    }
    let small = std::sync::Arc::new(load_fitted(path, Some(size))?);
    *QUICK.lock().unwrap_or_else(|e| e.into_inner()) = Some((path.to_path_buf(), modified, size, small.clone()));
    Ok(std::sync::Arc::unwrap_or_clone(small))
}

/// The camera's own tone curve for a RAW, matched from the JPEG it embedded: pairs of (linear RAW brightness,
/// linear JPEG brightness) at the same quantiles, as RawTherapee's auto-matched curve does. With it an unedited
/// RAW looks like the camera's picture instead of flat linear data. Empty without a preview of 640 px or more.
pub fn camera_curve(path: &Path, linear: &Rgb32FImage) -> Vec<[f32; 2]> {
    camera_curve_from(linear, camera_jpeg_lumas(path))
}

/// The camera's own rendering of a RAW (its embedded JPEG) as linear brightness samples, for `camera_curve_from`.
/// It doesn't need the RAW decode, so opening a photo runs it alongside (it took a fifth of the time to open).
pub fn camera_jpeg_lumas(path: &Path) -> Option<Vec<f32>> {
    let real = copy_of(path);
    let path = real.as_deref().unwrap_or(path);
    let prev = embedded_preview(path).filter(|i| i.width().max(i.height()) >= 640)?;
    Some(lumas(&linear_small(&prev.thumbnail(1024, 1024))))
}

/// `camera_curve` with the JPEG's samples already read.
pub fn camera_curve_from(linear: &Rgb32FImage, jpg: Option<Vec<f32>>) -> Vec<[f32; 2]> {
    jpg.map_or_else(Vec::new, |j| match_curve(lumas(linear), j))
}

fn lumas(img: &Rgb32FImage) -> Vec<f32> {
    let step = (img.len() / 3 / 300_000).max(1);
    img.chunks(3).step_by(step).map(|c| crate::develop::luma([c[0], c[1], c[2]])).collect()
}

/// Quantile matching: x rises strictly, y never falls, and the curve stops where the JPEG clips (brighter RAW
/// values keep the last gain, so the Highlights slider can still bring them back).
pub(crate) fn match_curve(mut raw: Vec<f32>, mut jpg: Vec<f32>) -> Vec<[f32; 2]> {
    if raw.len() < 1000 || jpg.len() < 1000 {
        return vec![];
    }
    raw.sort_unstable_by(f32::total_cmp);
    jpg.sort_unstable_by(f32::total_cmp);
    let q = |v: &[f32], t: f32| v[((v.len() - 1) as f32 * t) as usize];
    let mut out: Vec<[f32; 2]> = vec![];
    for i in 0..=64 {
        let t = 0.002 + 0.996 * i as f32 / 64.0;
        let (x, y) = (q(&raw, t), q(&jpg, t));
        // Gains outside 1/16–16 mean the preview isn't this picture (a placeholder, another crop): skip the point.
        if x <= 1e-6 || y <= 0.0 || !(1.0 / 16.0..=16.0).contains(&(y / x)) || out.last().is_some_and(|l| x <= l[0] * 1.001 || y < l[1]) {
            continue;
        }
        out.push([x, y]);
        if y >= 0.98 {
            break;
        }
    }
    if out.len() < 8 { vec![] } else { out }
}

/// Downscale so the long side is at most `size`.
pub fn fit(img: &Rgb32FImage, size: u32) -> Rgb32FImage {
    let (w, h) = img.dimensions();
    if w.max(h) <= size {
        return img.clone();
    }
    let s = size as f32 / w.max(h) as f32;
    shrink(img, ((w as f32 * s) as u32).max(1), ((h as f32 * s) as u32).max(1))
}

/// Downscale with the same triangle filter as `image::imageops::resize(.., FilterType::Triangle)`, on every core
/// (that one runs on one: a 12 MP RAW took about 200 ms to make its 1400 px preview).
fn shrink(img: &Rgb32FImage, nw: u32, nh: u32) -> Rgb32FImage {
    let (w, h) = img.dimensions();
    shrink_rows(w, h, nw, nh, &Floats(img.as_raw(), w as usize * 3))
}

/// The rows of a picture as floats, three to a pixel, for `shrink_rows`: either they are there already, or each
/// is worked out when it is asked for, into `room` (as long as a row, one for each thread).
trait Rows: Sync {
    fn row<'s>(&'s self, y: usize, room: &'s mut [f32]) -> &'s [f32];
}

struct Floats<'a>(&'a [f32], usize);

impl Rows for Floats<'_> {
    fn row<'s>(&'s self, y: usize, _: &'s mut [f32]) -> &'s [f32] {
        &self.0[y * self.1..][..self.1]
    }
}

/// Rows of 8- or 16-bit values, `ch` to a pixel, each turned into a float by the table `t`.
struct Looked<'a, T> {
    src: &'a [T],
    ch: usize,
    row: usize,
    t: &'a [f32],
}

impl<T: Copy + Into<u32> + Sync> Rows for Looked<'_, T> {
    fn row<'s>(&'s self, y: usize, room: &'s mut [f32]) -> &'s [f32] {
        let t = self.t;
        for (o, s) in room.chunks_exact_mut(3).zip(self.src[y * self.row..][..self.row].chunks_exact(self.ch)) {
            (o[0], o[1], o[2]) = (t[s[0].into() as usize], t[s[1].into() as usize], t[s[2].into() as usize]);
        }
        room
    }
}

/// For each output pixel along one axis of a shrink: the first source pixel it reads and the weights from there.
fn taps(src: u32, dst: u32) -> Vec<(usize, Vec<f32>)> {
    let ratio = src as f32 / dst as f32;
    let sratio = ratio.max(1.0);
    (0..dst).map(|o| {
        let centre = (o as f32 + 0.5) * ratio;
        let left = ((centre - sratio).floor().max(0.0) as usize).min(src as usize - 1);
        let right = ((centre + sratio).ceil() as usize).clamp(left + 1, src as usize);
        let ws: Vec<f32> = (left..right).map(|i| (1.0 - ((i as f32 - (centre - 0.5)) / sratio).abs()).max(0.0)).collect();
        let sum: f32 = ws.iter().sum();
        (left, ws.into_iter().map(|v| if sum > 0.0 { v / sum } else { 0.0 }).collect())
    }).collect()
}

/// `shrink` of a picture `w` × `h` whose rows `rows` hands out one at a time. So a row can be worked out when it
/// is asked for, and the whole picture never has to exist as floats.
fn shrink_rows(w: u32, h: u32, nw: u32, nh: u32, rows: &impl Rows) -> Rgb32FImage {
    use rayon::prelude::*;
    let (tx, ty) = (taps(w, nw), taps(h, nh));
    let nw = nw as usize;
    // Across first (each row on its own), then down (each output row from a few of those).
    let mut across = vec![0f32; nw * h as usize * 3];
    across.par_chunks_mut(nw * 3).enumerate().for_each_init(|| vec![0f32; w as usize * 3], |room, (y, row)| {
        let line = rows.row(y, room);
        for (px, (left, ws)) in row.chunks_exact_mut(3).zip(&tx) {
            // Red, green and blue together, with the value after them along for the ride (it is the next pixel's
            // red, and is thrown away): four at a time is one step for the processor, three are three. The last
            // pixel of a row has no value after it, so what reaches it goes one at a time.
            let span = &line[left * 3..];
            let mut acc = [0f32; 4];
            if span.len() > ws.len() * 3 {
                for (p, wt) in span.windows(4).step_by(3).zip(ws) {
                    for c in 0..4 {
                        acc[c] += p[c] * wt;
                    }
                }
            } else {
                for (p, wt) in span.chunks_exact(3).zip(ws) {
                    for c in 0..3 {
                        acc[c] += p[c] * wt;
                    }
                }
            }
            px.copy_from_slice(&acc[..3]);
        }
    });
    let mut out = vec![0f32; nw * nh as usize * 3];
    out.par_chunks_mut(nw * 3).zip(&ty).for_each(|(row, (top, ws))| {
        for (k, wt) in ws.iter().enumerate() {
            let line = &across[(top + k) * nw * 3..][..nw * 3];
            row.iter_mut().zip(line).for_each(|(o, v)| *o += v * wt);
        }
    });
    Rgb32FImage::from_raw(nw as u32, nh, out).expect("size matches")
}

/// `shrink_rows` as it was, with a pixel's three values added up one after the other: what the tests hold the new
/// one to.
#[cfg(test)]
fn shrink_rows_plain(w: u32, h: u32, nw: u32, nh: u32, rows: &impl Rows) -> Rgb32FImage {
    use rayon::prelude::*;
    let (tx, ty) = (taps(w, nw), taps(h, nh));
    let nw = nw as usize;
    let mut across = vec![0f32; nw * h as usize * 3];
    across.par_chunks_mut(nw * 3).enumerate().for_each_init(|| vec![0f32; w as usize * 3], |room, (y, row)| {
        let line = rows.row(y, room);
        for (px, (left, ws)) in row.chunks_exact_mut(3).zip(&tx) {
            let mut acc = [0f32; 3];
            for (k, wt) in ws.iter().enumerate() {
                let p = &line[(left + k) * 3..][..3];
                acc = [acc[0] + p[0] * wt, acc[1] + p[1] * wt, acc[2] + p[2] * wt];
            }
            px.copy_from_slice(&acc);
        }
    });
    let mut out = vec![0f32; nw * nh as usize * 3];
    out.par_chunks_mut(nw * 3).zip(&ty).for_each(|(row, (top, ws))| {
        for (k, wt) in ws.iter().enumerate() {
            let line = &across[(top + k) * nw * 3..][..nw * 3];
            row.iter_mut().zip(line).for_each(|(o, v)| *o += v * wt);
        }
    });
    Rgb32FImage::from_raw(nw as u32, nh, out).expect("size matches")
}

/// `fit(&linear_rgb(img, true)?, size)` for a picture larger than `size`: the same values, with each row turned
/// into floats only while it is being made narrower. A 12 MP JPEG was 144 MB of floats, written and read back,
/// on the way to a thumbnail of 320 px. None for other layouts, and for a picture that is small enough as it is.
fn small_rgb(img: &DynamicImage, size: u32) -> Option<Rgb32FImage> {
    fn run<T: Copy + Into<u32> + Sync>(src: &[T], ch: usize, w: u32, h: u32, t: &[f32], size: u32) -> Rgb32FImage {
        // The size `fit` gives.
        let s = size as f32 / w.max(h) as f32;
        let (nw, nh) = (((w as f32 * s) as u32).max(1), ((h as f32 * s) as u32).max(1));
        shrink_rows(w, h, nw, nh, &Looked { src, ch, row: w as usize * ch, t })
    }
    let (w, h) = (img.width(), img.height());
    if w.max(h) <= size {
        return None;
    }
    match img {
        DynamicImage::ImageRgb8(i) => Some(run(i.as_raw(), 3, w, h, &table8(true), size)),
        DynamicImage::ImageRgba8(i) => Some(run(i.as_raw(), 4, w, h, &table8(true), size)),
        DynamicImage::ImageRgb16(i) => Some(run(i.as_raw(), 3, w, h, table16(), size)),
        DynamicImage::ImageRgba16(i) => Some(run(i.as_raw(), 4, w, h, table16(), size)),
        _ => None,
    }
}

/// `img.into_rgb32f()` then `linearize_srgb` for 8- and 16-bit RGB(A), in one step. Each integer k becomes the
/// float k / max, which the old way then linearized: for 8 bits by its table (k / 255 rounds back to k), for 16
/// bits with `srgb_to_linear`. Here those same values come from a table indexed by k. None for other layouts.
/// With `table` false, 8-bit values are linearized like 16-bit ones (`linearize_srgb(.., false)`), as the
/// thumbnail and camera-curve code does.
fn linear_rgb(img: &DynamicImage, table: bool) -> Option<Rgb32FImage> {
    use rayon::prelude::*;
    fn run<T: Copy + Into<u32> + Sync>(src: &[T], ch: usize, w: u32, h: u32, t: &[f32]) -> Rgb32FImage {
        let mut out = vec![0f32; w as usize * h as usize * 3];
        out.par_chunks_mut(3 << 12).zip(src.par_chunks(ch << 12)).for_each(|(o, s)| {
            for (o, s) in o.chunks_exact_mut(3).zip(s.chunks_exact(ch)) {
                o.copy_from_slice(&[t[s[0].into() as usize], t[s[1].into() as usize], t[s[2].into() as usize]]);
            }
        });
        Rgb32FImage::from_raw(w, h, out).expect("size matches")
    }
    let (w, h) = (img.width(), img.height());
    match img {
        DynamicImage::ImageRgb8(i) => Some(run(i.as_raw(), 3, w, h, &table8(table))),
        DynamicImage::ImageRgba8(i) => Some(run(i.as_raw(), 4, w, h, &table8(table))),
        DynamicImage::ImageRgb16(i) => Some(run(i.as_raw(), 3, w, h, table16())),
        DynamicImage::ImageRgba16(i) => Some(run(i.as_raw(), 4, w, h, table16())),
        _ => None,
    }
}

/// What `into_rgb32f` then `linearize_srgb(.., table)` make of each 8-bit value.
fn table8(table: bool) -> [f32; 256] {
    let t: [f32; 256] = std::array::from_fn(|i| srgb_to_linear(i as f32 / 255.0));
    std::array::from_fn(|k| {
        let v = (k as f32 / 255.0).clamp(0.0, 1.0);
        if table { t[(v * 255.0).round().clamp(0.0, 255.0) as usize] } else { srgb_to_linear(v) }
    })
}

/// `img.to_rgb32f()` then `linearize_srgb(.., false)`, through `linear_rgb` when it can.
fn linear_small(img: &DynamicImage) -> Rgb32FImage {
    linear_rgb(img, false).unwrap_or_else(|| {
        let mut out = img.to_rgb32f();
        linearize_srgb(&mut out, false);
        out
    })
}

/// What `into_rgb32f` then `linearize_srgb(.., false)` make of each 16-bit value.
fn table16() -> &'static [f32] {
    static T: std::sync::OnceLock<Vec<f32>> = std::sync::OnceLock::new();
    T.get_or_init(|| (0..=65535u32).map(|k| srgb_to_linear((k as f32 / 65535.0).clamp(0.0, 1.0))).collect())
}

/// sRGB-encoded to linear, in place and on every core. 8-bit sources only have 256 values, so they use a table
/// (a powf per channel was most of the time it took to open a big JPEG).
fn linearize_srgb(img: &mut Rgb32FImage, eight_bit: bool) {
    use rayon::prelude::*;
    if eight_bit {
        let t: [f32; 256] = std::array::from_fn(|i| srgb_to_linear(i as f32 / 255.0));
        img.par_iter_mut().for_each(|v| *v = t[(*v * 255.0).round().clamp(0.0, 255.0) as usize]);
    } else {
        img.par_iter_mut().for_each(|v| *v = srgb_to_linear(*v));
    }
}

pub fn srgb_to_linear(v: f32) -> f32 {
    if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
}

/// sRGB encode through a 4096-step table (linear in between): a powf per channel was a big share of a render.
/// Extended below 0 (mirrored), so a colour outside sRGB keeps its negative channel for a wide-gamut export.
pub fn linear_to_srgb(v: f32) -> f32 {
    let t = srgb_table();
    let x = v.abs().min(1.0) * 4096.0;
    let i = (x as usize).min(4095);
    let e = t[i] + (t[i + 1] - t[i]) * (x - i as f32);
    if v < 0.0 { -e } else { e }
}

/// The table `linear_to_srgb` reads: the sRGB curve at 0, 1/4096, 2/4096, … 1.
pub(crate) fn srgb_table() -> &'static [f32; 4097] {
    static T: std::sync::OnceLock<Box<[f32; 4097]>> = std::sync::OnceLock::new();
    T.get_or_init(|| {
        let t: Box<[f32]> = (0..=4096).map(|i| srgb_exact(i as f32 / 4096.0)).collect();
        t.try_into().expect("4097 entries")
    })
}

/// The inverse of `linear_to_srgb`, extended the same way.
pub fn srgb_to_linear_ext(v: f32) -> f32 {
    if v < 0.0 { -srgb_to_linear(-v) } else { srgb_to_linear(v) }
}

fn srgb_exact(v: f32) -> f32 {
    if v <= 0.0031308 { v * 12.92 } else { 1.055 * v.powf(1.0 / 2.4) - 0.055 }
}

/// What the sensor actually recorded, before any rendering: per-channel histogram (128 bins, gamma-spaced) and
/// the share of photosites clipped at the white level. Only for RAW files; no demosaic, so it's fast.
pub struct RawStats {
    pub bins: [[f32; 128]; 3],
    /// Percent of red, green and blue photosites at or above the white level.
    pub clipped: [f32; 3],
}

pub fn raw_stats(path: &Path) -> Option<RawStats> {
    use rawler::{cfa::CFAColor, rawimage::{RawImageData, RawPhotometricInterpretation}};
    let real = copy_of(path);
    let path = real.as_deref().unwrap_or(path);
    if !is_raw(path) {
        return None;
    }
    let src = whole_raw(path).ok()?;
    let decode = || rawler::get_decoder(&src).ok()?.raw_image(&src, &RawDecodeParams::default(), false).ok();
    let raw = std::panic::catch_unwind(std::panic::AssertUnwindSafe(decode)).ok().flatten()?;
    let RawPhotometricInterpretation::Cfa(cfg) = &raw.photometric else { return None };
    let RawImageData::Integer(data) = &raw.data else { return None };
    let white = *raw.whitelevel.0.first()? as f32;
    let black = raw.blacklevel.levels.first().map(|r| r.as_f32()).unwrap_or(0.0);
    let (w, h) = (raw.width, raw.height);
    if data.len() < w * h {
        return None;
    }
    let mut bins = [[0f32; 128]; 3];
    let (mut clip, mut count) = ([0u64; 3], [0u64; 3]);
    // Bin of each level (gamma 2.2, 128 bins), looked up instead of a powf per sample.
    let bin_of: [u8; 4096] = std::array::from_fn(|i| ((i as f32 / 4095.0).powf(1.0 / 2.2) * 127.0) as u8);
    // Every second row and column of each 2×2 block is plenty for statistics.
    for y in (0..h).step_by(3) {
        for x in (0..w).step_by(3) {
            let c = match cfg.cfa.cfa_color_at(y, x) {
                CFAColor::RED => 0,
                CFAColor::GREEN | CFAColor::FUJI_GREEN => 1,
                CFAColor::BLUE => 2,
                _ => continue,
            };
            let v = data[y * w + x] as f32;
            count[c] += 1;
            if v >= white * 0.997 {
                clip[c] += 1;
            }
            let n = ((v - black) / (white - black)).clamp(0.0, 1.0);
            bins[c][bin_of[(n * 4095.0) as usize] as usize] += 1.0;
        }
    }
    for b in &mut bins {
        let m = b.iter().cloned().fold(1.0, f32::max);
        b.iter_mut().for_each(|v| *v /= m);
    }
    Some(RawStats { bins, clipped: [0, 1, 2].map(|c| clip[c] as f32 / count[c].max(1) as f32 * 100.0) })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nan_and_infinite_pixels_are_made_finite() {
        let mut img = Rgb32FImage::from_pixel(4, 4, image::Rgb([0.5; 3]));
        img.put_pixel(1, 1, image::Rgb([f32::NAN, f32::INFINITY, f32::NEG_INFINITY]));
        finite(&mut img);
        assert_eq!(img.get_pixel(1, 1).0, [0.0, 65504.0, -65504.0]);
        assert_eq!(img.get_pixel(0, 0).0, [0.5; 3]);
    }

    #[test]
    fn integer_files_linearize_as_before() {
        // Every 8- and 16-bit value, with and without alpha, against into_rgb32f + linearize_srgb (8-bit both
        // ways: through its table, and with the formula as thumbnails do).
        let old = |img: &DynamicImage, eight: bool| {
            let mut o = img.clone().into_rgb32f();
            linearize_srgb(&mut o, eight);
            o
        };
        let v8: Vec<u8> = (0..=255u8).flat_map(|k| [k, 255 - k, k / 2]).collect();
        let rgb8 = DynamicImage::ImageRgb8(image::RgbImage::from_raw(256, 1, v8.clone()).unwrap());
        assert_eq!(linear_rgb(&rgb8, true).unwrap(), old(&rgb8, true));
        assert_eq!(linear_rgb(&rgb8, false).unwrap(), old(&rgb8, false));
        assert_eq!(linear_small(&rgb8), old(&rgb8, false));
        let rgba8 = DynamicImage::ImageRgba8(image::RgbaImage::from_raw(192, 1, v8).unwrap());
        assert_eq!(linear_rgb(&rgba8, true).unwrap(), old(&rgba8, true));
        assert_eq!(linear_rgb(&rgba8, false).unwrap(), old(&rgba8, false));
        let v16: Vec<u16> = (0..=65535u16).flat_map(|k| [k, 65535 - k, k / 3]).collect();
        let rgb16 = DynamicImage::ImageRgb16(image::ImageBuffer::from_raw(65536, 1, v16.clone()).unwrap());
        assert_eq!(linear_rgb(&rgb16, true).unwrap(), old(&rgb16, false));
        let rgba16 = DynamicImage::ImageRgba16(image::ImageBuffer::from_raw(49152, 1, v16).unwrap());
        assert_eq!(linear_rgb(&rgba16, false).unwrap(), old(&rgba16, false));
    }


    #[test]
    fn a_file_claiming_a_huge_size_is_an_error_not_a_crash() {
        // A real 1 × 1 PNG with its header changed to 100,000 × 100,000 (and the header's checksum fixed).
        let mut png = vec![];
        image::RgbImage::new(1, 1).write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png).unwrap();
        png[16..24].copy_from_slice(&[0, 1, 0x86, 0xA0, 0, 1, 0x86, 0xA0]);
        let mut crc = flate2::Crc::new();
        crc.update(&png[12..29]);
        png[29..33].copy_from_slice(&crc.sum().to_be_bytes());
        let f = std::env::temp_dir().join(format!("ferrotype-huge-{}.png", std::process::id()));
        std::fs::write(&f, &png).unwrap();
        assert!(load(&f).is_err_and(|e| e.contains("too big")));
        assert!(load_quick(&f, 320).is_err());
        std::fs::remove_file(&f).unwrap();
    }

    #[test]
    fn damaged_files_say_so() {
        let dir = std::env::temp_dir().join(format!("ferrotype-broken-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = |name: &str, b: &[u8]| {
            let f = dir.join(name);
            std::fs::write(&f, b).unwrap();
            f
        };
        for name in ["a.jpg", "a.NEF", "a.tif", "a.heic", "a.jxl", "a.png"] {
            assert_eq!(load(&file(name, b"")).unwrap_err(), "the file is empty", "{name}");
            let text = file(name, b"this is a text file with a new name");
            assert!(load(&text).unwrap_err().starts_with("the file is damaged, or isn't"), "{name}");
            assert!(load_quick(&text, 64).is_err() && crate::lens::shot(&text).is_none(), "{name}");
        }
        assert!(load(&dir.join("gone.jpg")).unwrap_err().contains("isn't there"));

        // A DNG whose first tag claims 4 billion numbers, and one that is 4 billion lines high: both used to end
        // the app when rawler reserved the memory.
        let dng = |tags: &[[u32; 4]]| {
            let mut b = b"II*\0\x08\0\0\0".to_vec();
            b.extend((tags.len() as u16).to_le_bytes());
            for [tag, kind, count, value] in tags {
                b.extend((*tag as u16).to_le_bytes());
                b.extend((*kind as u16).to_le_bytes());
                b.extend(count.to_le_bytes());
                b.extend(value.to_le_bytes());
            }
            b.extend([0; 64]);
            b
        };
        let f = file("tag.dng", &dng(&[[256, 4, 1, 128], [257, 4, 0xff00_0001, 96]]));
        assert!(load(&f).unwrap_err().contains("claims 15 GB"));
        let f = file("high.dng", &dng(&[[256, 4, 1, 128], [257, 4, 1, 0xff00_0001]]));
        assert!(load(&f).unwrap_err().contains("too big") && load_quick(&f, 64).is_err() && raw_stats(&f).is_none());
        // The height given as many numbers, and a list of directories that leads back to its start.
        let mut long = dng(&[[256, 4, 1, 128], [257, 4, 2, 40]]);
        long[40..44].copy_from_slice(&[0xff; 4]);
        assert!(plausible(&long).unwrap_err().contains("too big"));
        let mut round = dng(&[[256, 4, 1, 128], [257, 4, 1, 96]]);
        assert!(plausible(&round).is_ok());
        round[34] = 8;
        assert!(load(&file("round.dng", &round)).unwrap_err().contains("circle"));

        // Half a JPEG opens, and is known to be half.
        let mut jpg = vec![];
        image::RgbImage::from_fn(200, 200, |x, y| image::Rgb([x as u8, y as u8, (x * y) as u8])).write_to(&mut std::io::Cursor::new(&mut jpg), image::ImageFormat::Jpeg).unwrap();
        let (whole, half) = (file("whole.jpg", &jpg), file("half.jpg", &jpg[..jpg.len() / 2]));
        assert!(load(&whole).is_ok() && load(&half).is_ok());
        assert!(!cut_short(&whole) && cut_short(&half) && !cut_short(&dir.join("a.png")));
        // A JPEG that was named .heic on its way here.
        assert!(load(&file("phone.heic", &jpg)).is_ok());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn frames_of_one_scan_get_the_same_picture() {
        let dir = std::env::temp_dir().join(format!("ferrotype-quick-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let strip = dir.join("strip.png");
        image::RgbImage::from_fn(900, 300, |x, _| image::Rgb([(x % 256) as u8, 80, 40])).save(&strip).unwrap();
        let a = load_quick(&strip, 360).unwrap();
        // Its virtual copies get the same picture from that decode, at the same or a smaller size.
        let b = load_quick(&dir.join("strip.png.copy2"), 360).unwrap();
        assert_eq!(a.as_raw(), b.as_raw());
        assert_eq!(load_quick(&dir.join("strip.png.copy3"), 120).unwrap().width(), 120);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_picture_is_made_narrower_to_the_values_it_got_one_at_a_time() {
        let v = |x: u32, y: u32, c: u32| x.wrapping_mul(2654435761).wrapping_add(y.wrapping_mul(40503)).wrapping_add(c * 977) >> 7;
        let bits = |i: &Rgb32FImage| i.as_raw().iter().map(|v| v.to_bits()).collect::<Vec<u32>>();
        let mut differ = 0;
        // Wide and narrow, down to one pixel either way, shrunk a little and a lot, and not at all.
        for (w, h) in [(997u32, 61u32), (64, 64), (33, 101), (2, 90), (91, 3), (1, 1), (5, 5)] {
            for (nw, nh) in [(w, h), ((w / 2).max(1), (h / 2).max(1)), ((w / 7).max(1), (h / 3).max(1)), (1, 1), (w, 1), (1, h), ((w * 3 / 4).max(1), h)] {
                // Floats with values below 0 and above 1, zeros of both signs.
                let floats: Vec<f32> = (0..w * h * 3).map(|i| match v(i % (w * 3), i / (w * 3), 5) % 9 { 0 => 0.0, 1 => -0.0, k => (v(i, k, 1) % 4096) as f32 / 2048.0 - 0.4 }).collect();
                let rows = Floats(&floats, w as usize * 3);
                let (new, old) = (shrink_rows(w, h, nw, nh, &rows), shrink_rows_plain(w, h, nw, nh, &rows));
                assert!(bits(&new) == bits(&old), "floats {w}x{h} to {nw}x{nh}");
                differ += new.as_raw().windows(2).filter(|p| p[0] != p[1]).count();
                // 8 and 16 bits, with and without a fourth value to a pixel.
                for ch in [3usize, 4] {
                    let bytes: Vec<u8> = (0..w * h * ch as u32).map(|i| v(i, 3, ch as u32) as u8).collect();
                    let rows = Looked { src: &bytes[..], ch, row: w as usize * ch, t: &table8(true) };
                    assert!(bits(&shrink_rows(w, h, nw, nh, &rows)) == bits(&shrink_rows_plain(w, h, nw, nh, &rows)), "8 bits, {ch} to a pixel, {w}x{h} to {nw}x{nh}");
                    let words: Vec<u16> = (0..w * h * ch as u32).map(|i| v(i, 9, ch as u32) as u16).collect();
                    let rows = Looked { src: &words[..], ch, row: w as usize * ch, t: table16() };
                    assert!(bits(&shrink_rows(w, h, nw, nh, &rows)) == bits(&shrink_rows_plain(w, h, nw, nh, &rows)), "16 bits, {ch} to a pixel, {w}x{h} to {nw}x{nh}");
                }
            }
        }
        assert!(differ > 10_000);
    }

    #[test]
    fn a_small_copy_made_on_the_way_is_the_one_made_from_the_whole_photo() {
        // Values spread over the whole range of each kind, in sizes with and without a remainder.
        let v = |x: u32, y: u32, c: u32| x.wrapping_mul(2654435761).wrapping_add(y.wrapping_mul(40503)).wrapping_add(c * 977) >> 7;
        let mut checked = 0;
        for (w, h) in [(997u32, 613u32), (640, 480), (333, 1001), (2, 900), (901, 3), (64, 64)] {
            let kinds = [
                DynamicImage::ImageRgb8(image::RgbImage::from_fn(w, h, |x, y| image::Rgb([0, 1, 2].map(|c| v(x, y, c) as u8)))),
                DynamicImage::ImageRgba8(image::RgbaImage::from_fn(w, h, |x, y| image::Rgba([0, 1, 2, 3].map(|c| v(x, y, c) as u8)))),
                DynamicImage::ImageRgb16(image::ImageBuffer::from_fn(w, h, |x, y| image::Rgb([0, 1, 2].map(|c| v(x, y, c) as u16)))),
                DynamicImage::ImageRgba16(image::ImageBuffer::from_fn(w, h, |x, y| image::Rgba([0, 1, 2, 3].map(|c| v(x, y, c) as u16)))),
            ];
            for img in &kinds {
                let whole = linear_rgb(img, true).unwrap();
                for size in [1u32, 2, 3, 63, 64, 96, 320, 612, 996, 1000, 1001, 4000] {
                    let plain = fit(&whole, size);
                    match small_rgb(img, size) {
                        Some(small) => {
                            assert_eq!(small.dimensions(), plain.dimensions(), "{w}x{h} to {size}");
                            assert!(small.as_raw().iter().zip(plain.as_raw()).all(|(a, b)| a.to_bits() == b.to_bits()), "{w}x{h} to {size}");
                            checked += 1;
                        }
                        // Small enough as it is: nothing to do on the way, and `fit` leaves it alone too.
                        None => assert!(w.max(h) <= size && plain.as_raw() == whole.as_raw()),
                    }
                }
            }
            // A layout it doesn't know is left to the plain way.
            assert!(small_rgb(&DynamicImage::ImageLuma8(image::GrayImage::new(w, h)), 1).is_none());
        }
        assert!(checked > 150);
    }

    #[test]
    fn a_small_copy_of_a_file_is_the_one_made_from_the_whole_photo() {
        let dir = std::env::temp_dir().join(format!("ferrotype-small-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let img = image::RgbImage::from_fn(701, 467, |x, y| image::Rgb([(x * 5 % 256) as u8, (y * 3 % 256) as u8, ((x * y) % 251) as u8]));
        let deep = image::ImageBuffer::<image::Rgb<u16>, _>::from_fn(467, 701, |x, y| image::Rgb([(x * 131 % 65536) as u16, (y * 97 % 65536) as u16, ((x * y * 7) % 65521) as u16]));
        let files = [dir.join("a.jpg"), dir.join("a.png"), dir.join("a.tif"), dir.join("deep.png"), dir.join("deep.tif")];
        for f in &files[..3] {
            img.save(f).unwrap();
        }
        for f in &files[3..] {
            deep.save(f).unwrap();
        }
        for f in &files {
            let whole = load(f).unwrap();
            for size in [96, 320, 700, 701, 2000] {
                // Not `quick_full`: that would hand back the last one it made, for a size as large.
                let small = load_fitted(f, Some(size)).unwrap();
                let plain = fit(&whole, size);
                assert_eq!(small.dimensions(), plain.dimensions(), "{} at {size}", f.display());
                assert!(small.as_raw().iter().zip(plain.as_raw()).all(|(a, b)| a.to_bits() == b.to_bits()), "{} at {size}", f.display());
            }
            assert_eq!(load_fitted(f, None).unwrap().as_raw(), whole.as_raw());
        }
        // An empty file and a missing one say the same as before.
        let empty = dir.join("empty.jpg");
        std::fs::write(&empty, b"").unwrap();
        assert_eq!(load_fitted(&empty, Some(320)).err(), load(&empty).err());
        assert_eq!(load_fitted(&dir.join("none.jpg"), Some(320)).err(), load(&dir.join("none.jpg")).err());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn shrink_matches_the_image_crate() {
        let img = Rgb32FImage::from_fn(997, 613, |x, y| image::Rgb([(x as f32 * 0.37).sin().abs(), (y % 7) as f32 / 7.0, ((x ^ y) % 13) as f32 / 13.0]));
        for (nw, nh) in [(400, 246), (100, 61), (996, 612), (1, 1)] {
            let ours = shrink(&img, nw, nh);
            let theirs = image::imageops::resize(&img, nw, nh, image::imageops::FilterType::Triangle);
            let worst = ours.as_raw().iter().zip(theirs.as_raw()).map(|(a, b)| (a - b).abs()).fold(0f32, f32::max);
            assert!(worst < 1e-4, "{nw}x{nh}: {worst}");
        }
    }

    #[test]
    fn copies_sort_in_number_order_after_their_photo() {
        let mut v: Vec<std::path::PathBuf> = ["b.tif", "a.tif.copy10", "a.tif.copy2", "a.tif", "a.tif.copy3"].iter().map(Into::into).collect();
        sort_photos(&mut v);
        let names: Vec<_> = v.iter().map(|p| p.to_string_lossy().to_string()).collect();
        assert_eq!(names, ["a.tif", "a.tif.copy2", "a.tif.copy3", "a.tif.copy10", "b.tif"]);
    }

    #[test]
    fn matched_curve_follows_the_jpeg() {
        // The "JPEG" is the RAW through a gamma-like curve: the match recovers it and stops where the JPEG clips.
        let raw: Vec<f32> = (0..20_000).map(|i| i as f32 / 20_000.0 * 0.5).collect();
        let jpg: Vec<f32> = raw.iter().map(|x| (x * 2.0).powf(0.7).min(1.0)).collect();
        let c = super::match_curve(raw, jpg);
        assert!(c.len() > 30, "{}", c.len());
        assert!(c.windows(2).all(|w| w[1][0] > w[0][0] && w[1][1] >= w[0][1]));
        for q in &c {
            assert!((q[1] - (q[0] * 2.0).powf(0.7).min(1.0)).abs() < 0.01, "{q:?}");
        }
        assert!(super::match_curve(vec![0.1; 10], vec![0.2; 10]).is_empty());
        // A virtual copy of a RAW is a RAW too (it gets the same camera curve).
        assert!(super::is_raw_photo(std::path::Path::new("IMG_1.NEF.copy2")) && !super::is_raw(std::path::Path::new("IMG_1.NEF.copy2")));
    }
}

