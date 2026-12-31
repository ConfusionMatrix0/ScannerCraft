//! Left column: the four drop-down buttons, the docked panel stack and Scanner Status
//! (ui-layout spec §3a "Panel stack" and "Panel contents observed"), the status bar, the
//! small windows, and the `eframe::App` glue.
//!
//! Every tool panel shows the **active frame's** tool: its values, its enable checkbox and
//! whether it is in that frame's stack at all (frames/prescan spec §2.5).

use super::*;
use crate::{films, scanner};

/// Output resolutions offered by the Res. slider (ppi).
const OUTPUT_PPI: &[u32] = &[
    150, 200, 216, 240, 266, 300, 320, 350, 360, 400, 480, 600, 720, 800, 900, 1200, 1600, 1800,
    2400, 3200, 4800, 6400,
];

/// Densitometer units: label and pixels → unit factor given the resolution.
pub(super) const UNITS: &[&str] = &["inch", "mm", "cm", "pixel"];

pub(super) const CHANNEL_COLORS: [Color32; 4] = [
    Color32::from_gray(150),
    Color32::from_rgb(220, 50, 50),
    Color32::from_rgb(50, 190, 60),
    Color32::from_rgb(50, 90, 230),
];

/// The soft histogram fill shared by the Input Histogram and the Curves graph (ui-layout
/// spec, "Histogram look"; curves spec §2d): each of the 256 bins is the mean of its five
/// neighbours (`j − 2 … j + 2`), divided by the largest, square-rooted and multiplied by
/// `scale`, then drawn as one filled area in `color` at 27 % opacity.
pub(super) fn soft_histogram(
    p: &egui::Painter,
    r: Rect,
    bins: &[f32; 256],
    color: Color32,
    scale: f32,
) {
    let prof: [f32; 256] = std::array::from_fn(|j| {
        let (a, b) = (j.saturating_sub(2), (j + 3).min(256));
        bins[a..b].iter().sum::<f32>() / (b - a) as f32
    });
    let peak = prof.iter().copied().fold(1.0f32, f32::max);
    let fill = color.gamma_multiply(0.27);
    let mut mesh = egui::Mesh::default();
    for (i, v) in prof.iter().enumerate() {
        let x = r.left() + r.width() * i as f32 / 255.0;
        let hgt = ((v / peak).sqrt() * scale).min(1.0) * r.height();
        mesh.colored_vertex(Pos2::new(x, r.bottom() - hgt), fill);
        mesh.colored_vertex(Pos2::new(x, r.bottom()), fill);
        if i > 0 {
            let k = i as u32 * 2;
            mesh.add_triangle(k - 2, k - 1, k);
            mesh.add_triangle(k - 1, k + 1, k);
        }
    }
    p.add(mesh);
}

/// The soft fill's color: grey 130 for all channels, else the channel's color.
pub(super) fn soft_histogram_color(sel: usize) -> Color32 {
    if sel == 0 {
        Color32::from_gray(130)
    } else {
        CHANNEL_COLORS[sel.min(3)]
    }
}

/// Shortest time between two output-histogram readings while the preview keeps changing.
const OUTPUT_HIST_INTERVAL: std::time::Duration = std::time::Duration::from_millis(120);

/// Sample every n-th pixel and row so an output histogram reads about 250 k pixels.
fn output_hist_step(w: u32, h: u32) -> usize {
    let n = u64::from(w) * u64::from(h);
    ((n as f64 / 250_000.0).sqrt().ceil() as usize).max(1)
}

/// The output-histogram line: a lighter tone of the channel's color (white over grey).
fn output_line_color(sel: usize) -> Color32 {
    match sel {
        1 => Color32::from_rgb(255, 150, 150),
        2 => Color32::from_rgb(150, 240, 150),
        3 => Color32::from_rgb(150, 180, 255),
        _ => Color32::from_gray(235),
    }
}

/// What a panel header reported.
#[derive(Default)]
struct HeaderEvents {
    enabled: Option<bool>,
    closed: bool,
    reset: bool,
    focused: bool,
    load_frameset: Option<String>,
    /// The Info button in the Scan Dimensions header was clicked.
    info: bool,
}

/// A small square button showing one of our icons.
/// True while Touchscreen Mode is on (ui spec §5e): the free widget helpers below read it
/// to give their fixed-size buttons a fingertip-sized target on top of the UI zoom.
pub(super) fn touch(ui: &egui::Ui) -> bool {
    ui.ctx()
        .data(|d| d.get_temp::<bool>(egui::Id::unique(TOUCH_ID)))
        .unwrap_or(false)
}

/// A compact text button, full height in Touchscreen Mode (ui spec §5e).
pub(super) fn small_btn<'a>(touch: bool, text: impl Into<egui::WidgetText>) -> egui::Button<'a> {
    let b = egui::Button::new(text);
    if touch { b } else { b.small() }
}

/// Where [`touch`] keeps the Touchscreen Mode flag in egui's frame data.
const TOUCH_ID: &str = "touchscreen_mode";

pub(super) fn icon_small(ui: &mut egui::Ui, icon: Icon, tip: &str) -> egui::Response {
    let side = if touch(ui) { 24.0 } else { 18.0 };
    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(side), Sense::click());
    let vis = ui.style().interact(&resp);
    if resp.hovered() {
        ui.painter()
            .rect_filled(rect, CornerRadius::same(3), vis.weak_bg_fill);
    }
    icons::paint(ui.painter(), rect.shrink(1.0), icon, vis.text_color());
    resp.on_hover_text(tip)
}

/// A compact square icon toggle button (used for Portrait / Landscape in Scan Dimensions).
pub(super) fn icon_toggle(
    ui: &mut egui::Ui,
    icon: Icon,
    selected: bool,
    tip: &str,
) -> egui::Response {
    icon_toggle_sense(ui, icon, selected, tip, Sense::click())
}

/// [`icon_toggle`] with a chosen sense: `Sense::drag()` for press-and-hold buttons, which
/// stay "down" however long they are held (a click sense lets go after egui's click window,
/// `max_click_duration`, 0.8 s).
pub(super) fn icon_toggle_sense(
    ui: &mut egui::Ui,
    icon: Icon,
    selected: bool,
    tip: &str,
    sense: Sense,
) -> egui::Response {
    let size = if touch(ui) {
        Vec2::new(28.0, 26.0)
    } else {
        Vec2::new(22.0, 20.0)
    };
    let (rect, resp) = ui.allocate_exact_size(size, sense);
    let vis = ui.style().interact(&resp);
    let bg = if selected {
        Color32::from_rgb(56, 110, 186)
    } else if resp.hovered() {
        vis.weak_bg_fill
    } else {
        Color32::from_gray(48)
    };
    ui.painter().rect_filled(rect, CornerRadius::same(3), bg);
    if selected {
        ui.painter().rect_stroke(
            rect,
            CornerRadius::same(3),
            Stroke::new(1.0, Color32::from_rgb(100, 170, 255)),
            StrokeKind::Inside,
        );
    }
    let fg = if selected {
        Color32::WHITE
    } else {
        vis.text_color()
    };
    icons::paint(ui.painter(), rect.shrink(2.0), icon, fg);
    resp.on_hover_text(tip)
}

/// Compact animated pill toggle switch for tool enable/disable (dark/blue theme palette).
fn toggle_switch(ui: &mut egui::Ui, on: &mut bool) -> egui::Response {
    let size = Vec2::new(28.0, 15.0);
    let (rect, mut resp) = ui.allocate_exact_size(size, Sense::click());
    if resp.clicked() {
        *on = !*on;
        resp.mark_changed();
    }
    let t = ui.ctx().animate_bool_responsive(resp.id, *on);
    let lerp = |a: Color32, b: Color32| {
        let mix = |x: u8, y: u8| (f32::from(x) + (f32::from(y) - f32::from(x)) * t).round() as u8;
        Color32::from_rgb(mix(a.r(), b.r()), mix(a.g(), b.g()), mix(a.b(), b.b()))
    };
    let track_off = if resp.hovered() {
        Color32::from_rgb(68, 73, 82)
    } else {
        Color32::from_rgb(54, 58, 66)
    };
    let track_on = if resp.hovered() {
        Color32::from_rgb(86, 158, 248)
    } else {
        Color32::from_rgb(66, 138, 232)
    };
    let thumb_off = Color32::from_rgb(150, 158, 170);
    let thumb_on = Color32::from_rgb(26, 30, 38);

    let radius = rect.height() * 0.5;
    ui.painter().rect_filled(
        rect,
        CornerRadius::same(radius.round() as u8),
        lerp(track_off, track_on),
    );
    let pad = 2.0;
    let thumb_r = radius - pad;
    let cx = egui::lerp((rect.left() + radius)..=(rect.right() - radius), t);
    ui.painter().circle_filled(
        Pos2::new(cx, rect.center().y),
        thumb_r,
        lerp(thumb_off, thumb_on),
    );
    resp
}

/// Channel selector buttons: grey (all / master), R, G, B.
/// When `All` (`0`) is selected, all four buttons highlight in blue (TC-08, screenshot 15).
fn channel_buttons(ui: &mut egui::Ui, sel: &mut usize) {
    ui.horizontal(|ui| {
        for (i, c) in CHANNEL_COLORS.iter().enumerate() {
            let (rect, resp) = ui.allocate_exact_size(Vec2::new(22.0, 18.0), Sense::click());
            ui.painter()
                .rect_filled(rect.shrink(3.0), CornerRadius::same(2), *c);
            if *sel == i || (*sel == 0 && i > 0) {
                ui.painter().rect_stroke(
                    rect,
                    CornerRadius::same(3),
                    Stroke::new(1.5, Color32::from_rgb(90, 160, 255)),
                    StrokeKind::Inside,
                );
            }
            let tip = ["All channels", "Red", "Green", "Blue"][i];
            if resp.on_hover_text(tip).clicked() {
                *sel = i;
            }
        }
    });
}

/// Two-state letter toggle placed beside a slider (e.g. Midtone `N`/`L`, Saturation `A`/`C`) in a panel row.
pub(super) struct ModeToggle<'a> {
    flag: &'a mut bool,
    when_false: &'static str,
    when_true: &'static str,
    /// Highlight subtly when in the non-default state (`flag != default_val`).
    default_val: bool,
    tip: &'static str,
}

/// Paint a compact 22×18 two-state letter toggle button (`N`/`L`, `A`/`C`).
fn mode_toggle_button(ui: &mut egui::Ui, t: ModeToggle<'_>) -> egui::Response {
    let text = if *t.flag { t.when_true } else { t.when_false };
    let non_default = *t.flag != t.default_val;
    let resp = ui
        .add_sized([22.0, 18.0], egui::Button::new(text).selected(non_default))
        .on_hover_text(t.tip);
    if resp.clicked() {
        *t.flag = !*t.flag;
    }
    resp
}

pub(super) fn slider_row_ex(
    ui: &mut egui::Ui,
    label: &str,
    v: &mut f32,
    range: std::ops::RangeInclusive<f32>,
    decimals: usize,
    toggle: Option<ModeToggle<'_>>,
) -> egui::Response {
    let default = if range.contains(&0.0) {
        0.0
    } else {
        *range.start()
    };
    slider_row_def(ui, label, v, range, default, decimals, toggle)
}

pub(super) fn slider_row_def(
    ui: &mut egui::Ui,
    label: &str,
    v: &mut f32,
    range: std::ops::RangeInclusive<f32>,
    default: f32,
    decimals: usize,
    toggle: Option<ModeToggle<'_>>,
) -> egui::Response {
    let sp = ui.spacing().item_spacing.x;
    let lbl_w = if ui.spacing().interact_size.y > 24.0 {
        90.0
    } else {
        80.0
    };
    let box_w = if ui.spacing().interact_size.y > 24.0 {
        52.0
    } else {
        44.0
    };
    ui.horizontal(|ui| {
        ui.add_sized([lbl_w, 20.0], egui::Label::new(label));
        if let Some(t) = toggle {
            mode_toggle_button(ui, t);
        } else {
            ui.allocate_exact_size(Vec2::new(22.0, 20.0), Sense::hover());
        }
        let slider_w = (ui.available_width() - box_w - sp - 6.0).max(56.0);
        ui.spacing_mut().slider_width = slider_w;
        let mut resp = ui.add(egui::Slider::new(v, range.clone()).show_value(false));
        let dbl = ui.input(|i| {
            i.pointer
                .button_double_clicked(egui::PointerButton::Primary)
        }) && resp.contains_pointer();
        if dbl {
            *v = default;
            resp.mark_changed();
        }
        if typed_f32(ui, ("sr", label), v, range, decimals, box_w) {
            resp.mark_changed();
        }
        resp
    })
    .inner
}

