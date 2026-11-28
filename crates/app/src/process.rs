//! `scannercraft-cli process`: run the whole filter chain on a saved raw scan
//! (`pipeline::chain`, order spec §1).

use std::path::PathBuf;

use anyhow::{Context, Result, bail};
use colormgmt::{CmsSettings, ProfileSource};
use imgproc::color::Saturation;
use imgproc::dust;
use imgproc::geometry::{FineMode, Rotation};
use imgproc::grain::GrainReduction;
use imgproc::multiexp::{self, MultiExposure};
use imgproc::negative::{self, Profile};
use imgproc::shadows::ShadowRecovery;
use imgproc::sharpen::Sharpen;
use imgproc::softdust;
use imgproc::tone::auto::AutoOptions;
use imgproc::tone::gradation::{ChannelTone, Gradation};
use log::info;
use pipeline::chain::{Chain, ToneInput};

use crate::{FilmArg, out_depth, parse_depth, with_suffix};

#[derive(clap::Args)]
pub struct ProcessArgs {
    /// Raw color scan (16-bit RGB TIFF from `scannercraft-cli scan`).
    input: PathBuf,
    /// Output file.
    #[arg(short, long, default_value = "processed.tif")]
    out: PathBuf,
    /// Output sample depth: 16 (48-bit color) or 8 (24-bit color).
    #[arg(long, default_value_t = 16, value_parser = parse_depth)]
    bits: u8,
    /// Scan resolution in ppi.
    #[arg(long, default_value_t = 2400)]
    dpi: u32,
    #[arg(long, value_enum, default_value_t = FilmArg::Negative)]
    film: FilmArg,
    /// Slide film profile from `slides.filmdb` (e.g. `kodachrome64`, `velvia50`,
    /// `Fujifilm/Velvia/50`); none by default.
    #[arg(long)]
    slide_film: Option<String>,
    /// Strength of the slide film color in percent.
    #[arg(long, default_value_t = 100.0)]
    film_strength: f32,
    /// Optional override for the modelled scanner color channel width in nm.
    #[arg(long)]
    channel_width: Option<f64>,

    // --- tone input
    /// Leave the data raw: no inversion or gamma. With `--dust` this saves a cleaned
    /// negative that can be inverted later.
    #[arg(long)]
    keep_raw: bool,
    /// Negatives: histogram clip for the film-base levels, 0–100 (16 = 0.016 % per end;
    /// negative spec §5.4).
    #[arg(long, default_value_t = 16.0)]
    tolerance: f64,
    /// Negatives: ignore this fraction of the frame edges when measuring levels.
    #[arg(long, default_value_t = 0.1)]
    margin: f64,
    /// Negatives: balance the colors automatically (grey-world).
    #[arg(long)]
    neutralize: bool,
    /// Output gamma of the tone input stage.
    #[arg(long, default_value_t = 2.2)]
    gamma: f64,

    // --- multi-exposure
    /// Merge a long-exposure pass (default file: input name with "-long").
    #[arg(long)]
    multi_exposure: bool,
    #[arg(long)]
    long: Option<PathBuf>,
    /// Exposure factor of the long pass; measured from the two passes when omitted.
    #[arg(long)]
    me_factor: Option<f64>,

    // --- infrared dust removal
    /// Remove dust with the infrared plane (default file: input name with "-ir").
    #[arg(long)]
    dust: bool,
    #[arg(long)]
    ir: Option<PathBuf>,
    /// Dust detection strength 1–20.
    #[arg(long, default_value_t = 10)]
    dust_strength: u8,
    /// Dust defect size 1–10.
    #[arg(long, default_value_t = 5)]
    dust_size: u8,

    // --- software dust removal (without IR)
    /// Remove dust and scratches without infrared (for B&W silver film, Kodachrome, prints).
    #[arg(long)]
    soft_dust: bool,
    /// Software dust detection sensitivity 1–20.
    #[arg(long, default_value_t = 10)]
    soft_dust_detection: u8,
    /// Software dust defect size 1–10.
    #[arg(long, default_value_t = 3)]
    soft_dust_size: u8,
    /// Software dust extension window 0–10.
    #[arg(long, default_value_t = 2)]
    soft_dust_extension: u8,

