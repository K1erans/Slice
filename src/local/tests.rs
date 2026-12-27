use super::*;
use fixture::Repo;
use std::fs;

#[test]
fn staged_version_is_committed_and_an_external_edit_invalidates_the_preview() {
    let r = Repo::new();
    let file = r.root.join(":(glob)*.txt");
    fs::write(&file, "reviewed\n").unwrap();
    fs::write(r.root.join("other.txt"), "keep").unwrap();
    let before = read::target(&r.root).unwrap();
    worktree::apply(&before, &Action::Stage(vec![":(glob)*.txt".into()])).unwrap();
    assert_eq!(r.git(&["diff", "--cached", "--name-only"]), ":(glob)*.txt");
    let stale = read::target(&r.root).unwrap();
    fs::write(&file, "later\n").unwrap();
    let commit = Action::Commit("First commit".into());
    assert!(worktree::apply(&stale, &commit).is_err());
    let current = read::target(&r.root).unwrap();
    worktree::apply(&current, &commit).unwrap();
    assert_eq!(r.git(&["show", "HEAD::(glob)*.txt"]), "reviewed");
    assert_eq!(fs::read_to_string(&file).unwrap(), "later\n");
    assert_eq!(r.git(&["ls-files"]), ":(glob)*.txt");
}

use rune::{App, Env, Runtime};

pub(crate) fn settle(rt: &mut Runtime<State>) {
    let start = std::time::Instant::now();
    for _ in 0..6 {
        rt.frame(0.05);
    }
    while rt.state.local.busy() {
        assert!(start.elapsed().as_secs() < 60, "Git timed out");
        std::thread::sleep(std::time::Duration::from_millis(6));
        rt.frame(0.05);
    }
    for _ in 0..3 {
        rt.frame(0.05);
    }
}
/// Opens `r` in place of the open repository.
pub(crate) fn switch_to(rt: &mut Runtime<State>, r: &Repo) {
    let root = r.root.clone();
    rt.update(|s, tx| open(s, Open::Existing(root), tx));
    settle(rt);
    assert_eq!(rt.state.local.location(), Some(&Location::Local(r.root.canonicalize().unwrap())));
}
pub(crate) fn click(rt: &mut Runtime<State>, key: &str) {
    assert!(rt.find(key).is_some(), "missing {key}");
    rt.click(key);
    settle(rt);
    assert_eq!(rt.state.local.error, None, "{key}");
}
pub(crate) fn open_local(r: &Repo) -> Runtime<State> {
    open_local_after(r, |_| {})
}

/// [`open_local`], with `before` run on the demo's state first.
pub(crate) fn open_local_after(r: &Repo, before: impl FnOnce(&mut State)) -> Runtime<State> {
    let mut rt = App::new(crate::spec()).headless_runtime((1360., 820.), Env::new(true, 1.0));
    settle(&mut rt);
    before(&mut rt.state);
    rt.state.changes_ui.summary = rune::TextEdit::new("Demo draft");
    click(&mut rt, "sidebar/repo");
    click(&mut rt, "add-repo/from-picker");
    click(&mut rt, "segments/#0/segment1");
    rt.state.add_repo_ui.local_path = rune::TextEdit::new(r.root.to_str().unwrap());
    settle(&mut rt);
    click(&mut rt, "add-repo/submit");
    assert!(rt.state.is_local());
    assert_eq!(
        rt.state.local.target.as_ref().unwrap().root,
        r.root.canonicalize().unwrap()
    );
    assert!(rt.state.changes_ui.summary.text.is_empty());
    assert!(rt.state.pull_requests.is_empty());
    rt
}

#[test]
fn changes_clicks_share_the_index_preserve_partial_edits_and_restore_demo_drafts() {
    let repo = Repo::new();
    fs::write(repo.root.join("changes.txt"), "first\n").unwrap();
    let mut rt = open_local(&repo);
    assert_eq!(repo.git(&["ls-files"]), "");
    click(&mut rt, "changes/file/0/include");
    assert_eq!(repo.git(&["show", ":changes.txt"]), "first");
    fs::write(repo.root.join("changes.txt"), "second\n").unwrap();
    click(&mut rt, "toolbar/refresh");
    click(&mut rt, "changes/side/segment1");
    click(&mut rt, "changes/partial");
    click(&mut rt, "local/confirm/cancel");
    rt.state.changes_ui.summary = rune::TextEdit::new("Commit the staged version");
    rt.state.changes_ui.description = rune::TextEdit::new("Keep the second edit for later.");
    assert!(!rt.state.local.separate);
    for separate in [true, false, true] {
        click(&mut rt, "sidebar/settings");
        click(&mut rt, "settings/tab/git");
        click(
            &mut rt,
            &format!("settings/git/staging/segment{}", usize::from(separate)),
        );
        click(&mut rt, "settings/done");
        assert_eq!(rt.state.local.separate, separate);
        assert_eq!(rt.find("changes/file/0/worktree").is_some(), separate);
        assert!(rt.find("changes/file/0").is_some());
        assert_eq!(
            rt.state.changes_ui.summary.text,
            "Commit the staged version"
        );
        assert_eq!(
            rt.state.changes_ui.description.text,
            "Keep the second edit for later."
        );
        assert_eq!(repo.git(&["show", ":changes.txt"]), "first");
        assert_eq!(
            fs::read_to_string(repo.root.join("changes.txt")).unwrap(),
            "second\n"
        );
    }
    click(&mut rt, "changes/commit");
    assert_eq!(repo.git(&["show", "HEAD:changes.txt"]), "first");
    assert_eq!(
        fs::read_to_string(repo.root.join("changes.txt")).unwrap(),
        "second\n"
    );
    assert_eq!(
        repo.git(&["log", "-1", "--format=%s"]),
        "Commit the staged version"
    );
    assert_eq!(rt.state.included_count(), 0);
    click(&mut rt, "changes/file/0/worktree/include");
    assert_eq!(repo.git(&["show", ":changes.txt"]), "second");
    click(&mut rt, "changes/file/0/include");
    assert_eq!(repo.git(&["show", ":changes.txt"]), "first");
    rt.state.changes_ui.summary = rune::TextEdit::new("Local draft");
    let index = rt.state.active_repo;
    switch_to(&mut rt, &Repo::new());
    assert_eq!(rt.state.changes_ui.summary.text, "");
    select(&mut rt.state, index, &mut Tx::default());
    settle(&mut rt);
    assert_eq!(rt.state.changes_ui.summary.text, "Local draft");
}

