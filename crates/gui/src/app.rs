//! The main window, laid out as in `research/ui-layout.md` §3a:
//! menu bar; top toolbar; left column (four drop-down buttons, the panel stack, scanner
//! status); narrow tool strip; preview with frames; status bar.
//!
//! Tools have descriptive names: Unsharp Masking, IR Dust Removal, Shadow Recovery, Grain Reduction,
//! Multi-Exposure, Negative.

use std::sync::Arc;

use eframe::egui::{
    self, Align2, Color32, CornerRadius, CursorIcon, FontId, Key, KeyboardShortcut, Modifiers,
    Pos2, Rect, Sense, Stroke, StrokeKind, Vec2,
};
use imgproc::Image16;

use crate::build::{self, Target};
use crate::icons::{self, Icon};
use crate::state::{
    Depth, FileType, Frame, FrameSettings, Holder, ImageType, Orientation, Output, Source, Tool,
};
use crate::worker::{self, Export, FrameJob, Msg, PreviewJob, Task, Workers};

mod canvas;
mod curves;
pub(crate) use curves::CurvePreset;
mod dialogs;
mod focus_tune;
mod loupe;
mod panels;
mod start;

/// Densitometer reading: raw RGB, processed RGB, source position (0..1).
type Densito = ([u16; 3], [u16; 3], (f32, f32));

#[derive(Debug, Clone, Copy)]
enum Drag {
    None,
    /// Screen position where a new frame started.
    Create {
        start: Pos2,
        /// True once the frame has been added.
        made: bool,
    },
    /// Pointer start and the frame's unrotated screen rectangle.
    Move {
        start: Pos2,
        orig: Rect,
    },
    Resize {
        edges: [bool; 4],
        orig: Rect,
    },
    /// Turning the active frame about its centre.
    Rotate {
        centre: Pos2,
        start_deg: f32,
        orig: f32,
    },
    /// Ctrl + drag zoom rectangle (frames/prescan spec §3.6).
    Zoom {
        start: Pos2,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum IconSize {
    Normal,
    Medium,
    Small,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Action {
    Open,
    LoadIr,
    Prescan,
    Cancel,
    Scan,
    BatchScan,
    Quit,
    SetType(ImageType),
    RotCcw,
    RotCw,
    FlipH,
    FlipV,
    Auto,
    AutoCcr,
    ResetAuto,
    OpenTool(Tool),
    ToggleActiveTool,
    ZoomIn,
    ZoomOut,
    NewFrame,
    DrawFrame,
    Duplicate,
    NextFrame,
    PrevFrame,
    DeleteActive,
    DeleteAll,
    CopySettingsAll,
    ResetFrame,
    MaximiseActive,
    /// Find frames; the nominal frame length along the strip in mm, if a format is chosen.
    FindFrames(Option<f32>),
    /// Find sheets on the glass; (short, long) side in mm.
    FindSheet(f32, f32),
    /// Find mounted 35 mm slides in a slide holder.
    FindSlides,
    /// Find frames of a user-added frame size (index into `custom_formats`).
    FindCustom(usize),
    /// Fit and straighten the active frame from the zoomed-in prescan or crop.
    AutoFitFrame,
    Options,
    FlipOrientation,
    ExpandDocks,
    CollapseDocks,
    Shortcuts,
    About,
    Info,
    Undo,
    Redo,
}

/// What is loaded, for the controls that depend on it (ui spec §5g).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum SourceKind {
    /// A scanner prescan, or nothing yet: the scan controls.
    Scanner,
    /// An opened image file: Save, no scan controls.
    File,
    /// An opened full-bed scan: Save, and frames cut from it as from a prescan.
    FullBed,
}

impl SourceKind {
    pub(super) fn is_file(self) -> bool {
        self != SourceKind::Scanner
    }
}

/// Largest `(w', h')` with `w' / h' == target_ratio` inscribed inside `(w, h)`.
fn inscribe_aspect(w: f32, h: f32, target_ratio: f32) -> (f32, f32) {
    if w <= 0.0 || h <= 0.0 || !target_ratio.is_finite() || target_ratio <= 0.0 {
        return (w, h);
    }
    if w / h > target_ratio {
        (h * target_ratio, h)
    } else {
        (w, w / target_ratio)
    }
}

/// Downscale an `egui::ColorImage` if either side exceeds the GPU's `max_texture_dimension_2d`,
/// preventing `egui-wgpu` from panicking on oversized CPU-fallback previews.
/// The film base read from an opened RAW negative's file, as the frame's base (output spec
/// §5f). `None` when the file records that no base was found. A grey file's one level is
/// used for all three channels, as its pixels are.
fn from_file_base(fb: &fileout::film_base::FilmBaseXmp) -> Option<crate::state::FilmBase> {
    use fileout::film_base::FilmBaseState;
    let b = fb.base.as_ref()?;
    let value = match b.as_slice() {
        [g] => [*g; 3],
        [r, g, b] => [*r, *g, *b],
        _ => return None,
    };
    Some(crate::state::FilmBase {
        source: crate::state::BaseSource::FromFile {
            auto: fb.state == FilmBaseState::Auto,
            sides: fb.sides,
        },
        value: Some(value),
        readings: fb.readings,
        ..Default::default()
    })
}

fn clamp_color_image(image: egui::ColorImage, max_dim: usize) -> egui::ColorImage {
    let [w, h] = image.size;
    if w <= max_dim && h <= max_dim {
        return image;
    }
    let scale = (max_dim as f64 / w.max(h) as f64).min(1.0);
    let nw = ((w as f64 * scale).floor() as usize).max(1);
    let nh = ((h as f64 * scale).floor() as usize).max(1);
    let mut pixels = Vec::with_capacity(nw * nh);
    for y in 0..nh {
        let sy = (y * h / nh).min(h - 1);
        for x in 0..nw {
            let sx = (x * w / nw).min(w - 1);
            pixels.push(image.pixels[sy * w + sx]);
        }
    }
    egui::ColorImage {
        size: [nw, nh],
        source_size: egui::vec2(nw as f32, nh as f32),
        pixels,
    }
}

/// Find Frames ▸ film formats: label and nominal frame length along the strip in mm.
/// Lowest automatic prescan resolution (our addition to frames/prescan spec §2.1). Fitting
/// the holder to a small or half-width window, or a rotated view, gave 150–160 ppi on the
/// 35 mm holder [HW, 2026-11-21]: a 35 mm frame was then about 140 × 210 px, coarse for
/// Find Frames and for the preview shown while a zoom prescan runs.
const MIN_PRESCAN_DPI: u32 = 300;

/// Options ▸ Automatic: Find Frames inset and Auto Fit inset range, in percent. A negative
/// value is an outset: the frame grows past the found edges (frame-finding spec §3e).
const INSET_LIMIT: f32 = 20.0;

const FIND_FORMATS: &[(&str, f32)] = &[
    ("Filmstrip 35 mm", 36.0),
    ("Filmstrip 35 mm Half-Frame", 18.0),
    ("Medium Format 6 x 4.5 cm", 41.5),
    ("Medium Format 6 x 6 cm", 56.0),
    ("Medium Format 6 x 7 cm", 69.5),
    ("Medium Format 6 x 8 cm", 76.0),
    ("Medium Format 6 x 9 cm", 84.0),
    ("Medium Format 6 x 12 cm", 112.0),
    ("Medium Format 6 x 17 cm", 168.0),
];

/// Find Frames ▸ sheet film on the glass: label and (short, long) sheet size in mm.
const FIND_SHEETS: &[(&str, f32, f32)] = &[
    ("Sheet film 4 x 5 inch", 102.0, 127.0),
    ("Sheet film 8 x 10 inch", 203.0, 254.0),
];

/// What Find Frames looks for.
#[derive(Debug, Clone, Copy)]
enum FindKind {
    /// Frames along film strips in a holder; nominal frame length along the strip and
    /// size across it, in mm.
    Strip(Option<f32>, Option<f32>),
    /// Sheets on the glass; (short, long) size if known.
    Sheet(Option<(f32, f32)>),
    /// Mounted 35 mm slides in a slide holder.
    Slides,
}

const fn sc(mods: Modifiers, key: Key) -> KeyboardShortcut {
    KeyboardShortcut::new(mods, key)
}
const CTRL: Modifiers = Modifiers::COMMAND;
const CTRL_SHIFT: Modifiers = Modifiers {
    command: true,
    ctrl: false,
    shift: true,
    alt: false,
    mac_cmd: false,
};
const CTRL_ALT: Modifiers = Modifiers {
    command: true,
    ctrl: false,
    shift: false,
    alt: true,
    mac_cmd: false,
};

/// Keyboard shortcuts (ui-layout spec §3a shortcut summary). Longer chords first so they
/// are consumed before their shorter prefixes.
const SHORTCUTS: &[(KeyboardShortcut, Action, &str)] = &[
    (sc(CTRL_SHIFT, Key::S), Action::Prescan, "Ctrl+Shift+S"),
    (sc(CTRL_ALT, Key::S), Action::BatchScan, "Ctrl+Alt+S"),
    (sc(CTRL, Key::S), Action::Scan, "Ctrl+S"),
    (sc(CTRL, Key::O), Action::Open, "Ctrl+O"),
    (sc(CTRL, Key::Q), Action::Quit, "Ctrl+Q"),
    (sc(CTRL, Key::Z), Action::Undo, "Ctrl+Z"),
    (sc(CTRL, Key::Y), Action::Redo, "Ctrl+Y"),
    (
        sc(CTRL, Key::Num1),
        Action::SetType(ImageType::Positive),
        "Ctrl+1",
    ),
    (
        sc(CTRL, Key::Num3),
        Action::SetType(ImageType::Negative),
        "Ctrl+3",
    ),
    (sc(CTRL, Key::Num7), Action::RotCcw, "Ctrl+7"),
    (sc(CTRL, Key::Num9), Action::RotCw, "Ctrl+9"),
    (sc(CTRL_SHIFT, Key::Num8), Action::FlipH, "Ctrl+Shift+8"),
    (sc(CTRL, Key::Num8), Action::FlipV, "Ctrl+8"),
    (sc(CTRL_SHIFT, Key::A), Action::AutoCcr, "Ctrl+Shift+A"),
    (sc(CTRL_ALT, Key::A), Action::ResetAuto, "Ctrl+Alt+A"),
    (sc(Modifiers::SHIFT, Key::A), Action::Auto, "Shift+A"),
    (
        sc(CTRL_SHIFT, Key::H),
        Action::OpenTool(Tool::Histogram),
        "Ctrl+Shift+H",
    ),
    (sc(CTRL, Key::U), Action::OpenTool(Tool::Usm), "Ctrl+U"),
    (sc(CTRL, Key::T), Action::ToggleActiveTool, "Ctrl+T"),
    (sc(CTRL, Key::Plus), Action::ZoomIn, "Ctrl++"),
    (sc(CTRL, Key::Minus), Action::ZoomOut, "Ctrl+-"),
    (sc(CTRL, Key::D), Action::Duplicate, "Ctrl+D"),
    (
        sc(Modifiers::ALT, Key::ArrowRight),
        Action::NextFrame,
        "Alt+Right",
    ),
    (
        sc(Modifiers::ALT, Key::ArrowLeft),
        Action::PrevFrame,
        "Alt+Left",
    ),
    (
        sc(CTRL_SHIFT, Key::Backspace),
        Action::DeleteAll,
        "Ctrl+Shift+Backspace",
    ),
    (
        sc(CTRL, Key::Backspace),
        Action::DeleteActive,
        "Ctrl+Backspace",
    ),
    (sc(CTRL_SHIFT, Key::R), Action::ResetFrame, "Ctrl+Shift+R"),
    (sc(Modifiers::ALT, Key::A), Action::MaximiseActive, "Alt+A"),
    (sc(CTRL, Key::R), Action::FlipOrientation, "Ctrl+R"),
    (sc(CTRL, Key::I), Action::Info, "Ctrl+I"),
    (sc(CTRL, Key::F), Action::FindFrames(None), "Ctrl+F"),
    (sc(CTRL, Key::Comma), Action::Options, "Ctrl+,"),
];

/// The tip of both Pick film base buttons.
const PICK_BASE_TIP: &str =
    "Pick the film base: click bare film (between frames or at the film's edge)";

/// What a shortcut does, in the words of the menus, for Help ▸ Shortcuts.
fn shortcut_name(a: Action) -> &'static str {
    match a {
        Action::Prescan => "Prescan",
        Action::Scan => "Scan, or Save for an opened file",
        Action::BatchScan => "Batch Scan, or Batch Save for an opened file",
        Action::Open => "Open",
        Action::Quit => "Quit",
        Action::Undo => "Undo",
        Action::Redo => "Redo",
        Action::SetType(ImageType::Positive) => "Image Type: Positive",
        Action::SetType(ImageType::Negative) => "Image Type: Negative",
        Action::RotCcw => "Rotate counterclockwise",
        Action::RotCw => "Rotate clockwise",
        Action::FlipH => "Flip horizontally",
        Action::FlipV => "Flip vertically",
        Action::Auto => "Auto Levels",
        Action::AutoCcr => "Auto Levels and Color Cast",
        Action::ResetAuto => "Reset Auto Levels",
        Action::OpenTool(t) => t.title(),
        Action::ToggleActiveTool => "Turn the current tool on or off",
        Action::ZoomIn => "Zoom In",
        Action::ZoomOut => "Zoom Out",
        Action::Duplicate => "Duplicate frame",
        Action::NextFrame => "Select next frame",
        Action::PrevFrame => "Select previous frame",
        Action::DeleteActive => "Delete active frame",
        Action::DeleteAll => "Delete all frames",
        Action::ResetFrame => "Reset Frame",
        Action::MaximiseActive => "Maximize active frame",
        Action::FlipOrientation => "Flip orientation",
        Action::Info => "Info",
        Action::FindFrames(_) => "Find Frames",
        Action::Options => "Preferences",
        // no shortcut
        _ => "",
    }
}

fn shortcut_text(a: Action) -> String {
    let raw = SHORTCUTS
        .iter()
        .find(|(_, x, _)| *x == a)
        .map_or("", |(_, _, t)| t);
    #[cfg(target_os = "macos")]
    {
        raw.replace("Ctrl+", "⌘")
    }
    #[cfg(not(target_os = "macos"))]
    {
        raw.to_string()
    }
}

/// Active eyedropper / sample-picking mode on the preview canvas.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(super) enum Pipette {
    #[default]
    None,
    /// Set Histogram black point (per-channel) to sampled pre-gradation RGB.
    Shadow,
    /// Add a neutral anchor point (up to 4) for the tone filter (tone spec §2.5).
    Neutral,
    /// Set Histogram white point (per-channel) to sampled pre-gradation RGB.
    Highlight,
    /// Pick clone-stamp source point on the active frame (Alt+Click also sets it).
    CloneSource,
    /// Stamp circular feathered clone patches on the active frame.
    CloneStamp,
    /// Edit Software Dust's dust brush (ui spec §5f).
    SoftDustBrush,
    /// Edit IR Dust's dust brush (ui spec §5f).
    IrDustBrush,
    /// Pick the active frame's film base on the bare film (negative spec §5.4b).
    FilmBase,
}

impl Pipette {
    /// The dust tool whose brush this mode edits (ui spec §5f).
    pub(super) fn brush_tool(self) -> Option<Tool> {
        match self {
            Pipette::SoftDustBrush => Some(Tool::SoftDust),
            Pipette::IrDustBrush => Some(Tool::IrDust),
            _ => None,
        }
    }

    /// The edit mode for `t`'s dust brush.
    pub(super) fn brush_for(t: Tool) -> Pipette {
        if t == Tool::IrDust {
            Pipette::IrDustBrush
        } else {
            Pipette::SoftDustBrush
        }
    }

    /// The tool panel that owns this pipette mode (if any).
    pub(super) fn owner_tool(self) -> Option<Tool> {
        match self {
            Pipette::Shadow | Pipette::Neutral | Pipette::Highlight => Some(Tool::Histogram),
            Pipette::CloneSource | Pipette::CloneStamp => Some(Tool::Clone),
            Pipette::SoftDustBrush => Some(Tool::SoftDust),
            Pipette::IrDustBrush => Some(Tool::IrDust),
            Pipette::None | Pipette::FilmBase => None,
        }
    }
}

/// Interactive region-mask drawing/editing mode on the preview canvas.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(super) enum MaskEdit {
    #[default]
    None,
    /// Drawing/resizing the active frame's IR Dust Removal region mask.
    IrDust,
}

impl MaskEdit {
    pub(super) fn owner_tool(self) -> Option<Tool> {
        match self {
            MaskEdit::IrDust => Some(Tool::IrDust),
            MaskEdit::None => None,
        }
    }
}

pub struct App {
    workers: Workers,
    selected_scanner: Option<scanners::Device>,
    scanner_list: Option<Vec<scanners::Device>>,
    scanner_error: Option<String>,
    scanner_presence: crate::scanner::Presence,
    /// Undo / Redo of the frames, their settings and Rot/Flip (Edit menu).
    history: crate::history::History,
    /// Identity of the image the history belongs to (a new image starts a new history).
    history_source: Option<u64>,
    /// A tool panel just opened from the strip, menu or a shortcut: it is expanded and
    /// scrolled into view over the next few frames (while its open animation runs).
    reveal_tool: Option<(Tool, u8)>,
    source: Option<Source>,
    frames: Vec<Frame>,
    active: usize,
    orientation: Orientation,
    holder: Holder,
    output: Output,
    texture: Option<egui::TextureHandle>,
    /// Unfiltered (`tone_input`-only) texture for Before/After split comparison.
    before_texture: Option<egui::TextureHandle>,
    /// Shared `eframe` wgpu render state and GPU preview compute pipeline (Phase 1).
    wgpu_render_state: Option<eframe::egui_wgpu::RenderState>,
    gpu: Option<gpu::GpuPreview>,
    gpu_display_tex: Option<(egui::TextureId, Vec2)>,
    gpu_before_tex: Option<(egui::TextureId, Vec2)>,
    /// True when the active preview is rendered directly by `gpu` (zero-copy texture).
    gpu_active: bool,
    /// Cached post-dust 16-bit full-area image `(key, img)` returned by the worker when
    /// IR Dust or Software Dust (Correct) ran, enabling GPU tone/sharpen edits on top.
    gpu_post_dust: Option<(String, Arc<Image16>)>,
    /// Source-normalised area covered by `before_texture` (must match `texture_area` to draw split).
    before_texture_area: [f32; 4],
    compare_split: bool,
    compare_pos: f32,
    compare_dragging: bool,
    /// Active clone-stamp source point in frame-local normalised coordinates (`0..1`).
    clone_src: Option<[f32; 2]>,
    /// Active interactive region-mask drawing mode (takes precedence over moving the red frame).
    mask_edit: MaskEdit,
    /// In-progress mask drag start point (frame-local normalised `0..1`).
    mask_drag_start: Option<[f32; 2]>,
    /// Long-press tracker `(screen_pos, start_time, frame_idx)` and open frame context menu.
    long_press: Option<(Pos2, f64, usize)>,
    frame_ctx_menu: Option<(Pos2, usize)>,
    /// Custom Negative Profile Editor state (`profiles.filmdb` in the config folder).
    show_neg_editor: bool,
    neg_ed_selected_key: Option<imgproc::negative::db::ProfileKey>,
    neg_ed_base_curves: Vec<imgproc::negative::Curve>,
    /// Density range of the film the edit started from; it lets the copy be fitted to a frame.
    neg_ed_base_spans: Option<[f64; 3]>,
    neg_ed_curve_idx: usize,
    neg_ed_vendor: String,
    neg_ed_brand: String,
    neg_ed_iso: String,
    neg_ed_mono: bool,
    neg_ed_gamma: [f32; 3],
    neg_ed_contrast: [f32; 3],
    neg_ed_offset: [f32; 3],
    /// Custom Slide Profile Editor state (`slides.filmdb` in the config folder).
    show_slide_editor: bool,
    slide_ed_selected_key: Option<imgproc::slidefilm::SlideProfileKey>,
    slide_ed_base_dyes: [[f32; imgproc::slidefilm::N]; 3],
    slide_ed_vendor: String,
    slide_ed_type: String,
    slide_ed_iso: String,
    slide_ed_ir_absorbs: bool,
    slide_ed_fwhm: f32,
    slide_ed_shift_nm: [f32; 3],
    slide_ed_width: [f32; 3],
    slide_ed_scale: [f32; 3],
    slide_ed_show_import: bool,
    slide_ed_csv_buf: String,
    /// Cached full-bed overview texture & image for the Navigator, instant zoom-out, and
    /// zoom-prescan backdrop so zooming never blanks (TC-01).
    overview_texture: Option<egui::TextureHandle>,
    overview_image: Option<egui::ColorImage>,
    /// Source-normalised `[x0, y0, x1, y1]` covered by `texture` and `processed`.
    texture_area: [f32; 4],
    processed: Option<Arc<Image16>>,
    /// Cached pre-Gradation input histogram for the active frame (TC-03).
    input_hist_cache: Option<(String, [[u32; 256]; 3])>,
    /// Output histogram of the active frame (processed preview) and when it was made.
    output_hist_cache: Option<(String, [[u32; 256]; 3])>,
    output_hist_at: std::time::Instant,
    /// Input Histogram: draw the output histogram over the input (ui-layout spec, "Input Histogram output overlay").
    hist_show_output: bool,
    /// Cached per-frame auto-gradation results for the GPU multi-frame fast path, avoiding
    /// redundant CPU `Chain::run` + `auto::analyse` across all frames on every edit/switch.
    auto_grad_cache: std::collections::HashMap<String, Option<imgproc::tone::gradation::Gradation>>,
    /// Cached whole-preview image after the tone input, for the Loupe's "before" reading.
    densito_before_cache: Option<(String, Arc<Image16>)>,
    /// Vertical scale factor for the Input Histogram bars (TC-08).
    hist_scale: f32,
    generation: u64,
    shown_generation: u64,
    dirty: bool,
    me_factor: Option<f64>,
    /// Current zoomed region in source-normalised coordinates (`None` = overview).
    zoom_rect: Option<[f32; 4]>,
    /// True if the active frame was edited while zoomed; the next Zoom click re-fits and
    /// re-prescans instead of returning to overview (UI spec §2.2).
    zoom_dirty: bool,
    /// The active frame (index, rect, angle) when the current zoom was made; the Zoom
    /// button re-zooms when it has changed since (UI spec §2.2).
    zoom_frame: Option<(usize, [f32; 4], f32)>,
    /// High-resolution cropped source for `zoom_rect` (zoom prescan or file crop).
    zoom_cache: Option<crate::state::ZoomSource>,
    /// Preserved zoom cache across zoom-out/zoom-in: `(frame_idx, frame_rect, frame_angle, ZoomSource)`.
    saved_zoom_cache: Option<(usize, [f32; 4], f32, crate::state::ZoomSource)>,
    drag: Drag,
    draw_frame_mode: bool,
    status: String,
    progress: Option<f32>,
    busy: bool,
    close_guard: CloseGuard,
    /// The running task is a zoom prescan (color or infrared); frame jumps wait for it.
    busy_zoom: bool,
    /// True while a Prescan or ZoomPrescan is streaming `Msg::Live` frames to the main
    /// preview canvas; suppresses stale `Msg::Preview` overwrites until the scan finishes.
    live_main_scan: bool,
    /// True once the active `live_main_scan` has delivered its first `Msg::Live` texture
    /// (until then, keep displaying the current GPU overview cropped to `zoom_rect`).
    live_scan_has_frame: bool,
    icon_size: IconSize,
    text_visible: bool,
    /// Scanner Status: the running (or last) job, its thumbnail and the files written.
    scan_status: Option<worker::Status>,
    live_thumb: Option<egui::TextureHandle>,
    live_thumb_image: Option<egui::ColorImage>,
    saved: Vec<std::path::PathBuf>,
    /// Scan Dimensions Expert Settings unit index (0 mm, 1 cm, 2 inch, 3 pixel), PPCM toggle,
    /// and preferred Portrait/Landscape orientation for square formats.
    dim_unit: usize,
    ppi_unit_ppcm: bool,
    dim_portrait: bool,
    /// Batch Export confirmation modal state (TC-06).
    show_batch_dialog: bool,
    /// Frame sizes added by the user (Scan Dimensions ▸ Format; persisted).
    pub(super) custom_formats: Vec<crate::state::CustomFormat>,
    /// The Add Frame Size dialog while open: the entry being made.
    pub(super) add_format: Option<crate::state::CustomFormat>,
    batch_subfolder: bool,
    batch_subfolder_name: String,
    /// Film stock profile database (built-in + optional user `.filmdb`).
    film_db: Arc<imgproc::negative::db::FilmProfileDb>,
    /// External slide film spectral dye database (`slides.filmdb` + user custom profiles).
    slide_db: Arc<imgproc::slidefilm::SlideProfileDb>,
    /// In-app debug log buffer, populated only when launched with `--debug`.
    debug_log: Option<Arc<std::sync::Mutex<Vec<String>>>>,
    show_debug_log: bool,
    /// Size of the preview pane last frame (points), for the prescan resolution.
    pane: Vec2,
    /// Histogram channel shown: 0 all, 1..=3 R, G, B.
    hist_channel: usize,
    pixels_per_point: f32,
    densito: Option<Densito>,
    /// Display-normalised point last measured, for the loupe.
    densito_at: Pos2,
    /// Densitometer: unit index (inch, mm, cm, pixel) and sample radius in pixels.
    densito_unit: usize,
    densito_radius: u32,

