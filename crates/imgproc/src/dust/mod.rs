//! Infrared dust and scratch removal.
//!
//! Implements `research/infrared-dust-removal.md` ("dust spec" below). Stages:
//! registration (§1) → parameters (§3) → detection (§4) → gain correction and labels
//! (§5) → region growing (§5.3) → mask extension (§5.5) → onion-peel inpainting (§6) →
//! user region mask (§6.4).
//!
//! The input is expected in linear transmission space (a raw scan), so the default tone
//! curves are identity. Run it before negative inversion or other tone work.

pub mod detect;
pub mod inpaint;
pub mod leak;
pub mod params;
pub mod register;

pub use detect::{Curves, label};
pub use params::{FilmMode, Params, Repair, Settings};
pub use register::Registration;

use log::info;

use crate::Image16;

#[derive(Debug, PartialEq, Eq)]
pub enum Error {
    /// RGB must be 3-channel, IR 1-channel, same size.
    Shape,
    /// No IR offset could be found; supply one manually (§1 step 1).
    NoRegistration,
    /// The region mask does not match the image size.
    RegionSize,
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Error::Shape => "RGB must be 3-channel and IR 1-channel, with the same size",
            Error::NoRegistration => "could not align the infrared plane; give an offset",
            Error::RegionSize => "region mask size does not match the image",
        })
    }
}

impl std::error::Error for Error {}

/// Restrict the result to a region (§6.4): `inside[i]` is true for pixels the filter may
/// change; `invert` swaps the meaning.
pub struct Region<'a> {
    pub inside: &'a [bool],
    pub invert: bool,
}

/// Result of a dust-removal run.
pub struct Cleaned {
    pub image: Image16,
    /// Label map after detection (§5.4), before mask extension; for display.
    pub labels: Vec<u8>,
    /// IR offset used.
    pub offset: (i32, i32),
    /// Number of pixels classed as defects (label 4) before extension.
    pub defects: usize,
}

/// Remove dust from `rgb` using the infrared plane `ir`.
pub fn remove(
    rgb: &Image16,
    ir: &Image16,
    set: &Settings,
    curves: &Curves,
    region: Option<Region<'_>>,
) -> Result<Cleaned, Error> {
    remove_with_scan(rgb, None, ir, set, curves, region)
}

