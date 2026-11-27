//! Slide film color from the film's dye spectra (color adjust spec §3b).
//!
//! A scanner sees a slide through three broad color channels; the eye sees the same slide
//! as a full spectrum. For a film whose three dyes are known, each scanned pixel is turned
//! back into dye amounts, the light those dyes pass is rebuilt wavelength by wavelength,
//! and that spectrum is seen through the CIE 1931 observer. The result is linear sRGB
//! (D65), so the step runs on linear raw data before the tone input.
//!
//! The work is done once per film and scanner model into a 3D table in density space
//! (`GRID`³ nodes over 0..[`D_MAX`] per channel); pixels are looked up trilinearly.
//! All arithmetic is in `f64` while building the table and `f32` while applying it.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};

use crate::Image16;
use crate::slidefilm_dyes as dyes;

/// Films whose dye spectra we have.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SlideFilm {
    /// Kodachrome 64 (K-14 process).
    Kodachrome64,
    /// Ektachrome 100D (E-6 process).
    Ektachrome100D,
}

impl SlideFilm {
    fn dyes(self) -> &'static [[f32; dyes::N]; 3] {
        match self {
            SlideFilm::Kodachrome64 => &dyes::KODACHROME_64,
            SlideFilm::Ektachrome100D => &dyes::EKTACHROME_100D,
        }
    }
}

/// Scanner channel model: centre wavelengths of the red, green and blue channels in nm
/// [I: the scanner's channel responses are not published].
pub const CHANNEL_CENTRE_NM: [f64; 3] = [610.0, 540.0, 455.0];
/// Default full width at half maximum of each (Gaussian) scanner channel in nm [I: chosen
/// so a Kodachrome test slide renders sky and greys like a profiled reference; 40 nm
/// renders flatter, 100 nm purple skies].
pub const DEFAULT_CHANNEL_FWHM_NM: f64 = 70.0;
/// Viewing light: a black body at this temperature, adapted to D65 (Bradford).
pub const VIEW_KELVIN: f64 = 6500.0;
/// Table range per channel in density (transmittance 1 .. 10^−3.5).
pub const D_MAX: f64 = 3.5;
/// Table nodes per axis.
pub const GRID: usize = 33;
/// Largest dye amount the solver may reach.
const C_MAX: f64 = 5.0;

/// A built table: linear sRGB (D65, 1 = white) per density node, red axis slowest.
#[derive(Debug)]
pub struct DyeLut {
    data: Vec<[f32; 3]>,
}

fn wavelengths() -> [f64; dyes::N] {
    std::array::from_fn(|i| dyes::LAMBDA0 + dyes::LAMBDA_STEP * i as f64)
}

/// CIE 1931 2° color matching functions, multi-lobe fit of Wyman, Sloan & Shirley (2013).
fn cmf(l: f64) -> [f64; 3] {
    let g = |mu: f64, s1: f64, s2: f64| {
        let s = if l < mu { s1 } else { s2 };
        (-0.5 * ((l - mu) / s).powi(2)).exp()
    };
    [
        1.056 * g(599.8, 37.9, 31.0) + 0.362 * g(442.0, 16.0, 26.7) - 0.065 * g(501.1, 20.4, 26.2),
        0.821 * g(568.8, 46.9, 40.5) + 0.286 * g(530.9, 16.3, 31.1),
        1.217 * g(437.0, 11.8, 36.0) + 0.681 * g(459.0, 26.0, 13.8),
    ]
}

/// Black-body spectral radiance (relative), wavelength in nm.
fn planck(l_nm: f64, t: f64) -> f64 {
    let l = l_nm * 1e-9;
    3.741_771_852e-16 / l.powi(5) / ((1.438_776_877e-2 / (l * t)).exp() - 1.0)
}

type M3 = [[f64; 3]; 3];

fn mul(a: &M3, b: &M3) -> M3 {
    std::array::from_fn(|i| std::array::from_fn(|j| (0..3).map(|k| a[i][k] * b[k][j]).sum()))
}

fn mv(a: &M3, v: [f64; 3]) -> [f64; 3] {
    std::array::from_fn(|i| a[i][0] * v[0] + a[i][1] * v[1] + a[i][2] * v[2])
}

