//! Curves: point curves (composite RGB and per channel) and the four-region curve, as in
//! general photo editors (curves spec, `research/curves-tool.md`).
//!
//! All curves work on display-encoded values 0..1. Each is built in `f64` and sampled into
//! 16-bit tables (curves spec §3c); the per-pixel stage looks the tables up and then pulls the
//! saturation back by Refine Saturation (§3d).

use crate::Image16;

/// Smallest x distance between neighbouring points kept by the editor (curves spec §2a).
pub const MIN_GAP: f64 = 0.01;
/// Most points per point curve [O].
pub const MAX_POINTS: usize = 16;
/// Entries of the region curve's table (curves spec §3b).
pub const REGION_LUT: usize = 1024;
/// Entries of a Curves table on the 16-bit path (curves spec §3c).
pub const TABLE_LEN: usize = 65536;

/// A monotone cubic Hermite curve through control points (Fritsch–Carlson; curves spec §3a).
#[derive(Debug, Clone, PartialEq)]
pub struct MonotoneCurve {
    xs: Vec<f64>,
    ys: Vec<f64>,
    ms: Vec<f64>,
}

impl MonotoneCurve {
    /// Build from points in any order. Non-finite points are dropped, points closer than
    /// 1e-9 in x are merged (the first kept), fewer than two points give the identity.
    pub fn new(points: &[(f64, f64)]) -> Self {
        let mut p: Vec<(f64, f64)> = points
            .iter()
            .copied()
            .filter(|(x, y)| x.is_finite() && y.is_finite())
            .collect();
        p.sort_by(|a, b| a.0.total_cmp(&b.0));
        p.dedup_by(|a, b| (a.0 - b.0).abs() < 1e-9);
        if p.len() < 2 {
            p = vec![(0.0, 0.0), (1.0, 1.0)];
        }
        let n = p.len();
        let xs: Vec<f64> = p.iter().map(|q| q.0).collect();
        let ys: Vec<f64> = p.iter().map(|q| q.1).collect();
        let d: Vec<f64> = (0..n - 1)
            .map(|i| (ys[i + 1] - ys[i]) / (xs[i + 1] - xs[i]))
            .collect();
        let mut ms = vec![0.0; n];
        ms[0] = d[0];
        ms[n - 1] = d[n - 2];
        for i in 1..n - 1 {
            ms[i] = if d[i - 1] * d[i] <= 0.0 {
                0.0
            } else {
                (d[i - 1] + d[i]) / 2.0
            };
        }
        for i in 0..n - 1 {
            if d[i] == 0.0 {
                ms[i] = 0.0;
                ms[i + 1] = 0.0;
                continue;
            }
            let a = ms[i] / d[i];
            let b = ms[i + 1] / d[i];
            let s = a * a + b * b;
            if s > 9.0 {
                let t = 3.0 / s.sqrt();
                ms[i] = t * a * d[i];
                ms[i + 1] = t * b * d[i];
            }
        }
        Self { xs, ys, ms }
    }

    /// The curve at `x`: flat outside the first and last point, the knot's y at a knot.
    pub fn eval(&self, x: f64) -> f64 {
        if x.is_nan() {
            return x;
        }
        let n = self.xs.len();
        if x <= self.xs[0] {
            return self.ys[0];
        }
        if x >= self.xs[n - 1] {
            return self.ys[n - 1];
        }
        let i = match self.xs.binary_search_by(|v| v.total_cmp(&x)) {
            Ok(i) => return self.ys[i],
            Err(i) => i - 1,
        };
        let h = self.xs[i + 1] - self.xs[i];
        let t = (x - self.xs[i]) / h;
        let (t2, t3) = (t * t, t * t * t);
        (2.0 * t3 - 3.0 * t2 + 1.0) * self.ys[i]
            + (t3 - 2.0 * t2 + t) * h * self.ms[i]
            + (-2.0 * t3 + 3.0 * t2) * self.ys[i + 1]
            + (t3 - t2) * h * self.ms[i + 1]
    }
}

