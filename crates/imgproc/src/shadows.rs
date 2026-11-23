//! Shadow recovery: adaptive contrast for the shadow range (`research/shadow-recovery.md`,
//! "shadow spec"). A gamma lift, a small local stretch and optional desaturation, faded
//! out smoothly at the top of the shadow range.

use rayon::prelude::*;

use crate::Image16;
use crate::local::{blur, grey};

/// Smooth local `(min, max)` envelope (shadow spec
/// §0, Q1 [V]):
/// 1. Compute per-cell `(min, max)` on coarse `cell × cell` blocks (`cell = 2^matrix`).
/// 2. Bilinearly upscale both maps back to `(w, h)`.
/// 3. Separable Gaussian-blur both maps so high-contrast edges and film grain never produce
///    square morphological block artifacts in lifted shadows.
fn smooth_min_max(g: &[u16], w: usize, h: usize, cell: usize) -> (Vec<u16>, Vec<u16>) {
    let cell = cell.max(1).min(w.max(1)).min(h.max(1));
    let gw = w.div_ceil(cell).max(1);
    let gh = h.div_ceil(cell).max(1);
    let mut cmin = vec![u16::MAX; gw * gh];
    let mut cmax = vec![0u16; gw * gh];

    for gy in 0..gh {
        let y0 = gy * cell;
        let y1 = (y0 + cell).min(h);
        for gx in 0..gw {
            let x0 = gx * cell;
            let x1 = (x0 + cell).min(w);
            let (mut a, mut b) = (u16::MAX, 0u16);
            for y in y0..y1 {
                let row = &g[y * w + x0..y * w + x1];
                for &v in row {
                    a = a.min(v);
                    b = b.max(v);
                }
            }
            cmin[gy * gw + gx] = a;
            cmax[gy * gw + gx] = b;
        }
    }

    let upscale = |grid: &[u16]| -> Vec<u16> {
        let mut out = vec![0u16; w * h];
        out.par_chunks_mut(w).enumerate().for_each(|(y, row)| {
            let fy = ((y as f32 + 0.5) / cell as f32 - 0.5).clamp(0.0, (gh - 1) as f32);
            let y0 = fy.floor() as usize;
            let y1 = (y0 + 1).min(gh - 1);
            let wy = fy - y0 as f32;
            for (x, dst) in row.iter_mut().enumerate() {
                let fx = ((x as f32 + 0.5) / cell as f32 - 0.5).clamp(0.0, (gw - 1) as f32);
                let x0 = fx.floor() as usize;
                let x1 = (x0 + 1).min(gw - 1);
                let wx = fx - x0 as f32;
                let v00 = f32::from(grid[y0 * gw + x0]);
                let v10 = f32::from(grid[y0 * gw + x1]);
                let v01 = f32::from(grid[y1 * gw + x0]);
                let v11 = f32::from(grid[y1 * gw + x1]);
                let top = v00 + (v10 - v00) * wx;
                let bot = v01 + (v11 - v01) * wx;
                *dst = (top + (bot - top) * wy + 0.5).clamp(0.0, 65535.0) as u16;
            }
        });
        out
    };

    // Smooth the coarse cell grid before upscaling so isolated hot/dark pixels or cell-grid
    // phase boundaries cannot stamp square blocks into lifted shadows.
    let smooth_cmin = if gw > 1 || gh > 1 {
        blur(&cmin, gw, gh, &[0.25, 0.5, 0.25])
    } else {
        cmin
    };
    let smooth_cmax = if gw > 1 || gh > 1 {
        blur(&cmax, gw, gh, &[0.25, 0.5, 0.25])
    } else {
        cmax
    };

    let up_min = upscale(&smooth_cmin);
    let up_max = upscale(&smooth_cmax);
    let sigma = (cell as f64 * 0.75).max(1.0);
    let rad = (sigma * 2.5).ceil().clamp(1.0, 24.0) as usize;
    let mut kern = Vec::with_capacity(2 * rad + 1);
    let mut sum = 0.0;
    for i in 0..=(2 * rad) {
        let d = i as f64 - rad as f64;
        let v = (-(d * d) / (2.0 * sigma * sigma)).exp();
        kern.push(v);
        sum += v;
    }
    let kern_f32: Vec<f32> = kern.into_iter().map(|v| (v / sum) as f32).collect();
    (
        blur(&up_min, w, h, &kern_f32),
        blur(&up_max, w, h, &kern_f32),
    )
}

/// Settings (shadow spec §1), all integers 0..100 except the neighbourhood size.
#[derive(Debug, Clone, PartialEq)]
pub struct ShadowRecovery {
    /// Neighbourhood size 1..4; the min/max window radius is `2^size` [V].
    pub matrix: u8,
    /// Lift strength 0..100.
    pub strength: u8,
    /// Width of the shadow range in % of full scale.
    pub width: u8,
    /// Colour kept in the lifted shadows, %.
    pub saturation: u8,
}

impl Default for ShadowRecovery {
    fn default() -> Self {
        Self {
            matrix: 3,
            strength: 50,
            width: 25,
            saturation: 25,
        }
    }
}

const S: f64 = 65535.0;

impl ShadowRecovery {
    fn validated(&self) -> Self {
        let pick = |v: u8, d: u8| if v <= 100 { v } else { d };
        Self {
            matrix: if (1..=4).contains(&self.matrix) {
                self.matrix
            } else {
                3
            },
            strength: pick(self.strength, 50),
            width: pick(self.width, 25),
            saturation: pick(self.saturation, 25),
        }
    }

