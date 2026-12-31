//! Background work: a preview thread (newest request wins) and a task thread (loading,
//! prescan, scan/export). Results come back over a channel; the UI is woken with
//! `request_repaint`.
//!
//! The preview is composed in two parts (frames/prescan spec §2.5): the
//! prescan with only the tone input outside frames, and each frame's area processed with
//! that frame's own chain. Frames whose settings and area did not change are reused.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use eframe::egui;
use imgproc::Image16;
use imgproc::geometry::Rotation;
use pipeline::chain::Chain;
use rayon::prelude::*;

use crate::build::{self, Target};
use crate::scanner;
use crate::state::{
    Depth, FileType, Frame, FrameSettings, Holder, ImageType, Orientation, Origin, Output, Source,
    Tool, ZoomSource,
};

/// One frame's part of a preview: its area in preview pixels and its chain.
pub struct FrameJob {
    pub rect: (u32, u32, u32, u32),
    /// Oriented bounding box in preview source pixels when the frame is rotated (`angle != 0`).
    pub obb: Option<gpu::FrameObb>,
    pub chain: Chain,
}

pub struct PreviewJob {
    pub generation: u64,
    /// Normalised `[x0, y0, x1, y1]` in source coordinates covered by `raw`.
    pub area: [f32; 4],
    pub raw: Arc<Image16>,
    pub ir: Option<Arc<Image16>>,
    pub long: Option<Arc<Image16>>,
    /// What the preview shows outside frames (the tone input alone).
    pub base: Chain,
    pub frames: Vec<FrameJob>,
    /// Rot/Flip, applied to the composed image.
    pub rotation: Rotation,
}

pub enum Task {
    /// Open a file; camera RAW files are developed with the given white balance.
    Load(PathBuf, filein::WhiteBalanceMode),
    /// Prescan the whole scan area at `dpi`; `settings` + `film_db` apply the active
    /// filters live as strips arrive.
    Prescan {
        holder: Holder,
        dpi: u32,
        settings: Box<FrameSettings>,
        film_db: Arc<imgproc::negative::db::FilmProfileDb>,
        slide_db: Arc<imgproc::slidefilm::SlideProfileDb>,
        orientation: Orientation,
    },
    /// Zoom prescan of a single normalised region at `dpi` (frames/prescan spec §2.4).
    /// `backdrop` is the cropped overview image in display orientation so unscanned rows
    /// never blank to black (TC-01). `with_ir` runs an infrared pass for HQ infrared dust removal preview (TC-04).
    ZoomPrescan {
        holder: Holder,
        dpi: u32,
        /// Effective output resolution in ppi (for preview filter scaling).
        output_ppi: u32,
        rect: [f32; 4],
        settings: Box<FrameSettings>,
        film_db: Arc<imgproc::negative::db::FilmProfileDb>,
        slide_db: Arc<imgproc::slidefilm::SlideProfileDb>,
        orientation: Orientation,
        with_ir: bool,
        /// Also scan a long-exposure pass for the Exposure Merge preview.
        with_long: bool,
        backdrop: Option<egui::ColorImage>,
    },
    /// Infrared-only pass over an already-cached zoom region so "Scan Infrared Preview" does not
    /// repeat the RGB zoom prescan when a matching zoom cache is already on screen.
    ZoomIrOnly {
        holder: Holder,
        dpi: u32,
        rect: [f32; 4],
        target_size: (u32, u32),
    },
    /// Only the long-exposure pass for the cached zoom region (Exposure Merge preview).
    ZoomLongOnly {
        holder: Holder,
        dpi: u32,
        rect: [f32; 4],
        target_size: (u32, u32),
    },
    Export(Box<Export>),
    /// Holder focus tuning: one color pass per spot (focus tuning spec §6).
    FocusSpots {
        holder: Holder,
        dpi: u32,
        /// Source-normalised spot rectangles.
        rects: Vec<[f32; 4]>,
        /// The holder position being scanned (1 = lowest), for the status text.
        position: usize,
    },
}

/// Scan or batch scan: frames to produce from the current source.
pub struct Export {
    pub frames: Vec<(usize, Frame)>,
    pub full: Arc<Image16>,
    pub ir: Option<Arc<Image16>>,
    pub long: Option<Arc<Image16>>,
    pub dpi: u32,
    pub from_scanner: bool,
    /// The scanner or camera the opened file names (`Source::origin`).
    pub origin: Origin,
    pub holder: Holder,
    pub output: Output,
    pub orientation: Orientation,
    pub film_db: Arc<imgproc::negative::db::FilmProfileDb>,
    pub slide_db: Arc<imgproc::slidefilm::SlideProfileDb>,
}

/// What the Scanner Status panel shows (frames/prescan spec §2.5).
#[derive(Debug, Clone, Default)]
pub struct Status {
    /// "<ppi> PPI → <file>".
    pub title: String,
    /// (current, total) for scans.
    pub counter: Option<(usize, usize)>,
    pub fraction: f32,
    pub text: String,
}

pub enum Msg {
    Preview {
        generation: u64,
        area: [f32; 4],
        image: egui::ColorImage,
        /// `Some` only when the base (`before`) image changed since the previous preview.
        before: Option<egui::ColorImage>,
        processed: Arc<Image16>,
        /// Optional cached post-dust 16-bit full-area image `(key, img)` so subsequent
        /// Picture Settings / Histogram / Sharpening / Grain adjustments run on GPU.
        post_dust: Option<(String, Arc<Image16>)>,
    },
    Loaded(Box<Source>),
    ZoomLoaded(Box<ZoomSource>),
    ZoomIrLoaded(Arc<Image16>),
    /// A long-exposure pass for the cached zoom region (Exposure Merge preview).
    ZoomLongLoaded(Arc<Image16>),
    Status(Status),
    /// The pass in progress, for the status thumbnail and (during a prescan) the preview.
    Live {
        image: egui::ColorImage,
        main: bool,
        area: [f32; 4],
    },
    /// Export finished: summary and the files written.
    Saved(String, Vec<PathBuf>),
    /// The spot scans of one holder focus tuning position, in spot order.
    FocusSpots(Vec<Image16>),
    Cancelled,
    Error(String),
    /// Non-fatal preview pipeline error; must not reset scanner-task `busy` state.
    PreviewError(String),
}

pub struct Workers {
    pub preview_tx: Sender<PreviewJob>,
    pub task_tx: Sender<(Option<scanners::Device>, Task)>,
    pub rx: Receiver<Msg>,
    /// Set to stop the running prescan or scan at the next data block.
    pub cancel: Arc<AtomicBool>,
}

pub fn display_image(img: &Image16) -> egui::ColorImage {
    let (w, h) = (img.width() as usize, img.height() as usize);
    let pixels: Vec<egui::Color32> = if img.channels() == 3 {
        img.data()
            .par_chunks_exact(3)
            .map(|p| {
                egui::Color32::from_rgb((p[0] >> 8) as u8, (p[1] >> 8) as u8, (p[2] >> 8) as u8)
            })
            .collect()
    } else {
        img.data()
            .par_iter()
            .map(|&v| {
                let b = (v >> 8) as u8;
                egui::Color32::from_rgb(b, b, b)
            })
            .collect()
    };
    egui::ColorImage::new([w, h], pixels)
}

/// Downsample an **already processed** 16-bit sRGB (or grayscale) image to fit inside `side`
/// pixels without re-applying gamma (used for the finished Scanner Status thumbnail so it
/// matches the final filtered output).
pub fn display_image_scaled(img: &Image16, side: u32) -> egui::ColorImage {
    let (w, h) = (img.width(), img.height());
    let step = (w.max(h) as f32 / side.max(1) as f32).ceil().max(1.0) as u32;
    let (ow, oh) = ((w / step).max(1) as usize, (h / step).max(1) as usize);
    let ch = img.channels() as usize;
    let mut bytes = Vec::with_capacity(ow * oh * 3);
    for sy in 0..oh {
        let row = img.row(sy as u32 * step);
        for sx in 0..ow {
            let p = &row[sx * step as usize * ch..sx * step as usize * ch + ch];
            if ch >= 3 {
                bytes.push((p[0] >> 8) as u8);
                bytes.push((p[1] >> 8) as u8);
                bytes.push((p[2] >> 8) as u8);
            } else {
                let b = (p[0] >> 8) as u8;
                bytes.extend_from_slice(&[b, b, b]);
            }
        }
    }
    egui::ColorImage::from_rgb([ow, oh], &bytes)
}

/// Apply `Orientation` (quarter turns clockwise, then flips — matching `build::rotation`
/// and `Orientation::to_display`) to a packed RGB8 buffer.
pub(crate) fn orient_rgb(
    src: &[u8],
    w: usize,
    h: usize,
    o: Orientation,
) -> (Vec<u8>, usize, usize) {
    let turns = o.turns % 4;
    if turns == 0 && !o.flip_h && !o.flip_v {
        return (src.to_vec(), w, h);
    }
    let (dw, dh) = if turns % 2 == 1 { (h, w) } else { (w, h) };
    let mut dst = vec![0u8; dw * dh * 3];
    for sy in 0..h {
        for sx in 0..w {
            let (mut dx, mut dy) = match turns {
                1 => (h - 1 - sy, sx),
                2 => (w - 1 - sx, h - 1 - sy),
                3 => (sy, w - 1 - sx),
                _ => (sx, sy),
            };
            if o.flip_h {
                dx = dw - 1 - dx;
            }
            if o.flip_v {
                dy = dh - 1 - dy;
            }
            let si = (sy * w + sx) * 3;
            let di = (dy * dw + dx) * 3;
            dst[di..di + 3].copy_from_slice(&src[si..si + 3]);
        }
    }
    (dst, dw, dh)
}

/// Apply `Orientation` to an `egui::ColorImage` (used to keep the Scanner Status thumbnail
/// and cached overview consistent when Rot/Flip changes while idle; TC-02).
pub(crate) fn orient_color_image(img: &egui::ColorImage, o: Orientation) -> egui::ColorImage {
    let [w, h] = img.size;
    let rgb: Vec<u8> = img
        .pixels
        .iter()
        .flat_map(|c| [c.r(), c.g(), c.b()])
        .collect();
    let (out, dw, dh) = orient_rgb(&rgb, w, h, o);
    egui::ColorImage::from_rgb([dw, dh], &out)
}

/// A quick view of raw data arriving from the scanner, at most `side` pixels on the long
/// side, already oriented with `orientation` so the live preview and bottom-left status
/// thumbnail never scan upside-down/unflipped and suddenly flip when done.
pub fn live_view(
    img: &Image16,
    negative: bool,
    side: u32,
    orientation: Orientation,
) -> egui::ColorImage {
    live_view_over(img, img.height(), negative, side, orientation, None)
}

/// Like [`live_view`], but composites only the rows `0..scanned_rows` that have arrived
/// from the scanner onto an optional `backdrop` (the scaled overview crop in display
/// orientation). Unscanned rows — and early negative blocks before film-base density can
/// be estimated — keep the backdrop so zoom prescans never blank to black (TC-01).
pub fn live_view_over(
    img: &Image16,
    scanned_rows: u32,
    negative: bool,
    side: u32,
    orientation: Orientation,
    backdrop: Option<&egui::ColorImage>,
) -> egui::ColorImage {
    live_view_filtered(
        img,
        scanned_rows,
        negative,
        side,
        orientation,
        backdrop,
        None,
    )
}

/// Like [`live_view_over`], optionally running the active frame's full filter chain
/// (`settings` + `film_db`) on the downsampled scanned rows so filters apply live during
/// both full prescans and zoomed prescans.
#[allow(clippy::too_many_arguments)]
fn live_view_filtered(
    img: &Image16,
    scanned_rows: u32,
    negative: bool,
    side: u32,
    orientation: Orientation,
    backdrop: Option<&egui::ColorImage>,
    filter: Option<(
        &FrameSettings,
        &imgproc::negative::db::FilmProfileDb,
        &imgproc::slidefilm::SlideProfileDb,
    )>,
) -> egui::ColorImage {
    let (w, h) = (img.width(), img.height());
    let step = (w.max(h) as f32 / side as f32).ceil().max(1.0) as u32;
    let (ow, oh) = ((w / step).max(1), (h / step).max(1));
    let ch = img.channels() as usize;
    let turns = orientation.turns % 4;
    let (ow_u, oh_u) = (ow as usize, oh as usize);
    let (dw, dh) = if turns % 2 == 1 {
        (oh_u, ow_u)
    } else {
        (ow_u, oh_u)
    };
    let mut dst = vec![0u8; dw * dh * 3];
    // Pre-fill from the backdrop if present, scaled bilinearly in display orientation. The
    // backdrop is the overview's crop of this area, often only a few hundred pixels, so
    // nearest-neighbour scaling showed it as visible blocks until the rows arrived; bilinear
    // matches the smoothly filtered overview the canvas showed just before.
    if let Some(bg) = backdrop
        && bg.size[0] > 0
        && bg.size[1] > 0
    {
        let [bw, bh] = bg.size;
        // source coordinate of a destination pixel centre, and its two neighbours + weight
        let map = |d: usize, dn: usize, sn: usize| {
            let s = ((d as f32 + 0.5) * sn as f32 / dn as f32 - 0.5).clamp(0.0, (sn - 1) as f32);
            let i = s.floor() as usize;
            (i, (i + 1).min(sn - 1), s - i as f32)
        };
        let xs: Vec<_> = (0..dw).map(|dx| map(dx, dw, bw)).collect();
        for dy in 0..dh {
            let (y0, y1, fy) = map(dy, dh, bh);
            for (dx, &(x0, x1, fx)) in xs.iter().enumerate() {
                let p = |x: usize, y: usize| bg.pixels[y * bw + x].to_array();
                let (a, b, c, d) = (p(x0, y0), p(x1, y0), p(x0, y1), p(x1, y1));
                let di = (dy * dw + dx) * 3;
                for k in 0..3 {
                    let top = f32::from(a[k]) + (f32::from(b[k]) - f32::from(a[k])) * fx;
                    let bot = f32::from(c[k]) + (f32::from(d[k]) - f32::from(c[k])) * fx;
                    dst[di + k] = (top + (bot - top) * fy).round() as u8;
                }
            }
        }
    }
    let oh_scanned = scanned_rows.min(h).div_ceil(step).min(oh);
    if scanned_rows == 0 || oh_scanned == 0 {
        return egui::ColorImage::from_rgb([dw, dh], &dst);
    }

    // When a filter chain is provided, subsample the scanned rows into a small RGB16 image
    // and run the active frame's actual pipeline (selected film stock, monochrome/linear,
    // exposure, gradation, picture settings, CC, etc.) so live prescans match the preview.
    if let Some((settings, db, sdb)) = filter
        && ch == 3
    {
        let mut sub_data = Vec::with_capacity((ow * oh_scanned * 3) as usize);
        let mut lit = 0usize;
        for sy in 0..oh_scanned {
            let row = img.row(sy * step);
            for sx in 0..ow as usize {
                let p = &row[sx * step as usize * ch..sx * step as usize * ch + ch];
                if p[0] > 600 || p[1] > 600 || p[2] > 600 {
                    lit += 1;
                }
                sub_data.extend_from_slice(&p[..3]);
            }
        }
        if negative && settings.neg_levels.is_none() && lit < 16 && backdrop.is_some() {
            return egui::ColorImage::from_rgb([dw, dh], &dst);
        }
        if let Some(sub) = Image16::from_vec(ow, oh_scanned, 3, sub_data) {
            let mut s = settings.clone();
            if s.image_type == ImageType::Negative && s.neg_levels.is_none() && s.neg_auto {
                s.neg_levels = build::negative_levels(&sub, &s, db, s.neg_base.value);
            }
            let t = Target {
                dpi: 300,
                scale: 0.25,
                has_ir: false,
                has_long: false,
                detail_tools: false,
            };
            let chain = build::chain(&s, t, None, db, sdb);
            if let Ok((proc_sub, _)) = chain.run(&sub, None) {
                for sy in 0..oh_scanned as usize {
                    let row = proc_sub.row(sy as u32);
                    for sx in 0..ow_u {
                        let (mut dx, mut dy) = match turns {
                            1 => (oh_u - 1 - sy, sx),
                            2 => (ow_u - 1 - sx, oh_u - 1 - sy),
                            3 => (sy, ow_u - 1 - sx),
                            _ => (sx, sy),
                        };
                        if orientation.flip_h {
                            dx = dw - 1 - dx;
                        }
                        if orientation.flip_v {
                            dy = dh - 1 - dy;
                        }
                        let di = (dy * dw + dx) * 3;
                        if backdrop.is_some() && oh_scanned < oh && sy + 1 == oh_scanned as usize {
                            dst[di] = 56;
                            dst[di + 1] = 189;
                            dst[di + 2] = 248;
                        } else {
                            dst[di] = (row[sx * 3] >> 8) as u8;
                            dst[di + 1] = (row[sx * 3 + 1] >> 8) as u8;
                            dst[di + 2] = (row[sx * 3 + 2] >> 8) as u8;
                        }
                    }
                }
                return egui::ColorImage::from_rgb([dw, dh], &dst);
            }
        }
    }

    let mut top = [1f32; 3];
    let mut has_valid_top = !negative;
    if negative && scanned_rows > 0 {
        let mut v: [Vec<u16>; 3] = Default::default();
        let row_limit = scanned_rows.min(h);
        for y in (0..row_limit).step_by(step as usize * 2) {
            let row = img.row(y);
            for x in (0..w as usize).step_by(step as usize * 2) {
                let p = &row[x * ch..x * ch + ch];
                if p.iter().any(|&s| s > 600) && p.iter().all(|&s| s < 64000) {
                    for c in 0..3 {
                        v[c].push(p[c.min(ch - 1)]);
                    }
                }
            }
        }
        if v.iter().all(|vc| vc.len() >= 8) {
            has_valid_top = true;
            for c in 0..3 {
                let i = v[c].len() * 95 / 100;
                v[c].select_nth_unstable(i);
                top[c] = f32::from(v[c][i]).max(1.0);
            }
        }
    }
    if negative && !has_valid_top && backdrop.is_some() {
        return egui::ColorImage::from_rgb([dw, dh], &dst);
    }
    for sy in 0..oh_u {
        let src_y = sy as u32 * step;
        if src_y >= scanned_rows {
            continue;
        }
        let row = img.row(src_y);
        for sx in 0..ow_u {
            let p = &row[sx * step as usize * ch..sx * step as usize * ch + ch];
            if backdrop.is_some() && p.iter().all(|&s| s == 0) {
                continue;
            }
            let (mut dx, mut dy) = match turns {
                1 => (oh_u - 1 - sy, sx),
                2 => (ow_u - 1 - sx, oh_u - 1 - sy),
                3 => (sy, ow_u - 1 - sx),
                _ => (sx, sy),
            };
            if orientation.flip_h {
                dx = dw - 1 - dx;
            }
            if orientation.flip_v {
                dy = dh - 1 - dy;
            }
            let di = (dy * dw + dx) * 3;
            const NEG_T_MIN: f32 = 0.015;
            let neg_denom = -NEG_T_MIN.log10();
            for c in 0..3 {
                let s = f32::from(p[c.min(ch - 1)]);
                let out = if negative {
                    if p.iter().all(|&s| s == 0) {
                        0.0
                    } else {
                        let t_rel = (s / top[c]).clamp(NEG_T_MIN, 1.0);
                        (-t_rel.log10() / neg_denom).clamp(0.0, 1.0)
                    }
                } else {
                    (s / 65535.0).powf(1.0 / 2.2)
                };
                dst[di + c] = (out * 255.0) as u8;
            }
        }
    }
    egui::ColorImage::from_rgb([dw, dh], &dst)
}

