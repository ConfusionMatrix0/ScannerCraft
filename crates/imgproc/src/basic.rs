//! Basic tone adjustments: Exposure, Contrast, Highlights, Shadows, Whites and Blacks
//! (our addition, `research/color-adjust.md` §"Basic tone (our addition)").
//! In the app this set replaces the midtone, contrast and saturation settings; it follows the common photo editors' basic panel.
//!
//! Works on 16-bit RGB (or grey) in the output encoding that gradation leaves, treated
//! as gamma 2.2 for the light-linear steps [I: the working space's real transfer curve is
//! not used]. All six controls at 0 leave the image unchanged; the app then skips the
//! stage.
//!
//! Per pixel, in this order:
//! 1. **Exposure** `e` (EV, −5..+5): linear light × 2^e, per channel.
//! 2. **Highlights** `h` and **Shadows** `s` (−100..+100): a *local* gain in linear light,
//!    the same for R, G and B so color is kept. The weight comes from the neighbourhood
//!    brightness L = 0.6 · blur(Y) + 0.4 · Y, where Y is the encoded luma (Rec. 709
//!    weights) and blur is a three-pass box blur with radius 2 % of the shorter image side
//!    (at least 2 px), so a preview and a full-size scan behave alike:
//!    gain (EV) = 1.5 · (s/100 · (1 − L)³ + h/100 · L³).
//!    A positive Shadows lifts dark regions while keeping their local contrast; a negative
//!    Highlights brings bright regions down. Mixing in the pixel's own Y limits halos at
//!    strong edges.
//! 3. **Whites** `w`, **Blacks** `b` and **Contrast** `c` (−100..+100): one global curve on
//!    each encoded channel, x in 0..1:
//!    - blacks: x + 0.15 · b/100 · (1 − x)³ (moves the dark end; negative crushes);
//!    - whites: x + 0.15 · w/100 · x³ (moves the bright end; positive clips sooner);
//!    - contrast: x − 0.15 · c/100 · sin(2πx), an S-curve about mid-grey that stays
//!      monotonic for |c| ≤ 100.
//!
//!    Applied blacks, then whites, then contrast; the result is clamped to 0..1.
//!
//! Rounding: values are computed in f32 and rounded to nearest 16-bit.

use crate::Image16;

/// The six basic tone controls.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct BasicTone {
    /// EV, −5..+5.
    pub exposure: f32,
    /// −100..+100 each.
    pub contrast: f32,
    pub highlights: f32,
    pub shadows: f32,
    pub whites: f32,
    pub blacks: f32,
}

const GAMMA: f32 = 2.2;
/// Largest local gain of Shadows / Highlights at ±100, in EV.
const LOCAL_EV: f32 = 1.5;
/// Blur radius for the neighbourhood brightness, as a fraction of the shorter side.
const RADIUS_FRAC: f32 = 0.02;

impl BasicTone {
    /// True when every control is 0 (the stage does nothing).
    pub fn is_identity(&self) -> bool {
        *self == Self::default()
    }

    /// The global curve (Whites, Blacks, Contrast) at x in 0..1.
    pub fn curve(&self, x: f32) -> f32 {
        let (b, w, c) = (
            self.blacks / 100.0,
            self.whites / 100.0,
            self.contrast / 100.0,
        );
        let mut y = x + 0.15 * b * (1.0 - x).powi(3);
        y += 0.15 * w * y.clamp(0.0, 1.0).powi(3);
        let y = y.clamp(0.0, 1.0);
        (y - 0.15 * c * (2.0 * std::f32::consts::PI * y).sin()).clamp(0.0, 1.0)
    }

