//! Tools ▸ Scanner ▸ Holder Focus Tuning: a guided sweep over the film holder's height
//! positions (spec `research/focus-tuning.md`). The analysis is in `imgproc::focus`; the
//! scans run on the task thread (`Task::FocusSpots`).

use std::collections::HashMap;
use std::path::PathBuf;

use eframe::egui::{self, Color32, RichText};
use imgproc::Image16;
use imgproc::focus::{self, SPOT_COUNT, SpotRect, Verdict};

use super::App;
use crate::state::Holder;
use crate::worker::Task;

/// Holder labels for the report (spec §3 step 1).
const HOLDERS: [&str; 5] = [
    "35 mm strip",
    "35 mm slide",
    "Medium format",
    "4×5 in",
    "Other",
];

/// Side of a spot thumbnail in scan pixels (spec §5.4).
const THUMB: u32 = 128;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Step {
    Setup,
    /// Waiting for the user to set position index `k` (scan order) and press Scan.
    Prompt(usize),
    Results,
}

pub(super) struct FocusTune {
    step: Step,
    holder_kind: usize,
    positions: usize,
    start_high: bool,
    dpi: u32,
    active_only: bool,
    save_scans: bool,
    /// The spots (source-normalised): placed from the frames when the tool opens, moved
    /// by dragging on the preview during Setup, fixed from Start on (spec §4 step 7).
    spots: Option<[SpotRect; SPOT_COUNT]>,
    /// The spot being dragged and the pointer's offset from its display centre.
    drag: Option<(usize, egui::Vec2)>,
    labels: [&'static str; SPOT_COUNT],
    /// Scores by position index (0 = position 1) and spot.
    scores: Vec<[Option<f64>; SPOT_COUNT]>,
    /// Thumbnail levels per spot, from its first scan, so thumbnails compare fairly.
    levels: [Option<(u16, u16)>; SPOT_COUNT],
    thumbs: HashMap<(usize, usize), egui::TextureHandle>,
    /// A scan for this scan-order step is running.
    scanning: Option<usize>,
    message: Option<String>,
    /// `<config>/focus-tuning/<stamp> <holder>`: the report is this plus `.txt`.
    session: Option<PathBuf>,
    report: Option<String>,
}

impl Default for FocusTune {
    fn default() -> Self {
        Self {
            step: Step::Setup,
            holder_kind: 0,
            positions: 5,
            start_high: false,
            dpi: 2400,
            active_only: false,
            save_scans: false,
            spots: None,
            drag: None,
            labels: ["", "", "", "", "Centre"],
            scores: Vec::new(),
            levels: [None; SPOT_COUNT],
            thumbs: HashMap::new(),
            scanning: None,
            message: None,
            session: None,
            report: None,
        }
    }
}

impl FocusTune {
    /// Position index (0 = position 1, the lowest) scanned at scan-order step `k`.
    fn position_at(&self, k: usize) -> usize {
        if self.start_high {
            self.positions - 1 - k
        } else {
            k
        }
    }

    /// Store the scores of scan-order step `k` under its position and move on to the next
    /// prompt, or to Results after the last step (spec §3 step 3). True when finished.
    fn record(&mut self, k: usize, scores: &[f64]) -> bool {
        let p = self.position_at(k);
        for (s, &v) in scores.iter().enumerate().take(SPOT_COUNT) {
            self.scores[p][s] = Some(v);
        }
        if k + 1 < self.positions {
            self.step = Step::Prompt(k + 1);
            false
        } else {
            self.step = Step::Results;
            true
        }
    }

    /// The running scan was cancelled or failed: back to its prompt, scores unchanged
    /// (spec §3 step 3).
    fn scan_failed(&mut self, why: &str) {
        if let Some(k) = self.scanning.take() {
            self.step = Step::Prompt(k);
            self.message = Some(format!(
                "The scan did not finish ({why}). Press Scan to try again."
            ));
        }
    }

    /// Spot indices in table order: top left, top right, bottom left, bottom right, centre.
    fn table_order(&self) -> [usize; SPOT_COUNT] {
        let rank = |l: &str| match l {
            "Top left" => 0,
            "Top right" => 1,
            "Bottom left" => 2,
            "Bottom right" => 3,
            _ => 4,
        };
        let mut idx = [0, 1, 2, 3, 4];
        idx.sort_by_key(|&i| rank(self.labels[i]));
        idx
    }

