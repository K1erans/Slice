//! What is already on the pull request: the "Posted" / "Edited since
//! posting" marks the comment cards show, "4 min ago", and the sentences a
//! follow-up review is described with.
//!
//! The model is in `guide.rs`: `Review::posted` is the log of posted reviews,
//! `Review::outgoing` what the next post sends (only what is new or edited),
//! `Review::post_mark` where one comment stands.

use std::cell::RefCell;
use std::collections::BTreeMap;

use rune::Tx;

use crate::guide::{CommentKind, PostMark, Review, ReviewAction, Unsent};
use crate::state::State;

/// The key of a saved comment's card. The three views that draw the cards key
/// them this way (`chapters/lines.rs`, `chapters.rs`), and the marks below are
/// looked up by it.
pub fn card_key(kind: CommentKind, id: u64) -> String {
    let tag = match kind {
        CommentKind::Line => "lc",
        CommentKind::Chapter => "sc",
        CommentKind::Global => "gc",
    };
    format!("review/{tag}/{id}")
}

/// A posted comment's mark on its card.
#[derive(Clone, Debug, PartialEq)]
pub struct CardMark {
    /// `Posted` or `Edited` (an unsent comment has no mark).
    pub mark: PostMark,
    /// When it was last sent: "4 min ago".
    pub age: String,
}

thread_local! {
    /// The open review's posted comments by card key, for the frame being
    /// built. The comment card is drawn without the state (line, chapter and
    /// global comments share it), so the frame's marks are set here first,
    /// the way `views::diff::set_display` hands the diff its settings.
    static MARKS: RefCell<BTreeMap<String, CardMark>> = const { RefCell::new(BTreeMap::new()) };
}

/// Set the marks for this frame. `review::view` calls it before drawing.
pub fn begin_frame(s: &State) {
    let mut marks = BTreeMap::new();
    if let Some(r) = s.review.as_ref().filter(|r| r.has_posted()) {
        let now = s.review_ui.dialogs.now;
        for (kind, id, text, severity) in r.comments() {
            let mark = r.post_mark(id, text, severity);
            if mark == PostMark::Unsent {
                continue;
            }
            let at = r.posted.iter().rev().find(|p| p.comment_ids().any(|x| x == id)).map_or(now, |p| p.at);
            marks.insert(card_key(kind, id), CardMark { mark, age: ago(now - at) });
        }
    }
    MARKS.with(|m| *m.borrow_mut() = marks);
}

/// The mark of the comment card keyed `key`, when its comment was posted.
pub fn card_mark(key: &str) -> Option<CardMark> {
    MARKS.with(|m| m.borrow().get(key).cloned())
}

/// "just now", "4 min ago", "2 hours ago", "3 days ago".
pub fn ago(secs: f64) -> String {
    let plural = |n: u64, unit: &str| format!("{n} {unit}{} ago", if n == 1 { "" } else { "s" });
    let mins = (secs.max(0.0) / 60.0).floor() as u64;
    match mins {
        0 => "just now".to_owned(),
        1..=59 => format!("{mins} min ago"),
        60..=1439 => plural(mins / 60, "hour"),
        _ => plural(mins / 1440, "day"),
    }
}

/// When the review's last post landed: "4 min ago".
pub fn posted_ago(s: &State, r: &Review) -> Option<String> {
    r.last_post().map(|p| ago(s.review_ui.dialogs.now - p.at))
}

/// Keep "4 min ago" true while a posted review is open: remember the clock,
/// and wake at each whole minute since the last post. Returns true when the
/// minute turned (the age reads differently now). Also keeps a real post's worker
/// polled ([`super::github::wake`]).
pub(super) fn tick(s: &mut State, now: f64, tx: &mut Tx) -> bool {
    super::github::wake(now, tx);
    let at = s.review.as_ref().and_then(|r| r.last_post()).map(|p| p.at);
    let ui = &mut s.review_ui.dialogs;
    ui.now = now;
    let Some(at) = at else {
        ui.age_wake = None;
        return false;
    };
    let turned = ui.age_wake.is_some_and(|due| now >= due);
    if ui.age_wake.is_none_or(|due| now >= due) {
        let due = at + (((now - at) / 60.0).floor() + 1.0) * 60.0;
        ui.age_wake = Some(due);
        tx.wake_at(due);
    }
    turned
}

fn plural(n: usize, word: &str) -> String {
    format!("{n} {word}{}", if n == 1 { "" } else { "s" })
}

