//! Film base from the bare film around a frame (negative spec §5.4b, our addition).
//!
//! The search runs on the raw, uninverted prescan: a band outside the frame's rectangle is
//! tiled with small squares, squares that are open light, uneven, or denser than the
//! frame's own clearest level are rejected, and the clearest agreeing squares give the
//! base. All thresholds are our choices [I], to be tuned on real scans (negative spec Q10).

use crate::Image16;

/// The band starts this far **inside** the frame edge (mm, negative = inside). Frames
/// from Find Frames touch their neighbours, so the gap between two frames lies inside the
/// frame rectangles' edges; a frame drawn inside the picture reads only picture there,
/// which the density test rejects.
pub const BAND_START_MM: f64 = -2.0;
/// Width of the search band (mm), from [`BAND_START_MM`] outwards.
pub const BAND_WIDTH_MM: f64 = 6.0;
/// The search samples thin strips along the frame edge: this long (mm) along the edge…
pub const STRIP_LEN_MM: f64 = 2.0;
/// …and this thick across it (mm, at least [`MIN_PATCH_PX`] pixels), so a strip fits in
/// the narrow gaps between 35 mm frames (about 0.5 mm on the GT-X980's holder prescan).
pub const STRIP_THICK_MM: f64 = 0.3;
/// Side of the square Pick film base averages (mm, at least [`MIN_PATCH_PX`] pixels).
pub const PICK_MM: f64 = 1.0;
/// Smallest sampling square in pixels.
pub const MIN_PATCH_PX: usize = 3;
/// A square is open light (no film) when every channel reaches this fraction of `O_c`.
pub const OPEN_FRACTION: f64 = 0.95;
/// A square is uneven when any channel's std ÷ mean exceeds this (prescan noise on a
/// dense orange base's blue channel alone reaches 1–2 %).
pub const MAX_SPREAD: f64 = 0.05;
/// A square is picture or fog when any channel is below this fraction of the frame's
/// clearest level `W_c`.
pub const CLEAR_FRACTION: f64 = 0.97;
/// Squares (and sides) agree when every channel is within this relative difference.
pub const AGREE: f64 = 0.03;

/// A frame rectangle in prescan pixels, before its fine rotation about the centre
/// (`angle_deg` clockwise, frames spec §1).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FrameRect {
    pub x0: f64,
    pub y0: f64,
    pub x1: f64,
    pub y1: f64,
    pub angle_deg: f64,
}

impl FrameRect {
    fn centre(&self) -> (f64, f64) {
        ((self.x0 + self.x1) / 2.0, (self.y0 + self.y1) / 2.0)
    }

    /// Frame-local coordinates (offset from the centre, unrotated) → image pixels.
    fn image_point(&self, u: f64, v: f64) -> (f64, f64) {
        let (cx, cy) = self.centre();
        let (s, c) = self.angle_deg.to_radians().sin_cos();
        (cx + u * c - v * s, cy + u * s + v * c)
    }

    /// Distance from an image point to the rectangle (0 inside).
    fn distance(&self, x: f64, y: f64) -> f64 {
        let (cx, cy) = self.centre();
        let (s, c) = self.angle_deg.to_radians().sin_cos();
        let (dx, dy) = (x - cx, y - cy);
        let (u, v) = (dx * c + dy * s, -dx * s + dy * c);
        let (hw, hh) = ((self.x1 - self.x0) / 2.0, (self.y1 - self.y0) / 2.0);
        let ex = (u.abs() - hw).max(0.0);
        let ey = (v.abs() - hh).max(0.0);
        (ex * ex + ey * ey).sqrt()
    }
}

/// Mean and relative spread of one square, per channel (raw value ÷ 65535).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Patch {
    pub mean: [f64; 3],
    pub spread: [f64; 3],
}

/// Why a square is or is not bare film (negative spec §5.4b step 5).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    BareFilm,
    NoFilm,
    Uneven,
    Denser,
}