/// True when the points describe the identity (none, or every point on the diagonal).
pub fn is_identity_points(pts: &[(f64, f64)]) -> bool {
    pts.iter().all(|&(x, y)| (x - y).abs() < 1e-9)
}

/// The four-region ("parametric") curve: Shadows, Darks, Lights, Highlights, separated by
/// three splits; cosine bumps summed and forced monotone (curves spec §3b).
#[derive(Debug, Clone, PartialEq)]
pub struct RegionCurve {
    lut: Vec<f32>,
    /// The splits as fractions 0..1, in order.
    pub splits: [f64; 3],
    /// Region amounts −100 … 100: Shadows, Darks, Lights, Highlights.
    pub amounts: [f64; 4],
}

impl RegionCurve {
    /// `splits` in percent (defaults 25, 50, 75), `amounts` −100 … 100.
    pub fn new(amounts: [f64; 4], splits_pct: [f64; 3]) -> Self {
        let clean = |v: f64, lo: f64, def: f64| {
            if v.is_finite() {
                (v / 100.0).clamp(lo, 1.0)
            } else {
                def.max(lo)
            }
        };
        let s0 = clean(splits_pct[0], 0.0, 0.25);
        let s1 = clean(splits_pct[1], s0, 0.5);
        let s2 = clean(splits_pct[2], s1, 0.75);
        let amt = |a: f64| {
            if a.is_finite() {
                a.clamp(-100.0, 100.0)
            } else {
                0.0
            }
        };
        let amounts = amounts.map(amt);
        let splits = [s0, s1, s2];
        let regions = [
            (0.0, s0 as f32, amounts[0] as f32),
            (s0 as f32, s1 as f32, amounts[1] as f32),
            (s1 as f32, s2 as f32, amounts[2] as f32),
            (s2 as f32, 1.0, amounts[3] as f32),
        ];
        let mut lut = vec![0.0f32; REGION_LUT];
        let mut prev = 0.0f32;
        for (i, e) in lut.iter_mut().enumerate() {
            let x = i as f32 / (REGION_LUT - 1) as f32;
            let mut d = 0.0f32;
            for (a, b, am) in regions {
                if am == 0.0 {
                    continue;
                }
                let (ctr, half) = ((a + b) / 2.0, (b - a) * 0.75 + 0.05);
                if half <= f32::EPSILON {
                    continue;
                }
                let t = ((x - ctr) / half).clamp(-1.0, 1.0);
                d += am / 100.0 * 0.22 * (0.5 + 0.5 * (t * std::f32::consts::PI).cos());
            }
            let y = (x + d * 4.0 * x * (1.0 - x)).clamp(0.0, 1.0);
            prev = prev.max(y);
            *e = prev;
        }
        Self {
            lut,
            splits,
            amounts,
        }
    }

    pub fn is_identity(&self) -> bool {
        self.amounts.iter().all(|&a| a == 0.0)
    }

    /// The curve at `x`, read off the table with linear interpolation.
    pub fn at(&self, x: f64) -> f64 {
        let x = if x.is_nan() { 0.0 } else { x.clamp(0.0, 1.0) } as f32;
        let p = x * (REGION_LUT - 1) as f32;
        let i = (p.floor() as usize).min(REGION_LUT - 1);
        let a = self.lut[i];
        let b = self.lut[(i + 1).min(REGION_LUT - 1)];
        f64::from(a + (b - a) * (p - i as f32))
    }

    /// The window `[a, b]` region `j` owns.
    pub fn window(&self, j: usize) -> (f64, f64) {
        let [s0, s1, s2] = self.splits;
        match j {
            0 => (0.0, s0),
            1 => (s0, s1),
            2 => (s1, s2),
            _ => (s2, 1.0),
        }
    }

    /// The region that owns `x` (the windows tile 0..1).
    pub fn region_at(&self, x: f64) -> usize {
        let x = if x.is_nan() { 0.0 } else { x.clamp(0.0, 1.0) };
        let [s0, s1, s2] = self.splits;
        if x <= s0 {
            0
        } else if x <= s1 {
            1
        } else if x <= s2 {
            2
        } else {
            3
        }
    }

