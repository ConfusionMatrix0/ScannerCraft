//! Document state: the source image, frames and their per-frame settings.
//!
//! Frame geometry follows the frames spec (`research/frames-prescan.md`): frames
//! live in scanner orientation; rotation and flips only change how they are shown and how
//! the output is turned. Here rectangles are normalised to 0..1 of the source image.

use std::path::PathBuf;
use std::sync::Arc;

use imgproc::Image16;
use serde::{Deserialize, Serialize};

/// Image type menu: Positive Ctrl+1, Negative Ctrl+3 (Ctrl+2 stays free). Kodachrome is a film in the Slide Film
/// panel instead (color adjust spec §3b); frames saved with the old Kodachrome type load
/// as Positive.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ImageType {
    #[serde(alias = "Kodachrome")]
    Positive,
    Negative,
}

impl ImageType {
    pub const ALL: [ImageType; 2] = [ImageType::Positive, ImageType::Negative];
    pub fn label(self) -> &'static str {
        match self {
            ImageType::Positive => "Positive",
            ImageType::Negative => "Negative",
        }
    }
    /// The label in the Image Type menus, which say what Positive is for. The short
    /// [`Self::label`] stays on the button and in the status bar.
    pub fn menu_label(self) -> &'static str {
        match self {
            ImageType::Positive => "Positive (slides, prints)",
            ImageType::Negative => "Negative",
        }
    }
}

/// Default Vendor value for the Slide Film panel (disables dye-spectra processing).
pub const SLIDE_VENDOR_NONE: &str = "None";

fn default_slide_vendor() -> String {
    SLIDE_VENDOR_NONE.to_string()
}

/// Color depth menu (the entries our app supports).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Depth {
    /// 16-bit processing, 8-bit RGB output.
    To24,
    /// 16-bit RGB output.
    Bits48,
    /// 16-bit processing, 8-bit grayscale output.
    Gray8,
    /// 16-bit grayscale output.
    Gray16,
    /// Raw 16-bit color, no processing.
    #[serde(alias = "HdrRaw48")]
    Raw48,
    /// Raw 16-bit grayscale, no processing.
    #[serde(alias = "GrayHdrRaw16")]
    GrayRaw16,
    /// Raw 16-bit color plus a separate 16-bit infrared scan (`_ir.tif`, or `_ir.dng`
    /// beside a DNG).
    Raw48Ir,
}

impl Depth {
    pub const ALL: [Depth; 7] = [
        Depth::To24,
        Depth::Bits48,
        Depth::Gray8,
        Depth::Gray16,
        Depth::Raw48,
        Depth::GrayRaw16,
        Depth::Raw48Ir,
    ];
    pub fn label(self) -> &'static str {
        match self {
            Depth::To24 => "48 → 24 Bit",
            Depth::Bits48 => "48 Bit",
            Depth::Gray8 => "16 → 8 Bit",
            Depth::Gray16 => "16 Bit",
            Depth::Raw48 => "48 Bit RAW",
            Depth::GrayRaw16 => "16 Bit RAW",
            Depth::Raw48Ir => "48 Bit RAW + IR",
        }
    }
    /// The label in the Color Depth menus, which say that the 16 Bit options are black and
    /// white. The short [`Self::label`] stays on the depth button and in the status bar.
    pub fn menu_label(self) -> String {
        if self.is_gray() {
            format!("{} (B&W)", self.label())
        } else {
            self.label().into()
        }
    }
    /// What the option means, shown as a tip in the Color Depth menus (ui-layout spec §2).
    pub fn tip(self) -> &'static str {
        match self {
            Depth::To24 => "Works in 48 bit, saves 8 bits per color. Smaller files.",
            Depth::Bits48 => "Saves 16 bits per color. Best for editing the file later.",
            Depth::Gray8 => "Black and white. Works in 16 bit, saves 8 bit. Smaller files.",
            Depth::Gray16 => "Black and white. Saves 16 bit. Best for editing the file later.",
            Depth::Raw48 => {
                "Saves the scan as the scanner delivers it. Open it in ScannerCraft later to edit it."
            }
            Depth::GrayRaw16 => {
                "Black and white. Saves the scan as the scanner delivers it, to edit later."
            }
            Depth::Raw48Ir => {
                "Like 48 Bit RAW, plus the infrared scan in a second file for removing dust later."
            }
        }
    }
    pub fn is_raw(self) -> bool {
        matches!(self, Depth::Raw48 | Depth::GrayRaw16 | Depth::Raw48Ir)
    }
    pub fn is_gray(self) -> bool {
        matches!(self, Depth::Gray8 | Depth::Gray16 | Depth::GrayRaw16)
    }
    pub fn is_8bit(self) -> bool {
        matches!(self, Depth::To24 | Depth::Gray8)
    }
    /// Non-raw equivalent of this depth (for rendered output formats).
    pub fn non_raw(self) -> Self {
        match self {
            Depth::Raw48 | Depth::Raw48Ir => Depth::Bits48,
            Depth::GrayRaw16 => Depth::Gray16,
            other => other,
        }
    }
    /// 8-bit rendered equivalent of this depth (for JPEG).
    pub fn for_jpeg(self) -> Self {
        if self.is_gray() {
            Depth::Gray8
        } else {
            Depth::To24
        }
    }
}

/// Infrared dust removal mode (TC-09).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum DustMode {
    #[default]
    Correct,
    LightenOnly,
    Mark,
}

impl DustMode {
    pub const ALL: [DustMode; 3] = [DustMode::Correct, DustMode::LightenOnly, DustMode::Mark];
    pub fn label(self) -> &'static str {
        match self {
            DustMode::Correct => "Correct",
            DustMode::LightenOnly => "Lighten only",
            DustMode::Mark => "Mark",
        }
    }
}

/// Software dust removal (without IR) defect polarity (`software-dust-removal.md` §2, §4f).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum SoftDustPolarity {
    /// Dust as it is on film: it blocks light (dark on the raw scan).
    #[default]
    Auto,
    Dark,
    Bright,
    Both,
}

impl SoftDustPolarity {
    pub const ALL: [SoftDustPolarity; 4] = [
        SoftDustPolarity::Auto,
        SoftDustPolarity::Dark,
        SoftDustPolarity::Bright,
        SoftDustPolarity::Both,
    ];
    pub fn label(self) -> &'static str {
        match self {
            SoftDustPolarity::Auto => "Auto",
            SoftDustPolarity::Dark => "Dark",
            SoftDustPolarity::Bright => "Bright",
            SoftDustPolarity::Both => "Both",
        }
    }
}

/// Software dust removal output mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum SoftDustMode {
    #[default]
    Correct,
    Mark,
}

impl SoftDustMode {
    pub const ALL: [SoftDustMode; 2] = [SoftDustMode::Correct, SoftDustMode::Mark];
    pub fn label(self) -> &'static str {
        match self {
            SoftDustMode::Correct => "Correct",
            SoftDustMode::Mark => "Mark",
        }
    }
}

/// Scan mode (holder) menu.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Holder {
    Reflective,
    Film,
    /// Film lying directly on the glass (sheet film): found as sheets, not strips.
    Glass,
}

impl Holder {
    /// The scan area this holder uses (output spec §5g).
    pub fn bed(self) -> fileout::scan_area::BedArea {
        use fileout::scan_area::BedArea;
        match self {
            Holder::Reflective => BedArea::Reflective,
            Holder::Film => BedArea::FilmHolder,
            Holder::Glass => BedArea::FilmGlass,
        }
    }

    /// The holder that scans `area` (output spec §5g).
    pub fn from_bed(area: fileout::scan_area::BedArea) -> Self {
        use fileout::scan_area::BedArea;
        match area {
            BedArea::Reflective => Holder::Reflective,
            BedArea::FilmHolder => Holder::Film,
            BedArea::FilmGlass => Holder::Glass,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Holder::Reflective => "Prints and paper",
            Holder::Film => "Film in holder",
            Holder::Glass => "Film on glass",
        }
    }
    /// The label of the Scan Source button where the full one does not fit.
    pub fn short_label(self) -> &'static str {
        match self {
            Holder::Reflective => "Prints",
            Holder::Film | Holder::Glass => "Film",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum FileType {
    Tiff,
    Jpeg,
    Png,
    Psd,
    Dng,
    Jpeg2000,
    Pdf,
}

impl FileType {
    pub const ALL: [FileType; 7] = [
        FileType::Tiff,
        FileType::Jpeg,
        FileType::Jpeg2000,
        FileType::Png,
        FileType::Psd,
        FileType::Pdf,
        FileType::Dng,
    ];
    pub fn label(self) -> &'static str {
        match self {
            FileType::Tiff => "TIFF",
            FileType::Jpeg => "JPEG",
            FileType::Png => "PNG",
            FileType::Psd => "PSD",
            FileType::Dng => "DNG",
            FileType::Jpeg2000 => "JPEG 2000",
            FileType::Pdf => "PDF",
        }
    }
    pub fn ext(self) -> &'static str {
        match self {
            FileType::Tiff => "tif",
            FileType::Jpeg => "jpg",
            FileType::Png => "png",
            FileType::Psd => "psd",
            FileType::Dng => "dng",
            FileType::Jpeg2000 => "jp2",
            FileType::Pdf => "pdf",
        }
    }
    /// Only TIFF and DNG support un-rendered linear HDR RAW output.
    pub fn supports_raw(self) -> bool {
        matches!(self, FileType::Tiff | FileType::Dng)
    }
}

impl FrameSettings {
    /// File types offered as the second format: any but the first, and with an HDR RAW
    /// depth only those that can hold it.
    pub fn second_choices(&self) -> Vec<FileType> {
        FileType::ALL
            .into_iter()
            .filter(|&f| f != self.file_type && (!self.depth.is_raw() || f.supports_raw()))
            .collect()
    }

    /// The second format, if on and still valid for the first format and depth.
    pub fn second(&self) -> Option<FileType> {
        self.second_file_type
            .filter(|f| self.second_choices().contains(f))
    }

    /// "TIFF, JPEG" for the Job Manager.
    pub fn file_types_label(&self) -> String {
        match self.second() {
            Some(s) => format!("{}, {}", self.file_type.label(), s.label()),
            None => self.file_type.label().to_string(),
        }
    }
}

/// How a frame's film base was set (negative spec §5.4b).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum BaseSource {
    /// Searched automatically around the frame; `sides` that agreed (0 = not found).
    Auto { sides: u8 },
    /// Searching automatically, not run yet.
    #[default]
    AutoPending,
    /// Picked by the user with the Pick film base pipette.
    Picked,
    /// Read from the opened RAW negative's own file (output spec §5f): `auto` when it
    /// was found automatically at scan time (with its `sides`), else picked.
    FromFile { auto: bool, sides: u8 },
}

/// A frame's film base: the raw level of the bare film per channel (raw ÷ 65535), and
/// where it was read (source-normalised), for Show (negative spec §5.4b).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct FilmBase {
    pub source: BaseSource,
    pub value: Option<[f64; 3]>,
    pub at: Option<(f32, f32)>,
    /// The clearest level inside the frame (§5.4), the density test's reference when
    /// judging a picked square.
    pub frame_clear: Option<[f64; 3]>,
    /// How many readings (strips, or the picked square) the base was taken from.
    pub readings: u32,
    /// Every strip or square used, `[x0, y0, x1, y1]` source-normalised, for Show. Saved
    /// with the frame, so a picked base can still be shown after a restart.
    pub used: Vec<[f32; 4]>,
}

