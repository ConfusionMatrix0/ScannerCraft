//! Modular image file input (`research/file-input.md`).
//!
//! Every supported format implements [`InputDecoder`] and is registered in a
//! [`DecoderRegistry`]. Built-in modules handle TIFF, with or without infrared ([`tiff::TiffDecoder`]) and
//! uncompressed Linear DNG ([`dng::LinearDngDecoder`]); additional camera RAW formats and
//! future decoders are loaded at runtime from `decoders/*.ron` plugin manifests
//! ([`plugin::ExternalDecoder`]) with zero `unsafe` code and no rebuild required.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};

use imgproc::Image16;

pub mod dng;
pub mod ljpeg;
pub mod plugin;
pub mod tiff;

/// Maximum header bytes read once for format probing (`file-input.md` §2).
const PROBE_BYTES: usize = 4096;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("I/O: {0}")]
    Io(#[from] std::io::Error),
    #[error("TIFF: {0}")]
    Tiff(#[from] ::tiff::TiffError),
    #[error("unsupported format: {0}")]
    Unsupported(String),
    /// The size the file states cannot be right, or needs more memory than there is.
    #[error("{0}")]
    TooLarge(String),
    #[error("no decoder available for {0}")]
    NoDecoder(PathBuf),
    #[error("external decoder '{decoder}' failed: {message}")]
    External { decoder: String, message: String },
    #[error("invalid plugin manifest {path}: {message}")]
    Manifest { path: PathBuf, message: String },
}

/// Check that `bytes` of memory can be had before allocating an amount a file states (file
/// input spec §3.0). Rust ends the whole program when an ordinary allocation fails, so one
/// damaged size field would otherwise close the app.
pub(crate) fn check_memory(bytes: u64) -> Result<(), Error> {
    let mut probe: Vec<u8> = Vec::new();
    let ok = usize::try_from(bytes).is_ok_and(|n| probe.try_reserve_exact(n).is_ok());
    // keeps the compiler from dropping the unused allocation, and with it the check
    std::hint::black_box(&probe);
    if ok {
        return Ok(());
    }
    Err(Error::TooLarge(format!(
        "the image needs {:.1} GB of memory, more than is available",
        bytes as f64 / 1e9
    )))
}

/// White-balance mode requested when developing a camera RAW file (`file-input.md` §5).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum WhiteBalanceMode {
    /// Camera's recorded As-Shot white balance (default).
    #[default]
    AsShot,
    /// Unmodified / unity channel multipliers (1, 1, 1).
    Unity,
}

impl WhiteBalanceMode {
    pub fn as_cli_arg(self) -> &'static str {
        match self {
            WhiteBalanceMode::AsShot => "as-shot",
            WhiteBalanceMode::Unity => "unity",
        }
    }
}

/// Options passed to [`InputDecoder::decode`].
#[derive(Debug, Clone, Default)]
pub struct DecodeOptions {
    pub wb: WhiteBalanceMode,
    /// Optional directory containing external camera `.toml` overrides (`file-input.md` §4.2).
    pub cameras_dir: Option<PathBuf>,
}

/// Metadata describing how an image was decoded.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SourceInfo {
    pub format_name: String,
    pub decoder_id: String,
    pub camera_make: Option<String>,
    pub camera_model: Option<String>,
}

/// Unified decoded image returned by every input module (`file-input.md` §1).
#[derive(Debug, Clone)]
pub struct LoadedImage {
    /// Linear 16-bit RGB (3 ch) or greyscale (1 ch) image.
    pub image: Image16,
    /// Embedded infrared plane (single-channel 16-bit), if present in the file.
    pub infrared: Option<Image16>,
    /// Resolution in pixels per inch, if recorded.
    pub dpi: Option<u32>,
    /// ICC profile embedded in the file (tag 34675), if any (file input spec §5a).
    pub icc: Option<Vec<u8>>,
    /// The XMP packet of the first directory (tag 700), if any, as UTF-8 text. ScannerCraft
    /// reads its film base from it (file output spec §5f).
    pub xmp: Option<String>,
    /// Source format and camera metadata.
    pub info: SourceInfo,
}

