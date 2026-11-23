//! Automatics: black/white points, colour-cast coupling and midtone from the histogram
//! (tone spec §2.8 steps 1–5). The options below are ours.

use super::N;
use super::gradation::Gradation;
use crate::Image16;

/// Options (tone spec §2.8, "Option ranges"). Defaults are ours.
#[derive(Debug, Clone, PartialEq)]
pub struct AutoOptions {
    /// Black threshold. Pixel-count mode: 1.0 clips 5 % of the pixels. Level mode: a
    /// fraction of full scale added to the first non-empty level.
    pub threshold_black: f64,
    pub threshold_white: f64,
    /// Use level mode instead of pixel-count mode.
    pub black_use_levels: bool,
    pub white_use_levels: bool,
    /// Colour-cast removal degree 0..1: 1 stretches each channel on its own (removes a
    /// cast), 0 uses one common black and white (keeps it).
    pub cast_removal: f64,
    /// Midtone factors for images brighter / darker than the middle of their range.
    /// 0 leaves the midtone alone.
    pub midtone_to_light: f64,
    pub midtone_to_shadow: f64,
    /// Fraction of each edge excluded from the analysis (frame inset).
    pub inset: f64,
    /// Output levels the black and white points map to (`AutoTargetBlack` /
    /// `AutoTargetWhite`, tone spec §2.8). 0 and 1 use the full output range.
    pub target_black: f64,
    pub target_white: f64,
}

impl Default for AutoOptions {
    fn default() -> Self {
        Self {
            // 0.01 → 0.05 % of the pixels clipped at each end [our choice]
            threshold_black: 0.01,
            threshold_white: 0.01,
            black_use_levels: false,
            white_use_levels: false,
            cast_removal: 1.0,
            midtone_to_light: 1.0,
            midtone_to_shadow: 1.0,
            inset: 0.02,
            target_black: 0.0,
            target_white: 1.0,
        }
    }
}

impl AutoOptions {
    /// Default automatics for the GT-X980 (Perfection
    /// V800/V850), tone spec §2.8a: output targets 0.02 / 0.98, no shadow clip and a 0.1 %
    /// highlight clip in pixel-count mode, no automatic midtone shift. The same
    /// set is used for slides and negatives.
    pub fn gt_x980(cast_removal: f64) -> Self {
        Self {
            threshold_black: 0.0,
            threshold_white: 0.02,
            cast_removal,
            midtone_to_light: 0.0,
            midtone_to_shadow: 0.0,
            target_black: 0.02,
            target_white: 0.98,
            ..Default::default()
        }
    }
}

/// Result of the analysis: normalised black and white per channel and the shared midtone.
#[derive(Debug, Clone, PartialEq)]
pub struct AutoResult {
    pub black: [f64; 3],
    pub white: [f64; 3],
    pub midtone: f64,
    /// Output levels for the black and white points (copied from the options).
    pub target: (f64, f64),
}

/// One histogram per channel (grey images fill all three alike) over the inset region.
pub fn histograms(img: &Image16, inset: f64) -> ([Vec<u64>; 3], u64) {
    let (w, h) = (img.width() as usize, img.height() as usize);
    let ch = img.channels() as usize;
    let mx = ((w as f64) * inset.clamp(0.0, 0.45)) as usize;
    let my = ((h as f64) * inset.clamp(0.0, 0.45)) as usize;
    let mut hist = [vec![0u64; N], vec![0u64; N], vec![0u64; N]];
    let mut count = 0u64;
    for y in my..h - my {
        let row = img.row(y as u32);
        for x in mx..w - mx {
            let p = &row[x * ch..x * ch + ch];
            for (c, hc) in hist.iter_mut().enumerate() {
                hc[p[c.min(ch - 1)] as usize] += 1;
            }
            count += 1;
        }
    }
    (hist, count)
}

