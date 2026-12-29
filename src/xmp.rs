//! Lightroom / Camera Raw interchange: reads the `crs:` settings from an .xmp sidecar or preset, and keeps rating,
//! label, keywords, title and caption in step with other apps.
//! shortcut: values map slider-for-slider; Ferrotype's maths differs from Adobe's, so results are close, not identical.
//! White balance: relative Temp/Tint (presets, JPEG and TIFF edits) map straight across. A RAW's absolute kelvin and
//! tint are taken as a change from the camera's as-shot white balance (`parse_with`), which only the photo can say.
//! Develop settings are never written back: Lightroom keeps its own edits in this file.
use crate::develop::Params;
use std::ops::Range;

/// What an XMP packet says about the photo itself: the properties of its top-level `rdf:Description` elements,
/// given as attributes or as child elements. What is nested deeper (a profile's own settings in `crs:Look`, each
/// mask's) is not the photo's. All ranges are byte positions in the text.
struct Doc<'a> {
    x: &'a str,
    /// Each top-level description's start tag: the end of its name, and its closing `>` (or the `/` of `/>`).
    tops: Vec<Range<usize>>,
    /// Name and value (without the quotes).
    attrs: Vec<(Range<usize>, Range<usize>)>,
    /// Name, the whole element, and what is between its tags.
    elems: Vec<(Range<usize>, Range<usize>, Range<usize>)>,
}

impl<'a> Doc<'a> {
    /// Reads as far as the text is well formed; a damaged packet gives what came before the damage.
    fn new(x: &'a str) -> Doc<'a> {
        let mut d = Doc { x, tops: vec![], attrs: vec![], elems: vec![] };
        let b = x.as_bytes();
        // Open elements by name, how many are open where the current description is, and the property being read.
        let mut open: Vec<&str> = vec![];
        let (mut top, mut prop): (Option<usize>, Option<(Range<usize>, usize, usize)>) = (None, None);
        let mut at = 0;
        while let Some(lt) = x[at..].find('<').map(|i| at + i) {
            let skip = |end: &str| x[lt..].find(end).map(|i| lt + i + end.len());
            let special = if x[lt..].starts_with("<!--") { Some("-->") } else if x[lt..].starts_with("<![CDATA[") { Some("]]>") } else if x[lt..].starts_with("<?") { Some("?>") } else if x[lt..].starts_with("<!") { Some(">") } else { None };
            if let Some(end) = special {
                let Some(e) = skip(end) else { break };
                at = e;
                continue;
            }
            if b.get(lt + 1) == Some(&b'/') {
                let Some(gt) = skip(">") else { break };
                if open.pop() != Some(x[lt + 2..gt - 1].trim()) {
                    break;
                }
                if let Some((name, start, inner)) = prop.take_if(|_| top == Some(open.len())) {
                    d.elems.push((name, start..gt, inner..lt));
                }
                if top == Some(open.len() + 1) {
                    top = None;
                }
                at = gt;
                continue;
            }
            // A start tag. A `>` inside an attribute's quotes doesn't end it.
            let name_end = x[lt + 1..].find(|c: char| c.is_whitespace() || c == '>' || c == '/').map_or(x.len(), |i| lt + 1 + i);
            let mut attrs = vec![];
            let mut i = name_end;
            let end = loop {
                while b.get(i).is_some_and(|c| c.is_ascii_whitespace()) {
                    i += 1;
                }
                match b.get(i) {
                    Some(b'>') | Some(b'/') | None => break i,
                    _ => {}
                }
                let Some(eq) = x[i..].find('=').map(|k| i + k) else { break x.len() };
                let q = eq + 1 + x[eq + 1..].len() - x[eq + 1..].trim_start().len();
                let Some(quote) = b.get(q).filter(|c| matches!(c, b'"' | b'\'')) else { break x.len() };
                let Some(close) = x[q + 1..].find(*quote as char).map(|k| q + 1 + k) else { break x.len() };
                attrs.push((i..i + x[i..eq].trim_end().len(), q + 1..close));
                i = close + 1;
            };
            let empty = b.get(end) == Some(&b'/');
            if empty && b.get(end + 1) != Some(&b'>') {
                break;
            }
            let Some(gt) = x.get(end..).and_then(|r| r.find('>')).map(|k| end + k + 1) else { break };
            let name = &x[lt + 1..name_end];
            if top.is_none() && name == "rdf:Description" {
                d.tops.push(name_end..end);
                d.attrs.extend(attrs);
                top = (!empty).then_some(open.len() + 1);
            } else if top == Some(open.len()) {
                if empty {
                    d.elems.push((lt + 1..name_end, lt..gt, gt..gt));
                } else {
                    prop = Some((lt + 1..name_end, lt, gt));
                }
            }
            if !empty {
                open.push(name);
            }
            at = gt;
        }
        d
    }

    fn attr(&self, name: &str) -> Option<&Range<usize>> {
        self.attrs.iter().find(|(n, _)| &self.x[n.clone()] == name).map(|(_, v)| v)
    }

    /// The whole element, and what is between its tags.
    fn elem(&self, name: &str) -> Option<(&Range<usize>, &Range<usize>)> {
        self.elems.iter().find(|(n, ..)| &self.x[n.clone()] == name).map(|(_, w, i)| (w, i))
    }

    /// A property as text, in attribute form (`crs:Name="v"`), element form (`<crs:Name>v</crs:Name>`) or as text
    /// in several languages (`<dc:title><rdf:Alt><rdf:li xml:lang="x-default">v</rdf:li>`…: the default one).
    fn get(&self, name: &str) -> Option<String> {
        if let Some(v) = self.attr(name) {
            return Some(unescape(&self.x[v.clone()]));
        }
        let inner = &self.x[self.elem(name)?.1.clone()];
        let items = items(inner);
        let li = items.iter().find(|(tag, _)| tag.contains("x-default")).or(items.first());
        Some(match li {
            Some((_, v)) => unescape(v.trim()),
            None => unescape(inner.trim()),
        })
    }

    /// The items of a list (`<rdf:li>`).
    fn list(&self, name: &str) -> Option<Vec<&'a str>> {
        Some(items(&self.x[self.elem(name)?.1.clone()]).into_iter().map(|i| i.1).collect())
    }

    fn num(&self, name: &str) -> Option<f32> {
        self.get(&format!("crs:{name}"))?.trim().parse().ok()
    }
}

/// The `<rdf:li>` items in a list's body: each one's start tag and text.
fn items(body: &str) -> Vec<(&str, &str)> {
    body.split("<rdf:li").skip(1).filter_map(|s| {
        let (tag, rest) = s.split_once('>')?;
        // `<rdf:li/>` is an empty item.
        Some((tag, if tag.ends_with('/') { "" } else { rest.split_once("</rdf:li>")?.0 }))
    }).collect()
}

