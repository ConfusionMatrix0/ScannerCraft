//! User settings and derived parameters (dust spec §2, §3).

/// The kind of film being cleaned. Changes several thresholds (§3).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum FilmMode {
    /// Color slide (positive).
    Slide,
    /// Color negative.
    #[default]
    Negative,
    /// Kodachrome (dyes absorb IR). Per-frame IR regression and local tolerance scaling
    /// are applied before detection (dust spec §2a, Q2).
    Kodachrome,
}

/// What happens to pixels classed as "inpaint" (§2, correction method).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Repair {
    /// Gain correction plus onion-peel inpainting (method 2, the reference).
    #[default]
    Inpaint,
    /// Gain correction only.
    GainOnly,
    /// Diagnostic preview: leave the image uncorrected and highlight detected defects in red.
    Mark,
}

/// User-facing settings.
#[derive(Debug, Clone, PartialEq)]
pub struct Settings {
    /// Detection strength `s`, 1..=20.
    pub strength: u8,
    /// Defect size `z`, 1..=10.
    pub size: u8,
    /// Mask extension `e` (disc dilation radius in px), ≥ 0.
    pub extension: u32,
    pub repair: Repair,
    pub mode: FilmMode,
    /// Scan resolution in pixels per inch.
    pub dpi: u32,
    /// Registration search range ±N px (spec Q4: default unknown; 4 is assumed [I]).
    pub search: i32,
    /// Manual IR offset `(dx, dy)`; skips automatic registration.
    pub offset: Option<(i32, i32)>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            strength: 10,
            size: 5,
            extension: 1,
            repair: Repair::Inpaint,
            mode: FilmMode::Negative,
            dpi: 2400,
            search: 4,
            offset: None,
        }
    }
}

/// Bit depth of the data the constants refer to. Everything here is 16-bit.
pub const BITS: u32 = 16;

const SIZE_FACTOR: [f64; 10] = [0.5, 0.7, 0.85, 0.925, 1.0, 1.075, 1.15, 1.3, 1.5, 1.75];

/// Derived parameters (§3).
#[derive(Debug, Clone, PartialEq)]
pub struct Params {
    pub s: u8,
    /// IR at or below this is opaque.
    pub min_ir: u16,
    /// Detection tolerance, 8-bit scale.
    pub t: u32,
    /// Cap on the strong-defect level.
    pub l: u32,
    /// Defect radius in px (also the Gaussian σ).
    pub r: f64,
    /// Window half-size.
    pub w: i32,
    pub flat_var: f64,
    pub min_sigma_g: f64,
    pub max_gain: f64,
    /// Detection tolerance in 16-bit IR units (§4).
    pub tol: u32,
    pub inpaint_r: i32,
    pub mode: FilmMode,
}

fn base(dpi: u32) -> f64 {
    match dpi {
        0..=500 => 1.0,
        501..=1000 => 2.0,
        1001..=2000 => 3.4,
        2001..=4000 => 5.0,
        4001..=10000 => 10.0,
        _ => 15.0,
    }
}

/// Linear interpolation through `(x, y)` points sorted by x.
fn piecewise(x: f64, pts: &[(f64, f64)]) -> f64 {
    for w in pts.windows(2) {
        let ((x0, y0), (x1, y1)) = (w[0], w[1]);
        if x <= x1 {
            return y0 + (y1 - y0) * (x - x0) / (x1 - x0);
        }
    }
    pts[pts.len() - 1].1
}