impl App {
    /// A docked panel. Header: collapse triangle, title; at the right, Reset, animated
    /// enable toggle, and Close (for closeable tools), or Reset in the upper-right corner
    /// for non-closeable panels with reset.
    #[allow(clippy::too_many_arguments)]
    fn panel(
        &mut self,
        ui: &mut egui::Ui,
        title: &str,
        enabled: Option<bool>,
        tool: bool,
        has_reset: bool,
        default_open: bool,
        body: impl FnOnce(&mut Self, &mut egui::Ui),
    ) -> HeaderEvents {
        let id = ui.make_persistent_id(title);
        let mut state = egui::collapsing_header::CollapsingState::load_with_default_open(
            ui.ctx(),
            id,
            default_open,
        );
        if let Some(open) = self.dock_open {
            state.set_open(open);
        }
        let mut ev = HeaderEvents::default();
        let mut en = enabled;
        let is_focused = tool && self.active_tool.is_some_and(|at| at.title() == title);
        let mut frame = egui::Frame::group(ui.style()).inner_margin(egui::Margin::same(4));
        if is_focused {
            frame = frame.stroke(Stroke::new(1.5, Color32::from_rgb(75, 155, 245)));
        }
        let panel_resp = frame.show(ui, |ui| {
            ui.set_width(ui.available_width());
            state
                .show_header(ui, |ui| {
                    if is_focused {
                        ui.label(
                            egui::RichText::new(title)
                                .strong()
                                .color(Color32::from_rgb(130, 195, 255)),
                        );
                    } else {
                        ui.strong(title);
                    }
                    if tool || has_reset {
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if tool {
                                if icon_small(
                                    ui,
                                    Icon::Cancel,
                                    "Close (the tool no longer applies to this frame)",
                                )
                                .clicked()
                                {
                                    ev.closed = true;
                                }
                                if let Some(e) = en.as_mut() {
                                    toggle_switch(ui, e)
                                        .on_hover_text("Use this tool on the active frame");
                                }
                            }
                            if has_reset
                                && icon_small(ui, Icon::Reset, "Reset values to default").clicked()
                            {
                                ev.reset = true;
                            }
                            if title == "Scan Dimensions" || title == "Image Dimensions" {
                                if icon_small(
                                    ui,
                                    Icon::Info,
                                    "Info: report of the active frame's settings",
                                )
                                .clicked()
                                {
                                    ev.info = true;
                                }
                                let r = icon_small(ui, Icon::FrameSet, "Load a saved frame set");
                                egui::Popup::menu(&r).show(|ui| {
                                    if self.framesets.is_empty() {
                                        ui.weak("No saved frame sets");
                                    } else {
                                        for name in self.framesets.clone() {
                                            if ui.button(&name).clicked() {
                                                ev.load_frameset = Some(name);
                                                ui.close();
                                            }
                                        }
                                    }
                                });
                            }
                        });
                    }
                })
                .body(|ui| body(self, ui));
        });
        if ui.input(|i| i.pointer.any_pressed()) && panel_resp.response.contains_pointer() {
            ev.focused = true;
        }
        if en != enabled {
            ev.enabled = en;
        }
        ev
    }

    /// Run `edit` on a copy of the active frame's settings; store it if it changed.
    pub(super) fn edit_settings(&mut self, edit: impl FnOnce(&mut FrameSettings)) -> bool {
        let mut s = self.settings().clone();
        edit(&mut s);
        if s != *self.settings() {
            *self.settings_mut() = s;
            true
        } else {
            false
        }
    }

    pub(super) fn left_column(&mut self, ui: &mut egui::Ui) {
        // four drop-down buttons: Holder, image type, color depth, Frame. An opened file
        // has no holder, and an ordinary one no Frame (ui spec §5g).
        let kind = self.source_kind();
        let show_holder = !kind.is_file();
        let show_frame = kind != SourceKind::File;
        ui.horizontal(|ui| {
            let sp = ui.spacing().item_spacing.x;
            let n = 2.0 + f32::from(u8::from(show_holder)) + f32::from(u8::from(show_frame));
            let w = ((ui.available_width() - (n - 1.0) * sp) / n).max(52.0);
            if show_holder {
                let font = FontId::proportional(11.0);
                let full = self.holder.label().to_owned();
                let text = ui.painter().layout_no_wrap(full, font, Color32::WHITE);
                let label = if text.size().x + 4.0 <= w {
                    self.holder.label()
                } else {
                    self.holder.short_label()
                };
                let r = self.icon_button(ui, Icon::Holder, label, w);
                egui::Popup::menu(&r).show(|ui| self.holder_menu(ui));
            }
            let r = self.icon_button(ui, Icon::ImageType, self.settings().image_type.label(), w);
            egui::Popup::menu(&r).show(|ui| self.type_menu(ui));
            let r = self.icon_button(ui, Icon::Depth, self.settings().depth.label(), w);
            egui::Popup::menu(&r).show(|ui| self.depth_menu(ui));
            if show_frame {
                let r = self.icon_button(ui, Icon::Frame, "Frame", w);
                egui::Popup::menu(&r).show(|ui| self.frame_menu(ui));
            }
        });
        ui.separator();

        egui::Panel::bottom("scanner_status")
            .resizable(false)
            .show(ui, |ui| self.scanner_status(ui));

        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                let prev_eff_ppi = self.output.effective_ppi();
                // Image Dimensions on an opened file (ui spec §5g)
                let dims_title = if kind.is_file() {
                    "Image Dimensions"
                } else {
                    "Scan Dimensions"
                };
                let ev = self.panel(ui, dims_title, None, false, true, true, |a, ui| {
                    a.scan_dimensions(ui)
                });
                if self.output.effective_ppi() != prev_eff_ppi
                    && self.zoom_cache.is_some()
                    && self.source.as_ref().is_some_and(|s| s.from_scanner)
                {
                    self.dirty = true;
                }
                if ev.focused {
                    self.cancel_interactive_modes();
                }
                if let Some(fs_name) = ev.load_frameset {
                    self.apply_frameset(&fs_name);
                }
                if ev.info {
                    self.show_info = true;
                }
                if ev.reset {
                    let def = Output::default();
                    let fdef = FrameSettings::default();
                    // an opened file keeps its own resolution (ui spec §5g)
                    if !kind.is_file() {
                        self.output.ppi = def.ppi;
                        self.output.zoom_pct = def.zoom_pct;
                    }
                    self.output.embed_profile = def.embed_profile;
                    let s = self.settings_mut();
                    s.file_type = fdef.file_type;
                    s.jpeg_quality = fdef.jpeg_quality;
                    s.depth = fdef.depth;
                    self.dim_unit = 0;
                    self.ppi_unit_ppcm = false;
                    self.dirty = true;
                }
                // Docked Job Manager panel: visible whenever more than 1 frame is present.
                if self.frames.len() > 1 {
                    let ev = self.panel(ui, "Job Manager", None, false, false, true, |a, ui| {
                        a.job_manager_panel(ui)
                    });
                    if ev.focused {
                        self.cancel_interactive_modes();
                    }
                }
                // The Densitometer's functions moved to the Loupe and the preview status bar
                // (ui spec §5a). The Navigator starts collapsed (TC-10, screenshot 01). An
                // ordinary opened file has no Navigator (ui spec §5g).
                if kind != SourceKind::File {
                    let ev = self.panel(ui, "Navigator", None, false, false, false, |a, ui| {
                        a.navigator(ui)
                    });
                    if ev.focused {
                        self.cancel_interactive_modes();
                    }
                }
                if self.settings().image_type == ImageType::Negative {
                    let ev = self.panel(ui, "Negative", None, false, true, true, |a, ui| {
                        a.negative_panel(ui)
                    });
                    if ev.focused {
                        self.cancel_interactive_modes();
                    }
                    if ev.reset {
                        self.settings_mut().reset_negative();
                        self.refresh_negative_levels();
                    }
                }
                if self.settings().image_type != ImageType::Negative && !self.active_is_raw() {
                    let ev = self.panel(ui, "Slide Film", None, false, true, true, |a, ui| {
                        a.slide_film_panel(ui)
                    });
                    if ev.focused {
                        self.cancel_interactive_modes();
                    }
                    if ev.reset {
                        self.settings_mut().reset_slide_film();
                    }
                }
                let ev = self.panel(ui, "Picture Settings", None, false, true, true, |a, ui| {
                    a.picture_settings(ui)
                });
                if ev.focused {
                    self.cancel_interactive_modes();
                }
                if ev.reset {
                    self.settings_mut().reset_picture();
                }
                // the Shadow Recovery tool was retired for the Picture Settings Shadows
                // slider; frames saved with it no longer show it
                for t in self.settings().tools.clone() {
                    // retired tool; and the Input Histogram is hidden for RAW scans (it
                    // stays in the list and returns when the frame is no longer RAW)
                    if t == Tool::Shadows || !self.tool_available(t) {
                        continue;
                    }
                    let reveal = matches!(self.reveal_tool, Some((r, _)) if r == t);
                    if reveal {
                        // expand it if it was collapsed (same id as `panel` uses)
                        let id = ui.make_persistent_id(t.title());
                        let mut st =
                            egui::collapsing_header::CollapsingState::load_with_default_open(
                                ui.ctx(),
                                id,
                                true,
                            );
                        st.set_open(true);
                        st.store(ui.ctx());
                    }
                    let top = ui.cursor().min.y;
                    let ir_disabled_for_raw_ir = t == Tool::IrDust
                        && self.settings().depth == Depth::Raw48Ir
                        && self.settings().file_type.supports_raw();
                    let enabled = if ir_disabled_for_raw_ir {
                        None
                    } else {
                        Some(self.settings().enabled(t))
                    };
                    let ev = self.panel(
                        ui,
                        t.title(),
                        enabled,
                        true,
                        !ir_disabled_for_raw_ir,
                        true,
                        |a, ui| a.tool_body(t, ui),
                    );
                    if reveal {
                        let rect = egui::Rect::from_x_y_ranges(
                            ui.max_rect().x_range(),
                            top..=ui.cursor().min.y,
                        );
                        ui.scroll_to_rect(rect, None);
                        if let Some((_, n)) = self.reveal_tool.as_mut() {
                            *n = n.saturating_sub(1);
                            if *n == 0 {
                                self.reveal_tool = None;
                            } else {
                                ui.ctx().request_repaint();
                            }
                        }
                    }
                    if ev.focused {
                        self.focus_tool(t);
                    }
                    if let Some(e) = ev.enabled {
                        self.settings_mut().set_enabled(t, e);
                        if !e {
                            self.on_tool_deactivated(t);
                        }
                    }
                    if ev.reset {
                        self.settings_mut().reset(t);
                    }
                    if ev.closed {
                        self.close_tool(t);
                    }
                }
            });
        self.dock_open = None;
    }

    /// Clear any active canvas interaction mode tied to `t` when `t` is disabled or closed.
    fn on_tool_deactivated(&mut self, t: Tool) {
        self.on_tool_deactivated_app(t);
    }

    /// Docked Job Manager panel (visible when `frames.len() > 1`), unified with Batch Scan.
    fn job_manager_panel(&mut self, ui: &mut egui::Ui) {
        let total = self.frames.len();
        let queued_n = self.frames.iter().filter(|f| f.queued).count();
        ui.horizontal(|ui| {
            ui.weak(format!("{queued_n} of {total} queued"));
            if ui.add(small_btn(touch(ui), "All")).clicked() {
                for f in &mut self.frames {
                    f.queued = true;
                }
            }
            if ui.add(small_btn(touch(ui), "None")).clicked() {
                for f in &mut self.frames {
                    f.queued = false;
                }
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                // Batch Save on a full-bed file; none on an ordinary file (ui spec §5g)
                if self.batch_offered()
                    && ui
                        .add_enabled(
                            queued_n > 0 && !self.busy,
                            small_btn(touch(ui), format!("{} ({queued_n})", self.batch_label())),
                        )
                        .clicked()
                {
                    self.show_batch_dialog = true;
                }
                // Frame Naming next to Batch Scan: the same settings as Options ▸ Frame
                // Naming, in a popup (ui-layout spec, "Job Manager header")
                let r = icon_small(ui, Icon::FrameNaming, "Frame Naming");
                egui::Popup::menu(&r)
                    .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
                    .show(|ui| {
                        ui.strong("Frame Naming");
                        ui.add_space(4.0);
                        let changed = egui::Grid::new("jm_naming")
                            .num_columns(2)
                            .spacing([12.0, 8.0])
                            .show(ui, |ui| self.naming_fields(ui))
                            .inner;
                        if changed {
                            self.save_all_state();
                        }
                    });
            });
        });
        ui.add_space(3.0);
        let mut swap_pair: Option<(usize, usize)> = None;
        let mut select_idx: Option<usize> = None;
        // no jumping to another frame (or reordering) while a zoom prescan is running
        let locked = self.zoom_prescan_running();
        let wait = |r: egui::Response| {
            if locked {
                r.on_disabled_hover_text("Wait for the zoom prescan to finish")
            } else {
                r
            }
        };
        for i in 0..total {
            ui.horizontal(|ui| {
                ui.checkbox(&mut self.frames[i].queued, "");
                let is_active = i == self.active;
                let label = format!(
                    "{}. {}  ({}, {})",
                    i + 1,
                    self.frames[i].name,
                    self.frames[i].settings.file_types_label(),
                    self.frames[i].settings.depth.label()
                );
                if wait(ui.add_enabled(!locked, egui::Button::selectable(is_active, label)))
                    .clicked()
                {
                    select_idx = Some(i);
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    // fingertip-sized in Touchscreen Mode (ui spec §5e)
                    let arrow_min = if touch(ui) {
                        Vec2::new(26.0, 22.0)
                    } else {
                        Vec2::ZERO
                    };
                    let arrow = |t: &'static str| egui::Button::new(t).small().min_size(arrow_min);
                    if wait(ui.add_enabled(!locked && i + 1 < total, arrow("↓"))).clicked() {
                        swap_pair = Some((i, i + 1));
                    }
                    if wait(ui.add_enabled(!locked && i > 0, arrow("↑"))).clicked() {
                        swap_pair = Some((i, i - 1));
                    }
                });
            });
        }
        if let Some(i) = select_idx
            && i != self.active
        {
            if self.zoom_rect.is_some() {
                self.active = i;
                self.cancel_interactive_modes();
                self.zoom_to_active_frame();
            } else {
                self.select_active(i);
            }
        }
        if let Some((a, b)) = swap_pair {
            self.frames.swap(a, b);
            if self.active == a {
                self.active = b;
            } else if self.active == b {
                self.active = a;
            }
        }
    }

    fn scan_dimensions(&mut self, ui: &mut egui::Ui) {
        const RES_PRESETS: &[(&str, u32)] = &[
            ("300 ppi (Print)", 300),
            ("600 ppi", 600),
            ("1200 ppi", 1200),
            ("2400 ppi (Film)", 2400),
            ("3200 ppi", 3200),
            ("4800 ppi", 4800),
            ("6400 ppi (Max)", 6400),
        ];

        let mut flip_orient = false;
        let mut apply_preset_orient: Option<(usize, bool)> = None;
        egui::Grid::new("scan_dims").num_columns(2).show(ui, |ui| {
            // Per-frame filename & file type following the active frame
            ui.label("Name");
            ui.horizontal(|ui| {
                ui.add(
                    egui::TextEdit::singleline(&mut self.frames[self.active].name)
                        .desired_width(140.0),
                );
                let cur_ft = self.settings().file_type;
                egui::ComboBox::from_id_salt(("ftype", self.active))
                    .selected_text(cur_ft.label())
                    .width(64.0)
                    .show_ui(ui, |ui| {
                        for ft in FileType::ALL {
                            if ui.selectable_label(cur_ft == ft, ft.label()).clicked()
                                && self.settings_mut().set_file_type(ft)
                            {
                                self.dirty = true;
                            }
                        }
                    });
            });
            ui.end_row();
            // the second format sits on its own row so the Name field keeps its full width
            ui.label("Second File");
            ui.horizontal(|ui| {
                let mut on = self.settings().second_file_type.is_some();
                let text = if on {
                    "Also save as"
                } else {
                    "Also save in a second format"
                };
                if ui
                    .checkbox(&mut on, text)
                    .on_hover_text(
                        "Saves the same scan a second time in another format, without \
                         scanning again. JPEG is always 8-bit.",
                    )
                    .changed()
                {
                    let s = self.settings_mut();
                    // default to JPEG (or the first format offered)
                    s.second_file_type = on
                        .then(|| {
                            let c = s.second_choices();
                            c.iter()
                                .copied()
                                .find(|&f| f == FileType::Jpeg)
                                .or(c.first().copied())
                        })
                        .flatten();
                    self.dirty = true;
                }
                if let Some(cur2) = self.settings().second_file_type {
                    let choices = self.settings().second_choices();
                    let first = self.settings().file_type;
                    egui::ComboBox::from_id_salt(("ftype2", self.active))
                        .selected_text(cur2.label())
                        .width(64.0)
                        .show_ui(ui, |ui| {
                            // every other format is listed; those that cannot hold HDR RAW
                            // data are greyed out with the reason, rather than missing
                            for ft in FileType::ALL.into_iter().filter(|&f| f != first) {
                                let ok = choices.contains(&ft);
                                if ui
                                    .add_enabled(
                                        ok,
                                        egui::Button::selectable(cur2 == ft, ft.label()),
                                    )
                                    .on_disabled_hover_text(format!(
                                        "{} cannot hold RAW data. Choose a color depth without \
                                         RAW (such as 48 Bit) to save a second file as {}.",
                                        ft.label(),
                                        ft.label()
                                    ))
                                    .clicked()
                                {
                                    self.settings_mut().second_file_type = Some(ft);
                                    self.dirty = true;
                                }
                            }
                        })
                        .response
                        .on_hover_text("Second file format: the same scan saved again");
                }
            });
            ui.end_row();
            if self.settings().file_type == FileType::Jpeg
                || self.settings().second() == Some(FileType::Jpeg)
            {
                ui.label("Quality");
                ui.horizontal(|ui| {
                    let mut q = f32::from(self.settings().jpeg_quality);
                    let sw = (ui.available_width() - 52.0).max(80.0);
                    ui.spacing_mut().slider_width = sw;
                    ui.add(egui::Slider::new(&mut q, 50.0..=100.0).show_value(false));
                    typed_f32(ui, ("jpeg_q", self.active), &mut q, 50.0..=100.0, 0, 40.0);
                    self.settings_mut().jpeg_quality = q.round().clamp(50.0, 100.0) as u8;
                });
                ui.end_row();
            }
            ui.label("Path");
            ui.horizontal(|ui| {
                let mut p = self.output.folder.display().to_string();
                ui.add(
                    egui::TextEdit::singleline(&mut p)
                        .desired_width(170.0)
                        .interactive(false),
                );
                if icon_small(ui, Icon::Folder, "Choose folder").clicked()
                    && let Some(d) = rfd::FileDialog::new().pick_folder()
                {
                    self.output.folder = d;
                }
            });
            ui.end_row();
            // Format preset + Portrait / Landscape icon toggles (TC-07, screenshot 08)
            ui.label("Format");
            ui.horizontal(|ui| {
                let (in_w_in, in_h_in) = self.active_frame_inches();
                let (in_w_mm, in_h_mm) = (in_w_in * 25.4, in_h_in * 25.4);
                let is_square = (in_w_in - in_h_in).abs() < 0.01;
                let is_portrait = if is_square {
                    self.dim_portrait
                } else {
                    in_h_in > in_w_in
                };
                let bed = self.source_inches();
                let swaps = self.orientation.swaps();
                let (disp_bed_w, disp_bed_h) = if swaps { (bed.1, bed.0) } else { bed };
                // Match closest physical preset (or uniformly bed-fitted preset) within ±5 %
                // the built-in formats, then the sizes the user added (ui-layout spec, "Format")
                let formats = self.format_list();
                let sizes: Vec<(f32, f32)> = formats.iter().map(|f| (f.1, f.2)).collect();
                let n_builtin = FORMAT_PRESETS.len();
                let matched_idx = match_format_preset(
                    &sizes,
                    in_w_mm,
                    in_h_mm,
                    is_portrait,
                    disp_bed_w,
                    disp_bed_h,
                );
                let fmt_text = matched_idx
                    .map(|i| formats[i].0.clone())
                    .unwrap_or_else(|| "Custom".into());
                let mut remove: Option<usize> = None;
                egui::ComboBox::from_id_salt("dim_fmt")
                    .selected_text(fmt_text)
                    .width(146.0)
                    .show_ui(ui, |ui| {
                        let _ = ui.selectable_label(matched_idx.is_none(), "Custom");
                        for (idx, (label, _, _)) in formats.iter().enumerate() {
                            if idx == n_builtin {
                                ui.separator();
                            }
                            let picked = if idx < n_builtin {
                                ui.selectable_label(matched_idx == Some(idx), label)
                                    .clicked()
                            } else {
                                // an added size: pick it, or remove it with the ✕ beside it
                                ui.horizontal(|ui| {
                                    let r = ui.selectable_label(matched_idx == Some(idx), label);
                                    if icon_small(ui, Icon::Cancel, "Remove this frame size")
                                        .clicked()
                                    {
                                        remove = Some(idx - n_builtin);
                                    }
                                    r.clicked()
                                })
                                .inner
                            };
                            if picked {
                                apply_preset_orient = Some((idx, is_portrait));
                            }
                        }
                        ui.separator();
                        if ui
                            .selectable_label(false, "Add Frame Size…")
                            .on_hover_text("Add a frame size of your own to this list")
                            .clicked()
                        {
                            // start from the active frame's size, to the nearest 0.5 mm
                            let half = |v: f32| (v * 2.0).round() / 2.0;
                            self.add_format = Some(crate::state::CustomFormat {
                                label: String::new(),
                                width_mm: half(in_w_mm),
                                height_mm: half(in_h_mm),
                            });
                        }
                    });
                if let Some(i) = remove {
                    let f = self.custom_formats.remove(i);
                    self.status = format!("Removed frame size \"{}\".", f.label);
                    self.save_all_state();
                }
                if icon_toggle(ui, Icon::Portrait, is_portrait, "Portrait orientation").clicked() {
                    self.dim_portrait = true;
                    if let Some(idx) = matched_idx {
                        apply_preset_orient = Some((idx, true));
                    } else if !is_square && in_w_in > in_h_in {
                        flip_orient = true;
                    }
                }
                if icon_toggle(ui, Icon::Landscape, !is_portrait, "Landscape orientation").clicked()
                {
                    self.dim_portrait = false;
                    if let Some(idx) = matched_idx {
                        apply_preset_orient = Some((idx, false));
                    } else if !is_square && in_h_in > in_w_in {
                        flip_orient = true;
                    }
                }
            });
            ui.end_row();
            // Per-frame aspect-ratio lock
            ui.label("Aspect");
            ui.horizontal(|ui| {
                use crate::state::AspectLock;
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
                let cur_lock = self.settings().aspect_lock;
                let mut picked: Option<AspectLock> = None;
                let choices: [AspectLock; 13] = [
                    AspectLock::Free,
                    AspectLock::AsShot,
                    AspectLock::Original(cur_aspect),
                    AspectLock::Custom(
                        match cur_lock {
                            AspectLock::Custom(w, _) => w,
                            _ => 3.0,
                        },
                        match cur_lock {
                            AspectLock::Custom(_, h) => h,
                            _ => 2.0,
                        },
                    ),
                    AspectLock::R1x1,
                    AspectLock::R2x1,
                    AspectLock::R3x2,
                    AspectLock::R4x3,
                    AspectLock::R5x4,
                    AspectLock::R7x5,
                    AspectLock::R11x8_5,
                    AspectLock::R16x9,
                    AspectLock::R16x10,
                ];
                egui::ComboBox::from_id_salt("dim_aspect_lock")
                    .selected_text(cur_lock.label())
                    .width(96.0)
                    .show_ui(ui, |ui| {
                        for c in choices {
                            let selected =
                                std::mem::discriminant(&cur_lock) == std::mem::discriminant(&c);
                            if ui.selectable_label(selected, c.label()).clicked() {
                                picked = Some(c);
                            }
                        }
                    });
                if let AspectLock::Custom(mut cw, mut ch) = cur_lock {
                    let mut changed = false;
                    changed |= typed_f32(ui, "aspect_cw", &mut cw, 0.1..=100.0, 1, 34.0);
                    ui.label(":");
                    changed |= typed_f32(ui, "aspect_ch", &mut ch, 0.1..=100.0, 1, 34.0);
                    if changed {
                        picked = Some(AspectLock::Custom(cw, ch));
                    }
                }
                if let Some(lock) = picked {
                    self.settings_mut().aspect_lock = lock;
                    if let Some(target_ratio) = lock.ratio(src_aspect, frame_portrait) {
                        let (nw_in, nh_in) = if in_w_in / in_h_in.max(1e-6) > target_ratio {
                            (in_h_in * target_ratio, in_h_in)
                        } else {
                            (in_w_in, in_w_in / target_ratio)
                        };
                        let r = self.frames[self.active].rect;
                        let bounds = self.zoom_rect.unwrap_or([0.0, 0.0, 1.0, 1.0]);
                        self.frames[self.active].rect =
                            set_frame_display_inches_in_bounds(r, nw_in, nh_in, bed, swaps, bounds);
                        self.refresh_negative_levels();
                    }
                    self.dirty = true;
                }
            });
            ui.end_row();
            if self.source_kind().is_file() {
                // an opened file: its size and resolution, read-only (ui spec §5g)
                self.image_dimension_rows(ui);
            } else {
                // Preset resolution + typed PPI/PPCM box (TC-07, screenshot 08)
                ui.label("Resolution");
                ui.horizontal(|ui| {
                    egui::ComboBox::from_id_salt("res_preset")
                        .selected_text(format!("{} ppi", self.output.ppi))
                        .width(92.0)
                        .show_ui(ui, |ui| {
                            for &(label, ppi) in RES_PRESETS {
                                if !self.source_kind().is_file()
                                    && ppi > self.scanner_caps().max_ppi
                                {
                                    continue;
                                }
                                ui.selectable_value(&mut self.output.ppi, ppi, label);
                            }
                        });
                    let mut shown_res = if self.ppi_unit_ppcm {
                        (self.output.ppi as f32 / 2.54).round().max(1.0) as u32
                    } else {
                        self.output.ppi
                    };
                    if typed_u32(ui, "dim_ppi_box", &mut shown_res, 20..=12800, 48.0) {
                        self.output.ppi = if self.ppi_unit_ppcm {
                            (shown_res as f32 * 2.54).round().clamp(50.0, 12800.0) as u32
                        } else {
                            shown_res.clamp(50, 12800)
                        };
                    }
                    egui::ComboBox::from_id_salt("ppi_unit")
                        .selected_text(if self.ppi_unit_ppcm { "ppcm" } else { "ppi" })
                        .width(48.0)
                        .show_ui(ui, |ui| {
                            ui.selectable_value(&mut self.ppi_unit_ppcm, false, "ppi");
                            ui.selectable_value(&mut self.ppi_unit_ppcm, true, "ppcm");
                        });
                });
                ui.end_row();
                // the same value as a slider over the listed resolutions, file size beside it
                ui.label("");
                ui.horizontal(|ui| {
                    let mut idx = OUTPUT_PPI
                        .iter()
                        .position(|&r| r >= self.output.ppi)
                        .unwrap_or(OUTPUT_PPI.len() - 1);
                    if ui
                        .add(
                            egui::Slider::new(&mut idx, 0..=OUTPUT_PPI.len() - 1).show_value(false),
                        )
                        .changed()
                    {
                        self.output.ppi = OUTPUT_PPI[idx];
                    }
                    if let Some((w, h, uncomp, est, is_est)) = self.output_size() {
                        let txt = if is_est {
                            format!("~{}", human_mib(est))
                        } else {
                            human_mib(uncomp)
                        };
                        let tip = if is_est {
                            format!("{w} × {h} pixels (uncompressed: {})", human_mib(uncomp))
                        } else {
                            format!("{w} × {h} pixels")
                        };
                        ui.weak(txt).on_hover_text(tip);
                    }
                });
                ui.end_row();
            }
        });
        if let Some((idx, portrait)) = apply_preset_orient
            && let Some((_, short_mm, long_mm)) = self.format_list().get(idx).cloned()
        {
            let (disp_w_mm, disp_h_mm) = if portrait {
                (short_mm, long_mm)
            } else {
                (long_mm, short_mm)
            };
            let bed = self.source_inches();
            let swaps = self.orientation.swaps();
            let r = self.frames[self.active].rect;
            let bounds = self.zoom_rect.unwrap_or([0.0, 0.0, 1.0, 1.0]);
            self.frames[self.active].rect = set_frame_display_inches_in_bounds(
                r,
                disp_w_mm / 25.4,
                disp_h_mm / 25.4,
                bed,
                swaps,
                bounds,
            );
            self.refresh_negative_levels();
        } else if flip_orient {
            self.do_action(Action::FlipOrientation, &ui.ctx().clone());
        }
        // Expert Settings: editable Input / Zoom % / Output dimensions + Unit selector
        // in Scan Dimensions. An opened file is
        // saved at its own resolution, so it has none (ui spec §5g).
        if self.source_kind().is_file() {
            ui.checkbox(&mut self.output.embed_profile, "Embed color profile");
            return;
        }
        egui::CollapsingHeader::new("Expert Settings")
            .default_open(false)
            .show(ui, |ui| {
                const DIM_UNITS: [&str; 4] = ["mm", "cm", "inch", "pixel"];
                let dim_unit = self.dim_unit;
                let (in_w_in, in_h_in) = self.active_frame_inches();
                let to_unit = |inches: f32, ppi: u32| match dim_unit {
                    0 => inches * 25.4,
                    1 => inches * 2.54,
                    2 => inches,
                    _ => inches * ppi as f32,
                };
                let from_unit = |val: f32, ppi: u32| match dim_unit {
                    0 => val / 25.4,
                    1 => val / 2.54,
                    2 => val,
                    _ => val / ppi.max(1) as f32,
                };
                let dec = if dim_unit == 3 { 0 } else { 2 };
                let mut in_w = to_unit(in_w_in, self.output.ppi);
                let mut in_h = to_unit(in_h_in, self.output.ppi);
                let mut zoom_w = self.output.zoom_pct;
                let mut zoom_h = self.output.zoom_pct;
                let mut out_w = to_unit(in_w_in * (self.output.zoom_pct / 100.0), self.output.ppi);
                let mut out_h = to_unit(in_h_in * (self.output.zoom_pct / 100.0), self.output.ppi);
                let mut in_changed = false;
                let mut zoom_changed = None;
                let mut out_changed = None;

                egui::Grid::new("dim_expert")
                    .num_columns(5)
                    .spacing([6.0, 4.0])
                    .show(ui, |ui| {
                        ui.label("");
                        ui.weak("Input")
                            .on_hover_text("The size of the frame on the film or original");
                        ui.weak("Zoom %").on_hover_text(
                            "Enlarges the scan: 200 % gives twice as many pixels in each \
                             direction, 100 % is the chosen resolution",
                        );
                        ui.weak("Output").on_hover_text(
                            "The size of the saved picture at the chosen resolution. Changing it \
                             changes Zoom %",
                        );
                        ui.label("");
                        ui.end_row();

                        ui.label("Width");
                        in_changed |= typed_f32(
                            ui,
                            ("exp_in_w", self.active, self.dim_unit),
                            &mut in_w,
                            1.0..=50000.0,
                            dec,
                            56.0,
                        );
                        if typed_f32(
                            ui,
                            ("exp_zm_w", self.active),
                            &mut zoom_w,
                            10.0..=1600.0,
                            0,
                            44.0,
                        ) {
                            zoom_changed = Some(zoom_w);
                        }
                        if typed_f32(
                            ui,
                            ("exp_out_w", self.active, self.dim_unit),
                            &mut out_w,
                            1.0..=100000.0,
                            dec,
                            56.0,
                        ) {
                            out_changed = Some((out_w, in_w.max(1e-4)));
                        }
                        egui::ComboBox::from_id_salt("dim_unit")
                            .selected_text(DIM_UNITS[self.dim_unit])
                            .width(54.0)
                            .show_ui(ui, |ui| {
                                for (i, u) in DIM_UNITS.iter().enumerate() {
                                    ui.selectable_value(&mut self.dim_unit, i, *u);
                                }
                            });
                        ui.end_row();

                        ui.label("Height");
                        in_changed |= typed_f32(
                            ui,
                            ("exp_in_h", self.active, self.dim_unit),
                            &mut in_h,
                            1.0..=50000.0,
                            dec,
                            56.0,
                        );
                        if typed_f32(
                            ui,
                            ("exp_zm_h", self.active),
                            &mut zoom_h,
                            10.0..=1600.0,
                            0,
                            44.0,
                        ) {
                            zoom_changed = Some(zoom_h);
                        }
                        if typed_f32(
                            ui,
                            ("exp_out_h", self.active, self.dim_unit),
                            &mut out_h,
                            1.0..=100000.0,
                            dec,
                            56.0,
                        ) {
                            out_changed = Some((out_h, in_h.max(1e-4)));
                        }
                        ui.label("");
                        ui.end_row();
                    });

                if in_changed {
                    let new_w_in = from_unit(in_w, self.output.ppi);
                    let new_h_in = from_unit(in_h, self.output.ppi);
                    let bed = self.source_inches();
                    let swaps = self.orientation.swaps();
                    let r = self.frames[self.active].rect;
                    let bounds = self.zoom_rect.unwrap_or([0.0, 0.0, 1.0, 1.0]);
                    self.frames[self.active].rect = set_frame_display_inches_in_bounds(
                        r, new_w_in, new_h_in, bed, swaps, bounds,
                    );
                    if (new_w_in - new_h_in).abs() >= 0.01 {
                        self.dim_portrait = new_h_in > new_w_in;
                    }
                    self.refresh_negative_levels();
                } else if let Some(z) = zoom_changed {
                    self.output.zoom_pct = z.clamp(10.0, 1600.0);
                } else if let Some((new_out, cur_in)) = out_changed {
                    self.output.zoom_pct = ((new_out / cur_in) * 100.0).clamp(10.0, 1600.0);
                }
            });
        ui.checkbox(&mut self.output.embed_profile, "Embed color profile");
    }

    /// Image Dimensions on an opened file (ui spec §5g): the image's pixel size,
    /// resolution and physical size, and the active frame's output, as text. Nothing here
    /// can be changed: a file is saved at its own resolution.
    fn image_dimension_rows(&mut self, ui: &mut egui::Ui) {
        let Some(src) = self.source.as_ref() else {
            return;
        };
        let (mut w, mut h) = (src.full.width(), src.full.height());
        if self.orientation.swaps() {
            std::mem::swap(&mut w, &mut h);
        }
        let dpi = src.dpi.max(1);
        let full_bed = src.full_bed.is_some();
        ui.label("Image");
        ui.label(format!("{w} × {h} px"))
            .on_hover_text(if full_bed {
                "The whole scan area, as saved; frames are cut from it"
            } else {
                "The opened image's size in pixels"
            });
        ui.end_row();
        ui.label("Resolution");
        let res = if self.ppi_unit_ppcm {
            format!("{} ppcm", (dpi as f32 / 2.54).round())
        } else {
            format!("{dpi} ppi")
        };
        ui.label(res)
            .on_hover_text("The file's own resolution; frames are saved at it");
        ui.end_row();
        let (win, hin) = (w as f32 / dpi as f32, h as f32 / dpi as f32);
        let size = match self.dim_unit {
            1 => format!("{:.2} × {:.2} cm", win * 2.54, hin * 2.54),
            2 => format!("{win:.2} × {hin:.2} in"),
            _ => format!("{:.1} × {:.1} mm", win * 25.4, hin * 25.4),
        };
        ui.label("Size");
        ui.label(size);
        ui.end_row();
        if let Some((mut ow, mut oh, uncomp, est, is_est)) = self.output_size() {
            if self.orientation.swaps() {
                std::mem::swap(&mut ow, &mut oh);
            }
            ui.label("Output");
            let txt = if is_est {
                format!("{ow} × {oh} px, ~{}", human_mib(est))
            } else {
                format!("{ow} × {oh} px, {}", human_mib(uncomp))
            };
            ui.label(txt)
                .on_hover_text("The active frame as it will be saved");
            ui.end_row();
        }
    }

    /// Physical (width, height) of the active frame in inches in display orientation.
    pub(super) fn active_frame_inches(&self) -> (f32, f32) {
        let f = &self.frames[self.active];
        let (rw, rh) = ((f.rect[2] - f.rect[0]).abs(), (f.rect[3] - f.rect[1]).abs());
        let (aw, ah) = self.source_inches();
        let (w, h) = (rw * aw, rh * ah);
        if self.orientation.swaps() {
            (h, w)
        } else {
            (w, h)
        }
    }

    /// Output size of the active frame: `(w, h, uncompressed_bytes, estimated_bytes, is_estimated)`
    /// accounting for depth, file format, and TIFF/DNG compression preference.
    fn output_size(&self) -> Option<(u32, u32, f64, f64, bool)> {
        let src = self.source.as_ref()?;
        let f = &self.frames[self.active];
        let (_, _, w, h) = f.pixels(src.full.width(), src.full.height());
        let k = self.output.effective_ppi() as f32 / src.dpi as f32;
        let (ow, oh) = ((w as f32 * k).round() as u32, (h as f32 * k).round() as u32);
        let bpp = match f.settings.depth {
            Depth::Gray8 => 1.0,
            Depth::Gray16 | Depth::GrayRaw16 => 2.0,
            Depth::To24 => 3.0,
            Depth::Bits48 | Depth::Raw48 => 6.0,
            Depth::Raw48Ir => 8.0,
        };
        let uncomp = f64::from(ow) * f64::from(oh) * bpp;
        let factor = match f.settings.file_type {
            FileType::Tiff => match self.output.tiff_compression {
                crate::state::TiffCompPref::None => None,
                crate::state::TiffCompPref::Lzw => Some(0.78),
                crate::state::TiffCompPref::Deflate => Some(0.70),
            },
            FileType::Dng => match self.output.dng_compression {
                crate::state::DngCompPref::Uncompressed => None,
                crate::state::DngCompPref::LosslessJpeg => Some(0.75),
            },
            FileType::Png => Some(0.65),
            FileType::Jpeg => Some(0.12),
            FileType::Psd => None,
            FileType::Pdf => Some(0.65),
            FileType::Jpeg2000 => {
                let j = self.output.jp2;
                if j.lossless {
                    Some(0.55)
                } else {
                    match j.lossy {
                        crate::state::Jp2Lossy::Quality => Some(0.10),
                        crate::state::Jp2Lossy::Ratio => Some(1.0 / f64::from(j.ratio.max(1))),
                        crate::state::Jp2Lossy::Size => {
                            Some((f64::from(j.size_kb) * 1024.0 / uncomp.max(1.0)).min(1.0))
                        }
                    }
                }
            }
        };
        match factor {
            Some(c) => Some((ow, oh, uncomp, uncomp * c, true)),
            None => Some((ow, oh, uncomp, uncomp, false)),
        }
    }

    fn navigator(&mut self, ui: &mut egui::Ui) {
        let Some((tex_id, s)) = self.overview_tex_id_size() else {
            ui.weak("No preview.");
            return;
        };
        // As wide as the panel allows, up to 320 px tall, so a tall holder prescan still
        // gives frames big enough to click (ui spec §5c)
        let k = (ui.available_width() / s.x).min(320.0 / s.y);
        let size = s * k;
        let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
        ui.painter().image(
            tex_id,
            rect,
            Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
            Color32::WHITE,
        );
        let v = self.view_display_rect();
        let vr = Rect::from_min_max(
            rect.min + Vec2::new(v.min.x * rect.width(), v.min.y * rect.height()),
            rect.min + Vec2::new(v.max.x * rect.width(), v.max.y * rect.height()),
        );
        ui.painter().rect_stroke(
            vr,
            CornerRadius::ZERO,
            Stroke::new(1.5, Color32::YELLOW),
            StrokeKind::Middle,
        );
        // Frame outlines, the active one highlighted, so the frames read as click targets
        let to_nav = |d: Rect| {
            Rect::from_min_max(
                rect.min + Vec2::new(d.min.x * rect.width(), d.min.y * rect.height()),
                rect.min + Vec2::new(d.max.x * rect.width(), d.max.y * rect.height()),
            )
        };
        let frame_rects: Vec<Rect> = self
            .frames
            .iter()
            .map(|f| to_nav(self.display_rect_of(f.rect)))
            .collect();
        for (i, fr) in frame_rects.iter().enumerate() {
            let (w, col) = if i == self.active {
                (1.5, Color32::from_rgb(90, 160, 255))
            } else {
                (1.0, Color32::from_gray(170))
            };
            ui.painter().rect_stroke(
                *fr,
                CornerRadius::ZERO,
                Stroke::new(w, col),
                StrokeKind::Inside,
            );
        }
        if !resp.clicked() {
            return;
        }
        // Clicking a frame makes it active and shows it zoomed (ui spec §5c); the smallest
        // frame under the pointer wins where frames overlap. A click outside every frame
        // keeps the old behaviour: zoom in or out.
        let hit = resp.interact_pointer_pos().and_then(|p| {
            frame_rects
                .iter()
                .enumerate()
                .filter(|(_, r)| r.contains(p))
                .min_by(|a, b| a.1.area().total_cmp(&b.1.area()))
                .map(|(i, _)| i)
        });
        let Some(i) = hit else {
            self.toggle_zoom();
            return;
        };
        if self.zoom_prescan_running() {
            self.status = "Wait for the zoom prescan to finish before changing frames.".into();
            return;
        }
        if i == self.active && self.zoom_rect.is_some() && !self.zoom_dirty {
            return;
        }
        if i != self.active {
            self.active = i;
            self.cancel_interactive_modes();
        }
        self.zoom_to_active_frame();
    }

    /// Slide film color from the film's dye spectra (color adjust spec §3b).
    fn slide_film_panel(&mut self, ui: &mut egui::Ui) {
        let sdb = self.slide_db.clone();
        self.edit_settings(|s| {
            let mut vendors = vec![crate::state::SLIDE_VENDOR_NONE];
            vendors.extend(sdb.vendors());

            if s.slide_vendor.is_empty() || !vendors.contains(&s.slide_vendor.as_str()) {
                s.slide_vendor = crate::state::SLIDE_VENDOR_NONE.to_string();
            }
            let active = s.slide_vendor != crate::state::SLIDE_VENDOR_NONE;
            let types = if active {
                sdb.film_types(&s.slide_vendor)
            } else {
                Vec::new()
            };
            if active && !types.is_empty() && !types.contains(&s.slide_type.as_str()) {
                s.slide_type = types[0].to_string();
            }
            let isos = if active {
                sdb.isos(&s.slide_vendor, &s.slide_type)
            } else {
                Vec::new()
            };
            if active && !isos.is_empty() && !isos.contains(&s.slide_iso.as_str()) {
                s.slide_iso = isos[0].to_string();
            }

            egui::Grid::new("slide_film_grid")
                .num_columns(2)
                .show(ui, |ui| {
                    ui.label("Vendor");
                    egui::ComboBox::from_id_salt("slide_vendor")
                        .selected_text(s.slide_vendor.as_str())
                        .width(180.0)
                        .show_ui(ui, |ui| {
                            for &v in &vendors {
                                if ui
                                    .selectable_value(&mut s.slide_vendor, v.to_string(), v)
                                    .changed()
                                {
                                    if v == crate::state::SLIDE_VENDOR_NONE {
                                        s.slide_type.clear();
                                        s.slide_iso.clear();
                                    } else {
                                        let next_types = sdb.film_types(v);
                                        s.slide_type =
                                            next_types.first().copied().unwrap_or("").to_string();
                                        let next_isos = sdb.isos(v, &s.slide_type);
                                        s.slide_iso =
                                            next_isos.first().copied().unwrap_or("").to_string();
                                    }
                                }
                            }
                        });
                    ui.end_row();

                    let active = s.slide_vendor != crate::state::SLIDE_VENDOR_NONE;
                    ui.add_enabled_ui(active, |ui| {
                        ui.label("Type");
                    });
                    let types = if active {
                        sdb.film_types(&s.slide_vendor)
                    } else {
                        Vec::new()
                    };
                    ui.add_enabled_ui(active && !types.is_empty(), |ui| {
                        let type_text = if active { s.slide_type.as_str() } else { "—" };
                        egui::ComboBox::from_id_salt("slide_type")
                            .selected_text(type_text)
                            .width(180.0)
                            .show_ui(ui, |ui| {
                                for &t in &types {
                                    if ui
                                        .selectable_value(&mut s.slide_type, t.to_string(), t)
                                        .changed()
                                    {
                                        let next_isos = sdb.isos(&s.slide_vendor, t);
                                        s.slide_iso =
                                            next_isos.first().copied().unwrap_or("").to_string();
                                    }
                                }
                            });
                    });
                    ui.end_row();

                    ui.add_enabled_ui(active, |ui| {
                        ui.label("ISO/ASA");
                    });
                    let isos = if active {
                        sdb.isos(&s.slide_vendor, &s.slide_type)
                    } else {
                        Vec::new()
                    };
                    ui.add_enabled_ui(active && !isos.is_empty(), |ui| {
                        let iso_text = if active { s.slide_iso.as_str() } else { "—" };
                        egui::ComboBox::from_id_salt("slide_iso")
                            .selected_text(iso_text)
                            .width(180.0)
                            .show_ui(ui, |ui| {
                                for &iso in &isos {
                                    ui.selectable_value(&mut s.slide_iso, iso.to_string(), iso);
                                }
                            });
                    });
                    ui.end_row();
                });

            let active = s.slide_vendor != crate::state::SLIDE_VENDOR_NONE;
            ui.add_enabled_ui(active, |ui| {
                slider_row_def(
                    ui,
                    "Strength",
                    &mut s.slide_film_strength,
                    0.0..=100.0,
                    100.0,
                    0,
                    None,
                );
            });
        });
        ui.add_space(4.0);
        if ui
            .add(small_btn(touch(ui), "Slide Profile Editor…"))
            .on_hover_text(
                "View, tune, or create a custom slide film dye profile, saved to slides.filmdb in the ScannerCraft settings folder",
            )
            .clicked()
        {
            self.open_slide_profile_editor();
        }
    }

    fn negative_panel(&mut self, ui: &mut egui::Ui) {
        let mut remeasure = false;
        let mut note = None;
        let db = self.film_db.clone();
        // an ordinary opened file cannot be saved as color RAW
        let raw_color_ok = self.source_kind() != SourceKind::File;
        self.edit_settings(|s| {
            note = films::follow_depth(s, &db);
            remeasure |= note.is_some();
            let vendors = db.vendors(build::SCANNER_SOURCE);
            egui::Grid::new("neg").num_columns(2).show(ui, |ui| {
                ui.label("Vendor");
                egui::ComboBox::from_id_salt("neg_vendor")
                    .selected_text(s.neg_vendor.as_str())
                    .width(180.0)
                    .show_ui(ui, |ui| {
                        for &v in &vendors {
                            if ui.selectable_label(s.neg_vendor == v, v).clicked()
                                && s.neg_vendor != v
                            {
                                // a film of the same kind if this vendor has one
                                let mono = s.depth.is_gray();
                                for mono in [mono, !mono] {
                                    if let Some(e) = films::types(&db, v, mono).first() {
                                        note = films::choose(s, v, e, mono, raw_color_ok);
                                        remeasure = true;
                                        break;
                                    }
                                }
                            }
                        }
                    });
                ui.end_row();

                ui.label("Type");
                let vendor = s.neg_vendor.clone();
                let groups = [false, true].map(|mono| (mono, films::types(&db, &vendor, mono)));
                let current = groups.iter().flat_map(|(_, g)| g).find(|e| e.holds(s));
                let (label, isos, generic) = match current {
                    Some(e) => (e.label().to_string(), e.isos.clone(), e.generic.is_some()),
                    None => (s.neg_type.clone(), Vec::new(), false),
                };
                egui::ComboBox::from_id_salt("neg_type")
                    .selected_text(label)
                    .width(180.0)
                    // both groups in view, also for a vendor with many films
                    .height(420.0)
                    .show_ui(ui, |ui| {
                        for (mono, group) in &groups {
                            if group.is_empty() {
                                continue;
                            }
                            ui.weak(if *mono { "B&W films" } else { "Color films" });
                            for e in group {
                                let on = e.holds(s);
                                if ui.selectable_label(on, e.label()).clicked() && !on {
                                    note = films::choose(s, &vendor, e, *mono, raw_color_ok);
                                    remeasure = true;
                                }
                            }
                        }
                    });
                ui.end_row();

                ui.label("ISO/ASA");
                ui.add_enabled_ui(!generic, |ui| {
                    egui::ComboBox::from_id_salt("neg_iso")
                        .selected_text(if generic { "–" } else { s.neg_iso.as_str() })
                        .width(180.0)
                        .show_ui(ui, |ui| {
                            for t in &isos {
                                remeasure |=
                                    ui.selectable_value(&mut s.neg_iso, t.clone(), t).changed();
                            }
                        });
                });
                ui.end_row();
            });
            ui.horizontal(|ui| {
                remeasure |= ui
                    .checkbox(&mut s.neg_ccr, "Remove color cast")
                    .on_hover_text(
                        "Evens out a color cast while the negative is converted. Turn it off \
                         when the scene itself has one strong color, such as a sunset. \
                         Has no effect on B&W films.",
                    )
                    .changed();
                remeasure |= ui
                    .checkbox(&mut s.neg_auto, "Auto")
                    .on_hover_text(
                        "Measures the lightest and darkest parts of this negative and converts \
                         it to match. Off: every negative is converted with the same fixed range.",
                    )
                    .changed();
            });
            let exp_r = slider_row_def(
                ui,
                "Film Exposure",
                &mut s.neg_exposure,
                -3.0..=3.0,
                0.0,
                2,
                None,
            )
            .on_hover_text(
                "Makes the picture lighter or darker while the negative is converted. Use it \
                 first, for negatives that were under- or overexposed. Exposure in Picture \
                 Settings changes the finished picture.",
            );
            remeasure |= exp_r.drag_stopped() || exp_r.double_clicked();
            let tol_r = slider_row_def(
                ui,
                "Tolerance",
                &mut s.neg_tolerance,
                0.0..=100.0,
                16.0,
                0,
                None,
            )
            .on_hover_text(
                "How much of the lightest and darkest spots Auto ignores, so that dust and \
                 scratches don't count. Higher values give more contrast.",
            );
            remeasure |= tol_r.drag_stopped() || tol_r.double_clicked();
        });
        if remeasure {
            self.refresh_negative_levels();
        }
        if let Some(note) = note {
            self.status = note;
        }
        self.film_base_row(ui);
        ui.add_space(4.0);
        if ui
            .add(small_btn(touch(ui), "Negative Profile Editor…"))
            .on_hover_text("Make your own film profile, or change one. Saved to profiles.filmdb in the ScannerCraft settings folder")
            .clicked()
        {
            self.open_neg_profile_editor();
        }
    }

    /// Film base readout (negative spec §5.4b) with its Pick button; Auto and Show are
    /// below the preview.
    fn film_base_row(&mut self, ui: &mut egui::Ui) {
        let nb = self.settings().neg_base.clone();
        let auto = self.settings().neg_auto;
        ui.horizontal(|ui| {
            ui.label("Film base:");
            match nb.value {
                Some(b) => {
                    let (r, _) = ui.allocate_exact_size(Vec2::new(18.0, 12.0), Sense::hover());
                    let g = |x: f64| (x.clamp(0.0, 1.0).powf(1.0 / 2.2) * 255.0).round() as u8;
                    ui.painter().rect_filled(
                        r,
                        CornerRadius::ZERO,
                        Color32::from_rgb(g(b[0]), g(b[1]), g(b[2])),
                    );
                    ui.label(
                        egui::RichText::new(format!(
                            "{:.1} {:.1} {:.1} %",
                            b[0] * 100.0,
                            b[1] * 100.0,
                            b[2] * 100.0
                        ))
                        .monospace(),
                    );
                }
                None if self.source.is_none() => {
                    ui.weak("needs a picture");
                }
                None if !auto => {
                    ui.weak("not used, Auto is off");
                }
                None => {
                    ui.weak(nb.source_label()).on_hover_text(
                        "The film base is the bare film around the picture. None was found, so \
                         the lightest part of the picture is used. To choose it yourself, click \
                         Pick and then a spot of bare film.",
                    );
                }
            }
            let picking = self.pipette == super::Pipette::FilmBase;
            let r = ui
                .add_enabled_ui(self.film_base_pickable(), |ui| {
                    ui.add(small_btn(touch(ui), "Pick").selected(picking))
                })
                .inner
                .on_hover_text(super::PICK_BASE_TIP);
            if r.clicked() {
                self.toggle_film_base_pick();
            }
        });
        if nb.value.is_some() {
            ui.weak(if auto {
                nb.source_label()
            } else {
                "not used, Auto is off".into()
            });
        }
    }

    /// Picture Settings: the basic tone controls (exposure in EV, the rest −100..+100;
    /// double-click a slider to reset it).
    fn picture_settings(&mut self, ui: &mut egui::Ui) {
        self.edit_settings(|s| {
            slider_row_ex(ui, "Exposure", &mut s.basic_exposure, -5.0..=5.0, 2, None)
                .on_hover_text("Brightens or darkens the whole image, in stops");
            slider_row_ex(
                ui,
                "Contrast",
                &mut s.basic_contrast,
                -100.0..=100.0,
                0,
                None,
            );
            slider_row_ex(
                ui,
                "Highlights",
                &mut s.basic_highlights,
                -100.0..=100.0,
                0,
                None,
            )
            .on_hover_text("Darkens (−) or brightens (+) the bright areas");
            slider_row_ex(ui, "Shadows", &mut s.basic_shadows, -100.0..=100.0, 0, None)
                .on_hover_text("Lifts (+) or deepens (−) the dark areas, keeping their detail");
            slider_row_ex(ui, "Whites", &mut s.basic_whites, -100.0..=100.0, 0, None)
                .on_hover_text("Moves the white end of the tone range");
            slider_row_ex(ui, "Blacks", &mut s.basic_blacks, -100.0..=100.0, 0, None)
                .on_hover_text("Moves the black end of the tone range");
        });
    }

    fn tool_body(&mut self, t: Tool, ui: &mut egui::Ui) {
        match t {
            Tool::Histogram => self.histogram_panel(ui),
            Tool::Curves => self.curves_panel(ui),
            Tool::ColorToGray => {
                const HUES: [&str; 6] = ["Red", "Yellow", "Green", "Cyan", "Blue", "Magenta"];
                self.edit_settings(|s| {
                    ui.horizontal(|ui| {
                        ui.label("Filter");
                        egui::ComboBox::from_id_salt("c2g_preset")
                            .selected_text(s.c2g_preset.as_str())
                            .width(130.0)
                            .show_ui(ui, |ui| {
                                for &(name, weights) in crate::state::C2G_PRESETS {
                                    if ui.selectable_label(s.c2g_preset == name, name).clicked() {
                                        s.c2g_preset = name.into();
                                        s.c2g_weights = weights;
                                    }
                                }
                                let _ = ui.selectable_label(s.c2g_preset == "Custom", "Custom");
                            });
                    });
                    let mut changed = false;
                    for (i, label) in HUES.iter().enumerate() {
                        changed |= slider_row_ex(
                            ui,
                            label,
                            &mut s.c2g_weights[i],
                            -100.0..=100.0,
                            0,
                            None,
                        )
                        .changed();
                    }
                    if changed {
                        s.c2g_preset = "Custom".into();
                    }
                    ui.separator();
                    slider_row_ex(ui, "Tint Hue", &mut s.c2g_tint_hue, 0.0..=360.0, 0, None);
                    slider_row_ex(
                        ui,
                        "Tint Amt",
                        &mut s.c2g_tint_strength,
                        0.0..=100.0,
                        0,
                        None,
                    );
                });
            }
            Tool::Usm => {
                self.edit_settings(|s| {
                    use crate::state::{USM_DEFAULT_PRESET, USM_PRESETS, usm_preset_name};
                    let current = usm_preset_name(s.usm_power, s.usm_radius, s.usm_threshold);
                    ui.horizontal(|ui| {
                        ui.label("Presets");
                        egui::ComboBox::from_id_salt("usm_preset")
                            .selected_text(current)
                            .width(140.0)
                            .show_ui(ui, |ui| {
                                for (name, power, radius) in USM_PRESETS {
                                    if ui.selectable_label(current == *name, *name).clicked() {
                                        s.usm_power = *power;
                                        s.usm_radius = *radius;
                                        s.usm_threshold = 0.0;
                                    }
                                }
                                let _ = ui.selectable_label(current == "Custom", "Custom");
                            });
                    });
                    // USM spec §1: Power 0–400 %, Radius 0.1–3.5 px (user's ranges)
                    let (_, def_power, def_radius) = USM_PRESETS[USM_DEFAULT_PRESET];
                    slider_row_def(
                        ui,
                        "Power",
                        &mut s.usm_power,
                        0.0..=400.0,
                        def_power,
                        0,
                        None,
                    );
                    slider_row_def(
                        ui,
                        "Radius",
                        &mut s.usm_radius,
                        0.1..=3.5,
                        def_radius,
                        1,
                        None,
                    );
                    slider_row_def(
                        ui,
                        "Threshold",
                        &mut s.usm_threshold,
                        0.0..=100.0,
                        0.0,
                        0,
                        None,
                    );
                });
                if self.is_scanner_overview() {
                    self.zoom_in_row(ui);
                }
                // Sharpening reuses the Loupe: switched on, enlarged and magnified while
                // this panel is expanded (ui spec §5a)
                self.want_large_loupe();
            }
            Tool::IrDust => {
                // the dust tools reuse the enlarged Loupe to inspect specks (ui spec §5a)
                self.want_large_loupe();
                if self.settings().depth == Depth::Raw48Ir
                    && self.settings().file_type.supports_raw()
                {
                    ui.colored_label(
                        Color32::from_rgb(240, 190, 90),
                        "This tool is unavailable during RAW with infrared scans.",
                    );
                    return;
                }
                let has_ir = self.has_live_ir();
                let from_scanner = self.source.as_ref().is_some_and(|s| s.from_scanner);
                let can_scan_ir = from_scanner
                    && self
                        .scanner_caps()
                        .infrared
                        .contains(&crate::scanner::source(self.holder))
                    && !self.busy;
                ui.horizontal(|ui| {
                    if from_scanner {
                        if ui
                            .add_enabled(can_scan_ir, egui::Button::new("Scan Infrared Preview"))
                            .on_hover_text(
                                "Scan the active frame with infrared so IR Dust and its masks preview live",
                            )
                            .clicked()
                        {
                            self.scan_active_frame_ir_preview();
                        }
                    } else if ui
                        .add_enabled(!self.busy, egui::Button::new("Load Infrared…"))
                        .on_hover_text(
                            "Load a separate 16-bit infrared TIFF file matching this image",
                        )
                        .clicked()
                    {
                        self.do_action(super::Action::LoadIr, ui.ctx());
                    }
                    if has_ir {
                        ui.colored_label(Color32::from_rgb(100, 215, 130), "Infrared ready");
                    } else {
                        ui.weak("No infrared yet");
                    }
                });
                let mut mask_edit = self.mask_edit;
                self.edit_settings(|s| {
                    ui.horizontal(|ui| {
                        ui.label("Mode");
                        egui::ComboBox::from_id_salt("dust_mode")
                            .selected_text(s.dust_mode.label())
                            .width(120.0)
                            .show_ui(ui, |ui| {
                                for m in crate::state::DustMode::ALL {
                                    ui.selectable_value(&mut s.dust_mode, m, m.label());
                                }
                            });
                        ui.checkbox(&mut s.dust_auto, "Automatic");
                    });
                    // Detection remains adjustable even when Automatic is checked
                    // (TC-09, screenshot 13).
                    let mut d = f32::from(s.dust_detection);
                    if slider_row_def(ui, "Detection", &mut d, 1.0..=20.0, 12.0, 0, None).changed()
                    {
                        s.dust_detection = d.round() as u8;
                    }
                    ui.add_enabled_ui(!s.dust_auto, |ui| {
                        let mut z = f32::from(s.dust_size);
                        if slider_row_def(ui, "Defect size", &mut z, 1.0..=10.0, 5.0, 0, None)
                            .changed()
                        {
                            s.dust_size = z.round() as u8;
                        }
                    });
                    region_mask_ui(
                        ui,
                        "irdust_mask",
                        &mut s.dust_mask,
                        &mut mask_edit,
                        super::MaskEdit::IrDust,
                    );
                });
                self.mask_edit = mask_edit;
                self.dust_brush_ui(ui, Tool::IrDust);
                if self.is_scanner_overview() {
                    overview_zoom_note(
                        ui,
                        "Zoom in or click Scan Infrared Preview to preview IR Dust (applies on the final scan).",
                    );
                }
            }
            Tool::SoftDust => {
                self.want_large_loupe();
                self.edit_settings(|s| {
                    ui.horizontal(|ui| {
                        ui.label("Mode");
                        egui::ComboBox::from_id_salt("soft_dust_mode")
                            .selected_text(s.soft_dust_mode.label())
                            .width(90.0)
                            .show_ui(ui, |ui| {
                                for m in crate::state::SoftDustMode::ALL {
                                    ui.selectable_value(&mut s.soft_dust_mode, m, m.label());
                                }
                            });
                        ui.label("Defects");
                        egui::ComboBox::from_id_salt("soft_dust_pol")
                            .selected_text(s.soft_dust_polarity.label())
                            .width(72.0)
                            .show_ui(ui, |ui| {
                                for p in crate::state::SoftDustPolarity::ALL {
                                    ui.selectable_value(&mut s.soft_dust_polarity, p, p.label());
                                }
                            });
                    });
                    let mut d = f32::from(s.soft_dust_detection);
                    if slider_row_def(ui, "Detection", &mut d, 1.0..=20.0, 10.0, 0, None).changed()
                    {
                        s.soft_dust_detection = d.round() as u8;
                    }
                    let mut z = f32::from(s.soft_dust_size);
                    if slider_row_def(ui, "Defect size", &mut z, 1.0..=10.0, 3.0, 0, None).changed()
                    {
                        s.soft_dust_size = z.round() as u8;
                    }
                    let mut e = f32::from(s.soft_dust_extension);
                    if slider_row_def(ui, "Extension", &mut e, 0.0..=10.0, 2.0, 0, None).changed() {
                        s.soft_dust_extension = e.round() as u8;
                    }
                });
                self.dust_brush_ui(ui, Tool::SoftDust);
                if self.is_scanner_overview() {
                    self.zoom_in_row(ui);
                }
                ui.weak(
                    "Software dust removal for B&W silver film, positive slide film, and prints.",
                );
            }
            Tool::Clone => {
                let pick_src = self.pipette == super::Pipette::CloneSource;
                let stamping = self.pipette == super::Pipette::CloneStamp;
                ui.horizontal(|ui| {
                    if ui
                        .selectable_label(pick_src, "Pick Source")
                        .on_hover_text("Click a clean spot on the preview (or Alt+Click while stamping)")
                        .clicked()
                    {
                        self.pipette = if pick_src {
                            super::Pipette::None
                        } else {
                            super::Pipette::CloneSource
                        };
                    }
                    if ui
                        .selectable_label(stamping, "Stamp")
                        .on_hover_text("Click dust spots on the active frame to clone over them (Esc/right-click stops)")
                        .clicked()
                    {
                        self.pipette = if stamping {
                            super::Pipette::None
                        } else if self.clone_src.is_some() {
                            super::Pipette::CloneStamp
                        } else {
                            super::Pipette::CloneSource
                        };
                    }
                });
                let mut undo_last = false;
                let mut clear_all = false;
                let count = self.settings().clone_strokes.len();
                self.edit_settings(|s| {
                    slider_row_def(ui, "Radius %", &mut s.clone_radius, 0.2..=8.0, 1.5, 1, None);
                    slider_row_def(
                        ui,
                        "Feather",
                        &mut s.clone_feather,
                        0.0..=100.0,
                        50.0,
                        0,
                        None,
                    );
                    slider_row_def(
                        ui,
                        "Opacity",
                        &mut s.clone_opacity,
                        10.0..=100.0,
                        100.0,
                        0,
                        None,
                    );
                });
                ui.horizontal(|ui| {
                    ui.weak(format!(
                        "{count} stamp{}",
                        if count == 1 { "" } else { "s" }
                    ));
                    if ui
                        .add_enabled(count > 0, small_btn(touch(ui), "Undo Last"))
                        .clicked()
                    {
                        undo_last = true;
                    }
                    if ui
                        .add_enabled(count > 0, small_btn(touch(ui), "Clear"))
                        .clicked()
                    {
                        clear_all = true;
                    }
                });
                if undo_last {
                    self.settings_mut().clone_strokes.pop();
                }
                if clear_all {
                    self.settings_mut().clone_strokes.clear();
                }
            }
            Tool::Shadows => {}
            Tool::Grain => {
                self.edit_settings(|s| {
                    slider_row_def(ui, "Power", &mut s.grain_power, 0.0..=100.0, 19.0, 0, None);
                });
                if self.is_scanner_overview() {
                    self.zoom_in_row(ui);
                }
                ui.weak("19 smooths the grain the most. Higher values bring it back.");
            }
            Tool::MultiExposure => {
                // like IR Dust's "Scan Infrared Preview": scan a long pass for the live preview
                let has_long = self.has_live_long();
                let can_scan = self.source.as_ref().is_some_and(|s| s.from_scanner) && !self.busy;
                ui.horizontal(|ui| {
                    if ui
                        .add_enabled(can_scan, egui::Button::new("Scan Exposure Merge Preview"))
                        .on_hover_text(
                            "Scan the active frame again with a longer exposure so the merge previews live",
                        )
                        .on_disabled_hover_text(
                            "Needs a prescan from the scanner (and no task running)",
                        )
                        .clicked()
                    {
                        self.scan_active_frame_me_preview();
                    }
                    if has_long {
                        ui.colored_label(Color32::from_rgb(100, 215, 130), "Ready");
                    } else {
                        ui.weak("Not scanned yet");
                    }
                });
                if self.is_scanner_overview() {
                    overview_zoom_note(
                        ui,
                        "Zoom in or click Scan Exposure Merge Preview to see the effect (applies on the final scan).",
                    );
                }
                match (has_long, self.me_factor) {
                    (true, Some(f)) => {
                        ui.label(format!("Measured exposure factor {f:.2}."));
                    }
                    _ => {
                        ui.weak("Scan and Batch Scan make the long pass when this tool is on.");
                    }
                }
            }
        }
    }

    /// Pre-Gradation input histogram of the active frame, per channel (0..256 bins).
    /// Computed from `src.ui_proxy` (≤ `PREVIEW_SIDE`) + tone input, cached per frame/input
    /// settings so it stays fast on 2400 ppi files and never shifts when Shadow/Midtone/
    /// Highlight are adjusted (TC-03).
    fn frame_histogram(&mut self) -> Option<[[u32; 256]; 3]> {
        if !matches!(self.drag, super::Drag::None)
            && let Some((_, hist)) = &self.input_hist_cache
        {
            return Some(*hist);
        }
        let src = self.source.as_ref()?;
        let f = &self.frames[self.active];
        let s = &f.settings;
        // the stages before gradation, as auto levels and the pipettes see them: film color
        // (Slide Film, or an embedded input profile, file input spec §5a) and tone input
        let film = build::film_color(s, &self.slide_db);
        let key = format!(
            "{:x}|{:?}|{:?}|{}|{}|{}|{:?}|{:.3}|{:?}",
            src.ui_proxy.id(),
            f.rect,
            s.image_type,
            s.neg_vendor,
            s.neg_type,
            s.neg_iso,
            s.neg_levels,
            s.neg_exposure,
            film.as_ref()
                .map(|fc| (fc.cache_key(), fc.strength.to_bits()))
        );
        if let Some((cached_key, hist)) = &self.input_hist_cache
            && *cached_key == key
        {
            return Some(*hist);
        }
        let (x, y, w, h) = f.pixels(src.ui_proxy.width(), src.ui_proxy.height());
        let crop = src.ui_proxy.crop(x, y, w, h);
        let tone_chain = pipeline::chain::Chain {
            film_color: film,
            tone_input: build::tone_input(s, &self.film_db),
            ..Default::default()
        };
        let input_img = tone_chain
            .run(&crop, None)
            .map(|(im, _)| im)
            .unwrap_or(crop);
        let mut hist = [[0u32; 256]; 3];
        let ch = input_img.channels() as usize;
        for py in (0..input_img.height()).step_by(2) {
            let row = input_img.row(py);
            for px in (0..input_img.width()).step_by(2) {
                for (c, hc) in hist.iter_mut().enumerate() {
                    hc[(row[px as usize * ch + c.min(ch - 1)] >> 8) as usize] += 1;
                }
            }
        }
        self.input_hist_cache = Some((key, hist));
        Some(hist)
    }

    /// Output histogram of the active frame: the processed preview as shown, after every
    /// tool (ui-layout spec, "Input Histogram output overlay"). Read from the CPU preview, or on the GPU path
    /// from the display texture inside the frame's bounding box. Recomputed when a new
    /// preview is shown, at most every [`OUTPUT_HIST_INTERVAL`] while sliders move.
    pub(super) fn frame_output_histogram(
        &mut self,
        ctx: &egui::Context,
    ) -> Option<[[u32; 256]; 3]> {
        let f = &self.frames[self.active];
        let key = format!(
            "{}|{}|{}|{:?}|{:?}",
            self.shown_generation, self.active, self.gpu_active, f.rect, self.texture_area
        );
        if let Some((k, h)) = &self.output_hist_cache {
            if *k == key {
                return Some(*h);
            }
            let wait = OUTPUT_HIST_INTERVAL.saturating_sub(self.output_hist_at.elapsed());
            if !wait.is_zero() {
                ctx.request_repaint_after(wait);
                return Some(*h);
            }
        }
        let tex = self.display_rect_of(self.texture_area);
        let area = self.display_rect_of(f.rect).intersect(tex);
        if !area.is_positive() || tex.width() <= 0.0 || tex.height() <= 0.0 {
            return self.output_hist_cache.as_ref().map(|(_, h)| *h);
        }
        let px = |p: Pos2, w: u32, h: u32| {
            (
                (((p.x - tex.min.x) / tex.width()) * w as f32).clamp(0.0, w as f32) as u32,
                (((p.y - tex.min.y) / tex.height()) * h as f32).clamp(0.0, h as f32) as u32,
            )
        };
        let mut hist = [[0u32; 256]; 3];
        if let Some(proc) = self.processed.as_ref() {
            let (w, h) = (proc.width(), proc.height());
            let (x0, y0) = px(area.min, w, h);
            let (x1, y1) = px(area.max, w, h);
            let ch = proc.channels() as usize;
            let step = output_hist_step(x1.saturating_sub(x0), y1.saturating_sub(y0));
            for y in (y0..y1).step_by(step) {
                let row = proc.row(y);
                for x in (x0..x1).step_by(step) {
                    for (c, hc) in hist.iter_mut().enumerate() {
                        hc[(row[x as usize * ch + c.min(ch - 1)] >> 8) as usize] += 1;
                    }
                }
            }
        } else if self.gpu_active
            && let Some(gpu) = self.gpu.as_ref()
            && let Some((w, h)) = self.gpu_display_tex.map(|(_, s)| (s.x as u32, s.y as u32))
        {
            let (x0, y0) = px(area.min, w, h);
            let (x1, y1) = px(area.max, w, h);
            let (pw, ph) = (x1.saturating_sub(x0), y1.saturating_sub(y0));
            let (gw, gh, rgba) = gpu.readback_display_patch(x0, y0, pw, ph)?;
            let step = output_hist_step(gw, gh);
            for y in (0..gh as usize).step_by(step) {
                for x in (0..gw as usize).step_by(step) {
                    let i = (y * gw as usize + x) * 4;
                    for (c, hc) in hist.iter_mut().enumerate() {
                        hc[rgba[i + c] as usize] += 1;
                    }
                }
            }
        } else {
            return self.output_hist_cache.as_ref().map(|(_, h)| *h);
        }
        self.output_hist_cache = Some((key, hist));
        self.output_hist_at = std::time::Instant::now();
        Some(hist)
    }

    fn histogram_panel(&mut self, ui: &mut egui::Ui) {
        // Grey depths (16 Bit, 16->8 Bit, 16 Bit RAW) have one channel: a single grey
        // histogram, no R / G / B choice (ui spec §5b)
        let sel = if self.settings().depth.is_gray() {
            0
        } else {
            channel_buttons(ui, &mut self.hist_channel);
            self.hist_channel
        };
        let hist = self.frame_histogram();
        let out_hist = if self.hist_show_output {
            self.frame_output_histogram(&ui.ctx().clone())
        } else {
            None
        };
        let bar_w = (ui.available_width() - 22.0).clamp(160.0, 286.0);
        let plot_h = 110.0;
        let plot_rect = ui
            .horizontal(|ui| {
                // Vertical histogram-height zoom slider on the left (TC-08, screenshot 15)
                ui.add_sized(
                    [16.0, plot_h],
                    egui::Slider::new(&mut self.hist_scale, 0.5..=4.0)
                        .vertical()
                        .show_value(false),
                )
                .on_hover_text("Histogram height scale");
                let (rect, _) = ui.allocate_exact_size(Vec2::new(bar_w, plot_h), Sense::hover());
                ui.painter()
                    .rect_filled(rect, CornerRadius::ZERO, Color32::from_gray(25));
                if let Some(hist) = hist {
                    let chans: Vec<usize> = if sel == 0 {
                        vec![0, 1, 2]
                    } else {
                        vec![sel - 1]
                    };
                    let bins: [f32; 256] = std::array::from_fn(|i| {
                        chans.iter().map(|&c| hist[c][i] as f32).sum::<f32>()
                    });
                    // the same soft fill as the Curves graph (user's choice, 2026-11-28)
                    soft_histogram(
                        ui.painter(),
                        rect,
                        &bins,
                        soft_histogram_color(sel),
                        self.hist_scale,
                    );
                }
                // the output histogram as a line over the input bars: what the picture
                // looks like after every tool, so it follows Picture Settings, curves, etc.
                if let Some(out) = out_hist {
                    let chans: Vec<usize> = if sel == 0 {
                        vec![0, 1, 2]
                    } else {
                        vec![sel - 1]
                    };
                    let bins: Vec<f32> = (0..256)
                        .map(|i| chans.iter().map(|&c| out[c][i] as f32).sum::<f32>())
                        .collect();
                    let peak = bins.iter().copied().fold(1.0, f32::max);
                    let pts: Vec<Pos2> = bins
                        .iter()
                        .enumerate()
                        .map(|(i, v)| {
                            let hgt =
                                ((v / peak).sqrt() * self.hist_scale).min(1.0) * rect.height();
                            Pos2::new(
                                rect.left() + (i as f32 + 0.5) / 256.0 * rect.width(),
                                rect.bottom() - hgt,
                            )
                        })
                        .collect();
                    ui.painter().add(egui::Shape::line(
                        pts,
                        Stroke::new(1.3, output_line_color(sel)),
                    ));
                }
                rect
            })
            .inner;
        ui.horizontal(|ui| {
            ui.add_space(22.0);
            ui.checkbox(&mut self.hist_show_output, "Show output")
                .on_hover_text(
                    "Draw the histogram of the finished picture, after all settings, as a line                      over the input histogram the handles below work on",
                );
            if self.hist_show_output {
                let (r, _) = ui.allocate_exact_size(Vec2::new(16.0, 10.0), Sense::hover());
                ui.painter().line_segment(
                    [r.left_center(), r.right_center()],
                    Stroke::new(1.5, output_line_color(sel)),
                );
                ui.weak("output");
            }
        });

        let s = self.settings().clone();
        let ci = sel.saturating_sub(1);
        let sh_x = plot_rect.left() + s.shadow[ci] / 255.0 * plot_rect.width();
        let hi_x = plot_rect.left() + s.highlight[ci] / 255.0 * plot_rect.width();
        let mid_t = (0.5 - s.hist_midtone[ci] / 200.0).clamp(0.0, 1.0);
        let mid_x = sh_x + mid_t * (hi_x - sh_x);
        for (x, col) in [
            (sh_x, Color32::from_rgb(240, 200, 60)),
            (mid_x, Color32::from_gray(200)),
            (hi_x, Color32::from_rgb(240, 200, 60)),
        ] {
            ui.painter().line_segment(
                [
                    Pos2::new(x, plot_rect.top()),
                    Pos2::new(x, plot_rect.bottom()),
                ],
                Stroke::new(1.0, col),
            );
        }

        // Black-to-white gradient bar with 3 draggable triangles (Shadow, Midtone, Highlight)
        // directly beneath the histogram (TC-08, screenshot 15).
        // Hit-tests only on the triangles, preserves grab offset (no snap jump), allows the
        // full ±100 midtone range, and double-clicking a triangle resets that handle.
        let (grad_rect, grad_resp) = ui
            .horizontal(|ui| {
                ui.add_space(22.0);
                ui.allocate_exact_size(Vec2::new(bar_w, 22.0), Sense::click_and_drag())
            })
            .inner;
        let strip = Rect::from_min_size(grad_rect.min, Vec2::new(grad_rect.width(), 8.0));
        let mut mesh = egui::Mesh::default();
        mesh.colored_vertex(strip.left_top(), Color32::BLACK);
        mesh.colored_vertex(strip.right_top(), Color32::WHITE);
        mesh.colored_vertex(strip.right_bottom(), Color32::WHITE);
        mesh.colored_vertex(strip.left_bottom(), Color32::BLACK);
        mesh.add_triangle(0, 1, 2);
        mesh.add_triangle(0, 2, 3);
        ui.painter().add(mesh);
        ui.painter().rect_stroke(
            strip,
            CornerRadius::ZERO,
            Stroke::new(1.0, Color32::from_gray(90)),
            StrokeKind::Inside,
        );
        let draw_tri = |x: f32, fill: Color32| {
            let y0 = strip.bottom() + 1.0;
            let y1 = grad_rect.bottom() - 1.0;
            let pts = vec![
                Pos2::new(x, y0),
                Pos2::new(x - 5.5, y1),
                Pos2::new(x + 5.5, y1),
            ];
            ui.painter().add(egui::Shape::convex_polygon(
                pts,
                fill,
                Stroke::new(1.0, Color32::WHITE),
            ));
        };
        draw_tri(sh_x, Color32::from_gray(20));
        draw_tri(mid_x, Color32::from_gray(130));
        draw_tri(hi_x, Color32::from_gray(245));

        let hit_r = if self.touchscreen_mode { 14.0 } else { 10.0 };
        let hit_tri = |px: f32| -> Option<(u8, f32)> {
            let candidates = [(0u8, sh_x), (1u8, mid_x), (2u8, hi_x)];
            candidates
                .into_iter()
                .filter(|&(_, tx)| (px - tx).abs() <= hit_r)
                .min_by(|a, b| (px - a.1).abs().total_cmp(&(px - b.1).abs()))
                .map(|(w, tx)| (w, px - tx))
        };
        let drag_id = ui.make_persistent_id("hist_tri_drag");
        if grad_resp.double_clicked()
            && let Some(p) = grad_resp.interact_pointer_pos()
            && let Some((which, _)) = hit_tri(p.x)
        {
            let chans: Vec<usize> = if sel == 0 {
                vec![0, 1, 2]
            } else {
                vec![sel - 1]
            };
            self.edit_settings(|s| match which {
                0 => {
                    for c in chans {
                        s.shadow[c] = 0.0;
                    }
                    s.auto = false;
                }
                2 => {
                    for c in chans {
                        s.highlight[c] = 255.0;
                    }
                    s.auto = false;
                }
                _ => {
                    for c in chans {
                        s.hist_midtone[c] = 0.0;
                    }
                }
            });
        }
        if grad_resp.drag_started()
            && let Some(p) = ui
                .input(|i| i.pointer.press_origin())
                .or(grad_resp.interact_pointer_pos())
        {
            if let Some(hit) = hit_tri(p.x) {
                ui.data_mut(|d| d.insert_temp(drag_id, hit));
            } else {
                ui.data_mut(|d| d.remove::<(u8, f32)>(drag_id));
            }
        }
        if grad_resp.dragged()
            && let Some(p) = grad_resp.interact_pointer_pos()
            && let Some((which, grab_off)) = ui.data(|d| d.get_temp::<(u8, f32)>(drag_id))
        {
            let target_x = p.x - grab_off;
            let norm = ((target_x - grad_rect.left()) / grad_rect.width().max(1.0)).clamp(0.0, 1.0);
            let chans: Vec<usize> = if sel == 0 {
                vec![0, 1, 2]
            } else {
                vec![sel - 1]
            };
            self.edit_settings(|s| match which {
                0 => {
                    let raw_v = (norm * 255.0).round();
                    for c in chans {
                        let max_s = (s.highlight[c] - 1.0).max(0.0);
                        s.shadow[c] = raw_v.clamp(0.0, max_s);
                    }
                    s.auto = false;
                }
                2 => {
                    let raw_v = (norm * 255.0).round();
                    for c in chans {
                        let min_h = (s.shadow[c] + 1.0).min(255.0);
                        s.highlight[c] = raw_v.clamp(min_h, 255.0);
                    }
                    s.auto = false;
                }
                _ => {
                    let lo = s.shadow[chans[0]] / 255.0;
                    let hi = s.highlight[chans[0]] / 255.0;
                    let t = ((norm - lo) / (hi - lo).max(1e-4)).clamp(0.0, 1.0);
                    let m = ((0.5 - t) * 200.0).round().clamp(-100.0, 100.0);
                    for c in chans {
                        s.hist_midtone[c] = m;
                    }
                }
            });
        }
        if grad_resp.drag_stopped() {
            ui.data_mut(|d| d.remove::<(u8, f32)>(drag_id));
        }

        let mut clear_neutrals = false;
        let neutral_count = self.settings().neutral_points.len();
        ui.horizontal(|ui| {
            ui.label("Pipettes");
            for (mode, icon, tip) in [
                (
                    super::Pipette::Shadow,
                    Icon::PipetteShadow,
                    "Shadow pipette: click preview to set black point (Esc/right-click cancels)",
                ),
                (
                    super::Pipette::Neutral,
                    Icon::PipetteNeutral,
                    "Neutral pipette: click neutral gray on preview to remove cast (up to 4 points; Shift+click keeps active)",
                ),
                (
                    super::Pipette::Highlight,
                    Icon::PipetteHighlight,
                    "Highlight pipette: click preview to set white point (Esc/right-click cancels)",
                ),
            ] {
                let active = self.pipette == mode;
                if icon_toggle(ui, icon, active, tip).clicked() {
                    self.pipette = if active { super::Pipette::None } else { mode };
                }
            }
            if neutral_count > 0 {
                ui.weak(format!("{neutral_count}/4"));
                if ui
                    .add(small_btn(touch(ui), "Clear"))
                    .on_hover_text("Clear neutral pipette points")
                    .clicked()
                {
                    clear_neutrals = true;
                }
            }
        });
        if clear_neutrals {
            self.settings_mut().neutral_points.clear();
            self.status = "Cleared neutral pipette points.".into();
        }

        let mut auto_clicked = false;
        self.edit_settings(|s| {
            ui.horizontal(|ui| {
                // grey edits all three channels together; plain typed boxes (no DragValue)
                let chans: Vec<usize> = if sel == 0 {
                    vec![0, 1, 2]
                } else {
                    vec![sel - 1]
                };
                let mut sh = s.shadow[chans[0]];
                let mut hm = s.hist_midtone[chans[0]];
                let mut hi = s.highlight[chans[0]];
                ui.label("S").on_hover_text(
                    "Shadows: everything darker than this value becomes black (0 to 254)",
                );
                let a = typed_f32(ui, ("hist_sh", sel), &mut sh, 0.0..=254.0, 0, 38.0);
                ui.label("Midtones").on_hover_text(
                    "Makes the middle tones lighter (+) or darker (−), without moving black and white",
                );
                mode_toggle_button(
                    ui,
                    ModeToggle {
                        flag: &mut s.midtone_log,
                        when_false: "N",
                        when_true: "L",
                        default_val: false,
                        tip: "Shape of the midtone change: N is normal, L is logarithmic. Click to switch",
                    },
                );
                let m_chg = typed_f32(ui, ("hist_mid", sel), &mut hm, -100.0..=100.0, 0, 42.0);
                ui.label("H").on_hover_text(
                    "Highlights: everything brighter than this value becomes white (1 to 255)",
                );
                let b = typed_f32(ui, ("hist_hi", sel), &mut hi, 1.0..=255.0, 0, 38.0);
                if a || b {
                    for &c in &chans {
                        s.shadow[c] = sh;
                        s.highlight[c] = hi.max(sh + 1.0);
                    }
                    s.auto = false;
                }
                if m_chg {
                    for &c in &chans {
                        s.hist_midtone[c] = hm;
                    }
                }
            });
            ui.horizontal(|ui| {
                ui.checkbox(&mut s.cast_removal_on, "Color Cast Removal");
                ui.add_enabled_ui(s.cast_removal_on, |ui| {
                    let sw = (ui.available_width() - 48.0).max(60.0);
                    ui.spacing_mut().slider_width = sw;
                    let ccr_r = ui
                        .add(egui::Slider::new(&mut s.cast_removal, 0.0..=100.0).show_value(false));
                    if ui.input(|i| {
                        i.pointer
                            .button_double_clicked(egui::PointerButton::Primary)
                    }) && ccr_r.contains_pointer()
                    {
                        s.cast_removal = 100.0;
                    }
                    typed_f32(ui, "hist_ccr", &mut s.cast_removal, 0.0..=100.0, 0, 40.0);
                });
            });
            ui.horizontal(|ui| {
                auto_clicked = ui.button("Auto Levels").clicked();
                ui.checkbox(&mut s.auto, "Automatic levels");
            });
        });
        if auto_clicked {
            self.do_action(Action::Auto, &ui.ctx().clone());
        }
    }

    /// The row in the panels of tools that a zoomed-out scanner overview leaves out
    /// (frames/prescan spec §2.5, ui-layout spec §4a).
    fn zoom_in_row(&mut self, ui: &mut egui::Ui) {
        ui.horizontal_wrapped(|ui| {
            let r = ui
                .add_enabled(!self.busy, egui::Button::new("Zoom In"))
                .on_hover_text("Shows the active frame larger. The scanner may prescan it again.");
            if r.clicked() {
                self.do_action(Action::ZoomIn, &ui.ctx().clone());
            }
            ui.label("to see the effect. Scans always include it.");
        });
    }

    /// A dust tool's brush (ui spec §5f): mode (Clean here / Ignore here) and Edit Mask on
    /// one row; while editing, the brush size, Erase and a hint; Clear whenever something is
    /// painted. Nothing painted leaves the tool working on the whole frame.
    fn dust_brush_ui(&mut self, ui: &mut egui::Ui, tool: Tool) {
        let mode_edit = super::Pipette::brush_for(tool);
        let editing = self.pipette == mode_edit;
        let mut toggle_edit = false;
        let mut clear = false;
        let painted = !self.settings().dust_brush_of(tool).stamps.is_empty();
        let mut erase = self.brush_erase;
        let short_out = self.frame_short_scan_px().unwrap_or(2000.0);
        self.edit_settings(|s| {
            let b = s.dust_brush_of_mut(tool);
            ui.horizontal(|ui| {
                ui.label("Brush");
                let modes: &[crate::state::BrushMode] = if tool == Tool::SoftDust {
                    &crate::state::BrushMode::ALL_SOFT_DUST
                } else {
                    &crate::state::BrushMode::ALL
                };
                egui::ComboBox::from_id_salt(("dust_brush_mode", tool as u8))
                    .selected_text(b.mode.label())
                    .width(96.0)
                    .show_ui(ui, |ui| {
                        for &m in modes {
                            ui.selectable_value(&mut b.mode, m, m.label());
                        }
                    })
                    .response
                    .on_hover_text(
                        "Clean here: look for dust only where you paint (green). \
                         Focus here: boost sensitivity inside the painted area for faint hairs or edges (cyan). \
                         Ignore here: leave the painted areas alone (red). \
                         With nothing painted the tool works on the whole frame.",
                    );
                toggle_edit = ui
                    .selectable_label(editing, "Edit Mask")
                    .on_hover_text("Paint on the active frame; Esc or right-click finishes")
                    .clicked();
                if painted {
                    clear = ui
                        .add(small_btn(touch(ui), "Clear"))
                        .on_hover_text("Remove everything painted with this brush")
                        .clicked();
                }
            });
            if editing {
                // brush diameter in pixels of the scan at the current resolution, from one
                // pixel to the largest brush (ui spec §5f)
                let max_d = (2.0 * crate::state::BRUSH_MAX_PCT / 100.0 * short_out).max(2.0);
                let mut d = (2.0 * b.size / 100.0 * short_out).clamp(1.0, max_d);
                ui.horizontal(|ui| {
                    ui.label("Brush size");
                    let a = ui
                        .add(egui::Slider::new(&mut d, 1.0..=max_d).show_value(false))
                        .changed();
                    let c = typed_f32(ui, ("brush_px", tool as u8), &mut d, 1.0..=max_d, 0, 48.0);
                    ui.label("px");
                    if a || c {
                        b.size = (d / 2.0 / short_out * 100.0).min(crate::state::BRUSH_MAX_PCT);
                    }
                });
                ui.horizontal(|ui| {
                    ui.toggle_value(&mut erase, "Erase")
                        .on_hover_text("Remove paint instead of adding it");
                    ui.weak("Alt + drag also erases");
                });
            }
        });
        self.brush_erase = erase;
        if clear {
            self.settings_mut().dust_brush_of_mut(tool).stamps.clear();
        }
        if toggle_edit {
            if editing {
                self.pipette = super::Pipette::None;
            } else {
                self.cancel_interactive_modes();
                self.pipette = mode_edit;
                self.brush_erase = false;
                self.status =
                    "Paint on the frame; Alt + drag erases. Esc or right-click finishes.".into();
            }
        }
    }

    /// Scanner Status (frames/prescan spec §2.5): thumbnail, "<ppi> PPI → file", counter,
    /// busy indicator, progress bar, status text, and cancel (or show the file when done).
    fn scanner_status(&mut self, ui: &mut egui::Ui) {
        ui.add_space(4.0);
        let file = self.source_kind().is_file();
        ui.strong(if file { "Status" } else { "Scanner Status" });
        let st = self.scan_status.clone().unwrap_or_default();
        self.scanner_presence.pause(self.busy);
        // nothing has run yet: no progress to show
        let idle = !self.busy && st.text.is_empty();
        let idle_text = match self.scanner_presence.get() {
            _ if file => "",
            scanner::Found::Unknown => "",
            scanner::Found::Nothing => "No scanner",
            scanner::Found::Unsupported => "Scanner not supported yet",
            scanner::Found::Ready => "Ready",
        };
        ui.horizontal_top(|ui| {
            let (thumb, _) = ui.allocate_exact_size(Vec2::new(64.0, 64.0), Sense::hover());
            ui.painter()
                .rect_filled(thumb, CornerRadius::ZERO, Color32::from_gray(30));
            if let Some(t) = &self.live_thumb {
                let s = t.size_vec2();
                let k = (thumb.width() / s.x).min(thumb.height() / s.y);
                ui.painter().image(
                    t.id(),
                    Rect::from_center_size(thumb.center(), s * k),
                    Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
                    Color32::WHITE,
                );
            }
            ui.vertical(|ui| {
                ui.horizontal(|ui| {
                    ui.add(egui::Label::new(egui::RichText::new(&st.title).small()).truncate());
                });
                if let Some((k, n)) = st.counter {
                    ui.label(format!("Frame {k} of {n}"));
                }
                if idle {
                    ui.label(idle_text);
                    return;
                }
                ui.horizontal(|ui| {
                    let w = (ui.available_width() - 28.0).max(40.0);
                    ui.add(
                        egui::ProgressBar::new(st.fraction)
                            .desired_width(w)
                            .show_percentage(),
                    );
                    if self.busy {
                        if icon_small(ui, Icon::Cancel, "Cancel scan").clicked() {
                            self.do_action(Action::Cancel, &ui.ctx().clone());
                        }
                    } else if let Some(p) = self.saved.first().cloned()
                        && icon_small(ui, Icon::Folder, "Show the file").clicked()
                    {
                        reveal(&p);
                    }
                });
                let progress_text = if st.text.is_empty() {
                    "Ready"
                } else {
                    st.text.as_str()
                };
                ui.label(progress_text);
            });
        });
        let status_trimmed = self.status.trim();
        let progress_text = if idle { idle_text } else { st.text.as_str() };
        if status_trimmed.starts_with("Error") {
            // a failed scan must not read like ordinary progress text
            ui.colored_label(ERROR_TEXT, status_trimmed);
        } else if !status_trimmed.is_empty() && status_trimmed != progress_text {
            ui.weak(status_trimmed);
        }
        ui.add_space(4.0);
    }

    pub(super) fn status_bar(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.label(format!("{:.0}%", self.zoom_percent(ui.ctx())));
            ui.separator();
            let neg = self.settings().image_type == ImageType::Negative;
            let embedded = self
                .source
                .as_ref()
                .and_then(|s| s.embedded.clone())
                .filter(|e| !e.identity);
            let slide_film = self.settings().slide_film_strength > 0.0
                && build::slide_profile(&self.slide_db, self.settings()).is_some();
            if let Some(e) = embedded.filter(|_| !neg && !slide_film) {
                // file input spec §5a: the opened file's own profile, on by default
                ui.label("Input Profile:");
                let label = |on: bool| {
                    if on {
                        format!("Embedded: {}", e.description)
                    } else {
                        String::from("Scanner RGB (ignore embedded)")
                    }
                };
                let mut on = self.use_embedded_profile;
                egui::ComboBox::from_id_salt("status_input_profile")
                    .selected_text(label(on))
                    .width(175.0)
                    .show_ui(ui, |ui| {
                        ui.selectable_value(&mut on, true, label(true));
                        ui.selectable_value(&mut on, false, label(false));
                    })
                    .response
                    .on_hover_text(
                        "The file carries its own color profile. When used, it converts the \
                         file's colors to the working space before any other adjustment.",
                    );
                if on != self.use_embedded_profile {
                    self.use_embedded_profile = on;
                    self.save_all_state();
                }
            } else {
                ui.add_enabled_ui(!neg, |ui| {
                    ui.label("Input Profile:");
                    // the same rule the chain uses: grey output has no color conversion
                    let mut p = if !neg {
                        String::from("Scanner RGB")
                    } else if build::cms_in(self.settings(), &self.film_db).is_some() {
                        String::from("Adobe RGB (1998) — negative")
                    } else {
                        String::from("None (gray output)")
                    };
                    ui.add(
                        egui::TextEdit::singleline(&mut p)
                            .desired_width(175.0)
                            .interactive(false),
                    )
                    .on_disabled_hover_text(
                        "Negatives always use this input profile, so it can't be changed here",
                    );
                });
            }
            ui.separator();
            ui.label(format!(
                "Frame {} of {}  ·  {}  ·  {}",
                self.active + 1,
                self.frames.len(),
                self.settings().image_type.label(),
                self.settings().depth.label()
            ));
        });
    }

    /// The Info report: every setting of the active frame (ui-layout spec, Info window).
    fn info_report(&self) -> String {
        use std::fmt::Write;
        let s = self.settings();
        let mut r = String::new();
        let on = |b: bool| if b { "on" } else { "off" };
        let _ = writeln!(r, "General");
        match &self.source {
            Some(src) => {
                let _ = writeln!(
                    r,
                    "  Source: {}",
                    src.path
                        .as_ref()
                        .map_or("scanner prescan".into(), |p| p.display().to_string())
                );
                let _ = writeln!(r, "  Scanner: {}", self.scanner_model().label());
                let _ = writeln!(
                    r,
                    "  Input: {} × {} px at {} ppi",
                    src.full.width(),
                    src.full.height(),
                    src.dpi
                );
                let _ = writeln!(
                    r,
                    "  Infrared: {}",
                    if src.ir.is_some() { "yes" } else { "no" }
                );
                if let Some(e) = &src.embedded {
                    let _ = writeln!(
                        r,
                        "  Embedded profile: {} ({})",
                        e.description,
                        if e.identity {
                            "linear sRGB, nothing to convert"
                        } else if s.input_profile.is_some() {
                            "used"
                        } else {
                            "not used"
                        }
                    );
                }
            }
            None => {
                let _ = writeln!(r, "  No image loaded");
            }
        }
        let _ = writeln!(r, "  Name: {}", self.frames[self.active].name);
        let _ = writeln!(r, "  Path: {}", self.output.folder.display());
        let _ = writeln!(r, "  File format: {}", s.file_types_label());
        let _ = writeln!(r, "  Scan resolution: {} ppi", self.output.ppi);
        if let Some((w, h, b, _, _)) = self.output_size() {
            let _ = writeln!(r, "  Width: {w} px  Height: {h} px  ({})", human_mib(b));
        }
        let _ = writeln!(r, "  Depth: {}", s.depth.label());
        let _ = writeln!(r, "  Frame: {} of {}", self.active + 1, self.frames.len());
        let _ = writeln!(r, "  Image type: {}", s.image_type.label());
        if s.image_type == ImageType::Negative {
            let _ = writeln!(r, "\nNegative");
            let _ = writeln!(
                r,
                "  Film: {}",
                films::film_name(&s.neg_vendor, &s.neg_type, &s.neg_iso)
            );
            let _ = writeln!(
                r,
                "  Film Exposure: {:.2}  Tolerance: {:.0}  Remove color cast: {}",
                s.neg_exposure,
                s.neg_tolerance,
                on(s.neg_ccr)
            );
        }
        let _ = writeln!(r, "\nPicture Settings");
        let _ = writeln!(
            r,
            "  Exposure: {:+.2} EV  Contrast: {:.0}  Highlights: {:.0}  Shadows: {:.0}  \
             Whites: {:.0}  Blacks: {:.0}",
            s.basic_exposure,
            s.basic_contrast,
            s.basic_highlights,
            s.basic_shadows,
            s.basic_whites,
            s.basic_blacks
        );
        let _ = writeln!(r, "\nTools on this frame");
        if s.tools.is_empty() {
            let _ = writeln!(r, "  none");
        }
        for &t in &s.tools {
            let _ = writeln!(r, "  {}: {}", t.title(), on(s.enabled(t)));
            match t {
                Tool::Histogram => {
                    for (c, n) in ["R", "G", "B"].iter().enumerate() {
                        let _ = writeln!(
                            r,
                            "    {n}: shadow {:.0}, highlight {:.0}",
                            s.shadow[c], s.highlight[c]
                        );
                    }
                    let _ = writeln!(
                        r,
                        "    Automatic: {}  Color cast removal: {} ({:.0})",
                        on(s.auto),
                        on(s.cast_removal_on),
                        s.cast_removal
                    );
                }
                Tool::ColorToGray => {
                    let _ = writeln!(
                        r,
                        "    Filter: {}  Weights: {:?}  Tint: {:.0}° ({:.0}%)",
                        s.c2g_preset, s.c2g_weights, s.c2g_tint_hue, s.c2g_tint_strength
                    );
                }
                Tool::Usm => {
                    let _ = writeln!(
                        r,
                        "    Preset: {}  Power: {:.0}  Radius: {:.1}  Threshold: {:.0}",
                        crate::state::usm_preset_name(s.usm_power, s.usm_radius, s.usm_threshold),
                        s.usm_power,
                        s.usm_radius,
                        s.usm_threshold
                    );
                }
                Tool::IrDust => {
                    let _ = writeln!(
                        r,
                        "    Mode: {}  Automatic: {}  Detection: {}  Defect size: {}",
                        s.dust_mode.label(),
                        on(s.dust_auto),
                        s.dust_detection,
                        s.dust_size
                    );
                }
                Tool::SoftDust => {
                    let _ = writeln!(
                        r,
                        "    Mode: {}  Polarity: {}  Detection: {}  Size: {}  Extension: {}",
                        s.soft_dust_mode.label(),
                        s.soft_dust_polarity.label(),
                        s.soft_dust_detection,
                        s.soft_dust_size,
                        s.soft_dust_extension
                    );
                }
                Tool::Clone => {
                    let _ = writeln!(
                        r,
                        "    Stamps: {}  Radius: {:.1}%  Feather: {:.0}%  Opacity: {:.0}%",
                        s.clone_strokes.len(),
                        s.clone_radius,
                        s.clone_feather,
                        s.clone_opacity
                    );
                }
                Tool::Shadows => {
                    let _ = writeln!(
                        r,
                        "    Strength: {}  Width: {}",
                        s.shadows_strength, s.shadows_width
                    );
                }
                Tool::Grain => {
                    let _ = writeln!(r, "    Power: {:.0}", s.grain_power);
                }
                Tool::Curves => {
                    let c = &s.curves;
                    let pts = |v: &Vec<[f32; 2]>| {
                        if v.is_empty() {
                            "linear".to_string()
                        } else {
                            format!("{} points", v.len())
                        }
                    };
                    let _ = writeln!(
                        r,
                        "    Region: S {:.0}  D {:.0}  L {:.0}  H {:.0} (splits {:.0}/{:.0}/{:.0})",
                        c.region[0],
                        c.region[1],
                        c.region[2],
                        c.region[3],
                        c.splits[0],
                        c.splits[1],
                        c.splits[2]
                    );
                    let _ = writeln!(
                        r,
                        "    RGB: {}  Red: {}  Green: {}  Blue: {}  Refine Saturation: {:.0}  Luminance only: {}",
                        pts(&c.rgb),
                        pts(&c.red),
                        pts(&c.green),
                        pts(&c.blue),
                        c.refine_saturation,
                        c.luminance
                    );
                }
                Tool::MultiExposure => {
                    if let Some(f) = self.me_factor {
                        let _ = writeln!(r, "    Measured factor: {f:.2}");
                    }
                }
            }
        }
        let _ = writeln!(r, "\nColor management");
        let _ = writeln!(r, "  Input: scanner RGB → working: linear → output: sRGB");
        let _ = writeln!(r, "  Embed profile: {}", on(self.output.embed_profile));
        r
    }

    /// Scan Dimensions ▸ Format choices as `(label, short_mm, long_mm)`: the built-in
    /// formats, then the frame sizes the user added (ui-layout spec, "Format").
    pub(super) fn format_list(&self) -> Vec<(String, f32, f32)> {
        FORMAT_PRESETS
            .iter()
            .map(|&(l, a, b)| (l.to_owned(), a, b))
            .chain(
                self.custom_formats
                    .iter()
                    .map(|f| (f.menu_label(), f.short_mm(), f.long_mm())),
            )
            .collect()
    }

    /// The Add Frame Size dialog (Scan Dimensions ▸ Format ▸ Add Frame Size…): a label and
    /// the width and height in mm. Add puts it at the end of the Format list and in
    /// Frame ▸ Find Frames, and saves it.
    fn add_format_window(&mut self, ctx: &egui::Context) {
        let Some(mut f) = self.add_format.take() else {
            return;
        };
        use crate::state::CustomFormat;
        let mut open = true;
        let mut done = false;
        let mut cancel = false;
        egui::Window::new("Add Frame Size")
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
            .show(ctx, |ui| {
                egui::Grid::new("add_fmt")
                    .num_columns(2)
                    .spacing([12.0, 8.0])
                    .show(ui, |ui| {
                        ui.label("Label");
                        ui.add(
                            egui::TextEdit::singleline(&mut f.label)
                                .desired_width(180.0)
                                .hint_text("e.g. 6 × 12 cm"),
                        );
                        ui.end_row();
                        ui.label("Size");
                        ui.horizontal(|ui| {
                            let range = CustomFormat::MIN_MM..=CustomFormat::MAX_MM;
                            typed_f32(ui, "add_fmt_w", &mut f.width_mm, range.clone(), 1, 56.0);
                            ui.label("×");
                            typed_f32(ui, "add_fmt_h", &mut f.height_mm, range, 1, 56.0);
                            ui.label("mm");
                        });
                        ui.end_row();
                    });
                ui.weak("Width × height of the picture area. Either way round: the Portrait and Landscape buttons turn it.");
                let dup = self
                    .custom_formats
                    .iter()
                    .any(|c| c.label.trim().eq_ignore_ascii_case(f.label.trim()));
                if dup {
                    ui.colored_label(
                        Color32::from_rgb(240, 190, 90),
                        "A frame size with this label already exists.",
                    );
                }
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    if ui
                        .add_enabled(f.is_valid() && !dup, egui::Button::new("Add"))
                        .clicked()
                    {
                        done = true;
                    }
                    if ui.button("Cancel").clicked() {
                        cancel = true;
                    }
                });
            });
        if done {
            f.label = f.label.trim().to_owned();
            self.status = format!("Added frame size \"{}\".", f.menu_label());
            self.custom_formats.push(f);
            self.save_all_state();
        } else if open && !cancel {
            self.add_format = Some(f);
        }
    }

    pub(super) fn windows(&mut self, ctx: &egui::Context) {
        self.add_format_window(ctx);
        let mut open = self.show_info;
        let mut close = false;
        if open {
            let report = self.info_report();
            egui::Window::new("Info")
                .open(&mut open)
                .default_width(460.0)
                .show(ctx, |ui| {
                    ui.horizontal_top(|ui| {
                        egui::ScrollArea::vertical()
                            .max_height(420.0)
                            .max_width(380.0)
                            .show(ui, |ui| {
                                ui.add(egui::Label::new(
                                    egui::RichText::new(&report).monospace().size(11.0),
                                ));
                            });
                    });
                    ui.separator();
                    ui.horizontal(|ui| {
                        if ui.button("Save").clicked()
                            && let Some(p) = rfd::FileDialog::new()
                                .add_filter("Text", &["txt"])
                                .set_file_name("info.txt")
                                .save_file()
                            && let Err(e) = std::fs::write(&p, &report)
                        {
                            self.status = format!("Error: {e}");
                        }
                        if ui.button("Close").clicked() {
                            close = true;
                        }
                    });
                });
        }
        self.show_info = open && !close;
        egui::Window::new("Shortcuts")
            .open(&mut self.show_shortcuts)
            .show(ctx, |ui| {
                egui::Grid::new("sc").striped(true).show(ui, |ui| {
                    for (_, a, _) in SHORTCUTS {
                        ui.monospace(shortcut_text(*a));
                        ui.label(shortcut_name(*a));
                        ui.end_row();
                    }
                });
            });
        let scanner_name = self.scanner_model().name;
        egui::Window::new("About ScannerCraft")
            .open(&mut self.show_about)
            .resizable(false)
            .show(ctx, |ui| {
                ui.heading("ScannerCraft");
                ui.label(concat!("Version ", env!("CARGO_PKG_VERSION")));
                ui.label(format!("Scanner profile: {scanner_name}"));
                ui.add_space(6.0);
                ui.label("Copyright © 2026 the ScannerCraft contributors.");
                ui.label("Licensed under MIT or Apache 2.0, at your option.");
                ui.label("Third-party licenses: THIRD-PARTY-LICENSES.txt, beside the app.");
                ui.add_space(6.0);
                if ui
                    .button("Show Log File")
                    .on_hover_text(
                        "Attach it when you report a problem. It can contain file names.",
                    )
                    .clicked()
                {
                    reveal(&crate::logging::log_path());
                }
            });
        if let Some(log_buf) = self.debug_log.clone() {
            let mut open = self.show_debug_log;
            egui::Window::new("ScannerCraft Debug Log")
                .open(&mut open)
                .default_width(640.0)
                .default_height(320.0)
                .show(ctx, |ui| {
                    egui::ScrollArea::vertical()
                        .stick_to_bottom(true)
                        .show(ui, |ui| {
                            if let Ok(lines) = log_buf.lock() {
                                for line in lines.iter() {
                                    ui.monospace(line);
                                }
                            }
                        });
                });
            self.show_debug_log = open;
        }
        self.batch_export_window(ctx);
    }

    /// Batch Export confirmation dialog (TC-06, screenshot 07).
    fn batch_export_window(&mut self, ctx: &egui::Context) {
        if !self.show_batch_dialog {
            return;
        }
        let mut open = self.show_batch_dialog;
        let mut do_export = false;
        let mut cancel = false;
        egui::Window::new("Batch Export")
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .show(ctx, |ui| {
                let queued_n = self.frames.iter().filter(|f| f.queued).count();
                ui.label(format!(
                    "Export {} queued frame(s) from the Job Manager ({} total):",
                    queued_n,
                    self.frames.len()
                ));
                ui.add_space(4.0);
                egui::Grid::new("batch_export")
                    .num_columns(2)
                    .spacing([10.0, 6.0])
                    .show(ui, |ui| {
                        ui.label("File Format");
                        let all_same = self
                            .frames
                            .first()
                            .map(|f| f.settings.file_type)
                            .filter(|ft| self.frames.iter().all(|f| f.settings.file_type == *ft));
                        let fmt_label = all_same.map(|ft| ft.label()).unwrap_or("Per-frame");
                        egui::ComboBox::from_id_salt("batch_ftype")
                            .selected_text(fmt_label)
                            .width(120.0)
                            .show_ui(ui, |ui| {
                                for ft in FileType::ALL {
                                    if ui
                                        .selectable_label(all_same == Some(ft), ft.label())
                                        .clicked()
                                    {
                                        for f in &mut self.frames {
                                            if f.settings.set_file_type(ft) {
                                                self.dirty = true;
                                            }
                                        }
                                    }
                                }
                            });
                        ui.end_row();
                        // second format for every frame (the same scan saved again)
                        ui.label("Second Format");
                        let second_same = self
                            .frames
                            .first()
                            .map(|f| f.settings.second())
                            .filter(|s| self.frames.iter().all(|f| f.settings.second() == *s));
                        let second_label = match second_same {
                            Some(Some(ft)) => ft.label(),
                            Some(None) => "Off",
                            None => "Per-frame",
                        };
                        egui::ComboBox::from_id_salt("batch_ftype2")
                            .selected_text(second_label)
                            .width(120.0)
                            .show_ui(ui, |ui| {
                                if ui
                                    .selectable_label(second_same == Some(None), "Off")
                                    .clicked()
                                {
                                    for f in &mut self.frames {
                                        f.settings.second_file_type = None;
                                    }
                                    self.dirty = true;
                                }
                                for ft in FileType::ALL {
                                    if ui
                                        .selectable_label(second_same == Some(Some(ft)), ft.label())
                                        .clicked()
                                    {
                                        // frames whose first format or depth rules it out
                                        // keep theirs
                                        for f in &mut self.frames {
                                            if f.settings.second_choices().contains(&ft) {
                                                f.settings.second_file_type = Some(ft);
                                            }
                                        }
                                        self.dirty = true;
                                    }
                                }
                            });
                        ui.end_row();
                        if self
                            .frames
                            .iter()
                            .any(|f| f.queued && f.settings.second().is_some())
                        {
                            ui.label("Second Format Subfolder");
                            ui.horizontal(|ui| {
                                ui.checkbox(&mut self.output.second_in_subfolder, "");
                                ui.add_enabled(
                                    self.output.second_in_subfolder,
                                    egui::TextEdit::singleline(&mut self.output.second_subfolder)
                                        .hint_text("named after the format")
                                        .desired_width(196.0),
                                );
                            });
                            ui.end_row();
                        }
                        // JPEG quality for the queued JPEG frames (one value for all of them)
                        let jpeg: Vec<usize> = self
                            .frames
                            .iter()
                            .enumerate()
                            .filter(|(_, f)| {
                                f.queued
                                    && (f.settings.file_type == FileType::Jpeg
                                        || f.settings.second() == Some(FileType::Jpeg))
                            })
                            .map(|(i, _)| i)
                            .collect();
                        if let Some(&first) = jpeg.first() {
                            ui.label("Quality");
                            ui.horizontal(|ui| {
                                let mut q = f32::from(self.frames[first].settings.jpeg_quality);
                                ui.spacing_mut().slider_width = 168.0;
                                ui.add(egui::Slider::new(&mut q, 50.0..=100.0).show_value(false));
                                typed_f32(ui, "batch_jpeg_q", &mut q, 50.0..=100.0, 0, 40.0);
                                let q = q.round().clamp(50.0, 100.0) as u8;
                                for &i in &jpeg {
                                    if self.frames[i].settings.jpeg_quality != q {
                                        self.frames[i].settings.jpeg_quality = q;
                                        self.dirty = true;
                                    }
                                }
                            });
                            ui.end_row();
                        }
                        // each file is named from its frame's Name (Scan Dimensions); show
                        // those, not the app-wide fallback, which only names unnamed frames
                        ui.label("File Name");
                        let names: Vec<String> = self
                            .frames
                            .iter()
                            .filter(|f| f.queued)
                            .map(|f| {
                                let n = f.name.trim();
                                if n.is_empty() {
                                    self.output.name.clone()
                                } else {
                                    n.to_string()
                                }
                            })
                            .collect();
                        let shown = match names.as_slice() {
                            [] => "–".to_string(),
                            [one] => one.clone(),
                            [a, b] => format!("{a}, {b}"),
                            [first, .., last] => format!("{first} … {last} ({})", names.len()),
                        };
                        ui.add_sized([220.0, 18.0], egui::Label::new(shown).truncate())
                            .on_hover_text(format!(
                                "Each file takes its frame's Name from Scan Dimensions:
{}",
                                names.join(
                                    "
"
                                )
                            ));
                        ui.end_row();
                        ui.label("Export To");
                        ui.horizontal(|ui| {
                            let mut p = self.output.folder.display().to_string();
                            ui.add(
                                egui::TextEdit::singleline(&mut p)
                                    .desired_width(196.0)
                                    .interactive(false),
                            );
                            if icon_small(ui, Icon::Folder, "Choose folder").clicked()
                                && let Some(d) = rfd::FileDialog::new().pick_folder()
                            {
                                self.output.folder = d;
                            }
                        });
                        ui.end_row();
                        ui.label("Put in Subfolder");
                        ui.horizontal(|ui| {
                            ui.checkbox(&mut self.batch_subfolder, "");
                            ui.add_enabled(
                                self.batch_subfolder,
                                egui::TextEdit::singleline(&mut self.batch_subfolder_name)
                                    .desired_width(196.0),
                            );
                        });
                        ui.end_row();
                    });
                ui.add_space(8.0);
                ui.separator();
                ui.horizontal(|ui| {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.button("Export").clicked() {
                            do_export = true;
                        }
                        if ui.button("Cancel").clicked() {
                            cancel = true;
                        }
                    });
                });
            });
        self.show_batch_dialog = open && !cancel && !do_export;
        if do_export {
            let folder = if self.batch_subfolder && !self.batch_subfolder_name.trim().is_empty() {
                self.output.folder.join(self.batch_subfolder_name.trim())
            } else {
                self.output.folder.clone()
            };
            self.export_to(true, folder);
        }
    }
}

