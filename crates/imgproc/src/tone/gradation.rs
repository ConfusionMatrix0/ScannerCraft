//! The Gradation filter's table builder (tone spec §2.1–§2.5).
//!
//! All tone shaping is float32; levels positions use round-half-up.

use super::{L, N};
use crate::negative::spline;

/// Settings for one channel (tone spec §2.1). Values are fractions of full scale.
#[derive(Debug, Clone, PartialEq)]
pub struct ChannelTone {
    /// −1..1, constant lift.
    pub brightness: f32,
    /// −1..1, S-curve around 0.5.
    pub contrast: f32,
    /// −1.5..1.5; positive darkens the midtones.
    pub midtone: f32,
    /// −1..1, upper half.
    pub highlight: f32,
    /// −1..1, lower half.
    pub shadow: f32,
    /// Nine user curve points (x, y), or `None` for the straight line.
    pub curve: Option<[(f32, f32); 9]>,
    /// Bit k keeps curve point k; points 0 and 8 are always kept.
    pub curve_mask: u16,
    /// Input levels (black/white limit), 0..1.
    pub black_limit: f32,
    pub white_limit: f32,
    /// Output levels (target black/white), 0..1.
    pub target_black: f32,
    pub target_white: f32,
    /// Tail values below the black limit / above the white limit, 0..1 [I: tone spec Q2].
    pub range_black: f32,
    pub range_white: f32,
    /// Three-zone color correction: shadow, mid, highlight (before the global strength).
    pub zone_cc: [f32; 3],
    /// Up to four anchors (x, v): the tone at input level v is moved to position x.
    pub anchors: [(f32, f32); 4],
    /// Darkest / brightest input positions to pin to the targets; negative = none.
    pub extreme_black: f32,
    pub extreme_white: f32,
}

impl Default for ChannelTone {
    fn default() -> Self {
        Self {
            brightness: 0.0,
            contrast: 0.0,
            midtone: 0.0,
            highlight: 0.0,
            shadow: 0.0,
            curve: None,
            curve_mask: 0x1FF,
            black_limit: 0.0,
            white_limit: 1.0,
            target_black: 0.0,
            target_white: 1.0,
            range_black: 0.0,
            range_white: 1.0,
            zone_cc: [0.0; 3],
            anchors: [(0.0, 0.0); 4],
            extreme_black: -1.0,
            extreme_white: -1.0,
        }
    }
}

impl ChannelTone {
    /// Range validation (tone spec §2.1): values outside their range are reset to 0;
    /// the curve's end points are always enabled.
    pub fn validate(&mut self) {
        let fix = |v: &mut f32, lo: f32, hi: f32| {
            if !(lo..=hi).contains(v) {
                *v = 0.0;
            }
        };
        fix(&mut self.brightness, -1.0, 1.0);
        fix(&mut self.contrast, -1.0, 1.0);
        fix(&mut self.midtone, -1.5, 1.5);
        fix(&mut self.highlight, -1.0, 1.0);
        fix(&mut self.shadow, -1.0, 1.0);
        for v in [
            &mut self.black_limit,
            &mut self.white_limit,
            &mut self.target_black,
            &mut self.target_white,
            &mut self.range_black,
            &mut self.range_white,
        ] {
            fix(v, 0.0, 1.0);
        }
        self.curve_mask |= 0x101;
    }
}

/// The whole filter: per-channel settings plus the feature switches (tone spec §2.2).
#[derive(Debug, Clone, PartialEq)]
pub struct Gradation {
    pub channels: [ChannelTone; 3],
    /// Tone group (brightness, contrast, midtone, highlight, shadow, user curve).
    pub tone_on: bool,
    /// Levels (limits, targets, ranges).
    pub levels_on: bool,
    /// Three-zone color correction.
    pub zone_cc_on: bool,
    /// Anchor remapping.
    pub anchors_on: bool,
    /// Selects the second midtone shape.
    pub midtone_shape: bool,
    /// Global strength multiplying the three-zone values.
    pub zone_cc_strength: f32,
}

impl Default for Gradation {
    fn default() -> Self {
        Self {
            channels: Default::default(),
            tone_on: true,
            levels_on: true,
            zone_cc_on: true,
            anchors_on: true,
            midtone_shape: false,
            zone_cc_strength: 1.0,
        }
    }
}

impl Gradation {
    /// The same settings for all three channels.
    pub fn uniform(ch: ChannelTone) -> Self {
        Self {
            channels: [ch.clone(), ch.clone(), ch],
            ..Self::default()
        }
    }

    /// Build the three float tables (tone spec §2.4, §2.7).
    pub fn tables(&self) -> [Vec<f32>; 3] {
        [0, 1, 2].map(|c| self.table(c))
    }

