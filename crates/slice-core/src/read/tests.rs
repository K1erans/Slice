use super::*;
use crate::FileStatus;
use crate::fixture::Repo;
use std::fs;

#[test]
fn unborn_and_partial_changes_are_read_without_altering_the_index() {
    let repo = Repo::new();
    let path = " :(literal)-\t*[file]\n ";
    fs::write(repo.root.join(path), "first\n").unwrap();
    let initial = snapshot(&repo.root).unwrap();
    assert!(initial.target.head.is_empty());
    assert!(initial.commits.is_empty());
    assert_eq!(
        initial.branches[initial.current].name,
        initial.target.branch
    );
    assert_eq!(initial.changes[0].path, path);
    assert_eq!(initial.changes[0].unstaged.as_ref().unwrap().additions(), 1);
    assert_eq!(repo.git(&["ls-files"]), "");
    repo.git(&["add", "--", path]);
    fs::write(repo.root.join(path), "second\n").unwrap();
    let partial = snapshot(&repo.root).unwrap();
    let entry = &partial.changes[0];
    assert_eq!(partial.changes.len(), 1);
    assert!(entry.staged.as_ref().unwrap().unified.contains("+first"));
    assert!(
        entry
            .unstaged
            .as_ref()
            .unwrap()
            .unified
            .contains("-first\n+second")
    );
    assert_eq!(target(&repo.root).unwrap(), partial.target);
    assert_ne!(initial.target, partial.target);
    fs::write(repo.root.join(path), "third!\n").unwrap();
    assert_ne!(target(&repo.root).unwrap(), partial.target);
}

#[test]
fn staged_rename_deletion_binary_and_lazy_history() {
    let repo = Repo::new();
    for name in ["old", "deleted"] {
        fs::write(repo.root.join(name), name).unwrap();
    }
    repo.git(&["add", "."]);
    repo.git(&["commit", "-m", "first", "-m", "body"]);
    let first = repo.git(&["rev-parse", "HEAD"]);
    repo.git(&["mv", "--", "old", "-new"]);
    repo.git(&["rm", "deleted"]);
    fs::write(repo.root.join("bin"), [1, 0, 3]).unwrap();
    let changes = snapshot(&repo.root).unwrap().changes;
    let get = |name: &str| changes.iter().find(|e| e.path == name).unwrap();
    assert_eq!(get("-new").original.as_deref(), Some("old"));
    assert_eq!(get("-new").status, FileStatus::Renamed);
    assert_eq!(get("deleted").staged.as_ref().unwrap().deletions(), 1);
    assert!(
        get("bin")
            .unstaged
            .as_ref()
            .unwrap()
            .unified
            .contains("Binary")
    );
    repo.git(&["add", "."]);
    repo.git(&["commit", "-m", "second"]);
    let history = snapshot(&repo.root).unwrap().commits;
    assert_eq!(history[0].files.len(), 3);
    assert!(
        history[0]
            .files
            .iter()
            .any(|f| f.path == "bin" && f.unified.contains("Binary"))
    );
    assert_eq!(history[1].description, "body");
    assert!(history[1].files.is_empty());
    assert_eq!(patch(&repo.root, first.trim()).unwrap().len(), 2);
    assert!(patch(&repo.root, "--all").is_err());
}

