//! File output (`research/file-output.md`, "output spec").
//!
//! TIFF: little-endian, uncompressed or lossless-compressed, chunky (§2.3); 16-bit or 8-bit
//! samples (§1.1); optional embedded ICC profile; optional 16-bit infrared directory with
//! NewSubfileType 4 after the main image (multi-page raw+IR layout, §2.6). Files that could
//! exceed 4 GiB are written as BigTIFF (§2.1 recommendation).
//!
//! Not written: the private tags 35243/35244 (§2.4) and the reduced preview (§2.5).

use std::fs::File;
use std::io::{BufWriter, Seek, Write};
use std::path::Path;

use imgproc::Image16;
use tiff::encoder::colortype::{ColorType, Gray8, Gray16, RGB8, RGB16};
use tiff::encoder::{Rational, TiffEncoder, TiffKind, TiffValue};
use tiff::tags::{ResolutionUnit, Tag};

pub mod dng;
pub mod film_base;
pub mod formats;
pub mod jp2;
pub mod meta;
pub mod pdf;
pub mod scan_area;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("I/O: {0}")]
    Io(#[from] std::io::Error),
    #[error("TIFF: {0}")]
    Tiff(#[from] tiff::TiffError),
    #[error("unsupported TIFF: {0}")]
    Unsupported(&'static str),
    #[error("image data does not match its size")]
    Shape,
    #[error("encoding failed: {0}")]
    Encode(String),
}

/// Output sample depth: 16 bits ("48-bit" color) or 8 bits ("24-bit" color).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum OutputDepth {
    #[default]
    Bits16,
    Bits8,
}

/// Lossless TIFF compression mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TiffCompression {
    #[default]
    None,
    Lzw,
    Deflate,
}

/// What to write besides the pixels.
#[derive(Debug, Clone, Default)]
pub struct TiffOptions<'a> {
    pub dpi: u32,
    pub depth: OutputDepth,
    /// Lossless compression method (None, LZW, or Deflate).
    pub compression: TiffCompression,
    /// ICC profile to embed (tag 34675).
    pub icc: Option<&'a [u8]>,
    /// Software tag text.
    pub software: Option<&'a str>,
    /// Infrared plane: written as a 16-bit grey directory with NewSubfileType 4 (RAW with infrared).
    pub infrared: Option<&'a Image16>,
    /// Optional IPTC/EXIF/XMP metadata embedded as TIFF tags + XMP packet (tag 700).
    pub metadata: Option<&'a meta::Metadata>,
    /// Film base of a RAW negative, written into the XMP packet whether or not there is
    /// user metadata (output spec §5f).
    pub film_base: Option<&'a film_base::FilmBaseXmp>,
    /// Full-bed marker, written into the XMP packet when the file holds a whole scan area
    /// (output spec §5g).
    pub scan_area: Option<&'a scan_area::ScanAreaXmp>,
}

impl<'a> TiffOptions<'a> {
    pub fn new(dpi: u32) -> Self {
        Self {
            dpi,
            software: Some(concat!("ScannerCraft ", env!("CARGO_PKG_VERSION"))),
            ..Default::default()
        }
    }
}

const NEW_SUBFILE_IR: u32 = 4;
/// Classic TIFF offsets are 32-bit; stay well clear of the limit.
const BIGTIFF_THRESHOLD: u64 = 0xF000_0000;

