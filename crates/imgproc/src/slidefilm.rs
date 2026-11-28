//! Slide film color from the film's dye spectra (color adjust spec §3b) and the external
//! slide-film profile database (`slides.filmdb`, `SLIDEDB 1` format).
//!
//! A scanner sees a slide through three broad color channels; the eye sees the same slide
//! as a full spectrum. For a film whose three dyes are known, each scanned pixel is turned
//! back into dye amounts, the light those dyes pass is rebuilt wavelength by wavelength,
//! and that spectrum is seen through the CIE 1931 observer. The result is linear sRGB
//! (D65), so the step runs on linear raw data before the tone input.
//!
//! The work is done once per dye table and scanner channel width into a 3D table in density
//! space (`GRID`³ nodes over 0..[`D_MAX`] per channel); pixels are looked up trilinearly.
//! All arithmetic is in `f64` while building the table and `f32` while applying it.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt::Write as _;
use std::fs;
use std::io;
use std::path::Path;
use std::sync::{Arc, Mutex, OnceLock};

use crate::Image16;

/// First wavelength of the dye tables in nm.
pub const LAMBDA0: f64 = 400.0;
/// Wavelength step of the dye tables in nm.
pub const LAMBDA_STEP: f64 = 5.0;
/// Samples per dye (400..750 nm in 5 nm steps).
pub const N: usize = 71;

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

const MAGIC: &str = "SLIDEDB 1";

/// Database key `(vendor, film_type, iso)`.
pub type SlideProfileKey = (String, String, String);

/// One slide film stock's spectral dye density profile.
#[derive(Debug, Clone, PartialEq)]
pub struct SlideProfile {
    pub vendor: String,
    pub film_type: String,
    pub iso: String,
    /// True when the film's dyes absorb infrared (Kodachrome K-14 process), so infrared dust
    /// removal should divide out the image density before defect detection.
    pub ir_absorbs: bool,
    /// Scanner channel Gaussian FWHM in nm (default [`DEFAULT_CHANNEL_FWHM_NM`]).
    pub channel_fwhm_nm: f64,
    /// Spectral dye density curves `[cyan, magenta, yellow]`, 400..750 nm in 5 nm steps.
    pub dyes: [[f32; N]; 3],
}

impl SlideProfile {
    /// Database key `(vendor, film_type, iso)`.
    pub fn key(&self) -> SlideProfileKey {
        (
            self.vendor.clone(),
            self.film_type.clone(),
            self.iso.clone(),
        )
    }

    /// Human-readable label (`"Fujifilm Velvia 50"`).
    pub fn label(&self) -> String {
        format!("{} {} {}", self.vendor, self.film_type, self.iso)
    }

    /// Deterministic cache key for this profile's dyes and scanner channel width.
    pub fn cache_key(&self, fwhm_override: Option<f64>) -> u64 {
        dye_cache_key(&self.dyes, fwhm_override.unwrap_or(self.channel_fwhm_nm))
    }

    /// Generic starting-point E-6 slide profile (smooth Gaussian approximations of C/M/Y
    /// dyes peaking at 655 / 548 / 448 nm) used when creating a brand-new custom profile.
    pub fn generic_e6() -> Self {
        let mut dyes = [[0.0f32; N]; 3];
        let params = [
            (655.0f64, 48.0f64), // Cyan
            (548.0, 36.0),       // Magenta
            (448.0, 34.0),       // Yellow
        ];
        for (c, &(mu, sig)) in params.iter().enumerate() {
            for (i, slot) in dyes[c].iter_mut().enumerate() {
                let lam = LAMBDA0 + LAMBDA_STEP * i as f64;
                *slot = (-0.5 * ((lam - mu) / sig).powi(2)).exp() as f32;
            }
        }
        Self {
            vendor: "Custom".into(),
            film_type: "Slide".into(),
            iso: "100".into(),
            ir_absorbs: false,
            channel_fwhm_nm: DEFAULT_CHANNEL_FWHM_NM,
            dyes,
        }
    }
}

/// Deterministic FNV-1a 64-bit hash of a dye table and scanner channel width.
pub fn dye_cache_key(dyes: &[[f32; N]; 3], fwhm_nm: f64) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    let mut mix = |bytes: &[u8]| {
        for &b in bytes {
            h ^= u64::from(b);
            h = h.wrapping_mul(0x0100_0000_01b3);
        }
    };
    mix(&fwhm_nm.to_bits().to_le_bytes());
    for row in dyes {
        for &v in row {
            mix(&v.to_bits().to_le_bytes());
        }
    }
    h
}

