//! Branch overview ("Your branch" / "The Briefing"), `Route::Branch(i)`.
//!
//! Middle list: the branch's commits plus a "Compare with main" summary.
//! Detail, in the design's Briefing order: title + status line, intent headline,
//! ONE next action + one secondary action, sections, collapsed "Details".
//! Everything mutates mock `State` only.

mod actions;
mod detail;
mod dialogs;
mod list;

use std::collections::BTreeSet;
use std::hash::{DefaultHasher, Hash, Hasher};

use rune::{El, TextEdit, col, row, text};
use rune_kit::Kit;

use crate::state::*;
use crate::theme::{mila, ty};

/// View-local state for this area (embedded in `State`).
#[derive(Default)]
pub struct BranchUi {
    /// Selected commit row as (branch index, row index).
    selected: Option<(usize, usize)>,
    /// The "more" menu is open.
    menu_open: bool,
    /// Inline rename in progress (title replaced by `rename`).
    renaming: bool,
    rename: TextEdit,
    /// Delete-confirmation dialog is open.
    confirm_delete: bool,
    /// Create-pull-request dialog state.
    create_pr_open: bool,
    pr_title: TextEdit,
    pr_body: TextEdit,
    pr_base: String,
    base_open: bool,
    /// "Details" disclosure is expanded.
    details_open: bool,
}

/// The single next action the Briefing offers, by the design's rule.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Next {
    /// Uncommitted changes on the current branch: go commit them.
    Commit,
    /// Local commits not on origin: push them (the toolbar's sync action).
    Push(usize),
    /// Origin has commits this branch lacks: pull them.
    Pull(usize),
    /// The branch isn't on origin yet: publish it.
    Publish,
    /// Ahead of main with no PR: open one (cherry).
    CreatePr,
    /// A PR exists: view it (secondary style, never cherry).
    ViewPr(u32),
    /// Not the checked-out branch: switch to it.
    Switch,
    /// Show the history of the current branch.
    History,
    /// Merge this branch into the checked-out one.
    Merge,
}

/// One row of the middle list.
struct CommitRow {
    summary: String,
    author: String,
    age: String,
    sha: String,
    /// Full SHA when the row is a real commit (it can open in History).
    full_sha: Option<String>,
    unpushed: bool,
}

pub fn view(s: &State, index: usize, k: &Kit, layer: &mut Vec<El>) -> El {
    let Some(_) = s.branches.get(index) else {
        return col()
            .key("branch")
            .grow(1.0)
            .h_full()
            .center()
            .child(text("This branch no longer exists").font(ty::BODY).color(mila().fg_muted));
    };
    dialogs::create_pr(s, index, k, layer);
    dialogs::delete(s, index, k, layer);
    row()
        .key("branch")
        .grow(1.0)
        .min_w(0.0)
        .h_full()
        .min_h(0.0)
        .child(list::view(s, index, k))
        .child(detail::view(s, index, k, layer))
}

// ---------------------------------------------------------------------------
// Derived mock data

/// Is `i` the default branch?
fn is_main(s: &State, i: usize) -> bool {
    s.branches[i].name == "main"
}

/// The current branch's own commits (not yet on main): the newest commits up
/// to the first merge of a pull request.
fn own_commits(s: &State) -> &[Commit] {
    &s.commits[..s.feature_commit_count()]
}

/// A stable fake SHA for derived rows.
fn fake_sha(seed: &str) -> String {
    let mut h = DefaultHasher::new();
    seed.hash(&mut h);
    format!("{:016x}", h.finish())
}

/// The branch's commits, newest first.
fn commit_rows(s: &State, i: usize) -> Vec<CommitRow> {
    let b = &s.branches[i];
    let real = |c: &Commit, unpushed: bool| CommitRow {
        summary: c.summary.clone(),
        author: c.author.clone(),
        age: c.age.clone(),
        sha: c.short_sha().into(),
        full_sha: Some(c.sha.clone()),
        unpushed,
    };
    if i == s.current_branch {
        return s.history().into_iter().map(|j| real(&s.commits[j], s.is_unpushed(&s.commits[j]))).collect();
    }
    if is_main(s, i) {
        // Main's history is the shared history minus the feature branch's own commits.
        return s.commits[s.feature_commit_count()..].iter().map(|c| real(c, false)).collect();
    }
    let mut rows = vec![CommitRow {
        summary: b.last_commit_summary.clone(),
        author: b.author.clone(),
        age: b.last_commit_age.clone(),
        sha: fake_sha(&b.name)[..7].into(),
        full_sha: None,
        unpushed: b.ahead > 0,
    }];
    if b.pull_request.is_some() && !b.author.ends_with("[bot]") {
        rows.push(CommitRow {
            summary: format!("Start {}", topic(&b.name).to_lowercase()),
            author: b.author.clone(),
            age: "2 days ago".into(),
            sha: fake_sha(&format!("{}~1", b.name))[..7].into(),
            full_sha: None,
            unpushed: false,
        });
    }
    rows
}