impl Params {
    pub fn derive(set: &Settings) -> Self {
        let s = set.strength.clamp(1, 20);
        let z = set.size.clamp(1, 10);
        let sf = f64::from(s);
        let kodachrome = set.mode == FilmMode::Kodachrome;

        let t_raw = 38.25 - 1.75 * (sf - 1.0);
        let t = t_raw.round() as u32;
        let l = (t_raw + 2.0).floor() as u32;

        let mut r = base(set.dpi) * SIZE_FACTOR[usize::from(z - 1)];
        if kodachrome && set.dpi <= 4000 {
            r *= 0.875;
        }
        let w = (2.0 * r).round() as i32;

        let b = match (kodachrome, s) {
            (false, 19) => 12.5,
            (false, 20) => 17.5,
            _ => 10.0,
        };
        let v = ((b - 2.01) / 17.0) * (f64::from(s.min(18)) - 1.0) + 2.01;
        let scale = f64::from(1u32 << (BITS - 8));
        let flat_var = if set.mode == FilmMode::Negative {
            (2.0 * v).powi(2) * scale
        } else {
            v * v * scale
        };

        let max_gain = if kodachrome {
            piecewise(sf, &[(1.0, 1.75), (16.0, 1.5), (20.0, 1.4)])
        } else {
            piecewise(sf, &[(1.0, 1.75), (12.0, 1.25), (20.0, 1.05)])
        };
        let d = if kodachrome { 1.0 } else { 2.5 };

        Self {
            s,
            min_ir: (80u32 << (BITS - 8)) as u16,
            t,
            l,
            r,
            w,
            flat_var,
            min_sigma_g: if set.mode == FilmMode::Negative {
                3.0
            } else {
                6.0
            },
            max_gain,
            tol: (f64::from(t) * 256.0 / d) as u32,
            inpaint_r: 3,
            mode: set.mode,
        }
    }

    /// Spatial weights `w_s[i] = exp(−i²/(2r²))`, i = 0..=W (§3.2).
    pub fn spatial_weights(&self) -> Vec<f64> {
        (0..=self.w)
            .map(|i| (-f64::from(i * i) / (2.0 * self.r * self.r)).exp())
            .collect()
    }

    /// Level weights `w_l[l]`, l = 0..=255 (§3.2).
    pub fn level_weights(&self) -> [f64; 256] {
        let mut out = [0.0; 256];
        for (l, o) in out.iter_mut().enumerate() {
            let l = l as u32;
            *o = if l < self.t {
                1.0
            } else if l <= self.l {
                let d = f64::from(l - self.t);
                (-d * d / 2.0).exp()
            } else {
                0.0
            };
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spec_example_2400dpi_size5() {
        let p = Params::derive(&Settings {
            dpi: 2400,
            size: 5,
            ..Settings::default()
        });
        assert_eq!(p.r, 5.0);
        assert_eq!(p.w, 10);
        assert_eq!(p.min_ir, 20480);
    }

    #[test]
    fn tolerance_and_level_cap() {
        let p1 = Params::derive(&Settings {
            strength: 1,
            ..Settings::default()
        });
        assert_eq!((p1.t, p1.l), (38, 40));
        let p20 = Params::derive(&Settings {
            strength: 20,
            ..Settings::default()
        });
        assert_eq!(p20.t, 5);
        // s = 10: T = round(22.5) = 23 (half away from zero) [I]; tol = 23·256/2.5
        let p10 = Params::derive(&Settings::default());
        assert_eq!(p10.t, 23);
        assert_eq!(p10.tol, 2355);
    }

    #[test]
    fn max_gain_breakpoints() {
        let g = |s| {
            Params::derive(&Settings {
                strength: s,
                ..Settings::default()
            })
            .max_gain
        };
        assert!((g(1) - 1.75).abs() < 1e-12);
        assert!((g(12) - 1.25).abs() < 1e-12);
        assert!((g(20) - 1.05).abs() < 1e-12);
    }

    #[test]
    fn level_weights_shape() {
        let p = Params::derive(&Settings::default());
        let w = p.level_weights();
        assert_eq!(w[0], 1.0);
        assert_eq!(w[p.t as usize], 1.0);
        assert!(w[p.l as usize] > 0.0);
        assert_eq!(w[p.l as usize + 1], 0.0);
    }
}