/// Confidence returned by [`InputDecoder::probe`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum ProbeConfidence {
    None = 0,
    ExtensionOnly = 10,
    MagicMatch = 50,
    ExactFormat = 100,
}

/// Trait implemented by every built-in and external image decoder (`file-input.md` §2).
pub trait InputDecoder: Send + Sync {
    /// Stable unique identifier (e.g. `"builtin-tiff"`, `"rawler"`).
    fn id(&self) -> &str;
    /// Human-readable display name (e.g. `"TIFF"`).
    fn display_name(&self) -> &str;
    /// File-dialog filter category (e.g. `"TIFF"`, `"DNG"`, `"Camera RAW"`).
    fn category(&self) -> &str;
    /// Tie-breaking priority when two decoders report the same [`ProbeConfidence`].
    fn priority(&self) -> i32;
    /// Lowercase file extensions without leading dot.
    fn extensions(&self) -> &[String];
    /// Whether this decoder was loaded from an external plugin manifest.
    fn is_external(&self) -> bool {
        false
    }
    /// Path to the plugin manifest, if external.
    fn manifest_path(&self) -> Option<&Path> {
        None
    }
    /// Fast header-only probe given the file path and up to the first 4 KiB.
    fn probe(&self, path: &Path, header: &[u8]) -> ProbeConfidence;
    /// Decode the file into a linear 16-bit [`LoadedImage`].
    fn decode(&self, path: &Path, opts: &DecodeOptions) -> Result<LoadedImage, Error>;
}

/// Summary of an active decoder for diagnostics and UI display.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecoderSummary {
    pub id: String,
    pub display_name: String,
    pub category: String,
    pub extensions: Vec<String>,
    pub external: bool,
    pub manifest_path: Option<PathBuf>,
}

/// The workspace root when the executable sits in Cargo's `target/<profile>/` folder.
///
/// A decoder manifest names a program to run, so manifests are only read from folders the
/// user or the installer chose (file input spec §4.1). An installed copy must not look two
/// levels up (`C:\\decoders` for `C:\\Program Files\\ScannerCraft`) or in the working
/// directory, which can be any folder a file was opened from.
fn dev_workspace_root(exe_dir: &Path) -> Option<&Path> {
    let target = exe_dir.parent()?;
    (target.file_name()? == "target")
        .then(|| target.parent())
        .flatten()
}

/// Central registry of built-in and runtime-discovered image decoders.
pub struct DecoderRegistry {
    decoders: Vec<Box<dyn InputDecoder>>,
    cameras_dir: Option<PathBuf>,
}

impl Default for DecoderRegistry {
    fn default() -> Self {
        Self::new_builtin()
    }
}

impl DecoderRegistry {
    /// Registry containing only the built-in decoders (TIFF and uncompressed Linear DNG).
    pub fn new_builtin() -> Self {
        let mut reg = Self {
            decoders: Vec::new(),
            cameras_dir: None,
        };
        reg.register(Box::new(tiff::TiffDecoder::new()));
        reg.register(Box::new(dng::LinearDngDecoder::new()));
        reg
    }

    /// Registry containing built-in decoders plus all valid `*.ron` plugin manifests found in
    /// `dirs` (scanned in order; later entries with the same `id` replace earlier ones).
    pub fn with_plugin_dirs(dirs: &[PathBuf]) -> Self {
        let mut reg = Self::new_builtin();
        for dir in dirs {
            if reg.cameras_dir.is_none() {
                let cam = dir.join("cameras");
                if cam.is_dir() {
                    reg.cameras_dir = Some(cam);
                }
            }
            for ext_dec in plugin::discover_dir(dir) {
                log::info!(
                    "filein: registered external decoder '{}' ({}) for {} extension(s)",
                    ext_dec.id(),
                    ext_dec.display_name(),
                    ext_dec.extensions().len()
                );
                reg.register(Box::new(ext_dec));
            }
        }
        reg
    }

