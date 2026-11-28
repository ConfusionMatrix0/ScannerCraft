//! Kodachrome: remove the picture's own infrared absorption from the infrared plane before
//! detection (infrared dust removal spec §2a, our method for open question Q2).
//!
//! Kodachrome's dyes, the cyan dye most, absorb some infrared, so the picture shows in the
//! infrared plane and its dark shapes read as defects. Per frame, the infrared density is
//! fitted as a linear function of the three color densities (robust least squares), and
//! the infrared is divided by the fitted picture part. What remains is flat apart from
//! dust and scratches. All arithmetic is f64; the result is rounded to 16 bits.

/// Color densities above this are clamped before fitting and correcting: deeper than
/// this the scanner's color channels are mostly dark noise [I: chosen on a Kodachrome 64
/// test slide; 2.5 and 9 (no clamp) both left more false marks].
pub const DENSITY_CLAMP: f64 = 3.0;
/// Values below this are floored before taking densities (keeps log10 finite).
const FLOOR: f64 = 16.0;
/// Percentile of the infrared taken as its clear level.
const REF_PERCENTILE: f64 = 0.995;
/// Fitting samples: every `STEP`-th pixel in x and y, inside a `MARGIN` border (fraction
/// of each side) that leaves out mounts and frame edges.
const STEP: usize = 2;
const MARGIN: f64 = 0.05;
/// Robust fitting: rounds, and the residual cut in robust standard deviations.
const ROUNDS: usize = 5;
const CUT: f64 = 3.0;

/// Fitted infrared density = `coef · clamp(color density) + offset`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LeakFit {
    pub coef: [f64; 3],
    pub offset: f64,
    /// Robust standard deviation of the residual (density).
    pub sigma: f64,
}

fn density(v: u16, reference: f64) -> f64 {
    -(f64::from(v).max(FLOOR) / reference).log10()
}

fn color_density(px: &[u16]) -> [f64; 3] {
    std::array::from_fn(|c| density(px[c], 65535.0).min(DENSITY_CLAMP))
}

/// Value at `p` (0..1) of the distribution of `data`.
fn percentile(data: &[u16], p: f64) -> u16 {
    let mut hist = vec![0usize; 65536];
    for &v in data {
        hist[usize::from(v)] += 1;
    }
    let target = (p * data.len() as f64).ceil() as usize;
    let mut acc = 0;
    for (v, &n) in hist.iter().enumerate() {
        acc += n;
        if acc >= target.max(1) {
            return v as u16;
        }
    }
    u16::MAX
}

/// Solve the 4 × 4 system `a x = b` by Gaussian elimination with partial pivoting.
fn solve4(mut a: [[f64; 4]; 4], mut b: [f64; 4]) -> Option<[f64; 4]> {
    for col in 0..4 {
        let piv = (col..4).max_by(|&i, &j| a[i][col].abs().total_cmp(&a[j][col].abs()))?;
        if a[piv][col].abs() < 1e-12 {
            return None;
        }
        a.swap(col, piv);
        b.swap(col, piv);
        for row in col + 1..4 {
            let f = a[row][col] / a[col][col];
            for k in col..4 {
                a[row][k] -= f * a[col][k];
            }
            b[row] -= f * b[col];
        }
    }
    let mut x = [0.0; 4];
    for row in (0..4).rev() {
        let s: f64 = (row + 1..4).map(|k| a[row][k] * x[k]).sum();
        x[row] = (b[row] - s) / a[row][row];
    }
    Some(x)
}

/// Fit the picture's infrared absorption. `rgb` is linear raw RGB (65535 = clear film),
/// `ir` the registered infrared plane, both `w × h`. `None` when too few samples or a
/// singular system.
pub fn fit(rgb: &[u16], ir: &[u16], w: usize, h: usize) -> Option<LeakFit> {
    let ir_ref = f64::from(percentile(ir, REF_PERCENTILE)).max(FLOOR);
    let (mx, my) = ((w as f64 * MARGIN) as usize, (h as f64 * MARGIN) as usize);
    let mut xs: Vec<[f64; 3]> = Vec::new();
    let mut ys: Vec<f64> = Vec::new();
    for y in (my..h.saturating_sub(my)).step_by(STEP) {
        for x in (mx..w.saturating_sub(mx)).step_by(STEP) {
            let i = y * w + x;
            xs.push(color_density(&rgb[3 * i..3 * i + 3]));
            ys.push(density(ir[i], ir_ref));
        }
    }
    if ys.len() < 100 {
        return None;
    }
    let mut keep = vec![true; ys.len()];
    let mut fit = None;
    for _ in 0..ROUNDS {
        // normal equations for [a b c k]
        let mut ata = [[0.0; 4]; 4];
        let mut atb = [0.0; 4];
        for ((x, &y), _) in xs.iter().zip(&ys).zip(&keep).filter(|(_, k)| **k) {
            let row = [x[0], x[1], x[2], 1.0];
            for p in 0..4 {
                for q in 0..4 {
                    ata[p][q] += row[p] * row[q];
                }
                atb[p] += row[p] * y;
            }
        }
        let s = solve4(ata, atb)?;
        let resid: Vec<f64> = xs
            .iter()
            .zip(&ys)
            .map(|(x, &y)| y - (s[0] * x[0] + s[1] * x[1] + s[2] * x[2] + s[3]))
            .collect();
        let mut abs: Vec<f64> = resid
            .iter()
            .zip(&keep)
            .filter(|(_, k)| **k)
            .map(|(r, _)| r.abs())
            .collect();
        let mid = abs.len() / 2;
        abs.select_nth_unstable_by(mid, f64::total_cmp);
        let sigma = 1.4826 * abs[mid];
        fit = Some(LeakFit {
            coef: [s[0], s[1], s[2]],
            offset: s[3],
            sigma,
        });
        let cut = CUT * sigma.max(1e-6);
        for (k, r) in keep.iter_mut().zip(&resid) {
            *k = r.abs() < cut;
        }
    }
    fit
}