#[test]
fn remote_tracking_tags_stashes_and_detached_head() {
    let repo = Repo::new();
    repo.git(&["commit", "--allow-empty", "-m", "base"]);
    repo.git(&["remote", "add", "other", "."]);
    repo.git(&["update-ref", "refs/remotes/other/team/main", "HEAD"]);
    repo.git(&["branch", "--set-upstream-to=other/team/main"]);
    repo.git(&["commit", "--allow-empty", "-m", "tip"]);
    repo.git(&["tag", "-am", "first release", "v1"]);
    repo.git(&["tag", "v2"]);
    fs::write(repo.root.join("untracked"), "saved!").unwrap();
    repo.git(&["stash", "push", "-u", "-m", "keep me"]);
    let state = snapshot(&repo.root).unwrap();
    assert_eq!(state.name, repo.git(&["config", "user.name"]).trim());
    assert_eq!(state.email, repo.git(&["config", "user.email"]).trim());
    assert_eq!(state.target.remote.as_deref(), Some("other"));
    assert_eq!(state.target.upstream.as_deref(), Some("team/main"));
    assert!(
        state
            .branches
            .iter()
            .any(|b| b.name == "Remote · other/team/main")
    );
    assert_eq!(state.branches[state.current].ahead, 1);
    assert!(state.commits[0].unpushed && !state.commits[1].unpushed);
    assert_eq!(state.commits[0].tags, ["v1", "v2"]);
    assert_eq!(state.tags[0].message, "first release");
    assert!(state.tags[1].message.is_empty());
    assert_eq!(state.stashes[0].message, "keep me");
    assert_eq!(state.stashes[0].files[0].path, "untracked");
    assert_eq!(target(&repo.root).unwrap(), state.target);
    repo.git(&["stash", "drop"]);
    assert_ne!(target(&repo.root).unwrap(), state.target);
    repo.git(&["switch", "--detach", "HEAD"]);
    let state = snapshot(&repo.root).unwrap();
    assert!(state.target.detached);
    assert_eq!(state.branches[state.current].name, state.target.branch);
}

#[test]
fn untracked_and_staged_content_both_affect_freshness() {
    let repo = Repo::new();
    let file = repo.root.join("new");
    fs::write(&file, "first").unwrap();
    let before = target(&repo.root).unwrap();
    fs::write(&file, "later").unwrap();
    let after = target(&repo.root).unwrap();
    assert_ne!(before, after);
    repo.git(&["add", "."]);
    let staged = target(&repo.root).unwrap();
    assert_ne!(after, staged);
    fs::write(&file, "first").unwrap();
    repo.git(&["add", "."]);
    assert_ne!(staged, target(&repo.root).unwrap());
}

#[test]
fn merge_is_visible_until_completed_even_when_all_conflicts_are_staged() {
    let repo = Repo::new();
    let file = repo.root.join("shared");
    fs::write(&file, "base\n").unwrap();
    repo.git(&["add", "."]);
    repo.git(&["commit", "-m", "base"]);
    repo.git(&["switch", "-c", "left"]);
    fs::write(&file, "left\n").unwrap();
    repo.git(&["commit", "-am", "left"]);
    repo.git(&["switch", "-c", "right", "HEAD~"]);
    fs::write(&file, "right\n").unwrap();
    repo.git(&["commit", "-am", "right"]);
    assert!(
        !run(&repo.root, &["merge", "left"], None)
            .unwrap()
            .status
            .success()
    );
    let state = snapshot(&repo.root).unwrap();
    assert!(state.changes[0].conflict);
    let merge = state.merge.unwrap();
    assert!(merge.from.starts_with("Merge · "));
    assert_eq!(merge.files[0].hunks.len(), 1);
    fs::write(&file, "resolved\n").unwrap();
    repo.git(&["add", "."]);
    let state = snapshot(&repo.root).unwrap();
    assert!(state.merge.unwrap().files.is_empty());
    repo.git(&["commit", "-m", "done"]);
    let state = snapshot(&repo.root).unwrap();
    assert!(state.merge.is_none());
    assert!(state.commits[0].files[0].unified.contains("+resolved"));
}

#[cfg(unix)]
#[test]
fn non_utf8_filenames_are_never_substituted() {
    use std::os::unix::ffi::OsStrExt;
    let repo = Repo::new();
    fs::write(
        repo.root.join(std::ffi::OsStr::from_bytes(b"bad\xff")),
        "data",
    )
    .unwrap();
    assert!(snapshot(&repo.root).is_err());
}

#[test]
fn recreated_file_after_a_staged_delete_has_both_patches() {
    let repo = Repo::new();
    let file = repo.root.join("file");
    fs::write(&file, "source\n").unwrap();
    repo.git(&["add", "."]);
    repo.git(&["commit", "-m", "initial"]);
    repo.git(&["rm", "file"]);
    fs::write(&file, "replacement\n").unwrap();
    let state = snapshot(&repo.root).unwrap();
    assert_eq!(state.changes.len(), 1);
    assert!(
        state.changes[0]
            .staged
            .as_ref()
            .unwrap()
            .unified
            .contains("-source")
    );
    assert!(
        state.changes[0]
            .unstaged
            .as_ref()
            .unwrap()
            .unified
            .contains("+replacement")
    );
}