    /// Standard search directories for `decoders/*.ron` manifests (`file-input.md` §4.1).
    pub fn default_search_dirs(user_config_dir: Option<&Path>) -> Vec<PathBuf> {
        let mut dirs = Vec::new();
        // Flatpak and system Linux install locations. On Windows these would be folders in
        // the root of the current drive, which any user can create.
        if cfg!(unix) {
            dirs.push(PathBuf::from("/app/share/scannercraft/decoders"));
            dirs.push(PathBuf::from("/usr/share/scannercraft/decoders"));
        }
        if let Ok(exe) = std::env::current_exe()
            && let Some(exe_dir) = exe.parent()
        {
            // When running `target/release/ScannerCraft.exe`, check the workspace root.
            if let Some(root) = dev_workspace_root(exe_dir) {
                dirs.push(root.join("decoders"));
            }
            // macOS .app bundle: Contents/MacOS/../Resources/decoders
            if cfg!(target_os = "macos")
                && let Some(contents) = exe_dir.parent()
            {
                dirs.push(contents.join("Resources").join("decoders"));
            }
            dirs.push(exe_dir.join("decoders"));
        }
        // User config directory (highest precedence — overrides bundled manifests)
        if let Some(cfg) = user_config_dir {
            dirs.push(cfg.join("decoders"));
        }
        dirs
    }

    /// Register a decoder. If a decoder with the same `id` already exists, replace it.
    pub fn register(&mut self, decoder: Box<dyn InputDecoder>) {
        if let Some(slot) = self.decoders.iter_mut().find(|d| d.id() == decoder.id()) {
            *slot = decoder;
        } else {
            self.decoders.push(decoder);
        }
    }

    /// List all active decoders.
    pub fn decoders(&self) -> Vec<DecoderSummary> {
        self.decoders
            .iter()
            .map(|d| DecoderSummary {
                id: d.id().to_string(),
                display_name: d.display_name().to_string(),
                category: d.category().to_string(),
                extensions: d.extensions().to_vec(),
                external: d.is_external(),
                manifest_path: d.manifest_path().map(Path::to_path_buf),
            })
            .collect()
    }

    /// Build file-dialog filter groups dynamically from all active decoders.
    ///
    /// Always starts with `"All Supported Images"` combining every extension, followed by
    /// per-category filters (`"TIFF"`, `"DNG"`, `"Camera RAW"`, plus any custom plugin
    /// categories).
    pub fn file_filters(&self) -> Vec<(String, Vec<String>)> {
        let mut all_exts = BTreeSet::new();
        let mut by_cat: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        for d in &self.decoders {
            let entry = by_cat.entry(d.category().to_string()).or_default();
            for ext in d.extensions() {
                let low = ext.to_ascii_lowercase();
                all_exts.insert(low.clone());
                entry.insert(low);
            }
        }

        let mut filters = Vec::new();
        if !all_exts.is_empty() {
            filters.push((
                "All Supported Images".to_string(),
                all_exts.into_iter().collect(),
            ));
        }

        // Preferred ordering for standard categories, then any user-defined categories.
        let preferred = ["TIFF", "DNG", "Camera RAW"];
        for cat in preferred {
            if let Some(exts) = by_cat.remove(cat)
                && !exts.is_empty()
            {
                filters.push((cat.to_string(), exts.into_iter().collect()));
            }
        }
        for (cat, exts) in by_cat {
            if !exts.is_empty() {
                filters.push((cat, exts.into_iter().collect()));
            }
        }
        filters
    }

