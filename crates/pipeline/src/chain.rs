//! The filter chain, in the order of `research/pipeline-order.md` (
//! "order spec" §1, §1.2):
//!
//! tone input (negative inversion, or gamma for positives) → infrared dust removal →
//! software dust removal → input color management → color-to-grey → gradation (with
//! the automatics) → gamma correction → basic tone (our addition: exposure, contrast,
//! highlights, shadows, whites, blacks) → shadow recovery → saturation → selective color
//! (up to 4 layers) → sharpening → classic grain reduction → clone tool (spot retouch) →
//! output color management.
//!
//! Run-time stages around the chain (order spec §1.1): scaling to the wanted pixel size
//! first, then final scaling to a fixed output size and rotation last. Both scalings use
//! interpolation mode 4 (Lanczos-3).
//!
//! Multi-exposure merge (step 1) runs after the front scaling, before the tone input.
//!
//! Stages not used here: descreening and the AI stages.

use std::time::{Duration, Instant};

use colormgmt::CmsSettings;
use imgproc::Image16;
use imgproc::brush::BrushMask;
use imgproc::clone::{self, CloneStamp};
use imgproc::color::{ColorToGray, MaskShape, Saturation, SelectiveColor, rasterize_mask};
use imgproc::dust;
use imgproc::geometry::{self, Kernel, Rotation};
use imgproc::grain::GrainReduction;
use imgproc::multiexp::MultiExposure;
use imgproc::negative;
use imgproc::shadows::ShadowRecovery;
use imgproc::sharpen::Sharpen;
use imgproc::softdust;
use imgproc::tone::{
    self,
    auto::{AutoOptions, AutoResult},
    gradation::Gradation,
};
use log::info;

