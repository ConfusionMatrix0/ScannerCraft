//! Persistent user preferences, named frame presets, frame sets, and cached prescans
//!.
//!
//! Stored as human-readable `.ron` files (plus 16-bit TIFFs for cached prescans) under:
//! - Windows: `%APPDATA%\ScannerCraft\`
//! - macOS:   `$HOME/Library/Application Support/ScannerCraft/`
//! - Linux:   `$XDG_CONFIG_HOME/scannercraft/` or `$HOME/.config/scannercraft/`

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use imgproc::Image16;
use serde::{Deserialize, Serialize};

use crate::state::{
    Frame, FrameNaming, FrameNumberCorners, FrameSettings, Holder, MetadataFields, Orientation,
    Output, Source,
};

/// Application-level persistent preferences (`prefs.ron`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Prefs {
    pub holder: Holder,
    pub orientation: Orientation,
    pub output: Output,
    pub dim_unit: usize,
    pub dim_ppcm: bool,
    pub find_sort: u8,
    pub find_inset: f32,
    /// Frame sizes added under Scan Dimensions ▸ Format ▸ Add Frame Size….
    pub custom_formats: Vec<crate::state::CustomFormat>,
    /// The user's Curves point-curve presets (curves spec §3e).
    pub curve_presets: Vec<crate::app::CurvePreset>,
    /// Find Frames aspect-ratio tolerance in percent.
    pub find_aspect_tolerance: f32,
    /// Auto Fit per-side inset in percent (frames spec §3e).
    pub zoom_fit_inset: f32,
    pub densito_unit: usize,
    pub densito_radius: u32,
    pub cms_input: String,
    pub cms_working: String,
    pub cms_intent: usize,
    pub cms_soft_proof: bool,
    /// Touchscreen Mode: the whole interface enlarged for finger use (ui spec §5e).
    /// Read from the earlier key name too, so existing preferences keep their value.
    #[serde(alias = "tablet_mode")]
    pub touchscreen_mode: bool,
    /// Magnification of the Loupe when Sharpening or a dust tool enlarges it (2–8×).
    pub loupe_zoom: f32,
    /// The Loupe tool is shown (docked at the lower left of the preview).
    pub loupe_on: bool,
    /// The Loupe shows the Magnify view (true) or the Measure view (false).
    pub loupe_magnify: bool,
    /// When a frame has IR Dust or Software Dust in Mark mode, switch it to Correct before
    /// it is scanned or saved (infrared dust removal spec §10).
    /// Read from the earlier key name too, so existing preferences keep their value.
    #[serde(alias = "auto_soft_dust_correct_on_scan")]
    pub dust_marks_to_correct_on_save: bool,
    /// Which corners of each frame show the frame number badge.
    pub frame_number_corners: FrameNumberCorners,
    /// Auto-generated frame filename pattern (Options ▸ Frame Naming).
    pub frame_naming: FrameNaming,
    /// White balance for camera RAW files (Options ▸ File Input).
    pub raw_white_balance: crate::state::RawWhiteBalance,
    /// Use an opened file's embedded input profile (status bar Input Profile menu).
    pub use_embedded_profile: bool,
}

impl Default for Prefs {
    fn default() -> Self {
        Self {
            holder: Holder::Film,
            orientation: Orientation::default(),
            output: Output::default(),
            dim_unit: 0,
            dim_ppcm: false,
            find_sort: 0,
            find_inset: 0.0,
            custom_formats: Vec::new(),
            curve_presets: Vec::new(),
            find_aspect_tolerance: imgproc::frames::DEFAULT_ASPECT_TOLERANCE * 100.0,
            zoom_fit_inset: imgproc::frames::DEFAULT_ZOOM_FIT_INSET,
            densito_unit: 0,
            densito_radius: 0,
            cms_input: "Built-in (sRGB)".into(),
            cms_working: "sRGB".into(),
            cms_intent: 0,
            cms_soft_proof: false,
            touchscreen_mode: false,
            loupe_zoom: DEFAULT_LOUPE_ZOOM,
            loupe_on: false,
            loupe_magnify: false,
            dust_marks_to_correct_on_save: true,
            frame_number_corners: FrameNumberCorners::default(),
            raw_white_balance: crate::state::RawWhiteBalance::default(),
            use_embedded_profile: true,
            frame_naming: FrameNaming::default(),
        }
    }
}

