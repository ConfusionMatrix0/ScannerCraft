//! Additional image output formats: PNG, JPEG, and Adobe Photoshop PSD.

use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::Path;

use imgproc::Image16;

use crate::{Error, OutputDepth};

/// Save `image` (1- or 3-channel) as 8-bit or 16-bit PNG with physical DPI (`pHYs`)
/// and optional embedded ICC profile (`iCCP`).
pub fn save_png(
    path: &Path,
    image: &Image16,
    depth: OutputDepth,
    dpi: u32,
    icc: Option<&[u8]>,
) -> Result<(), Error> {
    let ch = image.channels();
    if ch != 1 && ch != 3 {
        return Err(Error::Unsupported("PNG requires 1- or 3-channel image"));
    }
    let file = File::create(path)?;
    let w = BufWriter::new(file);
    let mut info = png::Info::with_size(image.width(), image.height());
    info.color_type = if ch == 3 {
        png::ColorType::Rgb
    } else {
        png::ColorType::Grayscale
    };
    info.bit_depth = match depth {
        OutputDepth::Bits8 => png::BitDepth::Eight,
        OutputDepth::Bits16 => png::BitDepth::Sixteen,
    };
    let ppm = (f64::from(dpi) / 0.0254).round().max(1.0) as u32;
    info.pixel_dims = Some(png::PixelDimensions {
        xppu: ppm,
        yppu: ppm,
        unit: png::Unit::Meter,
    });
    if let Some(profile) = icc {
        info.icc_profile = Some(std::borrow::Cow::Borrowed(profile));
    }
    let enc =
        png::Encoder::with_info(w, info).map_err(|e| Error::Encode(format!("PNG init: {e}")))?;
    let mut writer = enc
        .write_header()
        .map_err(|e| Error::Encode(format!("PNG header: {e}")))?;
    match depth {
        OutputDepth::Bits8 => {
            // the 24-bit reduction, trunc(v·255/65535) (file output spec §1.1)
            let bytes: Vec<u8> = image.to_8bit();
            writer
                .write_image_data(&bytes)
                .map_err(|e| Error::Encode(format!("PNG data: {e}")))?;
        }
        OutputDepth::Bits16 => {
            // PNG 16-bit samples are big-endian.
            let mut bytes = Vec::with_capacity(image.data().len() * 2);
            for &v in image.data() {
                bytes.extend_from_slice(&v.to_be_bytes());
            }
            writer
                .write_image_data(&bytes)
                .map_err(|e| Error::Encode(format!("PNG data: {e}")))?;
        }
    }
    writer
        .finish()
        .map_err(|e| Error::Encode(format!("PNG finish: {e}")))?;
    Ok(())
}

/// Save PNG with optional embedded XMP metadata (`iTXt` chunk).
pub fn save_png_with_meta(
    path: &Path,
    image: &Image16,
    depth: OutputDepth,
    dpi: u32,
    icc: Option<&[u8]>,
    metadata: Option<&crate::meta::Metadata>,
) -> Result<(), Error> {
    save_png(path, image, depth, dpi, icc)?;
    if let Some(m) = metadata
        && !m.is_empty()
    {
        let bytes = std::fs::read(path)?;
        let with_xmp = crate::meta::inject_png_xmp(bytes, &m.xmp_packet());
        std::fs::write(path, with_xmp)?;
    }
    Ok(())
}

/// Save `image` (1- or 3-channel) as 8-bit baseline JPEG with DPI and optional ICC profile.
pub fn save_jpeg(
    path: &Path,
    image: &Image16,
    quality: u8,
    dpi: u32,
    icc: Option<&[u8]>,
) -> Result<(), Error> {
    let ch = image.channels();
    if ch != 1 && ch != 3 {
        return Err(Error::Unsupported("JPEG requires 1- or 3-channel image"));
    }
    let w = u16::try_from(image.width())
        .map_err(|_| Error::Unsupported("image width exceeds JPEG 65535 limit"))?;
    let h = u16::try_from(image.height())
        .map_err(|_| Error::Unsupported("image height exceeds JPEG 65535 limit"))?;
    write_jpeg(File::create(path)?, image, quality, dpi, icc, (w, h))
}