/// Write one directory. The first directory also gets Software and Orientation.
fn write_dir<W, K, C>(
    enc: &mut TiffEncoder<W, K>,
    img: &Image16,
    data: &[C::Inner],
    opts: &TiffOptions<'_>,
    subfile: u32,
    first: bool,
) -> Result<(), Error>
where
    W: Write + Seek,
    K: TiffKind,
    C: ColorType,
    [C::Inner]: TiffValue,
{
    let mut im = enc.new_image::<C>(img.width(), img.height())?;
    let rows = match opts.compression {
        TiffCompression::None => 1,
        TiffCompression::Lzw | TiffCompression::Deflate => img.height().clamp(1, 16),
    };
    im.rows_per_strip(rows)?;
    im.resolution(ResolutionUnit::Inch, Rational { n: opts.dpi, d: 1 });
    let dir = im.encoder();
    dir.write_tag(Tag::NewSubfileType, subfile)?;
    if first {
        dir.write_tag(Tag::Orientation, 1u16)?;
        if let Some(s) = opts.software {
            dir.write_tag(Tag::Software, s)?;
        }
        if let Some(m) = opts.metadata
            && !m.is_empty()
        {
            if !m.caption.trim().is_empty() {
                dir.write_tag(Tag::ImageDescription, m.caption.trim())?;
            }
            if !m.creator.trim().is_empty() {
                dir.write_tag(Tag::Artist, m.creator.trim())?;
            }
            if !m.copyright.trim().is_empty() {
                dir.write_tag(Tag::Copyright, m.copyright.trim())?;
            }
            if !m.scanner_model.trim().is_empty() {
                dir.write_tag(Tag::Make, "EPSON")?;
                dir.write_tag(Tag::Model, m.scanner_model.trim())?;
            }
        }
        // XMP (tag 700): the user's metadata and/or the film base block (output spec §5f)
        let meta = opts.metadata.filter(|m| !m.is_empty());
        let blocks: Vec<String> = opts
            .film_base
            .map(film_base::FilmBaseXmp::rdf_description)
            .into_iter()
            .chain(opts.scan_area.map(scan_area::ScanAreaXmp::rdf_description))
            .collect();
        if meta.is_some() || !blocks.is_empty() {
            let xmp = film_base::xmp_packet_blocks(meta, &blocks);
            dir.write_tag(Tag::Unknown(700), xmp.as_bytes())?;
        }
    }
    if let Some(icc) = opts.icc
        && subfile == 0
    {
        // written as BYTE; libtiff and common readers accept it in place of UNDEFINED
        dir.write_tag(Tag::IccProfile, icc)?;
    }
    im.write_data(data)?;
    Ok(())
}

fn write_all<W: Write + Seek, K: TiffKind>(
    enc: &mut TiffEncoder<W, K>,
    image: &Image16,
    opts: &TiffOptions<'_>,
) -> Result<(), Error> {
    let rgb = image.channels() == 3;
    match opts.depth {
        OutputDepth::Bits16 => {
            if rgb {
                write_dir::<_, _, RGB16>(enc, image, image.data(), opts, 0, true)?;
            } else {
                write_dir::<_, _, Gray16>(enc, image, image.data(), opts, 0, true)?;
            }
        }
        OutputDepth::Bits8 => {
            let d = image.to_8bit();
            if rgb {
                write_dir::<_, _, RGB8>(enc, image, &d, opts, 0, true)?;
            } else {
                write_dir::<_, _, Gray8>(enc, image, &d, opts, 0, true)?;
            }
        }
    }
    if let Some(ir) = opts.infrared {
        if ir.channels() != 1 {
            return Err(Error::Unsupported("infrared plane must be single-channel"));
        }
        write_dir::<_, _, Gray16>(enc, ir, ir.data(), opts, NEW_SUBFILE_IR, false)?;
    }
    Ok(())
}

fn estimated_size(image: &Image16, opts: &TiffOptions<'_>) -> u64 {
    let bytes = match opts.depth {
        OutputDepth::Bits16 => 2,
        OutputDepth::Bits8 => 1,
    };
    let main = image.data().len() as u64 * bytes;
    let ir = opts.infrared.map_or(0, |i| i.data().len() as u64 * 2);
    main + ir
}

/// Write `image` as TIFF with the given options.
pub fn write_tiff<W: Write + Seek>(
    out: W,
    image: &Image16,
    opts: &TiffOptions<'_>,
) -> Result<(), Error> {
    let comp = match opts.compression {
        TiffCompression::None => tiff::encoder::Compression::Uncompressed,
        TiffCompression::Lzw => tiff::encoder::Compression::Lzw,
        TiffCompression::Deflate => {
            tiff::encoder::Compression::Deflate(tiff::encoder::DeflateLevel::Balanced)
        }
    };
    if estimated_size(image, opts) > BIGTIFF_THRESHOLD {
        write_all(
            &mut TiffEncoder::new_big(out)?.with_compression(comp),
            image,
            opts,
        )
    } else {
        write_all(
            &mut TiffEncoder::new(out)?.with_compression(comp),
            image,
            opts,
        )
    }
}

