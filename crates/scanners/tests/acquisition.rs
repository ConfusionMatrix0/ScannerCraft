//! Multi-scanner spec §3. Hardware test is opt-in and never saves pixels.
use anyhow::{Result, ensure};
use scanner_core::{GT_X980, GT_X980_CAPS, Source};
use scanners::{Event, Request};
use std::sync::atomic::AtomicBool;

fn patch() -> Request {
    Request {
        source: Source::Film,
        dpi: 300,
        depth: 16,
        area: (0, 0, 120, 96),
        infrared: false,
        gain: 1.0,
        preview_side: Some(60),
    }
}

#[test]
fn reject_unavailable_sources_and_passes_before_acquisition() {
    let mut req = patch();
    req.infrared = true;
    assert!(req.validate(&GT_X980_CAPS).is_ok());
    for source in [Source::Glass, Source::Reflective, Source::FilmGate] {
        req.source = source;
        assert!(req.validate(&GT_X980_CAPS).is_err());
    }
    req = patch();
    req.dpi = 6401;
    assert!(req.validate(&GT_X980_CAPS).is_err());
}

#[test]
#[ignore = "requires exactly one connected GT-X980 and performs one small film scan"]
fn gt_x980_selected_backend() -> Result<()> {
    let devices = scanners::discover()?;
    let mut matches = devices.iter().filter(|d| d.model().key == GT_X980.key);
    let d = matches
        .next()
        .ok_or_else(|| anyhow::anyhow!("GT-X980 absent"))?;
    ensure!(matches.next().is_none(), "Connect just one GT-X980");
    let mut backend = scanners::open(Some(d))?;
    assert_eq!(backend.model().key, GT_X980.key);
    let (w, h) = backend.area(Source::Film, 300)?;
    ensure!(w >= 120 && h >= 96, "Unexpected film area");
    let mut rows = 0;
    let mut progress = 0.0;
    let mut valid = true;
    let image = backend.acquire(patch(), &AtomicBool::new(false), &mut |event| {
        if let Event::Progress { fraction, preview } = event {
            valid &= fraction >= progress;
            progress = fraction;
            if let Some((img, n)) = preview {
                valid &= n > rows && (img.width(), img.height()) == (60, 48);
                rows = n;
            }
        }
        true
    })?;
    assert!(valid);
    assert_eq!((rows, progress), (48, 1.0));
    assert_eq!(
        (image.width(), image.height(), image.channels()),
        (120, 96, 3)
    );
    println!(
        "{}: {w} x {h} film area, 120 x 96 RGB patch, {rows} preview rows",
        backend.model().name
    );
    Ok(())
}

#[test]
fn catalog_only_and_unknown_models_never_default_to_an_epson() {
    for m in scanner_core::MODELS
        .iter()
        .filter(|m| m.capabilities.is_none())
    {
        let error = scanners::select(Some(m.name)).err().unwrap();
        assert!(error.to_string().contains(m.status()));
    }
    assert!(scanners::select(Some("not-a-device")).is_err());
}
