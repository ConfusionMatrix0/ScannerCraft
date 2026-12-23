//! GUI adapters for the common scanner interface (multi-scanner spec section 3).
use crate::state::Holder;
use scanner_core::Source;
pub type Scanner = Box<dyn scanners::ScannerBackend>;
pub use scanners::open;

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
    fn next_listed(ppi: f32) -> u32 {
        scanner_core::GT_X980_CAPS.next_prescan(ppi).unwrap()
    }

    #[test]
    fn prescan_resolution_snaps_up_to_the_list() {
        assert_eq!(next_listed(243.1), 266);
        assert_eq!(next_listed(121.6), 133);
        assert_eq!(next_listed(120.0), 120);
        assert_eq!(next_listed(5000.0), 3200);
    }
}
