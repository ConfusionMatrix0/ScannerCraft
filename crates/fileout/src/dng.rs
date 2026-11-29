//! Linear DNG output (output spec §3).
//!
//! Layout (Adobe DNG 1.4, compatible with DNG 1.1+ readers):
//! - **IFD0:** 256 px 8-bit sRGB thumbnail (`NewSubfileType = 1`, `Photometric = 2 RGB`),
//!   carrying camera/color metadata (`DNGVersion`, `DNGBackwardVersion = 1.1.0.0`,
//!   `ColorMatrix1`, `AsShotNeutral`, `CalibrationIlluminant1 = D65`, `LinearResponseLimit`)
//!   and `SubIFDs = [raw_sub_at, preview_sub_at]`.
//! - **SubIFD[0]:** Full-resolution 16-bit `LinearRaw` (`NewSubfileType = 0`,
//!   `Photometric = 34892`, uncompressed, one row per strip).
//! - **SubIFD[1]:** Full-resolution 8-bit sRGB JPEG preview (`NewSubfileType = 1`,
//!   `Compression = 7`), so both RAW editors and OS viewers (e.g. Windows Photos / WIC)
//!   display sharp full-resolution output rather than falling back to the 256 px thumbnail.
//!
//! Choices where the spec is silent or we differ [I]:
//! - Both thumbnail and JPEG preview are sRGB-encoded (linear previews look far too dark).
//! - NewRawImageDigest is not written; the tag is optional.

use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::Path;

use imgproc::Image16;
use imgproc::geometry::{self, Kernel};

use crate::Error;

const BYTE: u16 = 1;
const ASCII: u16 = 2;
const SHORT: u16 = 3;
const LONG: u16 = 4;
const RATIONAL: u16 = 5;
const UNDEFINED: u16 = 7;
const SRATIONAL: u16 = 10;

/// XYZ (D65) → linear sRGB, the published constants (output spec §3).
const XYZ_TO_SRGB: [f64; 9] = [
    3.240_454_2,
    -1.537_138_5,
    -0.498_531_4,
    -0.969_266_0,
    1.876_010_8,
    0.041_556_0,
    0.055_643_4,
    -0.204_025_9,
    1.057_225_2,
];

struct Entry {
    tag: u16,
    ty: u16,
    count: u32,
    data: Vec<u8>,
}

fn short(tag: u16, v: &[u16]) -> Entry {
    Entry {
        tag,
        ty: SHORT,
        count: v.len() as u32,
        data: v.iter().flat_map(|x| x.to_le_bytes()).collect(),
    }
}
fn long(tag: u16, v: &[u32]) -> Entry {
    Entry {
        tag,
        ty: LONG,
        count: v.len() as u32,
        data: v.iter().flat_map(|x| x.to_le_bytes()).collect(),
    }
}
fn rational(tag: u16, v: &[(u32, u32)]) -> Entry {
    Entry {
        tag,
        ty: RATIONAL,
        count: v.len() as u32,
        data: v
            .iter()
            .flat_map(|(n, d)| n.to_le_bytes().into_iter().chain(d.to_le_bytes()))
            .collect(),
    }
}
fn srational(tag: u16, v: &[(i32, i32)]) -> Entry {
    Entry {
        tag,
        ty: SRATIONAL,
        count: v.len() as u32,
        data: v
            .iter()
            .flat_map(|(n, d)| n.to_le_bytes().into_iter().chain(d.to_le_bytes()))
            .collect(),
    }
}
fn ascii(tag: u16, s: &str) -> Entry {
    let mut data = s.as_bytes().to_vec();
    data.push(0);
    Entry {
        tag,
        ty: ASCII,
        count: data.len() as u32,
        data,
    }
}
fn bytes(tag: u16, v: &[u8]) -> Entry {
    Entry {
        tag,
        ty: BYTE,
        count: v.len() as u32,
        data: v.to_vec(),
    }
}
fn undefined(tag: u16, v: &[u8]) -> Entry {
    Entry {
        tag,
        ty: UNDEFINED,
        count: v.len() as u32,
        data: v.to_vec(),
    }
}

/// Serialise an IFD at `at`; values longer than 4 bytes follow the IFD.
/// Returns the IFD bytes (including out-of-line values).
fn ifd_bytes(mut entries: Vec<Entry>, at: u32, next: u32) -> Vec<u8> {
    entries.sort_by_key(|e| e.tag);
    let n = entries.len() as u32;
    let mut extra_at = at + 2 + 12 * n + 4;
    let mut out = Vec::new();
    let mut extra = Vec::new();
    out.extend((n as u16).to_le_bytes());
    for e in &entries {
        out.extend(e.tag.to_le_bytes());
        out.extend(e.ty.to_le_bytes());
        out.extend(e.count.to_le_bytes());
        if e.data.len() <= 4 {
            let mut v = e.data.clone();
            v.resize(4, 0);
            out.extend(v);
        } else {
            out.extend(extra_at.to_le_bytes());
            extra.extend(&e.data);
            if extra.len() % 2 == 1 {
                extra.push(0);
            }
            extra_at = at + 2 + 12 * n + 4 + extra.len() as u32;
        }
    }
    out.extend(next.to_le_bytes());
    out.extend(extra);
    out
}

/// sRGB transfer function on a 0..1 value.
fn srgb_encode(v: f64) -> f64 {
    if v <= 0.003_130_8 {
        12.92 * v
    } else {
        1.055 * v.powf(1.0 / 2.4) - 0.055
    }
}

/// Inverse sRGB transfer function (display sRGB → linear light) on a 0..1 value.
fn srgb_decode(v: f64) -> f64 {
    if v <= 0.040_45 {
        v / 12.92
    } else {
        ((v + 0.055) / 1.055).powf(2.4)
    }
}