impl Verdict {
    /// A short label (fits one line of the Loupe's readings).
    pub fn label(self) -> &'static str {
        match self {
            Verdict::BareFilm => "Bare film",
            Verdict::NoFilm => "No film",
            Verdict::Uneven => "Uneven",
            Verdict::Denser => "Picture or fog",
        }
    }

    /// What the label means.
    pub fn detail(self) -> &'static str {
        match self {
            Verdict::BareFilm => "Flat, and at least as clear as the frame's clearest area.",
            Verdict::NoFilm => "As bright as open light: a gap, a sprocket hole or bare glass.",
            Verdict::Uneven => "Not flat: edge print, dust, a scratch or a film or frame edge.",
            Verdict::Denser => {
                "Denser than the clearest area in the frame: picture, or fogged film."
            }
        }
    }
}

/// Result state of the automatic search (negative spec §5.4b step 8).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    /// Two or more sides agree.
    Found { sides: u8 },
    /// Only one side had bare film.
    OneSide,
    /// Nothing usable; the in-frame clear end stays.
    NotFound,
}

/// The automatic search's result.
#[derive(Debug, Clone, PartialEq)]
pub struct Search {
    pub state: State,
    /// The base, raw value ÷ 65535 per channel; `None` when not found.
    pub base: Option<[f64; 3]>,
    /// Centre (image pixels) of the kept strip nearest the frame among those close to the
    /// result.
    pub at: Option<(f64, f64)>,
    /// Every strip the result was taken from, `[x0, y0, x1, y1]` in image pixels, for Show.
    pub used: Vec<[f64; 4]>,
}

fn channel(img: &Image16, x: usize, y: usize, c: usize) -> f64 {
    let ch = usize::from(img.channels());
    f64::from(img.row(y as u32)[x * ch + c.min(ch - 1)]) / 65535.0
}

/// Mean and spread of the `size`-pixel square centred on `(x, y)`, clipped to the image.
/// `None` when the clipped square is smaller than [`MIN_PATCH_PX`] on a side.
pub fn sample(img: &Image16, x: f64, y: f64, size: usize) -> Option<Patch> {
    sample_rect(img, x, y, size, size)
}

/// The pixel size of a sampling length in mm at `px_per_mm`, at least [`MIN_PATCH_PX`].
pub fn px(mm: f64, px_per_mm: f64) -> usize {
    ((mm * px_per_mm).round() as usize).max(MIN_PATCH_PX)
}

/// Mean and spread of the `sw × sh` pixel rectangle centred on `(x, y)`, clipped to the
/// image. `None` when the clipped rectangle is smaller than [`MIN_PATCH_PX`] on a side.
pub fn sample_rect(img: &Image16, x: f64, y: f64, sw: usize, sh: usize) -> Option<Patch> {
    let (w, h) = (img.width() as i64, img.height() as i64);
    let x0 = ((x - sw as f64 / 2.0).round() as i64).max(0);
    let y0 = ((y - sh as f64 / 2.0).round() as i64).max(0);
    let x1 = ((x - sw as f64 / 2.0).round() as i64 + sw as i64).min(w);
    let y1 = ((y - sh as f64 / 2.0).round() as i64 + sh as i64).min(h);
    if x1 - x0 < MIN_PATCH_PX as i64 || y1 - y0 < MIN_PATCH_PX as i64 {
        return None;
    }
    let n = ((x1 - x0) * (y1 - y0)) as f64;
    let mut sum = [0.0; 3];
    let mut sq = [0.0; 3];
    for yy in y0..y1 {
        for xx in x0..x1 {
            for c in 0..3 {
                let v = channel(img, xx as usize, yy as usize, c);
                sum[c] += v;
                sq[c] += v * v;
            }
        }
    }
    let mean = sum.map(|s| s / n);
    let spread = [0, 1, 2].map(|c| {
        let var = (sq[c] / n - mean[c] * mean[c]).max(0.0);
        if mean[c] > 0.0 {
            var.sqrt() / mean[c]
        } else {
            f64::INFINITY
        }
    });
    Some(Patch { mean, spread })
}

