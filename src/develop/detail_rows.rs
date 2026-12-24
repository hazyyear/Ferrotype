//! The detail stage, and the blur of a large plane, a row at a time.
//!
//! The plain way (`detail`, `blur_full`) makes whole planes one after another: the picture split into luminance
//! and two colour differences, each blur's three passes along the rows and three down the columns, then the
//! sharpened result. On a large picture every one of those passes reads and writes tens of megabytes that have
//! long left the processor's cache, and the stage spends most of its time waiting on memory.
//!
//! Here the same passes run as a chain of small steps on rows: a row is split, goes through each blur's row
//! passes, and each column pass takes in rows and gives out blurred ones a few rows behind, keeping only the
//! rows its window needs. The finished rows of all the blurs meet in the step that puts the picture back
//! together, which writes over the row it read. Everything a row needs stays in the cache, and the picture is
//! read once and written once.
//!
//! The arithmetic is the plain code's, operation for operation, so the results are the same bits (the tests
//! compare them). A column pass keeps a running sum that the plain code starts afresh every 64 rows
//! (`COL_BAND`), and the sum's rounding depends on where it started, so a chain here starts its sums at the same
//! rows: the picture is cut into tasks of whole bands, and a task first runs its column passes over the bands
//! just above its own to arrive at its first row with the same sums.
//!
//! A box under three pixels wide (`r` is 0), which is what sharpening and noise reduction come to in the preview and
//! in small prints, has no running sum: its rows skip the turning, and its tasks need only the three rows either side.

use super::tone_block::{hue_of, Smooth};
use super::*;

/// Pixels in a block of the step that puts the picture back together.
const B: usize = 64;

/// Rows that go through the passes along the rows together.
const LANES: usize = 8;
/// The values of `LANES` rows at one column.
type Across = [f32; LANES];

/// The three passes along the rows (`box_row` three times over) for `LANES` rows at once, from `t0` to `t[2]`.
/// The rows are held turned, each column's values together, so that a step of the running sum is one SIMD
/// instruction for all the rows. A running sum has to wait for its last add before the next, which is what
/// limits a pass along one row; here the wait is shared by `LANES` rows, and the three passes run a few columns
/// apart in one loop, so the processor works on all three sums while each waits. Each row's sums are the same
/// adds in the same order as `box_row` makes.
#[inline(always)]
fn rows3(t0: &[Across], t: &mut [Vec<Across>; 3], w: usize, b: BoxWidth) {
    // (Two loops of their own, so that a box of whole pixels does no more work than it needs.)
    if b.edge > 0.0 { rows3_with::<true>(t0, t, w, b) } else { rows3_with::<false>(t0, t, w, b) }
}

#[inline(always)]
fn rows3_with<const EDGE: bool>(t0: &[Across], t: &mut [Vec<Across>; 3], w: usize, b: BoxWidth) {
    let (r, edge, inv) = (b.r, b.edge, b.inv());
    let [t1, t2, t3] = t;
    let (t0, t1, t2, t3) = (&t0[..w], &mut t1[..w], &mut t2[..w], &mut t3[..w]);
    // The sum a pass starts with, added up as `box_row` does.
    let start = |s: &[Across]| -> Across { std::array::from_fn(|j| (0..=2 * r).map(|i| s[i.saturating_sub(r).min(w - 1)][j]).sum()) };
    let ends = |x: usize| ((x + r + 1).min(w - 1), x.saturating_sub(r), x.saturating_sub(r + 1));
    #[inline(always)]
    fn step<const EDGE: bool>(o: &mut Across, acc: &mut Across, (edge, inv): (f32, f32), add: &Across, sub: &Across, out: &Across) {
        for j in 0..LANES {
            o[j] = if EDGE { (acc[j] + edge * (out[j] + add[j])) * inv } else { acc[j] * inv };
            acc[j] += add[j] - sub[j];
        }
    }
    let k = (edge, inv);
    // The second pass runs r + 1 columns behind the first, where the columns it reads are finished, and the
    // third as far behind the second.
    let lag = r + 1;
    let mut a1 = start(t0);
    let (mut a2, mut a3) = ([0f32; LANES], [0f32; LANES]);
    for v in 0..w + 2 * lag {
        if v < w {
            let (add, sub, out) = ends(v);
            step::<EDGE>(&mut t1[v], &mut a1, k, &t0[add], &t0[sub], &t0[out]);
        }
        if v >= lag && v - lag < w {
            if v == lag {
                a2 = start(t1);
            }
            let x = v - lag;
            let (add, sub, out) = ends(x);
            let (p, q, o) = (t1[add], t1[sub], t1[out]);
            step::<EDGE>(&mut t2[x], &mut a2, k, &p, &q, &o);
        }
        if v >= 2 * lag {
            if v == 2 * lag {
                a3 = start(t2);
            }
            let x = v - 2 * lag;
            let (add, sub, out) = ends(x);
            let (p, q, o) = (t2[add], t2[sub], t2[out]);
            step::<EDGE>(&mut t3[x], &mut a3, k, &p, &q, &o);
        }
    }
}

