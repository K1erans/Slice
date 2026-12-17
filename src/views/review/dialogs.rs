//! Review dialogs: Open PR (paste a link), Submit review (Comment / Approve /
//! Request changes, summary, suggestion, "Don't post, just print it"),
//! Regenerate (instructions). Also the PR evidence toggle.
//!
//! Ported from guided-review `src/web/pr.tsx` (OpenPullRequestDialog,
//! SubmitReviewDialog), `src/web/App.tsx` (RegenerateDialog),
//! `src/web/PrEvidence.tsx` and `src/core/pr-evidence.ts`.
//!
//! OWNER: dialogs/memory agent.

use rune::{El, TextEdit, Tx};
use rune_kit::Kit;

use crate::guide::{Review, ReviewAction, ReviewStatus, ReviewTarget};
use crate::state::*;

pub mod evidence;
mod github;
mod open_pr;
pub mod posted;
mod regenerate;
pub mod send;
mod submit;

#[cfg(test)]
use open_pr::parse_pr_link;
pub use open_pr::{LinkForm, pr_link_form, recent_prs};
pub(super) use submit::record_post;

/// How long the mock "Posting…" takes.
const POST_SECS: f64 = 1.0;

/// Which review dialog is open.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Open {
    #[default]
    None,
    /// "Open a pull request".
    OpenPr,
    /// "Post your review to GitHub".
    Submit,
    /// "Regenerate the guide".
    Regenerate,
}

#[derive(Default)]
pub struct DialogsUi {
    pub open: Open,

    // Open PR
    pub pr_link: TextEdit,
    pub pr_error: Option<String>,

    // Submit review
    pub action: Option<ReviewAction>,
    pub summary: TextEdit,
    /// Mock post in flight: completes at this clock time (see [`poll`]).
    pub posting: Option<f64>,
    /// A real guide's review on its way to GitHub: its decision and how many inline
    /// comments it carries (see [`github::poll`]).
    pub sending: Option<(ReviewAction, usize)>,
    /// That post's worker and what it records once through (see [`github::poll`]).
    flight: Option<github::Flight>,
    /// Why some edits of the last post weren't sent (their GitHub ids are unknown), while the
    /// rest went out.
    pub held: Option<String>,
    /// Clock at the last poll: "posted 4 min ago" is read against it.
    pub now: f64,
    /// When that age next reads differently (see [`posted::tick`]).
    age_wake: Option<f64>,

    // Regenerate
    pub instructions: TextEdit,
}

/// Push whichever review dialog is open.
pub fn overlays(s: &State, k: &Kit, layer: &mut Vec<El>) {
    match s.review_ui.dialogs.open {
        Open::None => {}
        Open::OpenPr => open_pr::dialog(s, k, layer),
        Open::Submit => submit::dialog(s, k, layer),
        Open::Regenerate => regenerate::dialog(s, k, layer),
    }
    send::dialog(s, k, layer);
}

/// The PR body's Evidence section and screenshots, when it has one.
pub fn evidence_of(s: &State) -> Option<evidence::PrEvidence> {
    evidence::of(s)
}

/// The Briefing's "PR evidence" tab.
pub fn pr_evidence_column(s: &State, k: &Kit) -> Option<El> {
    evidence::column(s, k)
}

/// Open the submit dialog on `action` (PR reviews). Local reviews have no
/// dialog: they print straight away.
pub fn open_submit(s: &mut State, action: ReviewAction, tx: &mut Tx) {
    let Some(r) = s.review.as_ref() else { return };
    let ReviewTarget::PullRequest(n) = r.target else {
        let comments = r.total_comments();
        if let Some(r) = s.review.as_mut() {
            r.submitted = Some(crate::guide::Submitted::Printed { approved: action == ReviewAction::Approve, comments });
        }
        return;
    };
    let own = match github::pr(s) {
        Some(n) => github::own(s, n),
        None => s.pull_requests.iter().any(|p| p.number == n && p.mine),
    };
    let summary = submit::default_summary(r);
    let ui = &mut s.review_ui.dialogs;
    ui.action = Some(if own { ReviewAction::Comment } else { action });
    ui.summary = TextEdit::new(summary);
    ui.posting = None;
    ui.open = Open::Submit;
    let _ = tx;
}

