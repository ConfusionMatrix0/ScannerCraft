//! Color-negative inversion with orange-mask removal.
//!
//! Implements `research/negative-conversion.md` ("negative spec" below). Every setting is
//! baked into three per-channel 65 536-entry tables (§0, §5), applied per pixel; a grey
//! (B&W) image gets one table from the averaged curve points (§5.2 step 1).
//!
//! Input: the raw linear scan (16-bit). Output: a gamma-encoded positive (16-bit).

pub mod base;
pub mod custom;
pub mod db;
pub mod spline;

use rayon::prelude::*;

use crate::Image16;

const M: usize = 65536;

/// Valid `GammaOut` range (negative spec §1).
pub const GAMMA_OUT_MIN: f64 = 0.2;
pub const GAMMA_OUT_MAX: f64 = 5.0;
/// Maximum `Tolerance` clip fraction per histogram end (negative spec §1, §5.4).
pub const TOLERANCE_MAX: f64 = 0.001;
/// Default `Tolerance` = 0.16 × `TOLERANCE_MAX` = 0.016 % per end (negative spec §1, §5.4).
pub const DEFAULT_TOLERANCE: f64 = 0.16 * TOLERANCE_MAX;
/// Fixed density range of the generic monochrome profile when no levels are known:
/// densest transmission 1.2 % of the film base (about 1.9 D) [I].
pub const MONOCHROME_RANGE: f64 = 0.012;
/// Fixed density range of the generic color profile when no levels are known: densest
/// transmission 1.5 % of the film base (about 1.8 D) [I].
pub const STANDARD_RANGE: f64 = 0.015;
/// Contrast exponent of the generic monochrome curve over its fixed range [I].
const MONOCHROME_CONTRAST: f64 = 1.05;
/// Contrast exponent of the generic monochrome curve once it is fitted to a frame's own
/// range (negative spec §5.2a). Tuned on a Kentmere 400 frame for tonal
/// distribution and sky grain [I].
pub const MONOCHROME_FITTED_CONTRAST: f64 = 1.5;
/// S-curve exponent of the generic color profile once it is fitted to a frame's ranges
/// (negative spec §5.2b). Tuned on a Portra 400 frame [I].
pub const STANDARD_FITTED_CONTRAST: f64 = 1.4;
/// Default auto-levels region inset margin (`AutoFrameInset`, negative spec §5.4).
pub const DEFAULT_MARGIN: f64 = 0.10;
/// Maximum auto-levels region inset margin (negative spec §5.4).
pub const MAX_MARGIN: f64 = 0.80;

/// One tone curve: per channel, points (x, y) with the last point giving the scale
/// (negative spec §3.1).
#[derive(Debug, Clone, PartialEq)]
pub struct Curve {
    pub channels: [Vec<(f64, f64)>; 3],
}

/// A film profile: metadata `(source, vendor, brand, film_type)` plus a family of N ≥ 1
/// per-channel 1D curves ordered by exposure (negative spec §3.1, §4.1–§4.2).
///
/// Profiles are stored in our own separate
/// database ([`db::FilmProfileDb`]).
#[derive(Debug, Clone, PartialEq)]
pub struct Profile {
    pub source: String,
    pub vendor: String,
    pub brand: String,
    pub film_type: String,
    pub name: String,
    pub curves: Vec<Curve>,
    /// True for B&W / monochrome negative stocks (skips color-cast neutralisation and
    /// renders as achromatic greyscale).
    pub is_monochrome: bool,
    /// Density span per channel of an imported stock profile (`SPAN` line): its x = 1 sits
    /// at transmission 10^-span. Lets the profile be fitted to a frame (negative spec §5.2c).
    pub spans: Option<[f64; 3]>,
}

impl Profile {
    /// Database lookup key `(source, vendor, brand, film_type)`.
    pub fn key(&self) -> db::ProfileKey {
        (
            self.source.clone(),
            self.vendor.clone(),
            self.brand.clone(),
            self.film_type.clone(),
        )
    }

    /// "(Linear)": 2-point identity curve. With fewer than 3 points, [`render_segment`]
    /// bypasses the cubic spline and evaluates the exact analytic power curve `p^(1/γ)`
    /// (negative spec §4.2, §5.2 step 4).
    pub fn linear() -> Self {
        let line = vec![(0.0, 0.0), (1.0, 1.0)];
        Self {
            source: "EpsonV700".into(),
            vendor: "Other".into(),
            brand: "Other".into(),
            film_type: "<Linear>".into(),
            name: "Linear".into(),
            curves: vec![Curve {
                channels: [line.clone(), line.clone(), line],
            }],
            is_monochrome: false,
            spans: None,
        }
    }

    /// Build a 5-curve sensitometric negative film profile from published
    /// photographic characteristics (density range `t_min`, contrast `contrast_gamma`,
    /// per-channel toe/midtone balance `rgb_gamma`, and `is_monochrome`).
    ///
    /// The 5 curves span −3.0 EV to +3.0 EV (`curve_value` 0.0 → 1.0, neutral at 0.5).
    #[allow(clippy::too_many_arguments)]
    pub fn parametric(
        source: impl Into<String>,
        vendor: impl Into<String>,
        brand: impl Into<String>,
        film_type: impl Into<String>,
        t_min: f64,
        contrast_gamma: f64,
        rgb_gamma: [f64; 3],
        is_monochrome: bool,
    ) -> Self {
        Self::parametric_rgb(
            source,
            vendor,
            brand,
            film_type,
            [t_min; 3],
            contrast_gamma,
            rgb_gamma,
            is_monochrome,
        )
    }

