//! The review header (52pt, replaces the toolbar on Route::Review), the stack
//! bar under it, and the "Review posted to #n" banner. Ported from
//! guided-review `src/web/App.tsx` (header, ReviewProgress) and `StackBar.tsx`.
//!
//! OWNER: review shell agent.

use rune::{El, Icon, Tx, col, el, row, spacer, text};
use rune_kit::{
    Badge, BadgeVariant, Button, ButtonVariant, ControlSize, IconButton, IconButtonVariant, Kit, Link, LinkUnderline,
    SegmentedControl,
};


use super::{chapters, dialogs, pr_number};
use crate::app::keys;
use crate::guide::{Review, ReviewAction, ReviewStatus, ReviewTarget, StackLayer, Submitted};
use crate::icons;
use crate::state::*;
use crate::theme::{colors, size, ty};
use crate::ui;

pub static LAYERS: Icon = Icon { name: "slice-shell-layers", view: 24.0, body: r#"<g fill="none" stroke="currentColor" stroke-width="2.25" stroke-linecap="round" stroke-linejoin="round"><path d="m12.83 2.18a2 2 0 0 0-1.66 0L2.6 6.08a1 1 0 0 0 0 1.83l8.58 3.91a2 2 0 0 0 1.66 0l8.58-3.9a1 1 0 0 0 0-1.83Z" /><path d="m22 17.65-9.17 4.16a2 2 0 0 1-1.66 0L2 17.65" /><path d="m22 12.65-9.17 4.16a2 2 0 0 1-1.66 0L2 12.65" /></g>"# };
pub static CHEVRON_LEFT: Icon = Icon { name: "slice-shell-chevron-left", view: 24.0, body: r#"<g fill="none" stroke="currentColor" stroke-width="2.25" stroke-linecap="round" stroke-linejoin="round"><path d="m15 18-6-6 6-6" /></g>"# };
pub static ARROW_RIGHT: Icon = Icon { name: "slice-shell-arrow-right", view: 24.0, body: r#"<g fill="none" stroke="currentColor" stroke-width="2.25" stroke-linecap="round" stroke-linejoin="round"><path d="M5 12h14" /><path d="m12 5 7 7-7 7" /></g>"# };

/// The pull request behind a review, when it is one.
fn pr_of<'a>(s: &'a State, r: &Review) -> Option<&'a PullRequest> {
    let n = pr_number(r)?;
    s.github.live.as_ref().map_or(&s.pull_requests, |l| &l.prs).iter().find(|p| p.number == n)
}

/// Header title: the PR or guide title.
fn title_of(s: &State, r: &Review) -> String {
    if let Some(p) = pr_of(s, r) {
        return p.title.clone();
    }
    if let Some(g) = &r.guide {
        return g.title.clone();
    }
    match r.target {
        ReviewTarget::PullRequest(n) => s
            .review
            .as_ref()
            .and_then(|r| r.stack.as_ref())
            .and_then(|st| st.iter().find(|l| l.number == n).map(|l| l.title.clone()))
            .unwrap_or_else(|| format!("Pull request #{n}")),
        ReviewTarget::LocalChanges => "Local changes".into(),
        ReviewTarget::Branch => s.branch().name.clone(),
    }
}

/// "acme/payments-api#1482 · priya/ledger-refunds → main · cached guide".
pub fn source_line(s: &State, r: &Review) -> String {
    if r.real.is_some()
        && let Some(x) = s.review_ui.real.as_ref()
    {
        return super::job::source(s, x);
    }
    let repo = s.repo().full_name();
    let mut parts: Vec<String> = match r.target {
        ReviewTarget::PullRequest(n) => {
            let (head, base) = match pr_of(s, r) {
                Some(p) => (p.head.clone(), p.base.clone()),
                None => r
                    .stack
                    .as_ref()
                    .and_then(|st| st.iter().find(|l| l.number == n))
                    .map(|l| (l.head.clone(), l.base.clone()))
                    .unwrap_or_default(),
            };
            vec![format!("{repo}#{n}"), format!("{head} → {base}")]
        }
        ReviewTarget::LocalChanges => vec![s.branch().name.clone(), "uncommitted".into()],
        ReviewTarget::Branch => vec![s.branch().name.clone(), "vs main".into()],
    };
    if r.cached {
        parts.push("cached guide".into());
    }
    parts.join(" · ")
}

/// A count inside a button or pill ("Post review [4]"): an 18pt chip, so it doesn't read
/// as part of the label. `on_primary`: sits on the primary fill.
fn count_chip(n: usize, on_primary: bool) -> El {
    let m = colors();
    let (fill, ink) = if on_primary { (m.primary_fg.alpha(0.18), m.primary_fg) } else { (m.muted, m.fg_muted) };
    row()
        .h(18.0)
        .min_w(18.0)
        .px(4.0)
        .radius(size::RADIUS_SM)
        .fill(fill)
        .center()
        .child(text(n.to_string()).font(ty::COUNT).color(ink))
}

fn divider() -> El {
    el().w(1.0).h(16.0).fill(colors().border).a11y_hidden()
}

/// The 52pt header. `minimal` (done screens) keeps only the title.
///
/// It holds at the 960×600 minimum window: secondary actions are icon buttons, the diff
/// toggle shows only with a diff (Ready), the title keeps 160pt, and the submit group
/// never shrinks.
pub fn header(s: &State, k: &Kit, minimal: bool) -> El {
    let m = colors();
    // Drawn before the chapters: their comment cards learn here whether they can be sent.
    dialogs::send::begin_frame(s);
    let review = s.review.as_ref();
    let mut bar = row()
        .key("review/header")
        .role("toolbar")
        .w_full()
        .h(size::TOOLBAR_H)
        .pl(if crate::views::sidebar::visible(s) { 16.0 } else { crate::ui::leading(16.0) })
        .pr(16.0)
        .gap(8.0)
        .center_y()
        .fill(m.bg)
        .border_sides([0.0, 0.0, 1.0, 0.0], m.border)
        .window_drag();

    if !crate::views::sidebar::visible(s) {
        bar = bar.child(
            IconButton::new(&icons::PANEL_LEFT)
                .variant(IconButtonVariant::GhostMuted)
                .control_size(ControlSize::Large)
                .label("Show navigation")
                .shortcut(keys::TOGGLE_SIDEBAR)
                .on_press(|s: &mut State| crate::views::sidebar::set_visible(s, true))
                .build(k)
                .key("review/show-sidebar"),
        );
        bar = bar.child(brand_mark().ml(4.0).mr(4.0));
    }

    if let Some(x) = super::job::shown(s) {
        return real_header(bar, s, x, k, minimal);
    }
    if s.is_local() {
        return super::checkout::header(bar, s, k);
    }
    let pr = review.and_then(|r| pr_of(s, r));
    let compact = super::frame::is_compact(s);
    bar = bar.child(
        IconButton::new(&CHEVRON_LEFT)
            .variant(IconButtonVariant::GhostMuted)
            .label("Back to pull requests")
            .on_press(crate::views::pull_requests::guided::back)
            .build(k)
            .key("prs/back"),
    );
    let (title, source) = match review {
        Some(r) => (title_of(s, r), Some(source_line(s, r))),
        None => ("Guided review".to_owned(), None),
    };
    let mut heading = col()
        .key("review/heading")
        .min_w(if pr.is_some() { 0.0 } else { 160.0 })
        .shrink()
        .child(text(title).font(ty::LABEL_SEMIBOLD).color(m.fg).truncate());
    if let Some(src) = source {
        heading = heading.child(text(src).key("review/source").font(ty::META_MONO).color(m.fg_muted).truncate());
    }
    if pr.is_none() || !compact {
        bar = bar.child(heading);
    }
    bar = bar.child(spacer());
    if let Some(p) = pr {
        use crate::views::pull_requests::{PrTab, guided};
        bar = bar.child(guided::tabs(s, p, PrTab::Guided, compact, false, k));
    }

    if minimal {
        return bar;
    }
    if pr.is_some() {
        bar = bar.child(divider());
    }

    let ready = review.is_some_and(|r| r.status == ReviewStatus::Ready && r.guide.is_some());
    if let Some(r) = review.filter(|_| ready) {
        // One column already shows the chapters and their progress below the header, and
        // the header needs the room for its buttons.
        if let Some(p) = progress(s, r).filter(|_| !compact) {
            bar = bar.child(p);
        }
        bar = bar.child(diff_toggle(s, k)).child(divider());
    }

    // Open PR (the idle page has its own link form) and Regenerate (Ready only: the error
    // page has its own Try again).
    if let Some(r) = review {
        let fetching = matches!(r.status, ReviewStatus::Fetching { .. });
        bar = bar.child(
            IconButton::new(&icons::GIT_PULL_REQUEST)
                .variant(IconButtonVariant::GhostMuted)
                .control_size(ControlSize::Large)
                .label(if fetching { "Opening…" } else { "Open PR" })
                .help("Open PR: review a GitHub pull request by pasting its link")
                .disabled(fetching)
                .on_press(|s: &mut State| dialogs::open_pr_dialog(s))
                .build(k)
                .key("review/open-pr"),
        );
        if ready {
            bar = bar.child(
                IconButton::new(&icons::REFRESH_CW)
                    .variant(IconButtonVariant::GhostMuted)
                    .control_size(ControlSize::Large)
                    .label("Regenerate")
                    .help("Regenerate: write the guide again")
                    .on_press(|s: &mut State| dialogs::open_regenerate(s))
                    .build(k)
                    .key("review/regenerate"),
            );
        }
        bar = bar.child(submit_buttons(s, r, ready, k).ml(4.0));
    }
    bar
}

/// The header of a real target's guide page: back, the title and source, and once the guide is
/// ready the chapter pips, the diff toggle, Regenerate and the submit buttons.
fn real_header(mut bar: El, s: &State, x: &super::job::Session, k: &Kit, minimal: bool) -> El {
    let m = colors();
    let back = match x.target {
        ReviewTarget::PullRequest(_) => "Back to the pull request",
        ReviewTarget::Branch => "Back to the branch",
        ReviewTarget::LocalChanges => "Back to changes",
    };
    bar = bar.child(
        IconButton::new(&CHEVRON_LEFT)
            .variant(IconButtonVariant::GhostMuted)
            .label(back)
            .on_press(super::job::back)
            .build(k)
            .key("prs/back"),
    );
    let review = s.review.as_ref().filter(|r| super::job::ready_shown(s) && r.status == ReviewStatus::Ready && r.guide.is_some());
    let title = review.map_or_else(|| super::job::title(s, &x.target), |r| title_of(s, r));
    let compact = super::frame::is_compact(s);
    // A connected PR's guide pairs with its PR tabs (Conversation · Diff · Guided review), as
    // the demo's does; narrow, the tabs keep the room and the title goes.
    let pr = match x.target {
        ReviewTarget::PullRequest(n) => crate::views::pull_requests::guided::live_pr(s, n),
        _ => None,
    };
    if pr.is_none() || !compact {
        bar = bar.child(
            col()
                .key("review/heading")
                .min_w(if pr.is_some() { 0.0 } else { 160.0 })
                .shrink()
                .child(text(title).font(ty::LABEL_SEMIBOLD).color(m.fg).truncate())
                .child(text(super::job::source(s, x)).key("review/source").font(ty::META_MONO).color(m.fg_muted).truncate()),
        );
    }
    bar = bar.child(spacer());
    if let Some(p) = pr {
        use crate::views::pull_requests::{PrTab, guided};
        bar = bar.child(guided::tabs(s, p, PrTab::Guided, compact, false, k));
    } else if !matches!(x.target, ReviewTarget::PullRequest(_)) {
        bar = bar.child(super::checkout::tabs(s, &x.target, false, k));
    }
    let Some(r) = review.filter(|_| !minimal) else { return bar };
    if pr.is_some() {
        bar = bar.child(divider());
    }
    if let Some(p) = progress(s, r).filter(|_| !compact) {
        bar = bar.child(p);
    }
    bar.child(diff_toggle(s, k))
        .child(divider())
        .child(
            IconButton::new(&icons::REFRESH_CW)
                .variant(IconButtonVariant::GhostMuted)
                .control_size(ControlSize::Large)
                .label("Regenerate")
                .help("Regenerate: write the guide again")
                .on_press(|s: &mut State| dialogs::open_regenerate(s))
                .build(k)
                .key("review/regenerate"),
        )
        .child(send_to(s, k))
        .child(submit_buttons(s, r, true, k).ml(4.0))
}

/// "Send to…": everything not yet on the pull request, to one of the reviewer's connectors.
fn send_to(s: &State, k: &Kit) -> El {
    let unsent = crate::connectors::review_feedback(s).is_some();
    IconButton::new(&icons::SEND)
        .variant(IconButtonVariant::GhostMuted)
        .control_size(ControlSize::Large)
        .label("Send to…")
        .help(if unsent { "Send to…: your unsent comments to one of your connectors" } else { "Send to…: write a comment first" })
        .disabled(!unsent)
        .on_press(|s: &mut State| {
            if let Some(f) = crate::connectors::review_feedback(s) {
                crate::connectors::open_send(s, f);
            }
        })
        .build(k)
        .key("review/send-to")
}

/// The Slice logo.
fn brand_mark() -> El {
    ui::logo(20.0).key("review/brand")
}

/// ReviewProgress: one pip a chapter, lit (success) when reviewed; click or Enter jumps.
fn progress(s: &State, r: &Review) -> Option<El> {
    let m = colors();
    let k = crate::theme::kit();
    let g = r.guide.as_ref()?;
    let total = g.sections.len();
    if total == 0 {
        return None;
    }
    let done = r.reviewed_count();
    let active = s.review_ui.shell.active_chapter;
    let mut group = row().key("review/progress").gap(8.0).center_y();
    if total <= 16 {
        let mut pips = row().key("review/pips").gap(0.0).center_y().focus_group();
        for i in 0..total {
            let reviewed = r.reviewed.get(i).copied().unwrap_or(false);
            let is_active = i == active;
            let color = if reviewed {
                m.success
            } else if is_active {
                m.fg.alpha(0.8)
            } else {
                m.border_strong
            };
            let (w, h) = if is_active { (6.0, 14.0) } else { (5.0, 10.0) };
            let title = &g.sections[i].title;
            let pip = row()
                .key(format!("review/pip/{i}"))
                .role("button")
                .label(format!("Jump to chapter {}: {title}", i + 1))
                .help(format!("Chapter {}: {title}{}", i + 1, if reviewed { " (reviewed)" } else { "" }))
                .w(14.0)
                .h(28.0)
                .center()
                .radius(size::RADIUS_SM)
                .hover_fill(m.hover)
                .press_fill(m.muted)
                .focusable(true)
                .on_press(move |s: &mut State, tx: &mut Tx| chapters::go_to(s, i, tx))
                .child(el().w(w).h(h).radius(1.5).fill(color));
            pips = pips.child(k.focus_ring(pip, 2.0, 0.0));
        }
        group = group.child(pips);
    } else {
        let frac = done as f32 / total as f32;
        group = group.child(
            row()
                .w(96.0)
                .h(4.0)
                .radius(2.0)
                .fill(m.border)
                .child(el().w(96.0 * frac).h(4.0).radius(2.0).fill(m.success)),
        );
    }
    group = group.child(
        row()
            .child(text(done.to_string()).font(ty::COUNT).color(if done == total { m.success } else { m.fg }))
            .child(text(format!("/{total}")).font(ty::COUNT).color(m.fg_muted)),
    );
    Some(group.help(format!("{done} of {total} chapters reviewed")))
}

/// Split | Unified. In one column the code is always unified
/// ([`chapters::diff_mode`]), so the control says so: Unified is selected and
/// Split is disabled until the window is wide enough again. The setting itself
/// is kept for when it is.
fn diff_toggle(s: &State, k: &Kit) -> El {
    let compact = super::frame::is_compact(s);
    let selected = match chapters::diff_mode(s) {
        DiffMode::Split => 0,
        DiffMode::Unified => 1,
    };
    let mut c = SegmentedControl::new(&["Split", "Unified"], Some(selected))
        .label("Diff layout")
        .icons(&[Some(&icons::COLUMNS_2), Some(&icons::ROWS_2)])
        .icon_only(true)
        .segment_size(size::BUTTON_H, size::BUTTON_H)
        .help(0, if compact { "Split diff needs a wider window" } else { "Split diff" })
        .help(1, "Unified diff")
        .shortcut(1, keys::DIFF_MODE);
    if compact {
        c = c.segment_state(0, rune_kit::State::Disabled);
    } else {
        c = c.shortcut(0, keys::DIFF_MODE);
    }
    c.on_pick(move |s: &mut State, i: usize, _tx: &mut Tx| {
        if i == 0 && super::frame::is_compact(s) {
            return;
        }
        s.set_diff_mode(if i == 0 { DiffMode::Split } else { DiffMode::Unified });
    })
    .build(k)
    .key("review/diff-mode")
}

/// Take the header's next step (Approve, Post review, Send feedback): the
/// card's "end of the guide" button.
pub(super) fn submit(s: &mut State, tx: &mut Tx) {
    let Some(r) = s.review.as_ref() else { return };
    match (is_local(r), submit_target(s, r)) {
        (true, Some("review/send-feedback")) => super::print_review(s, false),
        (true, Some(_)) => super::print_review(s, true),
        (false, Some("review/post")) => dialogs::open_submit(s, ReviewAction::Comment, tx),
        (false, Some(_)) => dialogs::open_submit(s, ReviewAction::Approve, tx),
        (_, None) => {}
    }
}

/// The label of [`submit`]'s button.
pub(super) fn submit_label(s: &State, r: &Review) -> Option<&'static str> {
    Some(match submit_target(s, r)? {
        "review/post" if r.has_posted() => "Post follow-up",
        "review/post" => "Post review",
        "review/send-feedback" => "Send feedback",
        _ => "Approve",
    })
}

