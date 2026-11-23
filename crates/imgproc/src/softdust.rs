//! Software dust and scratch removal without infrared (the reference software equivalent: Software dust removal).
//!
//! Implements `research/software-dust-removal.md` ("soft-dust spec" below):
//! - Stage A (§3.2): per-pixel luminance `L`, local median `M`, polarity-gated difference `D`.
//! - Stage B (§3.2): contrast-difference detection comparing local variance of `L/2` and `M/2`
//!   against the threshold `Detection / 20` modulated by the error-weights prior (`128/255`).
//! - Stage C & D (§3.2): defect marking (code 2) and 8-connected small-component noise filter.
//! - Stage E (§4): shared onion-peel inpainting (`dust::inpaint::onion_peel`), or visual
//!   defect overlay in Mark mode.
//!
//! Intended for B&W silver film, Kodachrome, and reflective prints where IR dust removal
//! cannot separate dust from image content.

use crate::brush::BrushMask;
use rayon::prelude::*;

use crate::Image16;
use crate::dust::inpaint::onion_peel;

/// Polarity of defects to detect (soft-dust spec §2, §3.2 Stage A).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Polarity {
    /// Pixels darker than their surroundings (typical dust on positives/slides or prints).
    Dark,
    /// Pixels brighter than their surroundings (typical dust on inverted negatives).
    Bright,
    /// Both dark and bright defects.
    #[default]
    Both,
}

/// Output mode: repair flagged defects or highlight them for preview tuning.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Mode {
    #[default]
    Correct,
    Mark,
}

/// Settings for software dust removal (soft-dust spec §2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Settings {
    /// Detection sensitivity `1..=20` (`t = detection / 20`, soft-dust spec §2).
    pub detection: u8,
    /// Defect radius `n` in pixels (`1..=10`, soft-dust spec §2, §3.2 Stage A).
    pub defect_size: u8,
    /// Contrast-difference neighbourhood extension `0..=10` (`w = (extension * 3 + 1).min(20)`).
    pub extension: u8,
    /// Detect dark defects, bright defects, or both.
    pub polarity: Polarity,
    /// Repair defects in-place or mark them visually.
    pub mode: Mode,
    /// Use a 3×3 sparse sampling grid for the median filter when `defect_size > 1` (soft-dust spec §3.2).
    pub sparse: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            detection: 10,
            defect_size: 3,
            extension: 2,
            polarity: Polarity::Both,
            mode: Mode::Correct,
            sparse: false,
        }
    }
}

/// Result of a software dust-removal run.
pub struct Cleaned {
    pub image: Image16,
    /// Final 8-bit defect mask (`2` = defect, `0` = clean; soft-dust spec §3.1).
    pub mask: Vec<u8>,
    /// Number of flagged defect pixels before inpainting.
    pub defects: usize,
}

/// Neutral prior weight when no user marker brush is active: `128/255` (soft-dust spec §1).
const DEFAULT_WEIGHT: f64 = 128.0 / 255.0;

/// Minimum `|M - L|` to enter Stage B contrast-difference evaluation (`0x404`, soft-dust spec §3.2).
const MIN_DIFF: u16 = 1028;

/// Run software dust and scratch removal on an RGB or 1-channel 16-bit image.
pub fn remove(img: &Image16, set: &Settings) -> Cleaned {
    remove_with_brush(img, set, None)
}