    /// [`Profile::parametric`] with a density range per channel (a color negative's three
    /// layers span different ranges; negative spec §5.2a).
    #[allow(clippy::too_many_arguments)]
    pub fn parametric_rgb(
        source: impl Into<String>,
        vendor: impl Into<String>,
        brand: impl Into<String>,
        film_type: impl Into<String>,
        t_min: [f64; 3],
        contrast_gamma: f64,
        rgb_gamma: [f64; 3],
        is_monochrome: bool,
    ) -> Self {
        Self::log_family(
            source,
            vendor,
            brand,
            film_type,
            t_min,
            is_monochrome,
            |u, exp_g, c| u.powf(exp_g * contrast_gamma * rgb_gamma[c]),
        )
    }

    /// The generic color profile fitted to a frame: per channel, a log curve over that
    /// channel's measured range `range[c]` (densest ÷ film-base level), with a symmetric
    /// S-shaped tone `S(v) = v^a / (v^a + (1 − v)^a)`, `a` =
    /// [`STANDARD_FITTED_CONTRAST`] (negative spec §5.2b, our addition) [I].
    pub fn standard_fitted(range: [f64; 3]) -> Self {
        Self::standard_fitted_with(range, STANDARD_FITTED_CONTRAST)
    }

    /// [`Profile::standard_fitted`] with S-curve exponent `a` (1 = a straight line in density).
    pub fn standard_fitted_with(range: [f64; 3], a: f64) -> Self {
        Self::log_family(
            "EpsonV700",
            "Other",
            "Other",
            "<Standard>",
            range,
            false,
            |u, exp_g, _| {
                let v = u.powf(exp_g);
                let (p, q) = (v.powf(a), (1.0 - v).powf(a));
                if p + q > 0.0 { p / (p + q) } else { 0.0 }
            },
        )
    }

    /// An imported stock profile fitted to a frame (negative spec §5.2c, our addition) [I].
    ///
    /// Per channel, the frame spans `range[c]` (densest ÷ film-base level). Each density
    /// `d` in that span is taken back through the stock's own characteristic curve for that
    /// layer to its exposure position `u_c(d)` (0 at the film base, 1 at the stock's density
    /// span). That is normalised over the frame, `v = u_c(d) / u_c(D_c)`, so the frame's
    /// densest level is white in every channel. The display tone is the S-curve of
    /// [`Profile::standard_fitted`]. A layer whose curve is a straight line in density gives
    /// the generic result; the stock's toe and shoulder, which differ per layer, give the
    /// stock's own channel balance through the tones. Returns `None` without `spans` or a
    /// neutral curve.
    pub fn stock_fitted(&self, range: [f64; 3]) -> Option<Self> {
        let spans = self.spans?;
        let neutral = self.curves.get(self.curves.len() / 2)?;
        // per channel: (density above the film base, exposure position u) along the curve
        let maps: [Vec<(f64, f64)>; 3] = [0, 1, 2].map(|c| {
            let span = spans[c].max(0.05);
            let t_min = 10f64.powf(-span);
            let pts = &neutral.channels[c];
            let (x_last, y_last) = pts.last().copied().unwrap_or((1.0, 1.0));
            let mut m: Vec<(f64, f64)> = pts
                .iter()
                .map(|&(x, y)| {
                    let x = (x / x_last).clamp(0.0, 1.0);
                    let d = -(1.0 - x * (1.0 - t_min)).max(t_min).log10();
                    let u = (y / y_last).clamp(0.0, 1.0).powf(1.0 / 2.2);
                    (d, u)
                })
                .collect();
            m.dedup_by(|b, a| b.0 <= a.0);
            m
        });
        if maps.iter().any(|m| m.len() < 2) {
            return None;
        }
        // the generic profiles fit any density, so a copy of one goes on in a straight line
        // past its last point; a stock ends at its own densest level
        let from_generic = self.generic_range().is_some();
        let u_at = |c: usize, d: f64| -> f64 {
            let m = &maps[c];
            if d <= m[0].0 {
                return m[0].1;
            }
            for w in m.windows(2) {
                if d <= w[1].0 {
                    let t = (d - w[0].0) / (w[1].0 - w[0].0);
                    return w[0].1 + t * (w[1].1 - w[0].1);
                }
            }
            let (a, b) = (m[m.len() - 2], m[m.len() - 1]);
            if from_generic {
                b.1 + (d - b.0) / (b.0 - a.0) * (b.1 - a.1)
            } else {
                b.1
            }
        };
        let range = range.map(|r| r.clamp(0.002, 0.9));
        let frame_d = range.map(|r| -r.log10());
        let a = STANDARD_FITTED_CONTRAST;
        // a copy of the generic monochrome profile keeps that one's tone, a power curve:
        // its own curve already holds the exponent `MONOCHROME_CONTRAST`
        let power = (from_generic && self.is_monochrome)
            .then_some(MONOCHROME_FITTED_CONTRAST / MONOCHROME_CONTRAST);
        let mut p = Self::log_family(
            self.source.clone(),
            self.vendor.clone(),
            self.brand.clone(),
            self.film_type.clone(),
            range,
            self.is_monochrome,
            |uf, exp_g, c| {
                let (u0, u1) = (u_at(c, 0.0), u_at(c, frame_d[c]));
                let v = if u1 - u0 > 1e-6 {
                    ((u_at(c, uf * frame_d[c]) - u0) / (u1 - u0)).clamp(0.0, 1.0)
                } else {
                    uf
                };
                let v = v.powf(exp_g);
                if let Some(e) = power {
                    return v.powf(e);
                }
                let (p, q) = (v.powf(a), (1.0 - v).powf(a));
                if p + q > 0.0 { p / (p + q) } else { 0.0 }
            },
        );
        p.name.clone_from(&self.name);
        p.spans = self.spans;
        Some(p)
    }

