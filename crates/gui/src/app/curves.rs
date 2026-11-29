//! The Curves panel (curves spec §2, `research/curves-tool.md`): the channel row, the graph
//! with its point and region gestures, presets, Reset, Refine Saturation and the region
//! sliders; and the targeted adjustment on the preview (§2c).
//!
//! The behaviour follows LightCraft's tone curve, the user's reference; the code is ours.

use super::panels::{CHANNEL_COLORS, icon_toggle};
use super::*;
use crate::state::{CurveChannel, CurvesSettings};
use imgproc::curves::{MAX_POINTS, MonotoneCurve, PRESETS, RegionCurve};

/// How close (points) a press must be to a point to grab it (curves spec §2a).
const POINT_GRAB: f32 = 10.0;
/// How close a press must be to the region curve to grab it (§2b).
const REGION_GRAB: f32 = 14.0;
/// Segments the drawn curve is made of.
const CURVE_SAMPLES: usize = 96;
/// Smallest x gap a dragged point keeps from its neighbours (§2a).
const GAP: f32 = 0.01;

/// A user's saved point-curve preset (kept in `prefs.ron`, curves spec §3e).
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize, Default)]
#[serde(default)]
pub struct CurvePreset {
    pub name: String,
    pub rgb: Vec<[f32; 2]>,
    pub red: Vec<[f32; 2]>,
    pub green: Vec<[f32; 2]>,
    pub blue: Vec<[f32; 2]>,
}

impl CurvePreset {
    fn matches(&self, c: &CurvesSettings) -> bool {
        self.rgb == c.rgb && self.red == c.red && self.green == c.green && self.blue == c.blue
    }
    fn apply(&self, c: &mut CurvesSettings) {
        c.rgb = self.rgb.clone();
        c.red = self.red.clone();
        c.green = self.green.clone();
        c.blue = self.blue.clone();
    }
}

/// A drag in progress on the graph or the preview.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum CurveDrag {
    /// Moving point `i` of the shown point curve.
    Point(usize),
    /// Bending region `j`: graph x, starting amount, starting screen y, pointer y so far.
    Region {
        j: usize,
        x: f64,
        amount0: f32,
        y0: f32,
        y: f32,
    },
}

/// The channel's drawing color.
fn channel_color(ch: CurveChannel) -> Color32 {
    match ch {
        CurveChannel::Red => CHANNEL_COLORS[1],
        CurveChannel::Green => CHANNEL_COLORS[2],
        CurveChannel::Blue => CHANNEL_COLORS[3],
        _ => Color32::from_gray(225),
    }
}

/// The curve shown for `ch`, as a function of the graph x.
fn shown_curve(c: &CurvesSettings, ch: CurveChannel) -> Box<dyn Fn(f64) -> f64> {
    if ch == CurveChannel::Region {
        let r = RegionCurve::new(c.region.map(f64::from), c.splits.map(f64::from));
        Box::new(move |x| r.at(x))
    } else {
        let pts: Vec<(f64, f64)> = c
            .points(ch)
            .iter()
            .map(|p| (f64::from(p[0]), f64::from(p[1])))
            .collect();
        let m = MonotoneCurve::new(&pts);
        Box::new(move |x| m.eval(x).clamp(0.0, 1.0))
    }
}

/// Move point `i` of `pts` to `(x, y)`, keeping it [`GAP`] from its neighbours (end points
/// may move inward only up to their neighbour).
fn move_point(pts: &mut [[f32; 2]], i: usize, x: f32, y: f32) {
    let n = pts.len();
    if i >= n {
        return;
    }
    let lo = if i == 0 { 0.0 } else { pts[i - 1][0] + GAP };
    let hi = if i + 1 >= n { 1.0 } else { pts[i + 1][0] - GAP };
    let x = if i == 0 {
        x.min(hi).max(0.0)
    } else if i + 1 == n {
        x.max(lo).min(1.0)
    } else if lo <= hi {
        x.clamp(lo, hi)
    } else {
        (pts[i - 1][0] + pts[i + 1][0]) / 2.0
    };
    pts[i] = [x, y.clamp(0.0, 1.0)];
}