/// Four rows turned into lanes `lane..lane + 4` of `t`: `t[x][lane + j] = rows[j][x]`.
#[inline(always)]
fn turn_in(rows: [&[f32]; 4], t: &mut [Across], lane: usize) {
    let w = t.len();
    let mut x = 0;
    #[cfg(target_arch = "x86_64")]
    {
        use std::arch::x86_64::*;
        let rows = rows.map(|r| &r[..w]);
        while x + 4 <= w {
            // SAFETY: SSE is part of x86-64; each load reads x..x + 4 of a row of w values, each store writes four
            // of the eight lanes of one of t[x..x + 4].
            unsafe {
                let (a, b, c, d) = (_mm_loadu_ps(rows[0].as_ptr().add(x)), _mm_loadu_ps(rows[1].as_ptr().add(x)), _mm_loadu_ps(rows[2].as_ptr().add(x)), _mm_loadu_ps(rows[3].as_ptr().add(x)));
                let (ab_lo, ab_hi, cd_lo, cd_hi) = (_mm_unpacklo_ps(a, b), _mm_unpackhi_ps(a, b), _mm_unpacklo_ps(c, d), _mm_unpackhi_ps(c, d));
                let o = t.as_mut_ptr().add(x) as *mut f32;
                _mm_storeu_ps(o.add(lane), _mm_movelh_ps(ab_lo, cd_lo));
                _mm_storeu_ps(o.add(LANES + lane), _mm_movehl_ps(cd_lo, ab_lo));
                _mm_storeu_ps(o.add(2 * LANES + lane), _mm_movelh_ps(ab_hi, cd_hi));
                _mm_storeu_ps(o.add(3 * LANES + lane), _mm_movehl_ps(cd_hi, ab_hi));
            }
            x += 4;
        }
    }
    #[cfg(target_arch = "aarch64")]
    {
        let rows = rows.map(|r| &r[..w]);
        while x + 4 <= w {
            // SAFETY: NEON is part of AArch64; the same reads and writes as the x86-64 code above.
            unsafe {
                let i = [0, 1, 2, 3].map(|j| rows[j].as_ptr().add(x));
                let o = t.as_mut_ptr().add(x) as *mut f32;
                let o = [0, 1, 2, 3].map(|k| o.add(k * LANES + lane));
                neon_turn4(i, o);
            }
            x += 4;
        }
    }
    for x in x..w {
        for j in 0..4 {
            t[x][lane + j] = rows[j][x];
        }
    }
}

/// A 4 x 4 block turned over with NEON: value `k` of output `j` is value `j` of input `k`. Only moves bits.
///
/// # Safety
/// Each `i[k]` must be readable and each `o[k]` writable for four f32s.
#[cfg(target_arch = "aarch64")]
#[inline(always)]
unsafe fn neon_turn4(i: [*const f32; 4], o: [*mut f32; 4]) {
    use std::arch::aarch64::*;
    // SAFETY: the caller's promise; NEON is part of AArch64.
    unsafe {
        let (a, b, c, d) = (vld1q_f32(i[0]), vld1q_f32(i[1]), vld1q_f32(i[2]), vld1q_f32(i[3]));
        // a0 b0 a2 b2, a1 b1 a3 b3, c0 d0 c2 d2, c1 d1 c3 d3
        let (ab0, ab1, cd0, cd1) = (vtrn1q_f32(a, b), vtrn2q_f32(a, b), vtrn1q_f32(c, d), vtrn2q_f32(c, d));
        let (ab0, ab1, cd0, cd1) = (vreinterpretq_f64_f32(ab0), vreinterpretq_f64_f32(ab1), vreinterpretq_f64_f32(cd0), vreinterpretq_f64_f32(cd1));
        vst1q_f32(o[0], vreinterpretq_f32_f64(vtrn1q_f64(ab0, cd0)));
        vst1q_f32(o[1], vreinterpretq_f32_f64(vtrn1q_f64(ab1, cd1)));
        vst1q_f32(o[2], vreinterpretq_f32_f64(vtrn2q_f64(ab0, cd0)));
        vst1q_f32(o[3], vreinterpretq_f32_f64(vtrn2q_f64(ab1, cd1)));
    }
}

/// The other way: `rows[j][x] = t[x][lane + j]` for four rows held one after another in `rows`.
#[inline(always)]
fn turn_out(t: &[Across], lane: usize, rows: &mut [f32], n: usize) {
    let w = t.len();
    debug_assert!(n >= 1 && n <= 4 && rows.len() >= n * w);
    let mut x = 0;
    #[cfg(target_arch = "x86_64")]
    if n == 4 {
        use std::arch::x86_64::*;
        let rows = &mut rows[..4 * w];
        while x + 4 <= w {
            // SAFETY: as in `turn_in`, the other way round: four lanes of each of t[x..x + 4] are read, and x..x + 4
            // of each of the four rows written.
            unsafe {
                let i = t.as_ptr().add(x) as *const f32;
                let (a, b, c, d) = (_mm_loadu_ps(i.add(lane)), _mm_loadu_ps(i.add(LANES + lane)), _mm_loadu_ps(i.add(2 * LANES + lane)), _mm_loadu_ps(i.add(3 * LANES + lane)));
                let (ab_lo, ab_hi, cd_lo, cd_hi) = (_mm_unpacklo_ps(a, b), _mm_unpackhi_ps(a, b), _mm_unpacklo_ps(c, d), _mm_unpackhi_ps(c, d));
                let o = rows.as_mut_ptr();
                _mm_storeu_ps(o.add(x), _mm_movelh_ps(ab_lo, cd_lo));
                _mm_storeu_ps(o.add(w + x), _mm_movehl_ps(cd_lo, ab_lo));
                _mm_storeu_ps(o.add(2 * w + x), _mm_movelh_ps(ab_hi, cd_hi));
                _mm_storeu_ps(o.add(3 * w + x), _mm_movehl_ps(cd_hi, ab_hi));
            }
            x += 4;
        }
    }
    #[cfg(target_arch = "aarch64")]
    if n == 4 {
        let rows = &mut rows[..4 * w];
        while x + 4 <= w {
            // SAFETY: as in the x86-64 code above: four lanes of each of t[x..x + 4] read, x..x + 4 of each row written.
            unsafe {
                let i = t.as_ptr().add(x) as *const f32;
                let o = rows.as_mut_ptr();
                neon_turn4([0, 1, 2, 3].map(|k| i.add(k * LANES + lane)), [0, 1, 2, 3].map(|j| o.add(j * w + x)));
            }
            x += 4;
        }
    }
    for (j, row) in rows.chunks_mut(w).take(n).enumerate() {
        for x in x..w {
            row[x] = t[x][lane + j];
        }
    }
}

/// What a task keeps for the passes along the rows: turned rows going in (two planes' worth, for the two colour
/// planes, which are made from the same rows of the picture), the passes' own, and four plain rows of each.
struct Scratch {
    t0: [Vec<Across>; 2],
    t: [Vec<Across>; 3],
    rows: [Vec<f32>; 2],
    /// Two rows for `Chain::take_near`.
    near: [Vec<f32>; 2],
}

impl Scratch {
    fn new(w: usize) -> Scratch {
        Scratch { t0: std::array::from_fn(|_| vec![[0f32; LANES]; w]), t: std::array::from_fn(|_| vec![[0f32; LANES]; w]), rows: std::array::from_fn(|_| vec![0f32; 4 * w]), near: std::array::from_fn(|_| vec![0f32; w]) }
    }

