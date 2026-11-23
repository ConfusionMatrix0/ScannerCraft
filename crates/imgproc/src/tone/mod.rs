//! Tone stages: the Gamma filter and the Gradation filter (levels, curve, brightness,
//! contrast, midtone, three-zone colour correction, anchors), plus the automatics.
//!
//! Implements `research/tone-gamma.md` ("tone spec" below). Every stage is
//! baked into per-channel 65 536-entry tables and rendered per pixel (§0).

pub mod auto;
pub mod gradation;

use rayon::prelude::*;

use crate::Image16;

/// Table length for 16-bit data (tone spec §0).
pub const N: usize = 65536;
const L: f64 = 65535.0;

/// Gamma table (tone spec §1.2): `(int)(L·(i/L)^(Gin/Gout) + 0.5)` in double precision.
/// `None` when `|1 − Gin/Gout| ≤ 1e-4` (identity).
pub fn gamma_table(gamma_in: f64, gamma_out: f64) -> Option<Vec<u16>> {
    let gin = valid_gamma(gamma_in, 1.0);
    let gout = valid_gamma(gamma_out, 2.2);
    if (1.0 - gin / gout).abs() <= 1e-4 {
        return None;
    }
    let e = gin / gout;
    Some(
        (0..N)
            .map(|i| (L * (i as f64 / L).powf(e) + 0.5) as u16)
            .collect(),
    )
}

/// Out-of-range gamma values are reset to their default (tone spec §1.1).
fn valid_gamma(g: f64, default: f64) -> f64 {
    if (0.2..=5.0).contains(&g) { g } else { default }
}

/// Apply one integer table to every sample (gamma, all channels alike).
pub fn apply_table(img: &Image16, table: &[u16]) -> Image16 {
    let mut out = img.clone();
    out.data_mut()
        .par_iter_mut()
        .for_each(|v| *v = table[*v as usize]);
    out
}

/// Render float tables (one per channel; grey images use the first) as the
/// tone renderer does: `trunc(T[v] + 0.5)` in float32, limited to 0..=65535
/// (tone spec §2.7; resolves Q5).
pub fn apply_float_tables(img: &Image16, tables: &[Vec<f32>; 3]) -> Image16 {
    let ch = img.channels() as usize;
    let mut out = img.clone();
    out.data_mut().par_chunks_mut(ch).for_each(|p| {
        for (c, v) in p.iter_mut().enumerate() {
            *v = render_level(tables[c][*v as usize]);
        }
    });
    out
}

#[inline]
fn render_level(t: f32) -> u16 {
    ((t + 0.5) as i32).clamp(0, 65535) as u16
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gamma_identity_and_shape() {
        assert!(gamma_table(2.2, 2.2).is_none());
        let t = gamma_table(1.0, 2.2).unwrap();
        assert_eq!(t[0], 0);
        assert_eq!(t[65535], 65535);
        // linear mid-grey brightens: 0.5^(1/2.2) ≈ 0.7297
        assert_eq!(
            t[32768],
            (65535.0 * (32768.0f64 / 65535.0).powf(1.0 / 2.2) + 0.5) as u16
        );
        assert!(t.windows(2).all(|w| w[0] <= w[1]));
        // out-of-range input gamma falls back to 1.0
        assert_eq!(gamma_table(9.0, 2.2).unwrap(), t);
    }

    #[test]
    fn float_render_rounds_half_up() {
        assert_eq!(render_level(10.49), 10);
        assert_eq!(render_level(10.5), 11);
        assert_eq!(render_level(65535.4), 65535);
        assert_eq!(render_level(70000.0), 65535);
        assert_eq!(render_level(-3.0), 0);
    }
}
