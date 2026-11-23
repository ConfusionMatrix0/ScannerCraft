//! IR-to-RGB registration: one integer offset per frame (dust spec §1).

use log::warn;

use crate::Image16;

/// Result of a registration attempt.
#[derive(Debug, Clone, PartialEq)]
pub struct Registration {
    /// IR sample for RGB pixel (x, y) is taken at (x + dx, y + dy).
    pub dx: i32,
    pub dy: i32,
    /// Blocks used, with their individual best offsets.
    pub blocks: Vec<(i32, i32)>,
}

/// Grey = (R+G+B)/3 (integer, truncating [I]); single-channel images are used directly.
fn grey(img: &Image16) -> Vec<u16> {
    if img.channels() == 1 {
        return img.data().to_vec();
    }
    img.data()
        .as_chunks::<3>()
        .0
        .iter()
        .map(|p| ((u32::from(p[0]) + u32::from(p[1]) + u32::from(p[2])) / 3) as u16)
        .collect()
}

/// Texture score of a block (§1 step 5): mean of `(|∂x| + |∂y|)/2` on a 10 px grid,
/// summed over both images; 0 if either image is flat there.
fn texture(a: &[u16], b: &[u16], width: usize, x0: usize, y0: usize, size: usize) -> f64 {
    let mut sums = [0.0f64; 2];
    let mut stats = [(0.0f64, 0.0f64); 2];
    let mut n = 0.0;
    let mut y = y0;
    while y + 1 < y0 + size {
        let mut x = x0;
        while x + 1 < x0 + size {
            for (k, img) in [a, b].into_iter().enumerate() {
                let v = f64::from(img[y * width + x]);
                let gx = (f64::from(img[y * width + x + 1]) - v).abs();
                let gy = (f64::from(img[(y + 1) * width + x]) - v).abs();
                sums[k] += 0.5 * gx + 0.5 * gy;
                stats[k].0 += v;
                stats[k].1 += v * v;
            }
            n += 1.0;
            x += 10;
        }
        y += 10;
    }
    if n == 0.0 {
        return 0.0;
    }
    for (s, s2) in stats {
        let mean = s / n;
        if s2 / n - mean * mean <= 1e-12 {
            return 0.0;
        }
    }
    sums[0] / n + sums[1] / n
}

/// Best offset for one block by squared uncentred NCC (§1 step 7).
#[allow(clippy::too_many_arguments)]
fn match_block(
    c: &[u16],
    ir: &[u16],
    width: usize,
    x0: usize,
    y0: usize,
    size: usize,
    n: i32,
) -> Option<(i32, i32)> {
    let mut best = None;
    let mut best_score = f64::MIN;
    for dy in -n..=n {
        for dx in -n..=n {
            let (mut sxx, mut syy, mut sxy) = (0.0f64, 0.0f64, 0.0f64);
            for y in y0..y0 + size {
                let iy = (y as i32 + dy) as usize;
                for x in x0..x0 + size {
                    let ix = (x as i32 + dx) as usize;
                    let i = f64::from(ir[iy * width + ix]);
                    let g = f64::from(c[y * width + x]);
                    sxx += i * i;
                    syy += g * g;
                    sxy += i * g;
                }
            }
            if sxx <= 1e-12 || syy <= 1e-12 {
                continue;
            }
            let score = sxy * sxy / (sxx * syy);
            if score > best_score {
                best_score = score;
                best = Some((dx, dy));
            }
        }
    }
    best
}

