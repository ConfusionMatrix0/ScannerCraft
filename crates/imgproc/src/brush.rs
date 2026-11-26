//! Painted brush masks for the dust tools (ui spec §5f; software dust spec §4b;
//! infrared dust removal spec §6.5).
//!
//! A mask is a list of round stamps in frame-local normalised coordinates, applied in
//! order: a paint stamp adds its disc to the painted area, an erase stamp removes it.
//! Overlaps never count twice; a pixel is either painted or not.
//!
//! What the painted area means depends on the [`BrushMode`]:
//! - [`BrushMode::Clean`]: the filter may change pixels only inside the painted area;
//! - [`BrushMode::Ignore`]: the filter may change pixels only outside it;
//! - [`BrushMode::Focus`]: the filter runs normally everywhere, and runs a higher-sensitivity
//!   pass (relaxing texture/edge penalties) inside the painted area.
//!
//! A mask with nothing painted anywhere on the frame places no restriction: the filter
//! works on the whole frame, as it does without a brush. That is decided on the whole
//! frame by the caller ([`BrushMask::paints_anything`]), not on the part being processed:
//! a zoomed preview of an unpainted corner of a Clean mask must change nothing.

/// What the painted area of a dust brush means.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum BrushMode {
    /// Look for dust and scratches only inside the painted area.
    #[default]
    Clean,
    /// Look for dust everywhere normally, plus a high-sensitivity pass inside the painted area.
    Focus,
    /// Look for them everywhere except the painted area.
    Ignore,
}

/// One round stamp: centre `(u, v)` in `0..1` of the frame, radius as a fraction of the
/// frame's shorter side in pixels, and whether it erases.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Stamp {
    pub at: [f32; 2],
    pub radius: f32,
    pub erase: bool,
}

/// A painted mask and what it means.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct BrushMask {
    pub mode: BrushMode,
    pub stamps: Vec<Stamp>,
}

impl BrushMask {
    /// The painted area on a `w × h` image: `true` where painted. Pixel `(x, y)` is
    /// covered by a stamp when its centre `(x + ½, y + ½)` lies within the stamp's radius
    /// (at least ½ px), and the pixel containing the stamp's centre is always covered, so a
    /// one-pixel brush paints exactly one pixel. Stamps apply in order.
    pub fn painted(&self, w: usize, h: usize) -> Vec<bool> {
        let mut out = vec![false; w * h];
        if w == 0 || h == 0 {
            return out;
        }
        let (wf, hf) = (w as f32, h as f32);
        let short = wf.min(hf);
        for s in &self.stamps {
            let (cx, cy) = (s.at[0] * wf, s.at[1] * hf);
            let r = (s.radius * short).max(0.5);
            let r2 = r * r;
            if cx >= 0.0 && cy >= 0.0 && (cx as usize) < w && (cy as usize) < h {
                out[cy as usize * w + cx as usize] = !s.erase;
            }
            let x0 = ((cx - r).floor().max(0.0)) as usize;
            let y0 = ((cy - r).floor().max(0.0)) as usize;
            let x1 = ((cx + r).ceil().max(0.0) as usize).min(w);
            let y1 = ((cy + r).ceil().max(0.0) as usize).min(h);
            for y in y0..y1 {
                let dy = y as f32 + 0.5 - cy;
                for x in x0..x1 {
                    let dx = x as f32 + 0.5 - cx;
                    if dx * dx + dy * dy <= r2 {
                        out[y * w + x] = !s.erase;
                    }
                }
            }
        }
        out
    }

    /// True when any pixel of a `w × h` frame is left painted.
    pub fn paints_anything(&self, w: usize, h: usize) -> bool {
        self.stamps.iter().any(|s| !s.erase) && self.painted(w, h).iter().any(|&v| v)
    }

    /// Where the filter may change pixels on a `w × h` image, or `None` when the mask has
    /// no stamps or is in [`BrushMode::Focus`] (which adds detections rather than restricting).
    pub fn allowed(&self, w: usize, h: usize) -> Option<Vec<bool>> {
        if self.stamps.is_empty() || self.mode == BrushMode::Focus {
            return None;
        }
        let mut p = self.painted(w, h);
        if self.mode == BrushMode::Ignore {
            p.iter_mut().for_each(|v| *v = !*v);
        }
        Some(p)
    }

    /// Painted pixels for [`BrushMode::Focus`], or `None` for other modes / empty masks.
    pub fn focus(&self, w: usize, h: usize) -> Option<Vec<bool>> {
        if self.stamps.is_empty() || self.mode != BrushMode::Focus {
            return None;
        }
        Some(self.painted(w, h))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stamp(u: f32, v: f32, r: f32, erase: bool) -> Stamp {
        Stamp {
            at: [u, v],
            radius: r,
            erase,
        }
    }

    #[test]
    fn empty_or_fully_erased_mask_paints_nothing() {
        let mut m = BrushMask::default();
        assert!(m.allowed(10, 10).is_none());
        assert!(!m.paints_anything(10, 10));
        m.stamps.push(stamp(0.5, 0.5, 0.2, false));
        assert!(m.paints_anything(10, 10));
        m.stamps.push(stamp(0.5, 0.5, 0.3, true));
        assert!(!m.paints_anything(10, 10));
    }

    #[test]
    fn clean_allows_inside_and_ignore_outside() {
        let mut m = BrushMask {
            mode: BrushMode::Clean,
            stamps: vec![stamp(0.5, 0.5, 0.2, false)],
        };
        let a = m.allowed(10, 10).unwrap();
        assert!(a[5 * 10 + 5] && !a[0]);
        m.mode = BrushMode::Ignore;
        let a = m.allowed(10, 10).unwrap();
        assert!(!a[5 * 10 + 5] && a[0]);
    }

    #[test]
    fn a_one_pixel_brush_paints_one_pixel() {
        // radius ½ px on a 100 × 100 image, centre inside pixel (40, 60)
        let m = BrushMask {
            mode: BrushMode::Clean,
            stamps: vec![stamp(0.405, 0.605, 0.005, false)],
        };
        let p = m.painted(100, 100);
        assert_eq!(p.iter().filter(|&&v| v).count(), 1);
        assert!(p[60 * 100 + 40]);
    }

    #[test]
    fn overlaps_do_not_stack_and_erase_cuts_holes() {
        let m = BrushMask {
            mode: BrushMode::Clean,
            stamps: vec![
                stamp(0.5, 0.5, 0.3, false),
                stamp(0.5, 0.5, 0.3, false),
                stamp(0.5, 0.5, 0.1, true),
            ],
        };
        let p = m.painted(20, 20);
        assert!(!p[10 * 20 + 10], "erased centre");
        assert!(p[10 * 20 + 15], "ring still painted");
    }
}
