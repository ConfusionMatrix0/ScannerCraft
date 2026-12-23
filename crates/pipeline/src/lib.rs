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
    #[error("unable to allocate {0} bytes for scan data")]
    Allocation(usize),
    #[error("received {got} bytes, expected {width}×{height}×{planes} samples ({expected} bytes)")]
    SizeMismatch {
        got: usize,
        expected: usize,
        width: u32,
        height: u32,
        planes: u32,
    },
    /// An infrared pass whose three sensor lines disagree: the scanner sent visible color
    /// instead of infrared (protocol spec §6.4).
    #[error(
        "the scanner sent a color pass instead of infrared (its three sensor lines read \
{0:.0} %, {1:.0} % and {2:.0} %, where infrared reads nearly the same on all three). \
Another program was probably using the scanner: close other scanning software \
and scan again. If it keeps happening, one scan with infrared cleaning in the \
scanner maker's own software clears it"
    )]
    NotInfrared(f64, f64, f64),
}

/// How color samples are ordered in the data stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Layout {
    /// One sample per pixel.
    Mono,
    /// `R G B R G B …` within each row. [HW] GT-X980 reflective color (`0x13`).
    PixelInterleaved,
    /// Each row is a full red line, then a green line, then a blue line.
    /// [HW] GT-X980 film color (`0x12`), 8- and 16-bit.
    LineSequential,
    /// Infrared pass: line-sequential like film color, but the three lines of a row are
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
/// color lines, i.e. 10⅔ rows), so payloads are concatenated before unpacking.
#[derive(Debug)]
pub struct RawPass {
    width: u32,
    height: u32,
    planes: u32,
    layout: Layout,
    bytes: Vec<u8>,
    /// Bytes the whole pass will deliver.
    expected: usize,
    sample_bytes: usize,
    failed: bool,
    allocation_failed: bool,
}