/// Compression mode for the DNG `LinearRaw` image data (`SubIFD[0]`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DngCompression {
    Uncompressed,
    /// Lossless JPEG (ITU-T T.81 SOF3, 16-bit, Predictor 1) in 256×256 tiles (`Compression = 7`).
    #[default]
    LosslessJpeg,
}

/// Options for the DNG writer.
#[derive(Debug, Clone)]
pub struct DngOptions<'a> {
    pub dpi: u32,
    /// UniqueCameraModel, e.g. the scanner name.
    pub model: &'a str,
    pub software: &'a str,
    pub icc: Option<&'a [u8]>,
    /// True when the input `image` is gamma-encoded sRGB (processed output) and must be
    /// linearised before writing as DNG `LinearRaw` (34892). False for raw linear scans.
    pub is_srgb: bool,
    /// Compression for the `LinearRaw` SubIFD (`LosslessJpeg` by default).
    pub compression: DngCompression,
    /// Film base of a RAW negative, written as an XMP packet (tag 700) in IFD0
    /// (output spec §5f).
    pub film_base: Option<&'a crate::film_base::FilmBaseXmp>,
    /// Full-bed marker (output spec §5g), in the same IFD0 XMP packet.
    pub scan_area: Option<&'a crate::scan_area::ScanAreaXmp>,
}

/// Format current UTC time as EXIF/TIFF `DateTime` (`"YYYY:MM:DD HH:MM:SS"`).
fn current_exif_datetime() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs()) as i64;
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    let hh = rem / 3600;
    let mm = (rem % 3600) / 60;
    let ss = rem % 60;
    // Howard Hinnant's civil-from-days algorithm (Gregorian calendar).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    format!("{y:04}:{m:02}:{d:02} {hh:02}:{mm:02}:{ss:02}")
}

/// Difference category `SSSS` (`0..=16`) and extra bits for ITU-T T.81 Table H.2 (16-bit).
#[inline]
fn ljpeg_diff_cat(sample: u16, pred: u16) -> (u8, u16) {
    let diff = sample.wrapping_sub(pred) as i16;
    if diff == 0 {
        (0, 0)
    } else if diff == i16::MIN {
        (16, 0)
    } else {
        let abs = diff.unsigned_abs();
        let cat = (16 - abs.leading_zeros()) as u8;
        let bits = if diff > 0 {
            diff as u16
        } else {
            ((i32::from(diff) + (1i32 << cat) - 1) as u16) & ((1u16 << cat) - 1)
        };
        (cat, bits)
    }
}

/// Bit writer with JPEG `0xFF` → `0xFF 0x00` byte stuffing.
struct JpegBitWriter {
    buf: Vec<u8>,
    acc: u64,
    bits: u32,
}

impl JpegBitWriter {
    fn new(cap: usize) -> Self {
        Self {
            buf: Vec::with_capacity(cap),
            acc: 0,
            bits: 0,
        }
    }

    #[inline]
    fn write_bits(&mut self, val: u32, n: u32) {
        if n == 0 {
            return;
        }
        self.acc = (self.acc << n) | u64::from(val & ((1u32 << n) - 1));
        self.bits += n;
        while self.bits >= 8 {
            self.bits -= 8;
            let b = ((self.acc >> self.bits) & 0xFF) as u8;
            self.buf.push(b);
            if b == 0xFF {
                self.buf.push(0x00);
            }
        }
    }

    fn finish(mut self) -> Vec<u8> {
        if self.bits > 0 {
            let pad = 8 - self.bits;
            self.write_bits((1u32 << pad) - 1, pad);
        }
        self.buf
    }
}

