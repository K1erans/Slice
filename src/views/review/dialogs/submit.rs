//! "Post your review to GitHub" (pr.tsx `SubmitReviewDialog`): pick the
//! decision, edit the summary (your global comments), see the suggestion,
//! then post (mock "Posting…") or just print it. A real guide of a connected PR posts its
//! pending review to GitHub instead (`github.rs`), with the summary being that review's.
//!
//! A pull request can be posted to more than once. After the first review the
//! dialog is a **follow-up**: it sends only what is new or edited since
//! (`Review::outgoing`), says so, and lets the decision change. Each post is
//! recorded in `Review::posted`, so nothing goes out twice.

use rune::{El, Tx, col, row, spacer, text};
use rune_kit::{Button, ButtonVariant, Dialog, Kit, RadioGroup, RadioItem, Spinner, TextArea};

use super::{Open, POST_SECS, github, posted};
use crate::guide::{CommentKind, PostedComment, Review, ReviewAction, ReviewTarget, Severity, Submitted};
use crate::state::*;
use crate::icons;
use crate::theme::{colors, size, ty};
use crate::ui;

/// guided-review's order. The radio items are keyed `review/submit/actions/items/item{i}` in this order.
const ACTIONS: [(ReviewAction, &str); 3] = [
    (ReviewAction::Comment, "Post your comments without a decision."),
    (ReviewAction::Approve, "Post your comments and approve the PR."),
    (ReviewAction::RequestChanges, "Post your comments and block the merge until it changes."),
];

/// "**Blocking:** text" for anything but the default (comments.ts `withSeverity`).
pub(crate) fn with_severity(text: &str, severity: Severity) -> String {
    match severity {
        Severity::ShouldFix => text.trim().to_owned(),
        s => format!("**{}:** {}", s.label(), text.trim()),
    }
}

/// The summary starts as your global comments, each with its severity. In a
/// follow-up, only those not posted yet (or edited since).
pub(super) fn default_summary(r: &Review) -> String {
    r.outgoing()
        .iter()
        .filter(|c| c.kind == CommentKind::Global)
        .map(|c| with_severity(&c.text, c.severity))
        .collect::<Vec<_>>()
        .join("\n\n")
}

fn pr_number(s: &State) -> Option<u32> {
    match s.review.as_ref()?.target {
        ReviewTarget::PullRequest(n) => Some(n),
        _ => None,
    }
}

fn is_own(s: &State) -> bool {
    if let Some(n) = github::pr(s) {
        return github::own(s, n);
    }
    pr_number(s).is_some_and(|n| s.pull_requests.iter().any(|p| p.number == n && p.mine))
}

fn verb(a: ReviewAction, follow_up: bool) -> &'static str {
    match a {
        ReviewAction::Approve => "Approve PR",
        ReviewAction::RequestChanges => "Request changes",
        ReviewAction::Comment if follow_up => "Post follow-up",
        ReviewAction::Comment => "Post comments",
    }
}

fn set_action(s: &mut State, a: ReviewAction) {
    if busy(s) || (is_own(s) && a != ReviewAction::Comment) {
        return;
    }
    s.review_ui.dialogs.action = Some(a);
}

/// Why there is nothing to post, when there isn't: a Comment / Request
/// changes with nothing to send and no summary, or an approval on top of the
/// approval you already posted.
fn nothing_to_post(s: &State) -> Option<&'static str> {
    let Some(r) = s.review.as_ref() else { return Some("No review is open") };
    let a = s.review_ui.dialogs.action.unwrap_or(ReviewAction::Comment);
    if let Some(n) = github::pr(s) {
        return github::blocked(s, n, a);
    }
    let has_content =
        r.outgoing().iter().any(|c| c.kind != CommentKind::Global) || !s.review_ui.dialogs.summary.text.trim().is_empty();
    if has_content {
        return None;
    }
    match a {
        ReviewAction::Approve if r.last_post().is_some_and(|p| p.action == ReviewAction::Approve) => {
            Some("You already approved this pull request, and there is nothing new to post")
        }
        ReviewAction::Approve => None,
        _ if r.has_posted() => Some("Nothing new to post: add a comment or a summary first"),
        _ => Some("Add a comment or a summary first"),
    }
}