/// Step 1: black and white bins of one channel.
fn black_white(h: &[u64], p: u64, o: &AutoOptions) -> (usize, usize) {
    let last = N - 1;
    let black = if o.black_use_levels {
        let first = h.iter().position(|&v| v > 0).unwrap_or(0);
        (first + (last as f64 * o.threshold_black) as usize).min(last)
    } else {
        let limit = ((p.saturating_sub(1)) as f64 * o.threshold_black / 20.0) as u64;
        let (mut bin, mut sum) = (0usize, 0u64);
        loop {
            sum += h[bin];
            if sum > limit || bin == last {
                break;
            }
            bin += 1;
        }
        bin.saturating_sub(1)
    };
    let white = if o.white_use_levels {
        let lastnz = h.iter().rposition(|&v| v > 0).unwrap_or(last);
        lastnz.saturating_sub((last as f64 * o.threshold_white) as usize)
    } else {
        let limit = ((p.saturating_sub(1)) as f64 * o.threshold_white / 20.0) as u64;
        let (mut bin, mut sum) = (last, 0u64);
        loop {
            sum += h[bin];
            if sum > limit || bin == 0 {
                break;
            }
            bin -= 1;
        }
        (bin + 1).min(last)
    };
    (black, white)
}

/// Run the analysis (steps 1–5). `None` when any channel's range is under 1 % (step 5).
pub fn analyse(img: &Image16, o: &AutoOptions) -> Option<AutoResult> {
    let (hist, p) = histograms(img, o.inset);
    if p == 0 {
        return None;
    }
    let lf = (N - 1) as f64;
    let mut bw = [(0usize, 0usize); 3];
    for c in 0..3 {
        bw[c] = black_white(&hist[c], p, o);
    }
    // step 2
    let mut b = bw.map(|(k, _)| k as f64 / lf);
    let mut w = bw.map(|(_, k)| k as f64 / lf);
    // step 3: cast coupling
    let k = o.cast_removal.clamp(0.0, 1.0);
    let lo = b.iter().copied().fold(f64::INFINITY, f64::min);
    let hi = w.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    for c in 0..3 {
        b[c] = lo + (b[c] - lo) * k;
        w[c] = hi - (hi - w[c]) * k;
        if b[c].abs() < 0.001 {
            b[c] = 0.0;
        }
        if (w[c] - 1.0).abs() < 0.001 {
            w[c] = 1.0;
        }
    }
    // step 4: midtone from each channel's median, averaged
    let mut mids = [0f64; 3];
    for c in 0..3 {
        let half = p.div_ceil(2);
        let (mut m, mut sum) = (0usize, 0u64);
        while m < N - 1 {
            sum += hist[c][m];
            if sum >= half {
                break;
            }
            m += 1;
        }
        let (bl, wh) = bw[c];
        let r = (wh.saturating_sub(bl) / 2) as f64;
        if r > 0.0 {
            let d = (m as f64 - bl as f64 - r) / r;
            // [I] positive midtone darkens, so a bright median (d > 0) gives a positive value
            // and a dark one (d < 0) a negative value
            let f = if d >= 0.0 {
                o.midtone_to_light
            } else {
                o.midtone_to_shadow
            };
            mids[c] = (d * f / 3.0).clamp(-1.0, 1.0);
        }
    }
    let midtone = mids.iter().sum::<f64>() / 3.0;
    // step 5
    if (0..3).any(|c| w[c] - b[c] < 0.01) {
        return None;
    }
    Some(AutoResult {
        black: b,
        white: w,
        midtone,
        target: (o.target_black, o.target_white),
    })
}