impl FilmBase {
    /// True while the automatic search owns the value.
    pub fn is_auto(&self) -> bool {
        matches!(
            self.source,
            BaseSource::Auto { .. } | BaseSource::AutoPending
        )
    }

    /// The Negative panel's source text.
    pub fn source_label(&self) -> String {
        match self.source {
            BaseSource::Auto { sides: 0 } | BaseSource::AutoPending if self.value.is_none() => {
                "measured from the picture".into()
            }
            BaseSource::Auto { sides } => format!(
                "Auto ({} reading{}, {sides} side{})",
                self.readings,
                if self.readings == 1 { "" } else { "s" },
                if sides == 1 { "" } else { "s" }
            ),
            BaseSource::AutoPending => "Auto".into(),
            BaseSource::Picked if self.readings == 0 => "Picked (1 mm square)".into(),
            BaseSource::Picked => format!(
                "Picked ({} reading{})",
                self.readings,
                if self.readings == 1 { "" } else { "s" }
            ),
            BaseSource::FromFile { auto: true, .. } => format!(
                "From file (Auto, {} reading{})",
                self.readings,
                if self.readings == 1 { "" } else { "s" }
            ),
            BaseSource::FromFile { auto: false, .. } => "From file (Picked)".into(),
        }
    }

    /// Auto found no bare film, so the in-frame estimate is used.
    pub fn not_found(&self) -> bool {
        self.is_auto() && self.value.is_none()
    }
}

/// Film-base and density levels found for a negative (inversion settings), per channel.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NegLevels {
    pub white: [f64; 3],
    pub black: [f64; 3],
    pub neutralize: [f64; 3],
}

/// The tool panels a frame can have. A tool takes part in processing only while its panel
/// is in that frame's stack **and** its enable checkbox is on; different frames have
/// independent tools and settings (frames/prescan spec §2.5, §3.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Tool {
    Histogram,
    ColorToGray,
    Usm,
    IrDust,
    SoftDust,
    Clone,
    Shadows,
    Grain,
    MultiExposure,
    Curves,
}

impl Tool {
    pub fn title(self) -> &'static str {
        match self {
            Tool::Histogram => "Input Histogram",
            Tool::ColorToGray => "B&W Mix",
            Tool::Usm => "Sharpening",
            Tool::IrDust => "IR Dust and Scratch Removal",
            Tool::SoftDust => "Software Dust",
            Tool::Clone => "Spot Retouch",
            Tool::Shadows => "Shadow Recovery",
            Tool::Grain => "Grain Reduction",
            Tool::MultiExposure => "Exposure Merge",
            Tool::Curves => "Curves",
        }
    }
}

/// Unsharp Mask presets: (name, Power %, Radius px). The values were chosen by the user
/// (2026-11-22; USM spec §4).
/// Threshold is 0 for every preset.
pub const USM_PRESETS: &[(&str, f32, f32)] = &[
    ("Very Light", 100.0, 0.9),
    ("Light", 125.0, 1.1),
    ("Normal", 175.0, 1.6),
    ("Strong", 250.0, 2.2),
    ("Very Strong", 325.0, 2.6),
];

/// The preset a new frame starts with ("Normal").
pub const USM_DEFAULT_PRESET: usize = 2;

/// The preset whose values the settings hold, or "Custom" (USM spec §4).
pub fn usm_preset_name(power: f32, radius: f32, threshold: f32) -> &'static str {
    USM_PRESETS
        .iter()
        .find(|(_, p, r)| {
            threshold == 0.0 && (power - p).abs() < 0.05 && (radius - r).abs() < 0.005
        })
        .map_or("Custom", |(name, _, _)| *name)
}

/// Built-in darkroom filter presets for Color-to-Grey `[R, Y, G, C, B, M]` (our own values).
/// Each unit moves a pixel's grey by 3 % of its amount of that color (color spec §3).
pub const C2G_PRESETS: &[(&str, [f32; 6])] = &[
    ("Normal", [0.0, 0.0, 0.0, 0.0, 0.0, 0.0]),
    ("Red 25A", [20.0, 8.0, -5.0, -15.0, -20.0, 5.0]),
    ("Orange 21", [15.0, 13.0, -2.0, -12.0, -17.0, 2.0]),
    ("Yellow 8", [7.0, 15.0, 3.0, -7.0, -12.0, 0.0]),
    ("Green 11", [-8.0, 7.0, 17.0, 5.0, -8.0, -7.0]),
    ("Blue 47", [-17.0, -13.0, -3.0, 10.0, 20.0, 7.0]),
];

/// Region mask shape for IR Dust Removal.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum MaskShapeKind {
    #[default]
    None,
    Rect,
    Ellipse,
}

impl MaskShapeKind {
    pub const ALL: [MaskShapeKind; 3] = [
        MaskShapeKind::None,
        MaskShapeKind::Rect,
        MaskShapeKind::Ellipse,
    ];
    pub fn label(self) -> &'static str {
        match self {
            MaskShapeKind::None => "Full frame",
            MaskShapeKind::Rect => "Rectangle",
            MaskShapeKind::Ellipse => "Ellipse",
        }
    }
}

/// Parametric region mask in frame-local normalised coordinates (`0..1`).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct RegionMask {
    pub shape: MaskShapeKind,
    pub rect: [f32; 4],
    pub invert: bool,
}

impl Default for RegionMask {
    fn default() -> Self {
        Self {
            shape: MaskShapeKind::None,
            rect: [0.15, 0.15, 0.85, 0.85],
            invert: false,
        }
    }
}

impl RegionMask {
    pub fn to_imgproc(self) -> Option<(imgproc::color::MaskShape, [f32; 4], bool)> {
        let shape = match self.shape {
            MaskShapeKind::None => return None,
            MaskShapeKind::Rect => imgproc::color::MaskShape::Rect,
            MaskShapeKind::Ellipse => imgproc::color::MaskShape::Ellipse,
        };
        Some((shape, self.rect, self.invert))
    }
}

/// What a dust brush's painted area means (ui spec §5f).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum BrushMode {
    /// Look for dust and scratches only in the painted area (green).
    #[default]
    Clean,
    /// Run normally everywhere, plus a high-sensitivity pass inside the painted area (cyan).
    Focus,
    /// Look for them everywhere except the painted area (red).
    Ignore,
}

impl BrushMode {
    pub const ALL: [BrushMode; 2] = [BrushMode::Clean, BrushMode::Ignore];
    pub const ALL_SOFT_DUST: [BrushMode; 3] =
        [BrushMode::Clean, BrushMode::Focus, BrushMode::Ignore];
    pub fn label(self) -> &'static str {
        match self {
            BrushMode::Clean => "Clean here",
            BrushMode::Focus => "Focus here",
            BrushMode::Ignore => "Ignore here",
        }
    }
}

/// One brush stamp in frame-local normalised coordinates; `radius` is a fraction of the
/// frame's shorter side.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct BrushStamp {
    pub at: [f32; 2],
    pub radius: f32,
    #[serde(default)]
    pub erase: bool,
}

/// A dust tool's painted mask (ui spec §5f): its mode, the brush radius in percent of the
/// frame's shorter side (at most [`BRUSH_MAX_PCT`]; the panel sets it in scan pixels, down
/// to a one-pixel brush), and the stamps in painting order.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct DustBrush {
    pub mode: BrushMode,
    pub size: f32,
    pub stamps: Vec<BrushStamp>,
}

impl Default for DustBrush {
    fn default() -> Self {
        Self {
            mode: BrushMode::Clean,
            size: 4.0,
            stamps: Vec::new(),
        }
    }
}

/// The largest dust brush radius, in percent of the frame's shorter side (ui spec §5f).
pub const BRUSH_MAX_PCT: f32 = 8.0;

impl DustBrush {
    /// A brush in `mode` with nothing painted.
    pub fn new(mode: BrushMode) -> Self {
        Self {
            mode,
            ..Self::default()
        }
    }

    pub fn to_imgproc(&self) -> imgproc::brush::BrushMask {
        imgproc::brush::BrushMask {
            mode: match self.mode {
                BrushMode::Clean => imgproc::brush::BrushMode::Clean,
                BrushMode::Focus => imgproc::brush::BrushMode::Focus,
                BrushMode::Ignore => imgproc::brush::BrushMode::Ignore,
            },
            stamps: self
                .stamps
                .iter()
                .map(|s| imgproc::brush::Stamp {
                    at: s.at,
                    radius: s.radius,
                    erase: s.erase,
                })
                .collect(),
        }
    }

    /// The mask for the pipeline, or `None` when nothing is painted on the frame, so the
    /// tool works on the whole frame as without a brush. Judged on a 512 × 512 raster of
    /// the whole frame, so a zoomed preview of part of the frame agrees with the scan.
    pub fn for_chain(&self) -> Option<imgproc::brush::BrushMask> {
        let m = self.to_imgproc();
        m.paints_anything(512, 512).then_some(m)
    }
}

/// Persisted manual spot-retouch / clone stamp in frame-local normalised coordinates.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct CloneStroke {
    pub src: [f32; 2],
    pub dst: [f32; 2],
    pub radius: f32,
    pub feather: f32,
    pub opacity: f32,
}

impl CloneStroke {
    pub fn to_imgproc(self) -> imgproc::clone::CloneStamp {
        imgproc::clone::CloneStamp {
            src: self.src,
            dst: self.dst,
            radius: self.radius,
            feather: self.feather,
            opacity: self.opacity,
        }
    }
}

/// What made the pixels of a picture: the Make and Model tags of its file.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Origin {
    pub make: String,
    pub model: String,
}

impl Origin {
    /// Make and model as one name, as a DNG needs it. `None` when the model is unknown.
    pub fn full_name(&self) -> Option<String> {
        let (make, model) = (self.make.trim(), self.model.trim());
        if model.is_empty() {
            return None;
        }
        // "NIKON CORPORATION" + "NIKON D850": the model already names the maker
        let maker = make.split_whitespace().next().unwrap_or("").to_lowercase();
        Some(if model.to_lowercase().starts_with(&maker) {
            model.into()
        } else {
            format!("{make} {model}")
        })
    }
}

/// The scanner name 0.1.0 put into every file unless it was changed. Preferences and
/// metadata presets of that version still hold it; blank now means the scanner used.
const OLD_SCANNER_MODEL: &str = "Perfection V800/V850 / GT-X980";

fn scanner_model_field<'de, D: serde::Deserializer<'de>>(d: D) -> Result<String, D::Error> {
    let name = String::deserialize(d)?;
    Ok(if name == OLD_SCANNER_MODEL {
        String::new()
    } else {
        name
    })
}

/// Persisted IPTC/EXIF/XMP metadata fields attached to exported files.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct MetadataFields {
    pub title: String,
    pub caption: String,
    pub creator: String,
    pub copyright: String,
    pub keywords: String,
    /// Blank: the film chosen in the Negative panel.
    pub film_stock: String,
    /// Blank: the scanner used, or what the opened file says.
    #[serde(deserialize_with = "scanner_model_field")]
    pub scanner_model: String,
}

