//! Automatic frame finding on a film prescan (`research/frame-finding.md`,
//! "frames spec" §3).
//!
//! Works on the raw (not inverted) prescan, in scanner orientation. Four levels are told
//! apart [HW: measured on a 120 color-negative strip in the GT-X980 holder]:
//! - the holder: opaque, near 0;
//! - open light where there is no film (holder openings, strip ends): the brightest;
//! - film base between frames: for a negative, the brightest film; for a positive, dark;
//! - image content.
//!
//! Steps (frames spec §3a):
//! 1. Box-average to about 100 ppi.
//! 2. Strips: runs of columns (or rows) that are mostly lit, or whose 90th percentile is
//!    lit (dense slide film), at least 15 mm wide.
//! 3. Per strip, a row is a negative gap when at least 97 % of the central 20–80 % of its
//!    width is film base or open light. The base color is the per-channel 99.5th
//!    percentile of the film pixels; a pixel is base-like when every channel is above 88 %
//!    of it [HW: gap rows score ≥ 0.99, image rows ≤ 0.9 on the test strip]. A row is a
//!    slide gap candidate when 97 % of it is below 2.5 × the strip's dark floor.
//!
//!    3a. The strip is searched as whichever polarity has more gap runs (ties: the
//!    requested one), so a holder with negatives and slides works [HW: GT-X980 35 mm
//!    holder with Portra, Kentmere and pushed E100].
//! 4. Negatives: runs of image rows are frames. Runs about k times the typical length
//!    (touching frames with no visible gap) are split into k; slivers are dropped.
//!    Slides: a comb of the film pitch is fitted to the gap candidates, because dense
//!    picture content can be as dark as the gaps.
//! 5. Each frame's extent across the strip is where image content is, so sprocket holes
//!    and film edges are left out; a frame much narrower than its strip's median takes
//!    the median.

use crate::Image16;

/// Film polarity of the raw scan.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Polarity {
    /// Color or B&W negative: unexposed film between frames is the brightest film.
    Negative,
    /// Slide film in strips: unexposed film between frames is dark [HW: E100 gaps ≈ 0.0012
    /// of open light].
    Positive,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FoundFrame {
    pub x: u32,
    pub y: u32,
    pub w: u32,
    pub h: u32,
}

/// GT-X980 film holder identified from its top-centre optical ID holes
/// (`research/frame-finding.md` §3d [HW 2026-11-27]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HolderKind {
    Strip35mm,
    Slide35mm,
    MediumFormat120,
    Sheet4x5,
}

impl HolderKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Strip35mm => "35 mm strip",
            Self::Slide35mm => "35 mm mounted slide",
            Self::MediumFormat120 => "Medium format (120)",
            Self::Sheet4x5 => "4×5 sheet film",
        }
    }

    /// Nominal left anchor hole position `(x, y)` in mm from the Film Area 1 origin.
    pub fn nominal_anchor_mm(self) -> (f32, f32) {
        match self {
            Self::Strip35mm => (70.8, 4.9),
            Self::Slide35mm => (70.3, 4.1),
            Self::MediumFormat120 => (70.1, 4.4),
            Self::Sheet4x5 => (70.8, 4.4),
        }
    }

    /// Nominal slot rectangles `(x, y, w, h)` in mm from the Film Area 1 origin
    /// (`research/frame-finding.md` §3d [HW 2026-11-27]).
    pub fn nominal_slots_mm(self) -> &'static [(f32, f32, f32, f32)] {
        match self {
            Self::Strip35mm => &[
                (2.4, 17.6, 24.8, 226.2),
                (62.2, 17.6, 25.1, 226.2),
                (122.1, 17.6, 24.8, 226.2),
            ],
            Self::Slide35mm => &[
                (2.9, 32.9, 36.4, 36.0),
                (2.9, 91.0, 36.4, 36.0),
                (3.0, 151.0, 36.2, 36.0),
                (3.0, 208.9, 36.4, 36.0),
                (56.2, 32.7, 36.5, 36.0),
                (56.4, 90.6, 36.4, 36.2),
                (56.4, 150.8, 36.4, 36.0),
                (56.5, 208.8, 36.2, 36.0),
                (109.7, 32.5, 36.4, 35.9),
                (109.9, 90.5, 36.2, 36.0),
                (109.9, 150.7, 36.2, 35.9),
                (109.9, 208.6, 36.4, 36.0),
            ],
            Self::MediumFormat120 => &[(45.6, 33.3, 57.3, 199.4)],
            Self::Sheet4x5 => &[(27.9, 48.6, 94.0, 118.4)],
        }
    }
}

/// Detected GT-X980 film holder with fiducial-corrected slot rectangles.
#[derive(Debug, Clone, PartialEq)]
pub struct DetectedHolder {
    pub kind: HolderKind,
    /// Measured position `(x, y)` of the left anchor hole in mm.
    pub anchor_mm: (f32, f32),
    /// Measured `(dx, dy)` shift in mm relative to the holder's nominal anchor (cancels
    /// peg-hole mechanical play).
    pub offset_mm: (f32, f32),
    /// Nominal slot rectangles shifted by `offset_mm`, as `(x, y, w, h)` in mm.
    pub slots_mm: Vec<(f32, f32, f32, f32)>,
}

/// Identify the GT-X980 film holder from its top-centre optical ID holes (`x = 65..84 mm`,
/// `y = 1..10 mm`, `research/frame-finding.md` §3d [HW 2026-11-27]).
///
/// Returns `None` when the image is not a full-width holder prescan or does not match one
/// of the four known GT-X980 holder patterns.
pub fn identify_holder(img: &Image16, dpi: u32) -> Option<DetectedHolder> {
    let dpi_f = dpi.max(1) as f32;
    let mm_to_px = |mm: f32| (mm / 25.4 * dpi_f).round().max(0.0) as usize;
    let px_to_mm = |px: f32| px / dpi_f * 25.4;
    let (w, h) = (img.width() as usize, img.height() as usize);
    if px_to_mm(w as f32) < 130.0 || px_to_mm(h as f32) < 20.0 {
        return None;
    }

    let x0 = mm_to_px(65.0).min(w);
    let x1 = mm_to_px(84.0).min(w);
    let y0 = mm_to_px(1.0).min(h);
    let y1 = mm_to_px(10.0).min(h);
    if x1 <= x0 + 4 || y1 <= y0 + 4 {
        return None;
    }

    let ch = img.channels() as usize;
    let lum_at = |x: usize, y: usize| -> f32 {
        let row = img.row(y as u32);
        let o = x * ch;
        if ch >= 3 {
            (f32::from(row[o]) + f32::from(row[o + 1]) + f32::from(row[o + 2])) / 3.0
        } else {
            f32::from(row[o])
        }
    };

    // Estimate open-light level from the top 15 mm band (always contains the bright ID holes)
    // so dense full-bed film cannot bias the threshold.
    let top_h = mm_to_px(15.0).min(h);
    let mut max_top = 0.0f32;
    for y in 0..top_h {
        for x in (0..w).step_by(2) {
            let l = lum_at(x, y);
            if l > max_top {
                max_top = l;
            }
        }
    }
    if max_top < 8000.0 {
        return None;
    }
    let thr = 0.35 * max_top;

    let sw = x1 - x0;
    let sh = y1 - y0;
    let mut lit = vec![false; sw * sh];
    for sy in 0..sh {
        for sx in 0..sw {
            lit[sy * sw + sx] = lum_at(x0 + sx, y0 + sy) > thr;
        }
    }

    // Extract hole-sized 4-connected components.
    let mut vis = vec![false; sw * sh];
    let mut holes: Vec<(f32, f32)> = Vec::new();
    let mut stack = Vec::new();
    for sy in 0..sh {
        for sx in 0..sw {
            let idx = sy * sw + sx;
            if !lit[idx] || vis[idx] {
                continue;
            }
            vis[idx] = true;
            stack.push((sx, sy));
            let (mut min_x, mut max_x, mut min_y, mut max_y) = (sx, sx, sy, sy);
            let (mut sum_x, mut sum_y, mut cnt) = (0.0f32, 0.0f32, 0usize);
            while let Some((cx, cy)) = stack.pop() {
                min_x = min_x.min(cx);
                max_x = max_x.max(cx);
                min_y = min_y.min(cy);
                max_y = max_y.max(cy);
                sum_x += cx as f32;
                sum_y += cy as f32;
                cnt += 1;
                for (nx, ny) in [
                    (cx.wrapping_sub(1), cy),
                    (cx + 1, cy),
                    (cx, cy.wrapping_sub(1)),
                    (cx, cy + 1),
                ] {
                    if nx < sw && ny < sh {
                        let ni = ny * sw + nx;
                        if lit[ni] && !vis[ni] {
                            vis[ni] = true;
                            stack.push((nx, ny));
                        }
                    }
                }
            }
            let w_mm = px_to_mm((max_x - min_x + 1) as f32);
            let h_mm = px_to_mm((max_y - min_y + 1) as f32);
            let area_mm2 = (cnt as f32) * px_to_mm(1.0) * px_to_mm(1.0);
            if (0.4..=2.8).contains(&w_mm) && (0.4..=2.8).contains(&h_mm) && area_mm2 >= 0.3 {
                let cx_mm = px_to_mm(x0 as f32 + sum_x / cnt as f32);
                let cy_mm = px_to_mm(y0 as f32 + sum_y / cnt as f32);
                holes.push((cx_mm, cy_mm));
            }
        }
    }

    // Locate the shared two-hole anchor pair: left hole near (70.5, 4.4) mm, right hole +4.0 mm.
    let anchor = holes.iter().copied().find(|&(ax, ay)| {
        (68.0..=73.0).contains(&ax)
            && (2.5..=6.5).contains(&ay)
            && holes
                .iter()
                .any(|&(bx, by)| ((bx - ax) - 4.0).abs() <= 0.8 && (by - ay).abs() <= 0.8)
    })?;

    let has_at = |dx: f32, dy: f32| -> bool {
        holes.iter().any(|&(hx, hy)| {
            let ex = hx - (anchor.0 + dx);
            let ey = hy - (anchor.1 + dy);
            (ex * ex + ey * ey).sqrt() <= 0.85
        })
    };
    let bit_mf = has_at(2.0, 2.0);
    let bit_sl = has_at(6.0, 2.0);
    let bit_st = has_at(8.0, 0.0);

    let kind = match (bit_mf, bit_sl, bit_st) {
        (false, false, true) => HolderKind::Strip35mm,
        (false, true, false) => HolderKind::Slide35mm,
        (true, false, false) => HolderKind::MediumFormat120,
        (false, true, true) => HolderKind::Sheet4x5,
        _ => return None,
    };
    let (nx, ny) = kind.nominal_anchor_mm();
    let offset_mm = (anchor.0 - nx, anchor.1 - ny);
    let slots_mm = kind
        .nominal_slots_mm()
        .iter()
        .map(|&(sx, sy, sw_m, sh_m)| (sx + offset_mm.0, sy + offset_mm.1, sw_m, sh_m))
        .collect();
    Some(DetectedHolder {
        kind,
        anchor_mm: anchor,
        offset_mm,
        slots_mm,
    })
}

#[derive(Debug, Clone)]
pub struct FindOptions {
    /// Resolution of the prescan.
    pub dpi: u32,
    pub polarity: Polarity,
    /// Nominal frame length along the strip in mm (e.g. 36 for 35 mm, 56 for 6×6),
    /// used to split runs of touching frames. `None`: judged from the other frames.
    pub nominal_mm: Option<f32>,
    /// Nominal frame size across the strip in mm (24 for 35 mm, 56 for 120 film), for the
    /// aspect-ratio check. `None`: the strip's median frame is the reference.
    pub across_mm: Option<f32>,
    /// Largest accepted relative difference between a found frame's size across the strip
    /// and the reference (0.05 = 5 %); larger differences are corrected (step 5a).
    pub aspect_tolerance: f32,
}

/// Default for [`FindOptions::aspect_tolerance`] [I: our choice; found negatives varied
/// by up to 3.5 % across the strip on the GT-X980].
pub const DEFAULT_ASPECT_TOLERANCE: f32 = 0.05;

impl Default for FindOptions {
    fn default() -> Self {
        Self {
            dpi: 300,
            polarity: Polarity::Negative,
            nominal_mm: None,
            across_mm: None,
            aspect_tolerance: DEFAULT_ASPECT_TOLERANCE,
        }
    }
}

/// The nominal size across the strip for a nominal length along it: 24 mm for 35 mm
/// film (18 mm half-frame and 36 mm full-frame), 56 mm for 120 film (6×4.5 to 6×17).
pub fn format_across_mm(along_mm: f32) -> f32 {
    if along_mm < 40.0 { 24.0 } else { 56.0 }
}

const WORK_DPI: f32 = 100.0;
const GAP_FRACTION: f32 = 0.97;
const BASE_FACTOR: f32 = 0.88;

struct Work {
    w: usize,
    h: usize,
    /// RGB, row-major.
    px: Vec<[f32; 3]>,
    /// Source pixels per work pixel.
    k: usize,
}

impl Work {
    fn new(img: &Image16, dpi: u32) -> Self {
        let k = ((dpi as f32 / WORK_DPI).round() as usize).max(1);
        let (sw, sh) = (img.width() as usize, img.height() as usize);
        let (w, h) = (sw / k, sh / k);
        let ch = img.channels() as usize;
        let mut px = vec![[0f32; 3]; w * h];
        for y in 0..h {
            for yy in 0..k {
                let row = img.row((y * k + yy) as u32);
                for x in 0..w {
                    let p = &mut px[y * w + x];
                    for xx in 0..k {
                        let o = (x * k + xx) * ch;
                        for c in 0..3 {
                            p[c] += f32::from(row[o + c.min(ch - 1)]);
                        }
                    }
                }
            }
        }
        let n = (k * k) as f32;
        for p in &mut px {
            for v in p.iter_mut() {
                *v /= n;
            }
        }
        Self { w, h, px, k }
    }

    fn transposed(&self) -> Self {
        let mut px = vec![[0f32; 3]; self.w * self.h];
        for y in 0..self.h {
            for x in 0..self.w {
                px[x * self.h + y] = self.px[y * self.w + x];
            }
        }
        Self {
            w: self.h,
            h: self.w,
            px,
            k: self.k,
        }
    }

    fn lum(&self, x: usize, y: usize) -> f32 {
        let p = self.px[y * self.w + x];
        (p[0] + p[1] + p[2]) / 3.0
    }
}

fn percentile(mut v: Vec<f32>, q: f32) -> f32 {
    if v.is_empty() {
        return 0.0;
    }
    let i = (((v.len() - 1) as f32) * q).round() as usize;
    let (_, m, _) = v.select_nth_unstable_by(i, f32::total_cmp);
    *m
}

/// Runs of `true` as (start, end exclusive), at least `min_len` long.
fn runs(flags: &[bool], min_len: usize) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let mut start = None;
    for (i, &f) in flags.iter().chain(std::iter::once(&false)).enumerate() {
        match (f, start) {
            (true, None) => start = Some(i),
            (false, Some(s)) => {
                if i - s >= min_len {
                    out.push((s, i));
                }
                start = None;
            }
            _ => {}
        }
    }
    out
}

/// Majority filter over a window of `2r + 1`.
fn majority(flags: &[bool], r: usize) -> Vec<bool> {
    (0..flags.len())
        .map(|i| {
            let a = i.saturating_sub(r);
            let b = (i + r + 1).min(flags.len());
            let n = flags[a..b].iter().filter(|&&f| f).count();
            2 * n > b - a
        })
        .collect()
}

/// Find frames in a raw prescan. Rectangles are in prescan pixels.
pub fn find_frames(img: &Image16, o: &FindOptions) -> Vec<FoundFrame> {
    find_frames_typed(img, o)
        .into_iter()
        .map(|(f, _)| f)
        .collect()
}

/// Like [`find_frames`], with the polarity each frame's strip was searched as. Each strip
/// is judged on its own (step 3a), so a holder with negatives and slides side by side
/// gets the right search per strip; `o.polarity` only breaks ties.
pub fn find_frames_typed(img: &Image16, o: &FindOptions) -> Vec<(FoundFrame, Polarity)> {
    if o.dpi == 0 || img.width() == 0 || img.height() == 0 {
        return Vec::new();
    }
    let work = Work::new(img, o.dpi);
    if work.w < 8 || work.h < 8 {
        return Vec::new();
    }
    // work pixels per millimetre
    let mm = o.dpi as f32 / work.k as f32 / 25.4;
    let lum: Vec<f32> = (0..work.h)
        .flat_map(|y| (0..work.w).map(move |x| (x, y)))
        .map(|(x, y)| work.lum(x, y))
        .collect();
    let top = percentile(lum.clone(), 0.999).max(1.0);
    let lit_t = 0.01 * top;
    let open_t = 0.6 * top;

    // strips run along y (columns mostly lit); otherwise try along x
    let mut frames = strips_along_y(&work, lit_t, open_t, mm, o);
    let mut transposed = false;
    if frames.is_empty() {
        frames = strips_along_y(&work.transposed(), lit_t, open_t, mm, o);
        transposed = true;
    }
    frames
        .into_iter()
        .map(|((x0, y0, x1, y1), pol)| {
            let (x0, y0, x1, y1) = if transposed {
                (y0, x0, y1, x1)
            } else {
                (x0, y0, x1, y1)
            };
            let k = work.k as u32;
            (
                FoundFrame {
                    x: x0 as u32 * k,
                    y: y0 as u32 * k,
                    w: ((x1 - x0) as u32 * k).min(img.width() - x0 as u32 * k),
                    h: ((y1 - y0) as u32 * k).min(img.height() - y0 as u32 * k),
                },
                pol,
            )
        })
        .collect()
}

