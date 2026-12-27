use super::*;
use crate::{Resolution, fixture::Repo, read};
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
fn undo_works_after_fetching_an_empty_remote() {
    let r = Repo::new();
    let remote = Repo::new();
    remote.git(&["init", "--bare", "empty.git"]);
    let base = commit(&r, "base");
    let tip = commit(&r, "tip");
    let url = remote.root.join("empty.git");
    r.git(&["remote", "add", "origin", url.to_str().unwrap()]);
    crate::worktree::apply(&read::target(&r.root).unwrap(), &Action::Fetch).unwrap();
    assert_eq!(remote.git(&["--git-dir=empty.git", "for-each-ref"]), "");
    assert_eq!(act(&r, Action::Undo(tip)), Ok(()));
    assert_eq!(r.git(&["rev-parse", "HEAD"]), base);
}

#[test]
fn fetch_tolerates_external_worktree_edits_but_rejects_remote_change() {
    let r = Repo::new();
    let remote = Repo::new();
    remote.git(&["init", "--bare", "origin.git"]);
    commit(&r, "base");
    let url = remote.root.join("origin.git");
    r.git(&["remote", "add", "origin", url.to_str().unwrap()]);
    let snapshot_target = read::target(&r.root).unwrap();
    // An edit outside Slice changes the worktree stamp, which must not block a fetch.
    fs::write(r.root.join("file"), "edited outside Slice\n").unwrap();
    crate::worktree::apply(&snapshot_target, &Action::Fetch).unwrap();
    // Removing the configured remote invalidates the target for fetch.
    r.git(&["remote", "remove", "origin"]);
    assert!(crate::worktree::apply(&snapshot_target, &Action::Fetch).is_err());
}

#[test]
fn local_stamp_survives_remote_fetch_but_changes_on_binary_edit() {
    let host = Repo::new();
    host.git(&["init", "--bare", "-b", "main", "origin.git"]);
    let url = host.root.join("origin.git");

    let peer = Repo::new();
    peer.git(&["remote", "add", "origin", url.to_str().unwrap()]);
    fs::write(peer.root.join("blob.bin"), [0u8, 1, 2, 3]).unwrap();
    peer.git(&["add", "blob.bin"]);
    peer.git(&["commit", "-m", "initial"]);
    peer.git(&["push", "-u", "origin", "main"]);

    let local_root = crate::worktree::Open::Clone {
        url: url.display().to_string(),
        dest: host.root.join("local"),
    }
    .prepare()
    .unwrap();
    let local = Repo { root: local_root };
    let before = read::target(&local.root).unwrap();

    // Advance origin and fetch: full stamp changes, local_stamp stays identical.
    fs::write(peer.root.join("other.txt"), "v2\n").unwrap();
    peer.git(&["add", "other.txt"]);
    peer.git(&["commit", "-m", "remote commit"]);
    peer.git(&["push", "origin", "main"]);
    crate::worktree::apply(&before, &Action::Fetch).unwrap();
    let after_fetch = read::target(&local.root).unwrap();
    assert_ne!(before.stamp, after_fetch.stamp);
    assert!(before.same_local_state(&after_fetch));

    // Modify binary file: local_stamp must change.
    fs::write(local.root.join("blob.bin"), [0u8, 1, 2, 99]).unwrap();
    let after_edit1 = read::target(&local.root).unwrap();
    assert!(!after_fetch.same_local_state(&after_edit1));

    // Modify binary file again (same "Binary files differ" preview): local_stamp must change again.
    fs::write(local.root.join("blob.bin"), [0u8, 1, 2, 200]).unwrap();
    let after_edit2 = read::target(&local.root).unwrap();
    assert!(!after_edit1.same_local_state(&after_edit2));
}

#[test]
fn a_hand_resolved_file_with_an_underlined_heading_can_be_marked_resolved() {
    let r = Repo::new();
    commit(&r, "Title\n=======\n\nbase\n");
    r.git(&["switch", "-c", "topic"]);
    commit(&r, "Title\n=======\n\ntheirs\n");
    r.git(&["switch", "main"]);
    commit(&r, "Title\n=======\n\nours\n");
    assert!(act(&r, Action::Merge("topic".into())).is_err());
    fs::write(r.root.join("file"), "Title\n=======\n\nboth\n").unwrap();
    assert_eq!(
        act(&r, Action::Resolve(conflict(&r.root, "file"))),
        Ok(())
    );
    assert_eq!(r.git(&["show", ":file"]), "Title\n=======\n\nboth");
}

#[test]
fn a_conflict_in_a_file_with_an_underlined_heading_offers_its_hunk() {
    let r = Repo::new();
    commit(&r, "Title\n=======\n\nbase\n");
    r.git(&["switch", "-c", "topic"]);
    commit(&r, "Title\n=======\n\ntheirs\n");
    r.git(&["switch", "main"]);
    commit(&r, "Title\n=======\n\nours\n");
    assert!(act(&r, Action::Merge("topic".into())).is_err());
    assert_eq!(conflict(&r.root, "file").hunks.len(), 1);
}