fn empty_comment(s: &State) -> bool {
    nothing_to_post(s).is_some()
}

/// A post is in flight, mock or real.
fn busy(s: &State) -> bool {
    s.review_ui.dialogs.posting.is_some() || s.review_ui.dialogs.sending.is_some()
}

/// "Post review": starts the mock post; [`super::poll`] finishes it. A real guide's goes to GitHub.
pub(super) fn post(s: &mut State, tx: &mut Tx) {
    if busy(s) || empty_comment(s) {
        return;
    }
    if let Some(n) = github::pr(s) {
        github::post(s, n, tx);
        return;
    }
    let due = tx.clock() + POST_SECS;
    s.review_ui.dialogs.posting = Some(due);
    tx.wake_at(due);
}

/// Record on the open review that a review landed on its pull request at
/// clock `at`: what it sent goes into `Review::posted` (so a later post leaves
/// it out), the stack layer is marked, and the "posted" banner shows again.
/// The summary carries the global comments: posted without one
/// (`with_summary` false), they were not sent and stay to post.
///
/// Returns whether it was a follow-up, and what it sent.
pub(in crate::views::review) fn record_post(
    s: &mut State,
    at: f64,
    action: ReviewAction,
    with_summary: bool,
) -> Option<(bool, Vec<PostedComment>)> {
    let n = pr_number(s)?;
    let r = s.review.as_mut()?;
    let follow_up = r.has_posted();
    let sent = r.record_post(at, action, with_summary).comments.clone();
    let inline = sent.iter().filter(|c| c.kind == CommentKind::Line).count();
    r.submitted = Some(Submitted::Posted { action, inline });
    if let Some(layer) = r.stack.as_mut().and_then(|st| st.iter_mut().find(|l| l.number == n)) {
        layer.posted = true;
    }
    s.review_ui.shell.banner_dismissed = false;
    // The age reads from here on: "just now", then a minute later "1 min ago".
    let ui = &mut s.review_ui.dialogs;
    ui.now = ui.now.max(at);
    ui.age_wake = None;
    // A real guide's review landed: the next revision carries it over.
    crate::views::review::job::remember::record_round(s, Some(action));
    Some((follow_up, sent))
}

/// The post landed: record what it sent, clear the request, mark the stack layer.
pub(super) fn finish_post(s: &mut State, tx: &mut Tx) {
    let ui = &mut s.review_ui.dialogs;
    ui.posting = None;
    ui.open = Open::None;
    let action = ui.action.unwrap_or(ReviewAction::Comment);
    let summary = ui.summary.text.trim().to_owned();
    let Some(n) = pr_number(s) else { return };
    let Some((follow_up, sent)) = record_post(s, tx.clock(), action, !summary.is_empty()) else { return };
    let updates = sent.iter().filter(|c| c.update).count();
    let unsent = crate::guide::Unsent { new: sent.len() - updates, edited: updates };
    let inline = sent.iter().filter(|c| c.kind == CommentKind::Line).count();
    crate::views::pull_requests::auto_merge::decision(s, n, action);
    let account = s.account.clone();
    if let Some(p) = s.pull_requests.iter_mut().find(|p| p.number == n) {
        p.review_requested = false;
        let body = match (action, summary.is_empty()) {
            (_, false) => summary,
            (ReviewAction::Approve, true) => "Approved these changes.".into(),
            (ReviewAction::RequestChanges, true) => "Requested changes.".into(),
            (ReviewAction::Comment, true) if follow_up => format!("Follow-up: {}.", posted::unsent_text(unsent)),
            (ReviewAction::Comment, true) => format!("Left {inline} comments."),
        };
        p.comments.push(PrComment {
            author: account.login,
            author_initials: account.initials,
            age: "just now".into(),
            at: String::new(),
            verdict: None,
            body,
            location: None,
            bot: false,
        });
    }
    let what = match action {
        ReviewAction::Approve => "Approved",
        ReviewAction::RequestChanges => "Requested changes on",
        ReviewAction::Comment if follow_up => "Posted a follow-up to",
        ReviewAction::Comment => "Posted your review to",
    };
    s.toast(format!("{what} #{n}"), false, tx);
}

