//! Built-in Linear DNG decoder (`research/file-input.md` §3.2).
//!
//! Reads full-resolution 16-bit uncompressed `LinearRaw` (`PhotometricInterpretation = 34892`)
//! images from DNG `SubIFDs` (or IFD0), such as ScannerCraft's own Linear DNG exports.
//! Bayer/CFA DNGs (`Photometric = 32803`) and Lossless-JPEG-compressed DNGs (`Compression = 7`)
//! return `ProbeConfidence::None` so the camera RAW decoder handles them cleanly.

use std::fs::File;
use std::io::{BufReader, Read, Seek, SeekFrom};
use std::path::Path;

use imgproc::Image16;

use crate::{
    DecodeOptions, Error, InputDecoder, LoadedImage, ProbeConfidence, SourceInfo, ext_lower,
};

const TAG_NEW_SUBFILE_TYPE: u16 = 254;
const TAG_IMAGE_WIDTH: u16 = 256;
const TAG_IMAGE_LENGTH: u16 = 257;
const TAG_BITS_PER_SAMPLE: u16 = 258;
const TAG_COMPRESSION: u16 = 259;
const TAG_PHOTOMETRIC: u16 = 262;
const TAG_MAKE: u16 = 271;
const TAG_MODEL: u16 = 272;
const TAG_STRIP_OFFSETS: u16 = 273;
const TAG_SAMPLES_PER_PIXEL: u16 = 277;
const TAG_STRIP_BYTE_COUNTS: u16 = 279;
const TAG_X_RESOLUTION: u16 = 282;
const TAG_PLANAR_CONFIG: u16 = 284;
const TAG_RESOLUTION_UNIT: u16 = 296;
const TAG_SUB_IFDS: u16 = 330;
const TAG_DNG_VERSION: u16 = 50706;

const PHOTOMETRIC_LINEAR_RAW: u32 = 34892;
const COMPRESSION_NONE: u32 = 1;

/// Built-in decoder for uncompressed 16-bit Linear DNG files.
pub struct LinearDngDecoder {
    exts: Vec<String>,
}

impl Default for LinearDngDecoder {
    fn default() -> Self {
        Self::new()
    }
}

impl LinearDngDecoder {
    pub fn new() -> Self {
        Self {
            exts: vec!["dng".into()],
        }
    }
}

impl InputDecoder for LinearDngDecoder {
    fn id(&self) -> &str {
        "builtin-linear-dng"
    }

    fn display_name(&self) -> &str {
        "Linear DNG"
    }

    fn category(&self) -> &str {
        "DNG"
    }

    fn priority(&self) -> i32 {
        80
    }

    fn extensions(&self) -> &[String] {
        &self.exts
    }

    fn probe(&self, path: &Path, header: &[u8]) -> ProbeConfidence {
        if ext_lower(path).as_deref() != Some("dng") {
            return ProbeConfidence::None;
        }
        if !matches!(header.get(..4), Some(b"II*\0") | Some(b"MM\0*")) {
            return ProbeConfidence::None;
        }
        // Inspect IFD0 and SubIFDs to verify this is an uncompressed 16-bit LinearRaw DNG.
        match inspect_linear_dng(path) {
            Ok(Some(_)) => ProbeConfidence::ExactFormat,
            _ => ProbeConfidence::None,
        }
    }

