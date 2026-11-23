//! Lines-per-block choice (§2 step 6).

/// Byte budget per block.
pub const BLOCK_BYTE_LIMIT: u64 = 16_000_000;

/// Choose the number of lines per transfer block.
///
/// - Start at `ceil(height / 100)`, clamped to `32 ..= 255 / planes`.
/// - Decrease one line at a time while `lines × planes × bytes_per_sample × width` exceeds
///   the limit (16 000 000 bytes, or a third of that in GT-X980 reflective modes).
/// - Never goes below 1.
pub fn lines_per_block(
    width: u32,
    height: u32,
    planes: u32,
    bytes_per_sample: u32,
    reflective: bool,
) -> u8 {
    let planes = planes.max(1);
    let upper = (255 / planes).max(1);
    let lower = 32.min(upper);
    let mut lines = height.div_ceil(100).clamp(lower, upper);
    let limit = if reflective {
        BLOCK_BYTE_LIMIT / 3
    } else {
        BLOCK_BYTE_LIMIT
    };
    let row = u64::from(planes) * u64::from(bytes_per_sample) * u64::from(width);
    while lines > 1 && u64::from(lines) * row > limit {
        lines -= 1;
    }
    lines as u8
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clamps_to_minimum_32() {
        assert_eq!(lines_per_block(100, 500, 3, 2, false), 32);
    }

    #[test]
    fn clamps_to_255_over_planes() {
        assert_eq!(lines_per_block(100, 100_000, 3, 2, false), 85);
        assert_eq!(lines_per_block(100, 100_000, 1, 1, false), 255);
    }

    #[test]
    fn shrinks_to_fit_byte_limit() {
        // 6400 dpi film strip, 15000 px wide, 16-bit RGB: 90 000 bytes per line.
        // 16 000 000 / 90 000 = 177.7, but the cap is 85 lines, which fits.
        assert_eq!(lines_per_block(15_000, 60_000, 3, 2, false), 85);
        // Reflective: 5 333 333 / 90 000 = 59.2 → 59 lines.
        assert_eq!(lines_per_block(15_000, 60_000, 3, 2, true), 59);
    }

    #[test]
    fn never_zero() {
        assert_eq!(lines_per_block(u32::MAX, 10_000, 3, 2, true), 1);
    }
}