/// Named per-frame tool & processing preset (`presets/<name>.ron`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PresetFile {
    pub name: String,
    pub settings: FrameSettings,
}

/// Named multi-frame layout + settings (`framesets/<name>.ron`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FrameSetFile {
    pub name: String,
    pub holder: Holder,
    pub orientation: Orientation,
    pub frames: Vec<Frame>,
    pub active: usize,
}

/// Sidecar metadata for a cached prescan (`cache/prescan_<mode>.ron`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CachedPrescanMeta {
    pub dpi: u32,
    pub holder: Holder,
    pub orientation: Orientation,
    pub frames: Vec<Frame>,
    pub active: usize,
}

/// Default magnification of the Sharpening loupe.
pub const DEFAULT_LOUPE_ZOOM: f32 = 3.0;
/// Allowed loupe magnifications.
pub const LOUPE_ZOOM_RANGE: std::ops::RangeInclusive<f32> = 2.0..=8.0;

/// Root configuration directory for ScannerCraft.
pub fn config_dir() -> PathBuf {
    #[cfg(target_os = "windows")]
    {
        if let Some(app_data) = std::env::var_os("APPDATA") {
            return PathBuf::from(app_data).join("ScannerCraft");
        }
    }
    #[cfg(target_os = "macos")]
    {
        if let Some(home) = std::env::var_os("HOME") {
            return PathBuf::from(home)
                .join("Library")
                .join("Application Support")
                .join("ScannerCraft");
        }
    }
    #[cfg(all(not(target_os = "windows"), not(target_os = "macos")))]
    {
        if let Some(xdg) = std::env::var_os("XDG_CONFIG_HOME") {
            return PathBuf::from(xdg).join("scannercraft");
        }
        if let Some(home) = std::env::var_os("HOME") {
            return PathBuf::from(home).join(".config").join("scannercraft");
        }
    }
    PathBuf::from(".scannercraft")
}

fn holder_slug(h: Holder) -> &'static str {
    match h {
        Holder::Reflective => "reflective",
        Holder::Film => "film",
        Holder::Glass => "glass",
    }
}

fn sanitize_name(name: &str) -> String {
    let s: String = name
        .trim()
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | ' ') {
                c
            } else {
                '_'
            }
        })
        .collect();
    if s.is_empty() { "unnamed".into() } else { s }
}

fn write_ron<T: Serialize>(path: &Path, val: &T) -> Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("creating {}", parent.display()))?;
    }
    let pretty = ron::ser::PrettyConfig::default();
    let text = ron::ser::to_string_pretty(val, pretty).context("serialising RON")?;
    // File output spec §5h. Never unlink the last good copy on a rename failure.
    let mut tmp = tempfile::NamedTempFile::new_in(path.parent().unwrap_or(Path::new(".")))?;
    std::io::Write::write_all(&mut tmp, text.as_bytes())?;
    tmp.as_file().sync_all()?;
    tmp.persist(path)
        .map_err(|e| e.error)
        .with_context(|| format!("replacing {}", path.display()))?;
    Ok(())
}

fn read_ron<T: for<'de> Deserialize<'de>>(path: &Path) -> Result<T> {
    let text =
        std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
    ron::from_str(&text).with_context(|| format!("parsing {}", path.display()))
}