type Rect = (usize, usize, usize, usize);

/// Frames as (x0, y0, x1, y1) in work pixels with their polarity, for strips running
/// along y.
fn strips_along_y(
    work: &Work,
    lit_t: f32,
    open_t: f32,
    mm: f32,
    o: &FindOptions,
) -> Vec<(Rect, Polarity)> {
    let (w, h) = (work.w, work.h);
    let lit = |x: usize, y: usize| work.lum(x, y) > lit_t;
    // A column is film when it is lit in 40 % of its rows, or when its 90th percentile is
    // lit: dense slide film sits mostly below 1 % of open light but its highlights do not,
    // while the holder stays near 0 throughout [HW: E100 strip, column p90 ≥ 0.023 of open
    // light against 0.0005 for the holder].
    let col_lit: Vec<bool> = (0..w)
        .map(|x| {
            let n = (0..h).filter(|&y| lit(x, y)).count() as f32;
            n > 0.4 * h as f32 || percentile((0..h).map(|y| work.lum(x, y)).collect(), 0.9) > lit_t
        })
        .collect();
    let mut out = Vec::new();
    for (x0, x1) in runs(&col_lit, (15.0 * mm) as usize) {
        // the strip's extent along y: the first to the last row that is more than half lit
        // (a slide strip's ends are open light, so dense frames in between do not matter)
        let row_lit: Vec<bool> = (0..h)
            .map(|y| (x0..x1).filter(|&x| lit(x, y)).count() * 2 > x1 - x0)
            .collect();
        let (Some(y0), Some(y1)) = (
            row_lit.iter().position(|&b| b),
            row_lit.iter().rposition(|&b| b),
        ) else {
            continue;
        };
        let y1 = y1 + 1;
        if ((y1 - y0) as f32) < 20.0 * mm {
            continue;
        }
        let strip = Strip {
            work,
            x0,
            x1,
            y0,
            y1,
            lit_t,
            open_t,
            mm,
        };
        let Some(neg) = strip.negative_model() else {
            continue;
        };
        let pos = strip.positive_model();

        // 3a. polarity of this strip: where its uniform gap rows sit, at the film base
        // (negative) or at the dark floor (positive); a tie keeps the requested polarity
        // only runs of gap-like length vote: on a colour negative, whole picture rows can
        // sit at the dark floor and read as long "positive gaps" [HW: a 645 strip had 5
        // negative gaps of 1-9 mm against 7 dark runs, 6 of them 18-42 mm long]
        let vote = |g: &[bool]| {
            gap_runs(g, mm)
                .into_iter()
                .filter(|&(a, b)| ((b - a) as f32) <= MAX_GAP_MM * mm)
                .count()
        };
        let neg_gaps = vote(&neg.gaps);
        let pos_gaps = vote(&pos.gaps);
        let pol = match neg_gaps.cmp(&pos_gaps) {
            std::cmp::Ordering::Greater => Polarity::Negative,
            std::cmp::Ordering::Less => Polarity::Positive,
            std::cmp::Ordering::Equal => o.polarity,
        };
        let rows = match pol {
            Polarity::Negative => strip.frames_by_runs(&neg.gaps, o.nominal_mm, true),
            Polarity::Positive => strip
                .frames_by_gate(&pos, o.nominal_mm)
                .unwrap_or_else(|| strip.frames_by_runs(&pos.gaps, o.nominal_mm, false)),
        };
        let content = |x: usize, y: usize| match pol {
            Polarity::Negative => lit(x, y) && !neg.base_like(x, y),
            Polarity::Positive => {
                let l = work.lum(x, y);
                l > pos.content_t && l < open_t
            }
        };
        let mut found: Vec<Rect> = rows
            .into_iter()
            .map(|(a, b)| {
                let (fx0, fx1) = strip.across(a, b, &content);
                (fx0, a, fx1, b)
            })
            .collect();
        // 5b. Length check along the strip:
        // - An end frame longer than the reference length by more than the tolerance has
        //   taken in unexposed or light-struck leader [HW: a 645 strip's first frame came
        //   out 51.3 mm instead of 42]; trim it back from its outer end, keeping the edge
        //   it shares with its neighbour.
        // - A frame shorter than the reference length by more than the tolerance (e.g. an
        //   underexposed shadow band at one edge reading as film base [HW 2026-11-27:
        //   half-frame 30 came out 15.0 mm with a 3.8 mm gap beside it]) is expanded back
        //   toward the reference length into any excess inter-frame gap, keeping the
        //   strip's typical gap to each neighbour and never expanding past an outer end.
        if let Some(rl) = along_reference(&found, o.nominal_mm.map(|n| n * mm)) {
            let n = found.len();
            for (i, f) in found.iter_mut().enumerate() {
                let len = (f.3 - f.1) as f32;
                if len / rl - 1.0 <= o.aspect_tolerance {
                    continue;
                }
                let trim_start = match (i == 0, i + 1 == n) {
                    (true, false) => true,
                    (false, true) => false,
                    // a lone frame: trim the end nearer the strip's end
                    (true, true) => f.1 - strip.y0 < strip.y1.saturating_sub(f.3),
                    (false, false) => continue,
                };
                if trim_start {
                    f.1 = (f.3 as f32 - rl).round().max(f.1 as f32) as usize;
                } else {
                    f.3 = (f.1 as f32 + rl).round().min(f.3 as f32) as usize;
                }
            }
            let mut gaps: Vec<f32> = found
                .windows(2)
                .map(|w| w[1].1.saturating_sub(w[0].3) as f32)
                .filter(|&g| g > 0.0 && g <= 6.0 * mm)
                .collect();
            let typical_gap = if gaps.is_empty() {
                mm
            } else {
                gaps.sort_by(f32::total_cmp);
                gaps[gaps.len() / 2]
            };
            for i in 0..n {
                let len = (found[i].3 - found[i].1) as f32;
                if 1.0 - len / rl <= o.aspect_tolerance {
                    continue;
                }
                let room_before = if i > 0 {
                    (found[i].1.saturating_sub(found[i - 1].3) as f32 - typical_gap).max(0.0)
                } else {
                    0.0
                };
                let room_after = if i + 1 < n {
                    (found[i + 1].1.saturating_sub(found[i].3) as f32 - typical_gap).max(0.0)
                } else {
                    0.0
                };
                let avail = room_before + room_after;
                if avail > 0.0 {
                    let grow = (rl - len).min(avail);
                    let db = grow * (room_before / avail);
                    let da = grow - db;
                    found[i].1 = (found[i].1 as f32 - db).round().max(strip.y0 as f32) as usize;
                    found[i].3 = (found[i].3 as f32 + da).round().min(strip.y1 as f32) as usize;
                }
            }
        }
        // 5a. Aspect-ratio check: frames on one strip share their size across it, set by
        // the film format. A frame whose size across differs from the reference by more
        // than the tolerance (a dense slide with little visible content, a frame edge lost
        // in a dark picture) gets the reference size, centred on the strip's frames
        // [HW: dense E100 frames came out 14–21 mm across instead of 24].
        if let Some((rw, centre)) =
            across_reference(&found, o.across_mm.map(|a| a * mm), o.aspect_tolerance)
        {
            for f in &mut found {
                let fw = (f.2 - f.0) as f32;
                if (fw / rw - 1.0).abs() > o.aspect_tolerance {
                    f.0 = ((centre - rw / 2.0).round().max(strip.x0 as f32)) as usize;
                    f.2 = ((centre + rw / 2.0).round() as usize).min(strip.x1);
                }
            }
        }
        out.extend(found.into_iter().map(|f| (f, pol)));
    }
    out
}

/// One strip's search area, in work pixels.
struct Strip<'a> {
    work: &'a Work,
    x0: usize,
    x1: usize,
    y0: usize,
    y1: usize,
    lit_t: f32,
    open_t: f32,
    mm: f32,
}

/// Gap model for a negative: rows of film base (the brightest film) or open light.
///
/// The film base is tracked per column across the central band `c0..c1` rather than as a
/// single strip-wide scalar: on wide 120 strips (56 mm across), TPU lamp / film-curl
/// shading can shift the bare-film green channel by ~15 % from edge to centre, which
/// otherwise causes a strip-wide 99.5th-percentile base to reject the centre of every
/// real inter-frame gap [HW 2026-11-27: 645 strip].
struct NegModel {
    c0: usize,
    col_base: Vec<[f32; 3]>,
    px: Vec<[f32; 3]>,
    w: usize,
    open_t: f32,
    /// Gap flag per row from `y0`.
    gaps: Vec<bool>,
}

impl NegModel {
    fn base_at(&self, x: usize) -> [f32; 3] {
        let i = x.saturating_sub(self.c0).min(self.col_base.len() - 1);
        self.col_base[i]
    }

    fn base_like(&self, x: usize, y: usize) -> bool {
        let p = self.px[y * self.w + x];
        let b = self.base_at(x);
        (p[0] + p[1] + p[2]) / 3.0 >= self.open_t || (0..3).all(|c| p[c] > BASE_FACTOR * b[c])
    }
}

/// Gap model for a slide: uniform rows at the dark floor of the film (unexposed slide
/// film is its densest part).
struct PosModel {
    /// Gap candidate flag per row from `y0` (open light excluded).
    gaps: Vec<bool>,
    /// Rows from `y0` that are film (neither open light nor holder).
    film_rows: Vec<bool>,
    /// Luminance above which a pixel counts as image content.
    content_t: f32,
}

/// Dark-floor percentile and the factors on it for a slide gap row and for content
/// [HW: E100 gaps ≈ 0.0012 of open light, uniform across the strip; the 5th percentile
/// of the strip is about the same].
const POS_FLOOR_Q: f32 = 0.05;
const POS_GAP_FACTOR: f32 = 2.5;
const POS_CONTENT_FACTOR: f32 = 3.0;

impl Strip<'_> {
    fn central(&self) -> (usize, usize) {
        let sw = self.x1 - self.x0;
        (self.x0 + sw / 5, self.x0 + sw * 4 / 5)
    }

    fn negative_model(&self) -> Option<NegModel> {
        let work = self.work;
        let (c0, c1) = self.central();
        // Exclude rows within ±2 mm of open light when estimating the film base: the
        // anti-aliased transition between open light (~92%) and film has neutral pixels
        // just below `open_t` whose blue channel is much higher than the orange mask,
        // which otherwise pulls the 99.5th-percentile base above real gap rows [HW:
        // half-frame strip with open-light ends and a dark leader].
        let h = self.y1 - self.y0;
        let open_row: Vec<bool> = (self.y0..self.y1)
            .map(|y| {
                (c0..c1).filter(|&x| work.lum(x, y) >= self.open_t).count() * 10 >= (c1 - c0).max(1)
            })
            .collect();
        let pad = (2.0 * self.mm).round().max(1.0) as usize;
        let near_edge = |i: usize| {
            if i < pad || i + pad >= h {
                return true;
            }
            let a = i.saturating_sub(pad);
            let b = (i + pad + 1).min(h);
            open_row[a..b].iter().any(|&o| o)
        };
        let mut film: Vec<[f32; 3]> = (self.y0..self.y1)
            .enumerate()
            .filter(|&(i, _)| !near_edge(i))
            .flat_map(|(_, y)| (c0..c1).map(move |x| (x, y)))
            .filter(|&(x, y)| {
                let l = work.lum(x, y);
                l > self.lit_t && l < self.open_t
            })
            .map(|(x, y)| work.px[y * work.w + x])
            .collect();
        if film.is_empty() {
            film = (self.y0..self.y1)
                .flat_map(|y| (c0..c1).map(move |x| (x, y)))
                .filter(|&(x, y)| {
                    let l = work.lum(x, y);
                    l > self.lit_t && l < self.open_t
                })
                .map(|(x, y)| work.px[y * work.w + x])
                .collect();
        }
        if film.is_empty() {
            return None;
        }
        let base: [f32; 3] =
            std::array::from_fn(|c| percentile(film.iter().map(|p| p[c]).collect(), 0.995));
        let col_base: Vec<[f32; 3]> = (c0..c1)
            .map(|x| {
                let xa = x.saturating_sub(2).max(c0);
                let xb = (x + 3).min(c1);
                let mut cpx: Vec<[f32; 3]> = (self.y0..self.y1)
                    .enumerate()
                    .filter(|&(i, _)| !near_edge(i))
                    .flat_map(|(_, y)| (xa..xb).map(move |xx| (xx, y)))
                    .filter(|&(xx, y)| {
                        let l = work.lum(xx, y);
                        l > self.lit_t && l < self.open_t
                    })
                    .map(|(xx, y)| work.px[y * work.w + xx])
                    .collect();
                if cpx.is_empty() {
                    cpx = (self.y0..self.y1)
                        .flat_map(|y| (xa..xb).map(move |xx| (xx, y)))
                        .filter(|&(xx, y)| {
                            let l = work.lum(xx, y);
                            l > self.lit_t && l < self.open_t
                        })
                        .map(|(xx, y)| work.px[y * work.w + xx])
                        .collect();
                }
                if cpx.is_empty() {
                    base
                } else {
                    std::array::from_fn(|c| percentile(cpx.iter().map(|p| p[c]).collect(), 0.995))
                }
            })
            .collect();
        let mut m = NegModel {
            c0,
            col_base,
            px: work.px.clone(),
            w: work.w,
            open_t: self.open_t,
            gaps: Vec::new(),
        };
        // gap rows, cleaned up over about ±0.25 mm (keeps narrow 0.8–1.0 mm half-frame gaps)
        let gaps: Vec<bool> = (self.y0..self.y1)
            .map(|y| {
                (c0..c1).filter(|&x| m.base_like(x, y)).count() as f32
                    >= GAP_FRACTION * (c1 - c0) as f32
            })
            .collect();
        m.gaps = majority(&gaps, self.gap_smooth_r());
        Some(m)
    }

    fn positive_model(&self) -> PosModel {
        let work = self.work;
        let (c0, c1) = self.central();
        let open_row =
            |y: usize| (c0..c1).filter(|&x| work.lum(x, y) >= self.open_t).count() * 2 > c1 - c0;
        let film_px: Vec<f32> = (self.y0..self.y1)
            .filter(|&y| !open_row(y))
            .flat_map(|y| (c0..c1).map(move |x| work.lum(x, y)))
            .filter(|&l| l < self.open_t)
            .collect();
        let floor = percentile(film_px, POS_FLOOR_Q).max(1e-6);
        // Unexposed slide gaps sit near Dmax (< 3 % of open light; E100 measured ~0.12 %).
        // Capping `gap_t` at 3 % of open light (`0.05 * open_t`) stops ordinary dense
        // negative picture rows (whose 5th-percentile floor can be 3–6 %, making 2.5×floor
        // match mid-tones) from voting as positive slide gaps [HW 2026-11-27].
        let gap_t = (POS_GAP_FACTOR * floor).min(0.05 * self.open_t);
        let gaps: Vec<bool> = (self.y0..self.y1)
            .map(|y| {
                !open_row(y)
                    && (c0..c1).filter(|&x| work.lum(x, y) < gap_t).count() as f32
                        >= GAP_FRACTION * (c1 - c0) as f32
            })
            .collect();
        // film rows: not open light, and not the holder beyond the film's end (the holder
        // is far below the film's dark floor)
        let film_rows: Vec<bool> = (self.y0..self.y1)
            .map(|y| {
                !open_row(y)
                    && percentile((c0..c1).map(|x| work.lum(x, y)).collect(), 0.5) > 0.5 * floor
            })
            .collect();
        PosModel {
            gaps: majority(&gaps, self.gap_smooth_r()),
            film_rows,
            content_t: POS_CONTENT_FACTOR * floor,
        }
    }

    fn gap_smooth_r(&self) -> usize {
        (0.25 * self.mm).round().max(1.0) as usize
    }

    /// Steps 4 (negatives, and slides without a pitch fit): runs of non-gap rows.
    fn frames_by_runs(
        &self,
        gaps: &[bool],
        nominal_mm: Option<f32>,
        drop_dark_leader: bool,
    ) -> Vec<(usize, usize)> {
        let mm = self.mm;
        let image: Vec<bool> = gaps.iter().map(|g| !g).collect();
        let (c0, c1) = self.central();
        let cands: Vec<(usize, usize)> = runs(&image, (10.0 * mm) as usize)
            .into_iter()
            .map(|(a, b)| (a + self.y0, b + self.y0))
            .filter(|&(a, b)| {
                if !drop_dark_leader {
                    return true;
                }
                // Drop pitch-black light-struck film leader runs on negative strips:
                // they have no image content (90th-percentile central luminance stays
                // near or below `lit_t` = 1 % of open light) [HW: half-frame leader
                // measured 0.1–0.9 % vs real frames ≥ 8 %].
                let lums: Vec<f32> = (a..b)
                    .flat_map(|y| (c0..c1).map(move |x| self.work.lum(x, y)))
                    .collect();
                percentile(lums, 0.90) > 1.5 * self.lit_t
            })
            .collect();
        if cands.is_empty() {
            return cands;
        }
        // regularise: split runs that hold several touching frames, drop slivers
        let mut lens: Vec<usize> = cands.iter().map(|(a, b)| b - a).collect();
        lens.sort_unstable();
        let typical = match nominal_mm {
            Some(n) => n * mm,
            None => lens[lens.len() / 2] as f32,
        };
        let mut reg = Vec::new();
        for &(a, b) in &cands {
            let len = (b - a) as f32;
            let k = (len / typical).round().max(1.0) as usize;
            if cands.len() > 1 && len < 0.4 * typical {
                continue;
            }
            if k >= 2 && (len / k as f32 - typical).abs() < 0.1 * typical {
                let step = len / k as f32;
                for i in 0..k {
                    let s = a + (step * i as f32).round() as usize;
                    let e = a + (step * (i + 1) as f32).round() as usize;
                    reg.push((s, e));
                }
            } else {
                reg.push((a, b));
            }
        }
        reg
    }

    /// Step 4p (slides): chain gaps one frame length apart. The camera's gate fixes the
    /// frame length; the gaps between frames can vary from frame to frame (older
    /// cameras), so no spacing is assumed. Starting from each gap candidate, the next gap
    /// is looked for one frame length after the previous gap's end (and the one before,
    /// one frame length before its start), within the gate tolerance. Dark picture rows
    /// that happen to look like gaps are skipped because they are not a frame length from
    /// a real gap. `None` when no chain links at least two gaps.
    fn frames_by_gate(&self, m: &PosModel, nominal_mm: Option<f32>) -> Option<Vec<(usize, usize)>> {
        let mm = self.mm;
        let runs: Vec<(f32, f32)> = gap_runs(&m.gaps, mm)
            .into_iter()
            .map(|(a, b)| (a as f32, b as f32))
            .collect();
        if runs.len() < 2 {
            return None;
        }
        let lengths: Vec<f32> = match nominal_mm {
            Some(n) => vec![n],
            None => FRAME_LENGTHS_MM.to_vec(),
        };
        let n = m.gaps.len() as f32;
        let in_film = |t: f32| {
            let i = t.round() as isize;
            i >= 0 && (i as usize) < m.film_rows.len() && m.film_rows[i as usize]
        };
        // width given to a gap that was not seen (a frame edge inside a dark picture)
        let virtual_gap = GAP_MM * mm;

        // (score, chain of gaps as (start, end), frame length)
        type Best = (i32, Vec<(f32, f32)>, f32);
        let mut best: Option<Best> = None;
        for &l_mm in &lengths {
            if !l_mm.is_finite() || l_mm <= 0.0 {
                continue;
            }
            let len = l_mm * mm;
            let tol = (GATE_TOLERANCE_MM * mm).max(GATE_TOLERANCE_REL * len);
            if len <= 0.0 || len >= n {
                continue;
            }
            for &start in &runs {
                let mut chain = vec![start];
                let (mut hits, mut misses) = (1i32, 0i32);
                // forward
                let mut end = start.1;
                loop {
                    let target = end + len;
                    let next = runs
                        .iter()
                        .filter(|r| r.0 > end && (r.0 - target).abs() <= tol)
                        .min_by(|a, b| (a.0 - target).abs().total_cmp(&(b.0 - target).abs()));
                    match next {
                        Some(&r) => {
                            hits += 1;
                            chain.push(r);
                            end = r.1;
                        }
                        None => {
                            if in_film(target) {
                                misses += 1;
                            }
                            chain.push((target, target + virtual_gap));
                            end = target + virtual_gap;
                        }
                    }
                    if end >= n {
                        break;
                    }
                }
                // backward
                let mut begin = start.0;
                loop {
                    let target = begin - len;
                    let prev = runs
                        .iter()
                        .filter(|r| r.1 < begin && (r.1 - target).abs() <= tol)
                        .min_by(|a, b| (a.1 - target).abs().total_cmp(&(b.1 - target).abs()));
                    match prev {
                        Some(&r) => {
                            hits += 1;
                            chain.insert(0, r);
                            begin = r.0;
                        }
                        None => {
                            if in_film(target) {
                                misses += 1;
                            }
                            chain.insert(0, (target - virtual_gap, target));
                            begin = target - virtual_gap;
                        }
                    }
                    if begin <= 0.0 {
                        break;
                    }
                }
                let score = 2 * hits - misses;
                if hits >= 2 && best.as_ref().is_none_or(|b| score > b.0) {
                    best = Some((score, chain, len));
                }
            }
        }
        let (_, chain, len) = best?;

        // frames lie between consecutive gaps of the chain, clipped to the film rows
        let mut out = Vec::new();
        for pair in chain.windows(2) {
            let a = pair[0].1.max(0.0).round() as usize;
            let b = (pair[1].0.round().max(0.0) as usize).min(m.film_rows.len());
            if a >= b {
                continue;
            }
            let Some(fa) = (a..b).find(|&i| m.film_rows[i]) else {
                continue;
            };
            let Some(fb) = (a..b).rposition(|i| m.film_rows[i]).map(|i| a + i + 1) else {
                continue;
            };
            if ((fb - fa) as f32) < 0.7 * len {
                continue;
            }
            out.push((fa + self.y0, fb + self.y0));
        }
        if out.is_empty() { None } else { Some(out) }
    }

    /// Step 5: the frame's extent across the strip, where image content is.
    fn across(&self, a: usize, b: usize, content: &dyn Fn(usize, usize) -> bool) -> (usize, usize) {
        let sw = self.x1 - self.x0;
        let cols: Vec<bool> = (self.x0..self.x1)
            .map(|x| {
                let n = (a..b).filter(|&y| content(x, y)).count();
                n as f32 >= 0.2 * (b - a) as f32
            })
            .collect();
        let best = runs(&cols, 1)
            .into_iter()
            .max_by_key(|(s, e)| e - s)
            .map(|(s, e)| (s + self.x0, e + self.x0));
        match best {
            Some((s, e)) if (e - s) * 2 >= sw / 2 => (s, e),
            _ => (self.x0, self.x1),
        }
    }
}