/// Answers in the reviewer's own words, or checks they got wrong, are feedback on their own.
fn has_understanding_feedback(r: &Review) -> bool {
    let Some(g) = &r.guide else { return false };
    let written = r.attempts.values().any(|ch| ch.iter().any(|a| !a.is_empty()));
    let quiz = g.whiteboard.as_ref().is_some_and(|w| {
        w.quiz.iter().enumerate().any(|(i, q)| r.quiz_answers.get(i).copied().flatten().is_some_and(|a| a != q.answer))
    });
    let checks = g.sections.iter().enumerate().any(|(i, sec)| {
        let answers = r.check_answers.get(&i);
        sec.deep_read.as_ref().is_some_and(|d| {
            d.checks.iter().enumerate().any(|(qi, q)| {
                answers.and_then(|a| a.get(qi).copied().flatten()).is_some_and(|a| a != q.answer)
            })
        })
    });
    written || quiz || checks
}

fn ready_of(r: &Review) -> bool {
    r.status == ReviewStatus::Ready && r.guide.is_some()
}

fn is_local(r: &Review) -> bool {
    matches!(r.target, ReviewTarget::LocalChanges | ReviewTarget::Branch)
}

/// The header button holding the primary action, by key, or `None` (see [`submit_buttons`]).
pub(super) fn header_primary(s: &State, r: &Review) -> Option<&'static str> {
    // While the card's forward action is the primary, the header waits.
    if super::frame::reading_on(s) {
        return None;
    }
    submit_target(s, r)
}