impl AutoResult {
    /// Write the result into the Gradation settings (step 5): levels, extremes, midtone.
    pub fn apply_to(&self, g: &mut Gradation) {
        g.levels_on = true;
        g.tone_on = true;
        for c in 0..3 {
            let ch = &mut g.channels[c];
            ch.black_limit = self.black[c] as f32;
            ch.white_limit = self.white[c] as f32;
            ch.extreme_black = self.black[c] as f32;
            ch.extreme_white = self.white[c] as f32;
            ch.midtone = self.midtone as f32;
            ch.target_black = self.target.0 as f32;
            ch.target_white = self.target.1 as f32;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ramp(lo: u16, hi: u16, cast: [i32; 3]) -> Image16 {
        let (w, h) = (256u32, 64u32);
        let mut im = Image16::new(w, h, 3);
        for y in 0..h {
            for x in 0..w {
                let v = lo as f64 + (hi - lo) as f64 * x as f64 / (w - 1) as f64;
                for (c, k) in cast.iter().enumerate() {
                    im.row_mut(y)[(x * 3) as usize + c] = (v as i32 + k).clamp(0, 65535) as u16;
                }
            }
        }
        im
    }

    #[test]
    fn finds_range_of_a_ramp() {
        let im = ramp(10000, 50000, [0; 3]);
        let o = AutoOptions {
            inset: 0.0,
            ..Default::default()
        };
        let r = analyse(&im, &o).unwrap();
        for c in 0..3 {
            assert!(
                (r.black[c] * 65535.0 - 10000.0).abs() < 200.0,
                "{:?}",
                r.black
            );
            assert!(
                (r.white[c] * 65535.0 - 50000.0).abs() < 200.0,
                "{:?}",
                r.white
            );
        }
        // a uniform ramp has its median in the middle: no midtone change
        assert!(r.midtone.abs() < 0.01);
    }

    #[test]
    fn cast_coupling() {
        let im = ramp(10000, 50000, [3000, 0, -3000]);
        let o = AutoOptions {
            inset: 0.0,
            cast_removal: 0.0,
            ..Default::default()
        };
        let r = analyse(&im, &o).unwrap();
        // degree 0: one common black and white for all channels
        assert!(r.black.iter().all(|&b| b == r.black[0]));
        assert!(r.white.iter().all(|&w| w == r.white[0]));
        let full = analyse(
            &im,
            &AutoOptions {
                inset: 0.0,
                ..Default::default()
            },
        )
        .unwrap();
        assert!(full.black[0] > full.black[2]);
    }

    #[test]
    fn output_targets_keep_white_and_black_off_the_ends() {
        let im = ramp(10000, 50000, [0; 3]);
        let o = AutoOptions {
            inset: 0.0,
            target_black: 0.02,
            target_white: 0.98,
            ..Default::default()
        };
        let mut g = Gradation::default();
        analyse(&im, &o).unwrap().apply_to(&mut g);
        let t = g.tables();
        let at = |v: f64| t[0][(v * (t[0].len() - 1) as f64).round() as usize] / 65535.0;
        // the white point lands on 0.98 and the black point on 0.02
        assert!(
            (at(50000.0 / 65535.0) - 0.98).abs() < 0.005,
            "{}",
            at(50000.0 / 65535.0)
        );
        assert!(
            (at(10000.0 / 65535.0) - 0.02).abs() < 0.005,
            "{}",
            at(10000.0 / 65535.0)
        );
    }

    #[test]
    fn flat_image_is_rejected() {
        let im = ramp(30000, 30100, [0; 3]);
        assert!(analyse(&im, &AutoOptions::default()).is_none());
    }

    #[test]
    fn gt_x980_options_match_the_saved_automatics() {
        // tone spec §2.8a
        let o = AutoOptions::gt_x980(0.5);
        assert_eq!((o.target_black, o.target_white), (0.02, 0.98));
        assert_eq!((o.threshold_black, o.threshold_white), (0.0, 0.02));
        assert_eq!((o.midtone_to_light, o.midtone_to_shadow), (0.0, 0.0));
        assert_eq!(o.cast_removal, 0.5);
        assert!(!o.black_use_levels && !o.white_use_levels);
    }
}
