//! Scanner access for the GUI (the same open-and-recover as the command-line tool).

use std::sync::atomic::{AtomicBool, Ordering};

use anyhow::{Context, Result, bail};
use imgproc::Image16;
use pipeline::RawPass;
use scan_proto::settings::GammaMode;
use scan_proto::{BlockFlow, ColorMode, ScanSettings, Session, Source, StdDelay};
use scan_usb::UsbTransport;

use crate::state::Holder;

pub type Scanner = Session<UsbTransport, StdDelay>;

pub fn open() -> Result<Scanner> {
    scan_usb::open_scanner()
        .context("no scanner found or it did not respond (is it switched on and connected?)")
}

/// Scan area size in pixels at `dpi` for the chosen holder (protocol spec §1).
pub fn scan_area(s: &mut Scanner, holder: Holder, dpi: u32) -> Result<(u32, u32)> {
    let id = s.identity()?;
    let b = id.base_resolution.max(1);
    let area = match holder {
        Holder::Reflective => id.flatbed,
        Holder::Film => id.tpu,
        Holder::Glass => {
            if id.tpu2.width > 0 && id.tpu2.height > 0 {
                id.tpu2
            } else {
                id.tpu
            }
        }
    };
    Ok((area.width * dpi / b, area.height * dpi / b))
}

/// The GT-X980's resolution list (protocol spec §1.1).
pub const RESOLUTIONS: &[u32] = &[
    50, 60, 72, 75, 80, 90, 100, 120, 133, 144, 150, 160, 175, 180, 200, 216, 240, 266, 300, 320,
    350, 360, 400, 480, 600, 720, 800, 900, 1200, 1600, 1800, 2400, 3200,
];

/// The next listed resolution at or above `ppi` (frames/prescan spec §2.1 step 3).
pub fn next_listed(ppi: f32) -> u32 {
    RESOLUTIONS
        .iter()
        .copied()
        .find(|&r| r as f32 >= ppi)
        .unwrap_or(3200)
}

/// One pass over `(left, top, width, height)` pixels of the active scan area at `dpi`.
/// What a pass reports to its caller.
pub enum PassEvent<'a> {
    /// The scanner's state before data arrives (lamp warm-up, calibration).
    Phase(scan_proto::Phase),
    /// A data block arrived; the data so far.
    Block(&'a RawPass),
}

/// `on_event` hears the phases before data, then every data block with the data so far;
/// returning false from a block cancels the pass.
#[allow(clippy::too_many_arguments)]
pub fn pass(
    s: &mut Scanner,
    holder: Holder,
    dpi: u32,
    area: (u32, u32, u32, u32),
    infrared: bool,
    gain: f64,
    stop: &AtomicBool,
    on_event: &mut dyn FnMut(PassEvent<'_>) -> bool,
) -> Result<Image16> {
    let source = if infrared {
        Source::TpuInfrared
    } else {
        match holder {
            Holder::Reflective => Source::Flatbed,
            Holder::Film => Source::Tpu,
            Holder::Glass => Source::Tpu2,
        }
    };
    let settings = ScanSettings {
        x_dpi: dpi,
        y_dpi: dpi,
        left: area.0,
        top: area.1,
        width: area.2,
        height: area.3,
        color: ColorMode::color_for(source),
        depth: 16,
        source,
        speed: 0,
        lines_per_block: 0,
        gamma: GammaMode::UserLinear,
    };
    // Every infrared pass is preceded by the `FS S` / `ESC #` re-arm, so a scanner left
    // without infrared by an aborted pass (in any program) scans infrared at once; on a
    // healthy scanner it changes nothing (protocol spec §2.3, [HW 2026-11-24]). An
    // infrared pass that still comes back as visible color is re-armed and retried once.
    if infrared && let Err(e) = s.rearm_infrared() {
        log::warn!("re-arming infrared before the pass failed: {e}");
    }
    for attempt in 0..2 {
        let mut raw = RawPass::new(&settings);
        // the phase notices and the blocks both go to `on_event`; only one runs at a time
        let on_event = std::cell::RefCell::new(&mut *on_event);
        let done = s.scan_pass_observed(
            &settings,
            gain,
            || stop.load(Ordering::SeqCst),
            |p| {
                (on_event.borrow_mut())(PassEvent::Phase(p));
            },
            |i, d| {
                if raw.push(i, d) == BlockFlow::Cancel {
                    return BlockFlow::Cancel;
                }
                if (on_event.borrow_mut())(PassEvent::Block(&raw)) {
                    BlockFlow::Continue
                } else {
                    BlockFlow::Cancel
                }
            },
        )?;
        if !done {
            // as the reference software does after a cancelled pass, so an infrared
            // pass that follows gets real infrared (protocol spec §2.3)
            if let Err(e) = s.rearm_infrared() {
                log::warn!("re-arming infrared after a cancel failed: {e}");
            }
            raw.check_buffer()?;
            bail!("cancelled");
        }
        match raw.into_image() {
            Err(pipeline::Error::NotInfrared(..)) if infrared && attempt == 0 => {
                log::warn!("the infrared pass was not infrared; re-arming infrared and retrying");
                s.rearm_infrared()?;
            }
            r => return Ok(r?),
        }
    }
    unreachable!("the second attempt always returns")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prescan_resolution_snaps_up_to_the_list() {
        assert_eq!(next_listed(243.1), 266);
        assert_eq!(next_listed(121.6), 133);
        assert_eq!(next_listed(120.0), 120);
        assert_eq!(next_listed(5000.0), 3200);
    }
}
