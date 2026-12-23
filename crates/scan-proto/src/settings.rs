//! The 64-byte `FS W` settings block (§3).

use crate::{Error, Result};

/// Scan source byte at offset 0x1A.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    Flatbed,
    /// Film area 1.
    Tpu,
    /// Film area 2.
    Tpu2,
    /// Infrared pass on film area 1.
    TpuInfrared,
}

impl Source {
    pub fn byte(self) -> u8 {
        match self {
            Source::Flatbed => 0,
            Source::Tpu => 1,
            Source::Tpu2 => 5,
            Source::TpuInfrared => 3,
        }
    }

    pub fn is_film(self) -> bool {
        !matches!(self, Source::Flatbed)
    }
}

/// Color mode byte at offset 0x18.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ColorMode {
    Mono,
    /// `0x12`: color, used in film modes.
    Color,
    /// `0x13`: color in GT-X980 reflective modes.
    ColorReflective,
}

impl ColorMode {
    pub fn byte(self) -> u8 {
        match self {
            ColorMode::Mono => 0,
            ColorMode::Color => 0x12,
            ColorMode::ColorReflective => 0x13,
        }
    }

    pub fn planes(self) -> u32 {
        if matches!(self, ColorMode::Mono) {
            1
        } else {
            3
        }
    }

    /// The color code for this source on the GT-X980.
    pub fn color_for(source: Source) -> Self {
        if source.is_film() {
            ColorMode::Color
        } else {
            ColorMode::ColorReflective
        }
    }
}

/// Gamma mode byte at 0x1D, also sent with `ESC Z`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GammaMode {
    /// 3: user table at gamma 1.0.
    UserLinear,
    /// 4: user table at gamma 1.8 (only for devices whose maximum depth is 8 bits).
    User18,
}

impl GammaMode {
    pub fn byte(self) -> u8 {
        match self {
            GammaMode::UserLinear => 3,
            GammaMode::User18 => 4,
        }
    }
}

/// Parameters of one scan pass. Coordinates are in pixels at the chosen resolution.
#[derive(Debug, Clone, PartialEq)]
pub struct ScanSettings {
    pub x_dpi: u32,
    pub y_dpi: u32,
    pub left: u32,
    pub top: u32,
    pub width: u32,
    pub height: u32,
    pub color: ColorMode,
    /// 8 or 16.
    pub depth: u8,
    pub source: Source,
    /// Scan speed byte (0x1B): 0 = normal [I].
    pub speed: u8,
    pub lines_per_block: u8,
    pub gamma: GammaMode,
}

impl ScanSettings {
    pub const LEN: usize = 64;

    pub fn bytes_per_sample(&self) -> u32 {
        if self.depth > 8 { 2 } else { 1 }
    }

    /// Exact wire payload, excluding block flags (protocol spec section 2.1).
    pub fn payload_bytes(&self) -> Result<usize> {
        [
            self.width,
            self.height,
            self.color.planes(),
            self.bytes_per_sample(),
        ]
        .into_iter()
        .try_fold(1usize, |n, v| n.checked_mul(v as usize))
        .filter(|&n| n > 0 && n <= isize::MAX as usize)
        .ok_or(Error::InvalidSettings("invalid scan payload size"))
    }

    pub fn is_infrared(&self) -> bool {
        self.source == Source::TpuInfrared
    }

    pub fn validate(&self) -> Result<()> {
        if !matches!(self.depth, 8 | 16) {
            return Err(Error::InvalidSettings("depth must be 8 or 16"));
        }
        if self.width == 0 || self.height == 0 {
            return Err(Error::InvalidSettings("empty scan area"));
        }
        if self.x_dpi == 0 || self.y_dpi == 0 {
            return Err(Error::InvalidSettings("resolution must be non-zero"));
        }
        if self.lines_per_block == 0 {
            return Err(Error::InvalidSettings("lines per block must be non-zero"));
        }
        Ok(())
    }

    /// Serialise to the 64-byte block. Unlisted bytes are zero.
    pub fn encode(&self) -> [u8; Self::LEN] {
        let mut b = [0u8; Self::LEN];
        let put = |b: &mut [u8; 64], off: usize, v: u32| {
            b[off..off + 4].copy_from_slice(&v.to_le_bytes())
        };
        put(&mut b, 0x00, self.x_dpi);
        put(&mut b, 0x04, self.y_dpi);
        put(&mut b, 0x08, self.left);
        put(&mut b, 0x0C, self.top);
        put(&mut b, 0x10, self.width);
        put(&mut b, 0x14, self.height);
        b[0x18] = self.color.byte();
        b[0x19] = self.depth;
        b[0x1A] = self.source.byte();
        b[0x1B] = self.speed;
        b[0x1C] = self.lines_per_block;
        b[0x1D] = self.gamma.byte();
        b[0x1E] = 0; // brightness [I]
        b[0x1F] = 0; // color correction [I]
        b[0x20] = 1; // halftone [I]
        b[0x21] = 0x80; // threshold [I]
        b[0x26] = if self.is_infrared() { 2 } else { 0 }; // lamp mode [I]
        b
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> ScanSettings {
        ScanSettings {
            x_dpi: 2400,
            y_dpi: 2400,
            left: 10,
            top: 20,
            width: 5000,
            height: 7000,
            color: ColorMode::Color,
            depth: 16,
            source: Source::TpuInfrared,
            speed: 0,
            lines_per_block: 85,
            gamma: GammaMode::UserLinear,
        }
    }

    #[test]
    fn layout_matches_spec() {
        let b = sample().encode();
        assert_eq!(&b[0..4], &2400u32.to_le_bytes());
        assert_eq!(&b[8..12], &10u32.to_le_bytes());
        assert_eq!(&b[0x10..0x14], &5000u32.to_le_bytes());
        assert_eq!(&b[0x14..0x18], &7000u32.to_le_bytes());
        assert_eq!(b[0x18], 0x12);
        assert_eq!(b[0x19], 16);
        assert_eq!(b[0x1A], 3);
        assert_eq!(b[0x1C], 85);
        assert_eq!(b[0x1D], 3);
        assert_eq!((b[0x20], b[0x21]), (1, 0x80));
        assert_eq!(b[0x26], 2);
        assert!(b[0x22..0x26].iter().chain(&b[0x27..]).all(|&x| x == 0));
    }

    #[test]
    fn validation() {
        let mut s = sample();
        assert!(s.validate().is_ok());
        s.depth = 12;
        assert!(s.validate().is_err());
    }
}