    /// Output level gained at `x` per unit of region `j`'s amount (for dragging the curve).
    pub fn level_per_unit(&self, j: usize, x: f64) -> f64 {
        let x = x.clamp(0.0, 1.0);
        let (a, b) = self.window(j);
        let (ctr, half) = ((a + b) / 2.0, (b - a) * 0.75 + 0.05);
        if half <= f64::EPSILON {
            return 0.0;
        }
        let t = ((x - ctr) / half).clamp(-1.0, 1.0);
        0.0022 * (0.5 + 0.5 * (t * std::f64::consts::PI).cos()) * 4.0 * x * (1.0 - x)
    }
}

/// The Curves settings of one frame (curves spec §3).
#[derive(Debug, Clone, PartialEq)]
pub struct Curves {
    /// Shadows, Darks, Lights, Highlights (−100 … 100).
    pub region_amounts: [f64; 4],
    /// The three splits in percent.
    pub region_splits: [f64; 3],
    /// Composite RGB, Red, Green, Blue point curves.
    pub rgb: Vec<(f64, f64)>,
    pub red: Vec<(f64, f64)>,
    pub green: Vec<(f64, f64)>,
    pub blue: Vec<(f64, f64)>,
    /// Refine Saturation 0..1 (1 = the curves' own saturation; curves spec §3d).
    pub refine_saturation: f64,
    /// Luminance only: the Region and composite RGB curves change each pixel's luma and
    /// keep its hue and saturation (curves spec §3f).
    pub luminance: bool,
}

impl Default for Curves {
    fn default() -> Self {
        Self {
            region_amounts: [0.0; 4],
            region_splits: [25.0, 50.0, 75.0],
            rgb: Vec::new(),
            red: Vec::new(),
            green: Vec::new(),
            blue: Vec::new(),
            refine_saturation: 1.0,
            luminance: false,
        }
    }
}

/// The composed tables of [`Curves`]: one per output channel, plus the grey table (region and
/// composite only) for one-channel images.
#[derive(Debug, Clone)]
pub struct CurveTables {
    /// Per output channel. In luminance mode these hold the channel curves only.
    pub rgb: [Vec<u16>; 3],
    pub grey: Vec<u16>,
    pub refine_saturation: f64,
    /// Luminance mode: the Region and composite table applied to luma (curves spec §3f).
    pub luminance: Option<Vec<u16>>,
}

/// Round half up to a 16-bit level (tone spec §2.7).
fn to_level(v: f64) -> u16 {
    (v.clamp(0.0, 1.0) * 65535.0 + 0.5).floor() as u16
}

impl Curves {
    pub fn is_identity(&self) -> bool {
        self.region_amounts
            .iter()
            .all(|&a| a == 0.0 || !a.is_finite())
            && is_identity_points(&self.rgb)
            && is_identity_points(&self.red)
            && is_identity_points(&self.green)
            && is_identity_points(&self.blue)
    }

    /// `out_c = Channel_c(RGB(Region(x)))` sampled into 65 536-entry tables (curves spec §3c).
    pub fn tables(&self) -> CurveTables {
        let region = RegionCurve::new(self.region_amounts, self.region_splits);
        let use_region = !region.is_identity();
        let rgb = (!is_identity_points(&self.rgb)).then(|| MonotoneCurve::new(&self.rgb));
        let base = |x: f64| {
            let y = if use_region { region.at(x) } else { x };
            rgb.as_ref().map_or(y, |c| c.eval(y).clamp(0.0, 1.0))
        };
        let base_t: Vec<f64> = (0..TABLE_LEN)
            .map(|i| base(i as f64 / (TABLE_LEN - 1) as f64))
            .collect();
        let grey: Vec<u16> = base_t.iter().map(|&v| to_level(v)).collect();
        // Luminance mode: the channel tables hold the channel curves alone, and the composed
        // Region/composite table goes to luma (curves spec §3f).
        let identity: Vec<f64> = (0..TABLE_LEN)
            .map(|i| i as f64 / (TABLE_LEN - 1) as f64)
            .collect();
        let (inner_t, inner) = if self.luminance {
            (&identity, identity.iter().map(|&v| to_level(v)).collect())
        } else {
            (&base_t, grey.clone())
        };
        let chan = |pts: &Vec<(f64, f64)>| -> Vec<u16> {
            if is_identity_points(pts) {
                inner.clone()
            } else {
                let c = MonotoneCurve::new(pts);
                inner_t.iter().map(|&v| to_level(c.eval(v))).collect()
            }
        };
        let rs = if self.refine_saturation.is_finite() {
            self.refine_saturation.clamp(0.0, 1.0)
        } else {
            1.0
        };
        CurveTables {
            rgb: [chan(&self.red), chan(&self.green), chan(&self.blue)],
            luminance: self.luminance.then(|| grey.clone()),
            grey,
            refine_saturation: rs,
        }
    }