/// The header's next step once reading is done, by key: "review/approve",
/// "review/post" or "review/send-feedback". `None` when there is none (your
/// own PR with nothing to say, or posted with nothing new since). The card's
/// last screen offers the same step ([`super::frame::Forward::Finish`]).
pub(super) fn submit_target(s: &State, r: &Review) -> Option<&'static str> {
    if !ready_of(r) {
        return None;
    }
    let total = r.total_comments();
    if is_local(r) {
        let can_send = total > 0 || has_understanding_feedback(r);
        return Some(if can_send { "review/send-feedback" } else { "review/approve" });
    }
    if r.has_posted() {
        // Posted: the next post is a follow-up, and there is one only once
        // something is new (a comment written, or a posted one edited).
        return (!r.unsent().is_empty()).then_some("review/post");
    }
    if total > 0 {
        Some("review/post")
    } else if pr_of(s, r).is_some_and(|p| p.mine) {
        None
    } else {
        Some("review/approve")
    }
}

/// Approve and Post review / Send feedback. Only the next action gets the accent.
/// - chapters still to read: neither; the card's forward action ("Start reading",
///   "Reviewed & next", …) has it ([`super::frame::reading_on`]), as guided-review
///   pulls the eye into the chapter loop, not to the exit;
/// - then, nothing written: Approve (unless it's your own PR);
/// - something to post or send: Post review / Send feedback;
/// - posted, and something new since: "Post 2 new" (a follow-up; see [`posted_buttons`]);
/// - posted, nothing new: neither; inside a stack the banner's "Next in stack" has it.
/// A disabled button is never accented.
fn submit_buttons(s: &State, r: &Review, ready: bool, k: &Kit) -> El {
    let total = r.total_comments();
    let primary_key = header_primary(s, r);
    let mut group = row().key("review/submit").gap(8.0).center_y();
    let large = |b: Button| b.control_size(ControlSize::Large);

    if !is_local(r) {
        if let Some(last) = r.last_post() {
            return posted_buttons(s, r, last.action, ready, primary_key, group, k);
        }
        let mine = pr_of(s, r).is_some_and(|p| p.mine);
        let can_approve = ready && !mine;
        let has_post = ready && total > 0;
        let approve = large(Button::new("Approve"))
            .disabled(!can_approve)
            .help(if mine { "GitHub does not let you approve your own PR" } else { "Approve on GitHub" })
            .on_press(|s: &mut State, tx: &mut Tx| dialogs::open_submit(s, ReviewAction::Approve, tx));
        let mut post = large(Button::new("Post review"))
            .disabled(!ready)
            .help(if total == 0 { "Post your review to the pull request (add comments as you read)" } else { "Post your review to the pull request" })
            .on_press(|s: &mut State, tx: &mut Tx| dialogs::open_submit(s, ReviewAction::Comment, tx));
        if total > 0 {
            post = post.trailing(count_chip(total, primary_key == Some("review/post")));
        }
        group = group
            .child(ui::primary_when_actionable(approve, can_approve && primary_key == Some("review/approve"), k).key("review/approve"))
            .child(ui::primary_when_actionable(post, has_post && primary_key == Some("review/post"), k).key("review/post"));
    } else {
        let can_send = ready && (total > 0 || has_understanding_feedback(r));
        let help = if can_send { "Print your comments and finish" } else { "Add a comment first" };
        let approve = large(Button::new("Approve"))
            .disabled(!ready)
            .help("Approve and print the review")
            .on_press(|s: &mut State| super::print_review(s, true));
        let mut send = large(Button::new("Send feedback"))
            .disabled(!can_send)
            .help(help)
            .on_press(|s: &mut State| super::print_review(s, false));
        if total > 0 {
            send = send.trailing(count_chip(total, primary_key == Some("review/send-feedback")));
        }
        group = group
            .child(ui::primary_when_actionable(approve, ready && primary_key == Some("review/approve"), k).key("review/approve"))
            .child(ui::primary_when_actionable(send, can_send && primary_key == Some("review/send-feedback"), k).key("review/send-feedback"));
    }
    group
}