/// Nominal frame (gate) lengths along the strip tried for slides when no format is chosen:
/// 35 mm half-frame, 35 mm, 6×4.5, 6×6, 6×7, 6×8, 6×9 (the same lengths as the Find Frames
/// format entries).
const FRAME_LENGTHS_MM: [f32; 7] = [18.0, 36.0, 41.5, 56.0, 69.5, 76.0, 84.0];
/// Tolerance on the frame length between two gaps: the larger of 1.5 mm and 4 % of the
/// length [I: covers soft gate edges and prescan resolution; HW: E100 frames measured
/// 36.2–36.5 mm between gaps].
const GATE_TOLERANCE_MM: f32 = 1.5;
/// Longest run that counts as a gap between frames in the polarity vote (step 3a) [I: our
/// choice; gaps measured 1-9 mm on 35 mm and 120 strips, frames are 18 mm or more].
const MAX_GAP_MM: f32 = 12.0;
const GATE_TOLERANCE_REL: f32 = 0.04;
/// Width given to a gap that is not seen: between two dense frames, or thinner than the
/// working resolution resolves (older cameras space frames as close as 0.5 mm) [I].
const GAP_MM: f32 = 1.0;

/// Step 5a reference size across the strip, and the centre line to place corrected frames
/// on: the strip's median frame size when there are at least three frames and it agrees
/// with the format's size within 10 % (or no format is given), else the format's size.
/// `None` when there is neither a format nor enough frames.
/// Reference frame length along a strip for step 5b, in work pixels: the strip's median
/// length when it has at least three frames and agrees with the format's within 10 % (or
/// no format is chosen), else the format's; none with no format and fewer than three
/// frames.
fn along_reference(found: &[Rect], format_px: Option<f32>) -> Option<f32> {
    let med = (found.len() >= 3).then(|| {
        let mut v: Vec<f32> = found.iter().map(|f| (f.3 - f.1) as f32).collect();
        v.sort_by(f32::total_cmp);
        v[v.len() / 2]
    });
    match (format_px, med) {
        (Some(fmt), Some(m)) if (m / fmt - 1.0).abs() <= 0.10 => Some(m),
        (Some(fmt), _) => Some(fmt),
        (None, m) => m,
    }
}

fn across_reference(found: &[Rect], format_px: Option<f32>, tol: f32) -> Option<(f32, f32)> {
    if found.is_empty() {
        return None;
    }
    let median = |mut v: Vec<f32>| {
        v.sort_by(f32::total_cmp);
        v[v.len() / 2]
    };
    let widths: Vec<f32> = found.iter().map(|f| (f.2 - f.0) as f32).collect();
    let med = (found.len() >= 3).then(|| median(widths.clone()));
    let rw = match (format_px, med) {
        (Some(fmt), Some(mw)) if (mw / fmt - 1.0).abs() <= 0.10 => mw,
        (Some(fmt), _) => fmt,
        (None, Some(mw)) => mw,
        (None, None) => return None,
    };
    let centres: Vec<f32> = found
        .iter()
        .filter(|f| ((f.2 - f.0) as f32 / rw - 1.0).abs() <= tol)
        .map(|f| (f.0 + f.2) as f32 / 2.0)
        .collect();
    let centre = if centres.is_empty() {
        median(found.iter().map(|f| (f.0 + f.2) as f32 / 2.0).collect())
    } else {
        median(centres)
    };
    Some((rw, centre))
}

/// Gap runs at least 0.5 mm long that are not the whole strip.
fn gap_runs(gaps: &[bool], mm: f32) -> Vec<(usize, usize)> {
    let min = (0.5 * mm).round().max(1.0) as usize;
    runs(gaps, min)
        .into_iter()
        .filter(|&(a, b)| b - a < gaps.len())
        .collect()
}

// ---------------------------------------------------------------------------------------
// Sheet film on the glass (no holder)

/// Mounted 35 mm slides in a slide holder (frame-finding spec §3c, our own finder).
///
/// Each slide's picture is a lit rectangle about 23 × 35 mm (either way round) inside an
/// opaque mount. The search:
/// 1. marks work pixels brighter than [`SLIDE_LIT`] of open light (the 99.9th percentile);
///    mounts stay below that, even dense slide film is above it;
/// 2. grows the marks by 1 mm so the dark details of a picture join it, and labels the
///    connected areas;
/// 3. keeps areas whose box, after removing the growth, is 18–28 × 28–40 mm, at least half
///    marked, and less than half open light (empty slots and holder openings fail this);
/// 4. trims each box to the rows and columns that are at least [`SLIDE_EDGE`] marked.
///
/// Sizes and thresholds are our choices [I], tuned on one GT-X980 slide-holder prescan
/// with Kodachrome and Ektachrome slides.
pub fn find_slides(img: &Image16, o: &FindOptions) -> Vec<FoundFrame> {
    let work = Work::new(img, o.dpi);
    let (w, h) = (work.w, work.h);
    if w < 8 || h < 8 {
        return Vec::new();
    }
    let mm = o.dpi as f32 / work.k as f32 / 25.4;
    let lum: Vec<f32> = (0..h)
        .flat_map(|y| (0..w).map(move |x| (x, y)))
        .map(|(x, y)| work.lum(x, y))
        .collect();
    let top = percentile(lum.clone(), 0.999).max(1.0);
    let lit: Vec<bool> = lum.iter().map(|&l| l > SLIDE_LIT * top).collect();
    // grow by r pixels (square), separably
    let r = (mm.round() as usize).max(1);
    let mut rows = vec![false; w * h];
    for y in 0..h {
        for x in 0..w {
            let (a, b) = (x.saturating_sub(r), (x + r).min(w - 1));
            rows[y * w + x] = (a..=b).any(|xx| lit[y * w + xx]);
        }
    }
    let mut grown = vec![false; w * h];
    for y in 0..h {
        for x in 0..w {
            let (a, b) = (y.saturating_sub(r), (y + r).min(h - 1));
            grown[y * w + x] = (a..=b).any(|yy| rows[yy * w + x]);
        }
    }
    let mut label = vec![false; w * h];
    let mut stack = Vec::new();
    let mut out: Vec<WBox> = Vec::new();
    for start in 0..w * h {
        if !grown[start] || label[start] {
            continue;
        }
        label[start] = true;
        stack.push(start);
        let (mut x0, mut y0, mut x1, mut y1) = (w, h, 0usize, 0usize);
        while let Some(i) = stack.pop() {
            let (x, y) = (i % w, i / w);
            x0 = x0.min(x);
            y0 = y0.min(y);
            x1 = x1.max(x + 1);
            y1 = y1.max(y + 1);
            let mut visit = |j: usize| {
                if grown[j] && !label[j] {
                    label[j] = true;
                    stack.push(j);
                }
            };
            if x > 0 {
                visit(i - 1);
            }
            if x + 1 < w {
                visit(i + 1);
            }
            if y > 0 {
                visit(i - w);
            }
            if y + 1 < h {
                visit(i + w);
            }
        }
        // remove the growth
        let (x0, y0) = ((x0 + r).min(x1), (y0 + r).min(y1));
        let (x1, y1) = (x1.saturating_sub(r).max(x0), y1.saturating_sub(r).max(y0));
        if x1 <= x0 + 2 || y1 <= y0 + 2 {
            continue;
        }
        let (bw, bh) = ((x1 - x0) as f32 / mm, (y1 - y0) as f32 / mm);
        let (short, long) = (bw.min(bh), bw.max(bh));
        if !(SLIDE_SHORT_MM.0..=SLIDE_SHORT_MM.1).contains(&short)
            || !(SLIDE_LONG_MM.0..=SLIDE_LONG_MM.1).contains(&long)
        {
            continue;
        }
        let n = ((x1 - x0) * (y1 - y0)) as f32;
        let marked = (y0..y1)
            .flat_map(|y| (x0..x1).map(move |x| (x, y)))
            .filter(|&(x, y)| lit[y * w + x])
            .count() as f32;
        let open = (y0..y1)
            .flat_map(|y| (x0..x1).map(move |x| (x, y)))
            .filter(|&(x, y)| lum[y * w + x] > 0.85 * top)
            .count() as f32;
        if marked / n < 0.5 || open / n >= 0.5 {
            continue;
        }
        // trim to rows and columns that are mostly picture
        let row_ok = |y: usize| {
            (x0..x1).filter(|&x| lit[y * w + x]).count() as f32 >= SLIDE_EDGE * (x1 - x0) as f32
        };
        let col_ok = |x: usize| {
            (y0..y1).filter(|&y| lit[y * w + x]).count() as f32 >= SLIDE_EDGE * (y1 - y0) as f32
        };
        let (Some(ty0), Some(ty1)) = (
            (y0..y1).find(|&y| row_ok(y)),
            (y0..y1).rev().find(|&y| row_ok(y)),
        ) else {
            continue;
        };
        let (Some(tx0), Some(tx1)) = (
            (x0..x1).find(|&x| col_ok(x)),
            (x0..x1).rev().find(|&x| col_ok(x)),
        ) else {
            continue;
        };
        out.push((tx0, ty0, tx1 + 1, ty1 + 1));
    }
    let boxes = slide_grid(&out, &lit, &lum, top, w, mm);
    // fit freely, then once more against the median fitted size
    let free: Vec<WBox> = boxes
        .iter()
        .map(|&b| fit_mount_edges(b, None, &lum, top, w, mm))
        .collect();
    let med = |v: Vec<usize>| {
        let mut v = v;
        v.sort_unstable();
        v.get(v.len() / 2).copied().unwrap_or(0)
    };
    let std = (
        med(free.iter().map(|b| b.2 - b.0).collect()),
        med(free.iter().map(|b| b.3 - b.1).collect()),
    );
    let boxes: Vec<WBox> = boxes
        .into_iter()
        .map(|b| fit_mount_edges(b, Some(std), &lum, top, w, mm))
        .collect();
    let k = work.k as u32;
    boxes
        .into_iter()
        .map(|(x0, y0, x1, y1)| FoundFrame {
            x: x0 as u32 * k,
            y: y0 as u32 * k,
            w: (x1 - x0) as u32 * k,
            h: (y1 - y0) as u32 * k,
        })
        .collect()
}