/// Copy a user file this version cannot read to `<name>.bad`, so that the next save does not
/// destroy what was in it.
pub fn set_aside(path: &Path) {
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(".bad");
    let copy = path.with_file_name(name);
    match std::fs::copy(path, &copy) {
        Ok(_) => log::warn!("kept the unreadable file as {}", copy.display()),
        Err(e) => log::warn!("could not back up {}: {e}", path.display()),
    }
}

// ---------------------------------------------------------------------------
// Preferences
// ---------------------------------------------------------------------------

pub fn load_prefs_in(root: &Path) -> Prefs {
    let path = root.join("prefs.ron");
    match read_ron(&path) {
        Ok(p) => p,
        Err(e) => {
            if path.exists() {
                log::warn!("failed to load {}: {e:#}; using defaults", path.display());
                set_aside(&path);
            }
            Prefs::default()
        }
    }
}

pub fn save_prefs_in(root: &Path, prefs: &Prefs) -> Result<()> {
    write_ron(&root.join("prefs.ron"), prefs)
}

pub fn load_prefs() -> Prefs {
    load_prefs_in(&config_dir())
}

pub fn save_prefs(prefs: &Prefs) -> Result<()> {
    save_prefs_in(&config_dir(), prefs)
}

fn list_ron_names<T: for<'de> Deserialize<'de>>(
    dir: &Path,
    name_of: impl Fn(T) -> String,
) -> Vec<String> {
    let mut names = Vec::new();
    if let Ok(rd) = std::fs::read_dir(dir) {
        for entry in rd.flatten() {
            let p = entry.path();
            if p.extension().and_then(|e| e.to_str()) == Some("ron") {
                if let Ok(item) = read_ron::<T>(&p) {
                    names.push(name_of(item));
                } else if let Some(stem) = p.file_stem().and_then(|s| s.to_str()) {
                    names.push(stem.to_string());
                }
            }
        }
    }
    names.sort_by_key(|s| s.to_lowercase());
    names
}

// ---------------------------------------------------------------------------
// Frame presets
// ---------------------------------------------------------------------------

pub fn list_presets_in(root: &Path) -> Vec<String> {
    list_ron_names::<PresetFile>(&root.join("presets"), |pf| pf.name)
}

pub fn save_preset_in(root: &Path, name: &str, settings: &FrameSettings) -> Result<()> {
    let clean = name.trim();
    anyhow::ensure!(!clean.is_empty(), "preset name cannot be empty");
    let path = root
        .join("presets")
        .join(format!("{}.ron", sanitize_name(clean)));
    write_ron(
        &path,
        &PresetFile {
            name: clean.to_string(),
            settings: settings.clone(),
        },
    )
}

pub fn load_preset_in(root: &Path, name: &str) -> Result<FrameSettings> {
    let path = root
        .join("presets")
        .join(format!("{}.ron", sanitize_name(name)));
    let pf: PresetFile = read_ron(&path)?;
    Ok(pf.settings)
}

pub fn delete_preset_in(root: &Path, name: &str) -> Result<()> {
    let path = root
        .join("presets")
        .join(format!("{}.ron", sanitize_name(name)));
    if path.exists() {
        std::fs::remove_file(&path).with_context(|| format!("removing {}", path.display()))?;
    }
    Ok(())
}

pub fn list_presets() -> Vec<String> {
    list_presets_in(&config_dir())
}

pub fn save_preset(name: &str, settings: &FrameSettings) -> Result<()> {
    save_preset_in(&config_dir(), name, settings)
}

pub fn load_preset(name: &str) -> Result<FrameSettings> {
    load_preset_in(&config_dir(), name)
}

pub fn delete_preset(name: &str) -> Result<()> {
    delete_preset_in(&config_dir(), name)
}

// ---------------------------------------------------------------------------
// Frame sets
// ---------------------------------------------------------------------------

pub fn list_framesets_in(root: &Path) -> Vec<String> {
    list_ron_names::<FrameSetFile>(&root.join("framesets"), |fs| fs.name)
}

