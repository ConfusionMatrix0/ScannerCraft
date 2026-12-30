//! The start screen: what the empty preview offers before there is a picture
//! (ui-layout spec §4a "Start screen").

use super::*;
use crate::scanner::Found;

/// Space between the buttons and to the edges of the preview.
const GAP: f32 = 20.0;
const MAX_W: f32 = 290.0;
/// Below this width the buttons stand one above the other.
const MIN_W: f32 = 210.0;
/// Where the explanation starts, and the room for the shortcut below it.
const TEXT_TOP: f32 = 94.0;
const FOOT: f32 = 38.0;

/// The two buttons, centered in `area`: side by side, or stacked where that is too narrow.
/// `text_h` gives the height of the explanations at a text width.
fn layout(area: Rect, text_h: impl Fn(f32) -> f32) -> [Rect; 2] {
    let beside = (area.width() - 3.0 * GAP) / 2.0;
    let side_by_side = beside >= MIN_W;
    let w = if side_by_side {
        beside
    } else {
        area.width() - 2.0 * GAP
    }
    .clamp(1.0, MAX_W);
    let size = Vec2::new(w, TEXT_TOP + text_h(text_width(w)) + FOOT);
    let half_step = if side_by_side {
        Vec2::new((w + GAP) / 2.0, 0.0)
    } else {
        Vec2::new(0.0, (size.y + GAP) / 2.0)
    };
    [
        Rect::from_center_size(area.center() - half_step, size),
        Rect::from_center_size(area.center() + half_step, size),
    ]
}

fn text_width(button: f32) -> f32 {
    (button - 40.0).max(1.0)
}

/// What the Prescan button says, and whether it can be used. Before the first look for
/// scanners has finished it can: the prescan itself reports a missing scanner.
fn prescan_text(found: Found) -> (&'static str, bool) {
    match found {
        Found::Ready | Found::Unknown => (
            "A quick look at the film or paper in your scanner. Then you choose what to scan \
             in full quality.",
            true,
        ),
        Found::Nothing => ("No scanner found. Check the cable and power.", false),
        Found::Unsupported => ("ScannerCraft can't scan with this scanner yet.", false),
    }
}

impl App {
    /// The empty preview: Open Picture and Prescan as two large buttons. While something is
    /// loading or the scanner warms up, only what is going on.
    pub(super) fn start_screen(&mut self, ui: &mut egui::Ui, area: Rect) {
        if self.busy || self.source.is_some() {
            let text = self.scan_status.as_ref().map_or("", |s| s.text.as_str());
            ui.painter().text(
                area.center(),
                Align2::CENTER_CENTER,
                text,
                FontId::proportional(16.0),
                Color32::from_gray(170),
            );
            return;
        }
        let (prescan, can_prescan) = prescan_text(self.scanner_presence.get());
        let buttons = [
            (
                Icon::Folder,
                "Open Picture",
                "Work on a saved scan or a camera photo (TIFF, DNG or camera RAW).",
                true,
                Action::Open,
            ),
            (
                Icon::Prescan,
                "Prescan",
                prescan,
                can_prescan,
                Action::Prescan,
            ),
        ];
        let explain = |ui: &egui::Ui, text: &str, w: f32| {
            let mut job = egui::text::LayoutJob::simple(
                text.into(),
                FontId::proportional(13.0),
                Color32::from_gray(178),
                w,
            );
            job.halign = egui::Align::Center;
            ui.painter().layout_job(job)
        };
        let rects = layout(area, |w| {
            buttons
                .iter()
                .map(|b| explain(ui, b.2, w).size().y)
                .fold(0.0, f32::max)
        });
        let mut clicked = None;
        for (r, (icon, title, text, on, action)) in rects.into_iter().zip(buttons) {
            let sense = if on { Sense::click() } else { Sense::hover() };
            let resp = ui.interact(r, ui.scope_id().with(("start", title)), sense);
            resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, on, title));
            let hot = on && (resp.hovered() || resp.has_focus());
            let (fill, edge) = if hot {
                (Color32::from_gray(44), Color32::from_rgb(100, 170, 255))
            } else {
                (Color32::from_gray(32), Color32::from_gray(78))
            };
            let p = ui.painter();
            p.rect_filled(r, CornerRadius::same(8), fill);
            p.rect_stroke(
                r,
                CornerRadius::same(8),
                Stroke::new(1.0, edge),
                StrokeKind::Inside,
            );
            let ink = |level: u8| Color32::from_gray(if on { level } else { level / 2 + 10 });
            let at = |y: f32| Pos2::new(r.center().x, y);
            crate::icons::paint(
                p,
                Rect::from_center_size(at(r.top() + 38.0), Vec2::splat(34.0)),
                icon,
                ink(225),
            );
            p.text(
                at(r.top() + 76.0),
                Align2::CENTER_CENTER,
                title,
                FontId::proportional(18.0),
                ink(235),
            );
            p.galley(
                at(r.top() + TEXT_TOP),
                explain(ui, text, text_width(r.width())),
                Color32::WHITE,
            );
            p.text(
                at(r.bottom() - 16.0),
                Align2::CENTER_CENTER,
                shortcut_text(action),
                FontId::proportional(11.5),
                ink(130),
            );
            if resp.clicked() {
                clicked = Some(action);
            }
        }
        if let Some(a) = clicked {
            self.do_action(a, &ui.ctx().clone());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_buttons_fit_the_preview_and_do_not_overlap() {
        // more lines of text where the button is narrower
        let text_h = |w: f32| (600.0 / w).ceil() * 16.0;
        // a wide window, the smallest one, and Touchscreen Mode in the smallest one
        for (w, h, beside) in [
            (1100.0, 800.0, true),
            (560.0, 500.0, true),
            (380.0, 420.0, false),
        ] {
            let area = Rect::from_min_size(Pos2::new(70.0, 80.0), Vec2::new(w, h));
            let [a, b] = layout(area, text_h);
            assert!(area.contains_rect(a) && area.contains_rect(b), "{w} × {h}");
            assert!(!a.intersects(b));
            assert_eq!(a.size(), b.size());
            assert_eq!(a.top() == b.top(), beside);
        }
    }

    #[test]
    fn prescan_is_offered_unless_it_cannot_work() {
        assert!(prescan_text(Found::Ready).1 && prescan_text(Found::Unknown).1);
        assert!(!prescan_text(Found::Nothing).1 && !prescan_text(Found::Unsupported).1);
    }
}