/// The merge Apps' state belongs to this Slice, not a repository: opening another keeps it,
/// with a setup, upgrade or removal in progress and its kept code.
#[test]
fn switching_repositories_keeps_the_merge_apps_state() {
    let repo = Repo::new();
    let mut rt = open_local_after(&repo, |s| {
        s.merge_apps.send_error = Some("kept".into());
    });
    assert_eq!(rt.state.merge_apps.send_error.as_deref(), Some("kept"));
    rt.state.merge_apps.remove_error = Some((
        slice_core::merge_app::AppName::parse("slice-merge-o").unwrap(),
        "also kept".into(),
    ));
    let index = rt.state.active_repo;
    switch_to(&mut rt, &Repo::new());
    assert_eq!(rt.state.merge_apps.send_error.as_deref(), Some("kept"));
    assert!(rt.state.merge_apps.remove_error.is_some());
    select(&mut rt.state, index, &mut Tx::default());
    settle(&mut rt);
    assert!(rt.state.is_local());
    assert_eq!(rt.state.merge_apps.send_error.as_deref(), Some("kept"));
    assert!(rt.state.merge_apps.remove_error.is_some());
}

fn action(r: &Repo, action: Action) -> Result<()> {
    worktree::apply(&read::target(&r.root)?, &action)
}

#[test]
fn publish_push_fetch_pull_and_reject_divergence_against_local_bare_remote() {
    let r = Repo::new();
    let container = Repo::new();
    let remote = container.root.join("remote.git");
    container.git(&["init", "--bare", "-b", "main", "remote.git"]);
    r.git(&["remote", "add", "upstream", remote.to_str().unwrap()]);
    r.git(&["commit", "--allow-empty", "-m", "first"]);
    action(&r, Action::Publish).unwrap();
    assert_eq!(
        r.git(&["rev-parse", "@{upstream}"]),
        r.git(&["rev-parse", "HEAD"])
    );
    let clone = container.root.join("copy");
    let peer = Open::Clone {
        url: remote.display().to_string(),
        dest: clone,
    }
    .prepare()
    .unwrap();
    let peer = Repo { root: peer };
    peer.git(&["config", "user.name", "Peer"]);
    peer.git(&["config", "user.email", "peer@example.test"]);
    r.git(&["commit", "--allow-empty", "-m", "second"]);
    action(&r, Action::Push).unwrap();
    action(&peer, Action::Fetch).unwrap();
    assert_eq!(read::snapshot(&peer.root).unwrap().branches[0].behind, 1);
    action(&peer, Action::Pull).unwrap();
    assert_eq!(
        peer.git(&["rev-parse", "HEAD"]),
        r.git(&["rev-parse", "HEAD"])
    );
    peer.git(&["commit", "--allow-empty", "-m", "mine"]);
    let mine = peer.git(&["rev-parse", "HEAD"]);
    r.git(&["commit", "--allow-empty", "-m", "theirs"]);
    action(&r, Action::Push).unwrap();
    assert!(action(&peer, Action::Pull).is_err());
    assert!(action(&peer, Action::Push).is_err());
    assert_eq!(peer.git(&["rev-parse", "HEAD"]), mine);
    assert_eq!(peer.git(&["status", "--porcelain"]), "");
}

#[test]
fn creation_ignore_discard_and_identity_are_local_and_literal() {
    let parent = Repo::new();
    let make = || Open::Create {
        dest: parent.root.join("new repo"),
        branch: "trunk".into(),
        readme: Some("# Project\n".into()),
        ignore: "Rust".into(),
        license: "MIT".into(),
    };
    let r = Repo {
        root: make().prepare().unwrap(),
    };
    assert!(make().prepare().is_err());
    assert_eq!(r.git(&["symbolic-ref", "--short", "HEAD"]), "trunk");
    action(
        &r,
        Action::Identity("Author".into(), "author@example.test".into()),
    )
    .unwrap();
    assert_eq!(r.git(&["config", "--local", "user.name"]), "Author");
    assert_eq!(parent.git(&["config", "--local", "user.name"]), "Slice Test");
    if read::target(&r.root).unwrap().head.is_empty() {
        action(&r, Action::Commit("Initial".into())).unwrap();
    }
    fs::write(r.root.join("[1].tmp"), "untracked").unwrap();
    fs::write(r.root.join("1.tmp"), "keep me").unwrap();
    action(&r, Action::Ignore("[1].tmp".into())).unwrap();
    assert_eq!(
        r.git(&["ls-files", "--others", "--exclude-standard"]),
        "1.tmp"
    );
    action(&r, Action::Discard("1.tmp".into())).unwrap();
    assert!(r.root.join("[1].tmp").exists());
    assert!(!r.root.join("1.tmp").exists());
    action(&r, Action::Discard(".gitignore".into())).unwrap();
    assert_eq!(r.git(&["diff"]), "");
}

#[test]
fn a_tracked_file_replaced_with_a_directory_cannot_stage_any_descendants() {
    let r = Repo::new();
    let path = r.root.join("old");
    fs::write(&path, "tracked\n").unwrap();
    r.git(&["add", "old"]);
    r.git(&["commit", "-m", "tracked"]);
    fs::remove_file(&path).unwrap();
    fs::create_dir(&path).unwrap();
    fs::write(path.join("private.txt"), "untracked").unwrap();
    assert!(action(&r, Action::Stage(vec!["old".into()])).is_err());
    assert!(action(&r, Action::Stage(vec!["old/private.txt".into()])).is_err());
    assert_eq!(r.git(&["diff", "--cached"]), "");
    assert!(action(&r, Action::Discard("old".into())).is_err());
    assert_eq!(
        fs::read_to_string(path.join("private.txt")).unwrap(),
        "untracked"
    );
}

#[test]
fn refresh_never_adopts_a_parent_checkout_or_switches_the_target() {
    let r = Repo::new();
    let root = r.root.join("inner");
    r.git(&["init", "-b", "topic", "inner"]);
    let mut rt = App::new(crate::spec()).headless_runtime((1360., 820.), Env::new(true, 1.0));
    open(
        &mut rt.state,
        Open::Existing(root.clone()),
        &mut Tx::default(),
    );
    settle(&mut rt);
    let old = rt.state.local.target.clone().unwrap();
    fs::rename(root.join(".git"), root.join("missing.git")).unwrap();
    refresh(&mut rt.state, &mut Tx::default());
    settle(&mut rt);
    assert!(rt.state.local.error.is_some());
    assert_eq!(rt.state.local.target, Some(old));
}

#[test]
fn stale_commit_keeps_the_message_and_external_staging_intact() {
    let r = Repo::new();
    fs::write(r.root.join("file"), "my edit").unwrap();
    r.git(&["add", "file"]);
    let mut rt = open_local(&r);
    rt.state.changes_ui.summary = rune::TextEdit::new("My draft");
    settle(&mut rt);
    fs::write(r.root.join("file"), "different").unwrap();
    r.git(&["add", "file"]);
    rt.click("changes/commit");
    settle(&mut rt);
    assert!(rt.state.local.error.is_some());
    assert_eq!(rt.state.changes_ui.summary.text, "My draft");
    assert_eq!(r.git(&["show", ":file"]), "different");
    assert!(read::target(&r.root).unwrap().head.is_empty());
}

#[test]
fn partial_first_commit_can_be_unstaged_only_after_confirmation() {
    let r = Repo::new();
    fs::write(r.root.join("partial"), "first").unwrap();
    r.git(&["add", "partial"]);
    fs::write(r.root.join("partial"), "second").unwrap();
    let mut rt = open_local(&r);
    click(&mut rt, "changes/file/0/include");
    assert_eq!(r.git(&["show", ":partial"]), "first");
    click(&mut rt, "local/confirm/confirm");
    assert_eq!(r.git(&["ls-files"]), "");
    assert_eq!(
        fs::read_to_string(r.root.join("partial")).unwrap(),
        "second"
    );
}

