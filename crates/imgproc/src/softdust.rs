//! Software dust and scratch removal without infrared, for B&W silver film, slides and
//! prints, where infrared dust removal cannot separate dust from the picture.
//!
//! Implements `research/software-dust-removal.md` §4f ("soft-dust spec"):
//! - Detection on `log2` luminance of the raw scan when the pipeline has it (dust blocks
//!   light, so it is dark there), else of the image, with DPI-scaled smoothing and grain
//!   estimation.
//! - Multi-scale top-hat (`k ∈ {7, 15, 25}` at 1600 ppi, independent of `defect_size`),
//!   each scale normalized by its own local tile median and upper half-spread (`p84 − p50`,
//!   floored by the local grain σ) so the background is scale- and DPI-invariant and busy
//!   textures are damped automatically.
//! - Fixed candidate segmentation (`SEED_Z = 4.2`, `GROW_Z = 2.6`) with hard area and
//!   extent caps: independent of every slider, cannot percolate, and `O(W·H)` worst-case.
//! - One continuous dust score per component combining coarse-isolated strength, fine-to-
//!   coarse sharpness (`th7 / th25`), coarse isolation (`z25 / z`), ring isolation and
//!   texture gradient, cross-edge tone step, and fixed-set crowding.
//! - `detection` (1–20) is a single monotonic threshold on that score; `defect_size` (1–10)
//!   is a monotonic upper bound on component thickness (`area / length`). Both sliders are
//!   monotonic by construction.
//! - The dust brush (§4b) limits what is kept.
//! - Repair (§4d step 9): grain-preserving patch-copy fill, piece by piece. Mark mode
//!   paints kept detections instead.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex, OnceLock};

use rayon::prelude::*;

use crate::Image16;
use crate::brush::BrushMask;

/// Which defects to look for, as they appear in the finished picture (soft-dust spec §4d step 2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Polarity {
    /// Dust as it is on film: it blocks light (dark on the raw scan).
    #[default]
    Auto,
    /// Darker than their surroundings in the picture.
    Dark,
    /// Brighter than their surroundings in the picture.
    Bright,
    /// Both.
    Both,
}

/// Output mode: repair flagged defects or highlight them for tuning.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Mode {
    #[default]
    Correct,
    Mark,
}

/// Settings for software dust removal (soft-dust spec §4f).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Settings {
    /// Detection sensitivity `1..=20` (default 10): monotonic threshold on component score.
    pub detection: u8,
    /// Maximum defect thickness `1..=10` (default 3): monotonic upper bound (`3 × size` px at 1600 ppi).
    pub defect_size: u8,
    /// How far a repair reaches past the defect, `0..=10` px (default 2).
    pub extension: u8,
    pub polarity: Polarity,
    pub mode: Mode,
    /// Resolution of the image in ppi, for scaling all physical lengths (defined at 1600 ppi).
    pub dpi: u32,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            detection: 10,
            defect_size: 3,
            extension: 2,
            polarity: Polarity::Auto,
            mode: Mode::Correct,
            dpi: 1600,
        }
    }
}

/// Result of a software dust-removal run.
pub struct Cleaned {
    pub image: Image16,
    /// Defect mask (`2` = defect, `0` = clean).
    pub mask: Vec<u8>,
    /// Number of defect pixels.
    pub defects: usize,
}

/// One slider-independent candidate component extracted by [`analyze`].
#[derive(Debug, Clone)]
pub struct Candidate {
    /// Linear pixel indices (`y * width + x`) in deterministic BFS order.
    pub pixels: Vec<usize>,
    /// Continuous dust likelihood score (higher = more likely dust/hair/scratch).
    pub score: f32,
    /// Effective width (`area / max(length, 1)`) in 1600-ppi pixels.
    pub thickness: f32,
}

/// Precomputed slider-independent candidate set for an image (soft-dust spec §4f).
///
/// Reusing this across slider changes makes `Detection` and `Defect size` adjustments
/// instantaneous in Mark mode and guarantees strict monotonicity.
#[derive(Debug, Clone)]
pub struct Candidates {
    width: usize,
    height: usize,
    dpi: u32,
    items: Vec<Candidate>,
    /// Per-scale robust z-map (`w × h`), kept so `BrushMode::Focus` can run a local
    /// high-sensitivity pass without recomputing top-hats.
    z: Vec<f32>,
}

impl Candidates {
    /// All extracted candidate components (independent of Detection and Defect size).
    pub fn items(&self) -> &[Candidate] {
        &self.items
    }

    /// Compute the defect mask (`2` = defect, `0` = clean) and defect pixel count without
    /// cloning or modifying `img`. Used by deferred Mark-mode rendering in `pipeline::chain`.
    pub fn mask(
        &self,
        w: usize,
        h: usize,
        set: &Settings,
        brush: Option<&BrushMask>,
    ) -> (Vec<u8>, usize) {
        if w == 0 || h == 0 || w != self.width || h != self.height {
            return (vec![0u8; w * h], 0);
        }
        let (defect, _, _) = self.select_defects(w, h, set, brush);
        let defects = defect.iter().filter(|&&d| d).count();
        let mask: Vec<u8> = defect.iter().map(|&d| if d { 2 } else { 0 }).collect();
        (mask, defects)
    }

    fn select_defects(
        &self,
        w: usize,
        h: usize,
        set: &Settings,
        brush: Option<&BrushMask>,
    ) -> (Vec<bool>, Vec<usize>, Vec<Vec<usize>>) {
        let sc = Scale::new(self.dpi);
        let thr = detection_threshold(set.detection);
        let max_thick = max_thickness(set.defect_size);
        let mut defect = vec![false; w * h];
        let mut kept_indices: Vec<usize> = Vec::new();
        for (idx, c) in self.items.iter().enumerate() {
            if c.score >= thr && c.thickness <= max_thick {
                kept_indices.push(idx);
                for &p in &c.pixels {
                    defect[p] = true;
                }
            }
        }

        // Dust brush (spec §4b): Clean/Ignore restrict global detections; Focus adds a
        // local high-sensitivity pass inside the painted area relaxing edge/texture penalties.
        if let Some(allowed) = brush.and_then(|b| b.allowed(w, h)) {
            for (d, ok) in defect.iter_mut().zip(allowed) {
                *d &= ok;
            }
        }

        let mut focus_comps: Vec<Vec<usize>> = Vec::new();
        if let Some(focus_mask) = brush.and_then(|b| b.focus(w, h))
            && self.z.len() == w * h
        {
            let det = f32::from(set.detection.clamp(1, 20));
            let focus_seed = (2.8 - 0.06 * (det - 10.0)).clamp(2.0, 3.6);
            let focus_grow = 1.8f32;
            let min_area = (sc.area(3.0).round() as usize).max(2);
            let max_area = sc.area(4000.0).round() as usize;
            let max_extent = sc.len(500.0);
            focus_comps = extract_focus_components(
                &self.z,
                &focus_mask,
                w,
                h,
                focus_seed,
                focus_grow,
                min_area,
                max_area,
                max_extent,
                max_thick,
                &sc,
            );
            for comp in &focus_comps {
                for &p in comp {
                    defect[p] = true;
                }
            }
        }
        (defect, kept_indices, focus_comps)
    }

    /// Filter candidates by `set.detection`, `set.defect_size`, and `brush`, then mark or repair `img`.
    pub fn apply(&self, img: &Image16, set: &Settings, brush: Option<&BrushMask>) -> Cleaned {
        let (w, h) = (img.width() as usize, img.height() as usize);
        if w == 0 || h == 0 || w != self.width || h != self.height {
            return Cleaned {
                image: img.clone(),
                mask: vec![0u8; w * h],
                defects: 0,
            };
        }

        let sc = Scale::new(self.dpi);
        let (defect, kept_indices, focus_comps) = self.select_defects(w, h, set, brush);
        let defects = defect.iter().filter(|&&d| d).count();
        let mask: Vec<u8> = defect.iter().map(|&d| if d { 2 } else { 0 }).collect();

        let mut out = img.clone();
        if defects > 0 {
            match set.mode {
                Mode::Mark => {
                    paint_marks(&mut out, &mask, set.extension, self.dpi);
                }
                Mode::Correct => {
                    let mut kept: Vec<&Vec<usize>> = kept_indices
                        .iter()
                        .map(|&i| &self.items[i].pixels)
                        .filter(|pts| pts.iter().any(|&p| defect[p]))
                        .collect();
                    kept.extend(focus_comps.iter());
                    repair(&mut out, &defect, &kept, set.extension, &sc);
                }
            }
        }

        Cleaned {
            image: out,
            mask,
            defects,
        }
    }

    /// Build the packed GPU repair plan for `Mode::Correct` without running CPU patch search.
    pub fn prepare_repair(
        &self,
        w: usize,
        h: usize,
        set: &Settings,
        brush: Option<&BrushMask>,
    ) -> PreparedRepair {
        if w == 0 || h == 0 || w != self.width || h != self.height {
            return PreparedRepair {
                defect_mask: vec![0u8; w * h],
                defects: 0,
                pieces: Vec::new(),
                ring_pts: Vec::new(),
                fill_pts: Vec::new(),
                both_pts: Vec::new(),
            };
        }
        let sc = Scale::new(self.dpi);
        let (defect, kept_indices, focus_comps) = self.select_defects(w, h, set, brush);
        let defects = defect.iter().filter(|&&d| d).count();
        let defect_mask: Vec<u8> = defect.iter().map(|&d| if d { 2 } else { 0 }).collect();
        if defects == 0 {
            return PreparedRepair {
                defect_mask,
                defects: 0,
                pieces: Vec::new(),
                ring_pts: Vec::new(),
                fill_pts: Vec::new(),
                both_pts: Vec::new(),
            };
        }

        let mut kept: Vec<&Vec<usize>> = kept_indices
            .iter()
            .map(|&i| &self.items[i].pixels)
            .filter(|pts| pts.iter().any(|&p| defect[p]))
            .collect();
        kept.extend(focus_comps.iter());

        let grow = (f32::from(set.extension.min(10)) * sc.s).round() as usize;
        let ring_r = sc.len(3.0);
        let split = 24.0 * sc.s;
        let piece = sc.len(20.0);
        let step = sc.len(2.0);
        let pad = grow + ring_r + 1;
        let r_min = sc.len(12.0);

        let mut all_pieces: Vec<Vec<usize>> = Vec::new();
        for comp in &kept {
            let comp: Vec<usize> = comp.iter().copied().filter(|&p| defect[p]).collect();
            if comp.is_empty() {
                continue;
            }
            let (x0, y0, x1, y1) = bbox(&comp, w, h, 0);
            let vertical = y1 - y0 >= x1 - x0;
            let span = (y1 - y0).max(x1 - x0) as f32;
            if span <= split {
                all_pieces.push(comp);
            } else {
                let start = if vertical { y0 } else { x0 };
                let end = if vertical { y1 } else { x1 };
                for s in (start..end).step_by(piece) {
                    let pc: Vec<usize> = comp
                        .iter()
                        .copied()
                        .filter(|&p| {
                            let k = if vertical { p / w } else { p % w };
                            k >= s && k < s + piece
                        })
                        .collect();
                    if !pc.is_empty() {
                        all_pieces.push(pc);
                    }
                }
            }
        }

        struct LocalPiece {
            x0: u32,
            y0: u32,
            bw: u32,
            bh: u32,
            search_r: u32,
            ring: Vec<u32>,
            fill: Vec<u32>,
            both: Vec<u32>,
        }

        let built: Vec<Option<LocalPiece>> = all_pieces
            .par_iter()
            .map(|pc| {
                let (x0, y0, x1, y1) = bbox(pc, w, h, pad);
                let (bw, bh) = (x1 - x0, y1 - y0);
                let mut m = vec![false; bw * bh];
                for &p in pc {
                    m[(p / w - y0) * bw + (p % w - x0)] = true;
                }
                let sub = if grow > 0 {
                    morph(&m, bw, bh, grow, true)
                } else {
                    m
                };
                let around = morph(&sub, bw, bh, ring_r, true);
                let pack = |i: usize| ((i % bw) as u32) | (((i / bw) as u32) << 16);
                let ring: Vec<u32> = (0..bw * bh)
                    .filter(|&i| around[i] && !sub[i])
                    .map(pack)
                    .collect();
                let fill: Vec<u32> = (0..bw * bh).filter(|&i| sub[i]).map(pack).collect();
                if ring.is_empty() || fill.is_empty() {
                    return None;
                }
                let both: Vec<u32> = (0..bw * bh).filter(|&i| around[i]).map(pack).collect();
                let search_r = (r_min as f32).max(1.5 * bw.max(bh) as f32).round() as u32;
                Some(LocalPiece {
                    x0: x0 as u32,
                    y0: y0 as u32,
                    bw: bw as u32,
                    bh: bh as u32,
                    search_r,
                    ring,
                    fill,
                    both,
                })
            })
            .collect();

        let mut pieces = Vec::new();
        let mut ring_pts = Vec::new();
        let mut fill_pts = Vec::new();
        let mut both_pts = Vec::new();
        for lp in built.into_iter().flatten() {
            let ring_off = ring_pts.len() as u32;
            let ring_len = lp.ring.len() as u32;
            ring_pts.extend_from_slice(&lp.ring);

            let fill_off = fill_pts.len() as u32;
            let fill_len = lp.fill.len() as u32;
            fill_pts.extend_from_slice(&lp.fill);

            let both_off = both_pts.len() as u32;
            let both_len = lp.both.len() as u32;
            both_pts.extend_from_slice(&lp.both);

            pieces.push(GpuRepairPiece {
                x0: lp.x0,
                y0: lp.y0,
                bw: lp.bw,
                bh: lp.bh,
                ring_off,
                ring_len,
                fill_off,
                fill_len,
                both_off,
                both_len,
                search_r: lp.search_r,
                step: step as u32,
            });
        }

        PreparedRepair {
            defect_mask,
            defects,
            pieces,
            ring_pts,
            fill_pts,
            both_pts,
        }
    }
}

