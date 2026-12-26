//! The review's status pages: idle ("Review a pull request"), fetching,
//! generating (progress log, heartbeat, skeleton), error and the done screens.
//! Ported from guided-review `src/web/App.tsx` (WorkingHeading, Heartbeat,
//! DoneScreen), `pr.tsx` (PullRequestStart) and `viewer/GuideSkeleton.tsx`.
//!
//! Fetching, generating and error are drawn in the ready guide's own frame
//! ([`frame_shell`]): a chapter-bar strip, then one card with the guide column
//! on the left and the work on the right, at the same gutters and widths as
//! [`super::frame`]. The status sits where the guide will land, and the page
//! never scrolls, so nothing jumps when the guide arrives. The done screens sit
//! in the same card.
//!
//! OWNER: review shell agent.

use rune::{El, ScrollSpec, Tx, col, el, row, spacer, text};
use rune_kit::{Button, ButtonVariant, Callout, Kit, Skeleton, Spinner};

use super::dialogs::{self, LinkForm};
use super::frame::{self, Stop};
use super::job::{self, Blocked, Gathered, Phase, Session};
use super::shell_header::source_line;
use crate::guide::{Review, ReviewAction, ReviewTarget, Submitted, TestsMode};
use crate::icons;
use crate::state::*;
use crate::theme::{primary_kit, colors, size, ty};
use crate::ui;

/// Height of the chapter bar ([`super::frame::bar`]).
const BAR_H: f32 = 48.0;
/// A card's header row and footer (as in [`super::frame`]).
const HEAD_H: f32 = size::PANE_HEADER_H;
const FOOT_H: f32 = 52.0;

/// A scrolling page column with the guide's padding, content centred (idle only).
fn page(key: &str, max_w: f32, content: El) -> El {
    col()
        .key(key.to_owned())
        .grow(1.0)
        .min_h(0.0)
        .w_full()
        .items_center()
        .scroll(ScrollSpec::default())
        .child(col().w_full().max_w(max_w).px(40.0).py(32.0).child(content))
}

/// What leads a lifecycle heading: a spinner while working, a danger dot on error.
enum Lead {
    Working,
    Failed,
}

/// The shared lifecycle heading: lead + H1, then a body sentence.
fn lifecycle(key: &str, lead: Lead, title: &str, detail: String, k: &Kit) -> El {
    let m = colors();
    let lead = match lead {
        Lead::Working => Spinner::new().size(16.0).color(m.fg_muted).build(k),
        Lead::Failed => row().size(16.0, 16.0).center().child(el().size(8.0, 8.0).radius(4.0).fill(m.danger)),
    };
    col().key(key.to_owned()).w_full().child(
        col()
            .key("review/working")
            .w_full()
            .gap(8.0)
            .child(row().gap(12.0).center_y().child(lead).child(text(title.to_owned()).font(ty::H1).color(m.fg).wrap().grow(1.0).shrink().min_w(0.0)))
            .child(text(detail).font(ty::BODY).color(m.fg_muted).wrap()),
    )
}

// ---------------------------------------------------------------------------
// The frame, before the guide is ready

/// A placeholder bar `w` × `h`: pulsing while working, still after an error
/// (a pulse would say "still loading").
fn ph(live: bool, w: f32, h: f32, k: &Kit) -> El {
    let m = colors();
    if live { Skeleton::new().size(w, h).color(m.muted).build(k) } else { el().size(w, h).radius(size::RADIUS_SM).fill(m.muted) }
}

/// A placeholder bar `frac` of its parent's width, so it never outgrows its box.
fn ph_frac(live: bool, frac: f32, h: f32, k: &Kit) -> El {
    let m = colors();
    let b = if live { Skeleton::new().height(h).color(m.muted).build(k) } else { el().h(h).radius(size::RADIUS_SM).fill(m.muted) };
    b.w_frac(frac)
}

/// The ready frame's shape with `status` at the top of the guide column: the
/// chapter bar (picker and ticks), then the card (tabs, the guide's shape; the
/// plan and its footer), sized as [`super::frame`] sizes them.
fn frame_shell(s: &State, key: &str, status: El, live: bool, k: &Kit) -> El {
    shell_at(key, status, live, frame::is_compact(s), frame::left_w(s, Stop::Briefing), k)
}