/// Encode one interleaved 16-bit tile (`tw × th × ch`) as ITU-T T.81 Lossless JPEG (SOF3,
/// precision = 16, Predictor 1).
fn encode_lossless_jpeg_tile(tile: &[u16], tw: u16, th: u16, ch: u8) -> Vec<u8> {
    let tw_u = usize::from(tw);
    let th_u = usize::from(th);
    let ch_u = usize::from(ch);

    // Pass 1: count category frequencies (`0..=16`) to assign shortest Huffman codes.
    let mut freq = [0u64; 17];
    for y in 0..th_u {
        for x in 0..tw_u {
            let base = (y * tw_u + x) * ch_u;
            for c in 0..ch_u {
                let pred = if x > 0 {
                    tile[base - ch_u + c]
                } else if y > 0 {
                    tile[base - tw_u * ch_u + c]
                } else {
                    0x8000
                };
                let (cat, _) = ljpeg_diff_cat(tile[base + c], pred);
                freq[usize::from(cat)] += 1;
            }
        }
    }

    // Canonical 17-symbol bit-length distribution (Kraft sum = 1 - 1/16384 < 1, no all-1s code):
    // 1 symbol of len 2, 5 of len 3, 1 each of len 4..=14.
    const BITS: [u8; 16] = [0, 1, 5, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 0, 0];
    let mut order: [u8; 17] = std::array::from_fn(|i| i as u8);
    order.sort_by(|&a, &b| {
        freq[usize::from(b)]
            .cmp(&freq[usize::from(a)])
            .then(a.cmp(&b))
    });

    let mut code = [0u32; 17];
    let mut len = [0u32; 17];
    let mut cval = 0u32;
    let mut idx = 0usize;
    for (l_idx, &count) in BITS.iter().enumerate() {
        let bit_len = (l_idx + 1) as u32;
        for _ in 0..count {
            let sym = usize::from(order[idx]);
            code[sym] = cval;
            len[sym] = bit_len;
            cval += 1;
            idx += 1;
        }
        cval <<= 1;
    }

    // Pass 2: encode entropy-coded scan data.
    let mut bw = JpegBitWriter::new(tw_u * th_u * ch_u);
    for y in 0..th_u {
        for x in 0..tw_u {
            let base = (y * tw_u + x) * ch_u;
            for c in 0..ch_u {
                let pred = if x > 0 {
                    tile[base - ch_u + c]
                } else if y > 0 {
                    tile[base - tw_u * ch_u + c]
                } else {
                    0x8000
                };
                let (cat, extra) = ljpeg_diff_cat(tile[base + c], pred);
                let sym = usize::from(cat);
                bw.write_bits(code[sym], len[sym]);
                if (1..=15).contains(&cat) {
                    bw.write_bits(u32::from(extra), u32::from(cat));
                }
            }
        }
    }
    let ecs = bw.finish();

    let mut out = Vec::with_capacity(64 + ecs.len());
    // SOI
    out.extend_from_slice(&[0xFF, 0xD8]);
    // SOF3 (Lossless sequential Huffman)
    let sof_len = 8u16 + 3 * u16::from(ch);
    out.extend_from_slice(&[0xFF, 0xC3]);
    out.extend_from_slice(&sof_len.to_be_bytes());
    out.push(16); // precision = 16 bits
    out.extend_from_slice(&th.to_be_bytes());
    out.extend_from_slice(&tw.to_be_bytes());
    out.push(ch);
    for ci in 0..ch {
        out.push(ci + 1); // component ID 1..=ch
        out.push(0x11); // sampling 1x1
        out.push(0); // Tq = 0
    }
    // DHT (DC table 0)
    let dht_len = (2 + 1 + 16 + 17) as u16;
    out.extend_from_slice(&[0xFF, 0xC4]);
    out.extend_from_slice(&dht_len.to_be_bytes());
    out.push(0x00); // Tc=0, Th=0
    out.extend_from_slice(&BITS);
    out.extend_from_slice(&order);
    // SOS
    let sos_len = 6u16 + 2 * u16::from(ch);
    out.extend_from_slice(&[0xFF, 0xDA]);
    out.extend_from_slice(&sos_len.to_be_bytes());
    out.push(ch);
    for ci in 0..ch {
        out.push(ci + 1);
        out.push(0x00); // Td=0, Ta=0
    }
    out.push(1); // Ss = 1 (Predictor 1)
    out.push(0); // Se = 0
    out.push(0); // Ah=0, Al=0 (point transform = 0)
    out.extend_from_slice(&ecs);
    // EOI
    out.extend_from_slice(&[0xFF, 0xD9]);
    out
}

