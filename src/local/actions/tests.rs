use super::*;
use crate::local::{fixture::Repo, read};
use crate::state::Resolution;
use std::fs;

fn act(r: &Repo, action: Action) -> Result<()> {
    apply(&read::target(&r.root)?, &action)
}

fn commit(r: &Repo, contents: &str) -> String {
    fs::write(r.root.join("file"), contents).unwrap();
    r.git(&["add", "file"]);
    r.git(&["commit", "-m", contents.trim()]);
    r.git(&["rev-parse", "HEAD"])
}

#[test]
fn branch_lifecycle_only_deletes_merged_local_branches() {
    let r = Repo::new();
    commit(&r, "initial");
    for bad in ["-f", "@{-1}", "x..y", "a b"] {
        assert!(act(&r, Action::Create(bad.into())).is_err());
    }
    act(&r, Action::Create("next".into())).unwrap();
    assert_eq!(r.git(&["branch", "--show-current"]), "next");
    let tip = commit(&r, "feature");
    act(&r, Action::Rename("next".into(), "topic/new".into())).unwrap();
    act(&r, Action::Switch("main".into())).unwrap();
    assert!(act(&r, Action::Delete("topic/new".into())).is_err());
    assert_eq!(r.git(&["rev-parse", "topic/new"]), tip);
    act(&r, Action::Merge("topic/new".into())).unwrap();
    assert_eq!(r.git(&["rev-parse", "HEAD"]), tip);
    act(&r, Action::Delete("topic/new".into())).unwrap();
    assert_eq!(r.git(&["branch", "--list", "topic/new"]), "");
}

#[test]
fn undo_requires_unpublished_tip_and_preserves_both_versions() {
    let r = Repo::new();
    let base = commit(&r, "initial");
    let tip = commit(&r, "committed");
    fs::write(r.root.join("file"), "index").unwrap();
    r.git(&["add", "file"]);
    fs::write(r.root.join("file"), "later").unwrap();
    assert!(act(&r, Action::Undo(base.clone())).is_err());
    act(&r, Action::Undo(tip)).unwrap();
    assert_eq!(r.git(&["rev-parse", "HEAD"]), base);
    assert_eq!(r.git(&["show", ":file"]), "index");
    assert_eq!(fs::read_to_string(r.root.join("file")).unwrap(), "later");
}

#[test]
fn remote_ref_disambiguation_and_tag_push_are_scoped() {
    let r = Repo::new();
    let remote = Repo::new();
    remote.git(&["init", "--bare", "test.git"]);
    r.git(&[
        "remote",
        "add",
        "upstream",
        remote.root.join("test.git").to_str().unwrap(),
    ]);
    let base = commit(&r, "base");
    r.git(&["branch", "upstream/main"]);
    r.git(&["switch", "-c", "publish"]);
    let published = commit(&r, "published");
    r.git(&["push", "upstream", "HEAD:refs/heads/main"]);
    assert!(act(&r, Action::Undo(published.clone())).is_err());
    r.git(&["switch", "main"]);
    act(&r, Action::Merge("Remote · upstream/main".into())).unwrap();
    assert_eq!(r.git(&["rev-parse", "HEAD"]), published);
    assert_eq!(r.git(&["rev-parse", "refs/heads/upstream/main"]), base);
    act(&r, Action::Tag("v1".into(), base.clone(), "first".into())).unwrap();
    act(
        &r,
        Action::Tag("other".into(), base.clone(), "second".into()),
    )
    .unwrap();
    r.git(&["config", "push.followTags", "true"]);
    act(&r, Action::PushTag("v1".into())).unwrap();
    assert_eq!(remote.git(&["--git-dir=test.git", "tag"]), "v1");
    assert_eq!(
        remote.git(&["--git-dir=test.git", "rev-parse", "v1^{}"]),
        base
    );
    act(&r, Action::DeleteTag("v1".into())).unwrap();
    assert_eq!(r.git(&["tag"]), "other");
    assert_eq!(remote.git(&["--git-dir=test.git", "tag"]), "v1");
}

#[test]
fn stash_recovers_the_index_and_untracked_files_and_rejects_overwrites() {
    let r = Repo::new();
    commit(&r, "base");
    fs::write(r.root.join("file"), "staged").unwrap();
    r.git(&["add", "file"]);
    fs::write(r.root.join("file"), "later").unwrap();
    fs::write(r.root.join("new"), "untracked").unwrap();
    act(&r, Action::Stash).unwrap();
    assert_eq!(r.git(&["status", "--porcelain"]), "");
    act(&r, Action::Apply(0)).unwrap();
    assert_eq!(r.git(&["show", ":file"]), "staged");
    assert_eq!(fs::read_to_string(r.root.join("new")).unwrap(), "untracked");
    assert!(act(&r, Action::Pop(0)).is_err());
    assert!(!r.git(&["stash", "list"]).is_empty());
    fs::write(r.root.join("new"), "second stash").unwrap();
    act(&r, Action::Stash).unwrap();
    act(&r, Action::Drop(1)).unwrap();
    act(&r, Action::Pop(0)).unwrap();
    assert_eq!(r.git(&["stash", "list"]), "");
    assert_eq!(fs::read_to_string(r.root.join("file")).unwrap(), "later");
}