/// [`frame_shell`] at a given width: `compact` one column, else a `lw` guide column.
fn shell_at(key: &str, status: El, live: bool, compact: bool, lw: f32, k: &Kit) -> El {
    let m = colors();
    let (pad, pad_y) = if compact { (12.0, 8.0) } else { (20.0, 12.0) };

    // The chapter bar: a picker and the segment ticks.
    let mut bar = row()
        .key("review/skeleton/bar")
        .w_full()
        .h(BAR_H)
        .min_h(BAR_H)
        .px(pad)
        .gap(12.0)
        .center_y()
        .fill(m.bg)
        .border_sides([0.0, 0.0, 1.0, 0.0], m.border)
        .a11y_hidden()
        .child(
            row()
                .w(if compact { 300.0 } else { 440.0 })
                .shrink()
                .min_w(0.0)
                .h(size::BUTTON_H)
                .px(12.0)
                .gap(10.0)
                .center_y()
                .radius(size::RADIUS_MD)
                .border(1.0, m.border)
                .child(ph(live, 28.0, 10.0, k))
                .child(ph(live, 180.0, 10.0, k)),
        );
    if !compact {
        let mut ticks = row().gap(4.0).center_y();
        for w in [6.0, 20.0, 20.0, 20.0, 20.0, 20.0, 20.0] {
            ticks = ticks.child(el().size(w, 4.0).radius(2.0).fill(m.border_strong));
        }
        bar = bar.child(ticks);
    }

    let strip = |labels: &[f32]| {
        let mut r = row().w_full().h(HEAD_H).min_h(HEAD_H).px(18.0).gap(18.0).center_y().border_sides([0.0, 0.0, 1.0, 0.0], m.border).a11y_hidden();
        for w in labels {
            r = r.child(ph(live, *w, 10.0, k));
        }
        r
    };

    // The guide column: the status where the guide will land, then the guide's shape.
    let mut shape = col().key("review/skeleton/guide-shape").w_full().gap(10.0).pt(8.0).a11y_hidden();
    shape = shape.child(ph_frac(live, 0.7, 18.0, k)).child(ph_frac(live, 0.92, 10.0, k)).child(ph_frac(live, 0.8, 10.0, k)).child(ph_frac(live, 0.55, 10.0, k));
    shape = shape.child(
        col()
            .w_full()
            .mt(8.0)
            .padding(12.0)
            .gap(10.0)
            .radius(size::RADIUS_MD)
            .border(1.0, m.border)
            .opacity(0.7)
            .child(ph(live, 110.0, 10.0, k))
            .child(ph_frac(live, 0.9, 10.0, k))
            .child(ph_frac(live, 0.75, 10.0, k))
            .child(ph_frac(live, 0.84, 10.0, k)),
    );
    // An inner pane, as in the ready card: an error's details can run long.
    let guide_body = col().key("review/skeleton/guide-body").w_full().grow(1.0).min_h(0.0).scroll(ScrollSpec::default()).scroll_edge_fade(28.0).child(
        col().w_full().px(24.0).pt(20.0).pb(20.0).gap(20.0).child(status).child(shape),
    );
    let foot = |live: bool| {
        row()
            .w_full()
            .h(FOOT_H)
            .min_h(FOOT_H)
            .px(16.0)
            .gap(8.0)
            .center_y()
            .border_sides([1.0, 0.0, 0.0, 0.0], m.border)
            .a11y_hidden()
            .child(ph(live, 160.0, 10.0, k))
            .child(spacer())
            .child(ph(live, 128.0, size::BUTTON_H, k))
    };

    let card = if compact {
        col().child(strip(&[36.0, 56.0, 72.0])).child(guide_body).child(foot(live))
    } else {
        let mut plan = col().key("review/skeleton/plan").w_full().grow(1.0).min_h(0.0).a11y_hidden();
        let group = || row().w_full().h(28.0).min_h(28.0).px(20.0).center_y().fill(m.pane).border_sides([1.0, 0.0, 1.0, 0.0], m.border).child(ph(live, 64.0, 8.0, k));
        let plan_row = |i: usize, tall: bool| {
            let mut body = col().grow(1.0).min_w(0.0).gap(8.0).child(ph_frac(live, 0.6, 12.0, k)).child(ph_frac(live, 0.42, 10.0, k));
            if tall {
                body = body.child(ph_frac(live, 0.8, 10.0, k)).child(row().gap(8.0).child(ph(live, 96.0, 22.0, k)).child(ph(live, 120.0, 22.0, k)));
            }
            row()
                .w_full()
                .px(20.0)
                .py(12.0)
                .gap(14.0)
                .items_start()
                .border_sides([0.0, 0.0, 1.0, 0.0], m.border)
                .opacity(1.0 - i as f32 * 0.12)
                .child(ph(live, 16.0, 10.0, k))
                .child(body)
                .child(ph(live, 16.0, 16.0, k))
        };
        plan = plan
            .child(plan_row(0, false))
            .child(group())
            .child(plan_row(1, false))
            .child(plan_row(2, true))
            .child(plan_row(3, false))
            .child(group())
            .child(plan_row(4, false))
            .child(plan_row(5, false));
        row()
            .items_stretch()
            .child(
                col()
                    .key("review/skeleton/guide")
                    .w(lw)
                    .min_w(lw)
                    .min_h(0.0)
                    .border_sides([0.0, 1.0, 0.0, 0.0], m.border)
                    .child(strip(&[56.0, 72.0, 80.0, 72.0]))
                    .child(guide_body),
            )
            .child(
                col()
                    .key("review/skeleton/work")
                    .grow(1.0)
                    .w(0.0)
                    .min_w(0.0)
                    .min_h(0.0)
                    .child(strip(&[72.0]))
                    .child(plan)
                    .child(foot(live)),
            )
    };
    let card = card
        .key("review/skeleton")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .min_w(0.0)
        .radius(size::RADIUS_LG)
        .border(1.0, m.border)
        .border_layout()
        .fill(m.surface)
        .clip_rounded(size::RADIUS_LG)
        // The skeleton card is the ready card: its width decides one column or two.
        .on_layout(|s: &mut State, rect: [f32; 4]| {
            if (s.review_ui.frame.card_w - rect[2]).abs() > 0.5 {
                s.review_ui.frame.card_w = rect[2];
            }
        });

    col()
        .key(key.to_owned())
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .child(bar)
        .child(col().key("review/skeleton/area").w_full().grow(1.0).min_h(0.0).px(pad).py(pad_y).child(card))
}

