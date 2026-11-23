//! Scan-pass orchestration.
//!
//! For now: turning the raw data blocks of one pass into an [`Image16`] (protocol spec
//! §2.1). Pass sequencing (normal / infrared / multi-exposure) and the filter chain come
//! later; the filter order is still an open question in the specs.

pub mod chain;

use imgproc::{Image16, widen_shift};
use log::warn;
use scan_proto::{BlockFlow, ColorMode, ScanSettings};

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("received {got} bytes, expected {width}×{height}×{planes} samples of 1 or 2 bytes")]
    SizeMismatch {
        got: usize,
        width: u32,
        height: u32,
        planes: u32,
    },
}

/// How colour samples are ordered in the data stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Layout {
    /// One sample per pixel.
    Mono,
    /// `R G B R G B …` within each row. [HW] GT-X980 reflective colour (`0x13`).
    PixelInterleaved,
    /// Each row is a full red line, then a green line, then a blue line.
    /// [HW] GT-X980 film colour (`0x12`), 8- and 16-bit.
    LineSequential,
    /// Infrared pass: line-sequential like film colour, but the three lines of a row are
    /// near-identical infrared readings ([HW] mean difference under 1 %). Reduced to one
    /// channel by averaging, rounded to nearest [I].
    InfraredLines,
}

impl Layout {
    pub fn for_settings(settings: &ScanSettings) -> Self {
        if settings.is_infrared() {
            return Layout::InfraredLines;
        }
        match settings.color {
            ColorMode::Mono => Layout::Mono,
            ColorMode::Color => Layout::LineSequential,
            ColorMode::ColorReflective => Layout::PixelInterleaved,
        }
    }
}

/// Collects the payloads of one pass, then unpacks them.
///
/// Block boundaries do not have to fall on row boundaries ([HW] film blocks hold 32
/// colour lines, i.e. 10⅔ rows), so payloads are concatenated before unpacking.
#[derive(Debug)]
pub struct RawPass {
    width: u32,
    height: u32,
    planes: u32,
    layout: Layout,
    bytes: Vec<u8>,
    /// Bytes the whole pass will deliver.
    expected: usize,
}

impl RawPass {
    pub fn new(settings: &ScanSettings) -> Self {
        let planes = settings.color.planes();
        let cap = settings.width as usize
            * settings.height as usize
            * planes as usize
            * settings.bytes_per_sample() as usize;
        Self {
            width: settings.width,
            height: settings.height,
            planes,
            layout: Layout::for_settings(settings),
            bytes: Vec::with_capacity(cap),
            expected: cap,
        }
    }

    /// Fraction of the pass received so far (0..1).
    pub fn fraction(&self) -> f32 {
        if self.expected == 0 {
            0.0
        } else {
            (self.bytes.len() as f32 / self.expected as f32).min(1.0)
        }
    }

    /// The image as received so far, with the rows still to come left black. Used to show
    /// a scan filling in while it runs (frames/prescan spec §2.5).
    pub fn snapshot(&self) -> Result<Image16, Error> {
        let mut bytes = self.bytes.clone();
        bytes.resize(self.expected, 0);
        RawPass {
            width: self.width,
            height: self.height,
            planes: self.planes,
            layout: self.layout,
            bytes,
            expected: self.expected,
        }
        .into_image()
    }

    /// A sink for [`scan_proto::Session::read_blocks`].
    pub fn push(&mut self, _index: u32, payload: &[u8]) -> BlockFlow {
        self.bytes.extend_from_slice(payload);
        BlockFlow::Continue
    }

    pub fn received(&self) -> usize {
        self.bytes.len()
    }

    /// The bytes exactly as received, for diagnostics.
    pub fn raw_bytes(&self) -> &[u8] {
        &self.bytes
    }