/// Modulate a dye curve by shifting its wavelength (`shift_nm`), scaling its width about its
/// peak (`width_scale`, e.g. `1.0` = unchanged), and scaling its density (`density_scale`).
pub fn modulate_dye_curve(
    base: &[f32; N],
    shift_nm: f32,
    width_scale: f32,
    density_scale: f32,
) -> [f32; N] {
    let peak_idx = base
        .iter()
        .enumerate()
        .max_by(|a, b| a.1.total_cmp(b.1))
        .map(|(i, _)| i)
        .unwrap_or(0);
    let peak_lam = LAMBDA0 as f32 + LAMBDA_STEP as f32 * peak_idx as f32;
    let ws = width_scale.clamp(0.4, 2.5);
    let ds = density_scale.clamp(0.1, 2.5);
    let mut out = [0.0f32; N];
    for (i, slot) in out.iter_mut().enumerate() {
        let lam = LAMBDA0 as f32 + LAMBDA_STEP as f32 * i as f32;
        let src_lam = peak_lam + (lam - shift_nm - peak_lam) / ws;
        let pos = (src_lam - LAMBDA0 as f32) / LAMBDA_STEP as f32;
        let v = if pos <= 0.0 {
            base[0]
        } else if pos >= (N - 1) as f32 {
            base[N - 1]
        } else {
            let idx = pos as usize;
            let frac = pos - idx as f32;
            base[idx] * (1.0 - frac) + base[idx + 1] * frac
        };
        *slot = (v * ds).max(0.0);
    }
    out
}

/// Errors returned by [`SlideProfileDb`] I/O and parsing.
#[derive(Debug)]
pub enum SlideDbError {
    Io(io::Error),
    Parse { line: usize, message: String },
}

impl std::fmt::Display for SlideDbError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SlideDbError::Io(e) => write!(f, "slide profile database I/O: {e}"),
            SlideDbError::Parse { line, message } => {
                write!(
                    f,
                    "slide profile database parse error on line {line}: {message}"
                )
            }
        }
    }
}

impl std::error::Error for SlideDbError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            SlideDbError::Io(e) => Some(e),
            _ => None,
        }
    }
}

impl From<io::Error> for SlideDbError {
    fn from(e: io::Error) -> Self {
        SlideDbError::Io(e)
    }
}

/// External catalogue of slide film dye-spectra profiles (`slides.filmdb`, `SLIDEDB 1`).
#[derive(Debug, Clone, Default)]
pub struct SlideProfileDb {
    profiles: BTreeMap<SlideProfileKey, SlideProfile>,
}

impl SlideProfileDb {
    pub fn new() -> Self {
        Self::default()
    }

    /// Merge another database into `self`, overwriting entries with matching keys.
    pub fn merge(&mut self, other: SlideProfileDb) {
        for (k, p) in other.profiles {
            self.profiles.insert(k, p);
        }
    }

    pub fn len(&self) -> usize {
        self.profiles.len()
    }

    pub fn is_empty(&self) -> bool {
        self.profiles.is_empty()
    }

    pub fn upsert(&mut self, profile: SlideProfile) {
        self.profiles.insert(profile.key(), profile);
    }

    pub fn remove(&mut self, key: &SlideProfileKey) -> Option<SlideProfile> {
        self.profiles.remove(key)
    }

    pub fn contains_key(&self, key: &SlideProfileKey) -> bool {
        self.profiles.contains_key(key)
    }

    pub fn get(&self, vendor: &str, film_type: &str, iso: &str) -> Option<&SlideProfile> {
        let key = (vendor.to_string(), film_type.to_string(), iso.to_string());
        self.profiles.get(&key)
    }

    /// Sorted distinct vendor names.
    pub fn vendors(&self) -> Vec<&str> {
        let set: BTreeSet<&str> = self.profiles.keys().map(|(v, _, _)| v.as_str()).collect();
        set.into_iter().collect()
    }

    /// Sorted distinct film types for `vendor`.
    pub fn film_types(&self, vendor: &str) -> Vec<&str> {
        let set: BTreeSet<&str> = self
            .profiles
            .keys()
            .filter(|(v, _, _)| v == vendor)
            .map(|(_, t, _)| t.as_str())
            .collect();
        set.into_iter().collect()
    }

    /// Sorted distinct ISO/ASA values for `(vendor, film_type)`.
    pub fn isos(&self, vendor: &str, film_type: &str) -> Vec<&str> {
        let set: BTreeSet<&str> = self
            .profiles
            .keys()
            .filter(|(v, t, _)| v == vendor && t == film_type)
            .map(|(_, _, i)| i.as_str())
            .collect();
        set.into_iter().collect()
    }