// ---------------------------------------------------------------------------
// Idle

pub fn idle(s: &State, k: &Kit) -> El {
    let m = colors();
    let source = |key: &str, label: &str, icon: &'static rune::Icon, detail: String, target: ReviewTarget, enabled| {
        let card = row().key(key).role("button").label(label)
            .grow(1.0).w(0.0).min_w(0.0).h(74.0).px(16.0).gap(12.0).center_y()
            .fill(m.surface).border(1.0, m.border).radius(size::RADIUS_LG)
            .child(ui::icon(icon, m.fg_muted))
            .child(col().grow(1.0).shrink().min_w(0.0).gap(3.0)
                .child(text(label.to_owned()).font(ty::ROW_TITLE).color(if enabled { m.fg } else { m.fg_muted }))
                .child(text(detail).font(ty::LABEL).color(m.fg_muted).truncate()));
        if enabled {
            ui::pressable(card.child(ui::icon(&icons::CHEVRON_RIGHT, m.fg_muted)), k)
                .on_press(move |s: &mut State, tx: &mut Tx| super::start(s, target.clone(), tx))
        } else {
            card.disabled(true)
        }
    };
    let changes = match s.changes.len() {
        0 => "Working tree clean".to_owned(),
        1 => "1 changed file".to_owned(),
        n => format!("{n} changed files"),
    };
    let local = source("review/start-local", "Local changes", &icons::FILE_DIFF,
        changes, ReviewTarget::LocalChanges, !s.changes.is_empty());
    let can_review_branch = if s.is_local() {
        !s.commits.is_empty()
    } else {
        !super::files_for(s, &ReviewTarget::Branch).is_empty()
    };
    let branch = source("review/start-branch", "Current branch", &icons::GIT_BRANCH,
        s.branch().name.clone(), ReviewTarget::Branch, can_review_branch);
    let content = col()
        .key("review/idle")
        .w_full()
        .pt(16.0)
        .child(text("What would you like to review?").font(ty::DISPLAY).color(m.fg).wrap())
        .child(text(if s.is_local() {
            "Inspect each patch and mark it reviewed as you go."
        } else {
            "Read changes by chapter, inspect the diff and leave feedback."
        })
            .font(ty::BODY).color(m.fg_muted).wrap().mt(8.0))
        .child(row().w_full().gap(12.0).mt(24.0).child(local).child(branch));
    let content = if s.is_local() {
        content.child(
            Button::new("Open pull requests")
                .icon(&icons::GIT_PULL_REQUEST)
                .on_press(|s: &mut State| s.navigate(Route::PullRequests(PrFilter::All)))
                .build(k)
                .key("review/open-pr")
                .mt(24.0),
        )
    } else {
        content
            .child(ui::eyebrow("Pull request link or number").mt(32.0))
            .child(dialogs::pr_link_form(s, k, LinkForm::Page).mt(10.0))
            .child(dialogs::recent_prs(s, k, LinkForm::Page))
    };
    page("review/page", 720.0, content)
}

// ---------------------------------------------------------------------------
// Working

pub fn fetching(s: &State, k: &Kit) -> El {
    let status = lifecycle(
        "review/fetching",
        Lead::Working,
        "Opening the pull request",
        "Fetching its diff and description from GitHub.".into(),
        k,
    );
    frame_shell(s, "review/page", status, true, k)
}