fn paste(dst: &mut Image16, src: &Image16, x: u32, y: u32, obb: Option<gpu::FrameObb>) {
    let ch = dst.channels() as usize;
    let h = src.height().min(dst.height().saturating_sub(y));
    let w = src.width().min(dst.width().saturating_sub(x));
    match obb {
        None => {
            for r in 0..h {
                let s = &src.row(r)[..w as usize * ch];
                let d = dst.row_mut(y + r);
                d[x as usize * ch..x as usize * ch + w as usize * ch].copy_from_slice(s);
            }
        }
        Some(o) => {
            for r in 0..h {
                let sy = y + r;
                let s = src.row(r);
                let d = dst.row_mut(sy);
                for c in 0..w {
                    if o.contains(x + c, sy) {
                        let si = c as usize * ch;
                        let di = (x + c) as usize * ch;
                        d[di..di + ch].copy_from_slice(&s[si..si + ch]);
                    }
                }
            }
        }
    }
}

/// Cache key for the pre-CMS / post-dust stage (everything up to and including IR Dust
/// and Software Dust Correct). Downstream tone/color/sharpening/grain edits keep this key.
pub fn post_dust_key(
    raw: &Arc<Image16>,
    ir: Option<&Arc<Image16>>,
    long: Option<&Arc<Image16>>,
    rect: (u32, u32, u32, u32),
    chain: &Chain,
) -> String {
    let sd_corr = chain
        .soft_dust
        .filter(|sd| sd.mode == imgproc::softdust::Mode::Correct);
    format!(
        "{:x}|{:x}|{:x}|{rect:?}|{:?}|{:?}|{:?}|{:?}|{:?}|{:?}|{sd_corr:?}|{:?}",
        raw.id(),
        ir.map_or(0, |a| a.id()),
        long.map_or(0, |a| a.id()),
        chain.multi_exposure,
        chain.film_color,
        chain.tone_input,
        chain.dust,
        chain.dust_region,
        chain.dust_brush,
        chain.soft_dust_brush,
    )
}

/// Persistent preview-thread cache across consecutive preview jobs.
#[derive(Default)]
struct PreviewCache {
    /// Cached `(raw_ptr | base_chain | rotation)` -> `base_img`.
    base: Option<(String, Arc<Image16>)>,
    /// Cached processed frame parts, keyed by `(rect | chain)`.
    frames: HashMap<String, Arc<Image16>>,
    /// Cached unmarked processed frame parts for Software Dust Mark mode, keyed by
    /// `(raw_ptr | rect | chain_without_soft_dust)`, so dragging Detection / Defect size /
    /// Extension / brush skips inversion, CMS, automatics, and gradation completely.
    mark_bases: HashMap<String, Arc<Image16>>,
    /// Cached post-dust 16-bit full-area image for GPU handoff when IR Dust or Software
    /// Dust (Correct) is active.
    post_dust: Option<(String, Arc<Image16>)>,
}

type ComposeOut = (
    Arc<Image16>,
    egui::ColorImage,
    Option<egui::ColorImage>,
    Option<(String, Arc<Image16>)>,
);

/// Compose a preview (frames/prescan spec §2.5), returning
/// `(after_img, after_display, optional_new_before_display, optional_post_dust)` and
/// reusing unchanged base and frame images from `cache`.
fn compose(job: &PreviewJob, cache: &mut PreviewCache) -> Result<ComposeOut, String> {
    let raw_id = job.raw.id();
    let base_key = format!("{raw_id:x}|{:?}|{:?}", job.base, job.rotation);
    let (base_img, before_disp) = match &cache.base {
        Some((k, b)) if *k == base_key => (b.clone(), None),
        _ => {
            let b = Arc::new(job.base.run(&job.raw, None).map_err(|e| e.to_string())?.0);
            let disp = if job.rotation == Rotation::default() {
                display_image(&b)
            } else {
                display_image(&job.rotation.apply(&b))
            };
            cache.base = Some((base_key, b.clone()));
            (b, Some(disp))
        }
    };
    let mut used = HashMap::new();
    let mut used_mark_bases = HashMap::new();
    let mut out_post_dust: Option<(String, Arc<Image16>)> = None;
    let full_cover = job.frames.len() == 1
        && job.frames[0].rect == (0, 0, job.raw.width(), job.raw.height())
        && job.frames[0].obb.is_none();
    let mut single_part: Option<Arc<Image16>> = None;
    let mut img = if full_cover {
        None
    } else {
        Some((*base_img).clone())
    };
    for f in &job.frames {
        let (x, y, w, h) = f.rect;
        let key = format!("{raw_id:x}|{:?}|{:?}", f.rect, f.chain);
        let is_full_rect = (x, y, w, h) == (0, 0, job.raw.width(), job.raw.height());
        let needs_post_dust = job.frames.len() == 1
            && (f.chain.dust.is_some()
                || f.chain.multi_exposure.is_some()
                || f.chain
                    .film_color
                    .as_ref()
                    .is_some_and(|fc| fc.input_profile.is_some())
                || f.chain
                    .soft_dust
                    .is_some_and(|sd| sd.mode == imgproc::softdust::Mode::Correct))
            && f.chain.scale_to.is_none()
            && f.chain.final_size.is_none()
            && f.chain.rotation.is_none();
        let part = match cache.frames.get(&key) {
            Some(p) => p.clone(),
            None => {
                // Fast path for Software Dust Mark mode: cache the processed frame without
                // `soft_dust`, then paint only the updated Mark overlay on top.
                let mark_sd = f.chain.soft_dust.filter(|sd| {
                    sd.mode == imgproc::softdust::Mode::Mark
                        && f.chain.scale_to.is_none()
                        && f.chain.final_size.is_none()
                        && f.chain.rotation.is_none()
                });
                if let Some(sd) = mark_sd {
                    let mut unmarked_chain = f.chain.clone();
                    unmarked_chain.soft_dust = None;
                    unmarked_chain.soft_dust_brush = None;
                    let mb_key = format!("{raw_id:x}|{:?}|{unmarked_chain:?}", f.rect);
                    let raw_owned;
                    let raw_ref: &Image16 = if is_full_rect {
                        &job.raw
                    } else {
                        raw_owned = job.raw.crop(x, y, w, h);
                        &raw_owned
                    };
                    let base_part = match cache.mark_bases.get(&mb_key) {
                        Some(p) => p.clone(),
                        None => {
                            let ir = job.ir.as_deref().map(|i| {
                                if is_full_rect {
                                    i.clone()
                                } else {
                                    i.crop(x, y, w, h)
                                }
                            });
                            let long = job.long.as_deref().map(|i| {
                                if is_full_rect {
                                    i.clone()
                                } else {
                                    i.crop(x, y, w, h)
                                }
                            });
                            let (p, _) = unmarked_chain
                                .run_with_long(raw_ref, ir.as_ref(), long.as_ref())
                                .map_err(|e| e.to_string())?;
                            Arc::new(p)
                        }
                    };
                    used_mark_bases.insert(mb_key, base_part.clone());
                    let negative = matches!(
                        f.chain.tone_input,
                        pipeline::chain::ToneInput::Negative { .. }
                    );
                    let (mask, defects) = imgproc::softdust::mask_with(
                        &base_part,
                        Some(raw_ref),
                        negative,
                        &sd,
                        f.chain.soft_dust_brush.as_ref(),
                    );
                    if defects == 0 {
                        base_part
                    } else {
                        let mut marked = (*base_part).clone();
                        imgproc::softdust::paint_marks(&mut marked, &mask, sd.extension, sd.dpi);
                        Arc::new(marked)
                    }
                } else if needs_post_dust {
                    // Split into pre-CMS/post-dust + post-dust stages so we can hand off
                    // the cleaned 16-bit image to the GPU for real-time tone/sharpen edits.
                    let pd_key = post_dust_key(
                        &job.raw,
                        job.ir.as_ref(),
                        job.long.as_ref(),
                        f.rect,
                        &f.chain,
                    );
                    let cleaned_part: Arc<Image16> = match &cache.post_dust {
                        Some((k, full_pd)) if *k == pd_key => {
                            out_post_dust = Some((pd_key, full_pd.clone()));
                            if is_full_rect {
                                full_pd.clone()
                            } else {
                                Arc::new(full_pd.crop(x, y, w, h))
                            }
                        }
                        _ => {
                            let raw_owned;
                            let raw_ref: &Image16 = if is_full_rect {
                                &job.raw
                            } else {
                                raw_owned = job.raw.crop(x, y, w, h);
                                &raw_owned
                            };
                            let ir = job.ir.as_deref().map(|i| {
                                if is_full_rect {
                                    i.clone()
                                } else {
                                    i.crop(x, y, w, h)
                                }
                            });
                            let long = job.long.as_deref().map(|i| {
                                if is_full_rect {
                                    i.clone()
                                } else {
                                    i.crop(x, y, w, h)
                                }
                            });
                            let pre_chain = Chain {
                                multi_exposure: f.chain.multi_exposure.clone(),
                                film_color: f.chain.film_color.clone(),
                                tone_input: f.chain.tone_input.clone(),
                                dust: f.chain.dust.clone(),
                                dust_region: f.chain.dust_region,
                                dust_brush: f.chain.dust_brush.clone(),
                                soft_dust: f
                                    .chain
                                    .soft_dust
                                    .filter(|sd| sd.mode == imgproc::softdust::Mode::Correct),
                                soft_dust_brush: f.chain.soft_dust_brush.clone(),
                                ..Default::default()
                            };
                            let (c_part, _) = pre_chain
                                .run_with_long(raw_ref, ir.as_ref(), long.as_ref())
                                .map_err(|e| e.to_string())?;
                            let c_part = Arc::new(c_part);
                            let full_pd = if is_full_rect {
                                c_part.clone()
                            } else {
                                let mut full = (*base_img).clone();
                                paste(&mut full, &c_part, x, y, f.obb);
                                Arc::new(full)
                            };
                            cache.post_dust = Some((pd_key.clone(), full_pd.clone()));
                            out_post_dust = Some((pd_key, full_pd));
                            c_part
                        }
                    };
                    let post_chain = Chain {
                        tone_input: pipeline::chain::ToneInput::None,
                        cms_in: f.chain.cms_in.clone(),
                        color_to_gray: f.chain.color_to_gray.clone(),
                        gradation: f.chain.gradation.clone(),
                        auto_tone: f.chain.auto_tone.clone(),
                        gamma_correction: f.chain.gamma_correction,
                        basic: f.chain.basic,
                        shadows: f.chain.shadows.clone(),
                        saturation: f.chain.saturation.clone(),
                        selective: f.chain.selective.clone(),
                        selective_regions: f.chain.selective_regions.clone(),
                        sharpen: f.chain.sharpen.clone(),
                        grain: f.chain.grain.clone(),
                        clone_stamps: f.chain.clone_stamps.clone(),
                        cms_out: f.chain.cms_out.clone(),
                        ..Default::default()
                    };
                    let (p, _) = post_chain
                        .run(&cleaned_part, None)
                        .map_err(|e| e.to_string())?;
                    Arc::new(p)
                } else {
                    let raw_owned;
                    let raw_ref: &Image16 = if is_full_rect {
                        &job.raw
                    } else {
                        raw_owned = job.raw.crop(x, y, w, h);
                        &raw_owned
                    };
                    let ir = job.ir.as_deref().map(|i| {
                        if is_full_rect {
                            i.clone()
                        } else {
                            i.crop(x, y, w, h)
                        }
                    });
                    let long = job.long.as_deref().map(|i| {
                        if is_full_rect {
                            i.clone()
                        } else {
                            i.crop(x, y, w, h)
                        }
                    });
                    let (p, _) = f
                        .chain
                        .run_with_long(raw_ref, ir.as_ref(), long.as_ref())
                        .map_err(|e| e.to_string())?;
                    Arc::new(p)
                }
            }
        };
        if full_cover && f.obb.is_none() {
            single_part = Some(part.clone());
        } else if let Some(dst) = img.as_mut() {
            paste(dst, &part, x, y, f.obb);
        }
        used.insert(key, part);
    }
    cache.frames = used;
    cache.mark_bases = used_mark_bases;
    let composed: Arc<Image16> = if let Some(p) = single_part {
        p
    } else {
        Arc::new(img.unwrap_or_else(|| (*base_img).clone()))
    };
    let after: Arc<Image16> = if job.rotation == Rotation::default() {
        composed
    } else {
        Arc::new(job.rotation.apply(&composed))
    };
    let after_disp = display_image(&after);
    Ok((after, after_disp, before_disp, out_post_dust))
}

