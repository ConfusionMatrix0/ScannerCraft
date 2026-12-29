//! Damaged and hostile files must give an error, never a panic (file input spec §3.0).
//!
//! Small valid files are written, then bytes are changed, removed or cut off at pseudo-random
//! places from a fixed seed, so a failure repeats. The header and directory bytes, where
//! nearly all of the parsing is, get most of the changes. `CORRUPT_ROUNDS` and `CORRUPT_SEED`
//! run it longer or with other damage.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::Path;

use filein::{DecoderRegistry, WhiteBalanceMode};
use fileout::dng::{DngCompression, DngOptions, save_linear_dng};
use fileout::{TiffCompression, TiffOptions};
use imgproc::Image16;

/// xorshift64*: enough randomness for this, and no dependency.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }
    fn below(&mut self, n: usize) -> usize {
        (self.next() % n.max(1) as u64) as usize
    }
}

fn picture(channels: u8) -> Image16 {
    let (w, h) = (37u32, 23u32);
    let n = (w * h) as usize * usize::from(channels);
    let data = (0..n).map(|i| (i * 2719 % 65521) as u16).collect();
    Image16::from_vec(w, h, channels, data).unwrap()
}

fn samples(dir: &Path) -> Vec<(String, Vec<u8>)> {
    let mut out = Vec::new();
    for channels in [1, 3] {
        let img = picture(channels);
        for compression in [
            TiffCompression::None,
            TiffCompression::Lzw,
            TiffCompression::Deflate,
        ] {
            let p = dir.join("sample.tif");
            let opts = TiffOptions {
                compression,
                ..TiffOptions::new(300)
            };
            fileout::save(&p, &img, &opts).unwrap();
            let name = format!("{channels}ch-{compression:?}.tif");
            out.push((name, std::fs::read(&p).unwrap()));
        }
        for compression in [DngCompression::Uncompressed, DngCompression::LosslessJpeg] {
            let p = dir.join("sample.dng");
            let opts = DngOptions {
                dpi: 300,
                model: "test",
                software: "test",
                icc: None,
                is_srgb: false,
                compression,
                film_base: None,
                scan_area: None,
            };
            save_linear_dng(&p, &img, &opts).unwrap();
            let name = format!("{channels}ch-{compression:?}.dng");
            out.push((name, std::fs::read(&p).unwrap()));
        }
    }
    out
}

fn damage(good: &[u8], rng: &mut Rng) -> Vec<u8> {
    let mut b = good.to_vec();
    if rng.below(8) == 0 {
        b.truncate(rng.below(b.len()));
        return b;
    }
    for _ in 0..1 + rng.below(4) {
        // directories sit at the start or the end of the files we write
        let at = match rng.below(5) {
            0 => rng.below(b.len()),
            1 | 2 => rng.below(b.len().min(600)),
            _ => b.len() - 1 - rng.below(b.len().min(600)),
        };
        b[at] = match rng.below(4) {
            0 => 0,
            1 => 0xFF,
            2 => b[at] ^ (1 << rng.below(8)),
            _ => rng.next() as u8,
        };
    }
    b
}

/// A size field that asks for far more memory than there is must be refused: a failed
/// allocation would end the program, which no test harness or thread guard can catch.
#[test]
fn a_huge_stated_size_is_an_error() {
    let dir = std::env::temp_dir().join(format!("filein-huge-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let reg = DecoderRegistry::new_builtin();
    for (name, good) in samples(&dir) {
        let path = dir.join(&name);
        let mut bad = good.clone();
        // ImageWidth (256) and ImageLength (257), as SHORT or LONG, in every directory
        let mut changed = 0;
        for i in 0..bad.len().saturating_sub(12) {
            let tag = u16::from_le_bytes([bad[i], bad[i + 1]]);
            let ty = u16::from_le_bytes([bad[i + 2], bad[i + 3]]);
            if matches!(tag, 256 | 257) && matches!(ty, 3 | 4) && bad[i + 4..i + 8] == [1, 0, 0, 0]
            {
                bad[i + 2..i + 4].copy_from_slice(&4u16.to_le_bytes());
                bad[i + 8..i + 12].copy_from_slice(&4_000_000u32.to_le_bytes());
                changed += 1;
            }
        }
        assert!(changed >= 2, "{name}: no size tags found");
        std::fs::write(&path, &bad).unwrap();
        assert!(
            reg.load_with_wb(&path, WhiteBalanceMode::AsShot).is_err(),
            "{name}"
        );
    }
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn damaged_files_give_errors_not_panics() {
    let dir = std::env::temp_dir().join(format!("filein-corrupt-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let reg = DecoderRegistry::new_builtin();
    let rounds: usize = std::env::var("CORRUPT_ROUNDS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(60);
    let seed: u64 = std::env::var("CORRUPT_SEED")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    let mut rng = Rng(0x5CA7_7E12_9D3B_4F01 ^ seed.wrapping_mul(0x9E37_79B9_7F4A_7C15));
    let mut failures = Vec::new();
    for (name, good) in samples(&dir) {
        let path = dir.join(&name);
        std::fs::write(&path, &good).unwrap();
        reg.load_with_wb(&path, WhiteBalanceMode::AsShot)
            .unwrap_or_else(|e| panic!("{name}: the undamaged file must open: {e}"));
        for round in 0..rounds {
            std::fs::write(&path, damage(&good, &mut rng)).unwrap();
            let r = catch_unwind(AssertUnwindSafe(|| {
                let _ = reg.load_with_wb(&path, WhiteBalanceMode::AsShot);
                let _ = fileout::load_with_infrared_and_dpi(&path);
            }));
            if r.is_err() {
                failures.push(format!("{name} round {round}"));
            }
        }
    }
    std::fs::remove_dir_all(&dir).ok();
    assert!(failures.is_empty(), "panicked on: {failures:?}");
}