    /// Dust brush Erase toggle (ui spec §5f); Alt while painting erases too.
    brush_erase: bool,
    /// Last pointer position of the dust-brush stroke in progress (screen points).
    brush_last: Option<Pos2>,
    /// The Loupe tool is on (docked at the lower left of the preview; persisted).
    loupe_on: bool,
    /// While a Show black/white point button is held: lightest?, and the marked point,
    /// display-normalised.
    extreme_mark: Option<(bool, Pos2)>,
    /// True while Show film base is held (negative spec §5.4b).
    base_mark: bool,
    /// Open light of the current prescan (`O_c`, negative spec §5.4b step 4), cached per
    /// preview image.
    open_light: Option<(u64, [f64; 3])>,
    /// This frame, an expanded Sharpening or dust panel wants the Loupe's Magnify view.
    loupe_large: bool,
    /// The Loupe's view: Magnify (true; the Loupe zoom, no Radius) or Measure (false;
    /// magnified pixel cells, with Radius). Persisted (ui spec §5a).
    loupe_magnify: bool,
    /// The Loupe is locked: it stays on the point it was locked at instead of following
    /// the pointer (header lock button, `L`, or a middle click on the preview).
    loupe_locked: bool,
    /// `loupe_large` last frame, to see a detail tool's panel open or close.
    loupe_tools_prev: bool,
    /// The user closed the Loupe while a detail tool's panel was open: it stays closed
    /// until no such panel is open any more.
    loupe_dismissed: bool,
    /// The Loupe's (on, magnify) state before a detail tool's panel switched it on,
    /// restored when the last such panel closes.
    loupe_before_tools: Option<(bool, bool)>,
    /// Active pipette / eyedropper mode on the preview canvas.
    pipette: Pipette,
    /// Saved user presets and frame sets on disk (`persist.rs`).
    presets: Vec<String>,
    framesets: Vec<String>,
    show_save_preset: bool,
    preset_name_buf: String,
    show_save_frameset: bool,
    frameset_name_buf: String,
    /// IT8.7 scanner calibration dialog state (`it8-calibration.md`).
    show_it8: bool,
    it8_ref_path: Option<std::path::PathBuf>,
    it8_ref_data: Option<colormgmt::it8::ReferenceData>,
    it8_out_path: std::path::PathBuf,
    it8_desc: String,
    it8_report: Option<String>,
    /// IPTC / EXIF / XMP metadata editor dialog state.
    show_metadata: bool,
    meta_presets: Vec<String>,
    meta_preset_name: String,
    show_info: bool,
    show_shortcuts: bool,
    show_about: bool,
    dock_open: Option<bool>,
    /// On-screen width of the preview image last frame (points), for the zoom percent.
    last_width: f32,
    /// Screen points per display-normalised unit (x, y) in the preview as last drawn, for
    /// the enlarged Loupe.
    preview_scale: Vec2,
    /// Debug: SCANNERCRAFT_SCREENSHOT=<file.tif> saves the window once the preview or an
    /// error is shown, then exits.
    debug_shot: Option<(std::path::PathBuf, u32)>,
    find_prefs: crate::state::FindPrefs,
    show_options: bool,
    /// Touchscreen-friendly layout mode (larger icons, targets, and spacing).
    touchscreen_mode: bool,
    /// Sharpening loupe magnification (Preferences).
    loupe_zoom: f32,
    /// Automatically flip Software Dust Removal from Mark → Correct on scan.
    dust_marks_to_correct_on_save: bool,
    /// Which corners of each frame display the frame number badge.
    frame_number_corners: crate::state::FrameNumberCorners,
    /// Auto-generated frame filename pattern (Options ▸ Frame Naming).
    frame_naming: crate::state::FrameNaming,
    /// The Options page shown (index into `OptionsTab::ALL`).
    options_tab: usize,
    /// Curves panel (curves spec §2): the channel shown, the drag in progress, the
    /// targeted-adjustment toggle and its drag on the preview, the user's presets and the
    /// Save Point Curve dialog's name.
    curve_channel: crate::state::CurveChannel,
    curve_drag: Option<curves::CurveDrag>,
    curve_tat: bool,
    curve_tat_active: bool,
    curve_tat_x: Option<f64>,
    /// The shown tone a targeted drag started on, and the tone under the pointer (or of
    /// the drag) for the graph marker and the cursor tag (curves spec §2c).
    curve_tat_shown: Option<f64>,
    curve_tat_hover: Option<f64>,
    /// Where the targeted drag was pressed: display-normalised and screen position.
    curve_tat_at: Option<(Pos2, Pos2)>,
    curve_presets: Vec<curves::CurvePreset>,
    curve_save_name: Option<String>,
    /// White balance for camera RAW files (Options ▸ File Input).
    raw_white_balance: crate::state::RawWhiteBalance,
    /// Use an opened file's embedded input profile (file input spec §5a).
    use_embedded_profile: bool,
    /// Tools ▸ Scanner ▸ Holder Focus Tuning, while open (focus tuning spec).
    focus_tune: Option<focus_tune::FocusTune>,
    /// Currently focused tool panel (highlighted with an accent border and toggled by Ctrl+T).
    active_tool: Option<Tool>,
    /// Modular file input decoder registry (built-in TIFF/Linear DNG + runtime plugins).
    decoders: Arc<filein::DecoderRegistry>,
}

/// Closing the window while the scanner works or files are written (ui spec §7).
#[derive(Default)]
struct CloseGuard {
    /// The running task is a scan or a save.
    working: bool,
    /// The question is on screen.
    asking: bool,
    /// The user chose to stop: close as soon as the task has ended.
    closing: bool,
}

/// What to do about a request to close the window.
#[derive(Debug, PartialEq, Eq)]
enum OnClose {
    Close,
    Ask,
}

impl CloseGuard {
    /// `busy`: a task is running. A second request after "Stop and Quit" closes at once, so
    /// a scanner that no longer answers cannot hold the window open.
    fn on_close(&self, busy: bool) -> OnClose {
        if busy && self.working && !self.closing {
            OnClose::Ask
        } else {
            OnClose::Close
        }
    }
}