pub(super) fn radius_label(r: u32) -> String {
    match r {
        0 => "1 Pixel".into(),
        n => format!("{0} × {0} px", 2 * n + 1),
    }
}

/// File sizes in binary megabytes, "MB" [V: 2400 ppi 24-bit
/// frame shows 80 MB where 6 bytes per pixel in decimal MB gave 172].
fn human_mib(bytes: f64) -> String {
    let mib = bytes / 1_048_576.0;
    if mib >= 1024.0 {
        format!("{:.1} GB", mib / 1024.0)
    } else {
        format!("{mib:.0} MB")
    }
}

/// Show a written file in the system file manager.
pub(super) fn reveal(path: &std::path::Path) {
    #[cfg(target_os = "windows")]
    let r = {
        use std::os::windows::process::CommandExt;
        std::process::Command::new("explorer")
            .raw_arg(format!("/select,\"{}\"", path.display()))
            .spawn()
    };
    #[cfg(target_os = "macos")]
    let r = std::process::Command::new("open")
        .arg("-R")
        .arg(path)
        .spawn();
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    let r = std::process::Command::new("xdg-open")
        .arg(path.parent().unwrap_or(path))
        .spawn();
    if let Err(e) = r {
        log::warn!("could not open the file manager: {e}");
    }
}