    /// Lift table `L` and weight table `Wt` (shadow spec §2).
    fn tables(&self) -> (Vec<u16>, Vec<f32>) {
        let w = f64::from(self.width);
        let big_w = w * S / 100.0;
        let ws = (big_w + 0.5) as usize;
        // [I] gamma inferred from table continuity (shadow spec §2 note, Q3)
        let gamma = 1.0 + 1.2 * f64::from(self.strength) / 100.0;
        let mut lift: Vec<u16> = (0..=65535u32).map(|v| v as u16).collect();
        let mut wt = vec![0f32; 65536];
        if self.width > 0 {
            let k = ((big_w / (w / 100.0).powf(1.0 / gamma) + 1.0 + 0.5) as i64 - 1) as f64;
            for v in 0..=ws.min(65535) {
                lift[v] =
                    ((k * (v as f64 / S).powf(1.0 / gamma) + 0.5) as i64).clamp(0, 65535) as u16;
                let r = 1.0 - (v as f64 * v as f64) / (big_w * big_w);
                wt[v] = (r.max(0.0) * r.max(0.0)) as f32;
            }
        }
        (lift, wt)
    }

    pub fn apply(&self, img: &Image16) -> Image16 {
        let set = self.validated();
        if set.width == 0 {
            return img.clone();
        }
        let (lift, wt) = set.tables();
        let (w, h) = (img.width() as usize, img.height() as usize);
        let ch = img.channels() as usize;
        let g = grey(img);
        let (mn, mx) = smooth_min_max(&g, w, h, 1 << set.matrix);
        let keep = (100.0 - f64::from(set.saturation)) / 100.0;
        let mut out = img.clone();
        out.data_mut()
            .par_chunks_mut(ch)
            .enumerate()
            .for_each(|(i, px)| {
                let gv = g[i] as usize;
                let weight = wt[gv];
                if weight == 0.0 {
                    return;
                }
                let lo = (i32::from(mn[i]) - 2570).max(0) as f32;
                let hi = (i32::from(mx[i]) + 2570).min(65535) as f32;
                let k = 65535.0 / (hi - lo);
                let stretch = |c: f32| (c + 0.1 * ((c - lo) * k - c)).clamp(0.0, 65535.0);
                if ch == 1 {
                    let c = f32::from(px[0]);
                    let c1 = stretch(c) as usize;
                    px[0] = ((f32::from(lift[c1]) - c) * weight + c + 0.5) as u16;
                    return;
                }
                // [I] grey 0 would divide by zero; use no gain there (Q2)
                let f = if gv == 0 {
                    1.0
                } else {
                    f32::from(lift[gv]) / gv as f32
                };
                let c: [f32; 3] = [px[0], px[1], px[2]].map(f32::from);
                let c2 = c.map(|v| stretch(v) * f);
                let y2 =
                    0.299 * f64::from(c2[0]) + 0.587 * f64::from(c2[1]) + 0.114 * f64::from(c2[2]);
                for j in 0..3 {
                    let c3 =
                        (f64::from(c2[j]) + (y2 - f64::from(c2[j])) * keep).clamp(0.0, S) as f32;
                    px[j] = ((c3 - c[j]) * weight + c[j] + 0.5) as u16;
                }
            });
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lift_meets_identity_at_top_of_range() {
        let s = ShadowRecovery::default();
        let (lift, wt) = s.tables();
        let ws = (25.0 * 65535.0 / 100.0 + 0.5) as usize;
        assert!(
            (i32::from(lift[ws]) - ws as i32).abs() <= 2,
            "{} vs {ws}",
            lift[ws]
        );
        assert!(lift[ws / 4] > (ws / 4) as u16);
        assert_eq!(wt[0], 1.0);
        assert_eq!(wt[ws + 1], 0.0);
    }

    #[test]
    fn brightens_shadows_and_leaves_highlights() {
        let mut im = Image16::new(32, 32, 3);
        for (i, p) in im.data_mut().chunks_mut(3).enumerate() {
            p.fill(if i % 32 < 16 { 3000 } else { 50000 });
        }
        let out = ShadowRecovery::default().apply(&im);
        assert!(out.row(10)[3] > 3000);
        assert_eq!(out.row(10)[30 * 3], 50000);
    }

    #[test]
    fn smooth_envelope_avoids_hard_square_blocks_around_speck() {
        // A single bright speck inside a flat dark shadow must not stamp a hard-edged
        // 17×17 square step into the recovered shadow.
        let mut im = Image16::new(64, 64, 3);
        for p in im.data_mut().chunks_mut(3) {
            p.fill(4000);
        }
        let s = (32 * 64 + 32) * 3;
        im.data_mut()[s..s + 3].fill(60000);
        let out = ShadowRecovery::default().apply(&im);
        // Check horizontal profile across the shadow row 4 px below the speck:
        // adjacent pixels must transition smoothly (no abrupt block jump).
        let row = out.row(36);
        let max_step = (1..64usize)
            .map(|x| (i32::from(row[x * 3]) - i32::from(row[(x - 1) * 3])).abs())
            .max()
            .unwrap_or(0);
        // Raw box min/max produced a ~5800-unit single-pixel cliff here (~23 levels in 8-bit);
        // the smoothed envelope keeps the transition below a single 8-bit step (< 256 in 16-bit).
        assert!(
            max_step < 256,
            "unexpected hard block edge in shadow recovery (max step {max_step})"
        );
    }
}