#[derive(Debug, thiserror::Error)]
pub enum ChainError {
    #[error("dust removal: {0}")]
    Dust(#[from] dust::Error),
    #[error("color management: {0}")]
    Cms(#[from] colormgmt::Error),
    #[error("{0}")]
    Input(&'static str),
}

/// The tone stage that turns raw scanner data into an encoded image (order spec step 3).
#[derive(Debug, Clone)]
pub enum ToneInput {
    /// Color-negative inversion with orange-mask removal.
    Negative {
        settings: negative::Settings,
        profile: Box<negative::Profile>,
    },
    /// Positives: plain gamma from `gamma_in` (1.0 = linear raw data) to `gamma_out`.
    Gamma { gamma_in: f64, gamma_out: f64 },
    /// Leave the data as it is.
    None,
}

/// Parametric normalised region mask `(shape, [x0, y0, x1, y1], invert)`.
pub type RegionMaskSpec = (MaskShape, [f32; 4], bool);

/// One frame's filter settings. `None` / empty switches a stage off.
#[derive(Debug, Clone)]
pub struct Chain {
    /// Resize the scan to this pixel size first (the scanner cannot deliver every
    /// resolution exactly). The infrared plane is resized alike [I].
    pub scale_to: Option<(u32, u32)>,
    /// Merge a long-exposure pass into the scan (needs the long pass).
    pub multi_exposure: Option<MultiExposure>,
    pub tone_input: ToneInput,
    /// Slide film color from the film's dye spectra, on the linear raw data just before
    /// the tone input (color adjust spec §3b). Scanner greys stay grey.
    pub film_color: Option<FilmColor>,
    /// Needs the infrared plane.
    pub dust: Option<dust::Settings>,
    /// Optional parametric region mask for IR dust removal `(shape, [x0,y0,x1,y1], invert)`.
    pub dust_region: Option<RegionMaskSpec>,
    /// Software dust removal without IR (B&W silver film, positive slide film, prints; step 5).
    pub soft_dust: Option<softdust::Settings>,
    /// Software dust removal's dust brush (software dust spec §4b), frame-local.
    pub soft_dust_brush: Option<BrushMask>,
    /// Infrared dust removal's dust brush (infrared dust removal spec §6.5), frame-local;
    /// combined with `dust_region`.
    pub dust_brush: Option<BrushMask>,
    pub cms_in: Option<CmsSettings>,
    pub gradation: Option<Gradation>,
    /// Run the automatics on the image entering the gradation stage and merge the result
    /// into its settings (tone spec §2.8).
    pub auto_tone: Option<AutoOptions>,
    /// (gamma in, gamma out).
    pub gamma_correction: Option<(f64, f64)>,
    /// Basic tone: Exposure, Contrast, Highlights, Shadows, Whites, Blacks (our addition,
    /// step 11a, before shadow recovery and saturation).
    pub basic: Option<imgproc::basic::BasicTone>,
    pub shadows: Option<ShadowRecovery>,
    pub saturation: Option<Saturation>,
    /// Up to four layers, each with an optional mask (one byte per pixel).
    pub selective: Vec<(SelectiveColor, Option<Vec<u8>>)>,
    /// Up to four layers with parametric normalised region masks `(shape, [x0,y0,x1,y1], invert)`.
    pub selective_regions: Vec<(SelectiveColor, Option<RegionMaskSpec>)>,
    /// Color-to-grey B&W channel mixer (step 8a: after input color management, before
    /// gradation; order spec §1).
    pub color_to_gray: Option<ColorToGray>,
    /// Curves: region, composite and channel point curves with Refine Saturation (curves
    /// spec §3, our addition), after the Picture Settings and selective color.
    pub curves: Option<imgproc::curves::Curves>,
    pub sharpen: Option<Sharpen>,
    pub grain: Option<GrainReduction>,
    /// Manual spot-retouch / clone-stamp strokes (frame-local normalised coords).
    pub clone_stamps: Vec<CloneStamp>,
    pub cms_out: Option<CmsSettings>,
    /// Resize the finished image to a fixed output size.
    pub final_size: Option<(u32, u32)>,
    /// Quarter turns, fine angle and flips, applied last.
    pub rotation: Option<Rotation>,
}

/// Interpolation used by the run-time scaling stages (order spec §1.1: mode 4).
pub const RUNTIME_KERNEL: Kernel = Kernel::Lanczos3;

/// Slide film color (color adjust spec §3b).
#[derive(Debug, Clone, PartialEq)]
pub struct FilmColor {
    /// Spectral dye density curves `[cyan, magenta, yellow]`, 400..750 nm in 5 nm steps.
    pub dyes: [[f32; imgproc::slidefilm::N]; 3],
    /// Mix of film color and input, 0..1.
    pub strength: f32,
    /// Width of the modelled scanner channels in nm.
    pub channel_fwhm_nm: f64,
    /// An embedded input profile used instead of the dye model: the file's RGB is converted
    /// exactly to linear sRGB at this stage (file input spec §5a).
    pub input_profile: Option<EmbeddedProfile>,
    /// For a scanner-class input profile: the positive gamma `(in, out)` applied before the
    /// conversion, because such profiles describe the scan after the gamma (§5a).
    pub pre_gamma: Option<(f64, f64)>,
}

/// The ICC profile embedded in an opened file, with a content hash for cache keys (its
/// `Debug` prints only the hash, so chain keys stay short).
#[derive(Clone)]
pub struct EmbeddedProfile {
    pub key: u64,
    pub icc: std::sync::Arc<Vec<u8>>,
    /// ICC device class `scnr` (an input-device profile, such as a scanner's).
    pub scanner_class: bool,
}

impl EmbeddedProfile {
    pub fn new(icc: Vec<u8>) -> Self {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        icc.hash(&mut h);
        let scanner_class = icc.get(12..16) == Some(b"scnr".as_slice());
        Self {
            key: h.finish(),
            icc: std::sync::Arc::new(icc),
            scanner_class,
        }
    }
}

impl std::fmt::Debug for EmbeddedProfile {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "EmbeddedProfile({:016x})", self.key)
    }
}

impl PartialEq for EmbeddedProfile {
    fn eq(&self, other: &Self) -> bool {
        self.key == other.key
    }
}

impl FilmColor {
    pub fn from_profile(profile: &imgproc::slidefilm::SlideProfile, strength: f32) -> Self {
        Self {
            dyes: profile.dyes,
            strength,
            channel_fwhm_nm: profile.channel_fwhm_nm,
            input_profile: None,
            pre_gamma: None,
        }
    }

