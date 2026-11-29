//! Built-in TIFF decoder, with embedded infrared directories (`research/file-input.md` §3.1).

use std::fs::File;
use std::io::{BufReader, Seek};
use std::path::Path;

use imgproc::Image16;
use tiff::decoder::DecodingResult;
use tiff::tags::Tag;

use crate::{
    DecodeOptions, Error, InputDecoder, LoadedImage, ProbeConfidence, SourceInfo, ext_lower,
};

const NEW_SUBFILE_IR: u32 = 4;

/// Built-in decoder for 8-bit/16-bit RGB and greyscale TIFFs, BigTIFFs, and raw TIFFs with infrared.
pub struct TiffDecoder {
    exts: Vec<String>,
}

impl Default for TiffDecoder {
    fn default() -> Self {
        Self::new()
    }
}

impl TiffDecoder {
    pub fn new() -> Self {
        Self {
            exts: vec!["tif".into(), "tiff".into()],
        }
    }
}

/// Check if `header` begins with classic TIFF (`II*\0`, `MM\0*`) or BigTIFF (`II+\0`, `MM\0+`).
pub(crate) fn has_tiff_magic(header: &[u8]) -> bool {
    if header.len() < 4 {
        return false;
    }
    matches!(
        &header[..4],
        b"II*\0" | b"MM\0*" | [b'I', b'I', 43, 0] | [b'M', b'M', 0, 43]
    )
}

impl InputDecoder for TiffDecoder {
    fn id(&self) -> &str {
        "builtin-tiff"
    }

    fn display_name(&self) -> &str {
        "TIFF"
    }

    fn category(&self) -> &str {
        "TIFF"
    }

    fn priority(&self) -> i32 {
        40
    }

    fn extensions(&self) -> &[String] {
        &self.exts
    }

    fn probe(&self, path: &Path, header: &[u8]) -> ProbeConfidence {
        // Only claim `.tif` / `.tiff` (or extensionless TIFFs) so TIFF-container camera RAWs
        // (.nef, .cr2, .arw, .dng, .orf, .rw2, .pef, ...) are never mis-decoded as thumbnails.
        let ext = ext_lower(path);
        let is_tiff_ext = matches!(ext.as_deref(), Some("tif") | Some("tiff") | None);
        if is_tiff_ext && has_tiff_magic(header) {
            ProbeConfidence::MagicMatch
        } else {
            ProbeConfidence::None
        }
    }

    fn decode(&self, path: &Path, _opts: &DecodeOptions) -> Result<LoadedImage, Error> {
        load_tiff_full(path)
    }
}

fn open_tiff_decoder(path: &Path) -> Result<tiff::decoder::Decoder<BufReader<File>>, Error> {
    let reader = BufReader::with_capacity(1 << 20, File::open(path)?);
    Ok(tiff::decoder::Decoder::new(reader)?.with_limits(tiff::decoder::Limits::unlimited()))
}

fn decode_current<R: std::io::Read + Seek>(
    dec: &mut tiff::decoder::Decoder<R>,
) -> Result<Image16, Error> {
    let (w, h) = dec.dimensions()?;
    let data: Vec<u16> = match dec.read_image()? {
        DecodingResult::U16(v) => v,
        DecodingResult::U8(v) => v.into_iter().map(|b| u16::from(b) * 0x101).collect(),
        _ => return Err(Error::Unsupported("TIFF sample format".into())),
    };
    let px = w as usize * h as usize;
    let channels = match data.len() / px.max(1) {
        1 => 1,
        3 => 3,
        other => {
            return Err(Error::Unsupported(format!("TIFF channel count ({other})")));
        }
    };
    Image16::from_vec(w, h, channels, data)
        .ok_or_else(|| Error::Unsupported("TIFF image size".into()))
}

fn read_dpi<R: std::io::Read + Seek>(dec: &mut tiff::decoder::Decoder<R>) -> Option<u32> {
    use tiff::decoder::ifd::Value;
    let per_unit = match dec.get_tag(Tag::XResolution).ok()? {
        Value::Rational(n, d) if d > 0 => f64::from(n) / f64::from(d),
        _ => return None,
    };
    // ResolutionUnit: 2 = inch (default), 3 = centimetre
    let unit = dec
        .find_tag_unsigned::<u16>(Tag::ResolutionUnit)
        .ok()
        .flatten()
        .unwrap_or(2);
    let dpi = if unit == 3 { per_unit * 2.54 } else { per_unit };
    (dpi >= 1.0).then(|| dpi.round() as u32)
}

fn read_ascii_tag<R: std::io::Read + Seek>(
    dec: &mut tiff::decoder::Decoder<R>,
    tag: Tag,
) -> Option<String> {
    let s = dec.get_tag_ascii_string(tag).ok()?;
    let trimmed = s.trim_end_matches('\0').trim();
    (!trimmed.is_empty()).then(|| trimmed.to_string())
}

/// TIFF tag 700: the XMP packet (BYTE or UNDEFINED).
const TAG_XMP: u16 = 700;

/// The XMP packet as text: UTF-8, trailing NULs and padding dropped; `None` if empty or
/// not UTF-8.
pub(crate) fn xmp_text(bytes: &[u8]) -> Option<String> {
    let s = std::str::from_utf8(bytes).ok()?;
    let s = s
        .trim_end_matches(char::is_whitespace)
        .trim_end_matches('\0')
        .trim_end();
    (!s.is_empty()).then(|| s.to_string())
}

/// Read a TIFF file (main image, optional embedded infrared IFD, DPI, and Make/Model).
pub fn load_tiff_full(path: &Path) -> Result<LoadedImage, Error> {
    let mut dec = open_tiff_decoder(path)?;
    let dpi = read_dpi(&mut dec);
    let camera_make = read_ascii_tag(&mut dec, Tag::Make);
    let camera_model = read_ascii_tag(&mut dec, Tag::Model);
    let icc = dec
        .get_tag_u8_vec(Tag::IccProfile)
        .ok()
        .filter(|b| !b.is_empty());
    let xmp = dec
        .get_tag_u8_vec(Tag::Unknown(TAG_XMP))
        .ok()
        .and_then(|b| xmp_text(&b));
    let image = decode_current(&mut dec)?;
    let mut infrared = None;
    while dec.more_images() {
        dec.next_image()?;
        let sub = dec
            .find_tag_unsigned::<u32>(Tag::NewSubfileType)?
            .unwrap_or(0);
        if sub & NEW_SUBFILE_IR != 0 {
            let ir = decode_current(&mut dec)?;
            if ir.channels() == 1 {
                infrared = Some(ir);
                break;
            }
        }
    }
    Ok(LoadedImage {
        image,
        infrared,
        dpi,
        icc,
        xmp,
        info: SourceInfo {
            format_name: "TIFF".into(),
            decoder_id: "builtin-tiff".into(),
            camera_make,
            camera_model,
        },
    })
}

/// Read a 16-bit grey or RGB TIFF directly (convenience helper for sibling `_ir.tif` / `-long`).
pub fn load_tiff16(path: &Path) -> Result<Image16, Error> {
    let mut dec = open_tiff_decoder(path)?;
    decode_current(&mut dec)
}