impl App {
    /// Ask before closing during a scan or a save, and close once a stopped task has ended.
    fn guard_close(&mut self, ctx: &egui::Context) {
        if ctx.input(|i| i.viewport().close_requested())
            && self.close_guard.on_close(self.busy) == OnClose::Ask
        {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.close_guard.asking = true;
        }
        if !self.busy {
            self.close_guard.asking = false;
            if std::mem::take(&mut self.close_guard.closing) {
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
        }
        if !self.close_guard.asking {
            return;
        }
        egui::Modal::new(egui::Id::unique("close_guard")).show(ctx, |ui| {
            ui.set_max_width(360.0);
            ui.heading("ScannerCraft is still working");
            ui.label(
                "Quitting now stops the current scan or save. Files already finished are \
                 kept; the one in progress is lost.",
            );
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                if ui.button("Keep Working").clicked() {
                    self.close_guard.asking = false;
                }
                if ui.button("Stop and Quit").clicked() {
                    self.close_guard.asking = false;
                    self.close_guard.closing = true;
                    self.workers
                        .cancel
                        .store(true, std::sync::atomic::Ordering::SeqCst);
                    self.status = "Stopping; the window closes when the scanner has \
                                   finished. Close it again to quit at once."
                        .into();
                }
            });
        });
    }

    pub fn new(
        cc: &eframe::CreationContext<'_>,
        debug_log: Option<Arc<std::sync::Mutex<Vec<String>>>>,
    ) -> Self {
        cc.egui_ctx.set_theme(egui::Theme::Dark);
        // the interface zoom belongs to Touchscreen Mode (ui spec §5e); Ctrl + / Ctrl −
        // zoom the preview only
        cc.egui_ctx.options_mut(|o| o.zoom_with_keyboard = false);
        add_symbol_fallback(&cc.egui_ctx);
        let decoders = Arc::new(filein::DecoderRegistry::with_plugin_dirs(
            &filein::DecoderRegistry::default_search_dirs(Some(&crate::persist::config_dir())),
        ));
        let workers = worker::start(cc.egui_ctx.clone(), Arc::clone(&decoders));
        let (wgpu_render_state, gpu) = match cc.wgpu_render_state.clone() {
            Some(rs) => {
                let ctx = gpu::GpuContext::from_shared(
                    Arc::new(rs.device.clone()),
                    Arc::new(rs.queue.clone()),
                );
                let gpu = if ctx.can_process() {
                    Some(gpu::GpuPreview::new(ctx))
                } else {
                    log::warn!("no graphics driver: images are processed on the CPU");
                    None
                };
                (Some(rs), gpu)
            }
            None => (None, None),
        };
        let show_debug_log = debug_log.is_some();
        let mut app = Self {
            workers,
            selected_scanner: None,
            scanner_list: None,
            scanner_error: None,
            scanner_presence: crate::scanner::Presence::watch(cc.egui_ctx.clone()),
            history: Default::default(),
            history_source: None,
            reveal_tool: None,
            source: None,
            frames: vec![Frame::default_for_area()],
            active: 0,
            orientation: Orientation::default(),
            holder: Holder::Film,
            output: Output::default(),
            texture: None,
            before_texture: None,
            wgpu_render_state,
            gpu,
            gpu_display_tex: None,
            gpu_before_tex: None,
            gpu_active: false,
            gpu_post_dust: None,
            before_texture_area: [0.0, 0.0, 1.0, 1.0],
            compare_split: false,
            compare_pos: 0.5,
            compare_dragging: false,
            clone_src: None,
            mask_edit: MaskEdit::None,
            mask_drag_start: None,
            long_press: None,
            frame_ctx_menu: None,
            show_neg_editor: false,
            neg_ed_selected_key: None,
            neg_ed_base_curves: Vec::new(),
            neg_ed_base_spans: None,
            neg_ed_curve_idx: 0,
            neg_ed_vendor: "Custom".into(),
            neg_ed_brand: "My Film".into(),
            neg_ed_iso: "400".into(),
            neg_ed_mono: false,
            neg_ed_gamma: [1.0; 3],
            neg_ed_contrast: [0.0; 3],
            neg_ed_offset: [0.0; 3],
            show_slide_editor: false,
            slide_ed_selected_key: None,
            slide_ed_base_dyes: imgproc::slidefilm::SlideProfile::generic_e6().dyes,
            slide_ed_vendor: "Custom".into(),
            slide_ed_type: "Slide".into(),
            slide_ed_iso: "100".into(),
            slide_ed_ir_absorbs: false,
            slide_ed_fwhm: imgproc::slidefilm::DEFAULT_CHANNEL_FWHM_NM as f32,
            slide_ed_shift_nm: [0.0; 3],
            slide_ed_width: [1.0; 3],
            slide_ed_scale: [1.0; 3],
            slide_ed_show_import: false,
            slide_ed_csv_buf: String::new(),
            overview_texture: None,
            overview_image: None,
            texture_area: [0.0, 0.0, 1.0, 1.0],
            processed: None,
            input_hist_cache: None,
            output_hist_cache: None,
            output_hist_at: std::time::Instant::now(),
            hist_show_output: true,
            auto_grad_cache: std::collections::HashMap::new(),
            densito_before_cache: None,
            hist_scale: 1.0,
            generation: 0,
            shown_generation: 0,
            dirty: false,
            me_factor: None,
            zoom_rect: None,
            zoom_dirty: false,
            zoom_frame: None,
            zoom_cache: None,
            saved_zoom_cache: None,
            drag: Drag::None,
            draw_frame_mode: false,
            status: String::new(),
            progress: None,
            busy: false,
            close_guard: CloseGuard::default(),
            busy_zoom: false,
            live_main_scan: false,
            live_scan_has_frame: false,
            icon_size: IconSize::Normal,
            text_visible: true,
            scan_status: None,
            live_thumb: None,
            live_thumb_image: None,
            saved: Vec::new(),
            dim_unit: 0,
            ppi_unit_ppcm: false,
            dim_portrait: true,
            show_batch_dialog: false,
            custom_formats: Vec::new(),
            add_format: None,
            batch_subfolder: false,
            batch_subfolder_name: "Batch".into(),
            film_db: Arc::new(build::load_film_db()),
            slide_db: Arc::new(build::load_slide_db()),
            debug_log,
            show_debug_log,
            pane: Vec2::new(1000.0, 700.0),
            hist_channel: 0,
            pixels_per_point: cc.egui_ctx.pixels_per_point(),
            densito: None,
            densito_at: Pos2::ZERO,
            brush_erase: false,
            brush_last: None,
            densito_unit: 0,
            densito_radius: 0,
            pipette: Pipette::None,
            presets: crate::persist::list_presets(),
            framesets: crate::persist::list_framesets(),
            show_save_preset: false,
            preset_name_buf: String::new(),
            show_save_frameset: false,
            frameset_name_buf: String::new(),
            show_it8: false,
            it8_ref_path: None,
            it8_ref_data: None,
            it8_out_path: crate::persist::config_dir()
                .join("profiles")
                .join("GT-X980_IT8.icc"),
            it8_desc: "Epson GT-X980 IT8 Profile".into(),
            it8_report: None,
            show_metadata: false,
            meta_presets: crate::persist::list_meta_presets(),
            meta_preset_name: String::new(),
            show_info: false,
            show_shortcuts: false,
            show_about: false,
            dock_open: None,
            last_width: 0.0,
            preview_scale: Vec2::ZERO,
            debug_shot: std::env::var_os("SCANNERCRAFT_SCREENSHOT").map(|p| (p.into(), 30)),
            find_prefs: Default::default(),
            show_options: false,
            touchscreen_mode: false,
            loupe_zoom: crate::persist::DEFAULT_LOUPE_ZOOM,
            loupe_on: false,
            extreme_mark: None,
            base_mark: false,
            open_light: None,
            loupe_large: false,
            loupe_magnify: false,
            loupe_locked: false,
            loupe_tools_prev: false,
            loupe_dismissed: false,
            loupe_before_tools: None,
            dust_marks_to_correct_on_save: true,
            frame_number_corners: crate::state::FrameNumberCorners::default(),
            frame_naming: crate::state::FrameNaming::default(),
            options_tab: 0,
            curve_channel: crate::state::CurveChannel::Rgb,
            curve_drag: None,
            curve_tat: false,
            curve_tat_active: false,
            curve_tat_x: None,
            curve_tat_shown: None,
            curve_tat_hover: None,
            curve_tat_at: None,
            curve_presets: Vec::new(),
            curve_save_name: None,
            raw_white_balance: crate::state::RawWhiteBalance::default(),
            use_embedded_profile: true,
            focus_tune: None,
            active_tool: None,
            decoders,
        };
        // Restore persistent preferences from `prefs.ron`.
        let prefs = crate::persist::load_prefs();
        app.holder = prefs.holder;
        app.orientation = prefs.orientation;
        app.output = prefs.output;
        app.dim_unit = prefs.dim_unit.min(3);
        app.ppi_unit_ppcm = prefs.dim_ppcm;
        app.find_prefs.sort = imgproc::frames::SortOrder::from_id(prefs.find_sort);
        app.find_prefs.inset = if prefs.find_inset.is_finite() {
            prefs.find_inset.clamp(-INSET_LIMIT, INSET_LIMIT)
        } else {
            0.0
        };
        app.curve_presets = prefs.curve_presets.clone();
        app.custom_formats = prefs
            .custom_formats
            .into_iter()
            .filter(|f| f.is_valid())
            .collect();
        app.find_prefs.aspect_tolerance = prefs.find_aspect_tolerance.clamp(0.0, 50.0);
        app.find_prefs.zoom_fit_inset = if prefs.zoom_fit_inset.is_finite() {
            prefs.zoom_fit_inset.clamp(-INSET_LIMIT, INSET_LIMIT)
        } else {
            imgproc::frames::DEFAULT_ZOOM_FIT_INSET
        };
        app.densito_unit = prefs.densito_unit.min(3);
        app.densito_radius = prefs.densito_radius.min(2);
        app.touchscreen_mode = prefs.touchscreen_mode;
        app.loupe_on = prefs.loupe_on;
        app.loupe_magnify = prefs.loupe_magnify;
        app.loupe_zoom = prefs.loupe_zoom.clamp(
            *crate::persist::LOUPE_ZOOM_RANGE.start(),
            *crate::persist::LOUPE_ZOOM_RANGE.end(),
        );
        app.dust_marks_to_correct_on_save = prefs.dust_marks_to_correct_on_save;
        app.frame_number_corners = prefs.frame_number_corners;
        app.frame_naming = prefs.frame_naming;
        app.raw_white_balance = prefs.raw_white_balance;
        app.use_embedded_profile = prefs.use_embedded_profile;

        if let Some(st) = cc.storage {
            let get = |k: &str| st.get_string(k);
            if let Some(v) = get("icon_size") {
                app.icon_size = match v.as_str() {
                    "medium" => IconSize::Medium,
                    "small" => IconSize::Small,
                    _ => IconSize::Normal,
                };
            }
            if let Some(v) = get("text_visible") {
                app.text_visible = v != "0";
            }
        }
        if std::env::var_os("SCANNERCRAFT_DEMO_FOCUS").is_some() {
            app.open_focus_tune();
        }
        if std::env::var_os("SCANNERCRAFT_DEMO_TOOLS").is_some() {
            for t in [Tool::Histogram, Tool::Usm, Tool::IrDust] {
                app.frames[0].settings.open(t);
            }
        }
        if let Some(path) = std::env::args_os()
            .skip(1)
            .find(|a| !a.to_str().is_some_and(|s| s.starts_with('-')))
        {
            app.start_task(
                Task::Load(path.into(), app.raw_white_balance.to_filein()),
                "Loading",
            );
        } else {
            // Automatically reload the last cached prescan and its frames for this scan mode.
            app.load_cached_prescan_for_holder();
        }
        app
    }

    /// Generate the next unused filename for a newly created frame using `frame_naming`.
    pub(super) fn next_frame_name(&self) -> String {
        let start = self.frame_naming.start_at;
        let mut n = start.saturating_add(self.frames.len() as u32);
        loop {
            let candidate = self.frame_naming.format_name(n, n);
            if self.frames.iter().all(|f| f.name != candidate) {
                return candidate;
            }
            n = n.saturating_add(1);
        }
    }

    fn settings(&self) -> &FrameSettings {
        &self.frames[self.active].settings
    }

    fn settings_mut(&mut self) -> &mut FrameSettings {
        self.dirty = true;
        &mut self.frames[self.active].settings
    }

    /// Cancel any active canvas draw / retouch / pipette interaction mode.
    pub(super) fn cancel_interactive_modes(&mut self) {
        self.stop_curve_tat();
        self.pipette = Pipette::None;
        self.mask_edit = MaskEdit::None;
        self.mask_drag_start = None;
        self.draw_frame_mode = false;
    }

    /// Cancel active draw/retouch modes that do not belong to `t` (called when focus
    /// moves to another tool panel or tool button).
    pub(super) fn focus_tool(&mut self, t: Tool) {
        self.active_tool = Some(t);
        // the Curves targeted adjustment belongs to the Curves panel (curves spec §2c)
        if t != Tool::Curves {
            self.stop_curve_tat();
        }
        if self.pipette != Pipette::None && self.pipette.owner_tool() != Some(t) {
            self.pipette = Pipette::None;
        }
        if self.mask_edit != MaskEdit::None && self.mask_edit.owner_tool() != Some(t) {
            self.mask_edit = MaskEdit::None;
            self.mask_drag_start = None;
        }
    }

    fn start_task(&mut self, t: Task, what: &str) {
        if self.busy {
            self.status = "Busy; wait for the current task to finish.".into();
            return;
        }
        let is_zoom = matches!(
            t,
            Task::ZoomPrescan { .. } | Task::ZoomIrOnly { .. } | Task::ZoomLongOnly { .. }
        );
        let is_main = matches!(t, Task::Prescan { .. } | Task::ZoomPrescan { .. });
        // opening a file can be dropped at any time; a scan or a save cannot
        let guards_close = !matches!(t, Task::Load(..));
        self.workers
            .cancel
            .store(false, std::sync::atomic::Ordering::SeqCst);
        if self
            .workers
            .task_tx
            .send((self.selected_scanner.clone(), t))
            .is_err()
        {
            self.status = "Error: scanner worker thread stopped unexpectedly.".into();
            return;
        }
        self.busy = true;
        self.close_guard.working = guards_close;
        self.busy_zoom = is_zoom;
        self.live_main_scan = is_main;
        self.live_scan_has_frame = false;
        self.saved.clear();
        self.live_thumb = None;
        self.live_thumb_image = None;
        self.progress = Some(0.0);
        self.status = format!("{what}…");
    }

    /// Recompute the negative levels of the active frame from the preview.
    /// The state Undo restores.
    fn snapshot(&self) -> crate::history::Snapshot {
        crate::history::Snapshot {
            frames: self.frames.clone(),
            active: self.active,
            orientation: self.orientation,
        }
    }

    /// Put back a state from the history and refresh what depends on it.
    fn restore(&mut self, s: crate::history::Snapshot) {
        let turned = s.orientation != self.orientation;
        self.frames = s.frames;
        self.active = s.active.min(self.frames.len().saturating_sub(1));
        self.orientation = s.orientation;
        self.cancel_interactive_modes();
        if turned {
            self.saved_zoom_cache = None;
            self.zoom_out();
        }
        self.dirty = true;
    }

    /// Give every frame the opened file's embedded input profile while it is in use, and
    /// take it away otherwise (file input spec §5a). Run once per UI frame; it only marks
    /// the preview dirty when something changed.
    pub(super) fn sync_input_profile(&mut self) {
        let want = self
            .source
            .as_ref()
            .and_then(|s| s.embedded.as_ref())
            .filter(|e| self.use_embedded_profile && !e.identity)
            .map(|e| e.profile.clone());
        let mut changed = false;
        for f in &mut self.frames {
            if f.settings.input_profile != want {
                f.settings.input_profile = want.clone();
                changed = true;
            }
        }
        if changed {
            self.dirty = true;
        }
    }

    /// Feed the history once per UI frame (see `history.rs` for what makes a step).
    pub(super) fn track_history(&mut self, ctx: &egui::Context) {
        let source_id = self.source.as_ref().map(|s| s.preview.id());
        if source_id != self.history_source {
            self.history_source = source_id;
            self.history.reset();
        }
        let (user_input, button_held) = ctx.input(|i| {
            let input = i.pointer.any_pressed()
                || i.pointer.any_released()
                || i.events.iter().any(|e| {
                    matches!(
                        e,
                        egui::Event::Key { .. }
                            | egui::Event::Text(_)
                            | egui::Event::Paste(_)
                            | egui::Event::MouseWheel { .. }
                    )
                });
            (input, i.pointer.any_down())
        });
        // typing in a text box is one edit until it loses focus
        let editing = button_held || ctx.egui_wants_keyboard_input();
        let now = self.snapshot();
        self.history.observe(&now, user_input, editing);
    }

    fn refresh_negative_levels(&mut self) {
        self.refresh_negative_levels_of(self.active);
    }

    /// Measure every negative frame's levels (and, on Auto, its film base) after frames
    /// were loaded with a prescan or a frame set, so none keeps a stale base
    /// (negative spec §5.4b).
    fn refresh_all_negative_levels(&mut self) {
        for i in 0..self.frames.len() {
            if self.frames[i].settings.image_type == ImageType::Negative {
                self.refresh_negative_levels_of(i);
            }
        }
    }

    /// Measure frame `i`'s levels on the raw prescan: the film base on the bare film
    /// around the frame (when its base is on Auto), then the levels with that base as the
    /// clear end (negative spec §5.4, §5.4b).
    pub(super) fn refresh_negative_levels_of(&mut self, i: usize) {
        let Some(src) = &self.source else { return };
        let Some(f) = self.frames.get(i) else { return };
        if f.settings.image_type != ImageType::Negative {
            return;
        }
        let (pw, ph) = (src.ui_proxy.width(), src.ui_proxy.height());
        let (x, y, w, h) = f.pixels(pw, ph);
        let crop = src.ui_proxy.crop(x, y, w, h);
        // in-frame levels first: their clear end is the density test's reference
        let inframe = build::negative_levels(&crop, &f.settings, &self.film_db, None);
        let mut base = f.settings.neg_base.clone();
        if base.is_auto() {
            let rect = |fr: &Frame| imgproc::negative::base::FrameRect {
                x0: f64::from(fr.rect[0].min(fr.rect[2])) * f64::from(pw),
                y0: f64::from(fr.rect[1].min(fr.rect[3])) * f64::from(ph),
                x1: f64::from(fr.rect[0].max(fr.rect[2])) * f64::from(pw),
                y1: f64::from(fr.rect[1].max(fr.rect[3])) * f64::from(ph),
                angle_deg: f64::from(fr.angle),
            };
            let others: Vec<_> = self
                .frames
                .iter()
                .enumerate()
                .filter(|&(j, _)| j != i)
                .map(|(_, fr)| rect(fr))
                .collect();
            let px_per_mm = f64::from(src.dpi) * f64::from(src.ui_proxy_scale) / 25.4;
            let r = imgproc::negative::base::find(
                &src.ui_proxy,
                &rect(f),
                &others,
                px_per_mm,
                inframe.as_ref().map(|l| l.white),
            );
            base = crate::state::FilmBase {
                source: crate::state::BaseSource::Auto {
                    sides: match r.state {
                        imgproc::negative::base::State::Found { sides } => sides,
                        imgproc::negative::base::State::OneSide => 1,
                        imgproc::negative::base::State::NotFound => 0,
                    },
                },
                value: r.base,
                at: r
                    .at
                    .map(|(x, y)| ((x / f64::from(pw)) as f32, (y / f64::from(ph)) as f32)),
                frame_clear: None,
                readings: r.used.len() as u32,
                used: r
                    .used
                    .iter()
                    .map(|q| {
                        [
                            (q[0] / f64::from(pw)) as f32,
                            (q[1] / f64::from(ph)) as f32,
                            (q[2] / f64::from(pw)) as f32,
                            (q[3] / f64::from(ph)) as f32,
                        ]
                    })
                    .collect(),
            };
        }
        // Auto found nothing on an opened RAW negative: back to the base saved in the file
        // (output spec §5f, Reading on load)
        if base.not_found()
            && let Some(fb) = src.film_base.as_ref().and_then(from_file_base)
        {
            base = fb;
        }
        base.frame_clear = inframe.as_ref().map(|l| l.white);
        let levels = match base.value {
            Some(b) => build::negative_levels(&crop, &f.settings, &self.film_db, Some(b)),
            None => inframe,
        };
        let s = &mut self.frames[i].settings;
        s.neg_base = base;
        s.neg_levels = levels;
        self.dirty = true;
    }

    /// True when the active frame takes a film base: a negative with a prescan to read it
    /// from. A RAW negative takes one too: it is not applied to the saved data but is
    /// written into the file for inversion later (output spec §5f).
    pub(super) fn film_base_applies(&self) -> bool {
        self.source.is_some() && self.settings().image_type == ImageType::Negative
    }

    /// True when the preview shows a processed picture.
    pub(super) fn has_preview(&self) -> bool {
        self.processed.is_some() || (self.gpu_active && self.gpu_display_tex.is_some())
    }

    /// True when Pick film base can be used: below the preview and in the Negative panel.
    pub(super) fn film_base_pickable(&self) -> bool {
        self.has_preview() && self.film_base_applies()
    }

    pub(super) fn toggle_film_base_pick(&mut self) {
        if self.pipette == Pipette::FilmBase {
            self.pipette = Pipette::None;
            return;
        }
        self.cancel_interactive_modes();
        self.pipette = Pipette::FilmBase;
        self.loupe_on = true;
        self.status = "Click bare film to pick the film base (Esc or right-click cancels).".into();
    }

    /// The open light `O_c` of the prescan, cached (negative spec §5.4b step 4).
    fn prescan_open_light(&mut self) -> Option<[f64; 3]> {
        let src = self.source.as_ref()?;
        let key = src.ui_proxy.id();
        if let Some((k, o)) = self.open_light
            && k == key
        {
            return Some(o);
        }
        let o = imgproc::negative::base::open_light(&src.ui_proxy);
        self.open_light = Some((key, o));
        Some(o)
    }

    /// Pick the film base around source position `(u, v)` of the prescan: the median of
    /// the bare-film strips within 2 mm, or the 1 mm square's mean when none qualify
    /// (negative spec §5.4b, Pick). Rectangles are in preview pixels.
    pub(super) fn film_base_pick(
        &mut self,
        u: f32,
        v: f32,
    ) -> Option<imgproc::negative::base::PickArea> {
        let open = self.prescan_open_light()?;
        let src = self.source.as_ref()?;
        let (pw, ph) = (src.ui_proxy.width(), src.ui_proxy.height());
        let px_per_mm = f64::from(src.dpi) * f64::from(src.ui_proxy_scale) / 25.4;
        let clear = self.settings().neg_base.frame_clear;
        imgproc::negative::base::pick_area(
            &src.ui_proxy,
            f64::from(u) * f64::from(pw),
            f64::from(v) * f64::from(ph),
            px_per_mm,
            open,
            clear,
        )
    }

    /// Texture ID and size of the active preview (zero-copy GPU texture when active).
    pub(super) fn preview_tex_id_size(&self) -> Option<(egui::TextureId, Vec2)> {
        if self.gpu_active && !(self.live_main_scan && self.live_scan_has_frame) {
            self.gpu_display_tex
        } else {
            self.texture.as_ref().map(|t| (t.id(), t.size_vec2()))
        }
    }

    /// Texture ID of the unfiltered `before` preview for Compare split view.
    pub(super) fn before_tex_id(&self) -> Option<egui::TextureId> {
        if self.gpu_active && !self.live_main_scan {
            self.gpu_before_tex.map(|(id, _)| id)
        } else {
            self.before_texture.as_ref().map(|t| t.id())
        }
    }

    /// Texture ID and size for the Navigator thumbnail.
    pub(super) fn overview_tex_id_size(&self) -> Option<(egui::TextureId, Vec2)> {
        if self.gpu_active && !self.live_main_scan && self.texture_area == [0.0, 0.0, 1.0, 1.0] {
            self.gpu_display_tex
        } else {
            self.overview_texture
                .as_ref()
                .map(|t| (t.id(), t.size_vec2()))
                .or_else(|| self.preview_tex_id_size())
        }
    }

    /// Ask for a new preview: the prescan with only the tone input outside frames and
    /// each frame's area processed with that frame's own settings (frames/prescan spec
    /// §2.5). When a high-res zoom source (`zoom_cache`) is present, renders only that
    /// zoomed region at full preview resolution.
    fn request_preview(&mut self) {
        if self.live_main_scan {
            // Keep `self.dirty = true` so the preview refreshes as soon as the live
            // prescan / zoom prescan finishes, without overwriting `Msg::Live` frames.
            return;
        }
        let Some(src) = &self.source else { return };
        self.generation += 1;
        let (area, raw_img, ir_img, long_img, t) = if let Some(zc) = &self.zoom_cache {
            let scale = if src.from_scanner {
                (zc.dpi as f32 / self.output.effective_ppi().max(1) as f32).clamp(0.01, 1.0)
            } else {
                zc.scale
            };
            let t = Target {
                dpi: zc.dpi,
                scale,
                has_ir: zc.ir.is_some(),
                has_long: zc.long.is_some(),
                detail_tools: true,
            };
            (zc.rect, zc.raw.clone(), zc.ir.clone(), zc.long.clone(), t)
        } else {
            let t = Target {
                dpi: ((src.dpi as f32) * src.preview_scale).round().max(1.0) as u32,
                scale: src.preview_scale,
                has_ir: src.preview_ir.is_some(),
                has_long: src.preview_long.is_some(),
                // detail tools need the file's own pixels: a reduced preview of a
                // large file runs them in zoom only (ui spec §5g)
                detail_tools: !src.from_scanner && src.preview_scale >= 1.0,
            };
            (
                [0.0, 0.0, 1.0, 1.0],
                src.preview.clone(),
                src.preview_ir.clone(),
                src.preview_long.clone(),
                t,
            )
        };
        let (pw, ph) = (raw_img.width(), raw_img.height());
        let (ax0, ay0, ax1, ay1) = (area[0], area[1], area[2], area[3]);
        let aw = (ax1 - ax0).max(1e-6);
        let ah = (ay1 - ay0).max(1e-6);
        let (fw, fh) = (src.full.width().max(1), src.full.height().max(1));
        let active_raw = self.settings().depth.is_raw() && self.settings().file_type.supports_raw();
        let base = if active_raw {
            pipeline::chain::Chain {
                cms_in: build::raw_display_cms(self.settings()),
                ..Default::default()
            }
        } else {
            pipeline::chain::Chain {
                tone_input: build::tone_input(self.settings(), &self.film_db),
                ..Default::default()
            }
        };
        let mut order: Vec<usize> = (0..self.frames.len())
            .filter(|&i| i != self.active)
            .collect();
        order.push(self.active);
        let mut frame_indices: Vec<usize> = Vec::with_capacity(order.len());
        let frames: Vec<_> = order
            .into_iter()
            .filter_map(|i| {
                let f = &self.frames[i];
                let (bx, by, bw, bh) = f.bbox_pixels(fw, fh);
                let fx0 = bx as f32 / fw as f32;
                let fy0 = by as f32 / fh as f32;
                let fx1 = (bx + bw) as f32 / fw as f32;
                let fy1 = (by + bh) as f32 / fh as f32;
                // Clip frame bounding box to the rendered source area.
                let cx0 = fx0.max(ax0).min(ax1);
                let cy0 = fy0.max(ay0).min(ay1);
                let cx1 = fx1.max(ax0).min(ax1);
                let cy1 = fy1.max(ay0).min(ay1);
                if cx1 - cx0 < 1e-5 || cy1 - cy0 < 1e-5 {
                    return None;
                }
                let lx0 = (((cx0 - ax0) / aw) * pw as f32).floor().max(0.0) as u32;
                let ly0 = (((cy0 - ay0) / ah) * ph as f32).floor().max(0.0) as u32;
                let lx1 = ((((cx1 - ax0) / aw) * pw as f32).ceil() as u32).min(pw);
                let ly1 = ((((cy1 - ay0) / ah) * ph as f32).ceil() as u32).min(ph);
                let lw = lx1.saturating_sub(lx0);
                let lh = ly1.saturating_sub(ly0);
                if lw == 0 || lh == 0 {
                    return None;
                }
                let f_raw = f.settings.depth.is_raw() && f.settings.file_type.supports_raw();
                let mut chain = if f_raw {
                    pipeline::chain::Chain {
                        // shown as the RAW file will look in a viewer (file output §5d)
                        cms_in: build::raw_display_cms(&f.settings),
                        saturation: f.settings.depth.is_gray().then_some(
                            imgproc::color::Saturation {
                                amount: 0.0,
                                protect: false,
                            },
                        ),
                        ..Default::default()
                    }
                } else {
                    build::chain(
                        &f.settings,
                        t,
                        self.me_factor,
                        &self.film_db,
                        &self.slide_db,
                    )
                };
                // While actively dragging/resizing/rotating a frame, skip heavy dust
                // analysis/repair so dragging stays 60+ fps; `drag_stopped()` immediately
                // re-runs the full dust pass on the settled frame.
                if !matches!(self.drag, Drag::None | Drag::Zoom { .. }) {
                    chain.soft_dust = None;
                    chain.dust = None;
                }
                // When zoomed into a sub-region of the frame, remap frame-local region
                // masks from full-frame [0..1] into the clipped preview sub-rect so mask
                // overlays align with the rendered preview pixels.
                let fw_n = (fx1 - fx0).max(1e-6);
                let fh_n = (fy1 - fy0).max(1e-6);
                let cw_n = (cx1 - cx0).max(1e-6);
                let ch_n = (cy1 - cy0).max(1e-6);
                if (cx0 - fx0).abs() > 1e-4
                    || (cy0 - fy0).abs() > 1e-4
                    || (cx1 - fx1).abs() > 1e-4
                    || (cy1 - fy1).abs() > 1e-4
                {
                    let map_x = |u: f32| (fx0 + u * fw_n - cx0) / cw_n;
                    let map_y = |v: f32| (fy0 + v * fh_n - cy0) / ch_n;
                    let map_pt = |[u, v]: [f32; 2]| [map_x(u), map_y(v)];
                    let remap = |r: [f32; 4]| -> [f32; 4] {
                        [map_x(r[0]), map_y(r[1]), map_x(r[2]), map_y(r[3])]
                    };
                    // Brush radii are fractions of the image's shorter side in pixels, so
                    // compare pixel sizes (normalised width × source width, etc.), not the
                    // normalised fractions, which differ in x and y on a non-square area.
                    let (sw, sh) = (fw as f32, fh as f32);
                    let scale_r =
                        ((fw_n * sw).min(fh_n * sh) / (cw_n * sw).min(ch_n * sh)).max(1e-3);
                    if let Some((_, r, _)) = chain.dust_region.as_mut() {
                        *r = remap(*r);
                    }
                    for b in [&mut chain.soft_dust_brush, &mut chain.dust_brush]
                        .into_iter()
                        .flatten()
                    {
                        for st in &mut b.stamps {
                            st.at = map_pt(st.at);
                            st.radius *= scale_r;
                        }
                    }
                    for st in &mut chain.clone_stamps {
                        st.src = map_pt(st.src);
                        st.dst = map_pt(st.dst);
                        st.radius *= scale_r;
                    }
                }
                let obb = (f.angle.abs() > 1e-4).then(|| {
                    let [rx0, ry0, rx1, ry1] = f.rect;
                    let (sin_a, cos_a) = f.angle.to_radians().sin_cos();
                    gpu::FrameObb {
                        cx: ((0.5 * (rx0 + rx1) - ax0) / aw) * pw as f32,
                        cy: ((0.5 * (ry0 + ry1) - ay0) / ah) * ph as f32,
                        hx: (0.5 * (rx1 - rx0).abs() / aw) * pw as f32,
                        hy: (0.5 * (ry1 - ry0).abs() / ah) * ph as f32,
                        cos_a,
                        sin_a,
                    }
                });
                frame_indices.push(i);
                Some(FrameJob {
                    rect: (lx0, ly0, lw, lh),
                    obb,
                    chain,
                })
            })
            .collect();

        // Phase 1b + 2 + 3 GPU fast path: run fused tone/color (Slide Film, Negative CMS,
        // B&W Mix, Highlights/Shadows), Sharpening (incl. Threshold), Grain Reduction, and
        // Software Dust (analyze, Mark overlay, and Correct patch-copy repair) directly on
        // the shared wgpu device with zero CPU->GPU display upload.
        // When IR Dust or Exposure Merge is active and cached in `gpu_post_dust`, reuse the
        // pre-processed 16-bit image so downstream edits stay real-time on GPU.
        if !frames.is_empty()
            && let Some(gpu_ref) = self.gpu.as_ref()
            && raw_img.width() <= gpu_ref.max_texture_dim()
            && raw_img.height() <= gpu_ref.max_texture_dim()
        {
            let mut gpu_rendered: Option<(bool, u32, u32)> = None;
            if frames.len() == 1 {
                let f0 = &frames[0];
                // an embedded input profile is converted on the CPU first (file input
                // spec §5a); the GPU continues from that image
                let needs_post_dust = f0.chain.multi_exposure.is_some()
                    || f0
                        .chain
                        .film_color
                        .as_ref()
                        .is_some_and(|fc| fc.input_profile.is_some());
                let post_dust_img = if needs_post_dust {
                    let pd_key = worker::post_dust_key(
                        &raw_img,
                        ir_img.as_ref(),
                        long_img.as_ref(),
                        f0.rect,
                        &f0.chain,
                    );
                    self.gpu_post_dust
                        .as_ref()
                        .filter(|(k, _)| *k == pd_key)
                        .map(|(_, im)| im.clone())
                } else {
                    None
                };
                let has_post_dust = post_dust_img.is_some();
                let ir_dust_ready = has_post_dust
                    || f0.chain.dust.is_none()
                    || ir_img.as_ref().is_some_and(|i| {
                        i.width() == raw_img.width() && i.height() == raw_img.height()
                    });
                if (!needs_post_dust || has_post_dust)
                    && ir_dust_ready
                    && gpu::supports_chain(&f0.chain, has_post_dust)
                    && let Some(gpu) = self.gpu.as_mut()
                {
                    let (lx0, ly0, lw, lh) = f0.rect;
                    let is_full_rect =
                        (lx0, ly0, lw, lh) == (0, 0, raw_img.width(), raw_img.height());
                    let sd_opt = if has_post_dust {
                        None
                    } else {
                        f0.chain.soft_dust
                    };
                    let raw_crop_owned;
                    let raw_frame_ref: &Image16 = if sd_opt.is_none() || is_full_rect {
                        &raw_img
                    } else {
                        raw_crop_owned = raw_img.crop(lx0, ly0, lw, lh);
                        &raw_crop_owned
                    };
                    if let Some(sd) = &sd_opt {
                        let neg = matches!(
                            f0.chain.tone_input,
                            pipeline::chain::ToneInput::Negative { .. }
                        );
                        if !imgproc::softdust::has_cached_candidates(
                            raw_frame_ref,
                            Some(raw_frame_ref),
                            neg,
                            sd,
                        ) {
                            let cands = gpu.analyze_soft_dust(
                                &raw_img,
                                f0.rect,
                                true,
                                neg,
                                sd.polarity,
                                sd.dpi,
                            );
                            imgproc::softdust::cache_candidates(
                                raw_frame_ref,
                                true,
                                neg,
                                sd.polarity,
                                sd.dpi,
                                cands,
                            );
                        }
                    }
                    let auto_grad = f0.chain.auto_tone.as_ref().map(|opts| {
                        let mut g = f0.chain.gradation.clone().unwrap_or_default();
                        let f = &self.frames[self.active];
                        let (px, py, pw, ph) =
                            f.pixels(src.ui_proxy.width(), src.ui_proxy.height());
                        let crop = src.ui_proxy.crop(px, py, pw, ph);
                        let pre = pipeline::chain::Chain {
                            film_color: f0.chain.film_color.clone(),
                            tone_input: f0.chain.tone_input.clone(),
                            cms_in: f0.chain.cms_in.clone(),
                            color_to_gray: f0.chain.color_to_gray.clone(),
                            ..Default::default()
                        }
                        .run(&crop, None)
                        .map(|(im, _)| im)
                        .unwrap_or(crop);
                        if let Some(a) = imgproc::tone::auto::analyse(&pre, opts) {
                            a.apply_to(&mut g);
                        }
                        g
                    });
                    let mark_owned = sd_opt
                        .filter(|sd| sd.mode == imgproc::softdust::Mode::Mark)
                        .map(|sd| {
                            let neg = matches!(
                                f0.chain.tone_input,
                                pipeline::chain::ToneInput::Negative { .. }
                            );
                            let (mask, _defects) = imgproc::softdust::mask_with(
                                raw_frame_ref,
                                Some(raw_frame_ref),
                                neg,
                                &sd,
                                f0.chain.soft_dust_brush.as_ref(),
                            );
                            (mask, sd.extension, sd.dpi)
                        });
                    let repair_owned = sd_opt
                        .filter(|sd| sd.mode == imgproc::softdust::Mode::Correct)
                        .and_then(|sd| {
                            let neg = matches!(
                                f0.chain.tone_input,
                                pipeline::chain::ToneInput::Negative { .. }
                            );
                            let prep = imgproc::softdust::prepare_repair_cached(
                                raw_frame_ref,
                                Some(raw_frame_ref),
                                neg,
                                &sd,
                                f0.chain.soft_dust_brush.as_ref(),
                            )?;
                            let key = format!("{sd:?}|{:?}", f0.chain.soft_dust_brush);
                            Some((prep, key))
                        });
                    let ir_allowed_owned: Option<Vec<u8>> = if !has_post_dust
                        && f0.chain.dust.is_some()
                        && (f0.chain.dust_region.is_some()
                            || f0.chain.dust_brush.is_some()
                            || f0.obb.is_some())
                    {
                        let r_mask = f0.chain.dust_region.map(|(shape, rect, invert)| {
                            imgproc::color::rasterize_mask(lw, lh, shape, rect, invert)
                        });
                        let b_mask = f0
                            .chain
                            .dust_brush
                            .as_ref()
                            .and_then(|b| b.allowed(lw as usize, lh as usize));
                        let mut combined = match (r_mask, b_mask) {
                            (Some(r), Some(b)) => r
                                .iter()
                                .zip(&b)
                                .map(|(&rv, &bv)| if rv != 0 && bv { 255u8 } else { 0u8 })
                                .collect(),
                            (Some(r), None) => r,
                            (None, Some(b)) => b
                                .into_iter()
                                .map(|bv| if bv { 255u8 } else { 0u8 })
                                .collect(),
                            (None, None) => vec![255u8; (lw * lh) as usize],
                        };
                        if let Some(obb) = f0.obb {
                            for ly in 0..lh {
                                for lx in 0..lw {
                                    if !obb.contains(lx0 + lx, ly0 + ly) {
                                        combined[(ly * lw + lx) as usize] = 0;
                                    }
                                }
                            }
                        }
                        Some(combined)
                    } else {
                        None
                    };
                    let ir_key_owned = if !has_post_dust && f0.chain.dust.is_some() {
                        format!(
                            "{:?}|{:?}|{:?}|{:?}",
                            f0.chain.dust, f0.chain.dust_region, f0.chain.dust_brush, f0.obb
                        )
                    } else {
                        String::new()
                    };
                    let ir_dust_arg = if !has_post_dust {
                        f0.chain.dust.as_ref().and_then(|dset| {
                            ir_img.as_ref().map(|ir| gpu::GpuIrDustInput {
                                ir,
                                settings: dset,
                                allowed_mask: ir_allowed_owned.as_deref(),
                                key: &ir_key_owned,
                            })
                        })
                    } else {
                        None
                    };
                    let mark_arg = mark_owned
                        .as_ref()
                        .map(|(m, ext, dpi)| (m.as_slice(), *ext, *dpi));
                    let repair_arg = repair_owned.as_ref().map(|(p, k)| (p, k.as_str()));
                    let gpu_input = post_dust_img.as_ref().unwrap_or(&raw_img);
                    let rot = build::rotation(self.orientation);
                    gpu.set_frame_obb(f0.obb);
                    gpu_rendered = Some(gpu.render_frame(
                        gpu_input,
                        has_post_dust,
                        &base,
                        f0.rect,
                        &f0.chain,
                        auto_grad.as_ref(),
                        &rot,
                        mark_arg,
                        repair_arg,
                        ir_dust_arg,
                    ));
                }
            } else if frames
                .iter()
                .all(|f| gpu::supports_chain(&f.chain, false) && f.chain.soft_dust.is_none())
                && let Some(gpu) = self.gpu.as_mut()
            {
                if self.auto_grad_cache.len() > 256 {
                    self.auto_grad_cache.clear();
                }
                let auto_grads: Vec<Option<imgproc::tone::gradation::Gradation>> = frames
                    .iter()
                    .zip(&frame_indices)
                    .map(|(fj, &frame_idx)| {
                        let opts = fj.chain.auto_tone.as_ref()?;
                        let (px, py, pw, ph) = self
                            .frames
                            .get(frame_idx)
                            .map(|f| f.pixels(src.ui_proxy.width(), src.ui_proxy.height()))
                            .unwrap_or((0, 0, src.ui_proxy.width(), src.ui_proxy.height()));
                        let key = format!(
                            "{px},{py},{pw},{ph}|{:?}|{:?}|{:?}|{:?}|{:?}|{:?}",
                            fj.chain
                                .film_color
                                .as_ref()
                                .map(|fc| (fc.cache_key(), fc.strength.to_bits())),
                            fj.chain.tone_input,
                            fj.chain.cms_in,
                            fj.chain.color_to_gray,
                            fj.chain.gradation,
                            opts,
                        );
                        if let Some(cached) = self.auto_grad_cache.get(&key) {
                            return cached.clone();
                        }
                        let mut g = fj.chain.gradation.clone().unwrap_or_default();
                        let crop = src.ui_proxy.crop(px, py, pw, ph);
                        let pre = pipeline::chain::Chain {
                            film_color: fj.chain.film_color.clone(),
                            tone_input: fj.chain.tone_input.clone(),
                            cms_in: fj.chain.cms_in.clone(),
                            color_to_gray: fj.chain.color_to_gray.clone(),
                            ..Default::default()
                        }
                        .run(&crop, None)
                        .map(|(im, _)| im)
                        .unwrap_or(crop);
                        if let Some(a) = imgproc::tone::auto::analyse(&pre, opts) {
                            a.apply_to(&mut g);
                        }
                        let res = Some(g);
                        self.auto_grad_cache.insert(key, res.clone());
                        res
                    })
                    .collect();
                let gpu_frames: Vec<gpu::GpuFrame<'_>> = frames
                    .iter()
                    .zip(&auto_grads)
                    .map(|(fj, ag)| gpu::GpuFrame {
                        rect: fj.rect,
                        obb: fj.obb,
                        chain: &fj.chain,
                        auto_gradation: ag.as_ref(),
                    })
                    .collect();
                let rot = build::rotation(self.orientation);
                gpu_rendered = Some(gpu.render_frames(&raw_img, &base, &gpu_frames, &rot));
            }

            if let Some((recreated, dst_w, dst_h)) = gpu_rendered
                && let (Some(gpu), Some(rs)) = (self.gpu.as_ref(), self.wgpu_render_state.as_ref())
            {
                let sz = Vec2::new(dst_w as f32, dst_h as f32);
                if recreated || self.gpu_display_tex.is_none() {
                    let mut renderer = rs.renderer.write();
                    if let Some(view) = gpu.display_view() {
                        let id = match self.gpu_display_tex {
                            Some((id, _)) => {
                                renderer.update_egui_texture_from_wgpu_texture(
                                    &rs.device,
                                    view,
                                    eframe::wgpu::FilterMode::Linear,
                                    id,
                                );
                                id
                            }
                            None => renderer.register_native_texture(
                                &rs.device,
                                view,
                                eframe::wgpu::FilterMode::Linear,
                            ),
                        };
                        self.gpu_display_tex = Some((id, sz));
                    }
                    if let Some(bview) = gpu.before_view() {
                        let id = match self.gpu_before_tex {
                            Some((id, _)) => {
                                renderer.update_egui_texture_from_wgpu_texture(
                                    &rs.device,
                                    bview,
                                    eframe::wgpu::FilterMode::Linear,
                                    id,
                                );
                                id
                            }
                            None => renderer.register_native_texture(
                                &rs.device,
                                bview,
                                eframe::wgpu::FilterMode::Linear,
                            ),
                        };
                        self.gpu_before_tex = Some((id, sz));
                    }
                }
                self.gpu_active = true;
                self.processed = None;
                self.shown_generation = self.generation;
                self.texture_area = area;
                self.before_texture_area = area;
                self.dirty = false;
                return;
            }
        }

        let _ = self.workers.preview_tx.send(PreviewJob {
            generation: self.generation,
            area,
            raw: raw_img,
            ir: ir_img,
            long: long_img,
            base,
            frames,
            rotation: build::rotation(self.orientation),
        });
        self.dirty = false;
    }

    fn poll(&mut self, ctx: &egui::Context) {
        while let Ok(m) = self.workers.rx.try_recv() {
            match m {
                Msg::Preview {
                    generation,
                    area,
                    image,
                    before,
                    processed,
                    post_dust,
                } => {
                    if let Some(pd) = post_dust {
                        self.gpu_post_dust = Some(pd);
                    }
                    if !self.live_main_scan && generation >= self.shown_generation {
                        self.gpu_active = false;
                        self.shown_generation = generation;
                        if area == [0.0, 0.0, 1.0, 1.0]
                            && self.source.as_ref().is_some_and(|s| s.from_scanner)
                        {
                            self.overview_image = Some(image.clone());
                        }
                        let max_dim = self
                            .gpu
                            .as_ref()
                            .map_or(8192, gpu::GpuPreview::max_texture_dim)
                            as usize;
                        let image = clamp_color_image(image, max_dim);
                        let tex = ctx.load_texture("preview", image, egui::TextureOptions::LINEAR);
                        if let Some(before) = before {
                            let before = clamp_color_image(before, max_dim);
                            let btex = ctx.load_texture(
                                "preview_before",
                                before,
                                egui::TextureOptions::LINEAR,
                            );
                            self.before_texture = Some(btex);
                            self.before_texture_area = area;
                        }
                        if area == [0.0, 0.0, 1.0, 1.0] {
                            self.overview_texture = Some(tex.clone());
                        }
                        self.texture = Some(tex);
                        self.texture_area = area;
                        self.processed = Some(processed);
                    }
                }
                Msg::ZoomLoaded(zc) => {
                    self.busy = false;
                    self.live_main_scan = false;
                    self.progress = None;
                    if let Some(st) = self.scan_status.as_mut() {
                        st.fraction = 1.0;
                        st.text = "Finished".into();
                    }
                    self.status = if zc.ir.is_some() {
                        format!("Infrared preview ready ({} ppi)", zc.dpi)
                    } else if zc.long.is_some() {
                        format!("Exposure Merge preview ready ({} ppi)", zc.dpi)
                    } else {
                        format!("Zoom prescan done ({} ppi)", zc.dpi)
                    };
                    if let Some(l) = &zc.long {
                        self.me_factor = Some(build::me_factor(&zc.raw, l));
                    }
                    self.zoom_rect = Some(zc.rect);
                    self.zoom_cache = Some(*zc);
                    self.zoom_dirty = false;
                    self.dirty = true;
                }
                Msg::ZoomLongLoaded(long) => {
                    self.busy = false;
                    self.live_main_scan = false;
                    self.progress = None;
                    if let Some(st) = self.scan_status.as_mut() {
                        st.fraction = 1.0;
                        st.text = "Finished".into();
                    }
                    if let Some(zc) = self.zoom_cache.as_mut() {
                        self.me_factor = Some(build::me_factor(&zc.raw, &long));
                        zc.long = Some(long);
                        self.status = format!("Exposure Merge preview ready ({} ppi)", zc.dpi);
                    }
                    self.dirty = true;
                }
                Msg::ZoomIrLoaded(ir) => {
                    self.busy = false;
                    self.live_main_scan = false;
                    self.progress = None;
                    if let Some(st) = self.scan_status.as_mut() {
                        st.fraction = 1.0;
                        st.text = "Finished".into();
                    }
                    if let Some(zc) = self.zoom_cache.as_mut() {
                        zc.ir = Some(ir);
                        self.status = format!("Infrared preview ready ({} ppi)", zc.dpi);
                    }
                    self.dirty = true;
                }
                Msg::Loaded(src) => {
                    self.busy = false;
                    self.live_main_scan = false;
                    self.progress = None;
                    if let Some(st) = self.scan_status.as_mut()
                        && src.from_scanner
                    {
                        st.fraction = 1.0;
                        st.text = "Finished".into();
                    }
                    self.status = match &src.path {
                        Some(p) => format!(
                            "Loaded {} ({}×{} at {} ppi{}{})",
                            p.display(),
                            src.full.width(),
                            src.full.height(),
                            src.dpi,
                            if src.ir.is_some() { ", infrared" } else { "" },
                            if src.long.is_some() {
                                ", long exposure"
                            } else {
                                ""
                            },
                        ),
                        None => "Prescan done".into(),
                    };
                    if src.path.is_some() {
                        // an opened file is saved at its own resolution (ui spec §5g)
                        self.output.ppi = src.dpi;
                        self.output.zoom_pct = 100.0;
                    }
                    // a full-bed file stands in for a prescan of its holder, shown with the
                    // Rot/Flip it was saved with (ui spec §5g, output spec §5g)
                    if !src.from_scanner
                        && let Some(fb) = &src.full_bed
                    {
                        self.holder = Holder::from_bed(fb.area());
                        if let fileout::scan_area::FullBed::Marked(m) = fb {
                            self.orientation = Orientation::from_turned(m.turned);
                        }
                    }
                    let full_bed = !src.from_scanner && src.full_bed.is_some();
                    self.me_factor = match (&src.preview_long, &src.preview) {
                        (Some(l), p) => Some(build::me_factor(p, l)),
                        _ => None,
                    };
                    let from_scanner = src.from_scanner;
                    let prev = self.frames[self.active].settings.clone();
                    self.source = Some(*src);
                    // Keep the live prescan texture on screen until Msg::Preview replaces it
                    // so full prescan never flashes blank on completion (TC-01).
                    if !from_scanner {
                        self.texture = None;
                        self.processed = None;
                        self.gpu_active = false;
                        self.gpu_post_dust = None;
                    }
                    self.overview_texture = None;
                    self.overview_image = None;
                    self.input_hist_cache = None;
                    self.auto_grad_cache.clear();
                    self.densito_before_cache = None;
                    self.texture_area = [0.0, 0.0, 1.0, 1.0];
                    let mut next_settings = FrameSettings {
                        neg_levels: None,
                        // a new prescan: the base is searched afresh (§5.4b)
                        neg_base: crate::state::FilmBase::default(),
                        ..prev
                    };
                    let rect = if !from_scanner {
                        // Opening a file: full-frame crop, neutral look (Slide Film None,
                        // Picture Settings 0, Input Histogram off), and disallow 48-bit RAW
                        // / 48-bit RAW + IR output depths on an already-loaded file.
                        next_settings.reset_slide_film();
                        next_settings.reset_picture();
                        next_settings.histogram_on = false;
                        // RAW depths stay available on a full-bed file, whose frames are
                        // cut from it as from a scan (ui spec §5g)
                        if !full_bed && matches!(next_settings.depth, Depth::Raw48 | Depth::Raw48Ir)
                        {
                            next_settings.set_depth(Depth::Bits48);
                        }
                        // a RAW negative saved by ScannerCraft: Negative, with the film
                        // base measured at scan time (output spec §5f)
                        if let Some(fb) = self.source.as_ref().and_then(|s| s.film_base.as_ref()) {
                            next_settings.image_type = ImageType::Negative;
                            if let Some(base) = from_file_base(fb) {
                                next_settings.neg_base = base;
                            }
                        }
                        [0.0, 0.0, 1.0, 1.0]
                    } else {
                        Frame::default_for_area().rect
                    };
                    self.frames = vec![Frame {
                        rect,
                        settings: next_settings,
                        ..Frame::default_for_area()
                    }];
                    self.active = 0;
                    self.zoom_rect = None;
                    self.zoom_dirty = false;
                    self.zoom_cache = None;
                    self.saved_zoom_cache = None;
                    self.refresh_negative_levels();
                    // after a scanner prescan, find the frames straight away (frames spec §1)
                    if self.source.as_ref().is_some_and(|s| s.from_scanner)
                        || full_bed
                        || std::env::var_os("SCANNERCRAFT_DEMO_FIND").is_some()
                    {
                        self.find_frames(FindKind::Strip(None, None));
                    }
                    if from_scanner {
                        self.save_cached_prescan();
                    }
                    // debug: turn frame 2 and make it active; open the Options window
                    if let Some(deg) = std::env::var("SCANNERCRAFT_DEMO_ROTATE")
                        .ok()
                        .and_then(|v| v.parse::<f32>().ok())
                        && self.frames.len() > 1
                    {
                        self.frames[1].angle = deg;
                        self.active = 1;
                    }
                    if std::env::var_os("SCANNERCRAFT_DEMO_OPTIONS").is_some() {
                        self.show_options = true;
                    }
                    self.dirty = true;
                }
                Msg::Status(st) => {
                    self.progress = Some(st.fraction);
                    self.status = st.text.clone();
                    self.scan_status = Some(st);
                }
                Msg::Live { image, main, area } => {
                    self.live_thumb_image = Some(image.clone());
                    let t = ctx.load_texture("live", image, egui::TextureOptions::LINEAR);
                    if main {
                        // a prescan / zoom prescan fills in the preview as it arrives
                        // (frames spec §2.5), already oriented with Rot/Flip
                        self.texture = Some(t.clone());
                        self.texture_area = area;
                        self.live_scan_has_frame = true;
                    }
                    self.live_thumb = Some(t);
                }
                Msg::Saved(text, paths) => {
                    self.busy = false;
                    self.live_main_scan = false;
                    self.progress = None;
                    self.status = text;
                    self.saved = paths;
                    if let Some(st) = self.scan_status.as_mut() {
                        st.fraction = 1.0;
                        st.text = "Finished".into();
                    }
                }
                Msg::FocusSpots(imgs) => {
                    self.busy = false;
                    self.live_main_scan = false;
                    self.progress = None;
                    if let Some(st) = self.scan_status.as_mut() {
                        st.fraction = 1.0;
                        st.text = "Finished".into();
                    }
                    self.status = "Focus tuning scan done".into();
                    self.focus_spots_done(imgs, ctx);
                }
                Msg::Cancelled => {
                    self.focus_scan_failed("cancelled");
                    self.busy = false;
                    self.live_main_scan = false;
                    self.progress = None;
                    self.status = "Cancelled".into();
                    if let Some(st) = self.scan_status.as_mut() {
                        st.text = "Cancelled".into();
                    }
                    // a cancelled prescan leaves the previous preview
                    self.dirty = true;
                }
                Msg::Error(e) => {
                    log::error!("{e}");
                    self.focus_scan_failed(&e);
                    self.busy = false;
                    self.live_main_scan = false;
                    self.progress = None;
                    self.status = format!("Error: {e}");
                    if let Some(st) = self.scan_status.as_mut() {
                        st.text = "Error".into();
                    }
                    self.dirty = true;
                }
                Msg::PreviewError(e) => {
                    log::error!("preview: {e}");
                    self.status = format!("Error: {e}");
                }
            }
        }
    }

    pub(super) fn export(&mut self, all: bool) {
        let folder = self.output.folder.clone();
        self.export_to(all, folder);
    }

    pub(super) fn export_to(&mut self, all: bool, folder: std::path::PathBuf) {
        let Some(src) = &self.source else {
            self.status = "Nothing to scan: open a raw scan or make a prescan first.".into();
            return;
        };
        let mut frames: Vec<(usize, Frame)> = if all {
            let queued: Vec<(usize, Frame)> = self
                .frames
                .iter()
                .cloned()
                .enumerate()
                .filter(|(_, f)| f.queued)
                .collect();
            if queued.is_empty() {
                self.status = format!(
                    "No frames are ticked in the Job Manager for {}.",
                    self.batch_label()
                );
                return;
            }
            queued
        } else {
            vec![(self.active, self.frames[self.active].clone())]
        };
        if self.dust_marks_to_correct_on_save {
            for (idx, f) in &mut frames {
                if f.settings.dust_marks_to_correct() {
                    if let Some(live_f) = self.frames.get_mut(*idx) {
                        live_f.settings.dust_marks_to_correct();
                    }
                    self.dirty = true;
                }
            }
        }
        let mut output = self.output.clone();
        output.folder = folder;
        let from_file = !src.from_scanner;
        let e = Export {
            frames,
            full: src.full.clone(),
            ir: src.ir.clone(),
            long: src.long.clone(),
            dpi: src.dpi,
            from_scanner: src.from_scanner,
            origin: src.origin.clone(),
            holder: self.holder,
            output,
            orientation: self.orientation,
            film_db: self.film_db.clone(),
            slide_db: self.slide_db.clone(),
        };
        let what = match (all, from_file) {
            (true, false) => "Batch scan",
            (false, false) => "Scan",
            (true, true) => "Batch save",
            (false, true) => "Save",
        };
        self.start_task(Task::Export(Box::new(e)), what);
    }

    /// Re-orient the cached overview and bottom-left Scanner Status thumbnail when
    /// `Rot/Flip` changes while idle (TC-02).
    fn apply_orientation_delta(&mut self, delta: Orientation, ctx: &egui::Context) {
        if let Some(img) = &self.live_thumb_image {
            let rotated = worker::orient_color_image(img, delta);
            self.live_thumb =
                Some(ctx.load_texture("live", rotated.clone(), egui::TextureOptions::LINEAR));
            self.live_thumb_image = Some(rotated);
        }
        if let Some(ov) = &self.overview_image {
            let rotated = worker::orient_color_image(ov, delta);
            self.overview_texture =
                Some(ctx.load_texture("overview", rotated.clone(), egui::TextureOptions::LINEAR));
            self.overview_image = Some(rotated);
        }
    }

    fn do_action(&mut self, a: Action, ctx: &egui::Context) {
        match a {
            Action::Open => {
                let mut dialog = rfd::FileDialog::new().set_title("Open image or RAW file");
                let filters = self.decoders.file_filters();
                for (label, exts) in &filters {
                    let refs: Vec<&str> = exts.iter().map(String::as_str).collect();
                    dialog = dialog.add_filter(label, &refs);
                }
                if let Some(p) = dialog.pick_file() {
                    self.start_task(Task::Load(p, self.raw_white_balance.to_filein()), "Loading");
                }
            }
            Action::LoadIr => {
                let Some(src) = self.source.as_mut() else {
                    self.status =
                        "Open an image file first before loading an infrared channel.".into();
                    return;
                };
                if src.from_scanner {
                    self.status = "Use Scan Infrared Preview for scanner prescans.".into();
                    return;
                }
                if let Some(p) = rfd::FileDialog::new()
                    .set_title("Load a separate infrared TIFF")
                    .add_filter("TIFF", &["tif", "tiff"])
                    .pick_file()
                {
                    match filein::tiff::load_tiff16(&p) {
                        Ok(ir_raw) => {
                            let ir = if ir_raw.channels() == 1 {
                                ir_raw
                            } else if ir_raw.channels() == 3 {
                                let d = ir_raw.data();
                                let mut g = Vec::with_capacity(d.len() / 3);
                                for px in d.as_chunks::<3>().0 {
                                    g.push(
                                        ((u32::from(px[0]) + u32::from(px[1]) + u32::from(px[2]))
                                            / 3) as u16,
                                    );
                                }
                                imgproc::Image16::from_vec(ir_raw.width(), ir_raw.height(), 1, g)
                                    .unwrap()
                            } else {
                                self.status = format!(
                                    "The infrared file {} has an unsupported channel count.",
                                    p.display()
                                );
                                return;
                            };
                            if (ir.width(), ir.height()) != (src.full.width(), src.full.height()) {
                                self.status = format!(
                                    "The infrared file ({}×{}) and the picture ({}×{}) differ in size.",
                                    ir.width(),
                                    ir.height(),
                                    src.full.width(),
                                    src.full.height()
                                );
                                return;
                            }
                            let ir_arc = Arc::new(ir);
                            src.ir = Some(Arc::clone(&ir_arc));
                            src.preview_ir = Some(src.to_preview_size(ir_arc));
                            if let Some(rect) = self.zoom_rect {
                                self.zoom_cache = Some(src.crop_zoom(rect));
                            }
                            self.dirty = true;
                            self.status =
                                format!("Loaded the infrared channel from {}.", p.display());
                        }
                        Err(e) => {
                            self.status = format!("Could not load the infrared file: {e}");
                        }
                    }
                }
            }
            Action::Prescan => {
                if self.busy {
                    // the Prescan button is Cancel while the scanner works
                    self.workers
                        .cancel
                        .store(true, std::sync::atomic::Ordering::SeqCst);
                    self.status = "Cancelling…".into();
                } else {
                    self.zoom_out();
                    let holder = self.holder;
                    let dpi = self.prescan_dpi();
                    let settings = Box::new(self.settings().clone());
                    let film_db = self.film_db.clone();
                    let slide_db = self.slide_db.clone();
                    let orientation = self.orientation;
                    self.start_task(
                        Task::Prescan {
                            holder,
                            dpi,
                            settings,
                            film_db,
                            slide_db,
                            orientation,
                        },
                        "Prescan",
                    );
                }
            }
            Action::Cancel => {
                if self.busy {
                    self.workers
                        .cancel
                        .store(true, std::sync::atomic::Ordering::SeqCst);
                    self.status = "Cancelling…".into();
                }
            }
            Action::Scan => self.export(false),
            Action::BatchScan => {
                if !self.batch_offered() {
                    self.status =
                        "Batch Save needs a full-bed scan; use Save for this file.".into();
                } else if self.source.is_none() {
                    self.status =
                        "Nothing to scan: open a raw scan or make a prescan first.".into();
                } else {
                    self.show_batch_dialog = true;
                }
            }
            Action::Quit => ctx.send_viewport_cmd(egui::ViewportCommand::Close),
            Action::SetType(t) => {
                let was = self.settings().image_type;
                self.settings_mut().image_type = t;
                // a frame turned into a negative searches its film base afresh (§5.4b)
                if t == ImageType::Negative && was != ImageType::Negative {
                    self.settings_mut().neg_base = crate::state::FilmBase::default();
                }
                self.refresh_negative_levels();
            }
            // Rot/Flip (also from its shortcuts) is unavailable while a frame is zoomed or
            // a scan runs: the image arriving is in the old orientation
            Action::RotCcw | Action::RotCw | Action::FlipH | Action::FlipV
                if self.rot_flip_blocked().is_some() =>
            {
                self.status = self.rot_flip_blocked().unwrap_or_default().into();
            }
            Action::RotCcw => {
                self.orientation.turns = (self.orientation.turns + 3) % 4;
                let dt = if self.orientation.flip_h != self.orientation.flip_v {
                    1
                } else {
                    3
                };
                self.apply_orientation_delta(
                    Orientation {
                        turns: dt,
                        ..Default::default()
                    },
                    ctx,
                );
                self.dirty = true;
            }
            Action::RotCw => {
                self.orientation.turns = (self.orientation.turns + 1) % 4;
                let dt = if self.orientation.flip_h != self.orientation.flip_v {
                    3
                } else {
                    1
                };
                self.apply_orientation_delta(
                    Orientation {
                        turns: dt,
                        ..Default::default()
                    },
                    ctx,
                );
                self.dirty = true;
            }
            Action::FlipH => {
                self.orientation.flip_h = !self.orientation.flip_h;
                self.apply_orientation_delta(
                    Orientation {
                        flip_h: true,
                        ..Default::default()
                    },
                    ctx,
                );
                self.dirty = true;
            }
            Action::FlipV => {
                self.orientation.flip_v = !self.orientation.flip_v;
                self.apply_orientation_delta(
                    Orientation {
                        flip_v: true,
                        ..Default::default()
                    },
                    ctx,
                );
                self.dirty = true;
            }
            Action::Auto => {
                self.settings_mut().auto = true;
                self.refresh_negative_levels();
                self.sync_auto_levels_to_histogram();
            }
            Action::AutoCcr => {
                let s = self.settings_mut();
                s.auto = true;
                s.cast_removal = 100.0;
                s.neg_ccr = true;
                self.refresh_negative_levels();
                self.sync_auto_levels_to_histogram();
            }
            Action::ResetAuto => {
                let s = self.settings_mut();
                s.auto = false;
                s.shadow = [0.0; 3];
                s.highlight = [255.0; 3];
                s.hist_midtone = [0.0; 3];
            }
            // tools belong to the active frame (frames/prescan spec §2.5)
            Action::OpenTool(t) if !self.tool_available(t) => {
                if t == Tool::IrDust
                    && self
                        .source
                        .as_ref()
                        .is_some_and(|s| !s.from_scanner && s.ir.is_none())
                {
                    self.status = "IR Dust needs an infrared channel (use Image ▸ Load Infrared Channel… to attach one).".into();
                } else {
                    self.status = format!("{} is not available for RAW scans.", t.title());
                }
            }
            Action::OpenTool(t) => {
                self.focus_tool(t);
                self.settings_mut().open(t);
                // panels are appended to the stack (ui-layout spec, panel stack); make sure
                // the new one is visible, not below the fold
                self.reveal_tool = Some((t, 20));
            }
            Action::ToggleActiveTool => {
                if let Some(t) = self.active_tool
                    && self.tool_available(t)
                    && self.settings().tools.contains(&t)
                {
                    let next = !self.settings().enabled(t);
                    self.settings_mut().set_enabled(t, next);
                    if !next {
                        self.on_tool_deactivated_app(t);
                    }
                    self.sync_gray_output();
                    self.dirty = true;
                    self.status = format!("{}: {}.", t.title(), if next { "on" } else { "off" });
                }
            }
            Action::ZoomIn | Action::ZoomOut if self.busy => {
                self.status = "Wait for the prescan to finish before zooming.".into();
            }
            Action::ZoomIn => self.zoom_to_active_frame(),
            Action::ZoomOut => self.zoom_out(),
            Action::NewFrame => {
                let s = self.settings().clone();
                let name = self.next_frame_name();
                self.frames.push(Frame {
                    rect: [0.3, 0.3, 0.7, 0.7],
                    angle: 0.0,
                    name,
                    queued: true,
                    settings: s,
                });
                self.active = self.frames.len() - 1;
                self.dirty = true;
            }
            Action::DrawFrame => {
                self.stop_curve_tat();
                self.draw_frame_mode = true;
                self.status = "Drag on the preview to draw a frame.".into();
            }
            Action::Duplicate => {
                let mut f = self.frames[self.active].clone();
                f.name = self.next_frame_name();
                for v in &mut f.rect {
                    *v = (*v + 0.03).min(1.0);
                }
                self.frames.push(f);
                self.active = self.frames.len() - 1;
                self.dirty = true;
            }
            Action::NextFrame | Action::PrevFrame if self.zoom_prescan_running() => {
                self.status = "Wait for the zoom prescan to finish before changing frames.".into();
            }
            Action::NextFrame => {
                let next = (self.active + 1) % self.frames.len();
                if self.zoom_rect.is_some() {
                    self.active = next;
                    self.zoom_to_active_frame();
                } else {
                    self.select_active(next);
                }
            }
            Action::PrevFrame => {
                let prev = (self.active + self.frames.len() - 1) % self.frames.len();
                if self.zoom_rect.is_some() {
                    self.active = prev;
                    self.zoom_to_active_frame();
                } else {
                    self.select_active(prev);
                }
            }
            Action::DeleteActive => {
                let was_zoomed = self.zoom_rect.is_some();
                self.saved_zoom_cache = None;
                if self.frames.len() > 1 {
                    self.frames.remove(self.active);
                    self.active = self.active.min(self.frames.len() - 1);
                    self.cancel_interactive_modes();
                    if was_zoomed {
                        self.zoom_dirty = true;
                        self.zoom_to_active_frame();
                    } else {
                        self.dirty = true;
                    }
                } else {
                    // deleting the last frame leaves one covering the whole area [V]
                    self.frames[0].rect = [0.0, 0.0, 1.0, 1.0];
                    self.cancel_interactive_modes();
                    if was_zoomed {
                        self.zoom_out();
                    }
                    self.dirty = true;
                }
            }
            Action::DeleteAll => {
                let mut s = self.settings().clone();
                s.tools.clear();
                self.frames = vec![Frame {
                    rect: [0.0, 0.0, 1.0, 1.0],
                    angle: 0.0,
                    name: "Image 1".into(),
                    queued: true,
                    settings: s,
                }];
                self.active = 0;
                self.cancel_interactive_modes();
                self.saved_zoom_cache = None;
                self.zoom_out();
                self.dirty = true;
                self.status = format!(
                    "All frames deleted. {} brings them back.",
                    shortcut_text(Action::Undo)
                );
            }
            Action::CopySettingsAll => {
                // every setting, Positive / Negative included; each frame keeps its own
                // film base, which was measured on the film around that frame
                let s = self.settings().clone();
                for f in &mut self.frames {
                    let base = std::mem::take(&mut f.settings.neg_base);
                    f.settings = s.clone();
                    f.settings.neg_base = base;
                }
                self.refresh_all_negative_levels();
                self.dirty = true;
                self.status = format!("Settings copied to all {} frames.", self.frames.len());
            }
            Action::ResetFrame => {
                self.frames[self.active].rect = Frame::default_for_area().rect;
                self.refresh_negative_levels();
                if self.zoom_rect.is_some() {
                    self.zoom_dirty = true;
                }
            }
            Action::MaximiseActive => {
                self.frames[self.active].rect = [0.0, 0.0, 1.0, 1.0];
                self.refresh_negative_levels();
                self.zoom_out();
            }
            Action::FlipOrientation => {
                // Swap physical width and height (in inches, not normalised bed fractions!)
                // about the frame centre so non-square scan beds never distort frames, and
                // keep the result inside the active zoomed FOV when zoomed in.
                let bed = self.source_inches();
                let bounds = self.zoom_rect.unwrap_or([0.0, 0.0, 1.0, 1.0]);
                self.frames[self.active].rect =
                    flip_frame_physical_in_bounds(self.frames[self.active].rect, bed, bounds);
                let (w, h) = self.active_frame_inches();
                if (w - h).abs() >= 0.01 {
                    self.dim_portrait = h > w;
                }
                self.refresh_negative_levels();
            }
            Action::ExpandDocks => self.dock_open = Some(true),
            Action::CollapseDocks => self.dock_open = Some(false),
            Action::Shortcuts => self.show_shortcuts = true,
            Action::About => self.show_about = true,
            Action::Info => self.show_info = true,
            Action::Undo => {
                let now = self.snapshot();
                if let Some(prev) = self.history.undo(&now) {
                    self.restore(prev);
                    self.status = "Undone.".into();
                }
            }
            Action::Redo => {
                let now = self.snapshot();
                if let Some(next) = self.history.redo(&now) {
                    self.restore(next);
                    self.status = "Redone.".into();
                }
            }
            Action::FindFrames(nominal) => self.find_frames(FindKind::Strip(
                nominal,
                nominal.map(imgproc::frames::format_across_mm),
            )),
            Action::FindSheet(a, b) => self.find_frames(FindKind::Sheet(Some((a, b)))),
            Action::FindSlides => self.find_frames(FindKind::Slides),
            Action::FindCustom(i) => {
                let Some(f) = self.custom_formats.get(i) else {
                    return;
                };
                // across the strip: the short side; along it: the long side
                let (across, along) = (f.short_mm(), f.long_mm());
                let kind = if self.holder == Holder::Glass {
                    FindKind::Sheet(Some((across.min(along), across.max(along))))
                } else {
                    FindKind::Strip(Some(along), Some(across))
                };
                self.find_frames(kind);
            }
            Action::AutoFitFrame => self.auto_fit_active_frame(),
            Action::Options => self.show_options = true,
        }
    }

    /// Map a source-normalised `[x0, y0, x1, y1]` rect into clamped display coordinates.
    pub(super) fn display_rect_of(&self, r: [f32; 4]) -> Rect {
        let a = self.orientation.to_display(r[0], r[1]);
        let b = self.orientation.to_display(r[2], r[3]);
        Rect::from_two_pos(
            Pos2::new(a.0.clamp(0.0, 1.0), a.1.clamp(0.0, 1.0)),
            Pos2::new(b.0.clamp(0.0, 1.0), b.1.clamp(0.0, 1.0)),
        )
    }

    /// The active frame's shorter side in source (prescan) pixels.
    pub(super) fn frame_short_src_px(&self) -> Option<f32> {
        let src = self.source.as_ref()?;
        let r = self.frames[self.active].rect;
        let w = (r[2] - r[0]).abs() * src.full.width() as f32;
        let h = (r[3] - r[1]).abs() * src.full.height() as f32;
        (w > 0.0 && h > 0.0).then(|| w.min(h))
    }

    /// The active frame's shorter side in pixels of the scan at the output resolution.
    pub(super) fn frame_short_scan_px(&self) -> Option<f32> {
        let src = self.source.as_ref()?;
        let k = self.output.ppi as f32 / (src.dpi as f32).max(1.0);
        self.frame_short_src_px().map(|s| s * k)
    }

    /// Current viewport in display-normalised coordinates (`[0,0]..[1,1]` at overview).
    pub(super) fn view_display_rect(&self) -> Rect {
        self.zoom_rect
            .map(|r| self.display_rect_of(r))
            .unwrap_or_else(|| Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)))
    }

    /// Physical scan area in inches for the active holder (protocol spec §1.1).
    pub(super) fn scan_area_inches(&self) -> (f32, f32) {
        match self.holder {
            Holder::Reflective => (8.5, 11.7),
            Holder::Film => (6.0, 9.5),
            Holder::Glass => (8.0, 10.0),
        }
    }

    /// Physical `(width, height)` in inches of the current source image (in scanner
    /// orientation), falling back to the active holder's scan area before any scan is loaded.
    pub(super) fn source_inches(&self) -> (f32, f32) {
        if let Some(src) = &self.source {
            (
                src.full.width() as f32 / src.dpi.max(1) as f32,
                src.full.height() as f32 / src.dpi.max(1) as f32,
            )
        } else {
            self.scan_area_inches()
        }
    }

    /// Crop the cached display-oriented overview image to `rect` (source-normalised) so
    /// zoom prescan can composite live strips onto the scaled overview without blanking (TC-01).
    fn crop_overview_backdrop(&self, rect: [f32; 4]) -> Option<egui::ColorImage> {
        let d = self.display_rect_of(rect);
        if let Some(ov) = self.overview_image.as_ref() {
            let [ow, oh] = ov.size;
            if ow == 0 || oh == 0 {
                return None;
            }
            let x0 = ((d.min.x * ow as f32).floor() as usize).min(ow - 1);
            let y0 = ((d.min.y * oh as f32).floor() as usize).min(oh - 1);
            let x1 = ((d.max.x * ow as f32).ceil() as usize).max(x0 + 1).min(ow);
            let y1 = ((d.max.y * oh as f32).ceil() as usize).max(y0 + 1).min(oh);
            let cw = x1 - x0;
            let ch = y1 - y0;
            let mut pixels = Vec::with_capacity(cw * ch);
            for y in y0..y1 {
                pixels.extend_from_slice(&ov.pixels[y * ow + x0..y * ow + x1]);
            }
            return Some(egui::ColorImage {
                size: [cw, ch],
                source_size: Vec2::new(cw as f32, ch as f32),
                pixels,
            });
        }
        // On the GPU fast path `overview_image` is not populated on CPU; read back only the
        // zoomed frame's patch directly from the live GPU overview texture (< 1 ms).
        if self.gpu_active
            && self.texture_area == [0.0, 0.0, 1.0, 1.0]
            && let (Some(gpu), Some((_, sz))) = (self.gpu.as_ref(), self.gpu_display_tex)
        {
            let ow = sz.x.round().max(1.0) as u32;
            let oh = sz.y.round().max(1.0) as u32;
            let x0 = ((d.min.x * ow as f32).floor() as u32).min(ow - 1);
            let y0 = ((d.min.y * oh as f32).floor() as u32).min(oh - 1);
            let x1 = ((d.max.x * ow as f32).ceil() as u32).max(x0 + 1).min(ow);
            let y1 = ((d.max.y * oh as f32).ceil() as u32).max(y0 + 1).min(oh);
            let (cw, ch, rgba) = gpu.readback_display_patch(x0, y0, x1 - x0, y1 - y0)?;
            return Some(egui::ColorImage::from_rgba_unmultiplied(
                [cw as usize, ch as usize],
                &rgba,
            ));
        }
        None
    }

    /// Zoom prescan resolution for normalised source `rect` (frames/prescan spec §2.4).
    fn zoom_prescan_dpi(&self, rect: [f32; 4]) -> u32 {
        let (aw, ah) = self.scan_area_inches();
        let rw = (rect[2] - rect[0]).abs().max(0.01) * aw;
        let rh = (rect[3] - rect[1]).abs().max(0.01) * ah;
        let (zw, zh) = if self.orientation.swaps() {
            (rh, rw)
        } else {
            (rw, rh)
        };
        let fit = (self.pane.x / zw).min(self.pane.y / zh);
        self.next_prescan_ppi(fit * self.pixels_per_point)
    }

    /// Zoom into an explicit source-normalised rectangle (frames/prescan spec §2.4, §3.6).
    pub(super) fn zoom_to_rect(&mut self, rect: [f32; 4]) {
        self.zoom_to_rect_opts(rect, None, false, false);
    }

    fn zoom_to_rect_opts(
        &mut self,
        rect: [f32; 4],
        override_dpi: Option<u32>,
        with_ir: bool,
        with_long: bool,
    ) {
        let x0 = rect[0].min(rect[2]).clamp(0.0, 1.0);
        let y0 = rect[1].min(rect[3]).clamp(0.0, 1.0);
        let x1 = rect[0].max(rect[2]).clamp(0.0, 1.0);
        let y1 = rect[1].max(rect[3]).clamp(0.0, 1.0);
        if x1 - x0 < 0.002 || y1 - y0 < 0.002 {
            return;
        }
        let rect = [x0, y0, x1, y1];
        self.zoom_rect = Some(rect);
        self.zoom_dirty = false;
        if let Some(f) = self.frames.get(self.active) {
            self.zoom_frame = Some((self.active, f.rect, f.angle));
        }
        let Some(src) = &self.source else { return };
        if src.from_scanner {
            let dpi = override_dpi.unwrap_or_else(|| self.zoom_prescan_dpi(rect));
            let output_ppi = self.output.effective_ppi();
            if (dpi > src.dpi || with_ir || with_long) && !self.busy {
                let holder = self.holder;
                let settings = Box::new(self.settings().clone());
                let film_db = self.film_db.clone();
                let slide_db = self.slide_db.clone();
                let orientation = self.orientation;
                let backdrop = self.crop_overview_backdrop(rect);
                self.start_task(
                    Task::ZoomPrescan {
                        holder,
                        dpi,
                        output_ppi,
                        rect,
                        settings,
                        film_db,
                        slide_db,
                        orientation,
                        with_ir,
                        with_long,
                        backdrop,
                    },
                    if with_ir {
                        "HQ preview (+ infrared)…"
                    } else if with_long {
                        "Zoom prescan (+ long exposure)…"
                    } else {
                        "Zoom prescanning…"
                    },
                );
            } else if !self.busy {
                // Screen-fit zoom DPI does not exceed the prescan DPI: crop from `src.full`
                // so the zoomed view uses full prescan resolution and enables detail tools.
                let mut zc = src.crop_zoom(rect);
                zc.scale = (src.dpi as f32 / output_ppi.max(1) as f32).clamp(0.01, 1.0);
                self.zoom_cache = Some(zc);
                self.dirty = true;
            }
        } else {
            // Loaded high-res file: crop directly from `full` so the zoomed view is crisp.
            self.zoom_cache = Some(src.crop_zoom(rect));
            self.dirty = true;
        }
    }

    /// Scan an infrared preview of the active frame so IR Dust Removal and Region Masks
    /// can be previewed live inside the tool. If a matching zoomed prescan is already
    /// cached on screen, runs an IR-only pass instead of repeating the RGB zoom scan.
    pub(super) fn scan_active_frame_ir_preview(&mut self) {
        let Some(src) = &self.source else {
            self.status = "Make a prescan first before scanning an infrared preview.".into();
            return;
        };
        if !self
            .scanner_caps()
            .infrared
            .contains(&crate::scanner::source(self.holder))
        {
            self.status = "Infrared is unavailable for this scan source.".into();
            return;
        }
        if src.from_scanner
            && !self.zoom_dirty
            && let Some(zc) = &self.zoom_cache
        {
            let holder = self.holder;
            let dpi = zc.dpi;
            let rect = zc.rect;
            let target_size = (zc.raw.width(), zc.raw.height());
            self.start_task(
                Task::ZoomIrOnly {
                    holder,
                    dpi,
                    rect,
                    target_size,
                },
                "Scanning infrared preview…",
            );
            return;
        }
        let rect = self.frames[self.active]
            .zoom_rect(src.full.width(), src.full.height())
            .unwrap_or(self.frames[self.active].rect);
        self.zoom_to_rect_opts(rect, None, true, false);
    }

    /// Scan a long-exposure preview of the active frame so Exposure Merge previews live. If
    /// a matching zoom prescan is cached, only the long pass is scanned; otherwise the zoom
    /// prescan runs with a long pass added.
    pub(super) fn scan_active_frame_me_preview(&mut self) {
        let Some(src) = &self.source else {
            self.status = "Make a prescan first before scanning an Exposure Merge preview.".into();
            return;
        };
        if !src.from_scanner {
            self.status = "An ME preview needs the scanner: this image was opened from a file \
                           (its \"-long\" file is used if present)."
                .into();
            return;
        }
        if !self.zoom_dirty
            && let Some(zc) = &self.zoom_cache
        {
            if zc.long.is_some() {
                // Already cached for this unchanged frame — no need to re-scan.
                self.dirty = true;
                self.status = "The Exposure Merge preview of this frame is already there.".into();
                return;
            }
            let holder = self.holder;
            let dpi = zc.dpi;
            let rect = zc.rect;
            let target_size = (zc.raw.width(), zc.raw.height());
            self.start_task(
                Task::ZoomLongOnly {
                    holder,
                    dpi,
                    rect,
                    target_size,
                },
                "Scanning Exposure Merge preview…",
            );
            return;
        }
        let rect = self.frames[self.active]
            .zoom_rect(src.full.width(), src.full.height())
            .unwrap_or(self.frames[self.active].rect);
        self.zoom_to_rect_opts(rect, None, false, true);
    }

    /// True when viewing a zoomed-out scanner overview, where detail tools (IR Dust,
    /// Software Dust, Sharpening, Grain Reduction, Exposure Merge) are skipped in the
    /// preview (frames/prescan spec §2.5).
    pub(super) fn is_scanner_overview(&self) -> bool {
        self.source.as_ref().is_some_and(|s| s.from_scanner) && self.zoom_cache.is_none()
    }

    /// True if a long-exposure pass is available for the Exposure Merge preview.
    pub(super) fn has_live_long(&self) -> bool {
        self.zoom_cache.as_ref().is_some_and(|z| z.long.is_some())
            || self.source.as_ref().is_some_and(|s| s.long.is_some())
    }

    /// True if an infrared plane is currently available for live previewing.
    pub(super) fn has_live_ir(&self) -> bool {
        self.zoom_cache.as_ref().is_some_and(|z| z.ir.is_some())
            || self.source.as_ref().is_some_and(|s| s.ir.is_some())
    }

    /// Compute auto-levels for the active frame and write them back into `shadow` and
    /// `highlight` so the Histogram triangles reflect Auto immediately and dragging
    /// continues smoothly from the auto levels.
    pub(super) fn sync_auto_levels_to_histogram(&mut self) {
        let Some(src) = &self.source else { return };
        let f = &self.frames[self.active];
        let (x, y, w, h) = f.pixels(src.ui_proxy.width(), src.ui_proxy.height());
        let crop = src.ui_proxy.crop(x, y, w, h);
        if let Some((sh, hi)) =
            build::compute_auto_levels(&crop, &f.settings, &self.film_db, &self.slide_db)
        {
            let s = &mut self.frames[self.active].settings;
            s.shadow = sh;
            s.highlight = hi;
            self.dirty = true;
        }
    }

    /// Zoom to the active frame with 3 % margin per side (frames/prescan spec §2.4).
    /// Refuses if the frame already covers the maximum scan area.
    /// Reuses the cached zoomed prescan if the frame's position and rotation have not changed.
    pub(super) fn zoom_to_active_frame(&mut self) {
        let Some(src) = &self.source else { return };
        let f = &self.frames[self.active];
        let (f_rect, f_angle) = (f.rect, f.angle);
        if !self.zoom_dirty
            && let Some((idx, rect, angle, _)) = &self.saved_zoom_cache
            && *idx == self.active
            && (0..4).all(|k| (rect[k] - f.rect[k]).abs() < 1e-5)
            && (angle - f.angle).abs() < 1e-4
            && let Some((_, _, _, zc)) = self.saved_zoom_cache.take()
        {
            self.zoom_rect = Some(zc.rect);
            self.zoom_cache = Some(zc);
            self.zoom_dirty = false;
            self.zoom_frame = Some((self.active, f_rect, f_angle));
            self.dirty = true;
            return;
        }
        match f.zoom_rect(src.full.width(), src.full.height()) {
            Some(r) => self.zoom_to_rect(r),
            None => {
                self.status = "Frame already covers the maximum scan area.".into();
            }
        }
    }

    /// Return to the overview (restoring the cached overview immediately without rescan,
    /// and keeping the zoom cache so zooming back in without editing skips a rescan).
    pub(super) fn zoom_out(&mut self) {
        self.zoom_rect = None;
        let had_cache = if let Some(zc) = self.zoom_cache.take() {
            if !self.zoom_dirty
                && let Some(f) = self.frames.get(self.active)
            {
                self.saved_zoom_cache = Some((self.active, f.rect, f.angle, zc));
            }
            true
        } else {
            false
        };
        self.zoom_dirty = false;
        if let Some(ov) = self.overview_texture.clone() {
            self.texture = Some(ov);
            self.texture_area = [0.0, 0.0, 1.0, 1.0];
        }
        if had_cache {
            self.dirty = true;
        }
    }

    /// Tool-strip Zoom button behaviour (UI spec §2.2):
    /// - At overview → zoom to active frame (+ zoom prescan / high-res crop).
    /// - Zoomed, and active frame changed since zooming → re-fit & re-prescan.
    /// - Zoomed, and frame unchanged → return to overview.
    pub(super) fn toggle_zoom(&mut self) {
        // switching views under a running prescan garbles the live image
        if self.busy {
            self.status = "Wait for the prescan to finish before zooming.".into();
            return;
        }
        if self.zoom_is_current() {
            self.zoom_out();
        } else {
            self.zoom_to_active_frame();
        }
    }

    /// True while the preview is zoomed on the active frame as it is now. False at the
    /// overview, or when the frame moved, was resized or turned since this zoom was made
    /// (by dragging, by the Scan Dimensions fields, or while the zoom prescan ran): Zoom In
    /// then zooms to it afresh.
    pub(super) fn zoom_is_current(&self) -> bool {
        let frame_changed = self.zoom_frame.is_some_and(|(i, r, a)| {
            let f = &self.frames[self.active];
            i != self.active
                || (0..4).any(|k| (r[k] - f.rect[k]).abs() > 1e-5)
                || (a - f.angle).abs() > 1e-4
        });
        self.zoom_rect.is_some() && !self.zoom_dirty && !frame_changed
    }

    /// Prescan resolution: what fills the preview pane, times the high-resolution factor
    /// of the display, snapped up to the next listed resolution (frames/prescan spec §2.1),
    /// and never below [`MIN_PRESCAN_DPI`] (our addition).
    fn prescan_dpi(&self) -> u32 {
        let (aw, ah) = self.scan_area_inches();
        let (aw, ah) = if self.orientation.swaps() {
            (ah, aw)
        } else {
            (aw, ah)
        };
        let fit = (self.pane.x / aw).min(self.pane.y / ah);
        self.next_prescan_ppi((fit * self.pixels_per_point).max(MIN_PRESCAN_DPI as f32))
    }

    fn handle_shortcuts(&mut self, ctx: &egui::Context) {
        // Esc also stops the Curves targeted adjustment (curves spec §2c)
        if self.curve_tat && ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            self.stop_curve_tat();
            self.status = "Targeted adjustment off.".into();
            return;
        }
        if ctx.input(|i| i.key_pressed(egui::Key::Escape))
            && (self.pipette != Pipette::None
                || self.mask_edit != MaskEdit::None
                || self.draw_frame_mode
                || self.frame_ctx_menu.is_some())
        {
            self.pipette = Pipette::None;
            self.mask_edit = MaskEdit::None;
            self.mask_drag_start = None;
            self.draw_frame_mode = false;
            self.frame_ctx_menu = None;
            self.status = "Tool mode cancelled.".into();
            return;
        }
        let mut hit = None;
        let text_focus = ctx.egui_wants_keyboard_input();
        // L locks / unlocks the Loupe where it is (ui spec §5a): the pointer cannot reach
        // the Loupe's lock button without moving the Loupe off the point.
        if !text_focus && self.loupe_on && ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::L))
        {
            self.toggle_loupe_lock();
        }
        ctx.input_mut(|i| {
            for (s, a, _) in SHORTCUTS {
                if text_focus && matches!(a, Action::Undo | Action::Redo) {
                    continue; // a focused text box keeps Ctrl+Z / Ctrl+Y for its own undo
                }
                if i.consume_shortcut(s) {
                    hit = Some(*a);
                    break;
                }
            }
        });
        if let Some(a) = hit {
            self.do_action(a, ctx);
        }
    }

    // ---------------------------------------------------------------- menus

    /// True while the active frame is saved as RAW (a RAW depth with a RAW-capable file
    /// type): no image processing runs, so tools that only adjust the image do nothing.
    pub(super) fn active_is_raw(&self) -> bool {
        let s = self.settings();
        s.depth.is_raw() && s.file_type.supports_raw()
    }

    /// Whether `t` can be used on the active frame. The Input Histogram is hidden and its
    /// toolbar button and menu entry are greyed out for RAW scans
    /// (ui spec §5d). IR Dust is unavailable when a file is opened without an infrared plane.
    /// What is loaded (ui spec §5g).
    pub(super) fn source_kind(&self) -> SourceKind {
        match &self.source {
            Some(s) if !s.from_scanner && s.full_bed.is_some() => SourceKind::FullBed,
            Some(s) if !s.from_scanner => SourceKind::File,
            _ => SourceKind::Scanner,
        }
    }

    /// Aspect As Shot keeps the frame's own aspect on a prescan and on a full-bed file,
    /// whose frames are cut from the bed; on an ordinary file it is the image's aspect
    /// (ui spec §5g).
    pub(super) fn as_shot_is_frame(&self) -> bool {
        self.source_kind() != SourceKind::File
    }

    /// The Scan / Batch Scan toolbar icons, or disk icons for Save / Batch Save on an
    /// opened file (ui spec §5g).
    pub(super) fn scan_icon(&self) -> Icon {
        if self.source_kind().is_file() {
            Icon::Save
        } else {
            Icon::Scan
        }
    }

    pub(super) fn batch_icon(&self) -> Icon {
        if self.source_kind().is_file() {
            Icon::BatchSave
        } else {
            Icon::BatchScan
        }
    }

    /// The Scan / Batch Scan labels, or Save / Batch Save on an opened file (ui spec §5g).
    pub(super) fn scan_label(&self) -> &'static str {
        if self.source_kind().is_file() {
            "Save"
        } else {
            "Scan"
        }
    }

    pub(super) fn batch_label(&self) -> &'static str {
        if self.source_kind().is_file() {
            "Batch Save"
        } else {
            "Batch Scan"
        }
    }

    /// Batch Scan / Batch Save is offered: not on an ordinary opened file (ui spec §5g).
    pub(super) fn batch_offered(&self) -> bool {
        self.source_kind() != SourceKind::File
    }

    pub(super) fn tool_available(&self, t: Tool) -> bool {
        // Exposure Merge needs a second scanner pass: hidden for an opened file (ui spec §5g)
        if t == Tool::MultiExposure && self.source_kind().is_file() {
            return false;
        }
        if matches!(t, Tool::Histogram | Tool::Curves) && self.active_is_raw() {
            return false;
        }
        if t == Tool::IrDust
            && let Some(src) = &self.source
            && !src.from_scanner
            && src.ir.is_none()
        {
            return false;
        }
        true
    }

    fn menu_item(&mut self, ui: &mut egui::Ui, label: &str, a: Action) {
        self.menu_item_tip(ui, label, a, "");
    }

    fn menu_item_tip(&mut self, ui: &mut egui::Ui, label: &str, a: Action, tip: &str) {
        let mut r = ui.add(egui::Button::new(label).shortcut_text(shortcut_text(a)));
        if !tip.is_empty() {
            r = r.on_hover_text(tip);
        }
        if r.clicked() {
            ui.close();
            self.do_action(a, ui.ctx());
        }
    }

    fn scanner_model(&self) -> &'static scanner_core::Model {
        self.selected_scanner
            .as_ref()
            .map(scanners::Device::model)
            .unwrap_or(&scanner_core::GT_X980)
    }

    fn scanner_caps(&self) -> &'static scanner_core::Capabilities {
        self.scanner_model()
            .capabilities
            .expect("only scan-ready devices can be selected")
    }

    fn next_prescan_ppi(&self, ppi: f32) -> u32 {
        self.scanner_caps().next_prescan(ppi).unwrap_or(300)
    }

    // Multi-scanner spec §2. Never change the target of a running scan.
    fn scanner_menu(&mut self, ui: &mut egui::Ui) {
        let refresh = ui.button("Refresh devices").clicked();
        if refresh || self.scanner_list.is_none() {
            match scanners::discover() {
                Ok(list) => {
                    self.scanner_list = Some(list);
                    self.scanner_error = None;
                }
                Err(e) => {
                    self.scanner_list = Some(Vec::new());
                    self.scanner_error = Some(e.to_string());
                }
            }
        }
        if let Some(err) = &self.scanner_error {
            ui.label(err);
        }
        ui.separator();
        let mut choice = None;
        if ui
            .add_enabled(
                !self.busy,
                egui::Button::new("Automatic (one supported scanner)")
                    .selected(self.selected_scanner.is_none()),
            )
            .clicked()
        {
            choice = Some(None);
        }
        let list = self.scanner_list.as_deref().unwrap_or_default();
        if list.is_empty() {
            ui.label("No scanner found. Check the cable and power.");
        }
        for (i, d) in list.iter().enumerate() {
            let selected = self
                .selected_scanner
                .as_ref()
                .is_some_and(|s| s.same_device(d));
            let model = d.model();
            let ready = model.capabilities.is_some();
            let label = format!(
                "{}. {}  ·  {}  ·  {}",
                i + 1,
                model.name,
                d.transport(),
                model.status()
            );
            if ui
                .add_enabled(
                    !self.busy && ready,
                    egui::Button::new(label).selected(selected),
                )
                .clicked()
            {
                choice = Some(Some(d.clone()));
            }
        }
        if let Some(current) = &self.selected_scanner
            && !list.iter().any(|d| d.same_device(current))
        {
            ui.label(format!("{} disconnected", current.model().name));
        }
        if let Some(next) = choice {
            let changed = match (&self.selected_scanner, &next) {
                (Some(a), Some(b)) => !a.same_device(b),
                (None, None) => false,
                _ => true,
            };
            if changed && self.source.as_ref().is_some_and(|s| s.from_scanner) {
                self.save_all_state();
                self.source = None;
                self.texture = None;
                self.overview_texture = None;
                self.overview_image = None;
                self.processed = None;
                self.zoom_rect = None;
                self.zoom_cache = None;
                self.saved_zoom_cache = None;
                self.gpu_active = false;
                self.gpu_post_dust = None;
            }
            self.selected_scanner = next;
            self.status = format!("Scanner selected: {}", self.scanner_model().name);
            ui.close();
        }
    }

    fn menu_bar(&mut self, ui: &mut egui::Ui) {
        egui::MenuBar::new().ui(ui, |ui| {
            ui.menu_button("Image", |ui| {
                ui.menu_button("Scanner", |ui| self.scanner_menu(ui));
                self.menu_item(ui, "Open…", Action::Open);
                let can_load_ir = self.source.as_ref().is_some_and(|s| !s.from_scanner);
                ui.add_enabled_ui(can_load_ir, |ui| {
                    self.menu_item(ui, "Load Infrared Channel…", Action::LoadIr);
                });
                ui.separator();
                self.menu_item(ui, "Prescan", Action::Prescan);
                // Save / Batch Save on an opened file (ui spec §5g)
                self.menu_item(ui, self.scan_label(), Action::Scan);
                if self.batch_offered() {
                    self.menu_item(ui, self.batch_label(), Action::BatchScan);
                }
                if ui.button("Clear Cached Prescan").clicked() {
                    crate::persist::clear_cached_prescan(self.holder);
                    if self.source.as_ref().is_some_and(|s| s.from_scanner) {
                        self.source = None;
                        self.texture = None;
                        self.overview_texture = None;
                        self.overview_image = None;
                        self.processed = None;
                        self.zoom_rect = None;
                        self.zoom_cache = None;
                        self.frames = vec![Frame::default_for_area()];
                        self.active = 0;
                    }
                    self.status = format!("Cleared the cached prescan ({}).", self.holder.label());
                    ui.close();
                }
                ui.separator();
                // the holder belongs to the scanner: hidden for an opened file (ui spec §5g)
                if !self.source_kind().is_file() {
                    ui.menu_button("Scan Source", |ui| self.holder_menu(ui));
                }
                ui.menu_button("Image Type", |ui| self.type_menu(ui));
                ui.menu_button("Color Depth", |ui| self.depth_menu(ui));
                let blocked = self.rot_flip_blocked().is_some();
                ui.add_enabled_ui(!blocked, |ui| {
                    ui.menu_button("Rot/Flip", |ui| self.rot_menu(ui));
                });
                ui.separator();
                self.menu_item(ui, "Quit", Action::Quit);
            });
            ui.menu_button("Edit", |ui| {
                // greyed out when there is nothing to undo / redo (ui-layout spec §3a)
                let can_undo = self.history.can_undo();
                let can_redo = self.history.can_redo();
                ui.add_enabled_ui(can_undo, |ui| self.menu_item(ui, "Undo", Action::Undo));
                ui.add_enabled_ui(can_redo, |ui| self.menu_item(ui, "Redo", Action::Redo));
                ui.separator();
                ui.menu_button("Auto Adjust", |ui| {
                    for a in [Action::Auto, Action::AutoCcr, Action::ResetAuto] {
                        self.menu_item(ui, shortcut_name(a), a);
                    }
                });
                ui.separator();
                let hist_ok = self.tool_available(Tool::Histogram);
                ui.add_enabled_ui(hist_ok, |ui| {
                    self.menu_item(ui, "Histogram", Action::OpenTool(Tool::Histogram));
                });
                self.menu_item(ui, "B&W Mix", Action::OpenTool(Tool::ColorToGray));
                ui.separator();
                if ui.button("Metadata (IPTC/XMP)…").clicked() {
                    self.show_metadata = true;
                    ui.close();
                }
                if ui.button("Negative Profile Editor…").clicked() {
                    self.open_neg_profile_editor();
                    ui.close();
                }
                if ui.button("Slide Profile Editor…").clicked() {
                    self.open_slide_profile_editor();
                    ui.close();
                }
                self.menu_item(ui, "Preferences", Action::Options);
            });
            ui.menu_button("View", |ui| {
                ui.menu_button("Zoom", |ui| {
                    ui.add_enabled_ui(self.source.is_some(), |ui| {
                        self.menu_item(ui, "Zoom In", Action::ZoomIn);
                    });
                    // Zoom Out is greyed at the overview (UI spec §2.2).
                    ui.add_enabled_ui(self.zoom_rect.is_some(), |ui| {
                        self.menu_item(ui, "Zoom Out", Action::ZoomOut);
                    });
                });
                ui.separator();
                if ui
                    .checkbox(&mut self.compare_split, "Before / After Split")
                    .clicked()
                {
                    ui.close();
                }
            });
            // frames are cut from a prescan or a full-bed file only (ui spec §5g)
            if self.source_kind() != SourceKind::File {
                ui.menu_button("Frame", |ui| self.frame_menu(ui));
            }
            ui.menu_button("Tools", |ui| {
                ui.menu_button("Filters", |ui| {
                    self.menu_item(ui, "Software Dust", Action::OpenTool(Tool::SoftDust));
                    self.menu_item(ui, "Spot Retouch (Clone)", Action::OpenTool(Tool::Clone));
                    self.menu_item(ui, "Grain Reduction", Action::OpenTool(Tool::Grain));
                    self.menu_item(ui, "Curves", Action::OpenTool(Tool::Curves));
                    self.menu_item(ui, "Sharpening", Action::OpenTool(Tool::Usm));
                });
                ui.menu_button("Scanner", |ui| {
                    self.menu_item(ui, "IR Dust Removal", Action::OpenTool(Tool::IrDust));
                    if !self.source_kind().is_file() {
                        self.menu_item(ui, "Exposure Merge", Action::OpenTool(Tool::MultiExposure));
                    }
                    ui.separator();
                    if ui.button("IT8 Calibration…").clicked() {
                        self.show_it8 = true;
                        ui.close();
                    }
                    if ui.button("Holder Focus Tuning…").clicked() {
                        self.open_focus_tune();
                        ui.close();
                    }
                });
            });
            ui.menu_button("Window", |ui| {
                self.menu_item(ui, "Expand Dock Windows", Action::ExpandDocks);
                self.menu_item(ui, "Collapse Dock Windows", Action::CollapseDocks);
            });
            ui.menu_button("Help", |ui| {
                self.menu_item(ui, "About ScannerCraft", Action::About);
                self.menu_item(ui, "Shortcuts", Action::Shortcuts);
                ui.separator();
                self.menu_item(ui, "Info", Action::Info);
            });
        });
    }

    /// The Frame menu (menu bar and the Frame button share it).
    pub(super) fn frame_menu(&mut self, ui: &mut egui::Ui) {
        self.menu_item_tip(
            ui,
            "New Frame",
            Action::NewFrame,
            "Puts a new frame in the middle of the scan area",
        );
        self.menu_item_tip(
            ui,
            "Draw Frame",
            Action::DrawFrame,
            "Lets you draw a new frame with the mouse",
        );
        ui.separator();
        ui.add_enabled_ui(self.zoom_rect.is_none(), |ui| {
            self.menu_item(ui, "Duplicate", Action::Duplicate);
        });
        ui.add_enabled_ui(self.zoom_rect.is_none(), |ui| {
            ui.menu_button("Find Frames", |ui| {
                self.menu_item(ui, "All frames", Action::FindFrames(None));
                ui.separator();
                self.menu_item(ui, "Mounted slides 35 mm", Action::FindSlides);
                ui.separator();
                for (label, mm) in FIND_FORMATS {
                    self.menu_item(ui, label, Action::FindFrames(Some(*mm)));
                }
                ui.separator();
                for (label, a, b) in FIND_SHEETS {
                    self.menu_item(ui, label, Action::FindSheet(*a, *b));
                }
                // frame sizes added under Scan Dimensions ▸ Format
                if !self.custom_formats.is_empty() {
                    ui.separator();
                    let labels: Vec<String> =
                        self.custom_formats.iter().map(|f| f.menu_label()).collect();
                    for (i, l) in labels.iter().enumerate() {
                        self.menu_item(ui, l, Action::FindCustom(i));
                    }
                }
            });
        });
        ui.add_enabled_ui(self.auto_fit_available(), |ui| {
            self.menu_item(ui, "Auto Fit", Action::AutoFitFrame);
        });
        self.menu_item(ui, "Select next frame", Action::NextFrame);
        self.menu_item(ui, "Select previous frame", Action::PrevFrame);
        ui.separator();
        self.menu_item(ui, "Delete Active", Action::DeleteActive);
        self.menu_item(ui, "Delete All", Action::DeleteAll);
        self.menu_item(ui, "Copy settings to all frames", Action::CopySettingsAll);
        self.menu_item(ui, "Reset Frame", Action::ResetFrame);
        self.menu_item(ui, "Maximize active frame", Action::MaximiseActive);
        self.menu_item(ui, "Flip orientation", Action::FlipOrientation);
        ui.separator();
        // a line inside: a tip on the entry itself would not show, the submenu opens first
        ui.menu_button("Presets", |ui| {
            ui.weak("The settings of one frame, to use on others");
            if ui.button("Save Preset…").clicked() {
                self.preset_name_buf.clear();
                self.show_save_preset = true;
                ui.close();
            }
            if !self.presets.is_empty() {
                ui.separator();
                let list = self.presets.clone();
                for name in list {
                    ui.horizontal(|ui| {
                        if ui.button(&name).clicked() {
                            match crate::persist::load_preset(&name) {
                                Ok(settings) => {
                                    self.frames[self.active].settings = settings;
                                    self.refresh_negative_levels();
                                    self.dirty = true;
                                    self.status = format!("Applied preset '{name}'.");
                                }
                                Err(e) => self.status = format!("Preset error: {e}"),
                            }
                            ui.close();
                        }
                        if ui
                            .add(panels::small_btn(self.touchscreen_mode, "×"))
                            .on_hover_text("Delete preset")
                            .clicked()
                        {
                            match crate::persist::delete_preset(&name) {
                                Ok(()) => {
                                    self.presets = crate::persist::list_presets();
                                    self.status = format!("Deleted preset '{name}'.");
                                }
                                Err(e) => self.status = format!("Delete preset error: {e}"),
                            }
                        }
                    });
                }
            }
        });
        ui.menu_button("Frame Sets", |ui| {
            ui.weak("All frames, with their positions and settings");
            if ui.button("Save Frame Set…").clicked() {
                self.frameset_name_buf.clear();
                self.show_save_frameset = true;
                ui.close();
            }
            if !self.framesets.is_empty() {
                ui.separator();
                let list = self.framesets.clone();
                for name in list {
                    ui.horizontal(|ui| {
                        if ui.button(&name).clicked() {
                            self.apply_frameset(&name);
                            ui.close();
                        }
                        if ui
                            .add(panels::small_btn(self.touchscreen_mode, "×"))
                            .on_hover_text("Delete frame set")
                            .clicked()
                        {
                            match crate::persist::delete_frameset(&name) {
                                Ok(()) => {
                                    self.framesets = crate::persist::list_framesets();
                                    self.status = format!("Deleted frame set '{name}'.");
                                }
                                Err(e) => self.status = format!("Delete frame set error: {e}"),
                            }
                        }
                    });
                }
            }
        });
    }

    fn holder_menu(&mut self, ui: &mut egui::Ui) {
        for h in [Holder::Reflective, Holder::Film, Holder::Glass] {
            if !self
                .scanner_caps()
                .sources
                .contains(&crate::scanner::source(h))
            {
                continue;
            }
            if ui
                .add(egui::Button::new(h.label()).selected(self.holder == h))
                .clicked()
            {
                if self.holder != h {
                    self.save_all_state();
                    self.holder = h;
                    if self.source.as_ref().is_none_or(|s| s.from_scanner) {
                        self.source = None;
                        self.texture = None;
                        self.overview_texture = None;
                        self.overview_image = None;
                        self.processed = None;
                        self.gpu_active = false;
                        self.gpu_post_dust = None;
                        self.zoom_rect = None;
                        self.zoom_cache = None;
                        self.saved_zoom_cache = None;
                        self.load_cached_prescan_for_holder();
                    }
                }
                ui.close();
            }
        }
    }

    fn type_menu(&mut self, ui: &mut egui::Ui) {
        for t in ImageType::ALL {
            let b = egui::Button::new(t.menu_label())
                .selected(self.settings().image_type == t)
                .shortcut_text(shortcut_text(Action::SetType(t)));
            if ui.add(b).clicked() {
                ui.close();
                self.do_action(Action::SetType(t), ui.ctx());
            }
        }
    }

    fn depth_menu(&mut self, ui: &mut egui::Ui) {
        let cur = self.settings().depth;
        // RAW depths stay on for a full-bed file (ui spec §5g)
        let loaded_file = self.source_kind() == SourceKind::File;
        for (i, d) in Depth::ALL.into_iter().enumerate() {
            if i == 4 {
                ui.separator();
            }
            let unavailable_ir = !self.source_kind().is_file()
                && d == Depth::Raw48Ir
                && !self
                    .scanner_caps()
                    .infrared
                    .contains(&crate::scanner::source(self.holder));
            let disabled =
                unavailable_ir || (loaded_file && matches!(d, Depth::Raw48 | Depth::Raw48Ir));
            let resp = ui
                .add_enabled(
                    !disabled,
                    egui::Button::new(d.menu_label()).selected(cur == d),
                )
                .on_disabled_hover_text(if unavailable_ir {
                    "Infrared is unavailable for this scan source"
                } else {
                    "Not applicable to an already-loaded file"
                });
            // beside the menu, so it does not cover the other options
            let mut tip = egui::Tooltip::for_enabled(&resp);
            tip.popup = tip
                .popup
                .align(egui::RectAlign::LEFT)
                .align_alternatives(&[egui::RectAlign::RIGHT]);
            tip.show(|ui| ui.label(d.tip()));
            if resp.clicked() {
                self.settings_mut().set_depth(d);
                self.dirty = true;
                ui.close();
            }
        }
    }

    fn rot_menu(&mut self, ui: &mut egui::Ui) {
        self.menu_item(ui, "Rotate counterclockwise", Action::RotCcw);
        self.menu_item(ui, "Rotate clockwise", Action::RotCw);
        self.menu_item(ui, "Flip horizontally", Action::FlipH);
        self.menu_item(ui, "Flip vertically", Action::FlipV);
    }

    // ---------------------------------------------------------------- toolbar

    fn icon_button(
        &self,
        ui: &mut egui::Ui,
        glyph: Icon,
        label: &str,
        width: f32,
    ) -> egui::Response {
        self.icon_button_active(ui, glyph, label, width, false)
    }

    fn icon_button_active(
        &self,
        ui: &mut egui::Ui,
        glyph: Icon,
        label: &str,
        width: f32,
        active: bool,
    ) -> egui::Response {
        self.icon_button_tip(ui, glyph, label, label, width, active)
    }

    /// An icon button whose tip says more than its label.
    fn icon_button_tip(
        &self,
        ui: &mut egui::Ui,
        glyph: Icon,
        label: &str,
        tip: &str,
        width: f32,
        active: bool,
    ) -> egui::Response {
        let base_icon = match self.icon_size {
            IconSize::Normal => 22.0,
            IconSize::Medium => 18.0,
            IconSize::Small => 14.0,
        };
        // Touchscreen Mode enlarges these through the UI zoom factor (ui spec §5e)
        let icon = base_icon;
        let show_text = self.text_visible;
        let font_sz: f32 = 11.0;
        let h = icon + if show_text { font_sz + 9.0 } else { 8.0 };
        let (rect, resp) = ui.allocate_exact_size(Vec2::new(width, h), Sense::click());
        let vis = ui.style().interact(&resp);
        if active {
            ui.painter().rect_filled(
                rect,
                CornerRadius::same(4),
                Color32::from_rgba_unmultiplied(59, 130, 246, 55),
            );
            ui.painter().rect_stroke(
                rect,
                CornerRadius::same(4),
                Stroke::new(1.0, Color32::from_rgb(59, 130, 246)),
                StrokeKind::Inside,
            );
        } else if resp.hovered() && ui.is_enabled() {
            ui.painter()
                .rect_filled(rect, CornerRadius::same(4), vis.weak_bg_fill);
        }
        // greyed out when the button is disabled (e.g. Histogram for RAW, ui spec §5d)
        let c = if ui.is_enabled() {
            vis.text_color()
        } else {
            ui.visuals()
                .widgets
                .noninteractive
                .text_color()
                .gamma_multiply(0.45)
        };
        let ir = Rect::from_center_size(
            Pos2::new(rect.center().x, rect.top() + 4.0 + icon / 2.0),
            Vec2::splat(icon),
        );
        icons::paint(ui.painter(), ir, glyph, c);
        if show_text {
            ui.painter().text(
                Pos2::new(rect.center().x, rect.bottom() - (font_sz * 0.72)),
                Align2::CENTER_CENTER,
                label,
                FontId::proportional(font_sz),
                c,
            );
        }
        resp.on_hover_text(tip)
    }

    fn toolbar(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.add_space(8.0);
            let items: [(Icon, &str, Action); 6] = [
                (Icon::Prescan, "Prescan", Action::Prescan),
                (Icon::Auto, "Auto Levels", Action::Auto),
                (
                    Icon::Histogram,
                    "Histogram",
                    Action::OpenTool(Tool::Histogram),
                ),
                // Curves sits right of the Histogram (user's placement, 2026-11-28)
                (Icon::Curves, "Curves", Action::OpenTool(Tool::Curves)),
                (self.scan_icon(), self.scan_label(), Action::Scan),
                (self.batch_icon(), self.batch_label(), Action::BatchScan),
            ];
            for (g, l, a) in items {
                // Save / Batch Save on an opened file; no Batch Save for an ordinary file
                // (ui spec §5g)
                if a == Action::BatchScan && !self.batch_offered() {
                    continue;
                }
                let (g, l) = if a == Action::Prescan && self.busy {
                    (Icon::Cancel, "Cancel")
                } else {
                    (g, l)
                };
                let available = match a {
                    Action::OpenTool(t) => self.tool_available(t),
                    _ => true,
                };
                let is_open_tool = match a {
                    Action::OpenTool(t) => available && self.settings().tools.contains(&t),
                    _ => false,
                };
                let tb_w = 78.0;
                let resp = ui
                    .add_enabled_ui(available, |ui| {
                        self.icon_button_active(ui, g, l, tb_w, is_open_tool)
                    })
                    .inner;
                let resp = if available {
                    resp
                } else {
                    resp.on_disabled_hover_text("Not available for RAW scans")
                };
                if resp.clicked() {
                    if let Action::OpenTool(t) = a
                        && is_open_tool
                    {
                        self.close_tool(t);
                    } else {
                        self.do_action(a, ui.ctx());
                    }
                }
            }
        });
    }

    /// A zoom prescan is running: switching the active frame would zoom elsewhere while the
    /// scanner still delivers the old area, so frame jumps wait.
    /// Why Rot/Flip is unavailable now, if it is.
    pub(super) fn rot_flip_blocked(&self) -> Option<&'static str> {
        if self.zoom_rect.is_some() {
            Some("Zoom out to rotate or flip the view.")
        } else if self.busy {
            Some("Wait for the scan to finish before rotating or flipping the view.")
        } else {
            None
        }
    }

    pub(super) fn zoom_prescan_running(&self) -> bool {
        self.busy && self.busy_zoom
    }

    /// Turn a tool off and take its panel out of the stack (its ✕ button, or its strip /
    /// toolbar button clicked while the panel is open).
    pub(super) fn close_tool(&mut self, t: Tool) {
        if self.active_tool == Some(t) {
            self.active_tool = None;
        }
        self.settings_mut().close(t);
        self.on_tool_deactivated_app(t);
        self.sync_gray_output();
    }

    /// B&W Mix needs grey output: switch every frame's depth to grey while it is on and
    /// back afterwards (`FrameSettings::sync_gray_output`).
    pub(super) fn sync_gray_output(&mut self) {
        let mut changed = false;
        for f in &mut self.frames {
            changed |= f.settings.sync_gray_output();
        }
        if changed {
            self.dirty = true;
        }
    }

    /// Clear any active canvas interaction mode tied to `t` when `t` is deactivated/closed.
    pub(super) fn on_tool_deactivated_app(&mut self, t: Tool) {
        if t == Tool::Curves {
            self.stop_curve_tat();
        }
        if self.pipette.owner_tool() == Some(t) {
            self.pipette = Pipette::None;
        }
        if self.mask_edit.owner_tool() == Some(t) {
            self.mask_edit = MaskEdit::None;
            self.mask_drag_start = None;
        }
    }

    fn tool_strip(&mut self, ui: &mut egui::Ui) {
        let sw = 56.0;
        ui.vertical_centered(|ui| {
            ui.add_space(4.0);
            // Info lives in the Scan Dimensions header (next to the frame-set button)
            // two buttons rather than one toggle (user feedback 2026-11-28): Zoom In fits
            // the active frame, Zoom Out returns to the overview (ui spec §2.2)
            let pct = format!("{:.0}%", self.zoom_percent(ui.ctx()));
            let can_in = self.source.is_some() && !self.zoom_is_current();
            let r = ui
                .add_enabled_ui(can_in, |ui| {
                    self.icon_button(ui, Icon::ZoomIn, "Zoom In", sw)
                })
                .inner
                .on_hover_text(format!("Zoom in on the active frame (Ctrl++). Now {pct}"))
                .on_disabled_hover_text(format!("Zoomed in on the active frame ({pct})"));
            if r.clicked() {
                self.do_action(Action::ZoomIn, ui.ctx());
            }
            let can_out = self.zoom_rect.is_some();
            let r = ui
                .add_enabled_ui(can_out, |ui| {
                    self.icon_button(ui, Icon::ZoomOut, "Zoom Out", sw)
                })
                .inner
                .on_hover_text(format!("Back to the whole scan area (Ctrl+-). Now {pct}"))
                .on_disabled_hover_text("Showing the whole scan area");
            if r.clicked() {
                self.do_action(Action::ZoomOut, ui.ctx());
            }
            // the view cannot be turned while a frame is zoomed or a scan runs (the image
            // is in the old orientation)
            let blocked = self.rot_flip_blocked();
            let r = ui
                .add_enabled_ui(blocked.is_none(), |ui| {
                    self.icon_button(ui, Icon::RotFlip, "Rot/Flip", sw)
                })
                .inner
                .on_disabled_hover_text(blocked.unwrap_or_default());
            egui::Popup::menu(&r).show(|ui| self.rot_menu(ui));
            if self.icon_button(ui, Icon::Compare, "Compare", sw).clicked() {
                self.compare_split = !self.compare_split;
            }
            let can_fit = self.auto_fit_available();
            let fit_resp = ui
                .add_enabled_ui(can_fit, |ui| {
                    self.icon_button(ui, Icon::AutoFit, "Auto Fit", sw)
                })
                .inner;
            let fit_resp = if can_fit {
                fit_resp.on_hover_text(
                    "Detect the four picture edges and optimum angle in the zoomed view",
                )
            } else {
                fit_resp.on_disabled_hover_text(
                    "Zoom in on a frame first to detect its edges and optimum angle",
                )
            };
            if fit_resp.clicked() {
                self.auto_fit_active_frame();
            }
            ui.separator();
            let tools = [
                (Icon::Sharpen, "Sharpen", Tool::Usm),
                (Icon::Dust, "IR Dust", Tool::IrDust),
                (Icon::SoftDust, "Dust (SW)", Tool::SoftDust),
                (Icon::Clone, "Retouch", Tool::Clone),
                (Icon::ColorToGray, "B&W Mix", Tool::ColorToGray),
                (Icon::Grain, "Grain", Tool::Grain),
                (Icon::MultiExposure, "Exp. Merge", Tool::MultiExposure),
            ];
            for (g, l, t) in tools {
                // Exposure Merge needs the scanner: hidden for an opened file (ui spec §5g)
                if t == Tool::MultiExposure && self.source_kind().is_file() {
                    continue;
                }
                // a tool already in the panel stack: clicking again turns it off and closes it
                let avail = self.tool_available(t);
                let open = avail && self.settings().tools.contains(&t);
                let tip = if t == Tool::IrDust && !avail {
                    "No infrared channel loaded (use Image ▸ Load Infrared Channel… to attach one)"
                } else {
                    ""
                };
                // the panel's name where the button has room for a short form only
                let name = if t.title().starts_with(l) {
                    l
                } else {
                    t.title()
                };
                let resp = ui
                    .add_enabled_ui(avail, |ui| self.icon_button_tip(ui, g, l, name, sw, open))
                    .inner;
                let resp = if !tip.is_empty() {
                    resp.on_disabled_hover_text(tip)
                } else {
                    resp
                };
                if resp.clicked() {
                    if open {
                        self.close_tool(t);
                    } else {
                        self.do_action(Action::OpenTool(t), ui.ctx());
                    }
                }
            }
            // bottom of the strip: the Touchscreen Mode button, the Loupe above it (ui spec
            // §5a, §5e); the empty area between also opens the context menu
            ui.with_layout(egui::Layout::bottom_up(egui::Align::Center), |ui| {
                ui.add_space(4.0);
                let touch = self.touchscreen_mode;
                if self
                    .icon_button_active(ui, Icon::Touchscreen, "Touch", sw, touch)
                    .on_hover_text("Touchscreen Mode: enlarge the whole interface for fingers")
                    .clicked()
                {
                    self.touchscreen_mode = !touch;
                    self.save_all_state();
                }
                let on = self.loupe_on;
                if self
                    .icon_button_active(ui, Icon::Loupe, "Loupe", sw, on)
                    .on_hover_text("Loupe: magnified view with color readings")
                    .clicked()
                {
                    self.loupe_on = !on;
                }
                let rest = ui.available_rect_before_wrap();
                let resp = ui.interact(rest, ui.scope_id().with("strip-empty"), Sense::click());
                resp.context_menu(|ui| self.strip_menu(ui));
            });
        });
    }

    fn strip_menu(&mut self, ui: &mut egui::Ui) {
        for (s, l) in [
            (IconSize::Normal, "Normal icon size"),
            (IconSize::Medium, "Medium icon size"),
            (IconSize::Small, "Small icon size"),
        ] {
            if ui
                .add(egui::Button::new(l).selected(self.icon_size == s))
                .clicked()
            {
                self.icon_size = s;
                ui.close();
            }
        }
        ui.separator();
        for (v, l) in [(true, "Text is visible"), (false, "Text is not visible")] {
            if ui
                .add(egui::Button::new(l).selected(self.text_visible == v))
                .clicked()
            {
                self.text_visible = v;
                ui.close();
            }
        }
    }

    fn zoom_percent(&self, ctx: &egui::Context) -> f32 {
        // screen pixels per output pixel (ui spec §2.2: relative to the output resolution)
        let Some(src) = &self.source else {
            return 100.0;
        };
        let side = if self.orientation.swaps() {
            src.full.height()
        } else {
            src.full.width()
        };
        let view = self.view_display_rect();
        let out_w = side as f32 * self.output.ppi as f32 / src.dpi as f32 * view.width();
        if out_w <= 0.0 {
            return 100.0;
        }
        100.0 * self.last_width * ctx.pixels_per_point() / out_w
    }
}

