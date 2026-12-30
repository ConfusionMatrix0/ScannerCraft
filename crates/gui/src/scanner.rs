//! GUI adapters for the common scanner interface (multi-scanner spec section 3).
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::time::Duration;

use crate::state::Holder;
use scanner_core::Source;

pub type Scanner = Box<dyn scanners::ScannerBackend>;

/// Open the chosen scanner, or the one that is connected.
pub fn open(device: Option<&scanners::Device>) -> anyhow::Result<Scanner> {
    scanners::open(device).map_err(|e| {
        if e.is::<scanners::NoScanner>() {
            anyhow::anyhow!("{e} Then use Image ▸ Scanner ▸ Refresh devices.")
        } else {
            e
        }
    })
}

/// What the last look for scanners found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum Found {
    /// Not looked yet, or the look failed.
    Unknown,
    Nothing,
    /// Only scanners that cannot scan yet.
    Unsupported,
    Ready,
}

/// Looks for scanners in the background, for the status panel. Only the system's list of
/// devices is read; nothing is sent to a scanner.
#[derive(Default)]
pub struct Presence(Arc<Shared>);

#[derive(Default)]
struct Shared {
    found: AtomicU8,
    paused: AtomicBool,
}

/// Time between two looks.
const LOOK_EVERY: Duration = Duration::from_secs(4);

impl Presence {
    pub fn watch(ctx: eframe::egui::Context) -> Self {
        let state = Arc::new(Shared::default());
        let weak = Arc::downgrade(&state);
        std::thread::spawn(move || {
            // ends with the app
            while let Some(state) = weak.upgrade() {
                if !state.paused.load(Ordering::Relaxed) {
                    let found = scanners::discover().map_or(Found::Unknown, |list| {
                        classify(list.iter().map(|d| d.model().capabilities.is_some()))
                    });
                    if state.found.swap(found as u8, Ordering::Relaxed) != found as u8 {
                        ctx.request_repaint();
                    }
                }
                drop(state);
                std::thread::sleep(LOOK_EVERY);
            }
        });
        Self(state)
    }

    /// No looks while a scan runs.
    pub fn pause(&self, on: bool) {
        self.0.paused.store(on, Ordering::Relaxed);
    }

    pub fn get(&self) -> Found {
        match self.0.found.load(Ordering::Relaxed) {
            1 => Found::Nothing,
            2 => Found::Unsupported,
            3 => Found::Ready,
            _ => Found::Unknown,
        }
    }
}

fn classify(can_scan: impl Iterator<Item = bool>) -> Found {
    can_scan
        .map(|ok| if ok { Found::Ready } else { Found::Unsupported })
        .max_by_key(|f| *f as u8)
        .unwrap_or(Found::Nothing)
}

pub fn capabilities(device: Option<&scanners::Device>) -> &'static scanner_core::Capabilities {
    device
        .and_then(|d| d.model().capabilities)
        .unwrap_or(&scanner_core::GT_X980_CAPS)
}

pub fn source(holder: Holder) -> Source {
    match holder {
        Holder::Film => Source::Film,
        Holder::Glass => Source::Glass,
        Holder::Reflective => Source::Reflective,
    }
}

pub fn scan_area(scanner: &mut Scanner, holder: Holder, dpi: u32) -> anyhow::Result<(u32, u32)> {
    scanner.area(source(holder), dpi)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn next_listed(ppi: f32) -> u32 {
        scanner_core::GT_X980_CAPS.next_prescan(ppi).unwrap()
    }

    #[test]
    fn a_scanner_that_can_scan_counts_first() {
        assert_eq!(classify([].into_iter()), Found::Nothing);
        assert_eq!(classify([false].into_iter()), Found::Unsupported);
        assert_eq!(classify([false, true, false].into_iter()), Found::Ready);
        for f in [
            Found::Unknown,
            Found::Nothing,
            Found::Unsupported,
            Found::Ready,
        ] {
            let p = Presence::default();
            p.0.found.store(f as u8, Ordering::Relaxed);
            assert_eq!(p.get(), f);
        }
    }

    #[test]
    fn prescan_resolution_snaps_up_to_the_list() {
        assert_eq!(next_listed(243.1), 266);
        assert_eq!(next_listed(121.6), 133);
        assert_eq!(next_listed(120.0), 120);
        assert_eq!(next_listed(5000.0), 3200);
    }
}