/// Save to a file.
pub fn save(path: &Path, image: &Image16, opts: &TiffOptions<'_>) -> Result<(), Error> {
    let mut out = BufWriter::new(File::create(path)?);
    write_tiff(&mut out, image, opts)?;
    out.flush()?;
    Ok(())
}

/// Write `image` as an uncompressed 16-bit TIFF.
pub fn write_tiff16<W: Write + Seek>(out: W, image: &Image16, dpi: u32) -> Result<(), Error> {
    write_tiff(out, image, &TiffOptions::new(dpi))
}

/// Write `image` as an uncompressed 8-bit TIFF, reduced with the truncating
/// conversion (output spec §1.1).
pub fn write_tiff8<W: Write + Seek>(out: W, image: &Image16, dpi: u32) -> Result<(), Error> {
    let opts = TiffOptions {
        depth: OutputDepth::Bits8,
        ..TiffOptions::new(dpi)
    };
    write_tiff(out, image, &opts)
}

/// Save at the chosen depth.
pub fn save_tiff(path: &Path, image: &Image16, dpi: u32, depth: OutputDepth) -> Result<(), Error> {
    let opts = TiffOptions {
        depth,
        ..TiffOptions::new(dpi)
    };
    save(path, image, &opts)
}

pub fn save_tiff16(path: &Path, image: &Image16, dpi: u32) -> Result<(), Error> {
    save(path, image, &TiffOptions::new(dpi))
}

/// Write an 8-bit greyscale TIFF (e.g. a label map for inspection).
pub fn save_gray8(path: &Path, width: u32, height: u32, data: &[u8]) -> Result<(), Error> {
    let mut out = BufWriter::new(File::create(path)?);
    TiffEncoder::new(&mut out)?.write_image::<Gray8>(width, height, data)?;
    out.flush()?;
    Ok(())
}

fn decode_current<R: std::io::Read + Seek>(
    dec: &mut tiff::decoder::Decoder<R>,
) -> Result<Image16, Error> {
    use tiff::decoder::DecodingResult;
    let (w, h) = dec.dimensions()?;
    let data: Vec<u16> = match dec.read_image()? {
        DecodingResult::U16(v) => v,
        DecodingResult::U8(v) => v.into_iter().map(|b| u16::from(b) * 0x101).collect(),
        _ => return Err(Error::Unsupported("sample format")),
    };
    let px = w as usize * h as usize;
    let channels = match data.len() / px.max(1) {
        1 => 1,
        3 => 3,
        _ => return Err(Error::Unsupported("channel count")),
    };
    Image16::from_vec(w, h, channels, data).ok_or(Error::Unsupported("image size"))
}

fn open_tiff_decoder(
    path: &Path,
) -> Result<tiff::decoder::Decoder<std::io::BufReader<File>>, Error> {
    let reader = std::io::BufReader::with_capacity(1 << 20, File::open(path)?);
    Ok(tiff::decoder::Decoder::new(reader)?.with_limits(tiff::decoder::Limits::unlimited()))
}

/// Read a 16-bit grey or RGB TIFF; 8-bit files are widened by `× 0x101`.
pub fn load_tiff16(path: &Path) -> Result<Image16, Error> {
    let mut dec = open_tiff_decoder(path)?;
    decode_current(&mut dec)
}

fn read_dpi<R: std::io::Read + Seek>(dec: &mut tiff::decoder::Decoder<R>) -> Option<u32> {
    use tiff::decoder::ifd::Value;
    let per_unit = match dec.get_tag(Tag::XResolution).ok()? {
        Value::Rational(n, d) if d > 0 => f64::from(n) / f64::from(d),
        _ => return None,
    };
    // ResolutionUnit: 2 = inch (the default), 3 = centimetre
    let unit = dec
        .find_tag_unsigned::<u16>(Tag::ResolutionUnit)
        .ok()
        .flatten()
        .unwrap_or(2);
    let dpi = if unit == 3 { per_unit * 2.54 } else { per_unit };
    (dpi >= 1.0).then(|| dpi.round() as u32)
}

/// The horizontal resolution of a TIFF in pixels per inch, if it records one.
pub fn tiff_dpi(path: &Path) -> Option<u32> {
    let mut dec = open_tiff_decoder(path).ok()?;
    read_dpi(&mut dec)
}

