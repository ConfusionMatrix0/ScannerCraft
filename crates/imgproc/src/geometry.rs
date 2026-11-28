//! Scaling and rotation (`research/scale-rotate.md`, "geometry spec").
//!
//! Scaling is a separable two-pass filtered resampler with 13 textbook kernels (§1).
//! Rotation dispatches exact quarter turns and flips losslessly and renders other angles
//! with a 1/16-pixel fixed-point bilinear renderer, or with a higher-quality
//! true-16-bit bicubic renderer (§2).

use rayon::prelude::*;

use crate::Image16;

/// Interpolation kernels by index (geometry spec §1.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kernel {
    Nearest = 0,
    Triangle = 1,
    Bell = 2,
    BSpline = 3,
    Lanczos3 = 4,
    Hermite = 5,
    Hamming = 6,
    Hanning = 7,
    Gaussian = 8,
    BlackmanSinc = 9,
    BlackmanBessel = 10,
    CatmullRom = 11,
    Mitchell = 12,
}

impl Kernel {
    /// By index; out of range gives Bell.
    pub fn from_index(i: u8) -> Self {
        use Kernel::*;
        [
            Nearest,
            Triangle,
            Bell,
            BSpline,
            Lanczos3,
            Hermite,
            Hamming,
            Hanning,
            Gaussian,
            BlackmanSinc,
            BlackmanBessel,
            CatmullRom,
            Mitchell,
        ]
        .get(i as usize)
        .copied()
        .unwrap_or(Bell)
    }

    /// Support radius in source pixels at scale 1 (§1.2).
    pub fn support(self) -> f64 {
        use Kernel::*;
        match self {
            Nearest => 0.5,
            Triangle | Hermite | Hamming | Hanning | Gaussian => 1.0,
            Bell => 1.5,
            BSpline | CatmullRom | Mitchell => 2.0,
            Lanczos3 | BlackmanSinc => 3.0,
            BlackmanBessel => 3.2383,
        }
    }

    /// Kernel value at offset `t` (standard published definitions [I: geometry Q1]).
    pub fn eval(self, t: f64) -> f64 {
        use Kernel::*;
        use std::f64::consts::PI;
        let a = t.abs();
        let s = self.support();
        if a >= s && self != Nearest {
            return 0.0;
        }
        match self {
            Nearest => {
                if (-0.5..0.5).contains(&t) {
                    1.0
                } else {
                    0.0
                }
            }
            Triangle => 1.0 - a,
            Bell => {
                if a < 0.5 {
                    0.75 - a * a
                } else {
                    0.5 * (a - 1.5) * (a - 1.5)
                }
            }
            BSpline => {
                if a < 1.0 {
                    0.5 * a * a * a - a * a + 2.0 / 3.0
                } else {
                    (2.0 - a).powi(3) / 6.0
                }
            }
            Lanczos3 => sinc(a) * sinc(a / 3.0),
            Hermite => (2.0 * a - 3.0) * a * a + 1.0,
            Hamming => sinc(a) * (0.54 + 0.46 * (PI * a).cos()),
            Hanning => sinc(a) * (0.5 + 0.5 * (PI * a).cos()),
            Gaussian => (-2.0 * a * a).exp(),
            BlackmanSinc => sinc(a) * blackman(a / s),
            BlackmanBessel => jinc(a) * blackman(a / s),
            CatmullRom => cubic(a, 0.0, 0.5),
            Mitchell => cubic(a, 1.0 / 3.0, 1.0 / 3.0),
        }
    }
}

fn sinc(x: f64) -> f64 {
    if x == 0.0 {
        1.0
    } else {
        let p = std::f64::consts::PI * x;
        p.sin() / p
    }
}

/// Blackman window over x in [0, 1] (0 at the centre).
fn blackman(x: f64) -> f64 {
    use std::f64::consts::PI;
    0.42 + 0.5 * (PI * x).cos() + 0.08 * (2.0 * PI * x).cos()
}