fn inv(m: &M3) -> Option<M3> {
    let c = |i: usize, j: usize| {
        let (a, b) = ((i + 1) % 3, (i + 2) % 3);
        let (p, q) = ((j + 1) % 3, (j + 2) % 3);
        m[a][p] * m[b][q] - m[a][q] * m[b][p]
    };
    let det = m[0][0] * c(0, 0) + m[0][1] * c(0, 1) + m[0][2] * c(0, 2);
    if det.abs() < 1e-14 {
        return None;
    }
    // inverse = adjugate / det; adjugate[i][j] = cofactor[j][i]
    Some(std::array::from_fn(|i| {
        std::array::from_fn(|j| c(j, i) / det)
    }))
}

const XYZ_TO_SRGB: M3 = [
    [3.240_454_2, -1.537_138_5, -0.498_531_4],
    [-0.969_266_0, 1.876_010_8, 0.041_556_0],
    [0.055_643_4, -0.204_025_9, 1.057_225_2],
];
const BRADFORD: M3 = [
    [0.8951, 0.2664, -0.1614],
    [-0.7502, 1.7135, 0.0367],
    [0.0389, -0.0685, 1.0296],
];
const D65: [f64; 3] = [0.950_47, 1.0, 1.088_83];

/// The film and scanner model behind one table.
struct Model {
    /// Dye density per dye and wavelength.
    e: [[f64; dyes::N]; 3],
    /// Scanner channel weights per wavelength, each channel summing to 1.
    s: [[f64; dyes::N]; 3],
    /// Viewing light × CMF per wavelength, scaled so clear film has Y = 1.
    ix: [[f64; dyes::N]; 3],
    /// Film white → linear sRGB (Bradford to D65, then the sRGB matrix).
    to_rgb: M3,
}

impl Model {
    fn new(film: SlideFilm, fwhm_nm: f64) -> Self {
        let lam = wavelengths();
        let e = film.dyes().map(|row| row.map(f64::from));
        let sigma = fwhm_nm.max(1.0) / (8.0 * 2f64.ln()).sqrt();
        let s = CHANNEL_CENTRE_NM.map(|mu| {
            let mut w = lam.map(|l| (-0.5 * ((l - mu) / sigma).powi(2)).exp());
            let sum: f64 = w.iter().sum();
            w.iter_mut().for_each(|v| *v /= sum);
            w
        });
        let mut ix = [[0.0; dyes::N]; 3];
        for (i, &l) in lam.iter().enumerate() {
            let p = planck(l, VIEW_KELVIN);
            let c = cmf(l);
            for k in 0..3 {
                ix[k][i] = p * c[k];
            }
        }
        let ysum: f64 = ix[1].iter().sum();
        ix.iter_mut().flatten().for_each(|v| *v /= ysum);
        let mut m = Model {
            e,
            s,
            ix,
            to_rgb: XYZ_TO_SRGB,
        };
        let w = m.xyz(&[0.0; 3]);
        let (cw, cd) = (mv(&BRADFORD, w), mv(&BRADFORD, D65));
        let scale = [
            [cd[0] / cw[0], 0.0, 0.0],
            [0.0, cd[1] / cw[1], 0.0],
            [0.0, 0.0, cd[2] / cw[2]],
        ];
        let adapt = mul(
            &inv(&BRADFORD).expect("Bradford is invertible"),
            &mul(&scale, &BRADFORD),
        );
        m.to_rgb = mul(&XYZ_TO_SRGB, &adapt);
        m
    }

    fn transmittance(&self, c: &[f64; 3]) -> [f64; dyes::N] {
        std::array::from_fn(|i| {
            10f64.powf(-(c[0] * self.e[0][i] + c[1] * self.e[1][i] + c[2] * self.e[2][i]))
        })
    }

    /// Scanner densities of dye amounts `c`.
    fn scan_density(&self, c: &[f64; 3]) -> [f64; 3] {
        let t = self.transmittance(c);
        self.s.map(|w| {
            let v: f64 = w.iter().zip(&t).map(|(a, b)| a * b).sum();
            -v.max(1e-12).log10()
        })
    }

    fn xyz(&self, c: &[f64; 3]) -> [f64; 3] {
        let t = self.transmittance(c);
        self.ix.map(|w| w.iter().zip(&t).map(|(a, b)| a * b).sum())
    }

    fn rgb(&self, c: &[f64; 3]) -> [f64; 3] {
        mv(&self.to_rgb, self.xyz(c))
    }

