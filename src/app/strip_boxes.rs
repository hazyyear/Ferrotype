//! The boxes on the light table: what they stand for, moving and resizing them by hand, and fitting them to frames
//! that are in the roll already.
use super::scan_view::flip_frame;
use super::*;
use crate::develop::Spot;

/// Trimmed off the scan's left, top, right and bottom, as fractions: how `Params::crop` says it.
pub(super) type Crop = [f32; 4];

/// The least a box may measure, as a share of the scan in either direction.
const SMALLEST: f32 = 0.02;

/// What a drag on the light table does.
#[derive(Clone, Copy)]
pub(super) enum Drag {
    /// Moves a whole box. Holds the box, where the drag started, and its crop then.
    Move(usize, [f32; 2], Crop),
    /// Moves the sides that are on (left, top, right, bottom): one for an edge, two for a corner.
    Sides(usize, [bool; 4]),
    /// Draws a new box from this point.
    Draw([f32; 2]),
}

/// What is under the point `at` (fractions of the scan): a box, and the sides of it within `tol` (across, down).
/// The box in `first` (the chosen one) wins where two meet.
pub(super) fn grab(boxes: &[Crop], first: usize, at: [f32; 2], tol: [f32; 2]) -> Option<(usize, [bool; 4])> {
    let [x, y] = at;
    let hit = |c: &Crop| {
        let (l, t, r, b) = (c[0], c[1], 1.0 - c[2], 1.0 - c[3]);
        if x < l - tol[0] || x > r + tol[0] || y < t - tol[1] || y > b + tol[1] {
            return None;
        }
        // On a small box the inside keeps the middle half, so it can still be moved.
        let (tx, ty) = (tol[0].min((r - l) / 4.0), tol[1].min((b - t) / 4.0));
        Some([x < l + tx, y < t + ty, x > r - tx, y > b - ty])
    };
    let order = std::iter::once(first).chain((0..boxes.len()).filter(|i| *i != first));
    order.filter_map(|i| Some((i, hit(boxes.get(i)?)?))).next()
}

/// `from` moved by `by`, kept on the scan.
pub(super) fn moved(from: Crop, by: [f32; 2]) -> Crop {
    let (dx, dy) = (by[0].clamp(-from[0], from[2]), by[1].clamp(-from[1], from[3]));
    [from[0] + dx, from[1] + dy, from[2] - dx, from[3] - dy]
}

/// `c` with the sides that are on brought to `at`.
pub(super) fn sides_to(c: Crop, on: [bool; 4], at: [f32; 2]) -> Crop {
    let mut c = c;
    let far = [at[0], at[1], 1.0 - at[0], 1.0 - at[1]];
    for k in (0..4).filter(|k| on[*k]) {
        c[k] = far[k].clamp(0.0, (1.0 - c[(k + 2) % 4] - SMALLEST).max(0.0));
    }
    c
}

/// The box between two points, if it is big enough to be meant.
pub(super) fn drawn(a: [f32; 2], b: [f32; 2]) -> Option<Crop> {
    let on = |v: f32| v.clamp(0.0, 1.0);
    let c = [on(a[0].min(b[0])), on(a[1].min(b[1])), 1.0 - on(a[0].max(b[0])), 1.0 - on(a[1].max(b[1]))];
    (1.0 - c[0] - c[2] > SMALLEST && 1.0 - c[1] - c[3] > SMALLEST).then_some(c)
}

/// `c` with `percent` of the frame's own size taken off every side.
pub(super) fn trimmed(c: Crop, percent: f32) -> Crop {
    let (w, h) = ((1.0 - c[0] - c[2]) * percent / 100.0, (1.0 - c[1] - c[3]) * percent / 100.0);
    [c[0] + w, c[1] + h, c[2] + w, c[3] + h]
}

/// How much two boxes are the same one: what they share, over what they cover together.
fn overlap(a: Crop, b: Crop) -> f32 {
    let size = |c: Crop| (1.0 - c[0] - c[2]).max(0.0) * (1.0 - c[1] - c[3]).max(0.0);
    let both = size([a[0].max(b[0]), a[1].max(b[1]), a[2].max(b[2]), a[3].max(b[3])]);
    both / (size(a) + size(b) - both).max(1e-6)
}