/// The header's submit group once a review is on the pull request (`standing`
/// is the decision it carries).
///
/// The post button comes back to life as soon as there is something new to
/// send: "Post 2 new" opens the submit dialog as a follow-up, which sends
/// only the new and the edited comments. With nothing new it is a disabled,
/// neutral "Posted ✓" ("Nothing new since you posted · 4 min ago"), never a
/// second post of the same comments. Approve stays while the posted decision
/// isn't an approval: pressing it is the follow-up that changes the decision.
fn posted_buttons(
    s: &State,
    r: &Review,
    standing: ReviewAction,
    ready: bool,
    primary_key: Option<&'static str>,
    mut group: El,
    k: &Kit,
) -> El {
    let m = colors();
    let large = |b: Button| b.control_size(ControlSize::Large);
    let unsent = r.unsent();
    let when = dialogs::posted::posted_ago(s, r).unwrap_or_default();
    let mine = pr_of(s, r).is_some_and(|p| p.mine);

    if standing != ReviewAction::Approve {
        let can_approve = ready && !mine;
        let approve = large(Button::new("Approve"))
            .disabled(!can_approve)
            .help(if mine {
                "GitHub does not let you approve your own PR".to_owned()
            } else {
                format!("Approve on GitHub: a follow-up that changes your decision from {}", standing.label())
            })
            .on_press(|s: &mut State, tx: &mut Tx| dialogs::open_submit(s, ReviewAction::Approve, tx));
        // Neutral: after a post the one next step is the follow-up or "Next in stack".
        group = group.child(ui::primary_when_actionable(approve, false, k).key("review/approve"));
    }

    let state = post_button(standing, unsent, &when);
    if state.enabled {
        let post = large(Button::new(state.label))
            .disabled(!ready)
            .help(state.help)
            .on_press(|s: &mut State, tx: &mut Tx| dialogs::open_submit(s, ReviewAction::Comment, tx));
        group = group.child(ui::primary_when_actionable(post, ready && primary_key == Some("review/post"), k).key("review/post"));
    } else {
        // "Posted ✓": plain and disabled, never accented.
        group = group.child(
            large(Button::new(state.label))
                .trailing(rune::icon(&icons::CHECK, 14.0).color(m.fg_faint))
                .disabled(true)
                .help(state.help)
                .build(k)
                .key("review/post"),
        );
    }

    group.child(
        IconButton::new(&icons::EXTERNAL_LINK)
            .variant(IconButtonVariant::GhostMuted)
            .control_size(ControlSize::Large)
            .label("View on GitHub")
            .help(format!("View on GitHub: the review you posted {when}"))
            .on_press(view_on_github)
            .build(k)
            .key("review/posted/view"),
    )
}

/// The header's post button after a post.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct PostButton {
    pub label: String,
    pub enabled: bool,
    pub help: String,
}