    /// Build the table of channel `c`, with the feature gating applied.
    pub fn table(&self, c: usize) -> Vec<f32> {
        let mut p = self.channels[c].clone();
        p.validate();
        if !self.tone_on {
            p.brightness = 0.0;
            p.contrast = 0.0;
            p.midtone = 0.0;
            p.highlight = 0.0;
            p.shadow = 0.0;
            p.curve = None;
        }
        if !self.levels_on {
            (p.black_limit, p.white_limit) = (0.0, 1.0);
            (p.target_black, p.target_white) = (0.0, 1.0);
            (p.range_black, p.range_white) = (0.0, 1.0);
        }
        if !self.zone_cc_on {
            p.zone_cc = [0.0; 3];
        }
        if !self.anchors_on {
            p.anchors = [(0.0, 0.0); 4];
        }
        let cc = p.zone_cc.map(|v| v * self.zone_cc_strength);
        build_table(&p, cc, self.midtone_shape)
    }
}

fn approx(a: f32, b: f32) -> bool {
    (a - b).abs() <= 1e-5 * a.abs().max(b.abs())
}

/// Tone shaping at one control point (tone spec §2.3). `cc` = (shadow, mid, highlight),
/// already scaled by the global strength.
pub fn tone_at_point(x: f32, mut y: f32, p: &ChannelTone, cc: [f32; 3], shape: bool) -> f32 {
    let w = |v: f32| (v.abs() * 0.75 + 0.5) * v * 0.63;
    let [s, m, h] = cc;
    if approx(s, m) && approx(m, h) && approx(s, h) {
        if 0.0 < x && x < 1.0 {
            y += w(h) * (0.25 - (x - 0.5) * (x - 0.5));
        }
    } else {
        if s != 0.0 && 0.0 < x && x < 0.5 {
            y += (0.25 - (x - 0.25).abs()) * w(s);
        }
        if m != 0.0 && 0.25 < x && x < 0.75 {
            y += (0.25 - (x - 0.5).abs()) * w(m);
        }
        if h != 0.0 && 0.5 < x && x < 1.0 {
            y += (0.25 - (x - 0.75).abs()) * w(h);
        }
    }
    let inner = 0.0 < x && x < 1.0;
    if p.brightness != 0.0 {
        y += p.brightness * 0.392_156_87;
    }
    if p.contrast != 0.0 && inner {
        y += (x - 0.5) * x * (1.0 - x) * 2.2 * p.contrast;
    }
    if p.midtone != 0.0 && inner {
        if shape {
            y -= (2.0 - x) * x * (1.0 - x) * 0.45 * p.midtone;
        } else {
            y -= x * (1.0 - x) * 0.75 * p.midtone;
        }
    }
    if p.highlight != 0.0 && 0.5 < x && x < 1.0 {
        y += (x - 0.5) * x * (1.0 - x) * 2.2 * p.highlight;
    }
    if p.shadow != 0.0 && 0.0 < x && x < 0.5 {
        y += (x - 0.5) * x * (1.0 - x) * 2.2 * p.shadow;
    }
    y.clamp(0.0, 1.0)
}

/// `(int)(x + 0.5)`.
fn round_hu(x: f64) -> i64 {
    (x + 0.5) as i64
}

fn valid_pair(lo: f32, hi: f32) -> bool {
    lo >= 0.0 && hi > lo && hi <= 1.0
}

/// Active anchors (tone spec §2.5), sorted by x with duplicate x dropped.
fn active_anchors(p: &ChannelTone) -> Vec<(f32, f32)> {
    let mut a: Vec<(f32, f32)> = p
        .anchors
        .iter()
        .copied()
        .filter(|&(x, v)| {
            x != 0.0 && v != 0.0 && p.black_limit <= x - 0.01 && x + 0.01 <= p.white_limit
        })
        .collect();
    a.sort_by(|l, r| l.0.total_cmp(&r.0));
    a.dedup_by(|l, r| l.0 == r.0);
    a
}