pub fn save_frameset_in(root: &Path, set: &FrameSetFile) -> Result<()> {
    let clean = set.name.trim();
    anyhow::ensure!(!clean.is_empty(), "frame set name cannot be empty");
    let path = root
        .join("framesets")
        .join(format!("{}.ron", sanitize_name(clean)));
    write_ron(&path, set)
}

pub fn load_frameset_in(root: &Path, name: &str) -> Result<FrameSetFile> {
    let path = root
        .join("framesets")
        .join(format!("{}.ron", sanitize_name(name)));
    read_ron(&path)
}

pub fn delete_frameset_in(root: &Path, name: &str) -> Result<()> {
    let path = root
        .join("framesets")
        .join(format!("{}.ron", sanitize_name(name)));
    if path.exists() {
        std::fs::remove_file(&path).with_context(|| format!("removing {}", path.display()))?;
    }
    Ok(())
}

pub fn list_framesets() -> Vec<String> {
    list_framesets_in(&config_dir())
}

pub fn save_frameset(set: &FrameSetFile) -> Result<()> {
    save_frameset_in(&config_dir(), set)
}

pub fn load_frameset(name: &str) -> Result<FrameSetFile> {
    load_frameset_in(&config_dir(), name)
}

pub fn delete_frameset(name: &str) -> Result<()> {
    delete_frameset_in(&config_dir(), name)
}

// ---------------------------------------------------------------------------
// Cached prescans
// ---------------------------------------------------------------------------

fn cache_paths(root: &Path, holder: Holder) -> (PathBuf, PathBuf) {
    let slug = holder_slug(holder);
    let dir = root.join("cache");
    (
        dir.join(format!("prescan_{slug}.tif")),
        dir.join(format!("prescan_{slug}.ron")),
    )
}

pub fn save_cached_prescan_in(
    root: &Path,
    holder: Holder,
    img: &Image16,
    meta: &CachedPrescanMeta,
) -> Result<()> {
    let (tif, ron_path) = cache_paths(root, holder);
    if let Some(parent) = tif.parent() {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("creating {}", parent.display()))?;
    }
    let opts = fileout::TiffOptions {
        dpi: meta.dpi,
        ..Default::default()
    };
    let f = std::fs::File::create(&tif).with_context(|| format!("creating {}", tif.display()))?;
    fileout::write_tiff(f, img, &opts).with_context(|| format!("writing {}", tif.display()))?;
    write_ron(&ron_path, meta)
}

/// Update only the cached prescan's frame/settings sidecar if a cached TIFF already exists.
pub fn save_cached_meta_in(root: &Path, holder: Holder, meta: &CachedPrescanMeta) -> Result<()> {
    let (tif, ron_path) = cache_paths(root, holder);
    if tif.exists() {
        write_ron(&ron_path, meta)?;
    }
    Ok(())
}

pub fn load_cached_prescan_in(root: &Path, holder: Holder) -> Option<(Source, CachedPrescanMeta)> {
    let (tif, ron_path) = cache_paths(root, holder);
    if !tif.exists() || !ron_path.exists() {
        return None;
    }
    let meta: CachedPrescanMeta = read_ron(&ron_path).ok()?;
    let img = fileout::load_tiff16(&tif).ok()?;
    if img.channels() != 3 {
        return None;
    }
    let src = Source::new(img, None, None, meta.dpi.max(50), None, true);
    Some((src, meta))
}

pub fn clear_cached_prescan_in(root: &Path, holder: Holder) {
    let (tif, ron_path) = cache_paths(root, holder);
    let _ = std::fs::remove_file(tif);
    let _ = std::fs::remove_file(ron_path);
}

pub fn save_cached_prescan(holder: Holder, img: &Image16, meta: &CachedPrescanMeta) -> Result<()> {
    save_cached_prescan_in(&config_dir(), holder, img, meta)
}

pub fn save_cached_meta(holder: Holder, meta: &CachedPrescanMeta) -> Result<()> {
    save_cached_meta_in(&config_dir(), holder, meta)
}

