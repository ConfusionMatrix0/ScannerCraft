//! Gamma tables sent with `ESC z` (§2 step 7).

/// Channel selector byte preceding each table.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Channel {
    Mono,
    Red,
    Green,
    Blue,
}

impl Channel {
    pub fn byte(self) -> u8 {
        match self {
            Channel::Mono => b'm',
            Channel::Red => b'r',
            Channel::Green => b'g',
            Channel::Blue => b'b',
        }
    }
}

/// The 257-byte `ESC z` payload: channel byte followed by 256 entries
/// `t[i] = min(255, round(i × gain))`.
///
/// `gain` is 1.0 for normal passes; multi-exposure passes use a larger gain. Rounding is
/// half away from zero (`f64::round`) [I: the spec says "round"; ties only occur for
/// gains with a fractional .5 product].
pub fn linear_table(channel: Channel, gain: f64) -> [u8; 257] {
    let mut out = [0u8; 257];
    out[0] = channel.byte();
    for i in 0..256usize {
        let v = (i as f64 * gain).round();
        out[i + 1] = v.clamp(0.0, 255.0) as u8;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identity_table() {
        let t = linear_table(Channel::Green, 1.0);
        assert_eq!(t[0], b'g');
        assert!((0..256).all(|i| t[i + 1] == i as u8));
    }

    #[test]
    fn gain_saturates() {
        let t = linear_table(Channel::Red, 2.0);
        assert_eq!(t[1 + 100], 200);
        assert_eq!(t[1 + 128], 255);
        assert_eq!(t[256], 255);
    }
}