/// Build one channel's table (tone spec §2.4): N float entries, output levels 0..=65535.
pub fn build_table(p: &ChannelTone, cc: [f32; 3], shape: bool) -> Vec<f32> {
    // control points
    let base: [(f32, f32); 9] = match p.curve {
        Some(c) => c,
        None => std::array::from_fn(|k| (k as f32 / 8.0, k as f32 / 8.0)),
    };
    let pts: Vec<(f32, f32)> = base
        .iter()
        .enumerate()
        .filter(|&(k, _)| k == 0 || k == 8 || p.curve_mask & (1 << k) != 0)
        .map(|(_, &(x, y))| (x, tone_at_point(x, y, p, cc, shape)))
        .collect();

    let anchors = active_anchors(p);
    let plain = p.black_limit == 0.0
        && p.white_limit == 1.0
        && p.target_black == 0.0
        && p.target_white == 1.0
        && p.range_black == 0.0
        && p.range_white == 1.0
        && anchors.is_empty();
    let invalid = !valid_pair(p.black_limit, p.white_limit)
        || !valid_pair(p.target_black, p.target_white)
        || !valid_pair(p.range_black, p.range_white);

    let lf = L as f32;
    let lo = round_hu(L * f64::from(p.black_limit)) as usize;
    let hi = round_hu(L * f64::from(p.white_limit)) as usize;
    let mut t = if plain || invalid || hi <= lo {
        // Case A
        spline::sample(&pts, N, lf)
    } else {
        // Case B: levels
        let yb = lf * p.target_black;
        let yw = lf * p.target_white;
        let mut u = spline::sample(&pts, hi - lo + 1, yw - yb);
        if !anchors.is_empty() {
            anchor_remap(&mut u, &anchors, lo, hi, yw - yb);
        }
        let mut t = vec![0f32; N];
        for (j, v) in u.iter().enumerate() {
            t[lo + j] = yb + v;
        }
        let descending = pts.last().unwrap().1 < pts[0].1;
        let (a, b) = if descending {
            (p.range_white, p.range_black)
        } else {
            (p.range_black, p.range_white)
        };
        let (tlo, thi) = (t[lo], t[hi]);
        for (i, v) in t.iter_mut().enumerate().take(lo) {
            let s = i as f32 / lo as f32;
            *v = s * tlo + (1.0 - s) * lf * a;
        }
        let tail = (N - 1 - hi) as f32;
        for (i, v) in t.iter_mut().enumerate().skip(hi + 1) {
            let s = (N - 1 - i) as f32 / tail;
            *v = s * thi + (1.0 - s) * lf * b;
        }
        t
    };

    // extreme pinning
    let yb = lf
        * if valid_pair(p.target_black, p.target_white) {
            p.target_black
        } else {
            0.0
        };
    let yw = lf
        * if valid_pair(p.target_black, p.target_white) {
            p.target_white
        } else {
            1.0
        };
    if p.extreme_black >= 0.0 {
        let i = round_hu(L * f64::from(p.extreme_black)).min(N as i64 - 1) as usize;
        t[i] = yb;
    }
    if p.extreme_white >= 0.0 {
        let i = round_hu(L * f64::from(p.extreme_white)).min(N as i64 - 1) as usize;
        t[i] = yw;
    }
    t
}

/// Linear interpolation into `u` at a fractional position (double).
fn interp(u: &[f32], pos: f64) -> f64 {
    let last = (u.len() - 1) as f64;
    if pos <= 0.0 {
        f64::from(u[0])
    } else if pos >= last {
        f64::from(u[u.len() - 1])
    } else {
        let i = pos.floor() as usize;
        let f = pos - i as f64;
        f64::from(u[i]) * (1.0 - f) + f64::from(u[i + 1]) * f
    }
}

