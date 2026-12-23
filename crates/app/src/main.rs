//! `scannercraft-cli`: command-line front end.
//!
//! List the scanner, show its identity, scan color (+ infrared) to 16-bit TIFF, and
//! remove dust from a scan using its infrared plane, invert negatives, and run the whole
//! filter chain.

mod process;

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use clap::{Parser, Subcommand, ValueEnum};
use log::info;
use pipeline::RawPass;
use scan_proto::settings::GammaMode;
use scan_proto::{ColorMode, ScanSettings, Session, Source, StdDelay};
use scan_usb::UsbTransport;

#[derive(Parser)]
#[command(
    version,
    about = "Film scanning for the Epson GT-X980 / Perfection V800/V850"
)]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// List attached scanners.
    List,
    /// Show status, identity and maximum bit depth.
    Info,
    /// Make one scan pass and save it as a 16-bit TIFF.
    Scan(ScanArgs),
    /// Remove dust and scratches from a color scan using its infrared scan.
    Clean(CleanArgs),
    /// Turn a raw color-negative scan into a positive (orange mask removed).
    Invert(InvertArgs),
    /// Run the whole filter chain on a raw scan: inversion or gamma, dust removal,
    /// levels and curves, shadows, saturation, sharpening, grain, color management.
    Process(process::ProcessArgs),
    /// Find the frames on a raw film prescan and list them (mm from the top-left).
    Frames(FramesArgs),
    /// Calibrate the scanner from an IT8.7 target scan and CGATS reference file, emitting a
    /// 33×33×33 16-bit CLUT ICC profile (or verify an existing ICC profile's ΔE00).
    It8(It8Args),
}

#[derive(clap::Args)]
struct It8Args {
    /// Scanned IT8.7 target (16-bit RGB TIFF).
    input: PathBuf,
    /// CGATS / IT8.7 reference file (.txt / .it8) containing SAMPLE_ID and XYZ/Lab values.
    #[arg(long = "ref")]
    reference: PathBuf,
    /// Output ICC profile path (ignored when --verify is used).
    #[arg(short, long, default_value = "scanner_it8.icc")]
    out: PathBuf,
    /// Normalised target grid bounds "x0,y0,x1,y1" in 0..1 (default: full image).
    #[arg(long, value_parser = parse_grid)]
    grid: Option<[f32; 4]>,
    /// Input gamma of the scanned target (1.0 for raw linear scans, 2.2 for gamma-encoded).
    #[arg(long, default_value_t = 1.0)]
    gamma_in: f64,
    /// Target gamma stored in the profile TRC and used for deep-shadow extrapolation.
    #[arg(long, default_value_t = 2.2)]
    gamma_target: f64,
    /// Profile description stored in the ICC `desc` tag.
    #[arg(long, default_value = "ScannerCraft IT8 Scanner Profile")]
    description: String,
    /// Verify an existing ICC profile against the target scan instead of building a new one.
    #[arg(long)]
    verify: Option<PathBuf>,
}

#[derive(clap::Args)]
struct FramesArgs {
    /// Raw prescan (16-bit RGB TIFF).
    input: PathBuf,
    /// Prescan resolution (default: read from the file, else 300).
    #[arg(long)]
    dpi: Option<u32>,
    /// The film is a positive (slides in strips).
    #[arg(long)]
    positive: bool,
    /// Nominal frame length along the strip in mm (36 for 35 mm, 56 for 6×6, …).
    #[arg(long)]
    frame_mm: Option<f32>,
    /// Find mounted 35 mm slides in a slide holder instead of frames along strips.
    #[arg(long)]
    slides: bool,
}

