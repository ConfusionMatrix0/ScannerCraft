//! Our own toolbar icons, drawn as simple vector shapes (no vendor artwork).

use eframe::egui::{
    Color32, CornerRadius, Painter, Pos2, Rect, Shape, Stroke, StrokeKind, Vec2, pos2,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Icon {
    Prescan,
    Auto,
    Histogram,
    ColorToGray,
    Scan,
    BatchScan,
    /// Save on an opened file: a page with a folded corner and a down arrow onto a tray.
    Save,
    /// Batch Save: the same with a second page behind, up and to the left.
    BatchSave,
    Info,
    RotFlip,
    Sharpen,
    Dust,
    SoftDust,
    Clone,
    Compare,
    Grain,
    MultiExposure,
    Holder,
    ImageType,
    Depth,
    Frame,
    /// Prescan's place while the scanner works.
    Cancel,
    /// Reset a tool to its defaults: two arrows on a circle, pointing at each other.
    Reset,
    /// Show the written file in the file manager.
    Folder,
    /// Load a saved frame set: a film strip with two frames and sprocket holes.
    FrameSet,
    /// Portrait orientation (head-and-shoulders silhouette).
    Portrait,
    /// Landscape orientation (mountains silhouette).
    Landscape,
    /// Shadow (black-point) pipette.
    PipetteShadow,
    /// Neutral grey pipette.
    PipetteNeutral,
    /// Highlight (white-point) pipette.
    PipetteHighlight,
    /// The Loupe tool: a round lens over a grid of magnified pixels.
    Loupe,
    /// Touchscreen Mode: a tablet with a fingertip tapping its screen.
    Touchscreen,
    /// Show the darkest / lightest point while pressed: an eye with a dark / light pupil.
    ShowBlackPoint,
    ShowWhitePoint,
    /// Set the black / white point by hand: a crosshair with a dark / light dot.
    SetBlackPoint,
    SetWhitePoint,
    /// The measuring Loupe: a circle with a crosshair running through and past it.
    Densitometer,
    /// Show the film base while pressed: an eye with a film-base (orange) pupil.
    ShowFilmBase,
    /// Pick the film base: an eyedropper with a film-base droplet.
    PickFilmBase,
    /// Film base on Auto: a strip with two frames and the bare film between them filled.
    FilmBaseAuto,
    /// Auto Fit: frame corners with inward alignment ticks (zoomed frame edge & angle fit).
    AutoFit,
    /// Zoom In / Zoom Out: a magnifier with a plus / minus in the lens.
    ZoomIn,
    ZoomOut,
    /// The Loupe is locked on a point / follows the pointer: a closed / open padlock.
    Locked,
    Unlocked,
    /// Frame Naming: a luggage tag with a text line.
    FrameNaming,
    /// Curves: a graph frame with an S-shaped curve through it.
    Curves,
    /// Targeted adjustment: a crosshair ring with up and down arrows.
    Target,
}

/// The film-base accent in the base icons (an orange-mask color; any base color works).
pub const FILM_BASE_TONE: Color32 = Color32::from_rgb(214, 128, 66);

/// Paint `icon` centred in `r` (a square works best).
pub fn paint(p: &Painter, r: Rect, icon: Icon, c: Color32) {
    let s = r.width().min(r.height());
    let r = Rect::from_center_size(r.center(), Vec2::splat(s));
    let k = s / 24.0; // design grid 24 × 24
    let at = |x: f32, y: f32| pos2(r.left() + x * k, r.top() + y * k);
    let st = Stroke::new((1.6 * k).max(1.0), c);
    let line = |pts: &[(f32, f32)]| {
        p.add(Shape::line(
            pts.iter().map(|&(x, y)| at(x, y)).collect(),
            st,
        ));
    };
    let rect = |x0: f32, y0: f32, x1: f32, y1: f32| {
        p.rect_stroke(
            Rect::from_two_pos(at(x0, y0), at(x1, y1)),
            CornerRadius::same(1),
            st,
            StrokeKind::Middle,
        );
    };
    let fill = |x0: f32, y0: f32, x1: f32, y1: f32| {
        p.rect_filled(
            Rect::from_two_pos(at(x0, y0), at(x1, y1)),
            CornerRadius::ZERO,
            c,
        );
    };
    let circle = |x: f32, y: f32, rad: f32| {
        p.circle_stroke(at(x, y), rad * k, st);
    };
    let arc = |cx: f32, cy: f32, rad: f32, a0: f32, a1: f32| -> Vec<(f32, f32)> {
        (0..=16)
            .map(|i| {
                let a = a0 + (a1 - a0) * i as f32 / 16.0;
                (cx + rad * a.cos(), cy + rad * a.sin())
            })
            .collect()
    };
    use std::f32::consts::PI;
    match icon {
        Icon::Prescan => {
            rect(3.0, 5.0, 21.0, 19.0);
            line(&[(3.0, 12.0), (21.0, 12.0)]);
            line(&[(16.0, 8.0), (21.0, 12.0), (16.0, 16.0)]);
        }
        Icon::Auto => {
            line(&[(4.0, 20.0), (15.0, 9.0)]);
            for (x, y) in [(17.0, 4.0), (20.0, 7.0), (14.0, 3.0)] {
                p.circle_filled(at(x, y), 1.4 * k, c);
            }
            line(&[(17.0, 9.0), (21.0, 11.0)]);
        }
        Icon::Histogram => {
            for (i, h) in [6.0, 11.0, 16.0, 9.0, 13.0, 5.0].iter().enumerate() {
                let x = 3.0 + i as f32 * 3.2;
                fill(x, 21.0 - h, x + 2.2, 21.0);
            }
            line(&[(2.0, 21.5), (22.0, 21.5)]);
        }
        Icon::Scan => {
            let pts = vec![at(7.0, 4.0), at(19.0, 12.0), at(7.0, 20.0)];
            p.add(Shape::convex_polygon(pts, c, Stroke::NONE));
        }
        Icon::BatchScan => {
            for x in [3.0, 11.0] {
                let pts = vec![at(x, 5.0), at(x + 9.0, 12.0), at(x, 19.0)];
                p.add(Shape::convex_polygon(pts, c, Stroke::NONE));
            }
        }
        Icon::Save => {
            // a page with a folded corner, cut away at the lower right where an arrow
            // points down onto a tray
            line(&[
                (12.0, 20.0),
                (5.0, 20.0),
                (5.0, 2.5),
                (13.0, 2.5),
                (19.0, 8.5),
                (19.0, 11.0),
            ]);
            line(&[(13.0, 2.5), (13.0, 8.5), (19.0, 8.5)]);
            line(&[(18.0, 13.0), (18.0, 20.5)]);
            line(&[(15.0, 17.5), (18.0, 20.5), (21.0, 17.5)]);
            line(&[(14.0, 22.8), (22.0, 22.8)]);
        }
        Icon::BatchSave => {
            // the same with a second page behind, up and to the left
            line(&[
                (7.5, 18.0),
                (4.0, 18.0),
                (4.0, 1.5),
                (10.5, 1.5),
                (13.5, 4.5),
            ]);
            line(&[
                (12.0, 21.0),
                (7.5, 21.0),
                (7.5, 4.5),
                (13.5, 4.5),
                (19.0, 10.0),
                (19.0, 12.0),
            ]);
            line(&[(13.5, 4.5), (13.5, 10.0), (19.0, 10.0)]);
            line(&[(18.5, 13.5), (18.5, 20.5)]);
            line(&[(15.5, 17.5), (18.5, 20.5), (21.5, 17.5)]);
            line(&[(14.5, 22.8), (22.5, 22.8)]);
        }
        Icon::Info => {
            circle(12.0, 12.0, 9.0);
            p.circle_filled(at(12.0, 7.5), 1.3 * k, c);
            line(&[(12.0, 11.0), (12.0, 17.0)]);
        }
        Icon::ZoomIn | Icon::ZoomOut => {
            circle(10.0, 10.0, 7.0);
            line(&[(15.2, 15.2), (21.5, 21.5)]);
            line(&[(6.5, 10.0), (13.5, 10.0)]);
            if icon == Icon::ZoomIn {
                line(&[(10.0, 6.5), (10.0, 13.5)]);
            }
        }
        Icon::Locked | Icon::Unlocked => {
            // body, keyhole, and the shackle (lifted and open on one side when unlocked)
            rect(5.0, 11.0, 19.0, 21.0);
            p.circle_filled(at(12.0, 15.5), 1.4 * k, c);
            if icon == Icon::Locked {
                let mut a = vec![(8.0, 11.0)];
                a.extend(arc(12.0, 8.0, 4.0, PI, 2.0 * PI));
                a.push((16.0, 11.0));
                line(&a);
            } else {
                let mut a = vec![(8.0, 11.0), (8.0, 7.0)];
                a.extend(arc(12.0, 6.0, 4.0, PI, 2.0 * PI));
                a.push((16.0, 7.5));
                line(&a);
            }
        }
        Icon::Curves => {
            rect(3.0, 3.0, 21.0, 21.0);
            let s: Vec<(f32, f32)> = (0..=16)
                .map(|i| {
                    let t = i as f32 / 16.0;
                    let y = t - 0.18 * (2.0 * PI * t).sin();
                    (4.5 + 15.0 * t, 19.5 - 15.0 * y)
                })
                .collect();
            line(&s);
        }
        Icon::Target => {
            circle(12.0, 12.0, 4.0);
            line(&[(12.0, 2.5), (12.0, 6.0)]);
            line(&[(12.0, 18.0), (12.0, 21.5)]);
            line(&[(9.5, 5.0), (12.0, 2.5), (14.5, 5.0)]);
            line(&[(9.5, 19.0), (12.0, 21.5), (14.5, 19.0)]);
            line(&[(3.0, 12.0), (6.5, 12.0)]);
            line(&[(17.5, 12.0), (21.0, 12.0)]);
        }
        Icon::FrameNaming => {
            // a tag pointing left, its eyelet, and a text line
            line(&[
                (2.5, 12.0),
                (8.0, 6.0),
                (21.0, 6.0),
                (21.0, 18.0),
                (8.0, 18.0),
                (2.5, 12.0),
            ]);
            circle(7.5, 12.0, 1.4);
            line(&[(11.5, 10.0), (18.0, 10.0)]);
            line(&[(11.5, 14.0), (16.0, 14.0)]);
        }
        Icon::RotFlip => {
            line(&arc(12.0, 12.0, 8.0, -PI * 0.9, PI * 0.6));
            line(&[(4.0, 6.0), (4.5, 10.8), (9.0, 9.5)]);
        }
        Icon::Sharpen => {
            line(&[
                (3.0, 18.0),
                (9.0, 18.0),
                (11.0, 6.0),
                (13.0, 18.0),
                (21.0, 18.0),
            ]);
        }
        Icon::Dust => {
            rect(3.0, 3.0, 21.0, 21.0);
            p.circle_filled(at(9.0, 10.0), 2.0 * k, c);
            line(&[(13.0, 15.0), (18.0, 17.0)]);
            p.circle_filled(at(16.0, 7.0), 1.0 * k, c);
        }
        Icon::Grain => {
            for (x, y) in [
                (5.0, 6.0),
                (11.0, 4.0),
                (18.0, 7.0),
                (8.0, 12.0),
                (15.0, 12.0),
                (20.0, 15.0),
                (5.0, 18.0),
                (12.0, 19.0),
                (17.0, 20.0),
            ] {
                p.circle_filled(at(x, y), 1.3 * k, c);
            }
        }
        Icon::MultiExposure => {
            rect(3.0, 6.0, 15.0, 18.0);
            rect(9.0, 3.0, 21.0, 15.0);
        }
        Icon::Holder => {
            rect(2.0, 6.0, 22.0, 18.0);
            for i in 0..5 {
                let x = 4.0 + i as f32 * 4.0;
                fill(x, 7.0, x + 1.6, 8.6);
                fill(x, 15.4, x + 1.6, 17.0);
            }
            rect(5.0, 10.0, 19.0, 14.0);
        }
        Icon::ImageType => {
            circle(12.0, 12.0, 8.0);
            let half: Vec<Pos2> = arc(12.0, 12.0, 8.0, -PI * 0.5, PI * 0.5)
                .into_iter()
                .map(|(x, y)| at(x, y))
                .collect();
            p.add(Shape::convex_polygon(half, c, Stroke::NONE));
        }
        Icon::Depth => {
            rect(3.0, 9.0, 15.0, 21.0);
            rect(6.0, 6.0, 18.0, 18.0);
            rect(9.0, 3.0, 21.0, 15.0);
        }
        Icon::Frame => {
            for (a, b) in [
                ((3.0, 3.0), (9.0, 3.0)),
                ((15.0, 3.0), (21.0, 3.0)),
                ((3.0, 21.0), (9.0, 21.0)),
                ((15.0, 21.0), (21.0, 21.0)),
                ((3.0, 3.0), (3.0, 9.0)),
                ((3.0, 15.0), (3.0, 21.0)),
                ((21.0, 3.0), (21.0, 9.0)),
                ((21.0, 15.0), (21.0, 21.0)),
            ] {
                line(&[a, b]);
            }
        }
        Icon::Cancel => {
            circle(12.0, 12.0, 9.0);
            line(&[(8.0, 8.0), (16.0, 16.0)]);
            line(&[(16.0, 8.0), (8.0, 16.0)]);
        }
        Icon::Reset => {
            // upper arc runs clockwise to the right, lower arc to the left; the heads
            // meet at the sides
            line(&arc(12.0, 12.0, 8.0, -PI * 0.95, -PI * 0.1));
            line(&arc(12.0, 12.0, 8.0, PI * 0.05, PI * 0.9));
            let head = |a: f32, dir: f32| {
                let (x, y) = (12.0 + 8.0 * a.cos(), 12.0 + 8.0 * a.sin());
                // tangent in the direction of travel
                let (tx, ty) = (-a.sin() * dir, a.cos() * dir);
                let (nx, ny) = (-ty, tx);
                line(&[
                    (x - 3.5 * tx + 3.0 * nx, y - 3.5 * ty + 3.0 * ny),
                    (x, y),
                    (x - 3.5 * tx - 3.0 * nx, y - 3.5 * ty - 3.0 * ny),
                ]);
            };
            head(-PI * 0.1, 1.0);
            head(PI * 0.9, 1.0);
        }
        Icon::Folder => {
            line(&[
                (3.0, 6.0),
                (9.0, 6.0),
                (11.0, 8.0),
                (21.0, 8.0),
                (21.0, 19.0),
                (3.0, 19.0),
                (3.0, 6.0),
            ]);
            line(&[(3.0, 11.0), (21.0, 11.0)]);
        }
        Icon::FrameSet => {
            // strip edges
            line(&[(5.0, 2.5), (5.0, 21.5)]);
            line(&[(19.0, 2.5), (19.0, 21.5)]);
            // two frames
            rect(8.0, 4.0, 16.0, 11.0);
            rect(8.0, 13.0, 16.0, 20.0);
            // sprocket holes along both edges
            for y in [4.0, 8.0, 12.0, 16.0, 20.0] {
                fill(2.2, y - 0.8, 3.8, y + 0.8);
                fill(20.2, y - 0.8, 21.8, y + 0.8);
            }
        }
        Icon::Portrait => {
            // Head + shoulders silhouette.
            p.circle_filled(at(12.0, 7.5), 4.2 * k, c);
            let mut body: Vec<Pos2> = Vec::with_capacity(19);
            body.push(at(4.0, 20.5));
            for i in 0..=16 {
                let a = PI + PI * i as f32 / 16.0;
                body.push(at(12.0 + 8.0 * a.cos(), 20.5 + 7.5 * a.sin()));
            }
            body.push(at(20.0, 20.5));
            p.add(Shape::convex_polygon(body, c, Stroke::NONE));
        }
        Icon::Landscape => {
            // Two mountain peaks.
            p.add(Shape::convex_polygon(
                vec![at(2.5, 19.5), at(9.5, 7.5), at(16.5, 19.5)],
                c,
                Stroke::NONE,
            ));
            p.add(Shape::convex_polygon(
                vec![at(11.0, 19.5), at(16.0, 11.0), at(21.5, 19.5)],
                c,
                Stroke::NONE,
            ));
        }
        Icon::PipetteShadow | Icon::PipetteNeutral | Icon::PipetteHighlight => {
            // Angled eyedropper barrel + bulb + tone-coded droplet.
            p.circle_filled(at(18.0, 6.0), 3.2 * k, c);
            line(&[(12.5, 6.5), (17.5, 11.5)]);
            line(&[(14.5, 9.5), (7.0, 17.0), (5.0, 19.0)]);
            line(&[(11.5, 6.5), (5.0, 13.0), (5.0, 19.0)]);
            let tip_fill = match icon {
                Icon::PipetteShadow => Color32::from_gray(18),
                Icon::PipetteNeutral => Color32::from_gray(138),
                _ => Color32::WHITE,
            };
            p.circle_filled(at(17.5, 18.0), 3.4 * k, tip_fill);
            p.circle_stroke(at(17.5, 18.0), 3.4 * k, Stroke::new((1.2 * k).max(1.0), c));
        }
        Icon::Loupe => {
            // Lens rim with a 3 × 3 grid of magnified pixels inside, and a short handle.
            p.circle_stroke(at(10.5, 10.5), 7.5 * k, Stroke::new((2.2 * k).max(1.0), c));
            for j in 0..3 {
                for i in 0..3 {
                    if (i + j) % 2 == 0 {
                        let (x, y) = (7.0 + i as f32 * 2.4, 7.0 + j as f32 * 2.4);
                        p.rect_filled(
                            Rect::from_two_pos(at(x, y), at(x + 2.2, y + 2.2)),
                            CornerRadius::ZERO,
                            c,
                        );
                    }
                }
            }
            line(&[(16.0, 16.0), (21.0, 21.0)]);
        }
        Icon::ShowBlackPoint | Icon::ShowWhitePoint => {
            // An eye; the pupil is the tone being shown.
            line(&arc(12.0, 21.0, 11.5, -PI * 0.78, -PI * 0.22));
            line(&arc(12.0, 3.0, 11.5, PI * 0.22, PI * 0.78));
            let tone = if icon == Icon::ShowBlackPoint {
                Color32::from_gray(18)
            } else {
                Color32::WHITE
            };
            p.circle_filled(at(12.0, 12.0), 3.6 * k, tone);
            p.circle_stroke(at(12.0, 12.0), 3.6 * k, Stroke::new((1.2 * k).max(1.0), c));
        }
        Icon::SetBlackPoint | Icon::SetWhitePoint => {
            // A measurement crosshair with the tone it is placed on.
            line(&[(10.0, 2.5), (10.0, 6.5)]);
            line(&[(10.0, 13.5), (10.0, 17.5)]);
            line(&[(2.5, 10.0), (6.5, 10.0)]);
            line(&[(13.5, 10.0), (17.5, 10.0)]);
            p.circle_stroke(at(10.0, 10.0), 4.5 * k, st);
            let tone = if icon == Icon::SetBlackPoint {
                Color32::from_gray(18)
            } else {
                Color32::WHITE
            };
            p.circle_filled(at(17.5, 17.5), 3.6 * k, tone);
            p.circle_stroke(at(17.5, 17.5), 3.6 * k, Stroke::new((1.2 * k).max(1.0), c));
        }
        Icon::Touchscreen => {
            rect(5.0, 2.5, 19.0, 21.5);
            line(&[(10.5, 19.0), (13.5, 19.0)]);
            p.circle_filled(at(12.0, 10.5), 2.2 * k, c);
            p.circle_stroke(at(12.0, 10.5), 4.8 * k, st);
        }
        Icon::Densitometer => {
            p.circle_stroke(at(12.0, 12.0), 6.5 * k, st);
            line(&[(12.0, 2.0), (12.0, 22.0)]);
            line(&[(2.0, 12.0), (22.0, 12.0)]);
        }
        Icon::ShowFilmBase => {
            line(&arc(12.0, 21.0, 11.5, -PI * 0.78, -PI * 0.22));
            line(&arc(12.0, 3.0, 11.5, PI * 0.22, PI * 0.78));
            p.circle_filled(at(12.0, 12.0), 3.6 * k, FILM_BASE_TONE);
            p.circle_stroke(at(12.0, 12.0), 3.6 * k, Stroke::new((1.2 * k).max(1.0), c));
        }
        Icon::PickFilmBase => {
            p.circle_filled(at(18.0, 6.0), 3.2 * k, c);
            line(&[(12.5, 6.5), (17.5, 11.5)]);
            line(&[(14.5, 9.5), (7.0, 17.0), (5.0, 19.0)]);
            line(&[(11.5, 6.5), (5.0, 13.0), (5.0, 19.0)]);
            p.circle_filled(at(17.5, 18.0), 3.4 * k, FILM_BASE_TONE);
            p.circle_stroke(at(17.5, 18.0), 3.4 * k, Stroke::new((1.2 * k).max(1.0), c));
        }
        Icon::FilmBaseAuto => {
            // a strip across: two frames, the bare film between them filled
            line(&[(2.5, 5.0), (21.5, 5.0)]);
            line(&[(2.5, 19.0), (21.5, 19.0)]);
            p.rect_filled(
                Rect::from_two_pos(at(10.5, 7.5), at(13.5, 16.5)),
                CornerRadius::ZERO,
                FILM_BASE_TONE,
            );
            rect(3.5, 7.5, 9.5, 16.5);
            rect(14.5, 7.5, 20.5, 16.5);
        }
        Icon::SoftDust => {
            // Software dust removal: sparkle/wand cleaning specks without IR beam.
            p.circle_filled(at(6.5, 7.5), 1.8 * k, c);
            p.circle_filled(at(17.5, 16.5), 1.8 * k, c);
            p.circle_filled(at(16.5, 6.5), 1.3 * k, c);
            line(&[(5.5, 18.5), (18.5, 5.5)]);
            line(&[(11.5, 6.0), (11.5, 10.5)]);
            line(&[(9.2, 8.2), (13.8, 8.2)]);
        }
        Icon::ColorToGray => {
            // Split circle: warm color half -> monochrome grey half.
            p.circle_stroke(at(12.0, 12.0), 8.0 * k, st);
            line(&[(12.0, 4.0), (12.0, 20.0)]);
            p.circle_filled(at(8.5, 12.0), 2.5 * k, Color32::from_rgb(230, 120, 70));
            p.circle_filled(at(15.5, 12.0), 2.5 * k, Color32::from_gray(170));
        }
        Icon::Clone => {
            // Rubber-stamp / spot-retouch silhouette.
            p.circle_stroke(at(12.0, 7.5), 3.2 * k, st);
            line(&[(10.0, 10.5), (9.0, 15.0), (15.0, 15.0), (14.0, 10.5)]);
            rect(4.5, 15.0, 19.5, 18.5);
            line(&[(5.5, 20.5), (18.5, 20.5)]);
        }
        Icon::Compare => {
            // Before / After vertical split frame.
            rect(3.5, 5.0, 20.5, 19.0);
            line(&[(12.0, 3.0), (12.0, 21.0)]);
            p.rect_filled(
                Rect::from_two_pos(at(4.5, 6.0), at(11.0, 18.0)),
                CornerRadius::ZERO,
                c.gamma_multiply(0.35),
            );
        }
        Icon::AutoFit => {
            // Inner straightened frame rectangle + four corner brackets snapping inward.
            rect(6.5, 6.5, 17.5, 17.5);
            for (a, b, d) in [
                ((3.0, 7.0), (3.0, 3.0), (7.0, 3.0)),
                ((17.0, 3.0), (21.0, 3.0), (21.0, 7.0)),
                ((21.0, 17.0), (21.0, 21.0), (17.0, 21.0)),
                ((7.0, 21.0), (3.0, 21.0), (3.0, 17.0)),
            ] {
                line(&[a, b, d]);
            }
        }
    }
}
