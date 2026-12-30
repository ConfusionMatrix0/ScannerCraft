//! Acquisition boundary (research/multi-scanner.md §3). No protocol bytes in GUI jobs.
mod epson;
pub mod replay;

use anyhow::{Result, ensure};
use imgproc::Image16;
pub use scan_usb::discovery::{Device, discover};
use scanner_core::{Capabilities, Model, Source};
use std::sync::atomic::AtomicBool;

#[derive(Debug, Clone, Copy)]
pub struct Request {
    pub source: Source,
    pub dpi: u32,
    pub depth: u8,
    /// Left, top, width, height in source pixels at the requested resolution.
    pub area: (u32, u32, u32, u32),
    pub infrared: bool,
    pub gain: f64,
    pub preview_side: Option<u32>,
}

impl Request {
    pub fn validate(&self, caps: &Capabilities) -> Result<()> {
        ensure!(
            caps.sources.contains(&self.source),
            "Unsupported scan source"
        );
        ensure!(
            !self.infrared || caps.infrared.contains(&self.source),
            "Infrared unavailable for this source"
        );
        ensure!(
            self.dpi > 0 && self.dpi <= caps.max_ppi,
            "Unsupported scan resolution"
        );
        ensure!(
            self.gain.is_finite() && self.gain > 0.0 && (self.gain == 1.0 || caps.exposure_gain),
            "Unsupported exposure gain"
        );
        ensure!(
            caps.sample_depths.contains(&self.depth),
            "Unsupported acquisition depth"
        );
        let (x, y, w, h) = self.area;
        ensure!(
            w > 0 && h > 0 && x.checked_add(w).is_some() && y.checked_add(h).is_some(),
            "Invalid scan rectangle"
        );
        Ok(())
    }
}

pub enum Event<'a> {
    WarmingUp,
    Calibrating,
    /// Optional diagnostic bytes before unpacking. A retried pass may replace them.
    Transfer(&'a [u8]),
    /// Completed preview rows and the bounded preview buffer, when updated.
    Progress {
        fraction: f32,
        preview: Option<(&'a Image16, u32)>,
    },
}

pub trait ScannerBackend {
    fn model(&self) -> &'static Model;
    fn capabilities(&self) -> &Capabilities;
    fn area(&mut self, source: Source, dpi: u32) -> Result<(u32, u32)>;
    /// Linear RGB or single-channel infrared in a 16-bit container.
    fn acquire(
        &mut self,
        request: Request,
        stop: &AtomicBool,
        event: &mut dyn FnMut(Event<'_>) -> bool,
    ) -> Result<Image16>;
}

/// No scanner that can scan is connected, or not the named one.
#[derive(Debug)]
pub struct NoScanner(Option<&'static str>);

impl std::fmt::Display for NoScanner {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "No {} found. Check the cable and power.",
            self.0.unwrap_or("supported scanner")
        )
    }
}

impl std::error::Error for NoScanner {}

#[cfg(test)]
#[test]
fn a_missing_scanner_is_explained() {
    assert_eq!(
        NoScanner(None).to_string(),
        "No supported scanner found. Check the cable and power."
    );
}

/// Resolve a CLI model or the single scan-ready device. Unimplemented
/// profiles fail before enumeration and never fall through to a different brand.
pub fn select(name: Option<&str>) -> Result<Device> {
    let wanted = if let Some(name) = name {
        let model = scanner_core::by_name(name)
            .ok_or_else(|| anyhow::anyhow!("Unknown scanner {name}. See models."))?;
        ensure!(
            model.capabilities.is_some(),
            "{}: {}. No scanner commands sent.",
            model.name,
            model.status()
        );
        Some(model)
    } else {
        None
    };
    let mut candidates = discover()?.into_iter().filter(|d| {
        d.model().capabilities.is_some() && wanted.is_none_or(|m| m.key == d.model().key)
    });
    let first = candidates.next().ok_or(NoScanner(wanted.map(|m| m.name)))?;
    ensure!(
        candidates.next().is_none(),
        "Multiple scanners available. Select an individual unit in Image > Scanner."
    );
    Ok(first)
}

/// A selected endpoint is never replaced by a different model on failure.
pub fn open(device: Option<&Device>) -> Result<Box<dyn ScannerBackend>> {
    let auto;
    let selected = match device {
        Some(d) => d,
        None => {
            auto = select(None)?;
            &auto
        }
    };
    // Acquisition is explicitly enabled per tested driver, never by family.
    Ok(Box::new(epson::Epson(selected.open_epson()?)))
}