    fn results(&self) -> Vec<Option<focus::SpotResult>> {
        (0..SPOT_COUNT)
            .map(|s| {
                let col: Vec<Option<f64>> = self.scores.iter().map(|p| p[s]).collect();
                focus::analyse(&col)
            })
            .collect()
    }
}

/// Display labels of the spots (spec §4 step 6): by which side of the corner spots' middle
/// each corner spot falls on, after Rot/Flip.
fn labels_for(
    spots: &[SpotRect; SPOT_COUNT],
    o: crate::state::Orientation,
) -> [&'static str; SPOT_COUNT] {
    let centre = |r: &SpotRect| o.to_display((r[0] + r[2]) / 2.0, (r[1] + r[3]) / 2.0);
    let cs: Vec<(f32, f32)> = spots[..4].iter().map(centre).collect();
    let mx = cs.iter().map(|c| c.0).sum::<f32>() / 4.0;
    let my = cs.iter().map(|c| c.1).sum::<f32>() / 4.0;
    let mut out = ["", "", "", "", "Centre"];
    for (i, c) in cs.iter().enumerate() {
        out[i] = match (c.0 > mx, c.1 > my) {
            (false, false) => "Top left",
            (true, false) => "Top right",
            (false, true) => "Bottom left",
            (true, true) => "Bottom right",
        };
    }
    out
}

/// Grey thumbnail of the middle `THUMB`² pixels of a spot's green channel, stretched
/// between `lo` and `hi`.
fn thumbnail(img: &Image16, lo: u16, hi: u16) -> egui::ColorImage {
    let (w, h) = (img.width(), img.height());
    let (tw, th) = (THUMB.min(w), THUMB.min(h));
    let (x0, y0) = ((w - tw) / 2, (h - th) / 2);
    let ch = img.channels() as usize;
    let g = if ch >= 3 { 1 } else { 0 };
    let span = f32::from(hi.saturating_sub(lo).max(1));
    let mut px = Vec::with_capacity((tw * th) as usize);
    for y in y0..y0 + th {
        for x in x0..x0 + tw {
            let v = img.data()[(y as usize * w as usize + x as usize) * ch + g];
            let t = (f32::from(v.saturating_sub(lo)) / span).clamp(0.0, 1.0);
            let b = (t * 255.0).round() as u8;
            px.push(Color32::from_gray(b));
        }
    }
    egui::ColorImage {
        size: [tw as usize, th as usize],
        source_size: egui::Vec2::new(tw as f32, th as f32),
        pixels: px,
    }
}

/// 0.5 % and 99.5 % points of a spot's green channel.
fn levels_of(img: &Image16) -> (u16, u16) {
    let ch = img.channels() as usize;
    let g = if ch >= 3 { 1 } else { 0 };
    let mut v: Vec<u16> = img.data().chunks_exact(ch).map(|p| p[g]).collect();
    if v.is_empty() {
        return (0, 65535);
    }
    v.sort_unstable();
    let n = v.len();
    (v[n / 200], v[(n - 1 - n / 200).min(n - 1)])
}

/// `YYYY-MM-DD HHMMSS` in UTC.
fn timestamp() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let (days, rem) = ((secs / 86_400) as i64, secs % 86_400);
    // civil date from days since 1970-01-01 (proleptic Gregorian)
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!(
        "{y:04}-{m:02}-{d:02} {:02}{:02}{:02}",
        rem / 3600,
        rem / 60 % 60,
        rem % 60
    )
}

fn advice(r: &focus::SpotResult, n: usize) -> String {
    let p = r.best + 1;
    let mut s = match r.verdict {
        Verdict::Flat => format!("no clear difference (best {p}; any position will do)"),
        Verdict::AtLowEnd => format!("position {p} (sharpest at the lowest setting)"),
        Verdict::AtHighEnd => format!("position {p} (sharpest at the highest setting)"),
        Verdict::Clear => format!("position {p}"),
    };
    if r.verdict == Verdict::Clear && r.offset.abs() >= 0.25 {
        let other = if r.offset > 0.0 { p + 1 } else { p - 1 };
        if (1..=n).contains(&other) {
            s.push_str(&format!(", between {p} and {other}, nearer {p}"));
        }
    }
    s
}