/// Fit a slide box's four edges to its own mount (frame-finding spec §3c step 6). Mounts
/// differ: the picture window can sit a few millimetres higher or lower than in the
/// neighbouring slot, and its size varies a little. Each edge is moved within ±3 mm to
/// where the step from the dark mount (outside) to the picture (inside) is largest, in
/// log luminance averaged over two 0.5 mm bands along the middle 80 % of the edge. The
/// boxes are fitted twice: freely, then against the median fitted size (`std`); when a
/// pair of edges then ends up more than 2 % from it, the edge with the clearer step is
/// kept and the other is placed by that size.
fn fit_mount_edges(
    b: WBox,
    std: Option<(usize, usize)>,
    lum: &[f32],
    top: f32,
    w: usize,
    mm: f32,
) -> WBox {
    let h = lum.len() / w;
    let ll = |x: usize, y: usize| (lum[y * w + x] / top + 1e-4).ln();
    let search = (3.0 * mm).round() as i64;
    let band = ((0.5 * mm).round() as i64).max(1);
    let (x0, y0, x1, y1) = (b.0 as i64, b.1 as i64, b.2 as i64, b.3 as i64);
    let inset = |a: i64, c: i64| ((c - a) as f32 * 0.1) as i64;
    let (cx0, cx1) = (x0 + inset(x0, x1), x1 - inset(x0, x1));
    let (cy0, cy1) = (y0 + inset(y0, y1), y1 - inset(y0, y1));
    let row_mean = |y: i64, xa: i64, xb: i64| -> Option<f32> {
        if y < 0 || y >= h as i64 || xa >= xb {
            return None;
        }
        Some((xa..xb).map(|x| ll(x as usize, y as usize)).sum::<f32>() / (xb - xa) as f32)
    };
    let col_mean = |x: i64, ya: i64, yb: i64| -> Option<f32> {
        if x < 0 || x >= w as i64 || ya >= yb {
            return None;
        }
        Some((ya..yb).map(|y| ll(x as usize, y as usize)).sum::<f32>() / (yb - ya) as f32)
    };
    // step at edge position e: mean of `band` lines on the inside minus the outside;
    // `inward` is +1 when the picture lies at larger coordinates
    let best = |e0: i64, inward: i64, line: &dyn Fn(i64) -> Option<f32>| -> (i64, f32) {
        let mut best = (f32::MIN, e0);
        for e in e0 - search..=e0 + search {
            let mut inner = 0.0;
            let mut outer = 0.0;
            let mut ok = true;
            for j in 0..band {
                match (line(e + inward * j), line(e - inward * (j + 1))) {
                    (Some(a), Some(c)) => {
                        inner += a;
                        outer += c;
                    }
                    _ => ok = false,
                }
            }
            if ok && inner - outer > best.0 {
                best = (inner - outer, e);
            }
        }
        (best.1, best.0)
    };
    // a pair of edges: if their distance strays more than 3 % from the box's (standard)
    // size, keep the edge with the clearer step and place the other by the size; a dark
    // picture edge can otherwise pull an edge inwards
    let pair = |lo: (i64, f32), hi: (i64, f32), size: Option<i64>| -> (i64, i64) {
        let (a, c) = (lo.0, hi.0 + 1);
        let Some(size) = size else {
            return (a, c);
        };
        if ((c - a) as f32 / size.max(1) as f32 - 1.0).abs() <= 0.02 {
            (a, c)
        } else if lo.1 >= hi.1 {
            (a, a + size)
        } else {
            (c - size, c)
        }
    };
    let (ny0, ny1) = pair(
        best(y0, 1, &|y| row_mean(y, cx0, cx1)),
        best(y1 - 1, -1, &|y| row_mean(y, cx0, cx1)),
        std.map(|s| s.1 as i64),
    );
    let (nx0, nx1) = pair(
        best(x0, 1, &|x| col_mean(x, cy0, cy1)),
        best(x1 - 1, -1, &|x| col_mean(x, cy0, cy1)),
        std.map(|s| s.0 as i64),
    );
    if nx0 >= 0 && ny0 >= 0 && nx1 <= w as i64 && ny1 <= h as i64 && nx1 > nx0 && ny1 > ny0 {
        (nx0 as usize, ny0 as usize, nx1 as usize, ny1 as usize)
    } else {
        b
    }
}

/// Work-pixel box `(x0, y0, x1, y1)`, end exclusive.
type WBox = (usize, usize, usize, usize);

/// Snap found slides to the holder's grid (frame-finding spec §3c step 5): the slots form
/// columns and rows, and every picture aperture has the same size. From the boxes within
/// 8 % of the median size, the column lefts and row tops are clustered (within 4 mm).
/// Every grid cell that overlaps a found box becomes a box of the median size there, which
/// restores pictures trimmed by dark content at an edge. A cell with no box is checked
/// directly: at least 30 % picture and under half open light makes it a slide. Boxes that
/// fit no cell are kept as found. [I] One orientation per holder (the majority's).
fn slide_grid(found: &[WBox], lit: &[bool], lum: &[f32], top: f32, w: usize, mm: f32) -> Vec<WBox> {
    if found.len() < 2 {
        return found.to_vec();
    }
    let med = |v: Vec<usize>| {
        let mut v = v;
        v.sort_unstable();
        v[v.len() / 2]
    };
    let mw = med(found.iter().map(|b| b.2 - b.0).collect());
    let mh = med(found.iter().map(|b| b.3 - b.1).collect());
    let close = |a: usize, b: usize| (a as f32 - b as f32).abs() <= 0.08 * b as f32;
    let good: Vec<&WBox> = found
        .iter()
        .filter(|b| close(b.2 - b.0, mw) && close(b.3 - b.1, mh))
        .collect();
    if good.len() < 2 {
        return found.to_vec();
    }
    let tol = 4.0 * mm;
    // cluster all boxes' lefts (tops); a cluster takes the median of its normal-size
    // boxes, or of all its boxes when it has none
    let cluster = |v: Vec<(usize, bool)>| -> Vec<usize> {
        let mut v = v;
        v.sort_unstable();
        let mut groups: Vec<Vec<(usize, bool)>> = Vec::new();
        for x in v {
            match groups.last_mut() {
                Some(g) if (x.0 as f32 - g.last().unwrap().0 as f32) <= tol => g.push(x),
                _ => groups.push(vec![x]),
            }
        }
        groups
            .into_iter()
            .map(|g| {
                let pick: Vec<usize> = if g.iter().any(|p| p.1) {
                    g.iter().filter(|p| p.1).map(|p| p.0).collect()
                } else {
                    g.iter().map(|p| p.0).collect()
                };
                pick[pick.len() / 2]
            })
            .collect()
    };
    let is_good = |b: &WBox| close(b.2 - b.0, mw) && close(b.3 - b.1, mh);
    let cols = cluster(found.iter().map(|b| (b.0, is_good(b))).collect());
    let rows = cluster(found.iter().map(|b| (b.1, is_good(b))).collect());
    let h = lum.len() / w;
    let overlap = |a: &WBox, b: &WBox| {
        let ix = a.2.min(b.2).saturating_sub(a.0.max(b.0));
        let iy = a.3.min(b.3).saturating_sub(a.1.max(b.1));
        (ix * iy) as f32 / ((b.2 - b.0) * (b.3 - b.1)).max(1) as f32
    };
    let mut out = Vec::new();
    let mut used = vec![false; found.len()];
    for &y0 in &rows {
        for &x0 in &cols {
            let cell = (x0, y0, (x0 + mw).min(w), (y0 + mh).min(h));
            let hit: Vec<usize> = (0..found.len())
                .filter(|&i| overlap(&cell, &found[i]) > 0.3)
                .collect();
            if !hit.is_empty() {
                for i in hit {
                    used[i] = true;
                }
                out.push(cell);
                continue;
            }
            let n = ((cell.2 - cell.0) * (cell.3 - cell.1)).max(1) as f32;
            let pts =
                || (cell.1..cell.3).flat_map(move |y| (cell.0..cell.2).map(move |x| y * w + x));
            let marked = pts().filter(|&i| lit[i]).count() as f32 / n;
            let open = pts().filter(|&i| lum[i] > 0.85 * top).count() as f32 / n;
            if marked >= 0.3 && open < 0.5 {
                out.push(cell);
            }
        }
    }
    for (i, b) in found.iter().enumerate() {
        if !used[i] {
            out.push(*b);
        }
    }
    out
}

/// "All frames" on a holder: use the mounted-slide result instead of the strip result
/// when it looks like a slide holder (frame-finding spec §3c): at least three slides in at
/// least two columns and two rows, and fewer than half of the strip finder's frames are
/// slide-sized (within 15 % of the slides' median size, either way round). A strip holder
/// with slide film keeps the strip result, whose frames are slide-sized; a holder whose
/// slides form one column (a slide strip beside negatives) does too.
pub fn prefer_slides(slides: &[FoundFrame], strips: &[FoundFrame], dpi: u32) -> bool {
    if slides.len() < 3 {
        return false;
    }
    let tol = 4.0 * dpi as f32 / 25.4;
    let distinct = |v: Vec<u32>| {
        let mut v = v;
        v.sort_unstable();
        let mut n = 0;
        let mut last: Option<u32> = None;
        for x in v {
            if last.is_none_or(|l| (x - l) as f32 > tol) {
                n += 1;
            }
            last = Some(x);
        }
        n
    };
    if distinct(slides.iter().map(|f| f.x).collect()) < 2
        || distinct(slides.iter().map(|f| f.y).collect()) < 2
    {
        return false;
    }
    let mut ws: Vec<u32> = slides.iter().map(|f| f.w.min(f.h)).collect();
    let mut hs: Vec<u32> = slides.iter().map(|f| f.w.max(f.h)).collect();
    ws.sort_unstable();
    hs.sort_unstable();
    let (s, l) = (ws[ws.len() / 2] as f32, hs[hs.len() / 2] as f32);
    let sized = strips
        .iter()
        .filter(|f| {
            let (a, b) = (f.w.min(f.h) as f32, f.w.max(f.h) as f32);
            (a / s - 1.0).abs() <= 0.15 && (b / l - 1.0).abs() <= 0.15
        })
        .count();
    sized * 2 < strips.len().max(1)
}

/// Mounted slides: a work pixel counts as picture above this fraction of open light.
pub const SLIDE_LIT: f32 = 0.003;
/// Mounted slides: picture box sizes accepted (short side, long side), mm.
pub const SLIDE_SHORT_MM: (f32, f32) = (18.0, 28.0);
pub const SLIDE_LONG_MM: (f32, f32) = (28.0, 40.0);
/// Mounted slides: an edge row or column belongs to the picture when this fraction is lit.
pub const SLIDE_EDGE: f32 = 0.35;

/// Find sheets of film lying on the glass (4×5 in, 8×10 in, …): regions darker than the
/// open light around them. `expect_mm`, if given, is the sheet's (short, long) side; regions
/// whose size differs from it by more than 25 % are ignored. Rectangles are in prescan
/// pixels [I: our design, frames spec Q4].
pub fn find_sheets(
    img: &Image16,
    o: &FindOptions,
    expect_mm: Option<(f32, f32)>,
) -> Vec<FoundFrame> {
    let work = Work::new(img, o.dpi);
    let (w, h) = (work.w, work.h);
    if w < 8 || h < 8 {
        return Vec::new();
    }
    let mm = o.dpi as f32 / work.k as f32 / 25.4;
    let lum: Vec<f32> = (0..h)
        .flat_map(|y| (0..w).map(move |x| (x, y)))
        .map(|(x, y)| work.lum(x, y))
        .collect();
    let top = percentile(lum.clone(), 0.999).max(1.0);
    // film: lit but clearly darker than open light
    let film: Vec<bool> = lum
        .iter()
        .map(|&l| l > 0.01 * top && l < 0.75 * top)
        .collect();

    // connected components (4-neighbour), bounding boxes
    let mut label = vec![u32::MAX; w * h];
    let mut out = Vec::new();
    let mut stack = Vec::new();
    for start in 0..w * h {
        if !film[start] || label[start] != u32::MAX {
            continue;
        }
        let id = start as u32;
        let (mut x0, mut y0, mut x1, mut y1, mut n) = (w, h, 0, 0, 0usize);
        label[start] = id;
        stack.push(start);
        while let Some(i) = stack.pop() {
            let (x, y) = (i % w, i / w);
            n += 1;
            x0 = x0.min(x);
            y0 = y0.min(y);
            x1 = x1.max(x + 1);
            y1 = y1.max(y + 1);
            let mut visit = |j: usize| {
                if film[j] && label[j] == u32::MAX {
                    label[j] = id;
                    stack.push(j);
                }
            };
            if x > 0 {
                visit(i - 1);
            }
            if x + 1 < w {
                visit(i + 1);
            }
            if y > 0 {
                visit(i - w);
            }
            if y + 1 < h {
                visit(i + w);
            }
        }
        let (bw, bh) = ((x1 - x0) as f32 / mm, (y1 - y0) as f32 / mm);
        let fill = n as f32 / ((x1 - x0) * (y1 - y0)) as f32;
        // a sheet fills most of its box and is at least 25 mm on its short side
        if bw.min(bh) < 25.0 || fill < 0.6 {
            continue;
        }
        if let Some((s, l)) = expect_mm {
            let (a, b) = (bw.min(bh), bw.max(bh));
            if (a / s - 1.0).abs() > 0.25 || (b / l - 1.0).abs() > 0.25 {
                continue;
            }
        }
        let k = work.k as u32;
        out.push(FoundFrame {
            x: x0 as u32 * k,
            y: y0 as u32 * k,
            w: (x1 - x0) as u32 * k,
            h: (y1 - y0) as u32 * k,
        });
    }
    out
}

// ---------------------------------------------------------------------------------------
// Outset and numbering order (frames spec §3.6a)

/// Apply the Find Frames outset (frames/prescan spec §3.6a) to every frame, inside the
/// search area `0..img_w × 0..img_h`. Returns true if any frame's outset had to be
/// adjusted.
///
/// Per frame, with f = percent / 100 and d = max(width, height) × f × 0.5:
/// - every side moves outwards by d (inwards for a negative outset), the same amount on
///   all four sides, taken from the frame's **longer** side;
/// - the result must lie inside the search area. If it does not, a positive outset is
///   retried with f reduced by 0.01 at a time; when f reaches 0 the frame stays as found.
///   A negative outset is tried once; if it does not fit, the frame stays as found.
/// - [I] A negative outset larger than half the shorter side would turn the frame inside
///   out; we keep the frame as found instead.
pub fn outset(frames: &mut [FoundFrame], percent: f32, img_w: u32, img_h: u32) -> bool {
    if percent == 0.0 {
        return false;
    }
    let mut adjusted = false;
    let (aw, ah) = (f64::from(img_w), f64::from(img_h));
    for fr in frames.iter_mut() {
        let (x0, y0) = (f64::from(fr.x), f64::from(fr.y));
        let (x1, y1) = (x0 + f64::from(fr.w), y0 + f64::from(fr.h));
        let long = f64::from(fr.w.max(fr.h));
        let fits = |d: f64| {
            let (a, b, c, e) = (x0 - d, y0 - d, x1 + d, y1 + d);
            a >= 0.0 && b >= 0.0 && c <= aw && e <= ah && c - a >= 1.0 && e - b >= 1.0
        };
        let mut f = if percent.is_finite() {
            f64::from(percent.clamp(-50.0, 50.0)) * 0.01
        } else {
            0.0
        };
        let mut first = true;
        let chosen = if f > 0.0 {
            loop {
                if f <= 0.0 {
                    break None;
                }
                let d = long * f * 0.5;
                if fits(d) {
                    break Some(d);
                }
                first = false;
                f -= 0.01;
            }
        } else {
            let d = long * f * 0.5;
            if fits(d) {
                Some(d)
            } else {
                first = false;
                None
            }
        };
        if !first {
            adjusted = true;
        }
        if let Some(d) = chosen {
            // whole pixels, the same margin on every side, rounded toward zero so the
            // frame still fits
            let d = d.trunc();
            let (a, b) = (x0 - d, y0 - d);
            let (c, e) = (x1 + d, y1 + d);
            *fr = FoundFrame {
                x: a as u32,
                y: b as u32,
                w: (c - a) as u32,
                h: (e - b) as u32,
            };
        }
    }
    adjusted
}

/// The eight numbering orders, by id (frames spec §3.6a). The letters
/// name the order inside a group first, then the order of the groups.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SortOrder {
    /// Columns left → right, top → bottom in each.
    #[default]
    Tblr = 0,
    Tbrl = 1,
    /// Rows top → bottom, left → right in each.
    Lrtb = 2,
    Lrbt = 3,
    Rltb = 4,
    Rlbt = 5,
    Btlr = 6,
    Btrl = 7,
}

impl SortOrder {
    pub const ALL: [SortOrder; 8] = [
        SortOrder::Tblr,
        SortOrder::Tbrl,
        SortOrder::Lrtb,
        SortOrder::Lrbt,
        SortOrder::Rltb,
        SortOrder::Rlbt,
        SortOrder::Btlr,
        SortOrder::Btrl,
    ];
    pub fn from_id(id: u8) -> Self {
        Self::ALL.get(id as usize).copied().unwrap_or_default()
    }
    pub fn label(self) -> &'static str {
        [
            "TBLR", "TBRL", "LRTB", "LRBT", "RLTB", "RLBT", "BTLR", "BTRL",
        ][self as usize]
    }
    /// (groups are columns, groups reversed, in-group descending)
    fn parts(self) -> (bool, bool, bool) {
        let id = self as u8;
        let columns = matches!(id, 0 | 1 | 6 | 7);
        let reversed = id % 2 == 1;
        let descending = id >= 4;
        (columns, reversed, descending)
    }
}

/// Order frames for numbering (frames spec §3.6a). `centres` are the frame centres and
/// `first_size` the first frame's (width, height), all in display coordinates (pixels).
/// Returns frame indices in numbering order.
pub fn numbering_order(
    centres: &[(f32, f32)],
    first_size: (f32, f32),
    order: SortOrder,
) -> Vec<usize> {
    if centres.is_empty() {
        return Vec::new();
    }
    let (columns, reversed, descending) = order.parts();
    let tol = 0.4 * first_size.0.max(first_size.1) as f64;
    let group_coord = |i: usize| f64::from(if columns { centres[i].0 } else { centres[i].1 });
    let inner_coord = |i: usize| f64::from(if columns { centres[i].1 } else { centres[i].0 });
    let near = |k: f64, c: f64| k - tol < c && c < k + tol;

    // pass 1: first matching group in creation order
    let mut groups: Vec<(f64, Vec<usize>)> = Vec::new();
    for i in 0..centres.len() {
        let c = group_coord(i);
        match groups.iter_mut().find(|(k, _)| near(*k, c)) {
            Some((_, m)) => m.push(i),
            None => groups.push((c, vec![i])),
        }
    }
    // pass 2: refine multi-member keys to their mean
    let mut refined: Vec<(f64, Vec<usize>)> = Vec::new();
    let mut singles = Vec::new();
    for (k, m) in groups {
        if m.len() > 1 {
            let mean = m.iter().map(|&i| group_coord(i)).sum::<f64>() / m.len() as f64;
            refined.push((mean, m));
        } else {
            singles.push((k, m[0]));
        }
    }
    // pass 3: singles against the refined keys
    for (k, i) in singles {
        let c = group_coord(i);
        match refined.iter_mut().find(|(rk, _)| near(*rk, c)) {
            Some((_, m)) => m.push(i),
            None => refined.push((k, vec![i])),
        }
    }
    refined.sort_by(|a, b| a.0.total_cmp(&b.0));
    if reversed {
        refined.reverse();
    }
    let mut out = Vec::with_capacity(centres.len());
    for (_, mut m) in refined {
        // integer-truncated keys, stable for ties
        m.sort_by_key(|&i| inner_coord(i) as i64);
        if descending {
            m.sort_by_key(|&i| std::cmp::Reverse(inner_coord(i) as i64));
        }
        out.extend(m);
    }
    out
}