#[test]
fn large_files_do_not_hide_paths_or_late_edits() {
    let repo = Repo::new();
    let file = repo.root.join("too-big");
    let mut data = vec![b'a'; 17 * 1024 * 1024];
    fs::write(&file, &data).unwrap();
    let before = snapshot(&repo.root).unwrap();
    assert!(
        before.changes[0]
            .unstaged
            .as_ref()
            .unwrap()
            .unified
            .contains("preview limit")
    );
    *data.last_mut().unwrap() = b'b';
    fs::write(&file, &data).unwrap();
    assert_ne!(before.target, target(&repo.root).unwrap());
    repo.git(&["add", "."]);
    let staged = snapshot(&repo.root).unwrap();
    assert_eq!(staged.changes[0].path, "too-big");
    assert!(
        staged.changes[0]
            .staged
            .as_ref()
            .unwrap()
            .unified
            .contains("preview limit")
    );
}

#[test]
fn a_file_is_hashed_whole_whatever_part_of_it_is_previewed() {
    let repo = Repo::new();
    let file = repo.root.join("file");
    let sizes = [8 * 1024, 64 * 1024, patches::FILE_BYTES]
        .into_iter()
        .flat_map(|size| [size - 1, size, size + 1]);
    for size in [0, 1, 2 * patches::FILE_BYTES + 1].into_iter().chain(sizes) {
        // The pattern doesn't line up with any read size, so a lost or repeated piece shows.
        let content: Vec<u8> = (0..size).map(|i| (i % 251) as u8).collect();
        fs::write(&file, &content).unwrap();
        let mut expected = blake3::Hasher::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&file).unwrap().permissions().mode();
            expected.update(&mode.to_le_bytes());
        }
        expected.update(blake3::hash(&content).as_bytes());
        for budget in [0, 1, 100, 64 * 1024 - 1, 64 * 1024, patches::TOTAL_BYTES] {
            let mut stamps = Stamps::new();
            let preview = changes::digest_file(&repo.root, "file", &mut stamps, budget).unwrap();
            let want = expected.finalize().to_hex().to_string();
            let (full, local) = stamps.finish();
            assert_eq!(full, want, "{size} {budget}");
            assert_eq!(local, want, "{size} {budget}");
            // One byte over the limit tells a cut preview from a whole one.
            let end = size.min(patches::FILE_BYTES.min(budget) + 1);
            let shown = (budget != 0).then_some(&content[..end]);
            assert!(preview.as_deref() == shown, "{size} {budget}");
        }
    }
}

#[test]
fn branch_divergence_and_destination_changes_are_visible_from_a_subfolder() {
    let repo = Repo::new();
    repo.git(&["commit", "--allow-empty", "-m", "base"]);
    repo.git(&["switch", "-c", "elsewhere"]);
    repo.git(&["commit", "--allow-empty", "-m", "other tip"]);
    repo.git(&["remote", "add", "origin", "."]);
    repo.git(&["update-ref", "refs/remotes/origin/main", "HEAD"]);
    repo.git(&["switch", "main"]);
    repo.git(&["branch", "--set-upstream-to=origin/main"]);
    repo.git(&["commit", "--allow-empty", "-m", "local"]);
    let sub = repo.root.join("dir");
    fs::create_dir(&sub).unwrap();
    fs::write(sub.join("file"), "new\n").unwrap();
    let state = snapshot(&sub).unwrap();
    assert_eq!(state.target.root, repo.root.canonicalize().unwrap());
    assert_eq!(state.changes[0].path, "dir/file");
    let branch = &state.branches[state.current];
    assert_eq!((branch.ahead, branch.behind), (1, 1));
    assert_eq!(state.commits.len(), 2);
    repo.git(&["remote", "set-url", "origin", "../new"]);
    assert_ne!(target(&repo.root).unwrap(), state.target);
}

