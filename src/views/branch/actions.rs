//! Handlers for the Branch overview.

use rune::Tx;

use super::{Next, own_commits, topic};
use crate::local::{self, Action, actions::REMOTE_PREFIX};
use crate::state::*;

/// Run one of the Briefing's actions for branch `i`.
pub(super) fn run(s: &mut State, i: usize, action: Next, tx: &mut Tx) {
    match action {
        Next::Commit => s.navigate(Route::Changes),
        Next::Push(_) => crate::views::toolbar::push(s, tx),
        Next::Pull(_) => crate::views::toolbar::pull(s, tx),
        Next::Publish => crate::views::toolbar::publish(s, tx),
        Next::CreatePr => open_create_pr(s, i),
        Next::ViewPr(n) => s.open_pull_request(n),
        Next::Switch => switch_to(s, i, tx),
        Next::History => s.navigate(Route::History),
        Next::Merge => merge_into_current(s, i, tx),
    }
}

/// Check out branch `i` (mock).
pub fn switch_to(s: &mut State, i: usize, tx: &mut Tx) {
    if i >= s.branches.len() || i == s.current_branch {
        return;
    }
    if s.is_local() {
        return local::dispatch(s, Action::Switch(s.branches[i].name.clone()), tx);
    }
    if s.op.is_some() {
        s.toast("Wait for the current operation to finish", true, tx);
        return;
    }
    s.current_branch = i;
    s.branch_ui.search.clear();
    let name = s.branches[i].name.clone();
    s.toast(format!("Switched to {name}"), false, tx);
}

/// Prefill and open the create-PR dialog for the current branch.
pub(crate) fn open_create_pr(s: &mut State, i: usize) {
    if s.is_local() {
        return crate::views::pull_requests::connect_for_create(s);
    }
    let own = own_commits(s);
    let title = match own.first() {
        Some(c) if own.len() == 1 => c.summary.clone(),
        _ => topic(&s.branches[i].name),
    };
    let body = own.iter().rev().map(|c| format!("- {}", c.summary)).collect::<Vec<_>>().join("\n");
    let ui = &mut s.branch_ui;
    ui.pr_title.replace_text(title);
    ui.pr_body.replace_text(body);
    ui.pr_base = "main".into();
    ui.base_open = false;
    ui.menu_open = false;
    ui.create_pr_open = true;
}

/// Create the mock PR from the dialog, link it to branch `i` and open it.
pub(super) fn create_pr(s: &mut State, i: usize, tx: &mut Tx) {
    if s.is_local() { return; }
    let title = s.branch_ui.pr_title.text.trim().to_owned();
    if title.is_empty() || i >= s.branches.len() {
        return;
    }
    let number = s.pull_requests.iter().map(|p| p.number).max().unwrap_or(1000) + 1;
    let files: Vec<FileDiff> = own_commits(s).iter().flat_map(|c| c.files.iter().cloned()).collect();
    let pr = PullRequest {
        number,
        title,
        body: s.branch_ui.pr_body.text.trim().to_owned(),
        author: s.account.login.clone(),
        author_initials: s.account.initials.clone(),
        head: s.branches[i].name.clone(),
        base: s.branch_ui.pr_base.clone(),
        state: PrState::Open,
        checks: ChecksState::Pending,
        age: "just now".into(),
        additions: files.iter().map(FileDiff::additions).sum(),
        deletions: files.iter().map(FileDiff::deletions).sum(),
        review_requested: false,
        head_sha: String::new(),
        labels: vec![],
        mine: true,
        unread: false,
        comments: Vec::new(),
        files,
        fork: false,
        head_ref: String::new(),
        check_runs: Vec::new(),
        readiness: None,
        threads: Vec::new(),
    };
    s.pull_requests.insert(0, pr);
    s.branches[i].pull_request = Some(number);
    let ui = &mut s.branch_ui;
    ui.create_pr_open = false;
    ui.base_open = false;
    ui.pr_title.clear();
    ui.pr_body.clear();
    s.toast(format!("Opened pull request #{number}"), false, tx);
    s.open_pull_request(number);
}

/// Start the inline rename of branch `i`.
pub(super) fn start_rename(s: &mut State, i: usize) {
    let name = s.branches[i].name.clone();
    let ui = &mut s.branch_ui;
    ui.rename.replace_text(name);
    ui.menu_open = false;
    ui.renaming = true;
}

/// Apply the inline rename (Enter).
pub(super) fn apply_rename(s: &mut State, i: usize, tx: &mut Tx) {
    let new: String = s.branch_ui.rename.text.split_whitespace().collect::<Vec<_>>().join("-");
    let old = s.branches[i].name.clone();
    if new.is_empty() || new == old {
        s.branch_ui.renaming = false;
        return;
    }
    if s.branches.iter().any(|b| b.name == new) {
        s.toast(format!("A branch named {new} already exists"), true, tx);
        return;
    }
    s.branch_ui.search.clear();
    if s.is_local() {
        s.branch_ui.renaming = false;
        return local::dispatch(s, Action::Rename(old, new), tx);
    }
    s.branches[i].name = new.clone();
    for pr in s.pull_requests.iter_mut().filter(|p| p.head == old) {
        pr.head = new.clone();
    }
    s.branch_ui.renaming = false;
    s.toast(format!("Renamed {old} to {new}"), false, tx);
}

/// Can branch `i` be deleted? Not the checked-out branch, not main.
pub(super) fn can_delete(s: &State, i: usize) -> bool {
    i != s.current_branch && if s.is_local() {
        !s.branches[i].name.starts_with(REMOTE_PREFIX)
    } else {
        s.branches[i].name != "main"
    }
}

/// Delete branch `i` (after confirmation), keep indices valid and leave the view.
pub(super) fn delete(s: &mut State, i: usize, tx: &mut Tx) {
    s.branch_ui.confirm_delete = false;
    if i >= s.branches.len() || !can_delete(s, i) {
        return;
    }
    if s.is_local() {
        return local::dispatch(s, Action::Delete(s.branches[i].name.clone()), tx);
    }
    let removed = s.branches.remove(i);
    if s.current_branch > i {
        s.current_branch -= 1;
    }
    s.branch_ui.search.clear();
    s.navigate(Route::Branch(s.current_branch));
    s.toast(format!("Deleted {}", removed.name), false, tx);
}

/// Merge branch `i` into the checked-out branch (mock merge commit).
pub(super) fn merge_into_current(s: &mut State, i: usize, tx: &mut Tx) {
    s.branch_ui.menu_open = false;
    if i >= s.branches.len() || i == s.current_branch {
        return;
    }
    let from = s.branches[i].name.clone();
    let into = s.branch().name.clone();
    if s.is_local() {
        let message = format!("Merge {from} into {into}? This may fast-forward the branch or create a merge commit.");
        return local::confirm(s, Action::Merge(from), message);
    }
    let commit = Commit {
        stats: None,
        sha: super::fake_sha(&format!("merge {from} {into} {}", s.commits.len())),
        summary: format!("Merge branch '{from}' into {into}"),
        description: String::new(),
        author: s.account.login.clone(),
        author_initials: s.account.initials.clone(),
        age: "just now".into(),
        unpushed: true,
        tags: Vec::new(),
        files: Vec::new(),
    };
    s.commits.insert(0, commit);
    let b = s.branch_mut();
    b.ahead += 1;
    b.last_commit_summary = format!("Merge branch '{from}' into {into}");
    b.last_commit_age = "just now".into();
    s.toast(format!("Merged {from} into {into}"), false, tx);
}
