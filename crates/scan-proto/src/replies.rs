//! Parsers for fixed-length replies (§1, §2). All multi-byte integers are little-endian u32.

use crate::{Error, Result};

fn le_u32(b: &[u8], off: usize) -> u32 {
    u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
}

fn need(what: &'static str, b: &[u8], n: usize) -> Result<()> {
    if b.len() < n {
        Err(Error::ShortReply {
            what,
            need: n,
            got: b.len(),
        })
    } else {
        Ok(())
    }
}

/// `FS F` reply, 16 bytes (§1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DeviceStatus {
    /// Byte 0 bit 0x02: lamp busy / warming up.
    pub lamp_busy: bool,
    /// Byte 2 bit 7: film unit (TPU) present.
    pub tpu_present: bool,
    /// Byte 9 bit 7: second film area (TPU2) present.
    pub tpu2_present: bool,
}

/// Idle reply observed on the Windows still-image transport (protocol section 6).
pub const IDLE_PACKET: [u8; 4] = [0x02, 0x12, 0x01, 0x00];

impl DeviceStatus {
    pub const LEN: usize = 16;

    pub fn parse(b: &[u8]) -> Result<Self> {
        need("FS F status", b, Self::LEN)?;
        // Only FS F: never discard matching bytes in an image or other command.
        if b[..Self::LEN]
            .as_chunks::<4>()
            .0
            .iter()
            .all(|p| *p == IDLE_PACKET)
        {
            return Err(Error::Transport(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "idle packets instead of scanner status",
            )));
        }
        Ok(Self {
            lamp_busy: b[0] & 0x02 != 0,
            tpu_present: b[2] & 0x80 != 0,
            tpu2_present: b[9] & 0x80 != 0,
        })
    }
}

/// A scan area in base-resolution pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Area {
    pub width: u32,
    pub height: u32,
}

/// `FS I` reply, 80 bytes (§1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Identity {
    /// Bytes 4–7.
    pub base_resolution: u32,
    /// Bytes 20/24.
    pub flatbed: Area,
    /// Bytes 36/40.
    pub tpu: Area,
    /// Bytes 68/72.
    pub tpu2: Area,
    /// Byte 44 bit 0x02.
    pub infrared_capable: bool,
}

impl Identity {
    pub const LEN: usize = 80;

    pub fn parse(b: &[u8]) -> Result<Self> {
        need("FS I identity", b, Self::LEN)?;
        let area = |o| Area {
            width: le_u32(b, o),
            height: le_u32(b, o + 4),
        };
        Ok(Self {
            base_resolution: le_u32(b, 4),
            flatbed: area(20),
            tpu: area(36),
            tpu2: area(68),
            infrared_capable: b[44] & 0x02 != 0,
        })
    }
}

/// `FS G` reply, 14 bytes (§2 step 11).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StartReply {
    /// Byte 1 bit 7.
    pub not_ready: bool,
    /// Bytes 2–5: bytes per block (excluding the trailing error-flag byte).
    pub block_bytes: u32,
    /// Bytes 6–9: number of *full* blocks.
    pub block_count: u32,
    /// Bytes 10–13: bytes in one extra, shorter block sent after the full blocks
    /// (0 = no extra block [I]).
    pub last_block_bytes: u32,
}

impl StartReply {
    pub const LEN: usize = 14;

    pub fn parse(b: &[u8]) -> Result<Self> {
        need("FS G start", b, Self::LEN)?;
        Ok(Self {
            not_ready: b[1] & 0x80 != 0,
            block_bytes: le_u32(b, 2),
            block_count: le_u32(b, 6),
            last_block_bytes: le_u32(b, 10),
        })
    }

    /// Number of blocks actually transferred: the full blocks plus the shorter last
    /// block when `last_block_bytes` is non-zero.
    ///
    /// [HW] Observed on the GT-X980: a 300×300 px 16-bit RGB scan reported 28 blocks of
    /// 19 200 bytes and a last block of 2 400 bytes, and delivered 28 + 1 blocks
    /// (540 000 bytes = 300 × 300 × 3 × 2).
    pub fn total_blocks(&self) -> u32 {
        self.block_count
            .saturating_add(u32::from(self.last_block_bytes != 0))
    }

    /// Payload length of block `index` (0-based).
    pub fn bytes_in_block(&self, index: u32) -> u32 {
        if index >= self.block_count {
            self.last_block_bytes
        } else {
            self.block_bytes
        }
    }

    pub fn total_bytes(&self) -> u64 {
        u64::from(self.block_count) * u64::from(self.block_bytes) + u64::from(self.last_block_bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identity_fields() {
        let mut b = [0u8; 80];
        b[4..8].copy_from_slice(&6400u32.to_le_bytes());
        b[20..24].copy_from_slice(&54400u32.to_le_bytes());
        b[24..28].copy_from_slice(&74880u32.to_le_bytes());
        b[36..40].copy_from_slice(&1000u32.to_le_bytes());
        b[40..44].copy_from_slice(&2000u32.to_le_bytes());
        b[44] = 0x02;
        b[68..72].copy_from_slice(&3u32.to_le_bytes());
        b[72..76].copy_from_slice(&4u32.to_le_bytes());
        let id = Identity::parse(&b).unwrap();
        assert_eq!(id.base_resolution, 6400);
        assert_eq!(
            id.flatbed,
            Area {
                width: 54400,
                height: 74880
            }
        );
        assert_eq!(
            id.tpu,
            Area {
                width: 1000,
                height: 2000
            }
        );
        assert_eq!(
            id.tpu2,
            Area {
                width: 3,
                height: 4
            }
        );
        assert!(id.infrared_capable);
    }

    #[test]
    fn status_bits() {
        let mut b = [0u8; 16];
        b[0] = 0x02;
        b[9] = 0x80;
        let s = DeviceStatus::parse(&b).unwrap();
        assert!(s.lamp_busy && !s.tpu_present && s.tpu2_present);
    }

    #[test]
    fn start_reply_sizes() {
        let mut b = [0u8; 14];
        b[2..6].copy_from_slice(&1000u32.to_le_bytes());
        b[6..10].copy_from_slice(&3u32.to_le_bytes());
        b[10..14].copy_from_slice(&250u32.to_le_bytes());
        let r = StartReply::parse(&b).unwrap();
        assert!(!r.not_ready);
        assert_eq!(r.total_blocks(), 4);
        assert_eq!(r.bytes_in_block(0), 1000);
        assert_eq!(r.bytes_in_block(2), 1000);
        assert_eq!(r.bytes_in_block(3), 250);
        assert_eq!(r.total_bytes(), 3250);
    }

    #[test]
    fn short_reply_rejected() {
        assert!(matches!(
            StartReply::parse(&[0; 5]),
            Err(Error::ShortReply { .. })
        ));
    }
}