/// "2 new comments, 1 edited", "1 new comment", "1 edited comment", "no new comments".
pub fn unsent_text(u: Unsent) -> String {
    match (u.new, u.edited) {
        (0, 0) => "no new comments".to_owned(),
        (0, e) => plural(e, "edited comment"),
        (n, 0) => plural(n, "new comment"),
        (n, e) => format!("{}, {e} edited", plural(n, "new comment")),
    }
}

/// The header button of a follow-up: "Post 2 new", "Post 1 edited", "Post 2 new, 1 edited".
pub fn follow_up_label(u: Unsent) -> String {
    match (u.new, u.edited) {
        (n, 0) => format!("Post {n} new"),
        (0, e) => format!("Post {e} edited"),
        (n, e) => format!("Post {n} new, {e} edited"),
    }
}

/// The aside every follow-up carries.
pub const NOT_RE_SENT: &str = "(already-posted comments are not re-sent)";

/// "Follow-up review on #1482 · 2 new comments, 1 edited".
pub fn follow_up_lead(number: u32, u: Unsent) -> String {
    format!("Follow-up review on #{number} · {}", unsent_text(u))
}

/// The submit dialog's line in follow-up mode: "Follow-up review on #1482 ·
/// 2 new comments, 1 edited (already-posted comments are not re-sent)".
pub fn follow_up_text(number: u32, u: Unsent) -> String {
    format!("{} {NOT_RE_SENT}", follow_up_lead(number, u))
}

/// What a follow-up does to the decision that stands: "Your decision stays
/// Approve." or "Changes your decision from Comment to Approve."
pub fn decision_text(standing: ReviewAction, picked: ReviewAction) -> String {
    match (standing, picked) {
        (ReviewAction::Comment, ReviewAction::Comment) => "Still without a decision.".to_owned(),
        // A Comment review never withdraws an approval or a block.
        (a, b) if a == b || b == ReviewAction::Comment => format!("Your decision stays {}.", a.label()),
        (a, b) => format!("Changes your decision from {} to {}.", a.label(), b.label()),
    }
}

/// The posted decision, as a sentence start: "You approved".
pub fn posted_as(a: ReviewAction) -> &'static str {
    match a {
        ReviewAction::Comment => "You commented",
        ReviewAction::Approve => "You approved",
        ReviewAction::RequestChanges => "You requested changes",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ages_read_like_the_rest_of_the_app() {
        assert_eq!(ago(-3.0), "just now");
        assert_eq!(ago(59.0), "just now");
        assert_eq!(ago(60.0), "1 min ago");
        assert_eq!(ago(4.0 * 60.0 + 20.0), "4 min ago");
        assert_eq!(ago(3600.0), "1 hour ago");
        assert_eq!(ago(3.0 * 3600.0), "3 hours ago");
        assert_eq!(ago(2.0 * 86400.0), "2 days ago");
    }

    #[test]
    fn a_follow_up_says_what_it_sends() {
        assert_eq!(
            follow_up_text(1482, Unsent { new: 2, edited: 1 }),
            "Follow-up review on #1482 · 2 new comments, 1 edited (already-posted comments are not re-sent)"
        );
        assert_eq!(unsent_text(Unsent { new: 1, edited: 0 }), "1 new comment");
        assert_eq!(unsent_text(Unsent { new: 0, edited: 2 }), "2 edited comments");
        assert_eq!(unsent_text(Unsent::default()), "no new comments");
        assert_eq!(follow_up_label(Unsent { new: 2, edited: 0 }), "Post 2 new");
        assert_eq!(follow_up_label(Unsent { new: 0, edited: 1 }), "Post 1 edited");
        assert_eq!(follow_up_label(Unsent { new: 2, edited: 1 }), "Post 2 new, 1 edited");
    }

    #[test]
    fn a_follow_up_says_what_happens_to_the_decision() {
        use ReviewAction::*;
        assert_eq!(decision_text(Comment, Comment), "Still without a decision.");
        assert_eq!(decision_text(Approve, Approve), "Your decision stays Approve.");
        assert_eq!(decision_text(Approve, Comment), "Your decision stays Approve.", "a comment doesn't withdraw an approval");
        assert_eq!(decision_text(Comment, Approve), "Changes your decision from Comment to Approve.");
        assert_eq!(decision_text(Approve, RequestChanges), "Changes your decision from Approve to Request changes.");
    }
}
