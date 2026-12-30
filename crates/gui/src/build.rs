//! Panel settings → processing chain (`pipeline::chain`).
//!
//! A tool takes part only when it is in the frame's tool stack and switched on
//! ([`FrameSettings::active`]). Slider conventions are our own; each mapping is noted below.

use colormgmt::{CmsSettings, ProfileSource};
use imgproc::Image16;
use imgproc::color::{ColorToGray, Saturation};
use imgproc::dust;
use imgproc::geometry::Rotation;
use imgproc::grain::GrainReduction;
use imgproc::multiexp::{self, MultiExposure};
use imgproc::negative::{self, Profile, db::FilmProfileDb};
use imgproc::sharpen::Sharpen;
use imgproc::slidefilm::{SlideProfile, SlideProfileDb};
use imgproc::softdust;
use imgproc::tone::auto::AutoOptions;
use imgproc::tone::gradation::{ChannelTone, Gradation};
use pipeline::chain::{Chain, ToneInput};

use crate::state::{
    DustMode, FrameSettings, ImageType, NegLevels, Orientation, SoftDustMode, SoftDustPolarity,
    Tool,
};

/// Where the chain will run.
#[derive(Debug, Clone, Copy)]
pub struct Target {
    /// Resolution of the image the chain runs on.
    pub dpi: u32,
    /// Size relative to the full-resolution scan (1 = final output; < 1 = preview).
    pub scale: f32,
    pub has_ir: bool,
    pub has_long: bool,
    /// Whether detail tools (IR Dust, Software Dust, Sharpening, Grain Reduction,
    /// Exposure Merge) run on this target. False on zoomed-out scanner overviews;
    /// true on zoomed previews, loaded full-resolution files, and final scans
    /// (frames/prescan spec §2.5).
    pub detail_tools: bool,
}

/// Default scanner source name for the GT-X980 (aliased to `"EpsonV700"` in `FilmProfileDb`,
/// negative spec §4.1).
pub const SCANNER_SOURCE: &str = "EpsonV800";

/// Where the user's custom film profile database is saved: `profiles.filmdb` in the
/// app's configuration folder (`persist::config_dir`), next to the preferences. Inside the
/// Flatpak sandbox this resolves to the app's own writable config folder.
pub fn user_film_db_path() -> std::path::PathBuf {
    crate::persist::config_dir().join("profiles.filmdb")
}

/// The location used by earlier builds (`~/.scannercraft/profiles.filmdb`).
fn legacy_user_film_db_path() -> Option<std::path::PathBuf> {
    std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(|home| {
            std::path::PathBuf::from(home)
                .join(".scannercraft")
                .join("profiles.filmdb")
        })
}

/// The custom film profile database to read: the current location, or, until the first
/// save there, the one left by earlier builds (saving then writes the merged result to
/// [`user_film_db_path`], which migrates it).
pub fn user_film_db_read_path() -> std::path::PathBuf {
    let current = user_film_db_path();
    if current.exists() {
        return current;
    }
    legacy_user_film_db_path()
        .filter(|p| p.exists())
        .unwrap_or(current)
}

/// Load the base (shipped) film stock database without user-added overrides.
pub fn load_base_film_db() -> FilmProfileDb {
    let mut db = FilmProfileDb::new();
    if let Some(explicit) = std::env::var_os("SCANNERCRAFT_FILMDB") {
        let p = std::path::PathBuf::from(explicit);
        if let Ok(loaded) = FilmProfileDb::load_file(&p) {
            db.merge(loaded);
        }
        return db;
    }
    let mut paths = Vec::new();
    // Flatpak and system Linux install locations
    paths.push(std::path::PathBuf::from(
        "/app/share/scannercraft/profiles.filmdb",
    ));
    paths.push(std::path::PathBuf::from(
        "/usr/share/scannercraft/profiles.filmdb",
    ));
    if let Some(xdg) = std::env::var_os("XDG_DATA_HOME") {
        paths.push(
            std::path::PathBuf::from(xdg)
                .join("scannercraft")
                .join("profiles.filmdb"),
        );
    }
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        // macOS .app bundle: Contents/MacOS/ScannerCraft -> Contents/Resources/profiles.filmdb
        if let Some(contents) = dir.parent() {
            paths.push(contents.join("Resources").join("profiles.filmdb"));
        }
        // When running `target/release/ScannerCraft.exe`, also check the workspace root.
        if let Some(root) = dir.parent().and_then(|p| p.parent()) {
            paths.push(root.join("profiles.filmdb"));
        }
        paths.push(dir.join("profiles.filmdb"));
    }
    paths.push(std::path::PathBuf::from("profiles.filmdb"));
    for p in paths {
        if p.exists()
            && let Ok(loaded) = FilmProfileDb::load_file(&p)
        {
            db.merge(loaded);
        }
    }
    db
}

/// Load the external film stock database (`profiles.filmdb`) plus the user's custom
/// profiles ([`user_film_db_read_path`]).
pub fn load_film_db() -> FilmProfileDb {
    let mut db = load_base_film_db();
    let user_path = user_film_db_read_path();
    if user_path.exists() {
        match FilmProfileDb::load_file(&user_path) {
            Ok(loaded) => db.merge(loaded),
            Err(e) => {
                log::warn!("custom film profiles in {}: {e}", user_path.display());
                crate::persist::set_aside(&user_path);
            }
        }
    }
    db
}

/// Where the user's custom slide film profile database is saved: `slides.filmdb` in the
/// ScannerCraft config folder.
pub fn user_slide_db_path() -> std::path::PathBuf {
    crate::persist::config_dir().join("slides.filmdb")
}

/// Load the base (shipped) slide film database (`slides.filmdb`) without user overrides.
pub fn load_base_slide_db() -> SlideProfileDb {
    let mut db = SlideProfileDb::new();
    if let Some(explicit) = std::env::var_os("SCANNERCRAFT_SLIDEDB") {
        let p = std::path::PathBuf::from(explicit);
        if let Ok(loaded) = SlideProfileDb::load_file(&p) {
            db.merge(loaded);
        }
        return db;
    }
    let mut paths = Vec::new();
    paths.push(std::path::PathBuf::from(
        "/app/share/scannercraft/slides.filmdb",
    ));
    paths.push(std::path::PathBuf::from(
        "/usr/share/scannercraft/slides.filmdb",
    ));
    if let Some(xdg) = std::env::var_os("XDG_DATA_HOME") {
        paths.push(
            std::path::PathBuf::from(xdg)
                .join("scannercraft")
                .join("slides.filmdb"),
        );
    }
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        if let Some(contents) = dir.parent() {
            paths.push(contents.join("Resources").join("slides.filmdb"));
        }
        if let Some(root) = dir.parent().and_then(|p| p.parent()) {
            paths.push(root.join("slides.filmdb"));
        }
        paths.push(dir.join("slides.filmdb"));
    }
    paths.push(std::path::PathBuf::from("slides.filmdb"));
    for p in paths {
        if p.exists()
            && let Ok(loaded) = SlideProfileDb::load_file(&p)
        {
            db.merge(loaded);
        }
    }
    db
}

/// Load the external slide film database (`slides.filmdb`) plus the user's custom slide
/// profiles ([`user_slide_db_path`]).
pub fn load_slide_db() -> SlideProfileDb {
    let mut db = load_base_slide_db();
    let user_path = user_slide_db_path();
    if user_path.exists() {
        match SlideProfileDb::load_file(&user_path) {
            Ok(loaded) => db.merge(loaded),
            Err(e) => {
                log::warn!("custom slide profiles in {}: {e}", user_path.display());
                crate::persist::set_aside(&user_path);
            }
        }
    }
    db
}

