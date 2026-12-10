//! Pull requests: inbox list ("Waiting on you" | "Yours") and the PR detail
//! (header, Conversation / Files changed tabs, review bar). See docs/DESIGN.md.
//!
//! Everything mutates mock `State` only: commenting, reviewing and checking out
//! a branch never touch git or the network.

use rune::{El, ScrollSpec, TextEdit, Tx, col, el, row, spacer, text};
use rune_kit::{
    Badge, BadgeVariant, Button, ButtonVariant, Kit, RadioGroup, RadioItem, SegmentedControl,
    TextArea,
};

use crate::icons;
use crate::state::*;
use crate::theme::{mila, size, ty};
use crate::ui;

/// Detail tab.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PrTab {
    #[default]
    Conversation,
    Files,
}

/// The verdict picked in the review bar.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ReviewKind {
    #[default]
    Approve,
    RequestChanges,
    Comment,
}

impl ReviewKind {
    const ALL: [ReviewKind; 3] = [ReviewKind::Approve, ReviewKind::RequestChanges, ReviewKind::Comment];

    fn label(self) -> &'static str {
        match self {
            ReviewKind::Approve => "Approve",
            ReviewKind::RequestChanges => "Request changes",
            ReviewKind::Comment => "Comment",
        }
    }

    /// Approving needs no summary; the other verdicts do (as on GitHub).
    fn needs_summary(self) -> bool {
        self != ReviewKind::Approve
    }
}

/// View-local state for this area (embedded in `State`).
#[derive(Default)]
pub struct PullRequestsUi {
    pub tab: PrTab,
    /// New-comment composer.
    pub comment: TextEdit,
    pub review_kind: ReviewKind,
    /// Review summary.
    pub review: TextEdit,
    /// Lines picked in a file's diff (click, Shift-click or drag the line numbers):
    /// their composer is open under the last one.
    pub line_draft: Option<LineDraft>,
    pub line_text: TextEdit,
}

/// A range of one file of a PR, being commented on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LineDraft {
    pub number: u32,
    pub file: String,
    pub side: crate::guide::Side,
    pub start: u32,
    pub end: u32,
}

// ---------------------------------------------------------------------------
// Selection

/// PRs listed under `filter`.
fn listed(s: &State, filter: PrFilter) -> Vec<&PullRequest> {
    match filter {
        PrFilter::WaitingOnYou => s.waiting_on_you().collect(),
        PrFilter::Yours => s.your_prs().collect(),
    }
}