/// Paint Mark-mode defect overlays onto `img`: bright red/magenta (`[65535, 0, 16384]`)
/// for core defect pixels (`mask[i] == 2`) and warm amber (`[65535, 42000, 0]`) for the
/// `extension` dilation halo (`soft-dust spec §4f`).
pub fn paint_marks(img: &mut Image16, mask: &[u8], extension: u8, dpi: u32) {
    let (w, h) = (img.width() as usize, img.height() as usize);
    let ch = img.channels() as usize;
    if w == 0 || h == 0 || mask.len() != w * h {
        return;
    }
    let sc = Scale::new(dpi);
    let grow = (f32::from(extension.min(10)) * sc.s).round() as usize;

    if grow == 0 {
        img.data_mut()
            .par_chunks_mut(w * ch)
            .zip(mask.par_chunks(w))
            .for_each(|(row, mrow)| {
                if !mrow.contains(&2) {
                    return;
                }
                for (x, &m) in mrow.iter().enumerate() {
                    if m == 2 {
                        let o = x * ch;
                        if ch == 1 {
                            row[o] = 65535;
                        } else {
                            row[o..o + 3].copy_from_slice(&[65535, 0, 16384]);
                        }
                    }
                }
            });
        return;
    }

    // Separable sparse dilation: pass 1 dilates horizontally per row (skipping rows with no
    // defects); pass 2 ORs only active horizontal rows within ±grow into an L1-sized row buffer.
    let mut horiz = vec![0u8; w * h];
    let mut row_active = vec![false; h];
    horiz
        .par_chunks_mut(w)
        .zip(mask.par_chunks(w))
        .zip(row_active.par_iter_mut())
        .for_each(|((hrow, mrow), active)| {
            if !mrow.contains(&2) {
                return;
            }
            *active = true;
            let mut end = 0usize;
            for (x, &m) in mrow.iter().enumerate() {
                if m == 2 {
                    let lo = x.saturating_sub(grow).max(end);
                    let hi = (x + grow + 1).min(w);
                    if lo < hi {
                        hrow[lo..hi].fill(1);
                    }
                    end = end.max(hi);
                }
            }
        });

    if !row_active.iter().any(|&a| a) {
        return;
    }

    img.data_mut()
        .par_chunks_mut(w * ch)
        .zip(mask.par_chunks(w))
        .enumerate()
        .for_each(|(y, (row, mrow))| {
            let y0 = y.saturating_sub(grow);
            let y1 = (y + grow + 1).min(h);
            if !row_active[y0..y1].iter().any(|&a| a) {
                return;
            }
            let mut ext = vec![0u8; w];
            for (yy, &act) in row_active[y0..y1].iter().enumerate() {
                if act {
                    let src = &horiz[(y0 + yy) * w..(y0 + yy + 1) * w];
                    for (d, &s) in ext.iter_mut().zip(src) {
                        *d |= s;
                    }
                }
            }
            for x in 0..w {
                let o = x * ch;
                if mrow[x] == 2 {
                    if ch == 1 {
                        row[o] = 65535;
                    } else {
                        row[o..o + 3].copy_from_slice(&[65535, 0, 16384]);
                    }
                } else if ext[x] != 0 {
                    if ch == 1 {
                        row[o] = 52000;
                    } else {
                        row[o..o + 3].copy_from_slice(&[65535, 42000, 0]);
                    }
                }
            }
        });
}

/// Strictly decreasing score threshold for `detection` in `1..=20` (default 10 → ~3.04).
#[inline]
pub fn detection_threshold(detection: u8) -> f32 {
    let d = f32::from(detection.clamp(1, 20));
    5.5 - (d - 1.0) * (5.2 / 19.0)
}

/// Strictly increasing maximum thickness (in 1600-ppi px) for `defect_size` in `1..=10`.
#[inline]
pub fn max_thickness(defect_size: u8) -> f32 {
    3.0 * f32::from(defect_size.clamp(1, 10))
}

/// Run on the image alone (detection on the image itself).
pub fn remove(img: &Image16, set: &Settings) -> Cleaned {
    remove_with(img, None, false, set, None)
}

/// Run on the image alone, keeping detections only where the dust brush allows them.
pub fn remove_with_brush(img: &Image16, set: &Settings, brush: Option<&BrushMask>) -> Cleaned {
    remove_with(img, None, false, set, brush)
}

/// Returns true if the candidate set for `(src, is_raw, negative, polarity, dpi)` is
/// already cached (so `mask_with` will return in milliseconds without running `analyze`).
pub fn has_cached_candidates(
    img: &Image16,
    raw: Option<&Image16>,
    negative: bool,
    set: &Settings,
) -> bool {
    let raw = raw.filter(|r| r.width() == img.width() && r.height() == img.height());
    let src = raw.unwrap_or(img);
    let key = CacheKey {
        width: src.width(),
        height: src.height(),
        channels: src.channels(),
        is_raw: raw.is_some(),
        negative,
        polarity: set.polarity,
        dpi: set.dpi,
        content_hash: fast_image_hash(src),
    };
    let cell = CANDIDATE_CACHE.get_or_init(|| Mutex::new(None));
    cell.lock()
        .ok()
        .and_then(|g| g.as_ref().map(|(k, _)| *k == key))
        .unwrap_or(false)
}

/// Insert precomputed candidates (e.g. from GPU `analyze`) into the shared candidate cache
/// so subsequent `mask_with`, `remove_with`, and `prepare_repair_pieces` calls reuse them.
pub fn cache_candidates(
    src: &Image16,
    is_raw: bool,
    negative: bool,
    polarity: Polarity,
    dpi: u32,
    cands: Candidates,
) -> Arc<Candidates> {
    let key = CacheKey {
        width: src.width(),
        height: src.height(),
        channels: src.channels(),
        is_raw,
        negative,
        polarity,
        dpi,
        content_hash: fast_image_hash(src),
    };
    let cands = Arc::new(cands);
    let cell = CANDIDATE_CACHE.get_or_init(|| Mutex::new(None));
    if let Ok(mut guard) = cell.lock() {
        *guard = Some((key, Arc::clone(&cands)));
    }
    cands
}

/// Detection-domain polarity flags `(dark, bright)` for `(polarity, is_raw, negative)`.
pub fn detection_polarity(polarity: Polarity, is_raw: bool, negative: bool) -> (bool, bool) {
    match (polarity, is_raw, negative) {
        (Polarity::Both, _, _) => (true, true),
        (Polarity::Auto, true, _) => (true, false),
        (Polarity::Auto, false, neg) => (!neg, neg),
        (Polarity::Bright, true, neg) => (neg, !neg),
        (Polarity::Dark, true, neg) => (!neg, neg),
        (Polarity::Bright, false, _) => (false, true),
        (Polarity::Dark, false, _) => (true, false),
    }
}

/// Intermediate component geometry + sample coordinate lists produced after reading back `z`
/// from the GPU analyze front-end, so only the ~1% of pixels touched by scoring need to be
/// gathered from the remaining GPU maps (`z25`, `th7`, `th15`, `th25`, `grad_z`, `ls`).
pub struct GpuScorePlan {
    width: usize,
    height: usize,
    dpi: u32,
    comps: Vec<Vec<usize>>,
    peaks: Vec<f32>,
    crowds: Vec<usize>,
    lengths: Vec<f32>,
    thicknesses: Vec<f32>,
    comp_ranges: Vec<(usize, usize)>,
    ring_ranges: Vec<(usize, usize)>,
    ring_z_vals: Vec<f32>,
    side_ranges: Vec<(usize, usize)>,
    /// Linear pixel indices (`y * width + x`) for component cores (gather `z25, th7, th15, th25`).
    pub comp_indices: Vec<u32>,
    /// Linear pixel indices for component rings (gather `grad_z`).
    pub ring_indices: Vec<u32>,
    /// Linear pixel indices for side-step pairs `[plus_0, minus_0, plus_1, minus_1, ...]` (gather `ls`).
    pub side_indices: Vec<u32>,
}