/// Estimate the IR offset for `rgb`. `dpi` picks the block size. Returns `None` when no
/// usable match is found or the result lies on the edge of the search window (§1 step 9).
///
/// For negatives the spec matches against raw transmission; raw scans already are, so the
/// RGB is used as it is (§1 step 2).
pub fn register(rgb: &Image16, ir: &Image16, dpi: u32, n: i32) -> Option<Registration> {
    let (w, h) = (rgb.width() as usize, rgb.height() as usize);
    let c = grey(rgb);
    let irg = grey(ir);
    let size = if dpi <= 600 { 120 } else { 150 };
    let margin = n.max(0) as usize;
    if w < size + 2 * margin || h < size + 2 * margin {
        return None;
    }

    // Candidate blocks tiled over the interior.
    let mut cands: Vec<(f64, usize, usize)> = Vec::new();
    let mut y = margin;
    while y + size + margin <= h {
        let mut x = margin;
        while x + size + margin <= w {
            cands.push((texture(&c, &irg, w, x, y, size), x, y));
            x += size;
        }
        y += size;
    }
    let mut chosen: Vec<_> = Vec::new();
    for thr in [10.0, 5.0, 0.0] {
        chosen = cands.iter().filter(|b| b.0 > thr).copied().collect();
        if chosen.len() >= 5 {
            break;
        }
    }
    chosen.sort_by(|a, b| b.0.total_cmp(&a.0));
    let cnt = chosen.len();
    let keep = 5usize.min((cnt / 2).max(5.min(cnt)));
    chosen.truncate(keep);
    if chosen.len() < 5 {
        warn!("IR registration: only {} textured blocks", chosen.len());
    }

    let blocks: Vec<(i32, i32)> = chosen
        .iter()
        .filter_map(|&(_, x, y)| match_block(&c, &irg, w, x, y, size, n))
        .collect();
    if blocks.is_empty() {
        return None;
    }

    // Consensus [I: tolerance not recovered]: the most common offset, then the rounded
    // mean of all blocks within ±1 px of it.
    let mode = *blocks
        .iter()
        .max_by_key(|o| blocks.iter().filter(|p| p == o).count())
        .expect("non-empty");
    let agree: Vec<_> = blocks
        .iter()
        .filter(|p| (p.0 - mode.0).abs() <= 1 && (p.1 - mode.1).abs() <= 1)
        .collect();
    let mean = |f: fn(&&(i32, i32)) -> i32| {
        (agree.iter().map(f).sum::<i32>() as f64 / agree.len() as f64).round() as i32
    };
    let (dx, dy) = (mean(|p| p.0), mean(|p| p.1));
    if dx.abs() >= n || dy.abs() >= n {
        warn!("IR registration hit the search edge ({dx}, {dy})");
        return None;
    }
    Some(Registration { dx, dy, blocks })
}

/// The IR plane resampled into RGB coordinates: `out(x, y) = ir(x + dx, y + dy)`, with
/// coordinates clamped to the image [I: edge handling not specified].
pub fn shift(ir: &Image16, dx: i32, dy: i32) -> Vec<u16> {
    let (w, h) = (ir.width() as i32, ir.height() as i32);
    let src = ir.data();
    let mut out = Vec::with_capacity(src.len());
    for y in 0..h {
        let sy = (y + dy).clamp(0, h - 1);
        for x in 0..w {
            let sx = (x + dx).clamp(0, w - 1);
            out.push(src[(sy * w + sx) as usize]);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A textured test pattern.
    fn pattern(w: u32, h: u32, ox: i32, oy: i32) -> Image16 {
        let mut d = Vec::new();
        for y in 0..h as i32 {
            for x in 0..w as i32 {
                let (u, v) = (f64::from(x + ox), f64::from(y + oy));
                let val = 30000.0
                    + 12000.0 * (u * 0.21).sin() * (v * 0.17).cos()
                    + 8000.0 * ((u + v) * 0.05).sin();
                d.push(val as u16);
            }
        }
        Image16::from_vec(w, h, 1, d).unwrap()
    }

    #[test]
    fn finds_known_offset() {
        let rgb = pattern(600, 600, 0, 0);
        // ir(x, y) = pattern(x - 2, y + 1)  ⇒  ir(x + 2, y - 1) = rgb(x, y)
        let ir = pattern(600, 600, -2, 1);
        let r = register(&rgb, &ir, 2400, 4).unwrap();
        assert_eq!((r.dx, r.dy), (2, -1));
        let shifted = shift(&ir, r.dx, r.dy);
        assert_eq!(shifted[300 * 600 + 300], rgb.data()[300 * 600 + 300]);
    }

    #[test]
    fn edge_of_window_is_rejected() {
        let rgb = pattern(600, 600, 0, 0);
        let ir = pattern(600, 600, -4, 0);
        assert!(register(&rgb, &ir, 2400, 4).is_none());
    }
}