    pub fn apply(&self, img: &Image16) -> Image16 {
        if self.is_identity() {
            return img.clone();
        }
        let (w, h) = (img.width() as usize, img.height() as usize);
        let ch = img.channels() as usize;
        let src = img.data();

        // encoded → linear, with exposure folded in
        let gain = 2f32.powf(self.exposure.clamp(-5.0, 5.0));
        let to_lin: Vec<f32> = (0..=u16::MAX)
            .map(|v| (f32::from(v) / 65535.0).powf(GAMMA) * gain)
            .collect();
        // global curve on the encoded value, sampled finely
        const N: usize = 4096;
        let curve: Vec<f32> = (0..=N).map(|i| self.curve(i as f32 / N as f32)).collect();
        let curve_at = |x: f32| {
            let t = x.clamp(0.0, 1.0) * N as f32;
            let i = (t as usize).min(N - 1);
            let f = t - i as f32;
            curve[i] + (curve[i + 1] - curve[i]) * f
        };

        // neighbourhood brightness for Shadows / Highlights
        let local = self.shadows != 0.0 || self.highlights != 0.0;
        let base = if local {
            let y: Vec<f32> = src
                .chunks_exact(ch)
                .map(|p| {
                    if ch >= 3 {
                        (0.2126 * f32::from(p[0])
                            + 0.7152 * f32::from(p[1])
                            + 0.0722 * f32::from(p[2]))
                            / 65535.0
                    } else {
                        f32::from(p[0]) / 65535.0
                    }
                })
                .collect();
            let r = ((w.min(h) as f32 * RADIUS_FRAC).round() as usize).max(2);
            let blurred = box_blur3(&y, w, h, r);
            Some((y, blurred))
        } else {
            None
        };
        let (s, hl) = (self.shadows / 100.0, self.highlights / 100.0);

        let mut out = Vec::with_capacity(src.len());
        for (i, p) in src.chunks_exact(ch).enumerate() {
            let local_gain = match &base {
                Some((y, b)) => {
                    let l = (0.6 * b[i] + 0.4 * y[i]).clamp(0.0, 1.0);
                    let ev = LOCAL_EV * (s * (1.0 - l).powi(3) + hl * l.powi(3));
                    2f32.powf(ev)
                }
                None => 1.0,
            };
            for &v in p {
                let lin = to_lin[v as usize] * local_gain;
                let enc = lin.clamp(0.0, 1.0).powf(1.0 / GAMMA);
                let y = curve_at(enc);
                out.push((y * 65535.0).round() as u16);
            }
        }
        Image16::from_vec(img.width(), img.height(), img.channels(), out).expect("same size")
    }
}

/// Three passes of a box blur of radius `r` (close to a Gaussian), edges clamped.
fn box_blur3(src: &[f32], w: usize, h: usize, r: usize) -> Vec<f32> {
    let mut a = src.to_vec();
    let mut b = vec![0f32; a.len()];
    for _ in 0..3 {
        box_h(&a, &mut b, w, h, r);
        box_v(&b, &mut a, w, h, r);
    }
    a
}

fn box_h(src: &[f32], dst: &mut [f32], w: usize, h: usize, r: usize) {
    if w == 0 || h == 0 {
        return;
    }
    let n = (2 * r + 1) as f32;
    for y in 0..h {
        let row = &src[y * w..(y + 1) * w];
        let at = |i: isize| row[i.clamp(0, w as isize - 1) as usize];
        let mut sum: f32 = (-(r as isize)..=r as isize).map(at).sum();
        for x in 0..w {
            dst[y * w + x] = sum / n;
            sum += at(x as isize + r as isize + 1) - at(x as isize - r as isize);
        }
    }
}