pub fn load_cached_prescan(holder: Holder) -> Option<(Source, CachedPrescanMeta)> {
    load_cached_prescan_in(&config_dir(), holder)
}

pub fn clear_cached_prescan(holder: Holder) {
    clear_cached_prescan_in(&config_dir(), holder)
}

// ---------------------------------------------------------------------------
// IPTC / XMP Metadata Presets (`meta_presets/<name>.ron`)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MetaPresetFile {
    pub name: String,
    pub metadata: MetadataFields,
}

pub fn list_meta_presets() -> Vec<String> {
    list_ron_names::<MetaPresetFile>(&config_dir().join("meta_presets"), |mp| mp.name)
}

pub fn save_meta_preset(name: &str, metadata: &MetadataFields) -> Result<()> {
    let clean = name.trim();
    anyhow::ensure!(!clean.is_empty(), "metadata preset name cannot be empty");
    let path = config_dir()
        .join("meta_presets")
        .join(format!("{}.ron", sanitize_name(clean)));
    write_ron(
        &path,
        &MetaPresetFile {
            name: clean.to_string(),
            metadata: metadata.clone(),
        },
    )
}

pub fn load_meta_preset(name: &str) -> Result<MetadataFields> {
    let path = config_dir()
        .join("meta_presets")
        .join(format!("{}.ron", sanitize_name(name)));
    let mp: MetaPresetFile = read_ron(&path)?;
    Ok(mp.metadata)
}

