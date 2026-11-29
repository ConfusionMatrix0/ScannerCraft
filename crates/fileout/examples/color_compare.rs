//! Diagnostic: compare two renderings of the same frame (pixel-aligned, sRGB) in CIELAB,
//! binned by hue of the reference (negative spec Q9, blue saturation).
//!
//! `cargo run --release -p fileout --example color_compare -- <reference.tif> <ours.tif> [block]`
use std::path::Path;

fn srgb_to_lab(rgb: [f32; 3]) -> [f32; 3] {
    let lin = rgb.map(|v| {
        if v <= 0.04045 {
            v / 12.92
        } else {
            ((v + 0.055) / 1.055).powf(2.4)
        }
    });
    let x = 0.4124 * lin[0] + 0.3576 * lin[1] + 0.1805 * lin[2];
    let y = 0.2126 * lin[0] + 0.7152 * lin[1] + 0.0722 * lin[2];
    let z = 0.0193 * lin[0] + 0.1192 * lin[1] + 0.9505 * lin[2];
    let f = |t: f32| {
        if t > 0.008856 {
            t.cbrt()
        } else {
            7.787 * t + 16.0 / 116.0
        }
    };
    let (fx, fy, fz) = (f(x / 0.9505), f(y), f(z / 1.089));
    [116.0 * fy - 16.0, 500.0 * (fx - fy), 200.0 * (fy - fz)]
}

fn block_means(
    img: &imgproc::Image16,
    b: usize,
    dx: i64,
    dy: i64,
) -> (usize, usize, Vec<[f32; 3]>) {
    let (w, h) = (img.width() as usize, img.height() as usize);
    let (bw, bh) = (w / b - 2, h / b - 2);
    let mut out = vec![[0f32; 3]; bw * bh];
    for by in 0..bh {
        for bx in 0..bw {
            let mut acc = [0f32; 3];
            for y in 0..b {
                let sy = ((by + 1) * b + y) as i64 + dy;
                let row = img.row(sy as u32);
                for x in 0..b {
                    let sx = (((bx + 1) * b + x) as i64 + dx) as usize;
                    for c in 0..3 {
                        acc[c] += f32::from(row[sx * 3 + c]);
                    }
                }
            }
            let n = (b * b) as f32 * 65535.0;
            out[by * bw + bx] = acc.map(|v| v / n);
        }
    }
    (bw, bh, out)
}

fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let r = fileout::load_tiff16(Path::new(&a[0])).unwrap();
    let o = fileout::load_tiff16(Path::new(&a[1])).unwrap();
    let b: usize = a.get(2).map_or(8, |s| s.parse().unwrap());
    // best integer offset of ours against the reference (luminance SSD on 4 px blocks)
    let mut best = (0i64, 0i64, f32::INFINITY);
    let (_, _, rm) = block_means(&r, 4, 0, 0);
    for dy in -4..=4 {
        for dx in -4..=4 {
            let (_, _, om) = block_means(&o, 4, dx, dy);
            let n = rm.len().min(om.len());
            let e: f32 = (0..n)
                .map(|i| {
                    let d = (rm[i][0] + rm[i][1] + rm[i][2]) - (om[i][0] + om[i][1] + om[i][2]);
                    d * d
                })
                .sum();
            if e < best.2 {
                best = (dx, dy, e);
            }
        }
    }
    println!("offset of ours: ({}, {})", best.0, best.1);
    let (bw, _, rm) = block_means(&r, b, 0, 0);
    let (bw2, _, om) = block_means(&o, b, best.0, best.1);
    assert_eq!(bw, bw2);
    let n = rm.len().min(om.len());
    // hue bins of the reference, 30° wide, pixels with chroma > 6
    let mut bins = vec![(0usize, [0f64; 6]); 12];
    let mut all = [0f64; 6];
    for i in 0..n {
        let lr = srgb_to_lab(rm[i]);
        let lo = srgb_to_lab(om[i]);
        for k in 0..3 {
            all[k] += f64::from(lr[k]);
            all[k + 3] += f64::from(lo[k]);
        }
        let cr = lr[1].hypot(lr[2]);
        if cr < 6.0 || lr[0] < 8.0 || lr[0] > 95.0 {
            continue;
        }
        let hue = lr[2].atan2(lr[1]).to_degrees().rem_euclid(360.0);
        let bi = (hue / 30.0) as usize % 12;
        let co = lo[1].hypot(lo[2]);
        let ho = lo[2].atan2(lo[1]).to_degrees().rem_euclid(360.0);
        let mut dh = ho - hue;
        if dh > 180.0 {
            dh -= 360.0;
        }
        if dh < -180.0 {
            dh += 360.0;
        }
        let e = &mut bins[bi];
        e.0 += 1;
        e.1[0] += f64::from(lr[0]);
        e.1[1] += f64::from(cr);
        e.1[2] += f64::from(lo[0]);
        e.1[3] += f64::from(co);
        e.1[4] += f64::from(dh);
        e.1[5] += f64::from(co / cr);
    }
    // gray-axis balance: mean a*, b* per reference L* band (all blocks)
    let mut lb = vec![(0usize, [0f64; 6]); 10];
    for i in 0..n {
        let lr = srgb_to_lab(rm[i]);
        let lo = srgb_to_lab(om[i]);
        let k = ((lr[0] / 10.0) as usize).min(9);
        lb[k].0 += 1;
        for j in 0..3 {
            lb[k].1[j] += f64::from(lr[j]);
            lb[k].1[j + 3] += f64::from(lo[j]);
        }
    }
    println!("L band  n     ref L a* b*        ours L a* b*");
    for (k, (cnt, s)) in lb.iter().enumerate() {
        if *cnt < 20 {
            continue;
        }
        let c = *cnt as f64;
        println!(
            "{:2}-{:3} {:6}  {:5.1} {:+5.1} {:+5.1}   {:5.1} {:+5.1} {:+5.1}",
            k * 10,
            k * 10 + 10,
            cnt,
            s[0] / c,
            s[1] / c,
            s[2] / c,
            s[3] / c,
            s[4] / c,
            s[5] / c
        );
    }
    let nn = n as f64;
    println!(
        "mean Lab  ref {:.1} {:+.1} {:+.1}   ours {:.1} {:+.1} {:+.1}",
        all[0] / nn,
        all[1] / nn,
        all[2] / nn,
        all[3] / nn,
        all[4] / nn,
        all[5] / nn
    );
    println!("hue bin   n     L ref  C ref | L ours C ours | dHue  C ratio");
    for (k, (cnt, s)) in bins.iter().enumerate() {
        if *cnt < 20 {
            continue;
        }
        let c = *cnt as f64;
        println!(
            "{:3}-{:3} {:6}  {:5.1} {:5.1} | {:5.1} {:5.1} | {:+5.1} {:5.2}",
            k * 30,
            k * 30 + 30,
            cnt,
            s[0] / c,
            s[1] / c,
            s[2] / c,
            s[3] / c,
            s[4] / c,
            s[5] / c
        );
    }
}