    fn near(&mut self) -> [&mut [f32]; 2] {
        let [a, b] = &mut self.near;
        [a, b]
    }
}

/// One vertical box pass (`box_cols`) as a stream. Rows of its input are put in in order; a row can be given
/// once the rows of its window are in.
struct ColPass {
    w: usize,
    h: usize,
    b: BoxWidth,
    /// The ring of input rows: row `y` is at `(y - base) % cap`.
    ring: Vec<f32>,
    base: usize,
    cap: usize,
    acc: Vec<f32>,
    /// Input rows below this are in.
    have: usize,
    /// The next row to give, and the last one wanted.
    out: usize,
    last: usize,
}

impl ColPass {
    /// A pass that gives rows `first..=last` (`first` is where a band starts), with room in its ring for
    /// `batch` rows put in at a time.
    fn new(w: usize, h: usize, b: BoxWidth, base: usize, batch: usize, first: usize, last: usize) -> ColPass {
        debug_assert!(first == start_row(first, b) && !b.is_none());
        // A row's window is the 2r + 2 rows from y - 1 - r to y + r (one more, y + r + 1, for a box with part of a
        // pixel at its ends); a batch arrives when the last of those is missing, so at most batch - 1 rows past the
        // window are held. A whole number of batches, so that a batch's rows lie together in the ring.
        let cap = (b.r + 1 + b.reach() + batch).next_multiple_of(batch);
        ColPass { w, h, b, ring: vec![0.0; cap * w], base, cap, acc: vec![0.0; w], have: 0, out: first, last }
    }

    /// The first input row a pass starting at `first` reads.
    fn first_in(first: usize, b: BoxWidth) -> usize {
        first.saturating_sub(b.reach())
    }

    #[inline(always)]
    fn slot(&self, y: usize) -> usize {
        (y - self.base) % self.cap * self.w
    }

    #[inline(always)]
    fn ready(&self) -> bool {
        self.out <= self.last && self.have > (self.out + self.b.reach()).min(self.h - 1)
    }

    /// Give the next row into `o`.
    #[inline(always)]
    fn give(&mut self, o: &mut [f32]) {
        let (y, r, w) = (self.out, self.b.r, self.w);
        let (ring, base, cap, h) = (&self.ring, self.base, self.cap, self.h);
        let row = |i: usize| {
            let s = (i.min(h - 1) - base) % cap * w;
            &ring[s..s + w]
        };
        if r == 0 {
            near_pass(&mut o[..w], row(y.saturating_sub(1)), row(y), row(y + 1), self.b);
            self.out += 1;
            return;
        }
        let acc = &mut self.acc[..w];
        if y % COL_BAND == 0 {
            acc.fill(0.0);
            for k in 0..=2 * r {
                acc.iter_mut().zip(row((y + k).saturating_sub(r))).for_each(|(a, b)| *a += *b);
            }
        } else {
            // The step `box_cols` takes after row y - 1.
            let (gone, next) = (row((y - 1).saturating_sub(r)), row(y + r));
            acc.iter_mut().zip(next.iter().zip(gone)).for_each(|(a, (n, g))| *a += *n - *g);
        }
        let (edge, inv) = (self.b.edge, self.b.inv());
        if edge > 0.0 {
            let (out, next) = (row(y.saturating_sub(r + 1)), row(y + r + 1));
            o[..w].iter_mut().zip(acc.iter()).zip(out.iter().zip(next)).for_each(|((o, a), (p, n))| *o = (*a + edge * (*p + *n)) * inv);
        } else {
            o[..w].iter_mut().zip(acc.iter()).for_each(|(o, a)| *o = *a * inv);
        }
        self.out += 1;
    }
}

/// The row a column pass has to start at to give row `y` on: the first of its band, where the running sum starts
/// afresh, or the row itself for a box that has no sum.
fn start_row(y: usize, b: BoxWidth) -> usize {
    if b.r == 0 { y } else { y / COL_BAND * COL_BAND }
}

/// `blur_full` with box `b` as a stream: it gives the blurred rows `ya..yb` in order, asking for the rows of its
/// plane as it comes to need them (each blurred row depends on the plane's rows up to three reaches further on).
struct Chain {
    w: usize,
    b: BoxWidth,
    v: [ColPass; 3],
    /// The next row of the plane to take in, and the last one needed.
    i: usize,
    i_last: usize,
}

impl Chain {
    /// The first row of the plane a chain for rows from `ya` on reads.
    fn first_in(ya: usize, b: BoxWidth) -> usize {
        let s2 = start_row(ColPass::first_in(ya, b), b);
        let s1 = start_row(ColPass::first_in(s2, b), b);
        ColPass::first_in(s1, b)
    }

    fn new(w: usize, h: usize, b: BoxWidth, (ya, yb): (usize, usize)) -> Chain {
        // Each pass starts at the band that holds the first row the next one reads, and ends with the last.
        let s2 = start_row(ColPass::first_in(ya, b), b);
        let s1 = start_row(ColPass::first_in(s2, b), b);
        let e2 = (yb - 1 + b.reach()).min(h - 1);
        let e1 = (e2 + b.reach()).min(h - 1);
        let base = ColPass::first_in(s1, b);
        Chain {
            w,
            b,
            v: [ColPass::new(w, h, b, base, LANES, s1, e1), ColPass::new(w, h, b, base, 1, s2, e2), ColPass::new(w, h, b, base, 1, ya, yb - 1)],
            i: base,
            i_last: (e1 + b.reach()).min(h - 1),
        }
    }

    /// Give the next blurred row into `o`, if the rows of the plane it depends on are in. Otherwise the next
    /// `self.batch()` rows from `self.i` are wanted first (`take`).
    #[inline(always)]
    fn give(&mut self, o: &mut [f32]) -> bool {
        let w = self.w;
        loop {
            // Each column pass as far as it has to go, the last one first.
            if self.v[2].ready() {
                self.v[2].give(o);
                return true;
            }
            let [v0, v1, v2] = &mut self.v;
            if !(hand(v1, v2, w) || hand(v0, v1, w)) {
                return false;
            }
        }
    }

    /// How many rows of the plane, from `self.i`, to take in next.
    fn batch(&self) -> usize {
        assert!(self.i <= self.i_last, "a blur asked for rows past its last");
        LANES.min(self.i_last + 1 - self.i)
    }