/// The submit dialog's post button: the open review's post with the decision picked.
pub fn post(s: &mut State, tx: &mut Tx) {
    submit::post(s, tx);
}

/// Open the Regenerate dialog (instructions).
pub fn open_regenerate(s: &mut State) {
    let current = s.review.as_ref().map(|r| r.instructions.clone()).unwrap_or_default();
    let ui = &mut s.review_ui.dialogs;
    ui.instructions = TextEdit::new(current);
    ui.open = Open::Regenerate;
}

/// Open the "Open a pull request" dialog.
pub fn open_pr_dialog(s: &mut State) {
    let ui = &mut s.review_ui.dialogs;
    ui.pr_link = TextEdit::default();
    ui.pr_error = None;
    ui.open = Open::OpenPr;
}

/// Close whichever dialog is open (not while posting).
pub fn close(s: &mut State) {
    let ui = &mut s.review_ui.dialogs;
    if ui.posting.is_some() || ui.sending.is_some() {
        return;
    }
    ui.open = Open::None;
}

/// Completes the mock "Posting…" when due. The lead wires this into
/// `state::poll` (or `review::poll`). Returns true when it changed state.
pub fn poll(s: &mut State, now: f64, tx: &mut Tx) -> bool {
    let aged = posted::tick(s, now, tx) | github::poll(s, now, tx);
    match s.review_ui.dialogs.posting {
        Some(due) if now >= due => {
            submit::finish_post(s, tx);
            true
        }
        _ => aged,
    }
}

// ---------------------------------------------------------------------------
// Scenes (`app::SCENES`, "review dialogs + memory")

/// A Ready review of PR #1482 from `mock_guide`, on Route::Review.
pub fn ready_1482(s: &mut State) {
    use crate::mock_guide as mg;
    let guide = mg::pr_1482_guide();
    let mut r = Review::new(ReviewTarget::PullRequest(1482), mg::pr_1482_files());
    r.status = ReviewStatus::Ready;
    r.reviewed = vec![false; guide.sections.len()];
    r.quiz_answers = vec![None; guide.whiteboard.as_ref().map_or(0, |w| w.quiz.len())];
    r.guide = Some(guide);
    r.carry_over = mg::pr_1482_carry_over();
    r.round_at = "2 days ago".into();
    r.stack = Some(mg::pr_1482_stack());
    s.review = Some(r);
    s.selected_pr = Some(1482);
    s.route = Route::Review;
    s.review_ui.frame = Default::default();
}

pub fn scene_open_pr(s: &mut State) {
    ready_1482(s);
    open_pr_dialog(s);
}

pub fn scene_open_pr_error(s: &mut State) {
    ready_1482(s);
    open_pr_dialog(s);
    s.review_ui.dialogs.pr_link = TextEdit::new("ledger refunds");
    s.review_ui.dialogs.pr_error = open_pr::check(&s.review_ui.dialogs.pr_link.text).err();
}

fn with_comments(s: &mut State, blocking: bool) {
    use crate::guide::{GlobalComment, LineComment, SectionComment, Severity, Side};
    use crate::mock_guide as mg;
    let r = s.review.as_mut().expect("ready review");
    r.line_comments.push(LineComment {
        id: 1,
        file: mg::CLIENT.into(),
        side: Side::Additions,
        start: 30,
        end: 30,
        text: "Refunds can take longer than 5 s on big batches; give them their own timeout.".into(),
        severity: Severity::ShouldFix,
        from_last_round: false,
    });
    r.line_comments.push(LineComment {
        id: 2,
        file: mg::MIGRATION.into(),
        side: Side::Additions,
        start: 6,
        end: 6,
        text: "Keep the table for one release as a safety net.".into(),
        severity: if blocking { Severity::Blocking } else { Severity::Nit },
        from_last_round: false,
    });
    r.section_comments.push(SectionComment {
        id: 3,
        section: 0,
        text: "The idempotency key story is clear, thanks.".into(),
        severity: Severity::Nit,
    });
    r.global_comments.push(GlobalComment {
        id: 4,
        text: "Nice move overall. The ledger is the right source of truth.".into(),
        severity: Severity::ShouldFix,
    });
    if blocking {
        r.global_comments.push(GlobalComment {
            id: 5,
            text: "Don't drop the refunds table in the same deploy as the backfill.".into(),
            severity: Severity::Blocking,
        });
    }
}

