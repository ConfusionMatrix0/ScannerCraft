//! Custom film profiles made from another profile (negative spec §4.2 "Custom profiles").

use super::{Curve, MONOCHROME_RANGE, Profile, STANDARD_RANGE};

/// Points a curve needs before an adjustment can bend it; shorter ones (the straight line of
/// the Linear profile) are sampled at this many even steps first.
const MIN_POINTS: usize = 17;

/// The profile editor's changes to a curve, per channel.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Adjustments {
    /// 0.3..=3, 1 = no change; above 1 lightens.
    pub gamma: [f32; 3],
    /// −1..=1, 0 = no change.
    pub contrast: [f32; 3],
    /// −0.5..=0.5, 0 = no change.
    pub offset: [f32; 3],
}

impl Default for Adjustments {
    fn default() -> Self {
        Self {
            gamma: [1.0; 3],
            contrast: [0.0; 3],
            offset: [0.0; 3],
        }
    }
}

impl Adjustments {
    /// The adjusted value of `y` (0..=1) in channel `c`.
    pub fn apply(&self, c: usize, y: f64) -> f64 {
        let g = f64::from(self.gamma[c]).clamp(0.3, 3.0);
        let k = f64::from(self.contrast[c]).clamp(-1.0, 1.0);
        let o = f64::from(self.offset[c]).clamp(-0.5, 0.5);
        let mut y = y.clamp(0.0, 1.0).powf(1.0 / g);
        y += (y - 0.5) * y * (1.0 - y) * 2.0 * k;
        (y + o).clamp(0.0, 1.0)
    }
}

/// The value at `x` on straight lines between `points`, for drawing and resampling.
pub fn sample(points: &[(f64, f64)], x: f64) -> f64 {
    let (Some(&first), Some(&last)) = (points.first(), points.last()) else {
        return x;
    };
    if x <= first.0 {
        return first.1;
    }
    if x >= last.0 {
        return last.1;
    }
    let i = points.partition_point(|p| p.0 < x).max(1);
    let ((x0, y0), (x1, y1)) = (points[i - 1], points[i]);
    y0 + (x - x0) / (x1 - x0).max(1e-9) * (y1 - y0)
}

impl Profile {
    /// This profile as the starting point of a custom one. The generic profiles are fitted to
    /// the frame because of their name, which a copy does not keep, so their density range
    /// goes along as `spans`. Stock profiles already carry theirs.
    pub fn custom_base(&self) -> Self {
        let range = if self.is_generic_standard() {
            STANDARD_RANGE
        } else if self.is_generic_monochrome() {
            MONOCHROME_RANGE
        } else {
            return self.clone();
        };
        Self {
            spans: Some([-range.log10(); 3]),
            ..self.clone()
        }
    }

    /// The curves with `a` applied. The points keep their places, so a copy without changes
    /// has exactly the curves of the original; the two ends stay fixed.
    pub fn adjusted_curves(&self, a: &Adjustments) -> Vec<Curve> {
        if *a == Adjustments::default() {
            return self.curves.clone();
        }
        self.curves
            .iter()
            .map(|curve| Curve {
                channels: std::array::from_fn(|c| {
                    let own = &curve.channels[c];
                    let (Some(&(x0, _)), Some(&(x1, scale))) = (own.first(), own.last()) else {
                        return own.clone();
                    };
                    let mut points = if curve.channels.iter().all(|p| p.len() >= MIN_POINTS) {
                        own.clone()
                    } else {
                        (0..MIN_POINTS)
                            .map(|i| x0 + (x1 - x0) * i as f64 / (MIN_POINTS - 1) as f64)
                            .map(|x| (x, sample(own, x)))
                            .collect()
                    };
                    let inner = 1..points.len() - 1;
                    if scale > 0.0 {
                        for p in &mut points[inner] {
                            p.1 = a.apply(c, p.1 / scale) * scale;
                        }
                    }
                    points
                }),
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_copy_without_changes_keeps_every_point() {
        for p in [
            Profile::standard(),
            Profile::monochrome(),
            Profile::linear(),
        ] {
            assert_eq!(p.adjusted_curves(&Adjustments::default()), p.curves);
        }
    }

    #[test]
    fn adjustments_bend_the_curve_between_fixed_ends() {
        let a = Adjustments {
            gamma: [1.5, 1.0, 1.0],
            ..Default::default()
        };
        for p in [Profile::standard(), Profile::linear()] {
            let out = p.adjusted_curves(&a);
            assert_eq!(out.len(), p.curves.len());
            for (new, old) in out.iter().zip(&p.curves) {
                let n = new.channels[0].len();
                assert!(n >= MIN_POINTS && new.channels.iter().all(|c| c.len() == n));
                let (red, was) = (&new.channels[0], &old.channels[0]);
                assert_eq!((red[0], red[n - 1]), (was[0], was[was.len() - 1]));
                assert!(red[n / 2].1 > sample(was, red[n / 2].0), "red is lighter");
                let green = &new.channels[1];
                assert!((green[n / 2].1 - sample(&old.channels[1], green[n / 2].0)).abs() < 1e-9);
            }
        }
    }

    #[test]
    fn only_the_generic_profiles_get_a_density_range() {
        let s = Profile::standard().custom_base().spans.unwrap();
        assert!((s[0] - 1.8239).abs() < 1e-4);
        let m = Profile::monochrome().custom_base().spans.unwrap();
        assert!((m[0] - 1.9208).abs() < 1e-4);
        assert!(Profile::linear().custom_base().spans.is_none());
    }
}