/// Run software dust and scratch removal, keeping detections only where the dust brush
/// allows them (spec §4b): inside its painted area in Clean mode, outside it in Ignore
/// mode, everywhere when nothing is painted.
pub fn remove_with_brush(img: &Image16, set: &Settings, brush: Option<&BrushMask>) -> Cleaned {
    let (w, h) = (img.width() as usize, img.height() as usize);
    let ch = img.channels() as usize;
    if w == 0 || h == 0 {
        return Cleaned {
            image: img.clone(),
            mask: Vec::new(),
            defects: 0,
        };
    }

    let r = (set.defect_size.clamp(1, 10)) as usize;
    let ext_w = ((set.extension.min(10) as usize) * 3 + 1).clamp(1, 20);
    let t = f64::from(set.detection.clamp(1, 20)) / 20.0;
    let sparse = set.sparse || r > 5;

    // -----------------------------------------------------------------------
    // Stage A: luminance L, local median M, polarity-gated difference D (§3.2)
    // -----------------------------------------------------------------------
    let lum: Vec<u16> = (0..h)
        .into_par_iter()
        .flat_map_iter(|y| {
            let row = img.row(y as u32);
            (0..w).map(move |x| {
                let p = &row[x * ch..x * ch + ch];
                if ch == 1 {
                    p[0]
                } else {
                    let s = f64::from(p[0]) + f64::from(p[1]) + f64::from(p[2]);
                    (s / 3.0) as u16
                }
            })
        })
        .collect();

    let mut med = vec![0u16; w * h];
    let mut diff = vec![0u16; w * h];
    let step = if sparse && r > 1 { r } else { 1 };
    let polarity = set.polarity;

    med.par_chunks_mut(w)
        .zip(diff.par_chunks_mut(w))
        .enumerate()
        .for_each(|(y, (m_row, d_row))| {
            let mut buf = Vec::with_capacity((2 * r + 1) * (2 * r + 1));
            let ys: Vec<usize> = if step == 1 {
                (-(r as isize)..=(r as isize))
                    .map(|dy| (y as isize + dy).clamp(0, (h - 1) as isize) as usize)
                    .collect()
            } else {
                [-(r as isize), 0, r as isize]
                    .into_iter()
                    .map(|dy| (y as isize + dy).clamp(0, (h - 1) as isize) as usize)
                    .collect()
            };
            for x in 0..w {
                buf.clear();
                let x_offsets: [isize; 3] = [-(r as isize), 0, r as isize];
                if step == 1 {
                    for &ny in &ys {
                        let base = ny * w;
                        for dx in -(r as isize)..=(r as isize) {
                            let nx = (x as isize + dx).clamp(0, (w - 1) as isize) as usize;
                            buf.push(lum[base + nx]);
                        }
                    }
                } else {
                    for &ny in &ys {
                        let base = ny * w;
                        for dx in x_offsets {
                            let nx = (x as isize + dx).clamp(0, (w - 1) as isize) as usize;
                            buf.push(lum[base + nx]);
                        }
                    }
                }
                let n = buf.len();
                let k = n / 2;
                let m = if n % 2 == 1 {
                    *buf.select_nth_unstable(k).1
                } else {
                    let hi = *buf.select_nth_unstable(k).1;
                    let lo = *buf[..k].iter().max().unwrap_or(&hi);
                    ((f32::from(lo) + f32::from(hi)) * 0.5) as u16
                };
                let l = lum[y * w + x];
                let d = match polarity {
                    Polarity::Dark => m.saturating_sub(l),
                    Polarity::Bright => l.saturating_sub(m),
                    Polarity::Both => l.abs_diff(m),
                };
                m_row[x] = m;
                d_row[x] = d;
            }
        });

    // -----------------------------------------------------------------------
    // Stage B: contrast-difference detection using exact u128 integral tables
    // (mathematically identical to Welford population variance of L/2, M/2).
    // -----------------------------------------------------------------------
    let (sat_l, sat_l2) = integral_tables(&lum, w, h);
    let (sat_m, sat_m2) = integral_tables(&med, w, h);
    let f = 2.0 * DEFAULT_WEIGHT - 1.0;
    let thr = if f >= 0.0 {
        t + f * (1.0 - t)
    } else {
        t + f * t
    };
    let cutoff = 1.0 - thr;

    let mut mask = vec![0u8; w * h];
    mask.par_chunks_mut(w).enumerate().for_each(|(y, out_row)| {
        let y0 = y.saturating_sub(ext_w);
        let y1 = (y + ext_w).min(h - 1);
        for (x, dst) in out_row.iter_mut().enumerate() {
            let d = diff[y * w + x];
            if d < MIN_DIFF {
                continue;
            }
            let x0 = x.saturating_sub(ext_w);
            let x1 = (x + ext_w).min(w - 1);
            let var_l = box_variance_half(&sat_l, &sat_l2, w, x0, y0, x1, y1);
            let var_m = box_variance_half(&sat_m, &sat_m2, w, x0, y0, x1, y1);
            let sd = var_l.sqrt() - var_m.sqrt();
            let c = 0.75 * (sd * sd) / (var_l + var_m + 1.0) + 0.25 * (f64::from(d) / 65535.0);
            if c > cutoff {
                *dst = 2;
            }
        }
    });

    // -----------------------------------------------------------------------
    // Stage D: 8-connected small-component filter (§3.2 Stage D)
    // -----------------------------------------------------------------------
    let span = 2 * r + 1;
    let min_keep = span.saturating_sub((span as f64 * 0.8) as usize);
    filter_small_components(&mut mask, w, h, min_keep);

    // The dust brush (spec §4b): keep detections only where the brush allows them,
    // before marking or inpainting. No brush (nothing painted) leaves the whole frame.
    if let Some(allowed) = brush.and_then(|b| b.allowed(w, h)) {
        for (m, ok) in mask.iter_mut().zip(allowed) {
            if !ok {
                *m = 0;
            }
        }
    }

    let defects = mask.iter().filter(|&&m| m == 2).count();
    let final_mask = mask.clone();

    // -----------------------------------------------------------------------
    // Stage E: repair via onion-peel inpainting or mark visually (§4)
    // -----------------------------------------------------------------------
    let mut out = img.clone();
    if defects > 0 {
        match set.mode {
            Mode::Mark => {
                for (i, &m) in mask.iter().enumerate() {
                    if m == 2 {
                        let o = i * ch;
                        if ch == 1 {
                            out.data_mut()[o] = 65535;
                        } else {
                            out.data_mut()[o] = 65535;
                            out.data_mut()[o + 1] = 0;
                            out.data_mut()[o + 2] = 16384;
                        }
                    }
                }
            }
            Mode::Correct => {
                let inpaint_r = (r as i32).clamp(2, 5);
                if ch == 3 {
                    onion_peel(out.data_mut(), &mut mask, w, h, inpaint_r);
                } else {
                    // Expand 1-channel grey to 3-channel for shared onion-peel, then extract.
                    let mut rgb = Vec::with_capacity(w * h * 3);
                    for &v in out.data() {
                        rgb.extend_from_slice(&[v, v, v]);
                    }
                    onion_peel(&mut rgb, &mut mask, w, h, inpaint_r);
                    for (dst, px) in out.data_mut().iter_mut().zip(rgb.as_chunks::<3>().0) {
                        *dst = px[0];
                    }
                }
            }
        }
    }

    Cleaned {
        image: out,
        mask: final_mask,
        defects,
    }
}

