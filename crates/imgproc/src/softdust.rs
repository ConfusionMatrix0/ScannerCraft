//! Software dust and scratch removal without infrared, for B&W silver film, slides and
//! prints, where infrared dust removal cannot separate dust from the picture.
//!
//! Implements our method, `research/software-dust-removal.md` §4d ("soft-dust spec"),
//! prototyped in `tools/dust_proto.py` (§4c). §1–4 of that spec record the reference software's
//! detector, which this module no longer follows.
//!
//! - Detection (§4d steps 1–7) on `log2` luminance of the raw scan when the pipeline has
//!   it (dust blocks light, so it is dark there), else of the image: a grey closing or
//!   opening top-hat scored against the local grain level, hysteresis components, and a
//!   decision per component on its context (busy or crowded surroundings, picture edges,
//!   thinness, local grain extremes).
//! - The dust brush (§4b, §4d step 8) limits what is kept.
//! - Repair (§4d step 9): each defect is replaced by the nearby patch whose surrounding
//!   ring matches best, shifted to the ring's level, so the fill carries real grain.
//!   Mark mode (step 10) paints the defects instead.
//!
//! All lengths are given at 1600 ppi and scale with `Settings::dpi`. [I] throughout: the
//! thresholds were tuned on two Kentmere 400 frames (spec §4c).

use std::collections::VecDeque;

use rayon::prelude::*;

use crate::Image16;
use crate::brush::BrushMask;

/// Which defects to look for, as they appear in the finished picture (spec §4d step 2).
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

/// Settings (spec §4d).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Settings {
    /// Sensitivity `1..=20`: seed threshold `T_hi = 14 × 2^((10 − detection) / 5)`.
    pub detection: u8,
    /// Largest defect width, `1..=10`: the large window is `7 × defect_size` px.
    pub defect_size: u8,
    /// How far a repair reaches past the defect, `0..=10` px.
    pub extension: u8,
    pub polarity: Polarity,
    pub mode: Mode,
    /// Resolution of the image, for scaling every length (they are given at 1600 ppi).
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

/// Run on the image alone (detection on the image itself).
pub fn remove(img: &Image16, set: &Settings) -> Cleaned {
    remove_with(img, None, false, set, None)
}

/// Run on the image alone, keeping detections only where the dust brush allows them.
pub fn remove_with_brush(img: &Image16, set: &Settings, brush: Option<&BrushMask>) -> Cleaned {
    remove_with(img, None, false, set, brush)
}