impl App {
    /// Debug screenshot (see `debug_shot`), of the preview or of an error.
    fn debug_screenshot(&mut self, ctx: &egui::Context) {
        /// The picture has been asked for. The app exits when it arrives.
        const ASKED: u32 = u32::MAX;
        let ready = self.preview_tex_id_size().is_some() || self.status.starts_with("Error");
        let Some((path, n)) = self.debug_shot.as_mut() else {
            return;
        };
        // Repaint until the end: the picture only arrives while frames are drawn.
        if !ready || self.busy || *n == ASKED {
            ctx.request_repaint();
            return;
        }
        if *n > 0 {
            *n -= 1;
            ctx.request_repaint();
            return;
        }
        let path = path.clone();
        *n = ASKED;
        ctx.send_viewport_cmd(egui::ViewportCommand::Screenshot(
            egui::ScreenshotCallback::new(move |img| {
                let [w, h] = img.size;
                let data: Vec<u16> = img
                    .pixels
                    .iter()
                    .flat_map(|c| [c.r(), c.g(), c.b()].map(|v| u16::from(v) * 257))
                    .collect();
                if let Some(im) = Image16::from_vec(w as u32, h as u32, 3, data) {
                    let _ = fileout::save_tiff(&path, &im, 96, fileout::OutputDepth::Bits8);
                }
                std::process::exit(0);
            }),
        ));
        ctx.request_repaint();
    }
}