/// Run CPU hysteresis segmentation and prepare sparse gather lists for GPU-computed `z`.
pub fn plan_gpu_scoring(z: &[f32], w: usize, h: usize, dpi: u32) -> GpuScorePlan {
    let sc = Scale::new(dpi);
    let edge = sc.len(12.0).min(w / 4).min(h / 4);
    let max_area = sc.area(4000.0).round() as usize;
    let max_extent = sc.len(500.0);
    let min_area = (sc.area(4.0).round() as usize).max(3);
    let comps = extract_components(
        z, w, h, edge, SEED_Z, GROW_Z, min_area, max_area, max_extent,
    );

    let centres: Vec<(f32, f32)> = comps.iter().map(|c| centre(c, w)).collect();
    let peaks: Vec<f32> = comps
        .iter()
        .map(|c| c.iter().map(|&p| z[p]).fold(0.0f32, f32::max))
        .collect();
    let strong_centres: Vec<(f32, f32)> = centres
        .iter()
        .zip(&peaks)
        .filter(|&(_, &pk)| pk >= 5.5)
        .map(|(&pt, _)| pt)
        .collect();
    let crowd_r2 = (120.0 * sc.s).powi(2);

    let near = sc.len(4.0);
    let far = sc.len(16.0);
    let off = sc.len(6.0) as f32;

    // Compute per-component PCA, rings, and side-step coords in parallel.
    struct CompGeom {
        crowd: usize,
        length: f32,
        thickness: f32,
        comp_idx: Vec<u32>,
        ring_idx: Vec<u32>,
        ring_z: Vec<f32>,
        side_idx: Vec<u32>,
    }

    let geoms: Vec<CompGeom> = comps
        .par_iter()
        .enumerate()
        .map(|(i, comp)| {
            let (cx, cy) = centres[i];
            let peak_z = peaks[i];
            let crowd = strong_centres
                .iter()
                .filter(|&&(x, y)| (x - cx).powi(2) + (y - cy).powi(2) < crowd_r2)
                .count()
                .saturating_sub(usize::from(peak_z >= 5.5));

            let area = comp.len();
            let (mut sxx, mut syy, mut sxy) = (0f32, 0f32, 0f32);
            for &p in comp {
                let (dx, dy) = ((p % w) as f32 - cx, (p / w) as f32 - cy);
                sxx += dx * dx;
                syy += dy * dy;
                sxy += dx * dy;
            }
            let n = (area.max(2) - 1) as f32;
            let (a, b, c) = (sxx / n, syy / n, sxy / n);
            let disc = (((a - b) * 0.5).powi(2) + c * c).sqrt();
            let l1 = ((a + b) * 0.5 + disc).max(0.0);
            let l2 = ((a + b) * 0.5 - disc).max(0.0);
            let length = 4.0 * l1.sqrt();
            let thickness = (area as f32 / length.max(1.0)) / sc.s;

            let (mut nx, mut ny) = if c.abs() > 1e-9 {
                (l2 - b, c)
            } else if a <= b {
                (1.0, 0.0)
            } else {
                (0.0, 1.0)
            };
            let nl = (nx * nx + ny * ny).sqrt().max(1e-9);
            nx /= nl;
            ny /= nl;

            let (x0, y0, x1, y1) = bbox(comp, w, h, far + 1);
            let (bw, bh) = (x1 - x0, y1 - y0);
            let mut m = vec![false; bw * bh];
            for &p in comp {
                m[(p / w - y0) * bw + (p % w - x0)] = true;
            }
            let g_near = morph(&m, bw, bh, near, true);
            let g_far = morph(&m, bw, bh, far, true);
            let mut ring_idx = Vec::new();
            let mut ring_z = Vec::new();
            for yy in 0..bh {
                for xx in 0..bw {
                    let ii = yy * bw + xx;
                    if g_far[ii] && !g_near[ii] {
                        let gi = (y0 + yy) * w + x0 + xx;
                        ring_idx.push(gi as u32);
                        ring_z.push(z[gi]);
                    }
                }
            }

            let clamp_idx = |x: f32, y: f32| -> u32 {
                let xi = (x.round() as isize).clamp(0, w as isize - 1) as usize;
                let yi = (y.round() as isize).clamp(0, h as isize - 1) as usize;
                (yi * w + xi) as u32
            };
            let mut side_idx = Vec::with_capacity(area * 2);
            for &p in comp {
                let (x, y) = ((p % w) as f32, (p / w) as f32);
                side_idx.push(clamp_idx(x + off * nx, y + off * ny));
                side_idx.push(clamp_idx(x - off * nx, y - off * ny));
            }
            let comp_idx: Vec<u32> = comp.iter().map(|&p| p as u32).collect();

            CompGeom {
                crowd,
                length,
                thickness,
                comp_idx,
                ring_idx,
                ring_z,
                side_idx,
            }
        })
        .collect();

    let mut crowds = Vec::with_capacity(geoms.len());
    let mut lengths = Vec::with_capacity(geoms.len());
    let mut thicknesses = Vec::with_capacity(geoms.len());
    let mut comp_ranges = Vec::with_capacity(geoms.len());
    let mut ring_ranges = Vec::with_capacity(geoms.len());
    let mut side_ranges = Vec::with_capacity(geoms.len());
    let mut comp_indices = Vec::new();
    let mut ring_indices = Vec::new();
    let mut ring_z_vals = Vec::new();
    let mut side_indices = Vec::new();

    for g in geoms {
        crowds.push(g.crowd);
        lengths.push(g.length);
        thicknesses.push(g.thickness);

        let c0 = comp_indices.len();
        comp_indices.extend_from_slice(&g.comp_idx);
        comp_ranges.push((c0, comp_indices.len()));

        let r0 = ring_indices.len();
        ring_indices.extend_from_slice(&g.ring_idx);
        ring_z_vals.extend_from_slice(&g.ring_z);
        ring_ranges.push((r0, ring_indices.len()));

        let s0 = side_indices.len();
        side_indices.extend_from_slice(&g.side_idx);
        side_ranges.push((s0, side_indices.len()));
    }

    GpuScorePlan {
        width: w,
        height: h,
        dpi,
        comps,
        peaks,
        crowds,
        lengths,
        thicknesses,
        comp_ranges,
        ring_ranges,
        ring_z_vals,
        side_ranges,
        comp_indices,
        ring_indices,
        side_indices,
    }
}

/// Complete candidate scoring using the sparsely gathered GPU values:
/// - `comp_vals`: `[z25, th7, th15, th25]` per entry in `plan.comp_indices`
/// - `ring_grad`: `grad_z` per entry in `plan.ring_indices`
/// - `side_ls`: `ls` per entry in `plan.side_indices`
pub fn finish_gpu_scoring(
    plan: GpuScorePlan,
    z: Vec<f32>,
    comp_vals: &[[f32; 4]],
    ring_grad: &[f32],
    side_ls: &[f32],
) -> Candidates {
    let sc = Scale::new(plan.dpi);
    let items: Vec<Candidate> = plan
        .comps
        .into_par_iter()
        .enumerate()
        .map(|(i, comp)| {
            let peak_z = plan.peaks[i];
            let crowd = plan.crowds[i];
            let length = plan.lengths[i];
            let thickness = plan.thicknesses[i];
            let (c0, c1) = plan.comp_ranges[i];
            let (r0, r1) = plan.ring_ranges[i];
            let (s0, s1) = plan.side_ranges[i];

            let mut zv: Vec<f32> = comp.iter().map(|&p| z[p]).collect();
            let p75_z = quantile(&mut zv, 0.75);
            let cv = &comp_vals[c0..c1];
            let peak_z25 = cv.iter().map(|v| v[0]).fold(0.0f32, f32::max);
            let peak_th = cv.iter().map(|v| v[3]).fold(0.0f32, f32::max);

            let mut s7_vals: Vec<f32> = Vec::new();
            let mut s15_vals: Vec<f32> = Vec::new();
            for (&p, v) in comp.iter().zip(cv) {
                if z[p] >= p75_z {
                    let denom = v[3].max(1e-4);
                    s7_vals.push(v[1] / denom);
                    s15_vals.push(v[2] / denom);
                }
            }
            let sharp7 = median(s7_vals);
            let sharp15 = median(s15_vals);
            let coarse_ratio = (peak_z25 / peak_z.max(1e-4)).min(1.0);

            let (busy3, ring99, ring_grad90) = if r0 == r1 {
                (0.0, 0.0, 0.0)
            } else {
                let mut rz = plan.ring_z_vals[r0..r1].to_vec();
                let mut rg = ring_grad[r0..r1].to_vec();
                let b3 = rz.iter().filter(|&&v| v >= 3.0).count() as f32 / rz.len() as f32;
                let r99 = quantile(&mut rz, 0.99);
                let rg90 = quantile(&mut rg, 0.90);
                (b3, r99, rg90)
            };

            let sl = &side_ls[s0..s1];
            let steps: Vec<f32> = sl.as_chunks::<2>().0.iter().map(|p| p[0] - p[1]).collect();
            let side_step = median(steps).abs();
            let side_ratio = side_step / peak_th.max(0.05);

            let s_strength = 0.65 * peak_z25.ln_1p() + 0.55 * p75_z.ln_1p();
            let eff_sharp = if thickness <= 5.0 {
                sharp7
            } else {
                sharp7.max(0.85 * sharp15)
            };
            let s_sharp = 2.2 * (eff_sharp - 0.65);
            let s_iso = 1.6 * (coarse_ratio - 0.75);
            let ring_ratio = peak_z / (ring99 + 1.0);
            let s_ring =
                0.35 * ring_ratio.min(4.0) - 4.5 * busy3 - 0.25 * (ring_grad90 - 2.5).max(0.0);
            let s_edge = -1.4 * side_ratio.min(2.0) - 1.5 * side_step;
            let s_crowd = -0.35 * ((crowd.saturating_sub(2)) as f32).ln_1p();
            let elong = (length / sc.s) / thickness.max(1.0);
            let s_filament = if side_ratio < 0.35 && coarse_ratio > 0.75 {
                1.2 * (eff_sharp - 0.65).max(0.0) * (elong - 2.0).max(0.0).ln_1p()
            } else {
                0.0
            };

            let score = s_strength + s_sharp + s_iso + s_ring + s_edge + s_crowd + s_filament;
            Candidate {
                pixels: comp,
                score,
                thickness,
            }
        })
        .collect();

    Candidates {
        width: plan.width,
        height: plan.height,
        dpi: plan.dpi,
        items,
        z,
    }
}

/// GPU-ready packed description of one repair piece.
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct GpuRepairPiece {
    pub x0: u32,
    pub y0: u32,
    pub bw: u32,
    pub bh: u32,
    pub ring_off: u32,
    pub ring_len: u32,
    pub fill_off: u32,
    pub fill_len: u32,
    pub both_off: u32,
    pub both_len: u32,
    pub search_r: u32,
    pub step: u32,
}

/// Packed repair workload ready to upload to GPU `softdust_repair.wgsl`.
pub struct PreparedRepair {
    pub defect_mask: Vec<u8>,
    pub defects: usize,
    pub pieces: Vec<GpuRepairPiece>,
    /// Packed `x | (y << 16)` local offsets within each piece's bbox.
    pub ring_pts: Vec<u32>,
    pub fill_pts: Vec<u32>,
    pub both_pts: Vec<u32>,
}

/// Build the packed GPU repair plan from cached candidates (fast: ~5 ms on 27 MP).
/// Returns `None` if candidates are not yet cached.
pub fn prepare_repair_cached(
    img: &Image16,
    raw: Option<&Image16>,
    negative: bool,
    set: &Settings,
    brush: Option<&BrushMask>,
) -> Option<PreparedRepair> {
    let raw = raw.filter(|r| r.width() == img.width() && r.height() == img.height());
    let src = raw.unwrap_or(img);
    let key = CacheKey {
        width: src.width(),
        height: src.height(),
        channels: src.channels(),
        is_raw: raw.is_some(),
        negative,
        polarity: set.polarity,
        dpi: set.dpi,
        content_hash: fast_image_hash(src),
    };
    let cell = CANDIDATE_CACHE.get_or_init(|| Mutex::new(None));
    let cands = cell.lock().ok().and_then(|g| {
        g.as_ref()
            .filter(|(k, _)| *k == key)
            .map(|(_, c)| Arc::clone(c))
    })?;
    Some(cands.prepare_repair(img.width() as usize, img.height() as usize, set, brush))
}

/// Compute the defect mask and pixel count using the cached candidate set, without
/// cloning or painting `img` (for deferred Mark-mode overlays in `pipeline::chain`).
pub fn mask_with(
    img: &Image16,
    raw: Option<&Image16>,
    negative: bool,
    set: &Settings,
    brush: Option<&BrushMask>,
) -> (Vec<u8>, usize) {
    let raw = raw.filter(|r| r.width() == img.width() && r.height() == img.height());
    let src = raw.unwrap_or(img);
    let cands = analyze_cached(src, raw.is_some(), negative, set.polarity, set.dpi);
    cands.mask(img.width() as usize, img.height() as usize, set, brush)
}

