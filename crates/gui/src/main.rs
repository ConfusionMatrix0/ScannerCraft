//! `ScannerCraft`: the desktop front end.
//!
//! Layout and wording follow `research/ui-layout.md`; all icons are our own and
//! tools have descriptive names.

#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]

use std::sync::Arc;

mod app;
mod build;
mod films;
mod history;
mod icons;
mod logging;
mod persist;
mod scanner;
mod state;
mod worker;

fn main() -> eframe::Result {
    let debug_mode = std::env::args().any(|a| a == "--debug" || a == "-d");
    let debug_log = logging::init(debug_mode);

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

    let viewport = eframe::egui::ViewportBuilder::default()
        .with_title("ScannerCraft")
        .with_icon(window_icon())
        .with_inner_size([1500.0, 950.0])
        .with_min_inner_size([1000.0, 640.0]);
    // The desktop entry's name, so Linux docks show our icon and group the window. Only
    // there: eframe also names its storage folder after it, which would move the saved
    // window layout on the other systems.
    #[cfg(target_os = "linux")]
    let viewport = viewport.with_app_id("io.github.confusionmatrix0.ScannerCraft");

    let opts = eframe::NativeOptions {
        viewport,
        wgpu_options,
        ..Default::default()
    };
    let result = eframe::run_native(
        "ScannerCraft",
        opts,
        Box::new(move |cc| Ok(Box::new(app::App::new(cc, debug_log)))),
    );
    if let Err(e) = &result {
        // A windowed build has no console: without a message the app would just not appear.
        log::error!("could not start: {e}");
        rfd::MessageDialog::new()
            .set_level(rfd::MessageLevel::Error)
            .set_title("ScannerCraft")
            .set_description(format!(
                "ScannerCraft could not open its window.\n\n{e}\n\nIt needs a graphics driver \
                 with DirectX 12, Vulkan, Metal or OpenGL support; updating the driver often \
                 helps. Details are in {}",
                logging::log_path().display()
            ))
            .show();
    }
    result
}

/// The app's own icon, for the title bar and taskbar.
fn window_icon() -> eframe::egui::IconData {
    eframe::icon_data::from_png_bytes(include_bytes!("../../../packaging/ScannerCraft.png"))
        .unwrap_or_else(|e| {
            log::warn!("window icon: {e}");
            Default::default()
        })
}