/// Open light `O_c`: the 99.9th percentile of each channel over the whole image
/// (negative spec §5.4b step 4), sampled on every 4th pixel.
pub fn open_light(img: &Image16) -> [f64; 3] {
    let (w, h) = (img.width() as usize, img.height() as usize);
    let mut out = [1.0; 3];
    for (c, o) in out.iter_mut().enumerate() {
        let mut v: Vec<u16> = Vec::with_capacity(w * h / 16 + 1);
        let ch = usize::from(img.channels());
        for y in (0..h).step_by(4) {
            let row = img.row(y as u32);
            for x in (0..w).step_by(4) {
                v.push(row[x * ch + c.min(ch - 1)]);
            }
        }
        if v.is_empty() {
            continue;
        }
        v.sort_unstable();
        let k = ((v.len() - 1) as f64 * 0.999) as usize;
        *o = (f64::from(v[k]) / 65535.0).max(1e-6);
    }
    out
}

/// Classify one square (negative spec §5.4b step 5). `clear_end` is the frame's own
/// clearest level `W_c` (§5.4); `None` skips the density test.
pub fn classify(p: &Patch, open: [f64; 3], clear_end: Option<[f64; 3]>) -> Verdict {
    if (0..3).all(|c| p.mean[c] >= OPEN_FRACTION * open[c]) {
        return Verdict::NoFilm;
    }
    if p.spread.iter().any(|&s| s > MAX_SPREAD) {
        return Verdict::Uneven;
    }
    if let Some(w) = clear_end
        && (0..3).any(|c| p.mean[c] < CLEAR_FRACTION * w[c])
    {
        return Verdict::Denser;
    }
    Verdict::BareFilm
}

/// An accepted square: its per-channel mean and its centre in image pixels.
type Square = ([f64; 3], (f64, f64), [f64; 4]);

fn agree(a: &[f64; 3], b: &[f64; 3]) -> bool {
    (0..3).all(|c| (a[c] - b[c]).abs() <= AGREE * a[c].max(b[c]).max(1e-6))
}

fn median3(v: &[[f64; 3]]) -> [f64; 3] {
    [0, 1, 2].map(|c| {
        let mut x: Vec<f64> = v.iter().map(|p| p[c]).collect();
        x.sort_by(f64::total_cmp);
        x[x.len() / 2]
    })
}

