//! Classic grain reduction: a thresholded pull of each pixel's luminance towards a small
//! blur (`research/grain-reduction.md`, "grain spec", legacy variant §1–§4).

use rayon::prelude::*;

use crate::Image16;
use crate::local::{blur, grain_kernel, grey};

/// Settings and defaults (grain spec §2).
#[derive(Debug, Clone, PartialEq)]
pub struct GrainReduction {
    /// Strength 0..1; the filter is off at 0. The per-pixel gain is 16·p/3, so p ≈ 0.19
    /// moves grain exactly onto the blur and larger values overshoot (grain spec §4).
    pub power: f32,
    /// Grain amplitude limit; render value `clamp(t/10, 0, 0.01)` of full scale.
    pub threshold: f32,
    /// Only pixels whose blur is at or below this fraction of full scale change.
    pub tone_limit: f32,
    /// Blur radius in pixels (no UI control; stays at 1).
    pub radius: f32,
}

impl Default for GrainReduction {
    fn default() -> Self {
        Self {
            power: 0.4,
            threshold: 0.04,
            tone_limit: 1.0,
            radius: 1.0,
        }
    }
}

impl GrainReduction {
    pub fn apply(&self, img: &Image16) -> Image16 {
        let p = self.power.clamp(0.0, 1.0);
        if p == 0.0 {
            return img.clone();
        }
        let s = 65535f32;
        let k = 16.0 * p;
        let t_lvl = ((self.threshold / 10.0).clamp(0.0, 0.01) * s + 0.5) as i32;
        let d_lvl = (self.tone_limit.clamp(0.0, 1.0) * s + 0.5) as i32;
        let (w, h) = (img.width() as usize, img.height() as usize);
        let ch = img.channels() as usize;
        let g = grey(img);
        let u = blur(&g, w, h, &grain_kernel(self.radius));
        let mut out = img.clone();
        out.data_mut()
            .par_chunks_mut(ch)
            .enumerate()
            .for_each(|(i, px)| {
                let d = i32::from(u[i]) - i32::from(g[i]);
                if d.abs() <= t_lvl && i32::from(u[i]) <= d_lvl {
                    let delta = (d as f32 * k / 3.0) as i32; // truncates toward zero
                    for c in px.iter_mut() {
                        *c = (i32::from(*c) + delta).clamp(0, 65535) as u16;
                    }
                }
            });
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn small_noise_is_pulled_to_the_blur() {
        let (w, h) = (8u32, 8u32);
        let mut im = Image16::new(w, h, 3);
        for (i, v) in im.data_mut().chunks_mut(3).enumerate() {
            v.fill(if i % 2 == 0 { 30100 } else { 29900 });
        }
        let g = GrainReduction {
            power: 3.0 / 16.0,
            ..Default::default()
        };
        let out = g.apply(&im);
        let spread = |im: &Image16| {
            let r = im.row(4);
            (1..7).map(|x| r[x * 3]).max().unwrap() - (1..7).map(|x| r[x * 3]).min().unwrap()
        };
        assert!(
            spread(&out) < spread(&im) * 7 / 10,
            "{} vs {}",
            spread(&out),
            spread(&im)
        );
    }

    #[test]
    fn edges_beyond_threshold_are_kept() {
        let mut im = Image16::new(8, 1, 1);
        im.data_mut()[4..].fill(50000);
        let out = GrainReduction::default().apply(&im);
        assert_eq!(out, im);
    }
}
