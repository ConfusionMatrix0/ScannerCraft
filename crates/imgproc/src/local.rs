//! Helper images shared by sharpening, classic grain reduction and shadow recovery:
//! the grey image, the Gaussian blur of it, and the local min/max image
//! (USM spec §2, grain reduction spec §3, shadow recovery spec §0, color-adjust spec §1.4).
//!
//! Edges: samples outside the image are clamped to the nearest edge
//! pixel [I].

use rayon::prelude::*;

use crate::Image16;

/// Rec. 601 weights (color-adjust spec §1.1).
pub const LUMA: [f32; 3] = [0.299, 0.587, 0.114];

/// Grey image: `(int)(0.299·R + 0.587·G + 0.114·B + 0.5)` in float32, clamped
/// (color-adjust spec §1.4). Grey input is copied.
pub fn grey(img: &Image16) -> Vec<u16> {
    if img.channels() == 1 {
        return img.data().to_vec();
    }
    img.data()
        .par_chunks(3)
        .map(|p| {
            let y =
                LUMA[0] * f32::from(p[0]) + LUMA[1] * f32::from(p[1]) + LUMA[2] * f32::from(p[2]);
            ((y + 0.5) as i32).clamp(0, 65535) as u16
        })
        .collect()
}

/// 1-D factor of the USM kernel (USM spec §2): size `n = min(4·⌈r⌉ + 1, 21)`,
/// `exp(−x²/(2r²))` at offsets centred on the middle tap, normalised.
/// The 2-D kernel is the outer product of this with itself.
pub fn usm_kernel(r: f32) -> Vec<f32> {
    let r = f64::from(r.clamp(0.1, 23.0));
    let n = usm_window(r as f32) as usize;
    let mid = (n as f64 - 1.0) / 2.0;
    normalise((0..n).map(|j| {
        let x = j as f64 - mid;
        (-(x * x) / (2.0 * r * r)).exp()
    }))
}

/// The USM kernel size, which is also its min/max window radius:
/// `clamp(trunc(4·ceilf(r) + 1), 1, 21)` [V].
pub fn usm_window(r: f32) -> u32 {
    ((4.0 * r.clamp(0.1, 23.0).ceil() + 1.0) as i32).clamp(1, 21) as u32
}

/// 1-D factor of the classic grain-reduction kernel (grain reduction spec §3):
/// `R = max(1, round(r))`, size `2R + 1`, `exp(−(i − R)²/(0.5·R²))`, normalised.
pub fn grain_kernel(r: f32) -> Vec<f32> {
    let rr = (f64::from(r.min(23.0)) + 0.5).floor().max(1.0);
    let n = 2 * rr as usize + 1;
    normalise((0..n).map(|i| {
        let d = i as f64 - rr;
        (-(d * d) / (0.5 * rr * rr)).exp()
    }))
}

fn normalise(it: impl Iterator<Item = f64>) -> Vec<f32> {
    let v: Vec<f64> = it.collect();
    let s: f64 = v.iter().sum();
    v.iter().map(|x| (x / s) as f32).collect()
}

/// Separable convolution of a single-channel image, float32 accumulation, rounded half up.
pub fn blur(src: &[u16], w: usize, h: usize, k: &[f32]) -> Vec<u16> {
    if w == 0 || h == 0 {
        return Vec::new();
    }
    let r = (k.len() / 2) as isize;
    let clampx = |x: isize| x.clamp(0, w as isize - 1) as usize;
    let clampy = |y: isize| y.clamp(0, h as isize - 1) as usize;
    let mut tmp = vec![0f32; w * h];
    tmp.par_chunks_mut(w).enumerate().for_each(|(y, row)| {
        let s = &src[y * w..(y + 1) * w];
        for (x, o) in row.iter_mut().enumerate() {
            let mut acc = 0f32;
            for (i, kv) in k.iter().enumerate() {
                acc += kv * f32::from(s[clampx(x as isize + i as isize - r)]);
            }
            *o = acc;
        }
    });
    let mut out = vec![0u16; w * h];
    out.par_chunks_mut(w).enumerate().for_each(|(y, row)| {
        for (x, o) in row.iter_mut().enumerate() {
            let mut acc = 0f32;
            for (i, kv) in k.iter().enumerate() {
                acc += kv * tmp[clampy(y as isize + i as isize - r) * w + x];
            }
            *o = ((acc + 0.5) as i32).clamp(0, 65535) as u16;
        }
    });
    out
}

/// Local minimum and maximum of a single-channel image over a square
/// `(2R + 1) × (2R + 1)` window, computed rows first, then columns [V].
pub fn min_max(src: &[u16], w: usize, h: usize, radius: u32) -> (Vec<u16>, Vec<u16>) {
    if w == 0 || h == 0 {
        return (Vec::new(), Vec::new());
    }
    let r = radius as isize;
    let clampx = |x: isize| x.clamp(0, w as isize - 1) as usize;
    let clampy = |y: isize| y.clamp(0, h as isize - 1) as usize;
    let mut hmin = vec![0u16; w * h];
    let mut hmax = vec![0u16; w * h];
    hmin.par_chunks_mut(w)
        .zip(hmax.par_chunks_mut(w))
        .enumerate()
        .for_each(|(y, (mn, mx))| {
            let s = &src[y * w..(y + 1) * w];
            for x in 0..w {
                let (mut a, mut b) = (u16::MAX, 0u16);
                for d in -r..=r {
                    let v = s[clampx(x as isize + d)];
                    a = a.min(v);
                    b = b.max(v);
                }
                mn[x] = a;
                mx[x] = b;
            }
        });
    let mut omin = vec![0u16; w * h];
    let mut omax = vec![0u16; w * h];
    omin.par_chunks_mut(w)
        .zip(omax.par_chunks_mut(w))
        .enumerate()
        .for_each(|(y, (mn, mx))| {
            for x in 0..w {
                let (mut a, mut b) = (u16::MAX, 0u16);
                for d in -r..=r {
                    let i = clampy(y as isize + d) * w + x;
                    a = a.min(hmin[i]);
                    b = b.max(hmax[i]);
                }
                mn[x] = a;
                mx[x] = b;
            }
        });
    (omin, omax)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grey_weights() {
        let im = Image16::from_vec(1, 1, 3, vec![65535, 0, 0]).unwrap();
        assert_eq!(grey(&im), vec![(0.299f32 * 65535.0 + 0.5) as u16]);
    }

    #[test]
    fn kernel_sizes() {
        assert_eq!(usm_window(1.0), 5);
        assert_eq!(usm_window(1.2), 9);
        assert_eq!(usm_window(10.0), 21);
        assert_eq!(usm_kernel(1.0).len(), 5);
        assert_eq!(grain_kernel(1.0).len(), 3);
        // grain kernel at R = 1: weights 1 : e^-2 (σ = R/2)
        let k = grain_kernel(1.0);
        assert!((k[0] / k[1] - (-2f32).exp()).abs() < 1e-6);
        assert!((usm_kernel(1.0).iter().sum::<f32>() - 1.0).abs() < 1e-6);
    }

    #[test]
    fn blur_keeps_flat_and_minmax_finds_spike() {
        let (w, h) = (9, 7);
        let flat = vec![1234u16; w * h];
        assert_eq!(blur(&flat, w, h, &usm_kernel(1.0)), flat);
        let mut s = vec![100u16; w * h];
        s[3 * w + 4] = 900;
        let (mn, mx) = min_max(&s, w, h, 1);
        assert_eq!(mx[2 * w + 3], 900);
        assert_eq!(mx[2 * w + 2], 100);
        assert!(mn.iter().all(|&v| v == 100));
    }
}