/// For each of `boxes`, the one of `old` it is, going by where they are. Each old one is used once.
pub(super) fn same_boxes(boxes: &[Crop], old: &[Crop]) -> Vec<Option<usize>> {
    let mut free: Vec<bool> = vec![true; old.len()];
    boxes.iter().map(|b| {
        let best = (0..old.len()).filter(|k| free[*k]).map(|k| (k, overlap(*b, old[k]))).max_by(|a, b| a.1.total_cmp(&b.1)).filter(|x| x.1 > 0.5)?.0;
        free[best] = false;
        Some(best)
    }).collect()
}

/// Where a frame's box is on the scan as it was made (no turns, no mirroring), and how the frame is turned and
/// mirrored from there: `place` the other way round.
pub(super) fn box_of(p: &Params) -> (Crop, u8, bool) {
    let mut q = Params { crop: p.crop, rot90: p.rot90, flip_h: p.flip_h, ..Default::default() };
    let turns = if p.flip_h { (4 - p.rot90 % 4) % 4 } else { p.rot90 % 4 };
    take_back(&mut q, turns, p.flip_h);
    (q.crop, turns, p.flip_h)
}

fn take_back(p: &mut Params, turns: u8, flip: bool) {
    (0..turns % 4).for_each(|_| p.rotate(false));
    if flip {
        flip_frame(p);
    }
}

/// Give a frame a box, turn and mirroring on its scan. `was` is the turn and mirroring it has now. Its heal spots
/// stay where they are on the film; `dust` is added to them.
pub(super) fn place(p: &mut Params, was: (u8, bool), crop: Crop, now: (u8, bool), dust: Vec<Spot>) {
    take_back(p, was.0, was.1);
    p.crop = crop;
    p.spots.extend(dust);
    if now.1 {
        flip_frame(p);
    }
    (0..now.0 % 4).for_each(|_| p.rotate(true));
}