/// "Posted" (disabled; "Approved" after an approval) while nothing is new
/// since the post `when` ago, "Post 2 new" as soon as something is.
pub(super) fn post_button(standing: ReviewAction, unsent: crate::guide::Unsent, when: &str) -> PostButton {
    if unsent.is_empty() {
        let label = if standing == ReviewAction::Approve { "Approved" } else { "Posted" };
        return PostButton { label: label.into(), enabled: false, help: format!("Nothing new since you posted · {when}") };
    }
    PostButton {
        label: dialogs::posted::follow_up_label(unsent),
        enabled: true,
        help: format!(
            "Post a follow-up review: {}. What you posted {when} is not sent again.",
            dialogs::posted::unsent_text(unsent)
        ),
    }
}

/// "View on GitHub".
fn view_on_github(s: &mut State, tx: &mut Tx) {
    let Some(n) = s.review.as_ref().and_then(pr_number) else { return };
    open_pull_request(s, n, tx);
}

/// Opens PR `n` on GitHub: a connected PR in the browser, as the inbox opens it; the demo's
/// sample PRs say where they would go.
pub(super) fn open_pull_request(s: &mut State, n: u32, tx: &mut Tx) {
    let real = s.review.as_ref().is_some_and(|r| r.real.is_some());
    if let Some(url) = s.github.live.as_ref().filter(|_| real).map(|l| l.repo.url(n)) {
        if tx.open_url(&url).is_err() {
            s.toast("Slice couldn’t open the link. Copy it into your browser.", true, tx);
        }
        return;
    }
    let url = format!("github.com/{}/pull/{n}", s.repo().full_name());
    s.toast(format!("Would open {url}"), false, tx);
}

// ---------------------------------------------------------------------------
// Stack bar

/// One layer's state for the bar.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct LayerProgress {
    pub reviewed: usize,
    pub chapters: usize,
    /// Comments written and not on the pull request: all of them before a
    /// post, and after one only the new and the edited.
    pub unposted: usize,
    /// A review is on the pull request.
    pub posted: bool,
    /// When it was posted, if from here: "4 min ago".
    pub posted_ago: Option<String>,
}

/// Per-layer progress for the bar. The open layer reads the open review, the
/// others the guide kept for them (their comments and posts stay with it).
pub(super) fn layer_progress(s: &State, r: &Review, l: &StackLayer) -> LayerProgress {
    let of = |rv: &Review, reviewed: usize, chapters: usize| LayerProgress {
        reviewed,
        chapters,
        unposted: rv.unsent().total(),
        posted: l.posted || rv.has_posted(),
        posted_ago: dialogs::posted::posted_ago(s, rv),
    };
    if pr_number(r) == Some(l.number) {
        let chapters = r.guide.as_ref().map_or(l.chapters, |g| g.sections.len());
        let reviewed = if r.guide.is_some() { r.reviewed_count() } else { l.reviewed };
        return of(r, reviewed, chapters);
    }
    match super::pr_guide(s, l.number) {
        Some(cached) => of(cached, l.reviewed, l.chapters),
        None => LayerProgress { reviewed: l.reviewed, chapters: l.chapters, unposted: 0, posted: l.posted, posted_ago: None },
    }
}

/// Strip stack prefixes like "Spec 2 (3/6): " or "[2/6] " so pills stay scannable.
fn short_title(t: &str) -> &str {
    let t = t.trim();
    if t.starts_with('[') {
        if let Some(i) = t.find("] ") {
            return &t[i + 2..];
        }
    }
    t
}

fn select_layer(s: &mut State, n: u32, tx: &mut Tx) {
    super::start(s, ReviewTarget::PullRequest(n), tx);
    tx.scroll_into_view(format!("review/stack/{n}"));
}

/// The stack bar's height in one column, where every point goes to the card.
const COMPACT_STACK_H: f32 = 36.0;

pub fn stack_bar(s: &State, r: &Review, k: &Kit) -> Option<El> {
    let m = colors();
    let stack = r.stack.as_ref().filter(|st| st.len() > 1)?;
    let active_n = pr_number(r);
    let active = stack.iter().position(|l| Some(l.number) == active_n).unwrap_or(0);
    let prev = active.checked_sub(1).map(|i| &stack[i]);
    let next = stack.get(active + 1);
    let busy = matches!(r.status, ReviewStatus::Fetching { .. });

    let nav = |layer: Option<&StackLayer>, icon: &'static Icon, key: &str, edge: &str, dir: &str| -> El {
        let mut b = IconButton::new(icon).label(format!("{dir} PR in stack"));
        match layer {
            Some(l) if !busy => {
                let n = l.number;
                b = b
                    .variant(IconButtonVariant::Ghost)
                    .help(format!("{dir}: #{n} {}", l.title))
                    .on_press(move |s: &mut State, tx: &mut Tx| select_layer(s, n, tx));
            }
            _ => b = b.variant(IconButtonVariant::GhostMuted).disabled(true).help(edge.to_owned()),
        }
        b.build(k).key(key.to_owned())
    };

    let mut bar = row()
        .key("review/stack")
        .role("navigation")
        .label("Pull requests in this stack")
        .w_full()
        .h(size::PANE_HEADER_H)
        .px(16.0)
        .gap(8.0)
        .center_y()
        .fill(m.pane)
        .border_sides([0.0, 0.0, 1.0, 0.0], m.border)
        .child(
            rune::icon(&LAYERS, 14.0)
                .color(m.fg_muted)
                .help(format!("Stack of {}: you are on {} of {}", stack.len(), active + 1, stack.len())),
        )
        .child(
            row()
                .gap(4.0)
                .child(nav(prev, &CHEVRON_LEFT, "review/stack/prev", "At bottom of stack", "Previous"))
                .child(nav(next, &icons::CHEVRON_RIGHT, "review/stack/next", "At top of stack", "Next")),
        );

    // One column (fable-interaction 18): only the PR you are on, in full (its
    // door tag and count), with "2 of 3"; the arrows step through the others.
    let compact = super::frame::is_compact(s);
    let mut posted_count = 0;
    if compact {
        for l in stack {
            posted_count += layer_progress(s, r, l).posted as usize;
        }
        let l = &stack[active];
        let progress = layer_progress(s, r, l);
        bar = bar
            .h(COMPACT_STACK_H)
            .child(text(format!("{} of {}", active + 1, stack.len())).font(ty::META).color(m.fg_muted).nowrap().key("review/stack/position"))
            .child(
                row()
                    .key("review/stack/strip")
                    .grow(1.0)
                    .shrink()
                    .min_w(0.0)
                    .child(pill(l, active, true, &progress, busy, k).shrink().min_w(0.0)),
            );
    } else {
        let mut pills = row().gap(4.0).center_y().py(4.0).focus_group();
        for (idx, l) in stack.iter().enumerate() {
            let progress = layer_progress(s, r, l);
            posted_count += progress.posted as usize;
            pills = pills.child(pill(l, idx, Some(l.number) == active_n, &progress, busy, k));
        }
        // The strip scrolls sideways when the pills don't fit; it never paints under Finish.
        bar = bar.child(row().key("review/stack/strip").grow(1.0).shrink().min_w(0.0).scroll_x().scroll_edge_fade(16.0).child(pills));
    }

    let mut finish = Button::new("Finish stack")
        .help("Finish reviewing this stack and print all feedback")
        .on_press(|s: &mut State| super::finish_stack(s));
    if compact {
        finish = finish.control_size(ControlSize::Small);
    }
    if posted_count > 0 {
        finish = finish.trailing(text(format!("{posted_count} of {} posted", stack.len())).font(ty::COUNT).color(m.fg_muted));
    }
    Some(bar.child(finish.build(k).key("review/stack/finish")))
}

