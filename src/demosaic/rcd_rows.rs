//! RCD demosaicing a few rows at a time: the arithmetic of `rcd_plain`, value for value, laid out for speed.
//!
//! `rcd_plain` makes six passes over whole planes, and most of its loops look at every other photosite of a row
//! (the red and blue ones, or the green ones), which the compiler cannot turn into SIMD. Here:
//!
//! - every row of the mosaic is split into its even and its odd columns, so "the red sites of this row" are
//!   neighbours in memory and each step is a plain loop over them (eight at a time with AVX2);
//! - all the steps run one behind the other down the picture, each a few rows after the one it reads from, with
//!   only the last rows of each kept (a ring of rows). The whole working set stays in the cache, the mosaic is
//!   read once and the result written once;
//! - the result can go straight into the final colour conversion, without the three planes in between.
//!
//! Each value is worked out by the same operations in the same order as in `rcd_plain` (the tests compare the
//! bits), so nothing about the picture changes.
//!
//! Names: in a Bayer row, every other photosite is green. The rest are all red or all blue: "the colour sites"
//! of the row. Half rows are indexed by `k`, which stands for column `2k + q` (`q` 0 for the even half, 1 for
//! the odd one). From a site at `k` of half `q`, the columns 3 and 1 to the left and 1 and 3 to the right are in
//! the other half at `k + q - 2`, `k + q - 1`, `k + q` and `k + q + 1`.

use rayon::prelude::*;

const EPS: f32 = 1e-5;
const EPSSQ: f32 = 1e-10;

#[inline(always)]
fn sq(x: f32) -> f32 {
    x * x
}

#[inline(always)]
fn intp(a: f32, b: f32, c: f32) -> f32 {
    a * (b - c) + c
}

#[inline(always)]
fn win(s: &[f32], at: usize, n: usize) -> &[f32] {
    &s[at..at + n]
}

/// Which machine code a step runs as: the same arithmetic either way.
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

/// A step's loop as two functions, one of them compiled for AVX2. The outputs are the only `&mut` arguments, so
/// the compiler knows that nothing read overlaps what is written, which it needs to use SIMD at all.
macro_rules! kernel {
    ($name:ident, $avx2:ident, $body:ident, $in:ty, $($out:ident),+) => {
        #[cfg(target_arch = "x86_64")]
        #[target_feature(enable = "avx2")]
        fn $avx2($($out: &mut [f32],)+ a: $in) {
            $body($($out,)+ a)
        }
        #[inline(never)]
        fn $name(build: Build, $($out: &mut [f32],)+ a: $in) {
            match build {
                Build::Plain => $body($($out,)+ a),
                // SAFETY: `Build::Avx2` is only made where the processor has AVX2 (`Build::best`).
                #[cfg(target_arch = "x86_64")]
                Build::Avx2 => unsafe { $avx2($($out,)+ a) },
            }
        }
    };
}

/// Step 1a: the vertical and horizontal high-pass values of one half row.
struct HpfIn<'a> {
    /// This half of rows y - 3 to y + 3.
    col: [&'a [f32]; 7],
    /// The other half of row y.
    oth: &'a [f32],
    lo: usize,
    n: usize,
    q: usize,
}

#[inline(always)]
fn hpf_body(v: &mut [f32], hz: &mut [f32], a: HpfIn) {
    let (lo, n, q) = (a.lo, a.n, a.q);
    let (v, hz) = (&mut v[lo..lo + n], &mut hz[lo..lo + n]);
    let [a3, a2, a1, c, b1, b2, b3] = a.col.map(|s| win(s, lo, n));
    let (w3, w1, e1, e3) = (win(a.oth, lo + q - 2, n), win(a.oth, lo + q - 1, n), win(a.oth, lo + q, n), win(a.oth, lo + q + 1, n));
    let (w2, e2) = (win(a.col[3], lo - 1, n), win(a.col[3], lo + 1, n));
    for j in 0..n {
        let c = c[j];
        v[j] = sq((a3[j] - a1[j] - b1[j] + b3[j]) - 3.0 * (a2[j] + b2[j]) + 6.0 * c);
        hz[j] = sq((w3[j] - w1[j] - e1[j] + e3[j]) - 3.0 * (w2[j] + e2[j]) + 6.0 * c);
    }
}
kernel!(hpf, hpf_avx2, hpf_body, HpfIn, v, hz);

/// Step 1b: the vertical / horizontal direction of one half row.
struct VhIn<'a> {
    /// The vertical high-pass values of this half, rows y - 1 to y + 1.
    hv: [&'a [f32]; 3],
    /// The horizontal ones of row y: this half and the other.
    same: &'a [f32],
    oth: &'a [f32],
    lo: usize,
    n: usize,
    q: usize,
}

#[inline(always)]
fn vh_body(out: &mut [f32], a: VhIn) {
    let (lo, n, q) = (a.lo, a.n, a.q);
    let out = &mut out[lo..lo + n];
    let [u, m, d] = a.hv.map(|s| win(s, lo, n));
    let (l, c, r) = (win(a.oth, lo + q - 1, n), win(a.same, lo, n), win(a.oth, lo + q, n));
    for j in 0..n {
        let v = (u[j] + m[j] + d[j]).max(EPSSQ);
        let hz = (l[j] + c[j] + r[j]).max(EPSSQ);
        out[j] = v / (v + hz);
    }
}
kernel!(vh, vh_avx2, vh_body, VhIn, out);