    /// Five exposure curves of 21 points each: per channel, point `u = 0..1` sits at
    /// transmission `t_min^u` (a log curve over the channel's range) and its display value is
    /// `tone(u, exposure exponent, channel)`, stored linear (display ^ 2.2).
    #[allow(clippy::too_many_arguments)]
    fn log_family(
        source: impl Into<String>,
        vendor: impl Into<String>,
        brand: impl Into<String>,
        film_type: impl Into<String>,
        t_min: [f64; 3],
        is_monochrome: bool,
        tone: impl Fn(f64, f64, usize) -> f64,
    ) -> Self {
        const GAMMA_REF: f64 = 2.2;
        const STEPS: usize = 20;
        // 5 exposure curves spanning -3.0 EV .. +3.0 EV (neutral at index 2).
        const EXP_GAMMAS: [f64; 5] = [1.85, 1.38, 1.0, 0.72, 0.50];
        let vendor = vendor.into();
        let brand = brand.into();
        let film_type = film_type.into();
        let name = format!("{vendor} {brand} {film_type}");
        // up to 0.9: a frame-fitted range (`monochrome_fitted`) can be that thin
        let t_min = t_min.map(|t| t.clamp(0.002, 0.9));
        let curves = EXP_GAMMAS
            .iter()
            .map(|&exp_g| {
                let ch = [0, 1, 2].map(|c| {
                    (0..=STEPS)
                        .map(|k| {
                            let u = k as f64 / STEPS as f64;
                            let t_rel = t_min[c].powf(u);
                            let x = (1.0 - t_rel) / (1.0 - t_min[c]);
                            let y_disp = tone(u, exp_g, c).clamp(0.0, 1.0);
                            let y_lin = y_disp.powf(GAMMA_REF);
                            (x, y_lin)
                        })
                        .collect()
                });
                Curve { channels: ch }
            })
            .collect();
        Self {
            source: source.into(),
            vendor,
            brand,
            film_type,
            name,
            curves,
            is_monochrome,
            spans: None,
        }
    }

    /// Generic photographic negative profile (`Other / Other / <Standard>`,
    /// negative spec §4.2).
    pub fn standard() -> Self {
        Self::parametric(
            "EpsonV700",
            "Other",
            "Other",
            "<Standard>",
            STANDARD_RANGE,
            1.0,
            [1.0, 1.0, 1.0],
            false,
        )
    }

    /// Generic monochrome (B&W) negative profile (`Other / Other / <Monochrome>`).
    pub fn monochrome() -> Self {
        Self::parametric(
            "EpsonV700",
            "Other",
            "Other",
            "<Monochrome>",
            MONOCHROME_RANGE,
            MONOCHROME_CONTRAST,
            [1.0, 1.0, 1.0],
            true,
        )
    }

    /// The generic monochrome profile with its log curve over `range`, the transmission of
    /// the densest level relative to the film-base level (negative spec §5.2a, our
    /// addition). Given the frame's measured levels, the curve becomes a plain density
    /// mapping for that negative instead of assuming a fixed 1 : 0.012 (1.9 D) range. The
    /// fitted curve is flatter at the bright end, so it takes a higher contrast exponent
    /// ([`MONOCHROME_FITTED_CONTRAST`]) to keep the mid-tones where they were [I].
    pub fn monochrome_fitted(range: f64) -> Self {
        Self::parametric(
            "EpsonV700",
            "Other",
            "Other",
            "<Monochrome>",
            range,
            MONOCHROME_FITTED_CONTRAST,
            [1.0, 1.0, 1.0],
            true,
        )
    }

    /// True for the generic color profile, which may be fitted to a frame's ranges. A custom
    /// profile saved under its name has `spans` and is not generic.
    pub fn is_generic_standard(&self) -> bool {
        !self.is_monochrome
            && self.vendor == "Other"
            && self.film_type == "<Standard>"
            && self.spans.is_none()
    }

    /// True for the generic monochrome profile, which may be fitted to a frame's range.
    pub fn is_generic_monochrome(&self) -> bool {
        self.is_monochrome
            && self.vendor == "Other"
            && self.film_type == "<Monochrome>"
            && self.spans.is_none()
    }

    /// The density range of the generic profile this custom one was made from, told by its
    /// `spans` ([`Profile::custom_base`]); `None` for profiles made from a stock.
    fn generic_range(&self) -> Option<f64> {
        let spans = self.spans?;
        let range = if self.is_monochrome {
            MONOCHROME_RANGE
        } else {
            STANDARD_RANGE
        };
        let span = -range.log10();
        spans
            .iter()
            .all(|v| (v - span).abs() < 1e-6)
            .then_some(range)
    }
}

