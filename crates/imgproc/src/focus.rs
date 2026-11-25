//! Holder focus tuning: spot placement, sharpness score and the per-corner analysis
//! (spec `research/focus-tuning.md`). All of it is [I]: our own tool, not yet run on
//! hardware.

use crate::Image16;

/// Side of a spot in inches (focus tuning spec §4 step 5) [I].
pub const SPOT_SIDE_IN: f32 = 0.25;

/// Spread below which no position is clearly better (spec §5.2) [I].
pub const FLAT_SPREAD: f64 = 0.03;

/// A spot rectangle `[x0, y0, x1, y1]`, source-normalised.
pub type SpotRect = [f32; 4];

/// The five spots, in the order [`place_spots`] returns them.
pub const SPOT_COUNT: usize = 5;

fn ordered(r: [f32; 4]) -> [f32; 4] {
    [
        r[0].min(r[2]),
        r[1].min(r[3]),
        r[0].max(r[2]),
        r[1].max(r[3]),
    ]
}

/// Place the four corner spots and the centre spot (spec §4).
///
/// `frames` are source-normalised rectangles; `area_in` is the scan area `(width, height)`
/// in inches; `side_in` the spot side in inches. Returns the corner spots in source order
/// `(x0,y0)`, `(x1,y0)`, `(x0,y1)`, `(x1,y1)` of the frames' bounding box, then the centre
/// spot. `None` without frames or with an empty area.
pub fn place_spots(
    frames: &[[f32; 4]],
    area_in: (f32, f32),
    side_in: f32,
) -> Option<[SpotRect; SPOT_COUNT]> {
    let (aw, ah) = area_in;
    if frames.is_empty() || aw <= 0.0 || ah <= 0.0 {
        return None;
    }
    // work in inches
    let all: Vec<[f32; 4]> = frames
        .iter()
        .map(|&r| {
            let r = ordered(r);
            [r[0] * aw, r[1] * ah, r[2] * aw, r[3] * ah]
        })
        .collect();
    // frames too small to hold a spot well are left out while larger ones exist (§4 step 1)
    let big = |r: &&[f32; 4]| (r[2] - r[0]).min(r[3] - r[1]) >= 2.0 * side_in;
    let fr: Vec<[f32; 4]> = if all.iter().any(|r| big(&r)) {
        all.iter().filter(big).copied().collect()
    } else {
        all
    };
    let b = fr
        .iter()
        .fold([f32::MAX, f32::MAX, f32::MIN, f32::MIN], |a, r| {
            [
                a[0].min(r[0]),
                a[1].min(r[1]),
                a[2].max(r[2]),
                a[3].max(r[3]),
            ]
        });
    let h = side_in / 2.0;
    let min_inset = h + 1.0 / 25.4;
    let spot = |cx: f32, cy: f32| -> SpotRect {
        [
            ((cx - h) / aw).clamp(0.0, 1.0),
            ((cy - h) / ah).clamp(0.0, 1.0),
            ((cx + h) / aw).clamp(0.0, 1.0),
            ((cy + h) / ah).clamp(0.0, 1.0),
        ]
    };
    let dist = |a: (f32, f32), b: (f32, f32)| ((a.0 - b.0).powi(2) + (a.1 - b.1).powi(2)).sqrt();
    let mut out = [[0.0; 4]; SPOT_COUNT];
    // (use right?, use bottom?) per corner, in source order
    for (i, (right, bottom)) in [(false, false), (true, false), (false, true), (true, true)]
        .into_iter()
        .enumerate()
    {
        let corner_of = |r: &[f32; 4]| {
            (
                if right { r[2] } else { r[0] },
                if bottom { r[3] } else { r[1] },
            )
        };
        let c = corner_of(&b);
        let mut best = 0;
        for (j, r) in fr.iter().enumerate() {
            if dist(corner_of(r), c) < dist(corner_of(&fr[best]), c) {
                best = j;
            }
        }
        let r = fr[best];
        let (fx, fy) = corner_of(&r);
        let (w, hgt) = (r[2] - r[0], r[3] - r[1]);
        let dx = (0.25 * w).max(min_inset).min(w / 2.0);
        let dy = (0.25 * hgt).max(min_inset).min(hgt / 2.0);
        let cx = if right { fx - dx } else { fx + dx };
        let cy = if bottom { fy - dy } else { fy + dy };
        out[i] = spot(cx, cy);
    }
    let bc = ((b[0] + b[2]) / 2.0, (b[1] + b[3]) / 2.0);
    let centre_of = |r: &[f32; 4]| ((r[0] + r[2]) / 2.0, (r[1] + r[3]) / 2.0);
    let inside = fr
        .iter()
        .position(|r| (r[0]..=r[2]).contains(&bc.0) && (r[1]..=r[3]).contains(&bc.1));
    let ci = inside.unwrap_or_else(|| {
        let mut best = 0;
        for (j, r) in fr.iter().enumerate() {
            if dist(centre_of(r), bc) < dist(centre_of(&fr[best]), bc) {
                best = j;
            }
        }
        best
    });
    let (cx, cy) = centre_of(&fr[ci]);
    out[4] = spot(cx, cy);
    Some(out)
}

