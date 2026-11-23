//! Saturation and selective colour correction (`research/color-adjust.md`,
//! "colour spec" §1–§2).

use rayon::prelude::*;

use crate::Image16;
use crate::local::LUMA;

/// Saturation (colour spec §1.1–§1.2): 0..4, 1 = unchanged, 0 = grey.
#[derive(Debug, Clone, PartialEq)]
pub struct Saturation {
    pub amount: f64,
    /// Boost already-saturated colours less (only when `amount > 1`).
    pub protect: bool,
}

impl Default for Saturation {
    fn default() -> Self {
        Self {
            amount: 1.0,
            protect: true,
        }
    }
}

impl Saturation {
    pub fn apply(&self, img: &Image16) -> Image16 {
        let s = if (0.0..=4.0).contains(&self.amount) {
            self.amount
        } else {
            1.0
        };
        if s == 1.0 || img.channels() < 3 {
            return img.clone();
        }
        let mut out = img.clone();
        out.data_mut().par_chunks_mut(3).for_each(|p| {
            let c = [p[0], p[1], p[2]].map(f64::from);
            let y = LUMA[0] * p[0] as f32 + LUMA[1] * p[1] as f32 + LUMA[2] * p[2] as f32;
            let k = f64::from(y) * (1.0 - s);
            let mut n = c.map(|v| v * s + k);
            if self.protect && s > 1.0 {
                let mx = c[0].max(c[1]).max(c[2]);
                let mn = c[0].min(c[1]).min(c[2]);
                let sat0 = if mx == 0.0 { 0.0 } else { (mx - mn) / mx };
                for j in 0..3 {
                    n[j] = n[j] * (1.0 - sat0) + c[j] * sat0;
                }
            }
            for j in 0..3 {
                p[j] = n[j].clamp(0.0, 65535.0) as u16;
            }
        });
        out
    }
}

/// Selective colour correction (colour spec §2): ink corrections in CMY space for six or
/// twelve source colours. Matrix values are percentages −200..200.
///
/// Rows: 0 red (adds to M and Y), 1 green (C, Y), 2 blue (C, M), 3 cyan (C),
/// 4 magenta (M), 5 yellow (Y).
/// Six-colour columns: red, yellow, green, cyan, blue, magenta.
/// Twelve-colour columns: hue sectors 0..11.
#[derive(Debug, Clone, PartialEq)]
pub enum SelectiveColor {
    Six([[i16; 6]; 6]),
    Twelve([[i16; 12]; 6]),
}

/// Which inks each row adds to: (C, M, Y).
const ROW_INKS: [[bool; 3]; 6] = [
    [false, true, true],
    [true, false, true],
    [true, true, false],
    [true, false, false],
    [false, true, false],
    [false, false, true],
];

/// 16-bit noise threshold of twelve-colour mode (colour spec §2.3 step 4).
const T12: i64 = 0x0F00;

fn add_row(ink: &mut [i64; 3], row: usize, d: i64) {
    for (k, on) in ROW_INKS[row].iter().enumerate() {
        if *on {
            ink[k] += d;
        }
    }
}

impl SelectiveColor {
    fn is_zero(&self) -> bool {
        match self {
            SelectiveColor::Six(m) => m.iter().flatten().all(|&v| v == 0),
            SelectiveColor::Twelve(m) => m.iter().flatten().all(|&v| v == 0),
        }
    }

    /// Apply to an RGB image; pixels where `mask` is 0 are left unchanged.
    pub fn apply(&self, img: &Image16, mask: Option<&[u8]>) -> Image16 {
        if self.is_zero() || img.channels() < 3 {
            return img.clone();
        }
        let s = 65535i64;
        let mut out = img.clone();
        out.data_mut()
            .par_chunks_mut(3)
            .enumerate()
            .for_each(|(i, p)| {
                if mask.is_some_and(|m| m[i] == 0) {
                    return;
                }
                let cmy = [
                    s - i64::from(p[0]),
                    s - i64::from(p[1]),
                    s - i64::from(p[2]),
                ];
                let mut ink = cmy;
                match self {
                    SelectiveColor::Six(m) => six(&cmy, m, &mut ink),
                    SelectiveColor::Twelve(m) => twelve(&cmy, m, &mut ink),
                }
                for j in 0..3 {
                    p[j] = (s - ink[j].clamp(0, s)) as u16;
                }
            });
        out
    }
}