/// `2·J1(πx)/(πx)`, normalised to 1 at 0.
fn jinc(x: f64) -> f64 {
    if x == 0.0 {
        1.0
    } else {
        let p = std::f64::consts::PI * x;
        2.0 * bessel_j1(p) / p
    }
}

/// Bessel function of the first kind, order 1 (polynomial approximations from
/// Abramowitz & Stegun 9.4.4 and 9.4.6).
fn bessel_j1(x: f64) -> f64 {
    let ax = x.abs();
    if ax <= 3.0 {
        let y = (x / 3.0) * (x / 3.0);
        x * (0.5
            + y * (-0.562_499_85
                + y * (0.210_935_73
                    + y * (-0.039_542_89
                        + y * (0.004_433_19 + y * (-0.000_317_61 + y * 0.000_011_09))))))
    } else {
        let y = 3.0 / ax;
        let f = 0.797_884_56
            + y * (0.000_001_56
                + y * (0.016_596_67
                    + y * (0.000_171_05
                        + y * (-0.002_495_11 + y * (0.001_136_53 - y * 0.000_200_33)))));
        let th = ax - 2.356_194_49
            + y * (0.124_996_12
                + y * (0.000_056_5
                    + y * (-0.006_378_79
                        + y * (0.000_743_48 + y * (0.000_798_24 - y * 0.000_291_66)))));
        let v = f * th.cos() / ax.sqrt();
        if x < 0.0 { -v } else { v }
    }
}

/// Mitchell–Netravali cubic family.
fn cubic(a: f64, b: f64, c: f64) -> f64 {
    if a < 1.0 {
        ((12.0 - 9.0 * b - 6.0 * c) * a * a * a
            + (-18.0 + 12.0 * b + 6.0 * c) * a * a
            + (6.0 - 2.0 * b))
            / 6.0
    } else {
        ((-b - 6.0 * c) * a * a * a
            + (6.0 * b + 30.0 * c) * a * a
            + (-12.0 * b - 48.0 * c) * a
            + (8.0 * b + 24.0 * c))
            / 6.0
    }
}

/// Per-output-pixel contributions: (first source index, weights).
fn weights(src: usize, dst: usize, k: Kernel) -> Vec<(usize, Vec<f32>)> {
    let scale = dst as f64 / src as f64;
    // downscaling stretches the kernel by 1/scale (§1.3 step 1)
    let (fscale, width) = if scale < 1.0 {
        (scale, k.support() / scale)
    } else {
        (1.0, k.support())
    };
    (0..dst)
        .map(|x| {
            let centre = (x as f64 + 0.5) / scale - 0.5;
            let lo = (centre - width).floor().max(0.0) as usize;
            let hi = ((centre + width).ceil() as usize).min(src - 1);
            let mut w: Vec<f64> = (lo..=hi)
                .map(|i| k.eval((i as f64 - centre) * fscale))
                .collect();
            let sum: f64 = w.iter().sum();
            if sum.abs() < 1e-12 {
                // nearest fallback when the kernel misses every sample
                let n = (centre.round().max(0.0) as usize).min(src - 1);
                return (n, vec![1.0]);
            }
            for v in &mut w {
                *v /= sum;
            }
            (lo, w.into_iter().map(|v| v as f32).collect())
        })
        .collect()
}

