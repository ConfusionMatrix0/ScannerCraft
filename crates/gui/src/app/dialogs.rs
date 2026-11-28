//! Modal dialog windows: IT8 Calibration, IPTC/XMP Metadata, and Negative / Slide
//! film profile editors.

use std::sync::Arc;

use eframe::egui::{self, Color32, CornerRadius, Pos2, Sense, Stroke, StrokeKind, Vec2};

use super::{App, panels, typed_f32};
use crate::build;

impl App {
    /// IT8.7 scanner calibration & ICC profile verification window (`it8-calibration.md`).
    pub(super) fn it8_window(&mut self, ctx: &egui::Context) {
        if !self.show_it8 {
            return;
        }
        let mut open = true;
        egui::Window::new("IT8 Scanner Calibration")
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .default_width(420.0)
            .show(ctx, |ui| {
                ui.weak(
                    "Align the active frame with your scanned IT8.7 target (grid overlay is shown on the preview).",
                );
                ui.add_space(6.0);
                egui::Grid::new("it8_grid")
                    .num_columns(2)
                    .spacing([8.0, 6.0])
                    .show(ui, |ui| {
                        ui.label("Reference file");
                        ui.horizontal(|ui| {
                            let label = self
                                .it8_ref_path
                                .as_ref()
                                .and_then(|p| p.file_name())
                                .map(|n| n.to_string_lossy().to_string())
                                .unwrap_or_else(|| "(none selected)".into());
                            ui.label(label);
                            if ui.button("Browse…").clicked()
                                && let Some(p) = rfd::FileDialog::new()
                                    .add_filter("CGATS / IT8 Reference", &["txt", "it8", "q60"])
                                    .set_title("Select IT8.7 reference file")
                                    .pick_file()
                            {
                                match std::fs::read_to_string(&p)
                                    .map_err(|e| e.to_string())
                                    .and_then(|t| {
                                        colormgmt::it8::parse_cgats(&t).map_err(|e| e.to_string())
                                    }) {
                                    Ok(data) => {
                                        self.it8_report = Some(format!(
                                            "Loaded {} ({} patches).",
                                            if data.descriptor.is_empty() {
                                                "reference"
                                            } else {
                                                &data.descriptor
                                            },
                                            data.patches.len()
                                        ));
                                        self.it8_ref_path = Some(p);
                                        self.it8_ref_data = Some(data);
                                    }
                                    Err(e) => {
                                        self.it8_report = Some(format!("Reference error: {e}"));
                                    }
                                }
                            }
                        });
                        ui.end_row();

                        ui.label("Profile name");
                        ui.add(
                            egui::TextEdit::singleline(&mut self.it8_desc).desired_width(250.0),
                        );
                        ui.end_row();

                        ui.label("Output ICC");
                        ui.horizontal(|ui| {
                            let mut p = self.it8_out_path.display().to_string();
                            if ui
                                .add(egui::TextEdit::singleline(&mut p).desired_width(200.0))
                                .changed()
                            {
                                self.it8_out_path = p.into();
                            }
                            if ui.button("…").clicked()
                                && let Some(sel) = rfd::FileDialog::new()
                                    .add_filter("ICC Profile", &["icc", "icm"])
                                    .set_file_name("GT-X980_IT8.icc")
                                    .save_file()
                            {
                                self.it8_out_path = sel;
                            }
                        });
                        ui.end_row();
                    });

                ui.add_space(8.0);
                let ready = self.source.is_some() && self.it8_ref_data.is_some();
                ui.horizontal(|ui| {
                    if ui
                        .add_enabled(ready, egui::Button::new("Calibrate & Save ICC"))
                        .clicked()
                        && let (Some(src), Some(ref_data)) = (&self.source, &self.it8_ref_data)
                    {
                        let grid = self.frames[self.active].rect;
                        let opts = colormgmt::it8::CalibrateOptions {
                            gamma_in: 1.0,
                            gamma_target: 2.2,
                            description: self.it8_desc.clone(),
                            ..Default::default()
                        };
                        match colormgmt::it8::calibrate_image(&src.full, grid, ref_data, &opts) {
                            Ok(res) => {
                                if let Some(parent) = self.it8_out_path.parent() {
                                    let _ = std::fs::create_dir_all(parent);
                                }
                                match std::fs::write(&self.it8_out_path, &res.icc_bytes) {
                                    Ok(()) => {
                                        let msg = format!(
                                            "Saved {}\nMeasured {} patches (homogeneity {:.4}, {} flagged > 0.09)\nMean ΔE00: {:.2}   Max ΔE00: {:.2} (patch {})",
                                            self.it8_out_path.display(),
                                            res.measured.len(),
                                            res.mean_homogeneity,
                                            res.inhomogeneous_count,
                                            res.mean_de00,
                                            res.max_de00,
                                            res.worst_patch
                                        );
                                        self.status = format!(
                                            "IT8 calibrated: mean ΔE00 {:.2}, max {:.2}",
                                            res.mean_de00, res.max_de00
                                        );
                                        self.it8_report = Some(msg);
                                    }
                                    Err(e) => {
                                        self.it8_report = Some(format!("Write ICC failed: {e}"));
                                    }
                                }
                            }
                            Err(e) => {
                                self.it8_report = Some(format!("Calibration failed: {e}"));
                            }
                        }
                    }

                    if ui
                        .add_enabled(ready, egui::Button::new("Verify ICC…"))
                        .clicked()
                        && let (Some(src), Some(ref_data)) = (&self.source, &self.it8_ref_data)
                        && let Some(icc_path) = rfd::FileDialog::new()
                            .add_filter("ICC Profile", &["icc", "icm"])
                            .set_title("Select ICC profile to verify")
                            .pick_file()
                    {
                        let grid = self.frames[self.active].rect;
                        match colormgmt::it8::measure_it8_grid(&src.full, grid, ref_data)
                            .map_err(|e| e.to_string())
                            .and_then(|m| {
                                let bytes =
                                    std::fs::read(&icc_path).map_err(|e| e.to_string())?;
                                colormgmt::it8::verify_profile(&bytes, &m)
                                    .map_err(|e| e.to_string())
                            }) {
                            Ok((mean_de, max_de, worst, _)) => {
                                self.it8_report = Some(format!(
                                    "Verified {}\nMean ΔE00: {:.2}   Max ΔE00: {:.2} (patch {})",
                                    icc_path.display(),
                                    mean_de,
                                    max_de,
                                    worst
                                ));
                            }
                            Err(e) => {
                                self.it8_report = Some(format!("Verification failed: {e}"));
                            }
                        }
                    }
                });

                if let Some(rep) = &self.it8_report {
                    ui.add_space(6.0);
                    ui.separator();
                    ui.monospace(rep);
                }
            });
        self.show_it8 = open;
    }