/// "12s", "1m 05s".
fn clock(sec: f64) -> String {
    let sec = sec.max(0.0).floor() as u64;
    if sec < 60 { format!("{sec}s") } else { format!("{}m {:02}s", sec / 60, sec % 60) }
}

pub fn generating(s: &State, r: &Review, progress: &[String], total: f64, quiet: f64, k: &Kit) -> El {
    let agent = format!("Claude ({})", s.settings.guide.model);
    let pr = match r.target {
        ReviewTarget::PullRequest(n) => format!("{}#{n}, ", s.repo().full_name()),
        _ => String::new(),
    };
    let n = r.files.len();
    let detail = format!(
        "{agent} is reading {pr}{n} changed file{}, and sorting them into chapters: the core change first, then its effects, then the glue.",
        if n == 1 { "" } else { "s" }
    );
    let content = lifecycle("review/generating", Lead::Working, "Writing the guide", detail, k);
    // Heartbeat: a model reasoning quietly looks exactly like a hung job.
    let beat = if quiet >= 10.0 {
        format!("Still thinking… {} since the last step", clock(quiet))
    } else {
        "Working".to_owned()
    };
    let content = progress_log(content, progress, beat, format!("· {} so far", clock(total)));
    frame_shell(s, "review/page", content, true, k)
}

/// The last six progress lines under `content`, then the heartbeat row.
fn progress_log(mut content: El, progress: &[String], beat: String, so_far: String) -> El {
    let m = colors();
    let log_font = ty::META_MONO.lh(20.0);
    if !progress.is_empty() {
        let shown = &progress[progress.len().saturating_sub(job::SHOWN)..];
        let mut log = col()
            .key("review/progress-log")
            .role("log")
            .label("Progress")
            .w_full()
            .mt(16.0)
            .px(12.0)
            .py(8.0)
            .radius(size::RADIUS_LG)
            .border(1.0, m.border)
            .fill(m.surface);
        for (i, line) in shown.iter().enumerate() {
            let last = i + 1 == shown.len();
            log = log.child(
                row()
                    .gap(8.0)
                    .w_full()
                    .child(text(if last { "›" } else { "·" }).font(log_font).color(if last { m.fg } else { m.fg_muted }))
                    .child(text(line.clone()).font(log_font).color(if last { m.fg } else { m.fg_muted }).truncate()),
            );
        }
        content = content.child(log);
    }

    content.child(
        row()
            .key("review/heartbeat")
            .mt(8.0)
            .gap(8.0)
            .center_y()
            .child(text(beat).font(log_font).color(m.fg_muted))
            .child(text(so_far).font(log_font).color(m.fg_muted)),
    )
}

// ---------------------------------------------------------------------------
// Error

/// The plain sentence for an error, and the raw output behind it (if there is more).
fn explain(message: &str) -> (String, Option<String>) {
    let msg = message.trim();
    if !msg.contains('\n') {
        return (msg.to_owned(), None);
    }
    let human = if msg.to_lowercase().contains("overloaded") {
        "Claude is overloaded, so it stopped before it wrote the guide. Nothing was posted. Try again in a minute.".to_owned()
    } else {
        msg.rsplit("\n\n").next().unwrap_or(msg).trim().to_owned()
    };
    (human, Some(msg.to_owned()))
}

pub fn error(s: &State, message: &str, k: &Kit) -> El {
    let m = colors();
    let (human, raw) = explain(message);
    let mut content = lifecycle("review/error", Lead::Failed, "The guide could not be written", human, k).child(
        row().mt(16.0).gap(8.0).child(
            Button::new("Try again")
                .icon(&icons::REFRESH_CW)
                .variant(ButtonVariant::Contrast)
                .control_size(rune_kit::ControlSize::Large)
                .on_press(|s: &mut State, tx: &mut Tx| super::retry(s, tx))
                .build(&primary_kit(k))
                .key("review/try-again"),
        ),
    );
    if let Some(raw) = raw {
        let open = s.review_ui.shell.error_details_open;
        // A disclosure that reads as one: a chevron that turns, and the word.
        content = content.child(
            Button::new("Details")
                .icon(if open { &icons::CHEVRON_DOWN } else { &icons::CHEVRON_RIGHT })
                .variant(ButtonVariant::Ghost)
                .control_size(rune_kit::ControlSize::Small)
                .help(if open { "Hide what the agent printed" } else { "Show what the agent printed" })
                .on_press(|s: &mut State| s.review_ui.shell.error_details_open = !s.review_ui.shell.error_details_open)
                .build(k)
                .key("review/error/toggle")
                .expanded(open)
                .mt(12.0)
                .self_start(),
        );
        if open {
            content = content.child(
                col()
                    .key("review/error/details")
                    .w_full()
                    .mt(8.0)
                    .px(16.0)
                    .py(12.0)
                    .radius(size::RADIUS_MD)
                    .border(1.0, m.border)
                    .fill(m.bg)
                    .child(text(raw).font(ty::LABEL_MONO).color(m.fg_muted).wrap_anywhere().selectable(true)),
            );
        }
    }
    frame_shell(s, "review/page", content, false, k)
}