/// Per-channel RGB triple.
pub type Rgb = [f64; 3];

/// Inversion settings (§1). Levels are in [0, 1] of the raw 16-bit range.
#[derive(Debug, Clone, PartialEq)]
pub struct Settings {
    /// Position in the profile's curve family (§3.2), "exposure".
    pub curve_value: f64,
    /// Output gamma in `[0.2, 5.0]`; also the curve space (§1, §5.2).
    pub gamma_out: f64,
    /// Auto-mode clip fraction per end of the histogram in `[0, 0.001]` (§1, §5.4).
    /// Default is `0.16 × 0.001 = 0.00016` (0.016 % per end; UI shows "16").
    pub tolerance: f64,
    /// Densest raw level (maps to `target_black`).
    pub mask_black: Rgb,
    /// Film-base raw level (maps to `target_white`).
    pub mask_white: Rgb,
    /// Output level for the densest point (1 = positive white).
    pub target_black: Rgb,
    /// Output level for the film base (0 = positive black).
    pub target_white: Rgb,
    /// Per-channel neutralise gains (§5.3).
    pub neutralize: Rgb,
    /// Highlight shoulder (§5.4a, our addition): raw levels denser than `mask_black` roll
    /// off smoothly from `target_black` towards full white instead of all mapping to
    /// `target_black`. The roll-off constant is this fraction of the
    /// `mask_white − mask_black` range; 0 keeps the flat clip.
    pub shoulder: f64,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            curve_value: 0.5,
            gamma_out: 2.2,
            tolerance: DEFAULT_TOLERANCE,
            mask_black: [0.0; 3],
            mask_white: [1.0; 3],
            target_black: [1.0; 3],
            target_white: [0.0; 3],
            neutralize: [1.0; 3],
            shoulder: 0.0,
        }
    }
}

/// Render one curve into the table segment `lo..=hi` as values of `S` (§5.2 steps 1–4).
///
/// - Curves with ≥ 3 distinct points use the cubic spline (§5.5).
/// - Valid curves with `< 3` points (such as the 2-point `(Linear)` profile) bypass the
///   spline and evaluate the exact analytic power curve `S[k] = (k / span)^(1/γ)` (§5.2
///   step 4).
/// - Returns `None` only when the curve has no points or degenerate last coordinates.
fn render_segment(points: &[(f64, f64)], lo: usize, hi: usize, gamma: f64) -> Option<Vec<f32>> {
    let &(xl, yl) = points.last()?;
    if xl <= 0.0 || yl <= 0.0 {
        return None;
    }
    let span = (hi - lo) as f64;
    let g = if gamma > 0.0 { gamma } else { 1.0 };
    let mut pts: Vec<(f32, f32)> = Vec::with_capacity(points.len());
    for &(x, y) in points {
        let xx = span * (x / xl).clamp(0.0, 1.0);
        let yy = (y / yl).max(0.0).powf(1.0 / g).clamp(0.0, 1.0);
        if let Some(last) = pts.last_mut()
            && (f64::from(last.0) - xx).abs() <= 1e-5 * xx.abs().max(f64::from(last.0).abs())
        {
            last.1 = yy as f32;
            continue;
        }
        pts.push((xx as f32, yy as f32));
    }
    if pts.len() < 3 {
        let inv_g = 1.0 / g;
        let len = hi - lo + 1;
        return Some(
            (0..len)
                .map(|k| ((k as f64 / span).powf(inv_g).clamp(0.0, 1.0)) as f32)
                .collect(),
        );
    }
    Some(spline::sample(&pts, hi - lo + 1, 1.0))
}

/// Build the table for channel `c` (§5.1–§5.3). Entries are output levels 0..=65535.
pub fn build_table(c: usize, set: &Settings, profile: &Profile) -> Vec<u16> {
    let top = (M - 1) as f64;
    let a = top * set.mask_black[c].clamp(0.0, 1.0);
    let b = top * set.mask_white[c].clamp(0.0, 1.0);
    let tb = top * set.target_black[c];
    let tw = top * set.target_white[c];
    let lo = a.ceil() as usize;
    let hi = b.floor() as usize;

    let mut t = vec![0f64; M];
    if hi <= lo {
        for (i, v) in t.iter_mut().enumerate() {
            *v = (M - 1 - i) as f64;
        }
        return to_u16(&t);
    }
    // §5.4a shoulder: denser than the densest level, approach white smoothly
    let k = set.shoulder.max(0.0) * (b - a);
    let below = |i: usize| {
        if k > 0.0 && tb < top {
            tb + (top - tb) * (1.0 - (-(a - i as f64).max(0.0) / k).exp())
        } else {
            tb
        }
    };
    for (i, v) in t.iter_mut().enumerate() {
        *v = if i < lo {
            below(i)
        } else if i > hi {
            tw
        } else {
            tb + (i as f64 - a) * (tw - tb) / (b - a)
        };
    }

    // §3.2 / §5.2: pick or blend curves, rendered as separate segments.
    let n = profile.curves.len();
    if n > 0 {
        let pos = (n - 1) as f64 * set.curve_value.clamp(0.0, 1.0);
        let i0 = pos.floor() as usize;
        let f = pos - i0 as f64;
        let seg = |k: usize| render_segment(&profile.curves[k].channels[c], lo, hi, set.gamma_out);
        let s = match (seg(i0), f > 0.0 && i0 + 1 < n) {
            (Some(s0), true) => seg(i0 + 1).map(|s1| {
                s0.iter()
                    .zip(&s1)
                    .map(|(&p, &q)| ((1.0 - f) * f64::from(p) + f * f64::from(q)) as f32)
                    .collect::<Vec<_>>()
            }),
            (s0, _) => s0,
        };
        if let Some(s) = s {
            for i in lo..=hi {
                let v = f64::from(s[hi - i]);
                t[i] = tb + (tw - tb) * (1.0 - v).clamp(0.0, 1.0);
            }
        }
    }

    // §5.3 neutralise gain
    let nf = set.neutralize[c];
    if nf != 1.0 {
        for (i, v) in t.iter_mut().enumerate().take(hi).skip(lo + 1) {
            let u = (i - lo) as f64 / (hi - lo) as f64;
            let w = 1.0 - (1.0 - u).powi(4);
            *v = (*v * (1.0 + (nf - 1.0) * w)).clamp(0.0, top);
        }
    }
    to_u16(&t)
}

