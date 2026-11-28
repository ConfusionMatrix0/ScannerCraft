//! Color management over LittleCMS 2 (`research/color-management.md`, "CMS spec").
//!
//! With the same profiles, intent and flags the output matches other LittleCMS programs
//! up to the library version (CMS spec §0, Q5).
//!
//! No vendor profiles are used (CMS spec §3): profiles come from the user (ICC files,
//! e.g. our own IT8-built scanner profile) or are built here from published color-space
//! definitions.

use std::path::Path;

use imgproc::Image16;
use lcms2::{CIExyY, CIExyYTRIPLE, Flags, Intent, PixelFormat, Profile, ToneCurve, Transform};

pub mod it8;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("profile: {0}")]
    Profile(String),
    #[error("transform: {0}")]
    Transform(String),
    #[error("I/O: {0}")]
    Io(#[from] std::io::Error),
}

/// Where a profile comes from.
#[derive(Debug, Clone, PartialEq)]
pub enum ProfileSource {
    /// sRGB (IEC 61966-2-1), built by LittleCMS.
    Srgb,
    /// Adobe RGB (1998) built from the published specification (D65 white,
    /// primaries R(0.64, 0.33), G(0.21, 0.71), B(0.15, 0.06), gamma 563/256 ≈ 2.19921875).
    /// Used as the input color space after negative inversion (CMS spec §4.1).
    AdobeRgb1998,
    /// sRGB primaries and D65 white with a linear (gamma 1.0) response.
    LinearSrgb,
    /// sRGB primaries and D65 white with a pure power-law response, e.g. 2.2.
    GammaSrgb(f64),
    /// Grey with D65 white and a linear (gamma 1.0) response; embedded in grey RAW files.
    LinearGray,
    /// Grey with D65 white and a pure power-law response, e.g. 2.2 (working space for grey scans).
    GammaGray(f64),
    /// An ICC profile's bytes.
    Icc(Vec<u8>),
}

impl ProfileSource {
    pub fn from_file(path: &Path) -> Result<Self, Error> {
        Ok(ProfileSource::Icc(std::fs::read(path)?))
    }

    fn open(&self) -> Result<Profile, Error> {
        let rgb = |prim: CIExyYTRIPLE, gamma: f64| -> Result<Profile, Error> {
            let white = CIExyY {
                x: 0.3127,
                y: 0.3290,
                Y: 1.0,
            };
            let curve = ToneCurve::new(gamma);
            Profile::new_rgb(&white, &prim, &[&curve, &curve, &curve])
                .map_err(|e| Error::Profile(e.to_string()))
        };
        let srgb_prim = CIExyYTRIPLE {
            Red: CIExyY {
                x: 0.64,
                y: 0.33,
                Y: 1.0,
            },
            Green: CIExyY {
                x: 0.30,
                y: 0.60,
                Y: 1.0,
            },
            Blue: CIExyY {
                x: 0.15,
                y: 0.06,
                Y: 1.0,
            },
        };
        let adobe_prim = CIExyYTRIPLE {
            Red: CIExyY {
                x: 0.64,
                y: 0.33,
                Y: 1.0,
            },
            Green: CIExyY {
                x: 0.21,
                y: 0.71,
                Y: 1.0,
            },
            Blue: CIExyY {
                x: 0.15,
                y: 0.06,
                Y: 1.0,
            },
        };
        match self {
            ProfileSource::Srgb => Ok(Profile::new_srgb()),
            ProfileSource::AdobeRgb1998 => rgb(adobe_prim, 563.0 / 256.0),
            ProfileSource::LinearSrgb => rgb(srgb_prim, 1.0),
            ProfileSource::GammaSrgb(g) => rgb(srgb_prim, *g),
            ProfileSource::LinearGray => Profile::new_gray(
                &CIExyY {
                    x: 0.3127,
                    y: 0.3290,
                    Y: 1.0,
                },
                &ToneCurve::new(1.0),
            )
            .map_err(|e| Error::Profile(e.to_string())),
            ProfileSource::GammaGray(g) => Profile::new_gray(
                &CIExyY {
                    x: 0.3127,
                    y: 0.3290,
                    Y: 1.0,
                },
                &ToneCurve::new(*g),
            )
            .map_err(|e| Error::Profile(e.to_string())),
            ProfileSource::Icc(b) => Profile::new_icc(b).map_err(|e| Error::Profile(e.to_string())),
        }
    }

