//! Detection, gain correction, region growing, label map and mask (dust spec §4–§5.5).

use rayon::prelude::*;

use super::params::Params;

/// Label values (§5.4).
pub mod label {
    pub const NONE: u8 = 0;
    pub const INPAINT: u8 = 4;
    pub const FLAT: u8 = 5;
    pub const CLEAN_MANUAL: u8 = 8;
    pub const CORRECTED: u8 = 0x18;

    pub fn is_defect(l: u8) -> bool {
        matches!(l, 2 | 4 | 0x14..=0x17)
    }

    pub fn is_clean(l: u8) -> bool {
        matches!(l, NONE | CLEAN_MANUAL)
    }
}

/// Tone curves between output-encoded and linear 16-bit values (§3.1), per channel.
#[derive(Debug, Clone)]
pub struct Curves {
    pub to_linear: [Vec<u16>; 3],
    pub to_output: [Vec<u16>; 3],
}

impl Curves {
    /// Identity: the data is already linear (raw scanner transmission).
    pub fn identity() -> Self {
        let id: Vec<u16> = (0..=u16::MAX).collect();
        Self {
            to_linear: [id.clone(), id.clone(), id.clone()],
            to_output: [id.clone(), id.clone(), id],
        }
    }

    /// True when both directions are the identity for every channel.
    pub fn is_identity(&self) -> bool {
        self.to_linear
            .iter()
            .chain(&self.to_output)
            .all(|t| t.iter().enumerate().all(|(i, &v)| v as usize == i))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Class {
    Untouched,
    Opaque,
    Handled,
    Inpaint,
}

/// Per-pixel result of the detection pass (§4).
#[derive(Debug, Clone, Copy)]
struct Det {
    opaque: bool,
    ref_ir: u16,
    ref_g: u16,
    sigma_g: u16,
    level: u8,
}

/// 2×2 box means (top-left anchored), clamped at the right/bottom edge.
fn box2(src: &[u16], w: usize, h: usize) -> Vec<u16> {
    let mut out = vec![0u16; src.len()];
    out.par_chunks_mut(w).enumerate().for_each(|(y, row)| {
        let y1 = (y + 1).min(h - 1);
        for (x, o) in row.iter_mut().enumerate() {
            let x1 = (x + 1).min(w - 1);
            let s = u32::from(src[y * w + x])
                + u32::from(src[y * w + x1])
                + u32::from(src[y1 * w + x])
                + u32::from(src[y1 * w + x1]);
            *o = ((s + 2) / 4) as u16; // rounded mean [I]
        }
    });
    out
}

/// Output of the detection + correction stages.
pub struct Corrected {
    /// RGB after gain correction (pixel-interleaved).
    pub rgb: Vec<u16>,
    /// Label map (§5.4).
    pub labels: Vec<u8>,
}

/// Run §4, §5, §5.3 and build the label map.
pub fn detect_and_correct(
    rgb: &[u16],
    ir: &[u16],
    width: usize,
    height: usize,
    p: &Params,
    curves: &Curves,
) -> Corrected {
    detect_and_correct_with_tol_scale(rgb, ir, None, width, height, p, curves)
}

/// Run §4, §5, §5.3 with an optional per-pixel Q8.8 tolerance multiplier (`256 = 1.0×`).
/// Used in Kodachrome mode (§2a, Q2) so deep shadows whose IR noise was amplified by the
/// leak-correction gain use a proportionally higher detection tolerance.
pub fn detect_and_correct_with_tol_scale(
    rgb: &[u16],
    ir: &[u16],
    tol_scale_q8: Option<&[u16]>,
    width: usize,
    height: usize,
    p: &Params,
    curves: &Curves,
) -> Corrected {
    let (w, h) = (width, height);
    let lin: Vec<u16> = rgb
        .par_chunks(3)
        .flat_map_iter(|px| {
            [
                curves.to_linear[0][px[0] as usize],
                curves.to_linear[1][px[1] as usize],
                curves.to_linear[2][px[2] as usize],
            ]
        })
        .collect();
    let g_lin: Vec<u16> = lin.as_chunks::<3>().0.iter().map(|p| p[1]).collect();
    let ir2 = box2(ir, w, h);
    let g2 = box2(&g_lin, w, h);

    // ---- §4 detection ------------------------------------------------------------------
    let win = p.w;
    let det: Vec<Det> = (0..h)
        .into_par_iter()
        .flat_map_iter(|y| {
            let (ir, ir2, g2, g_lin) = (&ir, &ir2, &g2, &g_lin);
            (0..w).map(move |x| {
                let i = y * w + x;
                let v = ir[i];
                if v <= p.min_ir {
                    return Det {
                        opaque: true,
                        ref_ir: v,
                        ref_g: g_lin[i],
                        sigma_g: 0,
                        level: 0,
                    };
                }
                let tol = match tol_scale_q8 {
                    Some(scale) => (p.tol * u32::from(scale[i]) + 128) >> 8,
                    None => p.tol,
                };
                let (mut samples, mut differ, mut bright) = (0u32, 0u32, 0u32);
                let (mut s_ir, mut s_g, mut s_g2) = (0.0f64, 0.0f64, 0.0f64);
                let mut oy = -win;
                while oy <= win {
                    let sy = y as i32 + oy;
                    if sy >= 0 && (sy as usize) < h {
                        let mut ox = -win;
                        while ox <= win {
                            let sx = x as i32 + ox;
                            if sx >= 0 && (sx as usize) < w {
                                let j = sy as usize * w + sx as usize;
                                let n = ir2[j];
                                samples += 1;
                                if u32::from(n.abs_diff(v)) >= tol {
                                    differ += 1;
                                    if n > v {
                                        bright += 1;
                                        let g = f64::from(g2[j]);
                                        s_ir += f64::from(n);
                                        s_g += g;
                                        s_g2 += g * g;
                                    }
                                }
                            }
                            ox += 2;
                        }
                    }
                    oy += 2;
                }
                if bright >= 1 && bright + differ > samples / 4 {
                    let nb = f64::from(bright);
                    let ref_ir = (s_ir / nb).round() as u16;
                    let mg = s_g / nb;
                    let sd = (s_g2 / nb - mg * mg).max(0.0).sqrt();
                    let level = (u32::from(ref_ir.abs_diff(v)) >> 8).min(p.l + 1) as u8;
                    Det {
                        opaque: false,
                        ref_ir,
                        ref_g: mg.round() as u16,
                        sigma_g: sd.round().min(65535.0) as u16,
                        level,
                    }
                } else {
                    Det {
                        opaque: false,
                        ref_ir: v,
                        ref_g: g_lin[i],
                        sigma_g: 0,
                        level: 0,
                    }
                }
            })
        })
        .collect();

    // ---- §5 correction and classification ----------------------------------------------
    let ws = p.spatial_weights();
    let wl = p.level_weights();
    let mut out = rgb.to_vec();
    let mut cls = vec![Class::Untouched; w * h];
    let mut labels = vec![label::NONE; w * h];
    out.par_chunks_mut(3 * w)
        .zip(cls.par_chunks_mut(w))
        .zip(labels.par_chunks_mut(w))
        .enumerate()
        .for_each(|(y, ((orow, crow), lrow))| {
            for x in 0..w {
                let i = y * w + x;
                let d = det[i];
                if d.opaque {
                    crow[x] = Class::Opaque;
                    lrow[x] = label::INPAINT;
                    continue;
                }
                // 1. strong-level flat test
                if u32::from(d.level) > p.l && flat(&lin, &det, w, h, x, y, win, &ws, &wl, p) {
                    crow[x] = Class::Handled;
                    lrow[x] = label::FLAT;
                }
                // 2. gain correction
                let v = ir[i];
                if d.ref_ir > v {
                    if f64::from(d.sigma_g) >= p.min_sigma_g {
                        let g_ir = f64::from(d.ref_ir) / f64::from(v.max(1));
                        let gl = g_lin[i];
                        let g = if gl > 0 {
                            let g_vis = f64::from(d.ref_g) / f64::from(gl);
                            let rho = (g_vis - 1.0) / (g_ir - 1.0);
                            if rho > 0.3 && rho < 2.0 { g_vis } else { g_ir }
                        } else {
                            g_ir
                        };
                        if g > p.max_gain {
                            crow[x] = Class::Inpaint;
                            lrow[x] = label::INPAINT;
                        } else {
                            let mut big = false;
                            for c in 0..3 {
                                let l0 = lin[3 * i + c];
                                let l1 = (f64::from(l0) * g).round().min(65535.0) as u16;
                                let o = curves.to_output[c][l1 as usize];
                                let before = orow[3 * x + c];
                                if f64::from(o.abs_diff(before)) >= 0.05 * f64::from(before.max(1))
                                {
                                    big = true;
                                }
                                orow[3 * x + c] = o;
                            }
                            crow[x] = Class::Handled;
                            lrow[x] = if big { label::CORRECTED } else { label::NONE };
                        }
                    } else {
                        crow[x] = Class::Inpaint;
                        lrow[x] = label::INPAINT;
                    }
                }
            }
        });

    // ---- §5.3 region growing -----------------------------------------------------------
    labels
        .par_chunks_mut(w)
        .zip(cls.par_chunks_mut(w))
        .enumerate()
        .for_each(|(y, (lrow, crow))| {
            let irow = &ir[y * w..(y + 1) * w];
            let mut grow = |x: usize, nb: usize| {
                if crow[x] == Class::Handled
                    && matches!(crow[nb], Class::Inpaint | Class::Opaque)
                    && irow[x] <= irow[nb]
                {
                    crow[x] = Class::Inpaint;
                    lrow[x] = label::INPAINT;
                }
            };
            for x in 1..w {
                grow(x, x - 1);
            }
            for x in (0..w.saturating_sub(1)).rev() {
                grow(x, x + 1);
            }
        });

    Corrected { rgb: out, labels }
}

/// Weighted variance test of linear RGB (§5 step 1).
#[allow(clippy::too_many_arguments)]
fn flat(
    lin: &[u16],
    det: &[Det],
    w: usize,
    h: usize,
    x: usize,
    y: usize,
    win: i32,
    ws: &[f64],
    wl: &[f64; 256],
    p: &Params,
) -> bool {
    let mut sw = 0.0;
    let mut s = [0.0f64; 3];
    let mut s2 = [0.0f64; 3];
    for oy in -win..=win {
        let sy = y as i32 + oy;
        if sy < 0 || sy as usize >= h {
            continue;
        }
        for ox in -win..=win {
            let sx = x as i32 + ox;
            if sx < 0 || sx as usize >= w {
                continue;
            }
            let j = sy as usize * w + sx as usize;
            let wt = ws[oy.unsigned_abs() as usize]
                * ws[ox.unsigned_abs() as usize]
                * wl[usize::from(det[j].level)];
            if wt == 0.0 {
                continue;
            }
            sw += wt;
            for c in 0..3 {
                let v = f64::from(lin[3 * j + c]);
                s[c] += wt * v;
                s2[c] += wt * v * v;
            }
        }
    }
    if sw == 0.0 {
        return false;
    }
    (0..3).all(|c| {
        let m = s[c] / sw;
        s2[c] / sw - m * m < p.flat_var
    })
}

/// Disc dilation of label 4 with radius `e` (§5.5). Other labels are kept where the disc
/// does not reach [I: spec Q9 — here the disc overwrites them].
pub fn extend_mask(labels: &[u8], w: usize, h: usize, e: u32) -> Vec<u8> {
    if e == 0 {
        return labels.to_vec();
    }
    let e = e as i32;
    let disc: Vec<(i32, i32)> = (-e..=e)
        .flat_map(|dy| (-e..=e).map(move |dx| (dx, dy)))
        .filter(|(dx, dy)| dx * dx + dy * dy <= e * e)
        .collect();
    let mut out = labels.to_vec();
    for y in 0..h {
        for x in 0..w {
            if labels[y * w + x] != label::INPAINT {
                continue;
            }
            for &(dx, dy) in &disc {
                let (nx, ny) = (x as i32 + dx, y as i32 + dy);
                if nx >= 0 && ny >= 0 && (nx as usize) < w && (ny as usize) < h {
                    out[ny as usize * w + nx as usize] = label::INPAINT;
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::super::params::Settings;
    use super::*;

    #[test]
    fn opaque_pixels_are_inpaint() {
        let p = Params::derive(&Settings {
            dpi: 300,
            ..Settings::default()
        });
        let (w, h) = (8, 8);
        let rgb = vec![30000u16; w * h * 3];
        let mut ir = vec![40000u16; w * h];
        ir[3 * w + 3] = 1000;
        let c = detect_and_correct(&rgb, &ir, w, h, &p, &Curves::identity());
        assert_eq!(c.labels[3 * w + 3], label::INPAINT);
        assert_eq!(c.labels[0], label::NONE);
    }

    #[test]
    fn faint_dust_on_texture_is_gain_corrected() {
        // Textured green so σG is high; a speck dims IR and RGB by 20 %.
        let p = Params::derive(&Settings {
            dpi: 300,
            strength: 10,
            ..Settings::default()
        });
        let (w, h) = (16, 16);
        let mut rgb = Vec::new();
        for y in 0..h {
            for x in 0..w {
                let v = 30000 + ((x * 7 + y * 13) % 11) as u16 * 400;
                rgb.extend([v, v, v]);
            }
        }
        let mut ir = vec![40000u16; w * h];
        let k = 8 * w + 8;
        ir[k] = 32000;
        let orig = rgb[3 * k];
        for c in 0..3 {
            rgb[3 * k + c] = (f64::from(rgb[3 * k + c]) * 0.8) as u16;
        }
        let out = detect_and_correct(&rgb, &ir, w, h, &p, &Curves::identity());
        let fixed = out.rgb[3 * k];
        assert!(
            (f64::from(fixed) - f64::from(orig)).abs() < 0.05 * f64::from(orig),
            "fixed {fixed}, original {orig}"
        );
        assert_eq!(out.labels[k], label::CORRECTED);
    }

    #[test]
    fn mask_dilation_is_a_disc() {
        let (w, h) = (7, 7);
        let mut l = vec![0u8; w * h];
        l[3 * w + 3] = label::INPAINT;
        let m = extend_mask(&l, w, h, 2);
        assert_eq!(m[3 * w + 1], label::INPAINT); // distance 2
        assert_eq!(m[w + 1], label::NONE); // (2,2) → 8 > 4
        assert_eq!(m.iter().filter(|&&v| v == label::INPAINT).count(), 13);
    }

    #[test]
    fn local_tol_scale_suppresses_shadow_noise_without_dropping_opaque_dust() {
        let p = Params::derive(&Settings {
            dpi: 300,
            strength: 10,
            mode: super::super::params::FilmMode::Kodachrome,
            ..Settings::default()
        });
        let (w, h) = (16, 16);
        let rgb = vec![30000u16; w * h * 3];
        let mut ir = vec![45000u16; w * h];
        // A borderline noise dip slightly larger than p.tol, plus a true opaque speck
        let noise_idx = 4 * w + 4;
        ir[noise_idx] = 45000 - (p.tol as u16 + 400);
        let speck_idx = 11 * w + 11;
        ir[speck_idx] = 5000;

        let base = detect_and_correct(&rgb, &ir, w, h, &p, &Curves::identity());
        assert_ne!(base.labels[noise_idx], label::NONE);
        assert_eq!(base.labels[speck_idx], label::INPAINT);

        // With 1.75x local tolerance scale (448 in Q8.8), the borderline noise dip is ignored
        // while the opaque speck is still marked for inpainting.
        let scale = vec![448u16; w * h];
        let scaled = detect_and_correct_with_tol_scale(
            &rgb,
            &ir,
            Some(&scale),
            w,
            h,
            &p,
            &Curves::identity(),
        );
        assert_eq!(scaled.labels[noise_idx], label::NONE);
        assert_eq!(scaled.labels[speck_idx], label::INPAINT);
    }
}