/// Resample to `w × h` (geometry spec §1.3): horizontal pass into float32, then vertical,
/// rounded to nearest and clamped at the end. Same size → copy.
pub fn scale(img: &Image16, w: u32, h: u32, k: Kernel) -> Image16 {
    if (w, h) == (img.width(), img.height())
        || w == 0
        || h == 0
        || img.width() == 0
        || img.height() == 0
    {
        return img.clone();
    }
    let (sw, sh) = (img.width() as usize, img.height() as usize);
    let (dw, dh) = (w as usize, h as usize);
    let ch = img.channels() as usize;
    let wx = weights(sw, dw, k);
    let wy = weights(sh, dh, k);
    let mut tmp = vec![0f32; dw * sh * ch];
    tmp.par_chunks_mut(dw * ch)
        .enumerate()
        .for_each(|(y, row)| {
            let s = img.row(y as u32);
            for (x, (lo, ws)) in wx.iter().enumerate() {
                for c in 0..ch {
                    let mut acc = 0f32;
                    for (j, wv) in ws.iter().enumerate() {
                        acc += wv * f32::from(s[(lo + j) * ch + c]);
                    }
                    row[x * ch + c] = acc;
                }
            }
        });
    let mut out = Image16::new(w, h, ch as u8);
    out.data_mut()
        .par_chunks_mut(dw * ch)
        .enumerate()
        .for_each(|(y, row)| {
            let (lo, ws) = &wy[y];
            for (i, o) in row.iter_mut().enumerate() {
                let mut acc = 0f32;
                for (j, wv) in ws.iter().enumerate() {
                    acc += wv * tmp[(lo + j) * dw * ch + i];
                }
                *o = acc.round().clamp(0.0, 65535.0) as u16;
            }
        });
    out
}

/// Rotate 90° clockwise (lossless).
pub fn rotate_cw(img: &Image16) -> Image16 {
    let (w, h) = (img.width() as usize, img.height() as usize);
    let ch = img.channels() as usize;
    let mut out = Image16::new(h as u32, w as u32, ch as u8);
    let src = img.data();
    out.data_mut()
        .par_chunks_mut(h * ch)
        .enumerate()
        .for_each(|(y, row)| {
            // output (x, y) ← input (y, h − 1 − x)
            for x in 0..h {
                let si = ((h - 1 - x) * w + y) * ch;
                row[x * ch..x * ch + ch].copy_from_slice(&src[si..si + ch]);
            }
        });
    out
}

/// Rotate 90° counter-clockwise (lossless).
pub fn rotate_ccw(img: &Image16) -> Image16 {
    let (w, h) = (img.width() as usize, img.height() as usize);
    let ch = img.channels() as usize;
    let mut out = Image16::new(h as u32, w as u32, ch as u8);
    let src = img.data();
    out.data_mut()
        .par_chunks_mut(h * ch)
        .enumerate()
        .for_each(|(y, row)| {
            // output (x, y) ← input (w − 1 − y, x)
            for x in 0..h {
                let si = (x * w + (w - 1 - y)) * ch;
                row[x * ch..x * ch + ch].copy_from_slice(&src[si..si + ch]);
            }
        });
    out
}

pub fn flip_h(img: &Image16) -> Image16 {
    let ch = img.channels() as usize;
    let mut out = img.clone();
    let w = img.width() as usize;
    out.data_mut().par_chunks_mut(w * ch).for_each(|row| {
        for x in 0..w / 2 {
            for c in 0..ch {
                row.swap(x * ch + c, (w - 1 - x) * ch + c);
            }
        }
    });
    out
}

pub fn flip_v(img: &Image16) -> Image16 {
    let mut out = img.clone();
    let h = img.height();
    for y in 0..h {
        out.row_mut(y).copy_from_slice(img.row(h - 1 - y));
    }
    out
}

/// How fine angles are rendered.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum FineMode {
    /// The fixed-point bilinear renderer, with separate
    /// high/low byte interpolation (geometry spec §2.2).
    #[default]
    Compatible,
    /// True 16-bit Catmull-Rom (our addition; geometry spec §2.2 recommendation).
    Quality,
}

/// Rotation settings (geometry spec §2.1).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Rotation {
    /// Quarter turns −3..3; positive = clockwise [I: geometry Q4].
    pub quarter_turns: i8,
    /// Fine angle in degrees, added to the quarter turns.
    pub fine_degrees: f64,
    pub flip_h: bool,
    pub flip_v: bool,
    pub mode: FineMode,
    /// Output size for fine angles (straightening a crooked frame: its size before
    /// rotation). `None`: the input size. Width and height swap for odd quarter turns.
    pub size: Option<(u32, u32)>,
}

