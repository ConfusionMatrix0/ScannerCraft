//! Multi-exposure: merge a normal and a long (×f) pass of the same frame to lower noise in
//! the dense parts of the film (`research/multi-exposure.md`, "ME spec").
//!
//! Works on raw linear 16-bit data, before the tone input.

use rayon::prelude::*;

use crate::Image16;
use crate::dust::register;

/// Saturation sentinel (ME spec §2).
pub const SATURATED: u16 = 65535;

/// Settings (ME spec §1).
#[derive(Debug, Clone, PartialEq)]
pub struct MultiExposure {
    /// Exposure factor of the long pass. Measured from the two passes
    /// by [`estimate_factor`] (ME spec Q1).
    pub factor: f64,
    /// Raw level at which the long pass counts as clipped: 62000 for all scanner families
    /// except one (ME spec §1).
    pub k_sat: f64,
    /// Scan resolution (block size and search range).
    pub dpi: u32,
    /// Largest offset searched between the passes, in pixels; 0 = assume aligned.
    pub max_offset: i32,
    /// Scale each channel of the long pass by its own measured factor (our addition, ME
    /// spec §4b). With one factor for all channels, when the
    /// scanner's long pass gains differ per channel, that tints everything taken from the
    /// long pass, the deep shadows.
    pub per_channel: bool,
}

impl Default for MultiExposure {
    fn default() -> Self {
        Self {
            factor: 4.0,
            k_sat: 62000.0,
            dpi: 2400,
            max_offset: 4,
            per_channel: true,
        }
    }
}

/// Result of a merge.
#[derive(Debug, Clone)]
pub struct Merged {
    pub image: Image16,
    /// Offset of the long pass: its sample for normal pixel (x, y) is at (x + dx, y + dy).
    pub offset: (i32, i32),
    /// The blend band (lo, hi) in normal-exposure levels.
    pub band: (u16, u16),
    /// The factor each channel of the long pass was divided by.
    pub factors: [f64; 3],
}

impl MultiExposure {
    /// Saturation threshold on raw long samples:
    /// `trunc(65535 − (65535 − Ksat/f)·0.5)` (ME spec §1).
    pub fn t_sat(&self) -> u16 {
        if self.factor > 0.0 {
            (65535.0 - (65535.0 - self.k_sat / self.factor) * 0.5) as u16
        } else {
            0
        }
    }

    /// Prepare the long pass (ME spec §2): mark samples ≥ Tsat as saturated (65535), scale
    /// the rest by `1/f`, truncating. Neighbour marking for blooming applies to other
    /// scanner families only and is not done here.
    pub fn prepare_long(&self, long: &Image16) -> Image16 {
        self.prepare_long_with(long, [self.factor; 3])
    }

    /// [`Self::prepare_long`] with a factor per channel (ME spec §4b). The saturation
    /// threshold still comes from the nominal factor.
    pub fn prepare_long_with(&self, long: &Image16, factors: [f64; 3]) -> Image16 {
        let t = self.t_sat();
        let ch = usize::from(long.channels());
        let mut out = long.clone();
        out.data_mut().par_chunks_mut(ch).for_each(|px| {
            for (c, v) in px.iter_mut().enumerate() {
                let f = factors[c.min(2)];
                let f = if f.is_finite() && f > 0.0 { f } else { 1.0 };
                *v = if *v >= t {
                    SATURATED
                } else {
                    (f64::from(*v) / f).clamp(0.0, 65535.0) as u16
                };
            }
        });
        out
    }