impl App {
    pub(super) fn open_focus_tune(&mut self) {
        if self.focus_tune.is_none() {
            let mut ft = FocusTune::default();
            if let Some(src) = &self.source
                && src.from_scanner
                && let Some(det) = imgproc::frames::identify_holder(&src.full, src.dpi)
            {
                ft.holder_kind = match det.kind {
                    imgproc::frames::HolderKind::Strip35mm => 0,
                    imgproc::frames::HolderKind::Slide35mm => 1,
                    imgproc::frames::HolderKind::MediumFormat120 => 2,
                    imgproc::frames::HolderKind::Sheet4x5 => 3,
                };
            }
            self.focus_tune = Some(ft);
        }
    }

    /// The preview while the tool is open (spec §4 step 7): the frames are hidden and take
    /// no input; the spots are drawn with their labels and can be dragged during Setup.
    /// `to_screen` / `to_norm` map display-normalised points to the screen and back.
    pub(super) fn focus_canvas(
        &mut self,
        painter: &egui::Painter,
        resp: &egui::Response,
        img_rect: egui::Rect,
        to_screen: impl Fn(egui::Pos2) -> egui::Pos2,
        to_norm: impl Fn(egui::Pos2) -> egui::Pos2,
    ) {
        use egui::{CornerRadius, Pos2, Rect, Stroke, StrokeKind};
        let o = self.orientation;
        let Some(ft) = self.focus_tune.as_mut() else {
            return;
        };
        let Some(spots) = ft.spots.as_mut() else {
            return;
        };
        let editable = ft.step == Step::Setup;
        // display-normalised rectangle of a spot
        let disp = |r: &SpotRect| {
            let a = o.to_display(r[0], r[1]);
            let b = o.to_display(r[2], r[3]);
            Rect::from_two_pos(Pos2::new(a.0, a.1), Pos2::new(b.0, b.1))
        };
        let screen = |r: &SpotRect| {
            let d = disp(r);
            Rect::from_two_pos(to_screen(d.min), to_screen(d.max))
        };
        let hit = |p: Pos2, spots: &[SpotRect; SPOT_COUNT]| {
            (0..SPOT_COUNT)
                .rev()
                .find(|&i| screen(&spots[i]).expand(4.0).contains(p))
        };
        if editable {
            if let Some(p) = resp.hover_pos()
                && (ft.drag.is_some() || hit(p, spots).is_some())
            {
                resp.ctx.set_cursor_icon(if ft.drag.is_some() {
                    egui::CursorIcon::Grabbing
                } else {
                    egui::CursorIcon::Grab
                });
            }
            if resp.drag_started()
                && let Some(p) = resp.interact_pointer_pos()
                && let Some(i) = hit(p, spots)
            {
                ft.drag = Some((i, to_norm(p) - disp(&spots[i]).center()));
            }
            if let Some((i, off)) = ft.drag
                && resp.dragged()
                && let Some(p) = resp.interact_pointer_pos()
            {
                let d = disp(&spots[i]);
                let half = d.size() / 2.0;
                let c = to_norm(p) - off;
                // the spot keeps its size and stays wholly on the scan area
                let c = Pos2::new(
                    c.x.clamp(half.x, 1.0 - half.x),
                    c.y.clamp(half.y, 1.0 - half.y),
                );
                let nd = Rect::from_center_size(c, d.size());
                let a = o.to_source(nd.min.x, nd.min.y);
                let b = o.to_source(nd.max.x, nd.max.y);
                spots[i] = [a.0.min(b.0), a.1.min(b.1), a.0.max(b.0), a.1.max(b.1)];
            }
            if resp.drag_stopped() {
                ft.drag = None;
            }
        }
        let labels = labels_for(spots, o);
        let painter = painter.with_clip_rect(img_rect.expand(16.0));
        for (i, r) in spots.iter().enumerate() {
            let col = if ft.drag.is_some_and(|(d, _)| d == i) {
                Color32::from_rgb(255, 200, 90)
            } else {
                Color32::from_rgb(255, 150, 40)
            };
            let sr = screen(r);
            painter.rect_stroke(
                sr,
                CornerRadius::ZERO,
                Stroke::new(2.0, col),
                StrokeKind::Outside,
            );
            painter.text(
                sr.center_top() - egui::Vec2::new(0.0, 4.0),
                egui::Align2::CENTER_BOTTOM,
                labels[i],
                egui::FontId::proportional(12.0),
                col,
            );
        }
    }

    fn place_focus_spots(&self, active_only: bool) -> Option<[SpotRect; SPOT_COUNT]> {
        self.source.as_ref()?;
        let rects: Vec<[f32; 4]> = if active_only {
            vec![self.frames.get(self.active)?.rect]
        } else {
            self.frames.iter().map(|f| f.rect).collect()
        };
        focus::place_spots(&rects, self.source_inches(), focus::SPOT_SIDE_IN)
    }