pub fn delete_meta_preset(name: &str) -> Result<()> {
    let path = config_dir()
        .join("meta_presets")
        .join(format!("{}.ron", sanitize_name(name)));
    if path.exists() {
        std::fs::remove_file(&path)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::{Depth, FileType, Tool};

    fn tmp_root(tag: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("scannercraft-persist-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn settings_save_does_not_consume_another_writers_temp_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("prefs.ron");
        let other = path.with_extension("ron.tmp");
        std::fs::write(&other, b"other writer").unwrap();
        write_ron(&path, &1u32).unwrap();
        write_ron(&path, &2u32).unwrap();
        assert_eq!(read_ron::<u32>(&path).unwrap(), 2);
        assert_eq!(std::fs::read(other).unwrap(), b"other writer");
    }

    #[cfg(windows)]
    #[test]
    fn locked_preferences_survive_failed_replacement() {
        use std::os::windows::fs::OpenOptionsExt;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("prefs.ron");
        write_ron(&path, &1u32).unwrap();
        let lock = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(1)
            .open(&path)
            .unwrap();
        assert!(write_ron(&path, &2u32).is_err());
        drop(lock);
        assert_eq!(read_ron::<u32>(&path).unwrap(), 1);
        write_ron(&path, &3u32).unwrap();
        assert_eq!(read_ron::<u32>(&path).unwrap(), 3);
    }

    #[test]
    fn unreadable_preferences_are_kept_aside() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("prefs.ron");
        std::fs::write(&path, "(dim_unit: not a number").unwrap();
        assert_eq!(load_prefs_in(dir.path()), Prefs::default());
        save_prefs_in(dir.path(), &Prefs::default()).unwrap();
        let kept = std::fs::read_to_string(dir.path().join("prefs.ron.bad")).unwrap();
        assert_eq!(kept, "(dim_unit: not a number");
    }

    #[test]
    fn prefs_from_earlier_builds_keep_the_dust_marks_setting() {
        assert!(Prefs::default().dust_marks_to_correct_on_save);
        let p: Prefs = ron::from_str("(auto_soft_dust_correct_on_scan: false)").unwrap();
        assert!(!p.dust_marks_to_correct_on_save);
    }

    #[test]
    fn prefs_round_trip() {
        let root = tmp_root("prefs");
        let p = Prefs {
            holder: Holder::Glass,
            dim_unit: 2,
            dim_ppcm: true,
            find_inset: 1.5,
            densito_radius: 2,
            raw_white_balance: crate::state::RawWhiteBalance::Unity,
            ..Default::default()
        };
        save_prefs_in(&root, &p).unwrap();
        let got = load_prefs_in(&root);
        assert_eq!(got, p);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn prefs_without_raw_white_balance_default_to_as_shot() {
        // file input spec §5: older prefs.ron files have no key; they keep As Shot
        let p: Prefs = ron::from_str("(dim_unit: 1)").unwrap();
        assert_eq!(p.raw_white_balance, crate::state::RawWhiteBalance::AsShot);
        assert_eq!(
            crate::state::RawWhiteBalance::Unity.to_filein(),
            filein::WhiteBalanceMode::Unity
        );
    }

    #[test]
    fn touchscreen_mode_reads_the_old_key() {
        let p: Prefs = ron::from_str("(tablet_mode: true)").unwrap();
        assert!(p.touchscreen_mode);
    }

    #[test]
    fn presets_listing_removed_tools_still_load() {
        let s: FrameSettings =
            ron::from_str("(tools: [Histogram, Gradation, GlobalCc, SelectiveCc, Usm])").unwrap();
        assert_eq!(s.tools, vec![Tool::Histogram, Tool::Usm]);
    }

    #[test]
    fn preset_and_frameset_round_trip() {
        let root = tmp_root("presets");
        let mut s = FrameSettings {
            file_type: FileType::Jpeg,
            depth: Depth::To24,
            midtone_log: true,
            saturation: -25.0,
            ..Default::default()
        };
        s.open(Tool::Histogram);
        s.neutral_points.push(([0.52, 0.48, 0.41], 0.48));
        save_preset_in(&root, "Portra 400 Soft", &s).unwrap();
        assert_eq!(list_presets_in(&root), vec!["Portra 400 Soft"]);
        let loaded = load_preset_in(&root, "Portra 400 Soft").unwrap();
        assert_eq!(loaded, s);

        let f = Frame {
            rect: [0.1, 0.2, 0.8, 0.9],
            angle: 1.5,
            name: "Strip 1".into(),
            queued: true,
            settings: s,
        };
        let set = FrameSetFile {
            name: "6x6 Holder".into(),
            holder: Holder::Film,
            orientation: Orientation {
                turns: 1,
                flip_h: false,
                flip_v: true,
            },
            frames: vec![f],
            active: 0,
        };
        save_frameset_in(&root, &set).unwrap();
        assert_eq!(list_framesets_in(&root), vec!["6x6 Holder"]);
        assert_eq!(load_frameset_in(&root, "6x6 Holder").unwrap(), set);

        delete_preset_in(&root, "Portra 400 Soft").unwrap();
        delete_frameset_in(&root, "6x6 Holder").unwrap();
        assert!(list_presets_in(&root).is_empty());
        assert!(list_framesets_in(&root).is_empty());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn cached_prescan_round_trip() {
        let root = tmp_root("cache");
        let img = Image16::from_vec(16, 12, 3, vec![32_000; 16 * 12 * 3]).unwrap();
        let meta = CachedPrescanMeta {
            dpi: 300,
            holder: Holder::Film,
            orientation: Orientation::default(),
            frames: vec![Frame::default_for_area()],
            active: 0,
        };
        save_cached_prescan_in(&root, Holder::Film, &img, &meta).unwrap();
        let (src, got_meta) = load_cached_prescan_in(&root, Holder::Film).unwrap();
        assert_eq!(src.dpi, 300);
        assert!(src.from_scanner);
        assert_eq!((src.full.width(), src.full.height()), (16, 12));
        assert_eq!(got_meta, meta);
        clear_cached_prescan_in(&root, Holder::Film);
        assert!(load_cached_prescan_in(&root, Holder::Film).is_none());
        let _ = std::fs::remove_dir_all(&root);
    }
}
