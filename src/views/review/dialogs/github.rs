//! A real guide of a connected pull request posts through that pull request's pending
//! review, the one the PR reader shows: its comments are mirrored there as they change, and
//! Post review submits that review to GitHub through the reader's own path. The demo
//! workspace (`Review::real` is `None`) keeps its mock post.

use super::submit::with_severity;
use super::{Open, record_post};
use crate::github::Inline;
use crate::guide::{PostMark, Review, ReviewAction, ReviewTarget, Side, Submitted};
use crate::state::State;
use crate::views::pull_requests::{ReviewKind, pending};
use rune::Tx;

/// The pull request the open review is a real guide of. It posts only to GitHub, never
/// through the mock, so it counts even when that PR isn't connected (posting then says why
/// it can't).
pub(super) fn pr(s: &State) -> Option<u32> {
    match s.review.as_ref()? {
        Review {
            target: ReviewTarget::PullRequest(n),
            real: Some(_),
            ..
        } => Some(*n),
        _ => None,
    }
}

/// The connected PR `n` is the reviewer's own.
pub(super) fn own(s: &State, n: u32) -> bool {
    pending::title(s, n).is_some_and(|(_, _, mine)| mine)
}

fn kind(action: ReviewAction) -> ReviewKind {
    match action {
        ReviewAction::Approve => ReviewKind::Approve,
        ReviewAction::RequestChanges => ReviewKind::RequestChanges,
        ReviewAction::Comment => ReviewKind::Comment,
    }
}

/// A chapter's name as its comments are headed: "Everything else" and "Tests" follow the
/// guide's chapters.
fn chapter(r: &Review, section: usize) -> &str {
    let sections = r.guide.as_ref().map_or(&[][..], |g| &g.sections[..]);
    match sections.get(section) {
        Some(sec) => &sec.title,
        None if section == sections.len() => "Everything else",
        None if section == sections.len() + 1 => "Tests",
        None => "Chapter",
    }
}

/// The guide's part of the review summary: its comments on the whole change, then each
/// chapter's under the chapter's name, each with its severity. Only what isn't on the pull
/// request yet.
fn body(r: &Review) -> String {
    let unsent =
        |id: u64, text: &str, severity| r.post_mark(id, text, severity) != PostMark::Posted;
    let mut parts: Vec<String> = r
        .global_comments
        .iter()
        .filter(|c| unsent(c.id, &c.text, c.severity))
        .map(|c| with_severity(&c.text, c.severity))
        .collect();
    let chapters = r
        .section_comments
        .iter()
        .filter(|c| unsent(c.id, &c.text, c.severity));
    let mut order: Vec<usize> = Vec::new();
    for c in chapters.clone() {
        if !order.contains(&c.section) {
            order.push(c.section);
        }
    }
    for section in order {
        let texts: Vec<String> = chapters
            .clone()
            .filter(|c| c.section == section)
            .map(|c| with_severity(&c.text, c.severity))
            .collect();
        parts.push(format!("**{}**\n{}", chapter(r, section), texts.join("\n")));
    }
    parts.join("\n\n")
}

/// Mirror the open real guide's unposted comments into its connected PR's pending review.
fn sync(s: &mut State) {
    let Some(n) = pr(s) else { return };
    let Some(r) = s.review.as_ref() else { return };
    let lines = r
        .line_comments
        .iter()
        .filter(|c| r.post_mark(c.id, &c.text, c.severity) != PostMark::Posted)
        .map(|c| {
            let line = Inline {
                body: with_severity(&c.text, c.severity),
                path: c.file.clone(),
                left: c.side == Side::Deletions,
                start: c.start,
                end: c.end,
            };
            (c.id, line)
        })
        .collect();
    let body = body(r);
    pending::mirror(s, n, lines, body);
}

/// Why the pending review can't be posted as `action` now, or `None` when it can.
pub(super) fn blocked(s: &State, n: u32, action: ReviewAction) -> Option<&'static str> {
    pending::blocked(s, n, kind(action))
}

/// How many inline comments the post carries: the guide's and the reader's alike.
pub(super) fn inline(s: &State, n: u32) -> usize {
    pending::inline_count(s, n)
}

/// "Post review": submit PR `n`'s pending review, with the guide's latest comments in it.
pub(super) fn post(s: &mut State, n: u32, tx: &mut Tx) {
    if s.review_ui.dialogs.sending.is_some() {
        return;
    }
    let action = s.review_ui.dialogs.action.unwrap_or(ReviewAction::Comment);
    sync(s);
    let inline = pending::inline_count(s, n);
    if pending::submit(s, n, kind(action), tx) {
        s.review_ui.dialogs.sending = Some((action, inline));
    }
}

/// Keep the pending review in step with the guide, and finish a post once GitHub answered:
/// accepted, the done screen says what went out; refused, the dialog stays with the reason.
pub(super) fn poll(s: &mut State, now: f64) -> bool {
    let mut changed = false;
    if let Some((action, inline)) = s.review_ui.dialogs.sending
        && !pending::sending(s)
    {
        s.review_ui.dialogs.sending = None;
        if s.github.error.is_none() {
            s.review_ui.dialogs.open = Open::None;
            if record_post(s, now, action, true).is_some()
                && let Some(r) = s.review.as_mut()
            {
                r.submitted = Some(Submitted::Posted { action, inline });
            }
        }
        changed = true;
    }
    sync(s);
    changed
}
