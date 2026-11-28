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
        if meta.target() == "winit::platform_impl::linux::wayland::window::state"
            && meta.level() > log::Level::Error
        {
            return false;
        }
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
    let debug_log =
        if debug_mode {
            let lines = Arc::new(Mutex::new(vec!["ScannerCraft debug log started.".into()]));
            let _ = log::set_boxed_logger(Box::new(RingLogger {
                lines: lines.clone(),
            }));
            log::set_max_level(log::LevelFilter::Debug);
            Some(lines)
        } else {
            env_logger::Builder::from_env(env_logger::Env::default().default_filter_or(
                "info,winit::platform_impl::linux::wayland::window::state=error",
            ))
            .init();
            None
        };

    let mut wgpu_options = eframe::egui_wgpu::WgpuConfiguration::default();
    if let eframe::egui_wgpu::WgpuSetup::CreateNew(mut setup) = wgpu_options.wgpu_setup {
        setup.device_descriptor = Arc::new(|adapter| eframe::wgpu::DeviceDescriptor {
            label: Some("ScannerCraft wgpu device"),
            required_features: eframe::wgpu::Features::empty(),
            // Use the adapter's real limits (e.g. 16384 px textures on DX12/Vulkan/Metal)
            // instead of the 8192 px default so 45+ MP camera RAWs (like 8256×5504 NEFs)
            // stay on the GPU fast path and never exceed texture limits.
            required_limits: adapter.limits(),
            memory_hints: eframe::wgpu::MemoryHints::Performance,
            trace: eframe::wgpu::Trace::Off,
            experimental_features: eframe::wgpu::ExperimentalFeatures::disabled(),
        });
        wgpu_options.wgpu_setup = eframe::egui_wgpu::WgpuSetup::CreateNew(setup);
    }

    let opts = eframe::NativeOptions {
        viewport: eframe::egui::ViewportBuilder::default()
            .with_title("ScannerCraft – Epson Perfection V800/V850 / GT-X980")
            .with_inner_size([1500.0, 950.0])
            .with_min_inner_size([1000.0, 640.0]),
        wgpu_options,
        ..Default::default()
    };
    eframe::run_native(
        "ScannerCraft",
        opts,
        Box::new(move |cc| Ok(Box::new(app::App::new(cc, debug_log)))),
    )
}