// ---------------------------------------------------------------------------
// Done

pub fn done(s: &State, r: &Review, k: &Kit) -> El {
    let m = colors();
    let plural = |n: usize, one: &str| if n == 1 { format!("1 {one}") } else { format!("{n} {one}s") };
    let is_pr = super::pr_number(r).is_some();
    let printed = matches!(r.submitted, Some(Submitted::Printed { .. }));
    let (title, body) = match &r.submitted {
        Some(Submitted::Posted { action, inline }) => {
            let verb = match action {
                ReviewAction::Approve => "Approved",
                ReviewAction::RequestChanges => "Changes requested",
                ReviewAction::Comment => "Review posted",
            };
            let lead = if *inline > 0 { format!("{} posted. ", plural(*inline, "inline comment")) } else { String::new() };
            (format!("{verb} on GitHub"), format!("{lead}{} has your review.", source_line(s, r).split(" · ").next().unwrap_or("")))
        }
        Some(Submitted::Printed { approved, comments }) => {
            let with = if *comments > 0 { format!(" with {}", plural(*comments, "comment")) } else { String::new() };
            ((if *approved { "Approved" } else { "Feedback sent" }).to_owned(), format!("Slice printed your review{with}."))
        }
        None => (String::new(), String::new()),
    };

    // Nothing waits on the reviewer here: no primary button.
    let back = if is_pr { "Back to pull requests" } else { "Back to changes" };
    let mut actions = row().gap(8.0).center().mt(24.0).child(
        Button::new(back)
            .icon(if is_pr { &icons::GIT_PULL_REQUEST } else { &icons::FILE_DIFF })
            .control_size(rune_kit::ControlSize::Large)
            .on_press(|s: &mut State| super::leave(s))
            .build(k)
            .key("review/done/back"),
    );
    if printed {
        actions = actions.child(
            Button::new("Copy review")
                .icon(&icons::COPY)
                .variant(ButtonVariant::Ghost)
                .control_size(rune_kit::ControlSize::Large)
                .help("Copy the review as Markdown")
                .on_press(|s: &mut State, tx: &mut Tx| super::copy_review(s, tx))
                .build(k)
                .key("review/done/copy"),
        );
    }
    if let (true, Some(n)) = (matches!(r.submitted, Some(Submitted::Posted { .. })), super::pr_number(r)) {
        actions = actions.child(
            Button::new("Open the pull request")
                .icon(&icons::EXTERNAL_LINK)
                .variant(ButtonVariant::Ghost)
                .control_size(rune_kit::ControlSize::Large)
                .on_press(move |s: &mut State, tx: &mut Tx| super::shell_header::open_pull_request(s, n, tx))
                .build(k)
                .key("review/done/open"),
        );
    }

    let content = col()
        .key("review/done")
        .w_full()
        .max_w(560.0)
        .px(24.0)
        .items_center()
        .child(
            row()
                .size(40.0, 40.0)
                .center()
                .radius(size::RADIUS_LG)
                .border(1.0, m.success.alpha(0.35))
                .fill(crate::theme::tint(m.bg, m.success, 0.10))
                .child(rune::icon(&icons::CHECK, 20.0).color(m.success)),
        )
        .child(text(title).font(ty::DISPLAY).color(m.fg).mt(20.0))
        .child(text(body).font(ty::BODY).color(m.fg_muted).wrap().align(rune::Align::Center).mt(8.0))
        .child(actions);
    // In the ready guide's card, so the review closes in place.
    let compact = frame::is_compact(s);
    let (pad, pad_y) = if compact { (12.0, 8.0) } else { (20.0, 12.0) };
    col().key("review/page").w_full().grow(1.0).min_h(0.0).px(pad).py(pad_y).child(
        col()
            .key("review/done/card")
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .center()
            .radius(size::RADIUS_LG)
            .border(1.0, m.border)
            .fill(m.surface)
            .clip_rounded(size::RADIUS_LG)
            .scroll(ScrollSpec::default())
            .child(content)
            .on_layout(|s: &mut State, rect: [f32; 4]| {
                if (s.review_ui.frame.card_w - rect[2]).abs() > 0.5 {
                    s.review_ui.frame.card_w = rect[2];
                }
            }),
    )
}

// ---------------------------------------------------------------------------
// A real target's guide, before it is ready