#[test]
fn revert_creates_a_new_commit() {
    let r = Repo::new();
    commit(&r, "old");
    let tip = commit(&r, "new");
    act(&r, Action::Revert(tip.clone())).unwrap();
    assert_eq!(r.git(&["rev-parse", "HEAD^"]), tip);
    assert_eq!(r.git(&["show", "HEAD:file"]), "old");
}

fn conflicted() -> Repo {
    let r = Repo::new();
    commit(&r, "first\nbase\nlast\n");
    r.git(&["switch", "-c", "topic"]);
    commit(&r, "first\ntheirs\nlast\n");
    r.git(&["switch", "main"]);
    commit(&r, "first\nours\nlast\n");
    assert!(act(&r, Action::Merge("topic".into())).is_err());
    assert!(!r.git(&["ls-files", "-u"]).is_empty());
    r
}

#[test]
fn merge_stages_only_reviewed_hunks_and_commits_the_result() {
    let r = conflicted();
    let mut choice = conflict(&r.root, "file");
    assert_eq!(choice.hunks.len(), 1);
    assert!(act(&r, Action::Resolve(choice.clone())).is_err());
    choice.hunks[0].resolution = Some(Resolution::Both);
    act(&r, Action::Resolve(choice)).unwrap();
    assert_eq!(r.git(&["show", ":file"]), "first\nours\ntheirs\nlast");
    act(&r, Action::Continue).unwrap();
    assert_eq!(
        r.git(&["rev-parse", "HEAD^2"]),
        r.git(&["rev-parse", "topic"])
    );
}

#[test]
fn external_resolution_and_abort_preserve_other_work() {
    let r = conflicted();
    fs::write(r.root.join("file"), "fixed by hand\n").unwrap();
    fs::write(r.root.join("extra"), "keep").unwrap();
    act(&r, Action::Resolve(conflict(&r.root, "file"))).unwrap();
    assert_eq!(r.git(&["show", ":file"]), "fixed by hand");
    act(&r, Action::Abort).unwrap();
    assert_eq!(r.git(&["show", ":file"]), "first\nours\nlast");
    assert_eq!(fs::read_to_string(r.root.join("extra")).unwrap(), "keep");
    assert!(act(&r, Action::Continue).is_err());
}

use crate::state::{Route, State};
use rune::{App, Env, Runtime};

fn app(r: &Repo) -> Runtime<State> {
    let mut rt = App::new(crate::spec()).headless_runtime((1360.0, 820.0), Env::new(true, 1.0));
    rt.state.local = Default::default();
    crate::local::replace(&mut rt.state, read::snapshot(&r.root).unwrap());
    settle(&mut rt);
    rt
}

fn settle(rt: &mut Runtime<State>) {
    for _ in 0..20 {
        rt.frame(1.0 / 60.0);
    }
    let start = std::time::Instant::now();
    while rt.state.local.busy() || rt.state.local.reading_stats() {
        assert!(start.elapsed().as_secs() < 10, "Git action timed out");
        std::thread::sleep(std::time::Duration::from_millis(5));
        rt.frame(0.05);
    }
    assert_eq!(rt.state.local.error, None);
}

#[test]
fn conflict_controls_stage_then_continue_against_git() {
    let r = conflicted();
    let mut rt = app(&r);
    assert_eq!(rt.state.route, Route::Conflicts);
    rt.click("conflicts/hunk/0/0/use-theirs");
    settle(&mut rt);
    assert!(!r.git(&["ls-files", "-u"]).is_empty());
    rt.click("conflicts/stage");
    settle(&mut rt);
    assert_eq!(r.git(&["show", ":file"]), "first\ntheirs\nlast");
    rt.click("conflicts/continue");
    settle(&mut rt);
    assert_eq!(
        r.git(&["rev-parse", "HEAD^2"]),
        r.git(&["rev-parse", "topic"])
    );
    assert!(rt.state.merge.is_none());
}