#[derive(clap::Args)]
struct InvertArgs {
    /// Output sample depth: 16 (48-bit color) or 8 (24-bit color).
    #[arg(long, default_value_t = 16, value_parser = parse_depth)]
    bits: u8,
    /// Raw negative scan (16-bit RGB TIFF, optionally already cleaned).
    input: PathBuf,
    /// Output file.
    #[arg(short, long, default_value = "positive.tif")]
    out: PathBuf,
    /// Histogram clip for automatic levels, 0–100 (16 = 0.016 % per end; negative spec §5.4).
    #[arg(long, default_value_t = 16.0)]
    tolerance: f64,
    /// Ignore this fraction of the frame around the edges when measuring levels.
    #[arg(long, default_value_t = 0.1)]
    margin: f64,
    /// Balance the colors automatically (grey-world).
    #[arg(long)]
    neutralize: bool,
    /// Output gamma.
    #[arg(long, default_value_t = 2.2)]
    gamma: f64,
    /// Film-base level "r,g,b" in 0–1 (skips automatic levels; needs --black too).
    #[arg(long, value_parser = parse_rgb, requires = "black")]
    white: Option<[f64; 3]>,
    /// Densest level "r,g,b" in 0–1.
    #[arg(long, value_parser = parse_rgb, requires = "white")]
    black: Option<[f64; 3]>,
    /// Resolution written into the TIFF.
    #[arg(long, default_value_t = 2400)]
    dpi: u32,
}

fn parse_rgb(s: &str) -> Result<[f64; 3], String> {
    let v: Vec<f64> = s
        .split(',')
        .map(|t| t.trim().parse::<f64>().map_err(|e| e.to_string()))
        .collect::<Result<_, _>>()?;
    v.try_into().map_err(|_| "expected r,g,b".to_string())
}

#[derive(Clone, Copy, ValueEnum)]
pub(crate) enum FilmArg {
    Negative,
    Slide,
}

/// Load the external slide film database (`slides.filmdb`) from `SCANNERCRAFT_SLIDEDB`,
/// next to the executable, or the current working directory.
pub(crate) fn load_slide_db() -> imgproc::slidefilm::SlideProfileDb {
    let mut db = imgproc::slidefilm::SlideProfileDb::new();
    let mut paths = Vec::new();
    if let Ok(p) = std::env::var("SCANNERCRAFT_SLIDEDB") {
        paths.push(PathBuf::from(p));
    }
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        paths.push(dir.join("slides.filmdb"));
        if let Some(root) = dir.parent().and_then(|p| p.parent()) {
            paths.push(root.join("slides.filmdb"));
        }
    }
    paths.push(PathBuf::from("slides.filmdb"));
    for p in paths {
        if p.exists()
            && let Ok(loaded) = imgproc::slidefilm::SlideProfileDb::load_file(&p)
        {
            db.merge(loaded);
            break;
        }
    }
    db
}

/// Infrared dust removal mode, as the app chooses it: slide profiles with `ir_absorbs`
/// (Kodachrome K-14) use the Kodachrome mode (infrared dust removal spec §2a).
pub(crate) fn dust_mode(
    film: FilmArg,
    slide_profile: Option<&imgproc::slidefilm::SlideProfile>,
) -> imgproc::dust::FilmMode {
    match (film, slide_profile) {
        (FilmArg::Negative, _) => imgproc::dust::FilmMode::Negative,
        (FilmArg::Slide, Some(p)) if p.ir_absorbs => imgproc::dust::FilmMode::Kodachrome,
        (FilmArg::Slide, _) => imgproc::dust::FilmMode::Slide,
    }
}

#[derive(clap::Args)]
struct CleanArgs {
    /// Output sample depth: 16 (48-bit color) or 8 (24-bit color).
    #[arg(long, default_value_t = 16, value_parser = parse_depth)]
    bits: u8,
    /// Color scan (16-bit RGB TIFF, raw — before inversion).
    rgb: PathBuf,
    /// Infrared scan of the same area (default: the color file name with "-ir").
    #[arg(long)]
    ir: Option<PathBuf>,
    /// Output file.
    #[arg(short, long, default_value = "clean.tif")]
    out: PathBuf,
    /// Scan resolution in ppi (sets the defect size scale).
    #[arg(long, default_value_t = 2400)]
    dpi: u32,
    #[arg(long, value_enum, default_value_t = FilmArg::Negative)]
    film: FilmArg,
    /// Slide film name from `slides.filmdb` (e.g. `kodachrome64`, `velvia50`, or
    /// `Fujifilm/Velvia/50`).
    #[arg(long)]
    slide_film: Option<String>,
    /// Detection strength, 1–20.
    #[arg(long, default_value_t = 10, value_parser = clap::value_parser!(u8).range(1..=20))]
    strength: u8,
    /// Defect size, 1–10.
    #[arg(long, default_value_t = 5, value_parser = clap::value_parser!(u8).range(1..=10))]
    size: u8,
    /// Grow each defect by this many pixels before filling.
    #[arg(long, default_value_t = 1)]
    extension: u32,
    /// Only apply the brightness correction; do not fill defects.
    #[arg(long)]
    no_fill: bool,
    /// Infrared offset "dx,dy" in pixels instead of automatic alignment.
    #[arg(long, value_parser = parse_offset, allow_hyphen_values = true)]
    offset: Option<(i32, i32)>,
    /// Also save the defect map as an 8-bit TIFF (white = filled, grey = corrected).
    #[arg(long)]
    labels: Option<PathBuf>,
}