    fn decode(&self, path: &Path, _opts: &DecodeOptions) -> Result<LoadedImage, Error> {
        let info = inspect_linear_dng(path)?
            .ok_or_else(|| Error::Unsupported("not an uncompressed 16-bit Linear DNG".into()))?;
        let file = File::open(path)?;
        let file_len = file.metadata()?.len();
        let mut f = BufReader::with_capacity(1 << 20, file);
        let px_count = (info.width as usize)
            .checked_mul(info.height as usize)
            .and_then(|n| n.checked_mul(usize::from(info.channels)))
            .ok_or_else(|| Error::Unsupported("Linear DNG dimensions overflow".into()))?;
        let mut data = Vec::with_capacity(px_count);

        for (&off, &cnt) in info.strip_offsets.iter().zip(info.strip_byte_counts.iter()) {
            let end = u64::from(off)
                .checked_add(u64::from(cnt))
                .ok_or_else(|| Error::Unsupported("Linear DNG strip offset overflow".into()))?;
            if end > file_len {
                return Err(Error::Unsupported(
                    "Linear DNG strip extends past end of file".into(),
                ));
            }
            f.seek(SeekFrom::Start(u64::from(off)))?;
            let mut raw = vec![0u8; cnt as usize];
            f.read_exact(&mut raw)?;
            if !raw.len().is_multiple_of(2) {
                return Err(Error::Unsupported(
                    "odd byte count in 16-bit DNG strip".into(),
                ));
            }
            for &pair in raw.as_chunks::<2>().0 {
                let v = if info.little_endian {
                    u16::from_le_bytes(pair)
                } else {
                    u16::from_be_bytes(pair)
                };
                data.push(v);
            }
        }

        if data.len() < px_count {
            return Err(Error::Unsupported("truncated Linear DNG strip data".into()));
        }
        data.truncate(px_count);

        let image = Image16::from_vec(info.width, info.height, info.channels, data)
            .ok_or_else(|| Error::Unsupported("Linear DNG image dimensions".into()))?;

        Ok(LoadedImage {
            image,
            infrared: None,
            dpi: info.dpi,
            info: SourceInfo {
                format_name: "Linear DNG".into(),
                decoder_id: "builtin-linear-dng".into(),
                camera_make: info.make,
                camera_model: info.model,
            },
        })
    }
}

struct LinearDngLayout {
    little_endian: bool,
    width: u32,
    height: u32,
    channels: u8,
    strip_offsets: Vec<u32>,
    strip_byte_counts: Vec<u32>,
    dpi: Option<u32>,
    make: Option<String>,
    model: Option<String>,
}

#[derive(Clone, Copy)]
struct IfdEntry {
    tag: u16,
    ty: u16,
    count: u32,
    val_bytes: [u8; 4],
}

fn read_u16(le: bool, b: &[u8]) -> u16 {
    if le {
        u16::from_le_bytes([b[0], b[1]])
    } else {
        u16::from_be_bytes([b[0], b[1]])
    }
}

fn read_u32(le: bool, b: &[u8]) -> u32 {
    if le {
        u32::from_le_bytes([b[0], b[1], b[2], b[3]])
    } else {
        u32::from_be_bytes([b[0], b[1], b[2], b[3]])
    }
}

fn read_ifd<R: Read + Seek>(r: &mut R, le: bool, offset: u32) -> Result<Vec<IfdEntry>, Error> {
    r.seek(SeekFrom::Start(u64::from(offset)))?;
    let mut cnt_buf = [0u8; 2];
    r.read_exact(&mut cnt_buf)?;
    let count = usize::from(read_u16(le, &cnt_buf));
    let mut raw = vec![0u8; count * 12];
    r.read_exact(&mut raw)?;
    let mut entries = Vec::with_capacity(count);
    for chunk in raw.as_chunks::<12>().0 {
        entries.push(IfdEntry {
            tag: read_u16(le, &chunk[0..2]),
            ty: read_u16(le, &chunk[2..4]),
            count: read_u32(le, &chunk[4..8]),
            val_bytes: [chunk[8], chunk[9], chunk[10], chunk[11]],
        });
    }
    Ok(entries)
}

fn entry_u32s<R: Read + Seek>(r: &mut R, le: bool, e: IfdEntry) -> Result<Vec<u32>, Error> {
    let elem_size: usize = match e.ty {
        3 => 2,      // SHORT
        4 | 13 => 4, // LONG or IFD
        _ => return Ok(Vec::new()),
    };
    let total = elem_size
        .checked_mul(e.count as usize)
        .ok_or_else(|| Error::Unsupported("DNG tag size overflow".into()))?;
    // Cap IFD array tags to 64 MiB to prevent OOM on corrupt/malformed files.
    if total > 64 * 1024 * 1024 {
        return Err(Error::Unsupported("DNG tag array exceeds 64 MiB".into()));
    }
    let buf = if total <= 4 {
        e.val_bytes[..total].to_vec()
    } else {
        let off = read_u32(le, &e.val_bytes);
        r.seek(SeekFrom::Start(u64::from(off)))?;
        let mut b = vec![0u8; total];
        r.read_exact(&mut b)?;
        b
    };
    let out = if elem_size == 2 {
        buf.as_chunks::<2>()
            .0
            .iter()
            .map(|c| u32::from(read_u16(le, c)))
            .collect()
    } else {
        buf.as_chunks::<4>()
            .0
            .iter()
            .map(|c| read_u32(le, c))
            .collect()
    };
    Ok(out)
}