/// Compact region-mask selector + bounds editor + on-canvas Edit Mask toggle for IR Dust.
fn region_mask_ui(
    ui: &mut egui::Ui,
    id_salt: impl std::hash::Hash + Copy + std::fmt::Debug,
    mask: &mut crate::state::RegionMask,
    mask_edit: &mut super::MaskEdit,
    target: super::MaskEdit,
) {
    ui.horizontal(|ui| {
        ui.label("Region");
        egui::ComboBox::from_id_salt((id_salt, "shape"))
            .selected_text(mask.shape.label())
            .width(86.0)
            .show_ui(ui, |ui| {
                for sh in crate::state::MaskShapeKind::ALL {
                    ui.selectable_value(&mut mask.shape, sh, sh.label());
                }
            });
        if mask.shape != crate::state::MaskShapeKind::None {
            ui.checkbox(&mut mask.invert, "Invert");
            let editing = *mask_edit == target;
            if ui
                .selectable_label(editing, "Edit Region")
                .on_hover_text(
                    "Drag on the preview to draw/resize this mask without moving the red frame (Esc or right-click exits)",
                )
                .clicked()
            {
                *mask_edit = if editing {
                    super::MaskEdit::None
                } else {
                    target
                };
            }
        } else if *mask_edit == target {
            *mask_edit = super::MaskEdit::None;
        }
    });
    if mask.shape != crate::state::MaskShapeKind::None {
        ui.horizontal(|ui| {
            let mut l = mask.rect[0] * 100.0;
            let mut t = mask.rect[1] * 100.0;
            let mut r = mask.rect[2] * 100.0;
            let mut b = mask.rect[3] * 100.0;
            ui.small("L");
            if typed_f32(ui, (id_salt, "l"), &mut l, 0.0..=99.0, 0, 34.0) {
                mask.rect[0] = (l / 100.0).min(mask.rect[2] - 0.02).max(0.0);
            }
            ui.small("T");
            if typed_f32(ui, (id_salt, "t"), &mut t, 0.0..=99.0, 0, 34.0) {
                mask.rect[1] = (t / 100.0).min(mask.rect[3] - 0.02).max(0.0);
            }
            ui.small("R");
            if typed_f32(ui, (id_salt, "r"), &mut r, 1.0..=100.0, 0, 34.0) {
                mask.rect[2] = (r / 100.0).max(mask.rect[0] + 0.02).min(1.0);
            }
            ui.small("B");
            if typed_f32(ui, (id_salt, "b"), &mut b, 1.0..=100.0, 0, 34.0) {
                mask.rect[3] = (b / 100.0).max(mask.rect[1] + 0.02).min(1.0);
            }
        });
    }
}