/// "Don't post, just print it".
fn print_only(s: &mut State) {
    if busy(s) {
        return;
    }
    let action = s.review_ui.dialogs.action.unwrap_or(ReviewAction::Comment);
    if let Some(r) = s.review.as_mut() {
        // What is already on the pull request is not printed again.
        let comments = r.unsent().total();
        r.submitted = Some(Submitted::Printed { approved: action == ReviewAction::Approve, comments });
    }
    s.review_ui.dialogs.open = Open::None;
}

fn plural(n: usize, word: &str) -> String {
    format!("{n} {word}{}", if n == 1 { "" } else { "s" })
}

/// Why the suggestion, with its counts: "2 comments to fix, nothing
/// blocking.", "1 one-way door chapter not marked reviewed yet.", "Only 2
/// nits." ([`Review::suggested_action`]).
pub(super) fn suggestion_reason(r: &Review) -> String {
    r.suggested_action().1
}

/// Where the comments go (pr.tsx): "2 inline comments will be posted on their
/// lines. 1 chapter comment will go below the summary, under its chapter’s name."
pub(super) fn placement_text(inline: usize, chapter: usize) -> String {
    let mut out = if inline > 0 {
        format!("{} will be posted on {}.", plural(inline, "inline comment"), if inline == 1 { "its line" } else { "their lines" })
    } else {
        "No inline comments.".to_owned()
    };
    if chapter > 0 {
        out.push_str(&format!(
            " {} will go below the summary, under {} name.",
            plural(chapter, "chapter comment"),
            if chapter == 1 { "its chapter’s" } else { "their chapters’" }
        ));
    }
    out
}

/// Where a follow-up's comments go: only the new ones are posted, and an
/// edited one updates the comment already on the pull request.
pub(super) fn follow_up_placement(inline: usize, chapter: usize, edited: usize) -> String {
    let mut parts = Vec::new();
    if inline > 0 {
        parts.push(format!(
            "{} will be posted on {}.",
            plural(inline, "new inline comment"),
            if inline == 1 { "its line" } else { "their lines" }
        ));
    }
    if chapter > 0 {
        parts.push(format!(
            "{} will go below the summary, under {} name.",
            plural(chapter, "new chapter comment"),
            if chapter == 1 { "its chapter’s" } else { "their chapters’" }
        ));
    }
    if edited > 0 {
        parts.push(format!(
            "{} will update {} already posted.",
            plural(edited, "edited comment"),
            if edited == 1 { "the one" } else { "the ones" }
        ));
    }
    if parts.is_empty() { "No new inline or chapter comments.".to_owned() } else { parts.join(" ") }
}

/// A follow-up's decisions: it posts the new comments, and a plain Comment
/// leaves the decision you posted standing.
fn follow_up_description(a: ReviewAction, standing: ReviewAction) -> String {
    match a {
        ReviewAction::Comment if standing == ReviewAction::Comment => "Post the new comments without a decision.".to_owned(),
        ReviewAction::Comment => format!("Post the new comments. Your decision stays {}.", standing.label()),
        ReviewAction::Approve => "Post the new comments and approve the PR.".to_owned(),
        ReviewAction::RequestChanges => "Post the new comments and block the merge until it changes.".to_owned(),
    }
}