/// The PR shown in the detail: the selected one when it belongs to this list
/// (or to no list at all, e.g. a deep link or a PR you just reviewed),
/// otherwise the first listed PR.
fn shown<'a>(s: &'a State, list: &[&'a PullRequest]) -> Option<&'a PullRequest> {
    let selected = s.selected_pr.and_then(|n| s.pull_requests.iter().find(|p| p.number == n));
    match selected {
        Some(p) if list.iter().any(|l| l.number == p.number) => Some(p),
        Some(p) if !(p.mine || p.review_requested) => Some(p),
        _ => list.first().copied(),
    }
}

fn pr_mut(s: &mut State, number: u32) -> Option<&mut PullRequest> {
    s.pull_requests.iter_mut().find(|p| p.number == number)
}

/// Select a PR in the list and mark it read.
pub fn select(s: &mut State, number: u32) {
    s.selected_pr = Some(number);
    if let Some(p) = pr_mut(s, number) {
        p.unread = false;
    }
}

// ---------------------------------------------------------------------------
// Actions (mock only)

/// Add the composer's text as a comment by the signed-in account.
fn add_comment(s: &mut State, number: u32, tx: &mut Tx) {
    let body = s.prs_ui.comment.text.trim().to_owned();
    if body.is_empty() {
        return;
    }
    let comment = own_comment(s, body);
    if let Some(p) = pr_mut(s, number) {
        p.comments.push(comment);
        s.prs_ui.comment.clear();
        s.toast(format!("Commented on #{number}"), false, tx);
    }
}

/// Submit the review: clears the request, records a summary comment, toasts.
fn submit_review(s: &mut State, number: u32, tx: &mut Tx) {
    let kind = s.prs_ui.review_kind;
    let summary = s.prs_ui.review.text.trim().to_owned();
    if kind.needs_summary() && summary.is_empty() {
        return;
    }
    let verdict = match kind {
        ReviewKind::Approve => "Approved these changes",
        ReviewKind::RequestChanges => "Requested changes",
        ReviewKind::Comment => "Reviewed",
    };
    let body = if summary.is_empty() { format!("{verdict}.") } else { format!("{verdict}: {summary}") };
    let comment = own_comment(s, body);
    let Some(p) = pr_mut(s, number) else { return };
    p.review_requested = false;
    p.comments.push(comment);
    s.prs_ui.review.clear();
    s.prs_ui.review_kind = ReviewKind::default();
    s.prs_ui.tab = PrTab::Conversation;
    s.toast(format!("Review submitted on #{number} · {}", kind.label()), false, tx);
}

/// Lines picked in a file's diff: open (or move) the composer onto them. Shift on
/// the keyboard grows the open range to the line.
fn pick_lines(s: &mut State, number: u32, file: &str, c: crate::views::diff::select::Commit, tx: &mut Tx) {
    let ui = &mut s.prs_ui;
    let (start, end) = match ui.line_draft.as_ref() {
        Some(d) if c.shift && d.number == number && d.file == file && d.side == c.side => (d.start.min(c.start), d.end.max(c.end)),
        _ => (c.start, c.end),
    };
    ui.line_draft = Some(LineDraft { number, file: file.to_owned(), side: c.side, start, end });
    ui.line_text.focused = true;
    tx.focus("prs/line-composer/input", false);
    tx.scroll_into_view("prs/line-composer");
}

fn cancel_line_comment(s: &mut State) {
    s.prs_ui.line_draft = None;
    s.prs_ui.line_text = TextEdit::default();
}

/// Post the line composer's text to the conversation, on the range's last line.
fn add_line_comment(s: &mut State, tx: &mut Tx) {
    let body = s.prs_ui.line_text.text.trim().to_owned();
    let Some(d) = s.prs_ui.line_draft.clone() else { return };
    if body.is_empty() {
        return;
    }
    let mut comment = own_comment(s, body);
    comment.location = Some((d.file.clone(), d.end));
    if let Some(p) = pr_mut(s, d.number) {
        p.comments.push(comment);
        cancel_line_comment(s);
        s.toast(format!("Commented on {}:{}", d.file, d.end), false, tx);
    }
}

fn own_comment(s: &State, body: String) -> PrComment {
    PrComment {
        author: s.account.login.clone(),
        author_initials: s.account.initials.clone(),
        age: "just now".into(),
        body,
        location: None,
    }
}

/// Switch to the PR's head branch, creating a local branch for it if needed.
fn check_out(s: &mut State, number: u32, tx: &mut Tx) {
    let Some(p) = s.pull_requests.iter().find(|p| p.number == number) else { return };
    let (head, title, age, author) = (p.head.clone(), p.title.clone(), p.age.clone(), p.author.clone());
    let message = match s.branches.iter().position(|b| b.name == head) {
        Some(i) => {
            s.current_branch = i;
            format!("Switched to {head}")
        }
        None => {
            s.branches.push(Branch {
                name: head.clone(),
                ahead: 0,
                behind: 0,
                published: true,
                last_commit_summary: title,
                last_commit_age: age,
                author,
                pull_request: Some(number),
            });
            s.current_branch = s.branches.len() - 1;
            format!("Checked out {head} from origin")
        }
    };
    s.toast(message, false, tx);
}

// ---------------------------------------------------------------------------
// View

pub fn view(s: &State, filter: PrFilter, k: &Kit, _layer: &mut Vec<El>) -> El {
    let list = listed(s, filter);
    let current = shown(s, &list);
    row()
        .key("prs")
        .grow(1.0)
        .h_full()
        .min_h(0.0)
        .min_w(0.0)
        .child(list_pane(s, filter, &list, current.map(|p| p.number), k))
        .child(match current {
            Some(p) => detail(s, p, k),
            None => detail_empty(filter),
        })
}

/// The PR shown under `filter`, if any.
fn shown_for(s: &State, filter: PrFilter) -> Option<&PullRequest> {
    let list = listed(s, filter);
    shown(s, &list)
}

/// Whether this page shows its own primary (the cherry "Submit review"), so the toolbar's
/// sync button stays neutral here.
pub fn has_primary(s: &State, filter: PrFilter) -> bool {
    shown_for(s, filter).is_some_and(|p| p.review_requested && !p.mine)
}

/// Whether a diff is on screen (the "Files changed" tab of a PR with files).
pub fn shows_diff(s: &State, filter: PrFilter) -> bool {
    s.prs_ui.tab == PrTab::Files && shown_for(s, filter).is_some_and(|p| !p.files.is_empty())
}

/// A kit whose segmented "selected" pill is `raised`, so it reads against the page.
fn segmented_kit(k: &Kit) -> Kit {
    let mut tk = k.clone();
    tk.c.bg_base = mila().raised;
    tk
}

// ----- Middle list

fn list_pane(s: &State, filter: PrFilter, list: &[&PullRequest], selected: Option<u32>, k: &Kit) -> El {
    let m = mila();
    let waiting = s.waiting_on_you().count();
    let yours = s.your_prs().count();
    let picked = match filter {
        PrFilter::WaitingOnYou => 0,
        PrFilter::Yours => 1,
    };
    let mut tabs = SegmentedControl::new(&["Waiting on you", "Yours"], Some(picked))
        .label("Pull request filter")
        .width(None)
        .shortcut(0, crate::app::keys::WAITING_PRS)
        .shortcut(1, crate::app::keys::YOUR_PRS)
        .on_pick(|s: &mut State, i: usize, _tx: &mut Tx| {
            let f = if i == 0 { PrFilter::WaitingOnYou } else { PrFilter::Yours };
            if s.route != Route::PullRequests(f) {
                s.selected_pr = None;
                s.navigate(Route::PullRequests(f));
            }
        });
    if let Some(c) = ui::count_chip(waiting) {
        tabs = tabs.trailing(0, c);
    }
    if let Some(c) = ui::count_chip(yours) {
        tabs = tabs.trailing(1, c);
    }
    let tabs = tabs.build(&segmented_kit(k));

    let body = if list.is_empty() {
        list_empty(filter)
    } else {
        let mut rows = ui::list_body("prs/rows", "Pull requests");
        for p in list {
            rows = rows.child(pr_row(p, selected == Some(p.number), k));
        }
        rows
    };

    col()
        .key("prs/list")
        .w(size::LIST_W)
        .h_full()
        .min_h(0.0)
        .fill(m.pane)
        .border_sides([0.0, 1.0, 0.0, 0.0], m.border)
        .child(ui::list_header("prs/filter").px(8.0).child(tabs.grow(1.0)))
        .child(body)
}

fn state_icon(state: PrState) -> El {
    let m = mila();
    match state {
        PrState::Open => ui::icon(&icons::GIT_PULL_REQUEST, m.success),
        PrState::Draft => ui::icon(&icons::GIT_PULL_REQUEST, m.fg_faint),
        PrState::Merged => ui::icon(&icons::GIT_MERGE, m.fg_muted),
        PrState::Closed => ui::icon(&icons::GIT_PULL_REQUEST, m.danger),
    }
}

/// Checks as a glyph (never a dot, so it can't be mistaken for the unread marker).
fn checks_glyph(checks: ChecksState, size: f32) -> El {
    let m = mila();
    let (icon, color, help) = match checks {
        ChecksState::Passing => (&icons::CIRCLE_CHECK, m.success, "Checks passing"),
        ChecksState::Failing => (&icons::CIRCLE_X, m.danger, "Checks failing"),
        ChecksState::Pending => (&icons::CIRCLE_DOT, m.warning, "Checks pending"),
    };
    rune::icon(icon, size).color(color).label(help).help(help)
}

fn pr_row(p: &PullRequest, selected: bool, k: &Kit) -> El {
    let m = mila();
    let number = p.number;
    let meta = row()
        .items_center()
        .gap(8.0)
        .w_full()
        .child(
            text(format!("#{} · {} · {}", p.number, p.author, p.age))
                .font(ty::META)
                .color(m.fg_muted)
                .truncate()
                .shrink()
                .min_w(0.0),
        )
        .child(spacer())
        .child(checks_glyph(p.checks, 12.0))
        .child(super::diff::stats(p.additions, p.deletions));
    // Unread: a heavier title plus the cherry unread dot.
    let title = row()
        .items_start()
        .gap(8.0)
        .w_full()
        .child(
            text(p.title.clone())
                .font(if p.unread { ty::LABEL_SEMIBOLD } else { ty::LABEL_MEDIUM })
                .color(m.fg)
                .wrap()
                .shrink()
                .grow(1.0),
        )
        .child(row().h(20.0).w(8.0).center().child(if p.unread {
            el().size(8.0, 8.0).radius(4.0).fill(m.primary).label("Unread").help("Unread")
        } else {
            el()
        }));
    let e = row()
        .key(format!("prs/row/{number}"))
        .label(format!("#{number} {}", p.title))
        .items_start()
        .gap(8.0)
        .w_full()
        .px(8.0)
        .py(8.0)
        .child(row().h(20.0).center().child(state_icon(p.state)))
        .child(col().grow(1.0).min_w(0.0).gap(4.0).child(title).child(meta));
    ui::pages_list_option(e, k, selected).press_on_return().on_press(move |s: &mut State| select(s, number))
}

fn list_empty(filter: PrFilter) -> El {
    let (icon, title, hint) = match filter {
        PrFilter::WaitingOnYou => (&icons::INBOX, "Nothing waiting on you", "Review requests from your team land here."),
        PrFilter::Yours => (
            &icons::GIT_PULL_REQUEST,
            "No pull requests yet",
            "Open one from a branch's overview once it's pushed.",
        ),
    };
    ui::empty_state("prs/list-empty", ui::EmptyKind::List, icon, title, hint, None)
}

fn detail_empty(filter: PrFilter) -> El {
    let hint = match filter {
        PrFilter::WaitingOnYou => "You're all caught up.",
        PrFilter::Yours => "Pull requests you open show up under Yours.",
    };
    col().key("prs/detail").grow(1.0).min_w(0.0).h_full().child(ui::empty_state(
        "prs/detail-empty",
        ui::EmptyKind::Detail,
        &icons::GIT_PULL_REQUEST,
        "No pull request selected",
        hint,
        None,
    ))
}

// ----- Detail

fn detail(s: &State, p: &PullRequest, k: &Kit) -> El {
    let ui = &s.prs_ui;
    let tab_index = match ui.tab {
        PrTab::Conversation => 0,
        PrTab::Files => 1,
    };
    let mut tabs = SegmentedControl::new(&["Conversation", "Files changed"], Some(tab_index))
        .label("Pull request sections")
        .fit()
        .on_pick(|s: &mut State, i: usize, _tx: &mut Tx| {
            s.prs_ui.tab = if i == 0 { PrTab::Conversation } else { PrTab::Files };
        });
    if let Some(c) = ui::count_chip(p.comments.len()) {
        tabs = tabs.trailing(0, c);
    }
    if let Some(c) = ui::count_chip(p.files.len()) {
        tabs = tabs.trailing(1, c);
    }
    let tabs = tabs.build(&segmented_kit(k));

    let body = match ui.tab {
        PrTab::Conversation => conversation(s, p, k),
        PrTab::Files => files(s, p, k),
    };

    let mut d = col()
        .key("prs/detail")
        .grow(1.0)
        .min_w(0.0)
        .h_full()
        .min_h(0.0)
        .child(header(p, k))
        .child(row().key("prs/tabs").px(size::DETAIL_PX).pb(12.0).child(tabs))
        .child(
            col()
                .key(format!("prs/body/{}", p.number))
                .grow(1.0)
                .min_h(0.0)
                .w_full()
                .border_sides([1.0, 0.0, 0.0, 0.0], mila().border)
                .scroll(ScrollSpec::default())
                .child(body),
        );
    if p.review_requested && !p.mine {
        d = d.child(review_bar(s, p, k));
    }
    d
}

fn state_pill(state: PrState, k: &Kit) -> El {
    let (label, variant, icon) = match state {
        PrState::Open => ("Open", BadgeVariant::Success, &icons::GIT_PULL_REQUEST),
        PrState::Draft => ("Draft", BadgeVariant::Neutral, &icons::GIT_PULL_REQUEST),
        PrState::Merged => ("Merged", BadgeVariant::Subtle, &icons::GIT_MERGE),
        PrState::Closed => ("Closed", BadgeVariant::Danger, &icons::GIT_PULL_REQUEST),
    };
    Badge::new(label).variant(variant).icon(icon).build(k)
}

/// Title (full width, `#n` in the same run) over the status line, with the actions at the
/// status line's right end.
fn header(p: &PullRequest, k: &Kit) -> El {
    let m = mila();
    let number = p.number;
    let mono = |s: &str| {
        row()
            .px(4.0)
            .radius(size::RADIUS_SM)
            .fill(m.muted)
            .child(text(s.to_owned()).font(ty::LABEL_MONO).color(m.fg))
    };
    let verb = match p.state {
        PrState::Merged => "merged",
        PrState::Closed => "wanted to merge",
        _ => "wants to merge",
    };
    let status = row()
        .items_center()
        .gap(8.0)
        .flex_wrap()
        .shrink()
        .min_w(0.0)
        .mr(16.0)
        .child(state_pill(p.state, k))
        .child(text(p.author.clone()).font(ty::LABEL_MEDIUM).color(m.fg))
        .child(text(verb).font(ty::LABEL).color(m.fg_muted))
        .child(mono(&p.head))
        .child(text("into").font(ty::LABEL).color(m.fg_muted))
        .child(mono(&p.base))
        .child(checks_glyph(p.checks, 14.0));

    let actions = row()
        .key("prs/actions")
        .gap(4.0)
        .items_center()
        .child(
            Button::new("Check out branch")
                .icon(&icons::GIT_BRANCH)
                .help(format!("Switch to {}", p.head))
                .on_press(move |s: &mut State, tx: &mut Tx| check_out(s, number, tx))
                .build(k)
                .key("prs/checkout"),
        )
        .child(
            Button::new("Guided review")
                .icon(&icons::BOOK_OPEN)
                .variant(ButtonVariant::Ghost)
                .help("Read this pull request chapter by chapter")
                .on_press(move |s: &mut State, tx: &mut Tx| {
                    crate::views::review::start(s, crate::guide::ReviewTarget::PullRequest(number), tx)
                })
                .build(k)
                .key("prs/guided-review"),
        )
        .child(
            rune_kit::IconButton::new(&icons::EXTERNAL_LINK)
                .variant(rune_kit::IconButtonVariant::GhostMuted)
                .label("Open on GitHub")
                .on_press(move |s: &mut State, tx: &mut Tx| {
                    let url = format!("github.com/{}/pull/{number}", s.repo().full_name());
                    s.toast(format!("Would open {url}"), false, tx);
                })
                .build(k)
                .key("prs/open-github"),
        );

    let title_text = format!("{} #{number}", p.title);
    let mut num = rune::Span::new(p.title.len(), title_text.len());
    num.color = Some(m.fg_faint);
    num.weight = Some(400.0);
    let title = text(title_text).font(ty::TITLE).color(m.fg).spans(vec![num]).wrap().w_full().selectable(true);

    col()
        .key("prs/header")
        .w_full()
        .gap(12.0)
        .px(size::DETAIL_PX)
        .pt(size::DETAIL_PT)
        .pb(16.0)
        .child(title)
        // Status and actions share a line when they fit; otherwise the actions wrap below.
        .child(row().w_full().items_center().justify_between().flex_wrap().gap(8.0).child(status).child(actions))
}

// ----- Conversation

fn conversation(s: &State, p: &PullRequest, k: &Kit) -> El {
    let m = mila();
    let number = p.number;
    let opened = entry(
        &format!("prs/{number}/opened"),
        &p.author_initials,
        &p.author,
        &format!("opened this {}", p.age),
        None,
        if p.body.is_empty() { "No description provided." } else { &p.body },
        k,
    );

    let mut feed = col().key(format!("prs/{number}/feed")).w_full().max_w(size::READING_W).gap(16.0).child(opened);
    for (i, c) in p.comments.iter().enumerate() {
        feed = feed.child(entry(
            &format!("prs/{number}/comment/{i}"),
            &c.author_initials,
            &c.author,
            &c.age,
            c.location.as_ref().map(|(path, line)| format!("{path}:{line}")),
            &c.body,
            k,
        ));
    }

    let empty = s.prs_ui.comment.text.trim().is_empty();
    let composer = col()
        .key("prs/composer")
        .w_full()
        .gap(8.0)
        .child(
            row()
                .gap(12.0)
                .items_start()
                .w_full()
                .child(ui::avatar(&s.account.initials, 28.0, true))
                .child(
                    col().grow(1.0).min_w(0.0).child(
                        TextArea::new(&s.prs_ui.comment)
                            .placeholder("Leave a comment")
                            .label("New comment")
                            .width(None)
                            .auto_grow(3, 10)
                            .return_inserts_newline(true)
                            .on_edit(|s: &mut State| &mut s.prs_ui.comment)
                            .on_submit(move |s: &mut State, tx: &mut Tx| add_comment(s, number, tx))
                            .build(k)
                            .key("prs/comment-input"),
                    ),
                ),
        )
        .child(
            row()
                .w_full()
                .items_center()
                .pl(40.0)
                .gap(8.0)
                .child(text("Ctrl ↵ to comment").font(ty::META).color(m.fg_faint))
                .child(spacer())
                .child(
                    Button::new("Comment")
                        .icon(&icons::MESSAGE_SQUARE)
                        .disabled(empty)
                        .on_press(move |s: &mut State, tx: &mut Tx| add_comment(s, number, tx))
                        .build(k)
                        .key("prs/comment-button"),
                ),
        );

    col()
        .key(format!("prs/{number}/conversation"))
        .w_full()
        .gap(20.0)
        .px(size::DETAIL_PX)
        .py(20.0)
        .child(feed)
        .child(row().w_full().max_w(size::READING_W).child(composer))
}

/// One timeline entry: avatar, author, age, optional inline location, body (markdown).
fn entry(key: &str, initials: &str, author: &str, age: &str, location: Option<String>, body: &str, k: &Kit) -> El {
    let m = mila();
    let mut head = row()
        .items_center()
        .gap(8.0)
        .w_full()
        .px(12.0)
        .h(36.0)
        .fill(m.surface)
        .border_sides([0.0, 0.0, 1.0, 0.0], m.border)
        .child(text(author.to_owned()).font(ty::LABEL_SEMIBOLD).color(m.fg))
        .child(text(age.to_owned()).font(ty::META).color(m.fg_muted));
    if let Some(loc) = location {
        head = head.child(spacer()).child(
            row()
                .items_center()
                .gap(4.0)
                .shrink()
                .min_w(0.0)
                .child(rune::icon(&icons::FILE, 12.0).color(m.fg_muted))
                .child(text(loc).font(ty::META_MONO).color(m.fg_muted).truncate()),
        );
    }
    let card = col()
        .grow(1.0)
        .min_w(0.0)
        .radius(size::RADIUS_LG)
        .border(1.0, m.border)
        .clip_rounded(size::RADIUS_LG)
        .child(head)
        .child(
            col()
                .w_full()
                .padding(12.0)
                .child(rune_kit::markdown::Markdown::new(body.to_owned()).selectable(true).build(k).w_full()),
        );
    row()
        .key(key.to_owned())
        .w_full()
        .gap(12.0)
        .items_start()
        .child(ui::avatar(initials, 28.0, true))
        .child(card)
}

// ----- Files changed

fn files(s: &State, p: &PullRequest, k: &Kit) -> El {
    let mut c = col().key(format!("prs/{}/files", p.number)).w_full().gap(16.0).px(size::DETAIL_PX).py(20.0);
    for (i, f) in p.files.iter().enumerate() {
        c = c.child(file_diff(s, p.number, i, f, k));
    }
    c
}

/// One file of the PR, via the shared renderer, framed as a card. Its line numbers
/// select lines to comment on; the composer opens under the range.
fn file_diff(s: &State, number: u32, i: usize, f: &FileDiff, k: &Kit) -> El {
    use std::rc::Rc;
    let m = mila();
    let path = f.path.clone();
    let draft = s.prs_ui.line_draft.as_ref().filter(|d| d.number == number && d.file == f.path);
    let (open_path, pick_path) = (path.clone(), path.clone());
    let comments = super::diff::Comments {
        scope: format!("prs/{number}/{path}"),
        open: Rc::new(move |s: &State| {
            s.prs_ui.line_draft.as_ref().filter(|d| d.number == number && d.file == open_path).map(|d| (d.side, d.start, d.end))
        }),
        commit: Rc::new(move |s: &mut State, c, tx: &mut Tx| pick_lines(s, number, &pick_path, c, tx)),
        composer: draft.map(|d| line_composer(s, d, k)),
    };
    col()
        .key(format!("prs/{number}/file/{i}/card"))
        .w_full()
        .min_w(0.0)
        .radius(size::RADIUS_LG)
        .border(1.0, m.border)
        .clip_rounded(size::RADIUS_LG)
        .child(super::diff::file_diff_with(s, &format!("prs/{number}/file/{i}"), f, s.diff_mode, Some(comments), k))
}

/// The composer under picked lines: which lines, the field, Cancel / Comment.
fn line_composer(s: &State, d: &LineDraft, k: &Kit) -> El {
    let m = mila();
    let lines = if d.start == d.end { format!("Line {}", d.start) } else { format!("Lines {}–{}", d.start, d.end) };
    let name = d.file.rsplit('/').next().unwrap_or(&d.file).to_owned();
    let side = if d.side == crate::guide::Side::Deletions { " (removed)" } else { "" };
    let empty = s.prs_ui.line_text.text.trim().is_empty();
    col()
        .key("prs/line-composer")
        .on_mount(|_: &mut State, tx: &mut Tx| tx.scroll_into_view("prs/line-composer"))
        .w_full()
        .gap(8.0)
        .px(16.0)
        .py(12.0)
        .fill(m.surface)
        .border_sides([1.0, 0.0, 1.0, 0.0], m.border)
        .child(
            row()
                .gap(8.0)
                .items_center()
                .child(rune::icon(&icons::MESSAGE_SQUARE, 14.0).color(m.fg_muted))
                .child(text(format!("{lines}{side}")).font(ty::LABEL_MEDIUM).color(m.fg).nowrap())
                .child(text(name.clone()).font(ty::META_MONO).color(m.fg_muted).truncate().shrink().min_w(0.0)),
        )
        .child(
            TextArea::new(&s.prs_ui.line_text)
                .placeholder("Leave a comment")
                .label(format!("Comment on {} of {name}", lines.to_lowercase()))
                .width(None)
                .auto_grow(2, 8)
                .return_inserts_newline(true)
                .on_edit(|s: &mut State| &mut s.prs_ui.line_text)
                .on_submit(add_line_comment)
                .build(k)
                .key("prs/line-composer/input"),
        )
        .child(
            row()
                .w_full()
                .items_center()
                .gap(8.0)
                .child(text("Ctrl ↵ to comment · posts to the conversation").font(ty::META).color(m.fg_faint))
                .child(spacer())
                .child(
                    Button::new("Cancel")
                        .variant(ButtonVariant::Ghost)
                        .on_press(cancel_line_comment)
                        .build(k)
                        .key("prs/line-composer/cancel"),
                )
                .child(
                    Button::new("Comment")
                        .icon(&icons::MESSAGE_SQUARE)
                        .disabled(empty)
                        .on_press(add_line_comment)
                        .build(k)
                        .key("prs/line-composer/save"),
                ),
        )
}

// ----- Review bar

/// One header line across the bar; the verdict radios and the summary top-aligned under
/// it; "Submit review" bottom-aligned with the summary.
fn review_bar(s: &State, p: &PullRequest, k: &Kit) -> El {
    let m = mila();
    let ui = &s.prs_ui;
    let number = p.number;

    // The bar's header line names the group; the radios carry no second label.
    let mut choices = RadioGroup::new();
    for kind in ReviewKind::ALL {
        choices = choices.item(
            RadioItem::new(kind.label(), ui.review_kind == kind).on_select(move |s: &mut State| s.prs_ui.review_kind = kind),
        );
    }

    let blocked = ui.review_kind.needs_summary() && ui.review.text.trim().is_empty();
    let placeholder = match ui.review_kind {
        ReviewKind::Approve => "Summary (optional)",
        _ => "Summary (required)",
    };
    // Cherry only once it can be submitted (rule: a disabled primary is never cherry).
    let submit = Button::new("Submit review").disabled(blocked).on_press(move |s: &mut State, tx: &mut Tx| submit_review(s, number, tx));
    let submit = ui::cherry_when_actionable(submit, !blocked, k).key("prs/submit-review");

    let head = row()
        .w_full()
        .gap(8.0)
        .items_center()
        .child(text("Your review").font(ty::LABEL_MEDIUM).color(m.fg))
        .child(text(format!("{} requested your review", p.author)).font(ty::META).color(m.fg_muted));

    col()
        .key("prs/review")
        .w_full()
        .gap(12.0)
        .px(size::DETAIL_PX)
        .py(16.0)
        .fill(m.surface)
        .border_sides([1.0, 0.0, 0.0, 0.0], m.border)
        .child(head)
        .child(
            row()
                .w_full()
                .gap(24.0)
                .items_start()
                .child(col().key("prs/review/choice").w(160.0).child(choices.build(k)))
                .child(
                    col()
                        .key("prs/review/summary")
                        .grow(1.0)
                        .min_w(0.0)
                        .gap(8.0)
                        .child(
                            TextArea::new(&ui.review)
                                .placeholder(placeholder)
                                .label("Review summary")
                                .width(None)
                                .auto_grow(2, 6)
                                .return_inserts_newline(true)
                                .on_edit(|s: &mut State| &mut s.prs_ui.review)
                                .on_submit(move |s: &mut State, tx: &mut Tx| submit_review(s, number, tx))
                                .build(k)
                                .key("prs/review-input"),
                        )
                        .child(row().w_full().justify_end().child(submit)),
                ),
        )
}

// ---------------------------------------------------------------------------
// Headless scenes (`app::SCENES`)

/// PR #1482, "Files changed" tab.
pub fn scene_files(s: &mut State) {
    s.open_pull_request(1482);
    select(s, 1482);
    s.prs_ui.tab = PrTab::Files;
}

/// PR #1482's files with lines 29–33 of `client.ts` picked and a comment typed.
pub fn scene_line_comment(s: &mut State) {
    scene_files(s);
    s.prs_ui.line_draft = Some(LineDraft {
        number: 1482,
        file: crate::mock_guide::CLIENT.into(),
        side: crate::guide::Side::Additions,
        start: 29,
        end: 33,
    });
    s.prs_ui.line_text = TextEdit::new("Two genuine refunds of the same amount on one payment share this key.");
}

/// PR #1482 with "Request changes" picked and a summary typed.
pub fn scene_review(s: &mut State) {
    s.open_pull_request(1482);
    select(s, 1482);
    s.prs_ui.review_kind = ReviewKind::RequestChanges;
    s.prs_ui.review = TextEdit::new("Please gate the backfill behind a flag.");
}

/// PR #1482 right after approving it (no longer waiting on you).
pub fn scene_reviewed(s: &mut State) {
    s.open_pull_request(1482);
    select(s, 1482);
    let comment = own_comment(s, "Approved these changes.".into());
    if let Some(p) = pr_mut(s, 1482) {
        p.review_requested = false;
        p.unread = false;
        p.comments.push(comment);
    }
}

/// "Waiting on you" with nothing waiting.
pub fn scene_empty(s: &mut State) {
    for p in &mut s.pull_requests {
        p.review_requested = false;
    }
    s.route = Route::PullRequests(PrFilter::WaitingOnYou);
}