/// Run `f`, turning a panic into an ordinary error (ui spec §7). The panic hook has already
/// written the details to the log.
fn guarded<T>(f: impl FnOnce() -> Result<T>) -> Result<T> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)).unwrap_or_else(|p| {
        Err(anyhow::anyhow!(
            "internal error: {}. Details are in {}",
            crate::logging::panic_text(p.as_ref()),
            crate::logging::log_path().display()
        ))
    })
}

pub fn start(ctx: egui::Context, decoders: Arc<filein::DecoderRegistry>) -> Workers {
    let (msg_tx, rx) = channel::<Msg>();
    let (preview_tx, preview_rx) = channel::<PreviewJob>();
    let (task_tx, task_rx) = channel::<(Option<scanners::Device>, Task)>();
    let cancel = Arc::new(AtomicBool::new(false));

    let tx = msg_tx.clone();
    let c = ctx.clone();
    std::thread::spawn(move || {
        let mut cache = PreviewCache::default();
        while let Ok(mut job) = preview_rx.recv() {
            while let Ok(newer) = preview_rx.try_recv() {
                job = newer;
            }
            // a panic must not end this thread: previews would stop for good
            let r = guarded(|| compose(&job, &mut cache).map_err(anyhow::Error::msg));
            let m = match r {
                Ok((processed, image, before, post_dust)) => Msg::Preview {
                    generation: job.generation,
                    area: job.area,
                    image,
                    before,
                    processed,
                    post_dust,
                },
                Err(e) => {
                    cache = PreviewCache::default();
                    Msg::PreviewError(format!("preview: {e}"))
                }
            };
            if tx.send(m).is_err() {
                break;
            }
            c.request_repaint();
        }
    });

    let stop = cancel.clone();
    std::thread::spawn(move || {
        while let Ok((device, task)) = task_rx.recv() {
            let device = device.as_ref();
            // a panic must not end this thread: the app would stay busy and never scan again
            let r = guarded(|| match task {
                Task::Load(p, wb) => load(&p, &decoders, wb).map(|s| Msg::Loaded(Box::new(s))),
                Task::Prescan {
                    holder,
                    dpi,
                    settings,
                    film_db,
                    slide_db,
                    orientation,
                } => prescan(
                    device,
                    holder,
                    dpi,
                    &settings,
                    &film_db,
                    &slide_db,
                    orientation,
                    &msg_tx,
                    &ctx,
                    &stop,
                )
                .map(|s| Msg::Loaded(Box::new(s))),
                Task::ZoomPrescan {
                    holder,
                    dpi,
                    output_ppi,
                    rect,
                    settings,
                    film_db,
                    slide_db,
                    orientation,
                    with_ir,
                    with_long,
                    backdrop,
                } => zoom_prescan(
                    device,
                    holder,
                    dpi,
                    output_ppi,
                    rect,
                    &settings,
                    &film_db,
                    &slide_db,
                    orientation,
                    with_ir,
                    with_long,
                    backdrop,
                    &msg_tx,
                    &ctx,
                    &stop,
                )
                .map(|z| Msg::ZoomLoaded(Box::new(z))),
                Task::ZoomIrOnly {
                    holder,
                    dpi,
                    rect,
                    target_size,
                } => zoom_extra_pass(
                    device,
                    ExtraPass::Infrared,
                    holder,
                    dpi,
                    rect,
                    target_size,
                    &msg_tx,
                    &ctx,
                    &stop,
                )
                .map(Msg::ZoomIrLoaded),
                Task::ZoomLongOnly {
                    holder,
                    dpi,
                    rect,
                    target_size,
                } => zoom_extra_pass(
                    device,
                    ExtraPass::Long,
                    holder,
                    dpi,
                    rect,
                    target_size,
                    &msg_tx,
                    &ctx,
                    &stop,
                )
                .map(Msg::ZoomLongLoaded),
                Task::Export(e) => {
                    export(device, *e, &msg_tx, &ctx, &stop).map(|(t, p)| Msg::Saved(t, p))
                }
                Task::FocusSpots {
                    holder,
                    dpi,
                    rects,
                    position,
                } => focus_spots(device, holder, dpi, &rects, position, &msg_tx, &ctx, &stop)
                    .map(Msg::FocusSpots),
            });
            let m = match r {
                Ok(m) => m,
                Err(_) if stop.load(Ordering::SeqCst) => Msg::Cancelled,
                Err(e) => Msg::Error(error_text(&e)),
            };
            if msg_tx.send(m).is_err() {
                break;
            }
            ctx.request_repaint();
        }
    });

    Workers {
        preview_tx,
        task_tx,
        rx,
        cancel,
    }
}

/// Sends status and live images while a pass runs, at most a few times a second.
struct Reporter<'a> {
    tx: &'a Sender<Msg>,
    ctx: &'a egui::Context,
    stop: &'a AtomicBool,
    status: Status,
    negative: bool,
    orientation: Orientation,
    main: bool,
    area: [f32; 4],
    /// Optional scaled overview backdrop (display orientation) so zoom prescans never
    /// blank unscanned rows to black (TC-01).
    backdrop: Option<egui::ColorImage>,
    /// Optional active frame settings + film DB so live prescans and Scanner Status previews
    /// apply the frame's full filter chain in real time.
    filter: Option<(
        &'a FrameSettings,
        &'a imgproc::negative::db::FilmProfileDb,
        &'a imgproc::slidefilm::SlideProfileDb,
    )>,
    /// When false, status progress updates continue without overwriting the live thumbnail
    /// (e.g. during an infrared or long-exposure pass).
    emit_live: bool,
    last_status: Instant,
    last_live: Instant,
}

impl<'a> Reporter<'a> {
    fn new(
        tx: &'a Sender<Msg>,
        ctx: &'a egui::Context,
        stop: &'a AtomicBool,
        negative: bool,
        orientation: Orientation,
        main: bool,
        area: [f32; 4],
    ) -> Self {
        let long_ago = Instant::now() - Duration::from_secs(10);
        Self {
            tx,
            ctx,
            stop,
            status: Status::default(),
            negative,
            orientation,
            main,
            area,
            backdrop: None,
            filter: None,
            emit_live: true,
            last_status: long_ago,
            last_live: long_ago,
        }
    }

    fn send(&mut self, fraction: f32, text: &str) {
        self.status.fraction = fraction;
        self.status.text = text.into();
        let _ = self.tx.send(Msg::Status(self.status.clone()));
        self.ctx.request_repaint();
    }

    /// Frames/prescan section 2.5: a scoped renderer cannot post a stale
    /// thumbnail after the final image. Never wait for a renderer to accept work.
    #[allow(clippy::too_many_arguments)]
    fn pass(
        &mut self,
        scanner: &mut scanner::Scanner,
        holder: Holder,
        dpi: u32,
        area: (u32, u32, u32, u32),
        infrared: bool,
        gain: f64,
        progress: (f32, f32, &str),
    ) -> Result<Image16> {
        let stop = self.stop;
        let (base, span, label) = progress;
        let side = if self.main { 1200 } else { 160 };
        let (tx, ctx, main, display_area) = (self.tx, self.ctx, self.main, self.area);
        let (negative, orientation, filter) = (self.negative, self.orientation, self.filter);
        let backdrop = self.backdrop.take();
        let result = std::thread::scope(|scope| {
            let (send, recv) = std::sync::mpsc::sync_channel::<(Image16, u32)>(1);
            if self.emit_live {
                let bg = backdrop.as_ref();
                scope.spawn(move || {
                    for (image, rows) in recv {
                        if stop.load(Ordering::SeqCst) {
                            break;
                        }
                        let image = live_view_filtered(
                            &image,
                            rows,
                            negative,
                            side,
                            orientation,
                            bg,
                            filter,
                        );
                        let _ = tx.send(Msg::Live {
                            image,
                            main,
                            area: display_area,
                        });
                        ctx.request_repaint();
                    }
                });
            }
            scanner.acquire(
                scanners::Request {
                    source: scanner::source(holder),
                    depth: 16,
                    dpi,
                    area,
                    infrared,
                    gain,
                    preview_side: self.emit_live.then_some(side),
                },
                stop,
                &mut |event| {
                    let (f, preview) = match event {
                        scanners::Event::Transfer(_) => return true,
                        scanners::Event::WarmingUp => {
                            self.send(base, "Warming up lamp");
                            return true;
                        }
                        scanners::Event::Calibrating => {
                            self.send(base, "Calibrating");
                            return true;
                        }
                        scanners::Event::Progress { fraction, preview } => (fraction, preview),
                    };
                    if self.last_status.elapsed() > Duration::from_millis(100) {
                        self.last_status = Instant::now();
                        let pct = (f * 100.0).round();
                        self.send(base + f * span, &format!("{label} ({pct}%)"));
                    }
                    if let Some((image, rows)) = preview
                        && self.last_live.elapsed() > Duration::from_millis(400)
                    {
                        self.last_live = Instant::now();
                        let _ = send.try_send((image.clone(), rows));
                    }
                    !stop.load(Ordering::SeqCst)
                },
            )
        });
        self.backdrop = backdrop;
        result
    }
}

fn sibling(path: &std::path::Path, suffix: &str) -> PathBuf {
    let stem = path.file_stem().unwrap_or_default().to_string_lossy();
    let ext = path
        .extension()
        .map(|e| format!(".{}", e.to_string_lossy()))
        .unwrap_or_default();
    path.with_file_name(format!("{stem}{suffix}{ext}"))
}

/// A 16-bit plane from a TIFF, or from a Linear DNG such as our `_ir.dng` (whose first
/// image is only a thumbnail).
fn load_plane(p: &std::path::Path) -> Result<Image16, filein::Error> {
    use filein::InputDecoder as _;
    let dng = p.extension().is_some_and(|e| e.eq_ignore_ascii_case("dng"));
    if dng {
        let opts = filein::DecodeOptions::default();
        filein::dng::LinearDngDecoder::new()
            .decode(p, &opts)
            .map(|l| l.image)
    } else {
        filein::tiff::load_tiff16(p)
    }
}

/// The first sibling infrared file among `candidates` that is a single-channel 16-bit plane
/// (file input spec §1). A candidate that is missing, unreadable or not single-channel is
/// skipped: an RGB file named `<stem>_ir.tif` is usually a processed output saved with IR
/// cleaning on, not an infrared plane, and reading it as one marks the whole frame as dust.
fn sibling_ir(candidates: &[PathBuf], size: (u32, u32)) -> Option<Image16> {
    candidates
        .iter()
        .filter(|p| p.exists())
        .find_map(|p| match load_plane(p) {
            Ok(img) if img.channels() == 1 && (img.width(), img.height()) == size => Some(img),
            Ok(img) => {
                log::warn!(
                    "not using {} as infrared: {}x{}, {} channels, expected {size:?} single-channel",
                    p.display(), img.width(), img.height(),
                    img.channels()
                );
                None
            }
            Err(e) => {
                log::info!("not using {} as infrared: {e}", p.display());
                None
            }
        })
}

/// Load a raw scan, Linear DNG, or camera RAW file via the modular `filein::DecoderRegistry`,
/// in parallel with its long exposure. Match infrared after decoding the main dimensions.
/// Expand greyscale to RGB for the preview pipeline.
fn load(
    path: &std::path::Path,
    decoders: &filein::DecoderRegistry,
    wb: filein::WhiteBalanceMode,
) -> Result<Source> {
    // Discover sibling _ir / -long files up front so they decode in parallel with `path`.
    let stem = path.file_stem().unwrap_or_default().to_string_lossy();
    let mut ir_candidates = vec![
        path.with_file_name(format!("{stem}_ir.tif")),
        path.with_file_name(format!("{stem}_ir.tiff")),
        path.with_file_name(format!("{stem}_ir.dng")),
        sibling(path, "_ir"),
        sibling(path, "-ir"),
    ];
    ir_candidates.dedup();
    let long_sibling = Some(sibling(path, "-long")).filter(|p| p.exists());

    // File input section 1: defer IR selection until dimensions are known.
    let (main_res, long) = rayon::join(
        || decoders.load_with_wb(path, wb),
        || {
            long_sibling
                .as_deref()
                .and_then(|p| filein::tiff::load_tiff16(p).ok())
        },
    );

    let loaded = main_res.with_context(|| format!("reading {}", path.display()))?;
    // a RAW negative's film base, from its XMP or a sidecar (output spec §5f)
    let film_base = match fileout::film_base::read_for_file(
        path,
        loaded.xmp.as_deref(),
        loaded.image.channels() as usize,
    ) {
        Ok(f) => Some(f),
        Err(fileout::film_base::ParseError::Absent) => None,
        Err(e) => {
            log::warn!("{}: ignoring the film base: {e}", path.display());
            None
        }
    };
    let (full, embedded_ir, dpi) = (loaded.image, loaded.infrared, loaded.dpi);
    // an embedded RGB input profile describes 3-channel data only (file input spec §5a)
    let embedded = loaded
        .icc
        .filter(|_| full.channels() == 3)
        .and_then(crate::state::EmbeddedInfo::from_icc);
    let full = match full.channels() {
        3 => full,
        1 => {
            let src = full.data();
            let mut rgb = vec![0u16; src.len() * 3];
            rgb.par_chunks_exact_mut(3)
                .zip(src.par_iter())
                .for_each(|(dst, &v)| {
                    dst[0] = v;
                    dst[1] = v;
                    dst[2] = v;
                });
            Image16::from_vec(full.width(), full.height(), 3, rgb)
                .ok_or_else(|| anyhow::anyhow!("expanding grayscale {}", path.display()))?
        }
        _ => anyhow::bail!("{} is not an RGB or grayscale scan", path.display()),
    };
    let same = |i: &Image16| (i.width(), i.height()) == (full.width(), full.height());
    let ir = embedded_ir
        .filter(|i| same(i) && i.channels() == 1)
        .or_else(|| sibling_ir(&ir_candidates, (full.width(), full.height())));
    let long = long.filter(same);
    // a full-bed scan: its marker, else its size at its resolution (output spec §5g)
    let full_bed = match fileout::scan_area::recognise(
        path,
        loaded.xmp.as_deref(),
        full.width(),
        full.height(),
        dpi,
    ) {
        Ok(fb) => fb,
        Err(e) => {
            log::warn!("{}: ignoring the scan-area block: {e}", path.display());
            None
        }
    };
    // a marked file is turned back into the scanner's orientation, so frames are found on
    // it as on a prescan; the app shows it with the recorded Rot/Flip (ui spec §5g)
    let (full, ir, long) = match &full_bed {
        Some(fileout::scan_area::FullBed::Marked(m)) if m.turned != Default::default() => {
            let back = build::rotation(Orientation::from_turned(m.turned).inverse());
            (
                back.apply(&full),
                ir.map(|i| back.apply(&i)),
                long.map(|l| back.apply(&l)),
            )
        }
        _ => (full, ir, long),
    };
    let origin = Origin {
        make: loaded.info.camera_make.unwrap_or_default(),
        model: loaded.info.camera_model.unwrap_or_default(),
    };
    let dpi = match &full_bed {
        Some(fileout::scan_area::FullBed::Marked(m)) => m.resolution,
        _ => dpi.unwrap_or(2400),
    };
    // a full-bed file is previewed like a prescan of its holder (ui spec §5g)
    let mut src = if full_bed.is_some() {
        Source::full_bed_file(full, ir, long, dpi, path.to_path_buf())
    } else {
        Source::new(full, ir, long, dpi, Some(path.to_path_buf()), false)
    };
    src.origin = origin;
    src.embedded = embedded;
    src.film_base = film_base;
    src.full_bed = full_bed;
    Ok(src)
}