/// The guide page of a real target that has no guide yet: reading the change, the summary
/// card, writing the guide, or why it couldn't be written.
pub fn real(s: &State, x: &Session, k: &Kit, layer: &mut Vec<El>) -> El {
    let m = colors();
    let body = match &x.phase {
        Phase::Gathering(_) => {
            let detail = format!("Reading the patch and the repository’s glossary on {}.", place_name(&x.runner.place));
            frame_shell(s, "review/page", lifecycle("review/gathering", Lead::Working, "Reading the change", detail, k), true, k)
        }
        Phase::Unreadable(e) => failed(s, "review/unreadable", "The change could not be read", e.clone(), k),
        Phase::Idle(g) => summary(s, x, g, k),
        Phase::Running(r) => running(s, x, r, k),
        Phase::Failed(_, e) => error(s, &e.message, k),
        Phase::Ready(_) => idle(s, k),
    };
    dialogs::overlays(s, k, layer);
    col()
        .key("review")
        .grow(1.0)
        .min_w(0.0)
        .h_full()
        .min_h(0.0)
        .fill(m.bg)
        .child(super::shell_header::header(s, k, false))
        .child(body)
}

/// "this computer", "devbox".
fn place_name(place: &str) -> String {
    if place == job::HERE { "this computer".into() } else { place.to_owned() }
}

/// A failure with Try again (the error page's shape, its own title).
fn failed(s: &State, key: &str, title: &str, message: String, k: &Kit) -> El {
    let content = lifecycle(key, Lead::Failed, title, message, k).child(row().mt(16.0).gap(8.0).child(try_again(k)));
    frame_shell(s, "review/page", content, false, k)
}

fn try_again(k: &Kit) -> El {
    Button::new("Try again")
        .icon(&icons::REFRESH_CW)
        .variant(ButtonVariant::Contrast)
        .control_size(rune_kit::ControlSize::Large)
        .on_press(|s: &mut State, tx: &mut Tx| super::retry(s, tx))
        .build(&primary_kit(k))
        .key("review/try-again")
}

/// "0:42", "12:05".
pub(crate) fn minutes(sec: f64) -> String {
    let sec = sec.max(0.0).floor() as u64;
    format!("{}:{:02}", sec / 60, sec % 60)
}

/// "About 14 KB".
pub(crate) fn approx_size(bytes: usize) -> String {
    match bytes {
        0..1024 => format!("About {bytes} bytes"),
        1024..1_048_576 => format!("About {} KB", bytes.div_ceil(1024)),
        _ => format!("About {:.1} MB", bytes as f64 / 1_048_576.0),
    }
}

/// One fact on the summary card: a muted label, then its value.
pub(crate) fn fact(key: &str, label: &str, value: String, mono: bool) -> El {
    let m = colors();
    row()
        .key(key.to_owned())
        .w_full()
        .gap(12.0)
        .items_start()
        .child(text(label.to_owned()).font(ty::LABEL).color(m.fg_muted).w(120.0).min_w(120.0))
        .child(text(value).font(if mono { ty::LABEL_MONO } else { ty::LABEL }).color(m.fg).wrap().grow(1.0).min_w(0.0))
}

/// How many file rows the card lists before "and n more".
const FILE_ROWS: usize = 8;