/// Write `image` (16-bit RGB or grayscale) as a DNG 1.4 LinearRaw file.
pub fn save_linear_dng(path: &Path, image: &Image16, o: &DngOptions<'_>) -> Result<(), Error> {
    let ch = image.channels();
    if ch != 3 && ch != 1 {
        return Err(Error::Unsupported(
            "Linear DNG needs 1- or 3-channel 16-bit data",
        ));
    }
    let (w, h) = (image.width(), image.height());
    if w == 0 || h == 0 {
        return Err(Error::Unsupported("empty image"));
    }

    // Linearise sRGB-encoded processed images into linear light for Photometric 34892.
    let linear_buf: Vec<u16>;
    let linear_data: &[u16] = if o.is_srgb {
        linear_buf = image
            .data()
            .iter()
            .map(|&v| (srgb_decode(f64::from(v) / 65535.0) * 65535.0).round() as u16)
            .collect();
        &linear_buf
    } else {
        image.data()
    };

    // 1. 256 px 8-bit RGB sRGB thumbnail for IFD0.
    let to_srgb_u8 = |v: u16| -> u8 {
        if o.is_srgb {
            (v >> 8) as u8
        } else {
            (srgb_encode(f64::from(v) / 65535.0) * 255.0 + 0.5).clamp(0.0, 255.0) as u8
        }
    };
    let f = 256.0 / f64::from(w.max(h));
    let (tw, th) = (
        ((f64::from(w) * f) as u32).max(1),
        ((f64::from(h) * f) as u32).max(1),
    );
    let small = geometry::scale(image, tw, th, Kernel::Triangle);
    let mut thumb: Vec<u8> = Vec::with_capacity((tw * th * 3) as usize);
    for px in small.data().chunks_exact(ch as usize) {
        if ch == 3 {
            thumb.push(to_srgb_u8(px[0]));
            thumb.push(to_srgb_u8(px[1]));
            thumb.push(to_srgb_u8(px[2]));
        } else {
            let g = to_srgb_u8(px[0]);
            thumb.extend_from_slice(&[g, g, g]);
        }
    }

    // 2. 8-bit sRGB JPEG preview for SubIFD[1], capped at 1024 px on the long side.
    let (pw, ph) = if w <= 1024 && h <= 1024 {
        (w, h)
    } else {
        let pf = 1024.0 / f64::from(w.max(h));
        (
            ((f64::from(w) * pf).round() as u32).max(1),
            ((f64::from(h) * pf).round() as u32).max(1),
        )
    };
    let prev_scaled;
    let prev_src = if (pw, ph) == (w, h) {
        image
    } else {
        prev_scaled = geometry::scale(image, pw, ph, Kernel::Triangle);
        &prev_scaled
    };
    let prev_pixels: Vec<u8> = prev_src.data().iter().map(|&v| to_srgb_u8(v)).collect();
    let mut preview_jpeg = Vec::new();
    {
        let mut enc = jpeg_encoder::Encoder::new(&mut preview_jpeg, 90);
        let dpi16 = o.dpi.min(u32::from(u16::MAX)) as u16;
        enc.set_density(jpeg_encoder::Density::Inch { x: dpi16, y: dpi16 });
        let color = if ch == 3 {
            jpeg_encoder::ColorType::Rgb
        } else {
            jpeg_encoder::ColorType::Luma
        };
        enc.encode(&prev_pixels, pw as u16, ph as u16, color)
            .map_err(|_| Error::Unsupported("failed to encode DNG JPEG preview"))?;
    }

    // 3. Prepare main LinearRaw payload: either 256×256 Lossless JPEG tiles or uncompressed strips.
    const TILE: u32 = 256;
    let compressed_tiles: Option<Vec<Vec<u8>>> = match o.compression {
        DngCompression::Uncompressed => None,
        DngCompression::LosslessJpeg => {
            let tx_count = w.div_ceil(TILE);
            let ty_count = h.div_ceil(TILE);
            let ch_u = usize::from(ch);
            let w_u = w as usize;
            let h_u = h as usize;
            let tile_u = TILE as usize;
            let mut tiles = Vec::with_capacity((tx_count * ty_count) as usize);
            let mut tile_buf = vec![0u16; tile_u * tile_u * ch_u];
            for ty in 0..ty_count {
                for tx in 0..tx_count {
                    tile_buf.fill(0);
                    let y0 = (ty * TILE) as usize;
                    let x0 = (tx * TILE) as usize;
                    let copy_h = (h_u - y0).min(tile_u);
                    let copy_w = (w_u - x0).min(tile_u);
                    for dy in 0..copy_h {
                        let src_row = (y0 + dy) * w_u + x0;
                        let dst_row = dy * tile_u;
                        tile_buf[dst_row * ch_u..(dst_row + copy_w) * ch_u].copy_from_slice(
                            &linear_data[src_row * ch_u..(src_row + copy_w) * ch_u],
                        );
                        // Edge-pad partial right-border tiles with last valid pixel for better compression.
                        if copy_w < tile_u && copy_w > 0 {
                            let last = (dst_row + copy_w - 1) * ch_u;
                            for dx in copy_w..tile_u {
                                let d = (dst_row + dx) * ch_u;
                                for c in 0..ch_u {
                                    tile_buf[d + c] = tile_buf[last + c];
                                }
                            }
                        }
                    }
                    // Edge-pad partial bottom-border tiles with last valid row.
                    if copy_h < tile_u && copy_h > 0 {
                        let last_row_off = (copy_h - 1) * tile_u * ch_u;
                        let row_len = tile_u * ch_u;
                        for dy in copy_h..tile_u {
                            let dst_off = dy * row_len;
                            tile_buf.copy_within(last_row_off..last_row_off + row_len, dst_off);
                        }
                    }
                    tiles.push(encode_lossless_jpeg_tile(
                        &tile_buf,
                        TILE as u16,
                        TILE as u16,
                        ch,
                    ));
                }
            }
            Some(tiles)
        }
    };

    let main_bytes: u64 = match &compressed_tiles {
        Some(tiles) => tiles
            .iter()
            .map(|t| t.len() as u64 + (t.len() as u64 & 1))
            .sum(),
        None => linear_data.len() as u64 * 2,
    };
    let total_payload = thumb.len() as u64 + preview_jpeg.len() as u64 + main_bytes;
    if total_payload > 0xF000_0000 {
        return Err(Error::Unsupported("image too large for classic TIFF DNG"));
    }

    // File layout: header, thumbnail data, JPEG preview data, main LinearRaw data,
    // IFD0, SubIFD[0] (LinearRaw), SubIFD[1] (1024 px JPEG preview).
    let thumb_at = 8u32;
    let preview_at = thumb_at + thumb.len() as u32 + (thumb.len() as u32 & 1);
    let main_at = preview_at + preview_jpeg.len() as u32 + (preview_jpeg.len() as u32 & 1);
    let ifd0_at = main_at + main_bytes as u32;
    let res = (o.dpi, 1);
    let thumb_dpi = ((u64::from(o.dpi) * u64::from(tw)) / u64::from(w.max(1))).max(1) as u32;
    let thumb_res = (thumb_dpi, 1);
    let datetime = current_exif_datetime();

    let row_thumb = tw * 3;
    let thumb_offsets: Vec<u32> = (0..th).map(|y| thumb_at + y * row_thumb).collect();
    let row_main = w * u32::from(ch) * 2;
    let (main_offsets, main_counts): (Vec<u32>, Vec<u32>) = match &compressed_tiles {
        Some(tiles) => {
            let mut offs = Vec::with_capacity(tiles.len());
            let mut cnts = Vec::with_capacity(tiles.len());
            let mut cur = main_at;
            for t in tiles {
                offs.push(cur);
                cnts.push(t.len() as u32);
                cur += t.len() as u32 + (t.len() as u32 & 1);
            }
            (offs, cnts)
        }
        None => (
            (0..h).map(|y| main_at + y * row_main).collect(),
            vec![row_main; h as usize],
        ),
    };

    let cm: Vec<(i32, i32)> = XYZ_TO_SRGB
        .iter()
        .map(|v| ((v * 1e7).round() as i32, 10_000_000))
        .collect();

    let blocks: Vec<String> = o
        .film_base
        .map(crate::film_base::FilmBaseXmp::rdf_description)
        .into_iter()
        .chain(
            o.scan_area
                .map(crate::scan_area::ScanAreaXmp::rdf_description),
        )
        .collect();
    let xmp = (!blocks.is_empty()).then(|| crate::film_base::xmp_packet_blocks(None, &blocks));
    let ifd0 = |sub_offsets: &[u32]| {
        let make = o.model.split_whitespace().next().unwrap_or("Scanner");
        let mut e = vec![
            long(254, &[1]),
            long(256, &[tw]),
            long(257, &[th]),
            short(258, &[8, 8, 8]),
            short(259, &[1]),
            short(262, &[2]),
            ascii(271, make),
            ascii(272, o.model),
            long(273, &thumb_offsets),
            short(274, &[1]),
            short(277, &[3]),
            long(278, &[1]),
            long(279, &vec![row_thumb; th as usize]),
            rational(282, &[thumb_res]),
            rational(283, &[thumb_res]),
            short(284, &[1]),
            short(296, &[2]),
            ascii(305, o.software),
            ascii(306, &datetime),
            long(330, sub_offsets),
            bytes(50706, &[1, 4, 0, 0]),
            bytes(50707, &[1, 1, 0, 0]),
            ascii(50708, o.model),
            srational(50730, &[(0, 1)]), // BaselineExposure = 0 EV
            rational(50734, &[(1, 1)]),
            short(50741, &[0]),
            ascii(50934, "ScannerCraft Linear"), // AsShotProfileName
        ];
        if ch == 3 {
            // DNG 1.4: ColorMatrix1 maps CIE XYZ under CalibrationIlluminant1 (21 = D65)
            // to camera linear RGB. Only AsShotNeutral (50728) is written — DNG 1.4
            // forbids specifying both 50728 and AsShotWhiteXY (50729).
            e.push(srational(50721, &cm));
            e.push(rational(50728, &[(1, 1), (1, 1), (1, 1)]));
            e.push(short(50778, &[21]));
        }
        if let Some(icc) = o.icc {
            e.push(undefined(34675, icc));
        }
        // DNG keeps XMP in IFD0 (output spec §5f)
        if let Some(xmp) = &xmp {
            e.push(bytes(700, xmp.as_bytes()));
        }
        e
    };
    let bps = if ch == 3 { vec![16, 16, 16] } else { vec![16] };
    let sample_fmt = vec![1u16; ch as usize];
    let black = vec![0u16; ch as usize];
    let white = vec![65535u32; ch as usize];
    let raw_sub_entries = || {
        let mut e = vec![
            long(254, &[0]),
            long(256, &[w]),
            long(257, &[h]),
            short(258, &bps),
            short(
                259,
                &[match o.compression {
                    DngCompression::Uncompressed => 1,
                    DngCompression::LosslessJpeg => 7,
                }],
            ),
            short(262, &[34892]),
            short(277, &[u16::from(ch)]),
            rational(282, &[res]),
            rational(283, &[res]),
            short(284, &[1]),
            short(296, &[2]),
            short(339, &sample_fmt),
            short(50713, &[1, 1]),
            short(50714, &black),
            long(50717, &white),
            rational(50718, &[(1, 1), (1, 1)]),
            long(50719, &[0, 0]),
            long(50720, &[w, h]),
            rational(50780, &[(1, 1)]),
            long(50829, &[0, 0, h, w]),
        ];
        if compressed_tiles.is_some() {
            e.push(long(322, &[TILE]));
            e.push(long(323, &[TILE]));
            e.push(long(324, &main_offsets));
            e.push(long(325, &main_counts));
        } else {
            e.push(long(273, &main_offsets));
            e.push(long(278, &[1]));
            e.push(long(279, &main_counts));
        }
        e
    };
    let prev_sub_entries = || {
        let mut e = vec![
            long(254, &[1]),
            long(256, &[pw]),
            long(257, &[ph]),
            short(258, if ch == 3 { &[8, 8, 8] } else { &[8] }),
            short(259, &[7]),                           // JPEG
            short(262, &[if ch == 3 { 6 } else { 1 }]), // YCbCr / BlackIsZero
            long(273, &[preview_at]),
            short(277, &[u16::from(ch)]),
            long(278, &[ph]),
            long(279, &[preview_jpeg.len() as u32]),
            rational(282, &[res]),
            rational(283, &[res]),
            short(284, &[1]),
            short(296, &[2]),
            long(50970, &[if ch == 3 { 2 } else { 1 }]), // PreviewColorSpace: sRGB / Gray 2.2
        ];
        if ch == 3 {
            e.push(short(530, &[2, 2])); // YCbCrSubSampling 4:2:0 (jpeg_encoder default)
            e.push(short(531, &[1])); // YCbCrPositioning centered
            e.push(rational(
                532,
                &[(0, 1), (255, 1), (128, 1), (255, 1), (128, 1), (255, 1)],
            ));
        }
        e
    };

    // Measure IFD0 and SubIFD[0] sizes to place SubIFD[0] and SubIFD[1] cleanly.
    let ifd0_len = ifd_bytes(ifd0(&[0, 0]), ifd0_at, 0).len() as u32;
    let raw_sub_at = ifd0_at + ifd0_len + (ifd0_len & 1);
    let raw_sub_data = ifd_bytes(raw_sub_entries(), raw_sub_at, 0);
    let raw_sub_len = raw_sub_data.len() as u32;
    let prev_sub_at = raw_sub_at + raw_sub_len + (raw_sub_len & 1);
    let prev_sub_data = ifd_bytes(prev_sub_entries(), prev_sub_at, 0);
    let ifd0_data = ifd_bytes(ifd0(&[raw_sub_at, prev_sub_at]), ifd0_at, 0);

    let mut out = BufWriter::new(File::create(path)?);
    out.write_all(b"II")?;
    out.write_all(&42u16.to_le_bytes())?;
    out.write_all(&ifd0_at.to_le_bytes())?;
    out.write_all(&thumb)?;
    if thumb.len() % 2 == 1 {
        out.write_all(&[0])?;
    }
    out.write_all(&preview_jpeg)?;
    if preview_jpeg.len() % 2 == 1 {
        out.write_all(&[0])?;
    }
    if let Some(tiles) = &compressed_tiles {
        for t in tiles {
            out.write_all(t)?;
            if t.len() % 2 == 1 {
                out.write_all(&[0])?;
            }
        }
    } else {
        for v in linear_data {
            out.write_all(&v.to_le_bytes())?;
        }
    }
    out.write_all(&ifd0_data)?;
    if ifd0_len % 2 == 1 {
        out.write_all(&[0])?;
    }
    out.write_all(&raw_sub_data)?;
    if raw_sub_len % 2 == 1 {
        out.write_all(&[0])?;
    }
    out.write_all(&prev_sub_data)?;
    out.flush()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tiff::decoder::{Decoder, DecodingResult};
    use tiff::tags::Tag;

    #[test]
    fn dng_structure_reads_back() {
        let data: Vec<u16> = (0..(300 * 200 * 3))
            .map(|i| (i * 7 % 65536) as u16)
            .collect();
        let im = Image16::from_vec(300, 200, 3, data.clone()).unwrap();
        let dir = std::env::temp_dir().join(format!("dng-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("t.dng");
        let o = DngOptions {
            dpi: 2400,
            model: "Test Scanner",
            software: "ScannerCraft test",
            icc: None,
            is_srgb: false,
            compression: DngCompression::Uncompressed,
            film_base: None,
            scan_area: None,
        };
        save_linear_dng(&path, &im, &o).unwrap();

        let mut dec = Decoder::new(File::open(&path).unwrap()).unwrap();
        // IFD0: thumbnail, longer side 256
        assert_eq!(dec.dimensions().unwrap(), (256, 170));
        assert_eq!(
            dec.find_tag_unsigned::<u32>(Tag::NewSubfileType).unwrap(),
            Some(1)
        );
        let ver = dec
            .find_tag(Tag::Unknown(50706))
            .unwrap()
            .expect("DNGVersion");
        assert_eq!(
            format!("{ver:?}"),
            "List([Unsigned(1), Unsigned(4), Unsigned(0), Unsigned(0)])"
        );
        let sub_list = dec.get_tag_u32_vec(Tag::SubIfd).unwrap();
        assert_eq!(
            sub_list.len(),
            2,
            "expected LinearRaw + JPEG preview SubIFDs"
        );
        let raw_sub = sub_list[0];
        let prev_sub = sub_list[1];

        // Helper to read (tag -> (type, count, value_or_offset)) from a raw IFD.
        let read_ifd =
            |f: &mut File, off: u32| -> std::collections::HashMap<u16, (u16, u32, u32)> {
                use std::io::{Read, Seek, SeekFrom};
                f.seek(SeekFrom::Start(u64::from(off))).unwrap();
                let mut n = [0u8; 2];
                f.read_exact(&mut n).unwrap();
                let count = u16::from_le_bytes(n);
                let mut m = std::collections::HashMap::new();
                for _ in 0..count {
                    let mut e = [0u8; 12];
                    f.read_exact(&mut e).unwrap();
                    let tag = u16::from_le_bytes([e[0], e[1]]);
                    let ty = u16::from_le_bytes([e[2], e[3]]);
                    let cnt = u32::from_le_bytes([e[4], e[5], e[6], e[7]]);
                    let val = u32::from_le_bytes([e[8], e[9], e[10], e[11]]);
                    m.insert(tag, (ty, cnt, val));
                }
                m
            };

        let mut f = File::open(&path).unwrap();
        use std::io::{Read, Seek, SeekFrom};
        let raw_tags = read_ifd(&mut f, raw_sub);
        assert_eq!(raw_tags[&254].2, 0, "SubIFD[0] NewSubfileType = 0");
        assert_eq!(raw_tags[&256].2, 300, "SubIFD[0] full width");
        assert_eq!(raw_tags[&257].2, 200, "SubIFD[0] full height");
        assert_eq!(raw_tags[&262].2 & 0xFFFF, 34892, "SubIFD[0] LinearRaw");
        assert!(
            raw_tags.contains_key(&339),
            "SubIFD[0] SampleFormat present"
        );
        assert!(
            !raw_tags.contains_key(&274),
            "Orientation must be in IFD0 only"
        );
        assert!(
            !raw_tags.contains_key(&50734),
            "LinearResponseLimit must be in IFD0 only"
        );

        let prev_tags = read_ifd(&mut f, prev_sub);
        assert_eq!(prev_tags[&254].2, 1, "SubIFD[1] preview NewSubfileType = 1");
        assert_eq!(prev_tags[&256].2, 300, "SubIFD[1] full preview width");
        assert_eq!(prev_tags[&257].2, 200, "SubIFD[1] full preview height");
        assert_eq!(prev_tags[&259].2 & 0xFFFF, 7, "SubIFD[1] JPEG compression");
        let prev_off = prev_tags[&273].2;
        let prev_len = prev_tags[&279].2 as usize;
        f.seek(SeekFrom::Start(u64::from(prev_off))).unwrap();
        let mut jpeg_buf = vec![0u8; prev_len];
        f.read_exact(&mut jpeg_buf).unwrap();
        assert_eq!(&jpeg_buf[..2], &[0xFF, 0xD8], "SubIFD[1] valid JPEG SOI");
        assert_eq!(
            &jpeg_buf[jpeg_buf.len() - 2..],
            &[0xFF, 0xD9],
            "SubIFD[1] valid JPEG EOI"
        );

        // IFD0 thumbnail decodes cleanly and LinearRaw first strip matches input pixels.
        match dec.read_image().unwrap() {
            DecodingResult::U8(v) => assert_eq!(v.len(), 256 * 170 * 3),
            other => panic!("thumbnail type {other:?}"),
        }
        let strip_arr_off = raw_tags[&273].2;
        f.seek(SeekFrom::Start(u64::from(strip_arr_off))).unwrap();
        let mut first_off_b = [0u8; 4];
        f.read_exact(&mut first_off_b).unwrap();
        let main_at = u32::from_le_bytes(first_off_b);
        f.seek(SeekFrom::Start(u64::from(main_at))).unwrap();
        let mut px = [0u8; 6];
        f.read_exact(&mut px).unwrap();
        assert_eq!(u16::from_le_bytes([px[2], px[3]]), data[1]);
        // Must have CalibrationIlluminant1 = 21 (D65), AsShotNeutral (50728), LinearResponseLimit (50734),
        // DNGBackwardVersion = 1.1.0.0, and NOT AsShotWhiteXY (50729).
        assert!(dec.find_tag(Tag::Unknown(50778)).unwrap().is_some());
        assert!(dec.find_tag(Tag::Unknown(50728)).unwrap().is_some());
        assert!(dec.find_tag(Tag::Unknown(50734)).unwrap().is_some());
        assert!(dec.find_tag(Tag::Unknown(50729)).unwrap().is_none());
        let bver = dec.find_tag(Tag::Unknown(50707)).unwrap().unwrap();
        assert_eq!(
            format!("{bver:?}"),
            "List([Unsigned(1), Unsigned(1), Unsigned(0), Unsigned(0)])"
        );

        // Also test processed sRGB linearisation + grayscale DNG.
        let srgb_mid = Image16::from_vec(16, 16, 3, vec![32768; 16 * 16 * 3]).unwrap();
        let ps = dir.join("srgb.dng");
        save_linear_dng(
            &ps,
            &srgb_mid,
            &DngOptions {
                is_srgb: true,
                ..o.clone()
            },
        )
        .unwrap();
        let mut sdec = Decoder::new(File::open(&ps).unwrap()).unwrap();
        let sraw_sub = sdec.get_tag_u32_vec(Tag::SubIfd).unwrap()[0];
        let mut fs = File::open(&ps).unwrap();
        let sraw_tags = read_ifd(&mut fs, sraw_sub);
        fs.seek(SeekFrom::Start(u64::from(sraw_tags[&273].2)))
            .unwrap();
        let mut s_off_b = [0u8; 4];
        fs.read_exact(&mut s_off_b).unwrap();
        fs.seek(SeekFrom::Start(u64::from(u32::from_le_bytes(s_off_b))))
            .unwrap();
        let mut lin_px = [0u8; 2];
        fs.read_exact(&mut lin_px).unwrap();
        let lin_v = u16::from_le_bytes(lin_px);
        // sRGB 0.5 decodes to ~0.214 linear (~14027 in u16).
        assert!(
            (13500..=14500).contains(&lin_v),
            "linearised sRGB 0.5 was {lin_v}"
        );

        let gray = Image16::from_vec(16, 16, 1, vec![20000; 16 * 16]).unwrap();
        let pg = dir.join("gray.dng");
        save_linear_dng(&pg, &gray, &o).unwrap();
        assert!(Decoder::new(File::open(&pg).unwrap()).is_ok());

        std::fs::remove_dir_all(&dir).ok();
    }

    /// Minimal ITU-T T.81 SOF3 (16-bit, Predictor 1) decoder for round-trip verification.
    fn decode_lossless_jpeg_tile(bytes: &[u8]) -> (u16, u16, u8, Vec<u16>) {
        assert_eq!(&bytes[0..2], &[0xFF, 0xD8]);
        let mut pos = 2usize;
        let (mut tw, mut th, mut ch) = (0u16, 0u16, 0u8);
        let mut bits_cnt = [0u8; 16];
        let mut huffval = Vec::new();
        let mut ecs_start = 0usize;
        while pos + 2 <= bytes.len() {
            assert_eq!(bytes[pos], 0xFF);
            let marker = bytes[pos + 1];
            pos += 2;
            let seg_len = u16::from_be_bytes([bytes[pos], bytes[pos + 1]]) as usize;
            let seg = &bytes[pos + 2..pos + seg_len];
            pos += seg_len;
            match marker {
                0xC3 => {
                    assert_eq!(seg[0], 16);
                    th = u16::from_be_bytes([seg[1], seg[2]]);
                    tw = u16::from_be_bytes([seg[3], seg[4]]);
                    ch = seg[5];
                }
                0xC4 => {
                    bits_cnt.copy_from_slice(&seg[1..17]);
                    huffval = seg[17..].to_vec();
                }
                0xDA => {
                    ecs_start = pos;
                    break;
                }
                _ => {}
            }
        }
        // Build canonical lookup table `(code, len) -> sym`.
        let mut table = Vec::new();
        let mut code = 0u32;
        let mut idx = 0usize;
        for (l_idx, &cnt) in bits_cnt.iter().enumerate() {
            let bit_len = (l_idx + 1) as u32;
            for _ in 0..cnt {
                table.push((code, bit_len, huffval[idx]));
                code += 1;
                idx += 1;
            }
            code <<= 1;
        }
        // Unstuff bytes up to EOI.
        let mut raw = Vec::new();
        let mut i = ecs_start;
        while i < bytes.len() {
            if bytes[i] == 0xFF {
                if i + 1 < bytes.len() && bytes[i + 1] == 0x00 {
                    raw.push(0xFF);
                    i += 2;
                    continue;
                }
                break;
            }
            raw.push(bytes[i]);
            i += 1;
        }
        let mut bit_pos = 0usize;
        let mut next_bit = || -> u32 {
            let b = (raw[bit_pos >> 3] >> (7 - (bit_pos & 7))) & 1;
            bit_pos += 1;
            u32::from(b)
        };
        let tw_u = usize::from(tw);
        let th_u = usize::from(th);
        let ch_u = usize::from(ch);
        let mut out = vec![0u16; tw_u * th_u * ch_u];
        for y in 0..th_u {
            for x in 0..tw_u {
                let base = (y * tw_u + x) * ch_u;
                for c in 0..ch_u {
                    let mut cur = 0u32;
                    let mut clen = 0u32;
                    let sym = loop {
                        cur = (cur << 1) | next_bit();
                        clen += 1;
                        if let Some(&(_, _, s)) =
                            table.iter().find(|&&(tc, tl, _)| tl == clen && tc == cur)
                        {
                            break s;
                        }
                    };
                    let diff: i16 = match sym {
                        0 => 0,
                        16 => i16::MIN,
                        k => {
                            let mut v = 0u32;
                            for _ in 0..k {
                                v = (v << 1) | next_bit();
                            }
                            let half = 1u32 << (k - 1);
                            if v >= half {
                                v as i16
                            } else {
                                (v as i32 - ((1i32 << k) - 1)) as i16
                            }
                        }
                    };
                    let pred = if x > 0 {
                        out[base - ch_u + c]
                    } else if y > 0 {
                        out[base - tw_u * ch_u + c]
                    } else {
                        0x8000
                    };
                    out[base + c] = pred.wrapping_add(diff as u16);
                }
            }
        }
        (tw, th, ch, out)
    }

    #[test]
    fn lossless_jpeg_dng_round_trips_bit_exact_and_shrinks_file() {
        let (w, h) = (300u32, 200u32);
        let mut data = Vec::with_capacity((w * h * 3) as usize);
        for y in 0..h {
            for x in 0..w {
                // Smooth gradient + edge values (0, 65535, 32768) to exercise all diff categories.
                let r = if x == 0 && y == 0 {
                    0
                } else if x == 1 && y == 0 {
                    32768
                } else if x == 2 && y == 0 {
                    65535
                } else {
                    ((x * 120 + y * 90) % 65536) as u16
                };
                let g = ((x * 80 + y * 140 + 5000) % 65536) as u16;
                let b = ((x * 50 + y * 60 + 10000) % 65536) as u16;
                data.extend_from_slice(&[r, g, b]);
            }
        }
        let im = Image16::from_vec(w, h, 3, data.clone()).unwrap();
        let dir = std::env::temp_dir().join(format!("dng-ljpeg-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p_raw = dir.join("uncomp.dng");
        let p_cmp = dir.join("ljpeg.dng");
        let base_opts = DngOptions {
            dpi: 2400,
            model: "Epson GT-X980",
            software: "ScannerCraft test",
            icc: None,
            is_srgb: false,
            film_base: None,
            scan_area: None,
            compression: DngCompression::Uncompressed,
        };
        save_linear_dng(&p_raw, &im, &base_opts).unwrap();
        save_linear_dng(
            &p_cmp,
            &im,
            &DngOptions {
                compression: DngCompression::LosslessJpeg,
                ..base_opts
            },
        )
        .unwrap();

        let sz_raw = std::fs::metadata(&p_raw).unwrap().len();
        let sz_cmp = std::fs::metadata(&p_cmp).unwrap().len();
        assert!(
            sz_cmp < sz_raw,
            "compressed DNG ({sz_cmp}) should be smaller than uncompressed ({sz_raw})"
        );

        // Verify SOF3 tile bit-exact decoding on tile (0, 0) covering pixels (0..256, 0..200).
        let bytes = std::fs::read(&p_cmp).unwrap();
        let mut dec = Decoder::new(File::open(&p_cmp).unwrap()).unwrap();
        let raw_sub = dec.get_tag_u32_vec(Tag::SubIfd).unwrap()[0];
        let mut f = File::open(&p_cmp).unwrap();
        use std::io::{Read, Seek, SeekFrom};
        let mut n_b = [0u8; 2];
        f.seek(SeekFrom::Start(u64::from(raw_sub))).unwrap();
        f.read_exact(&mut n_b).unwrap();
        let n = u16::from_le_bytes(n_b) as usize;
        let mut tags = std::collections::HashMap::new();
        for _ in 0..n {
            let mut b = [0u8; 12];
            f.read_exact(&mut b).unwrap();
            tags.insert(
                u16::from_le_bytes([b[0], b[1]]),
                (
                    u32::from_le_bytes([b[4], b[5], b[6], b[7]]),
                    u32::from_le_bytes([b[8], b[9], b[10], b[11]]),
                ),
            );
        }
        assert_eq!(tags[&259].1 & 0xFFFF, 7, "Compression = 7 (Lossless JPEG)");
        assert_eq!(tags[&322].1, 256, "TileWidth = 256");
        assert_eq!(tags[&323].1, 256, "TileLength = 256");
        let off_arr = tags[&324].1 as usize;
        let cnt_arr = tags[&325].1 as usize;
        let t0_off = u32::from_le_bytes(bytes[off_arr..off_arr + 4].try_into().unwrap()) as usize;
        let t0_cnt = u32::from_le_bytes(bytes[cnt_arr..cnt_arr + 4].try_into().unwrap()) as usize;
        let (tw, th, ch, decoded) = decode_lossless_jpeg_tile(&bytes[t0_off..t0_off + t0_cnt]);
        assert_eq!((tw, th, ch), (256, 256, 3));
        for y in 0..h as usize {
            for x in 0..256usize {
                let s = (y * w as usize + x) * 3;
                let d = (y * 256 + x) * 3;
                assert_eq!(&decoded[d..d + 3], &data[s..s + 3], "mismatch at ({x},{y})");
            }
        }
        std::fs::remove_dir_all(&dir).ok();
    }
}