#[test]
fn publish_requires_confirmation_and_updates_tracking_in_the_ui() {
    let r = Repo::new();
    let container = Repo::new();
    container.git(&["init", "--bare", "-b", "main", "remote.git"]);
    let remote = container.root.join("remote.git");
    r.git(&["remote", "add", "upstream", remote.to_str().unwrap()]);
    r.git(&["commit", "--allow-empty", "-m", "first"]);
    let mut rt = open_local(&r);
    click(&mut rt, "toolbar/sync");
    click(&mut rt, "local/confirm/cancel");
    assert_eq!(r.git(&["ls-remote", "upstream"]), "");
    click(&mut rt, "toolbar/sync");
    click(&mut rt, "local/confirm/confirm");
    assert_eq!(r.git(&["rev-parse", "HEAD"]), r.git(&["rev-parse", "@{u}"]));
    assert_eq!(rt.state.branch().ahead, 0);
    assert!(rt.state.branch().published);
    assert!(matches!(rt.state.sync_state(), SyncState::Idle { .. }));
}

#[test]
fn keyboard_commit_and_repository_local_identity_use_the_real_checkout() {
    let r = Repo::new();
    r.git(&["config", "author.name", "Overridden"]);
    fs::write(r.root.join("welcome"), "hello").unwrap();
    r.git(&["add", "welcome"]);
    let mut rt = open_local(&r);
    dispatch(
        &mut rt.state,
        Action::Identity("Someone".into(), "someone@example.test".into()),
        &mut Tx::default(),
    );
    settle(&mut rt);
    assert!(
        rt.state
            .local
            .error
            .as_deref()
            .is_some_and(|e| e.contains("overrides"))
    );
    assert_eq!(rt.state.account.login, "Overridden");
    rt.state.changes_ui.summary = rune::TextEdit::new("Keyboard commit");
    rt.state.changes_ui.description = rune::TextEdit::new("Staged only");
    settle(&mut rt);
    rt.key(rune::KeyEvent {
        key: rune::Key::Enter,
        mods: rune::Mods {
            cmd: true,
            ctrl: true,
            ..Default::default()
        },
    });
    settle(&mut rt);
    assert!(rt.state.local.error.is_none());
    assert_eq!(
        r.git(&["log", "-1", "--format=%an%n%s%n%b"]),
        "Overridden\nKeyboard commit\nStaged only"
    );
    assert_eq!(rt.state.changes_ui.summary.text, "");
}

#[test]
fn picker_clone_and_create_only_write_into_new_destinations() {
    let r = Repo::new();
    r.git(&["commit", "--allow-empty", "-m", "source"]);
    let container = Repo::new();
    let mut rt = App::new(crate::spec()).headless_runtime((1360., 820.), Env::new(true, 1.0));
    settle(&mut rt);
    rt.state.settings.clone_dir = container.root.display().to_string();
    click(&mut rt, "sidebar/repo");
    click(&mut rt, "add-repo/from-picker");
    rt.state.add_repo_ui.url = rune::TextEdit::new(r.root.to_str().unwrap());
    settle(&mut rt);
    click(&mut rt, "add-repo/submit");
    assert_eq!(
        rt.state.local.target.as_ref().unwrap().head,
        r.git(&["rev-parse", "HEAD"])
    );
    assert_ne!(rt.state.local.target.as_ref().unwrap().root, r.root);
    click(&mut rt, "sidebar/repo");
    click(&mut rt, "add-repo/from-picker");
    click(&mut rt, "segments/#0/segment3");
    rt.state.add_repo_ui.name = rune::TextEdit::new("new-project");
    settle(&mut rt);
    click(&mut rt, "add-repo/submit");
    assert!(container.root.join("new-project/README.md").exists());
    assert!(rt.state.local.target.as_ref().unwrap().head.is_empty());
    assert_eq!(rt.state.included_count(), 1);
    assert_eq!(rt.state.local.paths.len(), 2);
}

#[test]
fn a_named_remote_with_multiple_push_urls_cannot_publish_branches_or_tags() {
    let r = Repo::new();
    let container = Repo::new();
    for target in ["one.git", "two.git"] {
        container.git(&["init", "--bare", target]);
        let url = container.root.join(target);
        if target == "one.git" {
            r.git(&["remote", "add", "origin", url.to_str().unwrap()]);
        }
        r.git(&[
            "remote",
            "set-url",
            "--add",
            "--push",
            "origin",
            url.to_str().unwrap(),
        ]);
    }
    r.git(&["commit", "--allow-empty", "-m", "first"]);
    r.git(&["tag", "v1"]);
    assert!(action(&r, Action::Publish).is_err());
    assert!(action(&r, Action::PushTag("v1".into())).is_err());
    for target in ["one.git", "two.git"] {
        assert!(
            container
                .git(&["--git-dir", target, "for-each-ref"])
                .is_empty()
        );
    }
}

#[test]
fn credential_bearing_urls_never_become_picker_destinations() {
    for url in [
        "https://host/org/repo.git?token=secret",
        "https://host/org/repo.git#token",
        "https://user:pass@host/org/repo",
        "ssh://user:pass@host/org/repo",
    ] {
        assert!(views::add_repo::parse_url(url).is_none());
    }
}

#[test]
fn fetching_does_not_prune_unpublished_tags_even_if_configured() {
    let r = Repo::new();
    let remote = Repo::new();
    remote.git(&["init", "--bare", "-b", "main", "origin.git"]);
    r.git(&[
        "remote",
        "add",
        "origin",
        remote.root.join("origin.git").to_str().unwrap(),
    ]);
    r.git(&["commit", "--allow-empty", "-m", "first"]);
    action(&r, Action::Publish).unwrap();
    r.git(&["config", "fetch.prune", "true"]);
    r.git(&["config", "remote.origin.pruneTags", "true"]);
    r.git(&["tag", "private"]);
    action(&r, Action::Fetch).unwrap();
    assert_eq!(r.git(&["tag"]), "private");
    action(&r, Action::Pull).unwrap();
    assert_eq!(r.git(&["tag"]), "private");
}