    /// IPTC / EXIF / XMP Metadata Editor window (`Edit ▸ Metadata…`).
    pub(super) fn metadata_window(&mut self, ctx: &egui::Context) {
        if !self.show_metadata {
            return;
        }
        let mut open = true;
        egui::Window::new("Metadata (IPTC / EXIF / XMP)")
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .default_width(430.0)
            .show(ctx, |ui| {
                ui.weak("Embedded into TIFF (tags + XMP), JPEG (APP1 XMP), and PNG (iTXt XMP).");
                ui.add_space(6.0);
                egui::Grid::new("meta_grid")
                    .num_columns(2)
                    .spacing([8.0, 5.0])
                    .show(ui, |ui| {
                        let m = &mut self.output.metadata;
                        ui.label("Title");
                        ui.add(egui::TextEdit::singleline(&mut m.title).desired_width(290.0));
                        ui.end_row();
                        ui.label("Caption");
                        ui.add(
                            egui::TextEdit::multiline(&mut m.caption)
                                .desired_rows(2)
                                .desired_width(290.0),
                        );
                        ui.end_row();
                        ui.label("Creator / Byline");
                        ui.add(egui::TextEdit::singleline(&mut m.creator).desired_width(290.0));
                        ui.end_row();
                        ui.label("Copyright");
                        ui.add(egui::TextEdit::singleline(&mut m.copyright).desired_width(290.0));
                        ui.end_row();
                        ui.label("Keywords");
                        ui.add(
                            egui::TextEdit::singleline(&mut m.keywords)
                                .desired_width(290.0)
                                .hint_text("comma-separated"),
                        );
                        ui.end_row();
                        ui.label("Film stock");
                        ui.add(
                            egui::TextEdit::singleline(&mut m.film_stock)
                                .desired_width(290.0)
                                .hint_text("auto-filled from Negative profile if blank"),
                        );
                        ui.end_row();
                        ui.label("Scanner model");
                        ui.add(
                            egui::TextEdit::singleline(&mut m.scanner_model).desired_width(290.0),
                        );
                        ui.end_row();
                    });

                ui.add_space(8.0);
                ui.separator();
                ui.horizontal(|ui| {
                    ui.label("Preset:");
                    ui.add(
                        egui::TextEdit::singleline(&mut self.meta_preset_name)
                            .desired_width(140.0)
                            .hint_text("Preset name"),
                    );
                    if ui
                        .add_enabled(
                            !self.meta_preset_name.trim().is_empty(),
                            egui::Button::new("Save"),
                        )
                        .clicked()
                    {
                        let name = self.meta_preset_name.trim().to_string();
                        match crate::persist::save_meta_preset(&name, &self.output.metadata) {
                            Ok(()) => {
                                self.meta_presets = crate::persist::list_meta_presets();
                                self.status = format!("Saved metadata preset '{name}'.");
                            }
                            Err(e) => self.status = format!("Metadata preset error: {e}"),
                        }
                    }
                    if !self.meta_presets.is_empty() {
                        let list = self.meta_presets.clone();
                        egui::ComboBox::from_id_salt("meta_preset_load")
                            .selected_text("Load…")
                            .width(96.0)
                            .show_ui(ui, |ui| {
                                for name in list {
                                    ui.horizontal(|ui| {
                                        if ui.button(&name).clicked() {
                                            match crate::persist::load_meta_preset(&name) {
                                                Ok(m) => {
                                                    self.output.metadata = m;
                                                    self.status =
                                                        format!("Loaded metadata preset '{name}'.");
                                                }
                                                Err(e) => {
                                                    self.status =
                                                        format!("Metadata preset error: {e}")
                                                }
                                            }
                                            ui.close();
                                        }
                                        if ui
                                            .add(panels::small_btn(self.touchscreen_mode, "×"))
                                            .clicked()
                                        {
                                            match crate::persist::delete_meta_preset(&name) {
                                                Ok(()) => {
                                                    self.meta_presets =
                                                        crate::persist::list_meta_presets();
                                                    self.status = format!(
                                                        "Deleted metadata preset '{name}'."
                                                    );
                                                }
                                                Err(e) => {
                                                    self.status =
                                                        format!("Delete metadata preset error: {e}")
                                                }
                                            }
                                        }
                                    });
                                }
                            });
                    }
                });
            });
        self.show_metadata = open;
    }