#[cfg(unix)]
#[test]
fn symlink_preview_uses_link_content_on_both_sides() {
    let repo = Repo::new();
    let link = repo.root.join("link");
    std::os::unix::fs::symlink("nonexistent", &link).unwrap();
    let unstaged = snapshot(&repo.root).unwrap();
    assert!(
        unstaged.changes[0]
            .unstaged
            .as_ref()
            .unwrap()
            .unified
            .contains("+nonexistent")
    );
    repo.git(&["add", "."]);
    fs::remove_file(&link).unwrap();
    fs::write(&link, "regular\n").unwrap();
    let state = snapshot(&repo.root).unwrap();
    let entry = &state.changes[0];
    assert!(
        entry
            .staged
            .as_ref()
            .unwrap()
            .unified
            .contains("+nonexistent")
    );
    let text = &entry.unstaged.as_ref().unwrap().unified;
    assert!(text.contains("-nonexistent") && text.contains("+regular"));
}

#[test]
fn missing_and_overridden_identity_and_remote_selection() {
    let repo = Repo::new();
    repo.git(&["config", "--unset", "user.name"]);
    repo.git(&["config", "--unset", "user.email"]);
    let empty = snapshot(&repo.root).unwrap();
    assert!(empty.name.is_empty() && empty.email.is_empty());
    assert!(empty.target.remote.is_none());
    repo.git(&["config", "user.name", "User"]);
    repo.git(&["config", "user.email", "user@example.test"]);
    repo.git(&["config", "author.name", "Writer"]);
    repo.git(&["config", "author.email", "author@example.test"]);
    repo.git(&["remote", "add", "first", "."]);
    let author = snapshot(&repo.root).unwrap();
    assert_eq!(author.name, "Writer");
    assert_eq!(author.email, "author@example.test");
    assert_eq!(author.target.remote.as_deref(), Some("first"));
    repo.git(&["remote", "add", "second", "."]);
    assert!(target(&repo.root).unwrap().remote.is_none());
    repo.git(&["remote", "add", "origin", "."]);
    assert_eq!(
        target(&repo.root).unwrap().remote.as_deref(),
        Some("origin")
    );
}

#[test]
fn missing_tracking_ref_keeps_the_configured_destination() {
    let repo = Repo::new();
    repo.git(&["commit", "--allow-empty", "-m", "base"]);
    repo.git(&["remote", "add", "up", "."]);
    repo.git(&["config", "branch.main.remote", "up"]);
    repo.git(&["config", "branch.main.merge", "refs/heads/destination"]);
    let state = snapshot(&repo.root).unwrap();
    assert_eq!(state.target.remote.as_deref(), Some("up"));
    assert_eq!(state.target.upstream.as_deref(), Some("destination"));
    assert!(!state.branches[state.current].published);
}

#[test]
fn linked_worktree_uses_its_own_index_and_branch() {
    let repo = Repo::new();
    repo.git(&["commit", "--allow-empty", "-m", "base"]);
    repo.git(&["worktree", "add", "-b", "linked", "other"]);
    let other = repo.root.join("other");
    fs::write(other.join("local"), "content\n").unwrap();
    repo.git(&["-C", "other", "add", "."]);
    let state = snapshot(&other).unwrap();
    assert_eq!(state.target.branch, "linked");
    assert!(state.changes[0].staged.is_some());
    assert_eq!(state.target, target(&other).unwrap());
    repo.git(&["-C", "other", "update-index", "--skip-worktree", "local"]);
    assert_ne!(state.target, target(&other).unwrap());
    assert_eq!(repo.git(&["ls-files"]), "");
}

#[test]
fn changed_refs_and_earlier_stashes_invalidate_stale_reads() {
    let repo = Repo::new();
    repo.git(&["commit", "--allow-empty", "-m", "base"]);
    let base = target(&repo.root).unwrap();
    repo.git(&["branch", "side"]);
    let branched = target(&repo.root).unwrap();
    assert_ne!(base, branched);
    repo.git(&["tag", "start"]);
    assert_ne!(branched, target(&repo.root).unwrap());
    for msg in ["one", "two", "three", "four"] {
        fs::write(repo.root.join("f"), msg).unwrap();
        repo.git(&["stash", "push", "-u", "-m", msg]);
    }
    let state = snapshot(&repo.root).unwrap();
    assert_eq!(state.stashes.len(), 4);
    assert!(state.stashes[..3].iter().all(|s| s.files.len() == 1));
    assert!(state.stashes[3].files.is_empty());
    repo.git(&["stash", "drop", "stash@{2}"]);
    assert_ne!(state.target, target(&repo.root).unwrap());
}