/// What a layer's pill says about its review on GitHub, for its tooltip:
/// "Review posted 4 min ago · 2 comments written since, not posted yet".
pub(super) fn layer_post_text(p: &LayerProgress) -> Option<String> {
    let comments = |n: usize| format!("{n} comment{}", if n == 1 { "" } else { "s" });
    if !p.posted {
        return (p.unposted > 0).then(|| format!("{}, not posted yet", comments(p.unposted)));
    }
    let mut out = match &p.posted_ago {
        Some(when) => format!("Review posted {when}"),
        None => "Review posted".to_owned(),
    };
    if p.unposted > 0 {
        out.push_str(&format!(" · {} written since, not posted yet", comments(p.unposted)));
    }
    Some(out)
}

/// One layer of the stack. A posted layer has the check and says "Posted";
/// comments still to post show as a count, tinted when they come after a
/// post (a follow-up is waiting there).
fn pill(l: &StackLayer, idx: usize, active: bool, progress: &LayerProgress, busy: bool, k: &Kit) -> El {
    let m = colors();
    let n = l.number;
    let LayerProgress { reviewed, chapters, unposted: comments, posted, .. } = progress.clone();
    let done = posted || (chapters > 0 && reviewed >= chapters);
    let lead = if done {
        rune::icon(&icons::CHECK, 12.0).color(m.success)
    } else {
        text(format!("{:02}", idx + 1)).font(ty::META_MONO).color(if active { m.fg } else { m.fg_muted })
    };
    let mut p = row()
        .key(format!("review/stack/{n}"))
        .role("tab")
        .label(format!("#{n} {}", l.title))
        .checked(active)
        .help(format!(
            "#{n}: {}\n{} → {}{}{}",
            l.title,
            l.head,
            l.base,
            if l.one_way { "\nHas a one-way door chapter" } else { "" },
            layer_post_text(progress).map(|t| format!("\n{t}")).unwrap_or_default()
        ))
        .h(size::ROW_H)
        .px(8.0)
        .gap(8.0)
        .center_y()
        .radius(size::RADIUS_MD)
        .child(lead)
        .child(text(format!("#{n}")).font(ty::META_MONO).color(if active { m.fg } else { m.fg_muted }))
        .child(
            text(short_title(&l.title).to_owned())
                .font(if active { ty::LABEL_MEDIUM } else { ty::LABEL })
                .color(if active { m.fg } else { m.fg_muted })
                .truncate()
                .min_w(48.0)
                // Posted or a comment count shares the active pill: give its title less room so three pills fit at 1440.
                .max_w(if !active { 120.0 } else if posted || comments > 0 { 170.0 } else { 280.0 }),
        );
    if l.one_way {
        p = p.child(Badge::new("One-way").variant(BadgeVariant::Danger).icon(&ARROW_RIGHT).build(k));
    }
    p = p.child(text(format!("{reviewed}/{chapters}")).font(ty::COUNT).color(m.fg_muted).help("Chapters reviewed"));
    if posted {
        p = p.child(text("Posted").key(format!("review/stack/{n}/posted")).font(ty::META).color(m.fg_muted).nowrap());
    }
    if comments > 0 {
        // After a post these are a follow-up still to send: the count stands out.
        let (fill, ink) = if posted { (crate::theme::tint(m.muted, m.warning, 0.22), m.warning) } else { (m.muted, m.fg_muted) };
        let plural = if comments == 1 { "" } else { "s" };
        p = p.child(
            row()
                .key(format!("review/stack/{n}/unposted"))
                .h(18.0)
                .px(4.0)
                .gap(4.0)
                .radius(size::RADIUS_SM)
                .fill(fill)
                .center_y()
                .help(if posted {
                    format!("{comments} comment{plural} written since you posted, not on the pull request yet")
                } else {
                    format!("{comments} comment{plural}")
                })
                .child(rune::icon(&icons::MESSAGE_SQUARE, 11.0).color(ink))
                .child(text(comments.to_string()).font(ty::COUNT).color(ink)),
        );
    }
    if active {
        p.fill(m.muted).border(1.0, m.border_strong)
    } else if busy {
        p.opacity(0.5).disabled(true)
    } else {
        k.focus_ring(
            p.hover_fill(m.hover)
                .press_fill(m.muted)
                .focusable(true)
                .on_press(move |s: &mut State, tx: &mut Tx| select_layer(s, n, tx)),
            2.0,
            0.0,
        )
    }
}

/// "Review posted to #1482. View on GitHub · Next in stack: #1485 · Dismiss". After a post,
/// "Next in stack" is the one next action, so it carries the primary action, until something new is
/// written here: then the header's "Post 1 new" is the next step and this one is neutral.
pub fn posted_banner(s: &State, r: &Review, k: &Kit) -> Option<El> {
    let m = colors();
    if !matches!(r.submitted, Some(Submitted::Posted { .. })) || s.review_ui.shell.banner_dismissed {
        return None;
    }
    let stack = r.stack.as_ref().filter(|st| st.len() > 1)?;
    let n = pr_number(r)?;
    let idx = stack.iter().position(|l| l.number == n)?;
    let mut b = row()
        .key("review/banner")
        .role("status")
        .w_full()
        .px(16.0)
        .py(8.0)
        .gap(12.0)
        .center_y()
        .fill(crate::theme::tint(m.bg, m.success, 0.08))
        .border_sides([0.0, 0.0, 1.0, 0.0], m.success.alpha(0.3))
        .child(rune::icon(&icons::CIRCLE_CHECK, 16.0).color(m.success))
        .child(
            text(if r.posted.len() > 1 { format!("Follow-up posted to #{n}.") } else { format!("Review posted to #{n}.") })
                .font(ty::LABEL)
                .color(m.success),
        )
        .child(
            Link::new("View on GitHub")
                .color(m.success)
                .underline(LinkUnderline::Always)
                .on_press(view_on_github)
                .build(k)
                .key("review/banner/view"),
        );
    if let Some(next) = stack.get(idx + 1) {
        let nn = next.number;
        let leads = banner_next_leads(s, r);
        let next = Button::new(format!("Next in stack: #{nn}"))
            .trailing(rune::icon(&ARROW_RIGHT, 14.0).color(if leads { m.primary_fg } else { m.fg }))
            .on_press(move |s: &mut State, tx: &mut Tx| select_layer(s, nn, tx));
        b = b.child(ui::primary_when_actionable(next, leads, k).key("review/banner/next"));
    }
    b = b.child(spacer()).child(
        Button::new("Dismiss")
            .variant(ButtonVariant::Ghost)
            .on_press(|s: &mut State| s.review_ui.shell.banner_dismissed = true)
            .build(k)
            .key("review/banner/dismiss"),
    );
    Some(b)
}