impl RawPass {
    pub fn new(settings: &ScanSettings) -> Self {
        let planes = settings.color.planes();
        // Avoid allocating the whole bed before the scanner confirms its size.
        let cap = settings.payload_bytes().unwrap_or(0);
        Self {
            width: settings.width,
            height: settings.height,
            planes,
            layout: Layout::for_settings(settings),
            bytes: Vec::new(),
            sample_bytes: settings.bytes_per_sample() as usize,
            failed: cap == 0,
            allocation_failed: false,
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

    /// A sink for [`scan_proto::Session::read_blocks`].
    pub fn push(&mut self, _index: u32, payload: &[u8]) -> BlockFlow {
        if self.failed || payload.len() > self.expected - self.bytes.len() {
            self.failed = true;
            return BlockFlow::Cancel;
        }
        // The start reply has now been checked. Reserve exactly once so Vec growth
        // cannot copy gigabytes in the middle of a transfer.
        if self.bytes.capacity() == 0 && self.bytes.try_reserve_exact(self.expected).is_err() {
            self.failed = true;
            self.allocation_failed = true;
            return BlockFlow::Cancel;
        }
        self.bytes.extend_from_slice(payload);
        BlockFlow::Continue
    }

    /// Distinguish a rejected block from a user cancellation after CAN.
    pub fn check_buffer(&self) -> Result<(), Error> {
        if self.allocation_failed {
            return Err(Error::Allocation(self.expected));
        }
        if self.failed {
            return Err(self.size_error());
        }
        Ok(())
    }

    fn size_error(&self) -> Error {
        Error::SizeMismatch {
            got: self.bytes.len(),
            expected: self.expected,
            width: self.width,
            height: self.height,
            planes: self.planes,
        }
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
    /// The requested bit depth fixes the exact byte count (protocol section 2.1).
    pub fn into_image(self) -> Result<Image16, Error> {
        self.check_buffer()?;
        if self.bytes.len() != self.expected {
            return Err(self.size_error());
        }
        let stream: Vec<u16> = if self.sample_bytes == 1 {
            self.bytes.iter().map(|&b| widen_shift(b)).collect()
        } else {
            let (pairs, _) = self.bytes.as_chunks::<2>();
            pairs.iter().map(|&c| u16::from_le_bytes(c)).collect()
        };
        let (data, channels) = match self.layout {
            Layout::Mono | Layout::PixelInterleaved => (stream, self.planes as u8),
            Layout::LineSequential => (line_to_pixel(&stream, self.width as usize), 3),
            Layout::InfraredLines => {
                check_infrared(&stream, self.width as usize)?;
                (mean_of_lines(&stream, self.width as usize), 1)
            }
        };
        Image16::from_vec(self.width, self.height, channels, data).ok_or_else(|| self.size_error())
    }
}

/// Incremental preview of a visible pass (frames/prescan spec section 2.5).
/// Only completed source rows are sampled. A block may split a sample or a color line.
pub struct LivePreview {
    image: Image16,
    step: u32,
    rows: u32,
}

impl LivePreview {
    pub fn new(raw: &RawPass, side: u32) -> Self {
        let step = raw.width.max(raw.height).div_ceil(side.max(1)).max(1);
        Self {
            image: Image16::new(
                (raw.width / step).max(1),
                (raw.height / step).max(1),
                raw.planes as u8,
            ),
            step,
            rows: 0,
        }
    }

    pub fn image(&self) -> &Image16 {
        &self.image
    }
    pub fn rows(&self) -> u32 {
        self.rows
    }

    pub fn update(&mut self, raw: &RawPass) {
        let width = raw.width as usize;
        let channels = raw.planes as usize;
        if raw.failed
            || channels != self.image.channels() as usize
            || self.image.width() != (raw.width / self.step).max(1)
        {
            return;
        }
        let stride = width * channels * raw.sample_bytes;
        let complete = (raw.received() / stride) as u32;
        let end = complete.div_ceil(self.step).min(self.image.height());
        for y in self.rows..end {
            let start = (y * self.step) as usize * stride;
            let src = &raw.bytes[start..start + stride];
            for (i, out) in self.image.row_mut(y).iter_mut().enumerate() {
                let x = i / channels * self.step as usize;
                let c = i % channels;
                let sample = match raw.layout {
                    Layout::LineSequential | Layout::InfraredLines => c * width + x,
                    _ => x * channels + c,
                };
                *out = if raw.sample_bytes == 1 {
                    widen_shift(src[sample])
                } else {
                    u16::from_le_bytes([src[2 * sample], src[2 * sample + 1]])
                };
            }
        }
        self.rows = end;
    }
}

/// Largest relative difference between an infrared pass's three sensor lines, as the
/// median of their per-pixel ratios [I: real infrared agreed within 1 %; the false
/// passes differed by a factor of 2 or more (protocol spec §6.4)].
const INFRARED_LINE_TOLERANCE: f64 = 0.10;

/// A sample is judged only when its brightest line reaches this fraction of full scale,
/// so the lines' own black offsets do not count on dark areas [I: ours].
const INFRARED_BRIGHT: f64 = 0.05;

/// Fewest bright samples (and at least 1 % of all samples taken) for a pass to be judged.
const INFRARED_MIN_SAMPLES: usize = 8;

fn median(mut v: Vec<f64>) -> f64 {
    if v.is_empty() {
        return 0.0;
    }
    let m = v.len() / 2;
    *v.select_nth_unstable_by(m, f64::total_cmp).1
}

/// Check that an infrared pass really is infrared (protocol spec §6.4): on every 7th
/// sample whose brightest line reaches [`INFRARED_BRIGHT`], the median ratios of lines 2
/// and 3 to line 1 must lie within [`INFRARED_LINE_TOLERANCE`] of each other and of 1.
/// A pass with too few bright samples is not judged. [HW 2026-11-29: comparing the
/// lines' plain medians refused a real infrared pass over the whole 35 mm holder area,
/// which is nearly all dark: medians 1.06 / 1.18 / 1.24 % differ by black offset alone.]
fn check_infrared(stream: &[u16], width: usize) -> Result<(), Error> {
    if width == 0 {
        return Ok(());
    }
    let floor = INFRARED_BRIGHT * 65535.0;
    let mut taken = 0usize;
    let mut bright: [Vec<f64>; 3] = Default::default();
    let mut ratio: [Vec<f64>; 2] = Default::default();
    for row in stream.chunks_exact(3 * width) {
        let (a, rest) = row.split_at(width);
        let (b, c) = rest.split_at(width);
        for x in (0..width).step_by(7) {
            taken += 1;
            let v = [f64::from(a[x]), f64::from(b[x]), f64::from(c[x])];
            if v.iter().copied().fold(0.0, f64::max) < floor {
                continue;
            }
            for k in 0..3 {
                bright[k].push(v[k]);
            }
            ratio[0].push((v[1] + 1.0) / (v[0] + 1.0));
            ratio[1].push((v[2] + 1.0) / (v[0] + 1.0));
        }
    }
    let n = bright[0].len();
    if n < INFRARED_MIN_SAMPLES.max(taken / 100) {
        return Ok(());
    }
    let r = ratio.map(median);
    let hi = r.iter().copied().fold(1.0, f64::max);
    let lo = r.iter().copied().fold(1.0, f64::min);
    if hi <= lo * (1.0 + INFRARED_LINE_TOLERANCE) {
        return Ok(());
    }
    let pct = bright.map(|v| median(v) / 655.35);
    warn!("infrared pass is not infrared: line ratios {r:?}, bright-sample medians {pct:?} %");
    Err(Error::NotInfrared(pct[0], pct[1], pct[2]))
}

/// Average the three lines of each row into one line, rounding to nearest.
fn mean_of_lines(stream: &[u16], width: usize) -> Vec<u16> {
    if width == 0 {
        return Vec::new();
    }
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
    if width == 0 {
        return Vec::new();
    }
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
        // one row, 2 px: lines [100,200] [101,200] [103,201] (agreeing, as infrared does)
        p.push(0, &[100, 200, 101, 200, 103, 201]);
        let im = p.into_image().unwrap();
        assert_eq!(im.channels(), 1);
        // (100+101+103)<<8 / 3 = 25941.33 → 25941; (200+200+201)<<8 / 3 = 51285.33 → 51285
        assert_eq!(im.data(), &[25941, 51285]);
    }

    #[test]
    fn a_color_pass_sent_as_infrared_is_refused() {
        let mut st = settings(8, ColorMode::Color);
        st.source = Source::TpuInfrared;
        st.width = 8;
        st.height = 4;
        // 4 rows of 8 px; lines like the false pass: 220 / 114 / 127
        let row: Vec<u8> = [220u8, 114, 127]
            .iter()
            .flat_map(|&v| std::iter::repeat_n(v, 8))
            .collect();
        let mut p = RawPass::new(&st);
        for y in 0..4 {
            p.push(y, &row);
        }
        assert!(matches!(p.into_image(), Err(Error::NotInfrared(..))));
        // real infrared: the lines agree within 1 %
        let row: Vec<u8> = [194u8, 195, 193]
            .iter()
            .flat_map(|&v| std::iter::repeat_n(v, 8))
            .collect();
        let mut p = RawPass::new(&st);
        for y in 0..4 {
            p.push(y, &row);
        }
        assert!(p.into_image().is_ok());
    }

    #[test]
    fn a_dark_full_bed_infrared_pass_is_accepted() {
        // protocol spec §6.4 [HW 2026-11-29]: mostly dark (holder), the lines' black
        // offsets differing by 15 %, a bright quarter where the lines agree
        let mut st = settings(16, ColorMode::Color);
        st.source = Source::TpuInfrared;
        st.width = 56;
        st.height = 8;
        let mut p = RawPass::new(&st);
        for y in 0..8u32 {
            let mut row = Vec::new();
            for (k, off) in [690u16, 770, 810].into_iter().enumerate() {
                for x in 0..56 {
                    let v = if x < 14 { 50000 + k as u16 * 100 } else { off };
                    row.extend_from_slice(&v.to_le_bytes());
                }
            }
            p.push(y, &row);
        }
        assert!(p.into_image().is_ok());
    }

    #[test]
    fn a_color_negative_sent_as_infrared_is_refused() {
        // the lock-up seen on a color negative: lines 34.7 / 12.2 / 6.3 %
        let mut st = settings(16, ColorMode::Color);
        st.source = Source::TpuInfrared;
        st.width = 56;
        st.height = 8;
        let mut p = RawPass::new(&st);
        for y in 0..8u32 {
            let mut row = Vec::new();
            for v in [22740u16, 7995, 4129] {
                for _ in 0..56 {
                    row.extend_from_slice(&v.to_le_bytes());
                }
            }
            p.push(y, &row);
        }
        assert!(matches!(p.into_image(), Err(Error::NotInfrared(..))));
    }

    #[test]
    fn rejects_half_16bit_payload() {
        let mut p = RawPass::new(&settings(16, ColorMode::Color));
        assert_eq!(p.push(0, &[1; 6]), BlockFlow::Continue);
        assert!(matches!(
            p.into_image(),
            Err(Error::SizeMismatch {
                got: 6,
                expected: 12,
                ..
            })
        ));
    }

    #[test]
    fn cancel_does_not_append_excess() {
        for depth in [8, 16] {
            let mut p = RawPass::new(&settings(depth, ColorMode::Color));
            p.push(0, &[1; 6]);
            assert_eq!(p.push(1, &[2; 7]), BlockFlow::Cancel);
            assert_eq!(p.received(), 6);
            assert!(p.into_image().is_err());
        }
    }

    #[test]
    fn preview_ignores_partial_rows() {
        let s = ScanSettings {
            height: 2,
            ..settings(16, ColorMode::Color)
        };
        let mut raw = RawPass::new(&s);
        let mut pv = LivePreview::new(&raw, 2);
        let bytes: Vec<_> = (0x101u16..0x10d).flat_map(u16::to_le_bytes).collect();
        for (i, b) in bytes.iter().enumerate() {
            raw.push(i as u32, &[*b]);
            pv.update(&raw);
            assert_eq!(pv.rows(), (i as u32 + 1) / 12);
            if i < 11 {
                assert_eq!(pv.image().data(), &[0; 12]);
            }
        }
        assert_eq!(pv.image().data(), raw.into_image().unwrap().data());
    }

    #[test]
    fn preview_samples_from_origin() {
        let s = ScanSettings {
            width: 4,
            height: 4,
            ..settings(8, ColorMode::ColorReflective)
        };
        let mut raw = RawPass::new(&s);
        raw.push(0, &(0..48).collect::<Vec<_>>());
        let mut pv = LivePreview::new(&raw, 2);
        pv.update(&raw);
        assert_eq!(
            pv.image().data(),
            &[0, 1, 2, 6, 7, 8, 24, 25, 26, 30, 31, 32].map(|v| v << 8)
        );
    }

    #[test]
    fn preview_bounded_4000x2000_side160() {
        let s = ScanSettings {
            width: 4000,
            height: 2000,
            ..settings(16, ColorMode::Color)
        };
        let mut raw = RawPass::new(&s);
        let mut pv = LivePreview::new(&raw, 160);
        raw.push(0, &vec![1; 24000]);
        pv.update(&raw);
        assert_eq!(pv.rows(), 1);
        assert_eq!(pv.image().data().len(), 160 * 80 * 3);
    }

    #[test]
    fn wrong_size_is_an_error() {
        let mut p = RawPass::new(&settings(8, ColorMode::Color));
        p.push(0, &[0; 5]);
        assert!(p.into_image().is_err());
    }
}