fn box_v(src: &[f32], dst: &mut [f32], w: usize, h: usize, r: usize) {
    if w == 0 || h == 0 {
        return;
    }
    let n = (2 * r + 1) as f32;
    for x in 0..w {
        let at = |i: isize| src[i.clamp(0, h as isize - 1) as usize * w + x];
        let mut sum: f32 = (-(r as isize)..=r as isize).map(at).sum();
        for y in 0..h {
            dst[y * w + x] = sum / n;
            sum += at(y as isize + r as isize + 1) - at(y as isize - r as isize);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ramp(w: u32, h: u32) -> Image16 {
        let mut d = Vec::new();
        for _y in 0..h {
            for x in 0..w {
                let v = (u32::from(u16::MAX) * x / (w - 1)) as u16;
                d.extend([v, v, v]);
            }
        }
        Image16::from_vec(w, h, 3, d).unwrap()
    }

    #[test]
    fn all_zero_is_identity() {
        let im = ramp(64, 8);
        assert!(BasicTone::default().is_identity());
        assert_eq!(BasicTone::default().apply(&im), im);
    }

    #[test]
    fn curve_is_monotonic_and_fixed_at_the_ends_for_contrast() {
        for c in [-100.0, -50.0, 50.0, 100.0] {
            let t = BasicTone {
                contrast: c,
                ..Default::default()
            };
            assert_eq!(t.curve(0.0), 0.0);
            assert!((t.curve(1.0) - 1.0).abs() < 1e-5);
            assert!((t.curve(0.5) - 0.5).abs() < 1e-5);
            let mut prev = -1.0;
            for i in 0..=1000 {
                let y = t.curve(i as f32 / 1000.0);
                assert!(y >= prev - 1e-6, "c {c} at {i}");
                prev = y;
            }
        }
        // positive contrast darkens the quarter tone and brightens the three-quarter tone
        let t = BasicTone {
            contrast: 50.0,
            ..Default::default()
        };
        assert!(t.curve(0.25) < 0.25 && t.curve(0.75) > 0.75);
    }

    #[test]
    fn exposure_one_stop_doubles_linear_light() {
        let im = Image16::from_vec(1, 1, 3, vec![20000, 20000, 20000]).unwrap();
        let out = BasicTone {
            exposure: 1.0,
            ..Default::default()
        }
        .apply(&im);
        let lin = |v: u16| (f32::from(v) / 65535.0).powf(2.2);
        let r = lin(out.data()[0]) / lin(20000);
        assert!((r - 2.0).abs() < 0.01, "{r}");
    }

    #[test]
    fn shadows_lift_dark_areas_more_than_bright_and_keep_color() {
        // left half dark, right half bright, colored
        let (w, h) = (80u32, 20u32);
        let mut d = Vec::new();
        for _y in 0..h {
            for x in 0..w {
                d.extend(if x < w / 2 {
                    [6000u16, 4000, 2000]
                } else {
                    [50000, 45000, 40000]
                });
            }
        }
        let im = Image16::from_vec(w, h, 3, d).unwrap();
        let out = BasicTone {
            shadows: 100.0,
            ..Default::default()
        }
        .apply(&im);
        let px = |img: &Image16, x: u32| {
            let o = ((10 * w + x) * 3) as usize;
            [img.data()[o], img.data()[o + 1], img.data()[o + 2]]
        };
        let (d0, d1) = (px(&im, 5), px(&out, 5));
        let (b0, b1) = (px(&im, 75), px(&out, 75));
        let lift = |a: [u16; 3], b: [u16; 3]| f32::from(b[1]) / f32::from(a[1]);
        assert!(lift(d0, d1) > 1.3, "dark lifted {}", lift(d0, d1));
        assert!(
            lift(b0, b1) < 1.05,
            "bright almost unchanged {}",
            lift(b0, b1)
        );
        // color kept: the R/B ratio in linear light is unchanged
        let lin = |v: u16| (f32::from(v) / 65535.0).powf(2.2);
        let ratio = |p: [u16; 3]| lin(p[0]) / lin(p[2]);
        assert!((ratio(d1) / ratio(d0) - 1.0).abs() < 0.02);
    }

    #[test]
    fn negative_highlights_darken_bright_areas() {
        let im = Image16::from_vec(4, 4, 3, vec![60000; 48]).unwrap();
        let out = BasicTone {
            highlights: -100.0,
            ..Default::default()
        }
        .apply(&im);
        assert!(out.data()[0] < 50000, "{}", out.data()[0]);
    }

    #[test]
    fn blacks_and_whites_move_the_ends() {
        let t = BasicTone {
            blacks: 100.0,
            ..Default::default()
        };
        assert!(t.curve(0.0) > 0.1);
        let t = BasicTone {
            whites: -100.0,
            ..Default::default()
        };
        assert!(t.curve(1.0) < 0.9);
    }
}