impl MetadataFields {
    /// The tags of a saved picture made by `origin`; `scanned` when that is a scanner of ours,
    /// not something an opened file names. A model typed by the user replaces the name, and
    /// also drops the maker of an opened file, which it may not belong to.
    pub fn to_fileout(&self, origin: &Origin, scanned: bool) -> fileout::meta::Metadata {
        let own = self.scanner_model.trim();
        fileout::meta::Metadata {
            title: self.title.clone(),
            caption: self.caption.clone(),
            creator: self.creator.clone(),
            copyright: self.copyright.clone(),
            keywords: self.keywords.clone(),
            film_stock: self.film_stock.clone(),
            scanner_make: if own.is_empty() || scanned {
                origin.make.clone()
            } else {
                String::new()
            },
            scanner_model: if own.is_empty() {
                origin.model.clone()
            } else {
                own.into()
            },
        }
    }
}

/// Per-frame aspect-ratio lock for Scan Dimensions and canvas resizing.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, Default)]
pub enum AspectLock {
    #[default]
    Free,
    /// Native aspect ratio of the loaded image or prescan bed.
    AsShot,
    /// Frame's aspect ratio at the moment the lock was engaged.
    Original(f32),
    /// User-entered width : height ratio.
    Custom(f32, f32),
    R1x1,
    R2x1,
    R3x2,
    R4x3,
    R5x4,
    R7x5,
    R11x8_5,
    R16x9,
    R16x10,
}

impl AspectLock {
    pub fn label(self) -> &'static str {
        match self {
            Self::Free => "Free",
            Self::AsShot => "As Shot",
            Self::Original(_) => "Original",
            Self::Custom(_, _) => "Custom",
            Self::R1x1 => "1:1",
            Self::R2x1 => "2:1",
            Self::R3x2 => "3:2",
            Self::R4x3 => "4:3",
            Self::R5x4 => "5:4",
            Self::R7x5 => "7:5",
            Self::R11x8_5 => "11:8.5",
            Self::R16x9 => "16:9",
            Self::R16x10 => "16:10",
        }
    }

    /// Target display width / height ratio, or `None` when unlocked (`Free`).
    /// For fixed presets, flips orientation based on `portrait`.
    pub fn ratio(self, source_aspect: f32, portrait: bool) -> Option<f32> {
        let oriented = |long: f32, short: f32| {
            if portrait { short / long } else { long / short }
        };
        let orient_ratio = |r: f32| {
            let s = r.max(1e-3);
            let (long, short) = if s >= 1.0 { (s, 1.0) } else { (1.0, s) };
            oriented(long, short)
        };
        match self {
            Self::Free => None,
            Self::AsShot => Some(orient_ratio(source_aspect)),
            Self::Original(r) => Some(orient_ratio(r)),
            Self::Custom(w, h) => Some((w.max(0.01) / h.max(0.01)).clamp(0.05, 20.0)),
            Self::R1x1 => Some(1.0),
            Self::R2x1 => Some(oriented(2.0, 1.0)),
            Self::R3x2 => Some(oriented(3.0, 2.0)),
            Self::R4x3 => Some(oriented(4.0, 3.0)),
            Self::R5x4 => Some(oriented(5.0, 4.0)),
            Self::R7x5 => Some(oriented(7.0, 5.0)),
            Self::R11x8_5 => Some(oriented(11.0, 8.5)),
            Self::R16x9 => Some(oriented(16.0, 9.0)),
            Self::R16x10 => Some(oriented(16.0, 10.0)),
        }
    }
}

/// Everything that is set per frame (frames/prescan spec §3.1).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct FrameSettings {
    pub image_type: ImageType,
    /// Per-frame output file format, JPEG quality, and color depth.
    pub file_type: FileType,
    /// A second file format to save the same processed image in (our addition; `None`:
    /// off). The image is not scanned again and keeps the same bit depth, except that
    /// JPEG is always 8-bit.
    pub second_file_type: Option<FileType>,
    pub jpeg_quality: u8,
    pub depth: Depth,
    /// Tool panels in this frame's stack, in the order they were opened. Tools that have
    /// since been removed from the app are dropped when older presets are loaded.
    #[serde(deserialize_with = "de_tools")]
    pub tools: Vec<Tool>,
    // negative panel; vendor / type / ISO are placeholders until film profiles exist
    pub neg_vendor: String,
    pub neg_type: String,
    pub neg_iso: String,
    pub neg_exposure: f32,
    pub neg_tolerance: f32,
    pub neg_ccr: bool,
    pub neg_auto: bool,
    pub neg_levels: Option<NegLevels>,
    /// The film base from the bare film around the frame (negative spec §5.4b).
    pub neg_base: FilmBase,
    /// Slide film color for Positive frames (color adjust spec §3b), keyed by
    /// `(slide_vendor, slide_type, slide_iso)` in `slides.filmdb`. `"None"` disables it.
    #[serde(default = "default_slide_vendor")]
    pub slide_vendor: String,
    #[serde(default)]
    pub slide_type: String,
    #[serde(default)]
    pub slide_iso: String,
    /// Its strength in percent (0..100).
    pub slide_film_strength: f32,
    /// The opened file's embedded input profile while it is in use (file input spec §5a).
    /// Run-time only: set from the source and the Input Profile menu, never saved.
    #[serde(skip)]
    pub input_profile: Option<pipeline::chain::EmbeddedProfile>,
    // midtone curve shape for the Histogram midtone (N normal / L logarithmic);
    // saturation (−100..100 centered at 0, A adaptive / C classic)
    pub midtone_log: bool,
    pub saturation: f32,
    pub sat_protect: bool,
    /// Picture Settings (our basic tone stage, `imgproc::basic`): exposure in EV
    /// (−5..+5), the others −100..+100. They replace the older midtone / contrast /
    /// saturation sliders in that panel; `saturation` is no longer offered.
    pub basic_exposure: f32,
    pub basic_contrast: f32,
    pub basic_highlights: f32,
    pub basic_shadows: f32,
    pub basic_whites: f32,
    pub basic_blacks: f32,
    // histogram / automatics; levels per channel R, G, B on 0..255
    pub histogram_on: bool,
    pub auto: bool,
    pub cast_removal_on: bool,
    pub cast_removal: f32,
    pub shadow: [f32; 3],
    pub highlight: [f32; 3],
    /// Separate per-channel Histogram midtone (−100..100, independent of Picture Settings midtone).
    pub hist_midtone: [f32; 3],
    /// Up to 4 neutral pipette points: `([r, g, b], target_y)` in pre-gradation `0..1` space
    /// (they become the tone filter's anchors, tone spec §2.5).
    pub neutral_points: Vec<([f32; 3], f32)>,
    // color-to-grey (B&W channel mixer + darkroom toning)
    pub c2g_on: bool,
    pub c2g_preset: String,
    pub c2g_weights: [f32; 6],
    pub c2g_tint_hue: f32,
    pub c2g_tint_strength: f32,
    /// The color depth in use before B&W Mix switched the output to grey; restored when
    /// B&W Mix is turned off (see [`FrameSettings::sync_gray_output`]).
    pub c2g_prev_depth: Option<Depth>,
    // sharpening
    pub usm_on: bool,
    pub usm_power: f32,
    pub usm_radius: f32,
    pub usm_threshold: f32,
    // infrared dust removal
    pub dust_on: bool,
    pub dust_mode: DustMode,
    pub dust_auto: bool,
    pub dust_detection: u8,
    pub dust_size: u8,
    pub dust_mask: RegionMask,
    /// IR Dust's dust brush; Ignore here by default (ui spec §5f).
    pub dust_brush: DustBrush,
    // software dust removal (without IR; B&W silver film, positive slide film, prints)
    pub soft_dust_on: bool,
    pub soft_dust_mode: SoftDustMode,
    pub soft_dust_polarity: SoftDustPolarity,
    pub soft_dust_detection: u8,
    pub soft_dust_size: u8,
    pub soft_dust_extension: u8,
    /// Software Dust's dust brush; Clean here by default (ui spec §5f). Replaces the
    /// earlier ignore brush, whose stamps are not carried over.
    pub soft_dust_brush: DustBrush,
    // manual spot-retouch / clone stamp
    pub clone_on: bool,
    pub clone_radius: f32,
    pub clone_feather: f32,
    pub clone_opacity: f32,
    pub clone_strokes: Vec<CloneStroke>,
    // others
    pub shadows_on: bool,
    pub shadows_strength: u8,
    pub shadows_width: u8,
    pub grain_on: bool,
    pub grain_power: f32,
    pub me_on: bool,
    /// Curves (curves spec, our addition).
    pub curves_on: bool,
    pub curves: CurvesSettings,
    /// Per-frame aspect-ratio lock for Scan Dimensions and canvas resizing.
    #[serde(default)]
    pub aspect_lock: AspectLock,
}

/// Which curve the Curves panel shows and edits (curves spec §2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CurveChannel {
    /// The four-region curve (Shadows, Darks, Lights, Highlights).
    Region,
    #[default]
    Rgb,
    Red,
    Green,
    Blue,
}

impl CurveChannel {
    pub const ALL: [CurveChannel; 5] = [
        CurveChannel::Region,
        CurveChannel::Rgb,
        CurveChannel::Red,
        CurveChannel::Green,
        CurveChannel::Blue,
    ];
    pub fn label(self) -> &'static str {
        match self {
            CurveChannel::Region => "Region curve",
            CurveChannel::Rgb => "RGB point curve",
            CurveChannel::Red => "Red channel",
            CurveChannel::Green => "Green channel",
            CurveChannel::Blue => "Blue channel",
        }
    }
}

/// One frame's Curves settings (curves spec §3), stored with the frame.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct CurvesSettings {
    /// Shadows, Darks, Lights, Highlights, −100 … 100.
    pub region: [f32; 4],
    /// The three region splits in percent.
    pub splits: [f32; 3],
    /// Point curves as `[x, y]` in 0..1; empty means the identity.
    pub rgb: Vec<[f32; 2]>,
    pub red: Vec<[f32; 2]>,
    pub green: Vec<[f32; 2]>,
    pub blue: Vec<[f32; 2]>,
    /// Refine Saturation 0 … 100 (100 = the curves' own saturation).
    pub refine_saturation: f32,
    /// Luminance only: Region and RGB curves change lightness, not hue or saturation
    /// (curves spec §3f).
    pub luminance: bool,
}

impl Default for CurvesSettings {
    fn default() -> Self {
        Self {
            region: [0.0; 4],
            splits: [25.0, 50.0, 75.0],
            rgb: Vec::new(),
            red: Vec::new(),
            green: Vec::new(),
            blue: Vec::new(),
            refine_saturation: 100.0,
            luminance: false,
        }
    }
}

impl CurvesSettings {
    /// The points of a point curve, sorted, finite, at least the two end points.
    pub fn points(&self, ch: CurveChannel) -> Vec<[f32; 2]> {
        let v = match ch {
            CurveChannel::Red => &self.red,
            CurveChannel::Green => &self.green,
            CurveChannel::Blue => &self.blue,
            _ => &self.rgb,
        };
        let mut v: Vec<[f32; 2]> = v
            .iter()
            .copied()
            .filter(|p| p[0].is_finite() && p[1].is_finite())
            .collect();
        v.sort_by(|a, b| a[0].total_cmp(&b[0]));
        if v.len() < 2 {
            vec![[0.0, 0.0], [1.0, 1.0]]
        } else {
            v
        }
    }