/// Points of a tone curve list (`<rdf:li>x, y</rdf:li>`, 0..255) scaled to 0..1.
fn curve(d: &Doc, name: &str) -> Vec<[f32; 2]> {
    let pts: Vec<[f32; 2]> = d.list(name).unwrap_or_default().into_iter().filter_map(|li| {
        let (a, b) = li.split_once(',')?;
        Some([a.trim().parse::<f32>().ok()? / 255.0, b.trim().parse::<f32>().ok()? / 255.0])
    }).collect();
    // A straight 0,0 → 255,255 line is "no curve".
    if pts.len() == 2 && pts[0] == [0.0, 0.0] && pts[1] == [1.0, 1.0] { vec![] } else { pts }
}

/// Settings from Lightroom XMP text, and the preset's name when it has one.
pub fn parse(x: &str) -> (Option<String>, Params) {
    parse_for(x, Params::default(), &|| 1)
}

/// `parse` for the photo it belongs to: `start` is what an unedited photo of its kind starts from, `shot` how the
/// file says the camera was held (EXIF orientation, 1 to 8), asked only when it matters.
pub fn parse_for(x: &str, start: Params, shot: &dyn Fn() -> u16) -> (Option<String>, Params) {
    parse_with(x, start, shot, &|| None)
}

/// `parse_for`, with `wb` giving the camera's as-shot white balance (kelvin and Adobe-style tint) for a RAW, asked
/// only when the XMP holds an absolute one (Lightroom's `crs:Temperature` and `crs:Tint`).
pub fn parse_with(x: &str, start: Params, shot: &dyn Fn() -> u16, wb: &dyn Fn() -> Option<(f32, f32)>) -> (Option<String>, Params) {
    let d = &Doc::new(x);
    let mut p = start;
    let is = |name: &str, v: &str| d.get(name).is_some_and(|x| x.eq_ignore_ascii_case(v));
    // A picture Lightroom saved with its edits already in the pixels lists them too: they mustn't be applied again.
    if !is("crs:AlreadyApplied", "true") && !is("crs:HasSettings", "false") {
        settings(d, &mut p, shot, wb);
    }
    let name = d.get("crs:Name").filter(|n| !n.is_empty());
    Meta::from_doc(d).apply(&mut p);
    p.sanitize();
    (name, p)
}

fn settings(d: &Doc, p: &mut Params, shot: &dyn Fn() -> u16, wb: &dyn Fn() -> Option<(f32, f32)>) {
    let set = |v: &mut f32, name: &str| {
        if let Some(n) = d.num(name) {
            *v = n;
        }
    };
    for (v, n) in [
        (&mut p.exposure, "Exposure2012"), (&mut p.contrast, "Contrast2012"), (&mut p.highlights, "Highlights2012"), (&mut p.shadows, "Shadows2012"),
        (&mut p.whites, "Whites2012"), (&mut p.blacks, "Blacks2012"), (&mut p.texture, "Texture"), (&mut p.clarity, "Clarity2012"), (&mut p.dehaze, "Dehaze"),
        (&mut p.vibrance, "Vibrance"), (&mut p.saturation, "Saturation"), (&mut p.c_sh, "ParametricShadows"), (&mut p.c_da, "ParametricDarks"),
        (&mut p.c_li, "ParametricLights"), (&mut p.c_hi, "ParametricHighlights"), (&mut p.g_blend, "ColorGradeBlending"), (&mut p.g_bal, "SplitToningBalance"),
        (&mut p.sh_amt, "Sharpness"), (&mut p.sh_rad, "SharpenRadius"), (&mut p.sh_det, "SharpenDetail"), (&mut p.sh_mask, "SharpenEdgeMasking"),
        (&mut p.nr_lum, "LuminanceSmoothing"), (&mut p.nr_det, "LuminanceNoiseReductionDetail"), (&mut p.nr_col, "ColorNoiseReduction"),
        (&mut p.o_dist, "LensManualDistortionAmount"), (&mut p.o_vig, "VignetteAmount"), (&mut p.o_fringe, "DefringePurpleAmount"),
        (&mut p.t_vert, "PerspectiveVertical"), (&mut p.t_hor, "PerspectiveHorizontal"), (&mut p.t_scale, "PerspectiveScale"),
        (&mut p.vig, "PostCropVignetteAmount"), (&mut p.vig_mid, "PostCropVignetteMidpoint"), (&mut p.vig_round, "PostCropVignetteRoundness"),
        (&mut p.vig_fea, "PostCropVignetteFeather"), (&mut p.vig_hi, "PostCropVignetteHighlightContrast"), (&mut p.gr_amt, "GrainAmount"),
        (&mut p.gr_size, "GrainSize"), (&mut p.gr_rough, "GrainFrequency"), (&mut p.cal_sh, "ShadowTint"), (&mut p.tint, "IncrementalTint"),
    ] {
        set(v, n);
    }
    if let Some(t) = d.num("IncrementalTemperature") {
        p.temp = 5500.0 + t * 30.0;
    } else if let Some(k) = d.num("Temperature").filter(|k| k.is_finite() && *k > 0.0)
        && !d.get("crs:WhiteBalance").is_some_and(|w| w.eq_ignore_ascii_case("As Shot"))
        && let Some((shot_k, shot_tint)) = wb()
    {
        // Lightroom's numbers for a RAW are absolute; Ferrotype's start from the camera's as-shot white balance.
        p.temp = crate::develop::temp_from_shot(shot_k, k);
        if let Some(t) = d.num("Tint").filter(|t| t.is_finite()) {
            p.tint = ((t - shot_tint) * crate::develop::ADOBE_TINT).clamp(-150.0, 150.0);
        }
    }
    p.t_rot += d.num("PerspectiveRotate").unwrap_or(0.0);
    for (b, name) in ["Red", "Orange", "Yellow", "Green", "Aqua", "Blue", "Purple", "Magenta"].into_iter().enumerate() {
        for (k, kind) in ["Hue", "Saturation", "Luminance"].into_iter().enumerate() {
            set(&mut p.hsl[b][k], &format!("{kind}Adjustment{name}"));
        }
    }
    for (z, zone) in ["Shadow", "Midtone", "Highlight", "Global"].into_iter().enumerate() {
        set(&mut p.grade[z][0], &format!("ColorGrade{zone}Hue"));
        set(&mut p.grade[z][1], &format!("ColorGrade{zone}Sat"));
        set(&mut p.grade[z][2], &format!("ColorGrade{zone}Lum"));
    }
    // Older split toning, when there is no colour grading.
    if d.num("ColorGradeShadowSat").is_none() {
        set(&mut p.grade[0][0], "SplitToningShadowHue");
        set(&mut p.grade[0][1], "SplitToningShadowSaturation");
        set(&mut p.grade[2][0], "SplitToningHighlightHue");
        set(&mut p.grade[2][1], "SplitToningHighlightSaturation");
    }
    for (j, c) in ["Red", "Green", "Blue"].into_iter().enumerate() {
        set(&mut p.cal[j][0], &format!("{c}Hue"));
        set(&mut p.cal[j][1], &format!("{c}Saturation"));
    }
    turn_and_crop(d, p, shot);
    if d.get("crs:ConvertToGrayscale").as_deref() == Some("True") {
        // Lightroom's B&W mix runs -100..100 like ours, so its values carry straight over.
        p.bw = true;
        for (b, name) in ["Red", "Orange", "Yellow", "Green", "Aqua", "Blue", "Purple", "Magenta"].into_iter().enumerate() {
            set(&mut p.bw_mix[b], &format!("GrayMixer{name}"));
        }
    }
    for (i, n) in ["ToneCurvePV2012", "ToneCurvePV2012Red", "ToneCurvePV2012Green", "ToneCurvePV2012Blue"].into_iter().enumerate() {
        p.curves[i] = curve(d, &format!("crs:{n}"));
    }
}