/// As [`remove`], with the raw scan before any color stage (linear, 65535 = clear film).
/// When given, it is used for registration (§1) and the Kodachrome fit (§2a) instead of
/// `rgb` mapped back through `curves`; a color stage between them (our slide film color)
/// would otherwise shift both.
pub fn remove_with_scan(
    rgb: &Image16,
    scan: Option<&Image16>,
    ir: &Image16,
    set: &Settings,
    curves: &Curves,
    region: Option<Region<'_>>,
) -> Result<Cleaned, Error> {
    let scan = scan
        .filter(|s| s.channels() == 3 && s.width() == rgb.width() && s.height() == rgb.height());
    if rgb.channels() != 3
        || ir.channels() != 1
        || rgb.width() != ir.width()
        || rgb.height() != ir.height()
    {
        return Err(Error::Shape);
    }
    let (w, h) = (rgb.width() as usize, rgb.height() as usize);
    if w == 0 || h == 0 {
        return Ok(Cleaned {
            image: rgb.clone(),
            labels: Vec::new(),
            offset: set.offset.unwrap_or((0, 0)),
            defects: 0,
        });
    }
    if let Some(r) = &region
        && r.inside.len() != w * h
    {
        return Err(Error::RegionSize);
    }

    // raw transmission: encoded data mapped back through the to-linear tables (the
    // inverse of the inversion or gamma curve); used by §1 step 2 and by §2a
    let kodachrome = set.mode == FilmMode::Kodachrome;
    let raw;
    let raw_rgb = if let Some(s) = scan {
        s
    } else if curves.is_identity() || (set.offset.is_some() && !kodachrome) {
        rgb
    } else {
        let mut d = rgb.data().to_vec();
        for px in d.chunks_mut(3) {
            for (c, v) in px.iter_mut().enumerate() {
                *v = curves.to_linear[c][*v as usize];
            }
        }
        raw = Image16::from_vec(rgb.width(), rgb.height(), 3, d).expect("same size");
        &raw
    };

    // §1 registration, on the infrared as scanned (§2a removes the picture it matches on)
    let offset = match set.offset {
        Some(o) => o,
        None => {
            let r = register::register(raw_rgb, ir, set.dpi, set.search)
                .ok_or(Error::NoRegistration)?;
            (r.dx, r.dy)
        }
    };
    let mut ir_reg = register::shift(ir, offset.0, offset.1);

    // §2a Kodachrome: divide the picture's own infrared absorption out of the infrared
    // and scale §4 detection tolerance locally by the noise-amplification gain (Q2).
    let mut tol_scale_q8: Option<Vec<u16>> = None;
    if kodachrome {
        match leak::fit(raw_rgb.data(), &ir_reg, w, h) {
            Some(f) => {
                info!(
                    "dust: Kodachrome infrared fit {:.4} {:.4} {:.4} (offset {:.4}, sigma {:.4})",
                    f.coef[0], f.coef[1], f.coef[2], f.offset, f.sigma
                );
                let (corrected, gain_q8) = leak::correct_with_gain(raw_rgb.data(), &ir_reg, &f);
                ir_reg = corrected;
                tol_scale_q8 = Some(gain_q8);
            }
            None => info!("dust: Kodachrome infrared fit failed; infrared used as scanned"),
        }
    }

    // §3–§5.3
    let p = Params::derive(set);
    info!(
        "dust: offset {offset:?}, r = {:.2} px, window {}², tol {}",
        p.r,
        2 * p.w + 1,
        p.tol
    );
    let det = detect::detect_and_correct_with_tol_scale(
        rgb.data(),
        &ir_reg,
        tol_scale_q8.as_deref(),
        w,
        h,
        &p,
        curves,
    );
    let defects = det.labels.iter().filter(|&&l| l == label::INPAINT).count();

    // §5.5 mask, §6 inpainting (or diagnostic red overlay for Repair::Mark)
    let mut data = match set.repair {
        Repair::Mark => {
            let mut marked = rgb.data().to_vec();
            let mask = detect::extend_mask(&det.labels, w, h, set.extension);
            for (i, (&m, &lbl)) in mask.iter().zip(det.labels.iter()).enumerate() {
                if m != 0 || lbl == label::INPAINT {
                    marked[3 * i] = u16::MAX;
                    marked[3 * i + 1] = 0;
                    marked[3 * i + 2] = 0;
                }
            }
            marked
        }
        Repair::Inpaint => {
            let mut d = det.rgb;
            let mut mask = detect::extend_mask(&det.labels, w, h, set.extension);
            inpaint::onion_peel(&mut d, &mut mask, w, h, p.inpaint_r);
            d
        }
        Repair::GainOnly => det.rgb,
    };

    // §6.4 user region
    if let Some(r) = region {
        let src = rgb.data();
        for (i, &inside) in r.inside.iter().enumerate() {
            if inside == r.invert {
                data[3 * i..3 * i + 3].copy_from_slice(&src[3 * i..3 * i + 3]);
            }
        }
    }

    let image = Image16::from_vec(rgb.width(), rgb.height(), 3, data).expect("same size");
    Ok(Cleaned {
        image,
        labels: det.labels,
        offset,
        defects,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A smooth, slightly textured frame with a dust speck visible in both RGB and IR.
    fn scene() -> (Image16, Image16, usize) {
        let (w, h) = (64u32, 64u32);
        let mut rgb = Vec::new();
        let mut ir = Vec::new();
        for y in 0..h {
            for x in 0..w {
                let base = 20000 + x as u16 * 150 + y as u16 * 50;
                rgb.extend([base, base / 2, base / 3]);
                ir.push(45000);
            }
        }
        // a 3×3 speck: opaque in IR, dark in RGB
        let centre = (32 * w + 32) as usize;
        for dy in -1i32..=1 {
            for dx in -1i32..=1 {
                let i = (centre as i32 + dy * w as i32 + dx) as usize;
                ir[i] = 5000;
                for c in 0..3 {
                    rgb[3 * i + c] = 300;
                }
            }
        }
        (
            Image16::from_vec(w, h, 3, rgb).unwrap(),
            Image16::from_vec(w, h, 1, ir).unwrap(),
            centre,
        )
    }

    #[test]
    fn speck_is_removed() {
        let (rgb, ir, c) = scene();
        let set = Settings {
            dpi: 300,
            offset: Some((0, 0)),
            ..Settings::default()
        };
        let out = remove(&rgb, &ir, &set, &Curves::identity(), None).unwrap();
        assert!(out.defects >= 9);
        let v = out.image.data()[3 * c];
        let expect = 20000 + 32 * 150 + 32 * 50;
        assert!(v.abs_diff(expect) < 400, "got {v}, expected about {expect}");
    }

    #[test]
    fn region_mask_keeps_outside_pixels() {
        let (rgb, ir, c) = scene();
        let set = Settings {
            dpi: 300,
            offset: Some((0, 0)),
            ..Settings::default()
        };
        let inside = vec![false; 64 * 64];
        let out = remove(
            &rgb,
            &ir,
            &set,
            &Curves::identity(),
            Some(Region {
                inside: &inside,
                invert: false,
            }),
        )
        .unwrap();
        assert_eq!(out.image.data()[3 * c], 300);
    }

    #[test]
    fn shape_is_checked() {
        let (rgb, _, _) = scene();
        assert_eq!(
            remove(&rgb, &rgb, &Settings::default(), &Curves::identity(), None).err(),
            Some(Error::Shape)
        );
    }
}