/// Look up the active slide film profile in `slide_db`, or `None` when disabled.
pub fn slide_profile<'a>(
    slide_db: &'a SlideProfileDb,
    s: &FrameSettings,
) -> Option<&'a SlideProfile> {
    if s.slide_vendor.is_empty() || s.slide_vendor == crate::state::SLIDE_VENDOR_NONE {
        return None;
    }
    slide_db.get(&s.slide_vendor, &s.slide_type, &s.slide_iso)
}

/// Select the negative film profile from `db` for the frame's Negative panel settings.
pub fn negative_profile(db: &FilmProfileDb, s: &FrameSettings) -> Profile {
    db.get_or_default(SCANNER_SOURCE, &s.neg_vendor, &s.neg_type, &s.neg_iso)
}

/// The profile the inversion uses: the generic B&W profile is fitted to the frame's measured
/// density range (densest ÷ film-base level), so a thin negative is not stretched as if it
/// spanned 1.9 D (negative spec §5.2a). Color and named-stock profiles are used as stored
/// [I: color to follow after more tests].
fn inversion_profile(db: &FilmProfileDb, s: &FrameSettings) -> Profile {
    let profile = negative_profile(db, s);
    match &s.neg_levels {
        Some(l) if profile.is_generic_monochrome() && l.white[0] > 0.0 => {
            Profile::monochrome_fitted((l.black[0] / l.white[0]).clamp(0.002, 0.9))
        }
        Some(l) if profile.spans.is_some() && l.white.iter().all(|&w| w > 0.0) => {
            let range = if profile.is_monochrome {
                [(l.black[0] / l.white[0]).clamp(0.002, 0.9); 3]
            } else {
                [0, 1, 2].map(|c| (l.black[c] / l.white[c]).clamp(0.002, 0.9))
            };
            profile.stock_fitted(range).unwrap_or(profile)
        }
        Some(l) if profile.is_generic_standard() && l.white.iter().all(|&w| w > 0.0) => {
            Profile::standard_fitted([0, 1, 2].map(|c| (l.black[c] / l.white[c]).clamp(0.002, 0.9)))
        }
        _ => profile,
    }
}

/// Map UI Exposure (`-3.0..=+3.0`) to negative conversion `curve_value` (`0.0..=1.0`, neutral at `0.5`).
fn exposure_to_curve_value(exposure: f32) -> f64 {
    ((f64::from(exposure) + 3.0) / 6.0).clamp(0.0, 1.0)
}

/// Find the film-base and density levels of a raw negative crop (negative spec §5.4).
/// `base`, the film base measured on the bare film around the frame (§5.4b), replaces the
/// clear end found inside the frame; it is ignored when it is not clearer than the dense
/// end in every channel.
pub fn negative_levels(
    crop: &Image16,
    s: &FrameSettings,
    db: &FilmProfileDb,
    base: Option<[f64; 3]>,
) -> Option<NegLevels> {
    if !s.neg_auto {
        return None;
    }
    let mut set = negative::Settings {
        curve_value: exposure_to_curve_value(s.neg_exposure),
        tolerance: f64::from(s.neg_tolerance) / 100_000.0,
        ..Default::default()
    };
    let mut l = negative::auto_levels(crop, set.tolerance, negative::DEFAULT_MARGIN)?;
    if let Some(b) = base
        && (0..3).all(|c| b[c] > l.black[c])
    {
        l.white = b;
    }
    set.mask_white = l.white;
    set.mask_black = l.black;
    // neutralise with the curve the inversion will use (fitted to these levels, §5.2a–b)
    let fitted = FrameSettings {
        neg_levels: Some(NegLevels {
            white: l.white,
            black: l.black,
            neutralize: [1.0; 3],
        }),
        ..s.clone()
    };
    let profile = inversion_profile(db, &fitted);
    let neutralize = if s.neg_ccr && !profile.is_monochrome {
        negative::auto_neutralize(crop, &set, &profile)
    } else {
        [1.0; 3]
    };
    Some(NegLevels {
        white: l.white,
        black: l.black,
        neutralize,
    })
}

/// Output headroom below white for a negative's densest level (our addition) [I: chosen so the
/// densest sky of a K400 frame lands at about 0.94–0.95 rather than 1.0].
pub const NEG_HIGHLIGHT_HEADROOM: f64 = 0.03;
/// Highlight shoulder for negatives, as a fraction of the film's raw range (negative spec
/// §5.4a, our addition) [I: tuned on a K400 frame].
pub const NEG_HIGHLIGHT_SHOULDER: f64 = 0.03;

/// The multi-exposure factor, measured from the two passes.
pub fn me_factor(normal: &Image16, long: &Image16) -> f64 {
    multiexp::estimate_factor(normal, long).unwrap_or(4.0)
}

/// The tone input stage alone (inversion or gamma): what the preview shows outside frames.
pub fn tone_input(s: &FrameSettings, db: &FilmProfileDb) -> ToneInput {
    match s.image_type {
        ImageType::Negative => {
            let profile = inversion_profile(db, s);
            let mut set = negative::Settings {
                curve_value: exposure_to_curve_value(s.neg_exposure),
                ..Default::default()
            };
            // the densest film maps a little below white, so its grain is not cut off flat
            // (negative spec §5.4a, our addition)
            set.target_black = [1.0 - NEG_HIGHLIGHT_HEADROOM; 3];
            set.shoulder = NEG_HIGHLIGHT_SHOULDER;
            if let Some(l) = &s.neg_levels {
                set.mask_white = l.white;
                set.mask_black = l.black;
                set.neutralize = if profile.is_monochrome {
                    [1.0; 3]
                } else {
                    l.neutralize
                };
            }
            // Single-curve profiles (e.g. Linear) have no multi-curve exposure family, so
            // apply Exposure via gamma_out when non-zero.
            if profile.curves.len() <= 1 && s.neg_exposure != 0.0 {
                set.gamma_out = (2.2 * 2f64.powf(f64::from(s.neg_exposure) * 0.25))
                    .clamp(negative::GAMMA_OUT_MIN, negative::GAMMA_OUT_MAX);
            }
            ToneInput::Negative {
                settings: set,
                profile: Box::new(profile),
            }
        }
        ImageType::Positive => ToneInput::Gamma {
            gamma_in: POSITIVE_GAMMA.0,
            gamma_out: POSITIVE_GAMMA.1,
        },
    }
}

/// The positive tone input's gamma `(in, out)` (tone spec §1).
pub const POSITIVE_GAMMA: (f64, f64) = (1.0, 2.2);

/// True for a B&W negative: negative mode with a monochrome film profile.
pub(crate) fn is_bw_negative(s: &FrameSettings, db: &FilmProfileDb) -> bool {
    s.image_type == ImageType::Negative && negative_profile(db, s).is_monochrome
}