    /// Apply to a 1- or 3-channel image (curves spec §3c, §3d).
    pub fn apply(&self, img: &Image16) -> Image16 {
        if self.is_identity() {
            return img.clone();
        }
        self.tables().apply(img)
    }
}

impl CurveTables {
    pub fn apply(&self, img: &Image16) -> Image16 {
        let mut out = img.clone();
        let ch = img.channels() as usize;
        let data = out.data_mut();
        if ch < 3 {
            for v in data.iter_mut() {
                *v = self.grey[*v as usize];
            }
            return out;
        }
        let r = self.refine_saturation;
        for px in data.chunks_exact_mut(ch) {
            let before = [px[0], px[1], px[2]];
            let mid = match &self.luminance {
                Some(t) => luminance_shift(before, t),
                None => before,
            };
            let after = [
                self.rgb[0][mid[0] as usize],
                self.rgb[1][mid[1] as usize],
                self.rgb[2][mid[2] as usize],
            ];
            let o = if r < 1.0 {
                refine_saturation(before, after, r)
            } else {
                after
            };
            px[..3].copy_from_slice(&o);
        }
        out
    }
}

/// Luminance mode (curves spec §3f): look the pixel's Rec. 601 luma up in `table` and move
/// all three channels by the same amount, which keeps hue and chroma (max − min). A channel
/// pushed past 0 or 65535 is pulled back towards the new luma, keeping the luma. All in
/// `f32`, rounded half up at the end, as on the GPU.
pub fn luminance_shift(p: [u16; 3], table: &[u16]) -> [u16; 3] {
    let c = p.map(f32::from);
    let y0 = 0.299 * c[0] + 0.587 * c[1] + 0.114 * c[2];
    let yi = ((y0 + 0.5).floor() as i32).clamp(0, 65535) as usize;
    let y1 = f32::from(table[yi]);
    let mut c = c.map(|v| v + (y1 - y0));
    let mn = c[0].min(c[1]).min(c[2]);
    let mx = c[0].max(c[1]).max(c[2]);
    if mn < 0.0 && y1 > mn {
        let f = y1 / (y1 - mn);
        c = c.map(|v| y1 + (v - y1) * f);
    }
    let mx = if mn < 0.0 {
        c[0].max(c[1]).max(c[2])
    } else {
        mx
    };
    if mx > 65535.0 && mx > y1 {
        let f = (65535.0 - y1) / (mx - y1);
        c = c.map(|v| y1 + (v - y1) * f);
    }
    c.map(|v| ((v + 0.5).floor()).clamp(0.0, 65535.0) as u16)
}

/// Pull the saturation after the curves back towards the saturation before them (curves spec
/// §3d): around the new Rec. 601 luma, chroma scales by `r + (1 − r) · k`, with `k` the chroma
/// before over the chroma after, at most 1 (chroma = max − min).
pub fn refine_saturation(before: [u16; 3], after: [u16; 3], r: f64) -> [u16; 3] {
    let c = |p: [u16; 3]| {
        let mx = p.iter().copied().max().unwrap_or(0);
        let mn = p.iter().copied().min().unwrap_or(0);
        f64::from(mx - mn)
    };
    let (cb, ca) = (c(before), c(after));
    let k = if ca > 0.0 { (cb / ca).min(1.0) } else { 1.0 };
    let f = r + (1.0 - r) * k;
    let a = after.map(f64::from);
    let l = 0.299 * a[0] + 0.587 * a[1] + 0.114 * a[2];
    a.map(|v| (l + (v - l) * f).round().clamp(0.0, 65535.0) as u16)
}