    /// Decode `path` using the highest-confidence matching decoder with default options.
    pub fn load_default(&self, path: &Path) -> Result<LoadedImage, Error> {
        let opts = DecodeOptions {
            cameras_dir: self.cameras_dir.clone(),
            ..Default::default()
        };
        self.load(path, &opts)
    }

    /// Decode `path` with the given camera RAW white-balance mode and the registry's
    /// camera overrides folder (file input spec §5).
    pub fn load_with_wb(&self, path: &Path, wb: WhiteBalanceMode) -> Result<LoadedImage, Error> {
        let opts = DecodeOptions {
            wb,
            cameras_dir: self.cameras_dir.clone(),
        };
        self.load(path, &opts)
    }

    /// Decode `path` using the highest-confidence matching decoder.
    pub fn load(&self, path: &Path, opts: &DecodeOptions) -> Result<LoadedImage, Error> {
        let mut header = vec![0u8; PROBE_BYTES];
        let n = {
            let mut f = File::open(path)?;
            f.read(&mut header)?
        };
        header.truncate(n);

        let mut candidates: Vec<(ProbeConfidence, i32, &dyn InputDecoder)> = self
            .decoders
            .iter()
            .filter_map(|d| {
                let conf = d.probe(path, &header);
                (conf > ProbeConfidence::None).then_some((conf, d.priority(), d.as_ref()))
            })
            .collect();

        if candidates.is_empty() {
            return Err(Error::NoDecoder(path.to_path_buf()));
        }

        // Highest confidence first, then highest priority.
        candidates.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.cmp(&a.1)));

        let mut merged_opts = opts.clone();
        if merged_opts.cameras_dir.is_none() {
            merged_opts.cameras_dir = self.cameras_dir.clone();
        }

        let mut last_err = None;
        for (conf, _prio, dec) in candidates {
            log::debug!(
                "filein: trying decoder '{}' (confidence={conf:?}) for {}",
                dec.id(),
                path.display()
            );
            match dec.decode(path, &merged_opts) {
                Ok(img) => return Ok(img),
                Err(e) => {
                    log::debug!("filein: decoder '{}' failed: {e}", dec.id());
                    last_err = Some(e);
                }
            }
        }

        Err(last_err.unwrap_or_else(|| Error::NoDecoder(path.to_path_buf())))
    }
}

