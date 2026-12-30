//! The preview area: the processed prescan on a white page, the frames (active red, the
//! others white, numbered at the lower left), and the frame interactions
//! (frames spec §3.5): drag outside a frame draws a new one (crosshair cursor; not while
//! zoomed in, and not within reach of the active frame's edges); on the
//! active frame a corner resizes two edges, a rotation handle (at the middle of each side)
//! turns it, a side resizes one edge; inside a frame moves it.
//!
//! A frame is its rectangle before rotation plus an angle (frames spec §1). All the
//! geometry here is done in screen pixels, where the preview's pixels are square, by
//! mapping the pointer into the frame's own unrotated coordinates.

use super::*;

/// Side grab distance and corner grab distance, in screen pixels.
const EDGE: f32 = 6.0;
const CORNER: f32 = 10.0;
const HANDLE: f32 = 7.0;
/// Pointer travel before a drag on empty preview becomes a new frame [our choice].
const MIN_NEW: f32 = 8.0;

fn rot(v: Vec2, deg: f32) -> Vec2 {
    let (s, c) = deg.to_radians().sin_cos();
    Vec2::new(v.x * c - v.y * s, v.x * s + v.y * c)
}

/// A frame on screen: the unrotated rectangle and the clockwise display angle.
#[derive(Clone, Copy)]
struct OnScreen {
    r: Rect,
    deg: f32,
}

impl OnScreen {
    fn to_local(self, p: Pos2) -> Pos2 {
        self.r.center() + rot(p - self.r.center(), -self.deg)
    }
    fn to_screen(self, p: Pos2) -> Pos2 {
        self.r.center() + rot(p - self.r.center(), self.deg)
    }
    fn corners(self) -> [Pos2; 4] {
        [
            self.r.left_top(),
            self.r.right_top(),
            self.r.right_bottom(),
            self.r.left_bottom(),
        ]
        .map(|p| self.to_screen(p))
    }
    fn handles(self) -> [Pos2; 4] {
        let r = self.r;
        [
            Pos2::new(r.center().x, r.top()),
            Pos2::new(r.right(), r.center().y),
            Pos2::new(r.center().x, r.bottom()),
            Pos2::new(r.left(), r.center().y),
        ]
        .map(|p| self.to_screen(p))
    }
    fn contains(self, p: Pos2) -> bool {
        self.r.contains(self.to_local(p))
    }
    /// Which edges (left, top, right, bottom) are under `p`: corners within CORNER,
    /// sides within EDGE.
    fn edges_at(self, p: Pos2) -> [bool; 4] {
        let l = self.to_local(p);
        let r = self.r;
        let near = |a: f32, b: f32, d: f32| (a - b).abs() < d;
        for (cx, cy, e) in [
            (r.left(), r.top(), [true, true, false, false]),
            (r.right(), r.top(), [false, true, true, false]),
            (r.right(), r.bottom(), [false, false, true, true]),
            (r.left(), r.bottom(), [true, false, false, true]),
        ] {
            if near(l.x, cx, CORNER) && near(l.y, cy, CORNER) {
                return e;
            }
        }
        let in_y = l.y > r.top() - EDGE && l.y < r.bottom() + EDGE;
        let in_x = l.x > r.left() - EDGE && l.x < r.right() + EDGE;
        [
            in_y && near(l.x, r.left(), EDGE),
            in_x && near(l.y, r.top(), EDGE),
            in_y && near(l.x, r.right(), EDGE),
            in_x && near(l.y, r.bottom(), EDGE),
        ]
    }
    fn on_handle(self, p: Pos2) -> bool {
        self.handles().iter().any(|h| h.distance(p) < HANDLE)
    }
}

impl App {
    /// Display angle sign: flips mirror the sense of rotation; quarter turns keep it.
    fn angle_sign(&self) -> f32 {
        if self.orientation.flip_h != self.orientation.flip_v {
            -1.0
        } else {
            1.0
        }
    }