    /// All profiles in deterministic `(vendor, film_type, iso)` order.
    pub fn all_profiles(&self) -> Vec<&SlideProfile> {
        self.profiles.values().collect()
    }

    /// Flexible lookup for CLI arguments such as `"velvia50"`, `"kodachrome64"`,
    /// `"ektachrome100d"`, `"provia100f"`, `"astia100f"`, or `"Fujifilm/Velvia/50"`.
    pub fn find_by_name(&self, query: &str) -> Option<&SlideProfile> {
        let q = query.trim();
        if q.is_empty() || q.eq_ignore_ascii_case("none") {
            return None;
        }
        // Exact slash-separated `Vendor/Type/ISO`
        let slash_parts: Vec<&str> = q.split('/').map(str::trim).collect();
        if slash_parts.len() == 3 {
            return self.profiles.values().find(|p| {
                p.vendor.eq_ignore_ascii_case(slash_parts[0])
                    && p.film_type.eq_ignore_ascii_case(slash_parts[1])
                    && p.iso.eq_ignore_ascii_case(slash_parts[2])
            });
        }
        let norm = |s: &str| -> String {
            s.chars()
                .filter(|c| c.is_ascii_alphanumeric())
                .map(|c| c.to_ascii_lowercase())
                .collect()
        };
        let nq = norm(q);
        self.profiles.values().find(|p| {
            let full = norm(&format!("{}{}{}", p.vendor, p.film_type, p.iso));
            let short = norm(&format!("{}{}", p.film_type, p.iso));
            nq == short || nq == full
        })
    }

    /// Serialize the database to `SLIDEDB 1` text format.
    pub fn to_text(&self) -> String {
        let mut out = String::new();
        let _ = writeln!(out, "{MAGIC}");
        let _ = writeln!(
            out,
            "# Slide film spectral dye density database for ScannerCraft (SLIDEDB 1 format)."
        );
        let _ = writeln!(
            out,
            "# Wavelength grid: 400..750 nm in 5 nm steps (71 samples per dye)."
        );
        for p in self.profiles.values() {
            let _ = writeln!(out);
            let _ = writeln!(
                out,
                "SLIDE\t{}\t{}\t{}",
                sanitize(&p.vendor),
                sanitize(&p.film_type),
                sanitize(&p.iso)
            );
            let _ = writeln!(
                out,
                "IR_MODE\t{}",
                if p.ir_absorbs { "kodachrome" } else { "slide" }
            );
            let _ = writeln!(out, "FWHM\t{:.1}", p.channel_fwhm_nm);
            for (idx, tag) in [(0, "CYAN"), (1, "MAGENTA"), (2, "YELLOW")] {
                let _ = write!(out, "{tag}\t");
                for (i, &v) in p.dyes[idx].iter().enumerate() {
                    if i > 0 {
                        out.push(' ');
                    }
                    let _ = write!(out, "{v:.4}");
                }
                out.push('\n');
            }
        }
        out
    }