    /// Why Start cannot run yet (spec §3 step 1), if it cannot.
    fn focus_blocked(&self) -> Option<&'static str> {
        if self.holder != Holder::Film {
            return Some(
                "Set Scanmode to Transparency: Holder; only holders have height adjusters.",
            );
        }
        if !self.source.as_ref().is_some_and(|s| s.from_scanner) {
            return Some(
                "Prescan the holder with film in it first; the spots are placed on the prescan.",
            );
        }
        if self.busy {
            return Some("Wait for the current scanner task to finish.");
        }
        None
    }

    fn focus_scan(&mut self, k: usize) {
        let Some(ft) = self.focus_tune.as_mut() else {
            return;
        };
        let Some(spots) = ft.spots else { return };
        let position = ft.position_at(k) + 1;
        ft.scanning = Some(k);
        ft.message = None;
        let task = Task::FocusSpots {
            holder: self.holder,
            dpi: ft.dpi,
            rects: spots.to_vec(),
            position,
        };
        self.start_task(task, "Focus tuning");
        if !self.busy {
            // start_task refused
            if let Some(ft) = self.focus_tune.as_mut() {
                ft.scanning = None;
            }
        }
    }

    /// The spot scans of the running step arrived (spec §3 step 3).
    pub(super) fn focus_spots_done(&mut self, imgs: Vec<Image16>, ctx: &egui::Context) {
        let Some(ft) = self.focus_tune.as_mut() else {
            return;
        };
        let Some(k) = ft.scanning.take() else { return };
        let p = ft.position_at(k);
        let mut saved_err = None;
        for (s, img) in imgs.iter().enumerate().take(SPOT_COUNT) {
            let (lo, hi) = *ft.levels[s].get_or_insert_with(|| levels_of(img));
            let tex = ctx.load_texture(
                format!("focus_{p}_{s}"),
                thumbnail(img, lo, hi),
                egui::TextureOptions::NEAREST,
            );
            ft.thumbs.insert((p, s), tex);
            if ft.save_scans
                && let Some(dir) = &ft.session
            {
                let name = ft.labels[s].to_lowercase().replace(' ', "-");
                let path = dir.join(format!("p{}-{name}.tif", p + 1));
                let r = std::fs::create_dir_all(dir)
                    .map_err(|e| e.to_string())
                    .and_then(|_| {
                        fileout::save_tiff16(&path, img, ft.dpi).map_err(|e| e.to_string())
                    });
                if let Err(e) = r {
                    saved_err = Some(format!("Could not save {}: {e}", path.display()));
                }
            }
        }
        let scores: Vec<f64> = imgs.iter().map(focus::sharpness).collect();
        let finished = ft.record(k, &scores);
        ft.message = saved_err;
        if finished {
            self.focus_write_report();
        }
    }

    /// A focus tuning scan was cancelled or failed: back to its prompt (spec §3 step 3).
    pub(super) fn focus_scan_failed(&mut self, why: &str) {
        if let Some(ft) = self.focus_tune.as_mut() {
            ft.scan_failed(why);
        }
    }

    fn focus_report_text(ft: &FocusTune) -> String {
        let mut t = String::new();
        let n = ft.positions;
        t.push_str("ScannerCraft holder focus tuning\n");
        t.push_str(&format!(
            "Holder: {}\nResolution: {} ppi\nPositions: {n} (1 = lowest)\n",
            HOLDERS[ft.holder_kind], ft.dpi
        ));
        if let Some(s) = &ft.session
            && let Some(name) = s.file_name()
        {
            t.push_str(&format!("Run: {} (UTC)\n", name.to_string_lossy()));
        }
        t.push_str("\nSharpness relative to each spot's best (%)\n");
        t.push_str(&format!("{:<14}", "Spot"));
        for p in 1..=n {
            t.push_str(&format!("{p:>7}"));
        }
        t.push('\n');
        let res = ft.results();
        for s in ft.table_order() {
            t.push_str(&format!("{:<14}", ft.labels[s]));
            for p in 0..n {
                match res[s].as_ref().and_then(|r| r.relative[p]) {
                    Some(v) => t.push_str(&format!("{:>7.1}", v * 100.0)),
                    None => t.push_str(&format!("{:>7}", "-")),
                }
            }
            t.push('\n');
        }
        t.push_str("\nRecommendation per corner\n");
        for s in ft.table_order() {
            if let Some(r) = &res[s] {
                let what = if s == 4 { " (information only)" } else { "" };
                t.push_str(&format!("  {}{what}: {}\n", ft.labels[s], advice(r, n)));
            }
        }
        let corners: Vec<focus::SpotResult> = res[..4].iter().flatten().cloned().collect();
        if corners.len() == 4
            && let Some((p, m)) = focus::common_best(&corners)
        {
            t.push_str(&format!(
                "\nAll four corners at one setting: position {} (corners average {:.1} % of their best)\n",
                p + 1,
                m * 100.0
            ));
        }
        t
    }

    fn focus_write_report(&mut self) {
        let Some(ft) = self.focus_tune.as_mut() else {
            return;
        };
        let text = Self::focus_report_text(ft);
        if let Some(dir) = &ft.session {
            let path = dir.with_extension("txt");
            let r = path
                .parent()
                .map_or(Ok(()), std::fs::create_dir_all)
                .and_then(|_| std::fs::write(&path, &text));
            if let Err(e) = r {
                ft.message = Some(format!("Could not write {}: {e}", path.display()));
            }
        }
        ft.report = Some(text);
    }

    pub(super) fn focus_tune_window(&mut self, ctx: &egui::Context) {
        if self.focus_tune.is_none() {
            return;
        }
        // place the spots from all frames as soon as there is a prescan to place them on
        if self.focus_tune.as_ref().is_some_and(|f| f.spots.is_none()) {
            let spots = self.place_focus_spots(false);
            if let Some(ft) = self.focus_tune.as_mut() {
                ft.spots = spots;
            }
        }
        let mut open = true;
        let blocked = self.focus_blocked();
        let busy = self.busy;
        let mut action: Option<Act> = None;
        let ft = self.focus_tune.as_mut().expect("checked");
        egui::Window::new("Holder Focus Tuning")
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .default_width(460.0)
            .show(ctx, |ui| match ft.step {
                Step::Setup => setup_ui(ui, ft, blocked, &mut action),
                Step::Prompt(k) => prompt_ui(ui, ft, k, busy, &mut action),
                Step::Results => results_ui(ui, ft, &mut action),
            });
        if !open {
            if self
                .focus_tune
                .as_ref()
                .is_some_and(|f| f.scanning.is_some())
            {
                self.workers
                    .cancel
                    .store(true, std::sync::atomic::Ordering::SeqCst);
            }
            self.focus_tune = None;
            return;
        }
        match action {
            Some(Act::Place(active_only)) => {
                let spots = self.place_focus_spots(active_only);
                if let Some(ft) = self.focus_tune.as_mut() {
                    ft.active_only = active_only;
                    match spots {
                        Some(s) => {
                            ft.spots = Some(s);
                            ft.message = None;
                        }
                        None => ft.message = Some("No frames to place the spots on.".into()),
                    }
                }
            }
            Some(Act::Start) => {
                let spots = self.focus_tune.as_ref().and_then(|f| f.spots);
                match spots {
                    Some(spots) => {
                        let labels = labels_for(&spots, self.orientation);
                        let ft = self.focus_tune.as_mut().expect("open");
                        ft.drag = None;
                        ft.labels = labels;
                        ft.scores = vec![[None; SPOT_COUNT]; ft.positions];
                        ft.levels = [None; SPOT_COUNT];
                        ft.thumbs.clear();
                        ft.report = None;
                        ft.message = None;
                        ft.session = Some(
                            crate::persist::config_dir()
                                .join("focus-tuning")
                                .join(format!("{} {}", timestamp(), HOLDERS[ft.holder_kind])),
                        );
                        ft.step = Step::Prompt(0);
                    }
                    None => {
                        if let Some(ft) = self.focus_tune.as_mut() {
                            ft.message = Some("No frames to place the spots on.".into());
                        }
                    }
                }
            }
            Some(Act::Scan(k)) => self.focus_scan(k),
            Some(Act::Cancel) => self
                .workers
                .cancel
                .store(true, std::sync::atomic::Ordering::SeqCst),
            Some(Act::Back(k)) => {
                if let Some(ft) = self.focus_tune.as_mut() {
                    ft.step = Step::Prompt(k);
                    ft.message = None;
                }
            }
            Some(Act::Reset) => {
                if let Some(ft) = self.focus_tune.as_mut() {
                    let keep = FocusTune {
                        holder_kind: ft.holder_kind,
                        positions: ft.positions,
                        start_high: ft.start_high,
                        dpi: ft.dpi,
                        active_only: ft.active_only,
                        save_scans: ft.save_scans,
                        // the spots stay where the user put them
                        spots: ft.spots,
                        ..FocusTune::default()
                    };
                    *ft = keep;
                }
            }
            Some(Act::Reveal) => {
                if let Some(p) = self
                    .focus_tune
                    .as_ref()
                    .and_then(|f| f.session.as_ref())
                    .map(|s| s.with_extension("txt"))
                {
                    super::panels::reveal(&p);
                }
            }
            None => {}
        }
    }
}