/// Insert a point at `x`, `y` in x order; returns its index, or `None` when the curve is full.
fn insert_point(pts: &mut Vec<[f32; 2]>, x: f32, y: f32) -> Option<usize> {
    if pts.len() >= MAX_POINTS {
        return None;
    }
    let i = pts.iter().position(|p| p[0] > x).unwrap_or(pts.len());
    pts.insert(i, [x.clamp(0.0, 1.0), y.clamp(0.0, 1.0)]);
    Some(i)
}

impl App {
    /// Turn the targeted adjustment off (Esc, its toggle, another tool or picture mode
    /// taking over, or the Curves tool closing).
    pub(super) fn stop_curve_tat(&mut self) {
        if self.curve_tat_active {
            self.curve_drag = None;
        }
        self.curve_tat = false;
        self.curve_tat_active = false;
        self.curve_tat_x = None;
        self.curve_tat_shown = None;
        self.curve_tat_hover = None;
        self.curve_tat_at = None;
    }

    /// The input `x` of the shown curve that gives the shown tone `shown` (the curve rises,
    /// so by bisection; curves spec §2c).
    fn curve_input_of(&self, shown: f64) -> f64 {
        let f = shown_curve(&self.settings().curves, self.curve_channel);
        let (mut lo, mut hi) = (0.0f64, 1.0f64);
        for _ in 0..40 {
            let mid = (lo + hi) / 2.0;
            if f(mid) < shown {
                lo = mid;
            } else {
                hi = mid;
            }
        }
        (lo + hi) / 2.0
    }

    /// The cursor tag of the targeted adjustment: what a vertical drag at a pixel whose shown
    /// tone is `shown` changes, e.g. "Lights  ↕" or "RGB 142  ↕".
    pub(super) fn curve_tat_label(&self, shown: f64) -> String {
        let x = self
            .curve_tat_x
            .unwrap_or_else(|| self.curve_input_of(shown));
        let c = &self.settings().curves;
        match self.curve_channel {
            CurveChannel::Region => {
                let rc = RegionCurve::new(c.region.map(f64::from), c.splits.map(f64::from));
                let j = rc.region_at(x);
                let name = ["Shadows", "Darks", "Lights", "Highlights"][j];
                format!("{name} {:.0}  \u{2195}", c.region[j])
            }
            ch => {
                let name = match ch {
                    CurveChannel::Red => "Red",
                    CurveChannel::Green => "Green",
                    CurveChannel::Blue => "Blue",
                    _ => "RGB",
                };
                format!("{name} {:.0}  \u{2195}", x * 255.0)
            }
        }
    }

    /// The channels offered for the active frame: no Red / Green / Blue for a grey picture.
    fn curve_channels(&self) -> Vec<CurveChannel> {
        let s = self.settings();
        let grey = s.depth.is_gray() || s.active(Tool::ColorToGray);
        CurveChannel::ALL
            .into_iter()
            .filter(|c| {
                !grey
                    || !matches!(
                        c,
                        CurveChannel::Red | CurveChannel::Green | CurveChannel::Blue
                    )
            })
            .collect()
    }

