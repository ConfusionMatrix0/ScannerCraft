//! Onion-peel inpainting (dust spec §6).
//!
//! Deterministic, single-threaded, raster order, updates in place (§6.3).

use super::detect::label;

const SOURCE: u8 = 255;

/// Kernel weight at Chebyshev distance `d` (§6.2); the centre weight is 0.
fn weight(r: i32, d: i32) -> u32 {
    if d == 0 {
        0
    } else {
        ((r + 1 - d) * (r + 1 - d)) as u32
    }
}

/// Count clean labels in the (2R+1)² window around `i`.
fn clean_neighbours(mask: &[u8], w: usize, h: usize, x: usize, y: usize, r: i32) -> u32 {
    let mut c = 0;
    for oy in -r..=r {
        let ny = y as i32 + oy;
        if ny < 0 || ny as usize >= h {
            continue;
        }
        for ox in -r..=r {
            let nx = x as i32 + ox;
            if nx < 0 || nx as usize >= w {
                continue;
            }
            if label::is_clean(mask[ny as usize * w + nx as usize]) {
                c += 1;
            }
        }
    }
    c
}

/// Fill defect pixels of `rgb` (pixel-interleaved, 3 channels) according to `mask`.
/// `mask` is updated: filled pixels become clean (0).
pub fn onion_peel(rgb: &mut [u16], mask: &mut [u8], w: usize, h: usize, r: i32) {
    let defects: Vec<usize> = (0..w * h).filter(|&i| label::is_defect(mask[i])).collect();
    if defects.is_empty() {
        return;
    }
    let mut work = vec![SOURCE; w * h];
    let mut first = true;
    let mut prev: Option<(usize, usize)> = None;
    let side = 2 * r + 1;
    let kernel: Vec<(i32, i32, u32)> = (-r..=r)
        .flat_map(|oy| (-r..=r).map(move |ox| (ox, oy)))
        .map(|(ox, oy)| (ox, oy, weight(r, ox.abs().max(oy.abs()))))
        .filter(|k| k.2 > 0)
        .collect();

    loop {
        // ---- statistics / round setup ----
        let (mut good, mut boundary, mut interior) = (0usize, 0usize, 0usize);
        for (i, wk) in work.iter_mut().enumerate() {
            if !label::is_defect(mask[i]) {
                *wk = SOURCE;
                good += 1;
            }
        }
        for &i in &defects {
            if !label::is_defect(mask[i]) {
                continue;
            }
            let c = clean_neighbours(mask, w, h, i % w, i / w, r);
            if first {
                work[i] = (200 - c.min(48)) as u8;
            } else {
                work[i] = if c > 0 { 199 } else { 200 };
            }
            if c > 0 {
                boundary += 1;
            } else {
                interior += 1;
            }
        }
        if boundary + interior == 0 || good == 0 {
            break;
        }
        if !first && prev == Some((boundary, interior)) {
            break;
        }
        prev = Some((boundary, interior));

        // ---- peel passes ----
        let targets: Vec<u8> = if first {
            (152..=199).collect()
        } else {
            vec![199]
        };
        debug_assert!(!first || targets.len() == (side * side - 1) as usize);
        for v in targets {
            for &i in &defects {
                if work[i] != v {
                    continue;
                }
                let (x, y) = ((i % w) as i32, (i / w) as i32);
                let mut s = [0u32; 3];
                let mut wt = 0u32;
                for &(ox, oy, k) in &kernel {
                    let (nx, ny) = (x + ox, y + oy);
                    if nx < 0 || ny < 0 || nx as usize >= w || ny as usize >= h {
                        continue;
                    }
                    let j = ny as usize * w + nx as usize;
                    if work[j] != SOURCE {
                        continue;
                    }
                    wt += k;
                    for c in 0..3 {
                        s[c] += k * u32::from(rgb[3 * j + c]);
                    }
                }
                if wt > 0 {
                    // integer division, truncating (§6.3)
                    for (c, &sum) in s.iter().enumerate() {
                        rgb[3 * i + c] = sum.checked_div(wt).unwrap_or(0) as u16;
                    }
                    work[i] = SOURCE;
                    mask[i] = label::NONE;
                }
            }
        }
        if interior == 0 {
            break;
        }
        first = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kernel_matches_spec_r3() {
        let row: Vec<u32> = (-3..=3).map(|x: i32| weight(3, x.abs().max(1))).collect();
        assert_eq!(row, vec![1, 4, 9, 9, 9, 4, 1]);
        assert_eq!(weight(3, 0), 0);
    }

    #[test]
    fn fills_a_hole_in_a_flat_field() {
        let (w, h) = (20, 20);
        let mut rgb = vec![1000u16; w * h * 3];
        let mut mask = vec![label::NONE; w * h];
        for y in 8..12 {
            for x in 8..12 {
                let i = y * w + x;
                rgb[3 * i] = 0;
                rgb[3 * i + 1] = 65535;
                mask[i] = label::INPAINT;
            }
        }
        onion_peel(&mut rgb, &mut mask, w, h, 3);
        assert!(rgb.iter().all(|&v| v == 1000));
        assert!(mask.iter().all(|&m| m == label::NONE));
    }

    #[test]
    fn fills_a_gradient_smoothly() {
        let (w, h) = (30, 10);
        let mut rgb: Vec<u16> = (0..w * h).flat_map(|i| [(i % w) as u16 * 100; 3]).collect();
        let truth = rgb.clone();
        let mut mask = vec![label::NONE; w * h];
        for y in 3..7 {
            for x in 14..16 {
                mask[y * w + x] = label::INPAINT;
                rgb[3 * (y * w + x)] = 0;
            }
        }
        onion_peel(&mut rgb, &mut mask, w, h, 3);
        let i = 5 * w + 15;
        assert!(rgb[3 * i].abs_diff(truth[3 * i]) <= 100);
    }
}