/// Failure messages under Scanner Status, readable on the dark panels [our choice].
const ERROR_TEXT: Color32 = Color32::from_rgb(255, 138, 128);
/// Text the user should not miss, but no error.
pub(super) const NOTE_TEXT: Color32 = Color32::from_rgb(240, 170, 60);

/// The UI zoom factor in Touchscreen Mode (ui spec §5e) [our choice].
const TOUCH_ZOOM: f32 = 1.3;

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        // Touchscreen Mode (ui spec §5e): the whole interface is drawn at TOUCH_ZOOM, so
        // fixed-size widgets (the Loupe, the status bar, number boxes, checkboxes) grow with
        // everything else, and controls get a little more room between them. The preview
        // texture follows `pixels_per_point`, so the image stays sharp.
        let zoom = if self.touchscreen_mode {
            TOUCH_ZOOM
        } else {
            1.0
        };
        if (ctx.zoom_factor() - zoom).abs() > f32::EPSILON {
            ctx.set_zoom_factor(zoom);
        }
        let on = self.touchscreen_mode;
        ctx.data_mut(|d| d.insert_temp(egui::Id::unique(TOUCH_ID), on));
        ctx.style_mut_of(ctx.theme(), |st| {
            if self.touchscreen_mode {
                st.spacing.interact_size = Vec2::new(40.0, 22.0);
                st.spacing.item_spacing = Vec2::new(8.0, 5.0);
                st.spacing.button_padding = Vec2::new(6.0, 3.0);
                st.spacing.icon_width = 18.0;
                st.spacing.icon_width_inner = 11.0;
            } else {
                st.spacing.interact_size = Vec2::new(40.0, 18.0);
                st.spacing.item_spacing = Vec2::new(8.0, 3.0);
                st.spacing.button_padding = Vec2::new(4.0, 1.0);
                st.spacing.icon_width = 14.0;
                st.spacing.icon_width_inner = 8.0;
            }
            st.spacing.slider_rail_height = 6.0;
            // secondary ("weak") text, e.g. the line under Scanner Status: the same grey,
            // less faded than egui's 0.6, which was hard to read on the dark panels
            // (user feedback 2026-11-28; ui-layout spec, "Secondary text contrast")
            st.visuals.weak_text_alpha = 0.85;
            st.text_styles
                .insert(egui::TextStyle::Body, FontId::proportional(12.5));
            st.text_styles
                .insert(egui::TextStyle::Button, FontId::proportional(12.5));
            st.text_styles
                .insert(egui::TextStyle::Small, FontId::proportional(10.0));
        });
        self.poll(&ctx);
        self.guard_close(&ctx);
        self.handle_shortcuts(&ctx);
        self.sync_gray_output();
        self.sync_input_profile();
        if self.dirty {
            self.request_preview();
        }
        egui::Panel::top("menu").show(ui, |ui| self.menu_bar(ui));
        egui::Panel::top("toolbar").show(ui, |ui| self.toolbar(ui));
        egui::Panel::bottom("status").show(ui, |ui| self.status_bar(ui));
        let strip_w = 66.0;
        egui::Panel::left("tool_strip")
            .exact_size(strip_w)
            .resizable(false)
            .show(ui, |ui| {
                let r = ui.interact(ui.max_rect(), ui.scope_id().with("strip"), Sense::click());
                r.context_menu(|ui| self.strip_menu(ui));
                self.tool_strip(ui);
            });
        egui::Panel::right("right_column")
            .default_size(370.0)
            .size_range(300.0..=860.0)
            .show(ui, |ui| self.left_column(ui));
        // no inner margin: the status bar and the embedded Loupe sit flush with the edges
        egui::CentralPanel::default()
            .frame(egui::Frame::central_panel(ui.style()).inner_margin(0))
            .show(ui, |ui| {
                // status bar under the preview: X, Y, Unit; black point, white point, film base
                egui::Panel::bottom("preview_status")
                    .resizable(false)
                    .show(ui, |ui| self.preview_status_bar(ui));
                // what is left above the status bar (max_rect would include it)
                let preview = ui.available_rect_before_wrap();
                self.canvas(ui);
                self.loupe_window(ui, preview);
            });
        self.loupe_large = false;
        self.windows(&ctx);
        self.options_window(&ctx);
        self.preset_dialogs(&ctx);
        self.it8_window(&ctx);
        self.focus_tune_window(&ctx);
        self.metadata_window(&ctx);
        self.neg_profile_editor_window(&ctx);
        self.slide_profile_editor_window(&ctx);
        self.debug_screenshot(&ctx);
        self.track_history(&ctx);
        if self.dirty {
            self.request_preview();
        }
    }

    fn save(&mut self, storage: &mut dyn eframe::Storage) {
        storage.set_string(
            "icon_size",
            match self.icon_size {
                IconSize::Normal => "normal",
                IconSize::Medium => "medium",
                IconSize::Small => "small",
            }
            .into(),
        );
        storage.set_string(
            "text_visible",
            if self.text_visible { "1" } else { "0" }.into(),
        );
        self.save_all_state();
    }
}