    /// Store a point curve (an identity curve is stored empty).
    pub fn set_points(&mut self, ch: CurveChannel, pts: Vec<[f32; 2]>) {
        let id = pts.iter().all(|p| (p[0] - p[1]).abs() < 1e-6);
        let v = if id { Vec::new() } else { pts };
        match ch {
            CurveChannel::Red => self.red = v,
            CurveChannel::Green => self.green = v,
            CurveChannel::Blue => self.blue = v,
            CurveChannel::Rgb => self.rgb = v,
            CurveChannel::Region => {}
        }
    }

    /// Reset one channel (Region: amounts and splits).
    pub fn reset_channel(&mut self, ch: CurveChannel) {
        let d = CurvesSettings::default();
        match ch {
            CurveChannel::Region => {
                self.region = d.region;
                self.splits = d.splits;
            }
            c => self.set_points(c, Vec::new()),
        }
    }

    /// For the pipeline; `grey` drops the channel curves (a grey picture has no channels).
    pub fn to_imgproc(&self, grey: bool) -> imgproc::curves::Curves {
        let conv = |v: &Vec<[f32; 2]>| -> Vec<(f64, f64)> {
            v.iter()
                .map(|p| (f64::from(p[0]), f64::from(p[1])))
                .collect()
        };
        let chan = |v: &Vec<[f32; 2]>| if grey { Vec::new() } else { conv(v) };
        imgproc::curves::Curves {
            region_amounts: self.region.map(f64::from),
            region_splits: self.splits.map(f64::from),
            rgb: conv(&self.rgb),
            red: chan(&self.red),
            green: chan(&self.green),
            blue: chan(&self.blue),
            refine_saturation: f64::from(self.refine_saturation) / 100.0,
            luminance: self.luminance,
        }
    }

    /// The composite curve equals a built-in preset's points and no channel is shaped.
    pub fn matching_preset(&self) -> Option<&'static str> {
        if !(self.red.is_empty() && self.green.is_empty() && self.blue.is_empty()) {
            return None;
        }
        imgproc::curves::PRESETS.iter().find_map(|(name, pts)| {
            let same = pts.len() == self.rgb.len()
                && pts.iter().zip(&self.rgb).all(|(a, b)| {
                    (a.0 as f32 - b[0]).abs() < 1e-4 && (a.1 as f32 - b[1]).abs() < 1e-4
                });
            same.then_some(*name)
        })
    }
}

/// The tool names older presets and frame sets may hold, including tools since removed.
#[derive(Deserialize)]
enum StoredTool {
    Histogram,
    Gradation,
    GlobalCc,
    SelectiveCc,
    ColorToGray,
    Usm,
    IrDust,
    SoftDust,
    Clone,
    Shadows,
    Grain,
    MultiExposure,
    Curves,
}

/// Read a frame's tool stack, dropping the tools the app no longer has.
fn de_tools<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Vec<Tool>, D::Error> {
    let stored = Vec::<StoredTool>::deserialize(d)?;
    Ok(stored
        .into_iter()
        .filter_map(|t| match t {
            StoredTool::Histogram => Some(Tool::Histogram),
            StoredTool::Gradation | StoredTool::GlobalCc | StoredTool::SelectiveCc => None,
            StoredTool::ColorToGray => Some(Tool::ColorToGray),
            StoredTool::Usm => Some(Tool::Usm),
            StoredTool::IrDust => Some(Tool::IrDust),
            StoredTool::SoftDust => Some(Tool::SoftDust),
            StoredTool::Clone => Some(Tool::Clone),
            StoredTool::Shadows => Some(Tool::Shadows),
            StoredTool::Grain => Some(Tool::Grain),
            StoredTool::MultiExposure => Some(Tool::MultiExposure),
            StoredTool::Curves => Some(Tool::Curves),
        })
        .collect())
}

impl Default for FrameSettings {
    fn default() -> Self {
        Self {
            image_type: ImageType::Negative,
            file_type: FileType::Tiff,
            second_file_type: None,
            jpeg_quality: 95,
            depth: Depth::Bits48,
            tools: Vec::new(),
            neg_vendor: "Other".into(),
            neg_type: "Other".into(),
            neg_iso: "<Standard>".into(),
            neg_exposure: 0.0,
            slide_vendor: default_slide_vendor(),
            slide_type: String::new(),
            slide_iso: String::new(),
            slide_film_strength: 100.0,
            input_profile: None,
            neg_tolerance: 16.0,
            neg_ccr: true,
            neg_auto: true,
            neg_levels: None,
            neg_base: FilmBase::default(),
            basic_exposure: 0.0,
            basic_contrast: 0.0,
            basic_highlights: 0.0,
            basic_shadows: 0.0,
            basic_whites: 0.0,
            basic_blacks: 0.0,
            midtone_log: false,
            saturation: 0.0,
            sat_protect: true,
            histogram_on: true,
            auto: false,
            cast_removal_on: true,
            cast_removal: 100.0,
            shadow: [0.0; 3],
            highlight: [255.0; 3],
            hist_midtone: [0.0; 3],
            neutral_points: Vec::new(),
            c2g_on: true,
            c2g_preset: "Normal".into(),
            c2g_weights: [0.0; 6],
            c2g_tint_hue: 35.0,
            c2g_tint_strength: 0.0,
            c2g_prev_depth: None,
            usm_on: true,
            usm_power: USM_PRESETS[USM_DEFAULT_PRESET].1,
            usm_radius: USM_PRESETS[USM_DEFAULT_PRESET].2,
            usm_threshold: 0.0,
            dust_on: true,
            dust_mode: DustMode::Correct,
            dust_auto: true,
            dust_detection: 12,
            dust_size: 5,
            dust_mask: RegionMask::default(),
            dust_brush: DustBrush::new(BrushMode::Ignore),
            soft_dust_on: true,
            soft_dust_mode: SoftDustMode::Correct,
            soft_dust_polarity: SoftDustPolarity::Auto,
            soft_dust_detection: 10,
            soft_dust_size: 3,
            soft_dust_extension: 2,
            soft_dust_brush: DustBrush::new(BrushMode::Clean),
            clone_on: true,
            clone_radius: 1.5,
            clone_feather: 50.0,
            clone_opacity: 100.0,
            clone_strokes: Vec::new(),
            shadows_on: true,
            shadows_strength: 50,
            shadows_width: 25,
            grain_on: true,
            grain_power: 19.0,
            me_on: true,
            curves_on: true,
            curves: CurvesSettings::default(),
            aspect_lock: AspectLock::Free,
        }
    }
}

impl FrameSettings {
    /// The film chosen in the Negative panel, for a saved file's film tag; empty for the
    /// generic films ("Other / Other / <Standard>"), which name no film.
    pub fn negative_film_name(&self) -> String {
        [&self.neg_vendor, &self.neg_type, &self.neg_iso]
            .map(|s| s.trim())
            .into_iter()
            .filter(|s| !s.is_empty() && *s != "Other" && !s.starts_with('<'))
            .collect::<Vec<_>>()
            .join(" ")
    }

    /// Switch dust removal from Mark to Correct, so that a saved picture is repaired and not
    /// painted with marks. Returns true when something changed.
    pub fn dust_marks_to_correct(&mut self) -> bool {
        let ir = self.active(Tool::IrDust) && self.dust_mode == DustMode::Mark;
        let soft = self.active(Tool::SoftDust) && self.soft_dust_mode == SoftDustMode::Mark;
        if ir {
            self.dust_mode = DustMode::Correct;
        }
        if soft {
            self.soft_dust_mode = SoftDustMode::Correct;
        }
        ir || soft
    }

    /// True when `t` is in this frame's stack and switched on.
    pub fn active(&self, t: Tool) -> bool {
        self.tools.contains(&t) && self.enabled(t)
    }

    pub fn enabled(&self, t: Tool) -> bool {
        match t {
            Tool::Histogram => self.histogram_on,
            Tool::ColorToGray => self.c2g_on,
            Tool::Usm => self.usm_on,
            Tool::IrDust => self.dust_on,
            Tool::SoftDust => self.soft_dust_on,
            Tool::Clone => self.clone_on,
            Tool::Shadows => self.shadows_on,
            Tool::Grain => self.grain_on,
            Tool::MultiExposure => self.me_on,
            Tool::Curves => self.curves_on,
        }
    }

    pub fn set_enabled(&mut self, t: Tool, on: bool) {
        match t {
            Tool::Histogram => self.histogram_on = on,
            Tool::ColorToGray => self.c2g_on = on,
            Tool::Usm => self.usm_on = on,
            Tool::IrDust => self.dust_on = on,
            Tool::SoftDust => self.soft_dust_on = on,
            Tool::Clone => self.clone_on = on,
            Tool::Shadows => self.shadows_on = on,
            Tool::Grain => self.grain_on = on,
            Tool::MultiExposure => self.me_on = on,
            Tool::Curves => self.curves_on = on,
        }
    }

    /// Put the tool into the stack (if needed) and switch it on.
    pub fn open(&mut self, t: Tool) {
        if !self.tools.contains(&t) {
            self.tools.push(t);
        }
        self.set_enabled(t, true);
    }

    /// Take the tool out of the stack; it no longer takes part for this frame.
    pub fn close(&mut self, t: Tool) {
        self.tools.retain(|&x| x != t);
    }

    /// The dust brush of `t` (IR Dust or Software Dust; ui spec §5f).
    pub fn dust_brush_of(&self, t: Tool) -> &DustBrush {
        if t == Tool::IrDust {
            &self.dust_brush
        } else {
            &self.soft_dust_brush
        }
    }

    pub fn dust_brush_of_mut(&mut self, t: Tool) -> &mut DustBrush {
        if t == Tool::IrDust {
            &mut self.dust_brush
        } else {
            &mut self.soft_dust_brush
        }
    }

    /// Reset one tool's values to their defaults (enable state and stack unchanged).
    pub fn reset(&mut self, t: Tool) {
        let d = FrameSettings::default();
        match t {
            Tool::Histogram => {
                self.auto = d.auto;
                self.cast_removal_on = d.cast_removal_on;
                self.cast_removal = d.cast_removal;
                self.shadow = d.shadow;
                self.highlight = d.highlight;
                self.hist_midtone = d.hist_midtone;
                self.midtone_log = d.midtone_log;
                self.neutral_points.clear();
            }
            Tool::ColorToGray => {
                self.c2g_preset = d.c2g_preset;
                self.c2g_weights = d.c2g_weights;
                self.c2g_tint_hue = d.c2g_tint_hue;
                self.c2g_tint_strength = d.c2g_tint_strength;
            }
            Tool::Usm => {
                self.usm_power = d.usm_power;
                self.usm_radius = d.usm_radius;
                self.usm_threshold = d.usm_threshold;
            }
            Tool::IrDust => {
                self.dust_mode = d.dust_mode;
                self.dust_auto = d.dust_auto;
                self.dust_detection = d.dust_detection;
                self.dust_size = d.dust_size;
                self.dust_mask = d.dust_mask;
                self.dust_brush = d.dust_brush;
            }
            Tool::SoftDust => {
                self.soft_dust_mode = d.soft_dust_mode;
                self.soft_dust_polarity = d.soft_dust_polarity;
                self.soft_dust_detection = d.soft_dust_detection;
                self.soft_dust_size = d.soft_dust_size;
                self.soft_dust_extension = d.soft_dust_extension;
                self.soft_dust_brush = d.soft_dust_brush;
            }
            Tool::Clone => {
                self.clone_radius = d.clone_radius;
                self.clone_feather = d.clone_feather;
                self.clone_opacity = d.clone_opacity;
                self.clone_strokes.clear();
            }
            Tool::Shadows => {
                self.shadows_strength = d.shadows_strength;
                self.shadows_width = d.shadows_width;
            }
            Tool::Grain => self.grain_power = d.grain_power,
            Tool::MultiExposure => {}
            Tool::Curves => self.curves = d.curves,
        }
    }