enum Act {
    /// Place the spots afresh from all frames (false) or the active frame (true).
    Place(bool),
    Start,
    Scan(usize),
    Cancel,
    Back(usize),
    Reset,
    Reveal,
}

fn setup_ui(ui: &mut egui::Ui, ft: &mut FocusTune, blocked: Option<&str>, act: &mut Option<Act>) {
    ui.label(
        "Finds the holder height that gives the sharpest scan. Small spots near each \
         corner of the film (and one in the middle) are scanned at every height position; \
         the orange squares on the preview show where; drag them to move them. Load film \
         near all four corners of the holder so each corner adjuster gets its own reading. \
         The frames are hidden while this window is open.",
    );
    ui.add_space(6.0);
    egui::Grid::new("focus_setup")
        .num_columns(2)
        .spacing([10.0, 6.0])
        .show(ui, |ui| {
            ui.label("Holder");
            egui::ComboBox::from_id_salt("focus_holder")
                .selected_text(HOLDERS[ft.holder_kind])
                .show_ui(ui, |ui| {
                    for (i, h) in HOLDERS.iter().enumerate() {
                        ui.selectable_value(&mut ft.holder_kind, i, *h);
                    }
                });
            ui.end_row();
            ui.label("Positions");
            egui::ComboBox::from_id_salt("focus_positions")
                .selected_text(ft.positions.to_string())
                .show_ui(ui, |ui| {
                    for n in 2..=9 {
                        ui.selectable_value(&mut ft.positions, n, n.to_string());
                    }
                });
            ui.end_row();
            ui.label("Start at");
            ui.horizontal(|ui| {
                ui.radio_value(&mut ft.start_high, false, "Lowest");
                ui.radio_value(&mut ft.start_high, true, "Highest");
            });
            ui.end_row();
            ui.label("Resolution");
            ui.horizontal(|ui| {
                ui.radio_value(&mut ft.dpi, 2400, "2400 ppi");
                ui.radio_value(&mut ft.dpi, 3200, "3200 ppi");
            });
            ui.end_row();
            ui.label("Place spots");
            ui.horizontal(|ui| {
                if ui.button("From All Frames").clicked() {
                    *act = Some(Act::Place(false));
                }
                if ui.button("From Active Frame").clicked() {
                    *act = Some(Act::Place(true));
                }
            });
            ui.end_row();
            ui.label("Save spot scans");
            ui.checkbox(&mut ft.save_scans, "");
            ui.end_row();
        });
    if let Some(b) = blocked {
        ui.add_space(4.0);
        ui.colored_label(Color32::from_rgb(240, 180, 80), b);
    }
    if let Some(m) = &ft.message {
        ui.colored_label(Color32::from_rgb(240, 120, 100), m);
    }
    ui.add_space(6.0);
    ui.horizontal(|ui| {
        if ui
            .add_enabled(blocked.is_none(), egui::Button::new("Start"))
            .clicked()
        {
            *act = Some(Act::Start);
        }
    });
}