/// Read a TIFF and its infrared directory, if it has one (RAW with infrared, output spec §2.6).
pub fn load_with_infrared(path: &Path) -> Result<(Image16, Option<Image16>), Error> {
    let (main, ir, _) = load_with_infrared_and_dpi(path)?;
    Ok((main, ir))
}

/// Read a TIFF, its embedded infrared directory (if any), and its DPI tag in a single pass.
pub fn load_with_infrared_and_dpi(
    path: &Path,
) -> Result<(Image16, Option<Image16>, Option<u32>), Error> {
    let mut dec = open_tiff_decoder(path)?;
    let dpi = read_dpi(&mut dec);
    let main = decode_current(&mut dec)?;
    while dec.more_images() {
        dec.next_image()?;
        let sub = dec
            .find_tag_unsigned::<u32>(Tag::NewSubfileType)?
            .unwrap_or(0);
        if sub & NEW_SUBFILE_IR != 0 {
            let ir = decode_current(&mut dec)?;
            if ir.channels() == 1 {
                return Ok((main, Some(ir), dpi));
            }
        }
    }
    Ok((main, None, dpi))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;
    use tiff::decoder::{Decoder, DecodingResult};

    #[test]
    fn load_round_trip() {
        let dir = std::env::temp_dir().join(format!("fileout-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("g.tif");
        let im = Image16::from_vec(3, 2, 1, vec![0, 1, 2, 3, 4, 65535]).unwrap();
        save_tiff16(&path, &im, 300).unwrap();
        assert_eq!(load_tiff16(&path).unwrap(), im);
        assert_eq!(tiff_dpi(&path), Some(300));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn rgb8_output_truncates() {
        let im = Image16::from_vec(1, 2, 3, vec![65535, 65534, 257, 0, 32767, 256]).unwrap();
        let mut buf = Cursor::new(Vec::new());
        write_tiff8(&mut buf, &im, 300).unwrap();
        buf.set_position(0);
        let mut dec = Decoder::new(buf).unwrap();
        match dec.read_image().unwrap() {
            DecodingResult::U8(v) => assert_eq!(v, vec![255, 254, 1, 0, 127, 0]),
            other => panic!("unexpected {other:?}"),
        }
    }

    #[test]
    fn rgb16_round_trip() {
        let data: Vec<u16> = (0..12).map(|i| i * 5000).collect();
        let im = Image16::from_vec(2, 2, 3, data.clone()).unwrap();
        let mut buf = Cursor::new(Vec::new());
        write_tiff16(&mut buf, &im, 2400).unwrap();
        buf.set_position(0);
        let mut dec = Decoder::new(buf).unwrap();
        assert_eq!(dec.dimensions().unwrap(), (2, 2));
        assert_eq!(
            dec.find_tag_unsigned::<u32>(Tag::RowsPerStrip).unwrap(),
            Some(1)
        );
        match dec.read_image().unwrap() {
            DecodingResult::U16(v) => assert_eq!(v, data),
            other => panic!("unexpected {other:?}"),
        }
    }

    #[test]
    fn raw_ir_with_icc_round_trip() {
        let rgb = Image16::from_vec(2, 1, 3, vec![1, 2, 3, 4, 5, 6]).unwrap();
        let ir = Image16::from_vec(2, 1, 1, vec![60000, 123]).unwrap();
        let icc = vec![7u8; 200];
        let opts = TiffOptions {
            icc: Some(&icc),
            infrared: Some(&ir),
            ..TiffOptions::new(2400)
        };
        let dir = std::env::temp_dir().join(format!("fileout-raw-ir-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("h.tif");
        save(&path, &rgb, &opts).unwrap();
        let (m, i) = load_with_infrared(&path).unwrap();
        assert_eq!(m, rgb);
        assert_eq!(i, Some(ir));
        let mut dec = Decoder::new(File::open(&path).unwrap()).unwrap();
        assert_eq!(
            dec.get_tag_u8_vec(Tag::IccProfile).unwrap(),
            icc,
            "ICC profile embedded"
        );
        std::fs::remove_dir_all(&dir).ok();
    }
}