    /// Reset the Slide Film panel: no film, full strength.
    pub fn reset_slide_film(&mut self) {
        self.slide_vendor = default_slide_vendor();
        self.slide_type.clear();
        self.slide_iso.clear();
        self.slide_film_strength = 100.0;
    }

    /// Reset Negative panel settings to defaults (TC-10).
    pub fn reset_negative(&mut self) {
        let d = FrameSettings::default();
        self.neg_vendor = d.neg_vendor;
        self.neg_type = d.neg_type;
        self.neg_iso = d.neg_iso;
        self.neg_exposure = d.neg_exposure;
        self.neg_tolerance = d.neg_tolerance;
        self.neg_ccr = d.neg_ccr;
        self.neg_auto = d.neg_auto;
        self.neg_base = d.neg_base;
    }

    /// Reset the Picture Settings panel to defaults (TC-10).
    pub fn reset_picture(&mut self) {
        let d = FrameSettings::default();
        self.basic_exposure = d.basic_exposure;
        self.basic_contrast = d.basic_contrast;
        self.basic_highlights = d.basic_highlights;
        self.basic_shadows = d.basic_shadows;
        self.basic_whites = d.basic_whites;
        self.basic_blacks = d.basic_blacks;
    }

    /// Change this frame's output file type while keeping its color depth compatible
    ///:
    /// - JPEG is always 8-bit rendered (never HDR RAW / 16-bit).
    /// - PNG and PSD are rendered formats (never HDR RAW / RAW with infrared).
    ///
    /// Returns `true` if `depth` also changed.
    pub fn set_file_type(&mut self, ft: FileType) -> bool {
        self.file_type = ft;
        if self.second_file_type == Some(ft) {
            self.second_file_type = None;
        }
        let old = self.depth;
        if ft == FileType::Jpeg {
            self.depth = self.depth.for_jpeg();
        } else if !ft.supports_raw() && self.depth.is_raw() {
            self.depth = self.depth.non_raw();
        }
        self.depth != old
    }

    /// Change this frame's color depth while keeping its file type compatible:
    /// - RAW modes (including 48 Bit RAW + IR) require TIFF or DNG.
    /// - 16-bit modes cannot write JPEG (switches to TIFF).
    pub fn set_depth(&mut self, d: Depth) {
        self.depth = d;
        if d.is_raw() && self.second_file_type.is_some_and(|f| !f.supports_raw()) {
            self.second_file_type = None;
        }
        let need_tiff = (d.is_raw() && !self.file_type.supports_raw())
            || (!d.is_8bit() && self.file_type == FileType::Jpeg);
        if need_tiff {
            self.file_type = FileType::Tiff;
        }
    }

    /// Keep the output grey while B&W Mix is in use (color spec §3: the
    /// color-to-grey filter requires grey output). Returns `true` if the depth changed.
    ///
    /// - Turned on with a color depth: remember it and switch to "16 Bit" grey ("16 → 8
    ///   Bit" for JPEG, which is 8-bit only).
    /// - Turned off after such a switch: put the remembered color depth back, unless the
    ///   user has changed the depth in the meantime.
    /// - A color depth chosen by hand while B&W Mix is on (e.g. for toning) is kept.
    pub fn sync_gray_output(&mut self) -> bool {
        let on = self.active(Tool::ColorToGray);
        match (on, self.c2g_prev_depth) {
            (true, None) if !self.depth.is_gray() => {
                self.c2g_prev_depth = Some(self.depth);
                let grey = if self.file_type == FileType::Jpeg {
                    Depth::Gray8
                } else {
                    Depth::Gray16
                };
                self.set_depth(grey);
                true
            }
            (false, Some(prev)) => {
                self.c2g_prev_depth = None;
                if self.depth.is_gray() {
                    self.set_depth(prev);
                    return true;
                }
                false
            }
            _ => false,
        }
    }
}

fn default_true() -> bool {
    true
}

/// A scan frame: rectangle (x0, y0, x1, y1) in 0..1 of the source, its filename, plus its settings.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Frame {
    pub rect: [f32; 4],
    /// Fine rotation in degrees, clockwise, in scanner orientation: the rectangle above
    /// is the frame before it is turned about its centre (frames spec §1).
    pub angle: f32,
    /// Per-frame output file stem (e.g. `"Image 1"`, shown in Scan Dimensions).
    pub name: String,
    /// Whether this frame is included in the Job Manager / Batch Scan queue.
    #[serde(default = "default_true")]
    pub queued: bool,
    pub settings: FrameSettings,
}

impl Default for Frame {
    fn default() -> Self {
        Self::default_for_area()
    }
}

impl Frame {
    /// The default frame: the whole area less a 5 % margin per side (frames spec [V]).
    pub fn default_for_area() -> Self {
        Self {
            rect: [0.05, 0.05, 0.95, 0.95],
            angle: 0.0,
            name: "Image 1".into(),
            queued: true,
            settings: FrameSettings::default(),
        }
    }

    /// Pixel rectangle (x, y, w, h) in an image of size `w × h`.
    pub fn pixels(&self, w: u32, h: u32) -> (u32, u32, u32, u32) {
        let [x0, y0, x1, y1] = self.rect;
        let px = |v: f32, n: u32| ((v.clamp(0.0, 1.0) * n as f32).round() as u32).min(n);
        let (a, b) = (px(x0.min(x1), w), px(y0.min(y1), h));
        let (c, d) = (px(x0.max(x1), w), px(y0.max(y1), h));
        (a, b, (c - a).max(1), (d - b).max(1))
    }

    /// Pixel bounding box (x, y, w, h) of the turned frame in an image of size `w × h`:
    /// the area to read before straightening (frames spec §4 step 2).
    pub fn bbox_pixels(&self, w: u32, h: u32) -> (u32, u32, u32, u32) {
        let (x, y, fw, fh) = self.pixels(w, h);
        if self.angle == 0.0 {
            return (x, y, fw, fh);
        }
        let (cx, cy) = (x as f32 + fw as f32 / 2.0, y as f32 + fh as f32 / 2.0);
        let (s, c) = self.angle.to_radians().sin_cos();
        let (hx, hy) = (fw as f32 / 2.0, fh as f32 / 2.0);
        let ex = hx * c.abs() + hy * s.abs();
        let ey = hx * s.abs() + hy * c.abs();
        let x0 = (cx - ex).floor().max(0.0) as u32;
        let y0 = (cy - ey).floor().max(0.0) as u32;
        let x1 = ((cx + ex).ceil() as u32).min(w);
        let y1 = ((cy + ey).ceil() as u32).min(h);
        (x0, y0, (x1 - x0).max(1), (y1 - y0).max(1))
    }

    /// Normalised `[x0, y0, x1, y1]` zoom-prescan area for this frame in source
    /// coordinates (frames/prescan spec §2.4): the rotated bounding box expanded by 3 %
    /// of its own width and height on each side, clamped to `[0, 1]`.
    ///
    /// Returns `None` if the frame already covers the maximum scan area (≥ 98 % on both
    /// axes): a full-bed frame cannot be zoomed.
    pub fn zoom_rect(&self, w: u32, h: u32) -> Option<[f32; 4]> {
        let (bx, by, bw, bh) = self.bbox_pixels(w.max(1), h.max(1));
        let x0 = bx as f32 / w.max(1) as f32;
        let y0 = by as f32 / h.max(1) as f32;
        let fw = bw as f32 / w.max(1) as f32;
        let fh = bh as f32 / h.max(1) as f32;
        if fw >= 0.98 && fh >= 0.98 {
            return None;
        }
        let mx = fw * 0.03;
        let my = fh * 0.03;
        let zx0 = (x0 - mx).clamp(0.0, 1.0);
        let zy0 = (y0 - my).clamp(0.0, 1.0);
        let zx1 = (x0 + fw + mx).clamp(0.0, 1.0);
        let zy1 = (y0 + fh + my).clamp(0.0, 1.0);
        if zx1 - zx0 < 1e-4 || zy1 - zy0 < 1e-4 {
            return None;
        }
        Some([zx0, zy0, zx1, zy1])
    }
}

/// High-resolution cropped source for the currently zoomed region: either a scanner zoom
/// prescan or a high-res crop from a loaded file (frames/prescan spec §2.4).
#[derive(Clone)]
pub struct ZoomSource {
    /// Normalised `[x0, y0, x1, y1]` in scanner/source orientation.
    pub rect: [f32; 4],
    /// Resolution of `raw` in ppi.
    pub dpi: u32,
    /// Scale relative to the full scan resolution (`zoom dpi / output ppi` for scanner
    /// zoom prescans, `1.0` for loaded files; used for preview filter scaling).
    pub scale: f32,
    pub raw: Arc<Image16>,
    pub ir: Option<Arc<Image16>>,
    pub long: Option<Arc<Image16>>,
}

/// Separator inserted between non-empty parts of an auto-generated frame name.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum NameSeparator {
    #[default]
    Space,
    Underscore,
    Hyphen,
    None,
}

impl NameSeparator {
    pub const ALL: [Self; 4] = [Self::Space, Self::Underscore, Self::Hyphen, Self::None];
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Space => " ",
            Self::Underscore => "_",
            Self::Hyphen => "-",
            Self::None => "",
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Self::Space => "Space",
            Self::Underscore => "_",
            Self::Hyphen => "-",
            Self::None => "None",
        }
    }
}

/// Zero-padding style for the frame number in auto-generated frame names.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum NumberPadding {
    #[default]
    None,
    Digits2,
    Digits3,
    Digits4,
    Auto,
}

impl NumberPadding {
    pub const ALL: [Self; 5] = [
        Self::None,
        Self::Digits2,
        Self::Digits3,
        Self::Digits4,
        Self::Auto,
    ];
    pub fn label(self) -> &'static str {
        match self {
            Self::None => "None (1)",
            Self::Digits2 => "2 digits (01)",
            Self::Digits3 => "3 digits (001)",
            Self::Digits4 => "4 digits (0001)",
            Self::Auto => "Auto (match count)",
        }
    }
    pub fn width(self, max_number: u32) -> usize {
        match self {
            Self::None => 1,
            Self::Digits2 => 2,
            Self::Digits3 => 3,
            Self::Digits4 => 4,
            Self::Auto => max_number.max(1).to_string().len(),
        }
    }
}

/// Configurable structure for auto-generated frame names (Options ▸ Frame Naming).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct FrameNaming {
    pub prefix: String,
    pub separator: NameSeparator,
    pub padding: NumberPadding,
    pub start_at: u32,
    pub suffix: String,
}

impl Default for FrameNaming {
    fn default() -> Self {
        Self {
            prefix: "Image".into(),
            separator: NameSeparator::Space,
            padding: NumberPadding::None,
            start_at: 1,
            suffix: String::new(),
        }
    }
}

