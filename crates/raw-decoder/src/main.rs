//! Standalone companion camera RAW decoder for ScannerCraft (`research/file-input.md` §5).
//!
//! Decodes camera RAW files (NEF, CR3, CR2, ARW, RAF, ORF, RW2, PEF, CFA DNG, etc.) via
//! `rawler` into **linear 16-bit RGB** (no sRGB gamma curve) and writes an uncompressed 16-bit
//! TIFF for `filein::plugin::ExternalDecoder` to consume.
//!
//! Kept as a standalone executable so:
//! 1. Updating camera support never requires rebuilding `ScannerCraft`.
//! 2. `rawler` (LGPL-2.1) is not statically linked into `ScannerCraft`.

use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::PathBuf;

use anyhow::{Context, Result, bail};
use clap::{Parser, ValueEnum};
use rawler::imgop::develop::{Intermediate, ProcessingStep, RawDevelop};
use tiff::encoder::colortype::{Gray16, RGB16};
use tiff::encoder::{Rational, TiffEncoder};
use tiff::tags::{ResolutionUnit, Tag};

#[derive(Debug, Clone, Copy, ValueEnum)]
enum WbMode {
    /// Camera's recorded As-Shot white balance.
    AsShot,
    /// Unmodified / unity white balance multipliers.
    Unity,
}

#[derive(Debug, Parser)]
#[command(name = "scannercraft-raw-decoder")]
struct Cli {
    /// Path to the input camera RAW file.
    #[arg(long)]
    input: PathBuf,
    /// Path to write the linear 16-bit uncompressed TIFF output.
    #[arg(long)]
    output: PathBuf,
    /// White-balance mode.
    #[arg(long, value_enum, default_value_t = WbMode::AsShot)]
    wb: WbMode,
    /// Optional directory containing external camera TOML overrides (reserved for future use).
    #[arg(long)]
    cameras_dir: Option<PathBuf>,
}

fn main() -> Result<()> {
    let cli = Cli::parse();

    let mut raw_image = rawler::decode_file(&cli.input)
        .with_context(|| format!("decoding camera RAW {}", cli.input.display()))?;

    if matches!(cli.wb, WbMode::Unity) {
        raw_image.wb_coeffs = [1.0, 1.0, 1.0, 1.0];
    }

    let make = raw_image.make.trim().to_string();
    let model = raw_image.model.trim().to_string();

    // Develop to linear sRGB floating-point space (explicitly omitting SRgb gamma step so
    // ScannerCraft's negative inversion, Slide Film LUTs, and tone pipeline receive linear
    // data matching scanner raws, `research/file-input.md` §5).
    let steps = vec![
        ProcessingStep::Rescale,
        ProcessingStep::Demosaic,
        ProcessingStep::CropActiveArea,
        ProcessingStep::WhiteBalance,
        ProcessingStep::Calibrate,
        ProcessingStep::CropDefault,
    ];
    let developer = RawDevelop { steps };
    let intermediate = developer
        .develop_intermediate(&raw_image)
        .with_context(|| format!("developing camera RAW {}", cli.input.display()))?;

    let (w, h, channels, pixels) = match intermediate {
        Intermediate::ThreeColor(buf) => {
            let w = buf.width as u32;
            let h = buf.height as u32;
            let mut out = Vec::with_capacity(buf.width * buf.height * 3);
            for px in &buf.data {
                for &v in px {
                    out.push((v.clamp(0.0, 1.0) * 65535.0).round() as u16);
                }
            }
            (w, h, 3u8, out)
        }
        Intermediate::Monochrome(buf) => {
            let w = buf.width as u32;
            let h = buf.height as u32;
            let mut out = Vec::with_capacity(buf.width * buf.height);
            for &v in &buf.data {
                out.push((v.clamp(0.0, 1.0) * 65535.0).round() as u16);
            }
            (w, h, 1u8, out)
        }
        other => bail!(
            "unsupported intermediate pixel format from rawler: {:?}",
            std::mem::discriminant(&other)
        ),
    };

    let mut out = BufWriter::new(
        File::create(&cli.output).with_context(|| format!("creating {}", cli.output.display()))?,
    );
    let mut enc = TiffEncoder::new(&mut out)?;
    match channels {
        3 => {
            let mut im = enc.new_image::<RGB16>(w, h)?;
            im.resolution(ResolutionUnit::Inch, Rational { n: 300, d: 1 });
            let dir = im.encoder();
            if !make.is_empty() {
                dir.write_tag(Tag::Make, make.as_str())?;
            }
            if !model.is_empty() {
                dir.write_tag(Tag::Model, model.as_str())?;
            }
            im.write_data(&pixels)?;
        }
        1 => {
            let mut im = enc.new_image::<Gray16>(w, h)?;
            im.resolution(ResolutionUnit::Inch, Rational { n: 300, d: 1 });
            let dir = im.encoder();
            if !make.is_empty() {
                dir.write_tag(Tag::Make, make.as_str())?;
            }
            if !model.is_empty() {
                dir.write_tag(Tag::Model, model.as_str())?;
            }
            im.write_data(&pixels)?;
        }
        _ => unreachable!(),
    }

    out.flush()
        .with_context(|| format!("flushing {}", cli.output.display()))?;
    Ok(())
}