fn prompt_ui(ui: &mut egui::Ui, ft: &mut FocusTune, k: usize, busy: bool, act: &mut Option<Act>) {
    let n = ft.positions;
    let p = ft.position_at(k) + 1;
    ui.label(RichText::new(format!("Step {} of {n}: position {p}", k + 1)).strong());
    ui.add_space(4.0);
    let how = if k == 0 {
        format!(
            "Take the holder out and set all four corner adjusters to position {p} (the {}). \
             Put the holder back exactly where it was, then press Scan.",
            if ft.start_high { "highest" } else { "lowest" }
        )
    } else {
        format!(
            "Take the holder out and {} all four corner adjusters by one notch, to position \
             {p}. Put the holder back exactly where it was, then press Scan.",
            if ft.start_high { "lower" } else { "raise" }
        )
    };
    ui.label(how);
    if let Some(m) = &ft.message {
        ui.colored_label(Color32::from_rgb(240, 120, 100), m);
    }
    ui.add_space(6.0);
    ui.horizontal(|ui| {
        if ft.scanning.is_some() {
            ui.spinner();
            ui.label("Scanning…");
            if ui.button("Cancel").clicked() {
                *act = Some(Act::Cancel);
            }
        } else {
            if ui.add_enabled(!busy, egui::Button::new("Scan")).clicked() {
                *act = Some(Act::Scan(k));
            }
            if k > 0 && ui.button("Rescan Previous").clicked() {
                *act = Some(Act::Back(k - 1));
            }
            if ui.button("Start Over").clicked() {
                *act = Some(Act::Reset);
            }
        }
    });
}