impl FrameNaming {
    /// Format a frame name for `number`, using `max_number` to determine digit width when
    /// `padding` is [`NumberPadding::Auto`].
    pub fn format_name(&self, number: u32, max_number: u32) -> String {
        let w = self.padding.width(max_number);
        let num = format!("{number:0w$}");
        let mut parts: Vec<&str> = Vec::with_capacity(3);
        let p = self.prefix.trim();
        if !p.is_empty() {
            parts.push(p);
        }
        parts.push(&num);
        let s = self.suffix.trim();
        if !s.is_empty() {
            parts.push(s);
        }
        parts.join(self.separator.as_str())
    }
}

/// A frame size the user added with Scan Dimensions ▸ Format ▸ Add Frame Size… (ui-layout
/// spec, "Format"). Kept in `prefs.ron`; offered in the Format list and in Frame ▸ Find
/// Frames. Width and height are as entered; matching ignores which is which.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CustomFormat {
    pub label: String,
    pub width_mm: f32,
    pub height_mm: f32,
}

impl CustomFormat {
    /// Smallest and largest side accepted in the Add Frame Size dialog, in mm.
    pub const MIN_MM: f32 = 5.0;
    pub const MAX_MM: f32 = 300.0;

    pub fn short_mm(&self) -> f32 {
        self.width_mm.min(self.height_mm)
    }
    pub fn long_mm(&self) -> f32 {
        self.width_mm.max(self.height_mm)
    }
    /// "6 × 12 cm (56 × 112 mm)": the label with the size, as the Format list shows it.
    pub fn menu_label(&self) -> String {
        format!(
            "{} ({} × {} mm)",
            self.label,
            trim_mm(self.width_mm),
            trim_mm(self.height_mm)
        )
    }
    /// A usable entry: a label and both sides inside the accepted range.
    pub fn is_valid(&self) -> bool {
        let ok = |v: f32| v.is_finite() && (Self::MIN_MM..=Self::MAX_MM).contains(&v);
        !self.label.trim().is_empty() && ok(self.width_mm) && ok(self.height_mm)
    }
}

/// A millimetre value without a needless ".0" ("56", "41.5").
fn trim_mm(v: f32) -> String {
    let s = format!("{v:.1}");
    s.strip_suffix(".0").map(str::to_owned).unwrap_or(s)
}

/// Find Frames preferences (frames spec §3.6a).
#[derive(Debug, Clone, PartialEq)]
pub struct FindPrefs {
    pub sort: imgproc::frames::SortOrder,
    /// Shrink found frames inward by this percent of their longer side (frames spec §3.6a).
    pub inset: f32,
    /// Largest accepted difference, in percent, between a found frame's size across the
    /// strip and the film format's (frames spec §3a step 5a).
    pub aspect_tolerance: f32,
    /// Per-side inset, in percent, applied by Auto Fit on a zoomed frame (frames spec §3e).
    pub zoom_fit_inset: f32,
}

impl Default for FindPrefs {
    fn default() -> Self {
        Self {
            sort: imgproc::frames::SortOrder::Tblr,
            inset: 0.0,
            aspect_tolerance: imgproc::frames::DEFAULT_ASPECT_TOLERANCE * 100.0,
            zoom_fit_inset: imgproc::frames::DEFAULT_ZOOM_FIT_INSET,
        }
    }
}

/// The image the document works on: a loaded raw file, or a prescan from the scanner.
pub struct Source {
    pub full: Arc<Image16>,
    pub ir: Option<Arc<Image16>>,
    pub long: Option<Arc<Image16>>,
    /// Resolution of `full`.
    pub dpi: u32,
    /// The loaded file, if any.
    pub path: Option<PathBuf>,
    /// True when `full` is a scanner prescan; scans then go back to the scanner.
    pub from_scanner: bool,
    /// Preview copies (long side ≤ `PREVIEW_SIDE` for scanner prescans and full-bed
    /// files; 1:1 for other loaded files up to `FILE_PREVIEW_MAX_PIXELS`) and their
    /// scale to `full`.
    pub preview: Arc<Image16>,
    pub preview_ir: Option<Arc<Image16>>,
    pub preview_long: Option<Arc<Image16>>,
    pub preview_scale: f32,
    /// Lightweight downscaled proxy (long side ≤ `PREVIEW_SIDE`) always available for
    /// fast UI-thread analysis (Input Histogram, negative auto-levels, film base).
    /// Shares `preview` on scanner prescans.
    pub ui_proxy: Arc<Image16>,
    pub ui_proxy_scale: f32,
    /// The ICC profile embedded in the opened file, if it is a usable RGB input profile
    /// (file input spec §5a).
    pub embedded: Option<EmbeddedInfo>,
    /// The film base block of an opened RAW negative (output spec §5f), already checked.
    pub film_base: Option<fileout::film_base::FilmBaseXmp>,
    /// Set when the opened file is a full-bed scan (output spec §5g, ui spec §5g). A marked
    /// file has already been turned back into the scanner's orientation.
    pub full_bed: Option<fileout::scan_area::FullBed>,
    /// The scanner or camera an opened file names; empty for a prescan.
    pub origin: Origin,
}

/// An opened file's embedded RGB input profile (file input spec §5a).
#[derive(Debug, Clone)]
pub struct EmbeddedInfo {
    pub profile: pipeline::chain::EmbeddedProfile,
    /// The profile's description, for the Input Profile menu.
    pub description: String,
    /// The profile is ScannerCraft's own linear sRGB (our RAW files): converting through it
    /// changes nothing, so the stage is skipped.
    pub identity: bool,
}

impl EmbeddedInfo {
    /// Check `icc` and describe it; `None` for a profile that is not a usable RGB input
    /// profile (grey, CMYK, damaged).
    pub fn from_icc(icc: Vec<u8>) -> Option<Self> {
        use colormgmt::ProfileSource;
        let probe = Image16::from_vec(1, 1, 3, vec![32768; 3])?;
        ProfileSource::to_linear_srgb(&icc, &probe).ok()?;
        let identity = ProfileSource::LinearSrgb
            .icc_bytes()
            .is_ok_and(|b| b == icc);
        let description =
            ProfileSource::description(&icc).unwrap_or_else(|| "Embedded profile".into());
        Some(Self {
            profile: pipeline::chain::EmbeddedProfile::new(icc),
            description,
            identity,
        })
    }
}

pub const PREVIEW_SIDE: u32 = 1400;

/// The largest opened file previewed 1:1, in pixels (a 45 MP camera RAW still is). A
/// larger file, such as a full-bed scan, is previewed on a copy of at most this many
/// pixels; zoom and Save still read the full file (ui spec §5g) [I: the cap is ours,
/// chosen so the GPU preview textures fit in video memory].
pub const FILE_PREVIEW_MAX_PIXELS: u64 = 50_000_000;

impl Source {
    pub fn new(
        full: Image16,
        ir: Option<Image16>,
        long: Option<Image16>,
        dpi: u32,
        path: Option<PathBuf>,
        from_scanner: bool,
    ) -> Self {
        let side = full.width().max(full.height());
        // Loaded files already have full-resolution pixels in memory; keep them at 1:1 so
        // detail-sensitive tools (Software Dust, USM, etc.) never run on a downscaled copy,
        // unless the file is too large to preview whole
        let s = if !from_scanner {
            let px = u64::from(full.width()) * u64::from(full.height());
            if px > FILE_PREVIEW_MAX_PIXELS {
                (FILE_PREVIEW_MAX_PIXELS as f64 / px as f64).sqrt() as f32
            } else {
                1.0
            }
        } else {
            (PREVIEW_SIDE as f32 / side as f32).min(1.0)
        };
        Self::with_preview_scale(full, ir, long, dpi, path, from_scanner, s)
    }

    /// An opened full-bed scan, previewed like a prescan of its holder: a copy with the
    /// long side at `PREVIEW_SIDE`; frames are zoomed and saved from the full file
    /// (ui spec §5g).
    pub fn full_bed_file(
        full: Image16,
        ir: Option<Image16>,
        long: Option<Image16>,
        dpi: u32,
        path: PathBuf,
    ) -> Self {
        let side = full.width().max(full.height());
        let s = (PREVIEW_SIDE as f32 / side as f32).min(1.0);
        Self::with_preview_scale(full, ir, long, dpi, Some(path), false, s)
    }

    fn with_preview_scale(
        full: Image16,
        ir: Option<Image16>,
        long: Option<Image16>,
        dpi: u32,
        path: Option<PathBuf>,
        from_scanner: bool,
        s: f32,
    ) -> Self {
        let side = full.width().max(full.height());
        let pw = ((full.width() as f32 * s).round() as u32).max(1);
        let ph = ((full.height() as f32 * s).round() as u32).max(1);
        let full = Arc::new(full);
        let ir = ir.map(Arc::new);
        let long = long.map(Arc::new);
        let down = |i: &Arc<Image16>| {
            if s < 1.0 {
                Arc::new(imgproc::geometry::scale(
                    i,
                    pw,
                    ph,
                    imgproc::geometry::Kernel::Triangle,
                ))
            } else {
                Arc::clone(i)
            }
        };
        let preview = down(&full);
        let preview_ir = ir.as_ref().map(down);
        let preview_long = long.as_ref().map(down);
        let ui_proxy_scale = (PREVIEW_SIDE as f32 / side as f32).min(1.0);
        let ui_proxy = if (ui_proxy_scale - s).abs() < 1e-6 {
            preview.clone()
        } else {
            let uw = ((full.width() as f32 * ui_proxy_scale).round() as u32).max(1);
            let uh = ((full.height() as f32 * ui_proxy_scale).round() as u32).max(1);
            Arc::new(imgproc::geometry::scale(
                &full,
                uw,
                uh,
                imgproc::geometry::Kernel::Triangle,
            ))
        };
        Self {
            full,
            ir,
            long,
            dpi,
            path,
            from_scanner,
            preview,
            preview_ir,
            preview_long,
            preview_scale: s,
            ui_proxy,
            ui_proxy_scale,
            embedded: None,
            film_base: None,
            full_bed: None,
            origin: Origin::default(),
        }
    }

    /// Build a full-resolution preview crop of normalised source `rect` from `full`
    /// (for loaded files, matching a scanner zoom prescan at `scale = 1.0` so detail-sensitive
    /// tools like Software Dust see the unblurred pixels).
    /// `img` (the size of `full`) at the preview's size.
    pub fn to_preview_size(&self, img: Arc<Image16>) -> Arc<Image16> {
        let (pw, ph) = (self.preview.width(), self.preview.height());
        if (img.width(), img.height()) == (pw, ph) {
            img
        } else {
            Arc::new(imgproc::geometry::scale(
                &img,
                pw,
                ph,
                imgproc::geometry::Kernel::Triangle,
            ))
        }
    }

    pub fn crop_zoom(&self, rect: [f32; 4]) -> ZoomSource {
        let (fw, fh) = (self.full.width(), self.full.height());
        let px = |v: f32, n: u32| ((v.clamp(0.0, 1.0) * n as f32).round() as u32).min(n);
        let x0 = px(rect[0].min(rect[2]), fw);
        let y0 = px(rect[1].min(rect[3]), fh);
        let x1 = px(rect[0].max(rect[2]), fw).max((x0 + 1).min(fw));
        let y1 = px(rect[1].max(rect[3]), fh).max((y0 + 1).min(fh));
        let cw = (x1 - x0).max(1);
        let ch = (y1 - y0).max(1);
        let cut = |img: &Image16| img.crop(x0, y0, cw, ch);
        let actual_rect = [
            x0 as f32 / fw as f32,
            y0 as f32 / fh as f32,
            x1 as f32 / fw as f32,
            y1 as f32 / fh as f32,
        ];
        ZoomSource {
            rect: actual_rect,
            dpi: self.dpi,
            scale: 1.0,
            raw: Arc::new(cut(&self.full)),
            ir: self.ir.as_deref().map(|i| Arc::new(cut(i))),
            long: self.long.as_deref().map(|i| Arc::new(cut(i))),
        }
    }
}