/// `np` with one film base and one set of levels for all of a strip's frames, measured on all of them together, so
/// they print alike: a dark frame stays darker than a bright one.
pub(super) fn balance(scan: &Rgb32FImage, boxes: &[Crop], np: &negative::NegParams) -> negative::NegParams {
    let (w, h) = (scan.width() as f32, scan.height() as f32);
    let mut px: Vec<f32> = vec![];
    for c in boxes {
        for y in (c[1] * h) as u32..((1.0 - c[3]) * h) as u32 {
            for x in (c[0] * w) as u32..((1.0 - c[2]) * w) as u32 {
                px.extend(scan.get_pixel(x.min(scan.width() - 1), y.min(scan.height() - 1)).0);
            }
        }
    }
    let n = (px.len() / 3) as u32;
    let Some(all) = Rgb32FImage::from_raw(n, 1, px).filter(|_| n > 0) else { return np.clone() };
    let (base, levels) = negative::analyse(&all, &negative::NegParams { levels: None, ..np.clone() });
    negative::NegParams { base: Some(np.base.unwrap_or(base)), levels: Some(levels), ..np.clone() }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn near(a: Crop, b: Crop) -> bool {
        a.iter().zip(&b).all(|(a, b)| (a - b).abs() < 1e-5)
    }

    #[test]
    fn boxes_are_taken_hold_of_by_edge_corner_and_middle() {
        let boxes = [[0.1, 0.2, 0.7, 0.2], [0.3, 0.2, 0.5, 0.2]];
        let tol = [0.01, 0.02];
        assert_eq!(grab(&boxes, 0, [0.2, 0.5], tol), Some((0, [false; 4])));
        assert_eq!(grab(&boxes, 0, [0.105, 0.5], tol), Some((0, [true, false, false, false])));
        assert_eq!(grab(&boxes, 0, [0.105, 0.79], tol), Some((0, [true, false, false, true])));
        // Where two boxes meet, the chosen one's edge is the one taken.
        assert_eq!(grab(&boxes, 0, [0.3, 0.5], tol), Some((0, [false, false, true, false])));
        assert_eq!(grab(&boxes, 1, [0.3, 0.5], tol), Some((1, [true, false, false, false])));
        assert_eq!(grab(&boxes, 0, [0.8, 0.5], tol), None);
    }

    #[test]
    fn boxes_stay_on_the_scan_and_never_turn_inside_out() {
        assert!(near(moved([0.1, 0.1, 0.6, 0.1], [-0.5, 0.05]), [0.0, 0.15, 0.7, 0.05]));
        assert!(near(sides_to([0.1, 0.1, 0.6, 0.1], [false, false, true, false], [0.5, 0.0]), [0.1, 0.1, 0.5, 0.1]));
        let c = sides_to([0.1, 0.1, 0.6, 0.1], [true, false, false, false], [0.9, 0.0]);
        assert!(1.0 - c[0] - c[2] >= SMALLEST - 1e-6, "{c:?}");
        assert!(near(drawn([0.5, 0.8], [0.2, 0.1]).unwrap(), [0.2, 0.1, 0.5, 0.2]));
        assert!(drawn([0.5, 0.5], [0.505, 0.9]).is_none(), "a click is not a box");
    }

    #[test]
    fn a_frame_in_the_roll_gives_back_its_box() {
        let spot = Spot { x: 0.3, y: 0.4, sx: 0.35, sy: 0.4, ..Default::default() };
        for turns in 0..4 {
            for flip in [false, true] {
                let mut p = Params { spots: vec![spot.clone()], ..Default::default() };
                place(&mut p, (0, false), [0.1, 0.2, 0.3, 0.05], (turns, flip), vec![]);
                let (c, t, f) = box_of(&p);
                assert!(near(c, [0.1, 0.2, 0.3, 0.05]) && t == turns && f == flip, "{turns} {flip}: {c:?} {t} {f}");
                // Placed again without a turn, its spot is where it was on the film.
                place(&mut p, (t, f), c, (0, false), vec![]);
                assert!((p.spots[0].x - 0.3).abs() < 1e-5 && (p.spots[0].y - 0.4).abs() < 1e-5 && p.rot90 == 0 && !p.flip_h);
            }
        }
    }

    #[test]
    fn boxes_found_again_are_known_by_where_they_are() {
        let old = [[0.0, 0.1, 0.8, 0.1], [0.25, 0.1, 0.55, 0.1], [0.5, 0.1, 0.3, 0.1]];
        // The second was missed this time, the others moved a little, and there is one more.
        let now = [[0.01, 0.1, 0.8, 0.1], [0.51, 0.11, 0.29, 0.1], [0.75, 0.1, 0.05, 0.1]];
        assert_eq!(same_boxes(&now, &old), [Some(0), Some(2), None]);
    }

    #[test]
    fn a_strip_balanced_together_keeps_a_dark_frame_dark() {
        // Two frames side by side: densities 0.2 to 1.2 and 0.2 to 0.7 over an orange base.
        let base = [0.8f32, 0.45, 0.25];
        let img = Rgb32FImage::from_fn(200, 50, |x, _| {
            let d = if x < 100 { 0.2 + x as f32 / 100.0 } else { 0.2 + (x - 100) as f32 / 200.0 };
            image::Rgb(base.map(|b| b * 10f32.powf(-d)))
        });
        let np = negative::NegParams { enabled: true, base: Some(base), ..Default::default() };
        let both = balance(&img, &[[0.0, 0.0, 0.5, 0.0], [0.5, 0.0, 0.0, 0.0]], &np);
        let alone = balance(&img, &[[0.5, 0.0, 0.0, 0.0]], &np);
        assert_eq!(both.base, Some(base));
        let (b, a) = (both.levels.unwrap(), alone.levels.unwrap());
        assert!((b[1][1] - 1.19).abs() < 0.03 && (a[1][1] - 0.7).abs() < 0.03, "{b:?} {a:?}");
    }
}
