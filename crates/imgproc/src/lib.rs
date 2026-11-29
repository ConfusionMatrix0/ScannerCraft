//! 16-bit image type and the processing filters.
//!
//! Internally all image data is 16 bits per sample (research/README.md, cross-cutting
//! facts). The infrared plane, when present, is a separate 16-bit single-channel image.

pub mod basic;
pub mod brush;
pub mod clone;
pub mod color;
pub mod curves;
pub mod dust;
pub mod focus;
pub mod frames;
pub mod geometry;
pub mod grain;
pub mod local;
pub mod multiexp;
pub mod negative;
pub mod shadows;
pub mod sharpen;
pub mod slidefilm;
pub mod softdust;
pub mod tone;

use std::sync::atomic::{AtomicU64, Ordering};

static NEXT_IMAGE_ID: AtomicU64 = AtomicU64::new(1);

fn next_image_id() -> u64 {
    NEXT_IMAGE_ID.fetch_add(1, Ordering::Relaxed)
}

/// A pixel-interleaved 16-bit image with 1 (grey/IR) or 3 (RGB) channels.
#[derive(Debug)]
pub struct Image16 {
    id: u64,
    width: u32,
    height: u32,
    channels: u8,
    data: Vec<u16>,
}

impl Clone for Image16 {
    fn clone(&self) -> Self {
        Self {
            id: next_image_id(),
            width: self.width,
            height: self.height,
            channels: self.channels,
            data: self.data.clone(),
        }
    }
}

impl PartialEq for Image16 {
    fn eq(&self, other: &Self) -> bool {
        self.width == other.width
            && self.height == other.height
            && self.channels == other.channels
            && self.data == other.data
    }
}

impl Eq for Image16 {}

impl Image16 {
    pub fn new(width: u32, height: u32, channels: u8) -> Self {
        assert!(matches!(channels, 1 | 3), "channels must be 1 or 3");
        let len = width as usize * height as usize * channels as usize;
        Self {
            id: next_image_id(),
            width,
            height,
            channels,
            data: vec![0; len],
        }
    }

    pub fn from_vec(width: u32, height: u32, channels: u8, data: Vec<u16>) -> Option<Self> {
        let len = width as usize * height as usize * channels as usize;
        (matches!(channels, 1 | 3) && data.len() == len).then(|| Self {
            id: next_image_id(),
            width,
            height,
            channels,
            data,
        })
    }

    /// Monotonic per-instance identifier safe for GPU/CPU cache keys (avoids ABA pointer reuse).
    pub fn id(&self) -> u64 {
        self.id
    }

    pub fn width(&self) -> u32 {
        self.width
    }
    pub fn height(&self) -> u32 {
        self.height
    }
    pub fn channels(&self) -> u8 {
        self.channels
    }
    pub fn data(&self) -> &[u16] {
        &self.data
    }
    pub fn data_mut(&mut self) -> &mut [u16] {
        &mut self.data
    }

    /// Samples in one row.
    pub fn row_len(&self) -> usize {
        self.width as usize * self.channels as usize
    }

    pub fn row(&self, y: u32) -> &[u16] {
        let n = self.row_len();
        &self.data[y as usize * n..(y as usize + 1) * n]
    }

    pub fn row_mut(&mut self, y: u32) -> &mut [u16] {
        let n = self.row_len();
        &mut self.data[y as usize * n..(y as usize + 1) * n]
    }
}

/// Widen an 8-bit sample the way the GT-X980 film data path does: `value << 8`
/// (protocol spec §2.1).
#[inline]
pub fn widen_shift(v: u8) -> u16 {
    u16::from(v) << 8
}

/// Widen an 8-bit sample to full range: `value × 0x101` (protocol spec §2.1, general path).
#[inline]
pub fn widen_full(v: u8) -> u16 {
    u16::from(v) * 0x101
}

/// Reduce a 16-bit sample to 8 bits as the output conversion does:
/// `trunc(v × 255 / 65535)`, truncating (file-output spec §1.1). Only 65535 maps to 255.
#[inline]
pub fn narrow_trunc(v: u16) -> u8 {
    ((u32::from(v) * 255) / 65535) as u8
}

impl Image16 {
    /// Copy of the rectangle `x, y, w, h`, limited to the image.
    pub fn crop(&self, x: u32, y: u32, w: u32, h: u32) -> Image16 {
        if self.width == 0 || self.height == 0 {
            return self.clone();
        }
        let x = x.min(self.width - 1);
        let y = y.min(self.height - 1);
        let w = w.clamp(1, self.width - x);
        let h = h.clamp(1, self.height - y);
        let ch = self.channels as usize;
        let mut data = Vec::with_capacity(w as usize * h as usize * ch);
        for yy in y..y + h {
            let row = self.row(yy);
            data.extend_from_slice(&row[x as usize * ch..(x + w) as usize * ch]);
        }
        Image16::from_vec(w, h, self.channels, data).expect("in bounds")
    }

    /// The image reduced to 8 bits per sample with [`narrow_trunc`] (same channel layout).
    pub fn to_8bit(&self) -> Vec<u8> {
        self.data.iter().map(|&v| narrow_trunc(v)).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rows() {
        let mut im = Image16::new(2, 3, 3);
        im.row_mut(1)[0] = 7;
        assert_eq!(im.row(1).len(), 6);
        assert_eq!(im.data()[6], 7);
    }

    #[test]
    fn narrowing_truncates_like_the_original() {
        assert_eq!(narrow_trunc(0), 0);
        assert_eq!(narrow_trunc(256), 0);
        assert_eq!(narrow_trunc(257), 1);
        assert_eq!(narrow_trunc(65534), 254);
        assert_eq!(narrow_trunc(65535), 255);
        // matches the double-precision formula for every value
        assert!(
            (0..=u16::MAX)
                .all(|v| narrow_trunc(v) == (f64::from(v) * 255.0 / 65535.0).trunc() as u8)
        );
        // widening then narrowing is lossless
        assert!((0..=u8::MAX).all(|b| narrow_trunc(widen_full(b)) == b));
    }

    #[test]
    fn widening() {
        assert_eq!(widen_shift(0xFF), 0xFF00);
        assert_eq!(widen_full(0xFF), 0xFFFF);
        assert_eq!(widen_full(0x80), 0x8080);
    }

    #[test]
    fn from_vec_checks_length() {
        assert!(Image16::from_vec(2, 2, 1, vec![0; 4]).is_some());
        assert!(Image16::from_vec(2, 2, 3, vec![0; 4]).is_none());
    }
}