    /// Unpack into a pixel-interleaved 16-bit image.
    ///
    /// Sample width follows the amount of data received:
    /// - 1 byte per sample: widened by `<< 8` (protocol spec §2.1);
    /// - 2 bytes per sample: little-endian. [HW] verified on the GT-X980 (the high byte
    ///   of a 16-bit scan matched an 8-bit scan of the same area exactly).
    pub fn into_image(self) -> Result<Image16, Error> {
        let samples = self.width as usize * self.height as usize * self.planes as usize;
        let err = || Error::SizeMismatch {
            got: self.bytes.len(),
            width: self.width,
            height: self.height,
            planes: self.planes,
        };
        let stream: Vec<u16> = if self.bytes.len() == samples {
            self.bytes.iter().map(|&b| widen_shift(b)).collect()
        } else if self.bytes.len() == samples * 2 {
            let (pairs, _) = self.bytes.as_chunks::<2>();
            pairs.iter().map(|&c| u16::from_le_bytes(c)).collect()
        } else {
            warn!(
                "raw pass size {} does not match {samples} samples",
                self.bytes.len()
            );
            return Err(err());
        };
        let (data, channels) = match self.layout {
            Layout::Mono | Layout::PixelInterleaved => (stream, self.planes as u8),
            Layout::LineSequential => (line_to_pixel(&stream, self.width as usize), 3),
            Layout::InfraredLines => (mean_of_lines(&stream, self.width as usize), 1),
        };
        Image16::from_vec(self.width, self.height, channels, data).ok_or_else(err)
    }
}

/// Average the three lines of each row into one line, rounding to nearest.
fn mean_of_lines(stream: &[u16], width: usize) -> Vec<u16> {
    let mut out = Vec::with_capacity(stream.len() / 3);
    for row in stream.chunks_exact(3 * width) {
        let (a, rest) = row.split_at(width);
        let (b, c) = rest.split_at(width);
        out.extend(
            a.iter().zip(b).zip(c).map(|((&x, &y), &z)| {
                ((u32::from(x) + u32::from(y) + u32::from(z) + 1) / 3) as u16
            }),
        );
    }
    out
}

/// Reorder rows of `[R line][G line][B line]` into `R G B` per pixel.
fn line_to_pixel(stream: &[u16], width: usize) -> Vec<u16> {
    let mut out = vec![0u16; stream.len()];
    for (src, dst) in stream
        .chunks_exact(3 * width)
        .zip(out.chunks_exact_mut(3 * width))
    {
        for (c, line) in src.chunks_exact(width).enumerate() {
            for (x, &v) in line.iter().enumerate() {
                dst[3 * x + c] = v;
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use scan_proto::Source;
    use scan_proto::settings::GammaMode;

    fn settings(depth: u8, color: ColorMode) -> ScanSettings {
        ScanSettings {
            x_dpi: 300,
            y_dpi: 300,
            left: 0,
            top: 0,
            width: 2,
            height: 1,
            color,
            depth,
            source: Source::Tpu,
            speed: 0,
            lines_per_block: 1,
            gamma: GammaMode::UserLinear,
        }
    }

    #[test]
    fn film_rows_are_line_sequential() {
        // one row, 2 px: R line [1,2], G line [3,4], B line [5,0xFF]
        let mut p = RawPass::new(&settings(8, ColorMode::Color));
        p.push(0, &[1, 2, 3]);
        p.push(1, &[4, 5, 0xFF]);
        let im = p.into_image().unwrap();
        assert_eq!(im.data(), &[0x100, 0x300, 0x500, 0x200, 0x400, 0xFF00]);
    }

    #[test]
    fn reflective_is_pixel_interleaved_little_endian() {
        let mut p = RawPass::new(&settings(16, ColorMode::ColorReflective));
        p.push(0, &[0x34, 0x12, 0, 0, 0, 0, 0, 0, 0, 0, 0xFF, 0xFF]);
        let im = p.into_image().unwrap();
        assert_eq!(im.data()[0], 0x1234);
        assert_eq!(im.data()[5], 0xFFFF);
    }

    #[test]
    fn infrared_lines_are_averaged_to_one_channel() {
        let mut st = settings(8, ColorMode::Color);
        st.source = Source::TpuInfrared;
        let mut p = RawPass::new(&st);
        // one row, 2 px: lines [10,20] [11,20] [13,21]
        p.push(0, &[10, 20, 11, 20, 13, 21]);
        let im = p.into_image().unwrap();
        assert_eq!(im.channels(), 1);
        // (10+11+13)<<8 / 3 = 2901.33 → 2901; (20+20+21)<<8 / 3 = 5205.33 → 5205
        assert_eq!(im.data(), &[2901, 5205]);
    }

    #[test]
    fn wrong_size_is_an_error() {
        let mut p = RawPass::new(&settings(8, ColorMode::Color));
        p.push(0, &[0; 5]);
        assert!(p.into_image().is_err());
    }
}