/// Default per-side inset (in percent of each side) applied by [`fit_zoomed_frame`]
/// to keep fuzzy film rebate or mount edges out of the frame (`research/frame-finding.md` §3e).
pub const DEFAULT_ZOOM_FIT_INSET: f32 = 0.5;

/// Fitted oriented frame in pixel coordinates of a zoomed prescan or crop
/// (`research/frame-finding.md` §3e).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FittedFrame {
    /// Center X in pixels of the zoomed image.
    pub cx: f32,
    /// Center Y in pixels of the zoomed image.
    pub cy: f32,
    /// Width along the frame's local X axis, in pixels.
    pub w: f32,
    /// Height along the frame's local Y axis, in pixels.
    pub h: f32,
    /// Fine rotation angle in degrees, clockwise in image coordinates.
    pub angle_deg: f32,
    /// How many of the four sides (top, bottom, left, right) had a detected border.
    pub edges_found: u8,
}

/// Options for [`fit_zoomed_frame`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ZoomFitOptions {
    pub polarity: Polarity,
    /// Per-side inset in percent of each axis (default [`DEFAULT_ZOOM_FIT_INSET`] = 0.5 %).
    pub inset_pct: f32,
    /// Maximum absolute tilt angle searched, in degrees (default `10.0`°).
    pub max_angle_deg: f32,
}

impl Default for ZoomFitOptions {
    fn default() -> Self {
        Self {
            polarity: Polarity::Positive,
            inset_pct: DEFAULT_ZOOM_FIT_INSET,
            max_angle_deg: 10.0,
        }
    }
}

/// Working buffer for [`fit_zoomed_frame`]: box-averaged to at most `WORK_MAX_SIDE` on the
/// long edge, holding log-luminance and a binary picture/surround mask.
struct ZoomWork {
    w: usize,
    h: usize,
    scale: f32,
    log_lum: Vec<f32>,
    pic: Vec<bool>,
}

impl ZoomWork {
    fn build(img: &Image16, polarity: Polarity) -> Option<Self> {
        let (iw, ih) = (img.width() as usize, img.height() as usize);
        let ch = img.channels() as usize;
        if iw < 32 || ih < 32 || (ch != 1 && ch != 3) {
            return None;
        }
        const WORK_MAX_SIDE: f32 = 480.0;
        let step = ((iw.max(ih) as f32 / WORK_MAX_SIDE).ceil() as usize).max(1);
        let ww = (iw / step).max(1);
        let wh = (ih / step).max(1);
        if ww < 24 || wh < 24 {
            return None;
        }

        let n = ww * wh;
        let mut rgb = vec![[0.0f32; 3]; n];
        let mut lum = vec![0.0f32; n];
        let mut log_lum = vec![0.0f32; n];
        let inv_block = 1.0 / ((step * step) as f32 * 65535.0);

        for wy in 0..wh {
            let y0 = wy * step;
            for wx in 0..ww {
                let x0 = wx * step;
                let mut acc = [0.0f32; 3];
                for dy in 0..step {
                    let row = img.row((y0 + dy) as u32);
                    for dx in 0..step {
                        let o = (x0 + dx) * ch;
                        if ch == 3 {
                            acc[0] += f32::from(row[o]);
                            acc[1] += f32::from(row[o + 1]);
                            acc[2] += f32::from(row[o + 2]);
                        } else {
                            let v = f32::from(row[o]);
                            acc[0] += v;
                            acc[1] += v;
                            acc[2] += v;
                        }
                    }
                }
                let p = [acc[0] * inv_block, acc[1] * inv_block, acc[2] * inv_block];
                let l = (p[0] + p[1] + p[2]) * (1.0 / 3.0);
                let idx = wy * ww + wx;
                rgb[idx] = p;
                lum[idx] = l;
                log_lum[idx] = l.max(1e-4).ln();
            }
        }

        let p995 = percentile(lum.clone(), 0.995);
        if p995 < 1e-3 {
            return None;
        }

        // Collect outer 6 % ring pixels for border/base statistics.
        let rx = ((ww as f32) * 0.06).ceil().max(2.0) as usize;
        let ry = ((wh as f32) * 0.06).ceil().max(2.0) as usize;
        let mut ring_lum = Vec::new();
        for y in 0..wh {
            for x in 0..ww {
                if x < rx || x >= ww - rx || y < ry || y >= wh - ry {
                    ring_lum.push(lum[y * ww + x]);
                }
            }
        }

        let mut pic = vec![false; n];
        match polarity {
            Polarity::Negative => {
                // Bare film base is the bright surround; opaque holder (< 1 % of p995) and
                // open light (> 1.5× base) are also surround (frame-finding spec §3e [I]).
                let lit_floor = (0.01 * p995).max(1e-4);
                let ring_lit: Vec<f32> = ring_lum
                    .iter()
                    .copied()
                    .filter(|&l| l > lit_floor)
                    .collect();
                let ring_base_lum = if ring_lit.len() >= 16 {
                    percentile(ring_lit, 0.80)
                } else {
                    percentile(
                        lum.iter().copied().filter(|&l| l > lit_floor).collect(),
                        0.98,
                    )
                };
                let open_light_thr = if p995 > 1.8 * ring_base_lum {
                    1.5 * ring_base_lum
                } else {
                    f32::INFINITY
                };

                // Per-channel film base from lit non-open-light pixels in the outer 12 % ring.
                let rx2 = ((ww as f32) * 0.12).ceil().max(3.0) as usize;
                let ry2 = ((wh as f32) * 0.12).ceil().max(3.0) as usize;
                let mut ch_s: [Vec<f32>; 3] = [Vec::new(), Vec::new(), Vec::new()];
                for y in 0..wh {
                    for x in 0..ww {
                        if x < rx2 || x >= ww - rx2 || y < ry2 || y >= wh - ry2 {
                            let idx = y * ww + x;
                            let l = lum[idx];
                            if l > lit_floor && l < open_light_thr {
                                for c in 0..3 {
                                    ch_s[c].push(rgb[idx][c]);
                                }
                            }
                        }
                    }
                }
                if ch_s[0].len() < 16 {
                    for ch in &mut ch_s {
                        ch.clear();
                    }
                    for idx in 0..n {
                        let l = lum[idx];
                        if l > lit_floor && l < open_light_thr {
                            for c in 0..3 {
                                ch_s[c].push(rgb[idx][c]);
                            }
                        }
                    }
                }
                if ch_s[0].is_empty() {
                    return None;
                }
                let base_rgb = [
                    percentile(std::mem::take(&mut ch_s[0]), 0.95),
                    percentile(std::mem::take(&mut ch_s[1]), 0.95),
                    percentile(std::mem::take(&mut ch_s[2]), 0.95),
                ];
                let base_lum = (base_rgb[0] + base_rgb[1] + base_rgb[2]) * (1.0 / 3.0);
                let dark_holder_thr = (0.015 * base_lum).min(0.005 * p995);

                for idx in 0..n {
                    let l = lum[idx];
                    let p = rgb[idx];
                    let is_holder = l <= dark_holder_thr;
                    let is_open = l >= open_light_thr;
                    let is_base = p[0] >= 0.88 * base_rgb[0]
                        && p[1] >= 0.88 * base_rgb[1]
                        && p[2] >= 0.88 * base_rgb[2];
                    pic[idx] = !is_holder && !is_open && !is_base;
                }
            }
            Polarity::Positive => {
                // Dark mount / unexposed slide gap is the dark surround; open light on the
                // outer ring (if present) is also surround (frame-finding spec §3e [I]).
                let dark_floor = percentile(ring_lum.clone(), 0.20).min(0.15 * p995);
                let dark_thr = (2.5 * dark_floor).max(0.003 * p995).min(0.12 * p995);
                let ring_bright = ring_lum.iter().filter(|&&l| l > 0.85 * p995).count();
                let open_light_thr = if p995 > 0.5 && ring_bright * 10 >= ring_lum.len() * 3 {
                    0.90 * p995
                } else {
                    f32::INFINITY
                };
                for idx in 0..n {
                    let l = lum[idx];
                    pic[idx] = l > dark_thr && l < open_light_thr;
                }
            }
        }

        Some(Self {
            w: ww,
            h: wh,
            scale: step as f32,
            log_lum,
            pic,
        })
    }

    /// Bilinear sample of `log_lum` and nearest-neighbor sample of `pic` at `(x, y)`.
    #[inline]
    fn sample(&self, x: f32, y: f32) -> Option<(f32, bool)> {
        if x < 0.0 || y < 0.0 || x > (self.w - 1) as f32 || y > (self.h - 1) as f32 {
            return None;
        }
        let x0 = x.floor() as usize;
        let y0 = y.floor() as usize;
        let x1 = (x0 + 1).min(self.w - 1);
        let y1 = (y0 + 1).min(self.h - 1);
        let fx = x - x0 as f32;
        let fy = y - y0 as f32;
        let g00 = self.log_lum[y0 * self.w + x0];
        let g10 = self.log_lum[y0 * self.w + x1];
        let g01 = self.log_lum[y1 * self.w + x0];
        let g11 = self.log_lum[y1 * self.w + x1];
        let g = (g00 * (1.0 - fx) + g10 * fx) * (1.0 - fy) + (g01 * (1.0 - fx) + g11 * fx) * fy;
        let nx = (x.round() as usize).min(self.w - 1);
        let ny = (y.round() as usize).min(self.h - 1);
        Some((g, self.pic[ny * self.w + nx]))
    }
}

/// Result of locating one side's edge on a 1D rotated profile.
#[derive(Debug, Clone, Copy)]
struct SideEdge {
    /// Coordinate along the profile axis (relative to image center).
    coord: f32,
    /// Narrow-kernel directional edge sharpness (0 when no border was found).
    sharpness: f32,
    found: bool,
}

/// Locate one border-to-picture edge along a 1D profile `(g, p, valid)` scanning inward from
/// either the low end (`from_low = true`) or the high end (`from_low = false`).
fn find_profile_edge(
    coords: &[f32],
    g: &[f32],
    p: &[f32],
    valid: &[bool],
    from_low: bool,
) -> SideEdge {
    let n = coords.len();
    if n < 12 {
        return SideEdge {
            coord: if from_low { coords[0] } else { coords[n - 1] },
            sharpness: 0.0,
            found: false,
        };
    }

    // Build an inward-ordered index sequence of valid samples.
    let mut seq: Vec<usize> = (0..n).filter(|&i| valid[i]).collect();
    if !from_low {
        seq.reverse();
    }
    if seq.len() < 12 {
        return SideEdge {
            coord: if from_low { coords[0] } else { coords[n - 1] },
            sharpness: 0.0,
            found: false,
        };
    }

    let fallback = SideEdge {
        coord: coords[seq[0]],
        sharpness: 0.0,
        found: false,
    };

    // Must start in surround: at least 2 samples below 0.35 picture within the outer lead.
    // The lead allows for a short picture-like run outside the surround, such as the
    // out-of-focus ramp of a dark holder edge in front of a narrow film-base strip
    // (half-frame rebates; frame-finding spec §3e step 4 [I]).
    let lead = 4 + seq.len() / 40;
    let outer_surround = seq.iter().take(lead).filter(|&&i| p[i] < 0.35).count();
    if outer_surround < 2 {
        return fallback;
    }

    let max_scan = ((seq.len() as f32) * 0.42).ceil() as usize;
    let confirm = (seq.len() / 40).clamp(3, 8);
    let mut cross_pos: Option<usize> = None;
    for pos in 1..max_scan.min(seq.len().saturating_sub(confirm)) {
        if p[seq[pos]] >= 0.50 {
            let ok = (0..confirm).all(|k| p[seq[pos + k]] >= 0.45);
            if ok {
                cross_pos = Some(pos);
                break;
            }
        }
    }
    let Some(cross) = cross_pos else {
        return fallback;
    };

    // Determine local log-luminance step sign across the transition (handles bright film base,
    // dark mount, dark holder, or open light seamlessly).
    // The outside reference is the surround run directly outside the crossing only, so a
    // narrow film-base strip is not averaged together with the dark holder beyond it
    // (frame-finding spec §3e step 4 [I]).
    let band = (seq.len() / 50).clamp(3, 8);
    let mut run_start = cross;
    while run_start > 0 && p[seq[run_start - 1]] < 0.50 {
        run_start -= 1;
    }
    let (out_start, out_end) = if run_start < cross {
        (run_start.max(cross.saturating_sub(band + 1)), cross)
    } else {
        let s = cross.saturating_sub(band + 1);
        (s, cross.max(s + 1))
    };
    let in_start = (cross + 1).min(seq.len() - 1);
    let in_end = (in_start + band).min(seq.len());
    let g_out =
        seq[out_start..out_end].iter().map(|&i| g[i]).sum::<f32>() / (out_end - out_start) as f32;
    let g_in =
        seq[in_start..in_end].iter().map(|&i| g[i]).sum::<f32>() / (in_end - in_start) as f32;
    let full_step = (g_in - g_out).abs();
    let s_dir = if g_in >= g_out { 1.0f32 } else { -1.0f32 };

    // Narrow 1-pixel directional step peaks sharpest when the rotation angle matches the edge.
    let bw = 1usize;
    let win = (seq.len() / 35).clamp(4, 14);
    // Do not search outward past that surround run (its outer boundary is another edge).
    let run_floor = if run_start < cross {
        run_start.saturating_sub(1)
    } else {
        0
    };
    let lo = cross.saturating_sub(win).max(run_floor).max(bw);
    let hi = (cross + win).min(seq.len().saturating_sub(bw + 1));
    if lo > hi {
        return SideEdge {
            coord: coords[seq[cross]],
            sharpness: (s_dir * (g_in - g_out)).max(0.0) / full_step.max(0.15),
            found: true,
        };
    }

    let step_score = |pos: usize| -> f32 {
        let mut inside = 0.0f32;
        let mut outside = 0.0f32;
        for d in 1..=bw {
            inside += g[seq[pos + d]];
            outside += g[seq[pos - d]];
        }
        s_dir * (inside - outside) / bw as f32
    };

    let mut best_pos = lo;
    let mut best_sc = f32::NEG_INFINITY;
    for pos in lo..=hi {
        let sc = step_score(pos);
        if sc > best_sc {
            best_sc = sc;
            best_pos = pos;
        }
    }

    // 3-point parabolic sub-pixel refinement around `best_pos`.
    let mut frac = 0.0f32;
    if best_pos > lo && best_pos < hi {
        let s_m = step_score(best_pos - 1);
        let s_0 = best_sc;
        let s_p = step_score(best_pos + 1);
        let denom = s_m - 2.0 * s_0 + s_p;
        if denom.abs() > 1e-6 {
            frac = (0.5 * (s_m - s_p) / denom).clamp(-0.5, 0.5);
        }
    }

    // Interpolate coordinate along `seq` (each step is ±1 px along the profile axis).
    let base_c = coords[seq[best_pos]];
    let step_c = if from_low { 1.0 } else { -1.0 };
    // Normalize sharpness by the full step height so high-contrast slide mounts never
    // saturate and all four sides contribute equally to angle selection.
    let norm_sharpness = (best_sc.max(0.0) / full_step.max(0.15)).min(1.5);
    SideEdge {
        coord: base_c + frac * step_c,
        sharpness: norm_sharpness,
        found: true,
    }
}