fn entry_ascii<R: Read + Seek>(r: &mut R, le: bool, e: IfdEntry) -> Result<Option<String>, Error> {
    if e.ty != 2 || e.count == 0 {
        return Ok(None);
    }
    let total = e.count as usize;
    if total > 1024 * 1024 {
        return Err(Error::Unsupported("DNG ASCII tag exceeds 1 MiB".into()));
    }
    let buf = if total <= 4 {
        e.val_bytes[..total].to_vec()
    } else {
        let off = read_u32(le, &e.val_bytes);
        r.seek(SeekFrom::Start(u64::from(off)))?;
        let mut b = vec![0u8; total];
        r.read_exact(&mut b)?;
        b
    };
    let s = String::from_utf8_lossy(&buf);
    let trimmed = s.trim_end_matches('\0').trim();
    Ok((!trimmed.is_empty()).then(|| trimmed.to_string()))
}

fn entry_rational<R: Read + Seek>(r: &mut R, le: bool, e: IfdEntry) -> Result<Option<f64>, Error> {
    if e.ty != 5 || e.count == 0 {
        return Ok(None);
    }
    let off = read_u32(le, &e.val_bytes);
    r.seek(SeekFrom::Start(u64::from(off)))?;
    let mut b = [0u8; 8];
    r.read_exact(&mut b)?;
    let n = read_u32(le, &b[0..4]);
    let d = read_u32(le, &b[4..8]);
    Ok((d > 0).then(|| f64::from(n) / f64::from(d)))
}

fn find_tag(entries: &[IfdEntry], tag: u16) -> Option<IfdEntry> {
    entries.iter().copied().find(|e| e.tag == tag)
}

fn read_ifd_dpi<R: Read + Seek>(r: &mut R, le: bool, entries: &[IfdEntry]) -> Option<u32> {
    let xres = entry_rational(r, le, find_tag(entries, TAG_X_RESOLUTION)?).ok()??;
    let unit = find_tag(entries, TAG_RESOLUTION_UNIT)
        .and_then(|e| entry_u32s(r, le, e).ok())
        .and_then(|v| v.first().copied())
        .unwrap_or(2);
    let dpi = if unit == 3 { xres * 2.54 } else { xres };
    (dpi >= 1.0).then(|| dpi.round() as u32)
}

