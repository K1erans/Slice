//! Pull request inbox. The demo is local. Connecting a checkout opens a
//! separate GitHub workspace with its own selected PR and action handlers.
pub(crate) mod auto_merge;
pub mod automations;
pub(crate) mod controls;
mod file_list;
pub(crate) mod memory_store;
pub mod guided;
mod open;
pub(crate) mod pending;
mod progress;
mod threads;
mod tools;
mod wiki_line;
mod workspace;

/// Review tools on the review page of local changes and a branch.
pub(crate) use tools::real_view::page as review_tools_page;
pub(crate) use tools::real::open as open_review_tools;
pub mod readiness;

use crate::github::{self, Action};
pub use controls::{ask_push, connect_button, connect_for_create};
pub use threads::{scene_live_threads, scene_live_threads_unresolved};
pub use workspace::{Workspace, filter};
pub use pending::{scene_live_outdated_note, scene_live_suggestion};
pub(crate) use progress::{flush, viewer_marks};
pub use tools::history::{scene_real_commits, scene_real_stack};
#[cfg(test)]
pub(crate) use tools::history;
pub(crate) use tools::scenes as tools_scenes;
pub use open::{scene_checkout_warning, scene_merged, scene_open_row};
pub use wiki_line::scene_wiki_line;
#[cfg(test)]
pub(crate) use workspace::send;
#[cfg(test)]
pub(crate) use workspace::{Dialog, REFRESH_SECS, open};

use rune::{El, ScrollSpec, TextEdit, Tx, col, el, row, spacer, text};
use rune_kit::{Badge, BadgeVariant, Button, ButtonVariant, Kit, RadioGroup, RadioItem, TextArea, TextInput};

use crate::icons;
use crate::state::*;
use crate::theme::{colors, size, ty};
use crate::ui;

/// A checkout as people name it: its folder here, `<host>:<path>` on a repository host.
fn place(location: &crate::local::Location) -> String {
    match location {
        crate::local::Location::Local(path) => path.display().to_string(),
        crate::local::Location::Remote { host, path } => host_place(host, path),
    }
}

/// `<host>:<path>`, a checkout on a repository host.
fn host_place(host: &crate::remote::Host, path: &std::path::Path) -> String {
    format!("{}:{}", host.as_str(), path.display())
}

pub fn poll(s: &mut State, now: f64, tx: &mut Tx) -> bool {
    workspace::poll(s, now, tx) | workspace::tick(s, now, tx) | tools::poll(s, now, tx) | tools::history::poll(s, now, tx) | auto_merge::poll(s, tx) | progress::poll(s, now, tx) | merge_queue(s, now, tx)
}

/// The merge queue's reads and merges, polled until they land.
fn merge_queue(s: &mut State, now: f64, tx: &mut Tx) -> bool {
    let changed = crate::merge_queue::poll(s);
    if crate::merge_queue::queue(s).is_some_and(crate::merge_queue::MergeQueue::busy) {
        tx.wake_at(now + 0.05);
    }
    changed
}

/// Detail tab.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PrTab {
    #[default]
    Conversation,
    Files,
    Guided,
    Tools,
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

/// PR `n`'s pending review can't go out as `kind` for want of a summary: Comment and Request
/// changes need one, unless line comments go out with them (they say what the review is).
pub(crate) fn summary_missing(s: &State, n: u32, kind: ReviewKind) -> bool {
    kind.needs_summary() && s.prs_ui.notes(n).is_empty() && s.prs_ui.review.text.trim().is_empty()
}

