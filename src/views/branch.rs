//! Branch overview ("Your branch" / "The Briefing"), `Route::Branch(i)`.
//!
//! Middle list: searchable branches, with inline creation.
//! Detail, in the design's Briefing order: title + status line, intent headline,
//! ONE next action + one secondary action, sections, collapsed "Details".
//! In a local workspace only Git snapshots change the branch list.

mod actions;
pub use actions::switch_to;
pub(super) use actions::open_create_pr;
pub(super) use dialogs::create_pr as pr_dialog;
mod detail;
mod dialogs;
mod list;

use std::collections::BTreeSet;
use std::hash::{DefaultHasher, Hash, Hasher};

use rune::{El, TextEdit, Tx, col, row, text};
use rune_kit::Kit;

use crate::local::{self, Action, actions::REMOTE_PREFIX};
use crate::state::*;
use crate::theme::{colors, ty};

/// View-local state for this area (embedded in `State`).
#[derive(Default)]
pub struct BranchUi {
    search: TextEdit,
    new_branch: Option<TextEdit>,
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
    /// Ahead of main with no PR: open one (accented).
    CreatePr,
    /// A PR exists: view it (secondary style, never accented).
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
            .child(text("This branch no longer exists").font(ty::BODY).color(colors().fg_muted));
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
    if s.is_local() {
        return Vec::new();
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
    if s.is_local() && b.name.starts_with(REMOTE_PREFIX) {
        return (Next::Merge, Next::Merge);
    }
    let view_pr_or = |other: Next| b.pull_request.map_or(other, Next::ViewPr);
    if i != s.current_branch {
        return (Next::Switch, view_pr_or(Next::Merge));
    }
    let (primary, secondary) = match s.next_action() {
        NextAction::Commit => (Next::Commit, view_pr_or(Next::History)),
        NextAction::Push(n) => (Next::Push(n), view_pr_or(Next::History)),
        NextAction::Pull(n) => (Next::Pull(n), view_pr_or(Next::History)),
        NextAction::Publish => (Next::Publish, Next::History),
        NextAction::CreatePr => (Next::CreatePr, Next::History),
        NextAction::None => (view_pr_or(Next::History), Next::History),
    };
    if s.local.target.as_ref().is_some_and(|t| !t.detached && !t.head.is_empty()) {
        (primary, Next::CreatePr)
    } else {
        (primary, secondary)
    }
}

/// Whether the Briefing's primary is something waiting on the user (accented).
fn is_waiting(a: Next) -> bool {
    !matches!(a, Next::ViewPr(_) | Next::History | Next::Merge)
}

/// A short row of `parts` joined by middots in META style.
fn meta_line(parts: Vec<El>) -> El {
    let m = colors();
    let mut r = row().gap(6.0).center_y().min_w(0.0);
    // Each separator travels with the part after it, so a wrap never leaves "·" at a line end.
    for (n, p) in parts.into_iter().enumerate() {
        r = r.child(if n > 0 { row().gap(6.0).center_y().child(text("·").font(ty::META).color(m.fg_faint)).child(p) } else { p });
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

/// "Details" disclosure expanded.
pub fn scene_details(s: &mut State) {
    s.route = Route::Branch(0);
    s.branch_ui.details_open = true;
}


pub fn show_branches(s: &mut State, tx: &mut Tx) {
    s.branch_ui.search.clear();
    s.branch_ui.renaming = false;
    s.navigate(Route::Branch(s.current_branch));
    let key = format!("branch/row/{}", s.current_branch);
    tx.scroll_into_view(key.clone());
    tx.focus_when_shown(key, true);
}

pub fn start_new_branch(s: &mut State, tx: &mut Tx) {
    show_branches(s, tx);
    let mut edit = s.branch_ui.new_branch.take().unwrap_or_default();
    edit.focused = true;
    s.branch_ui.new_branch = Some(edit);
    tx.focus("branch/new-name", true);
}

/// Enter in the new-branch input: create a branch from the current one and switch to it.
fn create_branch(s: &mut State, tx: &mut Tx) {
    let Some(edit) = s.branch_ui.new_branch.as_ref() else { return };
    let name: String = edit.text.split_whitespace().collect::<Vec<_>>().join("-");
    if name.is_empty() {
        s.branch_ui.new_branch = None;
        return;
    }
    if s.branches.iter().any(|b| b.name == name) {
        s.toast(format!("A branch named {name} already exists"), true, tx);
        return;
    }
    s.branch_ui.search.clear();
    if s.is_local() {
        s.branch_ui.new_branch = None;
        return local::dispatch(s, Action::Create(name), tx);
    }
    let from = s.branch().clone();
    s.branches.push(Branch {
        name: name.clone(),
        ahead: 0,
        behind: 0,
        published: false,
        last_commit_summary: from.last_commit_summary,
        last_commit_age: from.last_commit_age,
        author: s.account.login.clone(),
        pull_request: None,
    });
    let i = s.branches.len() - 1;
    s.current_branch = i;
    s.branch_ui.new_branch = None;
    s.navigate(Route::Branch(i));
    tx.scroll_into_view(format!("branch/row/{i}"));
    s.toast(format!("Created {name} from {} and switched to it", from.name), false, tx);
}

/// Headless scene setup: new-branch input shown with a name typed.
pub fn scene_new_branch(s: &mut State) {
    s.route = Route::Branch(s.current_branch);
    let mut edit = TextEdit::new("kk/retry-backoff");
    edit.focused = true;
    s.branch_ui.new_branch = Some(edit);
}

#[cfg(test)]
mod tests {
    use crate::local::{fixture::Repo, tests::{click, open_local}};
    use crate::state::Route;

    #[test]
    fn local_branch_briefing_restores_review_comparison_details_and_create_pr() {
        let repo = Repo::new();
        repo.git(&["commit", "--allow-empty", "-m", "Base"]);
        repo.git(&["switch", "-c", "topic"]);
        repo.git(&["remote", "add", "fork", "."]);
        repo.git(&["update-ref", "refs/remotes/fork/stable", "main"]);
        repo.git(&["branch", "--set-upstream-to=fork/stable"]);
        repo.git(&["commit", "--allow-empty", "-m", "Local work"]);
        let refs = repo.git(&["show-ref"]);
        let mut rt = open_local(&repo);
        click(&mut rt, "sidebar/branches");
        assert!(rt.find("branch/review").is_some());
        assert!(rt.elements().iter().any(|e| e.text.as_deref() == Some("1 ahead · 0 behind")));
        click(&mut rt, "branch/details");
        assert!(rt.find("branch/details/list").is_some());
        assert!(rt.elements().iter().any(|e| e.text.as_deref() == Some("fork/stable")));
        click(&mut rt, "branch/action/secondary");
        assert!(matches!(rt.state.route, Route::PullRequests(_)));
        assert!(rt.find("prs/folder").is_some());
        assert_eq!(rt.state.github.path.text, repo.root.to_string_lossy());
        assert!(!rt.state.github.busy());
        assert!(rt.state.pull_requests.is_empty());
        assert_eq!(repo.git(&["show-ref"]), refs);
    }

    #[test]
    fn inspecting_another_local_branch_does_not_offer_actions_for_current_head() {
        let repo = Repo::new();
        std::fs::write(repo.root.join("README"), "Local branch review\n").unwrap();
        repo.git(&["add", "README"]);
        repo.git(&["commit", "-m", "Base"]);
        repo.git(&["branch", "other"]);
        let mut rt = open_local(&repo);
        click(&mut rt, "sidebar/branches");
        click(&mut rt, "branch/review");
        assert_eq!(rt.state.route, Route::Review);
        assert!(rt.elements().iter().any(|e| e.text.as_deref().is_some_and(|s| s.contains("Local branch review"))));
        click(&mut rt, "prs/back");
        assert_eq!(rt.state.route, Route::Branch(rt.state.current_branch));
        let other = rt.state.branches.iter().position(|b| b.name == "other").unwrap();
        click(&mut rt, &format!("branch/row/{other}"));
        assert!(rt.find("branch/review").is_none());
        click(&mut rt, "branch/details");
        assert!(rt.find("branch/details/list").is_some());
        assert_eq!(repo.git(&["branch", "--show-current"]), "main");
    }

    #[test]
    fn unborn_branch_never_opens_a_fake_pull_request() {
        let repo = Repo::new();
        let mut rt = open_local(&repo);
        click(&mut rt, "sidebar/branches");
        assert!(rt.find("branch/action/secondary").is_none());
        assert!(rt.find("branch/comparison").is_none());
        click(&mut rt, "branch/review");
        assert!(matches!(rt.state.route, Route::Branch(_)));
        assert!(rt.state.pull_requests.is_empty());
    }
}