    /// The film color stage converting through an embedded input profile instead.
    /// `pre_gamma`: the positive gamma to apply first, for a scanner-class profile.
    pub fn from_embedded(p: EmbeddedProfile, pre_gamma: Option<(f64, f64)>) -> Self {
        Self {
            dyes: [[0.0; imgproc::slidefilm::N]; 3],
            strength: 1.0,
            channel_fwhm_nm: 0.0,
            input_profile: Some(p),
            pre_gamma,
        }
    }

    pub fn cache_key(&self) -> u64 {
        match &self.input_profile {
            Some(p) => p.key,
            None => imgproc::slidefilm::dye_cache_key(&self.dyes, self.channel_fwhm_nm),
        }
    }

    /// The dye model's table (not used when an embedded profile takes this stage).
    pub fn lut(&self) -> std::sync::Arc<imgproc::slidefilm::DyeLut> {
        imgproc::slidefilm::DyeLut::cached(&self.dyes, self.channel_fwhm_nm)
    }
}

impl Default for Chain {
    fn default() -> Self {
        Self {
            scale_to: None,
            multi_exposure: None,
            tone_input: ToneInput::None,
            film_color: None,
            dust: None,
            dust_region: None,
            soft_dust: None,
            soft_dust_brush: None,
            dust_brush: None,
            cms_in: None,
            gradation: None,
            auto_tone: None,
            gamma_correction: None,
            basic: None,
            shadows: None,
            saturation: None,
            selective: Vec::new(),
            selective_regions: Vec::new(),
            color_to_gray: None,
            curves: None,
            sharpen: None,
            grain: None,
            clone_stamps: Vec::new(),
            cms_out: None,
            final_size: None,
            rotation: None,
        }
    }
}

/// What a run did.
#[derive(Debug, Default)]
pub struct Report {
    pub stages: Vec<(&'static str, Duration)>,
    pub dust: Option<(i32, i32, usize)>,
    /// Infrared alignment found no offset and (0, 0) was used instead.
    pub dust_offset_fallback: bool,
    pub soft_dust: Option<usize>,
    /// Multi-exposure: long-pass offset and blend band.
    pub multi_exposure: Option<((i32, i32), (u16, u16))>,
    pub auto_tone: Option<AutoResult>,
}

/// Inverse of a monotone table: for each output level, the input level whose output is
/// nearest (ties to the lower input).
pub fn invert_monotone(t: &[u16]) -> Vec<u16> {
    let n = t.len();
    let rising = t[n - 1] >= t[0];
    let key = |i: usize| if rising { t[i] } else { t[n - 1 - i] };
    (0..=u16::MAX)
        .map(|o| {
            // first position whose key ≥ o
            let (mut lo, mut hi) = (0usize, n);
            while lo < hi {
                let mid = (lo + hi) / 2;
                if key(mid) < o {
                    lo = mid + 1;
                } else {
                    hi = mid;
                }
            }
            let pick = if lo == n {
                n - 1
            } else if lo > 0 && o - key(lo - 1) < key(lo) - o {
                lo - 1
            } else {
                lo
            };
            (if rising { pick } else { n - 1 - pick }) as u16
        })
        .collect()
}

fn timed<T>(rep: &mut Report, name: &'static str, f: impl FnOnce() -> T) -> T {
    let t = Instant::now();
    let r = f();
    let d = t.elapsed();
    info!("{name}: {d:.1?}");
    rep.stages.push((name, d));
    r
}

impl Chain {
    /// Run the chain on a raw RGB scan, with the infrared plane if dust removal is on.
    pub fn run(
        &self,
        raw: &Image16,
        ir: Option<&Image16>,
    ) -> Result<(Image16, Report), ChainError> {
        self.run_with_long(raw, ir, None)
    }