#[test]
fn grouped_navigation_survives_switching_repositories() {
    let repo = Repo::new();
    fs::write(repo.root.join("notes.txt"), "Review this change").unwrap();
    let mut rt = open_local(&repo);
    rt.set_viewport((960., 600.), 1.);
    let first = rt.state.active_repo;
    let other = Repo::new();
    fs::write(other.root.join("notes.txt"), "Review this too").unwrap();
    switch_to(&mut rt, &other);
    for index in [first, rt.state.active_repo] {
        select(&mut rt.state, index, &mut Tx::default());
        settle(&mut rt);
        assert_eq!(rt.state.active_repo, index);
        for key in [
            "sidebar/changes",
            "sidebar/history",
            "sidebar/branches",
            "sidebar/prs",
            "sidebar/auto-merge",
            "changes/review",
        ] {
            assert!(
                rt.find(key).is_some(),
                "missing {key} in repository {index}"
            );
        }
        assert!(rt.find("sidebar/review").is_none());
        assert!(rt.find("sidebar/tools").is_none());
        click(&mut rt, "sidebar/more");
        for tool in ["stashes", "tags", "autowiki", "api-bot"] {
            assert!(
                rt.find(&format!("sidebar/{tool}")).is_some(),
                "missing {tool}"
            );
        }
        click(&mut rt, "sidebar/more");
        click(&mut rt, "sidebar/branches");
        assert!(rt.find("branch/review").is_some());
    }
}

#[test]
fn local_navigation_restores_wiki_bot_and_the_review_shortcut() {
    let repo = Repo::new();
    let mut rt = open_local(&repo);
    click(&mut rt, "sidebar/more");
    click(&mut rt, "sidebar/api-bot");
    assert!(rt.find("api-bot/empty").is_some());
    click(&mut rt, "sidebar/autowiki");
    assert!(rt.state.autowiki.pages.is_empty());
    click(&mut rt, "autowiki/empty-create");
    assert!(rt.find("autowiki/editor/body").is_some());
    click(&mut rt, "autowiki/editor/body");
    rt.key(rune::KeyEvent {
        key: rune::Key::Text("Fixture notes".into()),
        mods: Default::default(),
    });
    settle(&mut rt);
    click(&mut rt, "autowiki/editor/save");
    assert_eq!(rt.state.autowiki.pages[0].body(), "Fixture notes\n");
    rt.update(|s, _| s.settings.review_layout = ReviewLayout::Shortcut);
    settle(&mut rt);
    click(&mut rt, "sidebar/review");
    assert_eq!(rt.state.route, Route::Review);
    for layout in [Layout::Rail, Layout::Tabs] {
        rt.update(|s, _| s.settings.layout = layout);
        settle(&mut rt);
        for key in [
            "sidebar/autowiki",
            "sidebar/api-bot",
            "sidebar/auto-merge",
            "sidebar/review",
        ] {
            assert!(rt.find(key).is_some(), "missing {key}");
        }
    }
    let index = rt.state.active_repo;
    switch_to(&mut rt, &Repo::new());
    assert!(rt.state.autowiki.pages.is_empty());
    select(&mut rt.state, index, &mut Tx::default());
    settle(&mut rt);
    assert_eq!(rt.state.autowiki.pages[0].body(), "Fixture notes\n");
    assert_eq!(repo.git(&["status", "--porcelain"]), "");
}

#[test]
fn local_pr_controls_send_nothing_and_no_sample_queue_shows() {
    let r = Repo::new();
    r.git(&["commit", "--allow-empty", "-m", "Base"]);
    r.git(&["switch", "-c", "topic"]);
    let head = r.git(&["rev-parse", "HEAD"]);
    let mut rt = open_local(&r);
    rt.set_viewport((960., 600.), 1.);
    settle(&mut rt);
    click(&mut rt, "sidebar/prs");
    for key in [
        "prs/connect",
        "prs/push",
        "prs/local-review",
        "prs/filters",
    ] {
        assert!(rt.find(key).is_some(), "missing {key}");
    }
    click(&mut rt, "prs/create");
    assert!(rt.find("prs/folder").is_some());
    assert!(!rt.state.github.busy());
    click(&mut rt, "prs/confirm/cancel");
    click(&mut rt, "sidebar/auto-merge");
    assert!(rt.find("queue/disconnected").is_some() && rt.find("prs/connect").is_some());
    assert!(rt.find("queue/row/1471").is_none() && rt.find("prs/auto-merge").is_none());
    assert!(rt.state.pull_requests.is_empty());
    assert!(rt.state.github.live.is_none() && !rt.state.github.busy());
    assert_eq!(r.git(&["rev-parse", "HEAD"]), head);
    assert_eq!(r.git(&["status", "--porcelain"]), "");
}

#[test]
fn restored_tools_do_not_commit_an_unrelated_changes_draft() {
    let r = Repo::new();
    r.git(&["commit", "--allow-empty", "-m", "Base"]);
    r.git(&["remote", "add", "origin", "."]);
    fs::write(r.root.join("draft.md"), "Draft").unwrap();
    r.git(&["add", "draft.md"]);
    let head = r.git(&["rev-parse", "HEAD"]);
    let mut rt = open_local(&r);
    rt.state.changes_ui.summary = rune::TextEdit::new("Draft commit");
    click(&mut rt, "sidebar/prs");
    click(&mut rt, "prs/push");
    assert!(rt.state.local.confirmation.is_some());
    click(&mut rt, "local/confirm/cancel");
    click(&mut rt, "sidebar/changes");
    click(&mut rt, "changes/review");
    click(&mut rt, "sidebar/prs");
    assert!(
        rt.elements()
            .iter()
            .any(|e| e.text.as_deref() == Some("Resume local review"))
    );
    click(&mut rt, "prs/local-review");
    assert!(rt.find("review/mark").is_some());
    click(&mut rt, "sidebar/auto-merge");
    for (key, shift) in [('p', false), ('p', true), ('t', true)] {
        rt.key(rune::KeyEvent {
            key: rune::Key::Command(key),
            mods: rune::Mods {
                cmd: true,
                ctrl: true,
                shift,
                ..Default::default()
            },
        });
        rt.frame(0.02);
        assert!(!rt.state.local.busy() && rt.state.local.confirmation.is_none());
    }
    rt.key(rune::KeyEvent {
        key: rune::Key::Enter,
        mods: rune::Mods {
            cmd: true,
            ctrl: true,
            ..Default::default()
        },
    });
    settle(&mut rt);
    assert_eq!(r.git(&["rev-parse", "HEAD"]), head);
    assert_eq!(rt.state.changes_ui.summary.text, "Draft commit");
    assert_eq!(r.git(&["diff", "--cached", "--name-only"]), "draft.md");
}

#[test]
fn commit_stats_count_lines_per_file_and_follow_renames() {
    let r = Repo::new();
    fs::write(r.root.join("a.txt"), "one\ntwo\n").unwrap();
    r.git(&["add", "."]);
    r.git(&["commit", "-m", "first"]);
    let first = r.git(&["rev-parse", "HEAD"]).trim().to_owned();
    r.git(&["mv", "a.txt", "b.txt"]);
    fs::write(r.root.join("b.txt"), "one\ntwo\nthree\n").unwrap();
    fs::write(r.root.join("logo.bin"), [0u8, 159, 146, 150, 0]).unwrap();
    r.git(&["add", "."]);
    r.git(&["commit", "-m", "second"]);
    let second = r.git(&["rev-parse", "HEAD"]).trim().to_owned();

    let stats = read::stats(&r.root, &[first.clone(), second.clone()]).unwrap();
    let stat = |path: &str, additions, deletions| crate::state::FileStat { path: path.into(), additions, deletions };
    assert_eq!(stats[&first], vec![stat("a.txt", 2, 0)]);
    assert_eq!(stats[&second], vec![stat("b.txt", 1, 0), stat("logo.bin", 0, 0)]);
    assert!(read::stats(&r.root, &["not-a-sha".into()]).is_err());
}