fn six(cmy: &[i64; 3], m: &[[i16; 6]; 6], ink: &mut [i64; 3]) {
    let [c, mm, y] = *cmy;
    let amount = [
        mm.min(y) - c, // red
        y - c.max(mm), // yellow
        c.min(y) - mm, // green
        c - mm.max(y), // cyan
        c.min(mm) - y, // blue
        mm - c.max(y), // magenta
    ];
    for (row, mrow) in m.iter().enumerate() {
        for (col, &v) in mrow.iter().enumerate() {
            if v != 0 && amount[col] > 0 {
                let d = (amount[col] as f64 * f64::from(v) / 100.0).round() as i64;
                add_row(ink, row, d);
            }
        }
    }
}

/// Hue of a CMY triple on 0..6 (colour spec §2.3 step 1).
fn hue(cmy: &[i64; 3]) -> f64 {
    let [c, m, y] = cmy.map(|v| v as f64);
    let mut mx = if c < m { 1 } else { 0 };
    if y > [c, m][mx] {
        mx = 2;
    }
    let mut mn = if m < c { 1 } else { 0 };
    if y < [c, m][mn] {
        mn = 2;
    }
    let v = [c, m, y];
    let d = v[mx] - v[mn];
    if d.abs() <= 1e-12 {
        return 0.0;
    }
    match (mx, mn) {
        (0, 2) => 4.0 - (c - m) / d,
        (0, 1) => 2.0 + (c - y) / d,
        (1, 0) => 6.0 - (m - y) / d,
        (1, 2) => 4.0 + (m - c) / d,
        (2, 1) => 2.0 - (y - c) / d,
        (2, 0) => (y - m) / d,
        _ => 0.0,
    }
}

/// Amount of sector `i` (colour spec §2.3 step 3).
fn sector_amount(i: usize, c: i64, m: i64, y: i64) -> i64 {
    match i {
        0 => {
            if m < y {
                2 * m - c - y
            } else {
                2 * y - c - m
            }
        }
        1 => 2 * (m.min(y) - c).min(y - c.max(m)),
        2 => {
            if c < m {
                y - 2 * m + c
            } else {
                y - 2 * c + m
            }
        }
        3 => 2 * (c.min(y) - m).min(y - c.max(m)),
        4 => {
            if y <= c {
                2 * y - c - m
            } else {
                2 * c - m - y
            }
        }
        5 => 2 * (c.min(y) - m).min(c - m.max(y)),
        6 => {
            if m < y {
                m - 2 * y + c
            } else {
                y - 2 * m + c
            }
        }
        7 => 2 * (c.min(m) - y).min(c - m.max(y)),
        8 => {
            if c < m {
                2 * c - m - y
            } else {
                2 * m - c - y
            }
        }
        9 => 2 * (c.min(m) - y).min(m - c.max(y)),
        10 => {
            if c < y {
                c - 2 * y + m
            } else {
                y - 2 * c + m
            }
        }
        _ => 2 * (m.min(y) - c).min(m - c.max(y)),
    }
}

fn twelve(cmy: &[i64; 3], m: &[[i16; 12]; 6], ink: &mut [i64; 3]) {
    let h = hue(cmy);
    let t = if h > 0.0 {
        2.0 * h + 0.5
    } else {
        2.0 * h - 0.5
    };
    let mut k = t as i64 - 1;
    if k < 0 {
        k += 12;
    }
    let [c, mm, y] = *cmy;
    for step in 0..3 {
        let i = ((k + step) % 12) as usize;
        let a = sector_amount(i, c, mm, y);
        if a - T12 > 0 {
            let d = (a - T12) as f64;
            for (row, mrow) in m.iter().enumerate() {
                let v = (d * f64::from(mrow[i]) / 100.0).round() as i64;
                add_row(ink, row, v);
            }
        }
    }
}

