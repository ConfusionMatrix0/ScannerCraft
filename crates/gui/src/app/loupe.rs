//! The Loupe tool and the preview status bar (ui spec §4.2a and §5a).
//!
//! The Densitometer panel is gone. Its readings (R, G, B and K before → after), the loupe
//! and the Radius live in the Loupe, a window docked at the lower left of the preview. The
//! cursor position, the Unit and the black point, white point and film base buttons live in a
//! status bar under the preview. The Loupe has two views in one window, Measure (pixel
//! cells, Radius) and Magnify (the Preferences ▸ Loupe zoom), and can be locked on a
//! point. Sharpening and the dust tools reuse it: when one of their panels opens, the
//! Loupe is switched on in the Magnify view; the user may close it all the same.

use super::panels::{
    CHANNEL_COLORS, UNITS, icon_small, icon_toggle, icon_toggle_sense, radius_label,
};
use super::*;

/// The Loupe's view, one size for both the Measure and the Magnify view (ui spec §5a).
const LOUPE_SIZE: f32 = 260.0;
/// Magnified pixels across the measuring view (odd, so one sits in the centre).
const LOUPE_CELLS: i64 = 11;
/// One readings row: color, channel letter, and (before, after) text if measured.
type ReadingRow<'a> = (Color32, &'a str, Option<(String, String)>);
/// Width of the readings column beside the view, and the gap between them.
const READINGS_W: f32 = 112.0;
const GAP: f32 = 8.0;

/// Room for the titles above the buttons of the preview status bar.
const TITLE_H: f32 = 15.0;

/// The buttons of the black or the white point in the preview status bar (ui spec §4.2a).
struct PointButtons {
    title: &'static str,
    name: &'static str,
    lightest: bool,
    mode: super::Pipette,
    show: Icon,
    show_tip: &'static str,
    set: Icon,
    set_tip: &'static str,
}

const BLACK_POINT: PointButtons = PointButtons {
    title: "Black point",
    name: "black",
    lightest: false,
    mode: super::Pipette::Shadow,
    show: Icon::ShowBlackPoint,
    show_tip: "Click and hold to show black point",
    set: Icon::SetBlackPoint,
    set_tip: "Set the black point by hand: click the pixel to use as black",
};

const WHITE_POINT: PointButtons = PointButtons {
    title: "White point",
    name: "white",
    lightest: true,
    mode: super::Pipette::Highlight,
    show: Icon::ShowWhitePoint,
    show_tip: "Click and hold to show white point",
    set: Icon::SetWhitePoint,
    set_tip: "Set the white point by hand: click the pixel to use as white",
};

/// The title over a group that is already laid out in `buttons`.
fn group_title(ui: &egui::Ui, buttons: Rect, title: &str, enabled: bool) {
    ui.painter().text(
        buttons.center_top() - Vec2::new(0.0, 2.0),
        Align2::CENTER_BOTTOM,
        title,
        FontId::proportional(11.0),
        Color32::from_gray(if enabled { 165 } else { 100 }),
    );
}