/// The film base block written into a RAW negative file (output spec §5f), for a file of
/// `channels` (3 = RGB, 1 = grey output). `None` for a positive, or when the frame has no
/// measured levels to record.
///
/// [I] The prescan and the final scan use the same exposure, so the scale is 1.0
/// (negative spec §5.4b, "to check on hardware").
pub fn film_base_xmp(
    s: &FrameSettings,
    db: &FilmProfileDb,
    channels: usize,
) -> Option<fileout::film_base::FilmBaseXmp> {
    use crate::state::BaseSource;
    use fileout::film_base::{FilmBaseState, FilmBaseXmp};
    if s.image_type != ImageType::Negative {
        return None;
    }
    let levels = s.neg_levels.as_ref()?;
    let nb = &s.neg_base;
    // to the file's channels: grey output takes the same luma weights as the grey RAW
    // conversion (Rec. 709)
    let fit = |v: [f64; 3]| -> Vec<f64> {
        let v: Vec<f64> = if channels == 1 {
            vec![0.2126 * v[0] + 0.7152 * v[1] + 0.0722 * v[2]]
        } else {
            v.to_vec()
        };
        v.into_iter().map(|x| x.clamp(1.0 / 65535.0, 1.0)).collect()
    };
    let (state, sides) = match (nb.source, nb.value) {
        (BaseSource::Picked, Some(_)) if nb.readings == 0 => (FilmBaseState::PickedSquare, 0),
        (BaseSource::Picked, Some(_)) => (FilmBaseState::Picked, 0),
        (BaseSource::Auto { sides }, Some(_)) => (FilmBaseState::Auto, sides.min(4)),
        (BaseSource::FromFile { auto: true, sides }, Some(_)) => {
            (FilmBaseState::Auto, sides.min(4))
        }
        (BaseSource::FromFile { auto: false, .. }, Some(_)) => (FilmBaseState::Picked, 0),
        _ => (FilmBaseState::NotFound, 0),
    };
    let base = (state != FilmBaseState::NotFound)
        .then(|| nb.value.map(fit))
        .flatten();
    Some(FilmBaseXmp {
        grey_film: is_bw_negative(s, db),
        base,
        state,
        readings: match state {
            FilmBaseState::Auto | FilmBaseState::Picked => nb.readings,
            _ => 0,
        },
        sides,
        scale: 1.0,
        clear_end: fit(nb.frame_clear.unwrap_or(levels.white)),
        dense_end: fit(levels.black),
    })
}

/// The automatics for every frame, slides and negatives alike: the default
/// options for this scanner (tone spec §2.8a). Output targets 0.02 / 0.98 so the white
/// point lands below full white and grain in bright areas keeps its texture; no shadow
/// clip and 0.1 % highlight clip; no automatic midtone shift (for negatives the fitted
/// film curve places the mid-tones, negative spec §5.2a–b).
fn frame_automatics(s: &FrameSettings) -> AutoOptions {
    AutoOptions::gt_x980(if s.cast_removal_on {
        f64::from(s.cast_removal) / 100.0
    } else {
        0.0
    })
}

/// The frame's processing chain, without the final orientation (see [`rotation`]).
/// Slide film color for Positive frames (color adjust spec §3b).
pub fn film_color(
    s: &FrameSettings,
    slide_db: &SlideProfileDb,
) -> Option<pipeline::chain::FilmColor> {
    if s.image_type == ImageType::Negative {
        return None;
    }
    if s.slide_film_strength > 0.0
        && let Some(profile) = slide_profile(slide_db, s)
    {
        return Some(pipeline::chain::FilmColor::from_profile(
            profile,
            (s.slide_film_strength / 100.0).min(1.0),
        ));
    }
    // file input spec §5a: an embedded input profile takes this stage when no Slide Film
    // is chosen (the dye model converts scanner RGB itself)
    // a scanner-class profile (ICC class `scnr`) describes the scan after the gamma;
    // display and color-space profiles describe the
    // file's own encoding
    s.input_profile.clone().map(|p| {
        let pre = p.scanner_class.then_some(POSITIVE_GAMMA);
        pipeline::chain::FilmColor::from_embedded(p, pre)
    })
}

pub fn chain(
    s: &FrameSettings,
    t: Target,
    me: Option<f64>,
    db: &FilmProfileDb,
    slide_db: &SlideProfileDb,
) -> Chain {
    // The tone filter (tone spec §2): the Histogram tool adds manual levels when the
    // automatics are off, its per-channel midtone (positive brightens, so M = −v/100 [our
    // mapping]) and the neutral pipette anchors. (Picture Settings do not feed it; they are
    // the basic tone stage below.)
    // The Histogram panel switched off disables everything it controls: manual levels,
    // midtone, the neutral points and the automatics. (With the panel not open, the
    // toolbar's Auto still applies the automatics.)
    let hist_off = s.tools.contains(&Tool::Histogram) && !s.histogram_on;
    let mut g = Gradation {
        midtone_shape: s.midtone_log,
        ..Default::default()
    };
    for c in 0..3 {
        let ch = &mut g.channels[c];
        let hist_mid = if s.active(Tool::Histogram) {
            s.hist_midtone[c]
        } else {
            0.0
        };
        *ch = ChannelTone {
            midtone: -hist_mid.clamp(-100.0, 100.0) / 100.0,
            ..Default::default()
        };
        if s.active(Tool::Histogram) && !s.auto {
            ch.black_limit = s.shadow[c] / 255.0;
            ch.white_limit = s.highlight[c] / 255.0;
        }
        if !s.neutral_points.is_empty() && !hist_off {
            for (i, &(rgb, target_y)) in s.neutral_points.iter().take(4).enumerate() {
                ch.anchors[i] = (rgb[c], target_y);
            }
        }
    }
    let auto_tone = (s.auto && !hist_off).then(|| frame_automatics(s));

    // Detail tools (IR Dust, Software Dust, Sharpening, Grain Reduction, Exposure Merge)
    // do not run on zoomed-out scanner overviews; they run on zoomed previews, loaded
    // full-resolution files, and final scans (frames/prescan spec §2.5).
    let dust = (t.detail_tools && s.active(Tool::IrDust) && t.has_ir).then(|| dust::Settings {
        strength: s.dust_detection.clamp(1, 20),
        size: s.dust_size.clamp(1, 10),
        repair: match s.dust_mode {
            DustMode::Correct => dust::Repair::Inpaint,
            DustMode::LightenOnly => dust::Repair::GainOnly,
            DustMode::Mark => dust::Repair::Mark,
        },
        // Kodachrome's dyes absorb infrared: its dust mode follows the Slide Film profile
        mode: match s.image_type {
            ImageType::Negative => dust::FilmMode::Negative,
            ImageType::Positive => {
                if slide_profile(slide_db, s).is_some_and(|p| p.ir_absorbs) {
                    dust::FilmMode::Kodachrome
                } else {
                    dust::FilmMode::Slide
                }
            }
        },
        dpi: t.dpi,
        ..Default::default()
    });

    // Software dust removal (soft-dust spec §4f, frames/prescan spec §2.5): gated by
    // `t.detail_tools` so it runs on screen-fit zoom previews, loaded files, and final
    // scans, but never on downscaled scanner overviews.
    let soft_dust = (t.detail_tools && s.active(Tool::SoftDust)).then(|| softdust::Settings {
        detection: s.soft_dust_detection.clamp(1, 20),
        defect_size: s.soft_dust_size.clamp(1, 10),
        extension: s.soft_dust_extension.min(10),
        polarity: match s.soft_dust_polarity {
            SoftDustPolarity::Auto => softdust::Polarity::Auto,
            SoftDustPolarity::Dark => softdust::Polarity::Dark,
            SoftDustPolarity::Bright => softdust::Polarity::Bright,
            SoftDustPolarity::Both => softdust::Polarity::Both,
        },
        mode: match s.soft_dust_mode {
            SoftDustMode::Correct => softdust::Mode::Correct,
            SoftDustMode::Mark => softdust::Mode::Mark,
        },
        dpi: t.dpi,
    });

    let sharpen = (t.detail_tools && s.active(Tool::Usm)).then(|| {
        Sharpen {
            power: s.usm_power / 100.0,
            radius: s.usm_radius,
            threshold: s.usm_threshold / 100.0,
            ..Default::default()
        }
        .scaled_for_preview(t.scale.min(1.0))
    });

    let multi_exposure =
        (t.detail_tools && s.active(Tool::MultiExposure) && t.has_long).then(|| MultiExposure {
            factor: me.unwrap_or(4.0),
            dpi: t.dpi,
            ..Default::default()
        });

    let color_to_gray = color_to_gray(s);
    let is_mono = is_mono(s, db);
    let cms_in = cms_in(s, db);
    let saturation = if is_mono && color_to_gray.is_none() {
        Some(Saturation {
            amount: 0.0,
            protect: false,
        })
    } else {
        // the Saturation slider left Picture Settings with the basic tone controls; the
        // stage stays for monochrome film only
        None
    };

    Chain {
        multi_exposure,
        film_color: film_color(s, slide_db),
        tone_input: tone_input(s, db),
        dust,
        dust_region: s.dust_mask.to_imgproc(),
        soft_dust,
        // the dust brushes (ui spec §5f); nothing painted means the whole frame
        soft_dust_brush: s
            .active(Tool::SoftDust)
            .then(|| s.soft_dust_brush.for_chain())
            .flatten(),
        dust_brush: s
            .active(Tool::IrDust)
            .then(|| s.dust_brush.for_chain())
            .flatten(),
        cms_in,
        gradation: Some(g),
        auto_tone,
        // Picture Settings: the basic tone stage (the Shadows slider replaces the old
        // Shadow Recovery tool)
        basic: Some(imgproc::basic::BasicTone {
            exposure: s.basic_exposure,
            contrast: s.basic_contrast,
            highlights: s.basic_highlights,
            shadows: s.basic_shadows,
            whites: s.basic_whites,
            blacks: s.basic_blacks,
        }),
        saturation,
        color_to_gray,
        // Curves (curves spec §4); a grey picture keeps only the region and RGB curves
        curves: s.active(Tool::Curves).then(|| {
            s.curves
                .to_imgproc(s.depth.is_gray() || s.active(Tool::ColorToGray))
        }),
        sharpen,
        grain: (t.detail_tools && s.active(Tool::Grain)).then(|| GrainReduction {
            power: s.grain_power / 100.0,
            ..Default::default()
        }),
        clone_stamps: if s.active(Tool::Clone) {
            s.clone_strokes.iter().map(|st| st.to_imgproc()).collect()
        } else {
            Vec::new()
        },
        ..Default::default()
    }
}