impl App {
    /// Switch the active frame in overview mode without re-rendering the whole overview
    /// texture when the background tone mode is unchanged and the frame does not overlap
    /// any other frame.
    pub(super) fn select_active(&mut self, idx: usize) {
        if idx == self.active || idx >= self.frames.len() {
            return;
        }
        let prev = &self.frames[self.active];
        let next = &self.frames[idx];
        let prev_raw = prev.settings.depth.is_raw() && prev.settings.file_type.supports_raw();
        let next_raw = next.settings.depth.is_raw() && next.settings.file_type.supports_raw();
        let same_bg = prev_raw == next_raw && prev.settings.image_type == next.settings.image_type;
        let nr = next.rect;
        let (nx0, ny0, nx1, ny1) = (
            nr[0].min(nr[2]),
            nr[1].min(nr[3]),
            nr[0].max(nr[2]),
            nr[1].max(nr[3]),
        );
        let overlaps = self.frames.iter().enumerate().any(|(i, f)| {
            if i == idx {
                return false;
            }
            let r = f.rect;
            let (x0, y0, x1, y1) = (
                r[0].min(r[2]),
                r[1].min(r[3]),
                r[0].max(r[2]),
                r[1].max(r[3]),
            );
            nx0 < x1 && nx1 > x0 && ny0 < y1 && ny1 > y0
        });
        self.active = idx;
        self.cancel_interactive_modes();
        if self.zoom_rect.is_some() || !same_bg || overlaps {
            self.dirty = true;
        }
    }