/// Commits (ahead, behind) relative to main.
fn compare_main(s: &State, i: usize) -> (usize, usize) {
    if is_main(s, i) {
        (0, 0)
    } else if i == s.current_branch {
        (own_commits(s).len(), s.branches[i].behind)
    } else {
        (commit_rows(s, i).len(), s.branches[i].behind)
    }
}

/// Files touched by the branch's own commits: (files, additions, deletions).
fn files_touched(s: &State, i: usize) -> (usize, usize, usize) {
    if is_main(s, i) {
        return (0, 0, 0);
    }
    if i == s.current_branch {
        let own = own_commits(s);
        let paths: BTreeSet<&str> = own.iter().flat_map(|c| c.files.iter().map(|f| f.path.as_str())).collect();
        let adds = own.iter().flat_map(|c| &c.files).map(FileDiff::additions).sum();
        let dels = own.iter().flat_map(|c| &c.files).map(FileDiff::deletions).sum();
        return (paths.len(), adds, dels);
    }
    match pr_of(s, i) {
        Some(pr) => (pr.files.len(), pr.additions, pr.deletions),
        None => (commit_rows(s, i).len(), 0, 0),
    }
}

/// The open PR linked to branch `i`, if any.
fn pr_of(s: &State, i: usize) -> Option<&PullRequest> {
    let n = s.branches[i].pull_request?;
    s.pull_requests.iter().find(|p| p.number == n)
}

/// "kk/ledger-timeout-config" → "Ledger timeout config".
fn topic(name: &str) -> String {
    let last = name.rsplit('/').next().unwrap_or(name).replace(['-', '_'], " ");
    let mut c = last.chars();
    match c.next() {
        Some(f) => f.to_uppercase().chain(c).collect(),
        None => String::new(),
    }
}

/// The design's next-action rule, and the one secondary action beside it. For the
/// checked-out branch the primary comes from the shared `State::next_action`, so the
/// Briefing, the toolbar and Changes always agree.
fn next_actions(s: &State, i: usize) -> (Next, Next) {
    let b = &s.branches[i];
    let view_pr_or = |other: Next| b.pull_request.map_or(other, Next::ViewPr);
    if i != s.current_branch {
        return (Next::Switch, view_pr_or(Next::Merge));
    }
    match s.next_action() {
        NextAction::Commit => (Next::Commit, view_pr_or(Next::History)),
        NextAction::Push(n) => (Next::Push(n), view_pr_or(Next::History)),
        NextAction::Pull(n) => (Next::Pull(n), view_pr_or(Next::History)),
        NextAction::Publish => (Next::Publish, Next::History),
        NextAction::CreatePr => (Next::CreatePr, Next::History),
        NextAction::None => (view_pr_or(Next::History), Next::History),
    }
}

/// Whether the Briefing's primary is something waiting on the user (cherry).
fn is_waiting(a: Next) -> bool {
    !matches!(a, Next::ViewPr(_) | Next::History | Next::Merge)
}

/// A short row of `parts` joined by middots in META style.
fn meta_line(parts: Vec<El>) -> El {
    let m = mila();
    let mut r = row().gap(6.0).center_y().min_w(0.0);
    for (n, p) in parts.into_iter().enumerate() {
        if n > 0 {
            r = r.child(text("·").font(ty::META).color(m.fg_faint));
        }
        r = r.child(p);
    }
    r
}



// ---------------------------------------------------------------------------
// Headless scenes (registered in `app::SCENES`)

/// Current branch with no local changes: next action is "Push origin ↑1".
pub fn scene_ahead_no_changes(s: &mut State) {
    s.changes.clear();
    s.route = Route::Branch(s.current_branch);
}

/// The create-PR dialog, open and prefilled.
pub fn scene_create_pr(s: &mut State) {
    scene_ahead_no_changes(s);
    actions::open_create_pr(s, s.current_branch);
}

/// Current branch with a PR and an unpushed commit: "Push origin ↑1", then View PR.
pub fn scene_has_pr(s: &mut State) {
    scene_ahead_no_changes(s);
    s.branches[s.current_branch].pull_request = Some(1475);
}

/// The "more" menu open on another branch.
pub fn scene_menu(s: &mut State) {
    s.route = Route::Branch(3);
    s.branch_ui.menu_open = true;
}

/// Inline rename in progress.
pub fn scene_rename(s: &mut State) {
    s.route = Route::Branch(3);
    actions::start_rename(s, 3);
}

/// Delete confirmation.
pub fn scene_delete(s: &mut State) {
    s.route = Route::Branch(3);
    s.branch_ui.confirm_delete = true;
}

/// "Details" disclosure expanded and a commit selected.
pub fn scene_details(s: &mut State) {
    s.route = Route::Branch(0);
    s.branch_ui.details_open = true;
    s.branch_ui.selected = Some((0, 1));
}