    fn load_profile_into_editor(&mut self, p: &imgproc::negative::Profile) {
        self.neg_ed_selected_key = Some(p.key());
        self.neg_ed_base_curves = p.curves.clone();
        self.neg_ed_curve_idx = p.curves.len() / 2;
        self.neg_ed_vendor = p.vendor.clone();
        self.neg_ed_brand = p.brand.clone();
        self.neg_ed_iso = p.film_type.clone();
        self.neg_ed_mono = p.is_monochrome;
        self.neg_ed_gamma = [1.0; 3];
        self.neg_ed_contrast = [0.0; 3];
        self.neg_ed_offset = [0.0; 3];
    }

    pub(super) fn open_neg_profile_editor(&mut self) {
        let s = self.settings().clone();
        let cur = build::negative_profile(&self.film_db, &s);
        self.load_profile_into_editor(&cur);
        self.show_neg_editor = true;
    }

    /// Negative Profile Editor window (`profiles.filmdb` in the config folder).
    /// Loads & inspects any profile in `FilmProfileDb`, modulates curves, saves custom
    /// profiles, and deletes user-added profiles (protecting shipped base profiles).
    pub(super) fn neg_profile_editor_window(&mut self, ctx: &egui::Context) {
        if !self.show_neg_editor {
            return;
        }
        let mut open = true;
        let sample_base = |pts: &[(f64, f64)], x: f64| -> f64 {
            if pts.len() < 2 {
                return x;
            }
            if x <= pts[0].0 {
                return pts[0].1;
            }
            if x >= pts[pts.len() - 1].0 {
                return pts[pts.len() - 1].1;
            }
            let idx = pts.partition_point(|p| p.0 < x);
            let (x0, y0) = pts[idx.saturating_sub(1)];
            let (x1, y1) = pts[idx.min(pts.len() - 1)];
            let t = ((x - x0) / (x1 - x0).max(1e-9)).clamp(0.0, 1.0);
            (y0 + t * (y1 - y0)).clamp(0.0, 1.0)
        };
        let eval_mod =
            |c: usize, base_y: f64, gamma: [f32; 3], contrast: [f32; 3], offset: [f32; 3]| -> f64 {
                let g = f64::from(gamma[c]).clamp(0.3, 3.0);
                let k = f64::from(contrast[c]).clamp(-1.0, 1.0);
                let o = f64::from(offset[c]).clamp(-0.5, 0.5);
                let mut y = base_y.clamp(0.0, 1.0).powf(1.0 / g);
                y += (y - 0.5) * y * (1.0 - y) * 2.0 * k;
                (y + o).clamp(0.0, 1.0)
            };

        let base_db = build::load_base_film_db();
        let user_path = build::user_film_db_path();
        let read_path = build::user_film_db_read_path();
        let user_db = if read_path.exists() {
            imgproc::negative::db::FilmProfileDb::load_file(&read_path)
                .unwrap_or_else(|_| imgproc::negative::db::FilmProfileDb::new())
        } else {
            imgproc::negative::db::FilmProfileDb::new()
        };
        let mut all_profiles: Vec<imgproc::negative::Profile> = self
            .film_db
            .profiles_for_source(build::SCANNER_SOURCE)
            .into_iter()
            .cloned()
            .collect();
        all_profiles.sort_by(|a, b| {
            a.vendor
                .cmp(&b.vendor)
                .then(a.brand.cmp(&b.brand))
                .then(a.film_type.cmp(&b.film_type))
        });

        let selected_is_user_only = self
            .neg_ed_selected_key
            .as_ref()
            .is_some_and(|k| user_db.contains_key(k) && !base_db.contains_key(k));
        let selected_is_user_override = self
            .neg_ed_selected_key
            .as_ref()
            .is_some_and(|k| user_db.contains_key(k) && base_db.contains_key(k));

        egui::Window::new("Negative Profile Editor")
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .default_width(460.0)
            .show(ctx, |ui| {
                let mut picked_profile: Option<imgproc::negative::Profile> = None;
                let mut do_delete = false;
                ui.horizontal(|ui| {
                    ui.label("Inspect / Load");
                    let cur_label = self
                        .neg_ed_selected_key
                        .as_ref()
                        .map(|k| format!("{} / {} / {}", k.1, k.2, k.3))
                        .unwrap_or_else(|| "(new)".into());
                    egui::ComboBox::from_id_salt("neg_ed_pick")
                        .selected_text(cur_label)
                        .width(240.0)
                        .show_ui(ui, |ui| {
                            for prof in &all_profiles {
                                let k = prof.key();
                                let tag = if user_db.contains_key(&k) {
                                    "[User]"
                                } else {
                                    "[Base]"
                                };
                                let label = format!(
                                    "{tag} {} / {} / {}",
                                    prof.vendor, prof.brand, prof.film_type
                                );
                                let sel = self.neg_ed_selected_key.as_ref() == Some(&k);
                                if ui.selectable_label(sel, label).clicked() {
                                    picked_profile = Some(prof.clone());
                                }
                            }
                        });
                    if ui
                        .add(panels::small_btn(self.touchscreen_mode, "Linear"))
                        .on_hover_text("Reset base curve to flat linear identity")
                        .clicked()
                    {
                        self.neg_ed_base_curves = imgproc::negative::Profile::linear().curves;
                        self.neg_ed_curve_idx = 0;
                        self.neg_ed_gamma = [1.0; 3];
                        self.neg_ed_contrast = [0.0; 3];
                        self.neg_ed_offset = [0.0; 3];
                    }
                });
                if let Some(p) = picked_profile {
                    self.load_profile_into_editor(&p);
                }

                ui.horizontal(|ui| {
                    let badge = if selected_is_user_only {
                        (
                            "User-added profile (deletable)",
                            Color32::from_rgb(100, 210, 140),
                        )
                    } else if selected_is_user_override {
                        (
                            "User override of base profile (revertible)",
                            Color32::from_rgb(235, 195, 85),
                        )
                    } else {
                        (
                            "Base profile (protected; edit name/curves to save as custom)",
                            Color32::from_gray(165),
                        )
                    };
                    ui.colored_label(badge.1, badge.0);
                    if (selected_is_user_only || selected_is_user_override)
                        && ui
                            .add(panels::small_btn(
                                self.touchscreen_mode,
                                if selected_is_user_only {
                                    "Delete Profile"
                                } else {
                                    "Revert Override"
                                },
                            ))
                            .clicked()
                    {
                        do_delete = true;
                    }
                });

                if do_delete && let Some(key) = self.neg_ed_selected_key.clone() {
                    let mut udb = user_db.clone();
                    udb.remove(&key);
                    match udb.save_file(&user_path) {
                        Ok(()) => {
                            self.film_db = Arc::new(build::load_film_db());
                            let fallback = build::negative_profile(&self.film_db, self.settings());
                            self.load_profile_into_editor(&fallback);
                            self.refresh_negative_levels();
                            self.dirty = true;
                            self.status = format!(
                                "Removed user profile '{} / {} / {}'.",
                                key.1, key.2, key.3
                            );
                        }
                        Err(e) => self.status = format!("Delete failed: {e}"),
                    }
                }

                ui.separator();
                egui::Grid::new("neg_ed_meta")
                    .num_columns(2)
                    .spacing([8.0, 4.0])
                    .show(ui, |ui| {
                        ui.label("Vendor");
                        ui.add(
                            egui::TextEdit::singleline(&mut self.neg_ed_vendor)
                                .desired_width(250.0),
                        );
                        ui.end_row();
                        ui.label("Film Type");
                        ui.add(
                            egui::TextEdit::singleline(&mut self.neg_ed_brand).desired_width(250.0),
                        );
                        ui.end_row();
                        ui.label("ISO / ASA");
                        ui.add(
                            egui::TextEdit::singleline(&mut self.neg_ed_iso).desired_width(130.0),
                        );
                        ui.end_row();
                        ui.label("Monochrome");
                        ui.checkbox(
                            &mut self.neg_ed_mono,
                            "B&W film (skip color cast neutralisation)",
                        );
                        ui.end_row();
                    });

                let n_curves = self.neg_ed_base_curves.len().max(1);
                if self.neg_ed_curve_idx >= n_curves {
                    self.neg_ed_curve_idx = n_curves - 1;
                }
                if n_curves > 1 {
                    ui.horizontal(|ui| {
                        ui.label("Exposure curve");
                        for idx in 0..n_curves {
                            ui.selectable_value(
                                &mut self.neg_ed_curve_idx,
                                idx,
                                format!("{}", idx + 1),
                            );
                        }
                    });
                }

                ui.add_space(4.0);
                let (rect, _) = ui.allocate_exact_size(Vec2::new(420.0, 130.0), Sense::hover());
                let p = ui.painter();
                p.rect_filled(rect, CornerRadius::same(3), Color32::from_gray(22));
                p.rect_stroke(
                    rect,
                    CornerRadius::same(3),
                    Stroke::new(1.0, Color32::from_gray(70)),
                    StrokeKind::Inside,
                );
                p.line_segment(
                    [rect.left_bottom(), rect.right_top()],
                    Stroke::new(1.0, Color32::from_gray(55)),
                );
                let ch_cols = [
                    Color32::from_rgb(235, 85, 85),
                    Color32::from_rgb(90, 215, 110),
                    Color32::from_rgb(90, 155, 245),
                ];
                let ch_limit = if self.neg_ed_mono { 1 } else { 3 };
                let base_curve = self.neg_ed_base_curves.get(self.neg_ed_curve_idx);
                for (c, &ch_col) in ch_cols.iter().enumerate().take(ch_limit) {
                    let pts: Vec<Pos2> = (0..=32)
                        .map(|i| {
                            let x = i as f64 / 32.0;
                            let by = base_curve
                                .map(|bc| sample_base(&bc.channels[c], x))
                                .unwrap_or(x);
                            let y = eval_mod(
                                c,
                                by,
                                self.neg_ed_gamma,
                                self.neg_ed_contrast,
                                self.neg_ed_offset,
                            );
                            Pos2::new(
                                rect.left() + x as f32 * rect.width(),
                                rect.bottom() - y as f32 * rect.height(),
                            )
                        })
                        .collect();
                    let col = if self.neg_ed_mono {
                        Color32::WHITE
                    } else {
                        ch_col
                    };
                    p.add(egui::Shape::line(pts, Stroke::new(1.6, col)));
                }

                ui.add_space(6.0);
                let labels = if self.neg_ed_mono {
                    vec!["Luma"]
                } else {
                    vec!["Red", "Green", "Blue"]
                };
                egui::Grid::new("neg_ed_sliders")
                    .num_columns(4)
                    .spacing([6.0, 4.0])
                    .show(ui, |ui| {
                        ui.label("");
                        ui.weak("Gamma");
                        ui.weak("Contrast");
                        ui.weak("Offset");
                        ui.end_row();
                        for (c, name) in labels.iter().enumerate() {
                            ui.label(*name);
                            typed_f32(
                                ui,
                                ("neg_ed_g", c),
                                &mut self.neg_ed_gamma[c],
                                0.3..=3.0,
                                2,
                                56.0,
                            );
                            typed_f32(
                                ui,
                                ("neg_ed_k", c),
                                &mut self.neg_ed_contrast[c],
                                -1.0..=1.0,
                                2,
                                56.0,
                            );
                            typed_f32(
                                ui,
                                ("neg_ed_o", c),
                                &mut self.neg_ed_offset[c],
                                -0.5..=0.5,
                                2,
                                56.0,
                            );
                            ui.end_row();
                        }
                    });
                if self.neg_ed_mono {
                    self.neg_ed_gamma[1] = self.neg_ed_gamma[0];
                    self.neg_ed_gamma[2] = self.neg_ed_gamma[0];
                    self.neg_ed_contrast[1] = self.neg_ed_contrast[0];
                    self.neg_ed_contrast[2] = self.neg_ed_contrast[0];
                    self.neg_ed_offset[1] = self.neg_ed_offset[0];
                    self.neg_ed_offset[2] = self.neg_ed_offset[0];
                }

                ui.add_space(8.0);
                let valid = !self.neg_ed_vendor.trim().is_empty()
                    && !self.neg_ed_brand.trim().is_empty()
                    && !self.neg_ed_iso.trim().is_empty();
                ui.horizontal(|ui| {
                    if ui
                        .add_enabled(valid, egui::Button::new("Save & Apply Profile"))
                        .clicked()
                    {
                        let vendor = self.neg_ed_vendor.trim().to_string();
                        let brand = self.neg_ed_brand.trim().to_string();
                        let iso = self.neg_ed_iso.trim().to_string();
                        let base_list: Vec<imgproc::negative::Curve> =
                            if self.neg_ed_base_curves.is_empty() {
                                imgproc::negative::Profile::linear().curves
                            } else {
                                self.neg_ed_base_curves.clone()
                            };
                        let curves: Vec<imgproc::negative::Curve> = base_list
                            .iter()
                            .map(|bc| {
                                let chs: [Vec<(f64, f64)>; 3] = std::array::from_fn(|c| {
                                    (0..=16)
                                        .map(|i| {
                                            let x = i as f64 / 16.0;
                                            let y = if i == 0 {
                                                0.0
                                            } else if i == 16 {
                                                1.0
                                            } else {
                                                let by = sample_base(&bc.channels[c], x);
                                                eval_mod(
                                                    c,
                                                    by,
                                                    self.neg_ed_gamma,
                                                    self.neg_ed_contrast,
                                                    self.neg_ed_offset,
                                                )
                                            };
                                            (x, y)
                                        })
                                        .collect()
                                });
                                imgproc::negative::Curve { channels: chs }
                            })
                            .collect();
                        let profile = imgproc::negative::Profile {
                            source: "EpsonV700".into(),
                            vendor: vendor.clone(),
                            brand: brand.clone(),
                            film_type: iso.clone(),
                            name: format!("{vendor} {brand} {iso}"),
                            curves,
                            is_monochrome: self.neg_ed_mono,
                            spans: None,
                        };
                        let mut udb = user_db.clone();
                        udb.upsert(profile.clone());
                        if let Some(parent) = user_path.parent() {
                            let _ = std::fs::create_dir_all(parent);
                        }
                        match udb.save_file(&user_path) {
                            Ok(()) => {
                                self.film_db = Arc::new(build::load_film_db());
                                self.load_profile_into_editor(&profile);
                                let s = self.settings_mut();
                                s.neg_vendor = vendor.clone();
                                s.neg_type = brand.clone();
                                s.neg_iso = iso.clone();
                                self.refresh_negative_levels();
                                self.status =
                                    format!("Saved custom profile '{vendor} / {brand} / {iso}'.");
                            }
                            Err(e) => {
                                self.status = format!("Failed to save profile: {e}");
                            }
                        }
                    }
                    if ui.button("Reset Adjustments").clicked() {
                        self.neg_ed_gamma = [1.0; 3];
                        self.neg_ed_contrast = [0.0; 3];
                        self.neg_ed_offset = [0.0; 3];
                    }
                });
            });
        self.show_neg_editor = open;
    }