    /// Parse a `SLIDEDB 1` text document.
    pub fn from_text(text: &str) -> Result<Self, SlideDbError> {
        let mut db = Self::new();
        let mut lines = text.lines().enumerate().peekable();

        // First non-empty, non-comment line must be MAGIC.
        let mut saw_magic = false;
        for (idx, raw) in lines.by_ref() {
            let line = raw.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            if line != MAGIC {
                return Err(SlideDbError::Parse {
                    line: idx + 1,
                    message: format!("expected '{MAGIC}', got '{line}'"),
                });
            }
            saw_magic = true;
            break;
        }
        if !saw_magic {
            return Ok(db);
        }

        let mut cur: Option<SlideProfile> = None;
        let mut seen_dyes = [false; 3];

        let flush = |db: &mut SlideProfileDb,
                     cur: &mut Option<SlideProfile>,
                     seen: &mut [bool; 3],
                     line_no: usize|
         -> Result<(), SlideDbError> {
            if let Some(p) = cur.take() {
                if !seen.iter().all(|&b| b) {
                    return Err(SlideDbError::Parse {
                        line: line_no,
                        message: format!(
                            "incomplete dye curves for {} / {} / {}",
                            p.vendor, p.film_type, p.iso
                        ),
                    });
                }
                db.upsert(p);
                *seen = [false; 3];
            }
            Ok(())
        };

        for (idx, raw) in lines {
            let line_no = idx + 1;
            let line = raw.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let parts: Vec<&str> = line.split('\t').collect();
            match parts[0] {
                "SLIDE" => {
                    flush(&mut db, &mut cur, &mut seen_dyes, line_no)?;
                    if parts.len() != 4 {
                        return Err(SlideDbError::Parse {
                            line: line_no,
                            message: "SLIDE expects 3 tab-separated fields: vendor, type, iso"
                                .into(),
                        });
                    }
                    cur = Some(SlideProfile {
                        vendor: parts[1].trim().to_string(),
                        film_type: parts[2].trim().to_string(),
                        iso: parts[3].trim().to_string(),
                        ir_absorbs: false,
                        channel_fwhm_nm: DEFAULT_CHANNEL_FWHM_NM,
                        dyes: [[0.0; N]; 3],
                    });
                }
                "IR_MODE" => {
                    let p = cur.as_mut().ok_or_else(|| SlideDbError::Parse {
                        line: line_no,
                        message: "IR_MODE before SLIDE".into(),
                    })?;
                    let mode = parts.get(1).copied().unwrap_or("").trim();
                    p.ir_absorbs = mode.eq_ignore_ascii_case("kodachrome");
                }
                "FWHM" => {
                    let p = cur.as_mut().ok_or_else(|| SlideDbError::Parse {
                        line: line_no,
                        message: "FWHM before SLIDE".into(),
                    })?;
                    let v: f64 = parts
                        .get(1)
                        .ok_or_else(|| SlideDbError::Parse {
                            line: line_no,
                            message: "missing FWHM value".into(),
                        })?
                        .trim()
                        .parse()
                        .map_err(|_| SlideDbError::Parse {
                            line: line_no,
                            message: "invalid FWHM float".into(),
                        })?;
                    p.channel_fwhm_nm = v.clamp(10.0, 200.0);
                }
                "CYAN" | "MAGENTA" | "YELLOW" => {
                    let p = cur.as_mut().ok_or_else(|| SlideDbError::Parse {
                        line: line_no,
                        message: format!("{} before SLIDE", parts[0]),
                    })?;
                    let dye_idx = match parts[0] {
                        "CYAN" => 0,
                        "MAGENTA" => 1,
                        _ => 2,
                    };
                    let body = parts.get(1).copied().unwrap_or("");
                    let vals: Result<Vec<f32>, _> =
                        body.split_whitespace().map(str::parse::<f32>).collect();
                    let vals = vals.map_err(|_| SlideDbError::Parse {
                        line: line_no,
                        message: format!("invalid float in {} row", parts[0]),
                    })?;
                    if vals.len() != N {
                        return Err(SlideDbError::Parse {
                            line: line_no,
                            message: format!(
                                "{} row expected {} samples, got {}",
                                parts[0],
                                N,
                                vals.len()
                            ),
                        });
                    }
                    for (i, &v) in vals.iter().enumerate() {
                        p.dyes[dye_idx][i] = v.max(0.0);
                    }
                    seen_dyes[dye_idx] = true;
                }
                other => {
                    return Err(SlideDbError::Parse {
                        line: line_no,
                        message: format!("unknown record '{other}'"),
                    });
                }
            }
        }
        flush(&mut db, &mut cur, &mut seen_dyes, text.lines().count())?;
        Ok(db)
    }

    pub fn load_file(path: &Path) -> Result<Self, SlideDbError> {
        let text = fs::read_to_string(path)?;
        Self::from_text(&text)
    }

    pub fn save_file(&self, path: &Path) -> Result<(), SlideDbError> {
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent)?;
        }
        fs::write(path, self.to_text())?;
        Ok(())
    }
}

fn sanitize(s: &str) -> String {
    s.replace(['\t', '\r', '\n'], " ").trim().to_string()
}

/// A built table: linear sRGB (D65, 1 = white) per density node, red axis slowest.
#[derive(Debug)]
pub struct DyeLut {
    data: Vec<[f32; 3]>,
}

fn wavelengths() -> [f64; N] {
    std::array::from_fn(|i| LAMBDA0 + LAMBDA_STEP * i as f64)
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
    e: [[f64; N]; 3],
    /// Scanner channel weights per wavelength, each channel summing to 1.
    s: [[f64; N]; 3],
    /// Viewing light × CMF per wavelength, scaled so clear film has Y = 1.
    ix: [[f64; N]; 3],
    /// Film white → linear sRGB (Bradford to D65, then the sRGB matrix).
    to_rgb: M3,
}