/// Evaluate all four sides (left, right, top, bottom) at candidate angle `angle_deg` using
/// orthogonal central bands `(u_span, v_span)` and `ns` rays per axis.
fn eval_angle(
    work: &ZoomWork,
    angle_deg: f32,
    u_span: (f32, f32),
    v_span: (f32, f32),
    ns: usize,
) -> ([SideEdge; 4], f32) {
    let cx0 = 0.5 * (work.w - 1) as f32;
    let cy0 = 0.5 * (work.h - 1) as f32;
    let (sin_a, cos_a) = angle_deg.to_radians().sin_cos();
    let (ux, uy) = (cos_a, sin_a);
    let (vx, vy) = (-sin_a, cos_a);

    // 1. Horizontal edges (top & bottom): sweep v, average across central u_span.
    let v_lim =
        (0.5 * work.h as f32 * cos_a.abs() + 0.5 * work.w as f32 * sin_a.abs()).ceil() as i32;
    let v_len = (2 * v_lim + 1) as usize;
    let mut v_coords = Vec::with_capacity(v_len);
    let mut v_g = Vec::with_capacity(v_len);
    let mut v_p = Vec::with_capacity(v_len);
    let mut v_valid = Vec::with_capacity(v_len);
    let (ua, ub) = u_span;
    for vi in -v_lim..=v_lim {
        let vf = vi as f32;
        v_coords.push(vf);
        let mut g_sum = 0.0f32;
        let mut p_cnt = 0usize;
        let mut n_ok = 0usize;
        for k in 0..ns {
            let t = (k as f32 + 0.5) / ns as f32;
            let uf = ua + (ub - ua) * t;
            let x = cx0 + uf * ux + vf * vx;
            let y = cy0 + uf * uy + vf * vy;
            if let Some((gv, pv)) = work.sample(x, y) {
                g_sum += gv;
                if pv {
                    p_cnt += 1;
                }
                n_ok += 1;
            }
        }
        if n_ok * 10 >= ns * 9 {
            v_g.push(g_sum / n_ok as f32);
            v_p.push(p_cnt as f32 / n_ok as f32);
            v_valid.push(true);
        } else {
            v_g.push(0.0);
            v_p.push(0.0);
            v_valid.push(false);
        }
    }
    let top = find_profile_edge(&v_coords, &v_g, &v_p, &v_valid, true);
    let bottom = find_profile_edge(&v_coords, &v_g, &v_p, &v_valid, false);

    // 2. Vertical edges (left & right): sweep u, average across central v_span.
    let u_lim =
        (0.5 * work.w as f32 * cos_a.abs() + 0.5 * work.h as f32 * sin_a.abs()).ceil() as i32;
    let u_len = (2 * u_lim + 1) as usize;
    let mut u_coords = Vec::with_capacity(u_len);
    let mut u_g = Vec::with_capacity(u_len);
    let mut u_p = Vec::with_capacity(u_len);
    let mut u_valid = Vec::with_capacity(u_len);
    let (va, vb) = v_span;
    for ui in -u_lim..=u_lim {
        let uf = ui as f32;
        u_coords.push(uf);
        let mut g_sum = 0.0f32;
        let mut p_cnt = 0usize;
        let mut n_ok = 0usize;
        for k in 0..ns {
            let t = (k as f32 + 0.5) / ns as f32;
            let vf = va + (vb - va) * t;
            let x = cx0 + uf * ux + vf * vx;
            let y = cy0 + uf * uy + vf * vy;
            if let Some((gv, pv)) = work.sample(x, y) {
                g_sum += gv;
                if pv {
                    p_cnt += 1;
                }
                n_ok += 1;
            }
        }
        if n_ok * 10 >= ns * 9 {
            u_g.push(g_sum / n_ok as f32);
            u_p.push(p_cnt as f32 / n_ok as f32);
            u_valid.push(true);
        } else {
            u_g.push(0.0);
            u_p.push(0.0);
            u_valid.push(false);
        }
    }
    let left = find_profile_edge(&u_coords, &u_g, &u_p, &u_valid, true);
    let right = find_profile_edge(&u_coords, &u_g, &u_p, &u_valid, false);

    let edges = [left, right, top, bottom];
    // Use mean sharpness across detected sides (when ≥ 2 sides are found) so a tilted angle
    // that clips a corner cannot outscore the true angle just by picking up a weak extra edge.
    let found_cnt = edges.iter().filter(|e| e.found).count();
    let sum: f32 = edges.iter().filter(|e| e.found).map(|e| e.sharpness).sum();
    let score = match found_cnt {
        0 => 0.0,
        1 => sum * 0.5,
        n => sum / n as f32,
    };
    (edges, score)
}