/// View-local state for this area (embedded in `State`).
#[derive(Default)]
pub struct PullRequestsUi {
    pub tab: PrTab,
    auto_merge: auto_merge::Automation,
    return_filter: Option<PrFilter>,
    pub(super) reader_navigation: bool,
    guide_revision: Option<String>,
    guide_origin: Option<PrTab>,
    step: usize,
    methods: std::collections::BTreeMap<u32, tools::Tools>,
    /// The review tools of real targets: connected pull requests, local changes, a branch.
    real: Vec<tools::real::Panel>,
    /// Commits and PR stack of a real target.
    pub(crate) history: tools::history::HistoryUi,
    suggestion: Option<TextEdit>,
    records: std::collections::BTreeMap<u32, progress::Record>,
    file_search: TextEdit,
    focus_file: Option<usize>,
    hide_viewed: bool,
    revision: Option<String>,
    detail_width: f32,
    /// New-comment composer.
    pub comment: TextEdit,
    pub review_kind: ReviewKind,
    /// Review summary.
    pub review: TextEdit,
    /// Lines picked in a file's diff (click, Shift-click or drag the line numbers):
    /// their composer is open under the last one.
    pub line_draft: Option<LineDraft>,
    pub line_text: TextEdit,
    /// Reply drafts by review thread id.
    pub(super) replies: std::collections::BTreeMap<String, TextEdit>,
    /// Resolved and outdated threads opened in place, by thread id.
    expanded: std::collections::BTreeSet<String>,
    /// The thread whose reply is being posted.
    replying: Option<String>,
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

/// Whether write controls show for `p`: always in the demo; on GitHub only while it is
/// open or a draft (closed and merged PRs open read-only).
pub(super) fn writable(s: &State, p: &PullRequest) -> bool {
    s.github.live.is_none() || matches!(p.state, PrState::Open | PrState::Draft)
}

/// PRs listed under `filter`.
fn listed(s: &State, filter: PrFilter) -> Vec<&PullRequest> {
    let prs = s.github.live.as_ref().map_or(&s.pull_requests, |l| &l.prs);
    prs.iter()
        .filter(|p| match filter {
            PrFilter::All => matches!(p.state, PrState::Open | PrState::Draft),
            PrFilter::WaitingOnYou => p.review_requested && !p.mine,
            PrFilter::Yours => p.mine,
            PrFilter::Pending => matches!(p.state, PrState::Open | PrState::Draft) && s.github.pending(&s.prs_ui, p.number),
        })
        .collect()
}

pub(super) fn count(s: &State, filter: PrFilter) -> usize {
    if s.github.live.is_none() {
        match filter {
            PrFilter::WaitingOnYou => return s.waiting_on_you().count(),
            PrFilter::Yours => return s.your_prs().count(),
            _ => {}
        }
    }
    listed(s, filter).len()
}

pub(super) fn current_filter(s: &State) -> Option<PrFilter> {
    if let Some(live) = &s.github.live {
        return Some(live.filter);
    }
    match s.route {
        Route::PullRequests(f) => Some(f),
        Route::Review => Some(s.prs_ui.return_filter.unwrap_or(PrFilter::All)),
        _ => None,
    }
}

/// The PR shown in the detail: the selected one when it belongs to this list
/// (or to no list at all, e.g. a deep link or a PR you just reviewed),
/// otherwise the first listed PR.
fn shown<'a>(s: &'a State, list: &[&'a PullRequest]) -> Option<&'a PullRequest> {
    if current_filter(s) == Some(PrFilter::Pending) {
        if let Some(live) = &s.github.live {
            return list.iter().copied().find(|p| Some(p.number) == live.selected);
        }
        return list
            .iter()
            .copied()
            .find(|p| Some(p.number) == s.selected_pr)
            .or_else(|| list.first().copied());
    }
    if let Some(live) = &s.github.live {
        return live.prs.iter().find(|p| Some(p.number) == live.selected);
    }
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
    if s.selected_pr != Some(number) {
        s.prs_ui.focus_file = None;
        s.prs_ui.file_search.clear();
        s.prs_ui.hide_viewed = false;
        crate::profiler::event(
            crate::profiler::FlowCategory::Action,
            "prs::select",
            format!("demo PR #{number}"),
        );
    }
    s.selected_pr = Some(number);
    if let Some(p) = pr_mut(s, number) {
        p.unread = false;
    }
}

// ---------------------------------------------------------------------------
// Actions

/// Add the composer's text as a comment by the signed-in account.
fn add_comment(s: &mut State, number: u32, tx: &mut Tx) {
    let body = s.prs_ui.comment.text.trim().to_owned();
    if body.is_empty() {
        return;
    }
    if s.github.live.is_some() {
        workspace::send(s, number, Action::Comment(body), tx);
        return;
    }
    let comment = own_comment(s, body);
    if let Some(p) = pr_mut(s, number) {
        p.comments.push(comment);
        s.prs_ui.comment.clear();
        s.toast(format!("Commented on #{number}"), false, tx);
    }
}

fn can_review(s: &State, p: &PullRequest) -> bool {
    (p.review_requested || s.github.live.is_some() || !s.prs_ui.notes(p.number).is_empty())
        && !p.mine
        && matches!(p.state, PrState::Open | PrState::Draft)
}

fn can_submit(s: &State, p: &PullRequest) -> bool {
    can_review(s, p)
        && !s.github.busy()
        && !s.prs_ui.notes(p.number).iter().any(|note| note.outdated)
        && !summary_missing(s, p.number, s.prs_ui.review_kind)
}

fn submit_review(s: &mut State, number: u32, tx: &mut Tx) {
    if !progress::pr(s, number).is_some_and(|p| can_submit(s, p)) {
        return;
    }
    let comments: Vec<_> = s.prs_ui.notes(number).iter().map(|note| note.line.clone()).collect();
    let kind = s.prs_ui.review_kind;
    let summary = s.prs_ui.review.text.trim().to_owned();

    if s.github.live.is_some() {
        let event = match kind {
            ReviewKind::Approve => "APPROVE",
            ReviewKind::RequestChanges => "REQUEST_CHANGES",
            ReviewKind::Comment => "COMMENT",
        };
        workspace::send(
            s,
            number,
            Action::Review {
                event,
                body: summary,
                comments,
            },
            tx,
        );
        return;
    }
    let verdict = match kind {
        ReviewKind::Approve => "Approved these changes",
        ReviewKind::RequestChanges => "Requested changes",
        ReviewKind::Comment => "Reviewed",
    };
    let body = if summary.is_empty() {
        format!("{verdict}.")
    } else {
        format!("{verdict}: {summary}")
    };
    let comment = own_comment(s, body);
    let inline = comments
        .into_iter()
        .map(|line| {
            let mut comment = own_comment(s, line.body);
            comment.location = Some((line.path, line.end));
            comment
        })
        .collect::<Vec<_>>();
    let Some(p) = pr_mut(s, number) else { return };
    p.comments.extend(inline);
    p.review_requested = false;
    p.comments.push(comment);
    auto_merge::decision(
        s,
        number,
        match kind {
            ReviewKind::Approve => crate::guide::ReviewAction::Approve,
            ReviewKind::Comment => crate::guide::ReviewAction::Comment,
            ReviewKind::RequestChanges => crate::guide::ReviewAction::RequestChanges,
        },
    );
    s.github.dialog = None;
    s.prs_ui.records.entry(number).or_default().submit();
    s.prs_ui.review.clear();
    s.prs_ui.review_kind = ReviewKind::default();
    s.prs_ui.tab = PrTab::Conversation;
    if s.route == Route::PullRequests(PrFilter::Pending) {
        s.open_pull_request(number);
    }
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
    // A suggestion left without lines by a push carries over to the reselected lines.
    if ui.line_draft.is_some() {
        ui.suggestion = None;
    }
    ui.line_draft = Some(LineDraft {
        number,
        file: file.to_owned(),
        side: c.side,
        start,
        end,
    });
    ui.line_text.focused = true;
    tx.focus("prs/line-composer/input", false);
    tx.scroll_into_view("prs/line-composer");
}

fn cancel_line_comment(s: &mut State) {
    s.prs_ui.suggestion = None;
    s.prs_ui.line_draft = None;
    s.prs_ui.line_text = TextEdit::default();
}

fn read_line(s: &State) -> Option<github::Inline> {
    let d = s.prs_ui.line_draft.as_ref()?;
    if tools::unchanged_suggestion(s, d) {
        return None;
    }
    let mut body = s.prs_ui.line_text.text.trim().to_owned();
    if let Some(edit) = &s.prs_ui.suggestion {
        if !body.is_empty() {
            body.push_str("\n\n");
        }
        body.push_str(&pending::suggestion_block(&edit.text));
    }
    if body.is_empty() {
        return None;
    }
    Some(github::Inline {
        body,
        path: d.file.clone(),
        left: d.side == crate::guide::Side::Deletions,
        start: d.start,
        end: d.end,
    })
}

fn add_line_comment(s: &mut State, tx: &mut Tx) {
    let Some(line) = read_line(s) else { return };
    let Some(d) = s.prs_ui.line_draft.clone() else { return };
    if s.github.live.is_some() {
        workspace::send(s, d.number, Action::Line(line), tx);
        return;
    }
    let body = line.body;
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
        at: String::new(),
        verdict: None,
        body,
        location: None,
        bot: false,
    }
}

/// Switch to the PR's head branch, creating a local branch for it if needed.
fn check_out(s: &mut State, number: u32, tx: &mut Tx) {
    let Some(p) = s.pull_requests.iter().find(|p| p.number == number) else {
        return;
    };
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
    let live = s.github.live.as_ref();
    let content = if s.is_local() && live.is_none() {
        col().key("prs/detail").grow(1.0).min_w(0.0).h_full().child(ui::empty_state(
            "prs/disconnected",
            ui::EmptyKind::Detail,
            &icons::GIT_PULL_REQUEST,
            "Review pull requests",
            "Connect GitHub to open the inbox for this checkout, or switch to the demo to explore sample reviews.",
            Some(Button::new("Open demo inbox")
                .disabled(s.local.busy())
                .on_press(|s: &mut State, tx: &mut Tx| open_demo_inbox(s, None, tx))
                .build(k).key("prs/demo")),
        ))
    } else if live.is_some_and(|l| l.sha.is_none()) && current.is_some() {
        let message = s.github.progress.unwrap_or("Refresh to reload this pull request.");
        col()
            .grow(1.0)
            .h_full()
            .center()
            .child(text(message).color(colors().fg_muted).font(ty::LABEL))
    } else {
        current.map_or_else(|| detail_empty(filter), |p| detail(s, p, k))
    };
    let inbox = row()
        .key("prs")
        .grow(1.0)
        .min_h(0.0)
        .min_w(0.0)
        .child(
            if let Some(p) = current
                && s.prs_ui.tab != PrTab::Conversation
                && live.is_none_or(|l| l.sha.is_some())
            {
                if s.prs_ui.tab == PrTab::Tools {
                    tools::navigation(s, p, k)
                } else {
                    file_list::view(s, p, k)
                }
            } else {
                list_pane(s, filter, &list, current.map(|p| p.number), k)
            },
        )
        .child(content);
    if s.prs_ui.tab == PrTab::Guided && current.is_some() && live.is_some_and(|l| l.sha.is_some()) {
        let mut page = col().w_full().h_full().min_h(0.0);
        if let Some(error) = &s.github.error
            && s.github.dialog.is_none()
        {
            page = page.child(col().w_full().px(18.0).py(8.0).child(controls::error(error)));
        }
        return page.child(inbox.w_full());
    }
    if live.is_none() && s.sidebar_visible {
        return inbox.h_full();
    }
    let mut page = col().w_full().h_full().min_h(0.0);
    if live.is_some() {
        page = page.child(controls::toolbar(s, k));
    }
    page = page.child(crate::views::sidebar::collaboration_tabs(s));
    if let Some(error) = &s.github.error
        && s.github.dialog.is_none()
    {
        page = page.child(col().w_full().px(18.0).py(8.0).child(controls::error(error)));
    }
    page.child(inbox.w_full())
}

/// The PR shown under `filter`, if any.
fn shown_for(s: &State, filter: PrFilter) -> Option<&PullRequest> {
    let list = listed(s, filter);
    shown(s, &list)
}

/// Whether the connected inbox is the open repository's. Slice holds the open repository's wiki, so another one's
/// inbox has none to show.
pub fn has_wiki(s: &State) -> bool {
    let live = s.github.live.as_ref();
    live.is_some_and(|live| s.local.location() == Some(&live.repo.location))
}

/// AutoWiki has the connected inbox's place.
pub fn shows_wiki(s: &State) -> bool {
    s.route == Route::AutoWiki && has_wiki(s)
}

/// AutoWiki below the connected inbox's toolbar and tabs.
pub fn wiki(s: &State, k: &Kit, layer: &mut Vec<El>) -> El {
    let error = s.github.error.as_ref().filter(|_| s.github.dialog.is_none());
    col()
        .w_full()
        .h_full()
        .min_h(0.0)
        .child(controls::toolbar(s, k))
        .child(crate::views::sidebar::collaboration_tabs(s))
        .children(error.map(|e| col().w_full().px(18.0).py(8.0).child(controls::error(e))))
        .child(row().w_full().grow(1.0).min_h(0.0).min_w(0.0).child(crate::views::autowiki::view(s, k, layer)))
}

/// Keep sync neutral when a review action already has the accent.
pub fn has_primary(s: &State, filter: PrFilter) -> bool {
    shown_for(s, filter).is_some_and(|p| guided::primary(s, p) || can_review(s, p))
}

/// Whether the current PR section is displaying a diff.
pub fn shows_diff(s: &State, filter: PrFilter) -> bool {
    shown_for(s, filter).is_some_and(|p| {
        !p.files.is_empty()
            && match s.prs_ui.tab {
                PrTab::Conversation => false,
                PrTab::Tools => tools::shows_diff(s, p.number),
                _ => true,
            }
    })
}

pub(super) fn open_demo_inbox(s: &mut State, number: Option<u32>, tx: &mut Tx) {
    let Some(repo) = s.local.demo().map(|demo| demo.active_repo) else { return };
    crate::local::select(s, repo, tx);
    if !s.is_local() {
        filter(s, PrFilter::All, tx);
        if let Some(number) = number {
            select(s, number);
        }
    }
}

// ----- Middle list

/// Keep inbox filters with the PR list in the grouped sidebar layout.
fn inbox_filters(s: &State, filter: PrFilter, k: &Kit) -> El {
    let m = colors();
    let mut tabs = row().key("prs/filters").role("tablist").label("Pull requests")
        .w_full().px(8.0).gap(2.0).center_y()
        .border_sides([0.0, 0.0, 1.0, 0.0], m.border);
    for (f, key, label) in [
        (PrFilter::All, "all", "All"),
        (PrFilter::WaitingOnYou, "requests", "Requests"),
        (PrFilter::Yours, "mine", "Mine"),
        (PrFilter::Pending, "pending", "Pending"),
    ] {
        let active = filter == f;
        let n = count(s, f);
        let mut tab = row().key(format!("prs/filter/{key}")).role("tab")
            .label(format!("{} · {n}", f.label())).help(f.label())
            .focus_selected(active).grow(1.0).min_w(0.0).h(40.0).center().gap(5.0)
            .child(text(label).font(ty::LABEL_MEDIUM).color(if active { m.fg } else { m.fg_muted }))
            .child(text(n.to_string()).font(ty::COUNT).color(m.fg_muted));
        if active {
            tab = tab.border_sides([0.0, 0.0, 2.0, 0.0], m.primary);
        }
        tabs = tabs.child(ui::pressable(tab, k).on_press(move |s: &mut State, tx: &mut Tx| {
            workspace::filter(s, f, tx);
        }));
    }
    tabs
}

fn list_pane(s: &State, filter: PrFilter, list: &[&PullRequest], selected: Option<u32>, k: &Kit) -> El {
    let m = colors();
    let search = TextInput::new(&s.github.search)
        .label("Search pull requests")
        .placeholder("Search by title, author or #number")
        .leading_icon(&icons::SEARCH)
        .width(None)
        .clear_button()
        .on_edit(|s: &mut State| &mut s.github.search)
        .on_submit(open::submit)
        .build(k)
        .key("prs/search")
        .grow(1.0);
    let query = s.github.search.text.trim().to_lowercase();
    let body = if s.is_local() && s.github.live.is_none() {
        ui::empty_state("prs/list-empty", ui::EmptyKind::List, &icons::INBOX, "GitHub disconnected", "", None)
    } else if list.is_empty() && !open::offers(s, list) {
        list_empty(filter)
    } else {
        let mut rows = ui::list_body("prs/rows", "Pull requests");
        let offer = open::search_row(s, list, k);
        let mut found = offer.is_some();
        rows = rows.children(offer);
        for p in list {
            if !query.is_empty() && !format!("#{} {} @{}", p.number, p.title, p.author).to_lowercase().contains(&query) {
                continue;
            }
            found = true;
            rows = rows.child(pr_row(s, p, selected == Some(p.number), k));
        }
        if !found {
            rows = rows.child(text("No matching pull requests").font(ty::LABEL).color(m.fg_muted).padding(12.0));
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
        .children((s.settings.layout == Layout::Sidebar && s.sidebar_visible && s.github.live.is_none())
            .then(|| inbox_filters(s, filter, k)))
        .child(ui::list_header("prs/filter").px(8.0).child(search))
        .child(body)
        .children((s.github.live.is_none() && !(s.settings.review_layout == ReviewLayout::Shortcut && s.sidebar_visible && s.settings.layout == Layout::Sidebar)).then(|| {
            let resume = crate::views::review::has_local_review(s);
            Button::new(if resume { "Resume local review" } else { "Review local work" })
                .icon(&icons::BOOK_OPEN)
                .variant(ButtonVariant::Ghost)
                .on_press(crate::views::review::local_sources)
                .build(k)
                .key("prs/local-review")
                .mx(12.0)
                .mb(8.0)
        }))
        .children(open::branch_writable(s).then(|| controls::branch_actions(s, k)))
}

fn state_icon(state: PrState) -> El {
    let m = colors();
    match state {
        PrState::Open => ui::icon(&icons::GIT_PULL_REQUEST, m.success),
        PrState::Draft => ui::icon(&icons::GIT_PULL_REQUEST, m.fg_faint),
        PrState::Merged => ui::icon(&icons::GIT_MERGE, m.fg_muted),
        PrState::Closed => ui::icon(&icons::GIT_PULL_REQUEST, m.danger),
    }
}

/// Checks as a glyph (never a dot, so it can't be mistaken for the unread marker).
fn checks_glyph(checks: ChecksState, size: f32) -> El {
    let m = colors();
    let (icon, color, help) = match checks {
        ChecksState::Passing => (&icons::CIRCLE_CHECK, m.success, "Checks passing"),
        ChecksState::Failing => (&icons::CIRCLE_X, m.danger, "Checks failing"),
        ChecksState::Pending => (&icons::CIRCLE_DOT, m.warning, "Checks pending"),
        ChecksState::Unavailable => (&icons::CIRCLE_HELP, m.fg_faint, "No checks reported"),
    };
    rune::icon(icon, size).color(color).label(help).help(help)
}

fn pr_row(s: &State, p: &PullRequest, selected: bool, k: &Kit) -> El {
    let live = s.github.live.is_some();
    let m = colors();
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
        .children(auto_merge::indicator(s, p))
        .child(checks_glyph(p.checks, 12.0).key(format!("prs/row/{number}/checks")))
        .children((!live || p.additions + p.deletions > 0).then(|| super::diff::stats(p.additions, p.deletions)));
    // Unread: a heavier title plus the unread dot.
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
    ui::pages_list_option(e, k, selected)
        .press_on_return()
        .on_press(move |s: &mut State, tx: &mut Tx| {
            if s.prs_ui.tab == PrTab::Files {
                tx.instant();
            }
            if live {
                workspace::select(s, Some(number), tx)
            } else {
                select(s, number)
            }
        })
}

fn list_empty(filter: PrFilter) -> El {
    let (icon, title, hint) = match filter {
        PrFilter::Pending => (
            &icons::MESSAGE_SQUARE,
            "No pending reviews",
            "Choose Add to review on a diff to collect comments here.",
        ),
        PrFilter::All => (&icons::INBOX, "No open pull requests", "Create one from a pushed branch."),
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
        PrFilter::Pending => "Your unpublished inline comments will appear here.",
        PrFilter::All => "Open pull requests will appear here.",
        PrFilter::WaitingOnYou => "You're all caught up.",
        PrFilter::Yours => "Pull requests you open will appear here.",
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
    let narrow = ui.detail_width > 0.0 && ui.detail_width < 680.0;
    let narrow_tools = ui.tab == PrTab::Tools && narrow;
    let tabs = guided::tabs(
        s, p,
        ui.tab,
        ui.detail_width > 0.0 && ui.detail_width < 590.0,
        true,
        k,
    );

    let body = match ui.tab {
        PrTab::Conversation => conversation(s, p, k),
        PrTab::Files => files(s, p, k),
        PrTab::Guided => guided::files(s, p, k),
        PrTab::Tools => tools::view(s, p, k),
    };

    let mut d = col()
        .key("prs/detail")
        .on_layout(|s: &mut State, rect: [f32; 4]| s.prs_ui.detail_width = rect[2])
        .grow(1.0)
        .min_w(0.0)
        .h_full()
        .min_h(0.0)
        .child(header(s, p, k))
        .child(
            row()
                .key("prs/tabs")
                .px(if narrow { 14.0 } else { size::DETAIL_PX })
                .pb(12.0)
                .w_full()
                .center_y()
                .gap(if narrow { 4.0 } else { 6.0 })
                .flex_wrap()
                .child(tabs)
                .child(spacer())
                .children((ui.tab == PrTab::Guided).then(|| crate::views::toolbar::diff_toggle(s, k)))
                .children(
                    (ui.tab != PrTab::Guided && !narrow_tools && matches!(p.state, PrState::Open | PrState::Draft))
                        .then(|| controls::pr_actions(s, p, k)),
                ),
        )
        .children(readiness::strip(s, p, k))
        .child(
            col()
                .key(format!(
                    "prs/body/{}/{:?}/{}/{:?}/{}",
                    p.number,
                    ui.tab,
                    ui.step,
                    ui.focus_file,
                    if ui.tab == PrTab::Tools {
                        tools::body_key(s, p.number)
                    } else {
                        String::new()
                    }
                ))
                .grow(1.0)
                .min_h(0.0)
                .w_full()
                .border_sides([1.0, 0.0, 0.0, 0.0], colors().border)
                .scroll(ScrollSpec::default())
                .child(body),
        );
    if can_review(s, p) && (ui.tab != PrTab::Tools || !ui.notes(p.number).is_empty()) {
        d = d.child(if ui.tab == PrTab::Conversation && ui.notes(p.number).is_empty() {
            review_bar(s, p, k)
        } else {
            pending::footer(s, p, k)
        });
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

/// Keep the guide beside the title and branch actions beside the status.
fn header(s: &State, p: &PullRequest, k: &Kit) -> El {
    let m = colors();
    let number = p.number;
    if s.prs_ui.tab == PrTab::Guided {
        return row()
            .key("prs/header")
            .w_full()
            .px(size::DETAIL_PX)
            .h(58.0)
            .gap(10.0)
            .center_y()
            .child(ui::icon(&icons::BOOK_OPEN, m.fg_muted))
            .child(text(format!("Guided review · #{number}")).font(ty::LABEL_SEMIBOLD).color(m.fg))
            .child(
                text(p.title.clone())
                    .font(ty::LABEL)
                    .color(m.fg_muted)
                    .truncate()
                    .shrink()
                    .min_w(0.0),
            );
    }
    let narrow = s.prs_ui.detail_width > 0.0 && s.prs_ui.detail_width < 680.0;
    if s.prs_ui.tab == PrTab::Tools && narrow {
        return row()
            .key("prs/header")
            .w_full()
            .px(14.0)
            .h(48.0)
            .center_y()
            .gap(8.0)
            .child(text(p.title.clone()).font(ty::ROW_TITLE).color(m.fg).truncate().shrink().min_w(0.0))
            .child(spacer())
            .children((!guided::button_in_tabs(s)).then(|| guided::button(s, p, k)));
    }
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
        .child(checks_glyph(p.checks, 14.0).key("prs/checks"))
        .children(s.github.live.is_some().then(|| super::diff::stats(p.additions, p.deletions)));

    let actions = if s.github.live.is_some() {
        open::actions(s, p, narrow, k)
    } else {
        row()
            .key("prs/actions")
            .gap(4.0)
            .items_center()
            .child(if narrow {
                rune_kit::IconButton::new(&icons::GIT_BRANCH)
                    .label(format!("Check out {}", p.head))
                    .on_press(move |s: &mut State, tx: &mut Tx| check_out(s, number, tx))
                    .build(k)
                    .key("prs/checkout")
            } else {
                Button::new("Check out branch")
                    .icon(&icons::GIT_BRANCH)
                    .help(format!("Switch to {}", p.head))
                    .on_press(move |s: &mut State, tx: &mut Tx| check_out(s, number, tx))
                    .build(k)
                    .key("prs/checkout")
            })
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
            )
    };

    let title_text = format!("{} #{number}", p.title);
    let mut num = rune::Span::new(p.title.len(), title_text.len());
    num.color = Some(m.fg_faint);
    num.weight = Some(400.0);
    let title = text(title_text)
        .font(if narrow { ty::ROW_TITLE } else { ty::TITLE })
        .color(m.fg)
        .spans(vec![num])
        .wrap()
        .grow(1.0)
        .shrink()
        .min_w(0.0)
        .selectable(true);

    col()
        .key("prs/header")
        .w_full()
        .gap(if narrow { 8.0 } else { 12.0 })
        .px(if narrow { 14.0 } else { size::DETAIL_PX })
        .pt(if narrow { 12.0 } else { size::DETAIL_PT })
        .pb(if narrow { 8.0 } else { 16.0 })
        .child(row().w_full().gap(12.0).center_y().child(title).children((!guided::button_in_tabs(s)).then(|| guided::button(s, p, k))))
        .child(
            row()
                .w_full()
                .items_center()
                .justify_between()
                .gap(8.0)
                .child(status)
                .child(actions),
        )
        .children(wiki_line::view(s, p, k))
}

// ----- Conversation

fn conversation(s: &State, p: &PullRequest, k: &Kit) -> El {
    let m = colors();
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

    let mut feed = col()
        .key(format!("prs/{number}/feed"))
        .w_full()
        .max_w(size::READING_W)
        .gap(16.0)
        .children((current_filter(s) == Some(PrFilter::Pending)).then(|| pending::preview(s, p, k)))
        .child(opened);
    let flat: &[PrComment] = if s.github.live.is_some() {
        feed = threads::feed(s, p, k, feed);
        &[]
    } else {
        &p.comments
    };
    for (i, c) in flat.iter().enumerate() {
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
                .child(ui::avatar(
                    &s.github
                        .live
                        .as_ref()
                        .map_or_else(|| s.account.initials.clone(), |l| github::initials(&l.repo.login)),
                    28.0,
                    true,
                ))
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
        .children(writable(s, p).then(|| row().w_full().max_w(size::READING_W).child(composer)))
}

/// One timeline entry: avatar, author, age, optional inline location, body (markdown).
fn entry(key: &str, initials: &str, author: &str, age: &str, location: Option<String>, body: &str, k: &Kit) -> El {
    let m = colors();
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
            col().w_full().padding(12.0).child(
                rune_kit::markdown::Markdown::new(body.to_owned())
                    .selectable(true)
                    .build(k)
                    .w_full(),
            ),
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
    crate::profiler::view_span("prs::files", || files_inner(s, p, k))
}

fn files_inner(s: &State, p: &PullRequest, k: &Kit) -> El {
    let shown: Vec<(usize, &FileDiff)> = p
        .files
        .iter()
        .enumerate()
        .filter(|(i, f)| {
            file_list::matches(&s.prs_ui, p.number, f)
                && s.prs_ui.focus_file.is_none_or(|selected| selected == *i)
        })
        .collect();
    if shown.is_empty() {
        let message = if s.prs_ui.count(p.number) == p.files.len() && s.prs_ui.hide_viewed {
            "All files reviewed"
        } else {
            "No matching files"
        };
        return col()
            .key(format!("prs/{}/files", p.number))
            .w_full()
            .gap(16.0)
            .px(size::DETAIL_PX)
            .py(20.0)
            .child(text(message).font(ty::H2).color(colors().fg_muted));
    }

    // Large PRs (> 400 diff lines or > 8 shown files) render as ONE flat virtualized stream
    // so offscreen files mount zero nodes and never stall open, scroll, or tab switches.
    let total_lines: usize = shown.iter().map(|(_, f)| f.unified.lines().count()).sum();
    if total_lines > 400 || shown.len() > 8 {
        let number = p.number;
        let stream_files = shown
            .into_iter()
            .map(|(i, f)| {
                let key = format!("prs/{number}/file/{i}");
                super::diff::stream::StreamFile {
                    card_key: format!("{key}/card"),
                    body_key: format!("{key}/body"),
                    diff: f,
                    open: true,
                    on_toggle: None,
                    comments: stream_comments(s, number, f, k),
                    empty_note: f
                        .unified
                        .is_empty()
                        .then(|| format!("{} · GitHub did not provide a patch for this file.", f.path)),
                }
            })
            .collect();
        return super::diff::stream::stream(
            s,
            &format!("prs/{}/files", p.number),
            stream_files,
            s.diff_mode,
            size::DETAIL_PX,
            20.0,
            20.0,
            stream_version_extra(s, p.number),
        );
    }

    let mut c = col()
        .key(format!("prs/{}/files", p.number))
        .w_full()
        .gap(16.0)
        .px(size::DETAIL_PX)
        .py(20.0);
    for (i, f) in shown {
        if f.unified.is_empty() {
            c = c.child(
                text(format!("{} · GitHub did not provide a patch for this file.", f.path))
                    .font(ty::LABEL)
                    .color(colors().fg_muted)
                    .wrap(),
            );
        } else {
            c = c.child(file_diff(s, p.number, i, f, k));
        }
    }
    c
}

/// Line-comment configuration for one file inside a virtualized PR diff stream
/// (shared between Files changed and the PR stack's own layer).
pub(super) fn stream_comments(s: &State, number: u32, f: &FileDiff, k: &Kit) -> Option<super::diff::Comments> {
    use std::rc::Rc;
    let can_comment = progress::pr(s, number).is_none_or(|pr| writable(s, pr));
    can_comment.then(|| {
        let path = f.path.clone();
        let scope = format!("prs/{number}/{path}");
        let draft = s
            .prs_ui
            .line_draft
            .as_ref()
            .filter(|d| d.number == number && d.file == f.path)
            .cloned();
        let composer_kit = k.clone();
        let (open_path, pick_path) = (path.clone(), path);
        super::diff::Comments {
            scope,
            open: Rc::new(move |s: &State| {
                s.prs_ui
                    .line_draft
                    .as_ref()
                    .filter(|d| d.number == number && d.file == open_path)
                    .map(|d| (d.side, d.start, d.end))
            }),
            commit: Rc::new(move |s: &mut State, c, tx: &mut Tx| pick_lines(s, number, &pick_path, c, tx)),
            composer: draft.map(|d| -> Rc<dyn Fn(&State) -> El> {
                Rc::new(move |s: &State| line_composer(s, &d, &composer_kit))
            }),
        }
    })
}

/// Everything a PR diff stream's line composer and comment handlers draw from, so toggling
/// Suggest edit, editing suggestion text, or editing comment text always updates the virtual row.
pub(super) fn stream_version_extra(s: &State, number: u32) -> impl std::hash::Hash + '_ {
    let can_comment = progress::pr(s, number).is_none_or(|pr| writable(s, pr));
    let can_batch = progress::pr(s, number).is_some_and(|pr| can_review(s, pr));
    let draft = s.prs_ui.line_draft.as_ref().filter(|d| d.number == number).map(|d| {
        (d.number, d.file.as_str(), d.side == crate::guide::Side::Additions, d.start, d.end)
    });
    let has_draft = draft.is_some();
    (
        number,
        can_comment,
        can_batch,
        s.github.live.is_some(),
        draft,
        has_draft.then_some(s.prs_ui.line_text.text.as_str()),
        has_draft.then_some(s.prs_ui.suggestion.as_ref().map(|e| e.text.as_str())),
    )
}

/// One file of the PR, via the shared renderer, framed as a card. Its line numbers
/// select lines to comment on; the composer opens under the range. The lines are kept
/// between frames, except in the file being commented on.
fn file_diff(s: &State, number: u32, i: usize, f: &FileDiff, k: &Kit) -> El {
    use std::rc::Rc;
    let m = colors();
    let path = f.path.clone();
    let scope = format!("prs/{number}/{path}");
    let draft = s.prs_ui.line_draft.as_ref().filter(|d| d.number == number && d.file == f.path);
    // Lines being dragged over in this file.
    let drag = s.diff_ui.drag.as_ref().filter(|d| d.scope == scope).map(|d| (d.side == crate::guide::Side::Additions, d.range()));
    let (open_path, pick_path) = (path.clone(), path.clone());
    let composer_draft = draft.cloned();
    let composer_kit = k.clone();
    let comments = super::diff::Comments {
        scope,
        open: Rc::new(move |s: &State| {
            s.prs_ui
                .line_draft
                .as_ref()
                .filter(|d| d.number == number && d.file == open_path)
                .map(|d| (d.side, d.start, d.end))
        }),
        commit: Rc::new(move |s: &mut State, c, tx: &mut Tx| pick_lines(s, number, &pick_path, c, tx)),
        composer: composer_draft.map(|d| -> Rc<dyn Fn(&State) -> El> {
            Rc::new(move |s: &State| line_composer(s, &d, &composer_kit))
        }),
    };
    let comments = progress::pr(s, number).is_none_or(|p| writable(s, p)).then_some(comments);
    let key = format!("prs/{number}/file/{i}");
    let body = format!("{key}/body");
    let lines = if draft.is_some() {
        super::diff::hunks_with(s, &body, f, s.diff_mode, comments, k)
    } else {
        // Kept, so typing a line comment doesn't build every other file again. The version
        // must hold everything the lines show and every value their handlers capture.
        let version = (super::diff::hunks_version(s, f, s.diff_mode), comments.is_some(), drag);
        rune::memo::region_with(body.clone(), version, || {
            crate::profiler::in_diff_memo(|| super::diff::hunks_with(s, &body, f, s.diff_mode, comments, k))
        })
    };
    col()
        .key(format!("{key}/card"))
        .w_full()
        .min_w(0.0)
        .radius(size::RADIUS_LG)
        .border(1.0, m.border)
        .clip_rounded(size::RADIUS_LG)
        .child(
            col()
                .key(key.clone())
                .w_full()
                .min_w(0.0)
                .child(super::diff::file_header(&format!("{key}/header"), f, k))
                .child(lines),
        )
}

/// The composer under picked lines: which lines, the field, Cancel / Comment.
fn line_composer(s: &State, d: &LineDraft, k: &Kit) -> El {
    let m = colors();
    let lines = if d.start == d.end {
        format!("Line {}", d.start)
    } else {
        format!("Lines {}–{}", d.start, d.end)
    };
    let name = d.file.rsplit('/').next().unwrap_or(&d.file).to_owned();
    let side = if d.side == crate::guide::Side::Deletions {
        " (removed)"
    } else {
        ""
    };
    let empty = read_line(s).is_none();
    let batch = progress::pr(s, d.number).is_some_and(|p| can_review(s, p));
    col()
        .key("prs/line-composer")
        // Buttons first; then, when the detail is too short for both, the suggestion editor.
        .on_mount(|s: &mut State, tx: &mut Tx| {
            tx.scroll_into_view("prs/line-composer");
            if s.prs_ui.suggestion.is_some() {
                tx.scroll_into_view("prs/line-composer/replacement");
            }
        })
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
                .child(
                    text(name.clone())
                        .font(ty::META_MONO)
                        .color(m.fg_muted)
                        .truncate()
                        .shrink()
                        .min_w(0.0),
                ),
        )
        .children(tools::inline_tools(s, d, k))
        .child(
            TextArea::new(&s.prs_ui.line_text)
                .placeholder("Leave a comment")
                .label(format!("Comment on {} of {name}", lines.to_lowercase()))
                .width(None)
                .auto_grow(2, 8)
                .return_inserts_newline(true)
                .on_edit(|s: &mut State| &mut s.prs_ui.line_text)
                .on_submit(move |s: &mut State, tx: &mut Tx| if batch { pending::queue(s, tx) } else { add_line_comment(s, tx) })
                .build(k)
                .key("prs/line-composer/input"),
        )
        .children(tools::preview(s))
        .child(
            row()
                .w_full()
                .items_center()
                .gap(8.0)
                .flex_wrap()
                .child(spacer())
                .child(
                    Button::new("Cancel")
                        .variant(ButtonVariant::Ghost)
                        .on_press(cancel_line_comment)
                        .build(k)
                        .key("prs/line-composer/cancel"),
                )
                .child(
                    Button::new(if s.github.live.is_some() { "Post now" } else { "Post in demo" })
                        .disabled(empty)
                        .on_press(add_line_comment)
                        .build(k)
                        .key("prs/line-composer/save"),
                )
                .children(batch.then(|| {
                    Button::new("Add to review")
                        .icon(&icons::PLUS)
                        .disabled(empty)
                        .on_press(pending::queue)
                        .build(k)
                        .key("prs/line-composer/queue")
                })),
        )
}

// ----- Review bar

/// One header line across the bar; the verdict radios and the summary top-aligned under
/// it; "Submit review" bottom-aligned with the summary.
fn review_bar(s: &State, p: &PullRequest, k: &Kit) -> El {
    let m = colors();
    let ui = &s.prs_ui;
    let number = p.number;

    // The bar's header line names the group; the radios carry no second label.
    let mut choices = RadioGroup::new();
    for kind in ReviewKind::ALL {
        choices =
            choices.item(RadioItem::new(kind.label(), ui.review_kind == kind).on_select(move |s: &mut State| s.prs_ui.review_kind = kind));
    }

    let blocked = !can_submit(s, p);
    let placeholder = if ui.review_kind.needs_summary() && ui.notes(number).is_empty() {
        "Summary (required)"
    } else {
        "Summary (optional)"
    };
    // Use the accent only once it can be submitted (rule: a disabled primary is never accented).
    let submit = Button::new("Submit review")
        .disabled(blocked)
        .on_press(move |s: &mut State, tx: &mut Tx| submit_review(s, number, tx));
    let submit = ui::primary_when_actionable(submit, !blocked && !guided::primary(s, p), k).key("prs/submit-review");

    let head = row()
        .w_full()
        .gap(8.0)
        .items_center()
        .child(text("Your review").font(ty::LABEL_MEDIUM).color(m.fg))
        .child(
            text(if p.review_requested {
                format!("{} requested your review", p.author)
            } else {
                format!("Review #{}", p.number)
            })
            .font(ty::META)
            .color(m.fg_muted),
        );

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

/// Connected inbox with two live PRs: #1482 selected (checks passing, one required check)
/// and #1479 (checks failing). `prs-live-*` scenes are fit-tested in every layout.
pub fn scene_live_list(s: &mut State) {
    let mut prs = crate::mock::pull_requests();
    prs.truncate(2);
    for p in &mut prs {
        p.head_ref = p.head.clone();
        p.readiness = Some(Readiness {
            status: MergeStatus::Clean,
            decision: Some(ReviewDecision::Approved),
            approved_by: vec![],
            changes_by: vec![],
        });
    }
    prs[0].check_runs = vec![Check {
        name: "build".into(),
        state: ChecksState::Passing,
        required: true,
        url: Some("https://github.com/acme/slice/actions/runs/1".into()),
    }];
    workspace::scene_live(s, prs, 1482);
}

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

/// The review preview with a queued line range and two viewed files.
pub fn scene_pending(s: &mut State) {
    scene_line_comment(s);
    let line = read_line(s).unwrap();
    let p = progress::pr(s, 1482).unwrap();
    let file = p.files.iter().find(|f| f.path == line.path).unwrap();
    let note = progress::Note::new(line, file);
    s.prs_ui.records.entry(1482).or_default().notes.push(note);
    cancel_line_comment(s);
    progress::toggle(s, 1482, 1);
    progress::toggle(s, 1482, 2);
    s.prs_ui.review_kind = ReviewKind::RequestChanges;
    s.prs_ui.review = TextEdit::new("Please cover the duplicate refund case in a test.");
    pending::open(s, 1482);
}

pub fn scene_progress(s: &mut State) {
    scene_pending(s);
    s.github.dialog = None;
}

pub fn scene_pending_list(s: &mut State) {
    scene_progress(s);
    s.route = Route::PullRequests(PrFilter::Pending);
    s.prs_ui.tab = PrTab::Conversation;
}

pub fn scene_suggestion(s: &mut State) {
    scene_line_comment(s);
    let d = s.prs_ui.line_draft.as_mut().unwrap();
    d.start = 30;
    d.end = 30;
    s.prs_ui.suggestion = Some(TextEdit::new("    const idempotencyKey = `refund:${paymentId}:${refundId}`;"));
}

pub fn scene_tools(s: &mut State) {
    tools::scene(s, tools::Method::Ai);
}

pub fn scene_custom(s: &mut State) {
    tools::scene(s, tools::Method::Custom);
}

pub fn scene_tour(s: &mut State) {
    tools::scene(s, tools::Method::Tour);
}

pub fn scene_stack(s: &mut State) {
    tools::scene(s, tools::Method::Stack);
}

pub fn scene_semantic(s: &mut State) {
    tools::scene(s, tools::Method::Semantic);
}

pub fn scene_ask(s: &mut State) {
    tools::scene(s, tools::Method::Ask);
}

pub fn scene_commits(s: &mut State) {
    tools::scene(s, tools::Method::Commits);
}

#[cfg(test)]
mod remote_tests {
    use super::*;
    use crate::local::Location;
    use crate::local::tests::settle;
    use crate::remote::Host;
    use rune::{App, Env, Runtime};

    /// The workspace as it stands once a remote repository opened: registered at the active
    /// index, with a target and no inbox path (`local::activate`).
    fn remote_open() -> Runtime<State> {
        let mut rt = App::new(crate::spec()).headless_runtime((960.0, 600.0), Env::new(true, 1.0));
        settle(&mut rt);
        rt.update(|s, _| {
            let i = s.repos.len();
            s.repos.push(Repo { name: "app".into(), owner: "Remote repository".into(), host: "devbox".into() });
            let location = Location::Remote { host: Host::parse("devbox").unwrap(), path: "/srv/app".into() };
            s.local.paths.insert(i, location.clone());
            s.local.set_location(Some(location));
            s.active_repo = i;
            s.local.target = Some(crate::local::Target {
                root: "/srv/app".into(),
                branch: "topic".into(),
                head: "0123456789abcdef".into(),
                remote: Some("origin".into()),
                upstream: Some("origin/topic".into()),
                stamp: String::new(),
                local_stamp: String::new(),
                detached: false,
            });
            s.github.path = TextEdit::default();
            s.navigate(Route::PullRequests(PrFilter::All));
        });
        settle(&mut rt);
        rt
    }

    /// The Connect dialog is open for the remote repository and nothing has started.
    fn asks_to_connect_the_host_checkout(rt: &Runtime<State>) {
        let g = &rt.state.github;
        assert!(g.live.is_none() && !g.busy(), "nothing connects before confirming");
        assert!(matches!(g.dialog, Some(workspace::Dialog::Connect | workspace::Dialog::ConnectForCreate)));
        assert!(rt.find("prs/folder").is_none(), "no local folder field");
        assert!(g.path.text.is_empty(), "no local folder stands in for the remote path");
        let texts: Vec<_> = rt.elements().iter().filter(|e| !e.exiting).filter_map(|e| e.text.clone()).collect();
        assert!(texts.iter().any(|t| t == "devbox:/srv/app"), "the dialog names the host checkout");
        assert!(texts.iter().any(|t| t.contains("Git runs on devbox")), "{texts:?}");
    }

    #[test]
    fn a_remote_repository_connects_the_open_checkout() {
        let mut rt = remote_open();
        for key in ["prs/disconnected", "prs/connect", "prs/create"] {
            assert!(rt.find(key).is_some(), "missing {key}");
        }
        rt.click("prs/connect");
        settle(&mut rt);
        asks_to_connect_the_host_checkout(&rt);
        assert!(rt.state.github.dialog == Some(workspace::Dialog::Connect));
        rt.click("prs/confirm/cancel");
        settle(&mut rt);
        rt.click("prs/create");
        settle(&mut rt);
        asks_to_connect_the_host_checkout(&rt);
        assert!(rt.state.github.dialog == Some(workspace::Dialog::ConnectForCreate));
        rt.click("prs/confirm/cancel");
        settle(&mut rt);
        // The branch overview's Create PR opens the same dialog.
        rt.update(|s, _| {
            let i = s.current_branch;
            crate::views::branch::open_create_pr(s, i);
        });
        settle(&mut rt);
        asks_to_connect_the_host_checkout(&rt);
        assert_eq!(rt.state.route, Route::PullRequests(PrFilter::All));
    }
}