/// Anchor remapping on the levels segment (tone spec §2.5). `top` is the segment's top
/// value in U's own terms, `yw − yb` (U holds values relative to the target black). The
/// original uses `yw` here, which only agrees when the target black is 0 (tone spec Q6);
/// ours uses `yw − yb` so the segment above the last anchor still ends at the white target.
fn anchor_remap(u: &mut [f32], anchors: &[(f32, f32)], lo: usize, hi: usize, top: f32) {
    let mut bp: Vec<(i64, f64)> = vec![(0, 0.0)];
    for &(x, v) in anchors {
        let i = round_hu(L * f64::from(x)) - lo as i64;
        let w = interp(u, f64::from(v) * L - lo as f64);
        bp.push((i, w));
    }
    bp.push(((hi - lo) as i64, f64::from(top)));
    let orig = u.to_vec();
    for pair in bp.windows(2) {
        let ((i0, w0), (i1, w1)) = (pair[0], pair[1]);
        if i0 >= i1 || i0 < 0 || i1 as usize >= u.len() {
            continue;
        }
        let (u0, u1) = (f64::from(orig[i0 as usize]), f64::from(orig[i1 as usize]));
        if u1 == u0 {
            continue; // [I] flat segment: it would divide by zero
        }
        let g = (w1 - w0) / (u1 - u0);
        for i in (i0 + 1) as usize..i1 as usize {
            u[i] = (g * f64::from(orig[i]) + (w0 - g * u0)).clamp(0.0, f64::from(top)) as f32;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ident() -> Vec<f32> {
        build_table(&ChannelTone::default(), [0.0; 3], false)
    }

    #[test]
    fn anchors_keep_the_white_target_when_target_black_is_above_zero() {
        // tone spec §2.5 / Q6 (ours): with targets 0.02 / 0.98, a do-nothing anchor
        // (0.5 → 0.5) must leave the table as it is without anchors; the segment above the
        // anchor must still end at the white target, with no step at the top.
        let base = ChannelTone {
            target_black: 0.02,
            target_white: 0.98,
            ..Default::default()
        };
        let plain = build_table(&base, [0.0; 3], false);
        let mut with = base.clone();
        with.anchors[0] = (0.5, 0.5);
        let t = build_table(&with, [0.0; 3], false);
        let yw = 65535.0 * 0.98;
        for i in [16384usize, 32768, 49152, 60000, 65000, 65534, 65535] {
            assert!(
                (t[i] - plain[i]).abs() <= 1.0,
                "{i}: {} with the anchor, {} without",
                t[i],
                plain[i]
            );
        }
        assert!(
            t.iter().all(|&v| v <= yw + 0.5),
            "nothing above the white target"
        );
        assert!(t.windows(2).all(|w| w[1] >= w[0] - 0.5), "monotonic");
    }

    #[test]
    fn defaults_are_identity() {
        let t = ident();
        assert_eq!(t.len(), N);
        for i in [0usize, 1, 1000, 32768, 65534, 65535] {
            assert!((t[i] - i as f32).abs() < 0.05, "{i}: {}", t[i]);
        }
    }

    #[test]
    fn brightness_lifts_by_100_over_255() {
        let p = ChannelTone {
            brightness: 0.1,
            ..Default::default()
        };
        let t = build_table(&p, [0.0; 3], false);
        // every point lifts by 0.1·100/255; mid-scale moves by ≈ 2570 levels
        let d = t[32768] - 32768.0;
        assert!((d - 65535.0 * 0.039_215_69).abs() < 2.0, "{d}");
    }

    #[test]
    fn positive_midtone_darkens() {
        let p = ChannelTone {
            midtone: 0.5,
            ..Default::default()
        };
        let t = build_table(&p, [0.0; 3], false);
        assert!(t[32768] < 32768.0 - 5000.0);
        assert!(t[0] < 1.0 && t[65535] > 65534.0);
    }

    #[test]
    fn levels_stretch_and_pin() {
        let p = ChannelTone {
            black_limit: 0.1,
            white_limit: 0.9,
            extreme_black: 0.1,
            extreme_white: 0.9,
            ..Default::default()
        };
        let t = build_table(&p, [0.0; 3], false);
        let lo = (65535.0f64 * 0.1 + 0.5) as usize;
        let hi = (65535.0f64 * 0.9 + 0.5) as usize;
        assert_eq!(t[lo], 0.0);
        assert_eq!(t[hi], 65535.0);
        // below the black limit the tail runs from 0 (range_black) to T[lo]
        assert!(t[..lo].iter().all(|&v| v < 0.01));
        assert!(t[hi..].iter().all(|&v| v > 65534.99));
        // middle is stretched linearly: input 0.5 → output 0.5
        assert!((t[32768] - 32768.0).abs() < 10.0);
    }

    #[test]
    fn contrast_steepens_the_middle() {
        let p = ChannelTone {
            contrast: 0.5,
            ..Default::default()
        };
        let t = build_table(&p, [0.0; 3], false);
        assert!(t[16384] < 16384.0 && t[49152] > 49152.0);
    }

    #[test]
    fn anchor_moves_a_tone() {
        // move the tone currently at input 0.4 to position 0.5
        let p = ChannelTone {
            black_limit: 0.0,
            white_limit: 1.0,
            anchors: [(0.5, 0.4), (0.0, 0.0), (0.0, 0.0), (0.0, 0.0)],
            ..Default::default()
        };
        let t = build_table(&p, [0.0; 3], false);
        let at = |x: f64| t[(65535.0 * x + 0.5) as usize];
        // the anchor sample itself is not rewritten; neighbours follow the new mapping
        assert!((at(0.5005) - 0.4 * 65535.0).abs() < 200.0, "{}", at(0.5005));
    }

    #[test]
    fn validation_resets_out_of_range() {
        let mut p = ChannelTone {
            contrast: 3.0,
            midtone: 1.2,
            curve_mask: 0,
            ..Default::default()
        };
        p.validate();
        assert_eq!(p.contrast, 0.0);
        assert_eq!(p.midtone, 1.2);
        assert_eq!(p.curve_mask, 0x101);
    }
}