/// Colour-to-grey (B&W channel mixer), colour spec §3 (SC2G) plus optional toning.
///
/// Per the spec: when any per-colour value is non-zero, a 6-colour Selective Colour matrix
/// whose every row of column `i` is `L_i` runs on the RGB image (§2.2, exact integer CMY
/// arithmetic), so a pixel's amount `a_i` of colour `i` adds `3·a_i·L_i/100` to C, M and Y.
/// Grey is then `(int)(wR·R + wG·G + wB·B)` in `f32`, **truncated**, clamped to `0..=65535`.
///
/// The result is returned as 3-channel RGB with equal channels so downstream stages work
/// unchanged. Toning (`tint_*`) is our addition and runs after the spec's grey conversion.
#[derive(Debug, Clone, PartialEq)]
pub struct ColorToGray {
    /// Per-colour lightness in the UI's sense, `[R, Y, G, C, B, M]` in `-100.0..=100.0`:
    /// positive brightens that colour. The spec's internal value darkens for positive
    /// numbers, so `L_i = -weights[i]` [I: the UI's sign is our choice, §3].
    pub weights: [f32; 6],
    /// Grey weights `(wR, wG, wB)`; reset to Rec. 601 unless they sum to 1 within 1e-5
    /// relative (§3 settings table).
    pub grey: [f32; 3],
    /// Optional tint hue (0..360 degrees) and strength (0..100%) for toning (e.g. Sepia).
    pub tint_hue: f32,
    pub tint_strength: f32,
}

/// Rec. 601 grey weights, the spec's default (§3).
pub const REC601: [f32; 3] = [0.299, 0.587, 0.114];

impl Default for ColorToGray {
    fn default() -> Self {
        Self {
            weights: [0.0; 6],
            grey: REC601,
            tint_hue: 35.0,
            tint_strength: 0.0,
        }
    }
}

impl ColorToGray {
    /// The 6-colour matrix of §3 step 2: every row of column `i` is `L_i`.
    fn matrix(&self) -> [[i16; 6]; 6] {
        let l: [i16; 6] = self
            .weights
            .map(|u| (-u.clamp(-100.0, 100.0)).round() as i16);
        [l; 6]
    }

    /// The grey weights actually used (§3: reset unless they sum to 1).
    fn grey_weights(&self) -> [f32; 3] {
        let sum = self.grey.iter().sum::<f32>();
        if (sum - 1.0).abs() <= 1e-5 {
            self.grey
        } else {
            REC601
        }
    }

    pub fn apply(&self, img: &Image16) -> Image16 {
        if img.channels() < 3 {
            return img.clone();
        }
        // §3 step 2: per-colour lightness through the 6-colour SCC renderer
        let mixed = SelectiveColor::Six(self.matrix()).apply(img, None);
        let [wr, wg, wb] = self.grey_weights();

        let s = 65535.0f64;
        // Our toning: a unit-chroma tint at tint_hue, faded out at black and white.
        let tint_amt = (f64::from(self.tint_strength).clamp(0.0, 100.0) / 100.0) * 0.25;
        let tint_rgb = if tint_amt > 0.0 {
            let h = (f64::from(self.tint_hue).rem_euclid(360.0)) / 60.0;
            let x = 1.0 - (h % 2.0 - 1.0).abs();
            let (r, g, b) = match h as i32 {
                0 => (1.0, x, 0.0),
                1 => (x, 1.0, 0.0),
                2 => (0.0, 1.0, x),
                3 => (0.0, x, 1.0),
                4 => (x, 0.0, 1.0),
                _ => (1.0, 0.0, x),
            };
            let avg = (r + g + b) / 3.0;
            [r - avg, g - avg, b - avg]
        } else {
            [0.0; 3]
        };

        let mut out = mixed;
        out.data_mut().par_chunks_mut(3).for_each(|p| {
            // §3 step 3: float32 weighted sum, truncated, clamped
            let grey = (wr * f32::from(p[0]) + wg * f32::from(p[1]) + wb * f32::from(p[2]))
                .clamp(0.0, 65535.0) as u16;
            if tint_amt > 0.0 {
                let lum = f64::from(grey);
                let n = lum / s;
                let mid = 4.0 * n * (1.0 - n);
                for (c, t) in p.iter_mut().zip(tint_rgb) {
                    *c = (lum + t * tint_amt * mid * s).clamp(0.0, s).round() as u16;
                }
            } else {
                p.fill(grey);
            }
        });
        out
    }
}