fn write_jpeg(
    writer: impl Write,
    image: &Image16,
    quality: u8,
    dpi: u32,
    icc: Option<&[u8]>,
    (w, h): (u16, u16),
) -> Result<(), Error> {
    let mut out = BufWriter::new(writer);
    let mut enc = jpeg_encoder::Encoder::new(&mut out, quality.clamp(1, 100));
    let dpi16 = dpi.min(u32::from(u16::MAX)) as u16;
    enc.set_density(jpeg_encoder::Density::Inch { x: dpi16, y: dpi16 });
    if let Some(profile) = icc {
        enc.add_icc_profile(profile)
            .map_err(|_| Error::Unsupported("failed to embed ICC profile in JPEG"))?;
    }
    let bytes: Vec<u8> = image.data().iter().map(|&v| to8_round(v)).collect();
    let color = if image.channels() == 3 {
        jpeg_encoder::ColorType::Rgb
    } else {
        jpeg_encoder::ColorType::Luma
    };
    enc.encode(&bytes, w, h, color)
        .map_err(|_| Error::Unsupported("failed to encode JPEG"))?;
    // File output spec §5h: BufWriter drops final write errors unless flushed.
    out.flush()?;
    Ok(())
}

/// Save JPEG with optional embedded XMP metadata (`APP1` segment).
pub fn save_jpeg_with_meta(
    path: &Path,
    image: &Image16,
    quality: u8,
    dpi: u32,
    icc: Option<&[u8]>,
    metadata: Option<&crate::meta::Metadata>,
) -> Result<(), Error> {
    save_jpeg(path, image, quality, dpi, icc)?;
    if let Some(m) = metadata
        && !m.is_empty()
    {
        let bytes = std::fs::read(path)?;
        let with_xmp = crate::meta::inject_jpeg_xmp(bytes, &m.xmp_packet());
        std::fs::write(path, with_xmp)?;
    }
    Ok(())
}

/// Save `image` (1- or 3-channel) as an uncompressed Adobe Photoshop PSD (8-bit or 16-bit),
/// embedding resolution (`0x03ED`) and optional ICC profile (`0x040F`).
pub fn save_psd(
    path: &Path,
    image: &Image16,
    depth: OutputDepth,
    dpi: u32,
    icc: Option<&[u8]>,
) -> Result<(), Error> {
    let ch = image.channels();
    if ch != 1 && ch != 3 {
        return Err(Error::Unsupported("PSD requires 1- or 3-channel image"));
    }
    let (w, h) = (image.width(), image.height());
    let bits: u16 = match depth {
        OutputDepth::Bits8 => 8,
        OutputDepth::Bits16 => 16,
    };
    let color_mode: u16 = if ch == 3 { 3 } else { 1 }; // 3 = RGB, 1 = Grayscale

    // Build Image Resources section: ResolutionInfo (0x03ED) + optional ICC (0x040F).
    let mut res_block = Vec::new();
    // 0x03ED ResolutionInfo (16 bytes): hRes fixed 16.16, hResUnit=1 (ppi), widthUnit=1 (in),
    // vRes fixed 16.16, vResUnit=1 (ppi), heightUnit=1 (in).
    let res_fixed = dpi << 16;
    let mut res_info = Vec::with_capacity(16);
    res_info.extend_from_slice(&res_fixed.to_be_bytes());
    res_info.extend_from_slice(&1u16.to_be_bytes());
    res_info.extend_from_slice(&1u16.to_be_bytes());
    res_info.extend_from_slice(&res_fixed.to_be_bytes());
    res_info.extend_from_slice(&1u16.to_be_bytes());
    res_info.extend_from_slice(&1u16.to_be_bytes());
    push_psd_resource(&mut res_block, 0x03ED, &res_info);
    if let Some(profile) = icc {
        push_psd_resource(&mut res_block, 0x040F, profile);
    }

    let mut out = BufWriter::new(File::create(path)?);
    // 1. File Header (26 bytes)
    out.write_all(b"8BPS")?;
    out.write_all(&1u16.to_be_bytes())?; // version 1
    out.write_all(&[0u8; 6])?; // reserved
    out.write_all(&u16::from(ch).to_be_bytes())?;
    out.write_all(&h.to_be_bytes())?;
    out.write_all(&w.to_be_bytes())?;
    out.write_all(&bits.to_be_bytes())?;
    out.write_all(&color_mode.to_be_bytes())?;
    // 2. Color Mode Data Section (empty)
    out.write_all(&0u32.to_be_bytes())?;
    // 3. Image Resources Section
    out.write_all(&(res_block.len() as u32).to_be_bytes())?;
    out.write_all(&res_block)?;
    // 4. Layer and Mask Information Section (empty)
    out.write_all(&0u32.to_be_bytes())?;
    // 5. Image Data Section: compression = 0 (Raw), planar channel order (all R, all G, all B)
    out.write_all(&0u16.to_be_bytes())?;
    let data = image.data();
    let ch_u = ch as usize;
    for c in 0..ch_u {
        match depth {
            OutputDepth::Bits8 => {
                let mut plane = Vec::with_capacity((w * h) as usize);
                for px in data.chunks_exact(ch_u) {
                    // 24-bit reduction of file output spec §1.1
                    plane.push(imgproc::narrow_trunc(px[c]));
                }
                out.write_all(&plane)?;
            }
            OutputDepth::Bits16 => {
                let mut plane = Vec::with_capacity((w * h) as usize * 2);
                for px in data.chunks_exact(ch_u) {
                    plane.extend_from_slice(&px[c].to_be_bytes());
                }
                out.write_all(&plane)?;
            }
        }
    }
    out.flush()?;
    Ok(())
}