    pub(super) fn canvas(&mut self, ui: &mut egui::Ui) {
        let avail = ui.available_rect_before_wrap();
        self.pane = avail.size();
        self.pixels_per_point = ui.ctx().pixels_per_point();
        let (resp, painter) = ui.allocate_painter(avail.size(), Sense::click_and_drag());
        painter.rect_filled(avail, CornerRadius::ZERO, Color32::from_gray(52));
        let Some((tex_id, tex_size)) = self.preview_tex_id_size() else {
            painter.text(
                avail.center(),
                Align2::CENTER_CENTER,
                "Open a raw scan (Ctrl+O) or make a prescan (Ctrl+Shift+S)",
                FontId::proportional(16.0),
                Color32::from_gray(170),
            );
            return;
        };

        // fit the viewed part of the image into the pane (always clamped to [0, 1])
        // A full prescan streaming over an opened file (or an older prescan) shows the
        // new bed image: size it from the live texture, not from the old source, or the
        // prescan is drawn stretched to the old picture's shape (frames spec §2.5).
        let live_full_prescan = self.live_main_scan && self.live_scan_has_frame && !self.busy_zoom;
        let view = if live_full_prescan {
            Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0))
        } else {
            self.view_display_rect()
        };
        let tex_disp = self.display_rect_of(self.texture_area);
        let full_disp = if live_full_prescan {
            tex_size
        } else if let Some(src) = &self.source {
            let (fw, fh) = (src.full.width() as f32, src.full.height() as f32);
            if self.orientation.swaps() {
                Vec2::new(fh, fw)
            } else {
                Vec2::new(fw, fh)
            }
        } else {
            tex_size
        };
        let shown = Vec2::new(full_disp.x * view.width(), full_disp.y * view.height());
        let scale = ((avail.width() - 40.0) / shown.x.max(1.0))
            .min((avail.height() - 40.0) / shown.y.max(1.0));
        let img_rect = Rect::from_center_size(avail.center(), shown * scale.max(0.01));
        self.last_width = img_rect.width();
        self.preview_scale = Vec2::new(
            img_rect.width() / view.width().max(1e-6),
            img_rect.height() / view.height().max(1e-6),
        );
        let uv = Rect::from_min_max(
            Pos2::new(
                ((view.min.x - tex_disp.min.x) / tex_disp.width().max(1e-6)).clamp(0.0, 1.0),
                ((view.min.y - tex_disp.min.y) / tex_disp.height().max(1e-6)).clamp(0.0, 1.0),
            ),
            Pos2::new(
                ((view.max.x - tex_disp.min.x) / tex_disp.width().max(1e-6)).clamp(0.0, 1.0),
                ((view.max.y - tex_disp.min.y) / tex_disp.height().max(1e-6)).clamp(0.0, 1.0),
            ),
        );
        let split_x = if self.compare_split
            && !self.live_main_scan
            && self.before_texture_area == self.texture_area
            && let Some(btex_id) = self.before_tex_id()
        {
            let pos = self.compare_pos.clamp(0.02, 0.98);
            let sx = img_rect.left() + pos * img_rect.width();
            let uv_mid = uv.min.x + pos * uv.width();
            let left_r = Rect::from_min_max(img_rect.min, Pos2::new(sx, img_rect.max.y));
            let right_r = Rect::from_min_max(Pos2::new(sx, img_rect.min.y), img_rect.max);
            let left_uv = Rect::from_min_max(uv.min, Pos2::new(uv_mid, uv.max.y));
            let right_uv = Rect::from_min_max(Pos2::new(uv_mid, uv.min.y), uv.max);
            painter.image(btex_id, left_r, left_uv, Color32::WHITE);
            painter.image(tex_id, right_r, right_uv, Color32::WHITE);
            painter.line_segment(
                [
                    Pos2::new(sx, img_rect.top()),
                    Pos2::new(sx, img_rect.bottom()),
                ],
                Stroke::new(2.0, Color32::from_rgb(56, 189, 248)),
            );
            let pill =
                Rect::from_center_size(Pos2::new(sx, img_rect.center().y), Vec2::new(14.0, 34.0));
            painter.rect_filled(pill, CornerRadius::same(7), Color32::from_rgb(30, 41, 59));
            painter.rect_stroke(
                pill,
                CornerRadius::same(7),
                Stroke::new(1.5, Color32::from_rgb(56, 189, 248)),
                StrokeKind::Inside,
            );
            // Original / Corrected corner labels
            let badge = |pos: Pos2, align: egui::Align2, txt: &str| {
                painter.text(
                    pos,
                    align,
                    txt,
                    FontId::proportional(11.0),
                    Color32::from_rgb(240, 248, 255),
                );
            };
            badge(
                Pos2::new(img_rect.left() + 8.0, img_rect.top() + 8.0),
                egui::Align2::LEFT_TOP,
                "Original",
            );
            badge(
                Pos2::new(img_rect.right() - 8.0, img_rect.top() + 8.0),
                egui::Align2::RIGHT_TOP,
                "Corrected",
            );
            Some(sx)
        } else {
            painter.image(tex_id, img_rect, uv, Color32::WHITE);
            None
        };
        let to_norm = move |p: Pos2| {
            Pos2::new(
                view.min.x + (p.x - img_rect.min.x) / img_rect.width() * view.width(),
                view.min.y + (p.y - img_rect.min.y) / img_rect.height() * view.height(),
            )
        };
        let to_screen = move |d: Pos2| {
            Pos2::new(
                img_rect.min.x + (d.x - view.min.x) / view.width() * img_rect.width(),
                img_rect.min.y + (d.y - view.min.y) / view.height() * img_rect.height(),
            )
        };
        // Holder focus tuning hides the frames and owns the pointer (focus tuning spec §4).
        if self.focus_tune.is_some() {
            self.focus_canvas(&painter, &resp, img_rect, to_screen, to_norm);
            return;
        }
        // Curves' targeted adjustment owns the pointer while it is on (curves spec §2c): a
        // vertical drag bends the shown curve at the tone under the press; frames stay put.
        // The Loupe keeps following the pointer (and stays on the pressed point during a
        // drag), and a tag at the cursor names what a drag there would change.
        // focus moved to another tool (by any path), or Curves was switched off: stop
        if self.curve_tat
            && (self.active_tool != Some(Tool::Curves) || !self.settings().active(Tool::Curves))
        {
            self.stop_curve_tat();
        }
        if self.curve_tat {
            let tone_of = |app: &Self| {
                app.densito.map(|(_, after, _)| {
                    let v = |c: usize| f64::from(after[c]) / 65535.0;
                    match app.curve_channel {
                        crate::state::CurveChannel::Red => v(0),
                        crate::state::CurveChannel::Green => v(1),
                        crate::state::CurveChannel::Blue => v(2),
                        _ => 0.299 * v(0) + 0.587 * v(1) + 0.114 * v(2),
                    }
                })
            };
            let hover = resp.hover_pos().filter(|p| img_rect.contains(*p));
            if resp.drag_started()
                && let Some(p) = ui
                    .input(|i| i.pointer.press_origin())
                    .or(resp.interact_pointer_pos())
                && img_rect.contains(p)
            {
                self.sample_densitometer(to_norm(p));
                self.curve_tat_at = Some((to_norm(p), p));
                if let Some(tone) = tone_of(self) {
                    self.curve_targeted_drag(Some(tone), 0.0, false);
                }
            } else if resp.dragged() && self.curve_tat_active {
                let dy = -ui.input(|i| i.pointer.delta().y) / img_rect.height().max(1.0);
                self.curve_targeted_drag(None, dy, false);
                // the readings follow the change at the pressed point
                if let Some((n, _)) = self.curve_tat_at {
                    self.sample_densitometer(n);
                }
            } else if let Some(p) = hover
                && !(self.loupe_on && self.loupe_locked)
            {
                self.sample_densitometer(to_norm(p));
            }
            if resp.drag_stopped() && self.curve_tat_active {
                self.curve_targeted_drag(None, 0.0, true);
                self.curve_tat_at = None;
            }
            // what a drag here changes: the hovered tone, or the pressed one while dragging
            self.curve_tat_hover = if self.curve_tat_active {
                self.curve_tat_shown
            } else if hover.is_some() {
                tone_of(self)
            } else {
                None
            };
            if self.curve_tat_active || hover.is_some() {
                ui.ctx().set_cursor_icon(CursorIcon::ResizeVertical);
            }
            let tag_at = if self.curve_tat_active {
                self.curve_tat_at.map(|(_, p)| p)
            } else {
                hover
            };
            if let (Some(p), Some(tone)) = (tag_at, self.curve_tat_hover) {
                let text = self.curve_tat_label(tone);
                let font = FontId::proportional(12.0);
                let galley = painter.layout_no_wrap(text, font, Color32::WHITE);
                let pos = p + Vec2::new(16.0, -10.0 - galley.size().y);
                let bg = Rect::from_min_size(pos, galley.size()).expand2(Vec2::new(6.0, 3.0));
                painter.rect_filled(bg, CornerRadius::same(4), Color32::from_black_alpha(200));
                painter.rect_stroke(
                    bg,
                    CornerRadius::same(4),
                    Stroke::new(1.0, Color32::from_rgb(56, 189, 248)),
                    StrokeKind::Inside,
                );
                painter.galley(pos, galley, Color32::WHITE);
                // the pressed point while dragging
                if self.curve_tat_active {
                    painter.circle_stroke(
                        p,
                        5.0,
                        Stroke::new(1.5, Color32::from_rgb(56, 189, 248)),
                    );
                }
            }
            let f = &self.frames[self.active];
            let a = self.orientation.to_display(f.rect[0], f.rect[1]);
            let b = self.orientation.to_display(f.rect[2], f.rect[3]);
            painter.rect_stroke(
                Rect::from_two_pos(
                    to_screen(Pos2::new(a.0, a.1)),
                    to_screen(Pos2::new(b.0, b.1)),
                ),
                CornerRadius::ZERO,
                Stroke::new(1.5, Color32::from_rgb(220, 60, 60)),
                StrokeKind::Middle,
            );
            return;
        }
        let o = self.orientation;
        let sign = self.angle_sign();
        let on_screen = |f: &Frame| {
            let a = o.to_display(f.rect[0], f.rect[1]);
            let b = o.to_display(f.rect[2], f.rect[3]);
            OnScreen {
                r: Rect::from_two_pos(
                    to_screen(Pos2::new(a.0, a.1)),
                    to_screen(Pos2::new(b.0, b.1)),
                ),
                deg: f.angle * sign,
            }
        };
        let screens: Vec<OnScreen> = self.frames.iter().map(on_screen).collect();
        let act = screens[self.active];

        // draw frames: inactive first, active on top with its rotation handles
        let painter = painter.with_clip_rect(img_rect.expand(8.0));
        let outline = |s: OnScreen, w: f32, c: Color32| {
            let mut pts = s.corners().to_vec();
            pts.push(pts[0]);
            painter.add(egui::Shape::line(pts, Stroke::new(w, c)));
        };
        let corners_mode = self.frame_number_corners;
        let label = |s: OnScreen, n: usize, c: Color32| {
            let txt = format!("{n}");
            let font = FontId::proportional(13.0);
            let tl = (s.r.left_top() + Vec2::new(4.0, 3.0), Align2::LEFT_TOP);
            let tr = (s.r.right_top() + Vec2::new(-4.0, 3.0), Align2::RIGHT_TOP);
            let bl = (
                s.r.left_bottom() + Vec2::new(4.0, -3.0),
                Align2::LEFT_BOTTOM,
            );
            let br = (
                s.r.right_bottom() + Vec2::new(-4.0, -3.0),
                Align2::RIGHT_BOTTOM,
            );
            let pts: &[(Pos2, Align2)] = match corners_mode {
                crate::state::FrameNumberCorners::TopLeftBottomRight => &[tl, br],
                crate::state::FrameNumberCorners::TopRightBottomLeft => &[tr, bl],
                crate::state::FrameNumberCorners::AllFour => &[tl, tr, bl, br],
            };
            for &(pt, align) in pts {
                painter.text(s.to_screen(pt), align, &txt, font.clone(), c);
            }
        };
        let active_red = Color32::from_rgb(230, 40, 40);
        let queued_inactive = Color32::from_rgb(210, 85, 85);
        let unqueued_grey = Color32::from_gray(190);
        for (i, s) in screens.iter().enumerate() {
            if i != self.active {
                let col = if self.frames[i].queued {
                    queued_inactive
                } else {
                    unqueued_grey
                };
                outline(*s, 1.2, col);
                label(*s, i + 1, col);
            }
        }
        let act_col = if self.frames[self.active].queued {
            active_red
        } else {
            unqueued_grey
        };
        // dashed when the automatic film-base search found nothing (negative §5.4b)
        if self.film_base_applies() && self.settings().neg_base.not_found() {
            let mut pts = act.corners().to_vec();
            pts.push(pts[0]);
            painter.extend(egui::Shape::dashed_line(
                &pts,
                Stroke::new(2.0, act_col),
                8.0,
                5.0,
            ));
        } else {
            outline(act, 2.0, act_col);
        }
        label(act, self.active + 1, act_col);
        for (k, h) in act.handles().into_iter().enumerate() {
            // a semicircle pointing outwards from each side
            let out = rot(
                [
                    Vec2::new(0.0, -1.0),
                    Vec2::new(1.0, 0.0),
                    Vec2::new(0.0, 1.0),
                    Vec2::new(-1.0, 0.0),
                ][k],
                act.deg,
            );
            let base = out.angle();
            let pts: Vec<Pos2> = (0..=12)
                .map(|i| {
                    let a =
                        base - std::f32::consts::FRAC_PI_2 + std::f32::consts::PI * i as f32 / 12.0;
                    h + Vec2::angled(a) * HANDLE * 0.8
                })
                .collect();
            painter.add(egui::Shape::line(pts, Stroke::new(1.5, act_col)));
        }
        if let Drag::Rotate { .. } = self.drag {
            painter.text(
                act.r.center(),
                Align2::CENTER_CENTER,
                format!("{:+.2}°", self.frames[self.active].angle),
                FontId::proportional(15.0),
                act_col,
            );
        }

        let active = self.active;
        let frame_at = |p: Pos2| -> Option<usize> {
            if act.contains(p) {
                return Some(active);
            }
            (0..screens.len()).rev().find(|&i| screens[i].contains(p))
        };

        if let Drag::Zoom { start } = self.drag
            && let Some(p) = resp.interact_pointer_pos()
        {
            let zr = Rect::from_two_pos(start, p.clamp(img_rect.min, img_rect.max));
            painter.rect_stroke(
                zr,
                CornerRadius::ZERO,
                Stroke::new(1.5, Color32::from_rgb(80, 200, 255)),
                StrokeKind::Middle,
            );
        }

        // Draw live IT8.7 patch grid overlay inside the active frame while IT8 Calibration is open.
        if self.show_it8 {
            let f = &self.frames[self.active];
            let [fx0, fy0, fx1, fy1] = [
                f.rect[0].min(f.rect[2]),
                f.rect[1].min(f.rect[3]),
                f.rect[0].max(f.rect[2]),
                f.rect[1].max(f.rect[3]),
            ];
            let fw = fx1 - fx0;
            let fh = fy1 - fy0;
            let row_h = fh / 13.5;
            let col_w = fw / 22.0;
            let gs_w = fw / 24.0;
            let gs_y0 = fy0 + 12.0 * row_h;
            let st = Stroke::new(1.0, Color32::from_rgba_unmultiplied(80, 240, 140, 190));
            let map = |u: f32, v: f32| {
                let (dx, dy) = o.to_display(u, v);
                to_screen(Pos2::new(dx, dy))
            };
            // 12 color rows + 22 columns
            for r in 0..=12 {
                let y = fy0 + r as f32 * row_h;
                painter.line_segment([map(fx0, y), map(fx1, y)], st);
            }
            for c in 0..=22 {
                let x = fx0 + c as f32 * col_w;
                painter.line_segment([map(x, fy0), map(x, gs_y0)], st);
            }
            // 24-step greyscale strip
            painter.line_segment([map(fx0, fy1), map(fx1, fy1)], st);
            for g in 0..=24 {
                let x = fx0 + g as f32 * gs_w;
                painter.line_segment([map(x, gs_y0), map(x, fy1)], st);
            }
        }

        // Draw the IR Dust region mask overlay inside the active frame.
        {
            let f = &self.frames[self.active];
            let s = &f.settings;
            let active_mask = (s.active(Tool::IrDust)
                && s.dust_mask.shape != crate::state::MaskShapeKind::None)
                .then_some((s.dust_mask, Color32::from_rgb(100, 210, 255)));
            if let Some((mask, col)) = active_mask {
                let [fx0, fy0, fx1, fy1] = [
                    f.rect[0].min(f.rect[2]),
                    f.rect[1].min(f.rect[3]),
                    f.rect[0].max(f.rect[2]),
                    f.rect[1].max(f.rect[3]),
                ];
                let fw = fx1 - fx0;
                let fh = fy1 - fy0;
                let mx0 = fx0 + mask.rect[0].min(mask.rect[2]) * fw;
                let my0 = fy0 + mask.rect[1].min(mask.rect[3]) * fh;
                let mx1 = fx0 + mask.rect[0].max(mask.rect[2]) * fw;
                let my1 = fy0 + mask.rect[1].max(mask.rect[3]) * fh;
                let map = |u: f32, v: f32| {
                    let (dx, dy) = o.to_display(u, v);
                    act.to_screen(to_screen(Pos2::new(dx, dy)))
                };
                let stroke = Stroke::new(1.5, col);
                match mask.shape {
                    crate::state::MaskShapeKind::None => {}
                    crate::state::MaskShapeKind::Rect => {
                        let pts = vec![
                            map(mx0, my0),
                            map(mx1, my0),
                            map(mx1, my1),
                            map(mx0, my1),
                            map(mx0, my0),
                        ];
                        painter.add(egui::Shape::line(pts, stroke));
                    }
                    crate::state::MaskShapeKind::Ellipse => {
                        let cx = 0.5 * (mx0 + mx1);
                        let cy = 0.5 * (my0 + my1);
                        let rx = 0.5 * (mx1 - mx0);
                        let ry = 0.5 * (my1 - my0);
                        let pts: Vec<Pos2> = (0..=48)
                            .map(|k| {
                                let a = std::f32::consts::TAU * (k as f32 / 48.0);
                                map(cx + rx * a.cos(), cy + ry * a.sin())
                            })
                            .collect();
                        painter.add(egui::Shape::line(pts, stroke));
                    }
                }
            }
        }

        // The dust brush being edited (ui spec §5f): its painted area as one merged shape
        // at 25 % opacity, green for Clean here and red for Ignore here, plus the brush
        // outline under the pointer. Shown only while its Edit Mask is on.
        if let Some(tool) = self.pipette.brush_tool() {
            let f = &self.frames[self.active];
            let brush = f.settings.dust_brush_of(tool);
            let [fx0, fy0, fx1, fy1] = [
                f.rect[0].min(f.rect[2]),
                f.rect[1].min(f.rect[3]),
                f.rect[0].max(f.rect[2]),
                f.rect[1].max(f.rect[3]),
            ];
            let (fw, fh) = (fx1 - fx0, fy1 - fy0);
            let short_px = act.r.width().min(act.r.height()).max(1.0);
            let tint = brush_tint(brush.mode);
            let circles = brush.stamps.iter().map(|st| {
                let (dx, dy) = o.to_display(fx0 + st.at[0] * fw, fy0 + st.at[1] * fh);
                let c = act.to_screen(to_screen(Pos2::new(dx, dy)));
                (c, (st.radius * short_px).max(2.0), st.erase)
            });
            paint_brush_mask(&painter, circles, 3.0, img_rect, tint);
            if let Some(hp) = resp.hover_pos()
                && img_rect.contains(hp)
            {
                let r_px = ((brush.size / 100.0) * short_px).max(3.0);
                let erase = self.brush_erase || ui.input(|i| i.modifiers.alt);
                let col = if erase {
                    Color32::from_gray(230)
                } else {
                    tint.to_opaque()
                };
                painter.circle_stroke(hp, r_px, Stroke::new(1.5, col));
            }
        }

        // While a Show black / white point button is held, mark that point (ui spec §4.2a):
        // concentric rings in black and white so it stands out on any tone, plus a cross.
        if let Some((lightest, d)) = self.extreme_mark {
            let sp = to_screen(d);
            if img_rect.contains(sp) {
                let accent = if lightest {
                    Color32::from_rgb(255, 210, 60)
                } else {
                    Color32::from_rgb(80, 200, 255)
                };
                for (r, col, w) in [
                    (24.0, Color32::BLACK, 4.0),
                    (24.0, Color32::WHITE, 1.6),
                    (14.0, accent, 3.0),
                ] {
                    painter.circle_stroke(sp, r, Stroke::new(w, col));
                }
                // cross arms from just outside the inner ring to well beyond the outer one,
                // each drawn dark under light so they show on any tone
                for d in [
                    Vec2::new(-1.0, 0.0),
                    Vec2::new(1.0, 0.0),
                    Vec2::new(0.0, -1.0),
                    Vec2::new(0.0, 1.0),
                ] {
                    let seg = [sp + d * 17.0, sp + d * 40.0];
                    painter.line_segment(seg, Stroke::new(5.0, Color32::BLACK));
                    painter.line_segment(seg, Stroke::new(2.5, accent));
                }
            }
        }

        // While Show film base is held, mark every strip (or the picked square) the base was
        // read from (negative §5.4b): a dark pass a pixel wider, then the strips in the
        // film-base color, so overlapping strips read as one area with a dark edge.
        if self.base_mark {
            let used = self.settings().neg_base.used.clone();
            let corners = |q: &[f32; 4]| -> Vec<Pos2> {
                [(q[0], q[1]), (q[2], q[1]), (q[2], q[3]), (q[0], q[3])]
                    .into_iter()
                    .map(|(u, v)| {
                        let (dx, dy) = o.to_display(u, v);
                        to_screen(Pos2::new(dx, dy))
                    })
                    .collect()
            };
            for (grow, col) in [
                (1.5, Color32::from_black_alpha(200)),
                (0.0, crate::icons::FILM_BASE_TONE),
            ] {
                for q in &used {
                    let pts = corners(q);
                    let r = Rect::from_points(&pts).expand(grow);
                    if r.intersects(img_rect) {
                        painter.rect_filled(r, CornerRadius::ZERO, col);
                    }
                }
            }
        }

        // Auto-cancel Spot Retouch mode if Tool::Clone was disabled or closed.
        if matches!(
            self.pipette,
            super::Pipette::CloneSource | super::Pipette::CloneStamp
        ) && !self.settings().active(Tool::Clone)
        {
            self.pipette = super::Pipette::None;
        }
        // Auto-cancel Mask Edit mode if the owning tool is no longer active or has no mask.
        match self.mask_edit {
            super::MaskEdit::None => {}
            super::MaskEdit::IrDust => {
                let s = self.settings();
                if !s.active(Tool::IrDust) || s.dust_mask.shape == crate::state::MaskShapeKind::None
                {
                    self.mask_edit = super::MaskEdit::None;
                    self.mask_drag_start = None;
                }
            }
        }

        // Draw clone-stamp source marker and brush preview circle when Spot Retouch is active.
        if matches!(
            self.pipette,
            super::Pipette::CloneSource | super::Pipette::CloneStamp
        ) {
            let f = &self.frames[self.active];
            let fx0 = f.rect[0].min(f.rect[2]);
            let fy0 = f.rect[1].min(f.rect[3]);
            let fw = (f.rect[2] - f.rect[0]).abs();
            let fh = (f.rect[3] - f.rect[1]).abs();
            if let Some([su, sv]) = self.clone_src {
                let (dx, dy) = o.to_display(fx0 + su * fw, fy0 + sv * fh);
                let sp = to_screen(Pos2::new(dx, dy));
                let col = Color32::from_rgb(90, 235, 140);
                painter.circle_stroke(sp, 6.0, Stroke::new(1.5, col));
                painter.line_segment(
                    [Pos2::new(sp.x - 8.0, sp.y), Pos2::new(sp.x + 8.0, sp.y)],
                    Stroke::new(1.2, col),
                );
                painter.line_segment(
                    [Pos2::new(sp.x, sp.y - 8.0), Pos2::new(sp.x, sp.y + 8.0)],
                    Stroke::new(1.2, col),
                );
            }
            if let Some(hp) = resp.hover_pos()
                && img_rect.contains(hp)
            {
                let short_px = act.r.width().min(act.r.height());
                let rad_px = (self.settings().clone_radius / 100.0 * short_px).max(3.0);
                painter.circle_stroke(
                    hp,
                    rad_px,
                    Stroke::new(1.2, Color32::from_rgba_unmultiplied(255, 255, 255, 200)),
                );
            }
        }

        // Mouse-wheel brush resizing while hovering over the preview with a brush active.
        if resp.hovered() {
            let scroll_y = ui.input(|i| i.smooth_scroll_delta.y);
            if scroll_y.abs() > 0.0 {
                // Scale proportionally to `scroll_y` so smooth-scroll interpolation across
                // multiple frames still sums to ~15% per wheel notch (~50 pt).
                let factor = 1.15_f32.powf(scroll_y / 50.0);
                if let Some(tool) = self.pipette.brush_tool() {
                    let b = self.settings_mut().dust_brush_of_mut(tool);
                    b.size = (b.size * factor).clamp(0.1, 8.0);
                    ui.ctx().request_repaint();
                } else if matches!(
                    self.pipette,
                    super::Pipette::CloneSource | super::Pipette::CloneStamp
                ) {
                    let s = self.settings_mut();
                    s.clone_radius = (s.clone_radius * factor).clamp(0.2, 10.0);
                    ui.ctx().request_repaint();
                }
            }
        }

        // Draggable Before/After split divider takes precedence when grabbed within ±10 px.
        if let Some(sx) = split_x {
            if resp.drag_started()
                && let Some(p) = ui
                    .input(|i| i.pointer.press_origin())
                    .or(resp.interact_pointer_pos())
                && (p.x - sx).abs() <= 12.0
                && img_rect.contains(p)
            {
                self.compare_dragging = true;
            }
            if self.compare_dragging {
                if let Some(p) = resp.interact_pointer_pos() {
                    self.compare_pos =
                        ((p.x - img_rect.left()) / img_rect.width().max(1.0)).clamp(0.02, 0.98);
                }
                ui.ctx().set_cursor_icon(CursorIcon::ResizeHorizontal);
                if resp.drag_stopped() || !ui.input(|i| i.pointer.primary_down()) {
                    self.compare_dragging = false;
                }
                return;
            }
            if let Some(hp) = resp.hover_pos()
                && (hp.x - sx).abs() <= 10.0
                && img_rect.contains(hp)
            {
                ui.ctx().set_cursor_icon(CursorIcon::ResizeHorizontal);
            }
        }

        let ctrl_held = ui.input(|i| i.modifiers.command);

        // hover: cursor shape and densitometer
        if let Some(p) = resp.hover_pos() {
            let cursor = if self.pipette != super::Pipette::None && img_rect.contains(p) {
                CursorIcon::Crosshair
            } else if ctrl_held && img_rect.contains(p) {
                CursorIcon::ZoomIn
            } else if self.draw_frame_mode {
                CursorIcon::Crosshair
            } else {
                let e = act.edges_at(p);
                // pick the cursor from the edges in screen terms: rotate the local
                // direction of the grabbed edge(s)
                let corner = e.iter().filter(|&&b| b).count() == 2;
                let any = e.iter().any(|&b| b);
                if any && corner {
                    let d = rot(
                        Vec2::new(if e[0] { -1.0 } else { 1.0 }, if e[1] { -1.0 } else { 1.0 }),
                        act.deg,
                    );
                    if d.x * d.y > 0.0 {
                        CursorIcon::ResizeNwSe
                    } else {
                        CursorIcon::ResizeNeSw
                    }
                } else if act.on_handle(p) {
                    CursorIcon::Alias
                } else if any {
                    let d = rot(
                        if e[0] || e[2] {
                            Vec2::new(1.0, 0.0)
                        } else {
                            Vec2::new(0.0, 1.0)
                        },
                        act.deg,
                    );
                    if d.x.abs() > d.y.abs() {
                        CursorIcon::ResizeHorizontal
                    } else {
                        CursorIcon::ResizeVertical
                    }
                } else if frame_at(p).is_some() {
                    CursorIcon::Grab
                } else if img_rect.contains(p) {
                    CursorIcon::Crosshair
                } else {
                    CursorIcon::Default
                }
            };
            ui.ctx().set_cursor_icon(cursor);
            // a middle click locks the Loupe on the clicked point, or releases it
            // (ui spec §5a); a locked Loupe does not follow the pointer
            if self.loupe_on && resp.middle_clicked() && img_rect.contains(p) {
                self.sample_densitometer(to_norm(p));
                self.loupe_locked = false;
                self.toggle_loupe_lock();
            } else if !(self.loupe_on && self.loupe_locked) {
                self.sample_densitometer(to_norm(p));
            }
        }

        // Clicking another frame while zoomed out switches to it and cancels any active
        // draw / mask-edit / retouch / pipette mode.
        // Pick film base is the exception: bare film between frames usually lies inside the
        // neighbouring frame's rectangle, and the pick belongs to the active frame
        // (negative spec §5.4b).
        if self.zoom_rect.is_none()
            && (self.mask_edit != super::MaskEdit::None
                || !matches!(
                    self.pipette,
                    super::Pipette::None | super::Pipette::FilmBase
                ))
            && resp.clicked()
            && let Some(p) = resp.interact_pointer_pos()
            && let Some(i) = frame_at(p)
            && i != self.active
        {
            self.select_active(i);
            return;
        }

        // Interactive region-mask drawing mode: dragging inside the preview draws/resizes
        // the active mask without moving the red scan frame (Esc or right-click exits).
        if self.mask_edit != super::MaskEdit::None {
            if resp.hover_pos().is_some_and(|p| img_rect.contains(p)) {
                ui.ctx().set_cursor_icon(CursorIcon::Crosshair);
            }
            if resp.secondary_clicked() {
                self.mask_edit = super::MaskEdit::None;
                self.mask_drag_start = None;
                self.status = "Finished editing mask.".into();
                return;
            }
            let to_frame_uv = |p: Pos2| -> [f32; 2] {
                let d = to_norm(act.to_local(p));
                let (su, sv) = o.to_source(d.x, d.y);
                let f = &self.frames[self.active];
                let fx0 = f.rect[0].min(f.rect[2]);
                let fy0 = f.rect[1].min(f.rect[3]);
                let fw = (f.rect[2] - f.rect[0]).abs().max(1e-5);
                let fh = (f.rect[3] - f.rect[1]).abs().max(1e-5);
                [
                    ((su - fx0) / fw).clamp(0.0, 1.0),
                    ((sv - fy0) / fh).clamp(0.0, 1.0),
                ]
            };
            if resp.drag_started()
                && let Some(p) = ui
                    .input(|i| i.pointer.press_origin())
                    .or(resp.interact_pointer_pos())
                && img_rect.contains(p)
            {
                if self.zoom_rect.is_none()
                    && let Some(i) = frame_at(p)
                    && i != self.active
                {
                    self.select_active(i);
                    return;
                }
                self.mask_drag_start = Some(to_frame_uv(p));
            }
            if resp.dragged()
                && let Some(start) = self.mask_drag_start
                && let Some(p) = resp.interact_pointer_pos()
            {
                let cur = to_frame_uv(p);
                let r = [
                    start[0].min(cur[0]),
                    start[1].min(cur[1]),
                    start[0]
                        .max(cur[0])
                        .max(start[0].min(cur[0]) + 0.02)
                        .min(1.0),
                    start[1]
                        .max(cur[1])
                        .max(start[1].min(cur[1]) + 0.02)
                        .min(1.0),
                ];
                let edit = self.mask_edit;
                let s = self.settings_mut();
                if edit == super::MaskEdit::IrDust {
                    s.dust_mask.rect = r;
                }
            }
            if resp.drag_stopped() {
                self.mask_drag_start = None;
            }
            return;
        }

        // Active pipette mode intercepts clicks on the preview before frame drag/selection.
        if self.pipette != super::Pipette::None {
            if resp.secondary_clicked() {
                self.pipette = super::Pipette::None;
                self.status = "Tool mode cancelled.".into();
                return;
            }
            if let Some(tool) = self.pipette.brush_tool() {
                if !self.settings().active(tool) {
                    self.pipette = super::Pipette::None;
                    return;
                }
                if resp.drag_started() || resp.clicked() {
                    self.brush_last = None;
                }
                if (resp.clicked() || resp.dragged())
                    && let Some(p) = resp.interact_pointer_pos()
                {
                    // frame-local (u, v) of a screen point, if it lies on the active frame
                    let f = &self.frames[self.active];
                    let fx0 = f.rect[0].min(f.rect[2]);
                    let fy0 = f.rect[1].min(f.rect[3]);
                    let fw = (f.rect[2] - f.rect[0]).abs().max(1e-5);
                    let fh = (f.rect[3] - f.rect[1]).abs().max(1e-5);
                    let to_uv = |q: Pos2| -> Option<[f32; 2]> {
                        if !img_rect.contains(q) {
                            return None;
                        }
                        let d = to_norm(act.to_local(q));
                        let (su, sv) = o.to_source(d.x, d.y);
                        (su >= fx0 && su <= fx0 + fw && sv >= fy0 && sv <= fy0 + fh)
                            .then_some([(su - fx0) / fw, (sv - fy0) / fh])
                    };
                    // the Erase toggle, or Alt held while painting, erases
                    let erase = self.brush_erase || ui.input(|i| i.modifiers.alt);
                    let rad = (self.settings().dust_brush_of(tool).size / 100.0)
                        .clamp(1e-6, crate::state::BRUSH_MAX_PCT / 100.0);
                    // stamps about a third of the radius apart along the pointer's path, so a
                    // fast stroke stays continuous (ui spec §5f)
                    let short_px = act.r.width().min(act.r.height()).max(1.0);
                    let step_px = (rad * short_px * 0.35).max(1.0);
                    let from = self.brush_last.unwrap_or(p);
                    let n = ((p - from).length() / step_px).ceil().max(1.0) as usize;
                    let first = if self.brush_last.is_some() { 1 } else { 0 };
                    let new: Vec<_> = (first..=n)
                        .filter_map(|i| to_uv(from + (p - from) * (i as f32 / n as f32)))
                        .map(|at| crate::state::BrushStamp {
                            at,
                            radius: rad,
                            erase,
                        })
                        .collect();
                    if !new.is_empty() {
                        // Append stamps without re-running heavy Software/IR Dust GPU
                        // repair on every pointer move while dragging; the canvas brush
                        // overlay draws immediately at 60 fps, and `drag_stopped()` (or
                        // a single click) triggers the final dust pass.
                        self.frames[self.active]
                            .settings
                            .dust_brush_of_mut(tool)
                            .stamps
                            .extend(new);
                        if resp.clicked() {
                            self.dirty = true;
                        }
                    }
                    self.brush_last = Some(p);
                }
                if resp.drag_stopped() {
                    self.brush_last = None;
                    self.dirty = true;
                }
                return;
            }
            if (resp.clicked() || resp.drag_started())
                && let Some(p) = resp.interact_pointer_pos()
                && img_rect.contains(p)
            {
                if self.pipette == super::Pipette::CloneStamp && ui.input(|i| i.modifiers.alt) {
                    self.pipette = super::Pipette::CloneSource;
                }
                let keep = ui.input(|i| i.modifiers.shift);
                self.apply_pipette(to_norm(p), keep);
                return;
            }
            return;
        }

        // interactions (frames spec §3.5 order: corner, rotation handle, side, inside)
        // the drag is judged where the button went down, not where egui decided it was a
        // drag (a few pixels later), so grabbing an edge never starts a new frame
        let press = ui.input(|i| i.pointer.press_origin());
        if resp.drag_started()
            && let Some(p) = press.or(resp.interact_pointer_pos())
        {
            let near_active = act.r.expand(2.0 * CORNER).contains(act.to_local(p));
            let e = act.edges_at(p);
            let corner = e.iter().filter(|&&b| b).count() == 2;
            self.drag = if ctrl_held && img_rect.contains(p) {
                Drag::Zoom { start: p }
            } else if self.draw_frame_mode {
                self.start_new_frame(p, img_rect)
            } else if corner {
                Drag::Resize {
                    edges: e,
                    orig: act.r,
                }
            } else if act.on_handle(p) {
                Drag::Rotate {
                    centre: act.r.center(),
                    start_deg: (p - act.r.center()).angle().to_degrees(),
                    orig: self.frames[self.active].angle,
                }
            } else if e.iter().any(|&b| b) {
                Drag::Resize {
                    edges: e,
                    orig: act.r,
                }
            } else if let Some(i) = frame_at(p) {
                if i != self.active {
                    self.active = i;
                    self.cancel_interactive_modes();
                }
                self.dirty = true;
                Drag::Move {
                    start: p,
                    orig: screens[i].r,
                }
            } else if self.zoom_rect.is_some() || near_active {
                // zoomed in, or just outside the active frame: no new frame
                Drag::None
            } else {
                self.start_new_frame(p, img_rect)
            };
        }
        if resp.dragged()
            && let Some(p) = resp.interact_pointer_pos()
        {
            let deg = act.deg;
            if let Drag::Create { start, made: false } = self.drag
                && p.distance(start) >= MIN_NEW
            {
                let s = self.settings().clone();
                let name = self.next_frame_name();
                self.frames.push(Frame {
                    rect: self.frames[self.active].rect,
                    angle: 0.0,
                    name,
                    queued: true,
                    settings: FrameSettings {
                        neg_levels: None,
                        ..s
                    },
                });
                self.active = self.frames.len() - 1;
                self.drag = Drag::Create { start, made: true };
            }
            let new_rect = match self.drag {
                Drag::Create { made: false, .. } => None,
                Drag::Create { start, .. } => Some(Rect::from_two_pos(
                    start,
                    p.clamp(img_rect.min, img_rect.max),
                )),
                Drag::Move { start, orig } => {
                    // Clamp translation delta so dragging into an edge or corner never
                    // shrinks or distorts the frame.
                    let raw = p - start;
                    let dx = raw
                        .x
                        .clamp(img_rect.min.x - orig.min.x, img_rect.max.x - orig.max.x);
                    let dy = raw
                        .y
                        .clamp(img_rect.min.y - orig.min.y, img_rect.max.y - orig.max.y);
                    Some(orig.translate(Vec2::new(dx, dy)))
                }
                Drag::Resize { edges, orig } => {
                    let s = OnScreen { r: orig, deg };
                    let l = s.to_local(p);
                    let mut r = orig;
                    if edges[0] {
                        r.min.x = l.x.min(r.max.x - 2.0);
                    }
                    if edges[1] {
                        r.min.y = l.y.min(r.max.y - 2.0);
                    }
                    if edges[2] {
                        r.max.x = l.x.max(r.min.x + 2.0);
                    }
                    if edges[3] {
                        r.max.y = l.y.max(r.min.y + 2.0);
                    }
                    // Enforce locked display aspect ratio (width / height) when active.
                    let bed = self.source_inches();
                    let (disp_bed_w, disp_bed_h) = if self.orientation.swaps() {
                        (bed.1, bed.0)
                    } else {
                        (bed.0, bed.1)
                    };
                    let src_aspect = if self.as_shot_is_frame() {
                        (orig.width() / orig.height().max(1e-6)).max(1e-3)
                    } else {
                        (disp_bed_w / disp_bed_h.max(1e-6)).max(1e-3)
                    };
                    let frame_portrait = if (orig.width() - orig.height()).abs() < 1e-3 {
                        self.dim_portrait
                    } else {
                        orig.height() > orig.width()
                    };
                    if let Some(target_ratio) = self
                        .settings()
                        .aspect_lock
                        .ratio(src_aspect, frame_portrait)
                    {
                        let horiz = edges[0] || edges[2];
                        let vert = edges[1] || edges[3];
                        if horiz && !vert {
                            // Dragging left/right edge: keep opposite X fixed, adjust Y symmetrically,
                            // and clamp both dimensions inside `img_rect` preserving `target_ratio`.
                            let max_w = if edges[0] {
                                (orig.max.x - img_rect.min.x).max(2.0)
                            } else {
                                (img_rect.max.x - orig.min.x).max(2.0)
                            };
                            let cy = orig.center().y;
                            let max_h =
                                (2.0 * (cy - img_rect.min.y).min(img_rect.max.y - cy)).max(2.0);
                            let nw = r.width().min(max_w).min(max_h * target_ratio).max(2.0);
                            let nh = (nw / target_ratio).max(2.0);
                            if edges[0] {
                                r.min.x = orig.max.x - nw;
                            } else {
                                r.max.x = orig.min.x + nw;
                            }
                            r.min.y = cy - nh * 0.5;
                            r.max.y = cy + nh * 0.5;
                        } else if vert && !horiz {
                            // Dragging top/bottom edge: keep opposite Y fixed, adjust X symmetrically,
                            // and clamp both dimensions inside `img_rect` preserving `target_ratio`.
                            let max_h = if edges[1] {
                                (orig.max.y - img_rect.min.y).max(2.0)
                            } else {
                                (img_rect.max.y - orig.min.y).max(2.0)
                            };
                            let cx = orig.center().x;
                            let max_w =
                                (2.0 * (cx - img_rect.min.x).min(img_rect.max.x - cx)).max(2.0);
                            let nh = r.height().min(max_h).min(max_w / target_ratio).max(2.0);
                            let nw = (nh * target_ratio).max(2.0);
                            if edges[1] {
                                r.min.y = orig.max.y - nh;
                            } else {
                                r.max.y = orig.min.y + nh;
                            }
                            r.min.x = cx - nw * 0.5;
                            r.max.x = cx + nw * 0.5;
                        } else {
                            // Corner drag: keep opposite corner fixed and clamp inside `img_rect`
                            // while strictly preserving `target_ratio`.
                            let max_w = if edges[0] {
                                (orig.max.x - img_rect.min.x).max(2.0)
                            } else {
                                (img_rect.max.x - orig.min.x).max(2.0)
                            };
                            let max_h = if edges[1] {
                                (orig.max.y - img_rect.min.y).max(2.0)
                            } else {
                                (img_rect.max.y - orig.min.y).max(2.0)
                            };
                            let nw = r.width().min(max_w).min(max_h * target_ratio).max(2.0);
                            let nh = (nw / target_ratio).max(2.0);
                            if edges[0] {
                                r.min.x = orig.max.x - nw;
                            } else {
                                r.max.x = orig.min.x + nw;
                            }
                            if edges[1] {
                                r.min.y = orig.max.y - nh;
                            } else {
                                r.max.y = orig.min.y + nh;
                            }
                        }
                    }
                    // the opposite edge stays put on screen: move the centre accordingly
                    let centre = s.to_screen(r.center());
                    Some(Rect::from_center_size(centre, r.size()))
                }
                Drag::Rotate {
                    centre,
                    start_deg,
                    orig,
                } => {
                    let now = (p - centre).angle().to_degrees();
                    let mut a = orig + (now - start_deg) * sign;
                    while a > 180.0 {
                        a -= 360.0;
                    }
                    while a < -180.0 {
                        a += 360.0;
                    }
                    self.frames[self.active].angle = a;
                    self.dirty = true;
                    None
                }
                Drag::Zoom { .. } | Drag::None => None,
            };
            if let Some(r) = new_rect {
                let a = to_norm(r.min);
                let b = to_norm(r.max);
                self.frames[self.active].rect = self.display_to_source([a.x, a.y, b.x, b.y]);
                self.dirty = true;
            }
        }
        if resp.drag_stopped() {
            if let Drag::Zoom { start } = self.drag {
                if let Some(p) = resp.interact_pointer_pos() {
                    let end = p.clamp(img_rect.min, img_rect.max);
                    if (end.x - start.x).abs() >= MIN_NEW && (end.y - start.y).abs() >= MIN_NEW {
                        let zr = Rect::from_two_pos(start, end);
                        let a = to_norm(zr.min);
                        let b = to_norm(zr.max);
                        let src_rect = self.display_to_source([a.x, a.y, b.x, b.y]);
                        self.zoom_to_rect(src_rect);
                    }
                }
                self.drag = Drag::None;
                return;
            }
            if let Drag::Create { made, .. } = self.drag {
                let [x0, y0, x1, y1] = self.frames[self.active].rect;
                if made && ((x1 - x0).abs() < 0.01 || (y1 - y0).abs() < 0.01) {
                    self.frames.pop();
                    self.active = self.frames.len() - 1;
                }
                self.draw_frame_mode = false;
            }
            if !matches!(self.drag, Drag::None) {
                self.drag = Drag::None;
                self.refresh_negative_levels();
                self.dirty = true;
                // Do not yank the zoomed view away when editing a frame; mark it dirty so
                // the next Zoom click re-fits and re-prescans (UI spec §2.2).
                if self.zoom_rect.is_some() {
                    self.zoom_dirty = true;
                }
            } else {
                self.drag = Drag::None;
            }
        }
        if resp.clicked() {
            self.frame_ctx_menu = None;
            if let Some(p) = resp.interact_pointer_pos()
                && let Some(i) = frame_at(p)
                && i != self.active
            {
                self.select_active(i);
            }
        }

        // Right-click OR long-press (0.5 s stationary hold) on a frame opens its context menu.
        // Disabled while zoomed in, and disabled when clicking on resize edges, corners, or
        // rotation handles. Only arms on initial button-down and never re-arms while dragging.
        let on_edge_or_handle = |p: Pos2| act.edges_at(p).iter().any(|&b| b) || act.on_handle(p);
        if self.zoom_rect.is_some() {
            self.frame_ctx_menu = None;
            self.long_press = None;
        } else {
            if resp.secondary_clicked()
                && matches!(self.drag, Drag::None)
                && let Some(p) = resp.interact_pointer_pos()
                && !on_edge_or_handle(p)
                && let Some(i) = frame_at(p)
            {
                if i != self.active {
                    self.active = i;
                    self.cancel_interactive_modes();
                }
                self.frame_ctx_menu = Some((p, i));
                self.drag = Drag::None;
                self.long_press = None;
            }
            let now = ui.input(|i| i.time);
            let primary_pressed = ui.input(|i| i.pointer.primary_pressed());
            let primary_down = ui.input(|i| i.pointer.primary_down());
            if primary_pressed {
                self.long_press = if matches!(self.drag, Drag::None)
                    && let Some(p) = ui.input(|i| i.pointer.interact_pos())
                    && !on_edge_or_handle(p)
                    && let Some(i) = frame_at(p)
                {
                    Some((p, now, i))
                } else {
                    None
                };
            } else if primary_down {
                if let Some((start, t0, idx)) = self.long_press {
                    let moved = ui
                        .input(|i| i.pointer.interact_pos())
                        .is_some_and(|p| (p - start).length() > 6.0);
                    let dragging_non_move = !matches!(self.drag, Drag::None | Drag::Move { .. });
                    if moved || dragging_non_move {
                        self.long_press = None;
                    } else if now - t0 >= 0.5 {
                        let target = idx.min(self.frames.len() - 1);
                        if target != self.active {
                            self.active = target;
                            self.cancel_interactive_modes();
                        }
                        self.frame_ctx_menu = Some((start, self.active));
                        self.drag = Drag::None;
                        self.long_press = None;
                    } else {
                        ui.ctx().request_repaint();
                    }
                }
            } else {
                self.long_press = None;
            }
        }

        // Render the floating frame context menu when open.
        if let Some((pos, idx)) = self.frame_ctx_menu {
            if idx >= self.frames.len() {
                self.frame_ctx_menu = None;
            } else {
                let mut close = false;
                let area_resp = egui::Area::new(ui.make_persistent_id("frame_ctx_menu"))
                    .order(egui::Order::Foreground)
                    .fixed_pos(pos + Vec2::new(4.0, 4.0))
                    .show(ui.ctx(), |ui| {
                        egui::Frame::popup(ui.style()).show(ui, |ui| {
                            ui.set_min_width(195.0);
                            ui.visuals_mut().widgets.inactive.weak_bg_fill = Color32::TRANSPARENT;
                            ui.visuals_mut().widgets.inactive.bg_stroke = Stroke::NONE;
                            let menu_item = |ui: &mut egui::Ui, label: &str| {
                                ui.add_sized(
                                    [ui.available_width(), 22.0],
                                    egui::Button::new(label).frame(false),
                                )
                            };
                            let queued = self.frames[idx].queued;
                            let q_label = if queued {
                                "Remove from Queue"
                            } else {
                                "Add to Queue"
                            };
                            if menu_item(ui, q_label).clicked() {
                                self.frames[idx].queued = !queued;
                                self.status = if self.frames[idx].queued {
                                    format!("Frame {} is ticked in the Job Manager.", idx + 1)
                                } else {
                                    format!(
                                        "Frame {} is no longer ticked in the Job Manager.",
                                        idx + 1
                                    )
                                };
                                close = true;
                            }
                            ui.separator();
                            if menu_item(ui, "Copy Settings to All Frames").clicked() {
                                self.active = idx;
                                self.do_action(super::Action::CopySettingsAll, ui.ctx());
                                close = true;
                            }
                            if menu_item(ui, "Toggle Portrait / Landscape").clicked() {
                                self.active = idx;
                                self.do_action(super::Action::FlipOrientation, ui.ctx());
                                close = true;
                            }
                            if menu_item(ui, "Duplicate").clicked() {
                                self.active = idx;
                                self.do_action(super::Action::Duplicate, ui.ctx());
                                close = true;
                            }
                            ui.separator();
                            if menu_item(ui, "Delete Frame").clicked() {
                                self.active = idx;
                                self.do_action(super::Action::DeleteActive, ui.ctx());
                                close = true;
                            }
                        });
                    });
                if close
                    || (ui.input(|i| i.pointer.any_pressed())
                        && !area_resp.response.contains_pointer())
                {
                    self.frame_ctx_menu = None;
                }
            }
        }
    }

    fn start_new_frame(&mut self, p: Pos2, img_rect: Rect) -> Drag {
        if !img_rect.contains(p) {
            return Drag::None;
        }
        // the frame is added once the pointer has moved far enough
        Drag::Create {
            start: p,
            made: false,
        }
    }

    /// Display-normalised rectangle → source-normalised, ordered and clamped.
    pub(super) fn display_to_source(&self, r: [f32; 4]) -> [f32; 4] {
        let c = |v: f32| v.clamp(0.0, 1.0);
        let a = self.orientation.to_source(c(r[0]), c(r[1]));
        let b = self.orientation.to_source(c(r[2]), c(r[3]));
        [a.0.min(b.0), a.1.min(b.1), a.0.max(b.0), a.1.max(b.1)]
    }

    /// The image the Loupe's "before" reading and left swatch come from: the whole
    /// preview after the active frame's tone input (negative inversion for negatives,
    /// gamma for positives) and before any of the user's tone or color adjustments.
    /// The Densitometer's input value is read from the image straight after the
    /// inversion and input color management (ui spec §4.2b). Cached per source and
    /// tone-input settings, like the Input Histogram.
    fn densito_before_image(&mut self) -> Option<Arc<Image16>> {
        let src = self.source.as_ref()?;
        let s = &self.frames.get(self.active)?.settings;
        let key = format!(
            "{}|{:?}|{:?}|{}|{}|{}|{:?}|{:.3}",
            src.ui_proxy.id(),
            s.depth,
            s.image_type,
            s.neg_vendor,
            s.neg_type,
            s.neg_iso,
            s.neg_levels,
            s.neg_exposure
        );
        if let Some((cached_key, img)) = &self.densito_before_cache
            && *cached_key == key
        {
            return Some(img.clone());
        }
        let chain = pipeline::chain::Chain {
            tone_input: build::tone_input(s, &self.film_db),
            ..Default::default()
        };
        // [I] our chain has no input color management stage at
        // this point, and dust removal is left out so hovering stays fast. Run on `ui_proxy`
        // rather than full-res `preview` so 45 MP files never stall the UI thread.
        let img = Arc::new(
            chain
                .run(&src.ui_proxy, None)
                .map(|(im, _)| im)
                .unwrap_or_else(|_| (*src.ui_proxy).clone()),
        );
        self.densito_before_cache = Some((key, img.clone()));
        Some(img)
    }

    pub(super) fn sample_densitometer(&mut self, d: Pos2) {
        let Some(before_img) = self.densito_before_image() else {
            return;
        };
        if self.source.is_none() {
            return;
        }
        if !(0.0..1.0).contains(&d.x) || !(0.0..1.0).contains(&d.y) {
            return;
        }
        // mean over a (2r+1)² square ("Radius" in the Densitometer)
        let r = self.densito_radius as i64;
        let px = |img: &Image16, u: f32, v: f32| -> [u16; 3] {
            let (w, h) = (i64::from(img.width()), i64::from(img.height()));
            let cx = ((u * w as f32) as i64).min(w - 1);
            let cy = ((v * h as f32) as i64).min(h - 1);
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
            sum.map(|s| (s / n.max(1)) as u16)
        };
        let tex_disp = self.display_rect_of(self.texture_area);
        let pu = ((d.x - tex_disp.min.x) / tex_disp.width().max(1e-6)).clamp(0.0, 0.9999);
        let pv = ((d.y - tex_disp.min.y) / tex_disp.height().max(1e-6)).clamp(0.0, 0.9999);
        // Size of the "after" image, whose pixels the Radius counts (ui spec §4.2b, ours).
        let after_dims = if let Some(proc) = &self.processed {
            Some((proc.width(), proc.height()))
        } else if self.gpu_active {
            self.gpu.as_ref().and_then(|g| g.display_dims())
        } else {
            None
        };
        let after = if let Some(proc) = &self.processed {
            px(proc, pu, pv)
        } else if self.gpu_active
            && let Some(gpu) = &self.gpu
            && let Some((gw, gh)) = gpu.display_dims()
        {
            let cx = ((pu * gw as f32) as i64).clamp(0, i64::from(gw) - 1);
            let cy = ((pv * gh as f32) as i64).clamp(0, i64::from(gh) - 1);
            let x0 = (cx - r).max(0) as u32;
            let y0 = (cy - r).max(0) as u32;
            let x1 = (cx + r + 1).min(i64::from(gw)) as u32;
            let y1 = (cy + r + 1).min(i64::from(gh)) as u32;
            let Some((_, _, patch)) = gpu.readback_display_patch(x0, y0, x1 - x0, y1 - y0) else {
                return;
            };
            let (mut sum, mut n) = ([0u64; 3], 0u64);
            for rgba in patch.as_chunks::<4>().0 {
                sum[0] += u64::from(u16::from(rgba[0]) * 0x101);
                sum[1] += u64::from(u16::from(rgba[1]) * 0x101);
                sum[2] += u64::from(u16::from(rgba[2]) * 0x101);
                n += 1;
            }
            sum.map(|s| (s / n.max(1)) as u16)
        } else {
            return;
        };
        let (u, v) = self.orientation.to_source(d.x, d.y);
        // The "before" image (`ui_proxy` scale) has a different pixel size from the "after"
        // image, so its window covers the same area of the picture as the after window
        // rather than the same pixel count (ui spec §4.2b, ours).
        let before = match after_dims {
            Some((aw, ah)) if aw > 0 && ah > 0 => {
                let hx = (r as f32 + 0.5) * tex_disp.width() / aw as f32;
                let hy = (r as f32 + 0.5) * tex_disp.height() / ah as f32;
                let (u0, v0) = self.orientation.to_source(d.x - hx, d.y - hy);
                let (u1, v1) = self.orientation.to_source(d.x + hx, d.y + hy);
                mean_in_box(
                    &before_img,
                    (u, v),
                    (u0.min(u1), v0.min(v1)),
                    (u0.max(u1), v0.max(v1)),
                )
            }
            _ => px(&before_img, u, v),
        };
        self.densito = Some((before, after, (u, v)));
        self.densito_at = d;
    }
}