    /// Replace the frames with those found on the preview (frames spec §3), widened by
    /// the outset and numbered in the chosen order as displayed (frames spec §3.6a).
    /// Each new frame takes the active frame's settings and gets its own negative levels.
    fn find_frames(&mut self, kind: FindKind) {
        use imgproc::frames::{
            FindOptions, Polarity, find_frames_typed, find_sheets, numbering_order, outset,
        };
        let Some(src) = &self.source else {
            self.status = "Nothing to search: open a raw scan or make a prescan first.".into();
            return;
        };
        // Run frame finding on the full raw prescan (typically 300 ppi) rather than the
        // triangle-downscaled overview proxy (`preview`, ≤1400 px), whose blur smears out
        // narrow 0.8–1.0 mm half-frame gaps.
        // A large opened file (a full-bed scan at 2400 ppi, say) is searched on a working
        // copy at the prescan's 300 ppi (ui spec §5g), which keeps those gaps.
        let use_full = src.from_scanner || src.full.width().max(src.full.height()) <= 4096;
        let work;
        let (p, dpi) = if use_full {
            (&src.full, src.dpi.max(1))
        } else {
            let f = (300.0 / src.dpi.max(1) as f32)
                .min(4096.0 / src.full.width().max(src.full.height()) as f32)
                .min(1.0);
            let ww = ((src.full.width() as f32 * f).round() as u32).max(1);
            let wh = ((src.full.height() as f32 * f).round() as u32).max(1);
            work = Arc::new(imgproc::geometry::scale(
                &src.full,
                ww,
                wh,
                imgproc::geometry::Kernel::Triangle,
            ));
            (&work, ((src.dpi as f32) * f).round().max(1.0) as u32)
        };
        let template = self.settings().clone();
        let polarity = match template.image_type {
            ImageType::Negative => Polarity::Negative,
            ImageType::Positive => Polarity::Positive,
        };
        let kind = match kind {
            FindKind::Strip(None, _) if self.holder == Holder::Glass => FindKind::Sheet(None),
            k => k,
        };
        let slides_found = |p: &imgproc::Image16| -> Vec<(imgproc::frames::FoundFrame, Polarity)> {
            imgproc::frames::find_slides(
                p,
                &FindOptions {
                    dpi,
                    polarity: Polarity::Positive,
                    ..Default::default()
                },
            )
            .into_iter()
            .map(|f| (f, Polarity::Positive))
            .collect()
        };
        let detected_holder = if self.holder == Holder::Film {
            imgproc::frames::identify_holder(p, dpi)
        } else {
            None
        };
        let typed = match kind {
            // each strip is searched as negative or slide film by its own look (frames
            // spec §3a step 3a), so a holder with both kinds gets the right search per strip
            FindKind::Strip(nominal_mm, across_mm) => {
                // If the optical holder-ID holes identify the 35 mm mounted slide holder,
                // go straight to the mounted-slide finder (works even with 1–2 slides).
                if nominal_mm.is_none()
                    && detected_holder
                        .as_ref()
                        .is_some_and(|h| h.kind == imgproc::frames::HolderKind::Slide35mm)
                {
                    slides_found(p)
                } else {
                    let strips = find_frames_typed(
                        p,
                        &FindOptions {
                            dpi,
                            polarity,
                            nominal_mm,
                            across_mm,
                            aspect_tolerance: self.find_prefs.aspect_tolerance * 0.01,
                        },
                    );
                    // "All frames" on a slide holder: the mounted-slide finder (frames §3c)
                    if nominal_mm.is_none() {
                        let slides = slides_found(p);
                        let s: Vec<_> = slides.iter().map(|(f, _)| *f).collect();
                        let t: Vec<_> = strips.iter().map(|(f, _)| *f).collect();
                        if imgproc::frames::prefer_slides(&s, &t, dpi) {
                            slides
                        } else {
                            strips
                        }
                    } else {
                        strips
                    }
                }
            }
            FindKind::Slides => slides_found(p),
            FindKind::Sheet(size) => find_sheets(
                p,
                &FindOptions {
                    dpi,
                    polarity,
                    ..Default::default()
                },
                size,
            )
            .into_iter()
            .map(|f| (f, polarity))
            .collect(),
        };
        let (mut found, polarities): (Vec<_>, Vec<_>) = typed.into_iter().unzip();
        if found.is_empty() {
            self.status = "No frames found; draw them by hand or pick a film format.".into();
            return;
        }
        let inset_adjusted = outset(&mut found, -self.find_prefs.inset, p.width(), p.height());

        // number in reading order on screen
        let (w, h) = (p.width() as f32, p.height() as f32);
        let o = self.orientation;
        let (dw, dh) = if o.swaps() { (h, w) } else { (w, h) };
        let centres: Vec<(f32, f32)> = found
            .iter()
            .map(|f| {
                let (u, v) = o.to_display(
                    (f.x as f32 + f.w as f32 / 2.0) / w,
                    (f.y as f32 + f.h as f32 / 2.0) / h,
                );
                (u * dw, v * dh)
            })
            .collect();
        let first = if o.swaps() {
            (found[0].h as f32, found[0].w as f32)
        } else {
            (found[0].w as f32, found[0].h as f32)
        };
        let order = numbering_order(&centres, first, self.find_prefs.sort);
        let name_start = self.frame_naming.start_at;
        let name_max = name_start.saturating_add(order.len().saturating_sub(1) as u32);
        self.frames = order
            .iter()
            .enumerate()
            .map(|(idx, &i)| {
                let f = found[i];
                // a strip found as the other polarity gets the matching image type; a
                // matching one keeps the template's
                let image_type = match (polarities[i], template.image_type) {
                    (p, t) if p == polarity => t,
                    (Polarity::Negative, _) => ImageType::Negative,
                    (Polarity::Positive, _) => ImageType::Positive,
                };
                Frame {
                    rect: [
                        f.x as f32 / w,
                        f.y as f32 / h,
                        (f.x + f.w) as f32 / w,
                        (f.y + f.h) as f32 / h,
                    ],
                    angle: 0.0,
                    name: self
                        .frame_naming
                        .format_name(name_start.saturating_add(idx as u32), name_max),
                    queued: true,
                    settings: FrameSettings {
                        neg_levels: None,
                        // each found frame searches its own film base (negative §5.4b)
                        neg_base: crate::state::FilmBase::default(),
                        image_type,
                        ..template.clone()
                    },
                }
            })
            .collect();
        for i in 0..self.frames.len() {
            self.active = i;
            self.refresh_negative_levels();
        }
        self.active = 0;
        self.status = format!(
            "Found {} frames (numbered {}).{}",
            self.frames.len(),
            self.find_prefs.sort.label(),
            if inset_adjusted {
                " The inset was too large for a frame, so it was skipped for that frame."
            } else {
                ""
            }
        );
        self.dirty = true;
    }