fn parse_offset(s: &str) -> Result<(i32, i32), String> {
    let (a, b) = s.split_once(',').ok_or("expected dx,dy")?;
    let p = |v: &str| v.trim().parse::<i32>().map_err(|e| e.to_string());
    Ok((p(a)?, p(b)?))
}

#[derive(Clone, Copy, ValueEnum)]
enum SourceArg {
    /// Flatbed (reflective).
    Flatbed,
    /// Film area 1.
    Film,
    /// Film area 2.
    Film2,
}

#[derive(clap::Args)]
struct ScanArgs {
    /// Output sample depth: 16 (48-bit color) or 8 (24-bit color).
    #[arg(long, default_value_t = 16, value_parser = parse_depth)]
    bits: u8,
    #[arg(long, value_enum, default_value_t = SourceArg::Film)]
    source: SourceArg,
    /// Resolution in pixels per inch.
    #[arg(long, default_value_t = 300)]
    dpi: u32,
    /// Left edge of the scan area, mm from the source origin.
    #[arg(long, default_value_t = 0.0)]
    x: f64,
    /// Top edge of the scan area, mm from the source origin.
    #[arg(long, default_value_t = 0.0)]
    y: f64,
    /// Width in mm.
    #[arg(long, default_value_t = 25.4)]
    width: f64,
    /// Height in mm.
    #[arg(long, default_value_t = 25.4)]
    height: f64,
    /// Bits per sample requested from the scanner.
    #[arg(long, default_value_t = 16, value_parser = parse_depth)]
    depth: u8,
    /// Output file.
    #[arg(short, long, default_value = "scan.tif")]
    out: PathBuf,
    /// Also save the bytes exactly as received from the scanner (diagnostics).
    #[arg(long)]
    raw: Option<PathBuf>,
    /// After the color pass, make an infrared pass of the same area (film area 1 only)
    /// and save it as a 16-bit greyscale TIFF next to the output, with "-ir" added.
    #[arg(long)]
    infrared: bool,
    /// With --infrared: save color and infrared in one multi-page TIFF instead of a
    /// separate "_ir" file.
    #[arg(long, requires = "infrared")]
    raw_ir: bool,
    /// Also make a long-exposure color pass with this gain (e.g. 4) for multi-exposure,
    /// saved next to the output with "-long" added.
    #[arg(long)]
    multi_exposure: Option<f64>,
}

pub(crate) fn out_depth(bits: u8) -> fileout::OutputDepth {
    if bits == 8 {
        fileout::OutputDepth::Bits8
    } else {
        fileout::OutputDepth::Bits16
    }
}

pub(crate) fn parse_depth(s: &str) -> Result<u8, String> {
    match s {
        "8" => Ok(8),
        "16" => Ok(16),
        _ => Err("depth must be 8 or 16".into()),
    }
}

/// mm → pixels at `dpi`, rounded to nearest.
fn mm_to_px(mm: f64, dpi: u32) -> u32 {
    (mm / 25.4 * f64::from(dpi)).round().max(0.0) as u32
}

/// Open the scanner, recovering from an abandoned pass if needed (`scan_usb::open_scanner`).
fn open() -> Result<Session<UsbTransport, StdDelay>> {
    scan_usb::open_scanner().context("opening the scanner")
}