/// The built-in point-curve presets (curves spec §3e): name and composite RGB points.
pub const PRESETS: &[(&str, &[(f64, f64)])] = &[
    ("Linear", &[]),
    (
        "Medium Contrast",
        &[(0.0, 0.0), (0.25, 0.2), (0.5, 0.5), (0.75, 0.8), (1.0, 1.0)],
    ),
    (
        "Strong Contrast",
        &[
            (0.0, 0.0),
            (0.25, 0.14),
            (0.5, 0.5),
            (0.75, 0.86),
            (1.0, 1.0),
        ],
    ),
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identity_curve_and_tables() {
        let c = MonotoneCurve::new(&[]);
        for x in [0.0, 0.3, 1.0] {
            assert!((c.eval(x) - x).abs() < 1e-12);
        }
        let t = Curves::default().tables();
        assert!(t.rgb[0].iter().enumerate().all(|(i, &v)| v as usize == i));
        assert!(Curves::default().is_identity());
    }

    #[test]
    fn passes_through_points_and_never_turns_back() {
        let pts = [(0.0, 0.0), (0.2, 0.5), (0.25, 0.52), (0.8, 0.6), (1.0, 1.0)];
        let c = MonotoneCurve::new(&pts);
        for &(x, y) in &pts {
            assert!((c.eval(x) - y).abs() < 1e-12);
        }
        let mut prev = -1.0;
        for i in 0..=1000 {
            let v = c.eval(i as f64 / 1000.0);
            assert!(v >= prev - 1e-12, "monotone at {i}");
            assert!((0.0..=1.0).contains(&v));
            prev = v;
        }
    }

    #[test]
    fn flat_outside_the_end_points() {
        let c = MonotoneCurve::new(&[(0.1, 0.2), (0.9, 0.7)]);
        assert_eq!(c.eval(0.0), 0.2);
        assert_eq!(c.eval(1.0), 0.7);
    }

    #[test]
    fn region_curve_lifts_its_region_and_stays_monotone() {
        let r = RegionCurve::new([0.0, 0.0, 50.0, 0.0], [25.0, 50.0, 75.0]);
        assert!(r.at(0.625) > 0.625 + 0.01);
        assert!((r.at(0.0)).abs() < 1e-6 && (r.at(1.0) - 1.0).abs() < 1e-6);
        let mut prev = 0.0;
        for i in 0..=200 {
            let v = r.at(i as f64 / 200.0);
            assert!(v >= prev);
            prev = v;
        }
        assert_eq!(r.region_at(0.1), 0);
        assert_eq!(r.region_at(0.6), 2);
        assert_eq!(r.region_at(0.9), 3);
        assert!(r.level_per_unit(2, 0.625) > 0.0);
    }

    #[test]
    fn composite_runs_before_the_channel_curve() {
        // RGB lifts 0.5 to 0.75; Red maps 0.75 to 1.0 (and 0.5 to 0.5): red at 0.5 → 1.0
        let c = Curves {
            rgb: vec![(0.0, 0.0), (0.5, 0.75), (1.0, 1.0)],
            red: vec![(0.0, 0.0), (0.5, 0.5), (0.75, 1.0), (1.0, 1.0)],
            ..Default::default()
        };
        let t = c.tables();
        let mid = 32768usize;
        assert!(t.rgb[0][mid] > 65000, "{}", t.rgb[0][mid]);
        assert!((i32::from(t.rgb[1][mid]) - 49152).abs() < 300);
        assert_eq!(t.grey, t.rgb[1]);
    }

    #[test]
    fn refine_saturation_zero_keeps_the_old_chroma() {
        let before = [30000, 20000, 10000];
        let after = [50000, 25000, 5000];
        assert_eq!(refine_saturation(before, after, 1.0), after);
        let o = refine_saturation(before, after, 0.0);
        let chroma = |p: [u16; 3]| p.iter().max().unwrap() - p.iter().min().unwrap();
        assert!((i32::from(chroma(o)) - 20000).abs() <= 2, "{o:?}");
    }

    #[test]
    fn grey_images_use_the_grey_table() {
        let img = Image16::from_vec(2, 1, 1, vec![0, 32768]).unwrap();
        let c = Curves {
            rgb: vec![(0.0, 0.0), (0.5, 0.25), (1.0, 1.0)],
            red: vec![(0.0, 1.0), (1.0, 1.0)],
            ..Default::default()
        };
        let o = c.apply(&img);
        assert!((i32::from(o.data()[1]) - 16384).abs() < 100);
    }
    #[test]
    fn luminance_mode_keeps_hue_and_chroma() {
        // a contrast curve on a colored mid-tone: normal mode widens the channel spread,
        // luminance mode moves all channels together (curves spec §3f)
        let rgb = vec![
            (0.0, 0.0),
            (0.25, 0.15),
            (0.5, 0.5),
            (0.75, 0.85),
            (1.0, 1.0),
        ];
        let px = [42_000u16, 30_000, 18_000];
        let img = Image16::from_vec(1, 1, 3, px.to_vec()).unwrap();
        let normal = Curves {
            rgb: rgb.clone(),
            ..Default::default()
        }
        .apply(&img);
        let lum = Curves {
            rgb,
            luminance: true,
            ..Default::default()
        };
        let o = lum.apply(&img);
        let spread = |d: &[u16]| i32::from(d[0]) - i32::from(d[2]);
        assert!(
            spread(normal.data()) > spread(&px) + 2000,
            "{:?}",
            normal.data()
        );
        // same channel differences (±1 for rounding), so hue and chroma are kept
        for c in 0..3 {
            let d_in = i32::from(px[c]) - i32::from(px[1]);
            let d_out = i32::from(o.data()[c]) - i32::from(o.data()[1]);
            assert!((d_in - d_out).abs() <= 1, "{:?}", o.data());
        }
        // and the new luma is the curve's value for the old luma
        let y =
            |d: &[u16]| 0.299 * f64::from(d[0]) + 0.587 * f64::from(d[1]) + 0.114 * f64::from(d[2]);
        let want = f64::from(lum.tables().grey[y(&px).round() as usize]);
        assert!(
            (y(o.data()) - want).abs() <= 1.0,
            "{} vs {want}",
            y(o.data())
        );
    }

    #[test]
    fn luminance_mode_matches_normal_mode_on_grey_and_keeps_luma_when_clipping() {
        let c = Curves {
            region_amounts: [30.0, 0.0, 0.0, 40.0],
            rgb: vec![(0.0, 0.1), (0.6, 0.8), (1.0, 1.0)],
            luminance: true,
            ..Default::default()
        };
        let normal = Curves {
            luminance: false,
            ..c.clone()
        };
        let grey = Image16::from_vec(1, 1, 3, vec![20_000; 3]).unwrap();
        let (a, b) = (c.apply(&grey), normal.apply(&grey));
        for k in 0..3 {
            assert!(
                a.data()[k].abs_diff(b.data()[k]) <= 1,
                "{:?} {:?}",
                a.data(),
                b.data()
            );
        }
        // a saturated bright pixel would leave the range: it is pulled in at the same luma
        let t = c.tables();
        let px = [64_000u16, 50_000, 5_000];
        let o = luminance_shift(px, t.luminance.as_ref().unwrap());
        let y = |d: [u16; 3]| {
            0.299 * f64::from(d[0]) + 0.587 * f64::from(d[1]) + 0.114 * f64::from(d[2])
        };
        let y0 = 0.299 * 64_000.0 + 0.587 * 50_000.0 + 0.114 * 5_000.0;
        let want = f64::from(t.grey[(y0 + 0.5_f64).floor() as usize]);
        assert!((y(o) - want).abs() <= 1.5, "{o:?} {want}");
        assert!(o[0] >= o[1] && o[1] >= o[2], "hue order kept: {o:?}");
    }
}
