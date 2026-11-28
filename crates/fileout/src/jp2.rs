//! JPEG 2000 output (`.jp2`), file output spec §5a.
//!
//! The option model (spec §5a table): lossless, or lossy
//! by quality, by compression ratio, or by target file size, with the ranges and
//! defaults given there. Encoding uses the `openjp2` crate (a Rust port of OpenJPEG) through its safe
//! API.
//!
//! - **Lossless:** reversible 5/3 wavelet [I: spec §5a, "reversible 5/3 when true"].
//! - **Lossy:** irreversible 9/7 wavelet.
//!   - By ratio `n`: one quality layer at rate `n:1`.
//!   - By size: the ratio that gives the target size, `raw bytes / target bytes`.
//!   - By quality `q` (5–100): a PSNR target of `20 + 0.3·q` dB, so 100 → 50 dB.
//!     [I: this quality-to-codec mapping is our own.]
//! - 8-bit output uses the 24-bit reduction `trunc(v·255/65535)` (§1.1).
//! - RGB data uses the codec's color transform (RCT/ICT), as OpenJPEG's own tools do.
//! - An ICC profile, if given, is embedded in the JP2 color box.

use std::path::Path;

use imgproc::Image16;

use crate::{Error, OutputDepth};

/// How a JPEG 2000 file is compressed (spec §5a: `JPEG2000IsLossless`,
/// `JPEG2000LossyOption` and the three lossy values).
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub enum J2kMode {
    /// Reversible wavelet; decodes to exactly the written samples.
    #[default]
    Lossless,
    /// `JPEG2000LossyQuality`, 5–100 (default 100).
    Quality(u8),
    /// `JPEG2000LossyRatio`: compress to 1:n, n in 1–1000 (default 10).
    Ratio(u32),
    /// `JPEG2000LossySize`: target file size in KB, 50–100 000 (default 3000) [I: KB].
    SizeKb(u32),
}

/// The spec's ranges and defaults (§5a).
pub const QUALITY_RANGE: (u8, u8) = (5, 100);
pub const QUALITY_DEFAULT: u8 = 100;
pub const RATIO_RANGE: (u32, u32) = (1, 1000);
pub const RATIO_DEFAULT: u32 = 10;
pub const SIZE_KB_RANGE: (u32, u32) = (50, 100_000);
pub const SIZE_KB_DEFAULT: u32 = 3000;

/// Tile size: lets large scans encode in parallel and bounds the working memory.
const TILE: u32 = 1024;

/// Encode `image` (1- or 3-channel) as a JP2 file in memory.
pub fn encode_jp2(
    image: &Image16,
    depth: OutputDepth,
    mode: J2kMode,
    icc: Option<&[u8]>,
) -> Result<Vec<u8>, Error> {
    let (w, h) = (image.width(), image.height());
    let ch = image.channels();
    if w == 0 || h == 0 {
        return Err(Error::Unsupported("empty image"));
    }
    let dynimg = match (ch, depth) {
        (3, OutputDepth::Bits16) => image::DynamicImage::ImageRgb16(
            image::ImageBuffer::from_raw(w, h, image.data().to_vec()).ok_or(Error::Shape)?,
        ),
        (1, OutputDepth::Bits16) => image::DynamicImage::ImageLuma16(
            image::ImageBuffer::from_raw(w, h, image.data().to_vec()).ok_or(Error::Shape)?,
        ),
        (3, OutputDepth::Bits8) => image::DynamicImage::ImageRgb8(
            image::ImageBuffer::from_raw(w, h, image.to_8bit()).ok_or(Error::Shape)?,
        ),
        (1, OutputDepth::Bits8) => image::DynamicImage::ImageLuma8(
            image::ImageBuffer::from_raw(w, h, image.to_8bit()).ok_or(Error::Shape)?,
        ),
        _ => return Err(Error::Unsupported("JPEG 2000 needs 1- or 3-channel data")),
    };
    let mut core = openjp2::Image::from_dynamic_image(&dynimg).into_core_image();
    if let Some(icc) = icc {
        core.icc_profile_buf = icc.to_vec();
    }
    let img = openjp2::Image::from_core_image(core);

    // Resolution levels: OpenJPEG's default 6, fewer for small images (each level halves
    // the size; the smallest must stay at least 1 px).
    let min_side = w.min(h).min(TILE);
    let levels = (32 - min_side.leading_zeros()).clamp(1, 6);
    let mut p = openjp2::EncodeParameters::new()
        .num_resolutions(levels)
        .tile_size(TILE, TILE);
    let bytes_per_sample = match depth {
        OutputDepth::Bits16 => 2u64,
        OutputDepth::Bits8 => 1,
    };
    let raw_bytes = u64::from(w) * u64::from(h) * u64::from(ch) * bytes_per_sample;
    p = match mode {
        J2kMode::Lossless => p.irreversible(false),
        J2kMode::Ratio(n) => p
            .irreversible(true)
            .layer_rate(n.clamp(RATIO_RANGE.0, RATIO_RANGE.1) as f32),
        J2kMode::SizeKb(kb) => {
            let target = u64::from(kb.clamp(SIZE_KB_RANGE.0, SIZE_KB_RANGE.1)) * 1024;
            // a target above the raw size means no rate limit (ratio 1)
            let ratio = (raw_bytes as f64 / target as f64).max(1.0);
            p.irreversible(true).layer_rate(ratio as f32)
        }
        J2kMode::Quality(q) => {
            let q = f32::from(q.clamp(QUALITY_RANGE.0, QUALITY_RANGE.1));
            let mut p = p.irreversible(true);
            let ll = p.low_level();
            ll.cp_fixed_quality = 1;
            ll.tcp_numlayers = 1;
            ll.tcp_distoratio[0] = 20.0 + 0.3 * q;
            p
        }
    };
    if ch == 3 {
        p.low_level().tcp_mct = 1;
    }
    img.encode_jp2(p)
        .map_err(|e| Error::Encode(format!("JPEG 2000: {e}")))
}