/// Run with the raw scan of the same frame for detection (spec §4d inputs). `negative`
/// is true when the tone input inverted a negative to make `img`. A raw scan of another
/// size is ignored.
pub fn remove_with(
    img: &Image16,
    raw: Option<&Image16>,
    negative: bool,
    set: &Settings,
    brush: Option<&BrushMask>,
) -> Cleaned {
    let (w, h) = (img.width() as usize, img.height() as usize);
    let ch = img.channels() as usize;
    let raw = raw.filter(|r| r.width() == img.width() && r.height() == img.height());
    if w == 0 || h == 0 {
        return Cleaned {
            image: img.clone(),
            mask: Vec::new(),
            defects: 0,
        };
    }
    let sc = Scale::new(set.dpi);

    // step 1: L = log2(Y + 1), lightly smoothed
    let src = raw.unwrap_or(img);
    let l = log_luma(src);
    let ls = box_mean(&l, w, h, 3);

    // step 2: which features, in the detection domain
    let (dark, bright) = match (set.polarity, raw.is_some(), negative) {
        (Polarity::Both, _, _) => (true, true),
        (Polarity::Auto, true, _) => (true, false),
        (Polarity::Auto, false, neg) => (!neg, neg),
        (Polarity::Bright, true, neg) => (neg, !neg),
        (Polarity::Dark, true, neg) => (!neg, neg),
        (Polarity::Bright, false, _) => (false, true),
        (Polarity::Dark, false, _) => (true, false),
    };

    // step 3: grain level
    let sigma = grain_sigma(&ls, w, h, sc.len_min(32.0, 8));

    // step 4: contrast score
    let small = sc.odd(7.0);
    let large = sc
        .odd(7.0 * f32::from(set.defect_size.clamp(1, 10)))
        .max(small);
    let mut th = vec![0f32; w * h];
    for k in [small, large] {
        if dark {
            let c = closing(&ls, w, h, k);
            th.par_iter_mut()
                .zip(&c)
                .zip(&ls)
                .for_each(|((t, &c), &v)| *t = t.max(c - v));
        }
        if bright {
            let o = opening(&ls, w, h, k);
            th.par_iter_mut()
                .zip(&o)
                .zip(&ls)
                .for_each(|((t, &o), &v)| *t = t.max(v - o));
        }
    }
    let edge = sc.len(24.0);
    let mut z: Vec<f32> = th.iter().zip(&sigma).map(|(&t, &s)| t / s).collect();
    for y in 0..h {
        for x in 0..w {
            if x < edge || y < edge || x + edge >= w || y + edge >= h {
                z[y * w + x] = 0.0;
            }
        }
    }

    // step 5: components
    let t_hi = 14.0 * 2f32.powf((10.0 - f32::from(set.detection.clamp(1, 20))) / 5.0);
    let t_lo = t_hi * 6.0 / 14.0;
    let comps = components(&z, w, h, t_hi, t_lo);

    // step 6: features
    let tail = local_tail(&z, w, h, sc.len_min(64.0, 16));
    let centres: Vec<(f32, f32)> = comps.iter().map(|c| centre(c, w)).collect();
    let crowd_r2 = (120.0 * sc.s).powi(2);
    let mut defect = vec![false; w * h];
    for (i, comp) in comps.iter().enumerate() {
        let mut f = features(comp, &z, &ls, w, h, &sc);
        f.tail = median(comp.iter().map(|&p| tail[p]).collect());
        let (cx, cy) = centres[i];
        f.crowd = centres
            .iter()
            .filter(|&&(x, y)| (x - cx).powi(2) + (y - cy).powi(2) < crowd_r2)
            .count()
            - 1;
        // step 7: decision
        if decide(&f, &sc, t_hi) {
            for &p in comp {
                defect[p] = true;
            }
        }
    }

    // step 8: the dust brush
    if let Some(allowed) = brush.and_then(|b| b.allowed(w, h)) {
        for (d, ok) in defect.iter_mut().zip(allowed) {
            *d &= ok;
        }
    }
    let defects = defect.iter().filter(|&&d| d).count();
    let mask: Vec<u8> = defect.iter().map(|&d| if d { 2 } else { 0 }).collect();

    let mut out = img.clone();
    if defects > 0 {
        match set.mode {
            // step 10
            Mode::Mark => {
                for (i, _) in defect.iter().enumerate().filter(|(_, d)| **d) {
                    let o = i * ch;
                    if ch == 1 {
                        out.data_mut()[o] = 65535;
                    } else {
                        out.data_mut()[o..o + 3].copy_from_slice(&[65535, 0, 16384]);
                    }
                }
            }
            // step 9
            Mode::Correct => {
                let kept: Vec<&Vec<usize>> = comps
                    .iter()
                    .filter(|c| c.iter().any(|&p| defect[p]))
                    .collect();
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

// --------------------------------------------------------------------------- scaling

/// Lengths are given at 1600 ppi (spec §4d).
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

/// Mean over a `k × k` square, edges replicated (separable running sums in `f64`).
fn box_mean(a: &[f32], w: usize, h: usize, k: usize) -> Vec<f32> {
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

fn transpose(a: &[f32], w: usize, h: usize) -> Vec<f32> {
    let mut out = vec![0f32; w * h];
    out.par_chunks_mut(h).enumerate().for_each(|(x, col)| {
        for (y, v) in col.iter_mut().enumerate() {
            *v = a[y * w + x];
        }
    });
    out
}

/// Running maximum or minimum over `k` samples, edges replicated (van Herk / Gil–Werman).
fn minmax_line(line: &[f32], k: usize, max: bool, out: &mut [f32]) {
    let n = line.len();
    let p = k / 2;
    let op = |a: f32, b: f32| if max { a.max(b) } else { a.min(b) };
    let padded: Vec<f32> = (0..n + 2 * p)
        .map(|i| line[(i as isize - p as isize).clamp(0, n as isize - 1) as usize])
        .collect();
    let m = padded.len();
    let mut g = padded.clone();
    let mut hh = padded.clone();
    for i in 1..m {
        if i % k != 0 {
            g[i] = op(g[i - 1], padded[i]);
        }
    }
    for i in (0..m - 1).rev() {
        if (i + 1) % k != 0 {
            hh[i] = op(hh[i + 1], padded[i]);
        }
    }
    for (i, o) in out.iter_mut().enumerate().take(n) {
        *o = op(hh[i], g[i + k - 1]);
    }
}

/// Square maximum (`max`) or minimum filter of side `k`.
fn square_filter(a: &[f32], w: usize, h: usize, k: usize, max: bool) -> Vec<f32> {
    let pass = |src: &[f32], w: usize| {
        let mut out = vec![0f32; src.len()];
        out.par_chunks_mut(w)
            .zip(src.par_chunks(w))
            .for_each(|(o, row)| minmax_line(row, k, max, o));
        out
    };
    let rows = pass(a, w);
    let t = transpose(&rows, w, h);
    let cols = pass(&t, h);
    transpose(&cols, h, w)
}

fn closing(a: &[f32], w: usize, h: usize, k: usize) -> Vec<f32> {
    square_filter(&square_filter(a, w, h, k, true), w, h, k, false)
}

fn opening(a: &[f32], w: usize, h: usize, k: usize) -> Vec<f32> {
    square_filter(&square_filter(a, w, h, k, false), w, h, k, true)
}

/// Per-tile statistic spread to the tile's pixels and smoothed with a box of tile + 1.
fn tile_map(
    a: &[f32],
    w: usize,
    h: usize,
    tile: usize,
    stat: impl Fn(&mut Vec<f32>) -> f32 + Sync,
    neighbour_max: bool,
) -> Vec<f32> {
    let (tw, th) = (w.div_ceil(tile), h.div_ceil(tile));
    let mut v: Vec<f32> = (0..tw * th)
        .into_par_iter()
        .map(|t| {
            let (tx, ty) = (t % tw, t / tw);
            let mut vals = Vec::with_capacity(tile * tile);
            for y in ty * tile..(ty + 1) * tile {
                for x in tx * tile..(tx + 1) * tile {
                    vals.push(a[y.min(h - 1) * w + x.min(w - 1)]);
                }
            }
            stat(&mut vals)
        })
        .collect();
    if neighbour_max {
        let src = v.clone();
        for ty in 0..th {
            for tx in 0..tw {
                let mut m = f32::MIN;
                for dy in -1i32..=1 {
                    for dx in -1i32..=1 {
                        let (x, y) = (
                            (tx as i32 + dx).clamp(0, tw as i32 - 1) as usize,
                            (ty as i32 + dy).clamp(0, th as i32 - 1) as usize,
                        );
                        m = m.max(src[y * tw + x]);
                    }
                }
                v[ty * tw + tx] = m;
            }
        }
    }
    let spread: Vec<f32> = (0..w * h)
        .map(|i| v[(i / w / tile) * tw + (i % w) / tile])
        .collect();
    box_mean(&spread, w, h, tile + 1)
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

/// Step 3: grain level σ.
fn grain_sigma(ls: &[f32], w: usize, h: usize, tile: usize) -> Vec<f32> {
    let b = box_mean(ls, w, h, 5);
    let hp: Vec<f32> = ls.iter().zip(&b).map(|(&v, &m)| (v - m).abs()).collect();
    tile_map(&hp, w, h, tile, |v| 1.4826 * quantile(v, 0.5), false)
        .into_iter()
        .map(|s| s.max(1e-4))
        .collect()
}

/// Step 6: the local 99.9th percentile of `z` (tail).
fn local_tail(z: &[f32], w: usize, h: usize, tile: usize) -> Vec<f32> {
    tile_map(z, w, h, tile, |v| quantile(v, 0.999), true)
}

// ------------------------------------------------------------------------ components

/// Step 5: 8-connected components of `z ≥ lo` that contain a pixel `z ≥ hi`, in raster
/// order of their first seed. Each is a list of pixel indices.
fn components(z: &[f32], w: usize, h: usize, hi: f32, lo: f32) -> Vec<Vec<usize>> {
    let mut seen = vec![false; w * h];
    let mut out = Vec::new();
    let mut q = VecDeque::new();
    for start in 0..w * h {
        if seen[start] || z[start] < hi {
            continue;
        }
        seen[start] = true;
        q.push_back(start);
        let mut comp = Vec::new();
        while let Some(p) = q.pop_front() {
            comp.push(p);
            let (x, y) = ((p % w) as isize, (p / w) as isize);
            for dy in -1..=1 {
                for dx in -1..=1 {
                    let (xx, yy) = (x + dx, y + dy);
                    if xx < 0 || yy < 0 || xx >= w as isize || yy >= h as isize {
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
        out.push(comp);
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
            for x in 0..w {
                let lo = x.saturating_sub(r);
                let hi = (x + r).min(w - 1);
                let row = &src[y * w..(y + 1) * w];
                out[y * w + x] = if grow {
                    row[lo..=hi].iter().any(|&v| v)
                } else {
                    // outside the box counts as empty, so edges erode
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

#[derive(Debug, Default)]
struct Features {
    area: usize,
    peak: f32,
    length: f32,
    survive: f32,
    busy: f32,
    ring99: f32,
    side: f32,
    tail: f32,
    crowd: usize,
}

/// Step 6 (all but tail and crowd).
fn features(comp: &[usize], z: &[f32], ls: &[f32], w: usize, h: usize, sc: &Scale) -> Features {
    let area = comp.len();
    let peak = comp.iter().map(|&p| z[p]).fold(f32::MIN, f32::max);
    // covariance of the coordinates
    let (cx, cy) = centre(comp, w);
    let (mut sxx, mut syy, mut sxy) = (0f32, 0f32, 0f32);
    for &p in comp {
        let (dx, dy) = ((p % w) as f32 - cx, (p / w) as f32 - cy);
        sxx += dx * dx;
        syy += dy * dy;
        sxy += dx * dy;
    }
    let n = (area.max(2) - 1) as f32;
    let (a, b, c) = (sxx / n, syy / n, sxy / n);
    let disc = (((a - b) / 2.0).powi(2) + c * c).sqrt();
    let l1 = (a + b) / 2.0 + disc;
    let length = 4.0 * l1.max(0.0).sqrt();
    // unit minor axis: the eigenvector of the smaller eigenvalue
    let l2 = (a + b) / 2.0 - disc;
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

    // survive: share left after a 7 x 7 erosion
    let er = sc.odd(7.0) / 2;
    let far = sc.len(16.0);
    let near = sc.len(4.0);
    let (x0, y0, x1, y1) = bbox(comp, w, h, far + er + 1);
    let (bw, bh) = (x1 - x0, y1 - y0);
    let mut m = vec![false; bw * bh];
    for &p in comp {
        m[(p / w - y0) * bw + (p % w - x0)] = true;
    }
    let eroded = morph(&m, bw, bh, er, false);
    let survive = eroded.iter().filter(|&&v| v).count() as f32 / area as f32;

    // ring 4..16 px around it
    let grown_near = morph(&m, bw, bh, near, true);
    let grown_far = morph(&m, bw, bh, far, true);
    let mut ring: Vec<f32> = Vec::new();
    for yy in 0..bh {
        for xx in 0..bw {
            let i = yy * bw + xx;
            if grown_far[i] && !grown_near[i] {
                ring.push(z[(y0 + yy) * w + x0 + xx]);
            }
        }
    }
    let busy = if ring.is_empty() {
        0.0
    } else {
        ring.iter().filter(|&&v| v >= 7.0).count() as f32 / ring.len() as f32
    };
    let ring99 = quantile(&mut ring, 0.99);

    // side: the tone step across it, 6 px out along the minor axis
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
    let side = median(steps).abs();

    Features {
        area,
        peak,
        length,
        survive,
        busy,
        ring99,
        side,
        ..Default::default()
    }
}

/// Step 7: keep this component as dust, a hair or a scratch?
fn decide(f: &Features, sc: &Scale, t_hi: f32) -> bool {
    let long = f.length >= 25.0 * sc.s;
    if (f.area as f32) < sc.area(5.0).max(1.0) {
        return false;
    }
    // a compact speck far stronger than any picture structure around it
    if !long && (f.area as f32) <= sc.area(300.0) && f.peak >= 25.0 && f.peak >= 2.0 * f.ring99 {
        return true;
    }
    if f.busy > 0.06 || f.crowd > 8 {
        return false;
    }
    if long {
        return f.side <= 0.2 && f.survive <= 0.12;
    }
    if f.peak < 1.3 * f.tail {
        return false;
    }
    f.peak >= t_hi
}

// --------------------------------------------------------------------------- repair

/// Step 9: patch-copy fill of the kept components, piece by piece.
fn repair(out: &mut Image16, defect: &[bool], comps: &[&Vec<usize>], extension: u8, sc: &Scale) {
    let (w, h) = (out.width() as usize, out.height() as usize);
    let ch = out.channels() as usize;
    let mut lum: Vec<f32> = out
        .data()
        .chunks(ch)
        .map(|p| p.iter().map(|&v| f32::from(v)).sum::<f32>() / ch as f32)
        .collect();
    let grow = (f32::from(extension.min(10)) * sc.s).round() as usize;
    let ring_r = sc.len(3.0);
    let split = 24.0 * sc.s;
    let piece = sc.len(20.0);
    let step = sc.len(2.0);
    let pad = grow + ring_r + 1;
    let r_min = sc.len(12.0);

    for comp in comps {
        let comp: Vec<usize> = comp.iter().copied().filter(|&p| defect[p]).collect();
        if comp.is_empty() {
            continue;
        }
        let (x0, y0, x1, y1) = bbox(&comp, w, h, 0);
        let vertical = y1 - y0 >= x1 - x0;
        let span = (y1 - y0).max(x1 - x0) as f32;
        let pieces: Vec<Vec<usize>> = if span <= split {
            vec![comp]
        } else {
            let start = if vertical { y0 } else { x0 };
            let end = if vertical { y1 } else { x1 };
            (start..end)
                .step_by(piece)
                .map(|s| {
                    comp.iter()
                        .copied()
                        .filter(|&p| {
                            let k = if vertical { p / w } else { p % w };
                            k >= s && k < s + piece
                        })
                        .collect::<Vec<_>>()
                })
                .filter(|v| !v.is_empty())
                .collect()
        };
        for pc in pieces {
            fill_piece(
                out, &mut lum, defect, &pc, w, h, ch, grow, ring_r, pad, step, r_min,
            );
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn fill_piece(
    out: &mut Image16,
    lum: &mut [f32],
    defect: &[bool],
    pc: &[usize],
    w: usize,
    h: usize,
    ch: usize,
    grow: usize,
    ring_r: usize,
    pad: usize,
    step: usize,
    r_min: usize,
) {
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
        return;
    }
    let both: Vec<(usize, usize)> = (0..bw * bh)
        .filter(|&i| around[i])
        .map(|i| (i % bw, i / bw))
        .collect();
    let tgt: Vec<f32> = ring
        .iter()
        .map(|&(x, y)| lum[(y0 + y) * w + x0 + x])
        .collect();
    let tmean = tgt.iter().sum::<f32>() / tgt.len() as f32;

    let r = (r_min as f32).max(1.5 * bw.max(bh) as f32).round() as isize;
    let mut best: Option<(f32, isize, isize)> = None;
    let mut dy = -r;
    while dy <= r {
        let mut dx = -r;
        while dx <= r {
            let skip = dy.unsigned_abs() < bh / 2 && dx.unsigned_abs() < bw / 2;
            let (sx, sy) = (x0 as isize + dx, y0 as isize + dy);
            let inside = sx >= 0 && sy >= 0 && sx as usize + bw <= w && sy as usize + bh <= h;
            if !skip && inside {
                let (sx, sy) = (sx as usize, sy as usize);
                let clean = both.iter().all(|&(x, y)| !defect[(sy + y) * w + sx + x]);
                if clean {
                    let src: Vec<f32> = ring
                        .iter()
                        .map(|&(x, y)| lum[(sy + y) * w + sx + x])
                        .collect();
                    let smean = src.iter().sum::<f32>() / src.len() as f32;
                    let cost = src
                        .iter()
                        .zip(&tgt)
                        .map(|(&s, &t)| {
                            let d = (s - smean) - (t - tmean);
                            d * d
                        })
                        .sum::<f32>()
                        / src.len() as f32;
                    if best.is_none_or(|b| cost < b.0) {
                        best = Some((cost, dx, dy));
                    }
                }
            }
            dx += step as isize;
        }
        dy += step as isize;
    }
    let Some((_, dx, dy)) = best else {
        return;
    };
    let (sx, sy) = ((x0 as isize + dx) as usize, (y0 as isize + dy) as usize);
    let data = out.data_mut();
    // per-channel ring means
    let mut shift = vec![0f32; ch];
    for (c, s) in shift.iter_mut().enumerate() {
        let (mut t_sum, mut s_sum) = (0f32, 0f32);
        for &(x, y) in &ring {
            t_sum += f32::from(data[((y0 + y) * w + x0 + x) * ch + c]);
            s_sum += f32::from(data[((sy + y) * w + sx + x) * ch + c]);
        }
        *s = (t_sum - s_sum) / ring.len() as f32;
    }
    for &(x, y) in &fill {
        let t = (y0 + y) * w + x0 + x;
        let s = (sy + y) * w + sx + x;
        let mut l = 0f32;
        for c in 0..ch {
            let v = (f32::from(data[s * ch + c]) + shift[c])
                .round()
                .clamp(0.0, 65535.0);
            data[t * ch + c] = v as u16;
            l += v;
        }
        lum[t] = l / ch as f32;
    }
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
            dpi: 800,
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
            "bright speck repaired"
        );
        assert_eq!(
            px(&bright, 101, 101),
            4_000,
            "dark speck left in Bright mode"
        );
        let both = remove(&im, &set(Polarity::Both, Mode::Correct));
        assert!(
            px(&both, 101, 101).abs_diff(30_000) < 1_500,
            "dark speck repaired"
        );
        // the fill is copied grain, not a flat patch
        let filled: Vec<u16> = (50..54).map(|x| px(&both, x, 51)).collect();
        assert!(filled.iter().any(|&v| v != filled[0]), "fill carries grain");
        // plain grain is not taken for dust: every defect pixel is near a speck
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
        // raw: a dark speck (dust blocks light); picture: its inversion, a bright speck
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
        assert!(c.defects >= 16, "speck found on the raw scan");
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
        assert!(
            left(&clean) < 30_000,
            "Clean here removes the painted speck"
        );
        assert_eq!(right(&clean), 60_000, "and leaves the other one");
        brush.mode = BrushMode::Ignore;
        let ignore = remove_with_brush(&im, &s, Some(&brush));
        assert_eq!(left(&ignore), 60_000, "Ignore here keeps the painted speck");
        assert!(right(&ignore) < 30_000, "and removes the other one");
    }

    #[test]
    fn a_thin_hair_is_found_and_a_broad_edge_is_not() {
        let mut im = grainy(240, 200, 30_000);
        // a thin bright diagonal hair, 2 px wide, 80 px long
        for i in 0..80u32 {
            for t in 0..2 {
                let (x, y) = (60 + i, 40 + i / 2 + t);
                let o = (x * 3) as usize;
                im.row_mut(y)[o..o + 3].fill(55_000);
            }
        }
        // a broad bright band (picture), 30 px wide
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
        assert!(!(130..160).any(|y| marked(120, y)), "band not marked");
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
    fn running_minmax_matches_brute_force() {
        let line: Vec<f32> = (0..23).map(|i| ((i * 7919) % 31) as f32).collect();
        for k in [3usize, 5, 7] {
            let mut out = vec![0f32; line.len()];
            minmax_line(&line, k, true, &mut out);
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