/// The summary card: exactly what will be sent, where it runs, and Generate guide.
fn summary(s: &State, x: &Session, g: &Gathered, k: &Kit) -> El {
    let m = colors();
    let o = &g.outgoing;
    let runner = &x.runner;
    let tool = super::job::engine_label(o.harness, o.model.as_deref());
    let effort = o.effort.as_deref().map_or("default effort".to_owned(), |e| format!("{e} effort"));
    let detail = format!(
        "{} reads the change on {}, read-only, and sorts it into chapters. Nothing is sent until you start.",
        o.harness.name(),
        place_name(&o.place)
    );
    let mut content = col().key("review/guide/summary").w_full().gap(16.0).child(
        col()
            .w_full()
            .gap(8.0)
            .child(text("What will be sent").font(ty::H1).color(m.fg).wrap())
            .child(text(detail).font(ty::BODY).color(m.fg_muted).wrap()),
    );

    content = match &runner.blocked {
        None => content.child(
            row().w_full().gap(8.0).child(
                Button::new("Generate guide")
                    .icon(&icons::SPARKLES)
                    .variant(ButtonVariant::Contrast)
                    .control_size(rune_kit::ControlSize::Large)
                    .on_press(job::generate)
                    .build(&primary_kit(k))
                    .key("review/guide/generate"),
            ),
        ),
        Some(blocked) => content.child(blocker(s, blocked, k)),
    };

    let tests_label = match o.tests {
        TestsMode::Last => "Last (folded at the end)",
        TestsMode::Hide => "Hidden from the guide",
        TestsMode::Inline => "Inline in the chapters",
    };
    let mut facts = col()
        .key("review/guide/facts")
        .w_full()
        .gap(6.0)
        .child(fact("review/guide/tool", "Coding tool", format!("{tool} · {effort}"), false))
        .child(fact("review/guide/place", "Runs on", o.place.clone(), false))
        .child(fact("review/guide/tests", "Tests", tests_label.into(), false))
        .child(fact("review/guide/size", "Prompt", approx_size(o.bytes()), false));
    let mut extra: Vec<String> = Vec::new();
    if o.pr_text {
        extra.push("Pull request title and description".into());
    }
    if o.glossary {
        extra.push("Glossary".into());
    }
    if o.instructions {
        extra.push("Standing instructions".into());
    }
    if let Some(p) = &o.plan {
        extra.push(format!("Your plan ({} session, {} messages)", p.harness.name(), p.messages));
    }
    let extra = if extra.is_empty() { "Nothing else".to_owned() } else { extra.join(" · ") };
    facts = facts.child(fact("review/guide/also", "Also sent", extra, false));
    content = content.child(facts);

    let mut files = col().key("review/guide/files").w_full().gap(4.0).child(ui::eyebrow(&format!("Files · {}", o.files.len())));
    for (i, f) in o.files.iter().take(FILE_ROWS).enumerate() {
        files = files.child(
            row()
                .key(format!("review/guide/file/{i}"))
                .w_full()
                .gap(8.0)
                .center_y()
                .child(text(f.path.clone()).font(ty::LABEL_MONO).color(m.fg).truncate().grow(1.0).shrink().min_w(0.0))
                .child(crate::views::diff::stats(f.added, f.removed)),
        );
    }
    if o.files.len() > FILE_ROWS {
        files = files.child(text(format!("and {} more", o.files.len() - FILE_ROWS)).font(ty::LABEL).color(m.fg_muted));
    }
    content = content.child(files);
    if !o.skipped.is_empty() {
        let mut skipped = col()
            .key("review/guide/skipped")
            .w_full()
            .gap(4.0)
            .child(ui::eyebrow(&format!("Left out · {}", o.skipped.len())))
            .child(text("Lock files, bundles and generated files aren’t sent.").font(ty::LABEL).color(m.fg_muted).wrap());
        for (i, path) in o.skipped.iter().take(FILE_ROWS).enumerate() {
            skipped = skipped.child(text(path.clone()).key(format!("review/guide/skip/{i}")).font(ty::LABEL_MONO).color(m.fg_muted).truncate());
        }
        if o.skipped.len() > FILE_ROWS {
            skipped = skipped.child(text(format!("and {} more", o.skipped.len() - FILE_ROWS)).font(ty::LABEL).color(m.fg_muted));
        }
        content = content.child(skipped);
    }

    frame_shell(s, "review/page", content, false, k)
}

/// What a blocked AI tool is for, in [`blocked`]'s keys and copy.
pub(crate) struct Aim {
    /// Key prefix: "review/guide", "tools".
    pub key: &'static str,
    /// "write a guide".
    pub to: &'static str,
    /// "write the guide there".
    pub there: &'static str,
    /// Diff works without it (the guide).
    pub diff: bool,
}

const GUIDE: Aim = Aim { key: "review/guide", to: "write a guide", there: "write the guide there", diff: true };

/// Why no guide can be written now, and the way to fix it. Diff keeps working either way.
fn blocker(s: &State, blocked: &Blocked, k: &Kit) -> El {
    self::blocked(s, blocked, &GUIDE, k)
}

/// Why no AI tool can run now, and the way to fix it.
pub(crate) fn blocked(s: &State, blocked: &Blocked, aim: &Aim, k: &Kit) -> El {
    let key = |name: &str| format!("{}/{name}", aim.key);
    let (one, it) = if aim.diff { (" Diff works without one.", " Diff works without it.") } else { ("", "") };
    let mut out = col().key(key("blocked")).w_full().gap(12.0);
    match blocked {
        Blocked::Checking => {
            out = out.child(
                row()
                    .gap(8.0)
                    .center_y()
                    .child(Spinner::new().size(16.0).color(colors().fg_muted).build(k))
                    .child(text("Checking your coding tools…").font(ty::LABEL).color(colors().fg_muted)),
            );
        }
        Blocked::NotConnected => {
            out = out
                .child(
                    Callout::warning()
                        .title("No coding tool is connected")
                        .description(format!("Connect Codex or Claude Code and choose your preferred one in Settings → Account to {}.{one}", aim.to))
                        .build(k)
                        .key(key("not-connected")),
                )
                .child(
                    Button::new("Open Settings")
                        .icon(&icons::SETTINGS)
                        .on_press(|s: &mut State| crate::views::settings::open(s, SettingsTab::Account))
                        .build(k)
                        .key(key("settings"))
                        .self_start(),
                );
        }
        Blocked::HostSignedOut { host, harness } => {
            let (host_name, name, harness) = (host.as_str().to_owned(), harness.name(), *harness);
            let how = if harness.device_sign_in().is_some() {
                format!("Sign in to {name} on {host_name} to {}, next to the code.{it}", aim.there)
            } else {
                format!("Run `{}` on {host_name} in a terminal, then refresh.{it}", harness.terminal_command())
            };
            out = out
                .child(
                    Callout::warning()
                        .title(format!("No coding tool is signed in on {host_name}"))
                        .description(how)
                        .build(k)
                        .key(key("host-signed-out")),
                )
                .child(
                    Button::new(format!("Sign in on {host_name}"))
                        .icon(&icons::LOG_IN)
                        .on_press(move |s: &mut State, tx: &mut Tx| crate::accounts::sign_in_host(s, harness, tx))
                        .build(k)
                        .key(key("host-sign-in"))
                        .self_start(),
                );
            if let Some(panel) = crate::views::welcome::pending(s, k) {
                out = out.child(panel);
            }
        }
    }
    out
}