/// Detect the four picture edges (top, bottom, left, right) and optimum tilt angle of a
/// single frame inside a zoomed-in prescan or file crop (`research/frame-finding.md` §3e).
///
/// Returns `None` when the image is too small or no frame boundaries can be located.
pub fn fit_zoomed_frame(img: &Image16, opts: &ZoomFitOptions) -> Option<FittedFrame> {
    let work = ZoomWork::build(img, opts.polarity)?;
    let max_deg = if opts.max_angle_deg.is_finite() {
        opts.max_angle_deg.clamp(0.0, 20.0)
    } else {
        10.0
    };

    // Rough picture extent at 0° to set the central 70 % sampling bands (avoids corners and
    // sprocket holes).
    let cx0 = 0.5 * (work.w - 1) as f32;
    let cy0 = 0.5 * (work.h - 1) as f32;
    let mut row_lo = 0usize;
    let mut row_hi = work.h - 1;
    let mut col_lo = 0usize;
    let mut col_hi = work.w - 1;
    if let Some(y) = (0..work.h).find(|&y| {
        let cnt = (0..work.w).filter(|&x| work.pic[y * work.w + x]).count();
        cnt * 10 >= work.w * 3
    }) {
        row_lo = y;
    }
    if let Some(y) = (0..work.h).rev().find(|&y| {
        let cnt = (0..work.w).filter(|&x| work.pic[y * work.w + x]).count();
        cnt * 10 >= work.w * 3
    }) {
        row_hi = y;
    }
    if let Some(x) = (0..work.w).find(|&x| {
        let cnt = (0..work.h).filter(|&y| work.pic[y * work.w + x]).count();
        cnt * 10 >= work.h * 3
    }) {
        col_lo = x;
    }
    if let Some(x) = (0..work.w).rev().find(|&x| {
        let cnt = (0..work.h).filter(|&y| work.pic[y * work.w + x]).count();
        cnt * 10 >= work.h * 3
    }) {
        col_hi = x;
    }
    if col_hi <= col_lo + work.w / 4 || row_hi <= row_lo + work.h / 4 {
        return None;
    }
    let rw = (col_hi - col_lo) as f32;
    let rh = (row_hi - row_lo) as f32;
    let u_span = (
        col_lo as f32 + 0.15 * rw - cx0,
        col_hi as f32 - 0.15 * rw - cx0,
    );
    let v_span = (
        row_lo as f32 + 0.15 * rh - cy0,
        row_hi as f32 - 0.15 * rh - cy0,
    );

    // 1. Coarse angle search over [-max_deg, +max_deg] in 0.5° steps.
    let coarse_step = 0.5f32;
    let coarse_n = ((max_deg / coarse_step).round() as i32).max(0);
    let mut best_coarse_deg = 0.0f32;
    let mut best_coarse_sc = f32::NEG_INFINITY;
    for i in -coarse_n..=coarse_n {
        let deg = i as f32 * coarse_step;
        let (_, sc) = eval_angle(&work, deg, u_span, v_span, 40);
        if sc > best_coarse_sc {
            best_coarse_sc = sc;
            best_coarse_deg = deg;
        }
    }

    // 2. Fine angle search around best coarse angle in 0.05° steps + parabolic refinement.
    let fine_step = 0.05f32;
    let fine_half = 12i32; // ±0.60°
    let mut fine_scores = Vec::with_capacity((2 * fine_half + 1) as usize);
    let mut best_fi = 0usize;
    let mut best_fine_sc = f32::NEG_INFINITY;
    for (idx, k) in (-fine_half..=fine_half).enumerate() {
        let deg = (best_coarse_deg + k as f32 * fine_step).clamp(-max_deg, max_deg);
        let (_, sc) = eval_angle(&work, deg, u_span, v_span, 64);
        fine_scores.push((deg, sc));
        if sc > best_fine_sc {
            best_fine_sc = sc;
            best_fi = idx;
        }
    }

    let mut best_deg = fine_scores[best_fi].0;
    if best_fi > 0 && best_fi + 1 < fine_scores.len() {
        let s_m = fine_scores[best_fi - 1].1;
        let s_0 = fine_scores[best_fi].1;
        let s_p = fine_scores[best_fi + 1].1;
        let denom = s_m - 2.0 * s_0 + s_p;
        if denom.abs() > 1e-6 {
            let delta = (0.5 * (s_m - s_p) / denom).clamp(-0.5, 0.5);
            best_deg = (best_deg + delta * fine_step).clamp(-max_deg, max_deg);
        }
    }
    if best_deg.abs() < 0.05 {
        best_deg = 0.0;
    }

    // 3. Final edge refinement at `best_deg` using the updated orthogonal interior bands.
    let (edges1, _) = eval_angle(&work, best_deg, u_span, v_span, 72);
    let w1 = (edges1[1].coord - edges1[0].coord).max(8.0);
    let h1 = (edges1[3].coord - edges1[2].coord).max(8.0);
    let u_span2 = (edges1[0].coord + 0.15 * w1, edges1[1].coord - 0.15 * w1);
    let v_span2 = (edges1[2].coord + 0.15 * h1, edges1[3].coord - 0.15 * h1);
    let (edges, _) = eval_angle(&work, best_deg, u_span2, v_span2, 96);

    let edges_found = edges.iter().filter(|e| e.found).count() as u8;
    if edges_found == 0 {
        return None;
    }

    let mut u_left = edges[0].coord;
    let mut u_right = edges[1].coord;
    let mut v_top = edges[2].coord;
    let mut v_bottom = edges[3].coord;
    let fw0 = u_right - u_left;
    let fh0 = v_bottom - v_top;
    if fw0 < 0.25 * work.w as f32 || fh0 < 0.25 * work.h as f32 {
        return None;
    }

    // Apply per-side inset (percentage of each axis, default 0.5 %). A negative inset is an
    // outset; the clamp below still keeps every corner inside the zoomed crop.
    let ins = if opts.inset_pct.is_finite() {
        opts.inset_pct.clamp(-20.0, 20.0) * 0.01
    } else {
        0.0
    };
    u_left += fw0 * ins;
    u_right -= fw0 * ins;
    v_top += fh0 * ins;
    v_bottom -= fh0 * ins;

    // Ensure all four rotated corners stay strictly inside the zoomed crop `[0, work.w - 1] ×
    // [0, work.h - 1]` (important when the zoomed prescan cut off one or two sides of the frame).
    let (sin_a, cos_a) = best_deg.to_radians().sin_cos();
    let max_x = (work.w - 1) as f32;
    let max_y = (work.h - 1) as f32;
    let to_xy = |u: f32, v: f32| (cx0 + u * cos_a - v * sin_a, cy0 + u * sin_a + v * cos_a);
    let in_bounds = |u: f32, v: f32| {
        let (x, y) = to_xy(u, v);
        x >= 0.0 && x <= max_x && y >= 0.0 && y <= max_y
    };
    for _ in 0..work.w.max(work.h) {
        let corners = [
            (u_left, v_top),
            (u_right, v_top),
            (u_left, v_bottom),
            (u_right, v_bottom),
        ];
        if corners.iter().all(|&(u, v)| in_bounds(u, v)) {
            break;
        }
        // Pull inward any side whose corner(s) fall outside the crop (preferring unfound
        // sides first, then shrinking the violating side by 1 px per step).
        let mut moved = false;
        let step = 1.0f32;
        if (!in_bounds(u_left, v_top) || !in_bounds(u_left, v_bottom))
            && u_right - u_left > 8.0
            && (!edges[0].found || (edges[2].found && edges[3].found))
        {
            u_left += step;
            moved = true;
        }
        if (!in_bounds(u_right, v_top) || !in_bounds(u_right, v_bottom))
            && u_right - u_left > 8.0
            && (!edges[1].found || (edges[2].found && edges[3].found))
        {
            u_right -= step;
            moved = true;
        }
        if (!in_bounds(u_left, v_top) || !in_bounds(u_right, v_top))
            && v_bottom - v_top > 8.0
            && (!edges[2].found || (edges[0].found && edges[1].found))
        {
            v_top += step;
            moved = true;
        }
        if (!in_bounds(u_left, v_bottom) || !in_bounds(u_right, v_bottom))
            && v_bottom - v_top > 8.0
            && (!edges[3].found || (edges[0].found && edges[1].found))
        {
            v_bottom -= step;
            moved = true;
        }
        if !moved {
            // Fallback: shrink all violating sides together.
            if (!in_bounds(u_left, v_top) || !in_bounds(u_left, v_bottom)) && u_right - u_left > 8.0
            {
                u_left += step;
            }
            if (!in_bounds(u_right, v_top) || !in_bounds(u_right, v_bottom))
                && u_right - u_left > 8.0
            {
                u_right -= step;
            }
            if (!in_bounds(u_left, v_top) || !in_bounds(u_right, v_top)) && v_bottom - v_top > 8.0 {
                v_top += step;
            }
            if (!in_bounds(u_left, v_bottom) || !in_bounds(u_right, v_bottom))
                && v_bottom - v_top > 8.0
            {
                v_bottom -= step;
            }
        }
    }

    let fw = (u_right - u_left).max(4.0);
    let fh = (v_bottom - v_top).max(4.0);

    let cu = 0.5 * (u_left + u_right);
    let cv = 0.5 * (v_top + v_bottom);
    let cx_work = cx0 + cu * cos_a - cv * sin_a;
    let cy_work = cy0 + cu * sin_a + cv * cos_a;

    // Map working pixels back to full zoomed-image pixels.
    let s = work.scale;
    Some(FittedFrame {
        cx: ((cx_work + 0.5) * s).clamp(0.0, img.width() as f32),
        cy: ((cy_work + 0.5) * s).clamp(0.0, img.height() as f32),
        w: (fw * s).clamp(4.0, img.width() as f32),
        h: (fh * s).clamp(4.0, img.height() as f32),
        angle_deg: best_deg,
        edges_found,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A slide holder at 100 ppi (3.94 px/mm): 3 × 2 slots 53 × 58 mm apart, black mounts,
    /// a 23.5 × 34.5 mm picture in each, one slot empty (open light), one picture dark at
    /// its right third, one bright tab between rows.
    fn slide_holder() -> (Image16, Vec<(u32, u32)>) {
        let dpi = 100.0_f32;
        let px = |mm: f32| (mm * dpi / 25.4).round() as u32;
        let (w, h) = (px(160.0), px(130.0));
        let mut d = vec![20u16; (w * h * 3) as usize];
        let mut set = |x0: u32, y0: u32, x1: u32, y1: u32, v: u16| {
            for y in y0..y1.min(h) {
                for x in x0..x1.min(w) {
                    let i = ((y * w + x) * 3) as usize;
                    d[i..i + 3].fill(v);
                }
            }
        };
        let mut pics = Vec::new();
        for row in 0..2 {
            for col in 0..3 {
                let (sx, sy) = (px(5.0 + 53.0 * col as f32), px(10.0 + 58.0 * row as f32));
                if (row, col) == (0, 2) {
                    set(sx, sy, sx + px(45.0), sy + px(45.0), 65000); // empty slot
                    continue;
                }
                set(
                    sx + px(8.0),
                    sy + px(5.0),
                    sx + px(8.0 + 23.5),
                    sy + px(5.0 + 34.5),
                    9000,
                );
                if (row, col) == (1, 0) {
                    // dark right third of the picture (above the mount level, below lit)
                    set(
                        sx + px(24.0),
                        sy + px(5.0),
                        sx + px(31.5),
                        sy + px(39.5),
                        60,
                    );
                }
                pics.push((sx + px(8.0), sy + px(5.0)));
            }
        }
        set(px(5.0), px(52.0), px(15.0), px(58.0), 64000); // a holder tab
        (Image16::from_vec(w, h, 3, d).unwrap(), pics)
    }

    #[test]
    fn mounted_slides_are_found_and_snapped_to_the_grid() {
        let (img, pics) = slide_holder();
        let o = FindOptions {
            dpi: 100,
            ..Default::default()
        };
        let found = find_slides(&img, &o);
        assert_eq!(found.len(), 5, "{found:?}");
        let mm = |p: u32| p as f32 * 25.4 / 100.0;
        for f in &found {
            assert!(
                (mm(f.w) - 23.5).abs() < 1.5 && (mm(f.h) - 34.5).abs() < 1.5,
                "{f:?}"
            );
            assert!(
                pics.iter().any(|&(x, y)| (f.x as i64 - x as i64).abs() <= 4
                    && (f.y as i64 - y as i64).abs() <= 4),
                "{f:?}"
            );
        }
        let strips: Vec<FoundFrame> = Vec::new();
        assert!(prefer_slides(&found, &strips, 100));
        // a strip result made of slide-sized frames keeps the strip finder
        assert!(!prefer_slides(&found, &found, 100));
    }

    /// A synthetic 300 ppi negative strip: black holder, open light at the ends, orange
    /// base, frames of varied content.
    fn strip(
        frames: usize,
        frame_mm: f32,
        gap_mm: f32,
        film_w_mm: f32,
        image_w_mm: f32,
    ) -> Image16 {
        let dpi = 300.0;
        let px = |mm: f32| (mm / 25.4 * dpi).round() as u32;
        let (w, h) = (
            px(120.0),
            px(30.0 + frames as f32 * (frame_mm + gap_mm) + 30.0),
        );
        let mut im = Image16::new(w, h, 3);
        let sx0 = px(30.0);
        let (fx0, fx1) = (sx0, sx0 + px(film_w_mm));
        let img_off = px((film_w_mm - image_w_mm) / 2.0);
        let base = [31000u16, 14000, 7000];
        for y in 0..h {
            for x in fx0.min(w)..fx1.min(w) {
                let o = (x * 3) as usize;
                let row = im.row_mut(y);
                let ymm = y as f32 / dpi * 25.4;
                // open light for the first and last 10 mm of the opening
                let in_open = (20.0..30.0).contains(&ymm)
                    || (ymm > 30.0 + frames as f32 * (frame_mm + gap_mm)
                        && ymm < 40.0 + frames as f32 * (frame_mm + gap_mm));
                if ymm < 20.0 || ymm > 40.0 + frames as f32 * (frame_mm + gap_mm) {
                    continue; // holder
                }
                if in_open {
                    row[o..o + 3].fill(64000);
                    continue;
                }
                let t = ymm - 30.0;
                let pos = t % (frame_mm + gap_mm);
                let in_img_x = x >= fx0 + img_off && x < fx1 - img_off;
                let in_frame = t >= 0.0 && pos >= gap_mm && in_img_x;
                let v = if in_frame {
                    let k = 0.15 + 0.6 * (((x * 7 + y * 3) % 97) as f32 / 97.0);
                    base.map(|b| (b as f32 * k) as u16)
                } else {
                    base
                };
                row[o..o + 3].copy_from_slice(&v);
            }
        }
        im
    }

    #[test]
    fn finds_six_35mm_frames() {
        // 35 mm film, 36 mm frames, 2 mm gaps, 24 mm image across
        let im = strip(6, 36.0, 2.0, 35.0, 24.0);
        let f = find_frames(
            &im,
            &FindOptions {
                dpi: 300,
                polarity: Polarity::Negative,
                nominal_mm: None,
                ..Default::default()
            },
        );
        assert_eq!(f.len(), 6, "{f:?}");
        let mm = |p: u32| p as f32 / 300.0 * 25.4;
        for fr in &f {
            assert!((mm(fr.h) - 36.0).abs() < 2.0, "{}", mm(fr.h));
            assert!((mm(fr.w) - 24.0).abs() < 2.0, "{}", mm(fr.w));
        }
    }

    #[test]
    fn finds_half_frame_35mm_negatives() {
        // 35 mm half-frame: 18 mm frames along the strip, 1 mm gaps, 24 mm image across
        let im = strip(10, 18.0, 1.0, 35.0, 24.0);
        let mm = |p: u32| p as f32 / 300.0 * 25.4;
        for nominal_mm in [None, Some(18.0)] {
            let f = find_frames(
                &im,
                &FindOptions {
                    dpi: 300,
                    polarity: Polarity::Negative,
                    nominal_mm,
                    across_mm: nominal_mm.map(format_across_mm),
                    ..Default::default()
                },
            );
            assert_eq!(f.len(), 10, "{nominal_mm:?}: {f:?}");
            for fr in &f {
                assert!((mm(fr.h) - 18.0).abs() < 1.5, "{}", mm(fr.h));
                assert!((mm(fr.w) - 24.0).abs() < 2.0, "{}", mm(fr.w));
            }
        }
        // Touching half-frames (0.2 mm gaps) split cleanly with nominal 18 mm
        let touching = strip(4, 18.0, 0.2, 35.0, 24.0);
        let split = find_frames(
            &touching,
            &FindOptions {
                dpi: 300,
                polarity: Polarity::Negative,
                nominal_mm: Some(18.0),
                across_mm: Some(format_across_mm(18.0)),
                ..Default::default()
            },
        );
        assert_eq!(split.len(), 4, "{split:?}");
    }

    #[test]
    fn ignores_dark_leader_and_open_light_on_half_frame_strip() {
        // Mirrors real GT-X980 half-frame top strip: open-light bars at both ends,
        // 50 mm of pitch-black light-struck film leader (~0.8% lum), then 6 half-frame
        // negatives (18 mm × 24 mm, 1.0 mm orange-base gaps).
        let dpi = 300.0;
        let px = |mm: f32| (mm / 25.4 * dpi).round() as u32;
        let base = [25500u16, 10800, 5300]; // ~39%, 16.5%, 8.1%
        let open = [60500u16, 60300, 60000]; // ~92%
        let leader = [1180u16, 260, 90]; // ~1.8%, 0.4%, 0.14% (lum ≈ 0.8%)
        let w = px(90.0);
        let h = px(20.0 + 5.0 + 50.0 + 6.0 * 19.0 + 5.0 + 20.0);
        let mut im = Image16::new(w, h, 3);
        let sx0 = px(25.0);
        let sx1 = sx0 + px(35.0);
        let img_x0 = sx0 + px(5.5);
        let img_x1 = sx0 + px(29.5);
        for y in 0..h {
            let ymm = y as f32 / dpi * 25.4;
            let row = im.row_mut(y);
            for x in sx0..sx1 {
                let o = (x * 3) as usize;
                let v = if (20.0..25.0).contains(&ymm) || (189.0..194.0).contains(&ymm) {
                    open
                } else if (25.0..25.5).contains(&ymm) || (188.5..189.0).contains(&ymm) {
                    // anti-aliased transition between open light and film
                    [30000, 28000, 27000]
                } else if (25.5..74.0).contains(&ymm) {
                    leader
                } else if (74.0..188.5).contains(&ymm) {
                    let t = ymm - 74.0;
                    let m = t % 19.0;
                    let in_frame = m >= 1.0 && (x >= img_x0 && x < img_x1);
                    if in_frame {
                        let k = 0.20 + 0.55 * (((x * 7 + y * 3) % 97) as f32 / 97.0);
                        base.map(|b| (b as f32 * k) as u16)
                    } else {
                        base
                    }
                } else {
                    continue;
                };
                row[o..o + 3].copy_from_slice(&v);
            }
        }
        let mm = |p: u32| p as f32 / 300.0 * 25.4;
        for nominal_mm in [None, Some(18.0)] {
            let f = find_frames(
                &im,
                &FindOptions {
                    dpi: 300,
                    polarity: Polarity::Negative,
                    nominal_mm,
                    across_mm: nominal_mm.map(format_across_mm),
                    ..Default::default()
                },
            );
            assert_eq!(f.len(), 6, "{nominal_mm:?}: {f:?}");
            let first = f.iter().min_by_key(|r| r.y).unwrap();
            assert!(
                mm(first.y) > 73.0,
                "leader must not become a frame: first y={} mm",
                mm(first.y)
            );
            for fr in &f {
                assert!((mm(fr.h) - 18.0).abs() < 1.5, "{}", mm(fr.h));
                assert!((mm(fr.w) - 24.0).abs() < 2.0, "{}", mm(fr.w));
            }
        }
    }

    #[test]
    fn finds_half_frame_35mm_slides() {
        // 35 mm half-frame slide strip: 10 frames of 18 mm with uneven 0.8–2.0 mm gaps
        let gaps = [1.2, 1.0, 1.5, 0.8, 1.4, 1.1, 2.0, 0.9, 1.3, 1.2];
        let dpi = 300.0;
        let px = |mm: f32| (mm / 25.4 * dpi).round() as u32;
        let total: f32 = gaps.iter().sum::<f32>() + 10.0 * 18.0;
        let mut im = Image16::new(px(80.0), px(60.0 + total + 10.0), 3);
        paint_slides(&mut im, 20.0, 18.0, &gaps);
        let mm = |p: u32| p as f32 / 300.0 * 25.4;
        for nominal_mm in [None, Some(18.0)] {
            let f = find_frames_typed(
                &im,
                &FindOptions {
                    dpi: 300,
                    nominal_mm,
                    across_mm: nominal_mm.map(format_across_mm),
                    ..Default::default()
                },
            );
            assert_eq!(f.len(), 10, "{nominal_mm:?}: {f:?}");
            for (fr, pol) in &f {
                assert_eq!(*pol, Polarity::Positive);
                assert!((mm(fr.h) - 18.0).abs() < 1.5, "{}", mm(fr.h));
                assert!((mm(fr.w) - 24.0).abs() < 3.0, "{}", mm(fr.w));
            }
        }
    }

    #[test]
    fn end_frame_with_leader_is_trimmed_to_the_frame_length() {
        // 6 x 4.5: four 41.5 mm frames; the film's first 11 mm before frame 1 (the opening's
        // open light and the first gap) is light-struck leader that reads as content
        let mut im = strip(4, 41.5, 2.0, 61.5, 56.0);
        let px = |mm: f32| (mm / 25.4 * 300.0).round() as u32;
        let base = [31000u16, 14000, 7000];
        for y in px(21.0)..px(32.0) {
            for x in px(30.0) + px(2.75)..px(30.0) + px(61.5 - 2.75) {
                let o = (x * 3) as usize;
                let k = 0.3 + 0.3 * (((x * 5 + y * 11) % 89) as f32 / 89.0);
                im.row_mut(y)[o..o + 3].copy_from_slice(&base.map(|b| (b as f32 * k) as u16));
            }
        }
        let mm = |p: u32| p as f32 / 300.0 * 25.4;
        for nominal in [Some(41.5), None] {
            let f = find_frames(
                &im,
                &FindOptions {
                    nominal_mm: nominal,
                    ..Default::default()
                },
            );
            assert_eq!(f.len(), 4, "{f:?}");
            let first = f.iter().min_by_key(|r| r.y).unwrap();
            assert!(
                (mm(first.h) - 41.5).abs() < 2.0,
                "first frame {} mm long (nominal {nominal:?})",
                mm(first.h)
            );
            // its edge towards frame 2 stays where the gap is (32 + 41.5 mm from the top)
            assert!(
                (mm(first.y + first.h) - 73.5).abs() < 1.5,
                "{}",
                mm(first.y + first.h)
            );
        }
    }

    #[test]
    fn splits_touching_frames() {
        // gaps too thin to see at 100 ppi: 0.2 mm
        let im = strip(3, 56.0, 0.2, 61.5, 56.0);
        let one = find_frames(
            &im,
            &FindOptions {
                dpi: 300,
                polarity: Polarity::Negative,
                nominal_mm: None,
                ..Default::default()
            },
        );
        assert_eq!(one.len(), 1, "no gaps and no nominal size: one long frame");
        let f = find_frames(
            &im,
            &FindOptions {
                dpi: 300,
                polarity: Polarity::Negative,
                nominal_mm: Some(56.0),
                ..Default::default()
            },
        );
        assert_eq!(f.len(), 3, "{f:?}");
    }

    /// Paint a 300 ppi strip of slide film into `im` at `sx0_mm`: the holder near 0, open
    /// light for 10 mm at each end, unexposed gaps at about 0.0012 of open light (as the
    /// E100 strip measured) and dense frames, mostly at the dark floor with a few bright
    /// patches and one fully dark band inside a frame. `gaps_mm[i]` is the gap before
    /// frame i, so uneven spacing (older cameras) can be painted.
    fn paint_slides(im: &mut Image16, sx0_mm: f32, frame_mm: f32, gaps_mm: &[f32]) {
        let dpi = 300.0;
        let px = |mm: f32| (mm / 25.4 * dpi).round() as u32;
        let (fx0, fx1) = (px(sx0_mm), px(sx0_mm + 35.0));
        // (gap start, frame start) of each frame, from the film start
        let mut starts = Vec::new();
        let mut t = 0.0;
        for &g in gaps_mm {
            starts.push((t, t + g));
            t += g + frame_mm;
        }
        let film_len = t;
        for y in 0..im.height() {
            let ymm = y as f32 / dpi * 25.4;
            for x in fx0..fx1.min(im.width()) {
                let xmm = x as f32 / dpi * 25.4 - sx0_mm;
                let v: u16 = if !(20.0..40.0 + film_len).contains(&ymm) {
                    continue; // holder
                } else if ymm < 30.0 || ymm >= 30.0 + film_len {
                    64000 // open light
                } else {
                    let t = ymm - 30.0;
                    let &(_, fs) = starts.iter().rev().find(|s| s.0 <= t).unwrap();
                    let in_gap = t < fs;
                    let pos = t - fs;
                    let in_img = (5.5..29.5).contains(&xmm);
                    if in_gap || !in_img {
                        75 // unexposed: 0.0012 of open light
                    } else if (10.0..13.0).contains(&pos) {
                        80 // a dark band of picture as dense as the gaps
                    } else if (x + 3 * y) % 11 < 3 {
                        9000 + ((x * 31 + y * 7) % 7000) as u16 // highlights
                    } else {
                        110 + ((x * 13 + y) % 90) as u16 // dense picture
                    }
                };
                let o = (x * 3) as usize;
                im.row_mut(y)[o..o + 3].fill(v);
            }
        }
    }

    #[test]
    fn finds_dense_slides_by_their_pitch() {
        let dpi = 300.0;
        let px = |mm: f32| (mm / 25.4 * dpi).round() as u32;
        let mut im = Image16::new(px(80.0), px(60.0 + 6.0 * 38.0 + 10.0), 3);
        paint_slides(&mut im, 20.0, 36.0, &[2.0; 6]);
        for polarity in [Polarity::Positive, Polarity::Negative] {
            let f = find_frames_typed(
                &im,
                &FindOptions {
                    dpi: 300,
                    polarity,
                    nominal_mm: None,
                    ..Default::default()
                },
            );
            assert_eq!(f.len(), 6, "{polarity:?}: {f:?}");
            let mm = |p: u32| p as f32 / 300.0 * 25.4;
            for (fr, pol) in &f {
                assert_eq!(*pol, Polarity::Positive);
                assert!((mm(fr.h) - 36.0).abs() < 2.5, "{}", mm(fr.h));
                assert!((mm(fr.w) - 24.0).abs() < 3.0, "{}", mm(fr.w));
            }
        }
    }

    #[test]
    fn uneven_slide_spacing_is_followed() {
        // gaps from 0.6 to 4.5 mm (an older camera); 36 mm frames throughout
        let gaps = [3.0, 0.6, 4.5, 1.2, 3.8, 0.8];
        let dpi = 300.0;
        let px = |mm: f32| (mm / 25.4 * dpi).round() as u32;
        let mut im = Image16::new(px(80.0), px(60.0 + 6.0 * 36.0 + 14.0 + 10.0), 3);
        paint_slides(&mut im, 20.0, 36.0, &gaps);
        let mm = |p: u32| p as f32 / 300.0 * 25.4;
        for nominal_mm in [None, Some(36.0)] {
            let f = find_frames_typed(
                &im,
                &FindOptions {
                    dpi: 300,
                    nominal_mm,
                    ..Default::default()
                },
            );
            assert_eq!(f.len(), 6, "{nominal_mm:?}: {f:?}");
            // every frame starts where its painted gap ends (within the 100 ppi work grid)
            let mut start = 30.0;
            for ((fr, _), g) in f.iter().zip(gaps) {
                start += g;
                assert!((mm(fr.y) - start).abs() < 0.8, "{} vs {start}", mm(fr.y));
                assert!((mm(fr.h) - 36.0).abs() < 1.0, "{}", mm(fr.h));
                start += 36.0;
            }
        }
    }

    #[test]
    fn aspect_check_corrects_a_narrow_frame() {
        let frames = [
            (10, 0, 90, 100),
            (10, 110, 90, 210),
            (30, 220, 80, 320), // content lost at one side: 50 wide instead of 80
            (11, 330, 91, 430),
        ];
        let r = across_reference(&frames, None, 0.05).unwrap();
        assert_eq!(r.0, 80.0);
        assert!((r.1 - 50.0).abs() <= 0.5, "{r:?}");
        // a format size that disagrees with the frames by more than 10 % wins
        let r = across_reference(&frames, Some(100.0), 0.05).unwrap();
        assert_eq!(r.0, 100.0);
        assert!(across_reference(&frames[..2], None, 0.05).is_none());
    }

    #[test]
    fn mixed_holder_gets_each_strip_right() {
        // a negative strip on the left (the shared helper), slides at 70 mm
        let mut im = strip(6, 36.0, 2.0, 35.0, 24.0);
        let dpi = 300.0;
        let px = |mm: f32| (mm / 25.4 * dpi).round() as u32;
        let mut wide = Image16::new(px(120.0), im.height(), 3);
        for y in 0..im.height() {
            let n = (im.width() * 3) as usize;
            wide.row_mut(y)[..n].copy_from_slice(&im.row(y)[..n]);
        }
        paint_slides(&mut wide, 75.0, 36.0, &[2.0; 6]);
        im = wide;
        let f = find_frames_typed(
            &im,
            &FindOptions {
                dpi: 300,
                polarity: Polarity::Negative,
                nominal_mm: Some(36.0),
                ..Default::default()
            },
        );
        let neg = f.iter().filter(|(_, p)| *p == Polarity::Negative).count();
        let pos = f.iter().filter(|(_, p)| *p == Polarity::Positive).count();
        assert_eq!((neg, pos), (6, 6), "{f:?}");
    }

    #[test]
    fn empty_holder_finds_nothing() {
        let im = Image16::new(600, 900, 3);
        assert!(
            find_frames(
                &im,
                &FindOptions {
                    dpi: 300,
                    polarity: Polarity::Negative,
                    nominal_mm: None,
                    ..Default::default()
                }
            )
            .is_empty()
        );
    }

    #[test]
    fn numbering_orders() {
        // a 2 × 3 grid: columns at x 100, 300; rows at y 100, 300, 500 (slightly jittered)
        let c = [
            (300.0, 105.0),
            (100.0, 500.0),
            (102.0, 100.0),
            (298.0, 498.0),
            (100.0, 302.0),
            (301.0, 300.0),
        ];
        let size = (150.0, 150.0);
        let at = |o: SortOrder| {
            numbering_order(&c, size, o)
                .iter()
                .map(|&i| c[i])
                .collect::<Vec<_>>()
        };
        // TBLR: down the left column, then down the right one
        let t = at(SortOrder::Tblr);
        assert_eq!(t[0], (102.0, 100.0));
        assert_eq!(t[2], (100.0, 500.0));
        assert_eq!(t[3], (300.0, 105.0));
        // LRTB: across the top row first
        let l = at(SortOrder::Lrtb);
        assert_eq!(&l[..2], &[(102.0, 100.0), (300.0, 105.0)]);
        // BTRL: up the right column first
        let b = at(SortOrder::Btrl);
        assert_eq!(b[0], (298.0, 498.0));
        assert_eq!(b[5], (102.0, 100.0));
        // RLBT: bottom row first, right to left
        let r = at(SortOrder::Rlbt);
        assert_eq!(&r[..2], &[(298.0, 498.0), (100.0, 500.0)]);
        assert_eq!(SortOrder::from_id(9), SortOrder::Tblr);
    }

    #[test]
    fn outset_uses_the_longer_side_on_all_four_sides() {
        // 100 × 50 frame, +10 %: d = 100 × 0.10 × 0.5 = 5 px on every side
        let mut f = [FoundFrame {
            x: 20,
            y: 20,
            w: 100,
            h: 50,
        }];
        assert!(!outset(&mut f, 10.0, 1000, 1000));
        assert_eq!(
            f[0],
            FoundFrame {
                x: 15,
                y: 15,
                w: 110,
                h: 60
            }
        );
        // negative narrows by the same rule: −10 % → 5 px in from each side
        let mut f = [FoundFrame {
            x: 20,
            y: 20,
            w: 100,
            h: 50,
        }];
        assert!(!outset(&mut f, -10.0, 1000, 1000));
        assert_eq!(
            f[0],
            FoundFrame {
                x: 25,
                y: 25,
                w: 90,
                h: 40
            }
        );
    }

    #[test]
    fn outset_is_reduced_until_it_fits() {
        // 3 px from the left edge: +10 % (5 px per side) does not fit, so the outset is
        // stepped down 1 % at a time until it does (floating-point steps)
        let mut f = [FoundFrame {
            x: 3,
            y: 50,
            w: 100,
            h: 50,
        }];
        assert!(outset(&mut f, 10.0, 1000, 1000));
        let r = f[0];
        assert!(r.w > 100 && r.w < 110, "{r:?}");
        assert_eq!(r.w - 100, r.h - 50, "same margin on both axes");
        assert!(r.x as i64 <= 3 && r.x + r.w <= 1000);
        // touching the edge: nothing above 0 % fits, so the frame stays as found
        let mut f = [FoundFrame {
            x: 0,
            y: 50,
            w: 100,
            h: 50,
        }];
        assert!(outset(&mut f, 10.0, 1000, 1000));
        assert_eq!(
            f[0],
            FoundFrame {
                x: 0,
                y: 50,
                w: 100,
                h: 50
            }
        );
    }

    #[test]
    fn finds_a_sheet_on_the_glass() {
        // 4×5 in sheet (102 × 127 mm) on open light, 150 ppi
        let dpi = 150.0;
        let px = |mm: f32| (mm / 25.4 * dpi).round() as u32;
        let (w, h) = (px(200.0), px(250.0));
        let mut im = Image16::from_vec(w, h, 3, vec![63000; (w * h * 3) as usize]).unwrap();
        let (x0, y0) = (px(40.0), px(60.0));
        for y in y0..y0 + px(127.0) {
            for x in x0..x0 + px(102.0) {
                let o = (x * 3) as usize;
                let v = (12000 + ((x * 13 + y * 7) % 9000)) as u16;
                im.row_mut(y)[o..o + 3].fill(v);
            }
        }
        let o = FindOptions {
            dpi: 150,
            polarity: Polarity::Negative,
            nominal_mm: None,
            ..Default::default()
        };
        let f = find_sheets(&im, &o, Some((102.0, 127.0)));
        assert_eq!(f.len(), 1, "{f:?}");
        let mm = |p: u32| p as f32 / dpi * 25.4;
        assert!(
            (mm(f[0].w) - 102.0).abs() < 2.0 && (mm(f[0].h) - 127.0).abs() < 2.0,
            "{f:?}"
        );
        // an 8×10 expectation rejects it
        assert!(find_sheets(&im, &o, Some((203.0, 254.0))).is_empty());
    }

    #[test]
    fn finds_645_frames_with_cross_strip_shading_and_bright_end_rows() {
        // 120 6×4.5 strip: 4 frames of 41.5 mm with 6 mm bare-film gaps, plus a 15 %
        // cross-strip green dip at the centre (TPU shading) and 5 bright holder-edge rows
        // at the bottom end [HW 2026-11-27].
        let mut im = strip(4, 41.5, 6.0, 61.5, 56.0);
        let (w, h) = (im.width(), im.height());
        let cx = w as f32 / 2.0;
        let half = (56.0 / 2.0) / 25.4 * 300.0;
        for y in 0..h {
            let row = im.row_mut(y);
            for x in 0..w {
                let o = (x * 3) as usize;
                if row[o] > 2000 && row[o] < 50000 {
                    // smooth 15 % dip in green across the centre of the strip
                    let u = ((x as f32 - cx) / half).clamp(-1.0, 1.0);
                    let shade = 0.85 + 0.15 * u * u;
                    row[o + 1] = (f32::from(row[o + 1]) * shade).round() as u16;
                }
            }
        }
        // bright holder-edge reflection on the last 4 lit rows
        let last_lit = (0..h)
            .rev()
            .find(|&y| im.row(y)[(cx as usize) * 3] > 2000)
            .unwrap();
        for y in last_lit.saturating_sub(3)..=last_lit {
            let row = im.row_mut(y);
            for x in 0..w {
                let o = (x * 3) as usize;
                if row[o] > 2000 && row[o] < 50000 {
                    row[o + 1] = (f32::from(row[o + 1]) * 1.15).min(60000.0) as u16;
                }
            }
        }
        for nominal in [None, Some(41.5)] {
            let f = find_frames(
                &im,
                &FindOptions {
                    dpi: 300,
                    polarity: Polarity::Negative,
                    nominal_mm: nominal,
                    across_mm: nominal.map(format_across_mm),
                    ..Default::default()
                },
            );
            assert_eq!(f.len(), 4, "nominal={nominal:?}: {f:?}");
            for fr in &f {
                let len = fr.h as f32 / 300.0 * 25.4;
                assert!((len - 41.5).abs() < 2.5, "nominal={nominal:?}: {fr:?}");
            }
        }
    }

    #[test]
    fn identifies_all_four_gtx980_holders_from_optical_id_holes() {
        let dpi = 160u32;
        let mm_to_px = |mm: f32| (mm / 25.4 * dpi as f32).round() as i32;
        let (w, h) = (mm_to_px(149.86) as u32, mm_to_px(246.38) as u32);
        let cases: &[(HolderKind, &[(f32, f32)])] = &[
            (HolderKind::Strip35mm, &[(8.0, 0.0)]),
            (HolderKind::Slide35mm, &[(6.0, 2.0)]),
            (HolderKind::MediumFormat120, &[(2.0, 2.0)]),
            (HolderKind::Sheet4x5, &[(6.0, 2.0), (8.0, 0.0)]),
        ];
        for &(kind, id_dots) in cases {
            let mut im = Image16::from_vec(w, h, 3, vec![0; (w * h * 3) as usize]).unwrap();
            let (ax, ay) = kind.nominal_anchor_mm();
            // Simulate +0.25 mm X, -0.40 mm Y peg-hole play
            let (dx, dy) = (0.25f32, -0.40f32);
            let mut dots = vec![(ax + dx, ay + dy), (ax + dx + 4.0, ay + dy)];
            for &(ix, iy) in id_dots {
                dots.push((ax + dx + ix, ay + dy + iy));
            }
            let r_px = (0.55 / 25.4 * dpi as f32).round() as i32;
            for (cx_mm, cy_mm) in dots {
                let cx = mm_to_px(cx_mm);
                let cy = mm_to_px(cy_mm);
                for oy in -r_px..=r_px {
                    for ox in -r_px..=r_px {
                        if ox * ox + oy * oy <= r_px * r_px {
                            let px = (cx + ox) as u32;
                            let py = (cy + oy) as u32;
                            let o = (px * 3) as usize;
                            im.row_mut(py)[o..o + 3].fill(60_000);
                        }
                    }
                }
            }
            let det = identify_holder(&im, dpi).expect("holder detected");
            assert_eq!(det.kind, kind);
            assert!((det.offset_mm.0 - dx).abs() < 0.25, "{det:?}");
            assert!((det.offset_mm.1 - dy).abs() < 0.25, "{det:?}");
            assert_eq!(det.slots_mm.len(), kind.nominal_slots_mm().len());
        }
    }

    #[test]
    fn empty_and_zero_dpi_inputs_do_not_panic_or_hang() {
        let img = Image16::new(32, 32, 3);
        let opts = FindOptions {
            dpi: 0,
            nominal_mm: Some(0.0),
            across_mm: Some(24.0),
            ..Default::default()
        };
        assert!(find_frames_typed(&img, &opts).is_empty());
        assert!(across_reference(&[], Some(24.0), 0.05).is_none());
        let mut fr = vec![FoundFrame {
            x: 4,
            y: 4,
            w: 16,
            h: 16,
        }];
        outset(&mut fr, f32::INFINITY, 32, 32);
        assert_eq!(fr[0].w, 16);
    }

    /// Synthesise a zoomed-in frame crop with a tilted picture rectangle `(cx, cy, w, h, deg)`
    /// on a uniform surround (orange bare film base for Negative; dark mount for Positive).
    fn synth_zoomed_frame(
        img_size: (u32, u32),
        center: (f32, f32),
        frame_size: (f32, f32),
        deg: f32,
        polarity: Polarity,
    ) -> Image16 {
        let (img_w, img_h) = img_size;
        let (cx, cy) = center;
        let (fw, fh) = frame_size;
        let mut im = Image16::new(img_w, img_h, 3);
        let (sin_a, cos_a) = deg.to_radians().sin_cos();
        let (hx, hy) = (0.5 * fw, 0.5 * fh);
        for y in 0..img_h {
            let row = im.row_mut(y);
            for x in 0..img_w {
                let dx = x as f32 - cx;
                let dy = y as f32 - cy;
                // Inverse rotation into frame-local (u, v)
                let u = dx * cos_a + dy * sin_a;
                let v = -dx * sin_a + dy * cos_a;
                let inside = u.abs() <= hx && v.abs() <= hy;
                let o = (x * 3) as usize;
                match (polarity, inside) {
                    (Polarity::Negative, false) => {
                        // Orange bare film base
                        row[o] = 32_000;
                        row[o + 1] = 15_000;
                        row[o + 2] = 7_500;
                    }
                    (Polarity::Negative, true) => {
                        // Textured negative picture (darker than base)
                        let tex = ((x * 17 + y * 31) % 3500) as u16;
                        row[o] = 14_000 + tex;
                        row[o + 1] = 6_500 + tex / 2;
                        row[o + 2] = 3_000 + tex / 4;
                    }
                    (Polarity::Positive, false) => {
                        // Opaque dark slide mount
                        row[o] = 40;
                        row[o + 1] = 40;
                        row[o + 2] = 40;
                    }
                    (Polarity::Positive, true) => {
                        // Textured slide picture (brighter than mount)
                        let tex = ((x * 23 + y * 19) % 12_000) as u16;
                        row[o] = 8_000 + tex;
                        row[o + 1] = 9_500 + tex;
                        row[o + 2] = 7_000 + tex;
                    }
                }
            }
        }
        im
    }

    #[test]
    fn fit_zoomed_frame_finds_half_frame_edges_inside_narrow_rebate() {
        // Modelled on a GT-X980 half-frame zoom prescan [HW 2026-11-28]: the film-base strip
        // between picture and holder is only 12 px wide, and the out-of-focus holder edge is
        // a 20–27 px ramp (which classifies as picture). Left: holder, ramp, base, picture;
        // right: picture, base, ramp running into the crop edge (frame-finding spec §3e).
        let (w, h) = (1600u32, 1164u32);
        let base = [25_300.0f32, 11_000.0, 5_470.0];
        let holder = 50.0f32;
        let (pic_x0, pic_x1, pic_y0, pic_y1) = (61u32, 1561u32, 37u32, 1127u32);
        let mut im = Image16::new(w, h, 3);
        for y in 0..h {
            let row = im.row_mut(y);
            for x in 0..w {
                let k = if x < 29 {
                    0.0
                } else if x < 49 {
                    (x - 29) as f32 / 20.0
                } else if x < 1573 {
                    1.0
                } else {
                    1.0 - (x - 1573) as f32 / 27.0
                };
                let inside = (pic_x0..pic_x1).contains(&x) && (pic_y0..pic_y1).contains(&y);
                let o = (x * 3) as usize;
                for c in 0..3 {
                    let v = if inside {
                        let tex = ((x * 17 + y * 31) % 900) as f32 / 900.0;
                        base[c] * (0.30 + 0.10 * tex)
                    } else {
                        holder + (base[c] - holder) * k
                    };
                    row[o + c] = v as u16;
                }
            }
        }
        let fit = fit_zoomed_frame(
            &im,
            &ZoomFitOptions {
                polarity: Polarity::Negative,
                inset_pct: 0.0,
                max_angle_deg: 10.0,
            },
        )
        .expect("should fit the half-frame");
        assert_eq!(fit.edges_found, 4, "{fit:?}");
        assert!(fit.angle_deg.abs() < 0.1, "{fit:?}");
        assert!((fit.cx - 811.0).abs() < 4.0, "{fit:?}");
        assert!((fit.w - 1500.0).abs() < 8.0, "{fit:?}");
        assert!((fit.cy - 582.0).abs() < 4.0, "{fit:?}");
        assert!((fit.h - 1090.0).abs() < 8.0, "{fit:?}");
    }

    #[test]
    fn fit_zoomed_frame_finds_tilted_negative_edges_and_angle() {
        let im = synth_zoomed_frame(
            (640, 480),
            (325.0, 236.0),
            (520.0, 350.0),
            3.4,
            Polarity::Negative,
        );
        let fit = fit_zoomed_frame(
            &im,
            &ZoomFitOptions {
                polarity: Polarity::Negative,
                inset_pct: 0.0,
                max_angle_deg: 10.0,
            },
        )
        .expect("should fit tilted negative");
        assert_eq!(fit.edges_found, 4);
        assert!((fit.angle_deg - 3.4).abs() < 0.25, "{fit:?}");
        assert!((fit.cx - 325.0).abs() < 4.0, "{fit:?}");
        assert!((fit.cy - 236.0).abs() < 4.0, "{fit:?}");
        assert!((fit.w - 520.0).abs() < 6.0, "{fit:?}");
        assert!((fit.h - 350.0).abs() < 6.0, "{fit:?}");
    }

    #[test]
    fn fit_zoomed_frame_finds_tilted_positive_slide_and_applies_inset() {
        let im = synth_zoomed_frame(
            (600, 440),
            (294.0, 224.0),
            (480.0, 320.0),
            -4.2,
            Polarity::Positive,
        );
        let fit0 = fit_zoomed_frame(
            &im,
            &ZoomFitOptions {
                polarity: Polarity::Positive,
                inset_pct: 0.0,
                max_angle_deg: 10.0,
            },
        )
        .expect("should fit tilted slide");
        assert_eq!(fit0.edges_found, 4);
        assert!((fit0.angle_deg - (-4.2)).abs() < 0.25, "{fit0:?}");
        assert!((fit0.cx - 294.0).abs() < 4.0, "{fit0:?}");
        assert!((fit0.cy - 224.0).abs() < 4.0, "{fit0:?}");
        assert!((fit0.w - 480.0).abs() < 6.0, "{fit0:?}");
        assert!((fit0.h - 320.0).abs() < 6.0, "{fit0:?}");

        // 0.5 % per-side inset shrinks width and height by 1 % while preserving center & angle.
        let fit_in = fit_zoomed_frame(
            &im,
            &ZoomFitOptions {
                polarity: Polarity::Positive,
                inset_pct: 0.5,
                max_angle_deg: 10.0,
            },
        )
        .expect("should fit with inset");
        assert!((fit_in.angle_deg - fit0.angle_deg).abs() < 1e-4);
        assert!(
            (fit_in.w - fit0.w * 0.99).abs() < 0.5,
            "{fit_in:?} vs {fit0:?}"
        );
        assert!(
            (fit_in.h - fit0.h * 0.99).abs() < 0.5,
            "{fit_in:?} vs {fit0:?}"
        );
    }

    #[test]
    fn fit_zoomed_frame_returns_none_on_uniform_image() {
        let im = Image16::from_vec(200, 200, 3, vec![20_000; 200 * 200 * 3]).unwrap();
        assert!(fit_zoomed_frame(&im, &ZoomFitOptions::default()).is_none());
    }

    #[test]
    fn fit_zoomed_frame_stays_inside_crop_when_top_right_is_cut_off() {
        // Frame shifted up-right so the zoomed prescan cuts off its top and right edges.
        let im = synth_zoomed_frame(
            (600, 440),
            (370.0, 175.0),
            (540.0, 390.0),
            2.5,
            Polarity::Negative,
        );
        let fit = fit_zoomed_frame(
            &im,
            &ZoomFitOptions {
                polarity: Polarity::Negative,
                inset_pct: 0.5,
                max_angle_deg: 10.0,
            },
        )
        .expect("should fit partially clipped frame");
        assert!((fit.angle_deg - 2.5).abs() < 0.6, "{fit:?}");
        // Every rotated corner must stay inside the zoomed crop `[0, 600] × [0, 440]`.
        let (sin_a, cos_a) = fit.angle_deg.to_radians().sin_cos();
        let (hx, hy) = (0.5 * fit.w, 0.5 * fit.h);
        for (sx, sy) in [(-1.0, -1.0), (1.0, -1.0), (-1.0, 1.0), (1.0, 1.0)] {
            let x = fit.cx + sx * hx * cos_a - sy * hy * sin_a;
            let y = fit.cy + sx * hx * sin_a + sy * hy * cos_a;
            assert!(
                (-2.0..=602.0).contains(&x) && (-2.0..=442.0).contains(&y),
                "corner ({x:.1}, {y:.1}) outside crop: {fit:?}"
            );
        }
    }
}