    /// Merge (ME spec §3–§4). `normal` and `long` are raw scans of the same size and
    /// channel count.
    pub fn merge(&self, normal: &Image16, long: &Image16) -> Option<Merged> {
        if normal.width() == 0
            || normal.height() == 0
            || (normal.width(), normal.height(), normal.channels())
                != (long.width(), long.height(), long.channels())
        {
            return None;
        }
        // §3: find the offset on the raw passes (NCC ignores the exposure scale)
        let offset = if self.max_offset > 0 {
            register::register(normal, long, self.dpi, self.max_offset)
                .map_or((0, 0), |r| (r.dx, r.dy))
        } else {
            (0, 0)
        };
        let factors = if self.per_channel {
            channel_factors(normal, long, offset, self.t_sat()).unwrap_or([self.factor; 3])
        } else {
            [self.factor; 3]
        };
        let prep = self.prepare_long_with(long, factors);

        // §4.1: usable ceiling
        let ch = normal.channels() as usize;
        let mut m = vec![0u16; ch];
        for px in prep.data().chunks(ch) {
            for (c, &v) in px.iter().enumerate() {
                if v < SATURATED && v > m[c] {
                    m[c] = v;
                }
            }
        }
        let mut u = m.iter().copied().min().unwrap_or(0);
        if u == 0 || u == 65535 {
            u = self.t_sat();
        }
        // §4.2: blend band
        let hi = (0.9 * f64::from(u)) as u32;
        let lo = (0.5 * f64::from(hi)) as u32;

        // §4.3: per sample
        let (w, h) = (normal.width() as i64, normal.height() as i64);
        let (dx, dy) = (i64::from(offset.0), i64::from(offset.1));
        let src = prep.data();
        let mut out = normal.clone();
        out.data_mut()
            .par_chunks_mut(w as usize * ch)
            .enumerate()
            .for_each(|(y, row)| {
                let sy = y as i64 + dy;
                if !(0..h).contains(&sy) {
                    return;
                }
                for x in 0..w {
                    let sx = x + dx;
                    if !(0..w).contains(&sx) {
                        continue;
                    }
                    let base = (sy * w + sx) as usize * ch;
                    for c in 0..ch {
                        let hv = u32::from(src[base + c]);
                        let n = &mut row[x as usize * ch + c];
                        if hv < lo {
                            *n = hv as u16;
                        } else if hv < hi {
                            let nv = u64::from(*n);
                            let hv = u64::from(hv);
                            let (lo, hi) = (u64::from(lo), u64::from(hi));
                            *n = ((hv * (hi - hv) + nv * (hv - lo)) / (hi - lo)) as u16;
                        }
                        // else keep the normal value
                    }
                }
            });
        Some(Merged {
            image: out,
            offset,
            band: (lo as u16, hi as u16),
            factors,
        })
    }
}

/// The exposure factor of each channel, measured on the aligned passes (ME spec §4b, our
/// addition): per channel, the median of long ÷ normal over samples where the normal pass
/// is above the noise floor and the long pass is above 0 and below the saturation
/// threshold (a long-pass 0 there is a dropout, not a reading [I]). A grey
/// image repeats its one factor. `None` when a channel has too few samples.
pub fn channel_factors(
    normal: &Image16,
    long: &Image16,
    offset: (i32, i32),
    t_sat: u16,
) -> Option<[f64; 3]> {
    if normal.width() == 0
        || normal.height() == 0
        || (normal.width(), normal.height(), normal.channels())
            != (long.width(), long.height(), long.channels())
    {
        return None;
    }
    let (w, h) = (i64::from(normal.width()), i64::from(normal.height()));
    let ch = usize::from(normal.channels());
    let (dx, dy) = (i64::from(offset.0), i64::from(offset.1));
    let mut r: Vec<Vec<f32>> = vec![Vec::new(); ch];
    // every third sample on a scan; every sample on a small image
    let step = if w * h > 100_000 { 3 } else { 1 };
    for y in (0..h).step_by(step) {
        let sy = y + dy;
        if !(0..h).contains(&sy) {
            continue;
        }
        let nrow = normal.row(y as u32);
        let lrow = long.row(sy as u32);
        for x in (0..w).step_by(step) {
            let sx = x + dx;
            if !(0..w).contains(&sx) {
                continue;
            }
            for (c, rc) in r.iter_mut().enumerate() {
                let n = nrow[x as usize * ch + c];
                let l = lrow[sx as usize * ch + c];
                if n >= 1024 && l > 0 && l < t_sat {
                    rc.push(f32::from(l) / f32::from(n));
                }
            }
        }
    }
    let mut out = [0.0; 3];
    for c in 0..3 {
        let rc = &mut r[c.min(ch - 1)];
        if rc.len() < 100 {
            return None;
        }
        let mid = rc.len() / 2;
        let (_, m, _) = rc.select_nth_unstable_by(mid, f32::total_cmp);
        out[c] = f64::from(*m);
    }
    Some(out)
}