/// Table entries are stored rounded to nearest [I].
fn to_u16(t: &[f64]) -> Vec<u16> {
    t.iter()
        .map(|&v| v.round().clamp(0.0, 65535.0) as u16)
        .collect()
}

/// The three tables for `set` and `profile`.
pub fn build_tables(set: &Settings, profile: &Profile) -> [Vec<u16>; 3] {
    [0, 1, 2].map(|c| build_table(c, set, profile))
}

/// A channel's curve points for a single-channel (B&W) image: the average of the R, G and
/// B points (§5.2 step 1). Our points are floats, so this is the plain mean. Curves whose
/// channels have different point counts (possible in our format) use the green channel's points [I].
fn mono_points(curve: &Curve) -> Vec<(f64, f64)> {
    let [r, g, b] = &curve.channels;
    if r.len() != g.len() || g.len() != b.len() {
        return g.clone();
    }
    r.iter()
        .zip(g)
        .zip(b)
        .map(|((r, g), b)| ((r.0 + g.0 + b.0) / 3.0, (r.1 + g.1 + b.1) / 3.0))
        .collect()
}

/// The single table for a one-channel (B&W) image (§5.2 step 1, §5.4): the averaged curve
/// points with the channel-0 levels, targets and neutralise gain.
pub fn build_mono_table(set: &Settings, profile: &Profile) -> Vec<u16> {
    let mono = Profile {
        curves: profile
            .curves
            .iter()
            .map(|c| {
                let p = mono_points(c);
                Curve {
                    channels: [p.clone(), p.clone(), p],
                }
            })
            .collect(),
        ..profile.clone()
    };
    build_table(0, set, &mono)
}

/// The tables for an image with `channels` channels: the per-channel tables for RGB, or the
/// single-channel table (repeated) for grey input.
pub fn tables_for(channels: u8, set: &Settings, profile: &Profile) -> [Vec<u16>; 3] {
    if channels == 1 {
        let t = build_mono_table(set, profile);
        [t.clone(), t.clone(), t]
    } else {
        build_tables(set, profile)
    }
}

/// Apply per-channel tables to an RGB image, or `tables[0]` to a grey image (build the
/// tables with [`tables_for`] so a grey image gets the single-channel table).
pub fn apply(img: &Image16, tables: &[Vec<u16>; 3]) -> Image16 {
    let mut out = img.clone();
    match img.channels() {
        1 => out
            .data_mut()
            .par_iter_mut()
            .for_each(|v| *v = tables[0][*v as usize]),
        _ => out.data_mut().par_chunks_mut(3).for_each(|p| {
            for c in 0..3 {
                p[c] = tables[c][p[c] as usize];
            }
        }),
    }
    out
}

/// Result of auto detection (§5.4 steps 2–3).
#[derive(Debug, Clone, PartialEq)]
pub struct AutoLevels {
    pub shad: Rgb,
    pub high: Rgb,
    pub black: Rgb,
    pub white: Rgb,
}