impl Model {
    fn new(dyes: &[[f32; N]; 3], fwhm_nm: f64) -> Self {
        let lam = wavelengths();
        let e = dyes.map(|row| row.map(f64::from));
        let sigma = fwhm_nm.max(1.0) / (8.0 * 2f64.ln()).sqrt();
        let s = CHANNEL_CENTRE_NM.map(|mu| {
            let mut w = lam.map(|l| (-0.5 * ((l - mu) / sigma).powi(2)).exp());
            let sum: f64 = w.iter().sum();
            w.iter_mut().for_each(|v| *v /= sum);
            w
        });
        let mut ix = [[0.0; N]; 3];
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

    fn transmittance(&self, c: &[f64; 3]) -> [f64; N] {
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
    /// Build the table for dye curves `dyes` with scanner channels `fwhm_nm` wide.
    ///
    /// Scanner-neutral input stays neutral: along the grey axis the model's output is
    /// measured, and every node is scaled per channel by the gains that make that grey
    /// neutral at the node's mean density, keeping its luminance [I: our choice; the dye
    /// model alone renders scanner greys slightly yellow in the shadows].
    pub fn build(dyes: &[[f32; N]; 3], fwhm_nm: f64) -> Self {
        use rayon::prelude::*;
        let m = Model::new(dyes, fwhm_nm);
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

    /// The shared table for `dyes` and channel width (built on first use, keyed by content hash).
    pub fn cached(dyes: &[[f32; N]; 3], fwhm_nm: f64) -> Arc<DyeLut> {
        type Cache = Mutex<HashMap<u64, Arc<DyeLut>>>;
        static CACHE: OnceLock<Cache> = OnceLock::new();
        let key = dye_cache_key(dyes, fwhm_nm);
        let cache = CACHE.get_or_init(Default::default);
        if let Some(l) = cache.lock().ok().and_then(|c| c.get(&key).cloned()) {
            return l;
        }
        let l = Arc::new(DyeLut::build(dyes, fwhm_nm));
        if let Ok(mut c) = cache.lock() {
            // Bound global cache (~431 KB per 33³ LUT) so interactive curve/FWHM editing
            // cannot grow memory without limit.
            if c.len() >= 32 {
                c.clear();
            }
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

    fn shipped_db() -> SlideProfileDb {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../slides.filmdb");
        SlideProfileDb::load_file(&path).expect("slides.filmdb must parse cleanly")
    }

    #[test]
    fn shipped_slides_filmdb_round_trips() {
        let db = shipped_db();
        assert!(db.len() >= 6, "expected 6 shipped slide stocks");
        assert!(db.get("Fujifilm", "Velvia", "50").is_some());
        assert!(
            db.get("Kodak", "Kodachrome", "64")
                .is_some_and(|p| p.ir_absorbs)
        );
        let text = db.to_text();
        let again = SlideProfileDb::from_text(&text).expect("round-trip parse");
        assert_eq!(db.len(), again.len());
        assert_eq!(
            db.find_by_name("velvia50").map(|p| p.key()),
            Some(("Fujifilm".into(), "Velvia".into(), "50".into()))
        );
    }

    #[test]
    fn clear_film_is_white_and_greys_stay_grey() {
        let db = shipped_db();
        for p in db.all_profiles() {
            let lut = DyeLut::cached(&p.dyes, p.channel_fwhm_nm);
            let w = lut.lookup([1.0; 3]);
            assert!(
                w.iter().all(|v| (v - 1.0).abs() < 0.01),
                "{} white {w:?}",
                p.label()
            );
            for t in [0.5f32, 0.1, 0.01] {
                let o = lut.lookup([t; 3]);
                let spread = o.iter().cloned().fold(f32::MIN, f32::max)
                    - o.iter().cloned().fold(f32::MAX, f32::min);
                assert!(
                    spread < 0.01 * o[1].max(1e-3) + 2e-4,
                    "{} grey {t}: {o:?}",
                    p.label()
                );
            }
        }
    }

    #[test]
    fn a_blue_sky_gets_more_color() {
        let db = shipped_db();
        let k64 = db.get("Kodak", "Kodachrome", "64").unwrap();
        let lut = DyeLut::cached(&k64.dyes, k64.channel_fwhm_nm);
        let t = [0.10, 0.18, 0.40];
        let o = lut.lookup(t);
        assert!(o[2] / o[0] > t[2] / t[0], "{o:?}");
    }

    #[test]
    fn strength_zero_and_grey_images_pass_through() {
        let p = SlideProfile::generic_e6();
        let lut = DyeLut::cached(&p.dyes, p.channel_fwhm_nm);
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