/// Merges a conflict in `file` with `filler` around it and tries to mark it resolved untouched.
fn mark_untouched(filler: &[u8]) -> (Result<()>, bool) {
    let r = Repo::new();
    let write = |side: &str| {
        let mut bytes = format!("{side}\n").into_bytes();
        bytes.extend_from_slice(filler);
        fs::write(r.root.join("file"), bytes).unwrap();
        r.git(&["add", "file"]);
        r.git(&["commit", "-m", side]);
    };
    write("base");
    r.git(&["switch", "-c", "topic"]);
    write("theirs");
    r.git(&["switch", "main"]);
    write("ours");
    assert!(act(&r, Action::Merge("topic".into())).is_err());
    let on_disk = fs::read(r.root.join("file")).unwrap();
    assert!(on_disk.starts_with(b"<<<<<<< HEAD\nours\n=======\ntheirs\n>>>>>>> "));
    let result = act(&r, Action::Resolve(conflict(&r.root, "file")));
    // With nothing left unmerged, Continue commits whatever was staged.
    let committed = result.is_ok() && {
        act(&r, Action::Continue).unwrap();
        let shown = std::process::Command::new("git")
            .current_dir(&r.root)
            .args(["show", "HEAD:file"])
            .output()
            .unwrap();
        shown.stdout.starts_with(b"<<<<<<< HEAD\n")
    };
    (result, committed)
}

#[test]
fn leftover_markers_are_refused_whatever_the_file_size_or_encoding() {
    let cases: [(&str, Vec<u8>); 4] = [
        ("small, with a stray marker", b"|||||||\n".to_vec()),
        ("4,100 lines", b"x\n".repeat(4_100)),
        ("300 KiB", b"some longer line of text\n".repeat(12_300)),
        ("Latin-1", b"caf\xe9\n".to_vec()),
    ];
    let results: Vec<_> = cases
        .iter()
        .map(|(name, filler)| (*name, mark_untouched(filler)))
        .collect();
    assert!(
        results.iter().all(|(_, (staged, _))| staged.is_err()),
        "(case, (Mark resolved, markers committed)): {results:#?}"
    );
}

#[test]
fn unlabeled_and_longer_conflict_markers_are_still_refused() {
    for (label, content) in [
        ("unlabeled", "<<<<<<<\nours\n=======\ntheirs\n>>>>>>>\n"),
        (
            "marker-size-8",
            "<<<<<<<< HEAD\nours\n========\ntheirs\n>>>>>>>> topic\n",
        ),
    ] {
        let r = Repo::new();
        commit(&r, "base\n");
        r.git(&["switch", "-c", "topic"]);
        commit(&r, "theirs\n");
        r.git(&["switch", "main"]);
        commit(&r, "ours\n");
        assert!(act(&r, Action::Merge("topic".into())).is_err());
        fs::write(r.root.join("file"), content).unwrap();
        let file = conflict(&r.root, "file");
        assert!(file.hunks.is_empty(), "{label}: no standard hunks parsed");
        assert!(
            act(&r, Action::Resolve(file)).is_err(),
            "{label}: Mark resolved must refuse leftover markers"
        );
    }
}

#[test]
fn conflict_resolution_temp_files_do_not_collide_for_shared_stems() {
    let long_name = format!("a.{}", "x".repeat(243));
    let r = Repo::new();
    fs::write(r.root.join("a.txt"), "top\nbase\n").unwrap();
    fs::write(r.root.join("a.md"), "top\nbase\n").unwrap();
    fs::write(r.root.join(&long_name), "top\nbase\n").unwrap();
    r.git(&["add", "a.txt", "a.md", &long_name]);
    r.git(&["commit", "-m", "base"]);
    r.git(&["switch", "-c", "topic"]);
    fs::write(r.root.join("a.txt"), "top\ntheirs\n").unwrap();
    fs::write(r.root.join("a.md"), "top\ntheirs\n").unwrap();
    fs::write(r.root.join(&long_name), "top\ntheirs\n").unwrap();
    r.git(&["commit", "-am", "theirs"]);
    r.git(&["switch", "main"]);
    fs::write(r.root.join("a.txt"), "top\nours\n").unwrap();
    fs::write(r.root.join("a.md"), "top\nours\n").unwrap();
    fs::write(r.root.join(&long_name), "top\nours\n").unwrap();
    r.git(&["commit", "-am", "ours"]);
    assert!(act(&r, Action::Merge("topic".into())).is_err());

    // Leave a pre-existing stale `.tmp` file beside `a.txt` with the old `with_extension` name
    // and resolve shared-stem and near-255-byte filenames; none may fail or leave temp files.
    let old_temp = r
        .root
        .join(format!("a.slice-{}.tmp", std::process::id()));
    fs::write(&old_temp, "unrelated").unwrap();
    for name in ["a.txt", "a.md", long_name.as_str()] {
        let mut cf = conflict(&r.root, name);
        for h in &mut cf.hunks {
            h.resolution = Some(crate::Resolution::Ours);
        }
        act(&r, Action::Resolve(cf)).unwrap();
    }
    assert_eq!(fs::read_to_string(&old_temp).unwrap(), "unrelated");
    for entry in fs::read_dir(&r.root).unwrap() {
        let name = entry.unwrap().file_name().to_string_lossy().into_owned();
        assert!(
            !name.starts_with(".slice-resolve-"),
            "leftover temp file {name}"
        );
    }
}