/// Mean of the pixels whose centres fall inside the normalized box `lo..hi` (0..1 of the
/// image); when none does, the pixel under `at`. Used for the Loupe's "before" window
/// (ui spec §4.2b, ours).
fn mean_in_box(img: &Image16, at: (f32, f32), lo: (f32, f32), hi: (f32, f32)) -> [u16; 3] {
    let (w, h) = (img.width() as i64, img.height() as i64);
    let ch = img.channels() as usize;
    if w == 0 || h == 0 {
        return [0; 3];
    }
    // pixel x has its centre at (x + 0.5) / w
    let first = |t: f32, n: i64| ((t * n as f32 - 0.5).ceil() as i64).clamp(0, n - 1);
    let last = |t: f32, n: i64| ((t * n as f32 - 0.5).floor() as i64).clamp(0, n - 1);
    let (mut x0, mut x1) = (first(lo.0, w), last(hi.0, w));
    let (mut y0, mut y1) = (first(lo.1, h), last(hi.1, h));
    if x1 < x0 {
        x0 = ((at.0 * w as f32) as i64).clamp(0, w - 1);
        x1 = x0;
    }
    if y1 < y0 {
        y0 = ((at.1 * h as f32) as i64).clamp(0, h - 1);
        y1 = y0;
    }
    let (mut sum, mut n) = ([0u64; 3], 0u64);
    for y in y0..=y1 {
        let row = img.row(y as u32);
        for x in x0..=x1 {
            let p = &row[x as usize * ch..x as usize * ch + ch];
            for (c, s) in sum.iter_mut().enumerate() {
                *s += u64::from(p[c.min(ch - 1)]);
            }
            n += 1;
        }
    }
    sum.map(|s| (s / n.max(1)) as u16)
}