/// Auto mode (§5.4): histogram levels, then the extreme in-range pixels become the mask
/// black and white points. `margin` shrinks the region (the whole image) towards its
/// centre by that fraction (`AutoFrameInset`, default `0.10`, clamped to `[0.0, 0.8]`).
///
/// A grey image is analysed as one channel (§5.4 step 2); its result is repeated in all
/// three entries so the channel-0 settings the single-channel table reads are filled.
pub fn auto_levels(img: &Image16, tolerance: f64, margin: f64) -> Option<AutoLevels> {
    let (w, h) = (img.width() as usize, img.height() as usize);
    let ch = usize::from(img.channels());
    if w * h <= 1 || (ch != 1 && ch != 3) {
        return None;
    }
    let m = margin.clamp(0.0, MAX_MARGIN);
    let (x0, x1) = (
        (w as f64 * m / 2.0) as usize,
        (w as f64 * (1.0 - m / 2.0)) as usize,
    );
    let (y0, y1) = (
        (h as f64 * m / 2.0) as usize,
        (h as f64 * (1.0 - m / 2.0)) as usize,
    );
    let d = img.data();
    let region = || (y0..y1).flat_map(move |y| (x0..x1).map(move |x| y * w + x));

    let mut hist = vec![vec![0u64; M]; ch];
    for i in region() {
        for (c, hc) in hist.iter_mut().enumerate() {
            hc[d[ch * i + c] as usize] += 1;
        }
    }
    let total = ((x1 - x0) * (y1 - y0)) as f64;
    let clip = tolerance * (total - 1.0);
    let mut low = vec![0.0; ch];
    let mut high = vec![0.0; ch];
    for c in 0..ch {
        let mut acc = 0u64;
        let lo_bin = hist[c].iter().position(|&n| {
            acc += n;
            acc as f64 > clip
        });
        acc = 0;
        let hi_bin = hist[c].iter().rposition(|&n| {
            acc += n;
            acc as f64 > clip
        });
        low[c] = lo_bin.unwrap_or(0) as f64 / (M - 1) as f64;
        high[c] = hi_bin.unwrap_or(M - 1) as f64 / (M - 1) as f64;
    }

    let mut best_lo = (f64::MAX, vec![0.0; ch]);
    let mut best_hi = (f64::MIN, vec![1.0; ch]);
    for i in region() {
        let v: Vec<f64> = (0..ch)
            .map(|c| f64::from(d[ch * i + c]) / (M - 1) as f64)
            .collect();
        let mut sum = 0.0;
        let mut ok = true;
        for c in 0..ch {
            let span = high[c] - low[c];
            let t = if span > 0.0 {
                (v[c] - low[c]) / span
            } else {
                0.0
            };
            if !(0.0..=1.0).contains(&t) {
                ok = false;
                break;
            }
            sum += t;
        }
        if !ok {
            continue;
        }
        let mean = sum / ch as f64;
        if mean < best_lo.0 {
            best_lo = (mean, v.clone());
        }
        if mean > best_hi.0 {
            best_hi = (mean, v);
        }
    }
    let rgb = |v: &[f64]| -> Rgb { [0, 1, 2].map(|c| v[c.min(ch - 1)]) };
    Some(AutoLevels {
        shad: rgb(&low),
        high: rgb(&high),
        black: rgb(&best_lo.1),
        white: rgb(&best_hi.1),
    })
}