/// Search the bare film around `frame` in the raw prescan `img` (negative spec §5.4b).
/// `others` are the other frames (the search keeps to this frame's own half of any gap),
/// `px_per_mm` the prescan's resolution, `clear_end` the frame's in-frame clear end.
pub fn find(
    img: &Image16,
    frame: &FrameRect,
    others: &[FrameRect],
    px_per_mm: f64,
    clear_end: Option<[f64; 3]>,
) -> Search {
    let not_found = Search {
        state: State::NotFound,
        base: None,
        at: None,
        used: Vec::new(),
    };
    if img.width() == 0 || img.height() == 0 || px_per_mm <= 0.0 {
        return not_found;
    }
    let open = open_light(img);
    let len = px(STRIP_LEN_MM, px_per_mm);
    let thick = px(STRIP_THICK_MM, px_per_mm);
    // one-pixel steps across the band, so a strip fits wholly inside a narrow gap; half a
    // strip's length along the edge
    let step = 1.0;
    let along = (len as f64 / 2.0).max(1.0);
    let start = BAND_START_MM * px_per_mm + thick as f64 / 2.0;
    let end = (BAND_START_MM + BAND_WIDTH_MM) * px_per_mm - thick as f64 / 2.0;
    let (hw, hh) = ((frame.x1 - frame.x0) / 2.0, (frame.y1 - frame.y0) / 2.0);

    // accepted squares per side: (mean, centre)
    let mut sides: [Vec<Square>; 4] = Default::default();
    let mut d = start;
    while d <= end.max(start) {
        for (side, acc) in sides.iter_mut().enumerate() {
            // along the edge, from one corner to the other (plus the band's width at the
            // ends would reach round the corner; keep to the edge's own length)
            let half_len = if side % 2 == 0 { hw } else { hh };
            let mut t = -half_len + len as f64 / 2.0;
            while t <= half_len - len as f64 / 2.0 {
                let (u, v) = match side {
                    0 => (t, -hh - d), // top
                    1 => (hw + d, t),  // right
                    2 => (t, hh + d),  // bottom
                    _ => (-hw - d, t), // left
                };
                let (x, y) = frame.image_point(u, v);
                t += along;
                let own = frame.distance(x, y);
                if others.iter().any(|o| o.distance(x, y) <= own) {
                    continue;
                }
                let (sw, sh) = if side % 2 == 0 {
                    (len, thick)
                } else {
                    (thick, len)
                };
                let Some(p) = sample_rect(img, x, y, sw, sh) else {
                    continue;
                };
                if classify(&p, open, clear_end) == Verdict::BareFilm {
                    let r = [
                        x - sw as f64 / 2.0,
                        y - sh as f64 / 2.0,
                        x + sw as f64 / 2.0,
                        y + sh as f64 / 2.0,
                    ];
                    acc.push((p.mean, (x, y), r));
                }
            }
        }
        d += step;
    }

    // clearest cluster over all sides
    let score = |m: &[f64; 3]| (0..3).map(|c| m[c] / open[c]).sum::<f64>();
    let Some(clearest) = sides
        .iter()
        .flatten()
        .map(|(m, _, _)| *m)
        .max_by(|a, b| score(a).total_cmp(&score(b)))
    else {
        return not_found;
    };
    for s in sides.iter_mut() {
        s.retain(|(m, _, _)| agree(m, &clearest));
    }
    let medians: Vec<(usize, [f64; 3])> = sides
        .iter()
        .enumerate()
        .filter(|(_, s)| !s.is_empty())
        .map(|(i, s)| {
            (
                i,
                median3(&s.iter().map(|(m, _, _)| *m).collect::<Vec<_>>()),
            )
        })
        .collect();
    // the side with the most squares leads; sides that disagree with it are dropped
    let Some(&(lead, lead_med)) = medians.iter().max_by_key(|(i, _)| sides[*i].len()) else {
        return not_found;
    };
    let kept: Vec<usize> = medians
        .iter()
        .filter(|(i, m)| *i == lead || agree(m, &lead_med))
        .map(|(i, _)| *i)
        .collect();
    let squares: Vec<Square> = kept
        .iter()
        .flat_map(|&i| sides[i].iter().copied())
        .collect();
    let base = median3(&squares.iter().map(|(m, _, _)| *m).collect::<Vec<_>>());
    // for Show: of the squares close to the result, the one nearest the frame, so it is
    // usually in view when the frame is zoomed in
    let close =
        |m: &[f64; 3]| (0..3).all(|c| (m[c] - base[c]).abs() <= AGREE / 3.0 * base[c].max(1e-6));
    let at = squares
        .iter()
        .filter(|(m, _, _)| close(m))
        .min_by(|a, b| {
            frame
                .distance(a.1.0, a.1.1)
                .total_cmp(&frame.distance(b.1.0, b.1.1))
        })
        .or_else(|| squares.first())
        .map(|(_, p, _)| *p);
    let used = squares.iter().map(|(_, _, r)| *r).collect();
    let state = match kept.len() {
        0 => return not_found,
        1 if medians.len() > 1 => {
            // other sides had film that disagreed: no majority
            return not_found;
        }
        1 => State::OneSide,
        n => State::Found { sides: n as u8 },
    };
    Search {
        state,
        base: Some(base),
        at,
        used,
    }
}

/// Pick film base searches this far around the click (mm).
pub const PICK_RADIUS_MM: f64 = 2.0;

/// The result of a pick around a point (negative spec §5.4b, Pick).
#[derive(Debug, Clone, PartialEq)]
pub struct PickArea {
    /// The base: the median of the agreeing bare-film strips, or the plain mean of the
    /// [`PICK_MM`] square when no strip qualified (see `strips`).
    pub base: [f64; 3],
    /// How many strips the median was taken from; 0 means the square's mean was used.
    pub strips: usize,
    /// The strips used (or the square), `[x0, y0, x1, y1]` in image pixels.
    pub used: Vec<[f64; 4]>,
    /// The square's verdict, shown when no strip qualified.
    pub square: Verdict,
    /// The square's spread, for the Loupe's flatness reading.
    pub spread: [f64; 3],
}