/// The dust brush overlay color (ui spec §5f): green for Clean here, red for Ignore
/// here, at 25 % opacity.
pub(super) fn brush_tint(mode: crate::state::BrushMode) -> Color32 {
    match mode {
        crate::state::BrushMode::Clean => Color32::from_rgba_unmultiplied(40, 200, 70, 64),
        crate::state::BrushMode::Focus => Color32::from_rgba_unmultiplied(45, 185, 255, 64),
        crate::state::BrushMode::Ignore => Color32::from_rgba_unmultiplied(230, 50, 50, 64),
    }
}

/// Paint a dust brush's painted area (ui spec §5f) from its stamps as screen circles
/// `(centre, radius, erase)` in painting order: the union on a `cell`-point grid, one
/// rectangle per horizontal run, so overlaps are never drawn twice; clipped to `clip`.
pub(super) fn paint_brush_mask(
    painter: &egui::Painter,
    circles: impl Iterator<Item = (Pos2, f32, bool)>,
    cell: f32,
    clip: Rect,
    tint: Color32,
) {
    let mut cells = std::collections::BTreeSet::<(i32, i32)>::new();
    for (c, r, erase) in circles {
        // stamps wholly outside the clip cannot change what is drawn
        if c.x + r < clip.min.x
            || c.x - r > clip.max.x
            || c.y + r < clip.min.y
            || c.y - r > clip.max.y
        {
            continue;
        }
        let r2 = r * r;
        let gy0 = ((c.y - r).max(clip.min.y) / cell).floor() as i32;
        let gy1 = ((c.y + r).min(clip.max.y) / cell).ceil() as i32;
        let gx0 = ((c.x - r).max(clip.min.x) / cell).floor() as i32;
        let gx1 = ((c.x + r).min(clip.max.x) / cell).ceil() as i32;
        for gy in gy0..=gy1 {
            let ddy = (gy as f32 + 0.5) * cell - c.y;
            for gx in gx0..=gx1 {
                let ddx = (gx as f32 + 0.5) * cell - c.x;
                if ddx * ddx + ddy * ddy <= r2 {
                    if erase {
                        cells.remove(&(gy, gx));
                    } else {
                        cells.insert((gy, gx));
                    }
                }
            }
        }
    }
    let mut run: Option<(i32, i32, i32)> = None; // (row, first, last)
    let flush = |r: (i32, i32, i32)| {
        let rect = Rect::from_min_max(
            Pos2::new(r.1 as f32 * cell, r.0 as f32 * cell),
            Pos2::new((r.2 + 1) as f32 * cell, (r.0 + 1) as f32 * cell),
        )
        .intersect(clip);
        if rect.is_positive() {
            painter.rect_filled(rect, CornerRadius::ZERO, tint);
        }
    };
    for &(gy, gx) in &cells {
        run = match run {
            Some((ry, x0, x1)) if ry == gy && x1 + 1 == gx => Some((ry, x0, gx)),
            Some(r) => {
                flush(r);
                Some((gy, gx, gx))
            }
            None => Some((gy, gx, gx)),
        };
    }
    if let Some(r) = run {
        flush(r);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An 8×8 grey image whose value is its x coordinate × 100.
    fn ramp() -> Image16 {
        let data = (0..8u16).flat_map(|_| (0..8u16).map(|x| x * 100)).collect();
        Image16::from_vec(8, 8, 1, data).unwrap()
    }

    #[test]
    fn before_window_covers_the_same_area_as_the_after_window() {
        // ui spec §4.2b (ours): a 3-pixel window on a 16-pixel-wide "after" image covers
        // 3/16 of the width; on the 8-pixel-wide "before" image that is pixels 3 and 4
        // around u = 0.5, not a 3-pixel window of its own.
        let img = ramp();
        let h = 1.5 / 16.0;
        let m = mean_in_box(&img, (0.5, 0.5), (0.5 - h, 0.5 - h), (0.5 + h, 0.5 + h));
        assert_eq!(m, [350; 3]);
        // A window narrower than one "before" pixel falls back to the pixel under the point.
        let h = 0.01;
        let m = mean_in_box(&img, (0.3, 0.3), (0.3 - h, 0.3 - h), (0.3 + h, 0.3 + h));
        assert_eq!(m, [200; 3]);
        // Edges clamp.
        let m = mean_in_box(&img, (0.0, 0.0), (-0.2, -0.2), (0.1, 0.1));
        assert_eq!(m, [0; 3]);
    }
}