#[allow(clippy::too_many_arguments)]
fn prescan(
    device: Option<&scanners::Device>,
    holder: Holder,
    dpi: u32,
    settings: &FrameSettings,
    film_db: &imgproc::negative::db::FilmProfileDb,
    slide_db: &imgproc::slidefilm::SlideProfileDb,
    orientation: Orientation,
    tx: &Sender<Msg>,
    ctx: &egui::Context,
    stop: &AtomicBool,
) -> Result<Source> {
    let negative = settings.image_type == ImageType::Negative;
    let mut rep = Reporter::new(
        tx,
        ctx,
        stop,
        negative,
        orientation,
        true,
        [0.0, 0.0, 1.0, 1.0],
    );
    rep.filter = Some((settings, film_db, slide_db));
    rep.status.title = format!("Prescan {dpi} PPI");
    rep.send(0.0, "Opening scanner");
    let mut s = scanner::open(device)?;
    let (w, h) = scanner::scan_area(&mut s, holder, dpi)?;
    rep.send(0.0, "Calibrating");
    let full = rep.pass(
        &mut s,
        holder,
        dpi,
        (0, 0, w, h),
        false,
        1.0,
        (0.0, 1.0, "Prescan"),
    )?;
    rep.send(1.0, "Finished");
    Ok(Source::new(full, None, None, dpi, None, true))
}

#[allow(clippy::too_many_arguments)]
fn zoom_prescan(
    device: Option<&scanners::Device>,
    holder: Holder,
    dpi: u32,
    output_ppi: u32,
    rect: [f32; 4],
    settings: &FrameSettings,
    film_db: &imgproc::negative::db::FilmProfileDb,
    slide_db: &imgproc::slidefilm::SlideProfileDb,
    orientation: Orientation,
    with_ir: bool,
    with_long: bool,
    backdrop: Option<egui::ColorImage>,
    tx: &Sender<Msg>,
    ctx: &egui::Context,
    stop: &AtomicBool,
) -> Result<ZoomSource> {
    let negative = settings.image_type == ImageType::Negative;
    let mut rep = Reporter::new(tx, ctx, stop, negative, orientation, true, rect);
    rep.backdrop = backdrop;
    rep.filter = Some((settings, film_db, slide_db));
    let do_ir = with_ir
        && scanner::capabilities(device)
            .infrared
            .contains(&scanner::source(holder));
    rep.status.title = if do_ir {
        format!("HQ Preview {dpi} PPI (+ infrared)")
    } else {
        format!("Zoom Prescan {dpi} PPI")
    };
    rep.send(0.0, "Opening scanner");
    let mut s = scanner::open(device)?;
    let (fw, fh) = scanner::scan_area(&mut s, holder, dpi)?;
    let px = |v: f32, n: u32| ((v.clamp(0.0, 1.0) * n as f32).round() as u32).min(n);
    let x0 = px(rect[0].min(rect[2]), fw);
    let y0 = px(rect[1].min(rect[3]), fh);
    let x1 = px(rect[0].max(rect[2]), fw).max((x0 + 1).min(fw));
    let y1 = px(rect[1].max(rect[3]), fh).max((y0 + 1).min(fh));
    let (w, h) = ((x1 - x0).max(1), (y1 - y0).max(1));
    let actual_rect = [
        x0 as f32 / fw.max(1) as f32,
        y0 as f32 / fh.max(1) as f32,
        x1 as f32 / fw.max(1) as f32,
        y1 as f32 / fh.max(1) as f32,
    ];
    rep.area = actual_rect;
    rep.send(0.0, "Calibrating");
    let passes = 1.0 + f32::from(u8::from(do_ir)) + f32::from(u8::from(with_long));
    let span = 1.0 / passes;
    let raw = rep.pass(
        &mut s,
        holder,
        dpi,
        (x0, y0, w, h),
        false,
        1.0,
        (0.0, span, "Zoom Prescan"),
    )?;
    let ir = if do_ir {
        // Don't overwrite the visible color preview or status thumb with raw IR strips.
        rep.main = false;
        rep.emit_live = false;
        rep.filter = None;
        Some(Arc::new(rep.pass(
            &mut s,
            holder,
            dpi,
            (x0, y0, w, h),
            true,
            1.0,
            (span, span, "HQ Infrared"),
        )?))
    } else {
        None
    };
    let long = if with_long {
        rep.main = false;
        rep.emit_live = false;
        rep.filter = None;
        let base = span * (passes - 1.0);
        Some(Arc::new(rep.pass(
            &mut s,
            holder,
            dpi,
            (x0, y0, w, h),
            false,
            ME_GAIN,
            (base, span, "Long Exposure"),
        )?))
    } else {
        None
    };
    rep.send(1.0, "Finished");
    Ok(ZoomSource {
        rect: actual_rect,
        dpi,
        scale: (dpi as f32 / output_ppi.max(1) as f32).clamp(0.01, 1.0),
        raw: Arc::new(raw),
        ir,
        long,
    })
}

/// Gain of the long-exposure pass (applied through the gamma tables, multi-exposure spec;
/// the merge measures the real factor, ME spec Q1).
const ME_GAIN: f64 = 4.0;

/// The extra pass of [`zoom_extra_pass`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ExtraPass {
    /// The infrared plane (IR Dust Removal preview).
    Infrared,
    /// A color pass at [`ME_GAIN`] (Exposure Merge preview).
    Long,
}

/// Scan only one extra pass (infrared or long exposure) for an already-cached zoom region,
/// scaling to `target_size` if rounding differs by 1 px so it aligns with `zoom_cache.raw`.
#[allow(clippy::too_many_arguments)]
fn zoom_extra_pass(
    device: Option<&scanners::Device>,
    kind: ExtraPass,
    holder: Holder,
    dpi: u32,
    rect: [f32; 4],
    target_size: (u32, u32),
    tx: &Sender<Msg>,
    ctx: &egui::Context,
    stop: &AtomicBool,
) -> Result<Arc<Image16>> {
    let mut rep = Reporter::new(tx, ctx, stop, false, Orientation::default(), false, rect);
    rep.emit_live = false;
    let (title, label, infrared, gain) = match kind {
        ExtraPass::Infrared => ("Infrared Preview", "Infrared Preview", true, 1.0),
        ExtraPass::Long => (
            "Exposure Merge Preview",
            "Long Exposure Preview",
            false,
            ME_GAIN,
        ),
    };
    rep.status.title = format!("{title} {dpi} PPI");
    rep.send(0.0, "Opening scanner");
    let mut s = scanner::open(device)?;
    let (fw, fh) = scanner::scan_area(&mut s, holder, dpi)?;
    let px = |v: f32, n: u32| ((v.clamp(0.0, 1.0) * n as f32).round() as u32).min(n);
    let x0 = px(rect[0].min(rect[2]), fw);
    let y0 = px(rect[1].min(rect[3]), fh);
    let x1 = px(rect[0].max(rect[2]), fw).max((x0 + 1).min(fw));
    let y1 = px(rect[1].max(rect[3]), fh).max((y0 + 1).min(fh));
    let (w, h) = ((x1 - x0).max(1), (y1 - y0).max(1));
    rep.send(0.0, "Calibrating");
    let mut img = rep.pass(
        &mut s,
        holder,
        dpi,
        (x0, y0, w, h),
        infrared,
        gain,
        (0.0, 1.0, label),
    )?;
    if (img.width(), img.height()) != target_size {
        img = imgproc::geometry::scale(
            &img,
            target_size.0,
            target_size.1,
            imgproc::geometry::Kernel::Triangle,
        );
    }
    rep.send(1.0, "Finished");
    Ok(Arc::new(img))
}

/// Scan each spot of one holder focus tuning position (focus tuning spec §6): one session,
/// one linear 16-bit color pass per spot, like a zoom prescan.
#[allow(clippy::too_many_arguments)]
fn focus_spots(
    device: Option<&scanners::Device>,
    holder: Holder,
    dpi: u32,
    rects: &[[f32; 4]],
    position: usize,
    tx: &Sender<Msg>,
    ctx: &egui::Context,
    stop: &AtomicBool,
) -> Result<Vec<Image16>> {
    let mut rep = Reporter::new(
        tx,
        ctx,
        stop,
        false,
        Orientation::default(),
        false,
        [0.0, 0.0, 1.0, 1.0],
    );
    rep.status.title = format!("Focus Tuning {dpi} PPI, position {position}");
    rep.send(0.0, "Opening scanner");
    let mut s = scanner::open(device)?;
    let (fw, fh) = scanner::scan_area(&mut s, holder, dpi)?;
    let n = rects.len().max(1);
    let span = 1.0 / n as f32;
    let mut out = Vec::with_capacity(rects.len());
    for (i, r) in rects.iter().enumerate() {
        let px = |v: f32, m: u32| ((v.clamp(0.0, 1.0) * m as f32).round() as u32).min(m);
        let x0 = px(r[0].min(r[2]), fw).min(fw.saturating_sub(1));
        let y0 = px(r[1].min(r[3]), fh).min(fh.saturating_sub(1));
        let x1 = px(r[0].max(r[2]), fw).max(x0 + 1).min(fw);
        let y1 = px(r[1].max(r[3]), fh).max(y0 + 1).min(fh);
        rep.status.counter = Some((i + 1, n));
        rep.area = *r;
        let label = format!("Position {position}: spot {} of {n}", i + 1);
        let img = rep.pass(
            &mut s,
            holder,
            dpi,
            (x0, y0, (x1 - x0).max(1), (y1 - y0).max(1)),
            false,
            1.0,
            (i as f32 * span, span, &label),
        )?;
        out.push(img);
    }
    rep.send(1.0, "Finished");
    Ok(out)
}

/// Convert a 3-channel 16-bit RGB image to 1-channel 16-bit luminance grayscale (TC-11).
fn to_gray16(img: &Image16) -> Image16 {
    if img.channels() == 1 {
        return img.clone();
    }
    let ch = img.channels() as usize;
    let (w, h) = (img.width(), img.height());
    let mut out = Vec::with_capacity((w * h) as usize);
    for px in img.data().chunks_exact(ch) {
        let r = f64::from(px[0]);
        let g = f64::from(px[1.min(ch - 1)]);
        let b = f64::from(px[2.min(ch - 1)]);
        let y = (0.2126 * r + 0.7152 * g + 0.0722 * b)
            .round()
            .clamp(0.0, 65535.0) as u16;
        out.push(y);
    }
    Image16::from_vec(w, h, 1, out).expect("same size")
}

// Frames spec section 1: scanner dimensions are already at the effective PPI.
fn straighten_size(frame: &Frame, source: (u32, u32), scale: f32) -> (u32, u32) {
    let (_, _, w, h) = frame.pixels(source.0, source.1);
    (
        ((w as f32 * scale).round() as u32).max(1),
        ((h as f32 * scale).round() as u32).max(1),
    )
}

fn export_target(e: &Export, has_ir: bool, has_long: bool) -> Target {
    // Pipeline order: run-time resampling precedes the resolution-dependent filters.
    Target {
        dpi: e.output.effective_ppi(),
        scale: 1.0,
        has_ir,
        has_long,
        detail_tools: true,
    }
}

// File output spec §5h. The raw chain never consumes a long exposure.
fn raw_output(s: &FrameSettings) -> bool {
    s.depth.is_raw() && s.file_type.supports_raw()
}

fn wants_long(s: &FrameSettings) -> bool {
    s.active(Tool::MultiExposure) && !raw_output(s)
}

fn wants_ir(caps: &scanner_core::Capabilities, holder: Holder, s: &FrameSettings) -> bool {
    caps.infrared.contains(&scanner::source(holder))
        && (s.active(Tool::IrDust) || (raw_output(s) && s.depth == Depth::Raw48Ir))
}

struct ExportPaths {
    stem: String,
    main: PathBuf,
    second: Option<(FileType, PathBuf)>,
    infrared: Option<PathBuf>,
}

fn plan_exports(e: &Export, caps: &scanner_core::Capabilities) -> Result<Vec<ExportPaths>> {
    let mut used = std::collections::HashSet::new();
    let n = e.frames.len();
    let mut planned = Vec::with_capacity(n);
    for (index, frame) in &e.frames {
        let s = &frame.settings;
        let is_raw = raw_output(s);
        let has_ir = if e.from_scanner {
            if is_raw
                && s.depth == Depth::Raw48Ir
                && !caps.infrared.contains(&scanner::source(e.holder))
            {
                anyhow::bail!(
                    "Frame {} requests RAW + IR on a source without infrared",
                    index + 1
                );
            }
            wants_ir(caps, e.holder, s)
        } else {
            e.ir.is_some()
        };
        let ext = s.file_type.ext();
        let sanitize_stem = |raw: &str| -> String {
            raw.trim()
                .chars()
                .map(|c| {
                    if c.is_control()
                        || matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|')
                    {
                        '_'
                    } else {
                        c
                    }
                })
                .collect::<String>()
                .trim_matches(|c| c == '.' || c == ' ')
                .to_string()
        };
        let raw_stem = sanitize_stem(&frame.name);
        let base_default = sanitize_stem(&e.output.name);
        let fallback_base = if base_default.is_empty() {
            "scan".to_string()
        } else {
            base_default
        };
        let stem = if !raw_stem.is_empty() {
            raw_stem
        } else if n == 1 {
            fallback_base
        } else {
            format!("{fallback_base}_{:02}", index + 1)
        };
        for number in 1u64.. {
            let candidate = if number == 1 {
                stem.clone()
            } else {
                format!("{stem}_{number:02}")
            };
            let main = e.output.folder.join(format!("{candidate}.{ext}"));
            let second = s.second().map(|ft| {
                let dir = e.output.second_folder(&e.output.folder, ft);
                (ft, dir.join(format!("{candidate}.{}", ft.ext())))
            });
            let infrared =
                (is_raw && has_ir).then(|| e.output.folder.join(format!("{candidate}_ir.{ext}")));
            let paths = std::iter::once(&main)
                .chain(second.iter().map(|(_, p)| p))
                .chain(infrared.iter());
            let mut keys = Vec::new();
            for path in paths {
                let key = path.to_string_lossy().to_lowercase();
                if used.contains(&key)
                    || path
                        .try_exists()
                        .with_context(|| format!("checking {}", path.display()))?
                {
                    keys.clear();
                    break;
                }
                keys.push(key);
            }
            if !keys.is_empty() {
                used.extend(keys);
                planned.push(ExportPaths {
                    stem: candidate,
                    main,
                    second,
                    infrared,
                });
                break;
            }
        }
    }
    Ok(planned)
}