/// Standard film/sheet formats as `(label, short_side_mm, long_side_mm)`.
const FORMAT_PRESETS: &[(&str, f32, f32)] = &[
    ("35 mm (24 × 36 mm)", 24.0, 36.0),
    ("35 mm Half-Frame (18 × 24 mm)", 18.0, 24.0),
    ("6 × 4.5 cm (41.5 × 56 mm)", 41.5, 56.0),
    ("6 × 6 cm (56 × 56 mm)", 56.0, 56.0),
    ("6 × 7 cm (56 × 69.5 mm)", 56.0, 69.5),
    ("6 × 9 cm (56 × 84 mm)", 56.0, 84.0),
    ("4 × 5 inch (102 × 127 mm)", 102.0, 127.0),
    ("8 × 10 inch (203 × 254 mm)", 203.0, 254.0),
];

/// Relative tolerance (±5 %) for matching a frame's physical dimensions to a standard film
/// format preset instead of showing "Custom".
const FORMAT_MATCH_TOLERANCE: f32 = 0.05;

/// Match a frame's display dimensions `(in_w_mm, in_h_mm)` against `formats` (each
/// `(short_mm, long_mm)`), returning the index of the closest one within ±5 % on both sides
/// (either directly or uniformly fitted to the display bed `(disp_bed_w_in, disp_bed_h_in)`).
fn match_format_preset(
    formats: &[(f32, f32)],
    in_w_mm: f32,
    in_h_mm: f32,
    is_portrait: bool,
    disp_bed_w_in: f32,
    disp_bed_h_in: f32,
) -> Option<usize> {
    let (cur_short, cur_long) = (in_w_mm.min(in_h_mm), in_w_mm.max(in_h_mm));
    let mut best: Option<(usize, f32)> = None;
    for (idx, &(s, l)) in formats.iter().enumerate() {
        let mut score: Option<f32> = None;
        let rel_s = (cur_short - s).abs() / s;
        let rel_l = (cur_long - l).abs() / l;
        if rel_s <= FORMAT_MATCH_TOLERANCE && rel_l <= FORMAT_MATCH_TOLERANCE {
            score = Some(rel_s + rel_l);
        }
        let (req_w, req_h) = if is_portrait {
            (s / 25.4, l / 25.4)
        } else {
            (l / 25.4, s / 25.4)
        };
        let fit = (disp_bed_w_in / req_w).min(disp_bed_h_in / req_h);
        if fit < 1.0 && fit > 0.0 {
            let fw = req_w * fit * 25.4;
            let fh = req_h * fit * 25.4;
            let rel_w = (in_w_mm - fw).abs() / fw;
            let rel_h = (in_h_mm - fh).abs() / fh;
            if rel_w <= FORMAT_MATCH_TOLERANCE && rel_h <= FORMAT_MATCH_TOLERANCE {
                let fit_score = rel_w + rel_h;
                score = Some(match score {
                    Some(prev) => prev.min(fit_score),
                    None => fit_score,
                });
            }
        }
        if let Some(sc) = score
            && best.is_none_or(|(_, best_sc)| sc < best_sc)
        {
            best = Some((idx, sc));
        }
    }
    best.map(|(idx, _)| idx)
}

