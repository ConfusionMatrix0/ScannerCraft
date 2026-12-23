//! Deterministic image replay (multi-scanner spec §4). No device I/O.
use super::*;
use std::sync::atomic::Ordering;

/// Replay a recorded RGB pass and optional aligned IR at native resolution.
/// Block size is configurable to exercise progress and cancellation.
pub struct Replay {
    model: &'static Model,
    caps: Capabilities,
    source: Source,
    dpi: u32,
    rgb: Image16,
    ir: Option<Image16>,
    rows: u32,
}

impl Replay {
    pub fn new(
        model: &'static Model,
        source: Source,
        dpi: u32,
        rgb: Image16,
        ir: Option<Image16>,
        rows: u32,
    ) -> Result<Self> {
        ensure!(
            rgb.channels() == 3 && rgb.width() > 0 && rgb.height() > 0 && dpi > 0 && rows > 0,
            "Invalid replay image or block size"
        );
        if let Some(i) = &ir {
            ensure!(
                (i.width(), i.height(), i.channels()) == (rgb.width(), rgb.height(), 1),
                "Incompatible infrared recording"
            );
        }
        let sources: &'static [Source] = match source {
            Source::Reflective => &[Source::Reflective],
            Source::Film => &[Source::Film],
            Source::Glass => &[Source::Glass],
            Source::FilmGate => &[Source::FilmGate],
        };
        let caps = Capabilities {
            sources,
            infrared: if ir.is_some() { sources } else { &[] },
            prescan_ppi: &[],
            max_ppi: dpi,
            sample_depths: &[16],
            exposure_gain: false,
        };
        Ok(Self {
            model,
            caps,
            source,
            dpi,
            rgb,
            ir,
            rows,
        })
    }
}

impl ScannerBackend for Replay {
    fn model(&self) -> &'static Model {
        self.model
    }
    fn capabilities(&self) -> &Capabilities {
        &self.caps
    }
    fn area(&mut self, source: Source, dpi: u32) -> Result<(u32, u32)> {
        ensure!(
            source == self.source && dpi == self.dpi,
            "Replay requires recorded source and resolution"
        );
        Ok((self.rgb.width(), self.rgb.height()))
    }
    fn acquire(
        &mut self,
        r: Request,
        stop: &AtomicBool,
        event: &mut dyn FnMut(Event<'_>) -> bool,
    ) -> Result<Image16> {
        r.validate(&self.caps)?;
        let (w, h) = self.area(r.source, r.dpi)?;
        let (x, y, width, height) = r.area;
        ensure!(
            x + width <= w && y + height <= h,
            "Replay crop outside recorded area"
        );
        let src = if r.infrared {
            self.ir.as_ref().expect("validated IR capability")
        } else {
            &self.rgb
        };
        ensure!(
            !stop.load(Ordering::SeqCst) && event(Event::Calibrating),
            "cancelled"
        );
        let mut done = 0;
        while done < height {
            done = done.saturating_add(self.rows).min(height);
            ensure!(
                !stop.load(Ordering::SeqCst)
                    && event(Event::Progress {
                        fraction: done as f32 / height as f32,
                        preview: None
                    }),
                "cancelled"
            );
        }
        Ok(src.crop(x, y, width, height))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn replay_crop_progress_and_cancel_do_not_enable_hardware() {
        let model = scanner_core::by_name("LS-9000").unwrap();
        let mut device = Replay::new(
            model,
            Source::FilmGate,
            4000,
            Image16::new(5, 5, 3),
            Some(Image16::new(5, 5, 1)),
            2,
        )
        .unwrap();
        let mut r = Request {
            source: Source::FilmGate,
            dpi: 4000,
            depth: 16,
            area: (1, 0, 3, 5),
            infrared: false,
            gain: 1.0,
            preview_side: None,
        };
        let stop = AtomicBool::new(false);
        let mut progress = Vec::new();
        let image = device
            .acquire(r, &stop, &mut |ev| {
                if let Event::Progress { fraction, .. } = ev {
                    progress.push(fraction);
                }
                true
            })
            .unwrap();
        assert_eq!(progress, [0.4, 0.8, 1.0]);
        assert_eq!((image.width(), image.height(), image.channels()), (3, 5, 3));
        assert!(
            device
                .acquire(r, &stop, &mut |e| !matches!(e, Event::Progress { .. }))
                .is_err()
        );
        r.infrared = true;
        assert_eq!(
            device.acquire(r, &stop, &mut |_| true).unwrap().channels(),
            1
        );
        r.area.0 = u32::MAX;
        assert!(device.acquire(r, &stop, &mut |_| true).is_err());
        assert!(device.model().capabilities.is_none());
    }
}