#[cfg(unix)]
#[test]
fn executable_mode_changes_and_unstaged_deletions_have_notices_or_hunks() {
    use std::os::unix::fs::PermissionsExt;
    let repo = Repo::new();
    repo.git(&["config", "core.filemode", "true"]);
    let file = repo.root.join("script");
    fs::write(&file, "script\n").unwrap();
    repo.git(&["add", "."]);
    repo.git(&["commit", "-m", "add script"]);
    fs::set_permissions(&file, fs::Permissions::from_mode(0o755)).unwrap();
    let state = snapshot(&repo.root).unwrap();
    let mode = &state.changes[0].unstaged.as_ref().unwrap().unified;
    assert!(mode.contains("100644") && mode.contains("100755"));
    fs::remove_file(file).unwrap();
    let deleted = snapshot(&repo.root).unwrap();
    assert_eq!(deleted.changes[0].status, FileStatus::Deleted);
    assert_eq!(deleted.changes[0].unstaged.as_ref().unwrap().deletions(), 1);
}

#[test]
fn modify_delete_conflict_keeps_checking_the_remaining_file() {
    let repo = Repo::new();
    let file = repo.root.join("leftover");
    fs::write(&file, "base\n").unwrap();
    repo.git(&["add", "."]);
    repo.git(&["commit", "-m", "base"]);
    repo.git(&["switch", "-c", "delete"]);
    repo.git(&["rm", "leftover"]);
    repo.git(&["commit", "-m", "delete"]);
    repo.git(&["switch", "main"]);
    fs::write(&file, "ours\n").unwrap();
    repo.git(&["commit", "-am", "modify"]);
    assert!(
        !run(&repo.root, &["merge", "delete"], None)
            .unwrap()
            .status
            .success()
    );
    let state = snapshot(&repo.root).unwrap();
    assert!(state.merge.unwrap().files[0].hunks.is_empty());
    fs::write(&file, "edit\n").unwrap();
    assert_ne!(state.target, target(&repo.root).unwrap());
}

#[test]
fn non_utf8_file_content_does_not_corrupt_neighboring_patches() {
    let repo = Repo::new();
    fs::write(repo.root.join("encoded"), b"text\xff\n").unwrap();
    fs::write(repo.root.join("next"), "++x\u{fffd}\ndiff --git fake\n").unwrap();
    repo.git(&["add", "."]);
    let state = snapshot(&repo.root).unwrap();
    let encoded = state.changes[0].staged.as_ref().unwrap();
    let next = state.changes[1].staged.as_ref().unwrap();
    assert!(encoded.unified.contains("non-UTF-8"));
    assert_eq!(next.path, "next");
    assert_eq!(next.additions(), 2);
    assert!(next.unified.contains("+++x\u{fffd}"));
    assert!(next.unified.contains("+diff --git fake"));
}

#[test]
fn stash_preview_includes_index_only_paths_once_and_keeps_worktree_changes() {
    let repo = Repo::new();
    for path in ["index-only", "both"] {
        fs::write(repo.root.join(path), "base\n").unwrap();
    }
    repo.git(&["add", "."]);
    repo.git(&["commit", "-m", "base"]);
    for path in ["index-only", "both"] {
        fs::write(repo.root.join(path), "staged\n").unwrap();
    }
    repo.git(&["add", "."]);
    fs::write(repo.root.join("index-only"), "base\n").unwrap();
    fs::write(repo.root.join("both"), "worktree\n").unwrap();
    fs::write(repo.root.join("new"), "untracked\n").unwrap();
    repo.git(&["stash", "push", "-u"]);
    let state = snapshot(&repo.root).unwrap();
    let files = &state.stashes[0].files;
    assert_eq!(files.len(), 3);
    for (path, line) in [
        ("index-only", "+staged"),
        ("both", "+worktree"),
        ("new", "+untracked"),
    ] {
        let file = files.iter().find(|f| f.path == path).unwrap();
        assert!(file.unified.contains(line), "{file:?}");
    }
}