/// Auto-neutralise (§5.4 step 4): convert with the current settings, measure each
/// channel's unweighted arithmetic mean over the positive, and set
/// `neutralize_c = median / mean_c`.
///
/// Skipped for single-channel (B&W) images, which keep gains of 1 (§5.4 step 4).
pub fn auto_neutralize(img: &Image16, set: &Settings, profile: &Profile) -> Rgb {
    if img.channels() != 3 {
        return [1.0; 3];
    }
    let mut s = set.clone();
    s.neutralize = [1.0; 3];
    let pos = apply(img, &build_tables(&s, profile));
    let n = (pos.width() * pos.height()) as f64;
    let mut mean = [0.0f64; 3];
    for p in pos.data().as_chunks::<3>().0 {
        for c in 0..3 {
            mean[c] += f64::from(p[c]);
        }
    }
    for m in &mut mean {
        *m /= n;
    }
    let mut sorted = mean;
    sorted.sort_by(f64::total_cmp);
    let med = sorted[1];
    mean.map(|m| if m > 0.0 { med / m } else { 1.0 })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shoulder_rolls_off_beyond_the_densest_level() {
        let base = Settings {
            mask_black: [0.02; 3],
            mask_white: [0.12; 3],
            target_black: [0.97; 3],
            ..Default::default()
        };
        let flat = build_table(0, &base, &Profile::monochrome());
        let soft = build_table(
            0,
            &Settings {
                shoulder: 0.03,
                ..base.clone()
            },
            &Profile::monochrome(),
        );
        let at = |t: &[u16], raw: f64| f64::from(t[(raw * 65535.0) as usize]) / 65535.0;
        // flat clip: everything denser than the level sits at the same value
        assert!((at(&flat, 0.019) - at(&flat, 0.010)).abs() < 1e-4);
        // shoulder: still rising towards white, never past it, unchanged inside the range
        let (a, b, c) = (at(&soft, 0.0195), at(&soft, 0.018), at(&soft, 0.005));
        assert!(0.97 < a && a < b && b < c && c <= 1.0, "{a} {b} {c}");
        assert_eq!(
            soft[(0.05 * 65535.0) as usize],
            flat[(0.05 * 65535.0) as usize]
        );
    }

    #[test]
    fn fitted_monochrome_is_flatter_at_the_bright_end_of_a_thin_negative() {
        // a thin negative: densest level only 1 : 0.42 of the film base (about 0.38 D)
        let set = Settings {
            mask_black: [0.05; 3],
            mask_white: [0.12; 3],
            ..Default::default()
        };
        let fixed = build_table(0, &set, &Profile::monochrome());
        let fitted = build_table(0, &set, &Profile::monochrome_fitted(0.05 / 0.12));
        let at = |t: &[u16], raw: f64| f64::from(t[(raw * 65535.0) as usize]) / 65535.0;
        // slope over the first 5 % above the densest level: grain there is amplified less
        let slope = |t: &[u16]| at(t, 0.05) - at(t, 0.0535);
        assert!(
            slope(&fitted) < 0.7 * slope(&fixed),
            "{} {}",
            slope(&fitted),
            slope(&fixed)
        );
        // both still run from film base (dark) to the densest level (bright)
        for t in [&fixed, &fitted] {
            assert!(at(t, 0.12) < 0.01 && at(t, 0.05) > 0.99);
        }
        assert!(Profile::monochrome_fitted(0.4).is_generic_monochrome());
        assert!(!Profile::standard().is_generic_monochrome());
    }

    #[test]
    fn fitted_standard_is_an_s_curve_per_channel() {
        // each channel spans its own range: red 0.9 D, green 1.1 D, blue 1.4 D
        let range = [0.125, 0.075, 0.039];
        let p = Profile::standard_fitted(range);
        assert!(p.is_generic_standard() && !p.is_monochrome);
        let neutral = &p.curves[2];
        for c in 0..3 {
            let pts = &neutral.channels[c];
            // the last point is the channel's densest level, at x = 1
            assert!((pts[20].0 - 1.0).abs() < 1e-9);
            // halfway in density sits at mid-grey (display 0.5, linear 0.5^2.2)
            let half = range[c].sqrt();
            let x_half = (1.0 - half) / (1.0 - range[c]);
            assert!((pts[10].0 - x_half).abs() < 1e-9);
            assert!((pts[10].1 - 0.5_f64.powf(2.2)).abs() < 1e-9);
            // S-shape: darker than a straight line below the middle, lighter above
            let disp = |i: usize| pts[i].1.powf(1.0 / 2.2);
            assert!(
                disp(5) < 0.25 && disp(15) > 0.75,
                "{} {}",
                disp(5),
                disp(15)
            );
        }
        assert!(!Profile::monochrome().is_generic_standard());
    }

    #[test]
    fn stock_fitting_follows_each_layer_curve() {
        // a "stock" whose layers are straight lines in density over 2 D gives the generic
        // fitted curve exactly
        let mut straight = Profile::parametric_rgb(
            "EpsonV700",
            "Test",
            "Straight",
            "100",
            [0.01; 3],
            1.0,
            [1.0; 3],
            false,
        );
        assert!(straight.stock_fitted([0.1; 3]).is_none(), "needs spans");
        straight.spans = Some([2.0; 3]);
        let range = [0.125, 0.075, 0.039];
        let fitted = straight.stock_fitted(range).unwrap();
        let generic = Profile::standard_fitted(range);
        for c in 0..3 {
            for (a, b) in fitted.curves[2].channels[c]
                .iter()
                .zip(&generic.curves[2].channels[c])
            {
                assert!(
                    (a.0 - b.0).abs() < 1e-9 && (a.1 - b.1).abs() < 1e-3,
                    "{a:?} {b:?}"
                );
            }
        }
        // a layer with a toe (density rising slowly at first) maps the thin end of the frame
        // to more exposure: its shadows come out lighter than the straight layer's
        let mut toe = straight.clone();
        for curve in &mut toe.curves {
            for p in &mut curve.channels[0] {
                let u = p.1.powf(1.0 / 2.2);
                let d = 2.0 * u * u; // density grows as u^2 near the film base
                p.0 = (1.0 - 10f64.powf(-d)) / (1.0 - 0.01);
            }
        }
        let t = toe.stock_fitted([0.1; 3]).unwrap();
        let s = straight.stock_fitted([0.1; 3]).unwrap();
        let disp = |p: &Profile, c: usize, i: usize| p.curves[2].channels[c][i].1.powf(1.0 / 2.2);
        assert!(disp(&t, 0, 5) > disp(&s, 0, 5) + 0.05);
        assert!((disp(&t, 1, 5) - disp(&s, 1, 5)).abs() < 1e-9);
    }

    #[test]
    fn degenerate_mask_gives_plain_inversion() {
        let set = Settings {
            mask_black: [0.6; 3],
            mask_white: [0.4; 3],
            ..Settings::default()
        };
        let t = build_table(0, &set, &Profile::linear());
        assert_eq!((t[0], t[65535], t[1000]), (65535, 0, 64535));
    }

    #[test]
    fn endpoints_clip_to_targets() {
        let set = Settings {
            mask_black: [0.1; 3],
            mask_white: [0.5; 3],
            ..Settings::default()
        };
        let t = build_table(0, &set, &Profile::linear());
        assert_eq!(t[0], 65535); // denser than black point → white
        assert_eq!(t[40000], 0); // clearer than film base → black
        assert_eq!(t[(0.5 * 65535.0f64).floor() as usize], 0);
    }

    #[test]
    fn linear_profile_is_gamma_encoded_inversion() {
        let set = Settings::default(); // B = 0, W = 1, γ = 2.2
        let t = build_table(1, &set, &Profile::linear());
        // raw = 1 − p  ⇒ output ≈ p^(1/2.2)
        for p in [0.1f64, 0.25, 0.5, 0.9] {
            let raw = ((1.0 - p) * 65535.0).round() as usize;
            let want = p.powf(1.0 / 2.2) * 65535.0;
            let got = f64::from(t[raw]);
            assert!(
                (got - want).abs() < 0.002 * 65535.0,
                "p {p}: {got} vs {want}"
            );
        }
        // monotonic decreasing in raw
        assert!(t.windows(2).all(|w| w[0] >= w[1]));
    }

    #[test]
    fn orange_mask_is_removed_per_channel() {
        // Film base differs per channel; after inversion the base is black in all.
        let set = Settings {
            mask_white: [0.8, 0.5, 0.3],
            mask_black: [0.05, 0.03, 0.02],
            ..Settings::default()
        };
        let tables = build_tables(&set, &Profile::linear());
        let base = [0.8, 0.5, 0.3].map(|v: f64| (v * 65535.0) as usize);
        for c in 0..3 {
            assert!(tables[c][base[c]] < 300);
        }
    }

    #[test]
    fn neutralise_ramps_from_dense_end() {
        let mut set = Settings {
            mask_black: [0.0; 3],
            mask_white: [1.0; 3],
            ..Settings::default()
        };
        let plain = build_table(0, &set, &Profile::linear());
        set.neutralize = [0.5, 1.0, 1.0];
        let t = build_table(0, &set, &Profile::linear());
        assert_eq!(t[0], plain[0]); // densest point untouched
        let mid = 40000;
        assert!(f64::from(t[mid]) < 0.6 * f64::from(plain[mid]));
    }

    #[test]
    fn auto_finds_base_and_densest() {
        // 10×10: film base at (0.7, 0.4, 0.25), one dense pixel, rest in between.
        let mut d = Vec::new();
        for i in 0..100 {
            let v: [f64; 3] = match i {
                0..=49 => [0.7, 0.4, 0.25],
                50 => [0.05, 0.03, 0.02],
                _ => [0.4, 0.2, 0.12],
            };
            d.extend(v.map(|x| (x * 65535.0) as u16));
        }
        let img = Image16::from_vec(10, 10, 3, d).unwrap();
        let a = auto_levels(&img, 0.0, 0.0).unwrap();
        assert!((a.white[0] - 0.7).abs() < 1e-3);
        assert!((a.black[2] - 0.02).abs() < 1e-3);
    }

    #[test]
    fn standard_profile_is_monotonic_and_logarithmic() {
        let set = Settings::default();
        let t = build_table(0, &set, &Profile::standard());
        assert_eq!(t[0], 65535);
        assert_eq!(t[65535], 0);
        // Strictly non-increasing from dense negative (0) to clear film base (65535).
        assert!(t.windows(2).all(|w| w[0] >= w[1]));
        // 1 stop above clear film base (50% transmission) should stay a dark shadow (< 25%),
        // unlike linear transmission inversion which lifts it to ~73%.
        let one_stop_shadow = f64::from(t[32768]) / 65535.0;
        assert!(
            (0.10..=0.22).contains(&one_stop_shadow),
            "unexpected 1-stop shadow level: {one_stop_shadow:.3}"
        );
    }
    fn three_curve_profile() -> Profile {
        // distinct per-channel curves so the mono average differs from each channel
        let c = |k: f64| vec![(0.0, 0.0), (0.3, 0.2 * k), (0.7, 0.5 + 0.1 * k), (1.0, 1.0)];
        Profile {
            curves: vec![Curve {
                channels: [c(0.5), c(1.0), c(1.5)],
            }],
            ..Profile::linear()
        }
    }

    #[test]
    fn mono_table_uses_the_averaged_curve_points() {
        let set = Settings {
            mask_black: [0.1, 0.9, 0.9],
            mask_white: [0.8, 0.95, 0.95],
            ..Settings::default()
        };
        let p = three_curve_profile();
        let avg = vec![(0.0, 0.0), (0.3, 0.2), (0.7, 0.6), (1.0, 1.0)];
        let want = build_table(
            0,
            &set,
            &Profile {
                curves: vec![Curve {
                    channels: [avg.clone(), avg.clone(), avg],
                }],
                ..p.clone()
            },
        );
        // channel-0 levels are used, not channels 1 or 2
        assert_eq!(build_mono_table(&set, &p), want);
        assert_ne!(build_mono_table(&set, &p), build_table(0, &set, &p));
    }

    #[test]
    fn grey_image_inverts_through_the_mono_table() {
        let set = Settings {
            mask_black: [0.1; 3],
            mask_white: [0.8; 3],
            ..Settings::default()
        };
        let p = three_curve_profile();
        let img = Image16::from_vec(3, 1, 1, vec![1000, 30000, 60000]).unwrap();
        let t = tables_for(1, &set, &p);
        let out = apply(&img, &t);
        let mono = build_mono_table(&set, &p);
        let want: Vec<u16> = img.data().iter().map(|&v| mono[v as usize]).collect();
        assert_eq!(out.data(), want.as_slice());
        assert_eq!(out.channels(), 1);
    }

    #[test]
    fn grey_auto_levels_match_an_rgb_image_with_equal_channels() {
        let vals: Vec<u16> = (0..400u32)
            .map(|i| (i * 157 % 60000) as u16 + 2000)
            .collect();
        let grey = Image16::from_vec(20, 20, 1, vals.clone()).unwrap();
        let rgb =
            Image16::from_vec(20, 20, 3, vals.iter().flat_map(|&v| [v, v, v]).collect()).unwrap();
        let a = auto_levels(&grey, DEFAULT_TOLERANCE, DEFAULT_MARGIN).unwrap();
        let b = auto_levels(&rgb, DEFAULT_TOLERANCE, DEFAULT_MARGIN).unwrap();
        assert_eq!(a, b);
    }

    #[test]
    fn grey_image_skips_auto_neutralise() {
        let img = Image16::from_vec(2, 2, 1, vec![5000, 20000, 40000, 60000]).unwrap();
        let g = auto_neutralize(&img, &Settings::default(), &Profile::standard());
        assert_eq!(g, [1.0; 3]);
    }
}