/// The decision, as a kit radio group (arrow keys move it, Tab reaches it).
/// `standing`: the decision already posted, in a follow-up.
fn decision(
    action: ReviewAction,
    suggested: Option<ReviewAction>,
    standing: Option<ReviewAction>,
    own: bool,
    busy: bool,
    k: &Kit,
) -> El {
    let mut group = RadioGroup::new().disabled(busy);
    for (a, description) in ACTIONS {
        let blocked = own && a != ReviewAction::Comment;
        let follow_up = standing.map(|st| follow_up_description(a, st));
        let desc = if blocked {
            match a {
                ReviewAction::Approve => "GitHub does not let you approve your own PR.",
                _ => "GitHub does not let you request changes on your own PR.",
            }
        } else {
            follow_up.as_deref().unwrap_or(description)
        };
        // pr.tsx tags the suggested option; the kit's radio has no trailing slot, so
        // the tag leads its description.
        let desc = if suggested == Some(a) && !blocked { format!("Suggested · {desc}") } else { desc.to_owned() };
        let item = RadioItem::new(a.label(), action == a)
            .description(desc)
            .disabled(blocked)
            .on_select(move |s: &mut State| set_action(s, a));
        group = group.item(item);
    }
    // Headed like "Summary" below, not with the kit's smaller group label.
    col()
        .w_full()
        .gap(8.0)
        .child(text("Decision").font(ty::LABEL_MEDIUM).color(colors().fg))
        .child(group.build(k).label("Decision").key("review/submit/actions"))
}

