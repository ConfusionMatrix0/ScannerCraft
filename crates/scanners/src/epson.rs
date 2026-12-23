//! GT-X980 ESC/I acquisition (Epson protocol sections 1, 2 and 6.4).
use super::*;
use anyhow::bail;
use pipeline::RawPass;
use scan_proto::{BlockFlow, ColorMode, ScanSettings, Source as WireSource, settings::GammaMode};
use std::sync::atomic::Ordering;

pub(super) struct Epson(pub(super) scan_usb::Scanner);

impl ScannerBackend for Epson {
    fn model(&self) -> &'static Model {
        &scanner_core::GT_X980
    }
    fn capabilities(&self) -> &Capabilities {
        &scanner_core::GT_X980_CAPS
    }
    fn area(&mut self, source: Source, dpi: u32) -> Result<(u32, u32)> {
        let id = self.0.identity()?;
        let b = id.base_resolution.max(1);
        let area = match source {
            Source::FilmGate => bail!("No motorized film gate"),
            Source::Reflective => id.flatbed,
            Source::Film => id.tpu,
            Source::Glass => {
                if id.tpu2.width > 0 && id.tpu2.height > 0 {
                    id.tpu2
                } else {
                    id.tpu
                }
            }
        };
        let pixels = |n: u32| u32::try_from(u64::from(n) * u64::from(dpi) / u64::from(b));
        Ok((pixels(area.width)?, pixels(area.height)?))
    }

    fn acquire(
        &mut self,
        request: Request,
        stop: &AtomicBool,
        on_event: &mut dyn FnMut(Event<'_>) -> bool,
    ) -> Result<Image16> {
        request.validate(self.capabilities())?;
        let Request {
            source,
            dpi,
            depth,
            area,
            infrared,
            gain,
            preview_side,
        } = request;
        let s = &mut self.0;
        let source = if infrared {
            WireSource::TpuInfrared
        } else {
            match source {
                Source::FilmGate => bail!("No motorized film gate"),
                Source::Reflective => WireSource::Flatbed,
                Source::Film => WireSource::Tpu,
                Source::Glass => WireSource::Tpu2,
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
            depth,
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
            let mut preview = preview_side
                .filter(|_| !infrared)
                .map(|side| pipeline::LivePreview::new(&raw, side));
            // the phase notices and the blocks both go to `on_event`; only one runs at a time
            let on_event = std::cell::RefCell::new(&mut *on_event);
            let done = s.scan_pass_observed(
                &settings,
                gain,
                || stop.load(Ordering::SeqCst),
                |p| {
                    (on_event.borrow_mut())(match p {
                        scan_proto::Phase::WarmingUp => Event::WarmingUp,
                        scan_proto::Phase::Calibrating => Event::Calibrating,
                    });
                },
                |i, d| {
                    if raw.push(i, d) == BlockFlow::Cancel {
                        return BlockFlow::Cancel;
                    }
                    let changed = preview.as_mut().and_then(|pv| {
                        let n = pv.rows();
                        pv.update(&raw);
                        (pv.rows() > n).then(|| (pv.image(), pv.rows()))
                    });
                    if (on_event.borrow_mut())(Event::Progress {
                        fraction: raw.fraction(),
                        preview: changed,
                    }) {
                        BlockFlow::Continue
                    } else {
                        BlockFlow::Cancel
                    }
                },
            )?;
            if !done {
                // re-arm after a cancelled pass, so an infrared
                // pass that follows gets real infrared (protocol spec §2.3)
                if let Err(e) = s.rearm_infrared() {
                    log::warn!("re-arming infrared after a cancel failed: {e}");
                }
                raw.check_buffer()?;
                bail!("cancelled");
            }
            ensure!(
                on_event.borrow_mut()(Event::Transfer(raw.raw_bytes())),
                "cancelled"
            );
            match raw.into_image() {
                Err(pipeline::Error::NotInfrared(..)) if infrared && attempt == 0 => {
                    log::warn!(
                        "the infrared pass was not infrared; re-arming infrared and retrying"
                    );
                    s.rearm_infrared()?;
                }
                r => return Ok(r?),
            }
        }
        unreachable!("the second attempt always returns")
    }
}