#[test]
fn a_remote_location_registers_as_a_remote_repository_on_its_host() {
    let mut local = Workspace::default();
    let mut repos = Vec::new();
    let there = Location::Remote { host: Host::parse("user@devbox").unwrap(), path: "/srv/app".into() };
    assert_eq!(local.register(&mut repos, &Location::Local("/home/me/app".into())), 0);
    assert_eq!(local.register(&mut repos, &there), 1);
    assert_eq!(local.register(&mut repos, &there), 1);
    assert_eq!((repos[1].name.as_str(), repos[1].owner.as_str()), ("app", "Remote repository"));
    assert_eq!(repos[0].owner, "Local repository");
}

#[test]
fn opening_a_remote_repository_reports_the_connection_error() {
    let mut rt = App::new(crate::spec()).headless_runtime((1360., 820.), Env::new(true, 1.0));
    settle(&mut rt);
    rt.update(|s, tx| open_remote(s, Host::parse("devbox").unwrap(), Open::Existing("/srv/app".into()), tx));
    settle(&mut rt);
    assert!(rt.state.local.error.is_some());
    assert!(!rt.state.is_local());
}

/// A release `slice` built with `--all-targets` has the `fixture` feature too, so only a test
/// that asks for it may hide the user's Git config. Runs in a fresh process, where nothing
/// has asked yet.
#[test]
fn git_reads_the_users_config_until_a_test_isolates_it() {
    if let Some(home) = std::env::var_os("SLICE_ISOLATION_PROBE") {
        let home = PathBuf::from(home);
        let probe = || slice_core::git(&home, &["config", "--global", "slice.probe"]);
        assert_eq!(probe().as_deref(), Ok("from the user's config\n"));
        fixture::isolate_git();
        assert!(probe().is_err(), "isolated Git reads no global config");
        return;
    }
    let home = tempfile::tempdir().unwrap();
    fs::write(home.path().join(".gitconfig"), "[slice]\n\tprobe = from the user's config\n").unwrap();
    let out = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "local::tests::git_reads_the_users_config_until_a_test_isolates_it", "--test-threads=1"])
        .env("SLICE_ISOLATION_PROBE", home.path())
        .env("HOME", home.path())
        .env_remove("XDG_CONFIG_HOME")
        .env_remove("GIT_CONFIG_GLOBAL")
        .output()
        .unwrap();
    let report = String::from_utf8_lossy(&out.stdout);
    assert!(out.status.success() && report.contains("1 passed"), "{report}{}", String::from_utf8_lossy(&out.stderr));
}

/// A write after the server died fails, and so does the refresh after it, with the same
/// sentence: it is said once.
#[test]
fn a_lost_connection_is_reported_once_after_a_failed_write() {
    use crate::remote::Client;
    use crate::remote::test_sshd::{FakeSsh, kill_servers, server_binary, servers};
    let repo = Repo::new();
    fs::write(repo.root.join("a.txt"), "a\n").unwrap();
    let ssh = FakeSsh::new();
    let host = Host::parse("fake-lost-once").unwrap();
    Client::register(&host, ssh.transport(servers(server_binary())));
    let mut rt = App::new(crate::spec()).headless_runtime((1360., 820.), Env::new(true, 1.0));
    settle(&mut rt);
    rt.update(|s, tx| open_remote(s, host.clone(), Open::Existing(repo.root.clone()), tx));
    settle(&mut rt);
    assert!(rt.state.is_local() && rt.state.local.error.is_none(), "{:?}", rt.state.local.error);
    kill_servers(&ssh.home());
    rt.update(|s, tx| dispatch(s, Action::Stage(vec!["a.txt".into()]), tx));
    settle(&mut rt);
    assert_eq!(rt.state.local.error.as_deref(), Some("Lost connection to fake-lost-once."));
    assert!(rt.state.is_local(), "the last snapshot stays");
}

#[test]
fn corrupt_repositories_file_is_moved_aside_not_silently_overwritten() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("repositories.json");
    fs::write(&path, "{ not json").unwrap();
    let (paths, blocked) = super::load_repositories(&path);
    assert!(paths.is_empty());
    assert!(!blocked);
    assert!(!path.exists());
    assert_eq!(
        fs::read_to_string(dir.path().join("repositories.json.bad")).unwrap(),
        "{ not json"
    );
}

#[test]
fn unreadable_repositories_file_blocks_writes_and_stays_intact() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("repositories.json");
    // A directory at the file path produces an I/O error regardless of process privileges.
    fs::create_dir(&path).unwrap();
    let (paths, blocked) = super::load_repositories(&path);
    assert!(paths.is_empty());
    assert!(blocked);
    assert!(path.is_dir());
    assert!(!dir.path().join("repositories.json.bad").exists());
}

fn wait_auto_fetch(rt: &mut Runtime<State>) {
    let start = std::time::Instant::now();
    for _ in 0..4 {
        rt.frame(0.05);
    }
    while rt.state.local.auto_fetch.running() {
        assert!(start.elapsed().as_secs() < 60, "background fetch timed out");
        std::thread::sleep(std::time::Duration::from_millis(6));
        rt.frame(0.05);
    }
    for _ in 0..3 {
        rt.frame(0.05);
    }
}

/// Advances the headless clock across the next background-fetch deadline in a single frame
/// step (< Rune's 16 ms timer floor) so `poll` spawns the worker without running follow-up
/// timer sub-steps that could reap a fast local `git fetch` before the caller inspects it.
fn start_auto_fetch(rt: &mut Runtime<State>) {
    let wait = rt.state.local.auto_fetch.time_until_due();
    if wait > 0.005 {
        rt.frame(wait - 0.005);
    }
    assert!(
        !rt.state.local.auto_fetch.running(),
        "background fetch started before its due time"
    );
    rt.frame(0.01);
    assert!(rt.state.local.auto_fetch.running(), "background fetch started");
}

/// Sets up a local checkout tracked against a bare remote, plus a peer clone that can push commits.
fn repo_with_remote() -> (Repo, Repo, Repo) {
    let host = Repo::new();
    host.git(&["init", "--bare", "-b", "main", "remote.git"]);
    let remote_url = host.root.join("remote.git");

    let peer = Repo::new();
    peer.git(&["remote", "add", "origin", remote_url.to_str().unwrap()]);
    fs::write(peer.root.join("notes.txt"), "v1\n").unwrap();
    peer.git(&["add", "notes.txt"]);
    peer.git(&["commit", "-m", "initial"]);
    peer.git(&["push", "-u", "origin", "main"]);

    let local_dest = host.root.join("local");
    let local_root = Open::Clone {
        url: remote_url.display().to_string(),
        dest: local_dest,
    }
    .prepare()
    .unwrap();
    let local = Repo { root: local_root };
    local.git(&["config", "user.name", "Tester"]);
    local.git(&["config", "user.email", "tester@example.test"]);
    (host, peer, local)
}