/// Lossless TIFF compression preference.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum TiffCompPref {
    #[default]
    None,
    Lzw,
    Deflate,
}

impl TiffCompPref {
    pub const ALL: [TiffCompPref; 3] =
        [TiffCompPref::None, TiffCompPref::Lzw, TiffCompPref::Deflate];
    pub fn label(self) -> &'static str {
        match self {
            TiffCompPref::None => "Uncompressed",
            TiffCompPref::Lzw => "LZW (Lossless)",
            TiffCompPref::Deflate => "Deflate / ZIP (Lossless)",
        }
    }
    pub fn to_fileout(self) -> fileout::TiffCompression {
        match self {
            TiffCompPref::None => fileout::TiffCompression::None,
            TiffCompPref::Lzw => fileout::TiffCompression::Lzw,
            TiffCompPref::Deflate => fileout::TiffCompression::Deflate,
        }
    }
}

/// DNG LinearRaw compression preference.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum DngCompPref {
    #[default]
    LosslessJpeg,
    Uncompressed,
}

impl DngCompPref {
    pub const ALL: [DngCompPref; 2] = [DngCompPref::LosslessJpeg, DngCompPref::Uncompressed];
    pub fn label(self) -> &'static str {
        match self {
            DngCompPref::LosslessJpeg => "Lossless JPEG",
            DngCompPref::Uncompressed => "Uncompressed",
        }
    }
    pub fn to_fileout(self) -> fileout::dng::DngCompression {
        match self {
            DngCompPref::LosslessJpeg => fileout::dng::DngCompression::LosslessJpeg,
            DngCompPref::Uncompressed => fileout::dng::DngCompression::Uncompressed,
        }
    }
}

/// White balance used when developing a camera RAW file (Options ▸ File Input, file input
/// spec §5): the camera's recorded As-Shot multipliers, or none (unity). Applies to files
/// opened after it is changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum RawWhiteBalance {
    #[default]
    AsShot,
    Unity,
}

impl RawWhiteBalance {
    pub const ALL: [RawWhiteBalance; 2] = [RawWhiteBalance::AsShot, RawWhiteBalance::Unity];
    pub fn label(self) -> &'static str {
        match self {
            RawWhiteBalance::AsShot => "As Shot",
            RawWhiteBalance::Unity => "None (Unity)",
        }
    }
    pub fn to_filein(self) -> filein::WhiteBalanceMode {
        match self {
            RawWhiteBalance::AsShot => filein::WhiteBalanceMode::AsShot,
            RawWhiteBalance::Unity => filein::WhiteBalanceMode::Unity,
        }
    }
}

/// JPEG 2000 lossy method (file output spec §5a, `JPEG2000LossyOption`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum Jp2Lossy {
    #[default]
    Quality,
    Ratio,
    Size,
}

impl Jp2Lossy {
    pub const ALL: [Jp2Lossy; 3] = [Jp2Lossy::Quality, Jp2Lossy::Ratio, Jp2Lossy::Size];
    pub fn label(self) -> &'static str {
        match self {
            Jp2Lossy::Quality => "By Quality",
            Jp2Lossy::Ratio => "By Compression Ratio",
            Jp2Lossy::Size => "By File Size",
        }
    }
}

/// JPEG 2000 settings, with ranges and defaults (file output spec §5a).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Jp2Prefs {
    /// `JPEG2000IsLossless` (the spec gives no default; ours is lossless, for archiving).
    pub lossless: bool,
    pub lossy: Jp2Lossy,
    /// 5–100, default 100.
    pub quality: u8,
    /// Compression 1:n, n in 1–1000, default 10.
    pub ratio: u32,
    /// Target size in KB, 50–100 000, default 3000.
    pub size_kb: u32,
}

impl Default for Jp2Prefs {
    fn default() -> Self {
        use fileout::jp2::{QUALITY_DEFAULT, RATIO_DEFAULT, SIZE_KB_DEFAULT};
        Self {
            lossless: true,
            lossy: Jp2Lossy::Quality,
            quality: QUALITY_DEFAULT,
            ratio: RATIO_DEFAULT,
            size_kb: SIZE_KB_DEFAULT,
        }
    }
}

impl Jp2Prefs {
    pub fn to_fileout(self) -> fileout::jp2::J2kMode {
        use fileout::jp2::J2kMode;
        if self.lossless {
            return J2kMode::Lossless;
        }
        match self.lossy {
            Jp2Lossy::Quality => J2kMode::Quality(self.quality),
            Jp2Lossy::Ratio => J2kMode::Ratio(self.ratio),
            Jp2Lossy::Size => J2kMode::SizeKb(self.size_kb),
        }
    }
}

/// Which corners of each frame display the frame number badge.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum FrameNumberCorners {
    /// Bottom-right and top-left (default).
    #[default]
    TopLeftBottomRight,
    /// Top-right and bottom-left.
    TopRightBottomLeft,
    /// All four corners.
    AllFour,
}

impl FrameNumberCorners {
    pub const ALL: [FrameNumberCorners; 3] = [
        FrameNumberCorners::TopLeftBottomRight,
        FrameNumberCorners::TopRightBottomLeft,
        FrameNumberCorners::AllFour,
    ];
    pub fn label(self) -> &'static str {
        match self {
            FrameNumberCorners::TopLeftBottomRight => "Top-Left & Bottom-Right",
            FrameNumberCorners::TopRightBottomLeft => "Top-Right & Bottom-Left",
            FrameNumberCorners::AllFour => "All 4 Corners",
        }
    }
}

/// Shared output settings (Scan Dimensions panel); per-frame file format, JPEG quality,
/// and color depth live on [`FrameSettings`] so each frame can export in its own format.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Output {
    pub name: String,
    pub folder: PathBuf,
    /// Output resolution in ppi.
    pub ppi: u32,
    /// Output scale percentage (Expert Settings `Zoom %`, default 100.0).
    pub zoom_pct: f32,
    pub embed_profile: bool,
    pub tiff_compression: TiffCompPref,
    pub dng_compression: DngCompPref,
    /// JPEG 2000 compression (Options ▸ File Output Compression).
    pub jp2: Jp2Prefs,
    /// IPTC / EXIF / XMP metadata embedded into exported files.
    pub metadata: MetadataFields,
    /// Save frames' second file format in a subfolder of the output folder.
    pub second_in_subfolder: bool,
    /// That subfolder's name; empty: the second format's name (e.g. "JPEG").
    pub second_subfolder: String,
}

impl Default for Output {
    fn default() -> Self {
        Self {
            name: "Image 1".into(),
            folder: dirs_home().join("Pictures"),
            ppi: 2400,
            zoom_pct: 100.0,
            embed_profile: true,
            tiff_compression: TiffCompPref::default(),
            dng_compression: DngCompPref::default(),
            jp2: Jp2Prefs::default(),
            metadata: MetadataFields::default(),
            second_in_subfolder: true,
            second_subfolder: String::new(),
        }
    }
}

impl Output {
    /// Effective scan resolution in ppi (`ppi * zoom_pct / 100`, clamped to 50..=6400).
    pub fn effective_ppi(&self) -> u32 {
        ((self.ppi as f32) * (self.zoom_pct / 100.0))
            .round()
            .clamp(50.0, 6400.0) as u32
    }

    /// Where a frame's second file goes: the subfolder (named after the format when no
    /// name is set) inside `folder`, or `folder` itself.
    pub fn second_folder(&self, folder: &std::path::Path, ft: FileType) -> PathBuf {
        if !self.second_in_subfolder {
            return folder.to_path_buf();
        }
        let name = self.second_subfolder.trim();
        folder.join(if name.is_empty() { ft.label() } else { name })
    }
}

fn dirs_home() -> PathBuf {
    std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
}

/// Display orientation (Rot/Flip): quarter turns clockwise, then flips.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Orientation {
    pub turns: u8,
    pub flip_h: bool,
    pub flip_v: bool,
}

impl Orientation {
    /// Source (u, v) in 0..1 → display (u, v).
    pub fn to_display(self, mut u: f32, mut v: f32) -> (f32, f32) {
        for _ in 0..self.turns % 4 {
            (u, v) = (1.0 - v, u);
        }
        if self.flip_h {
            u = 1.0 - u;
        }
        if self.flip_v {
            v = 1.0 - v;
        }
        (u, v)
    }

    /// Display (u, v) → source (u, v).
    pub fn to_source(self, mut u: f32, mut v: f32) -> (f32, f32) {
        if self.flip_v {
            v = 1.0 - v;
        }
        if self.flip_h {
            u = 1.0 - u;
        }
        for _ in 0..self.turns % 4 {
            (u, v) = (v, 1.0 - u);
        }
        (u, v)
    }

    /// Display aspect: true when width and height swap.
    pub fn swaps(self) -> bool {
        self.turns % 2 == 1
    }

    /// The orientation that undoes this one (`inverse().to_display(to_display(p)) == p`).
    pub fn inverse(self) -> Self {
        let probes = [(0.1f32, 0.2f32), (0.7, 0.35)];
        for turns in 0..4 {
            for flip_h in [false, true] {
                for flip_v in [false, true] {
                    let c = Orientation {
                        turns,
                        flip_h,
                        flip_v,
                    };
                    let back = probes.iter().all(|&(u, v)| {
                        let (du, dv) = self.to_display(u, v);
                        let (bu, bv) = c.to_display(du, dv);
                        (bu - u).abs() < 1e-5 && (bv - v).abs() < 1e-5
                    });
                    if back {
                        return c;
                    }
                }
            }
        }
        Orientation::default()
    }

    /// The same turn as recorded in a full-bed marker (output spec §5g).
    pub fn from_turned(t: fileout::scan_area::Turned) -> Self {
        Orientation {
            turns: t.turns % 4,
            flip_h: t.flip_h,
            flip_v: t.flip_v,
        }
    }