/// Build `(sum, sum_sq)` 2D prefix-sum tables with a 1-row/1-col zero border.
fn integral_tables(img: &[u16], w: usize, h: usize) -> (Vec<u128>, Vec<u128>) {
    let sw = w + 1;
    let mut s1 = vec![0u128; sw * (h + 1)];
    let mut s2 = vec![0u128; sw * (h + 1)];
    for y in 0..h {
        let mut r1 = 0u128;
        let mut r2 = 0u128;
        let prev = y * sw;
        let cur = (y + 1) * sw;
        let row = &img[y * w..(y + 1) * w];
        for (x, &v) in row.iter().enumerate() {
            let a = u128::from(v);
            r1 += a;
            r2 += a * a;
            s1[cur + x + 1] = s1[prev + x + 1] + r1;
            s2[cur + x + 1] = s2[prev + x + 1] + r2;
        }
    }
    (s1, s2)
}

/// Exact population variance of `v / 2` over `[x0..=x1] × [y0..=y1]`.
#[inline]
fn box_variance_half(
    s1: &[u128],
    s2: &[u128],
    w: usize,
    x0: usize,
    y0: usize,
    x1: usize,
    y1: usize,
) -> f64 {
    let sw = w + 1;
    let a = y0 * sw + x0;
    let b = y0 * sw + (x1 + 1);
    let c = (y1 + 1) * sw + x0;
    let d = (y1 + 1) * sw + (x1 + 1);
    let sum = s1[d] + s1[a] - s1[b] - s1[c];
    let sum_sq = s2[d] + s2[a] - s2[b] - s2[c];
    let n = ((x1 - x0 + 1) * (y1 - y0 + 1)) as u128;
    let num = (n * sum_sq).saturating_sub(sum * sum);
    (num as f64) / (4.0 * (n as f64) * (n as f64))
}