/// The quarter turns, straightening and crop. Lightroom gives the crop as two corners in the picture as the sensor
/// recorded it, before the camera's or your own quarter turns, and its corners turn with `CropAngle` (positive:
/// the crop leans clockwise, so the picture turns the other way). Checked against XMPs from Lightroom whose crops
/// keep the photo's own shape.
fn turn_and_crop(d: &Doc, p: &mut Params, shot: &dyn Fn() -> u16) {
    let cropped = d.get("crs:HasCrop").as_deref() == Some("True");
    let now = d.get("tiff:Orientation").and_then(|v| v.trim().parse::<u16>().ok()).filter(|o| (1..=8).contains(o));
    if now.is_none() && !cropped {
        return;
    }
    let shot = shot().clamp(1, 8);
    let now = now.unwrap_or(shot);
    // (mirrored, quarter turns clockwise) that show a picture of each EXIF orientation upright.
    let turns = |o: u16| [(false, 0), (true, 0), (false, 2), (true, 2), (true, 3), (false, 1), (true, 1), (false, 3)][o as usize - 1];
    let ((m0, r0), (m1, r1)) = (turns(shot), turns(now));
    // The file opens turned the camera's way already: only what Lightroom turned or mirrored since is left to do.
    (p.flip_h, p.rot90) = if m0 == m1 { (false, (r1 + 4 - r0) as u8 % 4) } else { (true, (8 - r0 - r1) as u8 % 4) };
    if !cropped {
        return;
    }
    let edge = |n: &str, def: f32| d.num(n).filter(|v| v.is_finite()).unwrap_or(def);
    let size = |a: &str, b: &str| Some((d.get(a)?.trim().parse::<f32>().ok().filter(|v| *v > 0.0)?, d.get(b)?.trim().parse::<f32>().ok().filter(|v| *v > 0.0)?));
    let (w, h) = size("tiff:ImageWidth", "tiff:ImageLength").unwrap_or((3.0, 2.0));
    let angle = edge("CropAngle", 0.0).clamp(-45.0, 45.0);
    let (sin, cos) = angle.to_radians().sin_cos();
    // The corners from the middle of the picture, in the crop's own upright directions.
    let corner = |x: f32, y: f32| {
        let (x, y) = ((x - 0.5) * w, (y - 0.5) * h);
        [x * cos + y * sin, -x * sin + y * cos]
    };
    let (mut a, mut b) = (corner(edge("CropLeft", 0.0), edge("CropTop", 0.0)), corner(edge("CropRight", 1.0), edge("CropBottom", 1.0)));
    // Then turned as the photo is shown.
    for q in [&mut a, &mut b] {
        if m1 {
            q[0] = -q[0];
        }
        for _ in 0..r1 {
            *q = [-q[1], q[0]];
        }
    }
    let (w, h) = if r1 % 2 == 1 { (h, w) } else { (w, h) };
    let (x0, x1, y0, y1) = (a[0].min(b[0]), a[0].max(b[0]), a[1].min(b[1]), a[1].max(b[1]));
    p.t_rot += if m1 { angle } else { -angle };
    // Straightening zooms in to hide the empty corners (`develop::Mapper`); a crop that reaches further out than
    // that needs the zoom taken back, or it would be cut off.
    let turn = p.t_rot.to_radians();
    let (sin, cos) = (turn.sin().abs(), turn.cos().abs());
    let cover = ((w * cos + h * sin) / w).max((w * sin + h * cos) / h);
    let reach = (x0.abs().max(x1.abs()) / (w / 2.0)).max(y0.abs().max(y1.abs()) / (h / 2.0)) * cover;
    let zoom = p.t_scale / 100.0 * if reach > 1.0 { 1.0 / reach } else { 1.0 };
    p.t_scale = zoom * 100.0;
    let at = |v: f32, len: f32| (0.5 + v * cover * zoom / len).clamp(0.0, 1.0);
    p.crop = [at(x0, w), at(y0, h), 1.0 - at(x1, w), 1.0 - at(y1, h)];
    // Rounding leaves a crop of the whole picture a hair short of it.
    p.crop.iter_mut().filter(|v| **v < 1e-5).for_each(|v| *v = 0.0);
}

pub const LABELS: [&str; 6] = ["", "Red", "Yellow", "Green", "Blue", "Purple"];

/// What other apps and Ferrotype both keep about a photo. "" and an empty list mean none.
#[derive(Clone, Default, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Meta {
    /// `xmp:Rating`; -1 = rejected, as darktable and Bridge write it.
    pub rating: i32,
    /// `xmp:Label` as written: Lightroom's five colours, or another app's own ("Approved" in Bridge).
    pub label: String,
    pub keywords: Vec<String>,
    pub title: String,
    pub caption: String,
}

impl Meta {
    pub fn read(x: &str) -> Meta {
        Meta::from_doc(&Doc::new(x))
    }

    fn from_doc(d: &Doc) -> Meta {
        let mut keywords: Vec<String> = vec![];
        for k in d.list("dc:subject").unwrap_or_default() {
            let k = unescape(k.trim());
            if !k.is_empty() && !keywords.contains(&k) {
                keywords.push(k);
            }
        }
        Meta {
            rating: d.get("xmp:Rating").and_then(|v| v.trim().parse::<f32>().ok()).map_or(0, |v| v as i32),
            label: d.get("xmp:Label").map(|v| v.trim().to_string()).unwrap_or_default(),
            keywords,
            title: d.get("dc:title").unwrap_or_default(),
            caption: d.get("dc:description").unwrap_or_default(),
        }
    }

    pub fn of(p: &Params) -> Meta {
        Meta { rating: if p.flag == -1 { -1 } else { p.rating as i32 }, label: LABELS[p.label.min(5) as usize].into(), keywords: p.keywords.clone(), title: p.title.clone(), caption: p.caption.clone() }
    }

    /// Our number for the label; one outside Lightroom's five reads as none.
    fn colour(&self) -> u8 {
        LABELS.iter().position(|n| n.eq_ignore_ascii_case(&self.label)).unwrap_or(0) as u8
    }

    fn apply_rating(&self, p: &mut Params) {
        if self.rating == -1 {
            p.flag = -1;
        } else {
            p.rating = self.rating.clamp(0, 5) as u8;
            if p.flag == -1 {
                p.flag = 0;
            }
        }
    }