/// Measure the exposure factor from the two passes (our addition, ME spec §4 notes and Q3): the median of long / normal over
/// samples where the normal pass is above the noise floor and the long pass is clear of
/// saturation. `None` when too few samples qualify.
pub fn estimate_factor(normal: &Image16, long: &Image16) -> Option<f64> {
    if normal.data().len() != long.data().len() {
        return None;
    }
    let mut r: Vec<f32> = normal
        .data()
        .iter()
        .zip(long.data())
        .step_by(7)
        .filter(|&(&n, &l)| n >= 1024 && l < 60000)
        .map(|(&n, &l)| l as f32 / n as f32)
        .collect();
    if r.len() < 100 {
        return None;
    }
    let mid = r.len() / 2;
    let (_, m, _) = r.select_nth_unstable_by(mid, f32::total_cmp);
    Some(f64::from(*m))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ramp(gain: f64, noise: bool) -> Image16 {
        let (w, h) = (64u32, 16u32);
        let mut im = Image16::new(w, h, 3);
        for y in 0..h {
            for x in 0..w {
                let base = 200.0 + x as f64 * 400.0;
                let jitter = if noise {
                    ((x * 7 + y * 13) % 5) as f64 - 2.0
                } else {
                    0.0
                };
                let v = ((base + jitter) * gain).min(65535.0) as u16;
                im.row_mut(y)[(x * 3) as usize..(x * 3 + 3) as usize].fill(v);
            }
        }
        im
    }

    #[test]
    fn per_channel_factors_follow_each_channel() {
        // a long pass whose green gain is 10 % higher than red and blue
        let normal = ramp(1.0, false);
        let mut long = ramp(4.0, false);
        for px in long.data_mut().chunks_mut(3) {
            px[1] = (f64::from(px[1]) * 1.1).min(65535.0) as u16;
        }
        let f = channel_factors(&normal, &long, (0, 0), 64000).unwrap();
        assert!((f[0] - 4.0).abs() < 0.02, "{f:?}");
        assert!((f[1] - 4.4).abs() < 0.03, "{f:?}");
        let me = MultiExposure {
            factor: 4.0,
            max_offset: 0,
            ..Default::default()
        };
        let m = me.merge(&normal, &long).unwrap();
        // a dark sample comes from the long pass: green no longer 10 % above red
        let px = &m.image.data()[3..6];
        let ratio = f64::from(px[1]) / f64::from(px[0]);
        assert!((ratio - 1.0).abs() < 0.01, "{px:?}");
    }

    #[test]
    fn threshold_formula() {
        let me = MultiExposure {
            factor: 4.0,
            ..Default::default()
        };
        // 65535 − (65535 − 15500)·0.5 = 40517.5 → 40517
        assert_eq!(me.t_sat(), 40517);
    }

    #[test]
    fn dense_areas_come_from_the_long_pass() {
        let me = MultiExposure {
            factor: 4.0,
            max_offset: 0,
            ..Default::default()
        };
        let normal = ramp(1.0, true);
        let long = ramp(4.0, false);
        let m = me.merge(&normal, &long).unwrap();
        let (lo, hi) = m.band;
        assert!(lo < hi);
        // darkest pixel: exactly the long pass ÷ 4, so the noise is gone
        assert_eq!(m.image.row(3)[0], 200);
        // bright end keeps the normal pass
        let last = (63 * 3) as usize;
        assert_eq!(m.image.row(3)[last], normal.row(3)[last]);
    }

    #[test]
    fn factor_is_measured() {
        let normal = ramp(1.0, false);
        let long = ramp(3.0, false);
        let mut big_n = Image16::new(64, 64, 3);
        let mut big_l = Image16::new(64, 64, 3);
        for y in 0..64 {
            big_n.row_mut(y).copy_from_slice(normal.row(y % 16));
            big_l.row_mut(y).copy_from_slice(long.row(y % 16));
        }
        let f = estimate_factor(&big_n, &big_l).unwrap();
        assert!((f - 3.0).abs() < 0.01, "{f}");
    }
}
