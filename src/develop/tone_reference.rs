//! The tone stage as plain per-pixel code (what it was before `tone_block`, with later corrections made in both),
//! only for the tests, which check that `tone_block` gives the same bits.

use super::*;

pub(super) fn run(img: &mut [f32], a: &ToneArgs) {
    let p = a.p;
    let w = a.w;
    let ((x0, y0), (big_w, big_h)) = (a.off, a.full);
    let (cx, cy) = (big_w / 2.0, big_h / 2.0);
    let (lp, big, small, haze) = (a.lp, a.big, a.small, a.haze);
    let (curves, lut) = (&a.curves, &a.lut);
    let (g_exp, mid, grade_cols) = (a.g_exp, a.mid, &a.grade_cols);
    let (tone_on, sat_on, mixer_on, grade_on) = (a.tone_on, a.sat_on, a.mixer_on, a.grade_on);
    let vr_round = p.vig_round / 100.0;
    let (grain_px, classic_gr) = (a.grain_px, a.classic_gr);
    // The same per-pixel maths as before, in blocks of pixels with one step at a time, so that the steps without
    // table lookups or branches run on all SIMD lanes at once. Results are bit for bit the same.
    const B: usize = 64;
    let s_haze = (p.dehaze / 100.0 * 0.9).clamp(-0.9, 0.9);
    let k_clar = p.clarity / 100.0 * 0.6;
    let k_tex = p.texture / 100.0 * 1.2;
    let k_sat = 1.0 + p.saturation / 100.0;
    let k_vib = p.vibrance / 100.0;
    let k_dh = p.dehaze / 400.0;
    let rough = p.gr_rough / 100.0;
    let gr_k = classic_gr / 100.0 * 0.22;
    let gr_hi = 1.0 - p.gr_hi / 100.0;
    let grain_on = classic_gr > 0.0;
    // Display encode (Standard, or AgX), then the curves and colour mixer.
    let display = |c: [f32; 3]| {
        let mut e = if p.agx { agx(c) } else { soft_white(c).map(linear_to_srgb) };
        if let Some(t) = &curves {
            if p.curve_lum {
                let l = luma(e);
                let k = if l > 1e-5 { table(&t[0], l) / l } else { 1.0 };
                e = [0, 1, 2].map(|j| table(&t[j + 1], e[j] * k));
            } else {
                e = [0, 1, 2].map(|k| table(&t[k + 1], table(&t[0], e[k])));
            }
        }
        if mixer_on {
            let (hh, s, v) = rgb_to_hsv(e);
            let (a, b, t) = band_pair(hh);
            let [dh, ds, dl] = [0, 1, 2].map(|k| p.hsl[a][k] * (1.0 - t) + p.hsl[b][k] * t);
            e = hsv_to_rgb(hh + dh * 0.3, (s * (1.0 + ds / 100.0)).clamp(0.0, 1.0), (v * (1.0 + dl / 100.0 * 0.4 * s)).max(0.0));
        }
        e
    };
    // The LUT, then the post-crop vignette, at output position (gx, gy).
    let lut_vignette = |mut e: [f32; 3], gx: f32, gy: f32| {
        if let Some(l) = &lut {
            let v = l.apply(e);
            e = [0, 1, 2].map(|k| e[k] + (v[k] - e[k]) * p.lut_amt / 100.0);
        }
        if p.vig != 0.0 {
            let (nx, ny) = ((gx - cx) / cx, (gy - cy) / cy);
            // roundness: -100 rounded rectangle, 0 ellipse fitting the frame, +100 circle
            let t = vr_round.max(0.0);
            let (ax, ay) = (1.0 + t * (big_w / big_h - 1.0).max(0.0), 1.0 + t * (big_h / big_w - 1.0).max(0.0));
            let (ex, ey) = (nx * ax / ax.max(ay), ny * ay / ax.max(ay));
            let pe = 2.0 - vr_round.min(0.0) * 4.0;
            let r = if pe == 2.0 { (ex * ex + ey * ey).sqrt() * std::f32::consts::FRAC_1_SQRT_2 } else { fpow(fpow(ex.abs(), pe) + fpow(ey.abs(), pe), 1.0 / pe) / 2f32.powf(1.0 / pe) };
            let start = p.vig_mid / 100.0 * 0.9;
            let m = smooth(start, start + 0.05 + p.vig_fea / 100.0 * 0.6, r);
            let a = p.vig / 100.0;
            let protect = 1.0 - p.vig_hi / 100.0 * smooth(0.6, 1.0, luma(e));
            e = if a < 0.0 { e.map(|v| v * (1.0 + a * m * protect)) } else { e.map(|v| v + (1.0 - v) * a * m) };
        }
        e
    };
    if haze.is_none() && !tone_on && !sat_on && !grade_on && !grain_on {
        // Nothing to batch: straight through, pixel by pixel.
        img.par_chunks_mut(w * 3).enumerate().for_each(|(y, row)| {
            let gy = (y + y0) as f32;
            for (x, px) in px3_mut(row).iter_mut().enumerate() {
                *px = lut_vignette(display(*px), (x + x0) as f32, gy);
            }
        });
    } else {
    img.par_chunks_mut(w * 3).enumerate().for_each(|(y, row)| {
        let gy = (y + y0) as f32;
        let mut cr = [0f32; B];
        let mut cg = [0f32; B];
        let mut cb = [0f32; B];
        let mut t1 = [0f32; B];
        let mut t2 = [0f32; B];
        for (bi, block) in row.chunks_mut(B * 3).enumerate() {
            let n = block.len() / 3;
            let xs = bi * B;
            let i0 = y * w + xs;
            let (cr, cg, cb) = (&mut cr[..n], &mut cg[..n], &mut cb[..n]);
            let (t1, t2) = (&mut t1[..n], &mut t2[..n]);
            for (k, px) in px3(block).iter().enumerate() {
                (cr[k], cg[k], cb[k]) = (px[0], px[1], px[2]);
            }
            if let Some(hz) = &haze {
                let hz = &hz[i0..i0 + n];
                let s = s_haze;
                for ch in [&mut *cr, &mut *cg, &mut *cb] {
                    if s > 0.0 {
                        // (Haze is never brighter than white: past that, taking it away left black.)
                        ch.iter_mut().zip(hz).for_each(|(v, h)| {
                            let h = h.min(1.0);
                            *v = ((*v - s * h) / (1.0 - s * h)).max(0.0)
                        });
                    } else {
                        ch.iter_mut().for_each(|v| *v = *v + (-s) * 0.25 * (0.6 - *v).max(0.0));
                    }
                }
            }
            // Tone on luminance, colour ratios preserved (skipped when it would change nothing).
            if tone_on {
                // t1 = y0 (luminance before), t2 = l (perceptual, then toned, then back to linear).
                for k in 0..n {
                    t1[k] = luma([cr[k], cg[k], cb[k]]);
                    t2[k] = t1[k].max(0.0);
                }
                fpow_slice(t2, 1.0 / 2.2);
                if let Some(b) = &big {
                    let (lp, b) = (&lp[i0..i0 + n], &b[i0..i0 + n]);
                    for k in 0..n {
                        let midw = bump(t2[k], 0.5, 0.6);
                        t2[k] += k_clar * (lp[k] - b[k]) * midw;
                    }
                }
                if let Some(b) = &small {
                    let (lp, b) = (&lp[i0..i0 + n], &b[i0..i0 + n]);
                    for k in 0..n {
                        t2[k] += k_tex * (lp[k] - b[k]);
                    }
                }
                for l in t2.iter_mut() {
                    *l = tone(*l, p).max(0.0);
                }
                fpow_slice(t2, 2.2);
                for k in 0..n {
                    let (y0, y1) = (t1[k], t2[k]);
                    if y0 > 1e-6 {
                        cr[k] = cr[k] * y1 / y0;
                        cg[k] = cg[k] * y1 / y0;
                        cb[k] = cb[k] * y1 / y0;
                    } else {
                        (cr[k], cg[k], cb[k]) = (y1, y1, y1);
                    }
                }
            }
            // Saturation / vibrance.
            if sat_on {
                for k in 0..n {
                    let c = [cr[k], cg[k], cb[k]];
                    let yl = luma(c);
                    let sat0 = hsv_sat(c).min(1.0);
                    let kk = k_sat + k_vib * (1.0 - sat0).powi(2) + k_dh;
                    (cr[k], cg[k], cb[k]) = (yl + (c[0] - yl) * kk, yl + (c[1] - yl) * kk, yl + (c[2] - yl) * kk);
                }
            }
            // Display encode (Standard, or AgX), then perceptual colour work.
            for k in 0..n {
                let e = display([cr[k], cg[k], cb[k]]);
                (cr[k], cg[k], cb[k]) = (e[0], e[1], e[2]);
            }
            if grade_on {
                // t1 = shadow weight, t2 = highlight weight.
                for k in 0..n {
                    let le = luma([cr[k], cg[k], cb[k]]).clamp(0.0, 1.0);
                    t1[k] = (1.0 - le / mid).clamp(0.0, 1.0);
                    t2[k] = ((le - mid) / (1.0 - mid)).clamp(0.0, 1.0);
                }
                fpow_slice(t1, g_exp);
                fpow_slice(t2, g_exp);
                for k in 0..n {
                    let (ws, wh) = (t1[k], t2[k]);
                    let wm = (1.0 - ws - wh).max(0.0);
                    let mut e = [cr[k], cg[k], cb[k]];
                    for (z, wz) in [ws, wm, wh, 1.0].into_iter().enumerate() {
                        let lum = p.grade[z][2] / 100.0 * 0.2;
                        e = [0, 1, 2].map(|j| e[j] + wz * (grade_cols[z][j] + lum));
                    }
                    (cr[k], cg[k], cb[k]) = (e[0], e[1], e[2]);
                }
            }
            if lut.is_some() || p.vig != 0.0 {
                for k in 0..n {
                    let e = lut_vignette([cr[k], cg[k], cb[k]], (xs + k + x0) as f32, gy);
                    (cr[k], cg[k], cb[k]) = (e[0], e[1], e[2]);
                }
            }
            if grain_on {
                let gy = gy / grain_px;
                for k in 0..n {
                    let gx = (xs + k + x0) as f32 / grain_px;
                    let nz = value_noise(gx, gy) * (1.0 - rough * 0.5) + value_noise(gx * 2.3 + 17.0, gy * 2.3 + 5.0) * rough * 0.5 - 0.5;
                    let le = luma([cr[k], cg[k], cb[k]]);
                    let amt = gr_k * (0.3 + bump(le, 0.5, 0.7)) * (1.0 - gr_hi * smooth(0.55, 0.95, le));
                    cr[k] += nz * amt;
                    cg[k] += nz * amt;
                    cb[k] += nz * amt;
                }
            }
            for (k, px) in px3_mut(block).iter_mut().enumerate() {
                *px = [cr[k], cg[k], cb[k]];
            }
        }
    });
    }
}
