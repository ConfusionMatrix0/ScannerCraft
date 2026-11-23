//! `ScannerCraft`: the desktop front end.
//!
//! Layout and wording follow `research/ui-layout.md`; all icons are our own and
//! tools have descriptive names.

#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]

use std::sync::{Arc, Mutex};

mod app;
mod build;
mod history;
mod icons;
mod persist;
mod scanner;
mod state;
mod worker;

struct RingLogger {
    lines: Arc<Mutex<Vec<String>>>,
}

impl log::Log for RingLogger {
    fn enabled(&self, meta: &log::Metadata<'_>) -> bool {
        meta.level() <= log::Level::Debug
    }
    fn log(&self, record: &log::Record<'_>) {
        if self.enabled(record.metadata())
            && let Ok(mut guard) = self.lines.lock()
        {
            guard.push(format!(
                "[{}] {}: {}",
                record.level(),
                record.target(),
                record.args()
            ));
            if guard.len() > 2000 {
                let drop_n = guard.len() - 2000;
                guard.drain(0..drop_n);
            }
        }
    }
    fn flush(&self) {}
}

fn main() -> eframe::Result {
    let debug_mode = std::env::args().any(|a| a == "--debug" || a == "-d");
    let debug_log = if debug_mode {
        let lines = Arc::new(Mutex::new(vec!["ScannerCraft debug log started.".into()]));
        let _ = log::set_boxed_logger(Box::new(RingLogger {
            lines: lines.clone(),
        }));
        log::set_max_level(log::LevelFilter::Debug);
        Some(lines)
    } else {
        env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();
        None
    };

    let opts = eframe::NativeOptions {
        viewport: eframe::egui::ViewportBuilder::default()
            .with_title("ScannerCraft – Epson Perfection V800/V850 / GT-X980")
            .with_inner_size([1500.0, 950.0])
            .with_min_inner_size([1000.0, 640.0]),
        ..Default::default()
    };
    eframe::run_native(
        "ScannerCraft",
        opts,
        Box::new(move |cc| Ok(Box::new(app::App::new(cc, debug_log)))),
    )
}