fn main() -> Result<()> {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();
    match Cli::parse().cmd {
        Cmd::List => {
            let found = scan_usb::find_scanners()?;
            if found.is_empty() {
                println!("No GT-X980 found.");
            }
            for f in found {
                println!("{}", f.describe());
            }
            #[cfg(windows)]
            for p in scan_usb::usbscan::find_paths() {
                println!("still-image driver: {p}");
            }
        }
        Cmd::Info => {
            let mut s = open()?;
            println!("driver: {}", s.transport_mut().driver());
            let status = s.device_status()?;
            let id = s.identity()?;
            let depth = s.probe_max_depth()?;
            println!("{status:#?}\n{id:#?}\nmax depth: {depth:?}");
        }
        Cmd::Scan(a) => scan(a)?,
        Cmd::Clean(a) => clean(a)?,
        Cmd::Invert(a) => invert(a)?,
        Cmd::Process(a) => process::process(a)?,
        Cmd::Frames(a) => frames(a)?,
        Cmd::It8(a) => it8_calibrate(a)?,
    }
    Ok(())
}

fn scan(a: ScanArgs) -> Result<()> {
    let source = match a.source {
        SourceArg::Flatbed => Source::Flatbed,
        SourceArg::Film => Source::Tpu,
        SourceArg::Film2 => Source::Tpu2,
    };
    if a.infrared && source != Source::Tpu {
        bail!("infrared is only available on film area 1 (--source film)");
    }
    let settings = ScanSettings {
        x_dpi: a.dpi,
        y_dpi: a.dpi,
        left: mm_to_px(a.x, a.dpi),
        top: mm_to_px(a.y, a.dpi),
        width: mm_to_px(a.width, a.dpi),
        height: mm_to_px(a.height, a.dpi),
        color: ColorMode::color_for(source),
        depth: a.depth,
        source,
        speed: 0,
        lines_per_block: 0, // chosen by the session
        gamma: GammaMode::UserLinear,
    };
    if settings.width == 0 || settings.height == 0 {
        bail!("scan area is empty at {} dpi", a.dpi);
    }
    info!(
        "scanning {}×{} px at {} dpi",
        settings.width, settings.height, a.dpi
    );

    let mut session = open()?;
    let color = run_pass(&mut session, &settings, a.raw.as_deref())?;
    if !a.raw_ir {
        fileout::save_tiff(&a.out, &color, settings.x_dpi, out_depth(a.bits))?;
        println!("saved {}", a.out.display());
    }

    if let Some(gain) = a.multi_exposure {
        // the gain on the linear tables lengthens the exposure (protocol spec §2 step 7;
        // ME spec Q1: measured ×2.02 and ×4.07 for gains 2 and 4)
        info!("long-exposure pass, gain {gain}");
        let mut raw = RawPass::new(&settings);
        if !session.scan_pass(&settings, gain, |i, d| raw.push(i, d))? {
            raw.check_buffer()?;
            bail!("scan cancelled");
        }
        let long = raw.into_image()?;
        let out = with_suffix(&a.out, "-long");
        fileout::save_tiff16(&out, &long, settings.x_dpi)?;
        println!("saved {}", out.display());
    }

    if a.infrared {
        // Same area, source 3; everything else unchanged (protocol spec §2.2).
        let ir = ScanSettings {
            source: Source::TpuInfrared,
            ..settings
        };
        let raw = a.raw.as_deref().map(|p| with_suffix(p, "-ir"));
        info!("infrared pass");
        let infrared = run_pass(&mut session, &ir, raw.as_deref())?;
        if a.raw_ir {
            let opts = fileout::TiffOptions {
                depth: out_depth(a.bits),
                infrared: Some(&infrared),
                ..fileout::TiffOptions::new(settings.x_dpi)
            };
            fileout::save(&a.out, &color, &opts)?;
            println!("saved {} (color + infrared)", a.out.display());
        } else {
            let out = with_suffix(&a.out, "-ir");
            fileout::save_tiff16(&out, &infrared, settings.x_dpi)?;
            println!("saved {}", out.display());
        }
    }
    Ok(())
}