    fn load_slide_profile_into_editor(&mut self, p: &imgproc::slidefilm::SlideProfile) {
        self.slide_ed_selected_key = Some(p.key());
        self.slide_ed_base_dyes = p.dyes;
        self.slide_ed_vendor = p.vendor.clone();
        self.slide_ed_type = p.film_type.clone();
        self.slide_ed_iso = p.iso.clone();
        self.slide_ed_ir_absorbs = p.ir_absorbs;
        self.slide_ed_fwhm = p.channel_fwhm_nm as f32;
        self.slide_ed_shift_nm = [0.0; 3];
        self.slide_ed_width = [1.0; 3];
        self.slide_ed_scale = [1.0; 3];
    }

    pub(super) fn open_slide_profile_editor(&mut self) {
        let s = self.settings().clone();
        if let Some(cur) = build::slide_profile(&self.slide_db, &s).cloned() {
            self.load_slide_profile_into_editor(&cur);
        } else if let Some(first) = self.slide_db.all_profiles().first().copied().cloned() {
            self.load_slide_profile_into_editor(&first);
        } else {
            let g = imgproc::slidefilm::SlideProfile::generic_e6();
            self.load_slide_profile_into_editor(&g);
            self.slide_ed_selected_key = None;
        }
        self.show_slide_editor = true;
    }