    pub(super) fn curves_panel(&mut self, ui: &mut egui::Ui) {
        let channels = self.curve_channels();
        if !channels.contains(&self.curve_channel) {
            self.curve_channel = CurveChannel::Rgb;
        }
        // channel row in the Input Histogram's style (boxes with a blue outline when chosen);
        // the Region curve first, then RGB, Red, Green, Blue; targeted adjustment at the right
        ui.horizontal(|ui| {
            for ch in channels {
                let (r, resp) = ui.allocate_exact_size(Vec2::new(22.0, 18.0), Sense::click());
                let sel = self.curve_channel == ch;
                let p = ui.painter();
                match ch {
                    CurveChannel::Region => {
                        p.rect_filled(r.shrink(3.0), CornerRadius::same(2), Color32::from_gray(48));
                        icons::paint(p, r.shrink(3.0), Icon::Curves, Color32::from_gray(220));
                    }
                    _ => {
                        p.rect_filled(r.shrink(3.0), CornerRadius::same(2), channel_box_color(ch));
                    }
                }
                if sel {
                    p.rect_stroke(
                        r,
                        CornerRadius::same(3),
                        Stroke::new(1.5, Color32::from_rgb(90, 160, 255)),
                        StrokeKind::Inside,
                    );
                }
                // double-click resets that curve, as the Input Histogram's handles do
                let resp = resp.on_hover_text(format!("{}. Double-click to reset it", ch.label()));
                if resp.double_clicked() {
                    self.curve_channel = ch;
                    self.edit_settings(|s| s.curves.reset_channel(ch));
                } else if resp.clicked() {
                    self.curve_channel = ch;
                }
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let on = self.curve_tat;
                if icon_toggle(
                    ui,
                    Icon::Target,
                    on,
                    "Targeted adjustment: drag up or down on the picture to bend the curve at that tone (Esc stops)",
                )
                .clicked()
                {
                    if on {
                        self.stop_curve_tat();
                    } else {
                        // other picture modes off first (they would turn this off too)
                        self.cancel_interactive_modes();
                        self.focus_tool(Tool::Curves);
                        self.curve_tat = true;
                        self.status =
                            "Targeted adjustment on: drag up or down on the picture. Esc stops."
                                .into();
                    }
                }
            });
        });
        self.curve_graph(ui);
        self.curve_footer(ui);
        // one slider only (user feedback 2026-11-28: the region and split sliders were too
        // much); the region curve is shaped by dragging it on the graph
        // Refine Saturation only matters once a curve is shaped (user's choice, 2026-11-28)
        let shaped = !self.settings().curves.to_imgproc(false).is_identity();
        self.edit_settings(|s| {
            let c = &mut s.curves;
            if !shaped {
                return;
            }
            ui.checkbox(&mut c.luminance, "Luminance only").on_hover_text(
                "Apply the Region and RGB curves to brightness only, so colors keep their                  hue and saturation. The Red, Green and Blue curves still work per channel.",
            );
            super::panels::slider_row_def(
                ui,
                "Refine Saturation",
                &mut c.refine_saturation,
                0.0..=100.0,
                100.0,
                0,
                None,
            )
            .on_hover_text(
                "Strong curves also raise the colors' saturation. Lower this to keep the \
                 saturation the picture had before the curves.",
            );
        });
        self.curve_save_dialog(ui.ctx());
    }

    /// The square graph: background, histogram, grid, diagonal, the curve and its points,
    /// and the gestures of curves spec §2a / §2b.
    fn curve_graph(&mut self, ui: &mut egui::Ui) {
        let ch = self.curve_channel;
        let w = ui.available_width();
        let side = (w - 16.0).clamp(120.0, 340.0);
        let (outer, _) = ui.allocate_exact_size(Vec2::new(w, side + 8.0), Sense::hover());
        let r = Rect::from_min_size(
            Pos2::new(outer.left() + (w - side) / 2.0, outer.top() + 4.0),
            Vec2::splat(side),
        );
        let resp = ui.interact(
            r,
            ui.scope_id().with(("curve_graph", ch as u8)),
            Sense::click_and_drag(),
        );
        resp.context_menu(|ui| {
            if ui.button(format!("Reset {}", ch.label())).clicked() {
                self.edit_settings(|s| s.curves.reset_channel(ch));
                ui.close();
            }
            if ui.button("Reset All Curves").clicked() {
                self.edit_settings(|s| s.curves = CurvesSettings::default());
                ui.close();
            }
        });
        let hist = self.frame_output_histogram(&ui.ctx().clone());
        let c = self.settings().curves.clone();
        let p = ui.painter();
        p.rect_filled(r, CornerRadius::ZERO, Color32::from_gray(25));
        if let Some(h) = hist {
            draw_histogram(p, r, &h, ch);
        }
        for i in 1..4 {
            let f = i as f32 / 4.0;
            let g = Stroke::new(1.0, Color32::from_gray(52));
            p.line_segment(
                [
                    Pos2::new(r.left() + r.width() * f, r.top()),
                    Pos2::new(r.left() + r.width() * f, r.bottom()),
                ],
                g,
            );
            p.line_segment(
                [
                    Pos2::new(r.left(), r.top() + r.height() * f),
                    Pos2::new(r.right(), r.top() + r.height() * f),
                ],
                g,
            );
        }
        p.line_segment(
            [r.left_bottom(), r.right_top()],
            Stroke::new(1.0, Color32::from_gray(70)),
        );
        let to_screen = |x: f64, y: f64| {
            Pos2::new(
                r.left() + x as f32 * r.width(),
                r.bottom() - y as f32 * r.height(),
            )
        };
        let from_screen = |q: Pos2| {
            (
                ((q.x - r.left()) / r.width()).clamp(0.0, 1.0),
                ((r.bottom() - q.y) / r.height()).clamp(0.0, 1.0),
            )
        };
        let f = shown_curve(&c, ch);
        let line: Vec<Pos2> = (0..=CURVE_SAMPLES)
            .map(|i| {
                let x = i as f64 / CURVE_SAMPLES as f64;
                to_screen(x, f(x))
            })
            .collect();
        let color = channel_color(ch);
        // where the targeted adjustment acts: the hovered tone (or the dragged one) on the
        // curve, with its region shaded in the Region view (curves spec §2c)
        if self.curve_tat
            && let Some(shown) = self.curve_tat_hover
        {
            let x = self
                .curve_tat_x
                .unwrap_or_else(|| self.curve_input_of(shown));
            let accent = Color32::from_rgb(56, 189, 248);
            if ch == CurveChannel::Region {
                let rc = RegionCurve::new(c.region.map(f64::from), c.splits.map(f64::from));
                let (a, b) = rc.window(rc.region_at(x));
                p.rect_filled(
                    Rect::from_min_max(
                        Pos2::new(r.left() + a as f32 * r.width(), r.top()),
                        Pos2::new(r.left() + b as f32 * r.width(), r.bottom()),
                    ),
                    CornerRadius::ZERO,
                    accent.gamma_multiply(0.12),
                );
            }
            let sx = r.left() + x as f32 * r.width();
            p.line_segment(
                [Pos2::new(sx, r.top()), Pos2::new(sx, r.bottom())],
                Stroke::new(1.0, accent.gamma_multiply(0.8)),
            );
            p.circle_stroke(to_screen(x, f(x)), 6.0, Stroke::new(1.5, accent));
        }
        p.add(egui::Shape::line(line, Stroke::new(2.0, color)));
        let fine = ui.input(|i| i.modifiers.alt);
        let press = ui
            .input(|i| i.pointer.press_origin())
            .or(resp.interact_pointer_pos());

        if ch == CurveChannel::Region {
            let rc = RegionCurve::new(c.region.map(f64::from), c.splits.map(f64::from));
            // split positions as faint verticals
            for s in rc.splits {
                let x = r.left() + s as f32 * r.width();
                p.line_segment(
                    [Pos2::new(x, r.top()), Pos2::new(x, r.bottom())],
                    Stroke::new(1.0, Color32::from_gray(75)),
                );
            }
            let near = |q: Pos2| {
                let x = f64::from(from_screen(q).0);
                to_screen(x, rc.at(x)).distance(q)
            };
            let hovered = self.curve_drag.is_none()
                && resp.hover_pos().is_some_and(|q| near(q) <= REGION_GRAB);
            if resp.drag_started()
                && let Some(q) = press
                && near(q) <= REGION_GRAB
            {
                let x = f64::from(from_screen(q).0);
                let j = rc.region_at(x);
                let y0 = to_screen(x, rc.at(x)).y;
                self.curve_drag = Some(CurveDrag::Region {
                    j,
                    x,
                    amount0: c.region[j],
                    y0,
                    y: y0,
                });
            }
            let mut shown_region = None;
            if let Some(CurveDrag::Region {
                j,
                x,
                amount0,
                y0,
                y,
            }) = self.curve_drag
            {
                shown_region = Some(j);
                if resp.dragged() {
                    let dy = ui.input(|i| i.pointer.delta().y) * if fine { 0.1 } else { 1.0 };
                    let y = y + dy;
                    self.curve_drag = Some(CurveDrag::Region {
                        j,
                        x,
                        amount0,
                        y0,
                        y,
                    });
                    let per = rc.level_per_unit(j, x);
                    if per.abs() > f64::EPSILON {
                        let level = f64::from((y0 - y) / r.height());
                        let a = (f64::from(amount0) + level / per)
                            .clamp(-100.0, 100.0)
                            .round();
                        self.edit_settings(|s| s.curves.region[j] = a as f32);
                    }
                }
            } else if hovered && let Some(q) = resp.hover_pos() {
                shown_region = Some(rc.region_at(f64::from(from_screen(q).0)));
            }
            if let Some(j) = shown_region {
                let name = ["Shadows", "Darks", "Lights", "Highlights"][j];
                let v = self.settings().curves.region[j];
                ui.painter().text(
                    r.left_top() + Vec2::new(6.0, 4.0),
                    Align2::LEFT_TOP,
                    format!("{name} {v:.0}"),
                    FontId::proportional(11.0),
                    Color32::from_gray(170),
                );
            }
            if self.curve_drag.is_some() {
                ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
            } else if hovered {
                ui.ctx().set_cursor_icon(egui::CursorIcon::Grab);
            }
        } else {
            let pts = c.points(ch);
            let nearest = |q: Pos2| {
                pts.iter()
                    .enumerate()
                    .map(|(i, p)| (i, to_screen(f64::from(p[0]), f64::from(p[1])).distance(q)))
                    .min_by(|a, b| a.1.total_cmp(&b.1))
            };
            let hovered = resp
                .hover_pos()
                .and_then(nearest)
                .filter(|(_, d)| *d < POINT_GRAB)
                .map(|(i, _)| i);
            let dragging = match self.curve_drag {
                Some(CurveDrag::Point(i)) => Some(i),
                _ => None,
            };
            for (i, q) in pts.iter().enumerate() {
                let at = to_screen(f64::from(q[0]), f64::from(q[1]));
                if dragging == Some(i) || (dragging.is_none() && hovered == Some(i)) {
                    p.circle_filled(at, 5.5, color);
                    p.circle_stroke(at, 5.5, Stroke::new(1.0, Color32::from_gray(25)));
                } else {
                    p.circle_filled(at, 4.0, color);
                }
            }
            if let Some(q) = dragging.and_then(|i| pts.get(i)) {
                ui.painter().text(
                    r.left_top() + Vec2::new(6.0, 4.0),
                    Align2::LEFT_TOP,
                    format!("{:.0} / {:.0}", q[0] * 255.0, q[1] * 255.0),
                    FontId::proportional(11.0),
                    Color32::from_gray(170),
                );
            }
            let mut new_pts: Option<Vec<[f32; 2]>> = None;
            if resp.double_clicked()
                && let Some(q) = resp.interact_pointer_pos()
                && let Some((i, d)) = nearest(q)
                && d < POINT_GRAB
                && i != 0
                && i + 1 != pts.len()
            {
                let mut v = pts.clone();
                v.remove(i);
                new_pts = Some(v);
                self.curve_drag = None;
            } else if resp.drag_started()
                && let Some(q) = press
            {
                match nearest(q) {
                    Some((i, d)) if d < POINT_GRAB => self.curve_drag = Some(CurveDrag::Point(i)),
                    _ => {
                        let (x, y) = from_screen(q);
                        let mut v = pts.clone();
                        if let Some(i) = insert_point(&mut v, x, y) {
                            self.curve_drag = Some(CurveDrag::Point(i));
                            new_pts = Some(v);
                        }
                    }
                }
            } else if resp.dragged()
                && let (Some(CurveDrag::Point(i)), Some(q)) =
                    (self.curve_drag, resp.interact_pointer_pos())
                && i < pts.len()
            {
                let mut v = pts.clone();
                let (x, y) = if fine {
                    let d = ui.input(|i| i.pointer.delta());
                    (
                        v[i][0] + d.x / r.width() * 0.1,
                        v[i][1] - d.y / r.height() * 0.1,
                    )
                } else {
                    from_screen(q)
                };
                move_point(&mut v, i, x, y);
                new_pts = Some(v);
            } else if resp.clicked()
                && let Some(q) = resp.interact_pointer_pos()
                && nearest(q).is_none_or(|(_, d)| d >= POINT_GRAB)
            {
                let (x, y) = from_screen(q);
                let mut v = pts.clone();
                if insert_point(&mut v, x, y).is_some() {
                    new_pts = Some(v);
                }
            }
            if let Some(v) = new_pts {
                self.edit_settings(|s| s.curves.set_points(ch, v));
            }
            if self.curve_drag.is_some() {
                ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
            } else if hovered.is_some() {
                ui.ctx().set_cursor_icon(egui::CursorIcon::Grab);
            }
        }
        // the drag ends when egui says so, or when the button comes up anywhere
        let released =
            ui.input(|i| i.pointer.any_released()) || !ui.input(|i| i.pointer.primary_down());
        if self.curve_drag.is_some() && (resp.drag_stopped() || released) && !self.curve_tat_active
        {
            self.curve_drag = None;
        }
    }

    /// Presets drop-down and Save Point Curve… (the panel header's Reset icon resets all).
    fn curve_footer(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.label("Point Curve");
            let c = self.settings().curves.clone();
            let current: Option<String> = c.matching_preset().map(str::to_owned).or_else(|| {
                self.curve_presets
                    .iter()
                    .find(|p| p.matches(&c))
                    .map(|p| p.name.clone())
            });
            let label = current.clone().unwrap_or_else(|| "Custom".into());
            let r = ui.add(egui::Button::new(format!("{label} ⏷")));
            let mut apply: Option<CurvePreset> = None;
            let mut delete: Option<usize> = None;
            egui::Popup::menu(&r).show(|ui| {
                ui.set_min_width(180.0);
                for (name, pts) in PRESETS {
                    if ui
                        .selectable_label(current.as_deref() == Some(*name), *name)
                        .clicked()
                    {
                        apply = Some(CurvePreset {
                            name: (*name).into(),
                            rgb: pts.iter().map(|p| [p.0 as f32, p.1 as f32]).collect(),
                            ..Default::default()
                        });
                        ui.close();
                    }
                }
                if !self.curve_presets.is_empty() {
                    ui.separator();
                }
                for (i, p) in self.curve_presets.iter().enumerate() {
                    let r = ui.selectable_label(current.as_deref() == Some(&p.name), &p.name);
                    if r.clicked() {
                        apply = Some(p.clone());
                        ui.close();
                    }
                    r.context_menu(|ui| {
                        if ui.button("Delete Preset").clicked() {
                            delete = Some(i);
                            ui.close();
                        }
                    });
                }
                ui.separator();
                let shaped = current.as_deref() != Some("Linear");
                if ui
                    .add_enabled(shaped, egui::Button::new("Save Point Curve…"))
                    .clicked()
                {
                    self.curve_save_name = Some(String::new());
                    ui.close();
                }
                if !self.curve_presets.is_empty() {
                    ui.weak("Right-click a preset of your own to delete it");
                }
            });
            if let Some(p) = apply {
                self.edit_settings(|s| {
                    // a built-in preset shapes the composite curve and clears the channels
                    p.apply(&mut s.curves);
                });
            }
            if let Some(i) = delete {
                let p = self.curve_presets.remove(i);
                self.status = format!("Deleted curve preset \"{}\".", p.name);
                self.save_all_state();
            }
        });
    }

    /// The Save Point Curve dialog: a name for the current four point curves.
    fn curve_save_dialog(&mut self, ctx: &egui::Context) {
        let Some(mut name) = self.curve_save_name.take() else {
            return;
        };
        let mut open = true;
        let mut save = false;
        let mut cancel = false;
        egui::Window::new("Save Point Curve Preset")
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.label("Preset name");
                    let r = ui.add(egui::TextEdit::singleline(&mut name).desired_width(180.0));
                    if r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                        save = true;
                    }
                });
                let builtin = PRESETS
                    .iter()
                    .any(|(n, _)| n.eq_ignore_ascii_case(name.trim()));
                if builtin {
                    ui.colored_label(
                        Color32::from_rgb(240, 190, 90),
                        "That name belongs to a built-in preset.",
                    );
                }
                ui.horizontal(|ui| {
                    let ok = !name.trim().is_empty() && !builtin;
                    if ui.add_enabled(ok, egui::Button::new("Save")).clicked() {
                        save = true;
                    }
                    if ui.button("Cancel").clicked() {
                        cancel = true;
                    }
                });
                if builtin || name.trim().is_empty() {
                    save = false;
                }
            });
        if save {
            let c = self.settings().curves.clone();
            let p = CurvePreset {
                name: name.trim().to_owned(),
                rgb: c.rgb,
                red: c.red,
                green: c.green,
                blue: c.blue,
            };
            // the same name replaces the earlier preset
            self.curve_presets
                .retain(|q| !q.name.eq_ignore_ascii_case(&p.name));
            self.status = format!("Saved curve preset \"{}\".", p.name);
            self.curve_presets.push(p);
            self.save_all_state();
        } else if open && !cancel {
            self.curve_save_name = Some(name);
        }
    }

    /// Targeted adjustment (curves spec §2c): a vertical drag on the preview bends the shown
    /// curve at the tone under the press. `tone` is the 0..1 value of the picture there as
    /// shown (after the curves); `dy` the pointer's vertical motion this frame as a fraction of
    /// the preview height, positive upward; `done` ends the drag.
    pub(super) fn curve_targeted_drag(&mut self, start: Option<f64>, dy: f32, done: bool) {
        let ch = self.curve_channel;
        let c = self.settings().curves.clone();
        if let Some(shown) = start {
            // the tone entering the shown curve: invert it (it rises) at the shown value
            let f = shown_curve(&c, ch);
            let x = self.curve_input_of(shown);
            self.curve_tat_x = Some(x);
            self.curve_tat_shown = Some(shown);
            self.curve_tat_active = true;
            if ch == CurveChannel::Region {
                let rc = RegionCurve::new(c.region.map(f64::from), c.splits.map(f64::from));
                let j = rc.region_at(x);
                self.curve_drag = Some(CurveDrag::Region {
                    j,
                    x,
                    amount0: c.region[j],
                    y0: 0.0,
                    y: 0.0,
                });
            } else {
                let mut pts = c.points(ch);
                let i = match pts.iter().position(|p| (f64::from(p[0]) - x).abs() < 0.02) {
                    Some(i) => Some(i),
                    None => insert_point(&mut pts, x as f32, f(x) as f32),
                };
                if let Some(i) = i {
                    self.curve_drag = Some(CurveDrag::Point(i));
                    self.edit_settings(|s| s.curves.set_points(ch, pts));
                }
            }
        }
        match self.curve_drag {
            Some(CurveDrag::Region {
                j,
                x,
                amount0,
                y0,
                y,
            }) if self.curve_tat_active => {
                let y = y - dy;
                self.curve_drag = Some(CurveDrag::Region {
                    j,
                    x,
                    amount0,
                    y0,
                    y,
                });
                let rc = RegionCurve::new(c.region.map(f64::from), c.splits.map(f64::from));
                let per = rc.level_per_unit(j, x);
                if per.abs() > f64::EPSILON {
                    let a = (f64::from(amount0) + f64::from(y0 - y) / per)
                        .clamp(-100.0, 100.0)
                        .round();
                    self.edit_settings(|s| s.curves.region[j] = a as f32);
                }
            }
            Some(CurveDrag::Point(i)) if self.curve_tat_active && dy != 0.0 => {
                let mut pts = self.settings().curves.points(ch);
                if let Some(p) = pts.get(i).copied() {
                    move_point(&mut pts, i, p[0], p[1] + dy);
                    self.edit_settings(|s| s.curves.set_points(ch, pts));
                }
            }
            _ => {}
        }
        if done {
            self.curve_drag = None;
            self.curve_tat_active = false;
            self.curve_tat_x = None;
            self.curve_tat_shown = None;
        }
    }
}