/// Divide the fitted picture part out of the infrared: `ir · 10^(coef · D)`, then scale so
/// the infrared's clear level (99.5th percentile) is what it was. Rounded, 0..65535.
///
/// Also returns the per-pixel effective noise-amplification gain in Q8.8 fixed-point
/// (`round(max(gain · k, 1.0) · 256)`, clamped to `256..=65535`) so §4 detection can raise
/// its tolerance locally in deep shadows where the correction amplifies IR noise (dust
/// spec §2a, Q2).
pub fn correct_with_gain(rgb: &[u16], ir: &[u16], fit: &LeakFit) -> (Vec<u16>, Vec<u16>) {
    let gain: Vec<f64> = rgb
        .as_chunks::<3>()
        .0
        .iter()
        .map(|px| {
            let d = color_density(px);
            10f64.powf(fit.coef[0] * d[0] + fit.coef[1] * d[1] + fit.coef[2] * d[2])
        })
        .collect();
    let raw: Vec<f64> = ir
        .iter()
        .zip(&gain)
        .map(|(&v, g)| f64::from(v) * g)
        .collect();
    let before = f64::from(percentile(ir, REF_PERCENTILE));
    // percentile of the corrected values, on a 16-bit histogram of them
    let top = raw.iter().cloned().fold(1.0, f64::max);
    let scaled: Vec<u16> = raw
        .iter()
        .map(|v| (v / top * 65535.0).round().clamp(0.0, 65535.0) as u16)
        .collect();
    let after = f64::from(percentile(&scaled, REF_PERCENTILE)) / 65535.0 * top;
    let k = if after > 0.0 { before / after } else { 1.0 };
    let corrected = raw
        .iter()
        .map(|v| (v * k).round().clamp(0.0, 65535.0) as u16)
        .collect();
    let gain_q8 = gain
        .iter()
        .map(|&g| ((g * k).max(1.0) * 256.0).round().clamp(256.0, 65535.0) as u16)
        .collect();
    (corrected, gain_q8)
}

/// Divide the fitted picture part out of the infrared (without returning the gain map).
pub fn correct(rgb: &[u16], ir: &[u16], fit: &LeakFit) -> Vec<u16> {
    correct_with_gain(rgb, ir, fit).0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picture_in_infrared_is_removed_and_dust_kept() {
        // a varied picture; the infrared absorbs 0.13 × red density, plus one dust speck
        let (w, h) = (200usize, 120usize);
        let mut rgb = vec![0u16; w * h * 3];
        let mut ir = vec![0u16; w * h];
        for y in 0..h {
            for x in 0..w {
                let i = y * w + x;
                let r = 500.0 + 300.0 * x as f64;
                let g = 2000.0 + 400.0 * y as f64;
                let b = 1000.0 + 150.0 * (x + y) as f64;
                rgb[3 * i] = r as u16;
                rgb[3 * i + 1] = g as u16;
                rgb[3 * i + 2] = b as u16;
                let dr = -(r / 65535.0f64).log10();
                let mut v = 50000.0 * 10f64.powf(-0.13 * dr);
                if (x as i32 - 100).pow(2) + (y as i32 - 60).pow(2) < 9 {
                    v *= 0.5;
                }
                ir[i] = v as u16;
            }
        }
        let f = fit(&rgb, &ir, w, h).expect("fit");
        assert!((f.coef[0] - 0.13).abs() < 0.01, "{f:?}");
        assert!(f.coef[1].abs() < 0.01 && f.coef[2].abs() < 0.01, "{f:?}");
        let (c, gain_q8) = correct_with_gain(&rgb, &ir, &f);
        let at = |x: usize, y: usize| f64::from(c[y * w + x]);
        // dark and light parts of the picture now read the same; the dust stays dark
        assert!(
            (at(5, 5) / at(190, 110) - 1.0).abs() < 0.01,
            "{} {}",
            at(5, 5),
            at(190, 110)
        );
        assert!(at(100, 60) < 0.6 * at(130, 60));
        // Dark pixels receive a higher effective gain (>= 1.0x = 256) than bright pixels
        assert!(gain_q8[5 * w + 5] > gain_q8[110 * w + 190]);
        assert!(gain_q8.iter().all(|&g| g >= 256));
    }
}