#[test]
fn line_ending_config_change_requires_another_review_before_staging() {
    use crate::{Action, worktree};
    let repo = Repo::new();
    fs::write(repo.root.join("a"), "one\r\n").unwrap();
    let stage = Action::Stage(vec!["a".into()]);
    let reviewed = snapshot(&repo.root).unwrap().target;
    let raw = repo.git(&["hash-object", "--path=a", "a"]);
    repo.git(&["config", "core.autocrlf", "input"]);
    let normalized = repo.git(&["hash-object", "--path=a", "a"]);
    assert_ne!(raw, normalized);
    assert!(worktree::apply(&reviewed, &stage).is_err());
    assert_eq!(repo.git(&["ls-files"]), "");
    worktree::apply(&snapshot(&repo.root).unwrap().target, &stage).unwrap();
    assert_eq!(repo.git(&["rev-parse", ":a"]), normalized);
}

#[test]
fn numstat_preserves_control_bytes_in_paths_and_rename_destinations() {
    let repo = Repo::new();
    let original = "\x01old\tname";
    let renamed = "\x01new\x01name";
    fs::write(repo.root.join(original), "content\n").unwrap();
    repo.git(&["add", "."]);
    repo.git(&["commit", "-m", "base"]);
    repo.git(&["mv", original, renamed]);
    repo.git(&["commit", "-m", "rename"]);
    let ids = [
        repo.git(&["rev-parse", "HEAD"]),
        repo.git(&["rev-parse", "HEAD^"]),
    ];
    let result = stats(&repo.root, &ids).unwrap();
    assert_eq!(result.len(), 2);
    assert_eq!(result[&ids[0]][0].path, renamed);
    assert_eq!(result[&ids[1]][0].path, original);
    assert_eq!(result[&ids[1]][0].additions, 1);
}

#[test]
fn conversion_settings_participate_in_the_review_stamp() {
    let repo = Repo::new();
    let mut previous = target(&repo.root).unwrap();
    for (key, value) in [
        ("core.autocrlf", "input"),
        ("core.eol", "lf"),
        ("core.safecrlf", "warn"),
        ("core.attributesFile", "attributes"),
        ("core.checkRoundtripEncoding", "SHIFT-JIS"),
        ("filter.test.clean", "cat"),
        ("filter.test.process", "cat"),
        ("filter.test.required", "true"),
    ] {
        repo.git(&["config", key, value]);
        let current = target(&repo.root).unwrap();
        assert_ne!(previous, current, "{key}");
        previous = current;
    }
}

#[test]
fn preview_budgets_count_json_escapes() {
    for text in ["plain", "\"\\\n\r\t\x08\x0c", "\x00\x01\x1f\x7f", "\u{fc}\u{65e5}\u{1f600}\u{85}"] {
        let encoded = serde_json::to_string(text).unwrap();
        assert_eq!(patches::json_len(text) + 2, encoded.len(), "{text:?}");
    }
    let all: String = (0..=0x7f_u8).map(char::from).collect();
    assert_eq!(patches::json_len(&all) + 2, serde_json::to_string(&all).unwrap().len());
}