fn run_pass(
    session: &mut Session<UsbTransport, StdDelay>,
    settings: &ScanSettings,
    raw_out: Option<&Path>,
) -> Result<imgproc::Image16> {
    // every infrared pass is preceded by the infrared re-arm, and one that still comes back
    // as visible color is re-armed and retried once (protocol spec §2.3, §6.4)
    let infrared = settings.source == Source::TpuInfrared;
    if infrared && let Err(e) = session.rearm_infrared() {
        log::warn!("re-arming infrared before the pass failed: {e}");
    }
    for attempt in 0..2 {
        let mut raw = RawPass::new(settings);
        let done = session.scan_pass(settings, 1.0, |i, d| raw.push(i, d))?;
        if !done {
            raw.check_buffer()?;
            bail!("scan cancelled");
        }
        info!("received {} bytes", raw.received());
        if let Some(path) = raw_out {
            std::fs::write(path, raw.raw_bytes())
                .with_context(|| format!("writing {}", path.display()))?;
            info!("raw data saved to {}", path.display());
        }
        match raw.into_image() {
            Err(pipeline::Error::NotInfrared(..)) if infrared && attempt == 0 => {
                log::warn!("the infrared pass was not infrared; re-arming infrared and retrying");
                session.rearm_infrared()?;
            }
            r => return Ok(r?),
        }
    }
    unreachable!("the second attempt always returns")
}

fn clean(a: CleanArgs) -> Result<()> {
    use imgproc::dust;
    let ir_path = a.ir.clone().unwrap_or_else(|| with_suffix(&a.rgb, "-ir"));
    let rgb =
        fileout::load_tiff16(&a.rgb).with_context(|| format!("reading {}", a.rgb.display()))?;
    let ir =
        fileout::load_tiff16(&ir_path).with_context(|| format!("reading {}", ir_path.display()))?;
    let slide_db = load_slide_db();
    let slide_profile = a
        .slide_film
        .as_deref()
        .and_then(|q| slide_db.find_by_name(q));
    let set = dust::Settings {
        strength: a.strength,
        size: a.size,
        extension: a.extension,
        repair: if a.no_fill {
            dust::Repair::GainOnly
        } else {
            dust::Repair::Inpaint
        },
        mode: dust_mode(a.film, slide_profile),
        dpi: a.dpi,
        offset: a.offset,
        ..dust::Settings::default()
    };
    let t = std::time::Instant::now();
    let out = dust::remove(&rgb, &ir, &set, &dust::Curves::identity(), None)?;
    info!(
        "cleaned in {:.1?}: infrared offset {:?}, {} defect pixels",
        t.elapsed(),
        out.offset,
        out.defects
    );
    fileout::save_tiff(&a.out, &out.image, a.dpi, out_depth(a.bits))?;
    println!("saved {}", a.out.display());
    if let Some(path) = &a.labels {
        let vis: Vec<u8> = out
            .labels
            .iter()
            .map(|&l| match l {
                dust::label::INPAINT => 255,
                dust::label::CORRECTED => 128,
                dust::label::FLAT => 64,
                _ => 0,
            })
            .collect();
        fileout::save_gray8(path, rgb.width(), rgb.height(), &vis)?;
        println!("saved {}", path.display());
    }
    Ok(())
}

pub(crate) fn default_registry() -> filein::DecoderRegistry {
    filein::DecoderRegistry::with_plugin_dirs(&filein::DecoderRegistry::default_search_dirs(None))
}

fn invert(a: InvertArgs) -> Result<()> {
    use imgproc::negative::{self, Profile, Settings};
    let img = default_registry()
        .load_default(&a.input)
        .with_context(|| format!("reading {}", a.input.display()))?
        .image;
    if img.channels() != 3 && img.channels() != 1 {
        bail!("inversion needs an RGB or grey scan");
    }
    let profile = Profile::linear();
    let mut set = Settings {
        gamma_out: a.gamma,
        tolerance: a.tolerance / 100_000.0,
        ..Settings::default()
    };
    match (a.white, a.black) {
        (Some(w), Some(b)) => {
            set.mask_white = w;
            set.mask_black = b;
        }
        _ => {
            let l = negative::auto_levels(&img, set.tolerance, a.margin)
                .context("image too small for automatic levels")?;
            set.mask_white = l.white;
            set.mask_black = l.black;
        }
    }
    let f = |v: [f64; 3]| format!("{:.4},{:.4},{:.4}", v[0], v[1], v[2]);
    info!(
        "film base (white) {}  densest (black) {}",
        f(set.mask_white),
        f(set.mask_black)
    );
    if a.neutralize {
        set.neutralize = negative::auto_neutralize(&img, &set, &profile);
        info!("neutralise gains {}", f(set.neutralize));
    }
    // a grey (B&W) scan gets the single-channel table and no neutralise (negative spec §5.2, §5.4)
    let out = negative::apply(&img, &negative::tables_for(img.channels(), &set, &profile));
    fileout::save_tiff(&a.out, &out, a.dpi, out_depth(a.bits))?;
    println!("saved {}", a.out.display());
    Ok(())
}