/// Pick the film base around `(x, y)` the way the automatic search reads it: thin strips
/// (both orientations) whose centres lie within [`PICK_RADIUS_MM`] of the point are
/// sampled, those that are bare film are kept, the clearest agreeing ones give the median.
/// With no bare-film strip, the plain mean of the [`PICK_MM`] square is used (negative
/// spec §5.4b).
pub fn pick_area(
    img: &Image16,
    x: f64,
    y: f64,
    px_per_mm: f64,
    open: [f64; 3],
    clear_end: Option<[f64; 3]>,
) -> Option<PickArea> {
    if !px_per_mm.is_finite() || px_per_mm <= 0.0 || !x.is_finite() || !y.is_finite() {
        return None;
    }
    let size = px(PICK_MM, px_per_mm);
    let sq = sample(img, x, y, size)?;
    let square = classify(&sq, open, clear_end);
    let len = px(STRIP_LEN_MM, px_per_mm);
    let thick = px(STRIP_THICK_MM, px_per_mm);
    let r = PICK_RADIUS_MM * px_per_mm;
    let mut found: Vec<([f64; 3], [f64; 4])> = Vec::new();
    for (sw, sh) in [(len, thick), (thick, len)] {
        // a quarter of a strip's length along it, one pixel across: dense, so a narrow gap
        // still yields a good number of strips
        let (stx, sty) = if sw > sh {
            ((len as f64 / 4.0).max(1.0), 1.0)
        } else {
            (1.0, (len as f64 / 4.0).max(1.0))
        };
        let mut cy = y - r;
        while cy <= y + r {
            let mut cx = x - r;
            while cx <= x + r {
                if (cx - x).hypot(cy - y) <= r
                    && let Some(p) = sample_rect(img, cx, cy, sw, sh)
                    && classify(&p, open, clear_end) == Verdict::BareFilm
                {
                    let half = (sw as f64 / 2.0, sh as f64 / 2.0);
                    found.push((p.mean, [cx - half.0, cy - half.1, cx + half.0, cy + half.1]));
                }
                cx += stx;
            }
            cy += sty;
        }
    }
    let score = |m: &[f64; 3]| (0..3).map(|c| m[c] / open[c]).sum::<f64>();
    let clearest = found
        .iter()
        .map(|(m, _)| *m)
        .max_by(|a, b| score(a).total_cmp(&score(b)));
    if let Some(clearest) = clearest {
        found.retain(|(m, _)| agree(m, &clearest));
        let base = median3(&found.iter().map(|(m, _)| *m).collect::<Vec<_>>());
        return Some(PickArea {
            base,
            strips: found.len(),
            used: found.into_iter().map(|(_, r)| r).collect(),
            square,
            spread: sq.spread,
        });
    }
    let h = size as f64 / 2.0;
    Some(PickArea {
        base: sq.mean,
        strips: 0,
        used: vec![[x - h, y - h, x + h, y + h]],
        square,
        spread: sq.spread,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const ORANGE: [u16; 3] = [36_000, 16_000, 9_000];
    const OPEN: [u16; 3] = [60_000, 60_000, 60_000];

    /// A strip: open light everywhere, film from y 20..80, two frames (picture, denser than
    /// the base) at x 10..50 and 60..100, the base showing in the gaps.
    fn strip(base: [u16; 3]) -> Image16 {
        let (w, h) = (110u32, 100u32);
        let mut d = vec![0u16; (w * h * 3) as usize];
        for y in 0..h {
            for x in 0..w {
                let px = if !(20..80).contains(&y) {
                    OPEN
                } else if (10..50).contains(&x) || (60..100).contains(&x) {
                    base.map(|b| b / 2)
                } else {
                    base
                };
                let i = ((y * w + x) * 3) as usize;
                d[i..i + 3].copy_from_slice(&px);
            }
        }
        Image16::from_vec(w, h, 3, d).unwrap()
    }

    fn frame(x0: f64, x1: f64) -> FrameRect {
        FrameRect {
            x0,
            y0: 22.0,
            x1,
            y1: 78.0,
            angle_deg: 0.0,
        }
    }

    #[test]
    fn finds_the_orange_base_in_the_gaps() {
        let img = strip(ORANGE);
        let f = frame(10.0, 50.0);
        let r = find(
            &img,
            &f,
            &[frame(60.0, 100.0)],
            3.0,
            Some([0.27, 0.12, 0.07]),
        );
        let b = r.base.expect("found");
        for c in 0..3 {
            assert!(
                (b[c] - f64::from(ORANGE[c]) / 65535.0).abs() < 1e-3,
                "{b:?}"
            );
        }
        assert!(matches!(r.state, State::Found { .. } | State::OneSide));
    }

    #[test]
    fn a_clear_base_is_found_too() {
        // a near-clear base (weak or no mask): not mistaken for open light
        let clear = [50_000, 49_000, 47_000];
        let img = strip(clear);
        let r = find(&img, &frame(10.0, 50.0), &[frame(60.0, 100.0)], 3.0, None);
        let b = r.base.expect("found");
        assert!((b[2] - 47_000.0 / 65535.0).abs() < 1e-3, "{b:?}");
    }

    #[test]
    fn no_bare_film_anywhere_is_not_found() {
        // open light around a strip whose film is all uneven picture (a fine checkerboard):
        // nothing flat to read, so nothing is found
        let (w, h) = (110u32, 100u32);
        let mut d = vec![0u16; (w * h * 3) as usize];
        for y in 0..h {
            for x in 0..w {
                let px = if !(20..80).contains(&y) {
                    OPEN
                } else if (x + y) % 2 == 0 {
                    [30_000, 12_000, 7_000]
                } else {
                    [10_000, 4_000, 2_000]
                };
                let i = ((y * w + x) * 3) as usize;
                d[i..i + 3].copy_from_slice(&px);
            }
        }
        let img = Image16::from_vec(w, h, 3, d).unwrap();
        assert_eq!(
            find(&img, &frame(10.0, 50.0), &[], 3.0, None).state,
            State::NotFound
        );
    }

    /// Diagnostic on a real prescan (not run by default):
    /// `SCANNERCRAFT_BASE_BIN=<w,h header + raw RGB16 LE> SCANNERCRAFT_BASE_RECTS=<lines
    /// "x0 y0 x1 y1 angle" in 0..1> SCANNERCRAFT_BASE_DPI=160 cargo test -p imgproc
    /// base_real -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn base_real() {
        let (Ok(bin), Ok(rects)) = (
            std::env::var("SCANNERCRAFT_BASE_BIN"),
            std::env::var("SCANNERCRAFT_BASE_RECTS"),
        ) else {
            return;
        };
        let dpi: f64 = std::env::var("SCANNERCRAFT_BASE_DPI")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(160.0);
        let b = std::fs::read(bin).unwrap();
        let w = u32::from_le_bytes(b[0..4].try_into().unwrap());
        let h = u32::from_le_bytes(b[4..8].try_into().unwrap());
        let d: Vec<u16> = b[8..]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| u16::from_le_bytes(*c))
            .collect();
        let img = Image16::from_vec(w, h, 3, d).unwrap();
        let rs: Vec<FrameRect> = std::fs::read_to_string(rects)
            .unwrap()
            .lines()
            .map(|l| {
                let v: Vec<f64> = l.split_whitespace().map(|x| x.parse().unwrap()).collect();
                FrameRect {
                    x0: v[0] * f64::from(w),
                    y0: v[1] * f64::from(h),
                    x1: v[2] * f64::from(w),
                    y1: v[3] * f64::from(h),
                    angle_deg: v[4],
                }
            })
            .collect();
        // SCANNERCRAFT_BASE_PICK="x,y;x,y" (image pixels): the area pick at those points
        if let Ok(pts) = std::env::var("SCANNERCRAFT_BASE_PICK") {
            let open = open_light(&img);
            for pt in pts.split(';') {
                let v: Vec<f64> = pt.split(',').map(|x| x.trim().parse().unwrap()).collect();
                let p = pick_area(&img, v[0], v[1], dpi / 25.4, open, None).unwrap();
                println!(
                    "pick ({}, {}): {} strips, base {:?}, square {:?}",
                    v[0],
                    v[1],
                    p.strips,
                    p.base.map(|x| (x * 1000.0).round() / 10.0),
                    p.square
                );
            }
        }
        for (i, r) in rs.iter().enumerate() {
            let others: Vec<FrameRect> = rs
                .iter()
                .enumerate()
                .filter(|&(j, _)| j != i)
                .map(|(_, r)| *r)
                .collect();
            let (x0, y0) = (r.x0.max(0.0) as u32, r.y0.max(0.0) as u32);
            let crop = img.crop(x0, y0, (r.x1 - r.x0) as u32, (r.y1 - r.y0) as u32);
            let clear =
                crate::negative::auto_levels(&crop, 0.00016, crate::negative::DEFAULT_MARGIN)
                    .map(|l| l.white);
            let res = find(&img, r, &others, dpi / 25.4, clear);
            println!(
                "frame {i}: {:?} {:?}  clear {:?}",
                res.state,
                res.base.map(|b| b.map(|x| (x * 1000.0).round() / 10.0)),
                clear.map(|b| b.map(|x| (x * 1000.0).round() / 10.0))
            );
            if std::env::var("SCANNERCRAFT_BASE_FRAME")
                .ok()
                .and_then(|v| v.parse::<usize>().ok())
                == Some(i)
            {
                // every square along the bottom edge's band, with its verdict
                let open = open_light(&img);
                let size = px(PICK_MM, dpi / 25.4);
                let cx = (r.x0 + r.x1) / 2.0;
                let mut y = r.y1 - 2.0 * dpi / 25.4;
                while y < r.y1 + 4.0 * dpi / 25.4 {
                    if let Some(p) = sample(&img, cx, y, size) {
                        println!(
                            "   y {y:.1}: {:?} mean {:?} spread {:?}",
                            classify(&p, open, clear),
                            p.mean.map(|x| (x * 1000.0).round() / 10.0),
                            p.spread.map(|x| (x * 1000.0).round() / 10.0)
                        );
                    }
                    y += 1.0;
                }
            }
        }
    }

    #[test]
    fn pick_finds_the_base_in_a_narrow_gap() {
        // a 3-pixel gap between two frames: the 1 mm square (6 px at 6 px/mm) takes in
        // picture, the strips fit in the gap
        let (w, h) = (60u32, 60u32);
        let mut d = vec![0u16; (w * h * 3) as usize];
        for y in 0..h {
            for x in 0..w {
                let px = if (29..32).contains(&x) {
                    ORANGE
                } else {
                    ORANGE.map(|b| b / 2)
                };
                let i = ((y * w + x) * 3) as usize;
                d[i..i + 3].copy_from_slice(&px);
            }
        }
        let img = Image16::from_vec(w, h, 3, d).unwrap();
        let p = pick_area(&img, 30.0, 30.0, 6.0, [0.9; 3], None).unwrap();
        assert!(p.strips > 0, "{p:?}");
        assert_eq!(p.square, Verdict::Uneven);
        assert!((p.base[2] - 9_000.0 / 65535.0).abs() < 1e-3, "{:?}", p.base);
    }

    #[test]
    fn denser_than_the_frame_is_rejected() {
        let p = Patch {
            mean: [0.2, 0.1, 0.05],
            spread: [0.0; 3],
        };
        let v = classify(&p, [0.9; 3], Some([0.3, 0.12, 0.07]));
        assert_eq!(v, Verdict::Denser);
        let open = Patch {
            mean: [0.9; 3],
            spread: [0.0; 3],
        };
        assert_eq!(classify(&open, [0.9; 3], None), Verdict::NoFilm);
        let uneven = Patch {
            mean: [0.5; 3],
            spread: [0.1, 0.0, 0.0],
        };
        assert_eq!(classify(&uneven, [0.9; 3], None), Verdict::Uneven);
    }

    #[test]
    fn the_gap_is_split_between_neighbours() {
        // a different film in the right frame's half of the gap: the left frame keeps the
        // orange of its own half
        let mut img = strip(ORANGE);
        let w = img.width() as usize;
        for y in 20..80 {
            for x in 55..60 {
                let i = (y * w + x) * 3;
                img.data_mut()[i..i + 3].copy_from_slice(&[48_000, 47_000, 46_000]);
            }
        }
        let r = find(&img, &frame(10.0, 50.0), &[frame(60.0, 100.0)], 3.0, None);
        let b = r.base.expect("found");
        assert!((b[2] - 9_000.0 / 65535.0).abs() < 1e-3, "{b:?}");
    }
}