/// Control bytes take six bytes each in JSON. Every budgeted category filled with them must
/// still fit one Slice server frame, or a remote repository shows nothing.
#[test]
fn control_byte_changes_in_every_category_fit_one_frame() {
    use crate::protocol::{MAX_FRAME, Response};
    // About 42 KB raw and 250 KB in JSON, so even a modified file's patch fits the per-file
    // preview limit, and twelve of them overrun each category's budget.
    let body = |n: u8| -> Vec<u8> {
        (0..42).flat_map(|_| [vec![n; 999], b"\n".to_vec()].concat()).collect()
    };
    let repo = Repo::new();
    let write = |name: String, n: u8| fs::write(repo.root.join(name), body(n)).unwrap();
    for j in 0..12 {
        write(format!("c{j}"), 1);
    }
    repo.git(&["add", "."]);
    repo.git(&["commit", "-m", "tip"]);
    for i in 0..3 {
        for j in 0..12 {
            write(format!("s{i}-{j}"), 2);
        }
        repo.git(&["stash", "push", "-u"]);
    }
    for j in 0..12 {
        write(format!("c{j}"), 3);
    }
    repo.git(&["add", "."]);
    for j in 0..12 {
        write(format!("c{j}"), 4);
        write(format!("u{j}"), 5);
    }
    let state = snapshot(&repo.root).unwrap();
    let shown = |files: Vec<&crate::FileDiff>| {
        let text: Vec<_> = files.iter().filter(|f| f.unified.starts_with("@@")).collect();
        assert!(!text.is_empty(), "every category previews something");
        files.iter().map(|f| patches::json_len(&f.unified)).sum::<usize>()
    };
    let changes = |prefix: char, staged: bool| {
        (state.changes.iter())
            .filter(|e| e.path.starts_with(prefix))
            .filter_map(|e| if staged { e.staged.as_ref() } else { e.unstaged.as_ref() })
            .collect::<Vec<_>>()
    };
    for files in [
        changes('u', false),
        changes('c', true),
        changes('c', false),
        state.commits[0].files.iter().collect(),
        state.stashes.iter().flat_map(|s| &s.files).collect(),
    ] {
        assert!(shown(files) <= patches::TOTAL_BYTES);
    }
    let frame = serde_json::to_vec(&Response::Snapshot(Ok(state))).unwrap();
    assert!(frame.len() < MAX_FRAME - 4 * 1024 * 1024, "{}", frame.len());
}

#[test]
fn conflict_previews_share_a_budget() {
    let repo = Repo::new();
    let names = ["a", "b", "c", "d"];
    let side = |n: u8| -> Vec<u8> {
        (0..100).flat_map(|_| [vec![n; 999], b"\n".to_vec()].concat()).collect()
    };
    for name in names {
        fs::write(repo.root.join(name), "base\n").unwrap();
    }
    repo.git(&["add", "."]);
    repo.git(&["commit", "-m", "base"]);
    repo.git(&["switch", "-c", "topic"]);
    for name in names {
        fs::write(repo.root.join(name), side(1)).unwrap();
    }
    repo.git(&["commit", "-am", "theirs"]);
    repo.git(&["switch", "main"]);
    for name in names {
        fs::write(repo.root.join(name), side(2)).unwrap();
    }
    repo.git(&["commit", "-am", "ours"]);
    assert!(!run(&repo.root, &["merge", "topic"], None).unwrap().status.success());
    let files = snapshot(&repo.root).unwrap().merge.unwrap().files;
    assert_eq!(files.len(), 4);
    assert!(!files[0].hunks.is_empty());
    assert!(files.iter().any(|f| f.hunks.is_empty()));
    let size: usize = (files.iter().flat_map(|f| &f.hunks))
        .map(|h| patches::json_len(&h.ours) + patches::json_len(&h.theirs))
        .sum();
    assert!(size <= patches::TOTAL_BYTES);
}

#[test]
fn renamed_path_with_a_line_break_stays_one_line_of_preview() {
    let repo = Repo::new();
    let old = "hunk\n@@ -3000000000,1 +1 @@\nx\r\x01";
    fs::write(repo.root.join(old), "same\n").unwrap();
    repo.git(&["add", "."]);
    repo.git(&["commit", "-m", "base"]);
    repo.git(&["mv", "--", old, "new"]);
    let expected = "Renamed from hunk\\n@@ -3000000000,1 +1 @@\\nx\\r\\u{1}";
    let state = snapshot(&repo.root).unwrap();
    assert_eq!(state.changes[0].staged.as_ref().unwrap().unified, expected);
    repo.git(&["commit", "-m", "rename"]);
    let files = patch(&repo.root, &repo.git(&["rev-parse", "HEAD"])).unwrap();
    assert_eq!(files[0].unified, expected);
    assert!(!files[0].unified.contains('\n'));
}

#[test]
fn branch_patch_base_is_never_an_option() {
    let repo = Repo::new();
    repo.git(&["commit", "--allow-empty", "-m", "base"]);
    let target = target(&repo.root).unwrap();
    for base in ["--output=written", "-", "--stat"] {
        assert!(branch_patch(&target, base).is_err(), "{base}");
    }
    assert!(!repo.root.join("written").exists());
    assert!(branch_patch(&target, "main").unwrap().is_empty());
}

