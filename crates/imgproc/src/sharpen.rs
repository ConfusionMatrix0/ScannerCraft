//! Unsharp masking (`research/unsharp-mask.md`, "USM spec").

use rayon::prelude::*;

use crate::Image16;
use crate::local::{blur, grey, min_max, usm_kernel, usm_window};

/// Settings (USM spec §1).
#[derive(Debug, Clone, PartialEq)]
pub struct Sharpen {
    /// Gaussian σ in pixels, 0.1..3.5 in the UI.
    pub radius: f32,
    /// Amount, 0..5 (the UI's Power % / 100).
    pub power: f32,
    /// Minimum detail, as a fraction of the image's detail range, 0..1.
    pub threshold: f32,
    /// Oversharpening limit, 0..1; below 1 the result is held near the local min/max.
    pub limit: f32,
    /// Strength for pixels brighter than their surroundings.
    pub highlight: f32,
    /// Strength for pixels darker than their surroundings.
    pub shadow: f32,
    /// Dark limit; pixels whose blur is below `1 − dark_limit` are treated as dark.
    pub dark_limit: f32,
    /// Dark mode: brighten dark pixels by their blur ratio instead of leaving them.
    pub dark_mode: bool,
}

impl Default for Sharpen {
    fn default() -> Self {
        Self {
            radius: 1.0,
            power: 1.0,
            threshold: 0.0,
            limit: 0.2,
            highlight: 0.5,
            shadow: 0.5,
            dark_limit: 1.0,
            dark_mode: false,
        }
    }
}

/// `(int)(x + 0.5)` (USM spec §3 notes).
#[inline]
fn rnd(x: f32) -> i32 {
    (x + 0.5) as i32
}

impl Sharpen {
    /// Preview scaling (USM spec §5): `s` = preview size / full size.
    pub fn scaled_for_preview(&self, s: f32) -> Self {
        let mut o = self.clone();
        o.radius = (self.radius * s).clamp(0.1, 23.0);
        o.power = self.power / ((2.0 / s + 1.0) / 3.0).powf(0.7);
        o
    }

    /// Apply to an RGB or grey image (USM spec §2–§3).
    pub fn apply(&self, img: &Image16) -> Image16 {
        if self.power == 0.0 && !self.dark_mode {
            return img.clone();
        }
        self.apply_usm(img)
    }

    fn apply_usm(&self, img: &Image16) -> Image16 {
        let (w, h) = (img.width() as usize, img.height() as usize);
        let ch = img.channels() as usize;
        let s = 65535f32;
        let g = grey(img);
        let u = blur(&g, w, h, &usm_kernel(self.radius));
        let mm = (self.limit < 1.0).then(|| min_max(&g, w, h, usm_window(self.radius)));
        let (dmin, dmax) = if self.threshold > 0.0 {
            let mut lo = u16::MAX;
            let mut hi = 0u16;
            for (a, b) in u.iter().zip(&g) {
                let d = a.abs_diff(*b);
                lo = lo.min(d);
                hi = hi.max(d);
            }
            (f32::from(lo), f32::from(hi))
        } else {
            (0.0, 0.0)
        };
        let tlim = self.threshold * (dmax - dmin);
        let dark = rnd((1.0 - self.dark_limit) * s);
        let a = self.power / 5.0 * self.limit;

        let mut out = img.clone();
        out.data_mut()
            .par_chunks_mut(w * ch)
            .enumerate()
            .for_each(|(y, row)| {
                for x in 0..w {
                    let i = y * w + x;
                    let (gv, uv) = (i32::from(g[i]), i32::from(u[i]));
                    let d = uv - gv;
                    let px = &mut row[x * ch..x * ch + ch];
                    if (d.abs() as f32) <= tlim {
                        continue;
                    }
                    if uv < dark {
                        if self.dark_mode {
                            if gv != 0 {
                                let f = (uv as f32 / gv as f32 + 1.0) * 0.5;
                                for c in px.iter_mut() {
                                    *c = rnd(f32::from(*c) * f).clamp(0, 65535) as u16;
                                }
                            } else {
                                px.fill(65535);
                            }
                        }
                        continue;
                    }
                    let k = if d < 0 { self.highlight } else { self.shadow };
                    let mut delta = rnd(rnd(d as f32 * k) as f32 * self.power);
                    if let Some((mn, mx)) = &mm {
                        let upper = rnd(f32::from(mx[i]) * (1.0 - a) + a * s);
                        let lower = rnd(f32::from(mn[i]) * (1.0 - a));
                        if gv - delta > upper {
                            delta = gv - upper;
                        } else if gv - delta < lower {
                            delta = gv - lower;
                        }
                    }
                    for c in px.iter_mut() {
                        *c = (i32::from(*c) - delta).clamp(0, 65535) as u16;
                    }
                }
            });
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn edge() -> Image16 {
        let (w, h) = (16u32, 4u32);
        let mut im = Image16::new(w, h, 3);
        for y in 0..h {
            for x in 0..w {
                let v = if x < 8 { 20000 } else { 40000 };
                im.row_mut(y)[(x * 3) as usize..(x * 3 + 3) as usize].fill(v);
            }
        }
        im
    }

    #[test]
    fn sharpening_overshoots_at_an_edge() {
        let im = edge();
        let s = Sharpen {
            limit: 1.0,
            ..Default::default()
        };
        let out = s.apply(&im);
        let at = |x: usize| out.row(1)[x * 3];
        assert!(at(7) < 20000, "dark side darkens: {}", at(7));
        assert!(at(8) > 40000, "bright side brightens: {}", at(8));
        assert_eq!(at(0), 20000);
        assert_eq!(at(15), 40000);
    }

    #[test]
    fn limit_restrains_overshoot() {
        let im = edge();
        let free = Sharpen {
            limit: 1.0,
            power: 3.0,
            ..Default::default()
        }
        .apply(&im);
        let held = Sharpen {
            limit: 0.0,
            power: 3.0,
            ..Default::default()
        }
        .apply(&im);
        // with limit 0 the result stays inside the local min/max
        assert!(held.row(1)[8 * 3] <= 40000 && held.row(1)[7 * 3] >= 20000);
        assert!(free.row(1)[8 * 3] > held.row(1)[8 * 3]);
    }

    #[test]
    fn zero_power_is_identity() {
        let im = edge();
        let s = Sharpen {
            power: 0.0,
            ..Default::default()
        };
        assert_eq!(s.apply(&im), im);
    }
}