#[test]
fn history_loads_selected_patch_and_cancel_preserves_tip() {
    let r = Repo::new();
    let first = commit(&r, "before");
    let second = commit(&r, "after");
    let mut rt = app(&r);
    rt.state.route = Route::History;
    settle(&mut rt);
    // Cards read each commit's files without loading its patch.
    let stats = rt.state.commits[1].stats.as_ref().expect("stats for an older commit");
    assert_eq!((stats.len(), stats[0].additions), (1, 1));
    assert!(rt.state.commits[1].files.is_empty());
    rt.click(&format!("history/commit/{first}"));
    settle(&mut rt);
    assert!(rt.state.commits[1].files[0].unified.contains("+before"));
    assert!(rt.find("history/undo").is_none());
    rt.click("history/back");
    settle(&mut rt);
    rt.click(&format!("history/commit/{second}"));
    settle(&mut rt);
    rt.click("history/undo");
    settle(&mut rt);
    assert!(rt.state.local.confirmation.is_some());
    rt.click("local/confirm/cancel");
    settle(&mut rt);
    assert!(rt.state.local.confirmation.is_none());
    assert_eq!(r.git(&["rev-parse", "HEAD"]), second);
}

#[test]
fn rejected_resolution_keeps_file_and_index() {
    let r = conflicted();
    let original = fs::read(r.root.join("file")).unwrap();
    let mut choice = conflict(&r.root, "file");
    choice.hunks[0].resolution = Some(Resolution::Ours);
    fs::write(r.root.join(".git/index.lock"), "held").unwrap();
    assert!(act(&r, Action::Resolve(choice)).is_err());
    assert_eq!(fs::read(r.root.join("file")).unwrap(), original);
    assert!(!r.git(&["ls-files", "-u"]).is_empty());
}

#[test]
fn branch_creation_and_tag_deletion_use_the_real_checkout() {
    use rune::{Key, KeyEvent, Mods};
    let r = Repo::new();
    let tip = commit(&r, "sample");
    let mut rt = app(&r);
    rt.state.route = Route::Branch(rt.state.current_branch);
    settle(&mut rt);
    rt.click("branch/new");
    settle(&mut rt);
    for key in [Key::Text("topic".into()), Key::Enter] {
        rt.key(KeyEvent {
            key,
            mods: Mods::default(),
        });
        settle(&mut rt);
    }
    assert_eq!(r.git(&["branch", "--show-current"]), "topic");
    assert!(rt.find("branch/review").is_some());
    rt.state.route = Route::Tags;
    settle(&mut rt);
    rt.click("tags/new");
    settle(&mut rt);
    rt.key(KeyEvent {
        key: Key::Text("v1".into()),
        mods: Mods::default(),
    });
    settle(&mut rt);
    rt.click("tags/create/confirm");
    settle(&mut rt);
    assert_eq!(r.git(&["rev-parse", "v1"]), tip);
    rt.click("tags/delete");
    settle(&mut rt);
    rt.click("tags/delete/cancel");
    settle(&mut rt);
    assert_eq!(r.git(&["tag"]), "v1");
    rt.click("tags/delete");
    settle(&mut rt);
    rt.click("tags/delete/confirm");
    settle(&mut rt);
    assert!(r.git(&["tag"]).is_empty());
}

#[test]
fn switch_refuses_a_branch_held_by_another_worktree() {
    let r = Repo::new();
    commit(&r, "base");
    r.git(&["worktree", "add", "-b", "occupied", "another"]);
    assert!(act(&r, Action::Switch("occupied".into())).is_err());
    assert_eq!(r.git(&["branch", "--show-current"]), "main");
}

#[test]
fn revert_conflict_can_be_aborted() {
    let r = Repo::new();
    commit(&r, "first");
    let changed = commit(&r, "second");
    let current = commit(&r, "third");
    assert!(act(&r, Action::Revert(changed)).is_err());
    assert!(read::snapshot(&r.root).unwrap().merge.is_some());
    act(&r, Action::Abort).unwrap();
    assert_eq!(r.git(&["rev-parse", "HEAD"]), current);
    assert_eq!(r.git(&["status", "--porcelain"]), "");
}

#[test]
fn undo_rejects_a_tip_changed_during_validation() {
    let r = Repo::new();
    commit(&r, "base");
    let old = commit(&r, "old");
    let previous = read::target(&r.root).unwrap();
    let current = commit(&r, "current");
    assert!(apply(&previous, &Action::Undo(old)).is_err());
    assert_eq!(r.git(&["rev-parse", "HEAD"]), current);
}

#[test]
fn external_conflict_controls_stage_only_after_confirmation() {
    let r = conflicted();
    fs::write(r.root.join("file"), "external\n").unwrap();
    let mut rt = app(&r);
    rt.click("conflicts/mark-resolved");
    settle(&mut rt);
    assert!(rt.state.local.confirmation.is_some());
    assert!(!r.git(&["ls-files", "-u"]).is_empty());
    rt.click("local/confirm/confirm");
    settle(&mut rt);
    assert_eq!(r.git(&["show", ":file"]), "external");
}