impl Rotation {
    /// Dispatch (geometry spec §2.2): total angle wrapped into [0, 360); 0/90/180/270 are
    /// exact; others use the fine renderer with an output the same size as the input
    /// [I: geometry Q4]. Then the flips.
    pub fn apply(&self, img: &Image16) -> Image16 {
        if img.width() == 0 || img.height() == 0 {
            return img.clone();
        }
        let raw_a = f64::from(self.quarter_turns) * 90.0 + self.fine_degrees;
        // `rem_euclid` can round a tiny negative angle (|a| < ~3e-14) up to exactly 360.0;
        // that is a whole turn, so it maps to 0 and takes the exact copy path.
        let a = if raw_a.is_finite() {
            let w = raw_a.rem_euclid(360.0);
            if w >= 360.0 { 0.0 } else { w }
        } else {
            0.0
        };
        let (mut fh, mut fv) = (self.flip_h, self.flip_v);
        let mut out = if a == 0.0 {
            img.clone()
        } else if a == 90.0 {
            rotate_cw(img)
        } else if a == 180.0 {
            fh = !fh;
            fv = !fv;
            img.clone()
        } else if a == 270.0 {
            rotate_ccw(img)
        } else {
            {
                // positive angles turn the content clockwise, like the quarter turns; the
                // renderers' own convention is counter-clockwise
                let (mut wd, mut hd) = self.size.unwrap_or((img.width(), img.height()));
                if self.size.is_some() && ((a / 90.0).round() as i64) % 2 == 1 {
                    std::mem::swap(&mut wd, &mut hd);
                }
                match self.mode {
                    FineMode::Compatible => rotate_fixed(img, -a, wd, hd),
                    FineMode::Quality => rotate_bicubic(img, -a, wd, hd),
                }
            }
        };
        if fh {
            out = flip_h(&out);
        }
        if fv {
            out = flip_v(&out);
        }
        out
    }
}

/// Source position for destination pixel (xd, yd):
/// 1/16-pixel fixed point (geometry spec §2.2 "Mapping" and "Split").
#[inline]
fn fixed_pos(dx: i64, dy: i64, sin: f64, cos: f64) -> (i64, i64) {
    let sx = ((dx as f64 * cos) * 16.0 - (dy as f64 * sin) * 16.0 + 0.5) as i64;
    let sy = ((dx as f64 * sin) * 16.0 + (dy as f64 * cos) * 16.0 + 0.5) as i64;
    (sx, sy)
}

/// The fixed-point arbitrary-angle renderer (geometry spec §2.2), for 16-bit data.
pub fn rotate_fixed(img: &Image16, degrees: f64, wd: u32, hd: u32) -> Image16 {
    // the spec gives this truncated value of π, not full precision
    #[allow(clippy::approx_constant)]
    let th = degrees * 3.141_592_653_589_79 / 180.0;
    let (sin, cos) = (th.sin(), th.cos());
    let (ws, hs) = (img.width() as i64, img.height() as i64);
    let ch = img.channels() as usize;
    let off_x = (ws - i64::from(wd)) / 2;
    let off_y = (hs - i64::from(hd)) / 2;
    let (cx, cy) = (i64::from(wd) / 2, i64::from(hd) / 2);
    let src = img.data();
    let mut out = Image16::new(wd, hd, ch as u8);
    out.data_mut()
        .par_chunks_mut(wd as usize * ch)
        .enumerate()
        .for_each(|(yd, row)| {
            for xd in 0..wd as usize {
                let (sx, sy) = fixed_pos(xd as i64 - cx, yd as i64 - cy, sin, cos);
                let (fx, fy) = ((sx & 15) as u32, (sy & 15) as u32);
                let ix = ((sx >> 4) + cx + off_x).clamp(0, (ws - 2).max(0)) as usize;
                let iy = ((sy >> 4) + cy + off_y).clamp(0, (hs - 2).max(0)) as usize;
                let w = [
                    (16 - fx) * (16 - fy),
                    fx * (16 - fy),
                    (16 - fx) * fy,
                    fx * fy,
                ];
                let ix1 = (ix + 1).min(ws as usize - 1);
                let iy1 = (iy + 1).min(hs as usize - 1);
                let at =
                    |x: usize, y: usize, c: usize| u32::from(src[(y * ws as usize + x) * ch + c]);
                for c in 0..ch {
                    let p = [
                        at(ix, iy, c),
                        at(ix1, iy, c),
                        at(ix, iy1, c),
                        at(ix1, iy1, c),
                    ];
                    // high and low bytes interpolated separately (§2.2)
                    let hi: u32 =
                        (w.iter().zip(&p).map(|(a, b)| a * (b >> 8)).sum::<u32>() + 128) & 0xFF00;
                    let lo: u32 =
                        (w.iter().zip(&p).map(|(a, b)| a * (b & 0xFF)).sum::<u32>() + 128) >> 8;
                    row[xd * ch + c] = (hi | lo) as u16;
                }
            }
        });
    out
}