    /// Everything this says, onto a photo Ferrotype has no edits for.
    pub fn apply(&self, p: &mut Params) {
        self.apply_rating(p);
        p.label = self.colour();
        p.keywords = self.keywords.clone();
        (p.title, p.caption) = (self.title.clone(), self.caption.clone());
    }

    /// What another app changed in the XMP since Ferrotype last saw it (`seen`) wins over what Ferrotype saved;
    /// the rest keeps Ferrotype's. Edits saved before `seen` was noted take what the XMP has, except that a title
    /// or caption only fills an empty one: earlier versions never wrote theirs to the XMP.
    pub fn merge(&self, seen: Option<&Meta>, p: &mut Params) {
        let Some(s) = seen else {
            // An XMP that doesn't mention the rating or label isn't one that takes them away.
            if self.rating != 0 {
                self.apply_rating(p);
            }
            if !self.label.is_empty() {
                p.label = self.colour();
            }
            if !self.keywords.is_empty() {
                p.keywords = self.keywords.clone();
            }
            if p.title.is_empty() {
                p.title = self.title.clone();
            }
            if p.caption.is_empty() {
                p.caption = self.caption.clone();
            }
            return;
        };
        if self.rating != s.rating {
            self.apply_rating(p);
        }
        if self.label != s.label {
            p.label = self.colour();
        }
        if self.keywords != s.keywords {
            p.keywords = self.keywords.clone();
        }
        if self.title != s.title {
            p.title = self.title.clone();
        }
        if self.caption != s.caption {
            p.caption = self.caption.clone();
        }
    }
}

impl Meta {
    /// Which of rating, label, keywords, title and caption another app changed in the XMP (this) since Ferrotype
    /// last saw it (`seen`), and Ferrotype didn't (`before` it had what it has now, `ours`): not ours to write.
    fn theirs(&self, before: &Meta, seen: &Meta, ours: &Meta) -> [bool; 5] {
        [
            self.rating != seen.rating && ours.rating == before.rating,
            self.label != seen.label && ours.colour() == before.colour(),
            self.keywords != seen.keywords && ours.keywords == before.keywords,
            self.title != seen.title && ours.title == before.title,
            self.caption != seen.caption && ours.caption == before.caption,
        ]
    }

    /// What to note as seen, now that the XMP says this: a change of another app's that was left alone is still
    /// news the next time the photo is read.
    pub fn keeping_changes(self, before: &Meta, seen: &Meta, p: &Params) -> Meta {
        let [rating, label, keywords, title, caption] = self.theirs(before, seen, &Meta::of(p));
        Meta {
            rating: if rating { seen.rating } else { self.rating },
            label: if label { seen.label.clone() } else { self.label },
            keywords: if keywords { seen.keywords.clone() } else { self.keywords },
            title: if title { seen.title.clone() } else { self.title },
            caption: if caption { seen.caption.clone() } else { self.caption },
        }
    }
}

/// `&amp;`, `&lt;`… and numbered characters (`&#10;`, `&#xE9;`), each read once.
fn unescape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find('&') {
        out.push_str(&rest[..i]);
        rest = &rest[i..];
        let end = rest.find(';').map_or(0, |e| e + 1);
        let known = rest[..if end > 12 { 0 } else { end }].strip_prefix('&').and_then(|e| e.strip_suffix(';')).and_then(|e| Some((e.len() + 2, match e {
            "amp" => '&',
            "lt" => '<',
            "gt" => '>',
            "quot" => '"',
            "apos" => '\'',
            _ => {
                let n = e.strip_prefix('#')?;
                char::from_u32(n.strip_prefix(['x', 'X']).map_or_else(|| n.parse().ok(), |h| u32::from_str_radix(h, 16).ok())?)?
            }
        })));
        let (len, c) = known.unwrap_or((1, '&'));
        out.push(c);
        rest = &rest[len..];
    }
    out.push_str(rest);
    out
}