fn scene_with_submit(s: &mut State, blocking: bool, action: ReviewAction) {
    ready_1482(s);
    with_comments(s, blocking);
    let mut tx = Tx::default();
    open_submit(s, action, &mut tx);
}

pub fn scene_submit(s: &mut State) {
    scene_with_submit(s, false, ReviewAction::Comment);
}

pub fn scene_submit_request_changes(s: &mut State) {
    scene_with_submit(s, true, ReviewAction::RequestChanges);
}

pub fn scene_submit_posting(s: &mut State) {
    scene_with_submit(s, false, ReviewAction::Comment);
    // Far enough out that a settled snapshot still shows "Posting…".
    s.review_ui.dialogs.posting = Some(1.0e9);
}

/// PR #1482 with its four comments posted as a Comment review four minutes
/// ago, every chapter read, on chapter 01 with its code open (so the posted
/// line and chapter comments are on show).
fn posted_1482(s: &mut State) {
    ready_1482(s);
    with_comments(s, false);
    if let Some(r) = s.review.as_mut() {
        r.reviewed.iter_mut().for_each(|x| *x = true);
    }
    record_post(s, -240.0, ReviewAction::Comment, true);
    if let Some(p) = s.pull_requests.iter_mut().find(|p| p.number == 1482) {
        p.review_requested = false;
    }
    super::deep_read::show_code(s, 0);
    super::frame::go(s, super::frame::Stop::Card(0), 0);
    // The line comments on `client.ts:30`.
    super::chapters::scene_scroll(s, "review/lc/1/row", 96.0);
}

/// Posted, nothing new since: a disabled "Posted ✓" (with "View on GitHub"),
/// the banner's "Next in stack" as the one next step, "Posted" on the cards.
pub fn scene_posted_nothing_new(s: &mut State) {
    posted_1482(s);
}

/// Posted, then two new comments and an edit of a posted one: "Post 2 new,
/// 1 edited" leads, the cards say which is which, the stack pill counts them.
pub fn scene_posted_followup(s: &mut State) {
    use crate::guide::{LineComment, SectionComment, Severity, Side};
    use crate::mock_guide as mg;
    posted_1482(s);
    let r = s.review.as_mut().expect("ready review");
    if let Some(c) = r.line_comments.iter_mut().find(|c| c.id == 1) {
        c.text = "Refunds can take longer than 5 s on big batches; give them their own 30 s timeout.".into();
    }
    r.line_comments.push(LineComment {
        id: 6,
        file: mg::CLIENT.into(),
        side: Side::Additions,
        start: 33,
        end: 33,
        text: "This retries on every 5xx. A 501 will never succeed.".into(),
        severity: Severity::ShouldFix,
        from_last_round: false,
    });
    r.section_comments.push(SectionComment {
        id: 7,
        section: 0,
        text: "Say in the description what happens to refunds in flight during the deploy.".into(),
        severity: Severity::Blocking,
    });
}

/// The submit dialog as a follow-up: only the new and the edited go out.
pub fn scene_followup_dialog(s: &mut State) {
    scene_posted_followup(s);
    let mut tx = Tx::default();
    open_submit(s, ReviewAction::Comment, &mut tx);
}