    /// Dye amounts whose scanner densities are `d`: damped Gauss–Newton with a numeric
    /// Jacobian, starting at c = d, steps limited to 0.5 and c kept in 0..C_MAX.
    fn solve(&self, d: [f64; 3], start: [f64; 3]) -> [f64; 3] {
        let mut c = start;
        for _ in 0..40 {
            let f = self.scan_density(&c);
            let r: [f64; 3] = std::array::from_fn(|k| f[k] - d[k]);
            if r.iter().all(|v| v.abs() < 1e-7) {
                break;
            }
            let h = 1e-5;
            let mut j = [[0.0; 3]; 3];
            for col in 0..3 {
                let mut cc = c;
                cc[col] += h;
                let fc = self.scan_density(&cc);
                for row in 0..3 {
                    j[row][col] = (fc[row] - f[row]) / h;
                }
            }
            // (JᵀJ + λI) step = Jᵀr; λ keeps a near-singular Jacobian solvable
            let mut a: M3 = std::array::from_fn(|p| {
                std::array::from_fn(|q| (0..3).map(|k| j[k][p] * j[k][q]).sum())
            });
            for (p, row) in a.iter_mut().enumerate() {
                row[p] += 1e-9;
            }
            let g: [f64; 3] = std::array::from_fn(|p| (0..3).map(|k| j[k][p] * r[k]).sum());
            let Some(ai) = inv(&a) else { break };
            let step = mv(&ai, g);
            for k in 0..3 {
                c[k] = (c[k] - step[k].clamp(-0.5, 0.5)).clamp(0.0, C_MAX);
            }
        }
        c
    }
}

fn node_density(i: usize) -> f64 {
    D_MAX * i as f64 / (GRID - 1) as f64
}

impl DyeLut {
    /// Build the table for `film` with scanner channels `fwhm_nm` wide.
    ///
    /// Scanner-neutral input stays neutral: along the grey axis the model's output is
    /// measured, and every node is scaled per channel by the gains that make that grey
    /// neutral at the node's mean density, keeping its luminance [I: our choice; the dye
    /// model alone renders scanner greys slightly yellow in the shadows].
    pub fn build(film: SlideFilm, fwhm_nm: f64) -> Self {
        use rayon::prelude::*;
        let m = Model::new(film, fwhm_nm);
        // grey axis, finely sampled, solved in order so each start is the last answer
        const GREY_STEPS: usize = 256;
        let mut gains = Vec::with_capacity(GREY_STEPS + 1);
        let mut c = [0.0; 3];
        for k in 0..=GREY_STEPS {
            let d = D_MAX * k as f64 / GREY_STEPS as f64;
            c = m.solve([d; 3], c);
            let o = m.rgb(&c);
            let y = 0.2126 * o[0] + 0.7152 * o[1] + 0.0722 * o[2];
            gains.push(o.map(|v| if v > 1e-9 { y / v } else { 1.0 }));
        }
        let gain_at = |d: f64| -> [f64; 3] {
            let x = (d / D_MAX).clamp(0.0, 1.0) * GREY_STEPS as f64;
            let i = (x as usize).min(GREY_STEPS - 1);
            let f = x - i as f64;
            std::array::from_fn(|k| gains[i][k] * (1.0 - f) + gains[i + 1][k] * f)
        };
        let data = (0..GRID * GRID * GRID)
            .into_par_iter()
            .map(|n| {
                let d = [n / (GRID * GRID), (n / GRID) % GRID, n % GRID].map(node_density);
                let c = m.solve(d, d);
                let o = m.rgb(&c);
                let g = gain_at((d[0] + d[1] + d[2]) / 3.0);
                std::array::from_fn(|k| (o[k] * g[k]) as f32)
            })
            .collect();
        DyeLut { data }
    }

    /// Raw 33³ linear-sRGB table entries (red slowest, blue fastest) for GPU upload.
    pub fn data(&self) -> &[[f32; 3]] {
        &self.data
    }

    /// The shared table for `film` and channel width (built on first use).
    pub fn cached(film: SlideFilm, fwhm_nm: f64) -> Arc<DyeLut> {
        type Cache = Mutex<HashMap<(SlideFilm, u64), Arc<DyeLut>>>;
        static CACHE: OnceLock<Cache> = OnceLock::new();
        let key = (film, fwhm_nm.to_bits());
        let cache = CACHE.get_or_init(Default::default);
        if let Some(l) = cache.lock().ok().and_then(|c| c.get(&key).cloned()) {
            return l;
        }
        let l = Arc::new(DyeLut::build(film, fwhm_nm));
        if let Ok(mut c) = cache.lock() {
            c.insert(key, l.clone());
        }
        l
    }

    fn at(&self, r: usize, g: usize, b: usize) -> [f32; 3] {
        self.data[(r * GRID + g) * GRID + b]
    }