/// True 16-bit Catmull-Rom rotation about the centre; edges clamped.
pub fn rotate_bicubic(img: &Image16, degrees: f64, wd: u32, hd: u32) -> Image16 {
    let th = degrees.to_radians();
    let (sin, cos) = (th.sin(), th.cos());
    let (ws, hs) = (img.width() as i64, img.height() as i64);
    let ch = img.channels() as usize;
    let (scx, scy) = ((ws as f64 - 1.0) / 2.0, (hs as f64 - 1.0) / 2.0);
    let (dcx, dcy) = ((f64::from(wd) - 1.0) / 2.0, (f64::from(hd) - 1.0) / 2.0);
    let src = img.data();
    let mut out = Image16::new(wd, hd, ch as u8);
    out.data_mut()
        .par_chunks_mut(wd as usize * ch)
        .enumerate()
        .for_each(|(yd, row)| {
            for xd in 0..wd as usize {
                let (dx, dy) = (xd as f64 - dcx, yd as f64 - dcy);
                let sx = dx * cos - dy * sin + scx;
                let sy = dx * sin + dy * cos + scy;
                let (x0, y0) = (sx.floor() as i64, sy.floor() as i64);
                let (fx, fy) = (sx - x0 as f64, sy - y0 as f64);
                let wxs: [f64; 4] =
                    std::array::from_fn(|i| cubic((fx - (i as f64 - 1.0)).abs(), 0.0, 0.5));
                let wys: [f64; 4] =
                    std::array::from_fn(|i| cubic((fy - (i as f64 - 1.0)).abs(), 0.0, 0.5));
                for c in 0..ch {
                    let mut acc = 0.0;
                    for (j, wy) in wys.iter().enumerate() {
                        let y = (y0 + j as i64 - 1).clamp(0, hs - 1) as usize;
                        for (i, wx) in wxs.iter().enumerate() {
                            let x = (x0 + i as i64 - 1).clamp(0, ws - 1) as usize;
                            acc += wx * wy * f64::from(src[(y * ws as usize + x) * ch + c]);
                        }
                    }
                    row[xd * ch + c] = acc.round().clamp(0.0, 65535.0) as u16;
                }
            }
        });
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn numbered(w: u32, h: u32, ch: u8) -> Image16 {
        let n = (w * h * u32::from(ch)) as u16;
        Image16::from_vec(w, h, ch, (0..n).collect()).unwrap()
    }

    #[test]
    fn tiny_negative_angle_wraps_to_zero_not_360() {
        // geometry spec §2.2: the total angle is wrapped into [0, 360)
        assert_eq!((-1e-15f64).rem_euclid(360.0), 360.0);
        let img = numbered(7, 5, 3);
        for (quarter_turns, fine_degrees) in [(0, -1e-15), (4, -1e-15), (-4, -1e-15)] {
            let r = Rotation {
                quarter_turns,
                fine_degrees,
                ..Default::default()
            };
            assert_eq!(
                r.apply(&img),
                img,
                "{quarter_turns} turns + {fine_degrees}°"
            );
        }
    }

    #[test]
    fn kernels_interpolate() {
        let centre = |k: Kernel| match k {
            Kernel::Bell => 0.75,
            Kernel::BSpline => 2.0 / 3.0,
            Kernel::Mitchell => 8.0 / 9.0,
            _ => 1.0,
        };
        for i in 0..13 {
            let k = Kernel::from_index(i);
            assert!((k.eval(0.0) - centre(k)).abs() < 1e-9, "{k:?}");
            assert_eq!(k.eval(k.support() + 0.01), 0.0, "{k:?}");
        }
        assert!((bessel_j1(1.0) - 0.440_050_6).abs() < 1e-6);
        assert_eq!(Kernel::from_index(40), Kernel::Bell);
    }

    #[test]
    fn scaling_keeps_flat_and_halves() {
        let im = Image16::from_vec(8, 4, 3, vec![30000; 96]).unwrap();
        for i in 0..13 {
            let out = scale(&im, 4, 2, Kernel::from_index(i));
            assert_eq!(out.width(), 4);
            assert!(out.data().iter().all(|&v| v == 30000), "kernel {i}");
        }
        let up = scale(&im, 13, 7, Kernel::Lanczos3);
        assert!(up.data().iter().all(|&v| v == 30000));
    }

    #[test]
    fn quarter_turns_are_lossless() {
        let im = numbered(5, 3, 3);
        let r = rotate_cw(&im);
        assert_eq!((r.width(), r.height()), (3, 5));
        // top-left of a clockwise turn is the input's bottom-left
        assert_eq!(&r.data()[..3], &im.row(2)[..3]);
        assert_eq!(rotate_ccw(&r), im);
        let four = (0..4).fold(im.clone(), |a, _| rotate_cw(&a));
        assert_eq!(four, im);
        assert_eq!(flip_h(&flip_h(&im)), im);
        assert_eq!(flip_v(&flip_v(&im)), im);
    }

    #[test]
    fn dispatch_180_is_double_flip() {
        let im = numbered(4, 3, 1);
        let r = Rotation {
            quarter_turns: 2,
            ..Default::default()
        };
        assert_eq!(r.apply(&im), flip_v(&flip_h(&im)));
        let r = Rotation {
            quarter_turns: -1,
            ..Default::default()
        };
        assert_eq!(r.apply(&im), rotate_ccw(&im));
    }

    #[test]
    fn fine_angle_turns_clockwise_like_quarter_turns() {
        // a bright dot above the centre moves to the right for a clockwise turn
        let mut im = Image16::new(41, 41, 1);
        im.row_mut(5)[20] = 60000;
        let r = Rotation {
            fine_degrees: 89.0,
            ..Default::default()
        }
        .apply(&im);
        let (mut bx, mut by, mut best) = (0, 0, 0);
        for y in 0..41 {
            for x in 0..41 {
                if r.row(y)[x as usize] > best {
                    (bx, by, best) = (x, y, r.row(y)[x as usize]);
                }
            }
        }
        assert!(bx > 30 && (by as i32 - 20).abs() < 4, "dot at ({bx}, {by})");
        // output size for a straightened frame
        let r = Rotation {
            fine_degrees: 3.0,
            size: Some((20, 30)),
            ..Default::default()
        }
        .apply(&im);
        assert_eq!((r.width(), r.height()), (20, 30));
    }

    #[test]
    fn fixed_renderer_byte_quirk() {
        // neighbours straddling a high-byte boundary: 0x00FF and 0x0100
        let im = Image16::from_vec(2, 2, 1, vec![0x00FF, 0x0100, 0x00FF, 0x0100]).unwrap();
        // a tiny angle keeps the mapping close to identity; check values stay in a sane range
        let out = rotate_fixed(&im, 0.01, 2, 2);
        assert!(out.data().iter().all(|&v| v <= 0x01FF));
        // flat images stay flat at any angle
        let flat = Image16::from_vec(6, 6, 3, vec![0x1234; 108]).unwrap();
        assert!(
            rotate_fixed(&flat, 7.5, 6, 6)
                .data()
                .iter()
                .all(|&v| v == 0x1234)
        );
        assert!(
            rotate_bicubic(&flat, 7.5, 6, 6)
                .data()
                .iter()
                .all(|&v| v == 0x1234)
        );
    }
}
