//! Undo / Redo for the per-frame editing state (Edit ▸ Undo Ctrl+Z, Redo Ctrl+Y; ui-layout
//! spec §3a). Our own design: the spec covers only the menu items.
//!
//! The app reports its state once per UI frame ([`History::observe`]). A step is recorded
//! when the state has changed **and settled**:
//! - nothing is recorded while an edit is in progress (a mouse button held, e.g. dragging a
//!   slider or a frame edge, or a text box focused), so one drag or one typed value is one
//!   step;
//! - a change with no user input since the last step (results computed by the app itself,
//!   such as automatic negative levels) moves the baseline without adding a step, so Undo
//!   never lands on a half-updated state;
//! - loading a different image starts a fresh history ([`History::reset`]).

use crate::state::{Frame, Orientation};

/// Most steps kept; the oldest are dropped first.
const LIMIT: usize = 100;

/// Everything Undo restores: the frames with their settings, the active frame and the
/// Rot/Flip orientation.
#[derive(Debug, Clone, PartialEq)]
pub struct Snapshot {
    pub frames: Vec<Frame>,
    pub active: usize,
    pub orientation: Orientation,
}

#[derive(Debug, Default)]
pub struct History {
    /// The last settled state.
    base: Option<Snapshot>,
    undo: Vec<Snapshot>,
    redo: Vec<Snapshot>,
    /// User input arrived since `base` was recorded.
    touched: bool,
}

impl History {
    /// Forget everything; the next [`Self::observe`] sets the baseline.
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    /// Report the current state at the end of a UI frame.
    /// - `user_input`: the user pressed, released, typed or scrolled in this frame.
    /// - `editing`: an edit is still in progress (button held or a text box focused).
    pub fn observe(&mut self, now: &Snapshot, user_input: bool, editing: bool) {
        self.touched |= user_input;
        let Some(base) = &self.base else {
            self.base = Some(now.clone());
            self.touched = false;
            return;
        };
        if base == now {
            // input that changed nothing (a click on empty space) does not arm a later,
            // automatic change; app edits land in the same frame as their input
            if !user_input && !editing {
                self.touched = false;
            }
            return;
        }
        if editing {
            return;
        }
        if self.touched {
            let prev = self.base.replace(now.clone()).expect("base is set");
            self.undo.push(prev);
            if self.undo.len() > LIMIT {
                self.undo.remove(0);
            }
            self.redo.clear();
        } else {
            self.base = Some(now.clone());
        }
        self.touched = false;
    }

    /// Step back. `now` is the current state; an edit not yet recorded (still in progress)
    /// is recorded first, so it is what gets undone.
    pub fn undo(&mut self, now: &Snapshot) -> Option<Snapshot> {
        self.observe(now, true, false);
        self.touched = false;
        let prev = self.undo.pop()?;
        if let Some(cur) = self.base.replace(prev.clone()) {
            self.redo.push(cur);
        }
        Some(prev)
    }

    /// Step forward again after [`Self::undo`].
    pub fn redo(&mut self, now: &Snapshot) -> Option<Snapshot> {
        // a new edit since the undo has already cleared the redo list in `observe`
        self.observe(now, true, false);
        self.touched = false;
        let next = self.redo.pop()?;
        if let Some(cur) = self.base.replace(next.clone()) {
            self.undo.push(cur);
        }
        Some(next)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snap(x: f32) -> Snapshot {
        let mut f = Frame::default_for_area();
        f.rect[0] = x;
        Snapshot {
            frames: vec![f],
            active: 0,
            orientation: Orientation::default(),
        }
    }

    #[test]
    fn a_settled_user_edit_is_one_step() {
        let mut h = History::default();
        h.observe(&snap(0.1), false, false);
        // a drag: several frames with the button held, then release
        h.observe(&snap(0.2), true, true);
        h.observe(&snap(0.3), true, true);
        h.observe(&snap(0.4), true, false);
        assert!(h.can_undo());
        assert_eq!(h.undo(&snap(0.4)), Some(snap(0.1)));
        assert!(!h.can_undo());
        assert_eq!(h.redo(&snap(0.1)), Some(snap(0.4)));
    }

    #[test]
    fn changes_without_user_input_are_not_steps() {
        let mut h = History::default();
        h.observe(&snap(0.1), false, false);
        h.observe(&snap(0.2), false, false); // e.g. automatic levels arrived
        assert!(!h.can_undo());
        h.observe(&snap(0.3), true, false);
        // undo returns to the automatic result, not before it
        assert_eq!(h.undo(&snap(0.3)), Some(snap(0.2)));
    }

    #[test]
    fn a_new_edit_after_undo_clears_redo() {
        let mut h = History::default();
        h.observe(&snap(0.1), false, false);
        h.observe(&snap(0.2), true, false);
        h.undo(&snap(0.2));
        assert!(h.can_redo());
        h.observe(&snap(0.5), true, false);
        assert!(!h.can_redo());
        assert_eq!(h.undo(&snap(0.5)), Some(snap(0.1)));
    }

    #[test]
    fn undo_during_an_edit_records_it_first() {
        let mut h = History::default();
        h.observe(&snap(0.1), false, false);
        h.observe(&snap(0.2), true, true); // typing, box still focused
        assert_eq!(h.undo(&snap(0.2)), Some(snap(0.1)));
        assert_eq!(h.redo(&snap(0.1)), Some(snap(0.2)));
    }

    #[test]
    fn a_click_that_changes_nothing_does_not_arm_a_later_automatic_change() {
        let mut h = History::default();
        h.observe(&snap(0.1), false, false);
        h.observe(&snap(0.1), true, false); // click on empty space
        h.observe(&snap(0.1), false, false);
        h.observe(&snap(0.2), false, false); // worker result arrives later
        assert!(!h.can_undo());
    }

    #[test]
    fn history_is_capped() {
        let mut h = History::default();
        h.observe(&snap(0.0), false, false);
        for k in 1..=(LIMIT + 20) {
            h.observe(&snap(k as f32), true, false);
        }
        let mut n = 0;
        let mut cur = snap((LIMIT + 20) as f32);
        while let Some(p) = h.undo(&cur) {
            cur = p;
            n += 1;
        }
        assert_eq!(n, LIMIT);
    }
}