/// The final orientation (Rot/Flip) as a rotation stage.
pub fn rotation(o: Orientation) -> Rotation {
    Rotation {
        quarter_turns: o.turns as i8,
        flip_h: o.flip_h,
        flip_v: o.flip_v,
        ..Default::default()
    }
}

/// Compute auto-levels `(shadow[0..255], highlight[0..255])` for a frame crop by running
/// the pre-gradation stages (`tone_input` + `cms_in`) and `tone::auto::analyse`.
/// Writing these back into `FrameSettings` keeps the Histogram triangles synced with Auto
/// so grabbing a triangle continues smoothly from the auto levels.
pub fn compute_auto_levels(
    crop: &Image16,
    s: &FrameSettings,
    db: &FilmProfileDb,
    slide_db: &SlideProfileDb,
) -> Option<([f32; 3], [f32; 3])> {
    let is_mono_neg = is_bw_negative(s, db);
    let is_mono = is_mono_neg || s.depth.is_gray();
    let cms_in = (s.image_type == ImageType::Negative && !is_mono).then(|| CmsSettings {
        input: ProfileSource::AdobeRgb1998,
        output: ProfileSource::Srgb,
        ..Default::default()
    });
    let pre = Chain {
        film_color: film_color(s, slide_db),
        tone_input: tone_input(s, db),
        cms_in,
        ..Default::default()
    }
    .run(crop, None)
    .ok()?
    .0;
    let a = imgproc::tone::auto::analyse(&pre, &frame_automatics(s))?;
    let shadow = [0, 1, 2].map(|c| (a.black[c] as f32 * 255.0).round().clamp(0.0, 254.0));
    let highlight = [0, 1, 2].map(|c| {
        (a.white[c] as f32 * 255.0)
            .round()
            .clamp(shadow[c] + 1.0, 255.0)
    });
    Some((shadow, highlight))
}

/// Raw output (HDR RAW): nothing but the orientation.
pub fn raw_chain(o: Orientation) -> Chain {
    Chain {
        rotation: Some(rotation(o)),
        ..Default::default()
    }
}

/// The profile embedded in a processed (not RAW) file: sRGB for color, gamma 2.2 grey for
/// grey depths, the same as the CLI (file output spec §5e, CMS spec §4.4 rule 2).
pub fn output_profile(s: &FrameSettings) -> Option<Vec<u8>> {
    ProfileSource::working(s.depth.is_gray()).icc_bytes().ok()
}

/// The profile embedded in a color RAW file (CMS spec §4.4 rule 3, file output spec §5d).
/// Raw scanner RGB is linear, so a positive RAW file carries a linear-light profile and
/// viewers show it at its true brightness; without one they read the linear values as
/// sRGB and the scan looks far too dark. The profile
/// embedded here is sRGB primaries with gamma 1.0 [I: the
/// scanner's own primaries differ a little]. A RAW negative carries none, as in the
/// original (it is not a viewable image).
/// Grey RAW files carry linear grey for the same reason.
pub fn raw_profile(s: &FrameSettings) -> Option<Vec<u8>> {
    if s.image_type == ImageType::Negative {
        return None;
    }
    // file input spec §5a: RAW data is unchanged, so it keeps the profile it came with
    if !s.depth.is_gray()
        && let Some(p) = &s.input_profile
    {
        return Some(p.icc.to_vec());
    }
    let p = if s.depth.is_gray() {
        ProfileSource::LinearGray
    } else {
        ProfileSource::LinearSrgb
    };
    p.icc_bytes().ok()
}

/// How a RAW frame is shown in the preview: as it will look in a viewer that honours the
/// profile embedded by [`raw_profile`], so linear values are converted to sRGB for the
/// screen (file output spec §5d). RAW negatives are shown as their raw values, like the
/// file without a profile. Display only; the saved RAW data is not changed.
pub fn raw_display_cms(s: &FrameSettings) -> Option<CmsSettings> {
    (s.image_type != ImageType::Negative).then(|| CmsSettings {
        // the file's own embedded profile when it is in use (file input spec §5a)
        input: s
            .input_profile
            .as_ref()
            .map_or(ProfileSource::LinearSrgb, |p| {
                ProfileSource::Icc(p.icc.to_vec())
            }),
        output: ProfileSource::Srgb,
        ..Default::default()
    })
}

/// Color-to-grey mixer settings when the tool is on (order spec step 8a).
fn color_to_gray(s: &FrameSettings) -> Option<ColorToGray> {
    s.active(Tool::ColorToGray).then_some(ColorToGray {
        weights: s.c2g_weights,
        tint_hue: s.c2g_tint_hue,
        tint_strength: s.c2g_tint_strength,
        ..ColorToGray::default()
    })
}