#[test]
fn background_fetch_is_opt_in_and_manual_fetch_stays_available() {
    let (_host, peer, local) = repo_with_remote();
    let mut rt = open_local(&local);
    assert!(!rt.state.settings.auto_fetch, "opt-in by default");

    // Push a commit from the peer while auto-fetch is off.
    fs::write(peer.root.join("notes.txt"), "v2\n").unwrap();
    peer.git(&["commit", "-am", "second"]);
    peer.git(&["push", "origin", "main"]);

    // Even well past the 5-minute interval, nothing fetches in the background when off.
    rt.frame(auto_fetch::INTERVAL_SECS + 10.0);
    wait_auto_fetch(&mut rt);
    assert_eq!(rt.state.branch().behind, 0);
    assert_eq!(rt.state.local.auto_fetch.last, auto_fetch::LastFetch::Never);
    assert!(rt.find("toolbar/fetch-status").is_none());

    // Manual fetch still works and records a visible last result.
    click(&mut rt, "toolbar/sync");
    assert_eq!(rt.state.branch().behind, 1);
    assert!(matches!(
        rt.state.local.auto_fetch.last,
        auto_fetch::LastFetch::Ok { ref summary, .. } if summary == "1 commit to pull"
    ));
    assert!(rt.find("toolbar/fetch-status").is_some(), "last fetch result shown");
    assert!(
        rt.elements()
            .iter()
            .any(|e| e.key.as_deref() == Some("toolbar/fetch-status")
                && e.text.as_deref().is_some_and(|t| t.contains("Fetched"))),
        "toolbar shows Fetched status"
    );
}

#[test]
fn background_fetch_updates_quietly_retries_offline_and_pauses_while_hidden() {
    let (host, peer, local) = repo_with_remote();
    let mut rt = open_local(&local);

    // Enable Fetch automatically in Settings → Git.
    click(&mut rt, "sidebar/settings");
    click(&mut rt, "settings/tab/git");
    click(&mut rt, "settings/git/auto-fetch");
    assert!(rt.state.settings.auto_fetch);
    click(&mut rt, "settings/done");

    // First background fetch runs promptly and succeeds.
    wait_auto_fetch(&mut rt);
    assert!(matches!(
        rt.state.local.auto_fetch.last,
        auto_fetch::LastFetch::Ok { ref summary, .. } if summary == "up to date"
    ));
    assert!(rt.find("toolbar/fetch-status").is_some());

    // Push a new commit while the window is hidden: fetch must pause until visible again.
    fs::write(peer.root.join("notes.txt"), "v2\n").unwrap();
    peer.git(&["commit", "-am", "remote commit"]);
    peer.git(&["push", "origin", "main"]);

    rt.set_live_visible(false);
    rt.frame(auto_fetch::INTERVAL_SECS + 5.0);
    wait_auto_fetch(&mut rt);
    assert_eq!(rt.state.branch().behind, 0, "hidden window pauses background fetch");

    // Open a file menu to verify background fetch does not wipe view-local UI state.
    rt.state.changes_ui.menu = Some(("notes.txt".into(), None));
    rt.set_live_visible(true);
    rt.frame(0.05);
    wait_auto_fetch(&mut rt);
    assert_eq!(rt.state.branch().behind, 1, "overdue fetch runs on return");
    assert_eq!(
        rt.state.changes_ui.menu.as_ref().map(|(p, _)| p.as_str()),
        Some("notes.txt"),
        "background fetch leaves open UI alone when worktree is unchanged"
    );

    // Simulate going offline by pointing origin at a missing path.
    let real_remote = host.root.join("remote.git");
    let broken_remote = host.root.join("offline-missing.git");
    local.git(&["remote", "set-url", "origin", broken_remote.to_str().unwrap()]);
    let toasts_before = rt.state.toasts.len();

    rt.frame(auto_fetch::INTERVAL_SECS + 5.0);
    wait_auto_fetch(&mut rt);
    assert_eq!(
        rt.state.toasts.len(),
        toasts_before,
        "offline background fetch must not spam error toasts"
    );
    assert!(matches!(
        rt.state.local.auto_fetch.last,
        auto_fetch::LastFetch::Failed { retry_at: Some(_), .. }
    ));
    assert!(rt.find("toolbar/fetch-status").is_some(), "failed status visible");
    assert!(
        rt.elements()
            .iter()
            .any(|e| e.key.as_deref() == Some("toolbar/fetch-status")
                && e.label.as_deref().is_some_and(|l| l.contains("Fetch failed"))),
        "toolbar shows Fetch failed status"
    );

    // Second commit arrives while offline, then network returns before retry fires.
    fs::write(peer.root.join("notes.txt"), "v3\n").unwrap();
    peer.git(&["commit", "-am", "after reconnect"]);
    peer.git(&["push", "origin", "main"]);
    local.git(&["remote", "set-url", "origin", real_remote.to_str().unwrap()]);

    // Before the 30 s retry window expires, it has not retried yet.
    rt.frame(10.0);
    wait_auto_fetch(&mut rt);
    assert!(matches!(
        rt.state.local.auto_fetch.last,
        auto_fetch::LastFetch::Failed { .. }
    ));

    // Once the retry window elapses, it recovers automatically and picks up the new commit.
    rt.frame(auto_fetch::RETRY_SECS[0]);
    wait_auto_fetch(&mut rt);
    assert!(matches!(
        rt.state.local.auto_fetch.last,
        auto_fetch::LastFetch::Ok { ref summary, .. } if summary == "2 commits to pull"
    ));
    assert_eq!(rt.state.branch().behind, 2);
}