fn frames(a: FramesArgs) -> Result<()> {
    use imgproc::frames::{FindOptions, Polarity, find_frames_typed};
    let loaded = default_registry()
        .load_default(&a.input)
        .with_context(|| format!("reading {}", a.input.display()))?;
    let img = loaded.image;
    let dpi = a.dpi.or(loaded.dpi).unwrap_or(300);
    if let Some(h) = imgproc::frames::identify_holder(&img, dpi) {
        println!(
            "holder: {}  (anchor {:.1},{:.1} mm, offset {:+.2},{:+.2} mm, {} slot{})",
            h.kind.label(),
            h.anchor_mm.0,
            h.anchor_mm.1,
            h.offset_mm.0,
            h.offset_mm.1,
            h.slots_mm.len(),
            if h.slots_mm.len() == 1 { "" } else { "s" }
        );
    }
    let o = FindOptions {
        dpi,
        polarity: if a.positive {
            Polarity::Positive
        } else {
            Polarity::Negative
        },
        nominal_mm: a.frame_mm,
        across_mm: a.frame_mm.map(imgproc::frames::format_across_mm),
        ..Default::default()
    };
    if a.slides {
        let t = std::time::Instant::now();
        let found = imgproc::frames::find_slides(&img, &o);
        info!("{} slides in {:.1?}", found.len(), t.elapsed());
        let mm = |p: u32| p as f64 / dpi as f64 * 25.4;
        for (i, f) in found.iter().enumerate() {
            println!(
                "slide {}: x {:.1} mm, y {:.1} mm, {:.1} × {:.1} mm  (px {} {} {} {})",
                i + 1,
                mm(f.x),
                mm(f.y),
                mm(f.w),
                mm(f.h),
                f.x,
                f.y,
                f.w,
                f.h
            );
        }
        return Ok(());
    }
    let t = std::time::Instant::now();
    let found = find_frames_typed(&img, &o);
    info!("{} frames in {:.1?}", found.len(), t.elapsed());
    // "All frames" in the app switches to the mounted-slide finder here (frames spec §3c)
    let slides = imgproc::frames::find_slides(&img, &o);
    let strips: Vec<_> = found.iter().map(|(f, _)| *f).collect();
    if imgproc::frames::prefer_slides(&slides, &strips, dpi) {
        println!(
            "looks like a slide holder: {} mounted slides (see --slides); the app uses those",
            slides.len()
        );
    }
    let mm = |p: u32| p as f64 / dpi as f64 * 25.4;
    let rects: Vec<imgproc::negative::base::FrameRect> = found
        .iter()
        .map(|(f, _)| imgproc::negative::base::FrameRect {
            x0: f64::from(f.x),
            y0: f64::from(f.y),
            x1: f64::from(f.x + f.w),
            y1: f64::from(f.y + f.h),
            angle_deg: 0.0,
        })
        .collect();
    for (i, (f, pol)) in found.iter().enumerate() {
        println!(
            "frame {}: x {:.1} mm, y {:.1} mm, {:.1} × {:.1} mm  (px {} {} {} {})  {:?}",
            i + 1,
            mm(f.x),
            mm(f.y),
            mm(f.w),
            mm(f.h),
            f.x,
            f.y,
            f.w,
            f.h,
            pol
        );
        // negatives: the film base from the bare film around the frame (negative spec §5.4b)
        if *pol == Polarity::Negative {
            let crop = img.crop(f.x, f.y, f.w, f.h);
            let clear =
                imgproc::negative::auto_levels(&crop, 0.00016, imgproc::negative::DEFAULT_MARGIN)
                    .map(|l| l.white);
            let others: Vec<_> = rects
                .iter()
                .enumerate()
                .filter(|&(j, _)| j != i)
                .map(|(_, r)| *r)
                .collect();
            let r =
                imgproc::negative::base::find(&img, &rects[i], &others, dpi as f64 / 25.4, clear);
            let pct = |v: [f64; 3]| {
                format!(
                    "{:.1} {:.1} {:.1} %",
                    v[0] * 100.0,
                    v[1] * 100.0,
                    v[2] * 100.0
                )
            };
            println!(
                "    film base: {}  {:?}   (clearest in frame: {})",
                r.base.map(pct).unwrap_or_else(|| "–".into()),
                r.state,
                clear.map(pct).unwrap_or_else(|| "–".into())
            );
        }
    }
    Ok(())
}