/// Text for XML and HTML. Control characters are left out: XML can't hold them, and one pasted into a caption
/// would make the whole file unreadable to Lightroom.
pub(crate) fn escape(s: &str) -> String {
    let clean: String = s.chars().filter(|c| !c.is_control() || matches!(c, '\n' | '\t' | '\r')).collect();
    clean.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

/// Cut `r` out of `x`, with the white space before it when nothing else is on its line.
fn cut(x: &mut String, r: Range<usize>) {
    let start = x[..r.start].trim_end_matches([' ', '\t']).len();
    if x[..start].ends_with('\n') && x[r.end..].starts_with(['\n', '\r']) {
        let start = x[..start].trim_end_matches(['\n', '\r']).len();
        x.replace_range(start..r.end, "");
    } else {
        x.replace_range(r, "");
    }
}

/// ` xmlns:pre="…"` when the first description (and what it is in) doesn't declare the prefix. Another
/// description's own declaration doesn't count: using the prefix here on the strength of it (exiftool gives each
/// namespace its own description) made the file invalid XML, which Lightroom then ignored altogether.
fn declare(x: &str, d: &Doc, pre: &str) -> String {
    let uri = match pre {
        "dc" => "http://purl.org/dc/elements/1.1/",
        _ => "http://ns.adobe.com/xap/1.0/",
    };
    let here = d.tops.first().map_or("", |t| &x[..t.end]);
    if here.contains(&format!("xmlns:{pre}=")) { String::new() } else { format!(" xmlns:{pre}=\"{uri}\"") }
}

/// Set (or add) one simple property. False when there is no description to put it in.
fn set_text(x: &mut String, name: &str, value: &str) -> bool {
    let d = Doc::new(x);
    let (at, new) = if let Some(v) = d.attr(name) {
        (v.clone(), value.to_string())
    } else if let Some((whole, _)) = d.elem(name) {
        (whole.clone(), format!("<{name}>{value}</{name}>"))
    } else if let Some(t) = d.tops.first() {
        (t.start..t.start, format!("{} {name}=\"{value}\"", declare(x, &d, name.split(':').next().unwrap_or(""))))
    } else {
        return false;
    };
    x.replace_range(at, &new);
    true
}

/// Set (or add, or remove when `body` is empty) an element property.
fn set_elem(x: &mut String, name: &str, body: &str) -> bool {
    let d = Doc::new(x);
    if let Some((whole, _)) = d.elem(name) {
        let whole = whole.clone();
        if body.is_empty() {
            cut(x, whole);
        } else {
            x.replace_range(whole, &format!("<{name}>{body}</{name}>"));
        }
        return true;
    }
    let attr = d.attr(name).cloned();
    if let Some(v) = &attr {
        // Attribute form (some apps write a title that way): empty it, then add the element.
        x.replace_range(v.clone(), "");
        let d = Doc::new(x);
        let Some((n, v)) = d.attrs.iter().find(|(n, _)| &x[n.clone()] == name).cloned() else { return false };
        x.replace_range(n.start..v.end + 1, "");
    }
    if body.is_empty() {
        return true;
    }
    let d = Doc::new(x);
    let Some(t) = d.tops.first().cloned() else { return false };
    let ns = declare(x, &d, name.split(':').next().unwrap_or(""));
    let elem = format!("\n   <{name}>{body}</{name}>");
    // First thing inside the description: the first closing tag after it may belong to one nested in it.
    if x[t.end..].starts_with('/') {
        x.replace_range(t.end..t.end + 2, &format!(">{elem}\n  </rdf:Description>"));
    } else {
        x.insert_str(t.end + 1, &elem);
    }
    x.insert_str(t.start, &ns);
    true
}

/// Text in several languages: only the default one is ours to change.
fn set_alt(x: &mut String, name: &str, value: &str) -> bool {
    let v = escape(value);
    let default = {
        let d = Doc::new(x);
        d.elem(name).and_then(|(_, inner)| {
            let body = &x[inner.clone()];
            let li = body.find("x-default")?;
            let a = li + body[li..].find('>')? + 1;
            Some(inner.start + a..inner.start + a + body[a..].find("</rdf:li>")?)
        })
    };
    match default {
        Some(r) if !value.is_empty() => {
            x.replace_range(r, &v);
            true
        }
        _ if value.is_empty() => set_elem(x, name, ""),
        _ => set_elem(x, name, &format!("<rdf:Alt><rdf:li xml:lang=\"x-default\">{v}</rdf:li></rdf:Alt>")),
    }
}

/// Take a removed keyword out of Lightroom's keyword tree too (`Places|Portugal|Lisbon`), or it would come back.
fn drop_from_tree(x: &mut String, gone: &[&String]) {
    let kept = {
        let d = Doc::new(x);
        let Some((_, inner)) = d.elem("lr:hierarchicalSubject") else { return };
        let all = items(&x[inner.clone()]);
        let keep: Vec<_> = all.iter().filter(|(_, k)| {
            let k = unescape(k.trim());
            !gone.iter().any(|g| k.rsplit('|').next() == Some(g.as_str()))
        }).collect();
        if keep.len() == all.len() {
            return;
        }
        keep.iter().map(|(tag, k)| format!("<rdf:li{tag}>{k}</rdf:li>")).collect::<String>()
    };
    set_elem(x, "lr:hierarchicalSubject", &if kept.is_empty() { String::new() } else { format!("<rdf:Bag>{kept}</rdf:Bag>") });
}

/// XMP text with this photo's rating, reject flag, label, keywords, title and caption, keeping everything else in
/// `existing` (Lightroom's own edits above all). `before`: what Ferrotype had saved until now, and what the XMP said
/// then (see `Meta::theirs`). None when nothing needs writing, or when there is no place to write it.
pub fn update(existing: Option<&str>, p: &Params, before: Option<(&Meta, &Meta)>) -> Option<String> {
    let ours = Meta::of(p);
    let mut x = match existing {
        Some(x) => x.to_string(),
        None if ours == Meta::default() => return None,
        None => "<x:xmpmeta xmlns:x=\"adobe:ns:meta/\">\n <rdf:RDF xmlns:rdf=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\">\n  <rdf:Description rdf:about=\"\" xmlns:xmp=\"http://ns.adobe.com/xap/1.0/\"/>\n </rdf:RDF>\n</x:xmpmeta>\n".into(),
    };
    let there = Meta::read(&x);
    let [rating, label, keywords, title, caption] = before.map_or([false; 5], |(b, seen)| there.theirs(b, seen, &ours));
    let (mut wrote, mut ok) = (false, true);
    if ours.rating != there.rating && !rating {
        ok &= set_text(&mut x, "xmp:Rating", &ours.rating.to_string());
        wrote = true;
    }
    // A label outside Lightroom's five (Bridge's "Approved", "To Do") reads as none; only rewrite the label when
    // ours really differs, so changing the stars keeps it.
    if there.colour() != ours.colour() && !label {
        ok &= set_text(&mut x, "xmp:Label", &ours.label);
        wrote = true;
    }
    if ours.keywords != there.keywords && !keywords {
        let bag: String = ours.keywords.iter().map(|k| format!("<rdf:li>{}</rdf:li>", escape(k))).collect();
        ok &= set_elem(&mut x, "dc:subject", &if bag.is_empty() { String::new() } else { format!("<rdf:Bag>{bag}</rdf:Bag>") });
        drop_from_tree(&mut x, &there.keywords.iter().filter(|k| !ours.keywords.contains(k)).collect::<Vec<_>>());
        wrote = true;
    }
    for (name, v, was, theirs) in [("dc:title", &ours.title, &there.title, title), ("dc:description", &ours.caption, &there.caption, caption)] {
        if v != was && !theirs {
            ok &= set_alt(&mut x, name, v);
            wrote = true;
        }
    }
    (wrote && ok).then_some(x)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A RAW's white balance from Lightroom is absolute, and Ferrotype's starts from the camera's: the change between
    /// the camera's and Lightroom's is what carries over.
    #[test]
    fn lightroom_raw_white_balance_is_a_change_from_as_shot() {
        let lr = |wb: &str, k: f32, t: f32| format!(r#"<rdf:Description crs:WhiteBalance="{wb}" crs:Temperature="{k}" crs:Tint="{t:+}"/>"#);
        let shot = || Some((5000.0, 10.0));
        let at = |x: &str| parse_with(x, Params::default(), &|| 1, &shot).1;
        // Lightroom's numbers equal to the camera's: as shot.
        let same = at(&lr("Custom", 5000.0, 10.0));
        assert!((same.temp - 5500.0).abs() < 15.0 && same.tint.abs() < 0.01, "{} {}", same.temp, same.tint);
        // Warmer and more magenta in Lightroom: warmer and more magenta here.
        let warm = at(&lr("Custom", 6500.0, 25.0));
        assert!(warm.temp > 6000.0 && (warm.tint - 15.0 * crate::develop::ADOBE_TINT).abs() < 0.01, "{} {}", warm.temp, warm.tint);
        let cool = at(&lr("Custom", 3200.0, 10.0));
        assert!(cool.temp < 4500.0, "{}", cool.temp);
        // "As Shot", or a camera that doesn't say: left as shot.
        assert_eq!(at(&lr("As Shot", 6500.0, 25.0)).temp, 5500.0);
        assert_eq!(parse_with(&lr("Custom", 6500.0, 25.0), Params::default(), &|| 1, &|| None).1.temp, 5500.0);
        // Relative white balance (a JPEG's, a preset's) still wins.
        assert_eq!(at(r#"<rdf:Description crs:IncrementalTemperature="+10" crs:Temperature="6500"/>"#).temp, 5800.0);
    }

    #[test]
    fn colour_temperature_of_light() {
        // D65 and illuminant A, in CIE XYZ: about 6504 K and 2856 K, on (or right by) the curve.
        let (k, t) = crate::develop::temp_tint_of_xyz([0.95047, 1.0, 1.08883]).unwrap();
        assert!((k - 6504.0).abs() < 60.0 && t.abs() < 12.0, "{k} {t}");
        let (k, t) = crate::develop::temp_tint_of_xyz([1.09850, 1.0, 0.35585]).unwrap();
        assert!((k - 2856.0).abs() < 30.0 && t.abs() < 3.0, "{k} {t}");
        // Greener light than daylight is a positive tint (corrected towards magenta).
        let (_, t) = crate::develop::temp_tint_of_xyz([0.90, 1.0, 1.0]).unwrap();
        assert!(t > 0.0, "{t}");
    }

    #[test]
    fn keywords_rewrite_survives_a_stray_closing_tag() {
        let mut x = "<!-- </dc:subject> --><rdf:Description xmlns:dc=\"x\"><dc:subject><rdf:Bag><rdf:li>old</rdf:li></rdf:Bag></dc:subject></rdf:Description>".to_string();
        assert!(set_elem(&mut x, "dc:subject", "<rdf:Bag><rdf:li>new</rdf:li></rdf:Bag>"));
        assert!(x.contains("new") && !x.contains(">old<") && x.contains("<!-- </dc:subject> -->"));
    }

    #[test]
    fn reads_lightroom_settings() {
        let x = r#"<x:xmpmeta><rdf:RDF><rdf:Description crs:Exposure2012="+0.50" crs:Contrast2012="+12" crs:HueAdjustmentBlue="-20"
            crs:ColorGradeShadowHue="210" crs:ColorGradeShadowSat="15" crs:HasCrop="True" crs:CropLeft="0.1" crs:CropRight="0.9"
            crs:CropTop="0" crs:CropBottom="1" crs:ConvertToGrayscale="False">
            <crs:Name><rdf:Alt><rdf:li xml:lang="x-default">Moody blue</rdf:li></rdf:Alt></crs:Name>
            <crs:Look><rdf:Description crs:Name="Adobe Color" crs:Amount="1" crs:Exposure2012="-2.00"/></crs:Look>
            <crs:ToneCurvePV2012><rdf:Seq><rdf:li>0, 20</rdf:li><rdf:li>128, 128</rdf:li><rdf:li>255, 240</rdf:li></rdf:Seq></crs:ToneCurvePV2012>
            </rdf:Description></rdf:RDF></x:xmpmeta>"#;
        let (name, p) = parse(x);
        assert_eq!(name.as_deref(), Some("Moody blue"));
        assert_eq!((p.exposure, p.contrast, p.hsl[5][0], p.grade[0]), (0.5, 12.0, -20.0, [210.0, 15.0, 0.0]));
        assert!((p.crop[0] - 0.1).abs() < 1e-6 && (p.crop[2] - 0.1).abs() < 1e-6);
        assert_eq!(p.curves[0].len(), 3);
        assert!((p.curves[0][0][1] - 20.0 / 255.0).abs() < 1e-6);
    }

    #[test]
    fn keywords_round_trip_with_other_apps() {
        let p = Params { keywords: vec!["street".into(), "Lisbon & Porto".into()], rating: 2, ..Default::default() };
        let fresh = update(None, &p, None).unwrap();
        assert_eq!(Meta::read(&fresh).keywords, p.keywords);
        assert_eq!(Meta::read(&fresh).rating, 2);
        // Lightroom's file: its own settings stay, the subject is replaced.
        let lr = r#"<x:xmpmeta><rdf:RDF><rdf:Description rdf:about="" xmlns:dc="http://purl.org/dc/elements/1.1/" crs:Exposure2012="+1.00" xmp:Rating="2">
   <dc:subject><rdf:Bag><rdf:li>old</rdf:li></rdf:Bag></dc:subject>
  </rdf:Description></rdf:RDF></x:xmpmeta>"#;
        assert_eq!(Meta::read(lr).keywords, vec!["old".to_string()]);
        let out = update(Some(lr), &p, None).unwrap();
        assert_eq!(Meta::read(&out).keywords, p.keywords);
        assert!(out.contains("crs:Exposure2012=\"+1.00\"") && !out.contains(">old<"));
        assert!(update(Some(&out), &p, None).is_none(), "unchanged");
        // Removing every keyword removes the subject.
        let none = update(Some(&out), &Params { rating: 2, ..Default::default() }, None).unwrap();
        assert!(!none.contains("dc:subject"));
    }

    #[test]
    fn ratings_and_labels_round_trip_and_keep_lightroom_settings() {
        let p = Params { rating: 4, label: 3, ..Default::default() };
        let fresh = update(None, &p, None).unwrap();
        assert_eq!((Meta::read(&fresh).rating, Meta::read(&fresh).colour()), (4, 3));
        let lr = r#"<x:xmpmeta><rdf:RDF><rdf:Description rdf:about="" xmlns:crs="http://ns.adobe.com/camera-raw-settings/1.0/" crs:Exposure2012="+1.00" xmp:Rating="2"/></rdf:RDF></x:xmpmeta>"#;
        let rejected = Params { flag: -1, label: 1, ..Default::default() };
        let out = update(Some(lr), &rejected, None).unwrap();
        assert!(out.contains("crs:Exposure2012=\"+1.00\"") && out.contains("xmlns:xmp="));
        let back = parse(&out).1;
        assert_eq!((back.flag, back.label, back.exposure), (-1, 1, 1.0));
        assert!(update(Some(&out), &rejected, None).is_none(), "unchanged: nothing to write");
        // Bridge's own label set: new stars must not wipe a label Ferrotype can't show.
        let bridge = r#"<x:xmpmeta><rdf:RDF><rdf:Description rdf:about="" xmlns:xmp="http://ns.adobe.com/xap/1.0/" xmp:Rating="1" xmp:Label="Approved"/></rdf:RDF></x:xmpmeta>"#;
        let out = update(Some(bridge), &Params { rating: 3, ..Default::default() }, None).unwrap();
        assert!(out.contains("xmp:Label=\"Approved\"") && out.contains("xmp:Rating=\"3\""));
    }

    /// Where the corners of `p`'s crop lie in the photo as the sensor recorded it (0..1), by the renderer's own
    /// geometry. `turns`: how many quarter turns clockwise the file opens with, `w` × `h` the sensor's size.
    fn corners(p: &Params, w: f32, h: f32, turns: u8) -> [f32; 4] {
        let r = (turns + p.rot90) % 4;
        let (fw, fh) = if r % 2 == 1 { (h, w) } else { (w, h) };
        let m = crate::develop::Mapper::new(p, fw as u32, fh as u32);
        let at = |x: f32, y: f32| {
            let (mut x, mut y, ..) = m.map(x * fw, y * fh);
            let (mut w, mut h) = (fw, fh);
            for _ in 0..r {
                (x, y) = (y, w - x); // undo a clockwise turn
                (w, h) = (h, w);
            }
            (x / w, y / h)
        };
        let [l, t, r, b] = p.crop;
        // The corners Lightroom names, which a turn moves to others of the shown picture's.
        let all = [at(l, t), at(1.0 - r, t), at(1.0 - r, 1.0 - b), at(l, 1.0 - b)];
        let k = (turns + p.rot90) as usize % 4;
        let (a, c) = (all[k], all[(k + 2) % 4]);
        [a.0, a.1, c.0, c.1]
    }

    fn lr_crop(orientation: u16, size: (u32, u32), [l, t, r, b]: [f32; 4], angle: f32) -> String {
        format!(r#"<x:xmpmeta><rdf:RDF><rdf:Description tiff:Orientation="{orientation}" tiff:ImageWidth="{}" tiff:ImageLength="{}" crs:HasCrop="True" crs:CropLeft="{l}" crs:CropTop="{t}" crs:CropRight="{r}" crs:CropBottom="{b}" crs:CropAngle="{angle}"/></rdf:RDF></x:xmpmeta>"#, size.0, size.1)
    }

    /// How many quarter turns clockwise show an unmirrored picture of this EXIF orientation upright.
    fn turns(orientation: u16) -> u8 {
        match orientation { 3 => 2, 6 => 1, 8 => 3, _ => 0 }
    }

    #[test]
    fn a_straightened_lightroom_crop_covers_the_same_part_of_the_photo() {
        // Two crops as Lightroom saved them, straightened both ways, that keep the photo's shape; then the same
        // of photos held upright, turned by the camera or in Lightroom, and one that reaches into a far corner.
        for (size, crop, angle) in [
            ((4928, 3264), [0.009908, 0.0, 0.990092, 1.0], 0.53),
            ((6016, 4016), [0.011291, 0.040734, 0.988709, 0.959266], -1.6237),
            ((6000, 4000), [0.02, 0.4, 0.5, 0.97], 4.0),
        ] {
            for (shot, now) in [(1, 1), (8, 8), (6, 6), (3, 3), (1, 6), (8, 1), (6, 3)] {
                let (_, p) = parse_for(&lr_crop(now, size, crop, angle), Params::default(), &|| shot);
                assert!(!p.flip_h && (p.t_rot + angle).abs() < 1e-5, "Lightroom's angle turns the crop, ours the photo");
                assert_eq!((turns(shot) + p.rot90) % 4, turns(now));
                let got = corners(&p, size.0 as f32, size.1 as f32, turns(shot));
                for (g, w) in got.iter().zip(crop) {
                    assert!((g - w).abs() < 2e-3, "{shot}->{now} {angle}: {got:?} is not {crop:?}");
                }
            }
        }
        // The first two are the photo's own shape once cropped.
        let p = parse(&lr_crop(1, (6016, 4016), [0.011291, 0.040734, 0.988709, 0.959266], -1.6237)).1;
        let [l, t, r, b] = p.crop;
        assert!(((1.0 - l - r) / (1.0 - t - b) - 1.0).abs() < 1e-3);
    }

    #[test]
    fn a_portrait_photo_keeps_its_crop_and_turns() {
        // Held on its side: Lightroom's left edge is the sensor's, which is the bottom of the photo as shown.
        let (_, p) = parse_for(&lr_crop(8, (6000, 4000), [0.1, 0.2, 1.0, 1.0], 0.0), Params::default(), &|| 8);
        assert_eq!((p.rot90, p.t_rot), (0, 0.0));
        let want = [0.2, 0.0, 0.0, 0.1];
        assert!(p.crop.iter().zip(want).all(|(a, b)| (a - b).abs() < 1e-5), "{:?}", p.crop);
        // Turned in Lightroom without a crop; and mirrored there.
        let turned = r#"<rdf:Description tiff:Orientation="6"/>"#;
        assert_eq!(parse_for(turned, Params::default(), &|| 1).1.rot90, 1);
        assert_eq!(parse_for(turned, Params::default(), &|| 6).1.rot90, 0);
        let mirrored = parse_for(r#"<rdf:Description tiff:Orientation="2"/>"#, Params::default(), &|| 1).1;
        assert!(mirrored.flip_h && mirrored.rot90 == 0);
    }

    #[test]
    fn a_stray_ampersand_is_read_as_it_is() {
        // Not valid in XML, except between <![CDATA[ and ]]>. The twelfth byte falls inside a letter.
        assert_eq!(unescape("Tom &ééééééé; Jo &amp; R&D"), "Tom &ééééééé; Jo & R&D");
    }

    #[test]
    fn edits_already_in_the_pixels_are_not_applied_again() {
        let x = r#"<rdf:Description crs:AlreadyApplied="True" crs:Exposure2012="+2.00" xmp:Rating="3"/>"#;
        let p = parse(x).1;
        assert_eq!((p.exposure, p.rating), (0.0, 3));
    }

    /// Every start tag is closed, every prefix declared where it is used: what Lightroom needs to read it at all.
    fn well_formed(x: &str) {
        let d = Doc::new(x);
        assert!(!d.tops.is_empty(), "{x}");
        let mut open: Vec<(&str, Vec<&str>)> = vec![];
        for s in x.split('<').skip(1) {
            let tag = &s[..s.find('>').unwrap_or_else(|| panic!("an unclosed tag in {x}"))];
            if tag.starts_with(['?', '!']) {
                continue;
            }
            if let Some(name) = tag.strip_prefix('/') {
                assert_eq!(open.pop().map(|o| o.0), Some(name), "{x}");
                continue;
            }
            let name = tag.split([' ', '\n', '/']).next().unwrap();
            let ns: Vec<&str> = tag.split("xmlns:").skip(1).filter_map(|n| n.split('=').next()).collect();
            open.push((name, ns));
            for used in tag.split([' ', '\n', '/']).filter_map(|a| a.split('=').next()?.split_once(':')).map(|n| n.0) {
                assert!(["xmlns", "xml"].contains(&used) || open.iter().any(|o| o.1.contains(&used)), "{used}: is not declared in {x}");
            }
            if tag.ends_with('/') {
                open.pop();
            }
        }
        assert!(open.is_empty(), "{x}");
    }

    const NS: &str = r#"xmlns:x="adobe:ns:meta/""#;

    #[test]
    fn new_properties_go_to_the_photo_not_into_a_nested_part() {
        // Lightroom's own layout: the first `</rdf:Description>` is the profile's, inside `crs:Look`.
        let lr = format!(r#"<x:xmpmeta {NS}>
 <rdf:RDF xmlns:rdf="r">
  <rdf:Description rdf:about="" xmlns:xmp="http://ns.adobe.com/xap/1.0/" xmlns:crs="c"
   xmp:Rating="2" crs:Exposure2012="+1.00">
   <crs:Look>
    <rdf:Description crs:Name="Adobe Color">
     <crs:Parameters><rdf:Description crs:Exposure2012="-3.00" xmlns:dc="http://purl.org/dc/elements/1.1/"/></crs:Parameters>
    </rdf:Description>
   </crs:Look>
  </rdf:Description>
 </rdf:RDF>
</x:xmpmeta>"#);
        assert_eq!(parse(&lr).1.exposure, 1.0);
        let p = Params { rating: 4, label: 2, keywords: vec!["Lisbon & Porto".into()], title: "Harbour <1>".into(), caption: "Café".into(), ..Default::default() };
        let out = update(Some(&lr), &p, None).unwrap();
        well_formed(&out);
        assert_eq!(Meta::read(&out), Meta::of(&p));
        // The nested part is as it was, and everything else too.
        let (a, b) = (lr.find("<crs:Look>").unwrap(), lr.find("</crs:Look>").unwrap());
        assert!(out.contains(&lr[a..b]) && out.contains("crs:Exposure2012=\"+1.00\""));
        // Back to nothing: what was added goes again.
        let none = update(Some(&out), &Params::default(), None).unwrap();
        well_formed(&none);
        assert_eq!(Meta::read(&none), Meta::default());
        assert!(!none.contains("dc:subject") && !none.contains("dc:title"));
    }

    #[test]
    fn exiftools_layout_is_read_and_written() {
        // One description for each namespace, single quotes, elements instead of attributes.
        let et = format!("<?xpacket begin='' id='W5M0MpCehiHzreSzNTczkc9d'?>\n<x:xmpmeta {NS}>\n<rdf:RDF xmlns:rdf='r'>\n\n <rdf:Description rdf:about=''\n  xmlns:dc='http://purl.org/dc/elements/1.1/'>\n  <dc:subject>\n   <rdf:Bag>\n    <rdf:li>caf&#xE9;</rdf:li>\n    <rdf:li>a &gt; b</rdf:li>\n   </rdf:Bag>\n  </dc:subject>\n </rdf:Description>\n\n <rdf:Description rdf:about=''\n  xmlns:xmp='http://ns.adobe.com/xap/1.0/'>\n  <xmp:Label>Red</xmp:Label>\n  <xmp:Rating>3</xmp:Rating>\n </rdf:Description>\n</rdf:RDF>\n</x:xmpmeta>\n<?xpacket end='w'?>");
        let there = Meta::read(&et);
        assert_eq!((there.rating, there.colour(), there.keywords.clone()), (3, 1, vec!["café".to_string(), "a > b".into()]));
        let p = Params { rating: 5, label: 1, keywords: there.keywords, title: "T".into(), ..Default::default() };
        let out = update(Some(&et), &p, None).unwrap();
        well_formed(&out);
        assert_eq!(Meta::read(&out), Meta::of(&p));
        assert!(out.contains("<xmp:Rating>5</xmp:Rating>") && out.contains("caf&#xE9;"), "keywords that are the same stay as they were");
        // A rating where only `dc` is declared gets its namespace.
        let dc = format!("<x:xmpmeta {NS}><rdf:RDF xmlns:rdf='r'><rdf:Description rdf:about='' xmlns:dc='http://purl.org/dc/elements/1.1/'/><rdf:Description rdf:about='' xmlns:xmp='http://ns.adobe.com/xap/1.0/' xmp:CreatorTool='x'/></rdf:RDF></x:xmpmeta>");
        well_formed(&update(Some(&dc), &p, None).unwrap());
    }

    #[test]
    fn a_removed_keyword_leaves_the_keyword_tree_and_other_languages_stay() {
        let x = format!(r#"<x:xmpmeta {NS}><rdf:RDF xmlns:rdf="r"><rdf:Description rdf:about="" xmlns:dc="http://purl.org/dc/elements/1.1/" xmlns:lr="l">
   <dc:title><rdf:Alt><rdf:li xml:lang="x-default">Port</rdf:li><rdf:li xml:lang="pt">Porto</rdf:li></rdf:Alt></dc:title>
   <dc:subject><rdf:Bag><rdf:li>Lisbon</rdf:li><rdf:li>street</rdf:li></rdf:Bag></dc:subject>
   <lr:hierarchicalSubject><rdf:Bag><rdf:li>Places|Lisbon</rdf:li><rdf:li>street</rdf:li></rdf:Bag></lr:hierarchicalSubject>
  </rdf:Description></rdf:RDF></x:xmpmeta>"#);
        let p = Params { keywords: vec!["street".into()], title: "Harbour".into(), ..Default::default() };
        let out = update(Some(&x), &p, None).unwrap();
        well_formed(&out);
        assert!(!out.contains("Lisbon") && out.contains("<rdf:li>street</rdf:li>"));
        assert!(out.contains(r#"<rdf:li xml:lang="x-default">Harbour</rdf:li><rdf:li xml:lang="pt">Porto</rdf:li>"#));
    }

    #[test]
    fn what_changed_last_wins_whichever_app_changed_it() {
        let xmp = |rating: i32, title: &str| Meta { rating, title: title.into(), ..Default::default() };
        // Ferrotype saved 2 stars, and the XMP says so. Lightroom makes it 5: that is taken.
        let mut p = Params { rating: 2, title: "Ours".into(), ..Default::default() };
        xmp(5, "Ours").merge(Some(&xmp(2, "Ours")), &mut p);
        assert_eq!((p.rating, p.title.as_str()), (5, "Ours"));
        // Ferrotype's own change that didn't reach the XMP (a read-only file) stays.
        let mut p = Params { rating: 3, ..Default::default() };
        xmp(2, "").merge(Some(&xmp(2, "")), &mut p);
        assert_eq!(p.rating, 3);
        // Stars taken away in Lightroom go here too; and a reject flag.
        let mut p = Params { rating: 3, flag: -1, ..Default::default() };
        xmp(0, "").merge(Some(&xmp(-1, "")), &mut p);
        assert_eq!((p.rating, p.flag), (0, 0));
        // Saved before this was noted: the XMP's stars win, a caption of ours isn't wiped by one that isn't there.
        let mut p = Params { rating: 1, caption: "Ours".into(), ..Default::default() };
        Meta { rating: 4, title: "Theirs".into(), ..Default::default() }.merge(None, &mut p);
        assert_eq!((p.rating, p.title.as_str(), p.caption.as_str()), (4, "Theirs", "Ours"));
    }

    #[test]
    fn damaged_text_is_read_as_far_as_it_goes_and_left_alone() {
        // An empty tag with a stray character before its end: writing into it used to panic.
        let stray = "<x:xmpmeta xmlns:x=\"adobe:ns:meta/\"><rdf:RDF><rdf:Description rdf:about=\"\"/\u{FFFD}></rdf:RDF></x:xmpmeta>";
        assert!(update(Some(stray), &Params { rating: 3, title: "t".into(), ..Default::default() }, None).is_none());
        for x in ["", "<", "<rdf:Description", "<rdf:Description xmp:Rating", "<rdf:Description xmp:Rating=\"3", "<!--", "</", "<rdf:Description><dc:subject><rdf:li>a", "&#x110000;&#;&;&"] {
            let p = parse(x).1;
            assert_eq!(p.keywords.len(), 0, "{x}");
        }
        assert!(update(Some("not an xmp"), &Params { rating: 3, ..Default::default() }, None).is_none());
        assert_eq!(unescape("&amp;lt; &#233; &#xe9; & &nope; &#x110000;"), "&lt; é é & &nope; &#x110000;");
    }
}