    // --- gradation
    /// Automatic levels with the scanner's saved automatics (tone spec §2.8a); the midtone
    /// is not moved.
    #[arg(long)]
    auto: bool,
    /// Automatics: color-cast removal 0–1 (1 = remove casts fully).
    #[arg(long, default_value_t = 1.0)]
    cast: f64,
    /// Brightness −1..1.
    #[arg(long, default_value_t = 0.0, allow_hyphen_values = true)]
    brightness: f32,
    /// Contrast −1..1.
    #[arg(long, default_value_t = 0.0, allow_hyphen_values = true)]
    contrast: f32,
    /// Midtone −1.5..1.5 (positive darkens).
    #[arg(long, default_value_t = 0.0, allow_hyphen_values = true)]
    midtone: f32,

    // --- later stages
    /// Shadow recovery strength 0–100.
    #[arg(long)]
    shadows: Option<u8>,
    /// Saturation 0–4 (1 = unchanged).
    #[arg(long)]
    saturation: Option<f64>,
    /// Sharpening amount 0–5.
    #[arg(long)]
    sharpen: Option<f32>,
    /// Sharpening radius in pixels.
    #[arg(long, default_value_t = 1.0)]
    radius: f32,
    /// Classic grain reduction strength 0–1 (≈0.19 removes grain inside the threshold).
    #[arg(long)]
    grain: Option<f32>,

    // --- geometry
    /// Resize to this many pixels wide first (height keeps the aspect ratio).
    #[arg(long)]
    width: Option<u32>,
    /// Quarter turns clockwise (negative = counter-clockwise).
    #[arg(long, default_value_t = 0, allow_hyphen_values = true)]
    turns: i8,
    /// Fine rotation in degrees.
    #[arg(long, default_value_t = 0.0, allow_hyphen_values = true)]
    angle: f64,
    /// Mirror left-right.
    #[arg(long)]
    flip_h: bool,
    /// Mirror top-bottom.
    #[arg(long)]
    flip_v: bool,
    /// Render fine angles with true 16-bit bicubic instead of the default renderer.
    #[arg(long)]
    smooth_rotation: bool,

    // --- color management
    /// ICC profile of the scanner data (converted to sRGB as the working space).
    #[arg(long)]
    input_profile: Option<PathBuf>,
    /// ICC profile of the output file (converted from the sRGB working space).
    #[arg(long)]
    output_profile: Option<PathBuf>,

    // --- output
    /// Embed the output color profile in the file (the output profile if given,
    /// otherwise sRGB).
    #[arg(long)]
    embed_profile: bool,
    /// Keep the infrared plane in the output TIFF (multi-page raw+IR layout); useful with
    /// --keep-raw to invert or clean again later.
    #[arg(long)]
    raw_ir: bool,
    /// Write Linear DNG instead of TIFF (16-bit; best with --keep-raw or --film slide
    /// --gamma 1).
    #[arg(long, conflicts_with = "raw_ir")]
    dng: bool,
}