fn results_ui(ui: &mut egui::Ui, ft: &mut FocusTune, act: &mut Option<Act>) {
    let n = ft.positions;
    let res = ft.results();
    ui.label(RichText::new("Sharpness by position (% of each spot's best)").strong());
    ui.add_space(4.0);
    egui::ScrollArea::horizontal().show(ui, |ui| {
        egui::Grid::new("focus_results")
            .spacing([6.0, 4.0])
            .show(ui, |ui| {
                ui.label("");
                for p in 1..=n {
                    ui.label(RichText::new(p.to_string()).strong());
                }
                ui.end_row();
                for s in ft.table_order() {
                    ui.label(ft.labels[s]);
                    for p in 0..n {
                        ui.vertical(|ui| {
                            let best = res[s].as_ref().is_some_and(|r| r.best == p);
                            let txt = match res[s].as_ref().and_then(|r| r.relative[p]) {
                                Some(v) => format!("{:.1}", v * 100.0),
                                None => "–".into(),
                            };
                            let rt = RichText::new(txt).monospace();
                            ui.label(if best {
                                rt.strong().color(Color32::from_rgb(120, 200, 255))
                            } else {
                                rt
                            });
                            if let Some(t) = ft.thumbs.get(&(p, s)) {
                                let img =
                                    egui::Image::new(t).fit_to_exact_size(egui::vec2(64.0, 64.0));
                                let r = ui.add(img);
                                r.on_hover_ui(|ui| {
                                    ui.add(
                                        egui::Image::new(t)
                                            .fit_to_exact_size(egui::vec2(256.0, 256.0)),
                                    );
                                });
                            }
                        });
                    }
                    ui.end_row();
                }
            });
    });
    ui.add_space(6.0);
    ui.label(RichText::new("Recommendation").strong());
    for s in ft.table_order() {
        if let Some(r) = &res[s] {
            let what = if s == 4 { " (information only)" } else { "" };
            ui.label(format!("{}{what}: {}", ft.labels[s], advice(r, n)));
        }
    }
    let corners: Vec<focus::SpotResult> = res[..4].iter().flatten().cloned().collect();
    if corners.len() == 4
        && let Some((p, m)) = focus::common_best(&corners)
    {
        ui.add_space(4.0);
        ui.label(
            RichText::new(format!(
                "All four corners at one setting: position {} (corners average {:.1} %)",
                p + 1,
                m * 100.0
            ))
            .strong(),
        );
    }
    if let Some(m) = &ft.message {
        ui.colored_label(Color32::from_rgb(240, 120, 100), m);
    }
    ui.add_space(6.0);
    ui.horizontal(|ui| {
        if let Some(r) = &ft.report
            && ui.button("Copy Report").clicked()
        {
            ui.ctx().copy_text(r.clone());
        }
        if ui.button("Open Folder").clicked() {
            *act = Some(Act::Reveal);
        }
        if ui.button("Rescan Last").clicked() {
            *act = Some(Act::Back(n - 1));
        }
        if ui.button("Start Over").clicked() {
            *act = Some(Act::Reset);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn positions_run_in_the_chosen_direction() {
        let mut ft = FocusTune::default();
        assert_eq!(ft.position_at(0), 0);
        ft.start_high = true;
        assert_eq!(ft.position_at(0), 4);
        assert_eq!(ft.position_at(4), 0);
    }

    /// A started run: spots fixed, labels set, empty scores (as Start leaves it).
    fn started(positions: usize, start_high: bool) -> FocusTune {
        let spots = [
            [0.1, 0.1, 0.2, 0.2],
            [0.8, 0.1, 0.9, 0.2],
            [0.1, 0.8, 0.2, 0.9],
            [0.8, 0.8, 0.9, 0.9],
            [0.45, 0.45, 0.55, 0.55],
        ];
        FocusTune {
            positions,
            start_high,
            labels: labels_for(&spots, crate::state::Orientation::default()),
            spots: Some(spots),
            scores: vec![[None; SPOT_COUNT]; positions],
            step: Step::Prompt(0),
            ..FocusTune::default()
        }
    }

    /// Scores for position index `p` (0 = lowest): each corner peaks at its own position,
    /// the centre at position 3.
    fn scores_at(p: usize) -> Vec<f64> {
        let peak = |best: usize| 100.0 - 10.0 * (p as f64 - best as f64).powi(2);
        vec![peak(1), peak(2), peak(2), peak(3), peak(2)]
    }

    #[test]
    fn a_full_run_walks_the_prompts_and_reports_each_corner() {
        // highest first: scan order 5, 4, 3, 2, 1
        let mut ft = started(5, true);
        for k in 0..5 {
            assert_eq!(ft.step, Step::Prompt(k));
            ft.scanning = Some(k);
            if k == 2 {
                // a cancelled scan returns to the same prompt and stores nothing
                ft.scan_failed("cancelled");
                assert_eq!(ft.step, Step::Prompt(2));
                assert!(ft.scores[2].iter().all(Option::is_none));
                assert!(ft.message.as_deref().unwrap().contains("cancelled"));
                ft.scanning = Some(k);
            }
            ft.scanning.take();
            let finished = ft.record(k, &scores_at(ft.position_at(k)));
            assert_eq!(finished, k == 4);
        }
        assert_eq!(ft.step, Step::Results);
        // the scores sit under their positions, not the scan order
        assert_eq!(ft.scores[0][0], Some(90.0));
        assert_eq!(ft.scores[4][3], Some(90.0));

        let res = ft.results();
        let best: Vec<usize> = res.iter().map(|r| r.as_ref().unwrap().best).collect();
        assert_eq!(best, vec![1, 2, 2, 3, 2]);

        let report = App::focus_report_text(&ft);
        assert!(report.contains("Top left: position 2"), "{report}");
        assert!(report.contains("Top right: position 3"), "{report}");
        assert!(report.contains("Bottom left: position 3"), "{report}");
        assert!(report.contains("Bottom right: position 4"), "{report}");
        assert!(
            report.contains("Centre (information only): position 3"),
            "{report}"
        );
        assert!(
            report.contains("All four corners at one setting: position 3"),
            "{report}"
        );
        // the table rows follow the display order
        let tl = report.find("\nTop left ").unwrap();
        let br = report.find("\nBottom right ").unwrap();
        assert!(tl < br);
    }

    #[test]
    fn rescanning_a_position_replaces_its_scores() {
        let mut ft = started(3, false);
        for k in 0..3 {
            ft.record(k, &[1.0; SPOT_COUNT]);
        }
        assert_eq!(ft.step, Step::Results);
        // Rescan Last goes back to the last prompt; its new scores replace the old ones
        ft.step = Step::Prompt(2);
        assert!(ft.record(2, &[5.0; SPOT_COUNT]));
        assert_eq!(ft.scores[2][0], Some(5.0));
        assert_eq!(ft.scores[1][0], Some(1.0));
    }

    #[test]
    fn labels_follow_rotation() {
        let spots = [
            [0.1, 0.1, 0.2, 0.2],
            [0.8, 0.1, 0.9, 0.2],
            [0.1, 0.8, 0.2, 0.9],
            [0.8, 0.8, 0.9, 0.9],
            [0.45, 0.45, 0.55, 0.55],
        ];
        let o = crate::state::Orientation::default();
        assert_eq!(
            labels_for(&spots, o)[..4],
            ["Top left", "Top right", "Bottom left", "Bottom right"]
        );
        let turned = crate::state::Orientation {
            turns: 1,
            ..Default::default()
        };
        let l = labels_for(&spots, turned);
        // a quarter turn moves every corner to a different label
        assert_ne!(l[0], "Top left");
        let mut sorted = l[..4].to_vec();
        sorted.sort();
        assert_eq!(
            sorted,
            ["Bottom left", "Bottom right", "Top left", "Top right"]
        );
    }

    #[test]
    fn timestamp_has_the_expected_shape() {
        let t = timestamp();
        assert_eq!(t.len(), 17, "{t}");
        assert_eq!(&t[4..5], "-");
        assert_eq!(&t[10..11], " ");
    }
}
