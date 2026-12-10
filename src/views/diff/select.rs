//! Selecting lines in a diff's gutter, as on GitHub: press a line number and drag
//! across others (the range follows the pointer), or Shift-click to extend the range
//! already open; releasing hands the range to the page's comment flow. Escape
//! cancels a drag. The keyboard (Enter / Space on a focused line number, with Shift
//! to extend) goes the same way.
//!
//! Rows carry a [`LineHit`] (`El::data`) so a drag finds the line under the pointer
//! whatever the rows' heights (wrapped lines, comments in between).

use std::rc::Rc;

use rune::{Drag, El, Phase, Tx};

use crate::guide::Side;
use crate::state::State;

/// The line(s) a row stands for, attached to the row so a drag can read them back.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LineHit {
    /// The file (and page) the row belongs to: a drag never leaves it.
    pub scope: String,
    pub old: Option<u32>,
    pub new: Option<u32>,
}

impl LineHit {
    pub fn number(&self, side: Side) -> Option<u32> {
        match side {
            Side::Deletions => self.old,
            Side::Additions => self.new,
        }
    }
}

/// A drag in progress: the line it started on and the one under the pointer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Sel {
    pub scope: String,
    pub side: Side,
    pub anchor: u32,
    pub head: u32,
}

impl Sel {
    /// `(first, last)` line.
    pub fn range(&self) -> (u32, u32) {
        (self.anchor.min(self.head), self.anchor.max(self.head))
    }
}

/// What a press, drag or Shift-click settled on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Commit {
    pub side: Side,
    pub start: u32,
    pub end: u32,
    /// Shift was held (extend the open range).
    pub shift: bool,
}

/// The range a scope has open already (its composer's), for Shift to extend.
pub type OpenFn = Rc<dyn Fn(&State) -> Option<(Side, u32, u32)>>;
/// Where a settled range goes: the page's comment flow.
pub type CommitFn = Rc<dyn Fn(&mut State, Commit, &mut Tx)>;

/// The press that starts a selection on `line` of `side`. With Shift and a range
/// open on the same side, it extends that range from its far end.
pub fn down(open: Option<(Side, u32, u32)>, scope: &str, side: Side, line: u32, shift: bool) -> Sel {
    let anchor = match open {
        Some((s, a, b)) if shift && s == side => {
            if line >= a { a } else { b }
        }
        _ => line,
    };
    Sel { scope: scope.to_owned(), side, anchor, head: line }
}

/// The pointer over `hit`: the range follows it on the side it started on. Rows of
/// another file, or with no line on that side, leave it where it was.
pub fn over(sel: &Sel, hit: &LineHit) -> Sel {
    match hit.number(sel.side) {
        Some(n) if hit.scope == sel.scope => Sel { head: n, ..sel.clone() },
        _ => sel.clone(),
    }
}

/// The range a release settles, or `None` when the drag was cancelled.
pub fn up(sel: Option<Sel>, cancelled: bool, shift: bool) -> Option<Commit> {
    let sel = sel.filter(|_| !cancelled)?;
    let (start, end) = sel.range();
    Some(Commit { side: sel.side, start, end, shift })
}

/// Whether `line` of `side` in `scope` is inside the drag in progress: `None` when no
/// drag is on in this scope (draw the committed range instead).
pub fn live(s: &State, scope: &str, side: Side, line: u32) -> Option<bool> {
    let d = s.diff_ui.drag.as_ref().filter(|d| d.scope == scope)?;
    let (a, b) = d.range();
    Some(d.side == side && line >= a && line <= b)
}

/// Makes a line-number gutter select: pointer presses and drags through `on_drag`,
/// keyboard Enter / Space through `on_press` (a pointer press runs both; `on_press`
/// leaves it to the drag).
pub fn gutter(el: El, scope: String, side: Side, line: u32, open: OpenFn, commit: CommitFn) -> El {
    let on_key = commit.clone();
    el.on_drag(move |s: &mut State, d: &mut Drag, tx: &mut Tx| match d.phase {
        Phase::Down => {
            let shift = tx.mods().shift;
            s.diff_ui.drag = Some(down(open(s), &scope, side, line, shift));
            s.diff_ui.drag_shift = shift;
        }
        Phase::Move => {
            let [x, y] = d.window_point();
            tx.elements_at(x, y, |s: &mut State, stack, _tx: &mut Tx| {
                let Some(sel) = s.diff_ui.drag.as_ref() else { return };
                if let Some(hit) = stack.iter().find_map(|p| p.data::<LineHit>()) {
                    let next = over(sel, hit);
                    s.diff_ui.drag = Some(next);
                }
            });
        }
        Phase::Up => {
            let shift = s.diff_ui.drag_shift;
            if let Some(c) = up(s.diff_ui.drag.take(), d.cancelled(), shift) {
                commit(s, c, tx);
            }
        }
    })
    .on_press(move |s: &mut State, tx: &mut Tx| {
        if tx.press_point().is_some() {
            return;
        }
        let shift = tx.mods().shift;
        on_key(s, Commit { side, start: line, end: line, shift }, tx);
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hit(old: Option<u32>, new: Option<u32>) -> LineHit {
        LineHit { scope: "f".into(), old, new }
    }

    #[test]
    fn a_drag_follows_the_pointer_on_the_side_it_started() {
        let s = down(None, "f", Side::Additions, 20, false);
        assert_eq!(s.range(), (20, 20));
        let s = over(&s, &hit(Some(19), Some(22)));
        assert_eq!(s.range(), (20, 22), "a context line: its new-side number");
        let s = over(&s, &hit(Some(30), None));
        assert_eq!(s.range(), (20, 22), "a removed line has no new-side number: no change");
        let s = over(&s, &hit(None, Some(17)));
        assert_eq!(s.range(), (17, 20), "dragging above the start");
        let other = LineHit { scope: "g".into(), old: None, new: Some(40) };
        assert_eq!(over(&s, &other).range(), (17, 20), "another file: no change");
        assert_eq!(up(Some(s), false, false), Some(Commit { side: Side::Additions, start: 17, end: 20, shift: false }));
    }

    #[test]
    fn a_drag_on_removed_lines_keeps_to_the_old_side() {
        let s = down(None, "f", Side::Deletions, 18, false);
        let s = over(&s, &hit(Some(21), None));
        let s = over(&s, &hit(None, Some(25)));
        assert_eq!((s.side, s.range()), (Side::Deletions, (18, 21)));
    }

    #[test]
    fn escape_cancels_and_shift_extends() {
        let s = down(None, "f", Side::Additions, 5, false);
        assert_eq!(up(Some(s), true, false), None, "cancelled: nothing settles");
        // Shift-click below an open 10–12 grows it down; above, up from its far end.
        let below = down(Some((Side::Additions, 10, 12)), "f", Side::Additions, 15, true);
        assert_eq!(below.range(), (10, 15));
        let above = down(Some((Side::Additions, 10, 12)), "f", Side::Additions, 7, true);
        assert_eq!(above.range(), (7, 12));
        let other_side = down(Some((Side::Deletions, 10, 12)), "f", Side::Additions, 15, true);
        assert_eq!(other_side.range(), (15, 15), "another side starts afresh");
        let plain = down(Some((Side::Additions, 10, 12)), "f", Side::Additions, 15, false);
        assert_eq!(plain.range(), (15, 15), "no Shift: a new range");
    }
}