pub fn process(a: ProcessArgs) -> Result<()> {
    let reg = crate::default_registry();
    let loaded = reg
        .load_default(&a.input)
        .with_context(|| format!("reading {}", a.input.display()))?;
    let (raw, embedded_ir) = (loaded.image, loaded.infrared);
    let grey = match raw.channels() {
        3 => false,
        1 => true,
        _ => bail!("processing needs an RGB or grey scan"),
    };
    if grey && a.dust {
        bail!("infrared dust removal needs an RGB scan (use --soft-dust for grey film)");
    }
    // infrared: an explicit file, else the one inside the input (RAW with infrared), else "<name>-ir"
    let ir = match (&a.ir, embedded_ir) {
        (Some(p), _) => {
            Some(fileout::load_tiff16(p).with_context(|| format!("reading {}", p.display()))?)
        }
        (None, Some(i)) => Some(i),
        (None, None) if a.dust => {
            let p = with_suffix(&a.input, "-ir");
            Some(fileout::load_tiff16(&p).with_context(|| format!("reading {}", p.display()))?)
        }
        _ => None,
    };

    let long = if a.multi_exposure {
        let p = a
            .long
            .clone()
            .unwrap_or_else(|| with_suffix(&a.input, "-long"));
        Some(fileout::load_tiff16(&p).with_context(|| format!("reading {}", p.display()))?)
    } else {
        None
    };
    let multi_exposure = long.as_ref().map(|l| {
        let factor = a.me_factor.unwrap_or_else(|| {
            let f = multiexp::estimate_factor(&raw, l).unwrap_or(4.0);
            info!("multi-exposure: measured factor {f:.3}");
            f
        });
        MultiExposure {
            factor,
            dpi: a.dpi,
            ..Default::default()
        }
    });

    let tone_input = match a.film {
        _ if a.keep_raw => ToneInput::None,
        FilmArg::Negative => {
            let profile = Profile::linear();
            let mut set = negative::Settings {
                gamma_out: a.gamma,
                tolerance: a.tolerance / 100_000.0,
                ..Default::default()
            };
            let l = negative::auto_levels(&raw, set.tolerance, a.margin)
                .context("image too small for automatic levels")?;
            set.mask_white = l.white;
            set.mask_black = l.black;
            if a.neutralize {
                set.neutralize = negative::auto_neutralize(&raw, &set, &profile);
            }
            ToneInput::Negative {
                settings: set,
                profile: Box::new(profile),
            }
        }
        FilmArg::Slide => ToneInput::Gamma {
            gamma_in: 1.0,
            gamma_out: a.gamma,
        },
    };

    let slide_db = crate::load_slide_db();
    let slide_profile = a
        .slide_film
        .as_deref()
        .and_then(|q| slide_db.find_by_name(q))
        .cloned();
    if let Some(q) = a.slide_film.as_deref()
        && !q.eq_ignore_ascii_case("none")
        && slide_profile.is_none()
    {
        anyhow::bail!("unknown slide film '{q}' (not found in slides.filmdb)");
    }

    let dust = a.dust.then(|| dust::Settings {
        strength: a.dust_strength.clamp(1, 20),
        size: a.dust_size.clamp(1, 10),
        mode: crate::dust_mode(a.film, slide_profile.as_ref()),
        dpi: a.dpi,
        ..Default::default()
    });

    let manual = a.brightness != 0.0 || a.contrast != 0.0 || a.midtone != 0.0;
    let gradation = (manual || a.auto).then(|| {
        Gradation::uniform(ChannelTone {
            brightness: a.brightness,
            contrast: a.contrast,
            midtone: a.midtone,
            ..Default::default()
        })
    });
    // the scanner's saved automatics, the same for slides and negatives (tone spec §2.8a)
    let auto_tone = a.auto.then(|| AutoOptions::gt_x980(a.cast));

    // CMS spec §4.1: in negative mode, the scanner input ICC profile is ignored and
    // Negative conversion's output is treated as Adobe RGB (1998) before converting to the working space.
    // A grey scan converts with grey profiles only (CMS spec §2.1: grey16 → grey16).
    for p in [&a.input_profile, &a.output_profile].into_iter().flatten() {
        if grey && !ProfileSource::from_file(p)?.is_gray()? {
            bail!(
                "{} is not a grey profile, but the scan is grey",
                p.display()
            );
        }
    }
    // B&W negatives skip the Adobe RGB (1998) → sRGB step (CMS spec §4.1): those are RGB
    // profiles, which a grey image cannot use. The desktop app does the same.
    let working_profile = if grey {
        ProfileSource::GammaGray(2.2)
    } else {
        ProfileSource::Srgb
    };
    let cms_in = if grey && matches!(tone_input, ToneInput::Negative { .. }) {
        None
    } else if matches!(tone_input, ToneInput::Negative { .. }) {
        if a.input_profile.is_some() {
            info!(
                "negative mode ignores --input-profile and converts from Adobe RGB (1998) to sRGB (CMS spec §4.1)"
            );
            Some(CmsSettings {
                input: ProfileSource::AdobeRgb1998,
                output: ProfileSource::Srgb,
                ..Default::default()
            })
        } else {
            None
        }
    } else {
        a.input_profile
            .as_deref()
            .map(|p| -> Result<CmsSettings> {
                Ok(CmsSettings {
                    input: ProfileSource::from_file(p)?,
                    output: working_profile.clone(),
                    ..Default::default()
                })
            })
            .transpose()?
    };
    let cms_out = a
        .output_profile
        .as_deref()
        .map(|p| -> Result<CmsSettings> {
            Ok(CmsSettings {
                input: working_profile.clone(),
                output: ProfileSource::from_file(p)?,
                ..Default::default()
            })
        })
        .transpose()?;

    let scale_to = a.width.map(|w| {
        let h = (u64::from(raw.height()) * u64::from(w) / u64::from(raw.width().max(1))) as u32;
        (w, h.max(1))
    });
    let rotation = Rotation {
        quarter_turns: a.turns.clamp(-3, 3),
        fine_degrees: a.angle,
        flip_h: a.flip_h,
        flip_v: a.flip_v,
        mode: if a.smooth_rotation {
            FineMode::Quality
        } else {
            FineMode::Compatible
        },
        size: None,
    };
    // slide film color on the linear data (color adjust spec §3b)
    let film_color = slide_profile
        .as_ref()
        .filter(|_| !matches!(a.film, FilmArg::Negative))
        .map(|profile| pipeline::chain::FilmColor {
            dyes: profile.dyes,
            strength: (a.film_strength / 100.0).clamp(0.0, 1.0),
            channel_fwhm_nm: a
                .channel_width
                .unwrap_or(profile.channel_fwhm_nm)
                .clamp(10.0, 200.0),
        });
    let chain = Chain {
        film_color,
        scale_to,
        multi_exposure,
        rotation: Some(rotation),
        tone_input,
        dust,
        soft_dust: a.soft_dust.then(|| softdust::Settings {
            detection: a.soft_dust_detection.clamp(1, 20),
            defect_size: a.soft_dust_size.clamp(1, 10),
            extension: a.soft_dust_extension.min(10),
            dpi: a.dpi,
            ..Default::default()
        }),
        cms_in,
        gradation,
        auto_tone,
        shadows: a.shadows.map(|s| ShadowRecovery {
            strength: s,
            ..Default::default()
        }),
        saturation: a.saturation.map(|s| Saturation {
            amount: s,
            protect: true,
        }),
        sharpen: a.sharpen.map(|p| Sharpen {
            power: p,
            radius: a.radius,
            ..Default::default()
        }),
        grain: a.grain.map(|p| GrainReduction {
            power: p,
            ..Default::default()
        }),
        cms_out,
        ..Default::default()
    };
    let t = std::time::Instant::now();
    let (img, rep) = chain.run_with_long(&raw, ir.as_ref(), long.as_ref())?;
    if let Some(((dx, dy), (lo, hi))) = rep.multi_exposure {
        info!("multi-exposure: offset ({dx}, {dy}), blend {lo}..{hi}");
    }
    if let Some((dx, dy, n)) = rep.dust {
        info!("dust: infrared offset ({dx}, {dy}), {n} defect pixels");
    }
    if let Some(n) = rep.soft_dust {
        info!("software dust: {n} defect pixels");
    }
    if let Some(r) = &rep.auto_tone {
        info!(
            "automatics: black {:.4?} white {:.4?} midtone {:.3}",
            r.black, r.white, r.midtone
        );
    }
    info!("chain done in {:.1?}", t.elapsed());
    let icc = if a.embed_profile {
        Some(match &a.output_profile {
            Some(p) => ProfileSource::from_file(p)?.icc_bytes()?,
            None if a.keep_raw && grey => ProfileSource::LinearGray.icc_bytes()?,
            None if a.keep_raw => ProfileSource::LinearSrgb.icc_bytes()?,
            None => working_profile.icc_bytes()?,
        })
    } else {
        None
    };
    if a.dng {
        let o = fileout::dng::DngOptions {
            dpi: a.dpi,
            model: "Epson GT-X980",
            software: concat!("ScannerCraft ", env!("CARGO_PKG_VERSION")),
            icc: icc.as_deref(),
            is_srgb: true,
            compression: fileout::dng::DngCompression::LosslessJpeg,
        };
        fileout::dng::save_linear_dng(&a.out, &img, &o)?;
    } else {
        // the infrared plane only fits the output while the geometry is unchanged
        let keep_ir = a.raw_ir
            && ir
                .as_ref()
                .is_some_and(|i| (i.width(), i.height()) == (img.width(), img.height()));
        if a.raw_ir && !keep_ir {
            log::warn!("infrared plane not kept: no infrared, or the image was resized or turned");
        }
        let opts = fileout::TiffOptions {
            depth: out_depth(a.bits),
            icc: icc.as_deref(),
            infrared: if keep_ir { ir.as_ref() } else { None },
            ..fileout::TiffOptions::new(a.dpi)
        };
        fileout::save(&a.out, &img, &opts)?;
    }
    println!("saved {}", a.out.display());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    /// Sweep Detection 1–20 and Defect size 1–10 on real B&W RAW test frames
    /// (`SOFT_DUST_SWEEP_DIR`, default `%USERPROFILE%\Desktop\BW Test\Dust`), asserting
    /// monotonicity in both sliders, bounded runtime, and capped component size.
    ///
    /// Run with:
    /// `cargo test --release -p app soft_dust_sweep -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn soft_dust_sweep() {
        let dir = std::env::var_os("SOFT_DUST_SWEEP_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| {
                PathBuf::from(std::env::var_os("USERPROFILE").unwrap_or_default())
                    .join("Desktop")
                    .join("BW Test")
                    .join("Dust")
            });
        let files = [
            ("Test Image 1_RAW.tif", 1600u32),
            ("Test Image 2_RAW.tif", 1600u32),
            ("K400_Test_1_SC_RAW.tif", 2400u32),
        ];
        for (name, dpi) in files {
            let path = dir.join(name);
            if !path.exists() {
                continue;
            }
            let raw = fileout::load_tiff16(&path)
                .unwrap_or_else(|e| panic!("failed to load {}: {e}", path.display()));
            let t0 = Instant::now();
            let cands = softdust::analyze(&raw, true, true, softdust::Polarity::Auto, dpi);
            let analyze_s = t0.elapsed().as_secs_f64();
            let max_comp = cands
                .items()
                .iter()
                .map(|c| c.pixels.len())
                .max()
                .unwrap_or(0);
            println!(
                "\n=== {name} ({}x{} @ {dpi} dpi): {} cands in {analyze_s:.3}s, max_comp={max_comp} px ===",
                raw.width(),
                raw.height(),
                cands.items().len()
            );
            assert!(
                analyze_s < 2.0,
                "{name}: analyze took {analyze_s:.2}s (budget 2.0s)"
            );
            assert!(
                max_comp <= 4000,
                "{name}: component exceeded cap: {max_comp} px"
            );

            // Sweep Detection 1..=20 (size = 3)
            let mut prev = 0usize;
            for det in 1..=20u8 {
                let s = softdust::Settings {
                    detection: det,
                    defect_size: 3,
                    extension: 2,
                    polarity: softdust::Polarity::Auto,
                    mode: softdust::Mode::Mark,
                    dpi,
                };
                let c = cands.apply(&raw, &s, None);
                assert!(
                    c.defects >= prev,
                    "{name}: Detection not monotonic at {det}: {} < {prev}",
                    c.defects
                );
                if matches!(det, 1 | 5 | 8 | 10 | 12 | 15 | 18 | 20) {
                    println!("  Det {det:2} (size 3): {:6} px", c.defects);
                }
                prev = c.defects;
            }

            // Sweep Defect size 1..=10 (Detection = 10)
            let mut prev_sz = 0usize;
            for sz in 1..=10u8 {
                let s = softdust::Settings {
                    detection: 10,
                    defect_size: sz,
                    extension: 2,
                    polarity: softdust::Polarity::Auto,
                    mode: softdust::Mode::Mark,
                    dpi,
                };
                let c = cands.apply(&raw, &s, None);
                assert!(
                    c.defects >= prev_sz,
                    "{name}: Defect size not monotonic at {sz}: {} < {prev_sz}",
                    c.defects
                );
                if matches!(sz, 1 | 2 | 3 | 4 | 6 | 8 | 10) {
                    println!("  Size {sz:2} (Det 10): {:6} px", c.defects);
                }
                prev_sz = c.defects;
            }

            // Full Correct pass timing at default (Detection 10, Size 3)
            let tc = Instant::now();
            let def = softdust::Settings {
                detection: 10,
                defect_size: 3,
                extension: 2,
                polarity: softdust::Polarity::Auto,
                mode: softdust::Mode::Correct,
                dpi,
            };
            let repaired = cands.apply(&raw, &def, None);
            let repair_s = tc.elapsed().as_secs_f64();
            let total_s = analyze_s + repair_s;
            println!(
                "  Correct (Det 10, Size 3): {} px repaired in {repair_s:.3}s (total {total_s:.3}s)",
                repaired.defects
            );
            assert!(
                total_s < 2.0,
                "{name}: total analyze+repair took {total_s:.2}s (budget 2.0s)"
            );
        }
    }

    /// Render Rust `softdust` masks and repaired positives on real (RAW, POS) pairs into
    /// `SOFT_DUST_REVIEW_OUT` for visual before/marks/after inspection, and verify
    /// crop-vs-full-frame consistency on real frames.
    #[test]
    #[ignore]
    fn soft_dust_render_review() {
        let dir = std::env::var_os("SOFT_DUST_SWEEP_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| {
                PathBuf::from(std::env::var_os("USERPROFILE").unwrap_or_default())
                    .join("Desktop")
                    .join("BW Test")
                    .join("Dust")
            });
        let out_dir = std::env::var_os("SOFT_DUST_REVIEW_OUT")
            .map(PathBuf::from)
            .expect("set SOFT_DUST_REVIEW_OUT");
        std::fs::create_dir_all(&out_dir).unwrap();

        let pairs = [
            ("test1", "Test Image 1_RAW.tif", "Test Image 1.tif", 1600u32),
            ("test2", "Test Image 2_RAW.tif", "Test Image 2.tif", 1600u32),
        ];
        for (tag, raw_name, pos_name, dpi) in pairs {
            let raw = fileout::load_tiff16(&dir.join(raw_name)).unwrap();
            let pos = fileout::load_tiff16(&dir.join(pos_name)).unwrap();
            let cands = softdust::analyze(&raw, true, true, softdust::Polarity::Auto, dpi);
            let opts = fileout::TiffOptions::new(dpi);
            for det in [8u8, 10, 13] {
                let s_fix = softdust::Settings {
                    detection: det,
                    defect_size: 3,
                    extension: 2,
                    polarity: softdust::Polarity::Auto,
                    mode: softdust::Mode::Correct,
                    dpi,
                };
                let fixed = cands.apply(&pos, &s_fix, None);
                fileout::save(
                    &out_dir.join(format!("{tag}_fixed_d{det}.tif")),
                    &fixed.image,
                    &opts,
                )
                .unwrap();
                // Save 8-bit mask as 16-bit TIFF (0 or 65535) for easy Python overlay
                let mut mask_im = imgproc::Image16::new(pos.width(), pos.height(), 1);
                for (dst, &m) in mask_im.data_mut().iter_mut().zip(&fixed.mask) {
                    *dst = if m == 2 { 65535 } else { 0 };
                }
                fileout::save(
                    &out_dir.join(format!("{tag}_mask_d{det}.tif")),
                    &mask_im,
                    &opts,
                )
                .unwrap();
                println!("{tag} d={det}: {} defect px saved", fixed.defects);
            }

            // Real crop-vs-full-frame consistency check (interior 800x600 crop)
            let (cx0, cy0, cw, ch) = (400u32, 300u32, 800u32, 600u32);
            let mut crop_raw = imgproc::Image16::new(cw, ch, raw.channels());
            let chn = raw.channels() as usize;
            for y in 0..ch {
                let sr = raw.row(cy0 + y);
                crop_raw
                    .row_mut(y)
                    .copy_from_slice(&sr[(cx0 as usize) * chn..(cx0 as usize + cw as usize) * chn]);
            }
            let s10 = softdust::Settings {
                detection: 10,
                defect_size: 3,
                extension: 2,
                polarity: softdust::Polarity::Auto,
                mode: softdust::Mode::Mark,
                dpi,
            };
            let full_m = cands.apply(&raw, &s10, None).mask;
            let crop_m = softdust::remove_with(&crop_raw, Some(&crop_raw), true, &s10, None).mask;
            // Compare interior of crop (excluding 64 px crop margin where tile stats differ)
            let margin = 64usize;
            let (mut both, mut full_only, mut crop_only) = (0usize, 0usize, 0usize);
            for y in margin..(ch as usize - margin) {
                for x in margin..(cw as usize - margin) {
                    let fm =
                        full_m[(cy0 as usize + y) * raw.width() as usize + (cx0 as usize + x)] == 2;
                    let cm = crop_m[y * cw as usize + x] == 2;
                    match (fm, cm) {
                        (true, true) => both += 1,
                        (true, false) => full_only += 1,
                        (false, true) => crop_only += 1,
                        (false, false) => {}
                    }
                }
            }
            let iou = both as f64 / (both + full_only + crop_only).max(1) as f64;
            println!(
                "  {tag} crop-vs-full interior: both={both}, full_only={full_only}, crop_only={crop_only}, IoU={:.1}%",
                100.0 * iou
            );
        }
    }
}