/// Step 2: the low-pass value at the colour sites of a row.
struct LpfIn<'a> {
    /// The colour sites' half of rows y - 1 to y + 1 (in the rows above and below, those columns are green).
    same: [&'a [f32]; 3],
    /// The other half of rows y - 1 to y + 1.
    oth: [&'a [f32]; 3],
    lo: usize,
    n: usize,
    q: usize,
}

#[inline(always)]
fn lpf_body(out: &mut [f32], a: LpfIn) {
    let (lo, n, q) = (a.lo, a.n, a.q);
    let out = &mut out[lo..lo + n];
    let [up, c, dn] = a.same.map(|s| win(s, lo, n));
    let [nw, wl, sw] = a.oth.map(|s| win(s, lo + q - 1, n));
    let [ne, er, se] = a.oth.map(|s| win(s, lo + q, n));
    for j in 0..n {
        out[j] = c[j] + 0.5 * (up[j] + dn[j] + wl[j] + er[j]) + 0.25 * (nw[j] + ne[j] + sw[j] + se[j]);
    }
}
kernel!(lpf, lpf_avx2, lpf_body, LpfIn, out);

/// Step 3: green at the colour sites of a row.
struct GreenIn<'a> {
    /// The direction: this row's colour-site half, and the other half of the rows above and below.
    vc: &'a [f32],
    vu: &'a [f32],
    vd: &'a [f32],
    /// The colour sites' columns in rows y - 4 to y + 4.
    col: [&'a [f32]; 9],
    /// The other half of row y (its green sites).
    oth: &'a [f32],
    /// The low-pass values of rows y - 2, y and y + 2.
    lpf: [&'a [f32]; 3],
    lo: usize,
    n: usize,
    q: usize,
}

#[inline(always)]
fn green_body(out: &mut [f32], a: GreenIn) {
    let (lo, n, q) = (a.lo, a.n, a.q);
    let out = &mut out[lo..lo + n];
    let vc = win(a.vc, lo, n);
    let (unw, une, dsw, dse) = (win(a.vu, lo + q - 1, n), win(a.vu, lo + q, n), win(a.vd, lo + q - 1, n), win(a.vd, lo + q, n));
    let [n4, n3, n2, n1, c, s1, s2, s3, s4] = a.col.map(|s| win(s, lo, n));
    let (w4, w2, e2, e4) = (win(a.col[4], lo - 2, n), win(a.col[4], lo - 1, n), win(a.col[4], lo + 1, n), win(a.col[4], lo + 2, n));
    let (w3, w1, e1, e3) = (win(a.oth, lo + q - 2, n), win(a.oth, lo + q - 1, n), win(a.oth, lo + q, n), win(a.oth, lo + q + 1, n));
    let [ln, l0, ls] = a.lpf.map(|s| win(s, lo, n));
    let (lw, le) = (win(a.lpf[1], lo - 1, n), win(a.lpf[1], lo + 1, n));
    for j in 0..n {
        let central = vc[j];
        let neigh = 0.25 * (unw[j] + une[j] + dsw[j] + dse[j]);
        let disc = if (0.5 - central).abs() < (0.5 - neigh).abs() { neigh } else { central };
        let c = c[j];
        let (n1, n2, n3, n4) = (n1[j], n2[j], n3[j], n4[j]);
        let (s1, s2, s3, s4) = (s1[j], s2[j], s3[j], s4[j]);
        let (w1, w2, w3, w4) = (w1[j], w2[j], w3[j], w4[j]);
        let (e1, e2, e3, e4) = (e1[j], e2[j], e3[j], e4[j]);
        let n_g = EPS + (n1 - s1).abs() + (c - n2).abs() + (n1 - n3).abs() + (n2 - n4).abs();
        let s_g = EPS + (n1 - s1).abs() + (c - s2).abs() + (s1 - s3).abs() + (s2 - s4).abs();
        let w_g = EPS + (w1 - e1).abs() + (c - w2).abs() + (w1 - w3).abs() + (w2 - w4).abs();
        let e_g = EPS + (w1 - e1).abs() + (c - e2).abs() + (e1 - e3).abs() + (e2 - e4).abs();
        let l = l0[j];
        let n_e = n1 * (l + l) / (EPS + l + ln[j]);
        let s_e = s1 * (l + l) / (EPS + l + ls[j]);
        let w_e = w1 * (l + l) / (EPS + l + lw[j]);
        let e_e = e1 * (l + l) / (EPS + l + le[j]);
        let v_est = (s_g * n_e + n_g * s_e) / (n_g + s_g);
        let h_est = (w_g * e_e + e_g * w_e) / (e_g + w_g);
        out[j] = intp(disc, h_est, v_est);
    }
}
kernel!(green, green_avx2, green_body, GreenIn, out);

/// Step 4.1a: the two diagonal high-pass values at the colour sites of a row.
struct DiagIn<'a> {
    /// The colour sites' half of rows y - 2, y and y + 2.
    same: [&'a [f32]; 3],
    /// The other half (the colour sites there) of rows y - 3, y - 1, y + 1 and y + 3.
    oth: [&'a [f32]; 4],
    lo: usize,
    n: usize,
    q: usize,
}

#[inline(always)]
fn diag_body(p: &mut [f32], qq: &mut [f32], a: DiagIn) {
    let (lo, n, q) = (a.lo, a.n, a.q);
    let (p, qq) = (&mut p[lo..lo + n], &mut qq[lo..lo + n]);
    let c = win(a.same[1], lo, n);
    let (nw2, ne2, sw2, se2) = (win(a.same[0], lo - 1, n), win(a.same[0], lo + 1, n), win(a.same[2], lo - 1, n), win(a.same[2], lo + 1, n));
    let (nw3, ne3) = (win(a.oth[0], lo + q - 2, n), win(a.oth[0], lo + q + 1, n));
    let (nw1, ne1) = (win(a.oth[1], lo + q - 1, n), win(a.oth[1], lo + q, n));
    let (sw1, se1) = (win(a.oth[2], lo + q - 1, n), win(a.oth[2], lo + q, n));
    let (sw3, se3) = (win(a.oth[3], lo + q - 2, n), win(a.oth[3], lo + q + 1, n));
    for j in 0..n {
        let c = c[j];
        p[j] = sq((nw3[j] - nw1[j] - se1[j] + se3[j]) - 3.0 * (nw2[j] + se2[j]) + 6.0 * c);
        qq[j] = sq((ne3[j] - ne1[j] - sw1[j] + sw3[j]) - 3.0 * (ne2[j] + sw2[j]) + 6.0 * c);
    }
}
kernel!(diag, diag_avx2, diag_body, DiagIn, p, qq);

/// Step 4.1b: the diagonal direction at the colour sites of a row.
struct PqIn<'a> {
    /// The diagonal high-pass values of rows y - 1 to y + 1 (each at its own row's colour sites).
    p: [&'a [f32]; 3],
    q_: [&'a [f32]; 3],
    lo: usize,
    n: usize,
    q: usize,
}

#[inline(always)]
fn pq_body(out: &mut [f32], a: PqIn) {
    let (lo, n, q) = (a.lo, a.n, a.q);
    let out = &mut out[lo..lo + n];
    let (pu, pc, pd) = (win(a.p[0], lo + q - 1, n), win(a.p[1], lo, n), win(a.p[2], lo + q, n));
    let (qu, qc, qd) = (win(a.q_[0], lo + q, n), win(a.q_[1], lo, n), win(a.q_[2], lo + q - 1, n));
    for j in 0..n {
        let p = (pu[j] + pc[j] + pd[j]).max(EPSSQ);
        let q = (qu[j] + qc[j] + qd[j]).max(EPSSQ);
        out[j] = p / (p + q);
    }
}
kernel!(pq, pq_avx2, pq_body, PqIn, out);

/// Step 4.2: blue at the red sites of a row, or red at its blue sites.
struct CrossIn<'a> {
    /// The diagonal direction of rows y - 1 to y + 1.
    pq: [&'a [f32]; 3],
    /// The mosaic at the colour sites of rows y - 3, y - 1, y + 1 and y + 3 (all of the colour wanted).
    raw: [&'a [f32]; 4],
    /// Green at the colour sites of rows y - 2 to y + 2.
    g: [&'a [f32]; 5],
    lo: usize,
    n: usize,
    q: usize,
}

#[inline(always)]
fn cross_body(out: &mut [f32], a: CrossIn) {
    let (lo, n, q) = (a.lo, a.n, a.q);
    let out = &mut out[lo..lo + n];
    let pc = win(a.pq[1], lo, n);
    let (pnw, pne, psw, pse) = (win(a.pq[0], lo + q - 1, n), win(a.pq[0], lo + q, n), win(a.pq[2], lo + q - 1, n), win(a.pq[2], lo + q, n));
    let (nw3, ne3) = (win(a.raw[0], lo + q - 2, n), win(a.raw[0], lo + q + 1, n));
    let (nw1, ne1) = (win(a.raw[1], lo + q - 1, n), win(a.raw[1], lo + q, n));
    let (sw1, se1) = (win(a.raw[2], lo + q - 1, n), win(a.raw[2], lo + q, n));
    let (sw3, se3) = (win(a.raw[3], lo + q - 2, n), win(a.raw[3], lo + q + 1, n));
    let g0 = win(a.g[2], lo, n);
    let (gnw2, gne2, gsw2, gse2) = (win(a.g[0], lo - 1, n), win(a.g[0], lo + 1, n), win(a.g[4], lo - 1, n), win(a.g[4], lo + 1, n));
    let (gnw1, gne1, gsw1, gse1) = (win(a.g[1], lo + q - 1, n), win(a.g[1], lo + q, n), win(a.g[3], lo + q - 1, n), win(a.g[3], lo + q, n));
    for j in 0..n {
        let central = pc[j];
        let neigh = 0.25 * (pnw[j] + pne[j] + psw[j] + pse[j]);
        let disc = if (0.5 - central).abs() < (0.5 - neigh).abs() { neigh } else { central };
        let (nw1, ne1, sw1, se1) = (nw1[j], ne1[j], sw1[j], se1[j]);
        let g = g0[j];
        let nw_g = EPS + (nw1 - se1).abs() + (nw1 - nw3[j]).abs() + (g - gnw2[j]).abs();
        let ne_g = EPS + (ne1 - sw1).abs() + (ne1 - ne3[j]).abs() + (g - gne2[j]).abs();
        let sw_g = EPS + (ne1 - sw1).abs() + (sw1 - sw3[j]).abs() + (g - gsw2[j]).abs();
        let se_g = EPS + (nw1 - se1).abs() + (se1 - se3[j]).abs() + (g - gse2[j]).abs();
        let nw = nw1 - gnw1[j];
        let ne = ne1 - gne1[j];
        let sw = sw1 - gsw1[j];
        let se = se1 - gse1[j];
        let p_est = (nw_g * se + se_g * nw) / (nw_g + se_g);
        let q_est = (ne_g * sw + sw_g * ne) / (ne_g + sw_g);
        out[j] = g + intp(disc, q_est, p_est);
    }
}
kernel!(cross, cross_avx2, cross_body, CrossIn, out);

/// One colour (red or blue) around the green sites of a row: complete at every colour site.
#[derive(Clone, Copy)]
struct Around<'a> {
    /// At the colour sites of row y.
    h: &'a [f32],
    /// At the colour sites of rows y - 3, y - 1, y + 1 and y + 3 (the green sites' columns there).
    v: [&'a [f32]; 4],
}

/// Step 4.3: red and blue at the green sites of a row.
struct LastIn<'a> {
    /// The direction: this row's green-site half, and the other half of the rows above and below.
    vc: &'a [f32],
    vu: &'a [f32],
    vd: &'a [f32],
    /// Green (the mosaic) in the green sites' columns of rows y - 2, y and y + 2.
    g: [&'a [f32]; 3],
    /// Green worked out at the colour sites of rows y - 1, y and y + 1.
    gc: [&'a [f32]; 3],
    red: Around<'a>,
    blue: Around<'a>,
    lo: usize,
    n: usize,
    q: usize,
}

/// (west 3, west 1, east 1, east 3) and (north 3, north 1, south 1, south 3) of one colour, for `n` green sites.
#[inline(always)]
fn taps<'a>(s: Around<'a>, lo: usize, n: usize, q: usize) -> ([&'a [f32]; 4], [&'a [f32]; 4]) {
    ([win(s.h, lo + q - 2, n), win(s.h, lo + q - 1, n), win(s.h, lo + q, n), win(s.h, lo + q + 1, n)], s.v.map(|r| win(r, lo, n)))
}

/// Green around one green site: itself, two away (the mosaic) and one away (worked out), north south west east.
struct Greens {
    g1: f32,
    two: [f32; 4],
    one: [f32; 4],
    disc: f32,
}

/// One colour at one green site.
#[inline(always)]
fn last_one(j: usize, h: &[&[f32]; 4], v: &[&[f32]; 4], g: &Greens) -> f32 {
    let g1 = g.g1;
    let [gn2, gs2, gw2, ge2] = g.two;
    let [gn1, gs1, gw1, ge1] = g.one;
    let (w3, w1, e1, e3) = (h[0][j], h[1][j], h[2][j], h[3][j]);
    let (n3, n1, s1, s3) = (v[0][j], v[1][j], v[2][j], v[3][j]);
    let n_g = EPS + (g1 - gn2).abs() + (n1 - s1).abs() + (n1 - n3).abs();
    let s_g = EPS + (g1 - gs2).abs() + (s1 - n1).abs() + (s1 - s3).abs();
    let w_g = EPS + (g1 - gw2).abs() + (w1 - e1).abs() + (w1 - w3).abs();
    let e_g = EPS + (g1 - ge2).abs() + (e1 - w1).abs() + (e1 - e3).abs();
    let n_e = n1 - gn1;
    let s_e = s1 - gs1;
    let w_e = w1 - gw1;
    let e_e = e1 - ge1;
    let v_est = (n_g * s_e + s_g * n_e) / (n_g + s_g);
    let h_est = (e_g * w_e + w_g * e_e) / (e_g + w_g);
    g1 + intp(g.disc, h_est, v_est)
}

#[inline(always)]
fn last_body(red: &mut [f32], blue: &mut [f32], a: LastIn) {
    let (lo, n, q) = (a.lo, a.n, a.q);
    let (red, blue) = (&mut red[lo..lo + n], &mut blue[lo..lo + n]);
    let vc = win(a.vc, lo, n);
    let (unw, une, dsw, dse) = (win(a.vu, lo + q - 1, n), win(a.vu, lo + q, n), win(a.vd, lo + q - 1, n), win(a.vd, lo + q, n));
    let [gn2, g1, gs2] = a.g.map(|s| win(s, lo, n));
    let (gw2, ge2) = (win(a.g[1], lo - 1, n), win(a.g[1], lo + 1, n));
    let (gn1, gs1) = (win(a.gc[0], lo, n), win(a.gc[2], lo, n));
    let (gw1, ge1) = (win(a.gc[1], lo + q - 1, n), win(a.gc[1], lo + q, n));
    let (rh, rv) = taps(a.red, lo, n, q);
    let (bh, bv) = taps(a.blue, lo, n, q);
    for j in 0..n {
        let central = vc[j];
        let neigh = 0.25 * (unw[j] + une[j] + dsw[j] + dse[j]);
        let disc = if (0.5 - central).abs() < (0.5 - neigh).abs() { neigh } else { central };
        let g = Greens { g1: g1[j], two: [gn2[j], gs2[j], gw2[j], ge2[j]], one: [gn1[j], gs1[j], gw1[j], ge1[j]], disc };
        red[j] = last_one(j, &rh, &rv, &g);
        blue[j] = last_one(j, &bh, &bv, &g);
    }
}
kernel!(last, last_avx2, last_body, LastIn, red, blue);

/// The final step of `to_srgb` for one row: white balance, the camera matrix, and black where the sum is negative.
struct ColourIn<'a> {
    rgb: [&'a [f32]; 3],
    m: [[f32; 3]; 3],
    wb: [f32; 4],
}

#[inline(always)]
fn colour_body(out: &mut [f32], a: ColourIn) {
    let (m, wb) = (a.m, a.wb);
    let out = out.as_chunks_mut::<3>().0;
    let n = out.len();
    let [pr, pg, pb] = a.rgb.map(|s| &s[..n]);
    for x in 0..n {
        let c = [pr[x] * wb[0], pg[x] * wb[1], pb[x] * wb[2]];
        let s0 = m[0][0] * c[0] + m[0][1] * c[1] + m[0][2] * c[2];
        let s1 = m[1][0] * c[0] + m[1][1] * c[1] + m[1][2] * c[2];
        let s2 = m[2][0] * c[0] + m[2][1] * c[1] + m[2][2] * c[2];
        out[x] = if s0 + s1 + s2 < 0.0 { [0.0; 3] } else { [s0, s1, s2] };
    }
}
kernel!(colour, colour_avx2, colour_body, ColourIn, out);

/// A row into its even and odd columns.
fn split(row: &[f32], even: &mut [f32], odd: &mut [f32]) {
    let (pairs, rest) = row.as_chunks::<2>();
    let n = pairs.len();
    for ((p, e), o) in pairs.iter().zip(&mut even[..n]).zip(&mut odd[..n]) {
        *e = p[0];
        *o = p[1];
    }
    if let [last] = rest {
        even[n] = *last;
    }
}

/// And back.
fn join(row: &mut [f32], even: &[f32], odd: &[f32]) {
    let (pairs, rest) = row.as_chunks_mut::<2>();
    let n = pairs.len();
    for ((p, e), o) in pairs.iter_mut().zip(&even[..n]).zip(&odd[..n]) {
        *p = [*e, *o];
    }
    if let [last] = rest {
        *last = even[n];
    }
}

/// The simple fill `bilinear_edges` gives the border (radius 1): one pixel of it.
fn bilinear_px(cfa: &[f32], pattern: &[u8], w: usize, h: usize, x: usize, y: usize) -> [f32; 3] {
    let i = y * w + x;
    let mut sum = [0f32; 3];
    let mut cnt = [0f32; 3];
    for dy in -1isize..=1 {
        for dx in -1isize..=1 {
            let (yy, xx) = (y as isize + dy, x as isize + dx);
            if yy < 0 || xx < 0 || yy >= h as isize || xx >= w as isize {
                continue;
            }
            let j = yy as usize * w + xx as usize;
            let c = pattern[j] as usize;
            let wt = if dx == 0 && dy == 0 { 4.0 } else { 1.0 / (dx * dx + dy * dy) as f32 };
            sum[c] += cfa[j] * wt;
            cnt[c] += wt;
        }
    }
    let mut out = [0f32; 3];
    for c in 0..3 {
        out[c] = if c == pattern[i] as usize { cfa[i] } else if cnt[c] > 0.0 { sum[c] / cnt[c] } else { 0.0 };
    }
    out
}

/// A plain 2×2 Bayer layout: for even and odd rows, which columns (even 0, odd 1) hold the colour sites, and
/// which colour (0 red, 2 blue) they are.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) struct Tile {
    p: [usize; 2],
    c: [usize; 2],
}

impl Tile {
    /// The layout of `pattern`, or None if it is anything but a Bayer tile repeated over the whole picture.
    pub fn of(pattern: &[u8], w: usize, h: usize) -> Option<Tile> {
        if w < 2 || h < 2 || pattern.len() != w * h {
            return None;
        }
        let side = |a: u8, b: u8| match (a, b) {
            (1, c @ (0 | 2)) => Some((1usize, c as usize)),
            (c @ (0 | 2), 1) => Some((0usize, c as usize)),
            _ => None,
        };
        let (p0, c0) = side(pattern[0], pattern[1])?;
        let (p1, c1) = side(pattern[w], pattern[w + 1])?;
        if p0 == p1 || c0 == c1 {
            return None;
        }
        let (top, second) = (&pattern[..w], &pattern[w..2 * w]);
        let repeats = |row: &[u8]| row.iter().enumerate().all(|(x, &v)| v == row[x % 2]);
        if !repeats(top) || !repeats(second) {
            return None;
        }
        let same = pattern.par_chunks(w).enumerate().all(|(y, row)| row == if y % 2 == 0 { top } else { second });
        same.then_some(Tile { p: [p0, p1], c: [c0, c1] })
    }
}

/// The last rows of one value, each `len` long: row `y` lives in slot `y mod slots`.
struct Ring {
    data: Vec<f32>,
    len: usize,
    mask: usize,
}

impl Ring {
    fn new(slots: usize, len: usize, fill: f32) -> Ring {
        assert!(slots.is_power_of_two());
        Ring { data: vec![fill; slots * len], len, mask: slots - 1 }
    }

    #[inline]
    fn row(&self, y: usize) -> &[f32] {
        let s = (y & self.mask) * self.len;
        &self.data[s..s + self.len]
    }

    #[inline]
    fn row_mut(&mut self, y: usize) -> &mut [f32] {
        let s = (y & self.mask) * self.len;
        &mut self.data[s..s + self.len]
    }
}

/// How far behind the newest mosaic row each step runs: every step then finds what it reads already there.
const HPF_LAG: isize = 3;
const VH_LAG: isize = 4;
const LPF_LAG: isize = 1;
const GREEN_LAG: isize = 5;
const DIAG_LAG: isize = 3;
const PQ_LAG: isize = 4;
const CROSS_LAG: isize = 7;
const LAST_LAG: isize = 10;

/// One worker's rows: the picture's rows `ya..yb` come out of it, in order.
struct Rows<'a> {
    cfa: &'a [f32],
    pattern: &'a [u8],
    w: usize,
    h: usize,
    tile: Tile,
    build: Build,
    ya: isize,
    yb: isize,
    /// The mosaic, even and odd columns.
    c: [Ring; 2],
    /// Step 1: the high-pass values and the direction made from them, even and odd columns.
    hv: [Ring; 2],
    hh: [Ring; 2],
    vh: [Ring; 2],
    /// At the colour sites of each row: low-pass, green, the diagonal high-pass values and direction, and the
    /// other of red and blue.
    lpf: Ring,
    green: Ring,
    dp: Ring,
    dq: Ring,
    pq: Ring,
    cross: Ring,
    /// Red and blue at the green sites of the row being finished.
    red: Vec<f32>,
    blue: Vec<f32>,
    /// The finished row.
    out: [Vec<f32>; 3],
}

impl<'a> Rows<'a> {
    fn new(cfa: &'a [f32], pattern: &'a [u8], w: usize, h: usize, tile: Tile, build: Build) -> Rows<'a> {
        let hl = w.div_ceil(2);
        let ring = |slots: usize, fill: f32| Ring::new(slots, hl, fill);
        Rows {
            cfa,
            pattern,
            w,
            h,
            tile,
            build,
            ya: 0,
            yb: 0,
            c: [ring(16, 0.0), ring(16, 0.0)],
            hv: [ring(4, 0.0), ring(4, 0.0)],
            hh: [ring(4, 0.0), ring(4, 0.0)],
            // The direction is 0.5 wherever it isn't worked out (the border): the steps below only ever write
            // the inside of a row, so the ends keep this.
            vh: [ring(8, 0.5), ring(8, 0.5)],
            lpf: ring(8, 0.0),
            green: ring(8, 0.0),
            dp: ring(4, 0.0),
            dq: ring(4, 0.0),
            pq: ring(8, 0.5),
            cross: ring(8, 0.0),
            red: vec![0.0; hl],
            blue: vec![0.0; hl],
            out: [vec![0.0; w], vec![0.0; w], vec![0.0; w]],
        }
    }

    /// One past the last inside place (columns 4 to w - 5) of the half row with columns `2k + q`.
    fn ke(&self, q: usize) -> usize {
        (self.w - 3 - q) / 2
    }

    /// How many columns that half has.
    fn len(&self, q: usize) -> usize {
        (self.w + 1 - q) / 2
    }

    /// Whether row `y` of a step is needed: within `reach` rows of this worker's own.
    fn wants(&self, y: isize, reach: isize) -> bool {
        y >= self.ya - reach && y < self.yb + reach
    }

    fn inside(&self, y: usize) -> bool {
        y >= 4 && y + 4 < self.h
    }

    /// The simple fill at the places of a half row outside columns 4 to w - 5 (or at all of them), one channel.
    fn border(cfa: &[f32], pattern: &[u8], (w, h): (usize, usize), y: usize, q: usize, (ke, len): (usize, usize), whole: bool, mut put: impl FnMut(usize, [f32; 3])) {
        let ks = if whole { (0..len).chain(0..0) } else { (0..2).chain(ke..len) };
        for k in ks {
            put(k, bilinear_px(cfa, pattern, w, h, 2 * k + q, y));
        }
    }

    /// Rows `ya..yb` of the picture, each handed to `sink` as (row, [red, green, blue]).
    fn run(&mut self, ya: usize, yb: usize, mut sink: impl FnMut(usize, [&[f32]; 3])) {
        (self.ya, self.yb) = (ya as isize, yb as isize);
        let h = self.h as isize;
        for f in self.ya - LAST_LAG..self.yb + LAST_LAG {
            if f >= 0 && f < h {
                let row = &self.cfa[f as usize * self.w..][..self.w];
                let [even, odd] = &mut self.c;
                split(row, even.row_mut(f as usize), odd.row_mut(f as usize));
            }
            self.hpf(f - HPF_LAG);
            self.vh(f - VH_LAG);
            self.lpf(f - LPF_LAG);
            self.green(f - GREEN_LAG);
            self.diag(f - DIAG_LAG);
            self.pq(f - PQ_LAG);
            self.cross(f - CROSS_LAG);
            let y = f - LAST_LAG;
            if y >= self.ya && y < self.yb {
                self.last(y as usize);
                sink(y as usize, [&self.out[0], &self.out[1], &self.out[2]]);
            }
        }
    }

    fn hpf(&mut self, y: isize) {
        if y < 3 || y >= self.h as isize - 3 || !self.wants(y, 7) {
            return;
        }
        let y = y as usize;
        for q in 0..2 {
            let (lo, hi) = (2 - q, (self.w - 2 - q) / 2);
            let c = &self.c;
            let a = HpfIn { col: [y - 3, y - 2, y - 1, y, y + 1, y + 2, y + 3].map(|r| c[q].row(r)), oth: c[1 - q].row(y), lo, n: hi - lo, q };
            hpf(self.build, self.hv[q].row_mut(y), self.hh[q].row_mut(y), a);
        }
    }

    fn vh(&mut self, y: isize) {
        if y < 0 || y >= self.h as isize || !self.wants(y, 6) {
            return;
        }
        let y = y as usize;
        for q in 0..2 {
            if !self.inside(y) {
                self.vh[q].row_mut(y).fill(0.5);
                continue;
            }
            let (hv, hh) = (&self.hv, &self.hh);
            let a = VhIn { hv: [y - 1, y, y + 1].map(|r| hv[q].row(r)), same: hh[q].row(y), oth: hh[1 - q].row(y), lo: 2, n: self.ke(q) - 2, q };
            vh(self.build, self.vh[q].row_mut(y), a);
        }
    }

    fn lpf(&mut self, y: isize) {
        if y < 2 || y >= self.h as isize - 2 || !self.wants(y, 7) {
            return;
        }
        let y = y as usize;
        let q = self.tile.p[y % 2];
        let c = &self.c;
        let a = LpfIn { same: [y - 1, y, y + 1].map(|r| c[q].row(r)), oth: [y - 1, y, y + 1].map(|r| c[1 - q].row(r)), lo: 1, n: self.ke(q), q };
        lpf(self.build, self.lpf.row_mut(y), a);
    }

    fn green(&mut self, y: isize) {
        if y < 0 || y >= self.h as isize || !self.wants(y, 5) {
            return;
        }
        let y = y as usize;
        let q = self.tile.p[y % 2];
        let (ke, len, inside) = (self.ke(q), self.len(q), self.inside(y));
        if inside {
            let (c, vh, lp) = (&self.c, &self.vh, &self.lpf);
            let a = GreenIn {
                vc: vh[q].row(y),
                vu: vh[1 - q].row(y - 1),
                vd: vh[1 - q].row(y + 1),
                col: [y - 4, y - 3, y - 2, y - 1, y, y + 1, y + 2, y + 3, y + 4].map(|r| c[q].row(r)),
                oth: c[1 - q].row(y),
                lpf: [y - 2, y, y + 2].map(|r| lp.row(r)),
                lo: 2,
                n: ke - 2,
                q,
            };
            green(self.build, self.green.row_mut(y), a);
        }
        let out = self.green.row_mut(y);
        Self::border(self.cfa, self.pattern, (self.w, self.h), y, q, (ke, len), !inside, |k, v| out[k] = v[1]);
    }

    fn diag(&mut self, y: isize) {
        if y < 3 || y >= self.h as isize - 3 || !self.wants(y, 5) {
            return;
        }
        let y = y as usize;
        let q = self.tile.p[y % 2];
        let (lo, hi) = (2 - q, (self.w - 2 - q) / 2);
        let c = &self.c;
        let a = DiagIn { same: [y - 2, y, y + 2].map(|r| c[q].row(r)), oth: [y - 3, y - 1, y + 1, y + 3].map(|r| c[1 - q].row(r)), lo, n: hi - lo, q };
        diag(self.build, self.dp.row_mut(y), self.dq.row_mut(y), a);
    }

    fn pq(&mut self, y: isize) {
        if y < 0 || y >= self.h as isize || !self.wants(y, 4) {
            return;
        }
        let y = y as usize;
        if !self.inside(y) {
            self.pq.row_mut(y).fill(0.5);
            return;
        }
        let q = self.tile.p[y % 2];
        let (dp, dq) = (&self.dp, &self.dq);
        let a = PqIn { p: [y - 1, y, y + 1].map(|r| dp.row(r)), q_: [y - 1, y, y + 1].map(|r| dq.row(r)), lo: 2, n: self.ke(q) - 2, q };
        pq(self.build, self.pq.row_mut(y), a);
    }

    fn cross(&mut self, y: isize) {
        if y < 0 || y >= self.h as isize || !self.wants(y, 3) {
            return;
        }
        let y = y as usize;
        let (q, colour) = (self.tile.p[y % 2], 2 - self.tile.c[y % 2]);
        let (ke, len, inside) = (self.ke(q), self.len(q), self.inside(y));
        if inside {
            let (c, pq, g) = (&self.c, &self.pq, &self.green);
            let a = CrossIn {
                pq: [y - 1, y, y + 1].map(|r| pq.row(r)),
                raw: [y - 3, y - 1, y + 1, y + 3].map(|r| c[1 - q].row(r)),
                g: [y - 2, y - 1, y, y + 1, y + 2].map(|r| g.row(r)),
                lo: 2,
                n: ke - 2,
                q,
            };
            cross(self.build, self.cross.row_mut(y), a);
        }
        let out = self.cross.row_mut(y);
        Self::border(self.cfa, self.pattern, (self.w, self.h), y, q, (ke, len), !inside, |k, v| out[k] = v[colour]);
    }

    /// Finishes row `y` into `self.out`.
    fn last(&mut self, y: usize) {
        let (w, h) = (self.w, self.h);
        if !self.inside(y) {
            let [r, g, b] = &mut self.out;
            for x in 0..w {
                [r[x], g[x], b[x]] = bilinear_px(self.cfa, self.pattern, w, h, x, y);
            }
            return;
        }
        // The colour sites are in half `p`, the green ones in half `q`.
        let (p, own) = (self.tile.p[y % 2], self.tile.c[y % 2]);
        let q = 1 - p;
        let (ke, len) = (self.ke(q), self.len(q));
        let (c, vh, g, x) = (&self.c, &self.vh, &self.green, &self.cross);
        // Each of red and blue at the colour sites around: the mosaic where the row's own colour is that one,
        // step 4.2's value where it is the other. Rows an odd number away have the other colour.
        let mosaic = Around { h: c[p].row(y), v: [y - 3, y - 1, y + 1, y + 3].map(|r| x.row(r)) };
        let made = Around { h: x.row(y), v: [y - 3, y - 1, y + 1, y + 3].map(|r| c[q].row(r)) };
        let (red, blue) = if own == 0 { (mosaic, made) } else { (made, mosaic) };
        let a = LastIn {
            vc: vh[q].row(y),
            vu: vh[p].row(y - 1),
            vd: vh[p].row(y + 1),
            g: [y - 2, y, y + 2].map(|r| c[q].row(r)),
            gc: [y - 1, y, y + 1].map(|r| g.row(r)),
            red,
            blue,
            lo: 2,
            n: ke - 2,
            q,
        };
        last(self.build, &mut self.red, &mut self.blue, a);
        let (red, blue) = (&mut self.red, &mut self.blue);
        Self::border(self.cfa, self.pattern, (w, h), y, q, (ke, len), false, |k, v| (red[k], blue[k]) = (v[0], v[2]));
        // Put the halves together: green, the row's own colour, and the other.
        fn halves<'s>(p: usize, at_colour: &'s [f32], at_green: &'s [f32]) -> [&'s [f32]; 2] {
            if p == 0 { [at_colour, at_green] } else { [at_green, at_colour] }
        }
        let (own_green, other_green) = if own == 0 { (&self.red, &self.blue) } else { (&self.blue, &self.red) };
        let [e, o] = halves(p, g.row(y), c[q].row(y));
        join(&mut self.out[1], e, o);
        let [e, o] = halves(p, c[p].row(y), own_green);
        join(&mut self.out[own], e, o);
        let [e, o] = halves(p, x.row(y), other_green);
        join(&mut self.out[2 - own], e, o);
    }
}

/// How many rows a worker takes: tall, because each works out the ten rows above and below its own again, with
/// a few per thread so that one busy core doesn't hold the others up.
fn task_rows(h: usize) -> usize {
    let threads = rayon::current_num_threads().max(1);
    // At least `cpu::tasks_per_thread` each, for chips whose efficiency cores take longer.
    let least = crate::cpu::tasks_per_thread();
    let tasks = threads * (h / (threads * 192)).clamp(least, least.max(4));
    h.div_ceil(tasks).max(32)
}

/// The three planes of `rcd_plain`, or None where this code doesn't apply (a pattern that isn't a plain Bayer
/// tile, a tiny picture).
pub(super) fn planes(cfa: &[f32], pattern: &[u8], w: usize, h: usize) -> Option<[Vec<f32>; 3]> {
    planes_with(cfa, pattern, w, h, Build::best(), task_rows(h))
}

fn planes_with(cfa: &[f32], pattern: &[u8], w: usize, h: usize, build: Build, rows: usize) -> Option<[Vec<f32>; 3]> {
    if w < 16 || h < 16 || cfa.len() != w * h {
        return None;
    }
    let tile = Tile::of(pattern, w, h)?;
    let mut out = [vec![0f32; w * h], vec![0f32; w * h], vec![0f32; w * h]];
    let [r, g, b] = &mut out;
    let tasks = r.par_chunks_mut(w * rows).zip(g.par_chunks_mut(w * rows)).zip(b.par_chunks_mut(w * rows)).enumerate();
    tasks.for_each_init(|| Rows::new(cfa, pattern, w, h, tile, build), |st, (t, ((r, g), b))| {
        let ya = t * rows;
        st.run(ya, ya + r.len() / w, |y, row| {
            let at = (y - ya) * w;
            r[at..at + w].copy_from_slice(row[0]);
            g[at..at + w].copy_from_slice(row[1]);
            b[at..at + w].copy_from_slice(row[2]);
        });
    });
    Some(out)
}

/// The cropped picture `to_srgb` makes of `rcd_plain`'s planes (white balance `wb`, camera matrix `m`), without
/// the planes in between; None where `planes` gives None.
pub(super) fn rgb(cfa: &[f32], pattern: &[u8], w: usize, h: usize, crop: (usize, usize, usize, usize), m: [[f32; 3]; 3], wb: [f32; 4]) -> Option<Vec<f32>> {
    rgb_with(cfa, pattern, w, h, crop, m, wb, Build::best(), task_rows(crop.3))
}

#[allow(clippy::too_many_arguments)]
fn rgb_with(cfa: &[f32], pattern: &[u8], w: usize, h: usize, (cx, cy, cw, ch): (usize, usize, usize, usize), m: [[f32; 3]; 3], wb: [f32; 4], build: Build, rows: usize) -> Option<Vec<f32>> {
    if w < 16 || h < 16 || cfa.len() != w * h || cw == 0 || ch == 0 || cx + cw > w || cy + ch > h {
        return None;
    }
    let tile = Tile::of(pattern, w, h)?;
    let mut out = vec![0f32; cw * ch * 3];
    out.par_chunks_mut(cw * 3 * rows).enumerate().for_each_init(|| Rows::new(cfa, pattern, w, h, tile, build), |st, (t, out)| {
        let ya = cy + t * rows;
        st.run(ya, ya + out.len() / (cw * 3), |y, row| {
            let at = (y - ya) * cw * 3;
            colour(build, &mut out[at..at + cw * 3], ColourIn { rgb: row.map(|p| &p[cx..cx + cw]), m, wb });
        });
    });
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The four Bayer layouts, as (y, x) -> colour.
    const TILES: [[u8; 4]; 4] = [[0, 1, 1, 2], [2, 1, 1, 0], [1, 0, 2, 1], [1, 2, 0, 1]];

    fn pattern(tile: [u8; 4], w: usize, h: usize) -> Vec<u8> {
        (0..w * h).map(|i| tile[(i / w % 2) * 2 + i % w % 2]).collect()
    }

    struct Rng(u32);
    impl Rng {
        fn next(&mut self) -> f32 {
            self.0 = self.0.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (self.0 >> 8) as f32 / (1u32 << 24) as f32
        }
    }

    /// Mosaics that try the arithmetic: a photo-like one (smooth, with noise and clipped patches), pure noise,
    /// flat ones (every difference zero), and values no sensor gives (negative, huge, tiny, infinite, NaN).
    fn mosaics(w: usize, h: usize, seed: u32) -> Vec<(&'static str, Vec<f32>)> {
        let mut r = Rng(seed);
        let n = w * h;
        let photo: Vec<f32> = (0..n).map(|i| {
            let (x, y) = ((i % w) as f32, (i / w) as f32);
            let v = 0.5 + 0.4 * (x * 0.37).sin() * (y * 0.23).cos() + 0.3 * ((x + y) * 0.9).sin() + 0.05 * r.next();
            v.clamp(0.0, 1.0)
        }).collect();
        let noise: Vec<f32> = (0..n).map(|_| r.next()).collect();
        let odd: Vec<f32> = (0..n).map(|_| match (r.next() * 40.0) as u32 {
            0 => 0.0,
            1 => -r.next(),
            2 => 1e30 * r.next(),
            3 => 1e-30 * r.next(),
            4 => f32::INFINITY,
            5 => f32::NAN,
            6 => -0.0,
            7 => f32::MIN_POSITIVE / 4.0,
            _ => r.next() * 4.0,
        }).collect();
        vec![("photo", photo), ("noise", noise), ("zeros", vec![0.0; n]), ("flat", vec![0.25; n]), ("odd values", odd)]
    }

    /// The first place where two planes differ in their bits (any NaN counts as equal to any NaN).
    fn differ(a: &[f32], b: &[f32]) -> Option<usize> {
        assert_eq!(a.len(), b.len());
        (0..a.len()).find(|&i| a[i].to_bits() != b[i].to_bits() && !(a[i].is_nan() && b[i].is_nan()))
    }

    fn builds() -> Vec<Build> {
        let mut b = vec![Build::Plain];
        if Build::best() != Build::Plain {
            b.push(Build::best());
        }
        b
    }

    #[test]
    fn rows_have_the_same_bits_as_the_plain_code() {
        let mut checked = 0;
        for (w, h) in [(16, 16), (17, 16), (16, 17), (19, 23), (33, 21), (40, 32), (67, 45), (96, 80), (130, 70)] {
            for (t, tile) in TILES.into_iter().enumerate() {
                let pat = pattern(tile, w, h);
                for (name, cfa) in mosaics(w, h, (w * 131 + h * 7 + t) as u32) {
                    let want = crate::demosaic::rcd_plain(&cfa, &pat, w, h);
                    for build in builds() {
                        // Workers of one row, of a few, of an odd number, and one worker for everything.
                        for rows in [1, 5, 16, 1000] {
                            let got = planes_with(&cfa, &pat, w, h, build, rows).expect("a Bayer tile");
                            for c in 0..3 {
                                if let Some(i) = differ(&got[c], &want[c]) {
                                    panic!("{name} {w}x{h} tile {tile:?} {build:?} rows {rows}: channel {c} at {},{}: {} for {}", i % w, i / w, got[c][i], want[c][i]);
                                }
                            }
                            checked += 1;
                        }
                    }
                }
            }
        }
        assert!(checked >= 9 * 4 * 5 * 4);
    }

    #[test]
    fn the_picture_has_the_same_bits_as_planes_then_to_srgb() {
        // A matrix with negative entries (as camera matrices have) and odd values in the mosaic: some sums go
        // below zero, which `to_srgb` turns black.
        let m = [[1.7, -0.6, -0.1], [-0.25, 1.5, -0.25], [0.05, -0.55, 1.5]];
        let wb = [2.1, 1.0, 1.4, f32::NAN];
        let mut black = 0;
        for (w, h, crop) in [(40, 32, (0, 0, 40, 32)), (67, 45, (3, 5, 50, 31)), (130, 70, (9, 8, 111, 60)), (96, 80, (95, 79, 1, 1))] {
            for tile in TILES {
                let pat = pattern(tile, w, h);
                for (name, cfa) in mosaics(w, h, (w + h) as u32) {
                    let want = crate::demosaic::to_srgb(&crate::demosaic::rcd_plain(&cfa, &pat, w, h), w, crop, m, wb);
                    black += want.as_chunks::<3>().0.iter().filter(|p| **p == [0.0; 3]).count();
                    for build in builds() {
                        for rows in [1, 7, 1000] {
                            let got = rgb_with(&cfa, &pat, w, h, crop, m, wb, build, rows).expect("a Bayer tile");
                            if let Some(i) = differ(&got, &want) {
                                panic!("{name} {w}x{h} crop {crop:?} tile {tile:?} {build:?} rows {rows}: value {i}: {} for {}", got[i], want[i]);
                            }
                        }
                    }
                }
            }
        }
        assert!(black > 100, "the test should reach the black branch, got {black}");
    }

    #[test]
    fn the_public_function_takes_the_new_code_and_gives_the_same() {
        let (w, h) = (64, 48);
        let pat = pattern(TILES[0], w, h);
        let cfa = mosaics(w, h, 5).remove(0).1;
        assert!(planes(&cfa, &pat, w, h).is_some());
        let (got, want) = (crate::demosaic::rcd(&cfa, &pat, w, h), crate::demosaic::rcd_plain(&cfa, &pat, w, h));
        for c in 0..3 {
            assert_eq!(differ(&got[c], &want[c]), None);
        }
    }

    #[test]
    fn layouts_are_read_right_and_other_patterns_stay_with_the_plain_code() {
        let (w, h) = (20, 18);
        // RGGB: red on the even columns of even rows, blue on the odd columns of odd rows.
        assert_eq!(Tile::of(&pattern(TILES[0], w, h), w, h), Some(Tile { p: [0, 1], c: [0, 2] }));
        assert_eq!(Tile::of(&pattern(TILES[1], w, h), w, h), Some(Tile { p: [0, 1], c: [2, 0] }));
        assert_eq!(Tile::of(&pattern(TILES[2], w, h), w, h), Some(Tile { p: [1, 0], c: [0, 2] }));
        assert_eq!(Tile::of(&pattern(TILES[3], w, h), w, h), Some(Tile { p: [1, 0], c: [2, 0] }));
        // Not Bayer: greens side by side, one colour missing, a fourth colour, greens in a column.
        for tile in [[1, 1, 0, 2], [0, 1, 1, 0], [0, 1, 3, 2], [1, 0, 1, 2], [0, 2, 1, 1], [1, 1, 1, 1]] {
            assert_eq!(Tile::of(&pattern(tile, w, h), w, h), None, "{tile:?}");
        }
        // A Bayer tile that doesn't hold everywhere: one site changed, anywhere.
        let good = pattern(TILES[0], w, h);
        for i in [0, 1, w, w + 1, 7, w * 5 + 3, w * h - 1] {
            for v in [0, 1, 2] {
                let mut pat = good.clone();
                if pat[i] != v {
                    pat[i] = v;
                    assert_eq!(Tile::of(&pat, w, h), None, "site {i} set to {v}");
                    let cfa = vec![0.3; w * h];
                    assert!(planes(&cfa, &pat, w, h).is_none());
                }
            }
        }
        // Too small for RCD at all.
        assert!(planes(&vec![0.3; 15 * 40], &pattern(TILES[0], 15, 40), 15, 40).is_none());
        assert!(planes(&vec![0.3; 40 * 15], &pattern(TILES[0], 40, 15), 40, 15).is_none());
    }

    #[test]
    fn the_avx2_build_is_tried_where_there_is_avx2() {
        #[cfg(target_arch = "x86_64")]
        if is_x86_feature_detected!("avx2") {
            assert_eq!(builds().len(), 2);
        }
    }

    /// `cargo test --release time_rcd -- --ignored --nocapture`: the old and the new code on a 12 MP mosaic.
    #[test]
    #[ignore]
    fn time_rcd() {
        let (w, h) = (4288, 2848);
        let pat = pattern(TILES[0], w, h);
        let cfa = mosaics(w, h, 3).remove(0).1;
        let best = |f: &dyn Fn()| (0..7).map(|_| { let t = std::time::Instant::now(); f(); t.elapsed().as_secs_f64() * 1e3 }).fold(f64::MAX, f64::min);
        let m = [[1.7, -0.6, -0.1], [-0.25, 1.5, -0.25], [0.05, -0.55, 1.5]];
        let wb = [2.1, 1.0, 1.4, 1.0];
        let crop = (16, 8, 4256, 2832);
        if let Ok(rows) = std::env::var("RCD_ONLY") {
            // Only the new code, many times over: for a profiler.
            let rows: usize = rows.parse().unwrap();
            for _ in 0..4 {
                eprintln!("picture: rows {:?}, {rows} rows a worker {:.1} ms", Build::best(), best(&|| { rgb_with(&cfa, &pat, w, h, crop, m, wb, Build::best(), rows); }));
            }
            return;
        }
        eprintln!("planes: plain {:.1} ms", best(&|| { crate::demosaic::rcd_plain(&cfa, &pat, w, h); }));
        for build in builds() {
            eprintln!("planes: rows {build:?} {:.1} ms", best(&|| { planes_with(&cfa, &pat, w, h, build, task_rows(h)); }));
        }
        eprintln!("picture: plain {:.1} ms", best(&|| { crate::demosaic::to_srgb(&crate::demosaic::rcd_plain(&cfa, &pat, w, h), w, crop, m, wb); }));
        for build in builds() {
            eprintln!("picture: rows {build:?} {:.1} ms", best(&|| { rgb_with(&cfa, &pat, w, h, crop, m, wb, build, task_rows(crop.3)); }));
        }
        if let Ok(rows) = std::env::var("RCD_ROWS") {
            let rows: usize = rows.parse().unwrap();
            eprintln!("picture: rows {:?}, {rows} rows a worker {:.1} ms", Build::best(), best(&|| { rgb_with(&cfa, &pat, w, h, crop, m, wb, Build::best(), rows); }));
        }
    }
}