impl App {
    /// The status bar under the preview: X, Y and Unit at the left, the buttons for the black
    /// point, the white point and the film base at the right, each group under its title.
    pub(super) fn preview_status_bar(&mut self, ui: &mut egui::Ui) {
        ui.add_space(TITLE_H);
        ui.horizontal(|ui| {
            // cursor position, X first
            let pos = match (self.densito, &self.source) {
                (Some((_, _, (u, v))), Some(src)) => {
                    let (w, h) = (src.full.width() as f32, src.full.height() as f32);
                    let dpi = src.dpi as f32;
                    let conv = |px: f32| match self.densito_unit {
                        0 => format!("{:.2}", px / dpi),
                        1 => format!("{:.1}", px / dpi * 25.4),
                        2 => format!("{:.2}", px / dpi * 2.54),
                        _ => format!("{:.0}", px * self.output.ppi as f32 / dpi),
                    };
                    Some((conv(u * w), conv(v * h)))
                }
                _ => None,
            };
            let (x, y) = pos.unwrap_or_else(|| ("–".into(), "–".into()));
            let mut position = ui.label("X").rect;
            ui.add_sized(
                [56.0, 16.0],
                egui::Label::new(egui::RichText::new(x).monospace()),
            );
            ui.label("Y");
            ui.add_sized(
                [56.0, 16.0],
                egui::Label::new(egui::RichText::new(y).monospace()),
            );
            let unit = egui::ComboBox::from_id_salt("d_unit")
                .selected_text(UNITS[self.densito_unit])
                .width(56.0)
                .show_ui(ui, |ui| {
                    for (i, u) in UNITS.iter().enumerate() {
                        ui.selectable_value(&mut self.densito_unit, i, *u);
                    }
                })
                .response
                .on_hover_text("Unit of the position");
            position = position.union(unit.rect);

            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let can = self.has_preview();
                // three groups, each with Show first; laid out right to left
                // film base (negative spec §5.4b): Auto, Pick, Show
                let base_ok = self.film_base_pickable();
                let nb = self.settings().neg_base.clone();
                let r = ui
                    .add_enabled_ui(base_ok, |ui| {
                        icon_toggle(
                            ui,
                            Icon::FilmBaseAuto,
                            false,
                            "Film base: search the bare film around the frame again (Auto)",
                        )
                    })
                    .inner;
                let mut group = r.rect;
                if r.clicked() {
                    self.settings_mut().neg_base = crate::state::FilmBase::default();
                    self.refresh_negative_levels();
                    self.status = format!("Film base: {}.", self.settings().neg_base.source_label());
                }
                let picking = self.pipette == super::Pipette::FilmBase;
                let r = ui
                    .add_enabled_ui(base_ok, |ui| {
                        icon_toggle(ui, Icon::PickFilmBase, picking, super::PICK_BASE_TIP)
                    })
                    .inner;
                if r.clicked() {
                    self.toggle_film_base_pick();
                }
                let r = ui
                    .add_enabled_ui(base_ok && !nb.used.is_empty(), |ui| {
                        icon_toggle_sense(
                            ui,
                            Icon::ShowFilmBase,
                            self.base_mark,
                            "Click and hold to show where the film base was read",
                            Sense::drag(),
                        )
                    })
                    .inner;
                self.base_mark = r.is_pointer_button_down_on() || r.dragged();
                group = group.union(r.rect);
                group_title(ui, group, "Film base", base_ok);
                // on one line with the titles of the button groups, which are taller
                position.min.y = group.top();
                group_title(ui, position, "Position", true);

                // the white point, then the black point: Set, Show.
                // Set arms the Histogram's Highlight / Shadow pipette: the next click on the
                // preview picks the pixel to use, for when the automatic point is wrong
                // (a scratch read as the lightest point, say).
                let mut held = None;
                for p in [&WHITE_POINT, &BLACK_POINT] {
                    ui.separator();
                    let armed = self.pipette == p.mode;
                    let r = ui
                        .add_enabled_ui(can, |ui| icon_toggle(ui, p.set, armed, p.set_tip))
                        .inner;
                    let mut group = r.rect;
                    if r.clicked() {
                        if armed {
                            self.pipette = super::Pipette::None;
                        } else {
                            self.cancel_interactive_modes();
                            self.pipette = p.mode;
                            self.loupe_on = true;
                            self.status = format!(
                                "Click the pixel to use as the {} point (Esc or right-click cancels).",
                                p.name
                            );
                        }
                    }
                    let on = self.extreme_mark.is_some_and(|(l, _)| l == p.lightest);
                    // a drag sense stays down for as long as the button is held; a click
                    // sense let go after egui's 0.8 s click window and the mark vanished
                    let r = ui
                        .add_enabled_ui(can, |ui| {
                            icon_toggle_sense(ui, p.show, on, p.show_tip, Sense::drag())
                        })
                        .inner;
                    if r.is_pointer_button_down_on() || r.dragged() {
                        held = Some(p.lightest);
                    }
                    group = group.union(r.rect);
                    group_title(ui, group, p.title, can);
                }
                // the mark shows only while a Show button is held (ui spec §4.2a)
                match held {
                    Some(l) if self.extreme_mark.map(|(m, _)| m) != Some(l) => {
                        self.extreme_mark = self.extreme_point(l).map(|p| (l, p));
                        // centre the Loupe (and its readings) on the marked point; it
                        // stays there until the pointer next moves over the preview
                        if let Some((_, p)) = self.extreme_mark {
                            self.sample_densitometer(p);
                        }
                    }
                    Some(_) => {}
                    None => self.extreme_mark = None,
                }

            });
        });
    }

    /// The darkest (`lightest == false`) or lightest point of the active frame in the
    /// processed preview, display-normalised. Luminance is Rec. 601 luma, averaged over the
    /// Loupe's Radius so a single noisy pixel does not win; ties go to the first point in
    /// reading order (ui spec §4.2a, our choice).
    pub(super) fn extreme_point(&self, lightest: bool) -> Option<Pos2> {
        let tex = self.display_rect_of(self.texture_area);
        let frame = self.display_rect_of(self.frames[self.active].rect);
        let area = frame.intersect(tex);
        if !area.is_positive() {
            return None;
        }
        let to_px = |p: Pos2, w: usize, h: usize| {
            (
                (((p.x - tex.min.x) / tex.width()) * w as f32).clamp(0.0, w as f32) as usize,
                (((p.y - tex.min.y) / tex.height()) * h as f32).clamp(0.0, h as f32) as usize,
            )
        };
        if let Some(proc) = self.processed.as_ref() {
            let (w, h) = (proc.width() as usize, proc.height() as usize);
            if w == 0 || h == 0 {
                return None;
            }
            let (x0, y0) = to_px(area.min, w, h);
            let (x1, y1) = to_px(area.max, w, h);
            let p = extreme_in(
                proc,
                (x0, y0, x1, y1),
                self.densito_radius as usize,
                lightest,
            )?;
            return Some(Pos2::new(
                tex.min.x + (p.0 as f32 + 0.5) / w as f32 * tex.width(),
                tex.min.y + (p.1 as f32 + 0.5) / h as f32 * tex.height(),
            ));
        }
        if self.gpu_active
            && let Some(gpu) = self.gpu.as_ref()
            && let Some((gw, gh, rgba)) = gpu.readback_display_rgba8()
        {
            let (w, h) = (gw as usize, gh as usize);
            if w == 0 || h == 0 {
                return None;
            }
            let (x0, y0) = to_px(area.min, w, h);
            let (x1, y1) = to_px(area.max, w, h);
            let p = extreme_in_rgba8(
                &rgba,
                w,
                (x0, y0, x1, y1),
                self.densito_radius as usize,
                lightest,
            )?;
            return Some(Pos2::new(
                tex.min.x + (p.0 as f32 + 0.5) / w as f32 * tex.width(),
                tex.min.y + (p.1 as f32 + 0.5) / h as f32 * tex.height(),
            ));
        }
        None
    }

    /// Called from an expanded Sharpening or dust panel: this frame, a detail tool wants
    /// the Loupe's Magnify view. `loupe_window` turns the Loupe on when the first such
    /// panel opens, unless the user closed it while one was open (ui spec §5a).
    pub(super) fn want_large_loupe(&mut self) {
        self.loupe_large = true;
    }

    /// Lock the Loupe on the point it shows, or let it follow the pointer again.
    pub(super) fn toggle_loupe_lock(&mut self) {
        self.loupe_locked = !self.loupe_locked;
        self.status = if self.loupe_locked {
            "Loupe locked on this point (press L or click the lock to release it).".into()
        } else {
            "Loupe follows the pointer again.".into()
        };
    }

    /// Open and close the Loupe as detail-tool panels open and close (ui spec §5a): the
    /// first panel to open switches it on in the Magnify view; when the last one closes,
    /// the Loupe goes back to how it was. Closing the Loupe meanwhile is respected.
    fn loupe_follow_tools(&mut self) {
        let tools = self.loupe_large;
        if tools && !self.loupe_tools_prev {
            if !self.loupe_dismissed {
                self.loupe_before_tools = Some((self.loupe_on, self.loupe_magnify));
                self.loupe_on = true;
                self.loupe_magnify = true;
            }
        } else if !tools && self.loupe_tools_prev {
            if let Some((on, magnify)) = self.loupe_before_tools.take() {
                // a Loupe the user closed by hand meanwhile stays closed
                if self.loupe_on {
                    self.loupe_on = on;
                }
                self.loupe_magnify = magnify;
            }
            self.loupe_dismissed = false;
        }
        self.loupe_tools_prev = tools;
    }

    /// The Loupe, embedded in the lower-left corner of `preview` (the preview area above
    /// the status bar, right of the tool strip): flush against both, in the panel colors,
    /// with a fixed size, so it neither floats nor stretches across the window. One size
    /// for both views (Measure and Magnify), switched in its header (ui spec §5a).
    pub(super) fn loupe_window(&mut self, ui: &egui::Ui, preview: Rect) {
        self.loupe_follow_tools();
        if !self.loupe_on {
            self.loupe_locked = false;
            return;
        }
        // a locked Loupe keeps measuring its point as the picture changes
        if self.loupe_locked && self.densito.is_some() {
            self.sample_densitometer(self.densito_at);
        }
        // the film-base view while Pick film base is active (negative spec §5.4b)
        let base_view = self.pipette == super::Pipette::FilmBase;
        let tools = self.loupe_large;
        let magnify = self.loupe_magnify && !base_view;
        let view = LOUPE_SIZE;
        let width = view + GAP + READINGS_W;
        let fill = ui.visuals().panel_fill;
        let edge = ui.visuals().widgets.noninteractive.bg_stroke;
        let shown = egui::Area::new(ui.make_persistent_id("loupe_dock"))
            .order(egui::Order::Foreground)
            .pivot(egui::Align2::LEFT_BOTTOM)
            .fixed_pos(preview.left_bottom())
            .show(ui.ctx(), |ui| {
                egui::Frame::NONE
                    .fill(fill)
                    .inner_margin(egui::Margin::same(6))
                    .show(ui, |ui| {
                        ui.set_width(width);
                        ui.horizontal(|ui| {
                            ui.strong("Loupe");
                            if magnify {
                                ui.weak(format!("{:.0}×", self.loupe_zoom));
                            }
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| self.loupe_header_buttons(ui, tools, base_view, magnify),
                            );
                        });
                        ui.add_space(2.0);
                        ui.horizontal_top(|ui| {
                            ui.spacing_mut().item_spacing.x = GAP;
                            if base_view {
                                self.loupe_view_base(ui, view);
                            } else if magnify {
                                self.loupe_view_large(ui, view);
                            } else {
                                self.loupe_view_cells(ui, view);
                            }
                            ui.vertical(|ui| {
                                ui.set_width(READINGS_W);
                                if base_view {
                                    self.loupe_base_readings(ui);
                                } else {
                                    self.loupe_readings(ui, magnify);
                                }
                            });
                        });
                    });
            });
        // separator lines on the two sides that face the preview
        let r = shown.response.rect;
        let p = ui.ctx().layer_painter(shown.response.layer_id);
        p.line_segment([r.left_top(), r.right_top()], edge);
        p.line_segment([r.right_top(), r.right_bottom()], edge);
    }

    /// The Loupe header's buttons, laid out right to left: Close, Lock, then the
    /// Magnify / Measure view toggle.
    fn loupe_header_buttons(
        &mut self,
        ui: &mut egui::Ui,
        tools: bool,
        base_view: bool,
        magnify: bool,
    ) {
        if icon_small(ui, Icon::Cancel, "Close the Loupe").clicked() {
            self.loupe_on = false;
            if tools {
                self.loupe_dismissed = true;
            }
        }
        let (lock_icon, lock_tip) = if self.loupe_locked {
            (
                Icon::Locked,
                "Locked on this point. Click or press L to follow the pointer again",
            )
        } else {
            (
                Icon::Unlocked,
                "Lock the Loupe on a point: press L, or middle-click, while pointing at it",
            )
        };
        if icon_toggle(ui, lock_icon, self.loupe_locked, lock_tip).clicked() {
            self.toggle_loupe_lock();
        }
        ui.separator();
        ui.spacing_mut().item_spacing.x = 2.0;
        let (m, d) = ui
            .add_enabled_ui(!base_view, |ui| {
                let m = icon_toggle(
                    ui,
                    Icon::Loupe,
                    magnify,
                    "Magnify: a smooth close-up at the Loupe zoom",
                );
                let d = icon_toggle(
                    ui,
                    Icon::Densitometer,
                    !magnify,
                    "Measure: single pixels, averaged over the Radius",
                );
                (m.clicked(), d.clicked())
            })
            .inner;
        if m {
            self.loupe_magnify = true;
        } else if d {
            self.loupe_magnify = false;
        }
    }

    /// R, G, B and K before → after, the swatches and Radius.
    fn loupe_readings(&mut self, ui: &mut egui::Ui, magnify: bool) {
        let reading = self.densito;
        // one monospace line per row, every value four characters wide, so the columns
        // line up exactly ("R  255 →  250", "K   12% →  14%")
        let k = |p: [u16; 3]| {
            100.0 - (f32::from(p[0]) + f32::from(p[1]) + f32::from(p[2])) / 3.0 / 655.35
        };
        let rows: [ReadingRow; 4] = [
            (
                CHANNEL_COLORS[1],
                "R",
                reading.map(|(b, a, _)| (format!("{:>4}", b[0] >> 8), format!("{:>4}", a[0] >> 8))),
            ),
            (
                CHANNEL_COLORS[2],
                "G",
                reading.map(|(b, a, _)| (format!("{:>4}", b[1] >> 8), format!("{:>4}", a[1] >> 8))),
            ),
            (
                CHANNEL_COLORS[3],
                "B",
                reading.map(|(b, a, _)| (format!("{:>4}", b[2] >> 8), format!("{:>4}", a[2] >> 8))),
            ),
            (
                ui.visuals().text_color(),
                "K",
                reading.map(|(b, a, _)| (format!("{:>3.0}%", k(b)), format!("{:>3.0}%", k(a)))),
            ),
        ];
        ui.spacing_mut().item_spacing.y = 1.0;
        for (col, name, vals) in rows {
            let (before, after) = vals.unwrap_or_else(|| ("   –".into(), "   –".into()));
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 0.0;
                ui.label(egui::RichText::new(name).monospace().color(col));
                ui.label(egui::RichText::new(format!(" {before} \u{2192} {after}")).monospace());
            });
        }
        ui.add_space(6.0);
        // before / after swatches
        let (r, _) = ui.allocate_exact_size(Vec2::new(READINGS_W, 12.0), Sense::hover());
        match reading {
            Some((b, a, _)) => {
                let c = |p: [u16; 3]| {
                    Color32::from_rgb((p[0] >> 8) as u8, (p[1] >> 8) as u8, (p[2] >> 8) as u8)
                };
                let (l, rr) = r.split_left_right_at_fraction(0.5);
                ui.painter().rect_filled(l, CornerRadius::ZERO, c(b));
                ui.painter().rect_filled(rr, CornerRadius::ZERO, c(a));
            }
            None => {
                ui.painter().rect_stroke(
                    r,
                    CornerRadius::ZERO,
                    Stroke::new(1.0, Color32::from_gray(70)),
                    StrokeKind::Inside,
                );
            }
        }
        // the Magnify view is for looking, not measuring: Radius belongs to Measure
        if magnify {
            return;
        }
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            ui.label("Radius");
            egui::ComboBox::from_id_salt("d_radius")
                .selected_text(radius_label(self.densito_radius))
                .width(READINGS_W - 48.0)
                .show_ui(ui, |ui| {
                    for r in 0..=2 {
                        ui.selectable_value(&mut self.densito_radius, r, radius_label(r));
                    }
                });
        });
    }
    /// The film-base view (negative spec §5.4b): the raw, uninverted prescan around the
    /// pointer, one cell per prescan pixel, lifted with a 2.2 gamma so dense film is
    /// visible, with the 1 mm sampling square outlined.
    fn loupe_view_base(&self, ui: &mut egui::Ui, size: f32) {
        let (rect, _) = ui.allocate_exact_size(Vec2::splat(size), Sense::hover());
        ui.painter()
            .rect_filled(rect, CornerRadius::ZERO, Color32::from_gray(30));
        let (Some(src), Some((_, _, (u, v)))) = (&self.source, self.densito) else {
            return;
        };
        let img = &src.preview;
        // enough prescan pixels across for the whole 2 mm search circle, plus a margin
        let px_per_mm = f64::from(src.dpi) * f64::from(src.preview_scale) / 25.4;
        let reach = (imgproc::negative::base::PICK_RADIUS_MM * px_per_mm).ceil() as i64;
        let cells = (2 * reach + 7).max(19) | 1;
        // everything stays inside the view
        let painter = ui.painter_at(rect);
        let (pw, ph) = (i64::from(img.width()), i64::from(img.height()));
        let (dw, dh) = if self.orientation.swaps() {
            (ph, pw)
        } else {
            (pw, ph)
        };
        let (du, dv) = self.orientation.to_display(u, v);
        let cell = size / cells as f32;
        let ch = usize::from(img.channels());
        let lift = |x: u16| ((f32::from(x) / 65535.0).powf(1.0 / 2.2) * 255.0) as u8;
        for j in 0..cells {
            for i in 0..cells {
                let (cu, cv) = (
                    du + (i - cells / 2) as f32 / dw as f32,
                    dv + (j - cells / 2) as f32 / dh as f32,
                );
                if !(0.0..1.0).contains(&cu) || !(0.0..1.0).contains(&cv) {
                    continue;
                }
                let (su, sv) = self.orientation.to_source(cu, cv);
                let (x, y) = ((su * pw as f32) as i64, (sv * ph as f32) as i64);
                if !(0..pw).contains(&x) || !(0..ph).contains(&y) {
                    continue;
                }
                let p = &img.row(y as u32)[x as usize * ch..x as usize * ch + ch];
                let g = |c: usize| lift(p[c.min(ch - 1)]);
                let edge = |k: i64| (k as f32 * cell).round();
                let r = Rect::from_min_max(
                    rect.min + Vec2::new(edge(i), edge(j)),
                    rect.min + Vec2::new(edge(i + 1), edge(j + 1)),
                );
                painter.rect_filled(r, CornerRadius::ZERO, Color32::from_rgb(g(0), g(1), g(2)));
            }
        }
        // the 2 mm search circle and the 1 mm square (used when no strip qualifies)
        let radius = (imgproc::negative::base::PICK_RADIUS_MM * px_per_mm) as f32 * cell;
        for (w, col) in [(3.0, Color32::BLACK), (1.4, crate::icons::FILM_BASE_TONE)] {
            painter.circle_stroke(rect.center(), radius, Stroke::new(w, col));
        }
        let square =
            imgproc::negative::base::px(imgproc::negative::base::PICK_MM, px_per_mm) as f32;
        let sq = Rect::from_center_size(rect.center(), Vec2::splat(square * cell));
        painter.rect_stroke(
            sq,
            CornerRadius::ZERO,
            Stroke::new(2.5, Color32::BLACK),
            StrokeKind::Outside,
        );
        painter.rect_stroke(
            sq,
            CornerRadius::ZERO,
            Stroke::new(1.2, crate::icons::FILM_BASE_TONE),
            StrokeKind::Outside,
        );
    }

    /// The film-base readings: the picked base's raw R, G, B in percent of full scale, how
    /// many strips it comes from (or the square's flatness), a swatch and the verdict
    /// (negative spec §5.4b).
    fn loupe_base_readings(&mut self, ui: &mut egui::Ui) {
        ui.strong("Film base");
        let pick = self
            .densito
            .and_then(|(_, _, (u, v))| self.film_base_pick(u, v));
        ui.spacing_mut().item_spacing.y = 1.0;
        for (c, name) in [(1, "R"), (2, "G"), (3, "B")] {
            let val = pick
                .as_ref()
                .map(|p| format!("{:>5.1} %", p.base[c - 1] * 100.0))
                .unwrap_or_else(|| "    –".into());
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 0.0;
                ui.label(
                    egui::RichText::new(name)
                        .monospace()
                        .color(CHANNEL_COLORS[c]),
                );
                ui.label(egui::RichText::new(format!(" {val}")).monospace());
            });
        }
        let detail = match &pick {
            Some(p) if p.strips > 0 => format!("{} readings", p.strips),
            Some(p) => format!(
                "Square, flatness {:.1} %",
                p.spread.iter().copied().fold(0.0, f64::max) * 100.0
            ),
            None => "–".into(),
        };
        ui.add(egui::Label::new(egui::RichText::new(detail).weak()).truncate());
        ui.add_space(4.0);
        let (r, _) = ui.allocate_exact_size(Vec2::new(READINGS_W, 12.0), Sense::hover());
        match &pick {
            Some(p) => {
                let g = |x: f64| (x.clamp(0.0, 1.0).powf(1.0 / 2.2) * 255.0).round() as u8;
                ui.painter().rect_filled(
                    r,
                    CornerRadius::ZERO,
                    Color32::from_rgb(g(p.base[0]), g(p.base[1]), g(p.base[2])),
                );
                // bare film found by the strips; otherwise the square's own verdict
                let verdict = if p.strips > 0 {
                    imgproc::negative::base::Verdict::BareFilm
                } else {
                    p.square
                };
                let col = if verdict == imgproc::negative::base::Verdict::BareFilm {
                    Color32::from_rgb(110, 200, 120)
                } else {
                    Color32::from_rgb(240, 170, 60)
                };
                ui.add_space(2.0);
                // one line, detail on hover, so the Loupe keeps its size as the verdict
                // changes
                ui.add(
                    egui::Label::new(egui::RichText::new(verdict.label()).color(col)).truncate(),
                )
                .on_hover_text(verdict.detail());
            }
            None => {
                ui.painter().rect_stroke(
                    r,
                    CornerRadius::ZERO,
                    Stroke::new(1.0, Color32::from_gray(70)),
                    StrokeKind::Inside,
                );
                ui.add_space(2.0);
                ui.label(" ");
            }
        }
    }

    /// The measuring view: the processed preview's pixels around the measured point, one
    /// cell per pixel, with the Radius square outlined.
    fn loupe_view_cells(&self, ui: &mut egui::Ui, size: f32) {
        let (rect, _) = ui.allocate_exact_size(Vec2::splat(size), Sense::hover());
        ui.painter()
            .rect_filled(rect, CornerRadius::ZERO, Color32::from_gray(30));
        if self.densito.is_none() {
            return;
        }
        let (w_u32, h_u32) = if let Some(proc) = &self.processed {
            (proc.width(), proc.height())
        } else if self.gpu_active
            && let Some(gpu) = &self.gpu
            && let Some(dims) = gpu.display_dims()
        {
            dims
        } else {
            return;
        };
        let (w, h) = (i64::from(w_u32), i64::from(h_u32));
        // display-normalised `densito_at` through `texture_area`, so zooming keeps the
        // exact pixels under the cursor
        let tex = self.display_rect_of(self.texture_area);
        let pu = ((self.densito_at.x - tex.min.x) / tex.width().max(1e-6)).clamp(0.0, 0.9999);
        let pv = ((self.densito_at.y - tex.min.y) / tex.height().max(1e-6)).clamp(0.0, 0.9999);
        let (cx, cy) = ((pu * w as f32) as i64, (pv * h as f32) as i64);
        let cell = size / LOUPE_CELLS as f32;
        let edge = |k: i64| (k as f32 * cell).round();
        if let Some(proc) = &self.processed {
            let ch = proc.channels() as usize;
            for j in 0..LOUPE_CELLS {
                for i in 0..LOUPE_CELLS {
                    let (x, y) = (cx + i - LOUPE_CELLS / 2, cy + j - LOUPE_CELLS / 2);
                    if !(0..w).contains(&x) || !(0..h).contains(&y) {
                        continue;
                    }
                    let p = &proc.row(y as u32)[x as usize * ch..x as usize * ch + ch];
                    let g = |c: usize| (p[c.min(ch - 1)] >> 8) as u8;
                    let r = Rect::from_min_max(
                        rect.min + Vec2::new(edge(i), edge(j)),
                        rect.min + Vec2::new(edge(i + 1), edge(j + 1)),
                    );
                    ui.painter().rect_filled(
                        r,
                        CornerRadius::ZERO,
                        Color32::from_rgb(g(0), g(1), g(2)),
                    );
                }
            }
        } else if let Some(gpu) = &self.gpu {
            let x0 = (cx - LOUPE_CELLS / 2).max(0) as u32;
            let y0 = (cy - LOUPE_CELLS / 2).max(0) as u32;
            let x1 = (cx + LOUPE_CELLS / 2 + 1).min(w) as u32;
            let y1 = (cy + LOUPE_CELLS / 2 + 1).min(h) as u32;
            if let Some((pw, _ph, patch)) = gpu.readback_display_patch(x0, y0, x1 - x0, y1 - y0) {
                for j in 0..LOUPE_CELLS {
                    for i in 0..LOUPE_CELLS {
                        let (x, y) = (cx + i - LOUPE_CELLS / 2, cy + j - LOUPE_CELLS / 2);
                        if !(i64::from(x0)..i64::from(x1)).contains(&x)
                            || !(i64::from(y0)..i64::from(y1)).contains(&y)
                        {
                            continue;
                        }
                        let idx = ((y - i64::from(y0)) as usize * pw as usize
                            + (x - i64::from(x0)) as usize)
                            * 4;
                        let r = Rect::from_min_max(
                            rect.min + Vec2::new(edge(i), edge(j)),
                            rect.min + Vec2::new(edge(i + 1), edge(j + 1)),
                        );
                        ui.painter().rect_filled(
                            r,
                            CornerRadius::ZERO,
                            Color32::from_rgb(patch[idx], patch[idx + 1], patch[idx + 2]),
                        );
                    }
                }
            }
        }
        let half = cell * (self.densito_radius as f32 + 0.5);
        ui.painter().rect_stroke(
            Rect::from_center_size(rect.center(), Vec2::splat(half * 2.0)),
            CornerRadius::ZERO,
            Stroke::new(1.0, Color32::from_rgb(230, 40, 40)),
            StrokeKind::Outside,
        );
        // one cell is one preview pixel
        let src_px_per_cell = self.src_px_per_image_px(w_u32, h_u32);
        let pts_per_src = cell / src_px_per_cell.max(1e-6);
        let first = Vec2::new((cx - LOUPE_CELLS / 2) as f32, (cy - LOUPE_CELLS / 2) as f32);
        let to_view = |d: Pos2| {
            let px = Vec2::new(
                (d.x - tex.min.x) / tex.width().max(1e-6) * w as f32,
                (d.y - tex.min.y) / tex.height().max(1e-6) * h as f32,
            );
            rect.min + (px - first) * cell
        };
        self.loupe_brush_mask(ui, rect, to_view, pts_per_src);
        let centre = rect.min + Vec2::splat(cell * (LOUPE_CELLS / 2) as f32 + cell * 0.5);
        self.loupe_brush_outline(ui, rect, centre, pts_per_src);
    }

    /// The painted dust brush mask in the Loupe while it is being edited (ui spec §5f),
    /// drawn like the preview's overlay. `to_view` maps a display-normalised point into the
    /// view; `pts_per_src_px` is the Loupe's points per source pixel.
    fn loupe_brush_mask(
        &self,
        ui: &egui::Ui,
        view: Rect,
        to_view: impl Fn(Pos2) -> Pos2,
        pts_per_src_px: f32,
    ) {
        let Some(tool) = self.pipette.brush_tool() else {
            return;
        };
        let Some(short_src) = self.frame_short_src_px() else {
            return;
        };
        let f = &self.frames[self.active];
        let brush = f.settings.dust_brush_of(tool);
        let [fx0, fy0, fx1, fy1] = [
            f.rect[0].min(f.rect[2]),
            f.rect[1].min(f.rect[3]),
            f.rect[0].max(f.rect[2]),
            f.rect[1].max(f.rect[3]),
        ];
        let (fw, fh) = (fx1 - fx0, fy1 - fy0);
        let (cx, cy) = self.orientation.to_display(fx0 + 0.5 * fw, fy0 + 0.5 * fh);
        let vc = to_view(Pos2::new(cx, cy));
        let (sin_a, cos_a) = f.angle.to_radians().sin_cos();
        let circles = brush.stamps.iter().map(|st| {
            let (dx, dy) = self
                .orientation
                .to_display(fx0 + st.at[0] * fw, fy0 + st.at[1] * fh);
            let mut vp = to_view(Pos2::new(dx, dy));
            if f.angle.abs() > 1e-4 {
                let rel = vp - vc;
                vp = vc + egui::vec2(rel.x * cos_a - rel.y * sin_a, rel.x * sin_a + rel.y * cos_a);
            }
            let r = (st.radius * short_src * pts_per_src_px).max(1.0);
            (vp, r, st.erase)
        });
        let p = ui.painter().with_clip_rect(view);
        super::canvas::paint_brush_mask(
            &p,
            circles,
            2.0,
            view,
            super::canvas::brush_tint(brush.mode),
        );
    }

    /// The dust brush outline in the Loupe while a brush mask is being edited (ui spec
    /// §5f), at `centre`, with `pts_per_src_px` Loupe points per source pixel; drawn only
    /// when it fits inside the view.
    fn loupe_brush_outline(&self, ui: &egui::Ui, view: Rect, centre: Pos2, pts_per_src_px: f32) {
        let Some(tool) = self.pipette.brush_tool() else {
            return;
        };
        let Some(short_src) = self.frame_short_src_px() else {
            return;
        };
        let brush = self.settings().dust_brush_of(tool);
        let r = (brush.size / 100.0 * short_src * pts_per_src_px).max(1.5);
        if r * 2.0 > view.width().min(view.height()) {
            return;
        }
        let erase = self.brush_erase || ui.input(|i| i.modifiers.alt);
        let col = if erase {
            Color32::from_gray(235)
        } else {
            match brush.mode {
                crate::state::BrushMode::Clean => Color32::from_rgb(60, 220, 90),
                crate::state::BrushMode::Focus => Color32::from_rgb(60, 200, 255),
                crate::state::BrushMode::Ignore => Color32::from_rgb(240, 70, 70),
            }
        };
        let p = ui.painter().with_clip_rect(view);
        p.circle_stroke(
            centre,
            r + 1.0,
            Stroke::new(1.0, Color32::from_black_alpha(160)),
        );
        p.circle_stroke(centre, r, Stroke::new(1.5, col));
    }

    /// Source (prescan) pixels per pixel of an image of `w × h` that covers the preview's
    /// texture area (the processed preview, or its texture).
    fn src_px_per_image_px(&self, w: u32, h: u32) -> f32 {
        let Some(src) = self.source.as_ref() else {
            return 1.0;
        };
        let a = self.texture_area;
        let sw = (a[2] - a[0]).abs() * src.full.width() as f32;
        let sh = (a[3] - a[1]).abs() * src.full.height() as f32;
        sw.max(sh) / (w.max(h) as f32).max(1.0)
    }

    /// The enlarged view for Sharpening and the dust tools: the live preview magnified at
    /// the Loupe zoom relative to the preview on screen, centred on the hovered point (or
    /// the active frame's centre). The
    /// preview is processed at preview resolution (USM spec §5), so zoom into the frame
    /// for the truest view.
    fn loupe_view_large(&self, ui: &mut egui::Ui, size: f32) {
        let (rect, _) = ui.allocate_exact_size(Vec2::splat(size), Sense::hover());
        ui.painter()
            .rect_filled(rect, CornerRadius::same(2), Color32::from_gray(24));
        let Some((tex_id, tex_sz)) = self.preview_tex_id_size() else {
            return;
        };
        let tex_disp = self.display_rect_of(self.texture_area);
        let centre = if self.densito.is_some() && tex_disp.contains(self.densito_at) {
            self.densito_at
        } else {
            let f = &self.frames[self.active];
            let (cx, cy) = self
                .orientation
                .to_display(0.5 * (f.rect[0] + f.rect[2]), 0.5 * (f.rect[1] + f.rect[3]));
            Pos2::new(cx, cy)
        };
        let u_c = ((centre.x - tex_disp.min.x) / tex_disp.width().max(1e-6)).clamp(0.0, 1.0);
        let v_c = ((centre.y - tex_disp.min.y) / tex_disp.height().max(1e-6)).clamp(0.0, 1.0);
        let zoom = self.loupe_zoom;
        // `zoom` times the preview as it is shown on screen, so zooming the preview zooms
        // the Loupe at once rather than when the zoomed prescan replaces the texture.
        // Before the preview is first drawn, fall back to `zoom` points per texture pixel.
        let s = self.preview_scale;
        let (half_u, half_v) = if s.x > 0.0 && s.y > 0.0 {
            (
                size / zoom / s.x / tex_disp.width().max(1e-6) * 0.5,
                size / zoom / s.y / tex_disp.height().max(1e-6) * 0.5,
            )
        } else {
            (
                size / zoom / tex_sz.x.max(1.0) * 0.5,
                size / zoom / tex_sz.y.max(1.0) * 0.5,
            )
        };
        let (half_u, half_v) = (half_u.clamp(0.001, 0.5), half_v.clamp(0.001, 0.5));
        let u0 = (u_c - half_u).clamp(0.0, (1.0 - 2.0 * half_u).max(0.0));
        let v0 = (v_c - half_v).clamp(0.0, (1.0 - 2.0 * half_v).max(0.0));
        let uv = Rect::from_min_max(
            Pos2::new(u0, v0),
            Pos2::new((u0 + 2.0 * half_u).min(1.0), (v0 + 2.0 * half_v).min(1.0)),
        );
        ui.painter().image(tex_id, rect, uv, Color32::WHITE);
        ui.painter().rect_stroke(
            rect,
            CornerRadius::same(2),
            Stroke::new(1.0, Color32::from_gray(85)),
            StrokeKind::Inside,
        );
        // the pointer's place in the view, and Loupe points per texture pixel
        let at = rect.min
            + Vec2::new(
                (u_c - uv.min.x) / uv.width().max(1e-6) * rect.width(),
                (v_c - uv.min.y) / uv.height().max(1e-6) * rect.height(),
            );
        let pts_per_tex_px = rect.width() / (uv.width() * tex_sz.x).max(1e-6);
        let src_per_tex = self.src_px_per_image_px(tex_sz.x as u32, tex_sz.y as u32);
        let pts_per_src = pts_per_tex_px / src_per_tex.max(1e-6);
        let to_view = |d: Pos2| {
            let u = (d.x - tex_disp.min.x) / tex_disp.width().max(1e-6);
            let v = (d.y - tex_disp.min.y) / tex_disp.height().max(1e-6);
            rect.min
                + Vec2::new(
                    (u - uv.min.x) / uv.width().max(1e-6) * rect.width(),
                    (v - uv.min.y) / uv.height().max(1e-6) * rect.height(),
                )
        };
        self.loupe_brush_mask(ui, rect, to_view, pts_per_src);
        self.loupe_brush_outline(ui, rect, at, pts_per_src);
    }
}