pub(super) fn dialog(s: &State, k: &Kit, layer: &mut Vec<El>) {
    let m = colors();
    let (Some(r), Some(n)) = (s.review.as_ref(), pr_number(s)) else { return };
    let ui = &s.review_ui.dialogs;
    let real = github::pr(s);
    let pr = s.pull_requests.iter().find(|p| p.number == n).filter(|_| real.is_none());
    let own = is_own(s);
    let action = ui.action.unwrap_or(ReviewAction::Comment);
    let busy = busy(s);
    let (suggested, _) = r.suggested_action();
    let reason = suggestion_reason(r);
    let shows_suggestion = !(own && suggested != ReviewAction::Comment);
    // A follow-up: a review is already on the pull request, so this one
    // carries only what is new or edited since.
    let standing = r.last_post().map(|p| p.action);
    let outgoing = r.outgoing();

    let mut body = col().w_full().gap(16.0);

    // "Follow-up review on #1482 · 2 new comments, 1 edited (already-posted
    // comments are not re-sent)", and when the standing review was posted.
    // It takes the suggestion bar's place (the suggested decision keeps its
    // tag in the list below), so the dialog is no taller than a first review
    // and still fits the smallest window.
    if let Some(standing) = standing {
        let when = posted::posted_ago(s, r).unwrap_or_default();
        body = body.child(
            row()
                .key("review/submit/follow-up")
                .role("status")
                .label(posted::follow_up_text(n, r.unsent()))
                .w_full()
                .gap(8.0)
                .px(12.0)
                .py(10.0)
                .radius(size::RADIUS_MD)
                .fill(m.surface)
                .border(1.0, m.border)
                .child(row().h(18.0).items_center().child(rune::icon(&icons::CIRCLE_CHECK, 14.0).color(m.success)))
                // One sentence in runs, so the aside wraps as a whole, never mid-word.
                .child(
                    row()
                        .grow(1.0)
                        .min_w(0.0)
                        .gap(4.0)
                        .flex_wrap()
                        .child(text(posted::follow_up_lead(n, r.unsent())).font(ty::LABEL).color(m.fg).nowrap())
                        .child(text(posted::NOT_RE_SENT).font(ty::LABEL).color(m.fg_muted).nowrap())
                        .child(text(format!("{} {when}.", posted::posted_as(standing))).font(ty::LABEL).color(m.fg_muted).nowrap()),
                ),
        );
    }

    // Suggested: … (always the same height, so picking a decision never moves the dialog).
    if shows_suggestion && standing.is_none() {
        let differs = suggested != action;
        let mut bar = row()
            .key("review/submit/suggested")
            .role("status")
            .w_full()
            .h(40.0)
            .gap(8.0)
            .items_center()
            .px(12.0)
            .radius(size::RADIUS_MD)
            .border(1.0, if differs { m.warning.alpha(0.45) } else { m.border })
            .child(text("Suggested:").font(ty::LABEL).color(if differs { m.fg } else { m.fg_muted }))
            .child(text(suggested.label()).font(ty::LABEL_MEDIUM).color(m.fg))
            .child(text(reason).font(ty::LABEL).color(m.fg_muted).truncate().shrink().min_w(0.0));
        if differs {
            bar = bar.child(spacer()).child(
                Button::new("Use it")
                    .disabled(busy)
                    .control_size(rune_kit::ControlSize::Small)
                    .variant(ButtonVariant::Ghost)
                    .on_press(move |s: &mut State| set_action(s, suggested))
                    .build(k)
                    .key("review/submit/use-suggestion"),
            );
        }
        body = body.child(bar);
    }

    body = body.child(decision(action, shows_suggestion.then_some(suggested), standing, own, busy, k));

    // Summary.
    let placeholder = match (action, standing) {
        (ReviewAction::Approve, _) => "Optional",
        (_, Some(_)) => "Optional: a note for the top of the follow-up",
        _ => "Optional: a note for the top of the review",
    };
    body = body.child(
        col()
            .w_full()
            .gap(8.0)
            .child(text("Summary").font(ty::LABEL_MEDIUM).color(m.fg))
            .child({
                // A real guide's summary is its pending review's, shared with the PR reader.
                let area = TextArea::new(if real.is_some() { &s.prs_ui.review } else { &ui.summary })
                    .label("Summary")
                    .placeholder(placeholder)
                    .width(None)
                    .rows(if standing.is_some() { 3 } else { 4 })
                    .read_only(busy)
                    .return_inserts_newline(true);
                let area = if real.is_some() {
                    area.on_edit(|s: &mut State| &mut s.prs_ui.review)
                } else {
                    area.on_edit(|s: &mut State| &mut s.review_ui.dialogs.summary)
                };
                area.build(k).key("review/submit/summary")
            }),
    );

    // Counts: what goes out. In a follow-up, only the new and the edited.
    let count = |kind: CommentKind| outgoing.iter().filter(|c| c.kind == kind && !c.update).count();
    let (inline, chapter) = (count(CommentKind::Line), count(CommentKind::Chapter));
    // A real post carries every inline comment of the pending review, the reader's too.
    let inline = real.map_or(inline, |n| github::inline(s, n));
    let placement = match standing {
        // An edited global comment goes out in the summary, so it isn't counted here.
        Some(_) => follow_up_placement(inline, chapter, outgoing.iter().filter(|c| c.update && c.kind != CommentKind::Global).count()),
        None => placement_text(inline, chapter),
    };
    let mut counts = col()
        .key("review/submit/counts")
        .w_full()
        .min_w(0.0)
        .gap(4.0)
        .child(text(placement).font(ty::LABEL).color(m.fg_muted).wrap());
    if let Some(p) = pr {
        let closed = match p.state {
            PrState::Merged => Some("merged"),
            PrState::Closed => Some("closed"),
            _ => None,
        };
        if let Some(c) = closed {
            counts = counts.child(text(format!("This PR is {c}.")).font(ty::LABEL).color(m.warning));
        }
    }
    if let Some(message) = real.and(s.github.error.as_ref().or(s.review_ui.dialogs.held.as_ref())) {
        counts = counts.child(text(message.clone()).font(ty::LABEL).color(m.warning).wrap());
    }
    body = body.child(counts);

    // Footer.
    let blocked = nothing_to_post(s);
    let empty = blocked.is_some();
    let mut primary =
        Button::new(if busy { "Posting…" } else { verb(action, standing.is_some()) }).disabled(busy || empty).on_press(super::post);
    if busy {
        primary = primary.leading(Spinner::new().size(14.0).color(m.fg_muted).build(k));
    }
    match (blocked, standing) {
        (Some(why), _) => primary = primary.help(why),
        // What the follow-up does to the decision already posted.
        (None, Some(standing)) => primary = primary.help(posted::decision_text(standing, action)),
        (None, None) => {}
    }
    let primary = ui::primary_when_actionable(primary, !busy && !empty, k).key("review/submit/post");
    let footer = row()
        .w_full()
        .gap(8.0)
        .items_center()
        .child(
            Button::new("Don’t post, just print it")
                .variant(ButtonVariant::GhostMuted)
                .disabled(busy)
                .help("Print the review and finish, without posting to GitHub")
                .on_press(|s: &mut State| print_only(s))
                .build(k)
                .key("review/submit/print"),
        )
        .child(spacer())
        .child(
            Button::new("Cancel")
                .variant(ButtonVariant::Ghost)
                .disabled(busy)
                .on_press(super::close)
                .build(k)
                .key("review/submit/cancel"),
        )
        .child(primary);

    let (repo, title) = match real.and_then(|n| crate::views::pull_requests::pending::title(s, n)) {
        Some((repo, title, _)) => (repo, title),
        None => (s.repo().full_name(), pr.map_or(String::new(), |p| p.title.clone())),
    };
    let heading = if standing.is_some() { "Post a follow-up review" } else { "Post your review to GitHub" };
    Dialog::new("review/submit", heading)
        .description(format!("{repo}#{n} · {title}"))
        .width(640.0)
        .fit()
        .body_padded(true)
        .open(true)
        .close_disabled(busy)
        .click_outside(!busy)
        .on_close(super::close)
        .child(body)
        .footer(footer)
        .build(k, layer);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::guide::{GlobalComment, SectionComment};

    fn review() -> Review {
        let mut s = State::new();
        super::super::ready_1482(&mut s);
        s.review.unwrap()
    }

    fn global(r: &mut Review, severity: Severity) {
        let id = r.global_comments.len() as u64 + 100;
        r.global_comments.push(GlobalComment { id, text: "x".into(), severity });
    }

    #[test]
    fn the_suggestion_counts_what_it_is_based_on() {
        let mut r = review();
        assert_eq!(suggestion_reason(&r), "1 one-way door chapter not marked reviewed yet.");
        r.reviewed = vec![true; r.reviewed.len()];
        assert_eq!(suggestion_reason(&r), "No comments.");
        global(&mut r, Severity::Nit);
        global(&mut r, Severity::Nit);
        assert_eq!(suggestion_reason(&r), "Only 2 nits.");
        global(&mut r, Severity::ShouldFix);
        global(&mut r, Severity::ShouldFix);
        assert_eq!(suggestion_reason(&r), "2 comments to fix, nothing blocking.");
        global(&mut r, Severity::Blocking);
        assert_eq!(suggestion_reason(&r), "1 blocking comment.");
        assert_eq!(r.suggested_action().0, ReviewAction::RequestChanges, "the same verdict as the review's");
    }

    #[test]
    fn placement_says_where_the_comments_go() {
        assert_eq!(placement_text(0, 0), "No inline comments.");
        assert_eq!(placement_text(1, 0), "1 inline comment will be posted on its line.");
        assert_eq!(
            placement_text(2, 1),
            "2 inline comments will be posted on their lines. 1 chapter comment will go below the summary, under its chapter’s name."
        );
        let mut r = review();
        r.section_comments.push(SectionComment { id: 1, section: 0, text: "x".into(), severity: Severity::Nit });
        assert_eq!(placement_text(r.line_comments.len(), r.section_comments.len()), "No inline comments. 1 chapter comment will go below the summary, under its chapter’s name.");
    }
}