    /// Take in the next batch of rows, given turned in `t0`: through the passes along the rows and into the
    /// first column pass's ring.
    #[inline(always)]
    fn take(&mut self, t0: &[Across], t: &mut [Vec<Across>; 3]) {
        let (w, n) = (self.w, self.batch());
        rows3(t0, t, w, self.b);
        let s = self.v[0].slot(self.i);
        let ring = &mut self.v[0].ring[s..s + n * w];
        turn_out(&t[2][..w], 0, ring, n.min(4));
        if n > 4 {
            turn_out(&t[2][..w], 4, &mut ring[4 * w..], n - 4);
        }
        self.i += n;
        self.v[0].have = self.i;
    }
}

impl Chain {
    /// `take` for a box that has no running sum, with the next `n` rows as they are, one after another in `rows`.
    #[inline(always)]
    fn take_near(&mut self, rows: &[f32], n: usize, [t1, t2]: [&mut [f32]; 2]) {
        let w = self.w;
        for (j, s) in rows.chunks(w).take(n).enumerate() {
            near_row(s, t1, self.b);
            near_row(t1, t2, self.b);
            let o = self.v[0].slot(self.i + j);
            near_row(t2, &mut self.v[0].ring[o..o + w], self.b);
        }
        self.i += n;
        self.v[0].have = self.i;
    }
}

/// Have `from` give its next row to `to`, if it can.
#[inline(always)]
fn hand(from: &mut ColPass, to: &mut ColPass, w: usize) -> bool {
    if !from.ready() {
        return false;
    }
    let y = from.out;
    let s = to.slot(y);
    from.give(&mut to.ring[s..s + w]);
    to.have = y + 1;
    true
}

/// Rows `i..i + n` of a plane (`row(i)` gives row `i`), turned into `t`. Lanes past `n` are left as they were:
/// their sums are worked out and never used.
#[inline(always)]
fn turn_rows<'r>(t: &mut [Across], i: usize, n: usize, row: impl Fn(usize) -> &'r [f32]) {
    for half in 0..n.div_ceil(4) {
        // Past the last row, the last row again.
        turn_in(std::array::from_fn(|j| row(i + (half * 4 + j).min(n - 1))), t, half * 4);
    }
}

/// How many bands a task takes. A task with blurs first works through the two bands above its own to arrive at
/// its first row with the right sums, so there is one task for each thread and no more, except where some cores
/// are slower efficiency cores (`cpu::tasks_per_thread`).
fn task_bands(h: usize) -> usize {
    h.div_ceil(COL_BAND).div_ceil(rayon::current_num_threads().max(1) * crate::cpu::tasks_per_thread()).max(1)
}

/// Which build of a task to run (as in `tone_block`).
#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) enum Build {
    Plain,
    #[cfg(target_arch = "x86_64")]
    Avx2,
}

impl Build {
    pub fn best() -> Build {
        #[cfg(target_arch = "x86_64")]
        if is_x86_feature_detected!("avx2") {
            return Build::Avx2;
        }
        Build::Plain
    }
}

/// `blur_full` with box `b` a row at a time, or `None` when the plane is so small that a task's
/// warm-up would cost more than the passes over memory it saves: the plain passes do those.
pub(super) fn blur(src: &[f32], w: usize, h: usize, b: BoxWidth) -> Option<Vec<f32>> {
    let bands = task_bands(h);
    (bands >= BLUR_MIN_BANDS).then(|| blur_with(src, w, h, b, bands, Build::best()))
}

/// The fewest bands in a task for which a lone blur is done a row at a time.
const BLUR_MIN_BANDS: usize = 3;

pub(super) fn blur_with(src: &[f32], w: usize, h: usize, b: BoxWidth, bands: usize, build: Build) -> Vec<f32> {
    let mut out = vec![0f32; w * h];
    let rows = bands * COL_BAND;
    out.par_chunks_mut(rows * w).enumerate().for_each(|(t, o)| {
        let ya = t * rows;
        match build {
            Build::Plain => blur_task(src, w, h, b, ya, o),
            // SAFETY: `Build::Avx2` is only made when the processor has it.
            #[cfg(target_arch = "x86_64")]
            Build::Avx2 => unsafe { blur_task_avx2(src, w, h, b, ya, o) },
        }
    });
    out
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
fn blur_task_avx2(src: &[f32], w: usize, h: usize, b: BoxWidth, ya: usize, o: &mut [f32]) {
    blur_task(src, w, h, b, ya, o)
}

/// Rows `ya..` of the blurred plane into `o`.
#[inline(always)]
fn blur_task(src: &[f32], w: usize, h: usize, b: BoxWidth, ya: usize, o: &mut [f32]) {
    let mut chain = Chain::new(w, h, b, (ya, ya + o.len() / w));
    let mut s = Scratch::new(w);
    for o in o.chunks_mut(w) {
        while !chain.give(o) {
            if b.r == 0 {
                let (i, n) = (chain.i, chain.batch());
                chain.take_near(&src[i * w..(i + n) * w], n, s.near());
                continue;
            }
            turn_rows(&mut s.t0[0][..w], chain.i, chain.batch(), |i| &src[i * w..(i + 1) * w]);
            chain.take(&s.t0[0], &mut s.t);
        }
    }
}

/// The settings of the detail stage, and what is worked out from them once.
pub(super) struct Detail<'a> {
    p: &'a Params,
    w: usize,
    h: usize,
    /// Each blur's box: the edge measure's, the two colour planes' (if they are blurred), the noise reduction's
    /// and the sharpening's (if they are on). With a box of one pixel a blur is the plane itself.
    r_edge: BoxWidth,
    r_col: Option<BoxWidth>,
    r_nr: Option<BoxWidth>,
    r_sh: Option<BoxWidth>,
    /// The clamp at the end of the stage.
    lo: f32,
    mask: Smooth,
    halo: f32,
    t_col: f32,
}