#[test]
fn commits_base_is_never_an_option() {
    let repo = Repo::new();
    repo.git(&["commit", "--allow-empty", "-m", "base"]);
    for base in ["--output=written", "-", "--stat", ""] {
        assert!(crate::read::commits(&repo.root, base).is_err(), "{base:?}");
    }
    assert!(!repo.root.join("written").exists());
}

#[test]
fn an_untracked_file_reads_as_it_does_once_staged() {
    let long = |n: usize| vec![b'x'; n];
    let cases: [(&str, Vec<u8>); 12] = [
        ("one line", b"one\n".into()),
        ("two lines", b"one\ntwo\n".into()),
        ("no newline at the end", b"one".into()),
        ("empty", Vec::new()),
        ("CRLF", b"one\r\ntwo\r\n".into()),
        ("binary", b"a\0b\n".into()),
        ("5000 lines", b"x\n".repeat(5000)),
        ("line under the limit", long(16 * 1024 - 1)),
        ("line at the limit", long(16 * 1024)),
        ("cut inside a character", ["abc", &"\u{65e5}\n".repeat(200_000)].concat().into()),
        ("NUL, and cut inside a character", ["a\0b", &"\u{65e5}\n".repeat(200_000)].concat().into()),
        ("ends inside a character, one past the limit", [b"x\n".repeat(patches::FILE_BYTES / 2), vec![0xe6]].concat()),
    ];
    for (what, bytes) in cases {
        let repo = Repo::new();
        fs::write(repo.root.join("new"), bytes).unwrap();
        let untracked = snapshot(&repo.root).unwrap().changes.remove(0).unstaged.unwrap();
        repo.git(&["add", "new"]);
        let staged = snapshot(&repo.root).unwrap().changes.remove(0).staged.unwrap();
        assert!(untracked.unified == staged.unified, "{what}: {:.60} / {:.60}", untracked.unified, staged.unified);
    }
}

#[cfg(unix)]
#[test]
fn an_unreadable_untracked_file_leaves_the_repository_readable() {
    use std::os::unix::fs::PermissionsExt;
    let r = Repo::new();
    r.git(&["commit", "--allow-empty", "-m", "base"]);
    std::fs::write(r.root.join("other"), "fine\n").unwrap();
    let secret = r.root.join("secret");
    std::fs::write(&secret, "x\n").unwrap();
    std::fs::set_permissions(&secret, std::fs::Permissions::from_mode(0o000)).unwrap();
    assert!(std::fs::File::open(&secret).is_err(), "setup: not run as root");
    assert_eq!(
        r.git(&["status", "--porcelain=v2", "--untracked-files=all"]),
        "? other\n? secret"
    );
    assert_eq!(target(&r.root).map(|_| ()), Ok(()));
    let paths = snapshot(&r.root).map(|s| s.changes.into_iter().map(|e| e.path).collect::<Vec<_>>());
    assert_eq!(paths, Ok(vec!["other".into(), "secret".into()]));
}

#[cfg(unix)]
#[test]
fn an_unreadable_tracked_file_leaves_the_repository_readable() {
    use std::os::unix::fs::PermissionsExt;
    let r = Repo::new();
    std::fs::write(r.root.join("other"), "base\n").unwrap();
    let secret = r.root.join("secret");
    std::fs::write(&secret, "base\n").unwrap();
    r.git(&["add", "other", "secret"]);
    r.git(&["commit", "-m", "base"]);
    std::fs::write(r.root.join("other"), "changed\n").unwrap();
    std::fs::write(&secret, "changed\n").unwrap();
    std::fs::set_permissions(&secret, std::fs::Permissions::from_mode(0o000)).unwrap();
    assert!(std::fs::File::open(&secret).is_err(), "setup: not run as root");

    assert_eq!(target(&r.root).map(|_| ()), Ok(()));
    let snap = snapshot(&r.root).unwrap();
    let paths: Vec<_> = snap.changes.iter().map(|e| e.path.as_str()).collect();
    assert_eq!(paths, vec!["other", "secret"]);
    let other_diff = snap.changes[0].unstaged.as_ref().unwrap();
    assert!(other_diff.unified.contains("+changed"), "{}", other_diff.unified);
    let secret_diff = snap.changes[1].unstaged.as_ref().unwrap();
    assert_eq!(secret_diff.unified, "Preview unavailable for this file.");
}