    /// Our working space for processed output, and the profile embedded in it when no
    /// output profile is chosen: sRGB for color, grey with D65 white and gamma 2.2 for grey
    /// (CMS spec §4.4 rule 2 embeds the working grey profile; file output spec §5e).
    /// [I] our choice: gamma 2.2 matches
    /// how the Picture Settings stage treats grey (color adjust spec §3a).
    pub fn working(grey: bool) -> Self {
        if grey {
            ProfileSource::GammaGray(2.2)
        } else {
            ProfileSource::Srgb
        }
    }

    /// True when the profile describes grey data (needed for a one-channel image; CMS spec
    /// §2.1 converts grey16 → grey16 only).
    pub fn is_gray(&self) -> Result<bool, Error> {
        Ok(self.open()?.color_space() == lcms2::ColorSpaceSignature::GrayData)
    }

    /// The profile as ICC bytes, for embedding in the output file.
    pub fn icc_bytes(&self) -> Result<Vec<u8>, Error> {
        match self {
            ProfileSource::Icc(b) => Ok(b.clone()),
            other => other
                .open()?
                .icc()
                .map_err(|e| Error::Profile(e.to_string())),
        }
    }
}

/// Settings (CMS spec §1).
#[derive(Debug, Clone, PartialEq)]
pub struct CmsSettings {
    pub input: ProfileSource,
    pub output: ProfileSource,
    /// Optional proofing profile (soft-proofing when the chain has two profiles).
    pub proofing: Option<ProfileSource>,
    /// 0 perceptual, 1 relative colorimetric, 2 saturation, 3 absolute colorimetric.
    pub intent: u8,
    /// Rendering quality 0..3; 2 selects the high-resolution precalculation.
    pub quality: u8,
    /// Black-point compensation (effective only with quality 2 or soft-proofing, as in the
    /// original; CMS spec §2).
    pub black_point_compensation: bool,
}

impl Default for CmsSettings {
    fn default() -> Self {
        Self {
            input: ProfileSource::Srgb,
            output: ProfileSource::Srgb,
            proofing: None,
            intent: 0,
            quality: 2,
            black_point_compensation: false,
        }
    }
}

fn intent(v: u8) -> Intent {
    match v {
        1 => Intent::RelativeColorimetric,
        2 => Intent::Saturation,
        3 => Intent::AbsoluteColorimetric,
        _ => Intent::Perceptual,
    }
}

impl CmsSettings {
    /// Transform flag bits, LittleCMS values (CMS spec §2): low-res precalculation
    /// (0x0800), replaced by high-res (0x0400) at quality 2; soft-proofing (0x4000) with a
    /// proofing profile; black-point compensation (0x2000) only with high-res or
    /// soft-proofing.
    pub fn flag_bits(&self) -> u32 {
        let proofing = self.proofing.is_some();
        let mut f = if self.quality == 2 { 0x0400 } else { 0x0800 };
        if proofing {
            f |= 0x4000;
        }
        if self.black_point_compensation && (self.quality == 2 || proofing) {
            f |= 0x2000;
        }
        f
    }

    fn flags(&self) -> Flags {
        let b = self.flag_bits();
        let mut f = if b & 0x0400 != 0 {
            Flags::HIGHRES_PRECALC
        } else {
            Flags::LOWRES_PRECALC
        };
        if b & 0x4000 != 0 {
            f = f | Flags::SOFT_PROOFING;
        }
        if b & 0x2000 != 0 {
            f = f | Flags::BLACKPOINT_COMPENSATION;
        }
        f
    }