/// Same as [`extreme_in`] for an RGBA8 GPU display readback buffer (`stride = width * 4`).
fn extreme_in_rgba8(
    rgba: &[u8],
    stride_w: usize,
    (x0, y0, x1, y1): (usize, usize, usize, usize),
    r: usize,
    lightest: bool,
) -> Option<(usize, usize)> {
    let (aw, ah) = (x1.checked_sub(x0)?, y1.checked_sub(y0)?);
    if aw == 0 || ah == 0 {
        return None;
    }
    let mut sat = vec![0f64; (aw + 1) * (ah + 1)];
    for y in 0..ah {
        let row_base = (y0 + y) * stride_w * 4;
        let mut acc = 0f64;
        for x in 0..aw {
            let idx = row_base + (x0 + x) * 4;
            let luma = 0.299 * f64::from(rgba[idx])
                + 0.587 * f64::from(rgba[idx + 1])
                + 0.114 * f64::from(rgba[idx + 2]);
            acc += luma;
            sat[(y + 1) * (aw + 1) + x + 1] = sat[y * (aw + 1) + x + 1] + acc;
        }
    }
    let mut best: Option<((usize, usize), f64)> = None;
    for y in 0..ah {
        let (ya, yb) = (y.saturating_sub(r), (y + r + 1).min(ah));
        for x in 0..aw {
            let (xa, xb) = (x.saturating_sub(r), (x + r + 1).min(aw));
            let s = sat[yb * (aw + 1) + xb] - sat[ya * (aw + 1) + xb] - sat[yb * (aw + 1) + xa]
                + sat[ya * (aw + 1) + xa];
            let mean = s / ((yb - ya) * (xb - xa)) as f64;
            let better = match best {
                None => true,
                Some((_, b)) => {
                    if lightest {
                        mean > b
                    } else {
                        mean < b
                    }
                }
            };
            if better {
                best = Some(((x0 + x, y0 + y), mean));
            }
        }
    }
    best.map(|(p, _)| p)
}

