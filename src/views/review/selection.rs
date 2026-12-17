//! Where the reader is in a review, shared by every mode that shows it: the guided frame
//! (its stop, the full diff and the line composer), and a connected pull request's Files tab
//! (`focus_file` and its line composer). A mode writes it as the reader leaves and reads it as
//! it opens, so switching Guided ↔ Diff keeps the file, the chapter and the open comment.
//!
//! The composer's text is not copied here: the one open composer moves between the frame and
//! the Files tab, so a draft is never in two places.

use crate::guide::{Review, ReviewTarget, Side};
use crate::state::State;

use super::chapters::{self, Draft};
use super::frame::{self, Stop};

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Selection {
    pub target: Option<ReviewTarget>,
    pub revision: Option<crate::jobs::Revision>,
    pub file: Option<String>,
    pub chapter: Option<usize>,
    /// The comment being written or opened: a guide comment id, or the open line composer's lines.
    pub comment: Option<Focus>,
    /// `file` was picked in another mode since the frame was left: the frame scrolls to it.
    pub reveal: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Focus {
    Comment(u64),
    Lines {
        file: String,
        side: Side,
        start: u32,
        end: u32,
    },
}

impl Selection {
    /// The selection belongs to this review (a selection left by another target is ignored).
    fn of(&self, r: &Review) -> bool {
        self.target.as_ref() == Some(&r.target)
            && (self.revision.is_none()
                || self.revision == r.real.as_ref().map(|g| g.revision.clone()))
    }
}

/// Start a selection for the review on show, keeping what was picked on the same target.
fn begin(s: &mut State) -> Option<&mut Selection> {
    let r = s.review.as_ref()?;
    let revision = r.real.as_ref().map(|g| g.revision.clone());
    let sel = &mut s.review_ui.selection;
    if !sel.of(r) {
        *sel = Selection {
            target: Some(r.target.clone()),
            revision,
            ..Selection::default()
        };
    } else {
        sel.revision = revision;
    }
    Some(sel)
}

/// The paths of chapter card `ci`, in the guide's order.
fn files_of(s: &State, ci: usize) -> Vec<String> {
    let Some(g) = s.review.as_ref().and_then(|r| r.guide.as_ref()) else {
        return Vec::new();
    };
    chapters::card_files(g, ci)
        .into_iter()
        .map(|(path, _)| path)
        .collect()
}

/// The reader leaves the frame: note its chapter, the file it is on (the open comment's, the
/// one picked earlier while it is in this chapter, else the chapter's first) and the comment.
pub fn note_frame(s: &mut State) {
    let (stop, _) = frame::current(s);
    let draft = s.review_ui.chapters.draft.clone();
    let chapter = match stop {
        Stop::Card(ci) => Some(ci),
        Stop::Briefing => None,
    };
    let files = chapter.map(|ci| files_of(s, ci)).unwrap_or_default();
    let Some(sel) = begin(s) else { return };
    sel.chapter = chapter;
    sel.reveal = false;
    sel.comment = draft.as_ref().map(|d| match d.editing {
        Some(id) => Focus::Comment(id),
        None => Focus::Lines {
            file: d.file.clone(),
            side: d.side,
            start: d.start,
            end: d.end,
        },
    });
    if let Some(d) = draft {
        sel.file = Some(d.file);
    } else if chapter.is_some() && !sel.file.as_ref().is_some_and(|f| files.contains(f)) {
        sel.file = files.first().cloned();
    }
}

/// The reader picked a file in another mode (the Files tab's list).
pub fn pick_file(s: &mut State, target: &ReviewTarget, path: &str) {
    let sel = &mut s.review_ui.selection;
    if sel.target.as_ref() != Some(target) {
        *sel = Selection {
            target: Some(target.clone()),
            ..Selection::default()
        };
    }
    sel.reveal |= sel.file.as_deref() != Some(path);
    sel.file = Some(path.to_owned());
}

/// Another mode's open line composer (or none) as the selected comment.
pub fn pick_lines(s: &mut State, target: &ReviewTarget, lines: Option<Focus>) {
    if let Some(Focus::Lines { file, .. }) = &lines {
        pick_file(s, target, &file.clone());
    }
    if s.review_ui.selection.target.as_ref() == Some(target) {
        s.review_ui.selection.comment = lines;
    }
}

/// The frame opens: land on the chapter holding the selected file (the current one when it
/// does), scroll to that file when it was picked elsewhere, and reopen the comment that was
/// being written (unless a guide comment's edit is still open there).
pub fn open_frame(s: &mut State) {
    let Some(r) = s.review.as_ref() else { return };
    if !s.review_ui.selection.of(r) || r.guide.is_none() {
        return;
    }
    let reveal = std::mem::take(&mut s.review_ui.selection.reveal);
    let sel = s.review_ui.selection.clone();
    if let Some(file) = &sel.file {
        let (stop, _) = frame::current(s);
        let here = matches!(stop, Stop::Card(ci) if files_of(s, ci).contains(file));
        let cards = r
            .guide
            .as_ref()
            .map(chapters::card_list)
            .unwrap_or_default();
        let holder = sel
            .chapter
            .filter(|ci| files_of(s, *ci).contains(file))
            .or_else(|| cards.into_iter().find(|ci| files_of(s, *ci).contains(file)));
        if let Some(ci) = holder.filter(|_| !here) {
            frame::go_stop(s, Stop::Card(ci));
        }
        let fi = s
            .review
            .as_ref()
            .and_then(|r| r.files.iter().position(|f| &f.path == file));
        if let Some(fi) = fi.filter(|_| reveal) {
            s.review_ui.chapters.scroll_to = Some((chapters::file_key(fi), 0.0));
        }
    }
    match sel.comment {
        Some(Focus::Comment(id)) if s.review_ui.chapters.draft.is_none() => {
            chapters::lines::edit_line_comment(s, id)
        }
        Some(Focus::Lines {
            file,
            side,
            start,
            end,
        }) if s.review_ui.chapters.draft.is_none() => {
            let pr =
                s.prs_ui.line_draft.as_ref().filter(|d| {
                    d.file == file && d.side == side && d.start == start && d.end == end
                });
            if pr.is_some() {
                let ui = &mut s.review_ui.chapters;
                ui.draft = Some(Draft {
                    file,
                    side,
                    start,
                    end,
                    editing: None,
                });
                ui.draft_text = std::mem::take(&mut s.prs_ui.line_text);
                ui.draft_text.focused = true;
                s.prs_ui.line_draft = None;
            }
        }
        _ => {}
    }
}

/// The new line comment being written in the frame, taken out so another mode can hold it.
pub fn take_draft(s: &mut State) -> Option<(Draft, rune::TextEdit)> {
    let ui = &mut s.review_ui.chapters;
    if ui.draft.as_ref()?.editing.is_some() {
        return None;
    }
    let d = ui.draft.take()?;
    Some((d, std::mem::take(&mut ui.draft_text)))
}

// ---------------------------------------------------------------------------
// Scenes

/// A real guide on local changes in the paired layout: chapter 2 beside the full diff, with a
/// line comment being written.
pub fn scene_local_paired(s: &mut State) {
    super::job::scene_summary(s);
    super::briefing::sample::ready(s, ReviewTarget::LocalChanges, None);
    if let Some(x) = s.review_ui.real.as_mut()
        && let super::job::Phase::Idle(g) =
            std::mem::replace(&mut x.phase, super::job::Phase::Unreadable(String::new()))
    {
        x.phase = super::job::Phase::Ready(g);
    }
    full_diff_on(s, 1);
    s.review_ui.chapters.draft = Some(Draft {
        file: super::briefing::sample::SESSION.into(),
        side: Side::Additions,
        start: 2,
        end: 4,
        editing: None,
    });
    s.review_ui.chapters.draft_text =
        rune::TextEdit::new("Does a session mid-request survive this?");
}

/// A connected PR's guide in the paired layout: the PR tabs in the header, chapter 2 beside the
/// full diff.
pub fn scene_pr_paired(s: &mut State) {
    super::job::scene_pr_ready(s);
    full_diff_on(s, 1);
}

fn full_diff_on(s: &mut State, ci: usize) {
    frame::go(s, Stop::Card(ci), 0);
    s.review_ui.frame.show_steps = Some(false);
}