#[test]
fn background_fetch_preserves_ui_on_external_edits_and_supports_click_retry_and_concurrent_pull() {
    let (host, peer, local) = repo_with_remote();
    let mut rt = open_local(&local);
    rt.state.settings.auto_fetch = true;
    auto_fetch::toggled(&mut rt.state);
    wait_auto_fetch(&mut rt);

    // 1. Multi-step offline backoff and manual retry by clicking the failed status pill.
    let real_remote = host.root.join("remote.git");
    let broken_remote = host.root.join("missing-offline.git");
    local.git(&["remote", "set-url", "origin", broken_remote.to_str().unwrap()]);

    // Failure #1 -> 30 s retry.
    rt.frame(auto_fetch::INTERVAL_SECS + 5.0);
    wait_auto_fetch(&mut rt);
    assert!(matches!(rt.state.local.auto_fetch.last, auto_fetch::LastFetch::Failed { .. }));

    // Failure #2 -> 60 s retry (advancing 35 s should NOT trigger #3).
    rt.frame(auto_fetch::RETRY_SECS[0] + 1.0);
    wait_auto_fetch(&mut rt);
    local.git(&["remote", "set-url", "origin", real_remote.to_str().unwrap()]);
    rt.frame(auto_fetch::RETRY_SECS[0] + 5.0);
    wait_auto_fetch(&mut rt);
    assert!(
        matches!(rt.state.local.auto_fetch.last, auto_fetch::LastFetch::Failed { .. }),
        "second failure backs off to 60 s"
    );

    // Clicking the toolbar failed status pill triggers a manual fetch right away.
    click(&mut rt, "toolbar/fetch-status");
    assert!(matches!(rt.state.local.auto_fetch.last, auto_fetch::LastFetch::Ok { .. }));

    // 2. Concurrent manual Pull while a background fetch is in flight does not fail on stamp.
    fs::write(peer.root.join("notes.txt"), "v2\n").unwrap();
    peer.git(&["commit", "-am", "concurrent pull commit"]);
    peer.git(&["push", "origin", "main"]);
    start_auto_fetch(&mut rt);
    rt.update(|s, tx| dispatch(s, Action::Pull, tx));
    settle(&mut rt);
    assert_eq!(rt.state.local.error, None, "pull succeeds after joining in-flight background fetch");
    assert_eq!(rt.state.branch().behind, 0);
    assert_eq!(fs::read_to_string(local.root.join("notes.txt")).unwrap(), "v2\n");

    // 3. External file edit during background fetch must NOT wipe open UI or bypass Slice's guard.
    fs::write(peer.root.join("notes.txt"), "v3\n").unwrap();
    peer.git(&["commit", "-am", "external edit remote commit"]);
    peer.git(&["push", "origin", "main"]);
    fs::write(local.root.join("notes.txt"), "edited outside Slice\n").unwrap();
    rt.state.changes_ui.confirm_discard = Some("notes.txt".into());
    rt.state.changes_ui.menu = Some(("notes.txt".into(), None));

    rt.frame(auto_fetch::INTERVAL_SECS + 1.0);
    wait_auto_fetch(&mut rt);
    assert_eq!(rt.state.branch().behind, 1, "behind count updated");
    assert_eq!(
        rt.state.changes_ui.confirm_discard.as_deref(),
        Some("notes.txt"),
        "open discard dialog kept"
    );
    assert_eq!(
        rt.state.changes_ui.menu.as_ref().map(|(p, _)| p.as_str()),
        Some("notes.txt"),
        "open file menu kept"
    );
    // Attempting to commit without refreshing must still fail the external-edit guard.
    rt.update(|s, tx| dispatch(s, Action::Commit("stale".into()), tx));
    settle(&mut rt);
    assert!(
        rt.state
            .local
            .error
            .as_deref()
            .is_some_and(|e| e.contains("changed outside Slice")),
        "external-edit guard stayed intact: {:?}",
        rt.state.local.error
    );
}

#[test]
fn background_fetch_rejects_discard_after_external_binary_edit_and_syncs_refresh_and_repo_switch() {
    let (_host, peer, local) = repo_with_remote();
    // Commit a binary file so worktree changes produce identical "Binary files differ" previews.
    fs::write(peer.root.join("blob.bin"), [0u8, 1, 2, 3]).unwrap();
    peer.git(&["add", "blob.bin"]);
    peer.git(&["commit", "-m", "add binary"]);
    peer.git(&["push", "origin", "main"]);
    local.git(&["pull", "--ff-only"]);
    // Make an initial local binary edit that the user reviews in Slice.
    fs::write(local.root.join("blob.bin"), [0u8, 1, 2, 99]).unwrap();

    let mut rt = open_local(&local);
    rt.state.settings.auto_fetch = true;
    auto_fetch::toggled(&mut rt.state);
    wait_auto_fetch(&mut rt);

    // 1. Another program modifies the binary file again (same preview text!) right before a
    // background fetch that advances remote refs. Confirming Discard must still refuse.
    fs::write(peer.root.join("notes.txt"), "remote v2\n").unwrap();
    peer.git(&["commit", "-am", "remote v2"]);
    peer.git(&["push", "origin", "main"]);
    fs::write(local.root.join("blob.bin"), [0u8, 1, 2, 200]).unwrap();

    rt.frame(auto_fetch::INTERVAL_SECS + 1.0);
    wait_auto_fetch(&mut rt);
    assert_eq!(rt.state.branch().behind, 1);
    rt.update(|s, tx| dispatch(s, Action::Discard("blob.bin".into()), tx));
    settle(&mut rt);
    assert!(
        rt.state
            .local
            .error
            .as_deref()
            .is_some_and(|e| e.contains("changed outside Slice")),
        "binary edit must not bypass discard guard: {:?}",
        rt.state.local.error
    );
    assert_eq!(
        fs::read(local.root.join("blob.bin")).unwrap(),
        vec![0u8, 1, 2, 200],
        "newer binary bytes must not be discarded"
    );

    // 2. Manual Refresh started while a background fetch is in flight waits for the fetch
    // so it reads the updated behind count and fresh Target.stamp.
    fs::write(peer.root.join("notes.txt"), "remote v3\n").unwrap();
    peer.git(&["commit", "-am", "remote v3"]);
    peer.git(&["push", "origin", "main"]);
    start_auto_fetch(&mut rt);
    rt.update(|s, tx| refresh(s, tx));
    settle(&mut rt);
    assert_eq!(rt.state.local.error, None);
    assert_eq!(rt.state.branch().behind, 2, "refresh waited for in-flight fetch");

    // 3. Switching away and back while a fetch is running keeps tracking the worker
    // instead of dropping it, and reopening waits for it cleanly.
    fs::write(peer.root.join("notes.txt"), "remote v4\n").unwrap();
    peer.git(&["commit", "-am", "remote v4"]);
    peer.git(&["push", "origin", "main"]);
    let repo_index = rt.state.active_repo;
    start_auto_fetch(&mut rt);
    switch_to(&mut rt, &Repo::new());
    select(&mut rt.state, repo_index, &mut Tx::default());
    settle(&mut rt);
    assert_eq!(rt.state.local.error, None);
    assert_eq!(rt.state.branch().behind, 3, "reopen waited for tracked in-flight fetch");

    // 4. Moving an existing local tag outside Slice must NOT be adopted by background fetch.
    local.git(&["tag", "v1"]);
    rt.update(|s, tx| refresh(s, tx));
    settle(&mut rt);
    let second = local.git(&["rev-parse", "HEAD~1"]);
    local.git(&["tag", "-f", "v1", second.trim()]);
    rt.frame(auto_fetch::INTERVAL_SECS + 1.0);
    wait_auto_fetch(&mut rt);
    rt.update(|s, tx| dispatch(s, Action::DeleteTag("v1".into()), tx));
    settle(&mut rt);
    assert!(
        rt.state
            .local
            .error
            .as_deref()
            .is_some_and(|e| e.contains("changed outside Slice")),
        "external tag move must stay rejected: {:?}",
        rt.state.local.error
    );

    // 5. Re-creating an annotated tag with only a different tagger email (same commit, name,
    // message and tagger name) changes its tag object OID and must also stay rejected.
    local.git(&["tag", "-a", "v2", "-m", "release"]);
    rt.update(|s, tx| refresh(s, tx));
    settle(&mut rt);
    local.git(&[
        "-c",
        "user.email=other@example.test",
        "tag",
        "-a",
        "-f",
        "v2",
        "-m",
        "release",
    ]);
    rt.frame(auto_fetch::INTERVAL_SECS + 1.0);
    wait_auto_fetch(&mut rt);
    rt.update(|s, tx| dispatch(s, Action::DeleteTag("v2".into()), tx));
    settle(&mut rt);
    assert!(
        rt.state
            .local
            .error
            .as_deref()
            .is_some_and(|e| e.contains("changed outside Slice")),
        "annotated tag metadata edit must stay rejected: {:?}",
        rt.state.local.error
    );

    // 6. Changing the branch's configured remote while a fetch is in flight and refreshing
    // must not attribute the old remote's fetch result to the new remote.
    let upstream_url = _host.root.join("remote.git");
    rt.update(|s, tx| refresh(s, tx));
    settle(&mut rt);
    start_auto_fetch(&mut rt);
    local.git(&["remote", "add", "upstream", upstream_url.to_str().unwrap()]);
    local.git(&["config", "branch.main.remote", "upstream"]);
    rt.update(|s, tx| refresh(s, tx));
    settle(&mut rt);
    assert_eq!(
        rt.state.local.target.as_ref().and_then(|t| t.remote.as_deref()),
        Some("upstream")
    );
    assert_eq!(
        rt.state.local.auto_fetch.last,
        auto_fetch::LastFetch::Never,
        "fetch for origin must not be attributed to upstream"
    );
}