/// Sharpness score of one spot scan (spec §5.1): mean squared Sobel gradient of
/// `ln(max(green, 256))`, over pixels at least 2 from the edge. 64-bit float throughout.
pub fn sharpness(img: &Image16) -> f64 {
    let (w, h) = (img.width() as usize, img.height() as usize);
    if w < 5 || h < 5 {
        return 0.0;
    }
    let ch = img.channels() as usize;
    let g = if ch >= 3 { 1 } else { 0 };
    let l: Vec<f64> = img
        .data()
        .chunks_exact(ch)
        .map(|p| f64::from(p[g].max(256)).ln())
        .collect();
    let at = |x: usize, y: usize| l[y * w + x];
    let mut sum = 0.0;
    let mut n = 0usize;
    for y in 2..h - 2 {
        for x in 2..w - 2 {
            let gx = (at(x + 1, y - 1) + 2.0 * at(x + 1, y) + at(x + 1, y + 1))
                - (at(x - 1, y - 1) + 2.0 * at(x - 1, y) + at(x - 1, y + 1));
            let gy = (at(x - 1, y + 1) + 2.0 * at(x, y + 1) + at(x + 1, y + 1))
                - (at(x - 1, y - 1) + 2.0 * at(x, y - 1) + at(x + 1, y - 1));
            sum += gx * gx + gy * gy;
            n += 1;
        }
    }
    sum / n as f64
}

/// How clear a spot's best position is (spec §5.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    /// A peak inside the range.
    Clear,
    /// All positions within [`FLAT_SPREAD`] of each other.
    Flat,
    /// Best at position 1; focus may lie lower still.
    AtLowEnd,
    /// Best at position N; focus may lie higher still.
    AtHighEnd,
}

/// The analysis of one spot over all positions (spec §5.2).
#[derive(Debug, Clone, PartialEq)]
pub struct SpotResult {
    /// Index of the best position (0 = position 1).
    pub best: usize,
    /// Parabolic peak offset from `best`, in positions, `-0.5..=0.5`.
    pub offset: f64,
    pub verdict: Verdict,
    /// Score relative to the best, per position (`None` where not scanned).
    pub relative: Vec<Option<f64>>,
}

/// Analyse one spot's scores by position (`None` = not scanned). `None` if nothing usable.
pub fn analyse(scores: &[Option<f64>]) -> Option<SpotResult> {
    let max = scores.iter().flatten().copied().fold(f64::MIN, f64::max);
    let min = scores.iter().flatten().copied().fold(f64::MAX, f64::min);
    if max.is_nan() || max <= 0.0 {
        return None;
    }
    // lowest position on a tie
    let best = scores.iter().position(|s| *s == Some(max))?;
    let relative = scores.iter().map(|s| s.map(|v| v / max)).collect();
    let n = scores.len();
    let mut offset = 0.0;
    if best > 0
        && best + 1 < n
        && let (Some(a), Some(c)) = (scores[best - 1], scores[best + 1])
    {
        let den = a - 2.0 * max + c;
        if den < 0.0 {
            offset = ((a - c) / (2.0 * den)).clamp(-0.5, 0.5);
        }
    }
    let first = scores.iter().position(Option::is_some)?;
    let last = scores.iter().rposition(Option::is_some)?;
    let verdict = if (max - min) / max < FLAT_SPREAD {
        Verdict::Flat
    } else if best == first && first == 0 {
        Verdict::AtLowEnd
    } else if best == last && last + 1 == n {
        Verdict::AtHighEnd
    } else {
        Verdict::Clear
    };
    Some(SpotResult {
        best,
        offset,
        verdict,
        relative,
    })
}

