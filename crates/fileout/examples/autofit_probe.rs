//! Debug probe for Auto Fit (`research/frame-finding.md` S3e): runs `fit_zoomed_frame` on
//! dumped zoomed TIFFs and writes a downscaled, log-stretched PNG with the fit drawn in red.
//!
//! `cargo run --release -p fileout --example autofit_probe -- <neg|pos> <out_dir> <tif>...`
use imgproc::Image16;
use imgproc::frames::{Polarity, ZoomFitOptions, fit_zoomed_frame};
use std::path::Path;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let polarity = if args[0] == "pos" {
        Polarity::Positive
    } else {
        Polarity::Negative
    };
    let out_dir = Path::new(&args[1]);
    std::fs::create_dir_all(out_dir).unwrap();
    for p in &args[2..] {
        let img = fileout::load_tiff16(Path::new(p)).unwrap();
        let opts = ZoomFitOptions {
            polarity,
            ..Default::default()
        };
        let t = std::time::Instant::now();
        let fit = fit_zoomed_frame(&img, &opts);
        println!(
            "{p}: {}x{} -> {fit:?} ({:.0} ms)",
            img.width(),
            img.height(),
            t.elapsed().as_secs_f32() * 1000.0
        );
        let s = if std::env::var_os("PROBE_FULL").is_some() {
            1usize
        } else {
            3usize
        };
        let (w, h, ch) = (
            img.width() as usize,
            img.height() as usize,
            img.channels() as usize,
        );
        let (ow, oh) = (w / s, h / s);
        let mut lum = vec![0f32; ow * oh];
        for y in 0..oh {
            let row = img.row((y * s) as u32);
            for x in 0..ow {
                let o = x * s * ch;
                let v = if ch == 3 {
                    (f32::from(row[o]) + f32::from(row[o + 1]) + f32::from(row[o + 2])) / 3.0
                } else {
                    f32::from(row[o])
                };
                lum[y * ow + x] = (v.max(1.0)).ln();
            }
        }
        let mut sorted = lum.clone();
        sorted.sort_by(|a, b| a.total_cmp(b));
        let lo = sorted[sorted.len() / 200];
        let hi = sorted[sorted.len() - 1 - sorted.len() / 200];
        let mut out = vec![0u16; ow * oh * 3];
        for i in 0..ow * oh {
            let v = ((lum[i] - lo) / (hi - lo).max(1e-3)).clamp(0.0, 1.0);
            let q = (v * 65535.0) as u16;
            out[i * 3] = q;
            out[i * 3 + 1] = q;
            out[i * 3 + 2] = q;
        }
        if let Some(f) = fit {
            let (sa, ca) = f.angle_deg.to_radians().sin_cos();
            let n = 4000;
            for side in 0..4 {
                for k in 0..=n {
                    let t = k as f32 / n as f32 - 0.5;
                    let (u, v) = match side {
                        0 => (t * f.w, -0.5 * f.h),
                        1 => (t * f.w, 0.5 * f.h),
                        2 => (-0.5 * f.w, t * f.h),
                        _ => (0.5 * f.w, t * f.h),
                    };
                    let x = (f.cx + u * ca - v * sa) / s as f32;
                    let y = (f.cy + u * sa + v * ca) / s as f32;
                    if x >= 0.0 && y >= 0.0 && (x as usize) < ow && (y as usize) < oh {
                        let i = (y as usize * ow + x as usize) * 3;
                        out[i] = 65535;
                        out[i + 1] = 0;
                        out[i + 2] = 0;
                    }
                }
            }
        }
        let prev = Image16::from_vec(ow as u32, oh as u32, 3, out).unwrap();
        let name = Path::new(p)
            .file_stem()
            .unwrap()
            .to_string_lossy()
            .to_string();
        fileout::formats::save_png(
            &out_dir.join(format!("{name}.png")),
            &prev,
            fileout::OutputDepth::Bits8,
            96,
            None,
        )
        .unwrap();
        if s == 1
            && let Some(f) = fit
        {
            // 8 tiles of TxT at 1:1: corners and side midpoints of the fit.
            let t = 220usize;
            let (sa, ca) = f.angle_deg.to_radians().sin_cos();
            let pts = [
                (-0.5f32, -0.5f32),
                (0.0, -0.5),
                (0.5, -0.5),
                (0.5, 0.0),
                (0.5, 0.5),
                (0.0, 0.5),
                (-0.5, 0.5),
                (-0.5, 0.0),
            ];
            let mut m = vec![0u16; 4 * t * 2 * t * 3];
            for (k, &(a, b)) in pts.iter().enumerate() {
                let (u, v) = (a * f.w, b * f.h);
                let px = (f.cx + u * ca - v * sa) as i64;
                let py = (f.cy + u * sa + v * ca) as i64;
                let (tx, ty) = (k % 4, k / 4);
                for yy in 0..t {
                    for xx in 0..t {
                        let sx = px + xx as i64 - (t / 2) as i64;
                        let sy = py + yy as i64 - (t / 2) as i64;
                        if sx < 0 || sy < 0 || sx >= ow as i64 || sy >= oh as i64 {
                            continue;
                        }
                        let si = (sy as usize * ow + sx as usize) * 3;
                        let di = ((ty * t + yy) * 4 * t + tx * t + xx) * 3;
                        m[di..di + 3].copy_from_slice(&prev.data()[si..si + 3]);
                    }
                }
            }
            let mi = Image16::from_vec((4 * t) as u32, (2 * t) as u32, 3, m).unwrap();
            fileout::formats::save_png(
                &out_dir.join(format!("{name}_tiles.png")),
                &mi,
                fileout::OutputDepth::Bits8,
                96,
                None,
            )
            .unwrap();
        }
    }
}