fn push_psd_resource(dst: &mut Vec<u8>, id: u16, data: &[u8]) {
    dst.extend_from_slice(b"8BIM");
    dst.extend_from_slice(&id.to_be_bytes());
    dst.extend_from_slice(&[0u8, 0u8]); // empty Pascal string padded to even length
    dst.extend_from_slice(&(data.len() as u32).to_be_bytes());
    dst.extend_from_slice(data);
    if data.len() % 2 == 1 {
        dst.push(0);
    }
}

/// 16 → 8 bit with rounding for JPEG: `round(v · 255 / 65535)` in integers (file output
/// spec §5a [I]). 65535 is odd, so no value lies exactly half-way.
fn to8_round(v: u16) -> u8 {
    ((u32::from(v) * 255 + 32_767) / 65_535) as u8
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn jpeg_reduction_rounds() {
        assert_eq!(to8_round(0), 0);
        assert_eq!(to8_round(65_535), 255);
        // each 8-bit level k sits at 257·k; the boundary half-way to the next is 257·k + 128.5
        for k in 0..255u16 {
            assert_eq!(to8_round(257 * k + 128), k as u8);
            assert_eq!(to8_round(257 * k + 129), k as u8 + 1);
        }
        // truncation would give 127 here
        assert_eq!(to8_round(32_767), 127);
        assert_eq!(to8_round(32_768), 128);
    }
    use std::io::BufReader;

    fn sample_rgb() -> Image16 {
        let (w, h) = (32u32, 24u32);
        let mut data = Vec::with_capacity((w * h * 3) as usize);
        for y in 0..h {
            for x in 0..w {
                data.push((x * 2048) as u16);
                data.push((y * 2560) as u16);
                data.push(((x + y) * 1024) as u16);
            }
        }
        Image16::from_vec(w, h, 3, data).unwrap()
    }

    #[test]
    fn jpeg_propagates_final_flush_error() {
        struct FlushFailure;
        impl Write for FlushFailure {
            fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
                Ok(bytes.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Err(std::io::Error::other("final flush failed"))
            }
        }
        let err = write_jpeg(FlushFailure, &sample_rgb(), 90, 300, None, (32, 24)).unwrap_err();
        assert!(err.to_string().contains("final flush failed"));
    }

    fn sample_gray() -> Image16 {
        let (w, h) = (32u32, 24u32);
        let data: Vec<u16> = (0..(w * h)).map(|i| (i * 80) as u16).collect();
        Image16::from_vec(w, h, 1, data).unwrap()
    }

    #[test]
    fn png_round_trips_16bit_and_8bit_with_dpi_and_icc() {
        let dir = std::env::temp_dir().join(format!("fileout-png-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let fake_icc = b"FAKE_ICC_PROFILE_BYTES_1234";

        // 16-bit RGB + ICC + 2400 DPI
        let rgb = sample_rgb();
        let p16 = dir.join("rgb16.png");
        save_png(&p16, &rgb, OutputDepth::Bits16, 2400, Some(fake_icc)).unwrap();
        let dec = png::Decoder::new(BufReader::new(File::open(&p16).unwrap()));
        let mut reader = dec.read_info().unwrap();
        let info = reader.info();
        assert_eq!((info.width, info.height), (32, 24));
        assert_eq!(info.color_type, png::ColorType::Rgb);
        assert_eq!(info.bit_depth, png::BitDepth::Sixteen);
        assert_eq!(info.icc_profile.as_deref(), Some(&fake_icc[..]));
        let dims = info.pixel_dims.expect("pHYs present");
        assert_eq!(dims.unit, png::Unit::Meter);
        assert!((dims.xppu as f64 * 0.0254 - 2400.0).abs() < 1.0);
        let mut buf = vec![0u8; reader.output_buffer_size().unwrap()];
        let out = reader.next_frame(&mut buf).unwrap();
        let got: Vec<u16> = buf[..out.buffer_size()]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|&b| u16::from_be_bytes(b))
            .collect();
        assert_eq!(got, rgb.data());

        // 8-bit grayscale
        let gray = sample_gray();
        let p8 = dir.join("gray8.png");
        save_png(&p8, &gray, OutputDepth::Bits8, 600, None).unwrap();
        let dec = png::Decoder::new(BufReader::new(File::open(&p8).unwrap()));
        let mut reader = dec.read_info().unwrap();
        assert_eq!(reader.info().color_type, png::ColorType::Grayscale);
        assert_eq!(reader.info().bit_depth, png::BitDepth::Eight);
        let mut buf = vec![0u8; reader.output_buffer_size().unwrap()];
        let out = reader.next_frame(&mut buf).unwrap();
        let want8: Vec<u8> = gray.to_8bit();
        assert_eq!(&buf[..out.buffer_size()], &want8[..]);

        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn jpeg_writes_valid_jfif_with_icc_and_luma() {
        let dir = std::env::temp_dir().join(format!("fileout-jpg-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let fake_icc = b"FAKE_ICC_PROFILE_BYTES_5678";

        let rgb = sample_rgb();
        let p = dir.join("rgb.jpg");
        save_jpeg(&p, &rgb, 95, 1200, Some(fake_icc)).unwrap();
        let bytes = std::fs::read(&p).unwrap();
        assert_eq!(&bytes[..2], &[0xFF, 0xD8], "JPEG SOI");
        assert_eq!(&bytes[bytes.len() - 2..], &[0xFF, 0xD9], "JPEG EOI");
        assert!(
            bytes.windows(12).any(|w| w == b"ICC_PROFILE\0"),
            "APP2 ICC marker present"
        );

        let gray = sample_gray();
        let pg = dir.join("gray.jpg");
        save_jpeg(&pg, &gray, 90, 600, None).unwrap();
        let gbytes = std::fs::read(&pg).unwrap();
        assert_eq!(&gbytes[..2], &[0xFF, 0xD8]);
        assert_eq!(&gbytes[gbytes.len() - 2..], &[0xFF, 0xD9]);

        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn psd_round_trips_header_resources_and_planar_pixels() {
        let dir = std::env::temp_dir().join(format!("fileout-psd-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let fake_icc = b"FAKE_ICC_PROFILE_PSD";
        let rgb = sample_rgb();
        let p = dir.join("rgb16.psd");
        save_psd(&p, &rgb, OutputDepth::Bits16, 2400, Some(fake_icc)).unwrap();
        let b = std::fs::read(&p).unwrap();

        // File header (26 bytes)
        assert_eq!(&b[0..4], b"8BPS");
        assert_eq!(u16::from_be_bytes([b[4], b[5]]), 1);
        assert_eq!(u16::from_be_bytes([b[12], b[13]]), 3); // channels
        assert_eq!(u32::from_be_bytes([b[14], b[15], b[16], b[17]]), 24); // height
        assert_eq!(u32::from_be_bytes([b[18], b[19], b[20], b[21]]), 32); // width
        assert_eq!(u16::from_be_bytes([b[22], b[23]]), 16); // depth
        assert_eq!(u16::from_be_bytes([b[24], b[25]]), 3); // RGB mode

        // Walk sections to Image Data
        let mut off = 26usize;
        let color_len = u32::from_be_bytes(b[off..off + 4].try_into().unwrap()) as usize;
        off += 4 + color_len;
        let res_len = u32::from_be_bytes(b[off..off + 4].try_into().unwrap()) as usize;
        let res = &b[off + 4..off + 4 + res_len];
        assert!(res.windows(fake_icc.len()).any(|w| w == fake_icc));
        off += 4 + res_len;
        let layer_len = u32::from_be_bytes(b[off..off + 4].try_into().unwrap()) as usize;
        off += 4 + layer_len;

        // Compression = 0 (Raw), then R plane, G plane, B plane (big-endian u16)
        assert_eq!(u16::from_be_bytes([b[off], b[off + 1]]), 0);
        off += 2;
        let npix = 32 * 24;
        let planes = &b[off..];
        assert_eq!(planes.len(), npix * 3 * 2);
        for i in 0..npix {
            for c in 0..3 {
                let po = (c * npix + i) * 2;
                let got = u16::from_be_bytes([planes[po], planes[po + 1]]);
                assert_eq!(got, rgb.data()[i * 3 + c]);
            }
        }
        std::fs::remove_dir_all(&dir).ok();
    }
}