/// Grey output: a monochrome negative profile, or any grey depth option (all 16-bit
/// depth options, `16 → 8 Bit`, `16 Bit` and `16 Bit HDR RAW`, are greyscale).
fn is_mono(s: &FrameSettings, db: &FilmProfileDb) -> bool {
    let is_mono_neg = is_bw_negative(s, db);
    is_mono_neg || s.depth.is_gray()
}

/// Negative mode treats negative conversion output as Adobe RGB (1998) and converts to the sRGB
/// working/display space (CMS spec §4.1, negative spec §4.1); not for grey output.
pub fn cms_in(s: &FrameSettings, db: &FilmProfileDb) -> Option<CmsSettings> {
    (s.image_type == ImageType::Negative && !is_mono(s, db)).then(|| CmsSettings {
        input: ProfileSource::AdobeRgb1998,
        output: ProfileSource::Srgb,
        ..CmsSettings::default()
    })
}

/// Evaluate a single raw scanner RGB pixel through the pre-gradation stages (tone input,
/// negative input CMS and color-to-grey) so Shadow, Highlight, and Neutral pipettes
/// sample in the exact `0..1` input space seen by Histogram and Gradation.
pub fn pre_gradation_rgb(
    raw: [u16; 3],
    s: &FrameSettings,
    db: &FilmProfileDb,
    slide_db: &SlideProfileDb,
) -> [f32; 3] {
    // The stages before gradation, decided exactly as in [`chain`]: tone input, input
    // color management and color-to-grey (order spec steps 3, 6 and 8a).
    let c = Chain {
        film_color: film_color(s, slide_db),
        tone_input: tone_input(s, db),
        cms_in: cms_in(s, db),
        color_to_gray: color_to_gray(s),
        ..Default::default()
    };
    let img = Image16::from_vec(1, 1, 3, raw.to_vec()).expect("1x1 rgb");
    match c.run(&img, None) {
        Ok((out, _)) => {
            let d = out.data();
            [
                f32::from(d[0]) / 65535.0,
                f32::from(d[1]) / 65535.0,
                f32::from(d[2]) / 65535.0,
            ]
        }
        Err(_) => [
            f32::from(raw[0]) / 65535.0,
            f32::from(raw[1]) / 65535.0,
            f32::from(raw[2]) / 65535.0,
        ],
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::Depth;

    #[test]
    fn film_base_block_follows_the_frame() {
        // output spec §5f: the block records the frame's base and its state, in the
        // file's channels; positives and unmeasured frames carry none
        use crate::state::{BaseSource, FilmBase, NegLevels};
        use fileout::film_base::FilmBaseState;
        let db = FilmProfileDb::new();
        let levels = NegLevels {
            white: [0.25, 0.08, 0.04],
            black: [0.01, 0.004, 0.002],
            neutralize: [1.0; 3],
        };
        let mut s = FrameSettings {
            image_type: ImageType::Negative,
            neg_levels: Some(levels.clone()),
            neg_base: FilmBase {
                source: BaseSource::Auto { sides: 2 },
                value: Some([0.306, 0.114, 0.074]),
                frame_clear: Some([0.25, 0.08, 0.04]),
                readings: 58,
                ..Default::default()
            },
            ..Default::default()
        };
        let f = film_base_xmp(&s, &db, 3).unwrap();
        assert_eq!(f.state, FilmBaseState::Auto);
        assert_eq!(f.base, Some(vec![0.306, 0.114, 0.074]));
        assert_eq!((f.readings, f.sides), (58, 2));
        assert_eq!(f.clear_end, vec![0.25, 0.08, 0.04]);
        // grey output: one luma level
        let g = film_base_xmp(&s, &db, 1).unwrap();
        let want = 0.2126 * 0.306 + 0.7152 * 0.114 + 0.0722 * 0.074;
        assert!((g.base.unwrap()[0] - want).abs() < 1e-12);
        // a picked 1 mm square
        s.neg_base.source = BaseSource::Picked;
        s.neg_base.readings = 0;
        assert_eq!(
            film_base_xmp(&s, &db, 3).unwrap().state,
            FilmBaseState::PickedSquare
        );
        // Auto found nothing: the state is recorded, with no base
        s.neg_base.source = BaseSource::Auto { sides: 0 };
        s.neg_base.value = None;
        let n = film_base_xmp(&s, &db, 3).unwrap();
        assert_eq!((n.state, n.base), (FilmBaseState::NotFound, None));
        // no levels measured, or a positive: no block
        s.neg_levels = None;
        assert!(film_base_xmp(&s, &db, 3).is_none());
        s.neg_levels = Some(levels);
        s.image_type = ImageType::Positive;
        assert!(film_base_xmp(&s, &db, 3).is_none());
    }

    /// A custom film saved from `film` as the profile editor saves it, read back from its file.
    fn custom_copy(film: &Profile, iso: &str, a: &negative::custom::Adjustments) -> FilmProfileDb {
        let base = Profile {
            film_type: iso.into(),
            ..film.custom_base()
        };
        let mut own = FilmProfileDb::new();
        own.upsert(Profile {
            curves: base.adjusted_curves(a),
            ..base
        });
        let mut db = FilmProfileDb::new();
        db.merge(FilmProfileDb::from_text(&own.to_text()).unwrap());
        db
    }

    /// The film's conversion curve for a frame with the given levels, on a fine grid.
    fn curves_for(db: &FilmProfileDb, film: &Profile, iso: &str, black: [f64; 3]) -> Vec<f64> {
        let s = FrameSettings {
            image_type: ImageType::Negative,
            neg_vendor: film.vendor.clone(),
            neg_type: film.brand.clone(),
            neg_iso: iso.into(),
            neg_levels: Some(crate::state::NegLevels {
                white: [0.30, 0.11, 0.07],
                black,
                neutralize: [1.0; 3],
            }),
            ..Default::default()
        };
        let p = inversion_profile(db, &s);
        assert_eq!(p.film_type, iso, "the film itself was found");
        let mut out = Vec::new();
        for c in &p.curves {
            for ch in &c.channels {
                out.extend(
                    (0..=200).map(|i| {
                        negative::custom::sample(ch, f64::from(i) / 200.0).powf(1.0 / 2.2)
                    }),
                );
            }
        }
        out
    }

    #[test]
    fn a_saved_copy_of_a_film_converts_like_the_original() {
        // negative spec §4.2 "Custom profiles": a thin, a dense and a very dense frame
        let shipped = load_shipped_films();
        let mut films: Vec<Profile> = shipped
            .profiles_for_source(SCANNER_SOURCE)
            .into_iter()
            .cloned()
            .collect();
        assert!(films.iter().filter(|p| p.spans.is_some()).count() >= 27);
        films.extend([Profile::standard(), Profile::monochrome()]);
        let none = negative::custom::Adjustments::default();
        for film in &films {
            for black in [
                [0.10, 0.03, 0.015],
                [0.006, 0.002, 0.0008],
                [0.001, 0.0004, 0.0003],
            ] {
                let was = curves_for(&shipped, film, &film.film_type, black);
                let now = curves_for(&custom_copy(film, "copy", &none), film, "copy", black);
                let worst = was
                    .iter()
                    .zip(&now)
                    .map(|(a, b)| (a - b).abs())
                    .fold(0.0, f64::max);
                // the generic B&W curve is not a straight line between its points
                let limit = if film.is_generic_monochrome() {
                    0.006
                } else {
                    1e-3
                };
                assert!(worst < limit, "{}: {worst}", film.name);
            }
        }
    }

    #[test]
    fn changes_saved_under_the_generic_name_are_used() {
        let lighter = negative::custom::Adjustments {
            gamma: [1.5; 3],
            ..Default::default()
        };
        for film in [Profile::standard(), Profile::monochrome()] {
            let black = [0.02, 0.007, 0.004];
            let was = curves_for(&FilmProfileDb::new(), &film, &film.film_type, black);
            let db = custom_copy(&film, &film.film_type, &lighter);
            let now = curves_for(&db, &film, &film.film_type, black);
            let mean = |v: &[f64]| v.iter().sum::<f64>() / v.len() as f64;
            assert!(mean(&now) > mean(&was) + 0.02, "{}", film.name);
        }
    }

    fn load_shipped_films() -> FilmProfileDb {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../profiles.filmdb");
        let mut db = FilmProfileDb::new();
        db.merge(FilmProfileDb::load_file(&path).unwrap());
        db
    }

    #[test]
    fn raw_profile_is_linear_for_positives_and_absent_for_negatives() {
        // file output spec §5d
        let pos = FrameSettings {
            image_type: ImageType::Positive,
            ..Default::default()
        };
        let icc = raw_profile(&pos).expect("positive RAW gets a profile");
        assert_eq!(&icc[36..40], b"acsp");
        assert_eq!(icc, ProfileSource::LinearSrgb.icc_bytes().unwrap());
        let neg = FrameSettings {
            image_type: ImageType::Negative,
            ..Default::default()
        };
        assert!(raw_profile(&neg).is_none());
    }

    #[test]
    fn embedded_input_profile_takes_the_film_color_stage_for_positives() {
        // file input spec §5a
        let srgb = ProfileSource::Srgb.icc_bytes().unwrap();
        let ep = pipeline::chain::EmbeddedProfile::new(srgb.clone());
        let sdb = SlideProfileDb::new();
        let pos = FrameSettings {
            image_type: ImageType::Positive,
            depth: Depth::Raw48,
            input_profile: Some(ep.clone()),
            ..Default::default()
        };
        let fc = film_color(&pos, &sdb).expect("positive uses the embedded profile");
        assert_eq!(fc.input_profile.as_ref(), Some(&ep));
        // RAW data is unchanged, so it keeps the profile it came with
        assert_eq!(raw_profile(&pos).unwrap(), srgb);
        // negatives ignore it
        let neg = FrameSettings {
            image_type: ImageType::Negative,
            ..pos.clone()
        };
        assert!(film_color(&neg, &sdb).is_none());

        // An sRGB-encoded file is no longer gamma-encoded twice: through its profile and
        // the positive gamma, mid-grey stays mid-grey (within 1 %), where the plain gamma
        // alone lifts it to about 73 %.
        let img = Image16::from_vec(1, 1, 3, vec![32768; 3]).unwrap();
        let run = |fc: Option<pipeline::chain::FilmColor>| {
            Chain {
                film_color: fc,
                tone_input: ToneInput::Gamma {
                    gamma_in: 1.0,
                    gamma_out: 2.2,
                },
                ..Default::default()
            }
            .run(&img, None)
            .unwrap()
            .0
            .data()[1]
        };
        let with = run(Some(pipeline::chain::FilmColor::from_embedded(
            ep.clone(),
            None,
        )));
        assert!(
            (f64::from(with) / 32768.0 - 1.0).abs() < 0.01,
            "with profile: {with}"
        );
        let without = run(None);
        assert!(without > 46000, "plain gamma: {without}");

        // A scanner-class profile (ICC class `scnr`) goes after the gamma: the same sRGB curve marked as a scanner profile
        // leaves the plain gamma result nearly as it is.
        assert!(!ep.scanner_class);
        let mut scnr = srgb.clone();
        scnr[12..16].copy_from_slice(b"scnr");
        let sp = pipeline::chain::EmbeddedProfile::new(scnr);
        assert!(sp.scanner_class);
        let pos_scnr = FrameSettings {
            input_profile: Some(sp),
            ..pos.clone()
        };
        let fc = film_color(&pos_scnr, &sdb).unwrap();
        assert_eq!(fc.pre_gamma, Some(POSITIVE_GAMMA));
        let after = run(Some(fc));
        assert!(
            (i32::from(after) - i32::from(without)).abs() < 700,
            "scanner profile after gamma: {after}, plain gamma: {without}"
        );
    }

    #[test]
    fn processed_grey_embeds_the_same_grey_profile_as_the_cli() {
        // file output spec §5e: sRGB for color, gamma 2.2 grey for grey depths
        let color = FrameSettings {
            depth: Depth::Bits48,
            ..Default::default()
        };
        assert_eq!(
            output_profile(&color).unwrap(),
            ProfileSource::Srgb.icc_bytes().unwrap()
        );
        for depth in [Depth::Gray16, Depth::Gray8] {
            let grey = FrameSettings {
                depth,
                ..Default::default()
            };
            let icc = output_profile(&grey).expect("processed grey gets a profile");
            assert_eq!(icc, ProfileSource::working(true).icc_bytes().unwrap());
            assert!(ProfileSource::Icc(icc).is_gray().unwrap());
        }
    }

    /// Diagnostic on a real raw negative (not run by default):
    /// `SCANNERCRAFT_BW_RAW=<16-bit grey raw TIFF> cargo test -p gui bw_raw -- --ignored --nocapture`
    /// Color-negative diagnostic: run the app's chain on a raw 48-bit scan with the generic
    /// and the Kodak Portra 400 profiles and save 8-bit TIFFs for comparison
    /// (`SCANNERCRAFT_COL_RAW`, `SCANNERCRAFT_COL_OUT`).
    #[test]
    #[ignore]
    fn color_raw_compare() {
        let (Ok(path), Ok(dir)) = (
            std::env::var("SCANNERCRAFT_COL_RAW"),
            std::env::var("SCANNERCRAFT_COL_OUT"),
        ) else {
            return;
        };
        // A test binary sits in target/*/deps, where the app's search does not reach the
        // workspace's profiles.filmdb; without it Kodak Portra 400 is missing.
        let ws_db = concat!(env!("CARGO_MANIFEST_DIR"), "/../../profiles.filmdb");
        let db = match FilmProfileDb::load_file(std::path::Path::new(ws_db)) {
            Ok(d) if std::env::var_os("SCANNERCRAFT_FILMDB").is_none() => {
                let mut db = FilmProfileDb::new();
                db.merge(d);
                db
            }
            _ => load_base_film_db(),
        };
        let (raw, _) = fileout::load_with_infrared(std::path::Path::new(&path)).unwrap();
        let prescan = imgproc::geometry::scale(
            &raw,
            raw.width() / 15,
            raw.height() / 15,
            pipeline::chain::RUNTIME_KERNEL,
        );
        let t = Target {
            dpi: 2400,
            scale: 1.0,
            has_ir: false,
            has_long: false,
            detail_tools: true,
        };
        for (name, vendor, brand, iso) in [
            ("Other", "Other", "Other", "<Standard>"),
            ("KP4", "Kodak", "Portra", "400"),
        ] {
            let mut s = FrameSettings {
                image_type: ImageType::Negative,
                neg_vendor: vendor.into(),
                neg_type: brand.into(),
                neg_iso: iso.into(),
                depth: crate::state::Depth::Bits48,
                auto: true,
                ..Default::default()
            };
            s.neg_levels = negative_levels(&prescan, &s, &db, None);
            // SCANNERCRAFT_COL_LEVELS = "wr,wg,wb,br,bg,bb": the app's measured levels
            if let Ok(v) = std::env::var("SCANNERCRAFT_COL_LEVELS")
                && let Some(l) = &mut s.neg_levels
            {
                let v: Vec<f64> = v.split(',').map(|x| x.trim().parse().unwrap()).collect();
                l.white = [v[0], v[1], v[2]];
                l.black = [v[3], v[4], v[5]];
            }
            let l = s.neg_levels.clone().unwrap();
            let range = [0, 1, 2].map(|c| l.black[c] / l.white[c]);
            // (suffix, S-curve exponent for the fitted generic profile, or None for the app)
            let variants: &[(&str, Option<f64>)] = if name == "Other" {
                &[("", None), ("_a12", Some(1.2)), ("_a16", Some(1.6))]
            } else {
                &[("", None)]
            };
            let sdb = SlideProfileDb::new();
            for (suffix, a) in variants {
                let mut c = chain(&s, t, None, &db, &sdb);
                if let Some(a) = a
                    && let ToneInput::Negative { profile, .. } = &mut c.tone_input
                {
                    **profile = negative::Profile::standard_fitted_with(range, *a);
                }
                let (out, rep) = c.run(&raw, None).unwrap();
                println!(
                    "{name}{suffix}: range {range:.3?} automatics {:?}",
                    rep.auto_tone
                );
                let p = std::path::Path::new(&dir).join(format!("P400_raw1_{name}{suffix}_SC.tif"));
                fileout::save_tiff(&p, &out, 2400, fileout::OutputDepth::Bits8).unwrap();
            }
        }
    }

    #[test]
    #[ignore]
    fn bw_raw_sky_clipping() {
        let Ok(path) = std::env::var("SCANNERCRAFT_BW_RAW") else {
            return;
        };
        let db = FilmProfileDb::new();
        let raw = fileout::load_tiff16(std::path::Path::new(&path)).unwrap();
        // 2400 ppi scan, 160 ppi prescan
        let prescan = imgproc::geometry::scale(
            &raw,
            raw.width() / 15,
            raw.height() / 15,
            pipeline::chain::RUNTIME_KERNEL,
        );
        let mut s = FrameSettings {
            image_type: ImageType::Negative,
            neg_vendor: "Other".into(),
            neg_type: "Other".into(),
            neg_iso: "<Monochrome>".into(),
            depth: crate::state::Depth::Gray16,
            auto: true,
            ..Default::default()
        };
        s.neg_levels = negative_levels(&prescan, &s, &db, None);
        let t = Target {
            dpi: 2400,
            scale: 1.0,
            has_ir: false,
            has_long: false,
            detail_tools: true,
        };
        // sky: mean, share clipped to white, grain (std of pixel − 9×9 box mean)
        let sky = |img: &Image16| {
            let (w, ch) = (img.width() as usize, img.channels() as usize);
            let at = |x: usize, y: usize| f64::from(img.data()[(y * w + x) * ch]) / 65535.0;
            let (mut v, mut g) = (Vec::new(), Vec::new());
            for y in 40..200 {
                for x in 1350..1750 {
                    let p = at(x, y);
                    let mut m = 0.0;
                    for yy in y - 4..=y + 4 {
                        for xx in x - 4..=x + 4 {
                            m += at(xx, yy);
                        }
                    }
                    v.push(p);
                    g.push(p - m / 81.0);
                }
            }
            let n = v.len() as f64;
            let mean = v.iter().sum::<f64>() / n;
            let clipped = v.iter().filter(|&&x| x >= 0.999).count() as f64 / n;
            let gm = g.iter().sum::<f64>() / n;
            let std = (g.iter().map(|x| (x - gm) * (x - gm)).sum::<f64>() / n).sqrt();
            (mean, clipped, std)
        };
        // mean and grain of a region given as (y0, y1, x0, x1)
        let region = |img: &Image16, (y0, y1, x0, x1): (usize, usize, usize, usize)| {
            let (w, ch) = (img.width() as usize, img.channels() as usize);
            let at = |x: usize, y: usize| f64::from(img.data()[(y * w + x) * ch]) / 65535.0;
            let mut g = Vec::new();
            let mut sum = 0.0;
            for y in y0..y1 {
                for x in x0..x1 {
                    let mut m = 0.0;
                    for yy in y - 4..=y + 4 {
                        for xx in x - 4..=x + 4 {
                            m += at(xx, yy);
                        }
                    }
                    sum += at(x, y);
                    g.push(at(x, y) - m / 81.0);
                }
            }
            let n = g.len() as f64;
            let gm = g.iter().sum::<f64>() / n;
            (
                sum / n,
                (g.iter().map(|x| (x - gm) * (x - gm)).sum::<f64>() / n).sqrt(),
            )
        };
        // (name, keep the fixed-range curve, shoulder, generic automatics); the last row is
        // what the app does. Reference values for the same frame: sky 0.923 grain 0.0253, fence
        // 0.677 grain 0.0569, quantiles 0.098 0.173 0.255 0.388 0.906.
        for (name, fixed, shoulder, generic_auto) in [
            ("fixed range, flat clip", true, 0.0, true),
            ("fixed range + shoulder", true, NEG_HIGHLIGHT_SHOULDER, true),
            ("fitted range", false, NEG_HIGHLIGHT_SHOULDER, true),
            (
                "fitted + B&W automatics (app)",
                false,
                NEG_HIGHLIGHT_SHOULDER,
                false,
            ),
        ] {
            let sdb = SlideProfileDb::new();
            let mut c = chain(&s, t, None, &db, &sdb);
            if let ToneInput::Negative { settings, profile } = &mut c.tone_input {
                settings.shoulder = shoulder;
                if shoulder == 0.0 {
                    settings.target_black = [1.0; 3];
                }
                if fixed {
                    **profile = negative::Profile::monochrome();
                }
            }
            if generic_auto && let Some(o) = &mut c.auto_tone {
                *o = AutoOptions {
                    cast_removal: o.cast_removal,
                    ..Default::default()
                };
            }
            let (out, _) = c.run(&raw, None).unwrap();
            let (mean, clipped, std) = sky(&out);
            let (fence, fence_grain) = region(&out, (1680, 1800, 1500, 1700));
            let mut all: Vec<u16> = out.data().iter().step_by(7).copied().collect();
            all.sort_unstable();
            let q = |p: f64| f64::from(all[((all.len() - 1) as f64 * p) as usize]) / 65535.0;
            if let Ok(dir) = std::env::var("SCANNERCRAFT_BW_OUT") {
                let p = std::path::Path::new(&dir).join(format!(
                    "{}.tif",
                    name.replace([' ', ':', ',', '(', ')'], "_")
                ));
                fileout::save_tiff16(&p, &out, 2400).unwrap();
            }
            println!(
                "{name}: sky mean {mean:.3} grain {std:.4} clipped {:.1} % | fence mean \
                 {fence:.3} grain {fence_grain:.4} | quantiles 5/25/50/75/95 % = {:.3} {:.3} \
                 {:.3} {:.3} {:.3}",
                clipped * 100.0,
                q(0.05),
                q(0.25),
                q(0.5),
                q(0.75),
                q(0.95)
            );
        }
    }

    #[test]
    fn closed_tools_do_nothing() {
        let mut s = FrameSettings {
            usm_on: true,
            ..Default::default()
        };
        let t = Target {
            dpi: 300,
            scale: 1.0,
            has_ir: true,
            has_long: false,
            detail_tools: true,
        };
        let db = FilmProfileDb::new();
        let sdb = SlideProfileDb::new();
        // enabled but not in the stack: off
        assert!(chain(&s, t, None, &db, &sdb).sharpen.is_none());
        s.open(Tool::Usm);
        assert!(chain(&s, t, None, &db, &sdb).sharpen.is_some());
        s.set_enabled(Tool::Usm, false);
        assert!(chain(&s, t, None, &db, &sdb).sharpen.is_none());
    }

    #[test]
    fn picture_settings_feed_the_basic_tone_stage() {
        let t = Target {
            dpi: 300,
            scale: 1.0,
            has_ir: false,
            has_long: false,
            detail_tools: true,
        };
        let db = FilmProfileDb::new();
        let sdb = SlideProfileDb::new();
        let mut s = FrameSettings {
            image_type: ImageType::Positive,
            ..Default::default()
        };
        // defaults: an identity basic stage, no saturation, gradation without midtone
        let c0 = chain(&s, t, None, &db, &sdb);
        assert!(c0.basic.unwrap().is_identity());
        assert!(c0.saturation.is_none());
        assert_eq!(c0.gradation.as_ref().unwrap().channels[0].midtone, 0.0);

        s.basic_exposure = 1.0;
        s.basic_shadows = 40.0;
        s.basic_whites = -20.0;
        let b = chain(&s, t, None, &db, &sdb).basic.unwrap();
        assert_eq!((b.exposure, b.shadows, b.whites), (1.0, 40.0, -20.0));

        // the Histogram midtone only counts while that tool is on
        s.hist_midtone = [50.0; 3];
        let g = chain(&s, t, None, &db, &sdb).gradation.unwrap();
        assert_eq!(g.channels[0].midtone, 0.0);
        s.open(Tool::Histogram);
        let g = chain(&s, t, None, &db, &sdb).gradation.unwrap();
        assert!((g.channels[0].midtone + 0.5).abs() < 1e-9);
    }

    #[test]
    fn histogram_switched_off_disables_automatics_and_neutral_points() {
        let t = Target {
            dpi: 300,
            scale: 1.0,
            has_ir: false,
            has_long: false,
            detail_tools: true,
        };
        let db = FilmProfileDb::new();
        let sdb = SlideProfileDb::new();
        let mut s = FrameSettings {
            image_type: ImageType::Positive,
            auto: true,
            ..Default::default()
        };
        s.neutral_points.push(([0.5, 0.4, 0.3], 0.4));
        // not open: the toolbar's Auto still applies
        assert!(chain(&s, t, None, &db, &sdb).auto_tone.is_some());
        s.open(Tool::Histogram);
        assert!(chain(&s, t, None, &db, &sdb).auto_tone.is_some());
        s.set_enabled(Tool::Histogram, false);
        let c = chain(&s, t, None, &db, &sdb);
        assert!(c.auto_tone.is_none(), "automatics off with the panel off");
        assert_eq!(
            c.gradation.unwrap().channels[0].anchors[0],
            (0.0, 0.0),
            "no neutral anchor"
        );
    }

    #[test]
    fn neutral_pipette_anchors_neutralize_cast() {
        let db = FilmProfileDb::new();
        let sdb = SlideProfileDb::new();
        let t = Target {
            dpi: 300,
            scale: 1.0,
            has_ir: false,
            has_long: false,
            detail_tools: true,
        };
        let mut s = FrameSettings {
            image_type: ImageType::Positive,
            ..Default::default()
        };
        // A warm-cast grey pixel in raw linear space
        let raw = [22_000u16, 16_000, 10_000];
        let pre = pre_gradation_rgb(raw, &s, &db, &sdb);
        let target_y = 0.299 * pre[0] + 0.587 * pre[1] + 0.114 * pre[2];
        s.neutral_points.push((pre, target_y));

        // Sample a neighbouring pixel slightly offset from the exact anchor index
        // (since anchor_remap interpolates neighbours smoothly around each anchor).
        let probe = Image16::from_vec(1, 1, 3, vec![22_100, 16_080, 10_050]).unwrap();
        let (out, _) = chain(&s, t, None, &db, &sdb).run(&probe, None).unwrap();
        let d = out.data();
        let r = i32::from(d[0] >> 8);
        let g = i32::from(d[1] >> 8);
        let b = i32::from(d[2] >> 8);
        assert!(
            (r - g).abs() <= 2 && (g - b).abs() <= 2,
            "expected neutralised RGB, got ({r}, {g}, {b})"
        );
    }

    #[test]
    fn overview_gates_off_all_five_detail_tools_and_keeps_tone() {
        let db = FilmProfileDb::new();
        let sdb = SlideProfileDb::new();
        let mut s = FrameSettings {
            image_type: ImageType::Positive,
            auto: true,
            basic_exposure: 0.5,
            ..Default::default()
        };
        for tool in [
            Tool::IrDust,
            Tool::SoftDust,
            Tool::Usm,
            Tool::Grain,
            Tool::MultiExposure,
        ] {
            s.open(tool);
        }
        let overview = Target {
            dpi: 300,
            scale: 0.5,
            has_ir: true,
            has_long: true,
            detail_tools: false,
        };
        let c = chain(&s, overview, Some(4.0), &db, &sdb);
        assert!(c.dust.is_none(), "IR Dust skipped on scanner overview");
        assert!(
            c.soft_dust.is_none(),
            "Software Dust skipped on scanner overview"
        );
        assert!(
            c.sharpen.is_none(),
            "Sharpening skipped on scanner overview"
        );
        assert!(
            c.grain.is_none(),
            "Grain Reduction skipped on scanner overview"
        );
        assert!(
            c.multi_exposure.is_none(),
            "Exposure Merge skipped on scanner overview"
        );
        // Tone and color stages still run on the overview.
        assert!(c.gradation.is_some());
        assert!(c.auto_tone.is_some());
        assert_eq!(c.basic.unwrap().exposure, 0.5);
    }

    #[test]
    fn zoomed_preview_runs_detail_tools_even_below_085_scale() {
        let db = FilmProfileDb::new();
        let sdb = SlideProfileDb::new();
        let mut s = FrameSettings {
            image_type: ImageType::Positive,
            ..Default::default()
        };
        for tool in [
            Tool::IrDust,
            Tool::SoftDust,
            Tool::Usm,
            Tool::Grain,
            Tool::MultiExposure,
        ] {
            s.open(tool);
        }
        // Screen-fit zoom prescan at 720 ppi for a 2400 ppi output -> scale 0.3.
        let zoom = Target {
            dpi: 720,
            scale: 0.3,
            has_ir: true,
            has_long: true,
            detail_tools: true,
        };
        let c = chain(&s, zoom, Some(4.0), &db, &sdb);
        assert!(c.dust.is_some());
        assert!(c.soft_dust.is_some());
        assert!(c.grain.is_some());
        assert!(c.multi_exposure.is_some());
        let sh = c.sharpen.expect("Sharpening runs on zoom preview");
        let full = Sharpen {
            power: s.usm_power / 100.0,
            radius: s.usm_radius,
            threshold: s.usm_threshold / 100.0,
            ..Default::default()
        };
        let expected = full.scaled_for_preview(0.3);
        assert!((sh.radius - expected.radius).abs() < 1e-6);
        assert!((sh.power - expected.power).abs() < 1e-6);
    }
}