fn try_extract_linear_raw<R: Read + Seek>(
    r: &mut R,
    le: bool,
    entries: &[IfdEntry],
    make: &Option<String>,
    model: &Option<String>,
    fallback_dpi: Option<u32>,
) -> Result<Option<LinearDngLayout>, Error> {
    let subfile = find_tag(entries, TAG_NEW_SUBFILE_TYPE)
        .and_then(|e| entry_u32s(r, le, e).ok())
        .and_then(|v| v.first().copied())
        .unwrap_or(0);
    if subfile != 0 {
        return Ok(None);
    }

    let photo = find_tag(entries, TAG_PHOTOMETRIC)
        .and_then(|e| entry_u32s(r, le, e).ok())
        .and_then(|v| v.first().copied())
        .unwrap_or(0);
    if photo != PHOTOMETRIC_LINEAR_RAW {
        return Ok(None);
    }

    let comp = find_tag(entries, TAG_COMPRESSION)
        .and_then(|e| entry_u32s(r, le, e).ok())
        .and_then(|v| v.first().copied())
        .unwrap_or(1);
    if comp != COMPRESSION_NONE {
        return Ok(None);
    }

    let planar = find_tag(entries, TAG_PLANAR_CONFIG)
        .and_then(|e| entry_u32s(r, le, e).ok())
        .and_then(|v| v.first().copied())
        .unwrap_or(1);
    if planar != 1 {
        return Ok(None);
    }

    let width = match find_tag(entries, TAG_IMAGE_WIDTH)
        .and_then(|e| entry_u32s(r, le, e).ok())
        .and_then(|v| v.first().copied())
    {
        Some(w) if w > 0 => w,
        _ => return Ok(None),
    };
    let height = match find_tag(entries, TAG_IMAGE_LENGTH)
        .and_then(|e| entry_u32s(r, le, e).ok())
        .and_then(|v| v.first().copied())
    {
        Some(h) if h > 0 => h,
        _ => return Ok(None),
    };

    let channels = match find_tag(entries, TAG_SAMPLES_PER_PIXEL)
        .and_then(|e| entry_u32s(r, le, e).ok())
        .and_then(|v| v.first().copied())
    {
        Some(1) => 1u8,
        Some(3) => 3u8,
        _ => return Ok(None),
    };

    let bps = find_tag(entries, TAG_BITS_PER_SAMPLE)
        .and_then(|e| entry_u32s(r, le, e).ok())
        .unwrap_or_default();
    if bps.is_empty() || bps.iter().any(|&b| b != 16) {
        return Ok(None);
    }

    let strip_offsets = match find_tag(entries, TAG_STRIP_OFFSETS) {
        Some(e) => entry_u32s(r, le, e)?,
        None => return Ok(None),
    };
    let strip_byte_counts = match find_tag(entries, TAG_STRIP_BYTE_COUNTS) {
        Some(e) => entry_u32s(r, le, e)?,
        None => return Ok(None),
    };
    if strip_offsets.is_empty() || strip_offsets.len() != strip_byte_counts.len() {
        return Ok(None);
    }

    let dpi = read_ifd_dpi(r, le, entries).or(fallback_dpi);
    Ok(Some(LinearDngLayout {
        little_endian: le,
        width,
        height,
        channels,
        strip_offsets,
        strip_byte_counts,
        dpi,
        make: make.clone(),
        model: model.clone(),
    }))
}

fn inspect_linear_dng(path: &Path) -> Result<Option<LinearDngLayout>, Error> {
    let mut f = BufReader::new(File::open(path)?);
    let mut hdr = [0u8; 8];
    f.read_exact(&mut hdr)?;
    let le = match &hdr[0..4] {
        b"II*\0" => true,
        b"MM\0*" => false,
        _ => return Ok(None),
    };
    let ifd0_off = read_u32(le, &hdr[4..8]);
    let ifd0 = read_ifd(&mut f, le, ifd0_off)?;

    // Must carry DNGVersion tag (50706).
    if find_tag(&ifd0, TAG_DNG_VERSION).is_none() {
        return Ok(None);
    }

    let make = find_tag(&ifd0, TAG_MAKE)
        .and_then(|e| entry_ascii(&mut f, le, e).ok())
        .flatten();
    let model = find_tag(&ifd0, TAG_MODEL)
        .and_then(|e| entry_ascii(&mut f, le, e).ok())
        .flatten();
    let ifd0_dpi = read_ifd_dpi(&mut f, le, &ifd0);

    // Check SubIFDs first (standard DNG layout puts full-res LinearRaw in SubIFD[0]).
    if let Some(sub_tag) = find_tag(&ifd0, TAG_SUB_IFDS) {
        for sub_off in entry_u32s(&mut f, le, sub_tag)? {
            if let Ok(sub_entries) = read_ifd(&mut f, le, sub_off)
                && let Some(layout) =
                    try_extract_linear_raw(&mut f, le, &sub_entries, &make, &model, ifd0_dpi)?
            {
                return Ok(Some(layout));
            }
        }
    }

    // Fallback: some Linear DNGs place LinearRaw directly in IFD0.
    try_extract_linear_raw(&mut f, le, &ifd0, &make, &model, ifd0_dpi)
}