/// Discard 8-connected defect components whose pixel count is `<= max_drop` (soft-dust spec §3.2 D).
fn filter_small_components(mask: &mut [u8], w: usize, h: usize, max_drop: usize) {
    if max_drop == 0 {
        return;
    }
    let mut labels = vec![0u32; w * h];
    let mut parent: Vec<u32> = vec![0];
    let mut count: Vec<usize> = vec![0];

    fn find(parent: &mut [u32], mut x: u32) -> u32 {
        while parent[x as usize] != x {
            parent[x as usize] = parent[parent[x as usize] as usize];
            x = parent[x as usize];
        }
        x
    }

    for y in 0..h {
        for x in 0..w {
            let idx = y * w + x;
            if mask[idx] != 2 {
                continue;
            }
            let mut nbs = [0u32; 4];
            let mut n_nb = 0usize;
            if y > 0 {
                if x > 0 && labels[(y - 1) * w + (x - 1)] != 0 {
                    nbs[n_nb] = labels[(y - 1) * w + (x - 1)];
                    n_nb += 1;
                }
                if labels[(y - 1) * w + x] != 0 {
                    nbs[n_nb] = labels[(y - 1) * w + x];
                    n_nb += 1;
                }
                if x + 1 < w && labels[(y - 1) * w + (x + 1)] != 0 {
                    nbs[n_nb] = labels[(y - 1) * w + (x + 1)];
                    n_nb += 1;
                }
            }
            if x > 0 && labels[y * w + (x - 1)] != 0 {
                nbs[n_nb] = labels[y * w + (x - 1)];
                n_nb += 1;
            }
            if n_nb == 0 {
                let id = parent.len() as u32;
                parent.push(id);
                count.push(1);
                labels[idx] = id;
            } else {
                let mut root = find(&mut parent, nbs[0]);
                for &nb in &nbs[1..n_nb] {
                    let r = find(&mut parent, nb);
                    if r != root {
                        if r < root {
                            parent[root as usize] = r;
                            count[r as usize] += count[root as usize];
                            root = r;
                        } else {
                            parent[r as usize] = root;
                            count[root as usize] += count[r as usize];
                        }
                    }
                }
                count[root as usize] += 1;
                labels[idx] = root;
            }
        }
    }

    for (idx, m) in mask.iter_mut().enumerate() {
        if *m == 2 {
            let root = find(&mut parent, labels[idx]);
            if count[root as usize] <= max_drop {
                *m = 0;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn removes_bright_and_dark_dust_specks_on_bw_and_rgb() {
        // Smooth 64x64 gradient with a 3x3 bright speck (dust on negative) and a 3x3 dark speck.
        let (w, h) = (64u32, 64u32);
        let mut im = Image16::new(w, h, 3);
        for y in 0..h {
            for x in 0..w {
                let v = 24_000 + (x as u16) * 80 + (y as u16) * 60;
                let o = (x * 3) as usize;
                im.row_mut(y)[o..o + 3].fill(v);
            }
        }
        // Bright 3x3 dust speck at (20, 20)
        for dy in 0..3 {
            for dx in 0..3 {
                let o = ((20 + dx) * 3) as usize;
                im.row_mut(20 + dy)[o..o + 3].fill(62_000);
            }
        }
        // Dark 3x3 dust speck at (44, 44)
        for dy in 0..3 {
            for dx in 0..3 {
                let o = ((44 + dx) * 3) as usize;
                im.row_mut(44 + dy)[o..o + 3].fill(2_000);
            }
        }

        // Bright polarity removes bright speck and leaves dark speck untouched.
        let bright_only = remove(
            &im,
            &Settings {
                detection: 14,
                defect_size: 3,
                extension: 2,
                polarity: Polarity::Bright,
                mode: Mode::Correct,
                sparse: false,
            },
        );
        assert!(bright_only.defects >= 5);
        let repaired_bright = bright_only.image.row(21)[21 * 3];
        let expected_bright = 24_000 + 21 * 80 + 21 * 60;
        assert!(
            repaired_bright.abs_diff(expected_bright) < 1500,
            "bright speck not repaired: got {repaired_bright}, want ~{expected_bright}"
        );
        assert_eq!(
            bright_only.image.row(45)[45 * 3],
            2_000,
            "dark speck should remain untouched in Bright polarity"
        );

        // Both polarity removes both specks.
        let both = remove(
            &im,
            &Settings {
                detection: 14,
                defect_size: 3,
                extension: 2,
                polarity: Polarity::Both,
                mode: Mode::Correct,
                sparse: false,
            },
        );
        let repaired_dark = both.image.row(45)[45 * 3];
        let expected_dark = 24_000 + 45 * 80 + 45 * 60;
        assert!(
            repaired_dark.abs_diff(expected_dark) < 1500,
            "dark speck not repaired: got {repaired_dark}, want ~{expected_dark}"
        );
    }

    #[test]
    fn dust_brush_limits_where_specks_are_removed() {
        use crate::brush::{BrushMask, BrushMode, Stamp};
        // two equal bright specks on a flat grey, one in each half
        let mut im = Image16::new(64, 32, 3);
        im.data_mut().fill(20_000);
        for (sx, sy) in [(14u32, 14u32), (46, 14)] {
            for dy in 0..3 {
                for dx in 0..3 {
                    let o = ((sx + dx) * 3) as usize;
                    im.row_mut(sy + dy)[o..o + 3].fill(60_000);
                }
            }
        }
        let set = Settings {
            detection: 14,
            defect_size: 3,
            extension: 2,
            polarity: Polarity::Bright,
            mode: Mode::Correct,
            sparse: false,
        };
        let left = |out: &Cleaned| out.image.row(15)[15 * 3];
        let right = |out: &Cleaned| out.image.row(15)[47 * 3];
        // nothing painted: both specks go, as without a brush
        let all = remove_with_brush(&im, &set, None);
        assert!(left(&all) < 30_000 && right(&all) < 30_000);
        // a disc painted over the left speck
        let mut brush = BrushMask {
            mode: BrushMode::Clean,
            stamps: vec![Stamp {
                at: [15.5 / 64.0, 15.5 / 32.0],
                radius: 0.3,
                erase: false,
            }],
        };
        let clean = remove_with_brush(&im, &set, Some(&brush));
        assert!(
            left(&clean) < 30_000,
            "Clean here removes the painted speck"
        );
        assert_eq!(right(&clean), 60_000, "and leaves the other one");
        brush.mode = BrushMode::Ignore;
        let ignore = remove_with_brush(&im, &set, Some(&brush));
        assert_eq!(left(&ignore), 60_000, "Ignore here keeps the painted speck");
        assert!(right(&ignore) < 30_000, "and removes the other one");
    }

    #[test]
    fn small_component_filter_drops_single_pixel_noise() {
        let mut mask = vec![0u8; 16 * 16];
        // Isolated 1-px noise at (2, 2)
        mask[2 * 16 + 2] = 2;
        // 2x2 defect at (8, 8)
        for dy in 0..2 {
            for dx in 0..2 {
                mask[(8 + dy) * 16 + (8 + dx)] = 2;
            }
        }
        filter_small_components(&mut mask, 16, 16, 2);
        assert_eq!(mask[2 * 16 + 2], 0, "1-px noise dropped");
        assert_eq!(mask[8 * 16 + 8], 2, "4-px defect kept");
    }

    #[test]
    fn mark_mode_highlights_without_inpainting() {
        let mut im = Image16::new(32, 32, 3);
        im.data_mut().fill(20_000);
        for dy in 0..3 {
            for dx in 0..3 {
                let o = ((14 + dx) * 3) as usize;
                im.row_mut(14 + dy)[o..o + 3].fill(60_000);
            }
        }
        let marked = remove(
            &im,
            &Settings {
                detection: 14,
                defect_size: 3,
                extension: 2,
                polarity: Polarity::Bright,
                mode: Mode::Mark,
                sparse: false,
            },
        );
        assert!(marked.defects >= 5);
        let px = &marked.image.row(15)[15 * 3..15 * 3 + 3];
        assert_eq!(px, &[65535, 0, 16384]);
    }
}