/// The swatch color of a channel box: the Input Histogram's channel colors.
fn channel_box_color(ch: CurveChannel) -> Color32 {
    match ch {
        CurveChannel::Red => CHANNEL_COLORS[1],
        CurveChannel::Green => CHANNEL_COLORS[2],
        CurveChannel::Blue => CHANNEL_COLORS[3],
        _ => CHANNEL_COLORS[0],
    }
}

/// The histogram behind the graph (curves spec §2d): the soft fill the Input Histogram also
/// uses, over the full graph height; luma (Rec. 601 weights of the channel bins) for RGB
/// and Region, else the channel.
fn draw_histogram(p: &egui::Painter, r: Rect, h: &[[u32; 256]; 3], ch: CurveChannel) {
    let bins: [f32; 256] = std::array::from_fn(|i| match ch {
        CurveChannel::Red => h[0][i] as f32,
        CurveChannel::Green => h[1][i] as f32,
        CurveChannel::Blue => h[2][i] as f32,
        _ => 0.299 * h[0][i] as f32 + 0.587 * h[1][i] as f32 + 0.114 * h[2][i] as f32,
    });
    let sel = match ch {
        CurveChannel::Red => 1,
        CurveChannel::Green => 2,
        CurveChannel::Blue => 3,
        _ => 0,
    };
    super::panels::soft_histogram(p, r, &bins, super::panels::soft_histogram_color(sel), 1.0);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_dragged_point_keeps_its_gap_and_end_points_stay_inside() {
        let mut v = vec![[0.0, 0.0], [0.5, 0.5], [1.0, 1.0]];
        move_point(&mut v, 1, 0.995, 0.7);
        assert!((v[1][0] - 0.99).abs() < 1e-6 && (v[1][1] - 0.7).abs() < 1e-6);
        move_point(&mut v, 0, 2.0, -1.0);
        assert!(v[0][0] <= v[1][0] - GAP + 1e-6 && v[0][1] == 0.0);
        let mut full: Vec<[f32; 2]> = (0..MAX_POINTS).map(|i| [i as f32 / 20.0, 0.0]).collect();
        assert_eq!(insert_point(&mut full, 0.99, 0.5), None);
    }

    #[test]
    fn settings_round_trip_and_presets_match() {
        let mut c = CurvesSettings::default();
        assert_eq!(c.matching_preset(), Some("Linear"));
        c.rgb = PRESETS[1]
            .1
            .iter()
            .map(|p| [p.0 as f32, p.1 as f32])
            .collect();
        assert_eq!(c.matching_preset(), Some("Medium Contrast"));
        c.set_points(CurveChannel::Red, vec![[0.0, 0.0], [1.0, 1.0]]);
        assert!(c.red.is_empty(), "identity is stored empty");
        let ip = c.to_imgproc(true);
        assert!(ip.red.is_empty() && !ip.rgb.is_empty());
    }
}