    pub fn to_turned(self) -> fileout::scan_area::Turned {
        fileout::scan_area::Turned {
            turns: self.turns % 4,
            flip_h: self.flip_h,
            flip_v: self.flip_v,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blank_scanner_field_takes_the_name_of_what_made_the_picture() {
        let scanner = Origin {
            make: "Epson".into(),
            model: "GT-X980".into(),
        };
        let mut m = MetadataFields::default();
        let tags = |m: &MetadataFields, o: &Origin, scanned| {
            let t = m.to_fileout(o, scanned);
            (t.scanner_make, t.scanner_model)
        };
        assert_eq!(tags(&m, &scanner, true), ("Epson".into(), "GT-X980".into()));
        // an opened picture that names nothing gets no scanner
        assert_eq!(
            tags(&m, &Origin::default(), false),
            (String::new(), String::new())
        );
        m.scanner_model = "My scanner".into();
        assert_eq!(
            tags(&m, &scanner, true),
            ("Epson".into(), "My scanner".into())
        );
        assert_eq!(
            tags(&m, &scanner, false),
            (String::new(), "My scanner".into())
        );
    }

    #[test]
    fn the_scanner_name_stored_by_0_1_0_counts_as_blank() {
        let old = r#"(title:"Kept",scanner_model:"Perfection V800/V850 / GT-X980")"#;
        let m: MetadataFields = ron::from_str(old).unwrap();
        assert_eq!((m.title.as_str(), m.scanner_model.as_str()), ("Kept", ""));
        let own: MetadataFields = ron::from_str(r#"(scanner_model:"LS-50")"#).unwrap();
        assert_eq!(own.scanner_model, "LS-50");
    }

    #[test]
    fn generic_films_are_not_named() {
        let mut s = FrameSettings::default();
        assert_eq!(s.negative_film_name(), "");
        s.neg_iso = "<Monochrome>".into();
        assert_eq!(s.negative_film_name(), "");
        s.neg_vendor = "Kodak".into();
        s.neg_type = "Portra".into();
        s.neg_iso = "400".into();
        assert_eq!(s.negative_film_name(), "Kodak Portra 400");
    }

    #[test]
    fn full_name_says_the_maker_once() {
        let name = |make: &str, model: &str| {
            Origin {
                make: make.into(),
                model: model.into(),
            }
            .full_name()
        };
        assert_eq!(
            name("NIKON CORPORATION", "NIKON D850").as_deref(),
            Some("NIKON D850")
        );
        assert_eq!(name("Epson", "GT-X980").as_deref(), Some("Epson GT-X980"));
        assert_eq!(name("", "X100").as_deref(), Some("X100"));
        assert_eq!(name("Epson", " "), None);
    }

    #[test]
    fn the_gray_depths_say_so_in_the_menu() {
        assert_eq!(Depth::Gray8.menu_label(), "16 → 8 Bit (B&W)");
        assert_eq!(Depth::Gray16.menu_label(), "16 Bit (B&W)");
        assert_eq!(Depth::GrayRaw16.menu_label(), "16 Bit RAW (B&W)");
        for d in Depth::ALL {
            assert_eq!(d.menu_label().ends_with("(B&W)"), d.is_gray());
        }
    }

    #[test]
    fn both_dust_tools_switch_from_mark_to_correct() {
        let marked = |tools: Vec<Tool>| FrameSettings {
            tools,
            dust_mode: DustMode::Mark,
            soft_dust_mode: SoftDustMode::Mark,
            ..Default::default()
        };
        let mut s = marked(vec![Tool::IrDust, Tool::SoftDust]);
        assert!(s.dust_marks_to_correct());
        assert_eq!(s.dust_mode, DustMode::Correct);
        assert_eq!(s.soft_dust_mode, SoftDustMode::Correct);
        assert!(!s.dust_marks_to_correct(), "nothing left to change");

        // a tool that is not in use, or is switched off, keeps its mode
        let mut s = marked(vec![Tool::IrDust]);
        assert!(s.dust_marks_to_correct());
        assert_eq!(s.dust_mode, DustMode::Correct);
        assert_eq!(s.soft_dust_mode, SoftDustMode::Mark);
        let mut s = marked(vec![Tool::IrDust]);
        s.dust_on = false;
        assert!(!s.dust_marks_to_correct());
        assert_eq!(s.dust_mode, DustMode::Mark);

        // Lighten only repairs the picture, so it stays
        let mut s = marked(vec![Tool::IrDust]);
        s.dust_mode = DustMode::LightenOnly;
        assert!(!s.dust_marks_to_correct());
        assert_eq!(s.dust_mode, DustMode::LightenOnly);
    }

    #[test]
    fn orientation_inverse_undoes_every_turn() {
        for turns in 0..4 {
            for flip_h in [false, true] {
                for flip_v in [false, true] {
                    let o = Orientation {
                        turns,
                        flip_h,
                        flip_v,
                    };
                    let inv = o.inverse();
                    let (u, v) = o.to_display(0.2, 0.9);
                    let (bu, bv) = inv.to_display(u, v);
                    assert!((bu - 0.2).abs() < 1e-5 && (bv - 0.9).abs() < 1e-5, "{o:?}");
                }
            }
        }
    }

    #[test]
    fn usm_preset_name_matches_values_or_custom() {
        // USM spec §4a: a new frame starts on Normal
        let d = FrameSettings::default();
        assert_eq!(
            usm_preset_name(d.usm_power, d.usm_radius, d.usm_threshold),
            "Normal"
        );
        assert_eq!(usm_preset_name(325.0, 2.6, 0.0), "Very Strong");
        assert_eq!(usm_preset_name(175.0, 1.7, 0.0), "Custom");
        assert_eq!(usm_preset_name(175.0, 1.6, 5.0), "Custom");
    }

    #[test]
    fn bw_mix_switches_to_grey_and_back() {
        let mut s = FrameSettings {
            depth: Depth::Bits48,
            ..Default::default()
        };
        s.open(Tool::ColorToGray);
        assert!(s.sync_gray_output());
        assert_eq!(s.depth, Depth::Gray16);
        assert!(!s.sync_gray_output(), "stable while on");
        s.close(Tool::ColorToGray);
        assert!(s.sync_gray_output());
        assert_eq!(s.depth, Depth::Bits48);
        assert_eq!(s.c2g_prev_depth, None);
    }

    #[test]
    fn bw_mix_keeps_jpeg_and_a_hand_picked_color_depth() {
        let mut s = FrameSettings::default();
        assert!(s.set_file_type(FileType::Jpeg));
        s.open(Tool::ColorToGray);
        s.sync_gray_output();
        assert_eq!((s.depth, s.file_type), (Depth::Gray8, FileType::Jpeg));
        // the user picks color again for toning: kept while B&W Mix stays on
        s.set_depth(Depth::To24);
        assert!(!s.sync_gray_output());
        assert_eq!(s.depth, Depth::To24);
        // turning it off leaves the hand-picked color depth alone
        s.set_enabled(Tool::ColorToGray, false);
        assert!(!s.sync_gray_output());
        assert_eq!(s.depth, Depth::To24);
    }

    #[test]
    fn orientation_round_trips() {
        for turns in 0..4 {
            for fh in [false, true] {
                for fv in [false, true] {
                    let o = Orientation {
                        turns,
                        flip_h: fh,
                        flip_v: fv,
                    };
                    let (u, v) = o.to_display(0.2, 0.7);
                    let (a, b) = o.to_source(u, v);
                    assert!((a - 0.2).abs() < 1e-6 && (b - 0.7).abs() < 1e-6, "{o:?}");
                }
            }
        }
        // one clockwise turn: the top-left corner goes to the top-right
        let o = Orientation {
            turns: 1,
            ..Default::default()
        };
        assert_eq!(o.to_display(0.0, 0.0), (1.0, 0.0));
    }

    #[test]
    fn rotated_bbox_grows() {
        let mut f = Frame::default_for_area();
        f.rect = [0.4, 0.4, 0.6, 0.6];
        assert_eq!(f.bbox_pixels(1000, 1000), (400, 400, 200, 200));
        f.angle = 45.0;
        let (x, y, w, h) = f.bbox_pixels(1000, 1000);
        assert!((w as f32 - 283.0).abs() <= 2.0 && (h as f32 - 283.0).abs() <= 2.0);
        assert!(x < 400 && y < 400);
    }

    #[test]
    fn default_frame_has_five_percent_margin() {
        let f = Frame::default_for_area();
        assert_eq!(f.pixels(1000, 2000), (50, 100, 900, 1800));
    }

    #[test]
    fn zoom_rect_adds_three_percent_margin_clamps_and_refuses_max_frame() {
        // Interior frame: +3 % of its own width/height per side (frames/prescan spec §2.4).
        let mut f = Frame::default_for_area();
        f.rect = [0.2, 0.3, 0.6, 0.7]; // 0.4 × 0.4
        let z = f.zoom_rect(1000, 1000).expect("interior frame zooms");
        assert!((z[0] - (0.2 - 0.012)).abs() < 2e-3, "{z:?}");
        assert!((z[1] - (0.3 - 0.012)).abs() < 2e-3, "{z:?}");
        assert!((z[2] - (0.6 + 0.012)).abs() < 2e-3, "{z:?}");
        assert!((z[3] - (0.7 + 0.012)).abs() < 2e-3, "{z:?}");

        // Edge frame: strictly clamped to [0, 1].
        f.rect = [0.0, 0.0, 0.3, 0.3];
        let z = f.zoom_rect(1000, 1000).expect("edge frame zooms");
        assert!(z[0] >= 0.0 && z[1] >= 0.0 && z[2] <= 1.0 && z[3] <= 1.0);

        // Full-bed frame: refused (frames/prescan spec §2.4).
        f.rect = [0.0, 0.0, 1.0, 1.0];
        assert!(f.zoom_rect(1000, 1000).is_none());
    }

    #[test]
    fn frame_depth_and_file_type_stay_compatible() {
        let mut s = FrameSettings {
            file_type: FileType::Dng,
            depth: Depth::Raw48,
            ..Default::default()
        };
        // Switching from RAW DNG to JPEG switches depth to 8-bit rendered (not RAW).
        assert!(s.set_file_type(FileType::Jpeg));
        assert_eq!(s.depth, Depth::To24);
        assert!(!s.depth.is_raw());

        // Switching to PNG/PSD from RAW switches to 48-bit rendered.
        s.set_depth(Depth::Raw48);
        assert_eq!(s.file_type, FileType::Tiff);
        assert!(s.set_file_type(FileType::Png));
        assert_eq!(s.depth, Depth::Bits48);

        // Selecting 48 Bit RAW + IR keeps DNG (since IR writes a sibling `_ir.dng`).
        s.set_file_type(FileType::Dng);
        s.set_depth(Depth::Raw48Ir);
        assert_eq!(s.file_type, FileType::Dng);

        // Grayscale RAW -> JPEG becomes 8-bit grayscale.
        s.set_depth(Depth::GrayRaw16);
        assert!(s.set_file_type(FileType::Jpeg));
        assert_eq!(s.depth, Depth::Gray8);
    }

    #[test]
    fn frame_naming_formats_patterns() {
        let def = FrameNaming::default();
        assert_eq!(def.format_name(1, 31), "Image 1");
        assert_eq!(def.format_name(31, 31), "Image 31");

        let custom = FrameNaming {
            prefix: "Roll04".into(),
            separator: NameSeparator::Underscore,
            padding: NumberPadding::Digits2,
            start_at: 1,
            suffix: "hf".into(),
        };
        assert_eq!(custom.format_name(1, 31), "Roll04_01_hf");
        assert_eq!(custom.format_name(31, 31), "Roll04_31_hf");

        let bare = FrameNaming {
            prefix: "  ".into(),
            separator: NameSeparator::None,
            padding: NumberPadding::Digits3,
            start_at: 1,
            suffix: "".into(),
        };
        assert_eq!(bare.format_name(7, 31), "007");

        let auto_pad = FrameNaming {
            prefix: "Img".into(),
            separator: NameSeparator::Hyphen,
            padding: NumberPadding::Auto,
            start_at: 1,
            suffix: "raw".into(),
        };
        assert_eq!(auto_pad.format_name(1, 9), "Img-1-raw");
        assert_eq!(auto_pad.format_name(1, 31), "Img-01-raw");
        assert_eq!(auto_pad.format_name(1, 120), "Img-001-raw");
    }
}