    /// True when a zoomed-in prescan or file crop is ready for Auto Fit (`frames spec §3e`).
    pub(super) fn auto_fit_available(&self) -> bool {
        !self.busy && self.zoom_rect.is_some() && self.zoom_cache.is_some()
    }

    /// Detect the four picture boundaries and optimum tilt angle in the current zoomed view
    /// and apply them to the active frame (`research/frame-finding.md` §3e).
    pub(super) fn auto_fit_active_frame(&mut self) {
        if !self.auto_fit_available() {
            self.status = "Zoom in on a frame first to use Auto Fit.".into();
            return;
        }
        let Some(zc) = self.zoom_cache.as_ref() else {
            return;
        };
        let polarity = match self.frames[self.active].settings.image_type {
            ImageType::Negative => imgproc::frames::Polarity::Negative,
            ImageType::Positive => imgproc::frames::Polarity::Positive,
        };
        let opts = imgproc::frames::ZoomFitOptions {
            polarity,
            inset_pct: self.find_prefs.zoom_fit_inset,
            ..Default::default()
        };
        let fit = imgproc::frames::fit_zoomed_frame(&zc.raw, &opts);
        // Debug aid: with SCANNERCRAFT_AUTOFIT_DUMP=<dir>, save the zoomed image and result.
        if let Some(dir) = std::env::var_os("SCANNERCRAFT_AUTOFIT_DUMP") {
            let dir = std::path::PathBuf::from(dir);
            let _ = std::fs::create_dir_all(&dir);
            let stamp = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_millis())
                .unwrap_or(0);
            let base = dir.join(format!("autofit_{stamp}"));
            let _ = fileout::save_tiff16(&base.with_extension("tif"), &zc.raw, 96);
            let _ = std::fs::write(
                base.with_extension("txt"),
                format!(
                    "polarity={polarity:?}\ninset={}\nzoom_rect={:?}\nframe_rect={:?}\nfit={fit:?}\n",
                    opts.inset_pct, zc.rect, self.frames[self.active].rect
                ),
            );
        }
        let Some(fit) = fit else {
            self.status = "Auto Fit: could not detect frame edges in the zoomed view.".into();
            return;
        };

        // Map fitted pixel coordinates in `zc.raw` back into normalised full-source coordinates.
        let [zx0, zy0, zx1, zy1] = zc.rect;
        let zw = (zx1 - zx0).max(1e-6);
        let zh = (zy1 - zy0).max(1e-6);
        let rw = zc.raw.width().max(1) as f32;
        let rh = zc.raw.height().max(1) as f32;

        // Respect an active per-frame Aspect lock by inscribing the largest centered rectangle
        // of the locked aspect ratio inside the detected picture area (frames spec §3e).
        let lock = self.frames[self.active].settings.aspect_lock;
        let locked_scanner_ratio = {
            let (in_w_in, in_h_in) = self.active_frame_inches();
            let cur_aspect = (in_w_in / in_h_in.max(1e-6)).max(1e-3);
            let bed = self.source_inches();
            let swaps = self.orientation.swaps();
            let (disp_bed_w, disp_bed_h) = if swaps { (bed.1, bed.0) } else { bed };
            let src_aspect = if self.as_shot_is_frame() {
                cur_aspect
            } else {
                (disp_bed_w / disp_bed_h.max(1e-6)).max(1e-3)
            };
            let frame_portrait = if (in_w_in - in_h_in).abs() < 1e-4 {
                self.dim_portrait
            } else {
                in_h_in > in_w_in
            };
            lock.ratio(src_aspect, frame_portrait)
                .map(|disp_r| if swaps { 1.0 / disp_r } else { disp_r })
        };
        let (fit_w, fit_h) = match locked_scanner_ratio {
            Some(r) => inscribe_aspect(fit.w, fit.h, r),
            None => (fit.w, fit.h),
        };

        let ncx = zx0 + (fit.cx / rw) * zw;
        let ncy = zy0 + (fit.cy / rh) * zh;
        let nw = (fit_w / rw) * zw;
        let nh = (fit_h / rh) * zh;

        let x0 = (ncx - 0.5 * nw).clamp(zx0, zx1);
        let y0 = (ncy - 0.5 * nh).clamp(zy0, zy1);
        let x1 = (ncx + 0.5 * nw).clamp(zx0, zx1);
        let y1 = (ncy + 0.5 * nh).clamp(zy0, zy1);
        if x1 - x0 < 1e-4 || y1 - y0 < 1e-4 {
            self.status = "Auto Fit: detected frame was too small.".into();
            return;
        }

        let f = &mut self.frames[self.active];
        f.rect = [x0, y0, x1, y1];
        f.angle = fit.angle_deg;
        self.refresh_negative_levels();
        self.dirty = true;
        let aspect_note = if locked_scanner_ratio.is_some() {
            format!(", aspect {}", lock.label())
        } else {
            String::new()
        };
        self.status = format!(
            "Auto Fit: {} edge{} found, angle {:+.2}° (inset {:.1}%{aspect_note}).",
            fit.edges_found,
            if fit.edges_found == 1 { "" } else { "s" },
            fit.angle_deg,
            self.find_prefs.zoom_fit_inset,
        );
    }

    /// Options window: Find Frames preferences (frame sorting, outset, custom size).
    pub(super) fn options_window(&mut self, ctx: &egui::Context) {
        let mut open = self.show_options;
        egui::Window::new("Preferences")
            .open(&mut open)
            .resizable(false)
            .collapsible(false)
            .show(ctx, |ui| {
                ui.set_width(OPTIONS_W);
                // one page at a time, picked from the tab row (ui-layout spec, "Options")
                ui.horizontal(|ui| {
                    for (i, name) in OptionsTab::ALL.iter().enumerate() {
                        let on = self.options_tab == i;
                        let r = ui.add(egui::Button::selectable(
                            on,
                            egui::RichText::new(name.title()).strong(),
                        ));
                        if r.clicked() {
                            self.options_tab = i;
                        }
                    }
                });
                ui.separator();
                let tab = OptionsTab::ALL[self.options_tab.min(OptionsTab::ALL.len() - 1)];
                ui.weak(tab.blurb());
                ui.add_space(6.0);
                let mut prefs_changed = false;
                egui::Grid::new(("opt_page", self.options_tab))
                    .num_columns(2)
                    .min_col_width(OPTIONS_LABEL_W)
                    .spacing([14.0, 10.0])
                    .show(ui, |ui| match tab {
                        OptionsTab::Automatic => self.options_automatic(ui),
                        OptionsTab::FrameNaming => prefs_changed |= self.naming_fields(ui),
                        OptionsTab::Interface => prefs_changed |= self.options_interface(ui),
                        OptionsTab::FileInput => prefs_changed |= self.options_input(ui),
                        OptionsTab::FileOutput => prefs_changed |= self.options_output(ui),
                    });
                if prefs_changed {
                    self.save_all_state();
                }
            });
        self.show_options = open;
    }

    /// Options ▸ Automatic: Find Frames and Auto Fit. Saved with the other preferences
    /// on close (they live in `find_prefs`).
    fn options_automatic(&mut self, ui: &mut egui::Ui) {
        use imgproc::frames::SortOrder;
        ui.label("Frame Sorting");
        ui.vertical(|ui| {
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = Vec2::new(4.0, 4.0);
                for o in SortOrder::ALL {
                    let r = sort_order_button(ui, o, self.find_prefs.sort == o)
                        .on_hover_text(format!("{} ({})", sort_hint(o), o.label()));
                    if r.clicked() {
                        self.find_prefs.sort = o;
                    }
                }
            });
            ui.weak(sort_hint(self.find_prefs.sort));
        });
        ui.end_row();
        ui.label("Find Frames: Inset");
        percent_row(
            ui,
            "opt_inset",
            &mut self.find_prefs.inset,
            "Trims each found frame to keep the film border out of the scan. \
             A negative value grows the frame instead.",
        );
        ui.end_row();
        ui.label("Auto Fit: Inset");
        percent_row(
            ui,
            "opt_zoom_fit_inset",
            &mut self.find_prefs.zoom_fit_inset,
            "Trims each side after Auto Fit finds the picture edges. \
             A negative value leaves some border around the picture.",
        );
        ui.end_row();
        ui.label("Format tolerance");
        ui.horizontal(|ui| {
            typed_f32(
                ui,
                "opt_aspect_tol",
                &mut self.find_prefs.aspect_tolerance,
                0.0..=50.0,
                1,
                52.0,
            );
            ui.label("%");
        })
        .response
        .on_hover_text(
            "A found frame that is narrower or wider across the strip than its film format \
             by less than this is corrected to the format's size.",
        );
        ui.end_row();
    }

    /// The Frame Naming fields (Options ▸ Frame Naming, and the Job Manager popup), as
    /// grid rows. Returns true when a preference changed.
    pub(super) fn naming_fields(&mut self, ui: &mut egui::Ui) -> bool {
        let mut changed = false;
        ui.label("Prefix");
        changed |= ui
            .add(
                egui::TextEdit::singleline(&mut self.frame_naming.prefix)
                    .desired_width(180.0)
                    .hint_text("optional"),
            )
            .changed();
        ui.end_row();
        ui.label("Separator");
        ui.horizontal(|ui| {
            for sep in crate::state::NameSeparator::ALL {
                if ui
                    .selectable_label(self.frame_naming.separator == sep, sep.label())
                    .clicked()
                {
                    self.frame_naming.separator = sep;
                    changed = true;
                }
            }
        });
        ui.end_row();
        ui.label("Number padding");
        egui::ComboBox::from_id_salt("opt_name_padding")
            .selected_text(self.frame_naming.padding.label())
            .width(180.0)
            .show_ui(ui, |ui| {
                for p in crate::state::NumberPadding::ALL {
                    changed |= ui
                        .selectable_value(&mut self.frame_naming.padding, p, p.label())
                        .changed();
                }
            });
        ui.end_row();
        ui.label("Start at");
        changed |= typed_u32(
            ui,
            "opt_name_start",
            &mut self.frame_naming.start_at,
            0..=9999,
            56.0,
        );
        ui.end_row();
        ui.label("Suffix");
        changed |= ui
            .add(
                egui::TextEdit::singleline(&mut self.frame_naming.suffix)
                    .desired_width(180.0)
                    .hint_text("optional"),
            )
            .changed();
        ui.end_row();
        ui.label("Preview");
        let start = self.frame_naming.start_at;
        let count = self.frames.len().max(12) as u32;
        let max_n = start.saturating_add(count.saturating_sub(1));
        let ex1 = self.frame_naming.format_name(start, max_n);
        let ex2 = self
            .frame_naming
            .format_name(start.saturating_add(1), max_n);
        ui.label(egui::RichText::new(format!("{ex1}, {ex2}, …")).monospace());
        ui.end_row();
        ui.label("");
        if ui
            .add_enabled(
                !self.frames.is_empty(),
                egui::Button::new("Rename Current Frames"),
            )
            .on_hover_text("Give every frame in the Job Manager a name from this pattern")
            .clicked()
        {
            self.rename_frames_from_pattern();
            changed = true;
        }
        ui.end_row();
        changed
    }

    /// Name every frame from the Frame Naming pattern, in Job Manager order.
    pub(super) fn rename_frames_from_pattern(&mut self) {
        let start = self.frame_naming.start_at;
        let max_cur = start.saturating_add(self.frames.len().saturating_sub(1) as u32);
        for (idx, f) in self.frames.iter_mut().enumerate() {
            f.name = self
                .frame_naming
                .format_name(start.saturating_add(idx as u32), max_cur);
        }
        self.status = format!("Renamed {} frame(s).", self.frames.len());
    }

    /// Options ▸ Interface. Returns true when a preference changed.
    fn options_interface(&mut self, ui: &mut egui::Ui) -> bool {
        let mut changed = false;
        ui.label("Loupe zoom");
        ui.horizontal(|ui| {
            let range = crate::persist::LOUPE_ZOOM_RANGE;
            let mut z = self.loupe_zoom;
            ui.spacing_mut().slider_width = 140.0;
            let a = ui
                .add(egui::Slider::new(&mut z, range.clone()).show_value(false))
                .changed();
            let b = typed_f32(ui, "opt_loupe_zoom", &mut z, range, 1, 40.0);
            ui.label("×");
            if a || b {
                self.loupe_zoom = z;
                changed = true;
            }
        })
        .response
        .on_hover_text("Magnification of the Loupe's Magnify view");
        ui.end_row();
        ui.label("Touchscreen Mode");
        changed |= ui
            .checkbox(
                &mut self.touchscreen_mode,
                "Larger buttons and text for touch screens",
            )
            .changed();
        ui.end_row();
        ui.label("Frame numbers");
        egui::ComboBox::from_id_salt("opt_frame_corners")
            .selected_text(self.frame_number_corners.label())
            .width(200.0)
            .show_ui(ui, |ui| {
                for c in crate::state::FrameNumberCorners::ALL {
                    changed |= ui
                        .selectable_value(&mut self.frame_number_corners, c, c.label())
                        .changed();
                }
            });
        ui.end_row();
        ui.label("Dust removal");
        changed |= ui
            .checkbox(
                &mut self.dust_marks_to_correct_on_save,
                "Switch from Mark to Correct when scanning or saving",
            )
            .changed();
        ui.end_row();
        changed
    }

    /// Options ▸ File Input. Returns true when a preference changed.
    fn options_input(&mut self, ui: &mut egui::Ui) -> bool {
        let mut changed = false;
        ui.label("Camera RAW white balance");
        egui::ComboBox::from_id_salt("opt_raw_wb")
            .selected_text(self.raw_white_balance.label())
            .width(200.0)
            .show_ui(ui, |ui| {
                for m in crate::state::RawWhiteBalance::ALL {
                    changed |= ui
                        .selectable_value(&mut self.raw_white_balance, m, m.label())
                        .changed();
                }
            })
            .response
            .on_hover_text(
                "How camera RAW files are developed when opened. As Shot uses \
                 the white balance the camera recorded; None keeps the sensor's \
                 own channel levels, useful for film negatives you balance \
                 later. Takes effect for files opened after the change.",
            );
        ui.end_row();
        changed
    }

    /// Options ▸ File Output: compression of the written files. Returns true when a
    /// preference changed.
    fn options_output(&mut self, ui: &mut egui::Ui) -> bool {
        let mut changed = false;
        ui.label("TIFF compression");
        egui::ComboBox::from_id_salt("opt_tiff_comp")
            .selected_text(self.output.tiff_compression.label())
            .width(200.0)
            .show_ui(ui, |ui| {
                for c in crate::state::TiffCompPref::ALL {
                    changed |= ui
                        .selectable_value(&mut self.output.tiff_compression, c, c.label())
                        .changed();
                }
            });
        ui.end_row();
        ui.label("DNG compression");
        egui::ComboBox::from_id_salt("opt_dng_comp")
            .selected_text(self.output.dng_compression.label())
            .width(200.0)
            .show_ui(ui, |ui| {
                for c in crate::state::DngCompPref::ALL {
                    changed |= ui
                        .selectable_value(&mut self.output.dng_compression, c, c.label())
                        .changed();
                }
            });
        ui.end_row();
        // JPEG 2000 (file output spec §5a): lossless, or lossy by quality, ratio or target
        // size, with the ranges given there
        ui.label("JPEG 2000");
        changed |= ui
            .checkbox(&mut self.output.jp2.lossless, "Lossless")
            .changed();
        ui.end_row();
        if !self.output.jp2.lossless {
            use fileout::jp2::{QUALITY_RANGE, RATIO_RANGE, SIZE_KB_RANGE};
            ui.label("JPEG 2000 lossy");
            ui.horizontal(|ui| {
                egui::ComboBox::from_id_salt("opt_jp2_lossy")
                    .selected_text(self.output.jp2.lossy.label())
                    .width(120.0)
                    .show_ui(ui, |ui| {
                        for m in crate::state::Jp2Lossy::ALL {
                            changed |= ui
                                .selectable_value(&mut self.output.jp2.lossy, m, m.label())
                                .changed();
                        }
                    });
                let j = &mut self.output.jp2;
                changed |= match j.lossy {
                    crate::state::Jp2Lossy::Quality => {
                        let mut q = u32::from(j.quality);
                        let c = typed_u32(
                            ui,
                            "opt_jp2_q",
                            &mut q,
                            u32::from(QUALITY_RANGE.0)..=u32::from(QUALITY_RANGE.1),
                            44.0,
                        );
                        j.quality = q as u8;
                        c
                    }
                    crate::state::Jp2Lossy::Ratio => {
                        ui.label("1 :");
                        typed_u32(
                            ui,
                            "opt_jp2_r",
                            &mut j.ratio,
                            RATIO_RANGE.0..=RATIO_RANGE.1,
                            50.0,
                        )
                    }
                    crate::state::Jp2Lossy::Size => {
                        let c = typed_u32(
                            ui,
                            "opt_jp2_kb",
                            &mut j.size_kb,
                            SIZE_KB_RANGE.0..=SIZE_KB_RANGE.1,
                            64.0,
                        );
                        ui.label("KB");
                        c
                    }
                };
            });
            ui.end_row();
        }
        changed
    }

    pub(super) fn to_prefs(&self) -> crate::persist::Prefs {
        crate::persist::Prefs {
            holder: self.holder,
            orientation: self.orientation,
            output: self.output.clone(),
            dim_unit: self.dim_unit,
            dim_ppcm: self.ppi_unit_ppcm,
            find_sort: self.find_prefs.sort as u8,
            find_inset: self.find_prefs.inset,
            custom_formats: self.custom_formats.clone(),
            curve_presets: self.curve_presets.clone(),
            find_aspect_tolerance: self.find_prefs.aspect_tolerance,
            zoom_fit_inset: self.find_prefs.zoom_fit_inset,
            densito_unit: self.densito_unit,
            densito_radius: self.densito_radius,
            touchscreen_mode: self.touchscreen_mode,
            loupe_on: self.loupe_on,
            loupe_magnify: self
                .loupe_before_tools
                .map_or(self.loupe_magnify, |(_, m)| m),
            loupe_zoom: self.loupe_zoom,
            dust_marks_to_correct_on_save: self.dust_marks_to_correct_on_save,
            frame_number_corners: self.frame_number_corners,
            frame_naming: self.frame_naming.clone(),
            raw_white_balance: self.raw_white_balance,
            use_embedded_profile: self.use_embedded_profile,
            ..Default::default()
        }
    }

    pub(super) fn save_all_state(&self) {
        if let Err(e) = crate::persist::save_prefs(&self.to_prefs()) {
            log::warn!("saving prefs: {e}");
        }
        if let Some(src) = &self.source
            && self.selected_scanner.is_none()
            && src.from_scanner
        {
            let meta = crate::persist::CachedPrescanMeta {
                dpi: src.dpi,
                holder: self.holder,
                orientation: self.orientation,
                frames: self.frames.clone(),
                active: self.active,
            };
            if let Err(e) = crate::persist::save_cached_meta(self.holder, &meta) {
                log::warn!("updating cached prescan meta: {e}");
            }
        }
    }

    pub(super) fn save_cached_prescan(&self) {
        if self.selected_scanner.is_some() {
            return;
        }
        let Some(src) = &self.source else {
            return;
        };
        if !src.from_scanner {
            return;
        }
        let meta = crate::persist::CachedPrescanMeta {
            dpi: src.dpi,
            holder: self.holder,
            orientation: self.orientation,
            frames: self.frames.clone(),
            active: self.active,
        };
        if let Err(e) = crate::persist::save_cached_prescan(self.holder, &src.full, &meta) {
            log::warn!("saving cached prescan: {e}");
        }
    }

    pub(super) fn load_cached_prescan_for_holder(&mut self) {
        if self.selected_scanner.is_some() {
            return;
        }
        if let Some((src, meta)) = crate::persist::load_cached_prescan(self.holder) {
            self.orientation = meta.orientation;
            self.frames = if meta.frames.is_empty() {
                vec![Frame::default_for_area()]
            } else {
                meta.frames
            };
            self.active = meta.active.min(self.frames.len() - 1);
            self.source = Some(src);
            self.input_hist_cache = None;
            self.auto_grad_cache.clear();
            self.densito_before_cache = None;
            self.texture_area = [0.0, 0.0, 1.0, 1.0];
            self.refresh_all_negative_levels();
            self.dirty = true;
            self.status = format!(
                "Restored the cached prescan ({}, {} frame{}).",
                self.holder.label(),
                self.frames.len(),
                if self.frames.len() == 1 { "" } else { "s" }
            );
        }
    }

    /// Average raw RGB in `src.preview` over `(2r+1)²` around display-normalised `d`.
    pub(super) fn sample_raw_at(&self, d: Pos2) -> Option<([u16; 3], (f32, f32))> {
        let src = self.source.as_ref()?;
        if !(0.0..1.0).contains(&d.x) || !(0.0..1.0).contains(&d.y) {
            return None;
        }
        let (u, v) = self.orientation.to_source(d.x, d.y);
        let r = self.densito_radius as i64;
        let img = &src.preview;
        let (w, h) = (i64::from(img.width()), i64::from(img.height()));
        let cx = ((u * w as f32) as i64).clamp(0, w - 1);
        let cy = ((v * h as f32) as i64).clamp(0, h - 1);
        let ch = img.channels() as usize;
        let (mut sum, mut n) = ([0u64; 3], 0u64);
        for y in (cy - r).max(0)..=(cy + r).min(h - 1) {
            let row = img.row(y as u32);
            for x in (cx - r).max(0)..=(cx + r).min(w - 1) {
                let p = &row[x as usize * ch..x as usize * ch + ch];
                for (c, s) in sum.iter_mut().enumerate() {
                    *s += u64::from(p[c.min(ch - 1)]);
                }
                n += 1;
            }
        }
        Some((sum.map(|s| (s / n.max(1)) as u16), (u, v)))
    }

    /// Apply the active pipette at display-normalised preview position `d`.
    pub(super) fn apply_pipette(&mut self, d: Pos2, keep_active: bool) {
        let mode = self.pipette;
        if mode == Pipette::None {
            return;
        }
        let Some((raw, (u, v))) = self.sample_raw_at(d) else {
            return;
        };
        match mode {
            Pipette::None => {}
            Pipette::CloneSource => {
                if !self.settings().active(Tool::Clone) {
                    self.pipette = Pipette::None;
                    return;
                }
                let f = &self.frames[self.active];
                let fx0 = f.rect[0].min(f.rect[2]);
                let fy0 = f.rect[1].min(f.rect[3]);
                let fw = (f.rect[2] - f.rect[0]).abs().max(1e-5);
                let fh = (f.rect[3] - f.rect[1]).abs().max(1e-5);
                let fu = ((u - fx0) / fw).clamp(0.0, 1.0);
                let fv = ((v - fy0) / fh).clamp(0.0, 1.0);
                self.clone_src = Some([fu, fv]);
                self.pipette = Pipette::CloneStamp;
                self.status = format!(
                    "Clone source set at ({:.0}%, {:.0}%). Click spots to retouch (Alt+click sets new source, Esc cancels).",
                    fu * 100.0,
                    fv * 100.0
                );
                return;
            }
            Pipette::CloneStamp => {
                if !self.settings().active(Tool::Clone) {
                    self.pipette = Pipette::None;
                    return;
                }
                let Some(src_pt) = self.clone_src else {
                    self.pipette = Pipette::CloneSource;
                    self.status =
                        "Pick a clean clone source point first (click or Alt+click).".into();
                    return;
                };
                let f = &self.frames[self.active];
                let fx0 = f.rect[0].min(f.rect[2]);
                let fy0 = f.rect[1].min(f.rect[3]);
                let fw = (f.rect[2] - f.rect[0]).abs().max(1e-5);
                let fh = (f.rect[3] - f.rect[1]).abs().max(1e-5);
                let fu = ((u - fx0) / fw).clamp(0.0, 1.0);
                let fv = ((v - fy0) / fh).clamp(0.0, 1.0);
                let s = self.settings_mut();
                let stroke = crate::state::CloneStroke {
                    src: src_pt,
                    dst: [fu, fv],
                    radius: (s.clone_radius / 100.0).clamp(0.001, 0.25),
                    feather: (s.clone_feather / 100.0).clamp(0.0, 1.0),
                    opacity: (s.clone_opacity / 100.0).clamp(0.05, 1.0),
                };
                s.clone_strokes.push(stroke);
                let count = s.clone_strokes.len();
                self.status =
                    format!("Placed spot retouch stamp #{count} (Esc or right-click to stop).");
                return;
            }
            Pipette::FilmBase => {
                if !self.film_base_applies() {
                    self.pipette = Pipette::None;
                    return;
                }
                let Some(pick) = self.film_base_pick(u, v) else {
                    self.status = "No prescan under the pointer to read the film base from.".into();
                    return;
                };
                let clear = self.settings().neg_base.frame_clear;
                // the strips (or the square) used, source-normalised, for Show
                // (`film_base_pick` measures in `src.ui_proxy` pixel coordinates)
                let used = match self.source.as_ref() {
                    Some(src) => {
                        let (pw, ph) = (
                            f64::from(src.ui_proxy.width()),
                            f64::from(src.ui_proxy.height()),
                        );
                        pick.used
                            .iter()
                            .map(|q| {
                                [
                                    (q[0] / pw) as f32,
                                    (q[1] / ph) as f32,
                                    (q[2] / pw) as f32,
                                    (q[3] / ph) as f32,
                                ]
                            })
                            .collect()
                    }
                    None => Vec::new(),
                };
                let picked = crate::state::FilmBase {
                    source: crate::state::BaseSource::Picked,
                    value: Some(pick.base),
                    at: Some((u, v)),
                    frame_clear: clear,
                    readings: pick.strips as u32,
                    used,
                };
                self.settings_mut().neg_base = picked;
                self.refresh_negative_levels();
                self.pipette = Pipette::None;
                let how = if pick.strips > 0 {
                    format!("{} readings", pick.strips)
                } else {
                    format!("1 mm square only: {}", pick.square.label())
                };
                self.status = format!(
                    "Film base picked ({how}): R {:.1} %, G {:.1} %, B {:.1} %.",
                    pick.base[0] * 100.0,
                    pick.base[1] * 100.0,
                    pick.base[2] * 100.0
                );
                return;
            }
            Pipette::Shadow => {
                let pre =
                    build::pre_gradation_rgb(raw, self.settings(), &self.film_db, &self.slide_db);
                let s = self.settings_mut();
                s.open(Tool::Histogram);
                s.set_enabled(Tool::Histogram, true);
                s.auto = false;
                for (c, &p) in pre.iter().enumerate().take(3) {
                    let max_s = (s.highlight[c] - 2.0).max(0.0);
                    s.shadow[c] = (p * 255.0).round().clamp(0.0, max_s);
                }
                let msg = format!(
                    "Shadow point set to RGB ({:.0}, {:.0}, {:.0}).",
                    s.shadow[0], s.shadow[1], s.shadow[2]
                );
                self.active_tool = Some(Tool::Histogram);
                self.reveal_tool = Some((Tool::Histogram, 20));
                self.status = msg;
            }
            Pipette::Highlight => {
                let pre =
                    build::pre_gradation_rgb(raw, self.settings(), &self.film_db, &self.slide_db);
                let s = self.settings_mut();
                s.open(Tool::Histogram);
                s.set_enabled(Tool::Histogram, true);
                s.auto = false;
                for (c, &p) in pre.iter().enumerate().take(3) {
                    let min_h = (s.shadow[c] + 2.0).min(255.0);
                    s.highlight[c] = (p * 255.0).round().clamp(min_h, 255.0);
                }
                let msg = format!(
                    "Highlight point set to RGB ({:.0}, {:.0}, {:.0}).",
                    s.highlight[0], s.highlight[1], s.highlight[2]
                );
                self.active_tool = Some(Tool::Histogram);
                self.reveal_tool = Some((Tool::Histogram, 20));
                self.status = msg;
            }
            Pipette::Neutral => {
                let pre =
                    build::pre_gradation_rgb(raw, self.settings(), &self.film_db, &self.slide_db);
                // Keep neutral points away from extreme black/white limits (tone spec §2.5).
                let clamped = pre.map(|v| v.clamp(0.02, 0.98));
                let target_y = (0.299 * clamped[0] + 0.587 * clamped[1] + 0.114 * clamped[2])
                    .clamp(0.02, 0.98);
                let s = self.settings_mut();
                if s.neutral_points.len() >= 4 {
                    s.neutral_points.remove(0);
                }
                s.neutral_points.push((clamped, target_y));
                let count = s.neutral_points.len();
                self.status = format!(
                    "Neutral point {count}/4 set (target luma {:.0}).",
                    target_y * 255.0
                );
            }
            Pipette::SoftDustBrush | Pipette::IrDustBrush => return,
        }
        if !keep_active {
            self.pipette = Pipette::None;
        }
    }

    pub(super) fn apply_frameset(&mut self, name: &str) {
        match crate::persist::load_frameset(name) {
            Ok(set) if !set.frames.is_empty() => {
                self.frames = set.frames;
                self.active = set.active.min(self.frames.len() - 1);
                self.orientation = set.orientation;
                self.cancel_interactive_modes();
                self.saved_zoom_cache = None;
                self.zoom_out();
                self.refresh_all_negative_levels();
                self.dirty = true;
                self.status = format!("Loaded frame set '{name}' ({} frames).", self.frames.len());
            }
            Ok(_) => self.status = format!("Frame set '{name}' is empty."),
            Err(e) => self.status = format!("Frame set error: {e}"),
        }
    }

    pub(super) fn preset_dialogs(&mut self, ctx: &egui::Context) {
        if self.show_save_preset {
            let mut open = true;
            let mut do_save = false;
            egui::Window::new("Save Frame Preset")
                .open(&mut open)
                .collapsible(false)
                .resizable(false)
                .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
                .show(ctx, |ui| {
                    ui.label("Preset name:");
                    let resp = ui.add(
                        egui::TextEdit::singleline(&mut self.preset_name_buf)
                            .desired_width(240.0)
                            .hint_text("e.g. Portra 400 Warm"),
                    );
                    if resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                        do_save = true;
                    }
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        if ui
                            .add_enabled(
                                !self.preset_name_buf.trim().is_empty(),
                                egui::Button::new("Save"),
                            )
                            .clicked()
                        {
                            do_save = true;
                        }
                        if ui.button("Cancel").clicked() {
                            self.show_save_preset = false;
                        }
                    });
                });
            if do_save {
                let name = self.preset_name_buf.trim().to_string();
                match crate::persist::save_preset(&name, self.settings()) {
                    Ok(()) => {
                        self.presets = crate::persist::list_presets();
                        self.status = format!("Saved preset '{name}'.");
                        self.show_save_preset = false;
                    }
                    Err(e) => self.status = format!("Save preset failed: {e}"),
                }
            }
            if !open {
                self.show_save_preset = false;
            }
        }

        if self.show_save_frameset {
            let mut open = true;
            let mut do_save = false;
            egui::Window::new("Save Frame Set")
                .open(&mut open)
                .collapsible(false)
                .resizable(false)
                .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
                .show(ctx, |ui| {
                    ui.label("Frame set name:");
                    let resp = ui.add(
                        egui::TextEdit::singleline(&mut self.frameset_name_buf)
                            .desired_width(240.0)
                            .hint_text("e.g. 6x6 Strip Holder"),
                    );
                    if resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                        do_save = true;
                    }
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        if ui
                            .add_enabled(
                                !self.frameset_name_buf.trim().is_empty(),
                                egui::Button::new("Save"),
                            )
                            .clicked()
                        {
                            do_save = true;
                        }
                        if ui.button("Cancel").clicked() {
                            self.show_save_frameset = false;
                        }
                    });
                });
            if do_save {
                let name = self.frameset_name_buf.trim().to_string();
                let set = crate::persist::FrameSetFile {
                    name: name.clone(),
                    holder: self.holder,
                    orientation: self.orientation,
                    frames: self.frames.clone(),
                    active: self.active,
                };
                match crate::persist::save_frameset(&set) {
                    Ok(()) => {
                        self.framesets = crate::persist::list_framesets();
                        self.status = format!("Saved frame set '{name}'.");
                        self.show_save_frameset = false;
                    }
                    Err(e) => self.status = format!("Save frame set failed: {e}"),
                }
            }
            if !open {
                self.show_save_frameset = false;
            }
        }
    }
}