/// Write `image` as a `.jp2` file; see [`encode_jp2`].
pub fn save_jp2(
    path: &Path,
    image: &Image16,
    depth: OutputDepth,
    mode: J2kMode,
    icc: Option<&[u8]>,
) -> Result<(), Error> {
    std::fs::write(path, encode_jp2(image, depth, mode, icc)?)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(w: u32, h: u32, ch: u8) -> Image16 {
        let data = (0..w * h * u32::from(ch))
            .map(|i| (i.wrapping_mul(2654435761) >> 16) as u16 / 3 + (i % 97) as u16 * 300)
            .collect();
        Image16::from_vec(w, h, ch, data).unwrap()
    }

    fn decode(bytes: &[u8]) -> openjp2::Image {
        openjp2::Image::from_bytes(bytes).unwrap()
    }

    fn plane(img: &openjp2::Image, c: usize) -> Vec<u16> {
        img.components()[c]
            .data()
            .expect("decoded component data")
            .iter()
            .map(|&v| v as u16)
            .collect()
    }

    #[test]
    fn lossless_16bit_rgb_round_trips_exactly() {
        let im = sample(70, 45, 3);
        let bytes = encode_jp2(&im, OutputDepth::Bits16, J2kMode::Lossless, None).unwrap();
        assert_eq!(&bytes[4..8], b"jP  ", "JP2 signature box");
        let d = decode(&bytes);
        assert_eq!((d.width(), d.height(), d.num_components()), (70, 45, 3));
        for c in 0..3 {
            let want: Vec<u16> = im.data().iter().skip(c).step_by(3).copied().collect();
            assert_eq!(plane(&d, c), want, "channel {c}");
        }
    }

    #[test]
    fn lossless_8bit_grey_uses_the_truncating_reduction() {
        let im = sample(40, 33, 1);
        let bytes = encode_jp2(&im, OutputDepth::Bits8, J2kMode::Lossless, None).unwrap();
        let d = decode(&bytes);
        let got: Vec<u8> = plane(&d, 0).iter().map(|&v| v as u8).collect();
        assert_eq!(got, im.to_8bit());
    }

    #[test]
    fn lossy_ratio_shrinks_the_file() {
        let im = sample(256, 256, 3);
        let lossless = encode_jp2(&im, OutputDepth::Bits16, J2kMode::Lossless, None).unwrap();
        let lossy = encode_jp2(&im, OutputDepth::Bits16, J2kMode::Ratio(40), None).unwrap();
        assert!(
            lossy.len() * 3 < lossless.len(),
            "{} vs {}",
            lossy.len(),
            lossless.len()
        );
        // about 1:40 of the raw size
        let raw = 256 * 256 * 3 * 2;
        assert!(lossy.len() < raw / 20);
    }

    #[test]
    fn quality_and_size_modes_encode_and_tiny_images_work() {
        let im = sample(3, 2, 3);
        for m in [J2kMode::Quality(50), J2kMode::SizeKb(50), J2kMode::Lossless] {
            let d = decode(&encode_jp2(&im, OutputDepth::Bits16, m, None).unwrap());
            assert_eq!((d.width(), d.height()), (3, 2));
        }
    }

    #[test]
    fn icc_profile_is_embedded() {
        let im = sample(16, 16, 3);
        let icc = vec![7u8; 200];
        let bytes = encode_jp2(&im, OutputDepth::Bits16, J2kMode::Lossless, Some(&icc)).unwrap();
        assert!(decode(&bytes).has_icc_profile());
    }

    #[test]
    fn quality_mode_is_monotonic_in_size() {
        let im = sample(128, 128, 3);
        let q30 = encode_jp2(&im, OutputDepth::Bits16, J2kMode::Quality(30), None).unwrap();
        let q70 = encode_jp2(&im, OutputDepth::Bits16, J2kMode::Quality(70), None).unwrap();
        let q100 = encode_jp2(&im, OutputDepth::Bits16, J2kMode::Quality(100), None).unwrap();
        assert!(
            q30.len() < q70.len() && q70.len() < q100.len(),
            "sizes should grow with quality: {} < {} < {}",
            q30.len(),
            q70.len(),
            q100.len()
        );
    }
}