// A competing export may create the destination after planning. Never replace it.
fn publish(
    path: &std::path::Path,
    write: impl FnOnce(&std::path::Path) -> Result<()>,
) -> Result<()> {
    let folder = path.parent().unwrap_or(std::path::Path::new("."));
    // Temporary files are private by default (0600); a scan gets the usual permissions, which
    // the user's umask then narrows.
    #[cfg(unix)]
    let tmp = tempfile::Builder::new()
        .permissions(std::os::unix::fs::PermissionsExt::from_mode(0o666))
        .tempfile_in(folder)?;
    #[cfg(not(unix))]
    let tmp = tempfile::NamedTempFile::new_in(folder)?;
    let tmp = tmp.into_temp_path();
    write(&tmp).with_context(|| format!("encoding {}", path.display()))?;
    let tmp = match tmp.persist_noclobber(path) {
        Ok(()) => return Ok(()),
        Err(e) if e.error.kind() == std::io::ErrorKind::AlreadyExists => {
            return Err(e.error).with_context(|| format!("saving {}", path.display()));
        }
        Err(e) => {
            log::warn!("{}: no exclusive rename here ({})", path.display(), e.error);
            e.path
        }
    };
    // Some file systems (exFAT and network shares on macOS [I]) have neither an exclusive
    // rename nor hard links. Don't lose a finished scan over that: check, then rename.
    if path.try_exists().unwrap_or(true) {
        anyhow::bail!("saving {}: the file already exists", path.display());
    }
    tmp.persist(path)
        .map_err(|e| e.error)
        .with_context(|| format!("saving {}", path.display()))
}

/// Scan or read, process and save the frames; gives the status text and the saved files. When
/// a frame fails, the error also says how many files were saved before it (ui spec §7).
fn export(
    device: Option<&scanners::Device>,
    e: Export,
    tx: &Sender<Msg>,
    ctx: &egui::Context,
    stop: &AtomicBool,
) -> Result<(String, Vec<PathBuf>)> {
    let folder = e.output.folder.clone();
    let mut saved = Vec::new();
    match export_frames(device, e, tx, ctx, stop, &mut saved) {
        Ok(text) => Ok((text, saved)),
        Err(err) => Err(match saved_before(saved.len(), &folder) {
            Some(text) => err.context(text),
            None => err,
        }),
    }
}

/// An error with its causes, each once: many library errors already name their cause.
fn error_text(e: &anyhow::Error) -> String {
    let mut text = String::new();
    for cause in e.chain().map(|c| c.to_string()) {
        if text.is_empty() {
            text = cause;
        } else if !text.contains(&cause) {
            text = format!("{text}: {cause}");
        }
    }
    text
}

/// What a batch had saved when one of its frames failed.
fn saved_before(files: usize, folder: &Path) -> Option<String> {
    let n = match files {
        0 => return None,
        1 => "1 file was".to_owned(),
        n => format!("{n} files were"),
    };
    Some(format!("{n} saved to {} before this", folder.display()))
}

fn export_frames(
    device: Option<&scanners::Device>,
    e: Export,
    tx: &Sender<Msg>,
    ctx: &egui::Context,
    stop: &AtomicBool,
    saved: &mut Vec<PathBuf>,
) -> Result<String> {
    let negative = e
        .frames
        .first()
        .is_some_and(|(_, f)| f.settings.image_type == crate::state::ImageType::Negative);
    let mut rep = Reporter::new(
        tx,
        ctx,
        stop,
        negative,
        e.orientation,
        false,
        [0.0, 0.0, 1.0, 1.0],
    );
    std::fs::create_dir_all(&e.output.folder)
        .with_context(|| format!("creating {}", e.output.folder.display()))?;
    let caps = scanner::capabilities(device);
    let planned = plan_exports(&e, caps)?;
    let mut scanner = if e.from_scanner {
        Some(scanner::open(device)?)
    } else {
        None
    };
    // the Make and Model tags, and a DNG's one model name
    let origin = match &scanner {
        Some(s) => {
            let (make, model) = s.model().make_and_model();
            Origin {
                make: make.into(),
                model,
            }
        }
        None => e.origin.clone(),
    };
    let model = match &scanner {
        Some(s) => s.model().name.to_string(),
        None => origin
            .full_name()
            .unwrap_or_else(|| "ScannerCraft file import".into()),
    };
    let n = e.frames.len();
    // frames whose infrared plane could not be aligned (dust removal used no offset)
    let mut unaligned: Vec<usize> = Vec::new();
    let effective_ppi = e.output.effective_ppi();
    for (k, ((index, frame), paths)) in e.frames.iter().zip(planned).enumerate() {
        let base = k as f32 / n as f32;
        let span = 1.0 / n as f32;
        let s = &frame.settings;
        // File Type and Color Depth are per-frame. Only TIFF and DNG
        // support un-rendered HDR RAW output; JPEG/PNG/PSD always run the full filter chain.
        let is_raw = raw_output(s);
        let want_ir = wants_ir(caps, e.holder, s);
        let want_long = wants_long(s);
        let ExportPaths {
            stem: unique_stem,
            main: path,
            second,
            infrared,
        } = paths;
        rep.status.title = format!("{} PPI \u{2192} {}", effective_ppi, path.display());
        rep.status.counter = Some((k + 1, n));
        rep.negative = s.image_type == ImageType::Negative;
        rep.filter = (!is_raw).then_some((s, &e.film_db, &e.slide_db));
        rep.emit_live = true;
        rep.send(
            base,
            if e.from_scanner {
                "Calibrating"
            } else {
                "Reading"
            },
        );
        if stop.load(Ordering::SeqCst) {
            anyhow::bail!("cancelled");
        }

        // the frame's raw data at its working resolution; `whole` is the scanned size when
        // the frame covers the holder's whole scan area (output spec §5g)
        let (raw, ir, long, dpi, whole, source_size) = if let Some(sc) = scanner.as_mut() {
            let ppi = effective_ppi;
            let (fw, fh) = scanner::scan_area(sc, e.holder, ppi)?;
            let (x, y, w, h) = if is_raw {
                frame.pixels(fw, fh)
            } else {
                frame.bbox_pixels(fw, fh)
            };
            let passes = 1.0 + f32::from(u8::from(want_ir)) + f32::from(u8::from(want_long));
            let part = span * 0.9 / passes;
            let raw = rep.pass(
                sc,
                e.holder,
                ppi,
                (x, y, w, h),
                false,
                1.0,
                (base, part, "Scanning Image"),
            )?;
            // Keep the filtered color thumbnail in Scanner Status during IR / long passes.
            rep.emit_live = false;
            rep.filter = None;
            let ir = if want_ir {
                Some(rep.pass(
                    sc,
                    e.holder,
                    ppi,
                    (x, y, w, h),
                    true,
                    1.0,
                    (base + part, part, "Scanning Infrared"),
                )?)
            } else {
                None
            };
            let long = if want_long {
                let b = base + part * (passes - 1.0);
                Some(rep.pass(
                    sc,
                    e.holder,
                    ppi,
                    (x, y, w, h),
                    false,
                    ME_GAIN,
                    (b, part, "Scanning Long Exposure"),
                )?)
            } else {
                None
            };
            let covers = x <= 2 && y <= 2 && w + 4 >= fw && h + 4 >= fh && frame.angle == 0.0;
            let whole = covers.then_some((raw.width(), raw.height()));
            (raw, ir, long, ppi, whole, (fw, fh))
        } else {
            // a turned frame is read as its bounding box and straightened at the end; the
            // raw formats have no fine rotation (frames spec §1)
            let (x, y, w, h) = if is_raw {
                frame.pixels(e.full.width(), e.full.height())
            } else {
                frame.bbox_pixels(e.full.width(), e.full.height())
            };
            let crop = |i: &Image16| i.crop(x, y, w, h);
            (
                crop(&e.full),
                e.ir.as_deref().map(crop),
                e.long.as_deref().map(crop),
                e.dpi,
                None,
                (e.full.width(), e.full.height()),
            )
        };

        rep.send(base + span * 0.9, "Processing");
        let mut chain = if is_raw {
            build::raw_chain(e.orientation)
        } else {
            let me = long.as_ref().map(|l| build::me_factor(&raw, l));
            // debugging aid: keep the raw normal and long passes (ME spec §4b)
            if let (Some(dir), Some(l)) = (std::env::var_os("SCANNERCRAFT_KEEP_PASSES"), &long) {
                let dir = std::path::PathBuf::from(dir);
                let opts = fileout::TiffOptions {
                    depth: fileout::OutputDepth::Bits16,
                    ..fileout::TiffOptions::new(dpi)
                };
                for (name, img) in [("normal", &raw), ("long", l)] {
                    let p = dir.join(format!("{unique_stem}_{name}.tif"));
                    if let Err(err) = publish(&p, |tmp| Ok(fileout::save(tmp, img, &opts)?)) {
                        log::warn!("keeping the {name} pass: {err}");
                    }
                }
            }
            let t = export_target(&e, ir.is_some(), long.is_some());
            let mut c = build::chain(s, t, me, &e.film_db, &e.slide_db);
            c.rotation = Some(build::rotation(e.orientation));
            c
        };
        // file sources: resample to the output resolution
        if !e.from_scanner && dpi != effective_ppi {
            let f = effective_ppi as f32 / dpi as f32;
            chain.scale_to = Some((
                ((raw.width() as f32 * f).round() as u32).max(1),
                ((raw.height() as f32 * f).round() as u32).max(1),
            ));
        }
        // straighten a turned frame: rotate back by its angle, output at the frame's
        // own size (at the output resolution)
        let k = if e.from_scanner {
            1.0
        } else {
            effective_ppi as f32 / dpi as f32
        };
        if frame.angle != 0.0
            && !is_raw
            && let Some(r) = chain.rotation.as_mut()
        {
            r.fine_degrees = -f64::from(frame.angle);
            r.size = Some(straighten_size(frame, source_size, k));
        }
        let (img, report) = chain
            .run_with_long(&raw, ir.as_ref(), long.as_ref())
            .map_err(|er| anyhow::anyhow!("frame {}: {er}", index + 1))?;
        if report.dust_offset_fallback {
            unaligned.push(index + 1);
        }

        let icc = if !e.output.embed_profile {
            None
        } else if is_raw {
            build::raw_profile(s)
        } else {
            build::output_profile(s)
        };
        let out_depth = if s.depth.is_8bit() {
            fileout::OutputDepth::Bits8
        } else {
            fileout::OutputDepth::Bits16
        };
        let gray_img;
        let out_img: &Image16 = if s.depth.is_gray() {
            gray_img = to_gray16(&img);
            &gray_img
        } else {
            &img
        };
        let mut frame_meta = e.output.metadata.to_fileout(&origin, e.from_scanner);
        if frame_meta.film_stock.trim().is_empty() && s.image_type == ImageType::Negative {
            frame_meta.film_stock = s.negative_film_name();
        }
        let meta_ref = (!frame_meta.is_empty()).then_some(&frame_meta);
        // a RAW negative carries its film base for inversion later (output spec §5f)
        let film_base = if is_raw {
            build::film_base_xmp(s, &e.film_db, out_img.channels() as usize)
        } else {
            None
        };

        // a frame covering the whole scan area is marked as a full-bed scan, so it opens
        // later as one to cut frames from (output spec §5g)
        let scan_area = whole.map(|(w, h)| fileout::scan_area::ScanAreaXmp {
            area: e.holder.bed(),
            resolution: effective_ppi,
            width: w,
            height: h,
            turned: e.orientation.to_turned(),
        });

        let out = SaveArgs {
            model: &model,
            img: out_img,
            depth: out_depth,
            ppi: effective_ppi,
            icc: icc.as_deref(),
            meta: meta_ref,
            jpeg_quality: s.jpeg_quality,
            is_raw,
            film_base: film_base.as_ref(),
            scan_area: scan_area.as_ref(),
            output: &e.output,
        };
        publish(&path, |tmp| save_file(s.file_type, tmp, &out))?;
        // the main file first: Scanner Status shows the first saved file
        saved.push(path.clone());
        // the same image in the second format, if on (not scanned again)
        if let Some((ft2, path2)) = second {
            let dir = path2.parent().context("missing secondary output folder")?;
            std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
            publish(&path2, |tmp| save_file(ft2, tmp, &out))?;
            saved.push(path2);
        }
        // RAW output (TIFF or DNG) with an infrared pass: "48 Bit RAW + IR", or a RAW
        // depth with IR Dust on (the RAW file is unfiltered, so the dust plane would be
        // lost otherwise). Save it as a separate 16-bit single-channel file in the main
        // file's RAW format: `<filename>_ir.dng` beside a DNG, else `<filename>_ir.tif`
        // (file output spec §6 Q8).
        if is_raw && let Some(ir_raw) = ir.as_ref() {
            let ir_scaled = match chain.scale_to {
                Some((w, h)) => {
                    imgproc::geometry::scale(ir_raw, w, h, pipeline::chain::RUNTIME_KERNEL)
                }
                None => ir_raw.clone(),
            };
            let ir_oriented = build::rotation(e.orientation).apply(&ir_scaled);
            let p = infrared.context("missing infrared output path")?;
            if s.file_type == FileType::Dng {
                let o = fileout::dng::DngOptions {
                    dpi: effective_ppi,
                    model: &model,
                    software: concat!("ScannerCraft ", env!("CARGO_PKG_VERSION")),
                    icc: None,
                    is_srgb: false,
                    compression: e.output.dng_compression.to_fileout(),
                    film_base: None,
                    scan_area: None,
                };
                publish(&p, |tmp| {
                    Ok(fileout::dng::save_linear_dng(tmp, &ir_oriented, &o)?)
                })?;
            } else {
                let ir_opts = fileout::TiffOptions {
                    depth: fileout::OutputDepth::Bits16,
                    icc: None,
                    infrared: None,
                    metadata: meta_ref,
                    ..fileout::TiffOptions::new(effective_ppi)
                };
                publish(&p, |tmp| Ok(fileout::save(tmp, &ir_oriented, &ir_opts)?))?;
            }
            saved.push(p);
        }
        // Show the finished processed frame in Scanner Status with ALL filters applied
        // (direct sRGB downsample when processed; linear gamma view only for RAW output).
        let thumb_img = if is_raw {
            live_view(out_img, false, 160, Orientation::default())
        } else {
            display_image_scaled(out_img, 160)
        };
        let _ = tx.send(Msg::Live {
            image: thumb_img,
            main: false,
            area: [0.0, 0.0, 1.0, 1.0],
        });
    }
    rep.send(1.0, "Finished");
    let text = match saved.as_slice() {
        [one] => format!("Saved {}", one.display()),
        many => format!(
            "Saved {} files to {}",
            many.len(),
            e.output.folder.display()
        ),
    };
    let text = if unaligned.is_empty() {
        text
    } else {
        let list: Vec<String> = unaligned.iter().map(|i| i.to_string()).collect();
        format!(
            "{text}. IR dust removal could not align the infrared plane for frame {}; it \
             used no offset.",
            list.join(", ")
        )
    };
    Ok(text)
}

/// What a frame's output file is written from: the processed image and its options.
struct SaveArgs<'a> {
    model: &'a str,
    img: &'a Image16,
    depth: fileout::OutputDepth,
    ppi: u32,
    icc: Option<&'a [u8]>,
    meta: Option<&'a fileout::meta::Metadata>,
    jpeg_quality: u8,
    /// Un-rendered HDR RAW output (TIFF/DNG only).
    is_raw: bool,
    /// Film base block of a RAW negative (output spec §5f).
    film_base: Option<&'a fileout::film_base::FilmBaseXmp>,
    /// Full-bed marker (output spec §5g), for TIFF and DNG.
    scan_area: Option<&'a fileout::scan_area::ScanAreaXmp>,
    output: &'a Output,
}