#[test]
fn last_opened_repo_reopens_on_launch_and_clears_on_sign_out() {
    let new_rt = || {
        let mut rt = App::new(crate::spec()).headless_runtime((1440.0, 900.0), Env::new(true, 1.0));
        rt.frame(0.0);
        rt
    };
    let config = tempfile::tempdir().unwrap();
    let repo = fixture::Repo::new();
    let canonical = repo.root.canonicalize().unwrap();

    // Opening a real repository records it in `last_repo.json`.
    let mut rt = new_rt();
    rt.state.local.config = Some(config.path().to_path_buf());
    rt.update(|s, tx| open(s, Open::Existing(repo.root.clone()), tx));
    settle(&mut rt);
    assert_eq!(rt.state.route, Route::Changes);
    assert_eq!(
        load_last_repo(&config.path().join(LAST_REPO_FILE)),
        Some(Location::Local(canonical.clone()))
    );

    // On a subsequent launch (starting from Welcome), `queue_last_repo` reopens it straight
    // into `Route::Changes` without stopping on Welcome.
    let mut next = new_rt();
    next.state.route = Route::Welcome;
    next.state.local.config = Some(config.path().to_path_buf());
    next.state.local.queue_last_repo();
    assert!(next.state.local.opening);
    // Onboarding never draws on the way there, and only a slow launch says what it waits for.
    next.frame(0.0);
    assert!(next.find("launch").is_some());
    assert!(next.find("welcome").is_none());
    assert!(next.find("welcome/waiting-row").is_none());
    settle(&mut next);
    assert!(next.find("launch").is_none());
    assert_eq!(next.state.route, Route::Changes);
    assert_eq!(
        next.state.local.location(),
        Some(&Location::Local(canonical.clone()))
    );

    // An explicit `SLICE_OPEN_REPO` startup target takes precedence over `last_repo.json`.
    let other = fixture::Repo::new();
    let mut env_launch = new_rt();
    env_launch.state.route = Route::Welcome;
    env_launch.state.local.config = Some(config.path().to_path_buf());
    env_launch.state.local.startup = Some(StartupOpen::Env(other.root.clone()));
    env_launch.state.local.queue_last_repo();
    settle(&mut env_launch);
    assert_eq!(
        env_launch.state.local.location(),
        Some(&Location::Local(other.root.canonicalize().unwrap()))
    );

    // Signing out clears `last_repo.json`, so the next launch stays on Welcome.
    clear_last_repo(&mut next.state.local);
    assert!(!config.path().join(LAST_REPO_FILE).exists());
    let mut signed_out = new_rt();
    signed_out.state.route = Route::Welcome;
    signed_out.state.local.config = Some(config.path().to_path_buf());
    signed_out.state.local.queue_last_repo();
    assert!(!signed_out.state.local.opening);
    settle(&mut signed_out);
    assert_eq!(signed_out.state.route, Route::Welcome);

    // A missing directory or corrupt `last_repo.json` falls back cleanly to Welcome.
    save_last_repo(
        &config.path().join(LAST_REPO_FILE),
        &Location::Local(config.path().join("deleted-repo")),
    );
    let mut missing = new_rt();
    missing.state.route = Route::Welcome;
    missing.state.local.config = Some(config.path().to_path_buf());
    missing.state.local.queue_last_repo();
    assert!(!missing.state.local.opening);
    assert_eq!(missing.state.route, Route::Welcome);

    fs::write(config.path().join(LAST_REPO_FILE), b"{broken").unwrap();
    let mut corrupt = new_rt();
    corrupt.state.route = Route::Welcome;
    corrupt.state.local.config = Some(config.path().to_path_buf());
    corrupt.state.local.queue_last_repo();
    assert!(!corrupt.state.local.opening);
    assert_eq!(corrupt.state.route, Route::Welcome);
}

#[test]
fn a_slow_launch_says_so_and_a_failed_one_falls_back_to_welcome() {
    let mut rt = App::new(crate::spec()).headless_runtime((1440.0, 900.0), Env::new(true, 1.0));
    rt.frame(0.0);
    let (release, wait) = std::sync::mpsc::channel::<()>();
    rt.state.route = Route::Welcome;
    rt.state.accounts.step = crate::accounts::Step::Repository;
    rt.update(|s, tx| {
        s.local.launch = Some(Launch { since: tx.clock(), slow: false });
        start_open(s, tx, move || {
            let _ = wait.recv();
            (Err("The host is unreachable".into()), None)
        });
    });
    rt.frame(0.05);
    assert!(rt.find("launch").is_some());
    assert!(rt.find("welcome/waiting-row").is_none());
    for _ in 0..12 {
        rt.frame(0.05);
    }
    assert!(rt.find("welcome/waiting-row").is_some());
    assert!(rt.find("welcome").is_none());

    release.send(()).unwrap();
    settle(&mut rt);
    assert!(rt.find("launch").is_none());
    assert!(rt.find("welcome/local-error").is_some());
}

#[test]
fn sample_repositories_are_never_offered_or_opened() {
    let r = Repo::new();
    let mut rt = open_local(&r);
    let mine = rt.state.active_repo;
    rt.click("sidebar/repo");
    settle(&mut rt);
    let sample = crate::mock::repos();
    assert!(!rt.elements().iter().filter_map(|e| e.text.as_deref()).any(|t| {
        t.contains("Demo") || sample.iter().any(|repo| t.contains(&repo.full_name()))
    }));
    for index in 0..sample.len() {
        rt.update(|s, tx| select(s, index, tx));
        settle(&mut rt);
        assert!(rt.state.is_local() && rt.state.active_repo == mine);
    }
}