pub fn scene_regenerate(s: &mut State) {
    ready_1482(s);
    if let Some(r) = s.review.as_mut() {
        r.instructions = "Call the new module the ledger. Put the migration first.".into();
    }
    open_regenerate(s);
}

pub fn scene_pr_evidence(s: &mut State) {
    ready_1482(s);
    if let Some(r) = s.review.as_mut() {
        r.carry_over.clear();
    }
    super::frame::show_tab(s, super::frame::LeftTab::Evidence);
}

// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use rune::{App, Env, Key, KeyEvent, Mods, Runtime, Tx};

    use super::*;
    use crate::guide::Submitted;

    fn app() -> Runtime<State> {
        let mut rt = App::new(crate::spec()).headless_runtime((1440.0, 900.0), Env::new(true, 1.0));
        rt.frame(0.0);
        rt
    }

    fn run(rt: &mut Runtime<State>, secs: f64) {
        for _ in 0..(secs * 60.0).ceil() as usize {
            rt.frame(1.0 / 60.0);
        }
    }

    fn type_text(rt: &mut Runtime<State>, s: &str) {
        rt.key(KeyEvent { key: Key::Text(s.into()), mods: Mods::default() });
        run(rt, 0.1);
    }

    #[test]
    fn pr_link_parsing() {
        assert_eq!(parse_pr_link("https://github.com/acme/payments-api/pull/1482"), Ok(1482));
        assert_eq!(parse_pr_link("  https://github.com/acme/payments-api/pull/1482/files "), Ok(1482));
        assert_eq!(parse_pr_link("acme/payments-api#1479"), Ok(1479));
        assert_eq!(parse_pr_link("#1475"), Ok(1475));
        assert_eq!(parse_pr_link("1471"), Ok(1471));
        assert_eq!(parse_pr_link(""), Err("Paste a pull request link.".into()));
        let bad = Err("That is not a pull request link. It looks like https://github.com/owner/repo/pull/123".to_string());
        assert_eq!(parse_pr_link("ledger refunds"), bad);
        assert_eq!(parse_pr_link("https://github.com/acme/payments-api/issues/3"), bad);
        assert_eq!(parse_pr_link("acme#12"), bad);
        assert_eq!(parse_pr_link("#"), bad);
    }

    #[test]
    fn open_pr_dialog_opens_known_prs_and_rejects_unknown_ones() {
        let mut rt = app();
        scene_open_pr(&mut rt.state);
        run(&mut rt, 0.3);
        rt.click("review/open-pr/input");
        run(&mut rt, 0.1);
        type_text(&mut rt, "#9999");
        rt.click("review/open-pr/go");
        run(&mut rt, 0.2);
        assert_eq!(rt.state.review_ui.dialogs.pr_error.as_deref(), Some("Could not open that pull request: #9999 was not found."));
        assert_eq!(rt.state.review_ui.dialogs.open, Open::OpenPr);

        rt.click("review/open-pr/recent/1479");
        run(&mut rt, 0.2);
        assert_eq!(rt.state.review_ui.dialogs.open, Open::None);
        assert_eq!(rt.state.route, Route::Review);
    }

    #[test]
    fn posting_a_review_marks_submitted_and_clears_the_request() {
        let mut rt = app();
        scene_submit(&mut rt.state);
        run(&mut rt, 0.3);
        assert!(rt.state.pull_requests.iter().find(|p| p.number == 1482).unwrap().review_requested);

        rt.click("review/submit/actions/items/item1");
        run(&mut rt, 0.1);
        rt.click("review/submit/post");
        run(&mut rt, 0.2);
        assert!(rt.state.review_ui.dialogs.posting.is_some(), "Posting… in flight");
        assert!(rt.state.review.as_ref().unwrap().submitted.is_none());

        // The lead wires `poll`; drive it here directly.
        let mut tx = Tx::default();
        assert!(!poll(&mut rt.state, 0.0, &mut tx), "not due yet");
        assert!(poll(&mut rt.state, 1.0e12, &mut tx));

        let s = &rt.state;
        let r = s.review.as_ref().unwrap();
        assert_eq!(r.submitted, Some(Submitted::Posted { action: ReviewAction::Approve, inline: 2 }));
        assert!(!s.pull_requests.iter().find(|p| p.number == 1482).unwrap().review_requested);
        assert!(r.stack.as_ref().unwrap().iter().find(|l| l.number == 1482).unwrap().posted);
        assert_eq!(s.review_ui.dialogs.open, Open::None);
        assert!(s.review_ui.dialogs.posting.is_none());
        assert!(!s.toasts.is_empty());
    }

    /// Post the open submit dialog and let the mock post land.
    fn post_now(rt: &mut Runtime<State>) {
        rt.click("review/submit/post");
        run(rt, 0.2);
        assert!(rt.state.review_ui.dialogs.posting.is_some(), "Posting… in flight");
        let mut tx = Tx::default();
        assert!(poll(&mut rt.state, 1.0e12, &mut tx));
    }

    fn sent(rt: &Runtime<State>, post: usize) -> Vec<(u64, bool)> {
        rt.state.review.as_ref().unwrap().posted[post].comments.iter().map(|c| (c.id, c.update)).collect()
    }

    #[test]
    fn a_follow_up_sends_only_what_is_new_or_edited() {
        use crate::guide::{CommentKind, GlobalComment, PostMark, Severity, Unsent};
        let mut rt = app();
        scene_submit(&mut rt.state);
        run(&mut rt, 0.3);
        post_now(&mut rt);
        assert_eq!(sent(&rt, 0), vec![(1, false), (2, false), (3, false), (4, false)], "the first review sends all four");
        let r = rt.state.review.as_ref().unwrap();
        assert_eq!(r.unsent(), Unsent::default(), "nothing is left to send");
        assert!(r.outgoing().is_empty());

        // Write one more, edit a posted one, and delete another posted one.
        rt.update(|s, _| {
            let r = s.review.as_mut().unwrap();
            r.global_comments.push(GlobalComment { id: 9, text: "Also: add a runbook entry.".into(), severity: Severity::Nit });
            r.line_comments[0].text.push_str(" 30 s would do.");
            r.section_comments.clear();
        });
        let r = rt.state.review.as_ref().unwrap();
        assert_eq!(r.unsent(), Unsent { new: 1, edited: 1 }, "a deleted posted comment is not something new");
        assert_eq!(r.post_mark(1, &r.line_comments[0].text, r.line_comments[0].severity), PostMark::Edited);
        assert_eq!(r.post_mark(2, &r.line_comments[1].text, r.line_comments[1].severity), PostMark::Posted);
        assert_eq!(r.post_mark(9, "Also: add a runbook entry.", Severity::Nit), PostMark::Unsent);

        // The follow-up dialog: only the new global comment is in the summary.
        rt.update(|s, tx| open_submit(s, ReviewAction::Comment, tx));
        run(&mut rt, 0.3);
        assert!(rt.find("review/submit/follow-up").is_some(), "it says it is a follow-up");
        assert_eq!(rt.state.review_ui.dialogs.summary.text, "**Nit:** Also: add a runbook entry.");
        // The decision can change in a follow-up.
        rt.click("review/submit/actions/items/item2");
        run(&mut rt, 0.1);
        assert_eq!(rt.state.review_ui.dialogs.action, Some(ReviewAction::RequestChanges));
        post_now(&mut rt);

        let r = rt.state.review.as_ref().unwrap();
        assert_eq!(r.posted.len(), 2);
        assert_eq!(sent(&rt, 1), vec![(1, true), (9, false)], "the edit as an update, the new one, and nothing already posted");
        assert_eq!(r.posted[1].comments[0].kind, CommentKind::Line);
        assert_eq!(r.posted[1].action, ReviewAction::RequestChanges);
        assert_eq!(r.last_sent(1).unwrap().text, r.line_comments[0].text, "the pull request has the edit now");
        assert_eq!(r.unsent(), Unsent::default());
        assert_eq!(r.submitted, Some(Submitted::Posted { action: ReviewAction::RequestChanges, inline: 1 }));
        let pr = rt.state.pull_requests.iter().find(|p| p.number == 1482).unwrap();
        let mine: Vec<&str> = pr.comments.iter().rev().take(2).map(|c| c.body.as_str()).collect();
        assert_eq!(mine[0], "**Nit:** Also: add a runbook entry.", "each post is one review on the pull request");
    }

    #[test]
    fn an_edit_is_seen_in_text_or_severity_and_undone_by_putting_it_back() {
        use crate::guide::{PostMark, Severity};
        let mut s = State::new();
        scene_posted_nothing_new(&mut s);
        let mark = |s: &State| {
            let r = s.review.as_ref().unwrap();
            let c = &r.line_comments[0];
            r.post_mark(c.id, &c.text, c.severity)
        };
        assert_eq!(mark(&s), PostMark::Posted);
        let original = s.review.as_ref().unwrap().line_comments[0].text.clone();
        s.review.as_mut().unwrap().line_comments[0].text = "Something else.".into();
        assert_eq!(mark(&s), PostMark::Edited, "its text changed");
        s.review.as_mut().unwrap().line_comments[0].text = format!("  {original}\n");
        assert_eq!(mark(&s), PostMark::Posted, "put back (whitespace aside), it is as posted");
        s.review.as_mut().unwrap().line_comments[0].severity = Severity::Blocking;
        assert_eq!(mark(&s), PostMark::Edited, "a new severity is an edit too");
    }

    #[test]
    fn posted_comments_are_marked_on_their_cards() {
        // A tall window, so chapter 01's code and its comments are all on screen.
        let mut rt = App::new(crate::spec()).headless_runtime((1440.0, 3200.0), Env::new(true, 1.0));
        rt.update(|s, _| {
            scene_posted_followup(s);
            s.review_ui.chapters.scroll_to = None;
        });
        run(&mut rt, 0.3);
        // The edited posted line comment, a new one, the posted chapter comment, a new one.
        assert!(rt.find("review/lc/1/edited").is_some(), "Edited since posting");
        assert!(rt.find("review/lc/1/posted").is_none());
        assert!(rt.find("review/lc/6").is_some() && rt.find("review/lc/6/posted").is_none(), "a new comment has no mark");
        assert!(rt.find("review/sc/3/posted").is_some(), "Posted");
        assert!(rt.find("review/sc/7").is_some() && rt.find("review/sc/7/posted").is_none());
        assert_eq!(posted::card_key(crate::guide::CommentKind::Global, 4), "review/gc/4");

        // The global comment, on the Briefing's Global comment tab.
        rt.update(|s, _| {
            super::super::frame::go(s, super::super::frame::Stop::Briefing, 0);
            super::super::frame::show_tab(s, super::super::frame::LeftTab::Global);
        });
        run(&mut rt, 0.3);
        assert!(rt.find("review/gc/4/posted").is_some(), "the posted global comment");
    }

    #[test]
    fn a_summary_left_empty_does_not_send_the_global_comments() {
        let mut rt = app();
        scene_submit(&mut rt.state);
        run(&mut rt, 0.3);
        rt.update(|s, _| s.review_ui.dialogs.summary = TextEdit::new(""));
        run(&mut rt, 0.1);
        post_now(&mut rt);
        assert_eq!(sent(&rt, 0), vec![(1, false), (2, false), (3, false)]);
        let r = rt.state.review.as_ref().unwrap();
        assert_eq!(r.unsent(), crate::guide::Unsent { new: 1, edited: 0 }, "the global comment is still to post");
    }

    #[test]
    fn approving_twice_with_nothing_new_is_not_a_post() {
        let mut rt = app();
        scene_posted_nothing_new(&mut rt.state);
        rt.update(|s, tx| open_submit(s, ReviewAction::Approve, tx));
        run(&mut rt, 0.3);
        post_now(&mut rt);
        assert_eq!(rt.state.review.as_ref().unwrap().posted.len(), 2, "Comment → Approve is a follow-up with no comments");
        assert!(sent(&rt, 1).is_empty());
        rt.update(|s, tx| open_submit(s, ReviewAction::Approve, tx));
        run(&mut rt, 0.3);
        rt.click("review/submit/post");
        run(&mut rt, 0.2);
        assert!(rt.state.review_ui.dialogs.posting.is_none(), "already approved, nothing new: the button is off");
    }

    #[test]
    fn the_posted_age_follows_the_clock() {
        let mut s = State::new();
        scene_posted_nothing_new(&mut s);
        let mut tx = Tx::default();
        assert!(!poll(&mut s, 10.0, &mut tx));
        let age = |s: &State| posted::posted_ago(s, s.review.as_ref().unwrap()).unwrap();
        assert_eq!(age(&s), "4 min ago");
        assert!(!poll(&mut s, 30.0, &mut tx), "the minute has not turned");
        assert!(poll(&mut s, 60.5, &mut tx), "it has now: redraw");
        assert_eq!(age(&s), "5 min ago");
    }

    #[test]
    fn print_only_marks_printed() {
        let mut rt = app();
        scene_submit(&mut rt.state);
        run(&mut rt, 0.3);
        rt.click("review/submit/print");
        run(&mut rt, 0.2);
        let r = rt.state.review.as_ref().unwrap();
        assert_eq!(r.submitted, Some(Submitted::Printed { approved: false, comments: 4 }));
        assert!(rt.state.pull_requests.iter().find(|p| p.number == 1482).unwrap().review_requested);
    }

    #[test]
    fn summary_is_prefilled_with_global_comments() {
        let mut s = State::new();
        scene_submit_request_changes(&mut s);
        let text = &s.review_ui.dialogs.summary.text;
        assert!(text.starts_with("Nice move overall."), "should-fix has no prefix: {text}");
        assert!(text.contains("\n\n**Blocking:** Don't drop"), "{text}");
        assert_eq!(s.review.as_ref().unwrap().suggested_action().0, ReviewAction::RequestChanges);
    }

    #[test]
    fn own_pr_cannot_be_approved() {
        let mut s = State::new();
        ready_1482(&mut s);
        s.pull_requests.iter_mut().find(|p| p.number == 1482).unwrap().mine = true;
        let mut tx = Tx::default();
        open_submit(&mut s, ReviewAction::Approve, &mut tx);
        assert_eq!(s.review_ui.dialogs.action, Some(ReviewAction::Comment));
    }

    #[test]
    fn regenerate_keeps_instructions_and_restarts() {
        let mut s = State::new();
        ready_1482(&mut s);
        with_comments(&mut s, false);
        open_regenerate(&mut s);
        s.review_ui.dialogs.instructions = TextEdit::new("Put the migration first.");
        let mut tx = Tx::default();
        regenerate::confirm(&mut s, &mut tx);
        let r = s.review.as_ref().unwrap();
        assert_eq!(r.instructions, "Put the migration first.");
        assert_eq!(r.total_comments(), 4, "comments stay");
        assert_eq!(s.route, Route::Review);
        assert_eq!(s.review_ui.dialogs.open, Open::None);
        assert!(r.guide.is_none() || !matches!(r.status, ReviewStatus::Ready), "generating again");
    }

    #[test]
    fn evidence_is_parsed_from_the_pr_body() {
        let ev = evidence::extract(
            "Intro\n\n## Evidence\n\nBefore: x\nAfter: y\n\n![after](https://img/a.png)\n\n## Notes\n\nmore",
        )
        .unwrap();
        assert_eq!(ev.text, "Before: x\nAfter: y");
        assert_eq!(ev.images, vec![("https://img/a.png".to_string(), "after".to_string())]);
        assert!(evidence::extract("No evidence here.").is_none());
    }
}