/// The built-in fonts lack arrows and some symbols ("48 → 24 Bit"): add a system font
/// that has them, after the built-in ones, if one is installed.
fn add_symbol_fallback(ctx: &egui::Context) {
    use egui::epaint::text::{FontInsert, FontPriority, InsertFontFamily};
    const CANDIDATES: &[&str] = &[
        "C:\\Windows\\Fonts\\seguisym.ttf",
        "C:\\Windows\\Fonts\\segoeui.ttf",
        "/System/Library/Fonts/Apple Symbols.ttf",
        "/Library/Fonts/Arial Unicode.ttf",
        "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
        "/usr/share/fonts/TTF/DejaVuSans.ttf",
        "/usr/share/fonts/dejavu/DejaVuSans.ttf",
    ];
    for path in CANDIDATES {
        if let Ok(bytes) = std::fs::read(path) {
            ctx.add_font(FontInsert::new(
                "symbols",
                egui::FontData::from_owned(bytes),
                [egui::FontFamily::Proportional, egui::FontFamily::Monospace]
                    .into_iter()
                    .map(|family| InsertFontFamily {
                        family,
                        priority: FontPriority::Lowest,
                    })
                    .collect(),
            ));
            return;
        }
    }
    log::info!("no symbol font found; some arrows may not show");
}

/// Hover text for a numbering order (our wording).
/// Width of the Options window's page, and of its label column.
const OPTIONS_W: f32 = 520.0;
const OPTIONS_LABEL_W: f32 = 150.0;

/// The pages of the Options window, in tab order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OptionsTab {
    Automatic,
    FrameNaming,
    Interface,
    FileInput,
    FileOutput,
}

impl OptionsTab {
    const ALL: [OptionsTab; 5] = [
        OptionsTab::Automatic,
        OptionsTab::FrameNaming,
        OptionsTab::Interface,
        OptionsTab::FileInput,
        OptionsTab::FileOutput,
    ];
    fn title(self) -> &'static str {
        match self {
            OptionsTab::Automatic => "Automatic",
            OptionsTab::FrameNaming => "Frame Naming",
            OptionsTab::Interface => "Interface",
            OptionsTab::FileInput => "File Input",
            OptionsTab::FileOutput => "File Output",
        }
    }
    /// One line under the tabs saying what the page is for.
    fn blurb(self) -> &'static str {
        match self {
            OptionsTab::Automatic => "How Find Frames and Auto Fit place frames.",
            OptionsTab::FrameNaming => "Names given to new frames, and to files when scanned.",
            OptionsTab::Interface => "The Loupe, touch use and on-screen markings.",
            OptionsTab::FileInput => "How opened files are read.",
            OptionsTab::FileOutput => "Compression of the files written by Scan and Batch Scan.",
        }
    }
}

/// A typed percentage from −[`INSET_LIMIT`] to +[`INSET_LIMIT`], one decimal, with its tip.
fn percent_row(ui: &mut egui::Ui, id: &str, v: &mut f32, tip: &str) {
    ui.horizontal(|ui| {
        typed_f32(ui, id, v, -INSET_LIMIT..=INSET_LIMIT, 1, 52.0);
        ui.label("%");
    })
    .response
    .on_hover_text(tip);
}

/// The cells of a 3 × 2 grid of frames in the order `o` visits them, as (column, row).
/// The first letter pair of the order's code is the direction inside a column or row, the
/// second the order of the columns or rows (frame-finding spec §2 "Sorting").
fn sort_order_cells(o: imgproc::frames::SortOrder) -> Vec<(usize, usize)> {
    let code = o.label().as_bytes();
    let (inner, outer) = ((code[0], code[1]), (code[2], code[3]));
    let fwd = |a: u8, n: usize, i: usize| {
        if matches!(a, b'L' | b'T') {
            i
        } else {
            n - 1 - i
        }
    };
    let (cols, rows) = (3, 2);
    let mut v = Vec::with_capacity(cols * rows);
    if matches!(inner.0, b'T' | b'B') {
        // down or up each column, columns in the outer order
        for c in 0..cols {
            for r in 0..rows {
                v.push((fwd(outer.0, cols, c), fwd(inner.0, rows, r)));
            }
        }
    } else {
        // along each row, rows in the outer order
        for r in 0..rows {
            for c in 0..cols {
                v.push((fwd(inner.0, cols, c), fwd(outer.0, rows, r)));
            }
        }
    }
    v
}

/// A Frame Sorting choice drawn as a picture: six small frames and the path through them,
/// from a dot at the first frame to an arrowhead at the last (our own drawing).
fn sort_order_button(ui: &mut egui::Ui, o: imgproc::frames::SortOrder, on: bool) -> egui::Response {
    let size = if ui.ctx().zoom_factor() > 1.05 {
        Vec2::new(56.0, 42.0)
    } else {
        Vec2::new(46.0, 34.0)
    };
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    let p = ui.painter();
    let accent = Color32::from_rgb(56, 189, 248);
    let bg = if on {
        Color32::from_rgb(56, 110, 186)
    } else if resp.hovered() {
        ui.visuals().widgets.hovered.weak_bg_fill
    } else {
        Color32::from_gray(48)
    };
    p.rect_filled(rect, CornerRadius::same(4), bg);
    if on {
        p.rect_stroke(
            rect,
            CornerRadius::same(4),
            Stroke::new(1.0, Color32::from_rgb(100, 170, 255)),
            StrokeKind::Inside,
        );
    }
    let inner = rect.shrink2(Vec2::new(5.0, 4.0));
    let (cw, ch) = (inner.width() / 3.0, inner.height() / 2.0);
    let centre = |c: usize, r: usize| {
        Pos2::new(
            inner.left() + (c as f32 + 0.5) * cw,
            inner.top() + (r as f32 + 0.5) * ch,
        )
    };
    let frame_col = if on {
        Color32::from_gray(200)
    } else {
        Color32::from_gray(110)
    };
    for c in 0..3 {
        for r in 0..2 {
            let f = Rect::from_center_size(centre(c, r), Vec2::new(cw - 3.0, ch - 3.0));
            p.rect_stroke(
                f,
                CornerRadius::same(1),
                Stroke::new(1.0, frame_col),
                StrokeKind::Inside,
            );
        }
    }
    let path: Vec<Pos2> = sort_order_cells(o)
        .into_iter()
        .map(|(c, r)| centre(c, r))
        .collect();
    let line = if on { Color32::WHITE } else { accent };
    p.add(egui::Shape::line(path.clone(), Stroke::new(1.6, line)));
    p.circle_filled(path[0], 2.4, line);
    if let [.., a, b] = path[..] {
        let d = (b - a).normalized();
        let n = Vec2::new(-d.y, d.x);
        let tip = b + d * 1.5;
        p.add(egui::Shape::convex_polygon(
            vec![tip, tip - d * 5.0 + n * 3.2, tip - d * 5.0 - n * 3.2],
            line,
            Stroke::NONE,
        ));
    }
    resp
}

fn sort_hint(o: imgproc::frames::SortOrder) -> &'static str {
    use imgproc::frames::SortOrder::*;
    match o {
        Tblr => "Down each column, columns from left to right",
        Tbrl => "Down each column, columns from right to left",
        Lrtb => "Along each row from the left, rows from the top",
        Lrbt => "Along each row from the left, rows from the bottom",
        Rltb => "Along each row from the right, rows from the top",
        Rlbt => "Along each row from the right, rows from the bottom",
        Btlr => "Up each column, columns from left to right",
        Btrl => "Up each column, columns from right to left",
    }
}

/// Plain typed floating-point number box (replaces forbidden `egui::DragValue`, AGENTS.md).
/// Invalidates any in-progress edit buffer whenever `*v` changes externally (e.g. Reset or
/// slider drag), and uses compact padding so 3-digit values fit cleanly.
pub(crate) fn typed_f32(
    ui: &mut egui::Ui,
    id_salt: impl std::hash::Hash + std::fmt::Debug,
    v: &mut f32,
    range: std::ops::RangeInclusive<f32>,
    decimals: usize,
    width: f32,
) -> bool {
    let id = ui.make_persistent_id(id_salt);
    let formatted = format!("{:.*}", decimals, *v);
    let mut text = match ui.data_mut(|d| d.get_temp::<(f32, String)>(id)) {
        Some((prev, s)) if (prev - *v).abs() <= 1e-4 => s,
        _ => formatted.clone(),
    };
    let resp = ui.add_sized(
        [width, 20.0],
        egui::TextEdit::singleline(&mut text)
            .font(FontId::monospace(11.0))
            .align(egui::Align2::CENTER_CENTER)
            .margin(egui::Margin::symmetric(3, 2)),
    );
    let mut changed = false;
    if resp.changed() {
        if let Ok(parsed) = text.trim().parse::<f32>() {
            let clamped = parsed.clamp(*range.start(), *range.end());
            if (clamped - *v).abs() > 1e-6 {
                *v = clamped;
                changed = true;
            }
        }
        ui.data_mut(|d| d.insert_temp(id, (*v, text)));
    } else if resp.lost_focus() || !resp.has_focus() {
        ui.data_mut(|d| d.remove::<(f32, String)>(id));
    }
    changed
}

/// Plain typed unsigned integer number box (replaces `egui::DragValue`, AGENTS.md).
pub(crate) fn typed_u32(
    ui: &mut egui::Ui,
    id_salt: impl std::hash::Hash + std::fmt::Debug,
    v: &mut u32,
    range: std::ops::RangeInclusive<u32>,
    width: f32,
) -> bool {
    let id = ui.make_persistent_id(id_salt);
    let formatted = v.to_string();
    let mut text = match ui.data_mut(|d| d.get_temp::<(u32, String)>(id)) {
        Some((prev, s)) if prev == *v => s,
        _ => formatted.clone(),
    };
    let resp = ui.add_sized(
        [width, 20.0],
        egui::TextEdit::singleline(&mut text)
            .font(FontId::monospace(11.0))
            .align(egui::Align2::CENTER_CENTER)
            .margin(egui::Margin::symmetric(3, 2)),
    );
    let mut changed = false;
    if resp.changed() {
        if let Ok(parsed) = text.trim().parse::<u32>() {
            let clamped = parsed.clamp(*range.start(), *range.end());
            if clamped != *v {
                *v = clamped;
                changed = true;
            }
        }
        ui.data_mut(|d| d.insert_temp(id, (*v, text)));
    } else if resp.lost_focus() || !resp.has_focus() {
        ui.data_mut(|d| d.remove::<(u32, String)>(id));
    }
    changed
}

/// Set a source-normalised frame `rect` to physical display dimensions `(disp_w_in, disp_h_in)`
/// inches, centred on the existing frame. If the requested size exceeds `bounds` on either
/// axis (the scan bed, or the active `zoom_rect` when zoomed in), both axes scale uniformly
/// to fit so the exact aspect ratio is preserved and the frame stays inside the visible FOV.
pub(super) fn set_frame_display_inches_in_bounds(
    rect: [f32; 4],
    disp_w_in: f32,
    disp_h_in: f32,
    src_bed_in: (f32, f32),
    swaps: bool,
    bounds: [f32; 4],
) -> [f32; 4] {
    let (aw, ah) = (src_bed_in.0.max(0.1), src_bed_in.1.max(0.1));
    let (bx0, by0, bx1, by1) = (
        bounds[0].min(bounds[2]).clamp(0.0, 1.0),
        bounds[1].min(bounds[3]).clamp(0.0, 1.0),
        bounds[0].max(bounds[2]).clamp(0.0, 1.0),
        bounds[1].max(bounds[3]).clamp(0.0, 1.0),
    );
    let bw = (bx1 - bx0).max(1e-4);
    let bh = (by1 - by0).max(1e-4);
    let (src_w_in, src_h_in) = if swaps {
        (disp_h_in, disp_w_in)
    } else {
        (disp_w_in, disp_h_in)
    };
    let max_w_in = bw * aw;
    let max_h_in = bh * ah;
    let fit = (max_w_in / src_w_in.max(1e-4))
        .min(max_h_in / src_h_in.max(1e-4))
        .min(1.0);
    let nw = ((src_w_in * fit) / aw).clamp(0.001, bw);
    let nh = ((src_h_in * fit) / ah).clamp(0.001, bh);
    let cx = (rect[0] + rect[2]) * 0.5;
    let cy = (rect[1] + rect[3]) * 0.5;
    let x0 = (cx - nw * 0.5).clamp(bx0, (bx1 - nw).max(bx0));
    let y0 = (cy - nh * 0.5).clamp(by0, (by1 - nh).max(by0));
    [x0, y0, (x0 + nw).min(bx1), (y0 + nh).min(by1)]
}

#[cfg(test)]
pub(super) fn set_frame_display_inches(
    rect: [f32; 4],
    disp_w_in: f32,
    disp_h_in: f32,
    src_bed_in: (f32, f32),
    swaps: bool,
) -> [f32; 4] {
    set_frame_display_inches_in_bounds(
        rect,
        disp_w_in,
        disp_h_in,
        src_bed_in,
        swaps,
        [0.0, 0.0, 1.0, 1.0],
    )
}

/// Swap a frame's physical width and height in inches about its centre, fitting uniformly
/// and clamping inside `bounds` (the scan bed, or the active `zoom_rect` when zoomed in).
pub(super) fn flip_frame_physical_in_bounds(
    rect: [f32; 4],
    src_bed_in: (f32, f32),
    bounds: [f32; 4],
) -> [f32; 4] {
    let (aw, ah) = (src_bed_in.0.max(0.1), src_bed_in.1.max(0.1));
    let (bx0, by0, bx1, by1) = (
        bounds[0].min(bounds[2]).clamp(0.0, 1.0),
        bounds[1].min(bounds[3]).clamp(0.0, 1.0),
        bounds[0].max(bounds[2]).clamp(0.0, 1.0),
        bounds[1].max(bounds[3]).clamp(0.0, 1.0),
    );
    let bw = (bx1 - bx0).max(1e-4);
    let bh = (by1 - by0).max(1e-4);
    let cur_w_in = (rect[2] - rect[0]).abs() * aw;
    let cur_h_in = (rect[3] - rect[1]).abs() * ah;
    let max_w_in = bw * aw;
    let max_h_in = bh * ah;
    let fit = (max_w_in / cur_h_in.max(1e-4))
        .min(max_h_in / cur_w_in.max(1e-4))
        .min(1.0);
    let nw = ((cur_h_in * fit) / aw).clamp(0.001, bw);
    let nh = ((cur_w_in * fit) / ah).clamp(0.001, bh);
    let cx = (rect[0] + rect[2]) * 0.5;
    let cy = (rect[1] + rect[3]) * 0.5;
    let x0 = (cx - nw * 0.5).clamp(bx0, (bx1 - nw).max(bx0));
    let y0 = (cy - nh * 0.5).clamp(by0, (by1 - nh).max(by0));
    [x0, y0, (x0 + nw).min(bx1), (y0 + nh).min(by1)]
}

#[cfg(test)]
pub(super) fn flip_frame_physical(rect: [f32; 4], src_bed_in: (f32, f32)) -> [f32; 4] {
    flip_frame_physical_in_bounds(rect, src_bed_in, [0.0, 0.0, 1.0, 1.0])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_shortcut_is_explained_in_plain_words() {
        for (_, a, _) in SHORTCUTS {
            assert!(!shortcut_name(*a).is_empty(), "{a:?} has no name");
        }
    }

    #[test]
    fn closing_asks_only_during_a_scan_or_save() {
        let mut g = CloseGuard::default();
        assert_eq!(g.on_close(false), OnClose::Close);
        assert_eq!(g.on_close(true), OnClose::Close, "opening a file");
        g.working = true;
        assert_eq!(g.on_close(true), OnClose::Ask);
        assert_eq!(g.on_close(false), OnClose::Close, "the scan has ended");
        g.closing = true;
        assert_eq!(
            g.on_close(true),
            OnClose::Close,
            "asked again while stopping"
        );
    }

    fn phys_mm(r: [f32; 4], bed: (f32, f32), swaps: bool) -> (f32, f32) {
        let w = (r[2] - r[0]).abs() * bed.0 * 25.4;
        let h = (r[3] - r[1]).abs() * bed.1 * 25.4;
        if swaps { (h, w) } else { (w, h) }
    }

    #[test]
    fn six_by_six_stays_square_on_nonsquare_bed() {
        let bed = (6.0, 9.5);
        for swaps in [false, true] {
            let r = set_frame_display_inches(
                [0.2, 0.2, 0.8, 0.8],
                56.0 / 25.4,
                56.0 / 25.4,
                bed,
                swaps,
            );
            let (w, h) = phys_mm(r, bed, swaps);
            assert!((w - 56.0).abs() < 0.05, "w={w}");
            assert!((h - 56.0).abs() < 0.05, "h={h}");

            let flipped = flip_frame_physical(r, bed);
            let (fw, fh) = phys_mm(flipped, bed, swaps);
            assert!((fw - 56.0).abs() < 0.05, "flipped w={fw}");
            assert!((fh - 56.0).abs() < 0.05, "flipped h={fh}");
        }
    }

    #[test]
    fn portrait_and_landscape_flip_preserves_exact_mm() {
        let bed = (6.0, 9.5);
        for swaps in [false, true] {
            // 35 mm Portrait: 24 × 36 mm
            let r = set_frame_display_inches(
                [0.2, 0.2, 0.8, 0.8],
                24.0 / 25.4,
                36.0 / 25.4,
                bed,
                swaps,
            );
            let (w, h) = phys_mm(r, bed, swaps);
            assert!((w - 24.0).abs() < 0.05 && (h - 36.0).abs() < 0.05);

            // Flip to Landscape: 36 × 24 mm
            let land = flip_frame_physical(r, bed);
            let (lw, lh) = phys_mm(land, bed, swaps);
            assert!((lw - 36.0).abs() < 0.05 && (lh - 24.0).abs() < 0.05);

            // Flip back to Portrait: 24 × 36 mm
            let port = flip_frame_physical(land, bed);
            let (pw, ph) = phys_mm(port, bed, swaps);
            assert!((pw - 24.0).abs() < 0.05 && (ph - 36.0).abs() < 0.05);
        }
    }

    #[test]
    fn eight_by_ten_preserves_aspect_in_portrait_and_landscape_on_smaller_bed() {
        let film_bed = (6.0, 9.5);
        for swaps in [false, true] {
            // 8 × 10 in Portrait fitted uniformly to 6 × 9.5 bed -> 4:5 aspect (w < h)
            let p = set_frame_display_inches([0.1, 0.1, 0.9, 0.9], 8.0, 10.0, film_bed, swaps);
            let (pw, ph) = phys_mm(p, film_bed, swaps);
            assert!(pw < ph, "portrait 8x10 must have w < h, got {pw}x{ph}");
            assert!(((pw / ph) - 0.8).abs() < 0.01, "aspect={}", pw / ph);

            // 8 × 10 in Landscape fitted uniformly -> 5:4 aspect (w > h)
            let l = set_frame_display_inches(p, 10.0, 8.0, film_bed, swaps);
            let (lw, lh) = phys_mm(l, film_bed, swaps);
            assert!(lw > lh, "landscape 8x10 must have w > h, got {lw}x{lh}");
            assert!(((lw / lh) - 1.25).abs() < 0.01, "aspect={}", lw / lh);

            // flip_frame_physical also preserves exact 4:5 <-> 5:4 aspect without collapsing to square
            let flipped = flip_frame_physical(p, film_bed);
            let (fw, fh) = phys_mm(flipped, film_bed, swaps);
            assert!(fw > fh, "flipped 8x10 must be landscape, got {fw}x{fh}");
            assert!(((fw / fh) - 1.25).abs() < 0.01, "aspect={}", fw / fh);
        }
    }

    #[test]
    fn flip_orientation_while_zoomed_stays_inside_zoom_fov() {
        let bed = (5.9, 9.7);
        let zoom = [0.40, 0.20, 0.60, 0.30];
        // Portrait frame sitting near the left edge of the zoomed FOV
        let frame = [0.405, 0.21, 0.48, 0.29];
        let flipped = flip_frame_physical_in_bounds(frame, bed, zoom);
        assert!(flipped[0] >= zoom[0] - 1e-6 && flipped[2] <= zoom[2] + 1e-6);
        assert!(flipped[1] >= zoom[1] - 1e-6 && flipped[3] <= zoom[3] + 1e-6);
    }

    #[test]
    fn inscribe_aspect_fits_limiting_side_and_preserves_ratio() {
        // 3:2 frame (360 × 240) with 4:3 lock -> height-limited (320 × 240)
        let (w, h) = inscribe_aspect(360.0, 240.0, 4.0 / 3.0);
        assert!((w - 320.0).abs() < 1e-3 && (h - 240.0).abs() < 1e-3);
        // 3:2 frame (360 × 240) with 16:9 lock -> width-limited (360 × 202.5)
        let (w, h) = inscribe_aspect(360.0, 240.0, 16.0 / 9.0);
        assert!((w - 360.0).abs() < 1e-3 && (h - 202.5).abs() < 1e-3);
        // 3:2 frame (360 × 240) with 1:1 lock -> height-limited (240 × 240)
        let (w, h) = inscribe_aspect(360.0, 240.0, 1.0);
        assert!((w - 240.0).abs() < 1e-3 && (h - 240.0).abs() < 1e-3);
        // Rotated scanner orientation (240 × 360) with swapped 16:9 (9/16) -> width-limited (202.5 × 360)
        let (w, h) = inscribe_aspect(240.0, 360.0, 9.0 / 16.0);
        assert!((w - 202.5).abs() < 1e-3 && (h - 360.0).abs() < 1e-3);
    }

    #[test]
    fn sort_pictures_follow_the_order_codes() {
        use imgproc::frames::SortOrder;
        // (column, row) on the 3 x 2 picture grid
        assert_eq!(
            super::sort_order_cells(SortOrder::Tblr),
            vec![(0, 0), (0, 1), (1, 0), (1, 1), (2, 0), (2, 1)]
        );
        assert_eq!(
            super::sort_order_cells(SortOrder::Lrbt),
            vec![(0, 1), (1, 1), (2, 1), (0, 0), (1, 0), (2, 0)]
        );
        assert_eq!(super::sort_order_cells(SortOrder::Btrl)[0], (2, 1));
        assert_eq!(super::sort_order_cells(SortOrder::Rltb)[0], (2, 0));
        for o in SortOrder::ALL {
            let mut v = super::sort_order_cells(o);
            v.sort();
            assert_eq!(v.len(), 6, "{o:?} visits every frame once");
            v.dedup();
            assert_eq!(v.len(), 6);
        }
    }
}