/// Save one output file in format `ft`. JPEG is always written 8-bit, whatever `depth`.
fn save_file(ft: FileType, path: &std::path::Path, a: &SaveArgs) -> anyhow::Result<()> {
    match ft {
        FileType::Dng => {
            let o = fileout::dng::DngOptions {
                dpi: a.ppi,
                model: a.model,
                software: concat!("ScannerCraft ", env!("CARGO_PKG_VERSION")),
                // a RAW DNG describes its data with its own tags, not an ICC profile
                icc: if a.is_raw { None } else { a.icc },
                is_srgb: !a.is_raw,
                compression: a.output.dng_compression.to_fileout(),
                film_base: if a.is_raw { a.film_base } else { None },
                scan_area: a.scan_area,
            };
            fileout::dng::save_linear_dng(path, a.img, &o)?;
        }
        FileType::Png => {
            fileout::formats::save_png_with_meta(path, a.img, a.depth, a.ppi, a.icc, a.meta)?;
        }
        FileType::Jpeg => {
            fileout::formats::save_jpeg_with_meta(
                path,
                a.img,
                a.jpeg_quality,
                a.ppi,
                a.icc,
                a.meta,
            )?;
        }
        FileType::Psd => {
            fileout::formats::save_psd(path, a.img, a.depth, a.ppi, a.icc)?;
        }
        FileType::Jpeg2000 => {
            fileout::jp2::save_jp2(path, a.img, a.depth, a.output.jp2.to_fileout(), a.icc)?;
        }
        FileType::Pdf => {
            fileout::pdf::save_pdf(
                path,
                &[fileout::pdf::Page {
                    image: a.img,
                    dpi: a.ppi,
                }],
                a.depth,
                a.icc,
            )?;
        }
        FileType::Tiff => {
            let opts = fileout::TiffOptions {
                depth: a.depth,
                compression: a.output.tiff_compression.to_fileout(),
                icc: a.icc,
                infrared: None,
                metadata: a.meta,
                film_base: if a.is_raw { a.film_base } else { None },
                scan_area: a.scan_area,
                ..fileout::TiffOptions::new(a.ppi)
            };
            fileout::save(path, a.img, &opts)?;
        }
    }
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::{FrameSettings, ImageType};

    #[test]
    fn full_bed_file_is_recognised_and_turned_back() {
        // output spec §5g: a marked full-bed file saved turned (Rot/Flip one turn
        // counterclockwise) opens in the scanner's orientation with its holder and turn;
        // the same pixels with no marker are recognised by size alone, as stored
        use fileout::scan_area::{BedArea, FullBed, ScanAreaXmp};
        let dir = std::env::temp_dir().join(format!("gui-full-bed-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let dpi = 50;
        let (w, h) = BedArea::FilmHolder.pixels_at(dpi); // 295 × 485
        // a scanner-orientation image with a marked top-left pixel
        let mut data = vec![1000u16; (w * h * 3) as usize];
        data[0] = 60000;
        let scan = Image16::from_vec(w, h, 3, data).unwrap();
        let turn = Orientation {
            turns: 3,
            flip_h: false,
            flip_v: false,
        };
        let saved = build::rotation(turn).apply(&scan);
        assert_eq!((saved.width(), saved.height()), (h, w));
        let mark = ScanAreaXmp {
            area: BedArea::FilmHolder,
            resolution: dpi,
            width: w,
            height: h,
            turned: turn.to_turned(),
        };
        let marked = dir.join("bed.tif");
        let opts = fileout::TiffOptions {
            scan_area: Some(&mark),
            ..fileout::TiffOptions::new(dpi)
        };
        fileout::save(&marked, &saved, &opts).unwrap();
        let wb = filein::WhiteBalanceMode::AsShot;
        let reg = filein::DecoderRegistry::new_builtin();
        let src = load(&marked, &reg, wb).unwrap();
        assert!(matches!(&src.full_bed, Some(FullBed::Marked(m)) if *m == mark));
        assert_eq!((src.full.width(), src.full.height()), (w, h));
        assert_eq!(
            src.full.data()[0],
            60000,
            "turned back to the scanner's orientation"
        );
        assert_eq!(src.dpi, dpi);

        let plain = dir.join("plain.tif");
        fileout::save(&plain, &saved, &fileout::TiffOptions::new(dpi)).unwrap();
        let src = load(&plain, &reg, wb).unwrap();
        assert_eq!(
            src.full_bed,
            Some(FullBed::BySize {
                area: BedArea::FilmHolder,
                swapped: true
            })
        );
        assert_eq!(
            (src.full.width(), src.full.height()),
            (h, w),
            "left as stored"
        );

        // an ordinary crop is not a bed
        let crop = dir.join("crop.tif");
        fileout::save(
            &crop,
            &scan.crop(0, 0, 100, 150),
            &fileout::TiffOptions::new(dpi),
        )
        .unwrap();
        assert!(load(&crop, &reg, wb).unwrap().full_bed.is_none());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn sibling_ir_skips_a_color_file_named_like_infrared() {
        // file input spec §1: an RGB `<stem>_ir.tif` (a processed output) must not be taken
        // as the infrared plane; the single-channel `<stem>-ir.tif` after it is.
        let dir = std::env::temp_dir().join(format!("gui-sibling-ir-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let scan = dir.join("frame.tif");
        let rgb_ir = dir.join("frame_ir.tif");
        let real_ir = dir.join("frame-ir.tif");
        fileout::save_tiff16(&rgb_ir, &Image16::new(8, 6, 3), 2400).unwrap();
        let mut plane = Image16::new(8, 6, 1);
        plane.data_mut().fill(40_000);
        fileout::save_tiff16(&real_ir, &plane, 2400).unwrap();
        let candidates = [
            scan.with_file_name("frame_ir.tif"),
            scan.with_file_name("frame_ir.tiff"),
            scan.with_file_name("frame-ir.tif"),
        ];
        let ir = sibling_ir(&candidates, (8, 6)).expect("the single-channel file is found");
        assert_eq!(ir.channels(), 1);
        assert_eq!(ir.data()[0], 40_000);
        // With only the RGB file present there is no infrared at all.
        std::fs::remove_file(&real_ir).unwrap();
        assert!(sibling_ir(&candidates, (8, 6)).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn strip() -> Image16 {
        // a raw "negative": orange-ish base with a darker band
        let (w, h) = (240u32, 160u32);
        let mut im = Image16::new(w, h, 3);
        for y in 0..h {
            for x in 0..w {
                let d = if (60..180).contains(&x) { 0.5 } else { 1.0 };
                let p = [50000.0 * d, 30000.0 * d, 18000.0 * d];
                let o = (x * 3) as usize;
                for (c, v) in p.iter().enumerate() {
                    im.row_mut(y)[o + c] = (v + ((x * 7 + y * 3) % 900) as f64) as u16;
                }
            }
        }
        im
    }

    fn run(depth: Depth, file_type: FileType, with_ir: bool) -> Vec<PathBuf> {
        run_angle(depth, file_type, with_ir, 0.0)
    }

    fn export_fixture(
        dir: &std::path::Path,
        depth: Depth,
        file_type: FileType,
        with_ir: bool,
        angle: f32,
    ) -> Export {
        let full = Arc::new(strip());
        let ir = with_ir
            .then(|| Arc::new(Image16::from_vec(240, 160, 1, vec![40000; 240 * 160]).unwrap()));
        let s = FrameSettings {
            image_type: ImageType::Negative,
            file_type,
            depth,
            tools: if with_ir {
                vec![Tool::Usm, Tool::IrDust]
            } else {
                vec![Tool::Usm]
            },
            ..Default::default()
        };
        let db = Arc::new(imgproc::negative::db::FilmProfileDb::new());
        let mut f1 = Frame::default_for_area();
        f1.name = "Image 1".into();
        f1.settings = s.clone();
        f1.settings.neg_levels = crate::build::negative_levels(&full, &s, &db, None);
        f1.angle = angle;
        let mut f2 = f1.clone();
        f2.name = "Image 2".into();
        f2.rect = [0.1, 0.1, 0.5, 0.6];
        Export {
            frames: vec![(0, f1), (1, f2)],
            full,
            ir,
            long: None,
            dpi: 1200,
            from_scanner: false,
            origin: Origin::default(),
            holder: Holder::Film,
            output: Output {
                name: "t".into(),
                folder: dir.to_owned(),
                ppi: 600,
                zoom_pct: 100.0,
                embed_profile: true,
                ..Default::default()
            },
            orientation: Orientation {
                turns: 1,
                ..Default::default()
            },
            film_db: db,
            slide_db: Arc::new(imgproc::slidefilm::SlideProfileDb::new()),
        }
    }

    fn export_paths(e: Export) -> Vec<PathBuf> {
        let (tx, _rx) = channel();
        export(
            None,
            e,
            &tx,
            &egui::Context::default(),
            &AtomicBool::new(false),
        )
        .unwrap()
        .1
    }

    /// Infrared dust marks reach the file in Mark mode, and no longer do after the switch
    /// the app makes before it saves. Raw files are saved unprocessed, so they never have any.
    #[test]
    fn dust_marks_are_not_saved_after_the_switch_to_correct() {
        for (depth, file_type) in [
            (Depth::Bits48, FileType::Tiff),
            (Depth::Bits48, FileType::Dng),
            (Depth::To24, FileType::Tiff),
            (Depth::Raw48, FileType::Tiff),
        ] {
            for switch in [false, true] {
                let dir = tempfile::tempdir().unwrap();
                let mut e = export_fixture(dir.path(), depth, file_type, true, 0.0);
                // three opaque specks inside both frames
                let mut ir = vec![40000u16; 240 * 160];
                for (cx, cy) in [(50usize, 40usize), (80, 60), (100, 70)] {
                    for y in cy - 5..cy + 5 {
                        ir[y * 240 + cx - 5..y * 240 + cx + 5].fill(300);
                    }
                }
                e.ir = Some(Arc::new(Image16::from_vec(240, 160, 1, ir).unwrap()));
                for (_, f) in &mut e.frames {
                    f.settings.dust_mode = crate::state::DustMode::Mark;
                    if switch {
                        assert!(f.settings.dust_marks_to_correct());
                    }
                }
                for p in export_paths(e) {
                    let im = fileout::load_tiff16(&p).unwrap();
                    if im.channels() != 3 {
                        continue; // the infrared plane saved beside a raw file
                    }
                    let red = im
                        .data()
                        .as_chunks::<3>()
                        .0
                        .iter()
                        .filter(|[r, g, b]| *r > 55000 && *g < 8000 && *b < 8000)
                        .count();
                    let name = p.display();
                    if switch || depth.is_raw() {
                        assert_eq!(red, 0, "{name}: marks were saved");
                    } else {
                        assert!(red > 20, "{name}: the test sees no marks ({red})");
                    }
                }
            }
        }
    }

    #[test]
    fn an_error_names_each_cause_once() {
        let e = anyhow::Error::new(filein::Error::Io(std::io::Error::other("disk is gone")))
            .context("reading a.tif");
        assert_eq!(error_text(&e), "reading a.tif: I/O: disk is gone");
        let e = anyhow::anyhow!("inner").context("outer");
        assert_eq!(error_text(&e), "outer: inner");
    }

    #[test]
    fn the_files_saved_before_an_error_are_counted() {
        let dir = Path::new("scans");
        assert_eq!(saved_before(0, dir), None);
        assert_eq!(
            saved_before(1, dir).unwrap(),
            "1 file was saved to scans before this"
        );
        assert_eq!(
            saved_before(12, dir).unwrap(),
            "12 files were saved to scans before this"
        );
    }

    /// Windows only: elsewhere the blocked folder is already found before the first frame.
    #[cfg(windows)]
    #[test]
    fn a_failed_batch_says_what_it_saved() {
        let dir = tempfile::tempdir().unwrap();
        let mut e = export_fixture(dir.path(), Depth::Bits48, FileType::Tiff, false, 0.0);
        e.frames[1].1.settings.second_file_type = Some(FileType::Jpeg);
        // a file stands where the second frame's JPEG folder has to go
        let folder = e.output.second_folder(dir.path(), FileType::Jpeg);
        std::fs::write(&folder, b"in the way").unwrap();
        let (tx, _rx) = channel();
        let err = export(
            None,
            e,
            &tx,
            &egui::Context::default(),
            &AtomicBool::new(false),
        )
        .unwrap_err();
        let text = format!("{err:#}");
        assert!(text.starts_with("2 files were saved to "), "{text}");
        assert!(text.contains("creating "), "{text}");
    }

    #[test]
    fn infrared_and_primary_names_cannot_collide_in_either_order() {
        for reverse in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let mut e = export_fixture(dir.path(), Depth::Raw48Ir, FileType::Tiff, true, 0.0);
            e.frames[0].1.name = "Roll".into();
            e.frames[1].1.name = "Roll_ir".into();
            if reverse {
                e.frames.reverse();
            }
            let files = export_paths(e);
            assert_eq!(files.len(), 4);
            assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 4);
            for pair in files.as_chunks::<2>().0 {
                assert_eq!(fileout::load_tiff16(&pair[0]).unwrap().channels(), 3);
                assert_eq!(fileout::load_tiff16(&pair[1]).unwrap().channels(), 1);
                assert_eq!(
                    pair[1],
                    pair[0].with_file_name(format!(
                        "{}_ir.tif",
                        pair[0].file_stem().unwrap().to_str().unwrap()
                    ))
                );
            }
        }
    }

    #[test]
    fn existing_primary_and_secondary_force_one_shared_suffix() {
        let dir = tempfile::tempdir().unwrap();
        let mut e = export_fixture(dir.path(), Depth::Bits48, FileType::Tiff, false, 0.0);
        e.frames.truncate(1);
        e.frames[0].1.name = "both".into();
        e.frames[0].1.settings.second_file_type = Some(FileType::Jpeg);
        e.output.second_in_subfolder = true;
        std::fs::create_dir(dir.path().join("JPEG")).unwrap();
        let existing = [
            dir.path().join("both.tif"),
            dir.path().join("JPEG/both_02.jpg"),
        ];
        for path in &existing {
            std::fs::write(path, b"original").unwrap();
        }
        assert_eq!(
            export_paths(e),
            [
                dir.path().join("both_03.tif"),
                dir.path().join("JPEG/both_03.jpg")
            ]
        );
        for path in existing {
            assert_eq!(std::fs::read(path).unwrap(), b"original");
        }
    }

    #[test]
    fn a_panic_becomes_an_error_instead_of_ending_the_thread() {
        let r: Result<()> = guarded(|| panic!("index {} out of range", 7));
        let e = r.unwrap_err().to_string();
        assert!(e.contains("internal error: index 7 out of range"), "{e}");
        assert_eq!(guarded(|| Ok(3)).unwrap(), 3);
    }

    #[cfg(unix)]
    #[test]
    fn published_files_are_not_private_to_the_owner() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        // what an ordinary new file gets under this umask
        let plain = dir.path().join("plain");
        std::fs::write(&plain, b"x").unwrap();
        let dest = dir.path().join("scan.tif");
        publish(&dest, |tmp| Ok(std::fs::write(tmp, b"scan")?)).unwrap();
        let mode = |p: &std::path::Path| p.metadata().unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&dest), mode(&plain));
    }

    #[test]
    fn failed_encoding_does_not_publish_partial_data() {
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("output.tif");
        let result = publish(&dest, |tmp| {
            std::fs::write(tmp, b"partial")?;
            anyhow::bail!("simulated encoding failure")
        });
        assert!(result.is_err());
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
    }

    #[test]
    fn publish_preserves_destination_created_during_encoding() {
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("output.tif");
        let result = publish(&dest, |tmp| {
            std::fs::write(tmp, b"new scan")?;
            std::fs::write(&dest, b"concurrent writer")?;
            Ok(())
        });
        assert!(result.is_err());
        assert_eq!(std::fs::read(&dest).unwrap(), b"concurrent writer");
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[test]
    fn exposure_merge_only_scans_long_for_processed_output() {
        let mut s = FrameSettings {
            file_type: FileType::Tiff,
            depth: Depth::Bits48,
            tools: vec![Tool::MultiExposure],
            me_on: true,
            ..Default::default()
        };
        assert!(wants_long(&s));
        for depth in [Depth::Raw48, Depth::Raw48Ir, Depth::GrayRaw16] {
            s.depth = depth;
            assert!(!wants_long(&s));
        }
        s.file_type = FileType::Jpeg;
        assert!(wants_long(&s));
        s.me_on = false;
        assert!(!wants_long(&s));
    }

    fn run_angle(depth: Depth, file_type: FileType, with_ir: bool, angle: f32) -> Vec<PathBuf> {
        let dir = std::env::temp_dir().join(format!(
            "gui-export-{}-{:?}-{:?}-{}",
            std::process::id(),
            depth,
            file_type,
            angle
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let e = export_fixture(&dir, depth, file_type, with_ir, angle);
        let (tx, _rx) = channel();
        let (msg, _) = export(
            None,
            e,
            &tx,
            &egui::Context::default(),
            &AtomicBool::new(false),
        )
        .unwrap();
        let expected_files = if depth.is_raw() && file_type.supports_raw() && with_ir {
            4
        } else {
            2
        };
        assert!(msg.contains(&format!("{expected_files} files")), "{msg}");
        let mut v: Vec<PathBuf> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().path())
            .collect();
        v.sort();
        v
    }

    /// The Make, Model and film tags in the first file `e` saves.
    fn saved_tags(e: Export) -> (Option<String>, Option<String>, bool) {
        let files = export_paths(e);
        let l = filein::DecoderRegistry::new_builtin()
            .load_default(&files[0])
            .unwrap();
        let film = l.xmp.is_some_and(|x| x.contains("photoshop:Source"));
        (l.info.camera_make, l.info.camera_model, film)
    }

    #[test]
    fn opened_pictures_are_not_tagged_with_a_scanner_they_did_not_come_from() {
        let dir = tempfile::tempdir().unwrap();
        let plain = || export_fixture(dir.path(), Depth::Bits48, FileType::Tiff, false, 0.0);
        // no scanner named in the file, no film chosen: no tags about either
        assert_eq!(saved_tags(plain()), (None, None, false));
        // the file names its camera, and a film is chosen
        let mut e = plain();
        e.origin = Origin {
            make: "NIKON CORPORATION".into(),
            model: "NIKON D850".into(),
        };
        e.frames[0].1.settings.neg_vendor = "Kodak".into();
        assert_eq!(
            saved_tags(e),
            (
                Some("NIKON CORPORATION".into()),
                Some("NIKON D850".into()),
                true
            )
        );
    }

    #[test]
    fn batch_export_tiff_24_and_48() {
        let files = run(Depth::Bits48, FileType::Tiff, false);
        assert_eq!(files.len(), 2);
        let a = fileout::load_tiff16(&files[0]).unwrap();
        // 600 ppi from 1200: half size, then turned a quarter (width and height swap)
        assert_eq!((a.width(), a.height()), (72, 108));
        let files = run(Depth::To24, FileType::Tiff, false);
        let b = fileout::load_tiff16(&files[1]).unwrap();
        assert!(b.data().iter().all(|v| v % 257 == 0), "8-bit data widened");
    }

    #[test]
    fn tilted_scanner_frame_uses_actual_scan_area_at_zoom() {
        let mut f = Frame::default_for_area();
        f.rect = [0.25, 0.25, 0.75, 0.75];
        f.angle = 3.0;
        for (zoom, expected) in [(50.0, (600, 300)), (200.0, (2400, 1200))] {
            let output = Output {
                ppi: 2400,
                zoom_pct: zoom,
                ..Default::default()
            };
            let dpi = output.effective_ppi();
            // One inch by half an inch, measured at the requested scanner PPI.
            assert_eq!(straighten_size(&f, (dpi, dpi / 2), 1.0), expected);
        }
    }

    #[test]
    fn resampled_file_filters_use_working_dpi_including_zoom() {
        let dir = tempfile::tempdir().unwrap();
        let mut e = export_fixture(dir.path(), Depth::Bits48, FileType::Tiff, true, 0.0);
        e.dpi = 6400;
        e.output.ppi = 3200;
        e.output.zoom_pct = 50.0;
        let mut s = e.frames[0].1.settings.clone();
        s.tools = vec![Tool::IrDust, Tool::SoftDust, Tool::MultiExposure];
        s.me_on = true;
        let chain = build::chain(
            &s,
            export_target(&e, true, true),
            Some(4.0),
            &e.film_db,
            &e.slide_db,
        );
        assert_eq!(chain.dust.unwrap().dpi, 1600);
        assert_eq!(chain.soft_dust.unwrap().dpi, 1600);
        assert_eq!(chain.multi_exposure.unwrap().dpi, 1600);
    }

    #[test]
    fn wrong_sized_infrared_does_not_hide_valid_sibling() {
        let dir = tempfile::tempdir().unwrap();
        let paths = [
            dir.path().join("scan_ir.tif"),
            dir.path().join("scan-ir.tif"),
        ];
        for (path, width) in paths.iter().zip([4, 8]) {
            fileout::save_tiff16(path, &Image16::new(width, 6, 1), 2400).unwrap();
        }
        let ir = sibling_ir(&paths, (8, 6)).unwrap();
        assert_eq!(ir.width(), 8);
        assert!(sibling_ir(&paths, (8, 5)).is_none());
    }

    #[test]
    fn turned_frame_comes_out_straight_at_its_own_size() {
        let files = run_angle(Depth::Bits48, FileType::Tiff, false, 6.0);
        let a = fileout::load_tiff16(&files[0]).unwrap();
        // same size as the unturned frame: 600 ppi from 1200, then a quarter turn
        assert_eq!((a.width(), a.height()), (72, 108));
    }

    #[test]
    fn raw_ir_writes_sibling_ir_and_dng_writes() {
        let files = run(Depth::Raw48Ir, FileType::Tiff, true);
        // 2 main TIFFs + 2 separate `<name>_ir.tif` infrared files.
        assert_eq!(files.len(), 4);
        let ir_files: Vec<_> = files
            .iter()
            .filter(|p| {
                p.file_stem()
                    .and_then(|s| s.to_str())
                    .is_some_and(|s| s.ends_with("_ir"))
            })
            .collect();
        assert_eq!(ir_files.len(), 2);
        let ir_im = fileout::load_tiff16(ir_files[0]).unwrap();
        assert_eq!(ir_im.channels(), 1);
        // 48 Bit RAW with IR Dust on also scans the infrared: it is saved, not dropped.
        let raw_dust = run(Depth::Raw48, FileType::Tiff, true);
        assert_eq!(raw_dust.len(), 4);
        // DNG RAW + IR writes its infrared as a sibling `_ir.dng` (output spec §6 Q8),
        // which opening the DNG reads back as the infrared plane
        let dng_files = run(Depth::Raw48Ir, FileType::Dng, true);
        assert_eq!(dng_files.len(), 4);
        assert!(dng_files.iter().all(|p| p.extension().unwrap() == "dng"));
        let ir_dng = dng_files
            .iter()
            .find(|p| {
                p.file_stem()
                    .and_then(|s| s.to_str())
                    .is_some_and(|s| s.ends_with("_ir"))
            })
            .expect("an _ir.dng is written");
        assert_eq!(load_plane(ir_dng).unwrap().channels(), 1);
        let main_dng = dng_files
            .iter()
            .find(|p| !p.to_string_lossy().ends_with("_ir.dng"))
            .unwrap();
        let reg = filein::DecoderRegistry::new_builtin();
        let src = load(main_dng, &reg, filein::WhiteBalanceMode::AsShot).unwrap();
        assert!(
            src.ir.is_some(),
            "the _ir.dng is found as the infrared plane"
        );
        let files = run(Depth::Bits48, FileType::Dng, false);
        assert!(files[0].extension().unwrap() == "dng");
        let files = run(Depth::Bits48, FileType::Png, false);
        assert!(files[0].extension().unwrap() == "png");
        let files = run(Depth::To24, FileType::Jpeg, false);
        assert!(files[0].extension().unwrap() == "jpg");
        let files = run(Depth::Bits48, FileType::Psd, false);
        assert!(files[0].extension().unwrap() == "psd");
    }

    #[test]
    fn jpeg2000_and_pdf_export_at_16_and_8_bits() {
        for depth in [Depth::Bits48, Depth::To24] {
            let files = run(depth, FileType::Jpeg2000, false);
            assert_eq!(files[0].extension().unwrap(), "jp2");
            let b = std::fs::read(&files[0]).unwrap();
            assert_eq!(&b[4..8], b"jP  ", "JP2 signature box");
            let files = run(depth, FileType::Pdf, false);
            assert_eq!(files[0].extension().unwrap(), "pdf");
            let b = std::fs::read(&files[0]).unwrap();
            assert!(b.starts_with(b"%PDF-1.5") && b.ends_with(b"%%EOF\n"));
            let bpc = if depth == Depth::Bits48 { "16" } else { "8" };
            let needle = format!("/BitsPerComponent {bpc}");
            assert!(b.windows(needle.len()).any(|w| w == needle.as_bytes()));
        }
    }

    #[test]
    fn orient_rgb_matches_rotation_stage() {
        let (w, h) = (5u32, 3u32);
        let mut im16 = Image16::new(w, h, 3);
        let mut rgb8 = Vec::with_capacity((w * h * 3) as usize);
        for y in 0..h {
            for x in 0..w {
                let r = (x * 40 + 10) as u8;
                let g = (y * 70 + 20) as u8;
                let b = ((x + y) * 25 + 5) as u8;
                rgb8.extend_from_slice(&[r, g, b]);
                let i = ((y * w + x) * 3) as usize;
                im16.data_mut()[i] = u16::from(r) * 257;
                im16.data_mut()[i + 1] = u16::from(g) * 257;
                im16.data_mut()[i + 2] = u16::from(b) * 257;
            }
        }
        for turns in 0..4 {
            for flip_h in [false, true] {
                for flip_v in [false, true] {
                    let o = Orientation {
                        turns,
                        flip_h,
                        flip_v,
                    };
                    let (got, dw, dh) = orient_rgb(&rgb8, w as usize, h as usize, o);
                    let want = build::rotation(o).apply(&im16);
                    assert_eq!((dw as u32, dh as u32), (want.width(), want.height()));
                    let want8: Vec<u8> = want.data().iter().map(|&v| (v >> 8) as u8).collect();
                    assert_eq!(got, want8, "mismatch for {o:?}");
                }
            }
        }
    }

    #[test]
    fn live_view_over_preserves_backdrop_for_unscanned_rows() {
        // TC-01: unscanned rows (zeroed in RawPass snapshot) must keep the backdrop instead
        // of blanking to black.
        let bg = egui::ColorImage::from_rgb([4, 4], &[120u8; 4 * 4 * 3]);
        let raw = Image16::new(4, 4, 3); // all zeros = nothing scanned yet
        let out = live_view_over(&raw, 0, true, 16, Orientation::default(), Some(&bg));
        assert_eq!(out.size, [4, 4]);
        assert!(
            out.pixels
                .iter()
                .all(|p| p.r() == 120 && p.g() == 120 && p.b() == 120)
        );
    }

    #[test]
    fn backdrop_is_scaled_smoothly_not_in_blocks() {
        // a 2 × 1 backdrop (black, white) enlarged to 16 × 8: bilinear scaling gives a
        // ramp of greys between them; nearest-neighbour gave two flat blocks
        let bg = egui::ColorImage::from_rgb([2, 1], &[0, 0, 0, 255, 255, 255]);
        let raw = Image16::new(16, 8, 3);
        let out = live_view_over(&raw, 0, false, 16, Orientation::default(), Some(&bg));
        assert_eq!(out.size, [16, 8]);
        let row: Vec<u8> = (0..16).map(|x| out.pixels[x].r()).collect();
        assert_eq!((row[0], row[15]), (0, 255), "{row:?}");
        let greys = row.iter().filter(|&&v| v > 10 && v < 245).count();
        assert!(greys >= 6, "{row:?}");
        assert!(row.windows(2).all(|w| w[0] <= w[1]), "{row:?}");
    }

    #[test]
    fn batch_export_grayscale_writes_single_channel() {
        // TC-11: grayscale depths produce 1-channel TIFFs.
        let files = run(Depth::Gray8, FileType::Tiff, false);
        let im = fileout::load_tiff16(&files[0]).unwrap();
        assert_eq!(im.channels(), 1);
        assert!(im.data().iter().all(|v| v % 257 == 0));
    }

    #[test]
    fn jpeg_never_skips_negative_inversion_or_ir_dust_even_if_depth_was_raw() {
        let dir = std::env::temp_dir().join(format!("gui-jpg-neg-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let (w, h) = (128u32, 128u32);
        // Smooth dark negative with aligned dust specks visible in both RGB and IR so IR
        // registration aligns and both negative inversion and IR dust removal execute.
        let mut raw_data = Vec::with_capacity((w * h * 3) as usize);
        let mut ir_data = vec![45_000u16; (w * h) as usize];
        for y in 0..h {
            for x in 0..w {
                let base = 10_000 + (x as u16) * 40 + (y as u16) * 20;
                raw_data.extend([base, base / 2, base / 3]);
            }
        }
        for &(cx, cy) in &[(32usize, 32usize), (64, 64), (96, 96)] {
            for dy in 0..4 {
                for dx in 0..4 {
                    let x = cx + dx;
                    let y = cy + dy;
                    let i = (y * w as usize + x) * 3;
                    raw_data[i] = 1_000;
                    raw_data[i + 1] = 1_000;
                    raw_data[i + 2] = 1_000;
                    ir_data[y * w as usize + x] = 4_000;
                }
            }
        }
        let raw = Image16::from_vec(w, h, 3, raw_data).unwrap();
        let ir = Image16::from_vec(w, h, 1, ir_data).unwrap();
        let mut settings = FrameSettings {
            image_type: ImageType::Negative,
            neg_auto: false,
            file_type: FileType::Jpeg,
            depth: Depth::Raw48, // deliberately RAW to test defense-in-depth
            ..Default::default()
        };
        settings.open(Tool::IrDust);
        let frame = Frame {
            rect: [0.0, 0.0, 1.0, 1.0],
            angle: 0.0,
            name: "neg_jpg".into(),
            queued: true,
            settings,
        };
        let e = Export {
            frames: vec![(0, frame)],
            full: Arc::new(raw),
            ir: Some(Arc::new(ir)),
            long: None,
            dpi: 600,
            from_scanner: false,
            origin: Origin::default(),
            holder: Holder::Film,
            output: Output {
                name: "neg_jpg".into(),
                folder: dir.clone(),
                ppi: 600,
                embed_profile: false,
                ..Default::default()
            },
            orientation: Orientation::default(),
            film_db: Arc::new(imgproc::negative::db::FilmProfileDb::new()),
            slide_db: Arc::new(imgproc::slidefilm::SlideProfileDb::new()),
        };
        let (tx, _rx) = channel();
        let (_, paths) = export(
            None,
            e,
            &tx,
            &egui::Context::default(),
            &AtomicBool::new(false),
        )
        .unwrap();
        assert_eq!(paths.len(), 1);
        let bytes = std::fs::read(&paths[0]).unwrap();
        assert_eq!(&bytes[..2], &[0xFF, 0xD8], "valid JPEG");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn batch_export_uses_per_frame_file_types_and_emits_filtered_status_preview() {
        let dir = std::env::temp_dir().join(format!("gui-perframe-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let full = Arc::new(strip());
        let db = Arc::new(imgproc::negative::db::FilmProfileDb::new());

        let mut f1 = Frame::default_for_area();
        f1.name = "frame_tif".into();
        f1.settings.file_type = FileType::Tiff;
        f1.settings.depth = Depth::Bits48;

        let mut f2 = Frame::default_for_area();
        f2.name = "frame_jpg".into();
        f2.rect = [0.1, 0.1, 0.5, 0.6];
        f2.settings.file_type = FileType::Jpeg;
        f2.settings.depth = Depth::To24;
        f2.settings.image_type = ImageType::Negative;
        f2.settings.neg_levels = crate::build::negative_levels(&full, &f2.settings, &db, None);

        let e = Export {
            frames: vec![(0, f1), (1, f2)],
            full,
            ir: None,
            long: None,
            dpi: 600,
            from_scanner: false,
            origin: Origin::default(),
            holder: Holder::Film,
            output: Output {
                name: "batch".into(),
                folder: dir.clone(),
                ppi: 600,
                zoom_pct: 100.0,
                embed_profile: false,
                ..Default::default()
            },
            orientation: Orientation::default(),
            film_db: db,
            slide_db: Arc::new(imgproc::slidefilm::SlideProfileDb::new()),
        };
        let (tx, rx) = channel();
        let (_, paths) = export(
            None,
            e,
            &tx,
            &egui::Context::default(),
            &AtomicBool::new(false),
        )
        .unwrap();
        assert_eq!(paths.len(), 2);
        assert_eq!(paths[0].extension().unwrap(), "tif");
        assert_eq!(paths[1].extension().unwrap(), "jpg");

        let previews = rx
            .try_iter()
            .filter(|m| matches!(m, Msg::Live { main: false, .. }))
            .count();
        assert_eq!(
            previews, 2,
            "each exported frame should publish a processed status preview"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn second_format_is_saved_in_its_subfolder() {
        let dir = std::env::temp_dir().join(format!("gui-second-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut f = Frame::default_for_area();
        f.name = "both".into();
        f.settings.file_type = FileType::Tiff;
        f.settings.depth = Depth::Bits48;
        f.settings.second_file_type = Some(FileType::Jpeg);
        assert_eq!(f.settings.file_types_label(), "TIFF, JPEG");
        let e = Export {
            frames: vec![(0, f)],
            full: Arc::new(strip()),
            ir: None,
            long: None,
            dpi: 600,
            from_scanner: false,
            origin: Origin::default(),
            holder: Holder::Film,
            output: Output {
                name: "x".into(),
                folder: dir.clone(),
                ppi: 600,
                embed_profile: false,
                second_in_subfolder: true,
                ..Default::default()
            },
            orientation: Orientation::default(),
            film_db: Arc::new(imgproc::negative::db::FilmProfileDb::new()),
            slide_db: Arc::new(imgproc::slidefilm::SlideProfileDb::new()),
        };
        let (tx, _rx) = channel();
        let (_, paths) = export(
            None,
            e,
            &tx,
            &egui::Context::default(),
            &AtomicBool::new(false),
        )
        .unwrap();
        assert_eq!(paths.len(), 2, "{paths:?}");
        assert!(paths.contains(&dir.join("both.tif")), "{paths:?}");
        let jpg = dir.join("JPEG").join("both.jpg");
        assert!(paths.contains(&jpg), "{paths:?}");
        // a real JPEG (SOI marker) beside a 16-bit TIFF of the same scan
        let bytes = std::fs::read(&jpg).unwrap();
        assert_eq!(&bytes[..2], &[0xFF, 0xD8]);
        assert!(fileout::load_tiff16(&dir.join("both.tif")).is_ok());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// End to end on the real 35 mm holder prescan (output spec §5f): Auto finds each
    /// Portra frame's base on the bare film around it, the frame is saved as 48 Bit RAW
    /// (TIFF and DNG) cropped inside the picture, and opening the file gives back the base,
    /// which the file alone no longer shows. Needs the untracked hardware data:
    /// `SCANNERCRAFT_TESTDATA=<repo>/testdata cargo test -p gui raw_negative_film_base_end_to_end -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn raw_negative_film_base_end_to_end() {
        use fileout::film_base::FilmBaseState;
        use imgproc::negative::base::{self, FrameRect, State};
        let root =
            std::env::var("SCANNERCRAFT_TESTDATA").unwrap_or_else(|_| "../../testdata".into());
        let dir_in = std::path::Path::new(&root).join("hw-2026-11-21");
        let tif = dir_in.join("prescan_35mm_holder_160ppi_raw16.tif");
        let meta: crate::persist::CachedPrescanMeta = ron::from_str(
            &std::fs::read_to_string(dir_in.join("prescan_35mm_holder_160ppi_raw16.ron")).unwrap(),
        )
        .unwrap();
        let wb = filein::WhiteBalanceMode::AsShot;
        let src = load(&tif, &filein::DecoderRegistry::new_builtin(), wb).unwrap();
        assert!(src.film_base.is_none(), "the prescan itself has no block");
        let full = src.full.clone();
        let (pw, ph) = (full.width(), full.height());
        let px_per_mm = f64::from(meta.dpi) / 25.4;
        let rect = |f: &Frame| FrameRect {
            x0: f64::from(f.rect[0].min(f.rect[2])) * f64::from(pw),
            y0: f64::from(f.rect[1].min(f.rect[3])) * f64::from(ph),
            x1: f64::from(f.rect[0].max(f.rect[2])) * f64::from(pw),
            y1: f64::from(f.rect[1].max(f.rect[3])) * f64::from(ph),
            angle_deg: f64::from(f.angle),
        };
        let db = Arc::new(crate::build::load_base_film_db());
        let out_dir =
            std::env::temp_dir().join(format!("gui-film-base-e2e-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&out_dir);
        // Portra 400 is the bottom row on the holder: the leftmost column of the prescan
        let portra: Vec<usize> = (0..meta.frames.len())
            .filter(|&i| meta.frames[i].rect[0].min(meta.frames[i].rect[2]) < 0.1)
            .collect();
        assert_eq!(portra.len(), 6);
        let mut checked = 0;
        for &i in &portra {
            let f = &meta.frames[i];
            let mut s = FrameSettings {
                image_type: ImageType::Negative,
                depth: Depth::Raw48,
                tools: vec![],
                neg_levels: None,
                ..f.settings.clone()
            };
            // as App::refresh_negative_levels_of: in-frame levels, then the base around it
            let (x, y, w, h) = f.pixels(pw, ph);
            let crop = full.crop(x, y, w, h);
            let inframe = crate::build::negative_levels(&crop, &s, &db, None).unwrap();
            let others: Vec<_> = meta
                .frames
                .iter()
                .enumerate()
                .filter(|&(j, _)| j != i)
                .map(|(_, o)| rect(o))
                .collect();
            let r = base::find(&full, &rect(f), &others, px_per_mm, Some(inframe.white));
            let sides = match r.state {
                State::Found { sides } => sides,
                State::OneSide => 1,
                State::NotFound => 0,
            };
            let Some(b) = r.base else {
                println!("{}: no base found, skipped", f.name);
                continue;
            };
            s.neg_base = crate::state::FilmBase {
                source: crate::state::BaseSource::Auto { sides },
                value: Some(b),
                frame_clear: Some(inframe.white),
                readings: r.used.len() as u32,
                ..Default::default()
            };
            s.neg_levels = crate::build::negative_levels(&crop, &s, &db, Some(b));
            // crop well inside the picture: 20 % off every side
            let (x0, y0) = (f.rect[0].min(f.rect[2]), f.rect[1].min(f.rect[3]));
            let (x1, y1) = (f.rect[0].max(f.rect[2]), f.rect[1].max(f.rect[3]));
            let (dx, dy) = ((x1 - x0) * 0.2, (y1 - y0) * 0.2);
            for ft in [FileType::Tiff, FileType::Dng] {
                let mut fr = f.clone();
                fr.rect = [x0 + dx, y0 + dy, x1 - dx, y1 - dy];
                fr.settings = FrameSettings {
                    file_type: ft,
                    ..s.clone()
                };
                let folder = out_dir.join(format!("{}-{}", i, ft.ext()));
                let e = Export {
                    frames: vec![(i, fr)],
                    full: full.clone(),
                    ir: None,
                    long: None,
                    dpi: meta.dpi,
                    from_scanner: false,
                    origin: Origin::default(),
                    holder: Holder::Film,
                    output: Output {
                        name: "neg".into(),
                        folder: folder.clone(),
                        ppi: meta.dpi,
                        zoom_pct: 100.0,
                        ..Default::default()
                    },
                    orientation: meta.orientation,
                    film_db: db.clone(),
                    slide_db: Arc::new(imgproc::slidefilm::SlideProfileDb::new()),
                };
                let (tx, _rx) = channel();
                let (_, saved) = export(
                    None,
                    e,
                    &tx,
                    &egui::Context::default(),
                    &AtomicBool::new(false),
                )
                .unwrap();
                let opened = load(&saved[0], &filein::DecoderRegistry::new_builtin(), wb).unwrap();
                let fb = opened.film_base.as_ref().expect("film base block");
                assert_eq!(fb.state, FilmBaseState::Auto);
                assert_eq!(fb.sides, sides);
                let got = fb.base.as_ref().unwrap();
                for c in 0..3 {
                    assert!((got[c] - b[c]).abs() < 1e-6, "{} channel {c}", f.name);
                }
                // what the opened file alone gives: its clearest in-frame level
                let alone = crate::build::negative_levels(&opened.full, &s, &db, None).unwrap();
                println!(
                    "{} {}: saved base {:.1} / {:.1} / {:.1} % ({} readings, {} sides); \
                     the cropped file alone would give {:.1} / {:.1} / {:.1} %",
                    f.name,
                    ft.ext(),
                    got[0] * 100.0,
                    got[1] * 100.0,
                    got[2] * 100.0,
                    fb.readings,
                    fb.sides,
                    alone.white[0] * 100.0,
                    alone.white[1] * 100.0,
                    alone.white[2] * 100.0,
                );
                checked += 1;
            }
        }
        assert!(checked >= 10, "{checked} files checked");
        println!("files in {}", out_dir.display());
    }

    /// Release benchmark for Software Dust & preview compose on a 2400 ppi file:
    /// `SCANNERCRAFT_BENCH_RAW="testdata/slide_raw-2026-11-26/Test Image 1 RAW.tif" cargo test --release -p gui bench_soft_dust_2400 -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn bench_soft_dust_2400() {
        let path = std::env::var("SCANNERCRAFT_BENCH_RAW")
            .unwrap_or_else(|_| "../../testdata/slide_raw-2026-11-26/Test Image 1 RAW.tif".into());
        let path = std::path::Path::new(&path);
        let t0 = Instant::now();
        let raw = fileout::load_tiff16(path).expect("load bench raw");
        let dpi = fileout::tiff_dpi(path).unwrap_or(2400);
        println!(
            "Loaded {} ({}x{}, {} ch, {} ppi) in {:.1?}",
            path.display(),
            raw.width(),
            raw.height(),
            raw.channels(),
            dpi,
            t0.elapsed()
        );
        let raw = Arc::new(raw);
        let db = imgproc::negative::db::FilmProfileDb::new();
        let sdb = imgproc::slidefilm::SlideProfileDb::new();

        // 1. Cold analyze() (Tier 3 target)
        let t_analyze = Instant::now();
        let cands =
            imgproc::softdust::analyze(&raw, true, false, imgproc::softdust::Polarity::Auto, dpi);
        println!(
            "[Tier 3] cold softdust::analyze(): {:.1?} ({} candidates)",
            t_analyze.elapsed(),
            cands.items().len()
        );

        // 2. Warm Mark mode: cands.apply + paint_marks (Tier 1 target)
        let mut s = FrameSettings {
            image_type: ImageType::Positive,
            auto: true,
            soft_dust_mode: crate::state::SoftDustMode::Mark,
            soft_dust_detection: 10,
            soft_dust_size: 3,
            soft_dust_extension: 3,
            ..Default::default()
        };
        s.open(Tool::SoftDust);
        let target = Target {
            dpi,
            scale: 1.0,
            has_ir: false,
            has_long: false,
            detail_tools: true,
        };
        let base = pipeline::chain::Chain {
            tone_input: build::tone_input(&s, &db),
            ..Default::default()
        };
        let (w, h) = (raw.width(), raw.height());

        // Prime compose + analyze_cached with Detection=10
        let mut cache = PreviewCache::default();
        let job_mark_10 = PreviewJob {
            generation: 1,
            area: [0.0, 0.0, 1.0, 1.0],
            raw: raw.clone(),
            ir: None,
            long: None,
            base: base.clone(),
            frames: vec![FrameJob {
                rect: (0, 0, w, h),
                obb: None,
                chain: build::chain(&s, target, None, &db, &sdb),
            }],
            rotation: Rotation::default(),
        };
        let t_prime = Instant::now();
        let _ = compose(&job_mark_10, &mut cache).unwrap();
        println!(
            "[Cold] compose() Mark det=10 (first run): {:.1?}",
            t_prime.elapsed()
        );

        // Warm slider drag in Mark mode: Detection 10 -> 14, Extension 3 -> 6
        s.soft_dust_detection = 14;
        s.soft_dust_extension = 6;
        let chain_mark_14 = build::chain(&s, target, None, &db, &sdb);
        let t_chain_mark = Instant::now();
        let (proc_mark, rep_mark) = chain_mark_14.run(&raw, None).unwrap();
        println!(
            "[Tier 1/2] warm Chain::run() Mark det=14 ext=6: {:.1?} (defects={:?}, stages={:?})",
            t_chain_mark.elapsed(),
            rep_mark.soft_dust,
            rep_mark.stages
        );

        let job_mark_14 = PreviewJob {
            generation: 2,
            area: [0.0, 0.0, 1.0, 1.0],
            raw: raw.clone(),
            ir: None,
            long: None,
            base: base.clone(),
            frames: vec![FrameJob {
                rect: (0, 0, w, h),
                obb: None,
                chain: chain_mark_14,
            }],
            rotation: Rotation::default(),
        };
        let t_compose_mark = Instant::now();
        let _ = compose(&job_mark_14, &mut cache).unwrap();
        println!(
            "[Tier 1/2] warm compose() Mark det=14 ext=6 (incl. display_image): {:.1?}",
            t_compose_mark.elapsed()
        );
        drop(proc_mark);

        // Warm slider drag in Correct mode: Detection 14, Extension 6
        s.soft_dust_mode = crate::state::SoftDustMode::Correct;
        let chain_corr = build::chain(&s, target, None, &db, &sdb);
        let t_chain_corr = Instant::now();
        let (_, rep_corr) = chain_corr.run(&raw, None).unwrap();
        println!(
            "[Tier 1] warm Chain::run() Correct det=14 ext=6: {:.1?} (defects={:?}, stages={:?})",
            t_chain_corr.elapsed(),
            rep_corr.soft_dust,
            rep_corr.stages
        );
    }
}