    /// Slide Film Profile Editor window (`slides.filmdb` in the config folder).
    /// Inspects any profile in `SlideProfileDb`, tunes or imports Cyan/Magenta/Yellow
    /// spectral dye density curves, saves custom profiles, and deletes or reverts user
    /// profiles (protecting shipped base profiles).
    pub(super) fn slide_profile_editor_window(&mut self, ctx: &egui::Context) {
        if !self.show_slide_editor {
            return;
        }
        let mut open = true;
        let base_db = build::load_base_slide_db();
        let user_path = build::user_slide_db_path();
        let user_db = if user_path.exists() {
            imgproc::slidefilm::SlideProfileDb::load_file(&user_path)
                .unwrap_or_else(|_| imgproc::slidefilm::SlideProfileDb::new())
        } else {
            imgproc::slidefilm::SlideProfileDb::new()
        };
        let all_profiles: Vec<imgproc::slidefilm::SlideProfile> =
            self.slide_db.all_profiles().into_iter().cloned().collect();

        let selected_is_user_only = self
            .slide_ed_selected_key
            .as_ref()
            .is_some_and(|k| user_db.contains_key(k) && !base_db.contains_key(k));
        let selected_is_user_override = self
            .slide_ed_selected_key
            .as_ref()
            .is_some_and(|k| user_db.contains_key(k) && base_db.contains_key(k));

        egui::Window::new("Slide Profile Editor")
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .default_width(470.0)
            .show(ctx, |ui| {
                let mut picked_profile: Option<imgproc::slidefilm::SlideProfile> = None;
                let mut do_delete = false;
                ui.horizontal(|ui| {
                    ui.label("Inspect / Load");
                    let cur_label = self
                        .slide_ed_selected_key
                        .as_ref()
                        .map(|k| format!("{} / {} / {}", k.0, k.1, k.2))
                        .unwrap_or_else(|| "(new)".into());
                    egui::ComboBox::from_id_salt("slide_ed_pick")
                        .selected_text(cur_label)
                        .width(230.0)
                        .show_ui(ui, |ui| {
                            for prof in &all_profiles {
                                let k = prof.key();
                                let tag = if user_db.contains_key(&k) {
                                    "[User]"
                                } else {
                                    "[Base]"
                                };
                                let label = format!(
                                    "{tag} {} / {} / {}",
                                    prof.vendor, prof.film_type, prof.iso
                                );
                                let sel = self.slide_ed_selected_key.as_ref() == Some(&k);
                                if ui.selectable_label(sel, label).clicked() {
                                    picked_profile = Some(prof.clone());
                                }
                            }
                        });
                    if ui
                        .add(panels::small_btn(self.touchscreen_mode, "New E-6"))
                        .on_hover_text("Start a new custom slide profile from generic E-6 dye curves")
                        .clicked()
                    {
                        let g = imgproc::slidefilm::SlideProfile::generic_e6();
                        self.load_slide_profile_into_editor(&g);
                        self.slide_ed_selected_key = None;
                    }
                });
                if let Some(p) = picked_profile {
                    self.load_slide_profile_into_editor(&p);
                }

                ui.horizontal(|ui| {
                    let badge = if selected_is_user_only {
                        (
                            "User-added profile (deletable)",
                            Color32::from_rgb(100, 210, 140),
                        )
                    } else if selected_is_user_override {
                        (
                            "User override of base profile (revertible)",
                            Color32::from_rgb(235, 195, 85),
                        )
                    } else {
                        (
                            "Base profile (protected; edit name/curves to save as custom)",
                            Color32::from_gray(165),
                        )
                    };
                    ui.colored_label(badge.1, badge.0);
                    if (selected_is_user_only || selected_is_user_override)
                        && ui
                            .add(panels::small_btn(
                                self.touchscreen_mode,
                                if selected_is_user_only {
                                    "Delete Profile"
                                } else {
                                    "Revert Override"
                                },
                            ))
                            .clicked()
                    {
                        do_delete = true;
                    }
                });

                if do_delete && let Some(key) = self.slide_ed_selected_key.clone() {
                    let mut udb = user_db.clone();
                    udb.remove(&key);
                    match udb.save_file(&user_path) {
                        Ok(()) => {
                            self.slide_db = Arc::new(build::load_slide_db());
                            if let Some(p) = self
                                .slide_db
                                .get(&key.0, &key.1, &key.2)
                                .or_else(|| self.slide_db.all_profiles().first().copied())
                                .cloned()
                            {
                                self.load_slide_profile_into_editor(&p);
                            } else {
                                self.slide_ed_selected_key = None;
                            }
                            self.dirty = true;
                            self.status = format!(
                                "Removed user slide profile '{} / {} / {}'.",
                                key.0, key.1, key.2
                            );
                        }
                        Err(e) => self.status = format!("Delete failed: {e}"),
                    }
                }

                ui.separator();
                egui::Grid::new("slide_ed_meta")
                    .num_columns(2)
                    .spacing([8.0, 4.0])
                    .show(ui, |ui| {
                        ui.label("Vendor");
                        ui.add(
                            egui::TextEdit::singleline(&mut self.slide_ed_vendor)
                                .desired_width(250.0),
                        );
                        ui.end_row();
                        ui.label("Film Type");
                        ui.add(
                            egui::TextEdit::singleline(&mut self.slide_ed_type)
                                .desired_width(250.0),
                        );
                        ui.end_row();
                        ui.label("ISO / ASA");
                        ui.add(
                            egui::TextEdit::singleline(&mut self.slide_ed_iso).desired_width(130.0),
                        );
                        ui.end_row();
                        ui.label("Channel FWHM (nm)");
                        typed_f32(
                            ui,
                            "slide_ed_fwhm",
                            &mut self.slide_ed_fwhm,
                            10.0..=200.0,
                            1,
                            72.0,
                        );
                        ui.end_row();
                        ui.label("Infrared");
                        ui.checkbox(
                            &mut self.slide_ed_ir_absorbs,
                            "IR-absorbing dyes (Kodachrome IR dust mode)",
                        );
                        ui.end_row();
                    });

                // Compute live modulated curves for preview & saving
                let live_dyes: [[f32; imgproc::slidefilm::N]; 3] = std::array::from_fn(|c| {
                    imgproc::slidefilm::modulate_dye_curve(
                        &self.slide_ed_base_dyes[c],
                        self.slide_ed_shift_nm[c],
                        self.slide_ed_width[c],
                        self.slide_ed_scale[c],
                    )
                });
                let max_d = live_dyes
                    .iter()
                    .flatten()
                    .copied()
                    .fold(1.2f32, f32::max)
                    .max(1.2);

                ui.add_space(4.0);
                let (rect, _) = ui.allocate_exact_size(Vec2::new(430.0, 140.0), Sense::hover());
                let p = ui.painter();
                p.rect_filled(rect, CornerRadius::same(3), Color32::from_gray(22));
                p.rect_stroke(
                    rect,
                    CornerRadius::same(3),
                    Stroke::new(1.0, Color32::from_gray(70)),
                    StrokeKind::Inside,
                );
                // Gridlines at 400, 500, 600, 700 nm and D = 0.5, 1.0
                for lam in [400.0f32, 500.0, 600.0, 700.0] {
                    let frac = (lam - 400.0) / 350.0;
                    let x = rect.left() + frac * rect.width();
                    p.line_segment(
                        [Pos2::new(x, rect.top()), Pos2::new(x, rect.bottom())],
                        Stroke::new(1.0, Color32::from_gray(45)),
                    );
                }
                for d in [0.5f32, 1.0] {
                    let y = rect.bottom() - (d / max_d) * rect.height();
                    p.line_segment(
                        [Pos2::new(rect.left(), y), Pos2::new(rect.right(), y)],
                        Stroke::new(1.0, Color32::from_gray(45)),
                    );
                }
                let dye_cols = [
                    Color32::from_rgb(60, 200, 245),  // Cyan
                    Color32::from_rgb(235, 75, 200),  // Magenta
                    Color32::from_rgb(245, 205, 65),  // Yellow
                ];
                for (c, &col) in dye_cols.iter().enumerate() {
                    let pts: Vec<Pos2> = live_dyes[c]
                        .iter()
                        .enumerate()
                        .map(|(i, &d)| {
                            let x = rect.left()
                                + (i as f32 / (imgproc::slidefilm::N - 1) as f32) * rect.width();
                            let y = rect.bottom() - (d / max_d).clamp(0.0, 1.0) * rect.height();
                            Pos2::new(x, y)
                        })
                        .collect();
                    p.add(egui::Shape::line(pts, Stroke::new(1.8, col)));
                }
                ui.weak("Wavelength: 400 – 750 nm (5 nm steps) · Cyan / Magenta / Yellow spectral dye density");

                ui.add_space(6.0);
                egui::Grid::new("slide_ed_dyes")
                    .num_columns(4)
                    .spacing([6.0, 4.0])
                    .show(ui, |ui| {
                        ui.label("");
                        ui.weak("Shift (nm)");
                        ui.weak("Width");
                        ui.weak("Density");
                        ui.end_row();
                        for (c, name) in ["Cyan", "Magenta", "Yellow"].iter().enumerate() {
                            ui.label(*name);
                            typed_f32(
                                ui,
                                ("slide_ed_shift", c),
                                &mut self.slide_ed_shift_nm[c],
                                -40.0..=40.0,
                                1,
                                60.0,
                            );
                            typed_f32(
                                ui,
                                ("slide_ed_w", c),
                                &mut self.slide_ed_width[c],
                                0.5..=2.0,
                                2,
                                60.0,
                            );
                            typed_f32(
                                ui,
                                ("slide_ed_s", c),
                                &mut self.slide_ed_scale[c],
                                0.2..=2.0,
                                2,
                                60.0,
                            );
                            ui.end_row();
                        }
                    });

                ui.add_space(4.0);
                if ui
                    .add(panels::small_btn(
                        self.touchscreen_mode,
                        if self.slide_ed_show_import {
                            "Hide Curve Import"
                        } else {
                            "Import / Paste Curves…"
                        },
                    ))
                    .clicked()
                {
                    self.slide_ed_show_import = !self.slide_ed_show_import;
                }
                if self.slide_ed_show_import {
                    ui.weak("Paste 3 lines of 71 numbers (Cyan, Magenta, Yellow over 400..750 nm in 5 nm steps):");
                    egui::ScrollArea::vertical()
                        .max_height(80.0)
                        .show(ui, |ui| {
                            ui.add(
                                egui::TextEdit::multiline(&mut self.slide_ed_csv_buf)
                                    .desired_width(430.0)
                                    .desired_rows(3)
                                    .font(egui::TextStyle::Monospace),
                            );
                        });
                    if ui
                        .add(panels::small_btn(self.touchscreen_mode, "Apply Pasted Curves"))
                        .clicked()
                    {
                        let parsed: Vec<Vec<f32>> = self
                            .slide_ed_csv_buf
                            .lines()
                            .filter(|l| !l.trim().is_empty() && !l.trim_start().starts_with('#'))
                            .map(|l| {
                                l.split(|ch: char| ch.is_whitespace() || ch == ',')
                                    .filter_map(|tok| tok.parse::<f32>().ok())
                                    .collect::<Vec<f32>>()
                            })
                            .filter(|v| !v.is_empty())
                            .collect();
                        if parsed.len() == 3
                            && parsed.iter().all(|row| row.len() == imgproc::slidefilm::N)
                        {
                            for c in 0..3 {
                                for (i, &v) in parsed[c].iter().enumerate() {
                                    self.slide_ed_base_dyes[c][i] = v.max(0.0);
                                }
                            }
                            self.slide_ed_shift_nm = [0.0; 3];
                            self.slide_ed_width = [1.0; 3];
                            self.slide_ed_scale = [1.0; 3];
                            self.status = "Loaded pasted dye curves into editor.".into();
                        } else {
                            self.status = format!(
                                "Expected 3 rows of {} numbers (got {} rows).",
                                imgproc::slidefilm::N,
                                parsed.len()
                            );
                        }
                    }
                }

                ui.add_space(8.0);
                let valid = !self.slide_ed_vendor.trim().is_empty()
                    && self.slide_ed_vendor.trim() != crate::state::SLIDE_VENDOR_NONE
                    && !self.slide_ed_type.trim().is_empty()
                    && !self.slide_ed_iso.trim().is_empty();
                ui.horizontal(|ui| {
                    if ui
                        .add_enabled(valid, egui::Button::new("Save Custom Profile"))
                        .clicked()
                    {
                        let vendor = self.slide_ed_vendor.trim().to_string();
                        let film_type = self.slide_ed_type.trim().to_string();
                        let iso = self.slide_ed_iso.trim().to_string();
                        let profile = imgproc::slidefilm::SlideProfile {
                            vendor: vendor.clone(),
                            film_type: film_type.clone(),
                            iso: iso.clone(),
                            ir_absorbs: self.slide_ed_ir_absorbs,
                            channel_fwhm_nm: f64::from(self.slide_ed_fwhm).clamp(10.0, 200.0),
                            dyes: live_dyes,
                        };
                        let mut udb = user_db.clone();
                        udb.upsert(profile.clone());
                        match udb.save_file(&user_path) {
                            Ok(()) => {
                                self.slide_db = Arc::new(build::load_slide_db());
                                self.load_slide_profile_into_editor(&profile);
                                let s = self.settings_mut();
                                s.slide_vendor = vendor.clone();
                                s.slide_type = film_type.clone();
                                s.slide_iso = iso.clone();
                                self.dirty = true;
                                self.status = format!(
                                    "Saved custom slide profile '{vendor} / {film_type} / {iso}'."
                                );
                            }
                            Err(e) => {
                                self.status = format!("Failed to save slide profile: {e}");
                            }
                        }
                    }
                    if ui.button("Reset Adjustments").clicked() {
                        self.slide_ed_shift_nm = [0.0; 3];
                        self.slide_ed_width = [1.0; 3];
                        self.slide_ed_scale = [1.0; 3];
                    }
                });
            });
        self.show_slide_editor = open;
    }
}