/// A real guide whose change has moved on since it was written: it says so, and Regenerate
/// writes it for the change as it is now.
pub fn out_of_date_banner(s: &State, k: &Kit) -> Option<El> {
    if !super::job::out_of_date(s) {
        return None;
    }
    let m = colors();
    let what = match s.review_ui.real.as_ref().map(|x| &x.target) {
        Some(ReviewTarget::PullRequest(_)) => "The pull request has new commits since this guide was written.",
        Some(ReviewTarget::Branch) => "The branch has changed since this guide was written.",
        _ => "The changes have moved on since this guide was written.",
    };
    let tone = &k.c.warning;
    Some(
        row()
            .key("review/out-of-date")
            .role("status")
            .w_full()
            .px(16.0)
            .py(8.0)
            .gap(12.0)
            .center_y()
            .fill(tone.bg)
            .border_sides([0.0, 0.0, 1.0, 0.0], tone.border)
            .child(rune::icon(&icons::HISTORY, 16.0).color(tone.icon))
            .child(text(what).font(ty::LABEL).color(m.fg).truncate().shrink())
            .child(spacer())
            .child(
                Button::new("Regenerate")
                    .icon(&icons::REFRESH_CW)
                    .on_press(|s: &mut State| dialogs::open_regenerate(s))
                    .build(k)
                    .key("review/out-of-date/regenerate"),
            ),
    )
}

/// A pull request's guide kept after only its title or description changed: said quietly, since
/// the guide still fits the code. A line of its own: the header cuts its source line, and
/// drops it in a narrow window.
pub fn older_words_line(s: &State) -> Option<El> {
    if !super::job::older_words(s) {
        return None;
    }
    let m = colors();
    Some(
        row()
            .key("review/older-words")
            .role("status")
            .w_full()
            .px(16.0)
            .py(5.0)
            .border_sides([0.0, 0.0, 1.0, 0.0], m.border)
            .child(text("This guide was written before the title or description changed.").font(ty::META).color(m.fg_muted)),
    )
}