/// The darkest or lightest pixel position in `area` (`x0, y0, x1, y1`, end-exclusive) of
/// `img`, by Rec. 601 luma averaged over a `(2r + 1)²` square clipped to the area. Ties go
/// to the first position in reading order.
fn extreme_in(
    img: &Image16,
    (x0, y0, x1, y1): (usize, usize, usize, usize),
    r: usize,
    lightest: bool,
) -> Option<(usize, usize)> {
    let (aw, ah) = (x1.checked_sub(x0)?, y1.checked_sub(y0)?);
    if aw == 0 || ah == 0 {
        return None;
    }
    let ch = img.channels() as usize;
    // summed-area table of luma over the area, (aw + 1) × (ah + 1)
    let mut sat = vec![0f64; (aw + 1) * (ah + 1)];
    for y in 0..ah {
        let row = img.row((y0 + y) as u32);
        let mut acc = 0f64;
        for x in 0..aw {
            let p = &row[(x0 + x) * ch..(x0 + x) * ch + ch];
            let luma = if ch >= 3 {
                0.299 * f64::from(p[0]) + 0.587 * f64::from(p[1]) + 0.114 * f64::from(p[2])
            } else {
                f64::from(p[0])
            };
            acc += luma;
            sat[(y + 1) * (aw + 1) + x + 1] = sat[y * (aw + 1) + x + 1] + acc;
        }
    }
    let mut best: Option<((usize, usize), f64)> = None;
    for y in 0..ah {
        let (ya, yb) = (y.saturating_sub(r), (y + r + 1).min(ah));
        for x in 0..aw {
            let (xa, xb) = (x.saturating_sub(r), (x + r + 1).min(aw));
            let s = sat[yb * (aw + 1) + xb] - sat[ya * (aw + 1) + xb] - sat[yb * (aw + 1) + xa]
                + sat[ya * (aw + 1) + xa];
            let mean = s / ((yb - ya) * (xb - xa)) as f64;
            let better = match best {
                None => true,
                Some((_, b)) => {
                    if lightest {
                        mean > b
                    } else {
                        mean < b
                    }
                }
            };
            if better {
                best = Some(((x0 + x, y0 + y), mean));
            }
        }
    }
    best.map(|(p, _)| p)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn grey(w: u32, h: u32, f: impl Fn(u32, u32) -> u16) -> Image16 {
        let mut im = Image16::new(w, h, 3);
        for y in 0..h {
            for x in 0..w {
                let v = f(x, y);
                im.row_mut(y)[(x * 3) as usize..(x * 3 + 3) as usize].fill(v);
            }
        }
        im
    }

    #[test]
    fn finds_darkest_and_lightest_inside_the_area() {
        // a ramp left to right, with a dark speck at (2, 2) and a bright one at (8, 5)
        let im = grey(12, 8, |x, y| match (x, y) {
            (2, 2) => 0,
            (8, 5) => 65535,
            _ => 20000 + x as u16 * 1000,
        });
        let all = (0, 0, 12, 8);
        assert_eq!(extreme_in(&im, all, 0, false), Some((2, 2)));
        assert_eq!(extreme_in(&im, all, 0, true), Some((8, 5)));
        // outside the area the specks do not count: the ramp's ends win
        let inner = (3, 0, 7, 8);
        assert_eq!(extreme_in(&im, inner, 0, false), Some((3, 0)));
        assert_eq!(extreme_in(&im, inner, 0, true), Some((6, 0)));
        assert_eq!(extreme_in(&im, (4, 4, 4, 8), 0, true), None);
    }

    #[test]
    fn radius_averaging_ignores_a_single_hot_pixel() {
        // one bright pixel at (2, 2); a bright 3 × 3 block centred on (8, 5) that is a
        // little dimmer than the pixel itself
        let im = grey(12, 8, |x, y| {
            if (x, y) == (2, 2) {
                65535
            } else if (7..=9).contains(&x) && (4..=6).contains(&y) {
                60000
            } else {
                10000
            }
        });
        let all = (0, 0, 12, 8);
        assert_eq!(extreme_in(&im, all, 0, true), Some((2, 2)));
        assert_eq!(extreme_in(&im, all, 1, true), Some((8, 5)));
    }
}