/// Extract lowercase file extension without leading dot.
pub(crate) fn ext_lower(path: &Path) -> Option<String> {
    path.extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_filters_include_tiff_and_dng() {
        let reg = DecoderRegistry::new_builtin();
        let filters = reg.file_filters();
        assert_eq!(filters[0].0, "All Supported Images");
        assert!(filters[0].1.contains(&"tif".to_string()));
        assert!(filters[0].1.contains(&"dng".to_string()));
        assert!(filters.iter().any(|(name, _)| name == "TIFF"));
        assert!(filters.iter().any(|(name, _)| name == "DNG"));
    }

    #[test]
    fn tiff_round_trip_through_registry() {
        let dir = std::env::temp_dir().join(format!("filein-tiff-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("sample.tif");
        let rgb = Image16::from_vec(
            2,
            2,
            3,
            vec![10, 20, 30, 40, 50, 60, 70, 80, 90, 100, 110, 120],
        )
        .unwrap();
        let ir = Image16::from_vec(2, 2, 1, vec![60000, 50000, 40000, 30000]).unwrap();
        let icc = vec![9u8; 300];
        let opts = fileout::TiffOptions {
            infrared: Some(&ir),
            icc: Some(&icc),
            ..fileout::TiffOptions::new(2400)
        };
        fileout::save(&path, &rgb, &opts).unwrap();

        let reg = DecoderRegistry::new_builtin();
        let loaded = reg.load_default(&path).unwrap();
        assert_eq!(loaded.image, rgb);
        assert_eq!(loaded.infrared, Some(ir));
        assert_eq!(loaded.icc.as_deref(), Some(icc.as_slice()));
        assert_eq!(loaded.dpi, Some(2400));
        assert_eq!(loaded.info.decoder_id, "builtin-tiff");

        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn uncompressed_linear_dng_round_trip_reads_full_subifd() {
        let dir = std::env::temp_dir().join(format!("filein-dng-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("linear.dng");
        // Larger than the 256 px IFD0 thumbnail so we prove SubIFD[0] was decoded!
        let (w, h) = (320u32, 200u32);
        let mut pixels = Vec::with_capacity((w * h * 3) as usize);
        for y in 0..h {
            for x in 0..w {
                pixels.push(((x * 200) % 65536) as u16);
                pixels.push(((y * 300) % 65536) as u16);
                pixels.push((((x + y) * 100) % 65536) as u16);
            }
        }
        let img = Image16::from_vec(w, h, 3, pixels).unwrap();
        let dng_opts = fileout::dng::DngOptions {
            dpi: 2400,
            model: "Epson GT-X980",
            software: "ScannerCraft Test",
            icc: None,
            is_srgb: false,
            compression: fileout::dng::DngCompression::Uncompressed,
            film_base: None,
            scan_area: None,
        };
        fileout::dng::save_linear_dng(&path, &img, &dng_opts).unwrap();

        let reg = DecoderRegistry::new_builtin();
        let loaded = reg.load_default(&path).unwrap();
        assert_eq!(loaded.info.decoder_id, "builtin-linear-dng");
        assert_eq!(loaded.image.width(), w);
        assert_eq!(loaded.image.height(), h);
        assert_eq!(loaded.image, img);
        assert_eq!(loaded.dpi, Some(2400));
        assert_eq!(loaded.info.camera_model.as_deref(), Some("Epson GT-X980"));

        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn film_base_block_survives_tiff_and_dng() {
        // output spec §5f: a RAW negative carries its film base in the XMP packet of
        // IFD0, read back on load from both TIFF and DNG.
        use fileout::film_base::{FilmBaseState, FilmBaseXmp};
        let fb = FilmBaseXmp {
            grey_film: false,
            base: Some(vec![0.306012, 0.114003, 0.074001]),
            state: FilmBaseState::Auto,
            readings: 58,
            sides: 2,
            scale: 1.0,
            clear_end: vec![0.249, 0.083, 0.042],
            dense_end: vec![0.01, 0.004, 0.002],
        };
        let dir = std::env::temp_dir().join(format!("filein-film-base-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let img = Image16::from_vec(4, 2, 3, (0..24).map(|i| i * 1000).collect()).unwrap();
        let tif = dir.join("neg.tif");
        // a full-bed marker beside it (output spec §5g), sized to this tiny image
        let bed = fileout::scan_area::ScanAreaXmp {
            area: fileout::scan_area::BedArea::FilmHolder,
            resolution: 2400,
            width: 4,
            height: 2,
            turned: Default::default(),
        };
        let opts = fileout::TiffOptions {
            film_base: Some(&fb),
            scan_area: Some(&bed),
            ..fileout::TiffOptions::new(2400)
        };
        fileout::save(&tif, &img, &opts).unwrap();
        let dng = dir.join("neg.dng");
        let dopts = fileout::dng::DngOptions {
            dpi: 2400,
            model: "Epson GT-X980",
            software: "ScannerCraft Test",
            icc: None,
            is_srgb: false,
            compression: fileout::dng::DngCompression::LosslessJpeg,
            film_base: Some(&fb),
            scan_area: Some(&bed),
        };
        fileout::dng::save_linear_dng(&dng, &img, &dopts).unwrap();
        let reg = DecoderRegistry::new_builtin();
        for p in [&tif, &dng] {
            let loaded = reg.load_default(p).unwrap();
            let xmp = loaded.xmp.as_deref().expect("XMP packet");
            assert_eq!(
                FilmBaseXmp::from_xmp(xmp, 3).unwrap(),
                fb,
                "{}",
                p.display()
            );
            assert_eq!(
                fileout::scan_area::ScanAreaXmp::from_xmp(xmp, 4, 2).unwrap(),
                bed,
                "{}",
                p.display()
            );
        }
        // a file without a block reads as absent
        let plain = dir.join("plain.tif");
        fileout::save_tiff16(&plain, &img, 2400).unwrap();
        let loaded = reg.load_default(&plain).unwrap();
        assert!(loaded.xmp.is_none());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn lossless_jpeg_linear_dng_decodes_in_process() {
        // file input spec §3.2a: our own Lossless JPEG DNGs (256×256 tiles, edge tiles
        // padded) open with the built-in decoder, bit for bit, in RGB and grey.
        let dir = std::env::temp_dir().join(format!("filein-ljpeg-dng-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for (ch, (w, h)) in [(3u8, (300u32, 520u32)), (1, (257, 129))] {
            let mut s = 7u32;
            let pixels: Vec<u16> = (0..w * h * u32::from(ch))
                .map(|i| {
                    s = s.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                    ((i * 53) as u16).wrapping_add((s >> 22) as u16)
                })
                .collect();
            let img = Image16::from_vec(w, h, ch, pixels).unwrap();
            let path = dir.join(format!("ljpeg{ch}.dng"));
            let icc = vec![7u8; 200];
            let opts = fileout::dng::DngOptions {
                dpi: 2400,
                model: "Epson GT-X980",
                software: "ScannerCraft Test",
                icc: Some(&icc),
                is_srgb: false,
                film_base: None,
                scan_area: None,
                compression: fileout::dng::DngCompression::LosslessJpeg,
            };
            fileout::dng::save_linear_dng(&path, &img, &opts).unwrap();

            let reg = DecoderRegistry::new_builtin();
            let loaded = reg.load_default(&path).unwrap();
            assert_eq!(loaded.info.decoder_id, "builtin-linear-dng");
            assert_eq!(
                (loaded.image.width(), loaded.image.height()),
                (w, h),
                "{ch} channels"
            );
            assert!(
                loaded.image == img,
                "{ch}-channel image differs after decoding"
            );
            assert_eq!(loaded.dpi, Some(2400));
            // file input spec §5a: the embedded profile comes back with the image
            assert_eq!(loaded.icc.as_deref(), Some(icc.as_slice()));
        }
        std::fs::remove_dir_all(&dir).ok();
    }

    /// A manifest names a program to run, so it may only come from the installation, the
    /// user's own settings folder or, for a development build, the workspace.
    #[test]
    fn plugin_folders_are_never_relative_or_outside_the_install() {
        assert_eq!(
            dev_workspace_root(Path::new("/src/project/target/release")),
            Some(Path::new("/src/project"))
        );
        for installed in ["/opt/ScannerCraft", "/home/u/Downloads/ScannerCraft-1", "/"] {
            assert_eq!(
                dev_workspace_root(Path::new(installed)),
                None,
                "{installed}"
            );
        }
        let cfg = std::env::temp_dir().join("cfg");
        let dirs = DecoderRegistry::default_search_dirs(Some(&cfg));
        assert_eq!(dirs.last(), Some(&cfg.join("decoders")));
        assert!(dirs.iter().all(|d| d.is_absolute()), "{dirs:?}");
    }

    #[test]
    fn bundled_rawler_manifest_parses_cleanly() {
        let manifest_path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../decoders/rawler.ron");
        let text = std::fs::read_to_string(&manifest_path)
            .expect("decoders/rawler.ron must exist in workspace root");
        let manifest: plugin::PluginManifest =
            ron::from_str(&text).expect("decoders/rawler.ron must parse cleanly");
        assert_eq!(manifest.id, "rawler");
        assert_eq!(manifest.category, "Camera RAW");
        assert!(manifest.extensions.contains(&"nef".to_string()));
        assert!(manifest.extensions.contains(&"cr3".to_string()));
    }
}