/// The banner's "Next in stack" is the one next step (accented) while nothing
/// is left to post here. With something new written, the header's follow-up is.
pub(super) fn banner_next_leads(s: &State, r: &Review) -> bool {
    header_primary(s, r).is_none()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::views::review::{chapters, frame};

    fn primary_key(s: &State) -> Option<&'static str> {
        header_primary(s, s.review.as_ref().unwrap())
    }

    #[test]
    fn the_card_has_the_primary_action_while_chapters_remain() {
        let mut s = State::new();
        dialogs::ready_1482(&mut s);
        assert!(frame::reading_on(&s), "Start reading is the primary on the Briefing");
        assert_eq!(primary_key(&s), None, "Approve waits while nothing is read");
        frame::go(&mut s, frame::Stop::Card(1), frame::UNDERSTAND);
        assert_eq!(primary_key(&s), None, "and on an unread one-way door");

        let n = s.review.as_ref().unwrap().guide.as_ref().unwrap().sections.len();
        for i in 0..n {
            chapters::set_reviewed(&mut s, i, true);
        }
        assert!(!frame::reading_on(&s));
        assert_eq!(primary_key(&s), Some("review/approve"), "every chapter read: Approve is the next step");

        s.review.as_mut().unwrap().global_comments.push(crate::guide::GlobalComment {
            id: 1,
            text: "Split the drop.".into(),
            severity: crate::guide::Severity::Blocking,
        });
        assert_eq!(primary_key(&s), Some("review/post"), "with something written, Post review");

        dialogs::record_post(&mut s, 0.0, ReviewAction::Comment, true);
        assert_eq!(primary_key(&s), None, "posted: the banner's Next in stack has it");
        assert!(banner_next_leads(&s, s.review.as_ref().unwrap()));
    }

    /// The header's post button for the open review, as [`posted_buttons`] draws it.
    fn button(s: &State) -> PostButton {
        let r = s.review.as_ref().unwrap();
        let when = dialogs::posted::posted_ago(s, r).unwrap();
        post_button(r.last_post().unwrap().action, r.unsent(), &when)
    }

    fn settle(rt: &mut rune::Runtime<State>) {
        for _ in 0..20 {
            rt.frame(1.0 / 60.0);
        }
    }

    #[test]
    fn posted_is_disabled_until_something_is_new() {
        let mut rt = rt_wide();
        rt.update(|s, _| dialogs::scene_posted_nothing_new(s));
        settle(&mut rt);
        assert_eq!(
            button(&rt.state),
            PostButton { label: "Posted".into(), enabled: false, help: "Nothing new since you posted · 4 min ago".into() }
        );
        assert_eq!(primary_key(&rt.state), None, "a disabled button is never the primary");
        assert!(banner_next_leads(&rt.state, rt.state.review.as_ref().unwrap()), "Next in stack is");
        assert!(rt.find("review/posted/view").is_some(), "View on GitHub sits beside it");
        rt.click("review/post");
        settle(&mut rt);
        assert_eq!(rt.state.review_ui.dialogs.open, dialogs::Open::None, "Posted is not a second post");

        // A new comment brings the button back, as the one primary.
        rt.update(|s, _| {
            s.review.as_mut().unwrap().global_comments.push(crate::guide::GlobalComment {
                id: 50,
                text: "One more thing.".into(),
                severity: crate::guide::Severity::Nit,
            });
        });
        settle(&mut rt);
        let b = button(&rt.state);
        assert_eq!((b.label.as_str(), b.enabled), ("Post 1 new", true));
        assert_eq!(primary_key(&rt.state), Some("review/post"));
        assert!(!banner_next_leads(&rt.state, rt.state.review.as_ref().unwrap()), "only one primary action: the banner steps back");
        assert_eq!(submit_label(&rt.state, rt.state.review.as_ref().unwrap()), Some("Post follow-up"));
        rt.click("review/post");
        settle(&mut rt);
        assert_eq!(rt.state.review_ui.dialogs.open, dialogs::Open::Submit, "it opens the follow-up");
    }

    #[test]
    fn the_button_counts_new_and_edited_apart() {
        let mut s = State::new();
        dialogs::scene_posted_followup(&mut s);
        assert_eq!(button(&s).label, "Post 2 new, 1 edited");
        assert_eq!(
            button(&s).help,
            "Post a follow-up review: 2 new comments, 1 edited. What you posted 4 min ago is not sent again."
        );
        // Undo the edit and drop the new ones: nothing is new again.
        let mut t = State::new();
        dialogs::scene_posted_nothing_new(&mut t);
        let original = t.review.as_ref().unwrap().line_comments[0].text.clone();
        let r = s.review.as_mut().unwrap();
        r.line_comments.retain(|c| c.id != 6);
        r.section_comments.retain(|c| c.id != 7);
        assert_eq!(button(&s).label, "Post 1 edited");
        s.review.as_mut().unwrap().line_comments[0].text = original;
        assert!(!button(&s).enabled, "an edit put back is not an edit");
    }

    #[test]
    fn approve_stays_for_a_decision_change_until_you_approved() {
        let mut rt = rt_wide();
        rt.update(|s, _| dialogs::scene_posted_nothing_new(s));
        settle(&mut rt);
        assert!(rt.find("review/approve").is_some(), "posted as Comment: Approve is the decision change");
        rt.click("review/approve");
        settle(&mut rt);
        assert_eq!(rt.state.review_ui.dialogs.open, dialogs::Open::Submit);
        assert_eq!(rt.state.review_ui.dialogs.action, Some(ReviewAction::Approve));
        rt.update(|s, _| {
            dialogs::close(s);
            dialogs::record_post(s, 0.0, ReviewAction::Approve, false);
        });
        settle(&mut rt);
        assert!(rt.find("review/approve").is_none(), "approved: nothing left to approve");
        assert_eq!(button(&rt.state).label, "Approved");
    }

    #[test]
    fn the_stack_bar_says_posted_and_what_is_still_to_post() {
        let mut rt = rt_wide();
        rt.update(|s, _| dialogs::scene_posted_nothing_new(s));
        settle(&mut rt);
        let progress = |s: &State, n: u32| {
            let r = s.review.as_ref().unwrap();
            let l = r.stack.as_ref().unwrap().iter().find(|l| l.number == n).unwrap().clone();
            layer_progress(s, r, &l)
        };
        let p = progress(&rt.state, 1482);
        assert!(p.posted && p.unposted == 0);
        assert_eq!(layer_post_text(&p).as_deref(), Some("Review posted 4 min ago"));
        assert!(rt.find("review/stack/1482/posted").is_some());
        assert!(rt.find("review/stack/1482/unposted").is_none(), "its posted comments are not counted as waiting");
        assert!(!progress(&rt.state, 1485).posted);

        rt.update(|s, _| dialogs::scene_posted_followup(s));
        settle(&mut rt);
        let p = progress(&rt.state, 1482);
        assert_eq!((p.posted, p.unposted), (true, 3), "2 new and 1 edited wait on the posted layer");
        assert_eq!(layer_post_text(&p).as_deref(), Some("Review posted 4 min ago · 3 comments written since, not posted yet"));
        assert!(rt.find("review/stack/1482/unposted").is_some());

        // Step to the next layer: #1482 keeps its state in the bar, and Finish stack counts
        // only what was never posted.
        rt.update(|s, tx| select_layer(s, 1485, tx));
        for _ in 0..600 {
            rt.frame(1.0 / 60.0);
        }
        let p = progress(&rt.state, 1482);
        assert_eq!((p.posted, p.unposted), (true, 3), "kept with its guide while you are on another layer");
        rt.click("review/stack/finish");
        settle(&mut rt);
        assert_eq!(
            rt.state.review.as_ref().unwrap().submitted,
            Some(Submitted::Printed { approved: false, comments: 3 }),
            "Finish stack prints the 3 unposted comments, not the 4 already on #1482"
        );
    }

    #[test]
    fn coming_back_to_a_posted_layer_keeps_what_was_posted() {
        let mut rt = rt_wide();
        rt.update(|s, _| dialogs::scene_posted_followup(s));
        settle(&mut rt);
        rt.update(|s, tx| select_layer(s, 1485, tx));
        for _ in 0..600 {
            rt.frame(1.0 / 60.0);
        }
        rt.update(|s, tx| select_layer(s, 1482, tx));
        settle(&mut rt);
        let r = rt.state.review.as_ref().unwrap();
        assert_eq!(pr_number(r), Some(1482));
        assert!(r.has_posted() && r.submitted.is_none(), "its posts stay with its guide; the banner is gone");
        assert_eq!(r.total_comments(), 6, "the posted comments are still here, marked, not cleared");
        assert_eq!(r.unsent(), crate::guide::Unsent { new: 2, edited: 1 });
        assert_eq!(button(&rt.state).label, "Post 2 new, 1 edited", "and only the rest is offered to post");
        assert!(rt.find("review/banner").is_none());
    }

    fn rt(size: (f32, f32)) -> rune::Runtime<State> {
        let mut rt = rune::App::new(crate::spec()).headless_runtime(size, rune::Env::new(true, 1.0));
        rt.update(|s, _| {
            dialogs::ready_1482(s);
            s.diff_mode = DiffMode::Split;
        });
        for _ in 0..20 {
            rt.frame(1.0 / 60.0);
        }
        rt
    }

    #[test]
    fn one_column_shows_only_the_pr_you_are_on_and_unified_code() {
        let mut rt = rt((960.0, 600.0));
        assert!(frame::is_compact(&rt.state));
        assert!(rt.find("review/stack/1482").is_some(), "the PR you are on");
        assert!(rt.find("review/stack/1479").is_none() && rt.find("review/stack/1485").is_none(), "only that one");
        assert!(rt.find("review/stack/position").is_some(), "with where it sits: 2 of 3");
        assert_eq!(chapters::diff_mode(&rt.state), DiffMode::Unified, "one column draws unified");
        rt.click("review/diff-mode/segment0");
        rt.frame(1.0 / 60.0);
        assert_eq!(chapters::diff_mode(&rt.state), DiffMode::Unified, "Split is disabled there");
        assert_eq!(rt.state.diff_mode, DiffMode::Split, "and the setting is kept for a wider window");

        let rt = rt_wide();
        assert!(rt.find("review/stack/1479").is_some() && rt.find("review/stack/1485").is_some(), "wide: every layer");
        assert!(rt.find("review/stack/position").is_none());
        assert_eq!(chapters::diff_mode(&rt.state), DiffMode::Split);
    }

    fn rt_wide() -> rune::Runtime<State> {
        rt((1440.0, 900.0))
    }
}