    /// Look up linear sRGB for a scanner transmittance triple (0..1).
    pub fn lookup(&self, t: [f32; 3]) -> [f32; 3] {
        let pos = t.map(|v| {
            let d = -(v.max(1e-6)).log10();
            (d / D_MAX as f32).clamp(0.0, 1.0) * (GRID - 1) as f32
        });
        self.lookup_pos(pos)
    }

    fn lookup_pos(&self, pos: [f32; 3]) -> [f32; 3] {
        let i = pos.map(|p| (p as usize).min(GRID - 2));
        let f: [f32; 3] = std::array::from_fn(|k| pos[k] - i[k] as f32);
        let mut out = [0f32; 3];
        for corner in 0..8 {
            let o = [(corner >> 2) & 1, (corner >> 1) & 1, corner & 1];
            let w: f32 = (0..3)
                .map(|k| if o[k] == 1 { f[k] } else { 1.0 - f[k] })
                .product();
            if w == 0.0 {
                continue;
            }
            let v = self.at(i[0] + o[0], i[1] + o[1], i[2] + o[2]);
            for k in 0..3 {
                out[k] += w * v[k];
            }
        }
        out
    }

    /// Apply to linear 16-bit RGB (65535 = clear film), mixing `strength` (0..1) of the
    /// film color with the input; rounded and clamped to 0..65535. Grey images are
    /// returned unchanged.
    pub fn apply(&self, img: &Image16, strength: f32) -> Image16 {
        use rayon::prelude::*;
        let s = strength.clamp(0.0, 1.0);
        if img.channels() != 3 || s == 0.0 {
            return img.clone();
        }
        let grid_pos = |v: u16| {
            let d = -(f32::from(v).max(0.5) / 65535.0).log10();
            (d / D_MAX as f32).clamp(0.0, 1.0) * (GRID - 1) as f32
        };
        // grid position of every 16-bit code value (computed directly for tiny images)
        let pos: Vec<f32> = if img.data().len() > 3 * 4096 {
            (0..=u16::MAX).map(grid_pos).collect()
        } else {
            Vec::new()
        };
        let at = |v: u16| {
            pos.get(usize::from(v))
                .copied()
                .unwrap_or_else(|| grid_pos(v))
        };
        let mut out = img.clone();
        out.data_mut().par_chunks_mut(3).for_each(|p| {
            let o = self.lookup_pos([at(p[0]), at(p[1]), at(p[2])]);
            for k in 0..3 {
                let x = f32::from(p[k]) + s * (o[k] * 65535.0 - f32::from(p[k]));
                p[k] = x.round().clamp(0.0, 65535.0) as u16;
            }
        });
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clear_film_is_white_and_greys_stay_grey() {
        for film in [SlideFilm::Kodachrome64, SlideFilm::Ektachrome100D] {
            let lut = DyeLut::cached(film, DEFAULT_CHANNEL_FWHM_NM);
            let w = lut.lookup([1.0; 3]);
            assert!(
                w.iter().all(|v| (v - 1.0).abs() < 0.01),
                "{film:?} white {w:?}"
            );
            for t in [0.5f32, 0.1, 0.01] {
                let o = lut.lookup([t; 3]);
                let spread = o.iter().cloned().fold(f32::MIN, f32::max)
                    - o.iter().cloned().fold(f32::MAX, f32::min);
                assert!(
                    spread < 0.01 * o[1].max(1e-3) + 2e-4,
                    "{film:?} grey {t}: {o:?}"
                );
            }
        }
    }

    #[test]
    fn a_blue_sky_gets_more_color() {
        let lut = DyeLut::cached(SlideFilm::Kodachrome64, DEFAULT_CHANNEL_FWHM_NM);
        let t = [0.10, 0.18, 0.40];
        let o = lut.lookup(t);
        // more blue than red, relative to the input
        assert!(o[2] / o[0] > t[2] / t[0], "{o:?}");
    }

    #[test]
    fn strength_zero_and_grey_images_pass_through() {
        let lut = DyeLut::cached(SlideFilm::Kodachrome64, DEFAULT_CHANNEL_FWHM_NM);
        let img =
            Image16::from_vec(2, 1, 3, vec![6000, 12000, 26000, 30000, 30000, 30000]).unwrap();
        assert_eq!(lut.apply(&img, 0.0), img);
        let grey = Image16::from_vec(2, 1, 1, vec![100, 200]).unwrap();
        assert_eq!(lut.apply(&grey, 1.0), grey);
        let out = lut.apply(&img, 1.0);
        let g = &out.data()[3..6];
        assert!(
            g.iter()
                .all(|&v| (i32::from(v) - i32::from(g[1])).abs() < 300),
            "{g:?}"
        );
    }
}