/// Run with the raw scan of the same frame for detection (soft-dust spec §4f).
///
/// `negative` is true when the tone input inverted a negative to make `img`. A raw scan
/// of another size is ignored. Candidate extraction is cached across repeated calls on
/// the same source image (e.g. while dragging Detection, Defect size, Extension, or Mode
/// sliders in the preview).
pub fn remove_with(
    img: &Image16,
    raw: Option<&Image16>,
    negative: bool,
    set: &Settings,
    brush: Option<&BrushMask>,
) -> Cleaned {
    let raw = raw.filter(|r| r.width() == img.width() && r.height() == img.height());
    let src = raw.unwrap_or(img);
    let cands = analyze_cached(src, raw.is_some(), negative, set.polarity, set.dpi);
    cands.apply(img, set, brush)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct CacheKey {
    width: u32,
    height: u32,
    channels: u8,
    is_raw: bool,
    negative: bool,
    polarity: Polarity,
    dpi: u32,
    content_hash: u64,
}

fn fast_image_hash(img: &Image16) -> u64 {
    let data = img.data();
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    let step = (data.len() / 4096).max(1);
    let mut i = 0;
    while i < data.len() {
        h ^= u64::from(data[i]);
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
        i += step;
    }
    h ^= data.len() as u64;
    h.wrapping_mul(0x0000_0100_0000_01b3)
}

type CacheEntry = (CacheKey, Arc<Candidates>);

static CANDIDATE_CACHE: OnceLock<Mutex<Option<CacheEntry>>> = OnceLock::new();

fn analyze_cached(
    src: &Image16,
    is_raw: bool,
    negative: bool,
    polarity: Polarity,
    dpi: u32,
) -> Arc<Candidates> {
    let key = CacheKey {
        width: src.width(),
        height: src.height(),
        channels: src.channels(),
        is_raw,
        negative,
        polarity,
        dpi,
        content_hash: fast_image_hash(src),
    };
    let cell = CANDIDATE_CACHE.get_or_init(|| Mutex::new(None));
    if let Ok(guard) = cell.lock()
        && let Some((k, c)) = guard.as_ref()
        && *k == key
    {
        return Arc::clone(c);
    }
    let cands = Arc::new(analyze(src, is_raw, negative, polarity, dpi));
    if let Ok(mut guard) = cell.lock() {
        *guard = Some((key, Arc::clone(&cands)));
    }
    cands
}

/// Fixed hysteresis thresholds on the per-scale robust z-map (soft-dust spec §4f).
const SEED_Z: f32 = 4.2;
const GROW_Z: f32 = 2.4;

/// Extract and score all slider-independent candidate defects on `src`.
pub fn analyze(
    src: &Image16,
    is_raw: bool,
    negative: bool,
    polarity: Polarity,
    dpi: u32,
) -> Candidates {
    let (w, h) = (src.width() as usize, src.height() as usize);
    if w == 0 || h == 0 {
        return Candidates {
            width: w,
            height: h,
            dpi,
            items: Vec::new(),
            z: Vec::new(),
        };
    }

    let sc = Scale::new(dpi);

    // Step 1: log2 luminance, lightly smoothed (3x3 binomial [1,2,1]/4 at <= 1600 ppi
    // to preserve 1-px hairs while taming grain; DPI-scaled box mean above that).
    let l = log_luma(src);
    let ls_k = sc.odd(3.0);
    let ls = if ls_k == 3 {
        binomial3(&l, w, h)
    } else {
        box_mean(&l, w, h, ls_k)
    };

    // Step 2: polarity in the detection domain (spec §4d step 2).
    let (dark, bright) = match (polarity, is_raw, negative) {
        (Polarity::Both, _, _) => (true, true),
        (Polarity::Auto, true, _) => (true, false),
        (Polarity::Auto, false, neg) => (!neg, neg),
        (Polarity::Bright, true, neg) => (neg, !neg),
        (Polarity::Dark, true, neg) => (!neg, neg),
        (Polarity::Bright, false, _) => (false, true),
        (Polarity::Dark, false, _) => (true, false),
    };

    // Step 3: DPI-scaled local grain level σ (floor for per-scale normalization).
    let sig_grain = grain_sigma(&ls, w, h, sc.odd(5.0), sc.len_min(32.0, 8));

    // Step 4: fixed multi-scale top-hats (7, 15, 25 px at 1600 ppi), each normalized by
    // its own local tile median and upper half-spread (p84 − p50).
    let tile = sc.len_min(48.0, 16);
    let th7 = top_hat(&ls, w, h, sc.odd(7.0), dark, bright);
    let th15 = top_hat(&ls, w, h, sc.odd(15.0), dark, bright);
    let th25 = top_hat(&ls, w, h, sc.odd(25.0), dark, bright);

    let z7 = robust_z(&th7, w, h, tile, &sig_grain);
    let z15 = robust_z(&th15, w, h, tile, &sig_grain);
    let z25 = robust_z(&th25, w, h, tile, &sig_grain);

    let z: Vec<f32> = z7
        .par_iter()
        .zip(&z15)
        .zip(&z25)
        .map(|((&a, &b), &c)| a.max(b).max(c))
        .collect();

    // Local gradient magnitude normalized by grain (slider-independent ring texture).
    let grad_z = grad_over_sigma(&ls, &sig_grain, w, h);

    // Step 5: fixed hysteresis segmentation with hard area & extent caps (O(W·H) worst-case).
    // Automatic global detection excludes a narrow 12-px film-edge margin, while `z` keeps
    // its true edge values so `BrushMode::Focus` works all the way to the image border.
    let edge = sc.len(12.0).min(w / 4).min(h / 4);
    let max_area = sc.area(4000.0).round() as usize;
    let max_extent = sc.len(500.0);
    let min_area = (sc.area(4.0).round() as usize).max(3);
    let comps = extract_components(
        &z, w, h, edge, SEED_Z, GROW_Z, min_area, max_area, max_extent,
    );

    // Fixed strong-candidate centres for slider-independent crowding.
    let centres: Vec<(f32, f32)> = comps.iter().map(|c| centre(c, w)).collect();
    let peaks: Vec<f32> = comps
        .iter()
        .map(|c| c.iter().map(|&p| z[p]).fold(0.0f32, f32::max))
        .collect();
    let strong_centres: Vec<(f32, f32)> = centres
        .iter()
        .zip(&peaks)
        .filter(|&(_, &pk)| pk >= 5.5)
        .map(|(&pt, _)| pt)
        .collect();
    let crowd_r2 = (120.0 * sc.s).powi(2);

    // Step 6: compute continuous dust score per component (parallel, deterministic order).
    let items: Vec<Candidate> = comps
        .into_par_iter()
        .enumerate()
        .map(|(i, comp)| {
            let (cx, cy) = centres[i];
            let peak_z = peaks[i];
            let crowd = strong_centres
                .iter()
                .filter(|&&(x, y)| (x - cx).powi(2) + (y - cy).powi(2) < crowd_r2)
                .count()
                .saturating_sub(usize::from(peak_z >= 5.5));
            let (score, thickness) = score_component(
                &comp, cx, cy, peak_z, crowd, &z, &z25, &th7, &th15, &th25, &ls, &grad_z, w, h, &sc,
            );
            Candidate {
                pixels: comp,
                score,
                thickness,
            }
        })
        .collect();

    Candidates {
        width: w,
        height: h,
        dpi,
        items,
        z,
    }
}

/// High-sensitivity hysteresis extraction confined to a `BrushMode::Focus` mask.
/// Ignores scene-edge, crowding, and ring-texture penalties so faint wisps and hairs
/// crossing high-contrast edges are traced cleanly inside the user's stroke.
#[allow(clippy::too_many_arguments)]
fn extract_focus_components(
    z: &[f32],
    focus: &[bool],
    w: usize,
    h: usize,
    hi: f32,
    lo: f32,
    min_area: usize,
    max_area: usize,
    max_extent: usize,
    max_thick: f32,
    sc: &Scale,
) -> Vec<Vec<usize>> {
    let mut seen = vec![false; w * h];
    let mut out = Vec::new();
    let mut q = VecDeque::new();
    for start in 0..w * h {
        if !focus[start] || seen[start] || z[start] < hi {
            continue;
        }
        seen[start] = true;
        q.push_back(start);
        let mut comp = Vec::new();
        let (sx, sy) = (start % w, start / w);
        let (mut x0, mut x1, mut y0, mut y1) = (sx, sx, sy, sy);
        let mut too_big = false;
        while let Some(p) = q.pop_front() {
            let (x, y) = (p % w, p / w);
            if !too_big {
                comp.push(p);
                x0 = x0.min(x);
                x1 = x1.max(x);
                y0 = y0.min(y);
                y1 = y1.max(y);
                if comp.len() > max_area || (x1 - x0) > max_extent || (y1 - y0) > max_extent {
                    too_big = true;
                    comp.clear();
                }
            }
            let (xi, yi) = (x as isize, y as isize);
            for dy in -1..=1 {
                let yy = yi + dy;
                if yy < 0 || yy >= h as isize {
                    continue;
                }
                for dx in -1..=1 {
                    let xx = xi + dx;
                    if xx < 0 || xx >= w as isize {
                        continue;
                    }
                    let n = yy as usize * w + xx as usize;
                    if focus[n] && !seen[n] && z[n] >= lo {
                        seen[n] = true;
                        q.push_back(n);
                    }
                }
            }
        }
        if !too_big && comp.len() >= min_area {
            let (cx, cy) = centre(&comp, w);
            let (mut sxx, mut syy, mut sxy) = (0f32, 0f32, 0f32);
            for &p in &comp {
                let (dx, dy) = ((p % w) as f32 - cx, (p / w) as f32 - cy);
                sxx += dx * dx;
                syy += dy * dy;
                sxy += dx * dy;
            }
            let n = (comp.len().max(2) - 1) as f32;
            let (a, b, c) = (sxx / n, syy / n, sxy / n);
            let disc = (((a - b) * 0.5).powi(2) + c * c).sqrt();
            let l1 = ((a + b) * 0.5 + disc).max(0.0);
            let length = 4.0 * l1.sqrt();
            let thickness = (comp.len() as f32 / length.max(1.0)) / sc.s;
            if thickness <= max_thick {
                out.push(comp);
            }
        }
    }
    out
}

// --------------------------------------------------------------------------- scaling

/// Physical lengths are defined at 1600 ppi and scaled by `dpi / 1600` (spec §4d, §4f).
struct Scale {
    s: f32,
}

impl Scale {
    fn new(dpi: u32) -> Self {
        Self {
            s: (dpi.max(1) as f32 / 1600.0).max(1e-3),
        }
    }
    /// `max(1, round(n × s))`.
    fn len(&self, n: f32) -> usize {
        ((n * self.s).round() as usize).max(1)
    }
    /// A length with a floor, for tiles.
    fn len_min(&self, n: f32, min: usize) -> usize {
        self.len(n).max(min)
    }
    /// An odd window side of at least 3.
    fn odd(&self, n: f32) -> usize {
        (self.len(n) | 1).max(3)
    }
    fn area(&self, a: f32) -> f32 {
        a * self.s * self.s
    }
}

// --------------------------------------------------------------------------- filters

fn log_luma(img: &Image16) -> Vec<f32> {
    let ch = img.channels() as usize;
    img.data()
        .par_chunks(ch)
        .map(|p| {
            let y = if ch == 1 {
                f32::from(p[0])
            } else {
                (f32::from(p[0]) + f32::from(p[1]) + f32::from(p[2])) / 3.0
            };
            (y + 1.0).log2()
        })
        .collect()
}

/// Separable 3×3 binomial filter (`[1, 2, 1] / 4`), edges replicated.
/// Preserves 50% more amplitude on 1-px hairs than a flat 3×3 box mean while still
/// suppressing single-pixel grain extremes.
fn binomial3(a: &[f32], w: usize, h: usize) -> Vec<f32> {
    let mut horiz = vec![0f32; w * h];
    horiz
        .par_chunks_mut(w)
        .zip(a.par_chunks(w))
        .for_each(|(o, row)| {
            for x in 0..w {
                let l = row[x.saturating_sub(1)];
                let c = row[x];
                let r = row[(x + 1).min(w - 1)];
                o[x] = 0.25 * l + 0.5 * c + 0.25 * r;
            }
        });
    let mut out = vec![0f32; w * h];
    out.par_chunks_mut(w).enumerate().for_each(|(y, o)| {
        let r0 = &horiz[y.saturating_sub(1) * w..y.saturating_sub(1) * w + w];
        let r1 = &horiz[y * w..y * w + w];
        let r2 = &horiz[(y + 1).min(h - 1) * w..(y + 1).min(h - 1) * w + w];
        for x in 0..w {
            o[x] = 0.25 * r0[x] + 0.5 * r1[x] + 0.25 * r2[x];
        }
    });
    out
}

/// Mean over a `k × k` square, edges replicated (separable running sums in `f64`).
fn box_mean(a: &[f32], w: usize, h: usize, k: usize) -> Vec<f32> {
    if k <= 1 {
        return a.to_vec();
    }
    let rows = box_rows(a, w, h, k);
    let t = transpose(&rows, w, h);
    let cols = box_rows(&t, h, w, k);
    transpose(&cols, h, w)
}

fn box_rows(a: &[f32], w: usize, h: usize, k: usize) -> Vec<f32> {
    let r = (k / 2) as isize;
    let mut out = vec![0f32; w * h];
    out.par_chunks_mut(w)
        .zip(a.par_chunks(w))
        .take(h)
        .for_each(|(o, row)| {
            let at = |i: isize| f64::from(row[i.clamp(0, w as isize - 1) as usize]);
            let mut s: f64 = (-r..=r).map(at).sum();
            for (x, v) in o.iter_mut().enumerate() {
                *v = (s / k as f64) as f32;
                s += at(x as isize + r + 1) - at(x as isize - r);
            }
        });
    out
}

/// Cache-blocked 32×32 parallel transpose (`w × h` -> `h × w`).
fn transpose(a: &[f32], w: usize, h: usize) -> Vec<f32> {
    const B: usize = 32;
    let mut out = vec![0f32; w * h];
    out.par_chunks_mut(B * h).enumerate().for_each(|(bx, dst)| {
        let x0 = bx * B;
        let x1 = (x0 + B).min(w);
        let mut by = 0;
        while by < h {
            let y1 = (by + B).min(h);
            for y in by..y1 {
                let srow = &a[y * w..];
                for x in x0..x1 {
                    dst[(x - x0) * h + y] = srow[x];
                }
            }
            by += B;
        }
    });
    out
}

/// Thread-local scratch buffers for [`minmax_line`], avoiding per-row heap allocations.
#[derive(Default)]
struct MinMaxScratch {
    padded: Vec<f32>,
    g: Vec<f32>,
    hh: Vec<f32>,
}

/// Running maximum or minimum over `k` samples, edges replicated (van Herk / Gil–Werman).
fn minmax_line(line: &[f32], k: usize, max: bool, out: &mut [f32], sc: &mut MinMaxScratch) {
    let n = line.len();
    let p = k / 2;
    let m = n + 2 * p;
    sc.padded.clear();
    sc.padded.reserve(m);
    let first = line[0];
    let last = line[n - 1];
    sc.padded.resize(p, first);
    sc.padded.extend_from_slice(line);
    sc.padded.resize(m, last);

    sc.g.clear();
    sc.g.extend_from_slice(&sc.padded);
    sc.hh.clear();
    sc.hh.extend_from_slice(&sc.padded);

    if max {
        for i in 1..m {
            if i % k != 0 {
                sc.g[i] = sc.g[i - 1].max(sc.padded[i]);
            }
        }
        for i in (0..m - 1).rev() {
            if (i + 1) % k != 0 {
                sc.hh[i] = sc.hh[i + 1].max(sc.padded[i]);
            }
        }
        for (i, o) in out.iter_mut().enumerate().take(n) {
            *o = sc.hh[i].max(sc.g[i + k - 1]);
        }
    } else {
        for i in 1..m {
            if i % k != 0 {
                sc.g[i] = sc.g[i - 1].min(sc.padded[i]);
            }
        }
        for i in (0..m - 1).rev() {
            if (i + 1) % k != 0 {
                sc.hh[i] = sc.hh[i + 1].min(sc.padded[i]);
            }
        }
        for (i, o) in out.iter_mut().enumerate().take(n) {
            *o = sc.hh[i].min(sc.g[i + k - 1]);
        }
    }
}

fn minmax_rows(src: &[f32], w: usize, k: usize, max: bool) -> Vec<f32> {
    let mut out = vec![0f32; src.len()];
    out.par_chunks_mut(w).zip(src.par_chunks(w)).for_each_init(
        MinMaxScratch::default,
        |sc, (o, row)| {
            minmax_line(row, k, max, o, sc);
        },
    );
    out
}

/// Square closing (`erosion(dilation(a))`) using 2 transposes instead of 4, since
/// `min_x(min_y(max_y(max_x(a)))) == min_y(min_x(max_y(max_x(a))))`.
fn closing(a: &[f32], w: usize, h: usize, k: usize) -> Vec<f32> {
    let h_max = minmax_rows(a, w, k, true);
    let t = transpose(&h_max, w, h);
    let v_max = minmax_rows(&t, h, k, true);
    let v_min = minmax_rows(&v_max, h, k, false);
    let u = transpose(&v_min, h, w);
    minmax_rows(&u, w, k, false)
}

/// Square opening (`dilation(erosion(a))`) using 2 transposes instead of 4.
fn opening(a: &[f32], w: usize, h: usize, k: usize) -> Vec<f32> {
    let h_min = minmax_rows(a, w, k, false);
    let t = transpose(&h_min, w, h);
    let v_min = minmax_rows(&t, h, k, false);
    let v_max = minmax_rows(&v_min, h, k, true);
    let u = transpose(&v_max, h, w);
    minmax_rows(&u, w, k, true)
}

fn top_hat(ls: &[f32], w: usize, h: usize, k: usize, dark: bool, bright: bool) -> Vec<f32> {
    let mut th = vec![0f32; w * h];
    if dark {
        let c = closing(ls, w, h, k);
        th.par_iter_mut()
            .zip(&c)
            .zip(ls)
            .for_each(|((t, &c), &v)| *t = t.max(c - v));
    }
    if bright {
        let o = opening(ls, w, h, k);
        th.par_iter_mut()
            .zip(&o)
            .zip(ls)
            .for_each(|((t, &o), &v)| *t = t.max(v - o));
    }
    th
}

/// The `q`-quantile of `vals` (nearest rank on the sorted values).
fn quantile(vals: &mut [f32], q: f32) -> f32 {
    if vals.is_empty() {
        return 0.0;
    }
    let k = ((vals.len() - 1) as f32 * q).round() as usize;
    *vals.select_nth_unstable_by(k, f32::total_cmp).1
}

fn median(mut vals: Vec<f32>) -> f32 {
    quantile(&mut vals, 0.5)
}

/// Overlapping half-stride tile median and upper quantile (p84), bilinearly interpolated
/// between tile centres. Shift-invariant across arbitrary crop offsets and avoids block
/// seams without needing extra box-smoothing passes.
fn tile_med_and_p84(a: &[f32], w: usize, h: usize, tile: usize) -> (Vec<f32>, Vec<f32>) {
    let step = (tile / 2).max(4);
    let half = (tile / 2) as isize;
    let gw = w.div_ceil(step) + 1;
    let gh = h.div_ceil(step) + 1;
    let stats: Vec<(f32, f32)> = (0..gw * gh)
        .into_par_iter()
        .map_init(
            || Vec::with_capacity(tile * tile),
            |vals, g| {
                let (gx, gy) = (g % gw, g / gw);
                let cx = (gx * step) as isize;
                let cy = (gy * step) as isize;
                let y0 = (cy - half).max(0) as usize;
                let y1 = ((cy + half) as usize).min(h);
                let x0 = (cx - half).max(0) as usize;
                let x1 = ((cx + half) as usize).min(w);
                vals.clear();
                for y in y0..y1 {
                    vals.extend_from_slice(&a[y * w + x0..y * w + x1]);
                }
                if vals.is_empty() {
                    return (0.0, 0.0);
                }
                let k50 = ((vals.len() - 1) as f32 * 0.5).round() as usize;
                let k84 = ((vals.len() - 1) as f32 * 0.84).round() as usize;
                let med = *vals.select_nth_unstable_by(k50, f32::total_cmp).1;
                let p84 = if k84 > k50 {
                    *vals[k50 + 1..]
                        .select_nth_unstable_by(k84 - k50 - 1, f32::total_cmp)
                        .1
                } else {
                    med
                };
                (med, p84)
            },
        )
        .collect();
    let mut med = vec![0f32; w * h];
    let mut p84 = vec![0f32; w * h];
    med.par_chunks_mut(w)
        .zip(p84.par_chunks_mut(w))
        .enumerate()
        .for_each(|(y, (m_row, p_row))| {
            let gy = (y / step).min(gh - 2);
            let fy = ((y - gy * step) as f32 / step as f32).clamp(0.0, 1.0);
            let fy0 = 1.0 - fy;
            let row0 = gy * gw;
            let row1 = (gy + 1) * gw;
            for x in 0..w {
                let gx = (x / step).min(gw - 2);
                let fx = ((x - gx * step) as f32 / step as f32).clamp(0.0, 1.0);
                let fx0 = 1.0 - fx;
                let s00 = stats[row0 + gx];
                let s10 = stats[row0 + gx + 1];
                let s01 = stats[row1 + gx];
                let s11 = stats[row1 + gx + 1];
                m_row[x] = fy0 * (fx0 * s00.0 + fx * s10.0) + fy * (fx0 * s01.0 + fx * s11.0);
                p_row[x] = fy0 * (fx0 * s00.1 + fx * s10.1) + fy * (fx0 * s01.1 + fx * s11.1);
            }
        });
    (med, p84)
}

/// Per-scale robust z-score: `max(0, (th − med) / max(p84 − med, sig_grain))`.
fn robust_z(th: &[f32], w: usize, h: usize, tile: usize, sig_grain: &[f32]) -> Vec<f32> {
    let (med, p84) = tile_med_and_p84(th, w, h, tile);
    th.par_iter()
        .zip(&med)
        .zip(&p84)
        .zip(sig_grain)
        .map(|(((&t, &m), &hi), &sf)| {
            let spread = (hi - m).max(sf);
            ((t - m) / spread).max(0.0)
        })
        .collect()
}

/// Local grain level σ: `1.4826 × median |ls − box(ls, hp_k)|` on overlapping half-stride
/// tiles, bilinearly interpolated.
fn grain_sigma(ls: &[f32], w: usize, h: usize, hp_k: usize, tile: usize) -> Vec<f32> {
    let b = box_mean(ls, w, h, hp_k);
    let hp: Vec<f32> = ls
        .par_iter()
        .zip(&b)
        .map(|(&v, &m)| (v - m).abs())
        .collect();
    let step = (tile / 2).max(4);
    let half = (tile / 2) as isize;
    let gw = w.div_ceil(step) + 1;
    let gh = h.div_ceil(step) + 1;
    let grid: Vec<f32> = (0..gw * gh)
        .into_par_iter()
        .map_init(
            || Vec::with_capacity(tile * tile),
            |vals, g| {
                let (gx, gy) = (g % gw, g / gw);
                let cx = (gx * step) as isize;
                let cy = (gy * step) as isize;
                let y0 = (cy - half).max(0) as usize;
                let y1 = ((cy + half) as usize).min(h);
                let x0 = (cx - half).max(0) as usize;
                let x1 = ((cx + half) as usize).min(w);
                vals.clear();
                for y in y0..y1 {
                    vals.extend_from_slice(&hp[y * w + x0..y * w + x1]);
                }
                (1.4826 * quantile(vals, 0.5)).max(1e-4)
            },
        )
        .collect();
    let mut out = vec![0f32; w * h];
    out.par_chunks_mut(w).enumerate().for_each(|(y, row)| {
        let gy = (y / step).min(gh - 2);
        let fy = ((y - gy * step) as f32 / step as f32).clamp(0.0, 1.0);
        let fy0 = 1.0 - fy;
        let row0 = gy * gw;
        let row1 = (gy + 1) * gw;
        for (x, dst) in row.iter_mut().enumerate() {
            let gx = (x / step).min(gw - 2);
            let fx = ((x - gx * step) as f32 / step as f32).clamp(0.0, 1.0);
            let fx0 = 1.0 - fx;
            *dst = (fy0 * (fx0 * grid[row0 + gx] + fx * grid[row0 + gx + 1])
                + fy * (fx0 * grid[row1 + gx] + fx * grid[row1 + gx + 1]))
                .max(1e-4);
        }
    });
    out
}

/// Grain-normalized gradient magnitude `sqrt(gx² + gy²) / sigma`.
fn grad_over_sigma(ls: &[f32], sigma: &[f32], w: usize, h: usize) -> Vec<f32> {
    let mut out = vec![0f32; w * h];
    out.par_chunks_mut(w).enumerate().for_each(|(y, row)| {
        let prev_y = y.saturating_sub(1);
        for (x, dst) in row.iter_mut().enumerate() {
            let idx = y * w + x;
            let gx = ls[idx] - ls[y * w + x.saturating_sub(1)];
            let gy = ls[idx] - ls[prev_y * w + x];
            *dst = (gx * gx + gy * gy).sqrt() / sigma[idx];
        }
    });
    out
}

// ------------------------------------------------------------------------ components

/// 8-connected components of `z ≥ lo` containing a seed `z ≥ hi`, in raster order of
/// their first seed. Components exceeding `max_area` or `max_extent` still flood-fill
/// `seen` (guaranteeing `O(W·H)` time and preventing fragmentation) and are discarded.
#[allow(clippy::too_many_arguments)]
fn extract_components(
    z: &[f32],
    w: usize,
    h: usize,
    edge: usize,
    hi: f32,
    lo: f32,
    min_area: usize,
    max_area: usize,
    max_extent: usize,
) -> Vec<Vec<usize>> {
    let mut seen = vec![false; w * h];
    let mut out = Vec::new();
    let mut q = VecDeque::new();
    let in_bounds = |x: usize, y: usize| x >= edge && y >= edge && x + edge < w && y + edge < h;
    for start in 0..w * h {
        let (sx, sy) = (start % w, start / w);
        if !in_bounds(sx, sy) || seen[start] || z[start] < hi {
            continue;
        }
        seen[start] = true;
        q.push_back(start);
        let mut comp = Vec::new();
        let (mut x0, mut x1, mut y0, mut y1) = (sx, sx, sy, sy);
        let mut too_big = false;
        while let Some(p) = q.pop_front() {
            let (x, y) = (p % w, p / w);
            if !too_big {
                comp.push(p);
                x0 = x0.min(x);
                x1 = x1.max(x);
                y0 = y0.min(y);
                y1 = y1.max(y);
                if comp.len() > max_area || (x1 - x0) > max_extent || (y1 - y0) > max_extent {
                    too_big = true;
                    comp.clear();
                }
            }
            let (xi, yi) = (x as isize, y as isize);
            for dy in -1..=1 {
                let yy = yi + dy;
                if yy < edge as isize || yy + edge as isize >= h as isize {
                    continue;
                }
                for dx in -1..=1 {
                    let xx = xi + dx;
                    if xx < edge as isize || xx + edge as isize >= w as isize {
                        continue;
                    }
                    let n = yy as usize * w + xx as usize;
                    if !seen[n] && z[n] >= lo {
                        seen[n] = true;
                        q.push_back(n);
                    }
                }
            }
        }
        if !too_big && comp.len() >= min_area {
            out.push(comp);
        }
    }
    out
}

fn centre(comp: &[usize], w: usize) -> (f32, f32) {
    let n = comp.len() as f32;
    let (sx, sy) = comp.iter().fold((0f32, 0f32), |(sx, sy), &p| {
        (sx + (p % w) as f32, sy + (p / w) as f32)
    });
    (sx / n, sy / n)
}

/// A component's bounding box, grown by `pad` and clipped: `(x0, y0, x1, y1)`, end-exclusive.
fn bbox(comp: &[usize], w: usize, h: usize, pad: usize) -> (usize, usize, usize, usize) {
    let (mut x0, mut y0, mut x1, mut y1) = (usize::MAX, usize::MAX, 0, 0);
    for &p in comp {
        let (x, y) = (p % w, p / w);
        x0 = x0.min(x);
        y0 = y0.min(y);
        x1 = x1.max(x);
        y1 = y1.max(y);
    }
    (
        x0.saturating_sub(pad),
        y0.saturating_sub(pad),
        (x1 + pad + 1).min(w),
        (y1 + pad + 1).min(h),
    )
}

/// Square dilation (`grow`) or erosion of a small mask by radius `r`.
fn morph(m: &[bool], w: usize, h: usize, r: usize, grow: bool) -> Vec<bool> {
    let pass = |src: &[bool], w: usize, h: usize| {
        let mut out = vec![false; w * h];
        for y in 0..h {
            let row = &src[y * w..(y + 1) * w];
            for x in 0..w {
                let lo = x.saturating_sub(r);
                let hi = (x + r).min(w - 1);
                out[y * w + x] = if grow {
                    row[lo..=hi].iter().any(|&v| v)
                } else {
                    x >= r && x + r < w && row[lo..=hi].iter().all(|&v| v)
                };
            }
        }
        out
    };
    let rows = pass(m, w, h);
    let mut t = vec![false; w * h];
    for y in 0..h {
        for x in 0..w {
            t[x * h + y] = rows[y * w + x];
        }
    }
    let cols = pass(&t, h, w);
    let mut out = vec![false; w * h];
    for y in 0..h {
        for x in 0..w {
            out[y * w + x] = cols[x * h + y];
        }
    }
    out
}

/// Compute continuous dust likelihood score and normalized thickness for one component.
#[allow(clippy::too_many_arguments)]
fn score_component(
    comp: &[usize],
    cx: f32,
    cy: f32,
    peak_z: f32,
    crowd: usize,
    z: &[f32],
    z25: &[f32],
    th7: &[f32],
    th15: &[f32],
    th25: &[f32],
    ls: &[f32],
    grad_z: &[f32],
    w: usize,
    h: usize,
    sc: &Scale,
) -> (f32, f32) {
    let area = comp.len();
    let mut zv: Vec<f32> = comp.iter().map(|&p| z[p]).collect();
    let p75_z = quantile(&mut zv, 0.75);
    let peak_z25 = comp.iter().map(|&p| z25[p]).fold(0.0f32, f32::max);
    let peak_th = comp.iter().map(|&p| th25[p]).fold(0.0f32, f32::max);

    // Fine-to-coarse top-hat sharpness over the component's core (z >= p75_z).
    let mut s7_vals: Vec<f32> = Vec::new();
    let mut s15_vals: Vec<f32> = Vec::new();
    for &p in comp {
        if z[p] >= p75_z {
            let denom = th25[p].max(1e-4);
            s7_vals.push(th7[p] / denom);
            s15_vals.push(th15[p] / denom);
        }
    }
    let sharp7 = median(s7_vals);
    let sharp15 = median(s15_vals);
    let coarse_ratio = (peak_z25 / peak_z.max(1e-4)).min(1.0);

    // PCA shape & minor-axis normal.
    let (mut sxx, mut syy, mut sxy) = (0f32, 0f32, 0f32);
    for &p in comp {
        let (dx, dy) = ((p % w) as f32 - cx, (p / w) as f32 - cy);
        sxx += dx * dx;
        syy += dy * dy;
        sxy += dx * dy;
    }
    let n = (area.max(2) - 1) as f32;
    let (a, b, c) = (sxx / n, syy / n, sxy / n);
    let disc = (((a - b) * 0.5).powi(2) + c * c).sqrt();
    let l1 = ((a + b) * 0.5 + disc).max(0.0);
    let l2 = ((a + b) * 0.5 - disc).max(0.0);
    let length = 4.0 * l1.sqrt();
    let thickness = (area as f32 / length.max(1.0)) / sc.s;

    let (mut nx, mut ny) = if c.abs() > 1e-9 {
        (l2 - b, c)
    } else if a <= b {
        (1.0, 0.0)
    } else {
        (0.0, 1.0)
    };
    let nl = (nx * nx + ny * ny).sqrt().max(1e-9);
    nx /= nl;
    ny /= nl;

    // Ring 4..16 px around the component.
    let near = sc.len(4.0);
    let far = sc.len(16.0);
    let (x0, y0, x1, y1) = bbox(comp, w, h, far + 1);
    let (bw, bh) = (x1 - x0, y1 - y0);
    let mut m = vec![false; bw * bh];
    for &p in comp {
        m[(p / w - y0) * bw + (p % w - x0)] = true;
    }
    let g_near = morph(&m, bw, bh, near, true);
    let g_far = morph(&m, bw, bh, far, true);
    let mut ring_z: Vec<f32> = Vec::new();
    let mut ring_g: Vec<f32> = Vec::new();
    for yy in 0..bh {
        for xx in 0..bw {
            let i = yy * bw + xx;
            if g_far[i] && !g_near[i] {
                let gi = (y0 + yy) * w + x0 + xx;
                ring_z.push(z[gi]);
                ring_g.push(grad_z[gi]);
            }
        }
    }
    let (busy3, ring99, ring_grad90) = if ring_z.is_empty() {
        (0.0, 0.0, 0.0)
    } else {
        let b3 = ring_z.iter().filter(|&&v| v >= 3.0).count() as f32 / ring_z.len() as f32;
        let r99 = quantile(&mut ring_z, 0.99);
        let rg90 = quantile(&mut ring_g, 0.90);
        (b3, r99, rg90)
    };

    // Tone step across the minor axis (6 px out on each side).
    let off = sc.len(6.0) as f32;
    let at = |x: f32, y: f32| {
        let xi = (x.round() as isize).clamp(0, w as isize - 1) as usize;
        let yi = (y.round() as isize).clamp(0, h as isize - 1) as usize;
        ls[yi * w + xi]
    };
    let steps: Vec<f32> = comp
        .iter()
        .map(|&p| {
            let (x, y) = ((p % w) as f32, (p / w) as f32);
            at(x + off * nx, y + off * ny) - at(x - off * nx, y - off * ny)
        })
        .collect();
    let side_step = median(steps).abs();
    let side_ratio = side_step / peak_th.max(0.05);

    // Continuous dust score (all soft terms, no hard cliffs; soft-dust spec §4f).
    let s_strength = 0.65 * peak_z25.ln_1p() + 0.55 * p75_z.ln_1p();
    let eff_sharp = if thickness <= 5.0 {
        sharp7
    } else {
        sharp7.max(0.85 * sharp15)
    };
    let s_sharp = 2.2 * (eff_sharp - 0.65);
    let s_iso = 1.6 * (coarse_ratio - 0.75);
    let ring_ratio = peak_z / (ring99 + 1.0);
    let s_ring = 0.35 * ring_ratio.min(4.0) - 4.5 * busy3 - 0.25 * (ring_grad90 - 2.5).max(0.0);
    let s_edge = -1.4 * side_ratio.min(2.0) - 1.5 * side_step;
    let s_crowd = -0.35 * ((crowd.saturating_sub(2)) as f32).ln_1p();
    // Thin, sharp, symmetric filaments (faint hairs/scratches on smooth areas) get a
    // gentle elongation boost; broad tile edges (eff_sharp < 0.65) and step edges get 0.
    let elong = (length / sc.s) / thickness.max(1.0);
    let s_filament = if side_ratio < 0.35 && coarse_ratio > 0.75 {
        1.2 * (eff_sharp - 0.65).max(0.0) * (elong - 2.0).max(0.0).ln_1p()
    } else {
        0.0
    };

    let score = s_strength + s_sharp + s_iso + s_ring + s_edge + s_crowd + s_filament;
    (score, thickness)
}

// --------------------------------------------------------------------------- repair

/// Patch-copy fill of the kept components, piece by piece (soft-dust spec §4d step 9).
///
/// Finds the best donor patch for every piece in parallel (using an integral image for
/// O(1) defect-overlap checks and early-exit pruning on ring error), then applies the
/// patch copies in deterministic order.
fn repair(out: &mut Image16, defect: &[bool], comps: &[&Vec<usize>], extension: u8, sc: &Scale) {
    let (w, h) = (out.width() as usize, out.height() as usize);
    let ch = out.channels() as usize;
    let lum: Vec<f32> = out
        .data()
        .par_chunks(ch)
        .map(|p| {
            if ch == 3 {
                (f32::from(p[0]) + f32::from(p[1]) + f32::from(p[2])) * (1.0 / 3.0)
            } else {
                p.iter().map(|&v| f32::from(v)).sum::<f32>() / ch as f32
            }
        })
        .collect();
    let defect_sat = build_defect_sat(defect, w, h);

    let grow = (f32::from(extension.min(10)) * sc.s).round() as usize;
    let ring_r = sc.len(3.0);
    let split = 24.0 * sc.s;
    let piece = sc.len(20.0);
    let step = sc.len(2.0);
    let pad = grow + ring_r + 1;
    let r_min = sc.len(12.0);

    let mut all_pieces: Vec<Vec<usize>> = Vec::new();
    for comp in comps {
        let comp: Vec<usize> = comp.iter().copied().filter(|&p| defect[p]).collect();
        if comp.is_empty() {
            continue;
        }
        let (x0, y0, x1, y1) = bbox(&comp, w, h, 0);
        let vertical = y1 - y0 >= x1 - x0;
        let span = (y1 - y0).max(x1 - x0) as f32;
        if span <= split {
            all_pieces.push(comp);
        } else {
            let start = if vertical { y0 } else { x0 };
            let end = if vertical { y1 } else { x1 };
            for s in (start..end).step_by(piece) {
                let pc: Vec<usize> = comp
                    .iter()
                    .copied()
                    .filter(|&p| {
                        let k = if vertical { p / w } else { p % w };
                        k >= s && k < s + piece
                    })
                    .collect();
                if !pc.is_empty() {
                    all_pieces.push(pc);
                }
            }
        }
    }

    let plans: Vec<Option<PiecePlan>> = all_pieces
        .par_iter()
        .map(|pc| {
            plan_piece(
                &lum,
                defect,
                &defect_sat,
                pc,
                w,
                h,
                grow,
                ring_r,
                pad,
                step,
                r_min,
            )
        })
        .collect();

    let data = out.data_mut();
    let mut shift = vec![0f32; ch];
    for plan in plans.into_iter().flatten() {
        let (x0, y0, sx, sy) = (plan.x0, plan.y0, plan.sx, plan.sy);
        let inv_ring = 1.0 / plan.ring.len() as f32;
        for (c, s) in shift.iter_mut().enumerate() {
            let (mut t_sum, mut s_sum) = (0f32, 0f32);
            for &(x, y) in &plan.ring {
                t_sum += f32::from(data[((y0 + y) * w + x0 + x) * ch + c]);
                s_sum += f32::from(data[((sy + y) * w + sx + x) * ch + c]);
            }
            *s = (t_sum - s_sum) * inv_ring;
        }
        for &(x, y) in &plan.fill {
            let t = (y0 + y) * w + x0 + x;
            let s = (sy + y) * w + sx + x;
            for (c, &sh) in shift.iter().enumerate() {
                let v = (f32::from(data[s * ch + c]) + sh)
                    .round()
                    .clamp(0.0, 65535.0);
                data[t * ch + c] = v as u16;
            }
        }
    }
}

/// 2D summed-area table (integral image) of `defect` with stride `w + 1`.
fn build_defect_sat(defect: &[bool], w: usize, h: usize) -> Vec<u32> {
    let sw = w + 1;
    let mut sat = vec![0u32; sw * (h + 1)];
    // Row prefix sums in parallel.
    sat[sw..]
        .par_chunks_mut(sw)
        .zip(defect.par_chunks(w))
        .for_each(|(srow, drow)| {
            let mut acc = 0u32;
            for (x, &d) in drow.iter().enumerate() {
                acc += u32::from(d);
                srow[x + 1] = acc;
            }
        });
    // Vertical accumulation (sequential over rows, contiguous SIMD-friendly additions).
    for y in 1..=h {
        let (prev, curr) = sat.split_at_mut(y * sw);
        let p = &prev[(y - 1) * sw..y * sw];
        let c = &mut curr[..sw];
        for (dst, &above) in c.iter_mut().zip(p) {
            *dst += above;
        }
    }
    sat
}

#[inline]
fn sat_rect_sum(sat: &[u32], sw: usize, x0: usize, y0: usize, bw: usize, bh: usize) -> u32 {
    let x1 = x0 + bw;
    let y1 = y0 + bh;
    sat[y1 * sw + x1] + sat[y0 * sw + x0] - sat[y0 * sw + x1] - sat[y1 * sw + x0]
}

struct PiecePlan {
    x0: usize,
    y0: usize,
    sx: usize,
    sy: usize,
    ring: Vec<(usize, usize)>,
    fill: Vec<(usize, usize)>,
}

#[allow(clippy::too_many_arguments)]
fn plan_piece(
    lum: &[f32],
    defect: &[bool],
    defect_sat: &[u32],
    pc: &[usize],
    w: usize,
    h: usize,
    grow: usize,
    ring_r: usize,
    pad: usize,
    step: usize,
    r_min: usize,
) -> Option<PiecePlan> {
    let (x0, y0, x1, y1) = bbox(pc, w, h, pad);
    let (bw, bh) = (x1 - x0, y1 - y0);
    let mut m = vec![false; bw * bh];
    for &p in pc {
        m[(p / w - y0) * bw + (p % w - x0)] = true;
    }
    let sub = if grow > 0 {
        morph(&m, bw, bh, grow, true)
    } else {
        m
    };
    let around = morph(&sub, bw, bh, ring_r, true);
    let ring: Vec<(usize, usize)> = (0..bw * bh)
        .filter(|&i| around[i] && !sub[i])
        .map(|i| (i % bw, i / bw))
        .collect();
    let fill: Vec<(usize, usize)> = (0..bw * bh)
        .filter(|&i| sub[i])
        .map(|i| (i % bw, i / bw))
        .collect();
    if ring.is_empty() || fill.is_empty() {
        return None;
    }
    let both: Vec<(usize, usize)> = (0..bw * bh)
        .filter(|&i| around[i])
        .map(|i| (i % bw, i / bw))
        .collect();
    let inv_ring = 1.0 / ring.len() as f32;
    let mut tmean = 0f32;
    let mut tgt_c: Vec<f32> = Vec::with_capacity(ring.len());
    for &(x, y) in &ring {
        let v = lum[(y0 + y) * w + x0 + x];
        tmean += v;
        tgt_c.push(v);
    }
    tmean *= inv_ring;
    for v in &mut tgt_c {
        *v -= tmean;
    }

    let sw = w + 1;
    let r = (r_min as f32).max(1.5 * bw.max(bh) as f32).round() as isize;
    let mut best_err = f32::INFINITY;
    let mut best_pos: Option<(usize, usize)> = None;
    let mut dy = -r;
    while dy <= r {
        let sy_i = y0 as isize + dy;
        if sy_i >= 0 && sy_i as usize + bh <= h {
            let sy = sy_i as usize;
            let dy_small = dy.unsigned_abs() < bh / 2;
            let mut dx = -r;
            while dx <= r {
                if !(dy_small && dx.unsigned_abs() < bw / 2) {
                    let sx_i = x0 as isize + dx;
                    if sx_i >= 0 && sx_i as usize + bw <= w {
                        let sx = sx_i as usize;
                        // O(1) integral-image fast path: if the whole bbox has no defects,
                        // `both` is guaranteed clean without per-pixel scanning.
                        let clean = sat_rect_sum(defect_sat, sw, sx, sy, bw, bh) == 0
                            || both.iter().all(|&(x, y)| !defect[(sy + y) * w + sx + x]);
                        if clean {
                            let mut s_sum = 0f32;
                            for &(x, y) in &ring {
                                s_sum += lum[(sy + y) * w + sx + x];
                            }
                            let smean = s_sum * inv_ring;
                            let mut err = 0f32;
                            for (&(x, y), &tc) in ring.iter().zip(&tgt_c) {
                                let d = (lum[(sy + y) * w + sx + x] - smean) - tc;
                                err += d * d;
                                if err >= best_err {
                                    break;
                                }
                            }
                            if err < best_err {
                                best_err = err;
                                best_pos = Some((sx, sy));
                            }
                        }
                    }
                }
                dx += step as isize;
            }
        }
        dy += step as isize;
    }
    let (sx, sy) = best_pos?;
    Some(PiecePlan {
        x0,
        y0,
        sx,
        sy,
        ring,
        fill,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A flat grey frame with deterministic grain, 3 channels.
    fn grainy(w: u32, h: u32, level: u16) -> Image16 {
        let mut im = Image16::new(w, h, 3);
        let mut s = 12345u32;
        for v in im.data_mut().chunks_mut(3) {
            s = s.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            let n = ((s >> 16) % 801) as i32 - 400;
            v.fill((i32::from(level) + n) as u16);
        }
        im
    }

    fn speck(im: &mut Image16, x: u32, y: u32, size: u32, v: u16) {
        for dy in 0..size {
            for dx in 0..size {
                let o = ((x + dx) * 3) as usize;
                im.row_mut(y + dy)[o..o + 3].fill(v);
            }
        }
    }

    fn set(polarity: Polarity, mode: Mode) -> Settings {
        Settings {
            polarity,
            mode,
            dpi: 1600,
            ..Default::default()
        }
    }

    #[test]
    fn removes_specks_of_the_chosen_polarity_and_keeps_grain() {
        let mut im = grainy(160, 160, 30_000);
        speck(&mut im, 50, 50, 4, 60_000); // bright
        speck(&mut im, 100, 100, 4, 4_000); // dark
        let bright = remove(&im, &set(Polarity::Bright, Mode::Correct));
        let px = |c: &Cleaned, x: u32, y: u32| c.image.row(y)[(x * 3) as usize];
        assert!(
            px(&bright, 51, 51).abs_diff(30_000) < 1_500,
            "bright speck repaired: got {}",
            px(&bright, 51, 51)
        );
        assert_eq!(
            px(&bright, 101, 101),
            4_000,
            "dark speck left in Bright mode"
        );
        let both = remove(&im, &set(Polarity::Both, Mode::Correct));
        assert!(
            px(&both, 101, 101).abs_diff(30_000) < 1_500,
            "dark speck repaired: got {}",
            px(&both, 101, 101)
        );
        let filled: Vec<u16> = (50..54).map(|x| px(&both, x, 51)).collect();
        assert!(filled.iter().any(|&v| v != filled[0]), "fill carries grain");
        for (i, &m) in both.mask.iter().enumerate() {
            if m == 2 {
                let (x, y) = ((i % 160) as i32, (i / 160) as i32);
                let near = |cx: i32, cy: i32| (x - cx).abs() <= 8 && (y - cy).abs() <= 8;
                assert!(
                    near(51, 51) || near(101, 101),
                    "grain taken for dust at ({x}, {y})"
                );
            }
        }
    }

    #[test]
    fn auto_follows_the_raw_scan_dust_is_dark_there() {
        let mut raw = grainy(160, 160, 20_000);
        speck(&mut raw, 70, 70, 4, 2_000);
        let mut img = raw.clone();
        for v in img.data_mut() {
            *v = 65_535 - *v;
        }
        let c = remove_with(
            &img,
            Some(&raw),
            true,
            &set(Polarity::Auto, Mode::Correct),
            None,
        );
        assert!(c.defects >= 12, "speck found on raw scan: {}", c.defects);
        assert!(
            c.image.row(71)[71 * 3] < 50_000,
            "and repaired in the picture"
        );
    }

    #[test]
    fn dust_brush_limits_where_specks_are_removed() {
        use crate::brush::{BrushMask, BrushMode, Stamp};
        let mut im = grainy(200, 120, 20_000);
        speck(&mut im, 60, 60, 4, 60_000);
        speck(&mut im, 140, 60, 4, 60_000);
        let s = set(Polarity::Bright, Mode::Correct);
        let left = |c: &Cleaned| c.image.row(61)[61 * 3];
        let right = |c: &Cleaned| c.image.row(61)[141 * 3];
        let all = remove_with_brush(&im, &s, None);
        assert!(left(&all) < 30_000 && right(&all) < 30_000);
        let mut brush = BrushMask {
            mode: BrushMode::Clean,
            stamps: vec![Stamp {
                at: [62.0 / 200.0, 62.0 / 120.0],
                radius: 0.1,
                erase: false,
            }],
        };
        let clean = remove_with_brush(&im, &s, Some(&brush));
        assert!(left(&clean) < 30_000, "Clean removes painted speck");
        assert_eq!(right(&clean), 60_000, "and leaves the other one");
        brush.mode = BrushMode::Ignore;
        let ignore = remove_with_brush(&im, &s, Some(&brush));
        assert_eq!(left(&ignore), 60_000, "Ignore keeps painted speck");
        assert!(right(&ignore) < 30_000, "and removes the other one");
    }

    #[test]
    fn a_thin_hair_is_found_and_a_broad_band_is_not() {
        let mut im = grainy(240, 200, 30_000);
        for i in 0..80u32 {
            for t in 0..2 {
                let (x, y) = (60 + i, 40 + i / 2 + t);
                let o = (x * 3) as usize;
                im.row_mut(y)[o..o + 3].fill(55_000);
            }
        }
        for y in 130..160 {
            for x in 30..210u32 {
                let o = (x * 3) as usize;
                let v = im.row(y)[o] + 12_000;
                im.row_mut(y)[o..o + 3].fill(v);
            }
        }
        let c = remove(&im, &set(Polarity::Bright, Mode::Mark));
        let marked = |x: u32, y: u32| c.mask[(y * 240 + x) as usize] == 2;
        assert!(marked(100, 60) || marked(100, 61), "hair marked");
        assert!(!(130..160).any(|y| marked(120, y)), "broad band not marked");
    }

    #[test]
    fn sliders_are_strictly_monotonic() {
        let mut raw = grainy(240, 200, 24_000);
        speck(&mut raw, 40, 40, 3, 14_000); // mild small speck
        speck(&mut raw, 100, 80, 5, 4_000); // strong medium speck
        speck(&mut raw, 170, 120, 10, 6_000); // large speck
        let cands = analyze(&raw, true, true, Polarity::Auto, 1600);

        let mut prev = 0usize;
        for det in 1..=20u8 {
            let s = Settings {
                detection: det,
                defect_size: 5,
                mode: Mode::Mark,
                ..Default::default()
            };
            let n = cands.apply(&raw, &s, None).defects;
            assert!(n >= prev, "Detection not monotonic at {det}: {n} < {prev}");
            prev = n;
        }
        assert!(prev > 0, "expected detections at high sensitivity");

        let mut prev_sz = 0usize;
        for sz in 1..=10u8 {
            let s = Settings {
                detection: 12,
                defect_size: sz,
                mode: Mode::Mark,
                ..Default::default()
            };
            let n = cands.apply(&raw, &s, None).defects;
            assert!(
                n >= prev_sz,
                "Defect size not monotonic at {sz}: {n} < {prev_sz}"
            );
            prev_sz = n;
        }
    }

    #[test]
    fn crop_and_full_frame_agree_on_interior_defect() {
        let mut full = grainy(320, 240, 24_000);
        speck(&mut full, 160, 120, 4, 3_000);
        let s = set(Polarity::Dark, Mode::Mark);
        let full_res = remove(&full, &s);

        // Crop [60..260, 40..200] containing the speck at local (100, 80)
        let mut crop = Image16::new(200, 160, 3);
        for y in 0..160u32 {
            let src_row = full.row(y + 40);
            crop.row_mut(y).copy_from_slice(&src_row[60 * 3..260 * 3]);
        }
        let crop_res = remove(&crop, &s);
        assert!(full_res.mask[121 * 320 + 161] == 2, "speck marked in full");
        assert!(crop_res.mask[81 * 200 + 101] == 2, "speck marked in crop");
        assert!(
            full_res.defects.abs_diff(crop_res.defects) <= 4,
            "full ({}) vs crop ({}) defect counts diverged",
            full_res.defects,
            crop_res.defects
        );
    }

    #[test]
    fn mark_mode_highlights_without_inpainting() {
        let mut im = grainy(120, 120, 20_000);
        speck(&mut im, 58, 58, 4, 60_000);
        let marked = remove(&im, &set(Polarity::Bright, Mode::Mark));
        assert!(marked.defects >= 9);
        assert_eq!(
            &marked.image.row(59)[59 * 3..59 * 3 + 3],
            &[65535, 0, 16384]
        );
    }

    #[test]
    fn cached_remove_with_matches_direct_apply_across_slider_changes() {
        let mut raw = grainy(160, 140, 24_000);
        speck(&mut raw, 60, 60, 4, 3_000);
        speck(&mut raw, 110, 80, 3, 10_000);
        let cands = analyze(&raw, true, true, Polarity::Auto, 1600);
        for det in [6u8, 10, 15] {
            let s = Settings {
                detection: det,
                defect_size: 3,
                mode: Mode::Mark,
                ..Default::default()
            };
            let direct = cands.apply(&raw, &s, None);
            let cached = remove_with(&raw, Some(&raw), true, &s, None);
            assert_eq!(direct.defects, cached.defects);
            assert_eq!(direct.mask, cached.mask);
        }
    }

    #[test]
    fn focus_brush_recovers_faint_defect_inside_stroke_only() {
        use crate::brush::{BrushMask, BrushMode, Stamp};
        // Two identical faint specks near a step edge: global detector misses them,
        // Focus brush over the left one catches it while leaving the right one untouched.
        let mut raw = grainy(200, 120, 24_000);
        // Step edge right next to both specks
        for y in 0..120 {
            for x in 0..200 {
                if y < 56 {
                    let o = (x * 3) as usize;
                    raw.row_mut(y)[o..o + 3].fill(8_000);
                }
            }
        }
        speck(&mut raw, 50, 58, 3, 22_900);
        speck(&mut raw, 140, 58, 3, 22_900);

        let s = Settings {
            detection: 6,
            defect_size: 3,
            extension: 0,
            polarity: Polarity::Dark,
            mode: Mode::Mark,
            dpi: 1600,
        };
        let brush = BrushMask {
            mode: BrushMode::Focus,
            stamps: vec![Stamp {
                at: [51.0 / 200.0, 59.0 / 120.0],
                radius: 0.12,
                erase: false,
            }],
        };
        let focused = remove_with(&raw, Some(&raw), false, &s, Some(&brush));
        assert_eq!(focused.mask[59 * 200 + 51], 2, "focused faint speck marked");
        assert_eq!(
            focused.mask[59 * 200 + 141],
            0,
            "unfocused faint speck stays untouched"
        );
    }

    #[test]
    fn mark_mode_shows_extension_halo_in_amber() {
        let mut im = grainy(120, 120, 20_000);
        speck(&mut im, 58, 58, 4, 60_000);
        let s = Settings {
            extension: 2,
            ..set(Polarity::Bright, Mode::Mark)
        };
        let marked = remove(&im, &s);
        assert!(marked.defects >= 9);
        // Core pixel is bright red/magenta
        assert_eq!(
            &marked.image.row(59)[59 * 3..59 * 3 + 3],
            &[65535, 0, 16384]
        );
        // At least one non-core neighbor pixel is painted amber [65535, 42000, 0]
        let has_halo = marked
            .image
            .data()
            .as_chunks::<3>()
            .0
            .contains(&[65535, 42000, 0]);
        assert!(has_halo, "Mark mode should display amber extension halo");
    }

    #[test]
    fn focus_brush_works_inside_the_image_edge_margin() {
        use crate::brush::{BrushMask, BrushMode, Stamp};
        let mut raw = grainy(160, 120, 24_000);
        // Dust speck right near the left edge (x = 3..6, inside the 12-px automatic border).
        speck(&mut raw, 3, 58, 3, 4_000);
        let s = Settings {
            detection: 10,
            defect_size: 3,
            extension: 2,
            polarity: Polarity::Dark,
            mode: Mode::Correct,
            dpi: 1600,
        };
        // Automatic global detection ignores the 12-px edge border.
        let global = remove_with(&raw, Some(&raw), false, &s, None);
        assert_eq!(global.mask[59 * 160 + 4], 0, "global ignores 12-px border");

        // Painting Focus here over the edge speck detects and repairs it cleanly.
        let brush = BrushMask {
            mode: BrushMode::Focus,
            stamps: vec![Stamp {
                at: [4.5 / 160.0, 59.5 / 120.0],
                radius: 0.1,
                erase: false,
            }],
        };
        let focused = remove_with(&raw, Some(&raw), false, &s, Some(&brush));
        assert_eq!(focused.mask[59 * 160 + 4], 2, "Focus marks edge speck");
        assert!(
            focused.image.row(59)[4 * 3].abs_diff(24_000) < 2_000,
            "and patch-copy repairs it: got {}",
            focused.image.row(59)[4 * 3]
        );
    }

    #[test]
    fn running_minmax_matches_brute_force() {
        let line: Vec<f32> = (0..23).map(|i| ((i * 7919) % 31) as f32).collect();
        let mut sc = MinMaxScratch::default();
        for k in [3usize, 5, 7] {
            let mut out = vec![0f32; line.len()];
            minmax_line(&line, k, true, &mut out, &mut sc);
            for (i, &v) in out.iter().enumerate() {
                let p = (k / 2) as isize;
                let want = (-p..=p)
                    .map(|d| line[(i as isize + d).clamp(0, 22) as usize])
                    .fold(f32::MIN, f32::max);
                assert_eq!(v, want, "k {k} i {i}");
            }
        }
    }
}