    /// Run with the long-exposure pass for multi-exposure.
    pub fn run_with_long(
        &self,
        raw: &Image16,
        ir: Option<&Image16>,
        long: Option<&Image16>,
    ) -> Result<(Image16, Report), ChainError> {
        let mut rep = Report::default();

        // run-time scaling at the front
        let scaled;
        let scaled_ir;
        let (raw, ir) = match self.scale_to {
            Some((w, h)) if (w, h) != (raw.width(), raw.height()) => {
                scaled = timed(&mut rep, "scaling", || {
                    geometry::scale(raw, w, h, RUNTIME_KERNEL)
                });
                scaled_ir = ir.map(|i| geometry::scale(i, w, h, RUNTIME_KERNEL));
                (&scaled, scaled_ir.as_ref())
            }
            _ => (raw, ir),
        };

        // step 1: multi-exposure merge, on raw data
        let merged;
        let raw = match &self.multi_exposure {
            Some(me) => {
                let long = long.ok_or(ChainError::Input("multi-exposure needs the long pass"))?;
                let scaled_long;
                let long = if (long.width(), long.height()) != (raw.width(), raw.height()) {
                    scaled_long = geometry::scale(long, raw.width(), raw.height(), RUNTIME_KERNEL);
                    &scaled_long
                } else {
                    long
                };
                let m = timed(&mut rep, "multi-exposure", || me.merge(raw, long))
                    .ok_or(ChainError::Input("long pass does not match the scan"))?;
                info!(
                    "multi-exposure: factor {:.2} (per channel {:.3} {:.3} {:.3}), long-pass offset {:?}, blend band {:?}",
                    me.factor, m.factors[0], m.factors[1], m.factors[2], m.offset, m.band
                );
                rep.multi_exposure = Some((m.offset, m.band));
                merged = m.image;
                &merged
            }
            None => raw,
        };

        // the scan before the color stage: dust removal aligns and fits on it
        let scan_raw = raw;

        // step 2b (ours): slide film color on linear data (color adjust spec §3b)
        let film_colored;
        let raw = match &self.film_color {
            Some(fc) => {
                film_colored = timed(&mut rep, "film color", || {
                    match &fc.input_profile {
                        // file input spec §5a: exact conversion to linear sRGB
                        Some(p) => {
                            // a scanner-class profile describes the scan after the gamma
                            let encoded = fc
                                .pre_gamma
                                .and_then(|(gi, go)| tone::gamma_table(gi, go))
                                .map(|t| tone::apply_table(raw, &t));
                            colormgmt::ProfileSource::to_linear_srgb(
                                &p.icc,
                                encoded.as_ref().unwrap_or(raw),
                            )
                            .unwrap_or_else(|e| {
                                log::warn!("embedded input profile not applied: {e}");
                                raw.clone()
                            })
                        }
                        None => fc.lut().apply(raw, fc.strength),
                    }
                });
                &film_colored
            }
            None => raw,
        };

        // step 3: tone input; also gives the tables dust removal maps back through
        let (mut img, forward): (Image16, Option<[Vec<u16>; 3]>) = match &self.tone_input {
            ToneInput::Negative { settings, profile } => {
                if raw.channels() != 3 && raw.channels() != 1 {
                    return Err(ChainError::Input(
                        "negative inversion needs an RGB or grey scan",
                    ));
                }
                // a grey (B&W) scan gets the single-channel table (negative spec §5.2)
                let t = negative::tables_for(raw.channels(), settings, profile);
                let out = timed(&mut rep, "negative inversion", || negative::apply(raw, &t));
                (out, Some(t))
            }
            ToneInput::Gamma {
                gamma_in,
                gamma_out,
            } => match tone::gamma_table(*gamma_in, *gamma_out) {
                Some(t) => {
                    let out = timed(&mut rep, "gamma", || tone::apply_table(raw, &t));
                    (out, Some([t.clone(), t.clone(), t]))
                }
                None => (raw.clone(), None),
            },
            ToneInput::None => (raw.clone(), None),
        };

        // step 4: infrared dust removal, on the encoded image, mapping values back to raw
        let mut ir_mark: Option<Vec<bool>> = None;
        if let Some(set) = &self.dust {
            let ir = ir.ok_or(ChainError::Input("dust removal needs the infrared plane"))?;
            let curves = match &forward {
                Some(t) => dust::Curves {
                    to_linear: [0, 1, 2].map(|c| invert_monotone(&t[c])),
                    to_output: t.clone(),
                },
                None => dust::Curves::identity(),
            };
            // the region mask and the dust brush both limit where changes are kept
            // (infrared dust removal spec §6.4, §6.5): a pixel is kept only if both allow it
            let (iw, ih) = (img.width(), img.height());
            let region_bool: Option<Vec<bool>> = self.dust_region.map(|(shape, rect, invert)| {
                rasterize_mask(iw, ih, shape, rect, invert)
                    .into_iter()
                    .map(|v| v != 0)
                    .collect()
            });
            let brush_bool = self
                .dust_brush
                .as_ref()
                .and_then(|b| b.allowed(iw as usize, ih as usize));
            let mask_bool: Option<Vec<bool>> = match (region_bool, brush_bool) {
                (Some(r), Some(b)) => Some(r.iter().zip(&b).map(|(&r, &b)| r && b).collect()),
                (r, b) => r.or(b),
            };
            let region = || {
                mask_bool.as_deref().map(|inside| dust::Region {
                    inside,
                    invert: false,
                })
            };
            let mut fallback = false;
            let c = timed(&mut rep, "infrared dust removal", || {
                let scan = self.film_color.is_some().then_some(scan_raw);
                match dust::remove_with_scan(&img, scan, ir, set, &curves, region()) {
                    // No offset found (infrared dust removal spec §1 step 9). Slide film is nearly transparent
                    // to infrared, so its IR plane can have too little picture to match.
                    // Rather than fail the scan, use no offset [I: our choice; the GT-X980
                    // measured offsets within ±1 px] and say so.
                    Err(dust::Error::NoRegistration) => {
                        log::warn!(
                            "infrared alignment found no offset; using (0, 0) for dust removal"
                        );
                        fallback = true;
                        let fixed = dust::Settings {
                            offset: Some((0, 0)),
                            ..set.clone()
                        };
                        dust::remove_with_scan(&img, scan, ir, &fixed, &curves, region())
                    }
                    r => r,
                }
            })?;
            rep.dust_offset_fallback = fallback;
            rep.dust = Some((c.offset.0, c.offset.1, c.defects));
            if set.repair == dust::Repair::Mark {
                // Defer Mark overlay past color_to_gray / saturation so 16-bit grayscale
                // and B&W profiles don't desaturate the red marks.
                let marked: Vec<bool> = c
                    .image
                    .data()
                    .as_chunks::<3>()
                    .0
                    .iter()
                    .zip(img.data().as_chunks::<3>().0)
                    .map(|(&after, &before)| after == [u16::MAX, 0, 0] && before != after)
                    .collect();
                ir_mark = Some(marked);
            } else {
                img = c.image;
            }
        }

        // step 5: software dust removal without IR (software dust removal, order spec §1)
        let mut soft_mark: Option<(Vec<u8>, u8, u32)> = None;
        if let Some(set) = &self.soft_dust {
            let negative = matches!(self.tone_input, ToneInput::Negative { .. });
            if set.mode == softdust::Mode::Mark {
                // Deferred Mark mode: compute only the mask (no 48-bit image clone and no
                // duplicate paint_marks pass); the overlay is painted after desaturation.
                let (mask, defects) = timed(&mut rep, "software dust removal", || {
                    softdust::mask_with(
                        &img,
                        Some(raw),
                        negative,
                        set,
                        self.soft_dust_brush.as_ref(),
                    )
                });
                rep.soft_dust = Some(defects);
                soft_mark = Some((mask, set.extension, set.dpi));
            } else {
                let c = timed(&mut rep, "software dust removal", || {
                    // detection on the raw scan, where dust blocks light (soft-dust spec §4f)
                    softdust::remove_with(
                        &img,
                        Some(raw),
                        negative,
                        set,
                        self.soft_dust_brush.as_ref(),
                    )
                });
                rep.soft_dust = Some(c.defects);
                img = c.image;
            }
        }

        // step 6: input color management
        if let Some(cms) = &self.cms_in {
            img = timed(&mut rep, "input color management", || cms.apply(&img))?;
        }

        // step 8a: color-to-grey, before gradation (order spec §1, [V] canonical order),
        // so the gradation and the automatics work on the grey image
        if let Some(c2g) = &self.color_to_gray {
            img = timed(&mut rep, "color to grey", || c2g.apply(&img));
        }

        // step 9: gradation, with the automatics folded in first
        if self.gradation.is_some() || self.auto_tone.is_some() {
            let mut g = self.gradation.clone().unwrap_or_default();
            if let Some(o) = &self.auto_tone {
                if let Some(a) = timed(&mut rep, "automatics", || tone::auto::analyse(&img, o)) {
                    a.apply_to(&mut g);
                    rep.auto_tone = Some(a);
                } else {
                    info!("automatics: image range too small, settings unchanged");
                }
            }
            img = timed(&mut rep, "gradation", || {
                tone::apply_float_tables(&img, &g.tables())
            });
        }

        // step 10: gamma correction
        if let Some((gi, go)) = self.gamma_correction
            && let Some(t) = tone::gamma_table(gi, go)
        {
            img = timed(&mut rep, "gamma correction", || tone::apply_table(&img, &t));
        }

        // steps 11–15; step 11a, basic tone (our addition), comes first
        if let Some(b) = self.basic.filter(|b| !b.is_identity()) {
            img = timed(&mut rep, "basic tone", || b.apply(&img));
        }
        if let Some(s) = &self.shadows {
            img = timed(&mut rep, "shadow recovery", || s.apply(&img));
        }
        if let Some(s) = &self.saturation {
            img = timed(&mut rep, "saturation", || s.apply(&img));
        }
        for (layer, mask) in self.selective.iter().take(4) {
            img = timed(&mut rep, "selective color", || {
                layer.apply(&img, mask.as_deref())
            });
        }
        for (layer, region) in self.selective_regions.iter().take(4) {
            let mask = region.map(|(shape, rect, invert)| {
                rasterize_mask(img.width(), img.height(), shape, rect, invert)
            });
            img = timed(&mut rep, "selective color", || {
                layer.apply(&img, mask.as_deref())
            });
        }
        // step 12e, our addition (order spec; curves spec §4): on the display-encoded values after the Picture
        // Settings, before sharpening and the output color conversion
        if let Some(c) = self.curves.as_ref().filter(|c| !c.is_identity()) {
            img = timed(&mut rep, "curves", || c.apply(&img));
        }
        if let Some(s) = &self.sharpen {
            img = timed(&mut rep, "sharpening", || s.apply(&img));
        }
        if let Some(g) = &self.grain {
            img = timed(&mut rep, "grain reduction", || g.apply(&img));
        }
        if !self.clone_stamps.is_empty() {
            timed(&mut rep, "spot retouch", || {
                clone::apply_stamps(&mut img, &self.clone_stamps)
            });
        }

        // step 16: output color management
        if let Some(cms) = &self.cms_out {
            img = timed(&mut rep, "output color management", || cms.apply(&img))?;
        }

        // Deferred dust Mark overlays: painted after tone/desaturation stages so they
        // stay brightly colored in 16-bit grayscale / B&W negative mode.
        if let Some(mask) = ir_mark {
            let ch = img.channels() as usize;
            let data = img.data_mut();
            for (i, &m) in mask.iter().enumerate() {
                if m {
                    let o = i * ch;
                    if ch == 1 {
                        data[o] = 65535;
                    } else {
                        data[o..o + 3].copy_from_slice(&[65535, 0, 0]);
                    }
                }
            }
        }
        if let Some((mask, ext, dpi)) = soft_mark {
            timed(&mut rep, "software dust mark", || {
                softdust::paint_marks(&mut img, &mask, ext, dpi);
            });
        }

        // final scaling and rotation, last
        if let Some((w, h)) = self.final_size {
            img = timed(&mut rep, "final scaling", || {
                geometry::scale(&img, w, h, RUNTIME_KERNEL)
            });
        }
        if let Some(r) = &self.rotation
            && *r != Rotation::default()
        {
            img = timed(&mut rep, "rotation", || r.apply(&img));
        }
        Ok((img, rep))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inverse_of_falling_and_rising_tables() {
        let rising: Vec<u16> = (0..=u16::MAX).map(|v| v / 2).collect();
        let inv = invert_monotone(&rising);
        assert_eq!(inv[1000], 2000);
        let falling: Vec<u16> = (0..=u16::MAX).map(|v| u16::MAX - v).collect();
        let inv = invert_monotone(&falling);
        assert_eq!(inv[0], 65535);
        assert_eq!(inv[65535], 0);
        assert_eq!(inv[1234], 65535 - 1234);
    }

    #[test]
    fn empty_chain_is_identity() {
        let im = Image16::from_vec(2, 1, 3, vec![1, 2, 3, 4, 5, 6]).unwrap();
        let (out, rep) = Chain::default().run(&im, None).unwrap();
        assert_eq!(out, im);
        assert!(rep.stages.is_empty());
    }

    #[test]
    fn unalignable_infrared_falls_back_to_no_offset() {
        // a textured picture and a flat infrared plane (slide film: dyes are transparent
        // to infrared), so registration finds nothing; the scan must still finish
        let (w, h) = (640u32, 640u32);
        let mut im = Image16::new(w, h, 3);
        for (i, v) in im.data_mut().iter_mut().enumerate() {
            *v = 20000 + ((i / 3) as u32 * 7919 % 20000) as u16;
        }
        let ir = Image16::from_vec(w, h, 1, vec![40000; (w * h) as usize]).unwrap();
        let chain = Chain {
            dust: Some(dust::Settings {
                dpi: 2400,
                ..dust::Settings::default()
            }),
            ..Default::default()
        };
        let (out, rep) = chain.run(&im, Some(&ir)).unwrap();
        assert!(rep.dust_offset_fallback);
        assert_eq!(rep.dust.map(|d| (d.0, d.1)), Some((0, 0)));
        assert_eq!((out.width(), out.height()), (w, h));
    }

    #[test]
    fn stages_run_in_order() {
        let mut im = Image16::new(16, 16, 3);
        for (i, v) in im.data_mut().iter_mut().enumerate() {
            *v = (i * 97 % 60000) as u16 + 1000;
        }
        let chain = Chain {
            tone_input: ToneInput::Gamma {
                gamma_in: 1.0,
                gamma_out: 2.2,
            },
            gradation: Some(Gradation::default()),
            saturation: Some(Saturation {
                amount: 1.2,
                protect: true,
            }),
            sharpen: Some(Sharpen::default()),
            color_to_gray: Some(ColorToGray::default()),
            ..Default::default()
        };
        let (_, rep) = chain.run(&im, None).unwrap();
        let names: Vec<_> = rep.stages.iter().map(|s| s.0).collect();
        // color-to-grey is step 8a, before gradation (order spec §1)
        assert_eq!(
            names,
            [
                "gamma",
                "color to grey",
                "gradation",
                "saturation",
                "sharpening"
            ]
        );
    }

    #[test]
    fn grey_negative_inverts_in_the_chain() {
        let im = Image16::from_vec(4, 1, 1, vec![9000, 20000, 35000, 50000]).unwrap();
        let settings = negative::Settings {
            mask_black: [0.1; 3],
            mask_white: [0.8; 3],
            ..Default::default()
        };
        let profile = negative::Profile::standard();
        let want = negative::apply(&im, &negative::tables_for(1, &settings, &profile));
        let chain = Chain {
            tone_input: ToneInput::Negative {
                settings,
                profile: Box::new(profile),
            },
            ..Default::default()
        };
        let (out, _) = chain.run(&im, None).unwrap();
        assert_eq!(out, want);
        assert!(
            out.data().windows(2).all(|w| w[0] >= w[1]),
            "denser is brighter"
        );
    }

    #[test]
    fn dust_without_ir_is_an_error() {
        let im = Image16::new(4, 4, 3);
        let chain = Chain {
            dust: Some(dust::Settings::default()),
            ..Default::default()
        };
        assert!(chain.run(&im, None).is_err());
    }

    #[test]
    fn dust_ellipse_mask_matches_unmasked_inside_and_preserves_outside() {
        let (w, h) = (64u32, 64u32);
        let mut rgb = Vec::with_capacity((w * h * 3) as usize);
        let mut ir = Vec::with_capacity((w * h) as usize);
        for y in 0..h {
            for x in 0..w {
                let base = 22000 + x as u16 * 120 + y as u16 * 60;
                rgb.extend([base, base / 2, base / 3]);
                ir.push(45000);
            }
        }
        // Speck 1 inside the default [0.15..0.85] ellipse (at 32, 32)
        // Speck 2 outside the ellipse (at 4, 4)
        for (cx, cy) in [(32i32, 32i32), (4, 4)] {
            for dy in -1i32..=1 {
                for dx in -1i32..=1 {
                    let i = ((cy + dy) * w as i32 + (cx + dx)) as usize;
                    ir[i] = 4000;
                    rgb[3 * i] = 300;
                    rgb[3 * i + 1] = 300;
                    rgb[3 * i + 2] = 300;
                }
            }
        }
        let raw = Image16::from_vec(w, h, 3, rgb).unwrap();
        let ir_img = Image16::from_vec(w, h, 1, ir).unwrap();
        let dust_set = dust::Settings {
            dpi: 300,
            offset: Some((0, 0)),
            ..dust::Settings::default()
        };
        let (unmasked, _) = Chain {
            dust: Some(dust_set.clone()),
            ..Default::default()
        }
        .run(&raw, Some(&ir_img))
        .unwrap();
        let (masked, _) = Chain {
            dust: Some(dust_set),
            dust_region: Some((MaskShape::Ellipse, [0.15, 0.15, 0.85, 0.85], false)),
            ..Default::default()
        }
        .run(&raw, Some(&ir_img))
        .unwrap();

        let inside_idx = (32 * w + 32) as usize;
        let outside_idx = (4 * w + 4) as usize;
        // Inside the ellipse: bit-for-bit identical to unmasked IR dust removal.
        assert_eq!(
            &masked.data()[3 * inside_idx..3 * inside_idx + 3],
            &unmasked.data()[3 * inside_idx..3 * inside_idx + 3]
        );
        assert!(masked.data()[3 * inside_idx] > 15000);
        // Outside the ellipse: untouched raw pixel.
        assert_eq!(
            &masked.data()[3 * outside_idx..3 * outside_idx + 3],
            &raw.data()[3 * outside_idx..3 * outside_idx + 3]
        );
    }

    #[test]
    fn soft_dust_mark_stays_colored_with_desaturation() {
        let mut raw = Image16::new(120, 120, 3);
        let mut s = 12345u32;
        for px in raw.data_mut().chunks_mut(3) {
            s = s.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            let n = ((s >> 16) % 801) as i32 - 400;
            px.fill((24_000 + n) as u16);
        }
        // Dark 4x4 dust speck at (58, 58)
        for dy in 0..4u32 {
            for dx in 0..4u32 {
                let o = ((58 + dx) * 3) as usize;
                raw.row_mut(58 + dy)[o..o + 3].fill(3_000);
            }
        }
        let (out, rep) = Chain {
            soft_dust: Some(softdust::Settings {
                detection: 10,
                defect_size: 3,
                extension: 2,
                polarity: softdust::Polarity::Auto,
                mode: softdust::Mode::Mark,
                dpi: 1600,
            }),
            // Simulates 16-bit grayscale / monochrome negative desaturation
            saturation: Some(Saturation {
                amount: 0.0,
                protect: false,
            }),
            ..Default::default()
        }
        .run(&raw, None)
        .unwrap();
        assert!(rep.soft_dust.unwrap_or(0) >= 9);
        assert_eq!(
            &out.row(59)[59 * 3..59 * 3 + 3],
            &[65535, 0, 16384],
            "Mark core stays bright red even with saturation=0"
        );
    }
}