impl<'a> Detail<'a> {
    /// `None` when the plain code should do it: nothing is on, or a blur is wide enough to be made from a
    /// smaller copy of its plane (see `blur`), which is not a matter of rows.
    pub fn new(p: &'a Params, w: usize, h: usize, scale: f32, lo: f32) -> Option<Detail<'a>> {
        let sharpen = sharpen_on(p, w, h, scale);
        if w == 0 || h == 0 || (!sharpen && p.nr_lum == 0.0 && p.nr_col == 0.0 && p.o_fringe == 0.0) {
            return None;
        }
        let width = |sigma: f32| (!blur_is_wide(sigma, w, h)).then(|| BoxWidth::new(sigma));
        let sig = DetailSigmas::new(p, scale);
        let r_edge = width(sig.edge)?;
        let r_col = if p.nr_col > 0.0 || p.o_fringe > 0.0 { Some(width(sig.colour)?) } else { None };
        let r_nr = if p.nr_lum > 0.0 { Some(width(sig.noise)?) } else { None };
        let r_sh = if sharpen { Some(width(sig.sharpen)?) } else { None };
        let m0 = p.sh_mask / 100.0 * 0.3;
        Some(Detail { p, w, h, r_edge, r_col, r_nr, r_sh, lo, mask: Smooth::new(m0, m0 + 0.02), halo: 0.9 + (p.sh_det / 100.0 - 0.25) * 0.4, t_col: (p.nr_col / 100.0).min(1.0) })
    }

    /// The boxes of the blurs that are made from rows.
    fn widths(&self) -> impl Iterator<Item = BoxWidth> {
        [Some(self.r_edge), self.r_col, self.r_nr, self.r_sh].into_iter().flatten().filter(|b| !b.is_none())
    }

    /// The first row a task for rows `ya..yb` reads, and one past the last.
    fn reach(&self, ya: usize, yb: usize) -> (usize, usize) {
        (self.widths().map(|b| Chain::first_in(ya, b)).min().unwrap_or(ya), (yb + 3 * self.widths().map(|b| b.reach()).max().unwrap_or(0)).min(self.h))
    }

    /// How many bands a task should take.
    pub fn bands(&self) -> usize {
        // With no blur to warm up, small tasks cost next to nothing: a few for each thread.
        if self.widths().all(|b| b.r == 0) { (task_bands(self.h) / 4).max(1) } else { task_bands(self.h) }
    }

    /// The stage on `img`, in place, in tasks of `bands` bands.
    pub fn run(&self, img: &mut [f32], bands: usize, build: Build) {
        let (w, h) = (self.w, self.h);
        let rows = bands * COL_BAND;
        // A task reads rows above and below its own, which the tasks there write over: copies of those.
        let edges: Vec<(Vec<f32>, Vec<f32>)> = (0..h.div_ceil(rows)).into_par_iter().map(|t| {
            let (ya, yb) = (t * rows, ((t + 1) * rows).min(h));
            let (i0, i1) = self.reach(ya, yb);
            (img[i0 * w * 3..ya * w * 3].to_vec(), img[yb * w * 3..i1 * w * 3].to_vec())
        }).collect();
        img.par_chunks_mut(rows * w * 3).zip(&edges).enumerate().for_each(|(t, (own, (above, below)))| {
            let ya = t * rows;
            match build {
                Build::Plain => self.task(ya, own, above, below),
                // SAFETY: `Build::Avx2` is only made when the processor has it.
                #[cfg(target_arch = "x86_64")]
                Build::Avx2 => unsafe { self.task_avx2(ya, own, above, below) },
            }
        });
    }

    #[cfg(target_arch = "x86_64")]
    #[target_feature(enable = "avx2")]
    fn task_avx2(&self, ya: usize, own: &mut [f32], above: &[f32], below: &[f32]) {
        self.task(ya, own, above, below)
    }

    /// Rows `ya..` of the picture (`own`), with copies of the rows it reads above and below them.
    #[inline(always)]
    fn task(&self, ya: usize, own: &mut [f32], above: &[f32], below: &[f32]) {
        let (w, h) = (self.w, self.h);
        let yb = ya + own.len() / (w * 3);
        let (i0, _) = self.reach(ya, yb);
        // The blurs of the luminance: one chain for each width in use (the edge measure, the noise reduction
        // and the sharpening often share one, and then it is the same blur). With a box of one pixel a blur is the
        // plane itself: no chain.
        let mut luma_widths: Vec<BoxWidth> = vec![];
        for b in [Some(self.r_edge), self.r_nr, self.r_sh].into_iter().flatten().filter(|b| !b.is_none()) {
            if !luma_widths.contains(&b) {
                luma_widths.push(b);
            }
        }
        let chain = |b: BoxWidth| (Chain::new(w, h, b, (ya, yb)), vec![0f32; w]);
        let mut lumas: Vec<(Chain, Vec<f32>)> = luma_widths.iter().map(|b| chain(*b)).collect();
        let which = |b: Option<BoxWidth>| b.map(|b| luma_widths.iter().position(|q| *q == b));
        let (edge_i, nr_i, sh_i) = (which(Some(self.r_edge)).flatten(), which(self.r_nr), which(self.r_sh));
        // The two colour planes' blurs, which go through the same steps at the same times.
        let mut colour = self.r_col.filter(|b| !b.is_none()).map(|b| (chain(b), chain(b)));
        let mut s = Scratch::new(w);
        for y in ya..yb {
            {
                // Row `i` of the picture as it was: this task has only written rows before y, and a blur reads from y on.
                let own = &*own;
                let row = |i: usize| -> &[f32] {
                    if i < ya { &above[(i - i0) * w * 3..][..w * 3] } else if i < yb { &own[(i - ya) * w * 3..][..w * 3] } else { &below[(i - yb) * w * 3..][..w * 3] }
                };
                for (c, o) in lumas.iter_mut() {
                    while !c.give(o) {
                        let (i, n) = (c.i, c.batch());
                        if c.b.r == 0 {
                            let n = n.min(4);
                            for j in 0..n {
                                for (l, c) in s.rows[0][j * w..(j + 1) * w].iter_mut().zip(px3(row(i + j))) {
                                    *l = luma(*c);
                                }
                            }
                            let Scratch { rows, near: [t1, t2], .. } = &mut s;
                            c.take_near(&rows[0], n, [t1, t2]);
                            continue;
                        }
                        for half in 0..n.div_ceil(4) {
                            let Scratch { t0, rows, .. } = &mut s;
                            let ls = &mut rows[0][..4 * w];
                            for (j, l) in ls.chunks_mut(w).enumerate() {
                                for (l, c) in l.iter_mut().zip(px3(row(i + (half * 4 + j).min(n - 1)))) {
                                    *l = luma(*c);
                                }
                            }
                            turn_in(std::array::from_fn(|j| &ls[j * w..(j + 1) * w]), &mut t0[0][..w], half * 4);
                        }
                        c.take(&s.t0[0], &mut s.t);
                    }
                }
                if let Some(((blue, bo), (red, ro))) = &mut colour {
                    loop {
                        // Both every time, so that each takes its rows out of its ring before more go in.
                        let (given, too) = (blue.give(bo), red.give(ro));
                        assert!(given == too, "the two colour planes' blurs fell out of step");
                        if given {
                            break;
                        }
                        let (i, n) = (blue.i, blue.batch());
                        debug_assert!((red.i, red.batch()) == (i, n));
                        if blue.b.r == 0 {
                            let n = n.min(4);
                            let Scratch { rows: [bs, rs], near: [t1, t2], .. } = &mut s;
                            for j in 0..n {
                                let (b, r) = (&mut bs[j * w..(j + 1) * w], &mut rs[j * w..(j + 1) * w]);
                                for ((b, r), c) in b.iter_mut().zip(r.iter_mut()).zip(px3(row(i + j))) {
                                    let l = luma(*c);
                                    (*b, *r) = (c[2] - l, c[0] - l);
                                }
                            }
                            blue.take_near(bs, n, [&mut *t1, &mut *t2]);
                            red.take_near(rs, n, [&mut *t1, &mut *t2]);
                            continue;
                        }
                        for half in 0..n.div_ceil(4) {
                            let Scratch { t0, rows, .. } = &mut s;
                            let [bs, rs] = rows;
                            for (j, (b, r)) in bs.chunks_mut(w).zip(rs.chunks_mut(w)).enumerate() {
                                for ((b, r), c) in b.iter_mut().zip(r.iter_mut()).zip(px3(row(i + (half * 4 + j).min(n - 1)))) {
                                    let l = luma(*c);
                                    (*b, *r) = (c[2] - l, c[0] - l);
                                }
                            }
                            let [tb, tr] = t0;
                            turn_in(std::array::from_fn(|j| &bs[j * w..(j + 1) * w]), &mut tb[..w], half * 4);
                            turn_in(std::array::from_fn(|j| &rs[j * w..(j + 1) * w]), &mut tr[..w], half * 4);
                        }
                        blue.take(&s.t0[0], &mut s.t);
                        red.take(&s.t0[1], &mut s.t);
                    }
                }
            }
            let soft = |i: Option<usize>| i.map(|i| &lumas[i].1[..]);
            let col = colour.as_ref().map(|((_, b), (_, r))| (&b[..], &r[..]));
            self.together(&mut own[(y - ya) * w * 3..(y - ya + 1) * w * 3], soft(edge_i), col, nr_i.map(soft), sh_i.map(soft));
        }
    }

    /// Put one row back together (see `detail`) and clamp it. The row is split into luminance and the two colour
    /// differences here; each blur is given as its row, or `None` where it is the plane itself (radius 0, or
    /// colour planes that are not blurred). `nr` and `sh` are `None` when noise reduction or sharpening is off.
    #[inline(always)]
    fn together(&self, px: &mut [f32], edge_soft: Option<&[f32]>, col_soft: Option<(&[f32], &[f32])>, nr: Option<Option<&[f32]>>, sh: Option<Option<&[f32]>>) {
        let p = self.p;
        let lo = self.lo;
        for (bi, block) in px.chunks_mut(B * 3).enumerate() {
            let n = block.len() / 3;
            let xs = bi * B;
            // A short last block is filled up with its last value.
            let ld = |s: &[f32]| -> [f32; B] {
                let s = &s[xs..xs + n];
                let mut o = [0f32; B];
                if n == B {
                    o.copy_from_slice(s);
                } else {
                    for k in 0..B {
                        o[k] = s[k.min(n - 1)];
                    }
                }
                o
            };
            // Luminance and the two colour differences.
            let src = px3(block);
            let (mut pr, mut pg, mut pb) = ([0f32; B], [0f32; B], [0f32; B]);
            if n == B {
                for k in 0..B {
                    (pr[k], pg[k], pb[k]) = (src[k][0], src[k][1], src[k][2]);
                }
            } else {
                for k in 0..B {
                    let c = src[k.min(n - 1)];
                    (pr[k], pg[k], pb[k]) = (c[0], c[1], c[2]);
                }
            }
            let (mut yv, mut cbv, mut crv) = ([0f32; B], [0f32; B], [0f32; B]);
            for k in 0..B {
                let l = luma([pr[k], pg[k], pb[k]]);
                (yv[k], cbv[k], crv[k]) = (l, pb[k] - l, pr[k] - l);
            }
            let ev = match edge_soft {
                Some(e) => ld(e),
                None => yv,
            };
            let mut edge = [0f32; B];
            for k in 0..B {
                edge[k] = ((yv[k] - ev[k]).abs() * 12.0).min(1.0);
            }
            let mut l = yv;
            if let Some(b) = nr {
                let b = match b {
                    Some(b) => ld(b),
                    None => yv,
                };
                for k in 0..B {
                    let keep = edge[k] * p.nr_det / 100.0;
                    l[k] += (b[k] - l[k]) * p.nr_lum / 100.0 * (1.0 - keep);
                }
            }
            if let Some(b) = sh {
                let b = match b {
                    Some(b) => ld(b),
                    None => yv,
                };
                let masked = p.sh_mask > 0.0;
                for k in 0..B {
                    let mask = self.mask.at(edge[k] * 0.3);
                    l[k] += (yv[k] - b[k]) * p.sh_amt / 100.0 * 1.5 * self.halo * if masked { mask } else { 1.0 };
                }
            }
            let (cbs, crs) = match col_soft {
                Some((b, r)) => (ld(b), ld(r)),
                None => (cbv, crv),
            };
            let (mut b_, mut r_) = ([0f32; B], [0f32; B]);
            let t = self.t_col;
            for k in 0..B {
                (b_[k], r_[k]) = (cbv[k] + (cbs[k] - cbv[k]) * t, crv[k] + (crs[k] - crv[k]) * t);
            }
            if p.o_fringe > 0.0 {
                // Purple/green fringes: pull chroma toward the local average on strong edges.
                let k_f = p.o_fringe / 20.0;
                for k in 0..B {
                    let hue = hue_of(pr[k], pg[k], pb[k]);
                    #[allow(clippy::manual_range_contains)]
                    let fringe_hue = (hue >= 250.0 && hue < 330.0) || (hue >= 80.0 && hue < 160.0);
                    let f = (k_f * edge[k] * 2.0).min(1.0);
                    let (bf, rf) = (b_[k] + (cbs[k] * 0.3 - b_[k]) * f, r_[k] + (crs[k] * 0.3 - r_[k]) * f);
                    b_[k] = if fringe_hue { bf } else { b_[k] };
                    r_[k] = if fringe_hue { rf } else { r_[k] };
                }
            }
            // Rebuild RGB from luma + two chroma differences.
            for (k, px) in px3_mut(block).iter_mut().enumerate() {
                let r = l[k] + r_[k];
                let b = l[k] + b_[k];
                let g = (l[k] - 0.2126 * r - 0.0722 * b) / 0.7152;
                *px = [r.clamp(lo, 1.0), g.clamp(lo, 1.0), b.clamp(lo, 1.0)];
            }
        }
    }
}

/// The detail stage and its clamp on `img` a row at a time, if its settings allow (`false`: nothing was done).
pub(super) fn run(img: &mut Rgb32FImage, p: &Params, scale: f32, lo: f32) -> bool {
    let (w, h) = (img.width() as usize, img.height() as usize);
    let Some(d) = Detail::new(p, w, h, scale, lo) else { return false };
    d.run(img, d.bands(), Build::best());
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A small generator of the same numbers every run.
    struct Rng(u64);

    impl Rng {
        fn next(&mut self) -> u32 {
            self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (self.0 >> 33) as u32
        }

        fn unit(&mut self) -> f32 {
            (self.next() >> 7) as f32 / (1 << 24) as f32
        }
    }

    const ODD: [f32; 12] = [0.0, -0.0, 1.0, 1e-7, 1e-40, 250.0, 1e30, -1e30, f32::INFINITY, f32::NEG_INFINITY, f32::NAN, -1.0];

    /// A plane with structure (so that a blur of it means something) and noise; `odd` sprinkles in values a
    /// picture should not hold.
    fn plane(rng: &mut Rng, w: usize, h: usize, odd: bool) -> Vec<f32> {
        (0..w * h).map(|i| {
            let (x, y) = (i % w, i / w);
            if odd && rng.next() % 97 == 0 {
                return ODD[rng.next() as usize % ODD.len()];
            }
            0.1 + 0.5 * ((x as f32 * 0.37).sin() * (y as f32 * 0.11).cos()).abs() + 0.4 * rng.unit()
        }).collect()
    }

    fn builds() -> Vec<Build> {
        let mut b = vec![Build::Plain];
        if Build::best() != Build::Plain {
            b.push(Build::best());
        }
        b
    }

    fn same(got: &[f32], want: &[f32], w: usize, what: &str) {
        assert_eq!(got.len(), want.len(), "{what}");
        for i in 0..got.len() {
            assert!(got[i].to_bits() == want[i].to_bits() || (got[i].is_nan() && want[i].is_nan()), "{what}: value {i} (row {}) is {:e}, the plain code gives {:e}", i / w, got[i], want[i]);
        }
    }

    #[test]
    fn blur_a_row_at_a_time_has_the_same_bits() {
        let mut rng = Rng(11);
        let mut cases = 0;
        // Heights around the band size and task sizes, radii from 1 to past a band, tasks of one band and of several.
        for (w, h) in [(1, 1), (5, 3), (9, 63), (33, 64), (17, 65), (40, 130), (3, 257), (301, 200), (64, 449)] {
            for r in [(0, 0.3), (1, 0.0), (1, 0.7), (2, 0.0), (3, 0.0), (5, 0.99), (9, 0.0), (31, 0.0), (63, 0.4), (64, 0.0), (70, 0.0)] {
                let r = BoxWidth { r: r.0, edge: r.1 };
                let src = plane(&mut rng, w, h, false);
                let want = blur_planes(&src, w, h, r);
                for bands in [1, 2, 3, 8] {
                    for build in builds() {
                        same(&blur_with(&src, w, h, r, bands, build), &want, w, &format!("{w}x{h}, {r:?}, tasks of {bands} bands, {build:?}"));
                        cases += 1;
                    }
                }
            }
        }
        assert!(cases >= 288, "{cases}");
        // With values that are not numbers in the plane.
        let (w, h) = (50, 300);
        let src = plane(&mut rng, w, h, true);
        for r in [BoxWidth { r: 1, edge: 0.0 }, BoxWidth { r: 0, edge: 0.4 }, BoxWidth { r: 4, edge: 0.0 }] {
            let want = blur_planes(&src, w, h, r);
            for build in builds() {
                same(&blur_with(&src, w, h, r, 2, build), &want, w, &format!("odd values, {r:?}, {build:?}"));
            }
        }
    }

    /// The settings of the stage: each of its parts alone, then together, at several strengths.
    fn settings() -> Vec<(String, Params)> {
        let mut all = vec![];
        let mut one = |name: &str, f: &dyn Fn(&mut Params)| {
            let mut p = Params::default();
            // Everything off first, so that each part is seen alone.
            (p.sh_amt, p.nr_lum, p.nr_col, p.o_fringe) = (0.0, 0.0, 0.0, 0.0);
            f(&mut p);
            all.push((name.to_string(), p));
        };
        one("as a new photo has it", &|p| *p = Params::default());
        one("sharpening", &|p| p.sh_amt = 80.0);
        one("sharpening, wide, masked", &|p| (p.sh_amt, p.sh_rad, p.sh_mask, p.sh_det) = (120.0, 2.6, 40.0, 70.0));
        one("sharpening, fine", &|p| (p.sh_amt, p.sh_rad, p.sh_det) = (50.0, 0.5, 0.0));
        one("noise reduction", &|p| (p.nr_lum, p.nr_det) = (60.0, 30.0));
        one("colour noise reduction", &|p| p.nr_col = 40.0);
        one("colour noise reduction past full", &|p| p.nr_col = 80.0);
        one("defringe", &|p| p.o_fringe = 12.0);
        one("defringe and colour noise", &|p| (p.o_fringe, p.nr_col) = (20.0, 10.0));
        one("everything", &|p| (p.sh_amt, p.sh_rad, p.sh_mask, p.nr_lum, p.nr_det, p.nr_col, p.o_fringe) = (60.0, 1.4, 20.0, 30.0, 60.0, 25.0, 10.0));
        one("everything, strong", &|p| (p.sh_amt, p.sh_rad, p.sh_mask, p.sh_det, p.nr_lum, p.nr_det, p.nr_col, p.o_fringe) = (150.0, 3.0, 90.0, 100.0, 100.0, 0.0, 70.0, 20.0));
        all
    }

    #[test]
    fn detail_a_row_at_a_time_has_the_same_bits() {
        let mut rng = Rng(12);
        let mut cases = 0;
        for (name, p) in settings() {
            for (w, h, scale) in [(70, 200, 1.0), (33, 65, 1.0), (129, 130, 0.5), (650, 70, 0.25), (40, 300, 0.25), (1, 90, 1.0), (97, 1, 1.0), (300, 449, 1.6)] {
                for odd in [false, true] {
                    let src: Vec<f32> = plane(&mut rng, w * 3, h, odd);
                    for lo in [0.0, -1.0] {
                        // The plain code: the stage, then the clamp.
                        let mut want = Rgb32FImage::from_raw(w as u32, h as u32, src.clone()).unwrap();
                        detail(&mut want, &p, scale);
                        want.iter_mut().for_each(|v| *v = v.clamp(lo, 1.0));
                        let Some(d) = Detail::new(&p, w, h, scale, lo) else {
                            // Nothing on, or a blur too wide for rows: the plain code keeps those.
                            continue;
                        };
                        for bands in [1, 2, 5] {
                            for build in builds() {
                                let mut got = src.clone();
                                d.run(&mut got, bands, build);
                                same(&got, &want, w * 3, &format!("{name}, {w}x{h} at scale {scale}, odd values {odd}, clamp from {lo}, tasks of {bands} bands, {build:?}"));
                                cases += 1;
                            }
                        }
                    }
                }
            }
        }
        // About 750 cases for each build (ARM has only the plain one: NEON is always on there).
        assert!(cases > 750 * builds().len(), "{cases}");
    }

    #[test]
    fn wide_blurs_and_idle_settings_stay_with_the_plain_code() {
        let mut p = Params::default();
        (p.sh_amt, p.nr_lum, p.nr_col, p.o_fringe) = (0.0, 0.0, 0.0, 0.0);
        assert!(Detail::new(&p, 4000, 3000, 1.0, 0.0).is_none());
        // Colour noise reduction at 100 blurs with sigma 9.3: made from a smaller copy.
        p.nr_col = 100.0;
        assert!(Detail::new(&p, 4000, 3000, 1.0, 0.0).is_none());
        p.nr_col = 25.0;
        assert!(Detail::new(&p, 4000, 3000, 1.0, 0.0).is_some());
    }

    /// How long the stage and a blur take, the plain way and a row at a time.
    /// `cargo test --release time_detail -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn time_detail() {
        let mut rng = Rng(1);
        let only = std::env::var("DETAIL_ONLY").ok().and_then(|v| v.parse::<usize>().ok());
        let plain_too = std::env::var_os("DETAIL_ROWS_ONLY").is_none();
        for (w, h, scale) in [(4256usize, 2832usize, 1.0f32), (1400, 933, 0.33), (700, 467, 0.165)] {
            if only.is_some_and(|o| o != w) {
                continue;
            }
            let src = plane(&mut rng, w * 3, h, false);
            let mut heavy = Params::default();
            (heavy.sh_amt, heavy.nr_lum, heavy.nr_col) = (60.0, 30.0, 25.0);
            for (name, p) in [("a new photo's settings", Params::default()), ("the benchmark's heavy edit", heavy)] {
                let time = |f: &dyn Fn(&mut Vec<f32>)| {
                    (0..7).map(|_| {
                        let mut img = src.clone();
                        let s = std::time::Instant::now();
                        f(&mut img);
                        s.elapsed().as_secs_f64() * 1e3
                    }).fold(f64::MAX, f64::min)
                };
                let plain = if !plain_too { 0.0 } else { time(&|img| {
                    let mut im = Rgb32FImage::from_raw(w as u32, h as u32, std::mem::take(img)).unwrap();
                    detail(&mut im, &p, scale);
                    im.par_chunks_mut(1 << 16).for_each(|c| c.iter_mut().for_each(|v| *v = v.clamp(0.0, 1.0)));
                }) };
                let d = Detail::new(&p, w, h, scale, 0.0).unwrap();
                print!("{w}x{h} {name:<28} plain {plain:>7.2} ms   rows:");
                for bands in if plain_too { vec![1, 2, 4, 8, 12, d.bands()] } else { vec![d.bands(); 4] } {
                    let rows = time(&|img| d.run(img, bands, Build::best()));
                    print!("  {bands} bands {rows:>6.2}");
                }
                println!("   (boxes {:?} {:?} {:?} {:?})", d.r_edge, d.r_col, d.r_nr, d.r_sh);
            }
            if !plain_too {
                continue;
            }
            let one = plane(&mut rng, w, h, false);
            for r in [BoxWidth { r: 1, edge: 0.0 }, BoxWidth { r: 1, edge: 0.4 }, BoxWidth { r: 3, edge: 0.0 }] {
                let time = |f: &dyn Fn() -> Vec<f32>| (0..7).map(|_| {
                    let s = std::time::Instant::now();
                    std::hint::black_box(f());
                    s.elapsed().as_secs_f64() * 1e3
                }).fold(f64::MAX, f64::min);
                print!("{w}x{h} blur {r:?}: plain {:>6.2} ms   rows:", time(&|| blur_planes(&one, w, h, r)));
                for bands in [1, 2, 4, 8, 12, task_bands(h)] {
                    print!("  {bands} bands {:>6.2}", time(&|| blur_with(&one, w, h, r, bands, Build::best())));
                }
                println!();
            }
        }
    }
}