/// Best common position for the corner spots (spec §5.3): the position with the highest
/// mean relative score (lowest on a tie). Positions any corner lacks are skipped.
pub fn common_best(corners: &[SpotResult]) -> Option<(usize, f64)> {
    let n = corners.first()?.relative.len();
    let mut best: Option<(usize, f64)> = None;
    for p in 0..n {
        let vals: Option<Vec<f64>> = corners.iter().map(|c| c.relative[p]).collect();
        let Some(v) = vals else { continue };
        let m = v.iter().sum::<f64>() / v.len() as f64;
        if best.is_none_or(|(_, b)| m > b) {
            best = Some((p, m));
        }
    }
    best
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A grain-like pattern blurred by a box of radius `r` (0 = sharp).
    fn patch(r: usize) -> Image16 {
        let (w, h) = (64u32, 64u32);
        let mut seed = 12345u32;
        let mut base = vec![0f64; (w * h) as usize];
        for v in &mut base {
            seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12345);
            *v = 8000.0 + f64::from((seed >> 16) % 20000);
        }
        let mut data = Vec::new();
        for y in 0..h as i64 {
            for x in 0..w as i64 {
                let (mut s, mut k) = (0.0, 0.0);
                for dy in -(r as i64)..=r as i64 {
                    for dx in -(r as i64)..=r as i64 {
                        let (xx, yy) = (
                            (x + dx).clamp(0, w as i64 - 1),
                            (y + dy).clamp(0, h as i64 - 1),
                        );
                        s += base[(yy * w as i64 + xx) as usize];
                        k += 1.0;
                    }
                }
                let v = (s / k) as u16;
                data.extend([v, v, v]);
            }
        }
        Image16::from_vec(w, h, 3, data).unwrap()
    }

    #[test]
    fn sharper_scores_higher_and_gain_does_not_matter() {
        let s0 = sharpness(&patch(0));
        let s1 = sharpness(&patch(1));
        let s2 = sharpness(&patch(2));
        assert!(s0 > s1 && s1 > s2, "{s0} {s1} {s2}");
        // doubling the exposure leaves the log-gradient score unchanged
        let p = patch(1);
        let doubled = Image16::from_vec(
            p.width(),
            p.height(),
            3,
            p.data().iter().map(|&v| v.saturating_mul(2)).collect(),
        )
        .unwrap();
        let sd = sharpness(&doubled);
        assert!((sd - s1).abs() / s1 < 1e-9, "{sd} {s1}");
        assert_eq!(sharpness(&Image16::new(4, 4, 3)), 0.0);
    }

    #[test]
    fn analysis_finds_peak_and_offset() {
        let r = analyse(&[Some(1.0), Some(2.0), Some(4.0), Some(3.5), Some(1.5)]).unwrap();
        assert_eq!(r.best, 2);
        assert_eq!(r.verdict, Verdict::Clear);
        assert!(r.offset > 0.0 && r.offset < 0.5, "{}", r.offset);
        assert_eq!(r.relative[2], Some(1.0));
        let low = analyse(&[Some(5.0), Some(4.0), Some(3.0)]).unwrap();
        assert_eq!(low.verdict, Verdict::AtLowEnd);
        let high = analyse(&[Some(3.0), Some(4.0), Some(5.0)]).unwrap();
        assert_eq!(high.verdict, Verdict::AtHighEnd);
        let flat = analyse(&[Some(100.0), Some(101.0), Some(99.5)]).unwrap();
        assert_eq!(flat.verdict, Verdict::Flat);
        // missing positions are skipped; a tie goes to the lower position
        let gap = analyse(&[None, Some(2.0), Some(2.0), None]).unwrap();
        assert_eq!(gap.best, 1);
        assert_eq!(gap.relative[0], None);
        assert!(analyse(&[None, None]).is_none());
    }

    #[test]
    fn common_position_balances_corners() {
        let a = analyse(&[Some(1.0), Some(3.0), Some(2.9), Some(1.0)]).unwrap();
        let b = analyse(&[Some(1.0), Some(2.0), Some(3.0), Some(1.0)]).unwrap();
        assert_eq!(common_best(&[a, b]).unwrap().0, 2);
    }

    #[test]
    fn spots_sit_inside_the_corner_frames() {
        // two 35 mm strips of three frames on a 6 × 9.5 in area
        let aw = 6.0;
        let ah = 9.5;
        let mut frames = Vec::new();
        for col in 0..2 {
            for row in 0..3 {
                let x0 = 1.0 + col as f32 * 2.0;
                let y0 = 1.0 + row as f32 * 1.5;
                frames.push([x0 / aw, y0 / ah, (x0 + 1.0) / aw, (y0 + 1.4) / ah]);
            }
        }
        let s = place_spots(&frames, (aw, ah), SPOT_SIDE_IN).unwrap();
        let inside = |sp: SpotRect, f: [f32; 4]| {
            sp[0] >= f[0] && sp[1] >= f[1] && sp[2] <= f[2] && sp[3] <= f[3]
        };
        assert!(inside(s[0], frames[0])); // top-left frame
        assert!(inside(s[1], frames[3])); // right column, top
        assert!(inside(s[2], frames[2])); // left column, bottom
        assert!(inside(s[3], frames[5]));
        // square in inches
        let w_in = (s[0][2] - s[0][0]) * aw;
        let h_in = (s[0][3] - s[0][1]) * ah;
        assert!((w_in - 0.25).abs() < 1e-4 && (h_in - 0.25).abs() < 1e-4);
        // the corner spot sits in the frame's top-left quarter
        assert!(s[0][2] * aw < 1.5 && s[0][3] * ah < 1.7);
        assert!(place_spots(&[], (aw, ah), 0.25).is_none());
        // a tiny hand-drawn frame is ignored while real frames exist
        let mut with_tiny = frames.clone();
        with_tiny.insert(0, [0.0, 0.0, 0.03, 0.02]);
        assert_eq!(place_spots(&with_tiny, (aw, ah), SPOT_SIDE_IN), Some(s));
    }
}