    /// Convert an RGB or grey 16-bit image (CMS spec §2.1: RGB16 → RGB16, grey16 → grey16).
    /// Identical input and output profiles give a copy.
    pub fn apply(&self, img: &Image16) -> Result<Image16, Error> {
        if img.channels() != 3 && img.channels() != 1 {
            return Err(Error::Transform(format!(
                "unsupported channel count {} (expected 1 or 3)",
                img.channels()
            )));
        }
        if self.input == self.output && self.proofing.is_none() {
            return Ok(img.clone());
        }
        let pin = self.input.open()?;
        let pout = self.output.open()?;
        let fmt = if img.channels() == 3 {
            PixelFormat::RGB_16
        } else {
            PixelFormat::GRAY_16
        };
        let terr = |e: lcms2::Error| Error::Transform(e.to_string());
        let mut out = img.clone();
        if img.channels() == 3 {
            let t: Transform<[u16; 3], [u16; 3]> = match &self.proofing {
                Some(p) => Transform::new_proofing(
                    &pin,
                    fmt,
                    &pout,
                    fmt,
                    &p.open()?,
                    intent(self.intent),
                    Intent::RelativeColorimetric,
                    self.flags(),
                )
                .map_err(terr)?,
                None => {
                    Transform::new_flags(&pin, fmt, &pout, fmt, intent(self.intent), self.flags())
                        .map_err(terr)?
                }
            };
            let (src, _) = img.data().as_chunks::<3>();
            let (dst, _) = out.data_mut().as_chunks_mut::<3>();
            t.transform_pixels(src, dst);
        } else {
            let t: Transform<u16, u16> = match &self.proofing {
                Some(p) => Transform::new_proofing(
                    &pin,
                    fmt,
                    &pout,
                    fmt,
                    &p.open()?,
                    intent(self.intent),
                    Intent::RelativeColorimetric,
                    self.flags(),
                )
                .map_err(terr)?,
                None => {
                    Transform::new_flags(&pin, fmt, &pout, fmt, intent(self.intent), self.flags())
                        .map_err(terr)?
                }
            };
            t.transform_pixels(img.data(), out.data_mut());
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grey_and_rgb_profiles_are_told_apart() {
        assert!(!ProfileSource::Srgb.is_gray().unwrap());
        let curve = lcms2::ToneCurve::new(2.2);
        let grey = Profile::new_gray(
            &lcms2::CIExyY {
                x: 0.3127,
                y: 0.3290,
                Y: 1.0,
            },
            &curve,
        )
        .unwrap()
        .icc()
        .unwrap();
        assert!(ProfileSource::Icc(grey).is_gray().unwrap());
    }

    #[test]
    fn same_profile_is_copy() {
        let im = Image16::from_vec(1, 1, 3, vec![1, 2, 3]).unwrap();
        assert_eq!(CmsSettings::default().apply(&im).unwrap(), im);
    }

    #[test]
    fn linear_to_srgb_brightens_mid_grey() {
        let im =
            Image16::from_vec(2, 1, 3, vec![13107, 13107, 13107, 65535, 65535, 65535]).unwrap();
        let s = CmsSettings {
            input: ProfileSource::LinearSrgb,
            output: ProfileSource::Srgb,
            intent: 1,
            ..Default::default()
        };
        let out = s.apply(&im).unwrap();
        // linear 0.2 → sRGB ≈ 0.4845
        let v = f64::from(out.data()[0]) / 65535.0;
        assert!((v - 0.4845).abs() < 0.01, "{v}");
        assert!(out.data()[3] > 65000);
    }

    #[test]
    fn flags_follow_the_original() {
        let mut s = CmsSettings {
            black_point_compensation: true,
            quality: 1,
            ..Default::default()
        };
        assert_eq!(s.flag_bits(), 0x0800);
        s.quality = 2;
        assert_eq!(s.flag_bits(), 0x0400 | 0x2000);
        s.quality = 1;
        s.proofing = Some(ProfileSource::Srgb);
        assert_eq!(s.flag_bits(), 0x0800 | 0x4000 | 0x2000);
        // Verify soft-proofing transform constructs and runs cleanly.
        let im = Image16::from_vec(1, 1, 3, vec![32768, 32768, 32768]).unwrap();
        assert!(s.apply(&im).is_ok());
    }

    #[test]
    fn built_in_profiles_serialise() {
        assert!(ProfileSource::Srgb.icc_bytes().unwrap().len() > 128);
        assert!(ProfileSource::AdobeRgb1998.icc_bytes().unwrap().len() > 128);
        assert!(ProfileSource::GammaSrgb(2.2).icc_bytes().unwrap().len() > 128);
        assert!(ProfileSource::LinearGray.is_gray().unwrap());
        assert!(ProfileSource::LinearGray.icc_bytes().unwrap().len() > 128);
    }

    #[test]
    fn adobe_rgb_to_srgb_transform_succeeds() {
        // Pure Adobe RGB green (0, 65535, 0) is wider gamut than sRGB and clips cleanly.
        let im = Image16::from_vec(1, 1, 3, vec![0, 65535, 0]).unwrap();
        let s = CmsSettings {
            input: ProfileSource::AdobeRgb1998,
            output: ProfileSource::Srgb,
            intent: 1,
            ..Default::default()
        };
        let out = s.apply(&im).unwrap();
        assert_eq!(out.data()[1], 65535);
    }
}