/// Parametric region mask shape in normalised `0..1` frame coordinates.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum MaskShape {
    Rect,
    Ellipse,
}

/// Rasterise a normalised `[x0, y0, x1, y1]` rectangular or elliptical mask into a `w × h`
/// 8-bit mask (`255` = active, `0` = protected), honouring `invert`.
pub fn rasterize_mask(w: u32, h: u32, shape: MaskShape, rect: [f32; 4], invert: bool) -> Vec<u8> {
    let x0 = rect[0].min(rect[2]);
    let y0 = rect[1].min(rect[3]);
    let x1 = rect[0].max(rect[2]);
    let y1 = rect[1].max(rect[3]);
    let cx = 0.5 * (x0 + x1);
    let cy = 0.5 * (y0 + y1);
    let rx = (0.5 * (x1 - x0)).max(1e-5);
    let ry = (0.5 * (y1 - y0)).max(1e-5);
    let (wf, hf) = (w.max(1) as f32, h.max(1) as f32);
    let mut out = vec![0u8; (w * h) as usize];
    out.par_chunks_mut(w as usize)
        .enumerate()
        .for_each(|(y, row)| {
            let ny = (y as f32 + 0.5) / hf;
            for (x, dst) in row.iter_mut().enumerate() {
                let nx = (x as f32 + 0.5) / wf;
                let inside = match shape {
                    MaskShape::Rect => nx >= x0 && nx <= x1 && ny >= y0 && ny <= y1,
                    MaskShape::Ellipse => {
                        let dx = (nx - cx) / rx;
                        let dy = (ny - cy) / ry;
                        dx * dx + dy * dy <= 1.0
                    }
                };
                *dst = if inside ^ invert { 255 } else { 0 };
            }
        });
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saturation_zero_gives_grey() {
        let im = Image16::from_vec(1, 1, 3, vec![60000, 30000, 10000]).unwrap();
        let out = Saturation {
            amount: 0.0,
            protect: true,
        }
        .apply(&im);
        let p = out.data();
        assert!(p[0] == p[1] && p[1] == p[2]);
    }

    #[test]
    fn saturation_boost_is_damped_for_saturated_pixels() {
        let im = Image16::from_vec(2, 1, 3, vec![40000, 30000, 30000, 60000, 1000, 1000]).unwrap();
        let free = Saturation {
            amount: 2.0,
            protect: false,
        }
        .apply(&im);
        let prot = Saturation {
            amount: 2.0,
            protect: true,
        }
        .apply(&im);
        assert!(free.data()[0] > 40000);
        // the strongly saturated pixel barely changes with protection
        assert!(prot.data()[3].abs_diff(60000) < free.data()[3].abs_diff(60000));
    }

    #[test]
    fn six_colour_more_cyan_in_reds() {
        // red pixel: C low, M and Y high → red amount > 0
        let im = Image16::from_vec(1, 1, 3, vec![60000, 10000, 10000]).unwrap();
        let mut m = [[0i16; 6]; 6];
        m[3][0] = 50; // add cyan to reds
        let out = SelectiveColor::Six(m).apply(&im, None);
        assert!(
            out.data()[0] < 60000,
            "red channel drops: {}",
            out.data()[0]
        );
        assert_eq!(&out.data()[1..], &[10000, 10000]);
        // grey pixels are untouched
        let grey = Image16::from_vec(1, 1, 3, vec![30000; 3]).unwrap();
        assert_eq!(SelectiveColor::Six(m).apply(&grey, None), grey);
    }

    #[test]
    fn mask_protects_pixels() {
        let im =
            Image16::from_vec(2, 1, 3, vec![60000, 10000, 10000, 60000, 10000, 10000]).unwrap();
        let mut m = [[0i16; 6]; 6];
        m[3][0] = 50;
        let out = SelectiveColor::Six(m).apply(&im, Some(&[0, 255]));
        assert_eq!(&out.data()[..3], &[60000, 10000, 10000]);
        assert!(out.data()[3] < 60000);
    }

    #[test]
    fn twelve_colour_hue_sectors() {
        // pure CMY primaries land in predictable sectors
        assert_eq!(hue(&[0, 0, 0]), 0.0);
        let red = [0i64, 50000, 50000]; // R high → C low
        let h = hue(&red);
        assert!((0.0..=6.0).contains(&h));
        let im = Image16::from_vec(1, 1, 3, vec![60000, 10000, 10000]).unwrap();
        let mut m = [[0i16; 12]; 6];
        m[3] = [50; 12];
        let out = SelectiveColor::Twelve(m).apply(&im, None);
        assert!(out.data()[0] < 60000);
    }

    #[test]
    fn color_to_gray_red_filter_brightens_red_and_darkens_blue() {
        let im =
            Image16::from_vec(2, 1, 3, vec![60000, 10000, 10000, 10000, 10000, 60000]).unwrap();
        let red_filter = ColorToGray {
            weights: [20.0, 7.0, 0.0, -10.0, -20.0, 0.0],
            ..Default::default()
        };
        let out = red_filter.apply(&im);
        let d = out.data();
        assert_eq!(d[0], d[1]);
        assert_eq!(d[1], d[2]);
        assert_eq!(d[3], d[4]);
        assert!(d[0] > d[3], "red pixel should be brighter than blue pixel");
    }

    #[test]
    fn color_to_gray_neutral_is_truncated_weighted_sum() {
        // §3 step 3: (int)(wR·R + wG·G + wB·B) in f32, truncated
        let (r, g, b) = (40001u16, 20003u16, 9999u16);
        let im = Image16::from_vec(1, 1, 3, vec![r, g, b]).unwrap();
        let out = ColorToGray::default().apply(&im);
        let want = (0.299f32 * f32::from(r) + 0.587 * f32::from(g) + 0.114 * f32::from(b)) as u16;
        assert_eq!(out.data(), &[want, want, want]);
    }

    #[test]
    fn color_to_gray_follows_the_scc_matrix_model() {
        // A pure red pixel: C = 0, M = Y = S - 10000, so a_red = M - C = 55535.
        // L_red = -(UI 10) = -10 on all six rows: each ink gets 3 · round(55535 · -0.10).
        let im = Image16::from_vec(1, 1, 3, vec![65535, 10000, 10000]).unwrap();
        let c2g = ColorToGray {
            weights: [10.0, 0.0, 0.0, 0.0, 0.0, 0.0],
            ..Default::default()
        };
        let d = (55535.0f64 * -0.10).round() as i64; // -5554
        let ink = |v: i64| (65535 - (v + 3 * d).clamp(0, 65535)) as f32;
        let (r, g, b) = (ink(0), ink(65535 - 10000), ink(65535 - 10000));
        let want = (0.299f32 * r + 0.587 * g + 0.114 * b) as u16;
        assert_eq!(c2g.apply(&im).data()[0], want);
    }

    #[test]
    fn color_to_gray_resets_grey_weights_that_do_not_sum_to_one() {
        let im = Image16::from_vec(1, 1, 3, vec![30000, 30000, 30000]).unwrap();
        let bad = ColorToGray {
            grey: [0.5, 0.5, 0.5],
            ..Default::default()
        };
        assert_eq!(bad.apply(&im), ColorToGray::default().apply(&im));
    }

    #[test]
    fn rasterize_mask_ellipse_and_invert() {
        let m = rasterize_mask(10, 10, MaskShape::Ellipse, [0.2, 0.2, 0.8, 0.8], false);
        assert_eq!(m[5 * 10 + 5], 255, "center inside");
        assert_eq!(m[0], 0, "corner outside");
        let inv = rasterize_mask(10, 10, MaskShape::Ellipse, [0.2, 0.2, 0.8, 0.8], true);
        assert_eq!(inv[5 * 10 + 5], 0);
        assert_eq!(inv[0], 255);
    }
}