/// Writing the guide: the harness's own steps, the heartbeat, and Cancel.
fn running(s: &State, x: &Session, r: &job::Running, k: &Kit) -> El {
    let n = r.gathered.outgoing.files.len();
    let detail = format!(
        "{} is reading {n} changed file{} on {}, read-only, and sorting them into chapters: the core change first, then its effects, then the glue.",
        super::job::engine_label(r.runner.harness, r.runner.model.as_deref()),
        if n == 1 { "" } else { "s" },
        place_name(&r.runner.place),
    );
    let content = lifecycle("review/generating", Lead::Working, "Writing the guide", detail, k);
    let quiet = x.now - r.last_step;
    let beat = if quiet >= job::QUIET_SECS {
        format!("Still thinking… {} since the last step", minutes(quiet))
    } else {
        "Working".to_owned()
    };
    let content = progress_log(content, &r.progress, beat, format!("· {} so far", minutes(x.now - r.started))).child(
        Button::new("Cancel")
            .variant(ButtonVariant::Ghost)
            .help("Stop writing the guide")
            .on_press(|s: &mut State| job::cancel(s))
            .build(k)
            .key("review/guide/cancel")
            .mt(12.0)
            .self_start(),
    );
    frame_shell(s, "review/page", content, true, k)
}

#[cfg(test)]
mod tests {
    use rune::{App, Env, Runtime};

    use crate::state::State;

    fn page(size: (f32, f32), scene: fn(&mut State)) -> Runtime<State> {
        let mut rt = App::new(crate::spec()).headless_runtime(size, Env::new(true, 1.0));
        rt.update(|s, _| scene(s));
        for _ in 0..12 {
            rt.frame(1.0 / 60.0);
        }
        rt
    }

    fn bottom(rt: &Runtime<State>, key: &str) -> f32 {
        let r = rt.presented(key).unwrap_or_else(|| panic!("{key} is drawn")).0;
        r[1] + r[3]
    }

    #[test]
    fn loading_draws_the_ready_frame_and_does_not_scroll() {
        for scene in [crate::views::review::scene_fetching as fn(&mut State), crate::views::review::scene_generating] {
            let rt = page((1440.0, 900.0), scene);
            assert!(rt.find("review/skeleton/bar").is_some(), "a chapter-bar strip");
            assert!(rt.find("review/skeleton/guide").is_some() && rt.find("review/skeleton/work").is_some(), "two columns at 1440");
            assert!(bottom(&rt, "review/skeleton") <= 900.0, "the card fits the window: nothing page-scrolls");
            assert!(rt.find("review/working").is_some(), "the status sits in the guide column");
        }
    }

    #[test]
    fn loading_stacks_into_one_column_when_narrow() {
        let rt = page((960.0, 600.0), crate::views::review::scene_generating);
        assert!(rt.find("review/skeleton/work").is_none(), "one column at 960×600, as the ready card");
        assert!(bottom(&rt, "review/skeleton") <= 600.0);
        assert!(rt.find("review/progress-log").is_some());
    }

    #[test]
    fn an_error_keeps_the_frame_and_its_details_open_in_place() {
        let mut rt = page((1440.0, 900.0), crate::views::review::scene_error);
        assert!(rt.find("review/try-again").is_some());
        assert!(rt.find("review/error/details").is_none());
        rt.click("review/error/toggle");
        for _ in 0..6 {
            rt.frame(1.0 / 60.0);
        }
        assert!(rt.find("review/error/details").is_some(), "Details opens the agent's output");
        assert!(bottom(&rt, "review/skeleton") <= 900.0);
    }
}
