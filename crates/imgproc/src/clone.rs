//! Manual spot-retouch / clone-stamp tool.
//!
//! Each stamp is stored in frame-local normalised coordinates (`0.0..=1.0`) with radius as a
//! fraction of the frame's shorter side, so strokes placed on a preview render at the exact
//! same position and relative size on a full-resolution scan.

use crate::Image16;

/// One circular feathered clone stamp in frame-local normalised coordinates.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CloneStamp {
    /// Source patch centre `(u, v)` in `0.0..=1.0`.
    pub src: [f32; 2],
    /// Destination patch centre `(u, v)` in `0.0..=1.0`.
    pub dst: [f32; 2],
    /// Radius as a fraction of `min(width, height)` (`0.001..=0.25` in the UI; larger when
    /// remapped into a zoomed crop of the frame).
    pub radius: f32,
    /// Feather fraction `0.0..=1.0` (`0.0` = hard edge, `1.0` = smooth cosine fade from centre).
    pub feather: f32,
    /// Blend opacity `0.0..=1.0`.
    pub opacity: f32,
}

/// Apply `stamps` in order to `img` (1- or 3-channel 16-bit image).
pub fn apply_stamps(img: &mut Image16, stamps: &[CloneStamp]) {
    if stamps.is_empty() || img.width() == 0 || img.height() == 0 {
        return;
    }
    let w = img.width() as i32;
    let h = img.height() as i32;
    let ch = img.channels() as usize;
    let short_side = w.min(h) as f32;

    for st in stamps {
        let opacity = st.opacity.clamp(0.0, 1.0);
        if opacity <= 0.0 {
            continue;
        }
        // Coordinates may lie outside 0..1 when the image is a crop of the frame (the
        // zoomed preview): a destination off the image is simply not drawn, and a stamp
        // whose source centre is off the image cannot be shown in this crop, so it is
        // skipped rather than smearing the crop's edge pixels into it.
        if !(0.0..=1.0).contains(&st.src[0]) || !(0.0..=1.0).contains(&st.src[1]) {
            continue;
        }
        let rad = (st.radius.max(0.0005) * short_side).max(1.0);
        let r_i = rad.ceil() as i32;
        let sx = (st.src[0] * (w - 1) as f32).round() as i32;
        let sy = (st.src[1] * (h - 1) as f32).round() as i32;
        let dx = (st.dst[0] * (w - 1) as f32).round() as i32;
        let dy = (st.dst[1] * (h - 1) as f32).round() as i32;
        if dx + r_i < 0 || dy + r_i < 0 || dx - r_i >= w || dy - r_i >= h {
            continue;
        }
        let feather = st.feather.clamp(0.0, 1.0);
        let inner = rad * (1.0 - feather);

        // Snapshot source patch so overlapping src/dst stamps do not smear themselves.
        let side = (2 * r_i + 1) as usize;
        let mut patch = vec![0u16; side * side * ch];
        for oy in -r_i..=r_i {
            let py = (sy + oy).clamp(0, h - 1) as u32;
            let row = img.row(py);
            for ox in -r_i..=r_i {
                let px = (sx + ox).clamp(0, w - 1) as usize;
                let dst_o = (((oy + r_i) as usize) * side + (ox + r_i) as usize) * ch;
                patch[dst_o..dst_o + ch].copy_from_slice(&row[px * ch..px * ch + ch]);
            }
        }

        for oy in -r_i..=r_i {
            let ty = dy + oy;
            if ty < 0 || ty >= h {
                continue;
            }
            let row = img.row_mut(ty as u32);
            for ox in -r_i..=r_i {
                let tx = dx + ox;
                if tx < 0 || tx >= w {
                    continue;
                }
                let dist = ((ox * ox + oy * oy) as f32).sqrt();
                if dist > rad {
                    continue;
                }
                let falloff = if dist <= inner || rad <= inner + 1e-5 {
                    1.0
                } else {
                    let t = ((dist - inner) / (rad - inner)).clamp(0.0, 1.0);
                    // Smooth cosine fade (C1 continuous at both inner and outer edges)
                    0.5 * (1.0 + (t * std::f32::consts::PI).cos())
                };
                let alpha = falloff * opacity;
                let po = (((oy + r_i) as usize) * side + (ox + r_i) as usize) * ch;
                let ro = (tx as usize) * ch;
                for c in 0..ch {
                    let sv = f32::from(patch[po + c]);
                    let dv = f32::from(row[ro + c]);
                    row[ro + c] = (dv + (sv - dv) * alpha + 0.5).clamp(0.0, 65535.0) as u16;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clone_stamp_covers_dark_spot_with_feathered_clean_patch() {
        let mut im = Image16::from_vec(64, 64, 3, vec![40_000; 64 * 64 * 3]).unwrap();
        // Place a 5x5 black spot at (32, 32)
        for y in 30..=34 {
            for x in 30..=34 {
                let o = (x * 3) as usize;
                im.row_mut(y)[o..o + 3].fill(1_000);
            }
        }
        let stamp = CloneStamp {
            src: [0.25, 0.25],
            dst: [0.5, 0.5],
            radius: 0.1,
            feather: 0.5,
            opacity: 1.0,
        };
        apply_stamps(&mut im, &[stamp]);
        let center = im.row(32)[32 * 3];
        assert!(
            center.abs_diff(40_000) < 500,
            "expected dark spot covered to ~40000, got {center}"
        );
    }
    fn flat(v: u16) -> Image16 {
        Image16::from_vec(32, 32, 1, vec![v; 32 * 32]).unwrap()
    }

    #[test]
    fn destination_off_the_image_is_not_drawn_on_the_edge() {
        let mut im = flat(10_000);
        im.row_mut(16)[16] = 60_000; // distinctive source pixel
        let stamp = CloneStamp {
            src: [0.5, 0.5],
            dst: [1.6, 0.5], // well right of a zoomed crop
            radius: 0.05,
            feather: 0.0,
            opacity: 1.0,
        };
        let before = im.clone();
        apply_stamps(&mut im, &[stamp]);
        assert_eq!(im, before);
    }

    #[test]
    fn source_off_the_image_skips_the_stamp() {
        let mut im = flat(10_000);
        im.row_mut(0)[31] = 0; // edge pixel a clamped read would smear in
        let stamp = CloneStamp {
            src: [1.4, -0.2],
            dst: [0.5, 0.5],
            radius: 0.1,
            feather: 0.0,
            opacity: 1.0,
        };
        let before = im.clone();
        apply_stamps(&mut im, &[stamp]);
        assert_eq!(im, before);
    }

    #[test]
    fn large_remapped_radius_is_not_capped() {
        // In a zoomed crop a 0.15 stamp can become 0.6 of the crop's short side.
        // 64 × 32 image: 0.6 × 32 ≈ 19 px, where a 0.5 cap would give 16 px.
        let mut im = Image16::from_vec(64, 32, 1, vec![10_000; 64 * 32]).unwrap();
        for y in 0..32 {
            im.row_mut(y)[..20].fill(50_000); // source side
        }
        let stamp = CloneStamp {
            src: [0.0, 0.5],
            dst: [0.5, 0.5],
            radius: 0.6,
            feather: 0.0,
            opacity: 1.0,
        };
        apply_stamps(&mut im, &[stamp]);
        let (dx, dy) = (
            (0.5f32 * 63.0).round() as usize,
            (0.5f32 * 31.0).round() as usize,
        );
        assert_eq!(im.row(dy as u32)[dx + 18], 50_000);
    }
}