/// `dir/name.ext` → `dir/name<suffix>.ext`.
pub(crate) fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let stem = path.file_stem().unwrap_or_default().to_string_lossy();
    let name = match path.extension() {
        Some(ext) => format!("{stem}{suffix}.{}", ext.to_string_lossy()),
        None => format!("{stem}{suffix}"),
    };
    path.with_file_name(name)
}

fn parse_grid(s: &str) -> Result<[f32; 4], String> {
    let v: Vec<f32> = s
        .split(',')
        .map(|p| p.trim().parse::<f32>().map_err(|e| e.to_string()))
        .collect::<Result<_, _>>()?;
    if v.len() != 4 {
        return Err("expected four comma-separated numbers x0,y0,x1,y1 in 0..1".into());
    }
    Ok([v[0], v[1], v[2], v[3]])
}

fn it8_calibrate(a: It8Args) -> Result<()> {
    let img = fileout::load_tiff16(&a.input)
        .with_context(|| format!("reading target {}", a.input.display()))?;
    let ref_text = std::fs::read_to_string(&a.reference)
        .with_context(|| format!("reading reference {}", a.reference.display()))?;
    let reference = colormgmt::it8::parse_cgats(&ref_text)?;
    let grid = a.grid.unwrap_or([0.0, 0.0, 1.0, 1.0]);
    let measured = colormgmt::it8::measure_it8_grid(&img, grid, &reference)?;
    let inhom = measured.iter().filter(|p| p.inhomogeneous).count();
    let mean_h = measured.iter().map(|p| p.homogeneity).sum::<f64>() / measured.len().max(1) as f64;
    println!(
        "Measured {} patches (mean homogeneity {:.4}, {} > {:.2})",
        measured.len(),
        mean_h,
        inhom,
        colormgmt::it8::HOMOGENEITY_LIMIT
    );

    if let Some(icc_path) = a.verify {
        let bytes =
            std::fs::read(&icc_path).with_context(|| format!("reading {}", icc_path.display()))?;
        let (mean_de, max_de, worst, _) = colormgmt::it8::verify_profile(&bytes, &measured)?;
        println!(
            "Verified {}: mean dE00 = {:.2}, max dE00 = {:.2} (patch {})",
            icc_path.display(),
            mean_de,
            max_de,
            worst
        );
        return Ok(());
    }

    let opts = colormgmt::it8::CalibrateOptions {
        gamma_in: a.gamma_in,
        gamma_target: a.gamma_target,
        description: a.description,
        ..Default::default()
    };
    let res = colormgmt::it8::calibrate_from_measured(&measured, &opts)?;
    std::fs::write(&a.out, &res.icc_bytes)
        .with_context(|| format!("writing {}", a.out.display()))?;
    println!(
        "Wrote {} ({} bytes): mean dE00 = {:.2}, max dE00 = {:.2} (patch {})",
        a.out.display(),
        res.icc_bytes.len(),
        res.mean_de00,
        res.max_de00,
        res.worst_patch
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mm_conversion() {
        assert_eq!(mm_to_px(25.4, 300), 300);
        assert_eq!(mm_to_px(56.05, 300), 662);
    }

    #[test]
    fn ir_file_name() {
        assert_eq!(
            with_suffix(Path::new("out/frame.tif"), "-ir"),
            PathBuf::from("out/frame-ir.tif")
        );
    }

    #[test]
    fn offsets_parse() {
        assert_eq!(parse_offset("-2,1"), Ok((-2, 1)));
        assert!(parse_offset("3").is_err());
    }

    #[test]
    fn cli_parses() {
        use clap::CommandFactory;
        Cli::command().debug_assert();
    }
}