/// Amber notice in the panels of IR Dust and Exposure Merge on a zoomed-out scanner overview
/// (frames/prescan spec §2.5, ui-layout spec §4a). Their own scan button zooms in too.
fn overview_zoom_note(ui: &mut egui::Ui, msg: &str) {
    ui.colored_label(Color32::from_rgb(230, 190, 90), msg);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn presets() -> Vec<(f32, f32)> {
        FORMAT_PRESETS.iter().map(|&(_, s, l)| (s, l)).collect()
    }

    #[test]
    fn an_added_frame_size_is_matched_after_the_built_in_ones() {
        // 6 × 12 cm added by the user (56 × 112 mm) sits after the eight built-in formats
        let mut f = presets();
        f.push((56.0, 112.0));
        assert_eq!(
            match_format_preset(&f, 112.0, 56.0, false, 6.0, 9.5),
            Some(FORMAT_PRESETS.len())
        );
        assert_eq!(
            match_format_preset(&presets(), 112.0, 56.0, false, 6.0, 9.5),
            None
        );
    }

    #[test]
    fn format_preset_matches_within_five_percent_and_rejects_outside() {
        // 35 mm is 24 × 36 mm; +4.5 % on both sides still matches 35 mm (index 0).
        assert_eq!(
            match_format_preset(&presets(), 36.0 * 1.045, 24.0 * 1.045, false, 6.0, 9.5),
            Some(0)
        );
        // -4.5 % on both sides still matches 35 mm (e.g. mounted slide aperture 23 × 34.5 mm).
        assert_eq!(
            match_format_preset(&presets(), 23.0, 34.5, true, 6.0, 9.5),
            Some(0)
        );
        // +6 % exceeds ±5 % tolerance → Custom (None).
        assert_eq!(
            match_format_preset(&presets(), 36.0 * 1.06, 24.0, false, 6.0, 9.5),
            None
        );
        // 6 × 4.5 cm (41.5 × 56 mm) with ±4 % deviation matches index 2.
        assert_eq!(
            match_format_preset(&presets(), 57.8, 40.0, false, 6.0, 9.5),
            Some(2)
        );
        // 6 × 6 cm (56 × 56 mm) with slight deviation matches index 3.
        assert_eq!(
            match_format_preset(&presets(), 54.0, 57.5, false, 6.0, 9.5),
            Some(3)
        );
        // 35 mm half-frame (18 × 24 mm) with slight deviation matches index 1.
        assert_eq!(
            match_format_preset(&presets(), 18.5, 23.2, true, 6.0, 9.5),
            Some(1)
        );
    }

    #[test]
    fn format_preset_matches_bed_fitted_within_five_percent() {
        // 8 × 10 inch (203 × 254 mm) fitted onto a 6 × 9.5 inch bed (portrait):
        // fit = (6 / (203/25.4)).min(9.5 / (254/25.4)) = 6 / 7.9921 = 0.75074 -> 152.4 × 190.69 mm
        assert_eq!(
            match_format_preset(&presets(), 150.0, 193.0, true, 6.0, 9.5),
            Some(7)
        );
    }
}
