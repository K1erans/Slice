//! Isolate CLI fixtures in a child test process so other tests keep their PATH.
//! Git pushes go only to a temporary bare repository. No network or auth required.
use super::*;
use crate::views::pull_requests::{LineDraft, PrTab, ReviewKind};
use std::{
    env, fs,
    os::unix::fs::PermissionsExt,
    path::Path,
    process::Command,
    time::{Duration, Instant},
};

fn script(path: &Path, body: &str) {
    fs::write(path, body).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
}

#[test]
fn connected_pr_actions() {
    if env::var_os("SLICE_INBOX_FIXTURE").is_some() {
        local_create_stops_at_confirmation();
        exercise(demo());
        return;
    }
    in_fixture("connected_pr_actions", None);
}

/// The same suite with the checkout opened as a remote repository: Git runs in a real Slice
/// server behind a fake `ssh` (it inherits the fixture `git` on PATH), `gh` on this side.
#[test]
fn connected_pr_actions_on_a_remote_repository() {
    if let Some(server) = env::var_os("SLICE_INBOX_SERVER") {
        let ssh = crate::remote::test_sshd::FakeSsh::new();
        exercise(remote(&ssh, Path::new(&server)));
        return;
    }
    let server = crate::remote::test_sshd::server_binary();
    in_fixture("connected_pr_actions_on_a_remote_repository", Some(server));
}

/// Runs `test` again in a child process whose PATH starts with fixture `git` and `gh` scripts,
/// inside a checkout that pushes to a temporary bare repository.
fn in_fixture(test: &str, server: Option<&Path>) {
    let dir = env::temp_dir().join(format!("slice-pr-test-{}-{test}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    let git = |args: &[&str]| {
        assert!(
            Command::new("git")
                .args(args)
                .env("GIT_CONFIG_GLOBAL", "/dev/null")
                .current_dir(&dir)
                .status()
                .unwrap()
                .success()
        )
    };
    git(&["init", "-q", "--bare", "remote.git"]);
    git(&["init", "-q", "-b", "topic/one"]);
    git(&[
        "-c",
        "user.name=Tester",
        "-c",
        "user.email=test@example.org",
        "commit",
        "-qm",
        "test",
        "--allow-empty",
    ]);
    script(
        &dir.join("git"),
        r#"#!/bin/sh
set -eu
case "$1" in
  remote) echo https://github.com/test/project.git ;;
  push)
    test "$2" = --no-force
    test "$3" = --no-follow-tags
    test "$4" = https://github.com/test/project.git
    exec /usr/bin/git push "$2" "$3" ./remote.git "$5" ;;
  *) exec /usr/bin/git "$@" ;;
esac
"#,
    );
    script(
        &dir.join("gh"),
        r#"#!/bin/sh
set -eu
test "$1 $2 $3 $4" = "api --hostname github.com --method"
method="$5"
endpoint="$6"
if test "$method" != GET; then
    test "$7 $8" = "--input -"
    cat > last-body
    echo "$method $endpoint" > last-request
    if test -f reject; then echo "Permission denied" >&2; exit 1; fi
    case "$endpoint" in
      */merge) echo '{"merged":true}' ;;
      */pulls) echo '{"number":43}' ;;
      */pulls/42) echo '{"state":"closed"}' ;;
      *) echo '{}' ;;
    esac
    exit
fi
sha=abc
if test -f changed; then sha=def; fi
pr='{"number":42,"user":{"login":"sam"},"title":"Example","state":"open","requested_reviewers":[{"login":"tester"}],"head":{"ref":"feature","sha":"'$sha'"},"base":{"ref":"main"},"changed_files":1}'
case "$endpoint" in
  user) echo '{"login":"tester"}' ;;
  repos/test/project) echo '{"full_name":"test/project","default_branch":"main","allow_merge_commit":false}' ;;
  */pulls\?per_page=100) echo "[[$pr]]" ;;
  */pulls/42) echo "$pr" ;;
  */files\?per_page=100) printf '%s\n' '[[{"filename":"test.rs","patch":"@@ -1 +1 @@\n-old\n+new"}]]' ;;
  */reviews\?per_page=100) echo '[[{"user":{"login":"alex"},"state":"APPROVED"}]]' ;;
  */comments\?per_page=100) echo '[[]]' ;;
  */git/ref/heads/topic/one) echo '{"object":{"sha":"'$(/usr/bin/git rev-parse HEAD)'"}}' ;;
  *) echo "Unexpected endpoint $endpoint" >&2; exit 1 ;;
esac
"#,
    );
    let mut child = Command::new(env::current_exe().unwrap());
    if let Some(server) = server {
        child.env("SLICE_INBOX_SERVER", server);
    }
    let result = child
        .current_dir(&dir)
        .args(["--exact", &format!("tests::github_inbox::{test}"), "--nocapture"])
        .env("SLICE_INBOX_FIXTURE", "1")
        .env("PATH", format!("{}:/usr/bin:/bin", dir.display()))
        .env("SLICE_CONFIG_DIR", &dir)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_ALLOW_PROTOCOL", "file")
        .status();
    fs::remove_dir_all(dir).unwrap();
    assert!(result.unwrap().success());
}

fn settle(rt: &mut Runtime<State>) {
    let until = Instant::now() + Duration::from_secs(10);
    run(rt, 0.15);
    while rt.state.github.busy() {
        assert!(Instant::now() < until, "stuck waiting for {:?}", rt.state.github.progress);
        std::thread::sleep(Duration::from_millis(5));
        rt.frame(0.08);
    }
    run(rt, 0.15);
}

/// Where the inbox connects from, and how its page looks once disconnected.
struct Opened {
    rt: Runtime<State>,
    /// Checks the state `prs/disconnect` returns to.
    back: fn(&Runtime<State>),
}

/// The demo, connecting the folder the dialog suggests: the fixture checkout.
fn demo() -> Opened {
    let mut rt = app();
    rt.state.open_pull_request(1482);
    Opened {
        rt,
        back: |rt| assert_eq!(rt.state.selected_pr, Some(1482)),
    }
}

/// The fixture checkout opened as a remote repository through `ssh`.
fn remote(ssh: &crate::remote::test_sshd::FakeSsh, server: &Path) -> Opened {
    let host = crate::remote::Host::parse("inbox-host").unwrap();
    let servers = crate::remote::test_sshd::servers(server);
    crate::remote::Client::register(&host, ssh.transport(servers));
    let root = env::current_dir().unwrap().canonicalize().unwrap();
    let mut rt = app();
    rt.update(|s, tx| crate::local::open_remote(s, host.clone(), crate::local::Open::Existing(root.clone()), tx));
    crate::local::tests::settle(&mut rt);
    assert_eq!(rt.state.local.error, None);
    let location = crate::local::Location::Remote { host, path: root };
    assert_eq!(rt.state.local.location(), Some(&location));
    crate::local::tests::click(&mut rt, "sidebar/prs");
    assert!(rt.find("prs/coming-later").is_none());
    rt.click("prs/connect");
    settle(&mut rt);
    assert!(rt.find("prs/folder").is_none(), "a remote repository has no folder to choose");
    assert!(guided_button::shows(&rt, &format!("inbox-host:{}", location.path().display())));
    rt.click("prs/confirm/cancel");
    settle(&mut rt);
    Opened {
        rt,
        back: |rt| {
            assert!(rt.state.is_local());
            assert!(matches!(rt.state.local.location(), Some(crate::local::Location::Remote { .. })));
            assert!(rt.state.github.path.text.is_empty(), "no local folder stands in for the host's");
        },
    }
}

fn exercise(opened: Opened) {
    let Opened { mut rt, back } = opened;
    rt.state.prs_ui.comment.replace_text("demo draft");
    settle(&mut rt);
    rt.click("prs/connect");
    settle(&mut rt);
    rt.click("prs/confirm/confirm");
    settle(&mut rt);
    assert_eq!(rt.state.github.error, None);
    let live = rt.state.github.live.as_ref().unwrap();
    assert_eq!(live.selected, Some(42));
    assert_eq!(live.prs[0].files[0].path, "test.rs");
    assert_eq!(live.prs[0].comments[0].body, "Approved");
    assert!(rt.state.prs_ui.comment.text.is_empty());
    assert!(rt.find("sidebar").is_none());
    assert!(rt.find("prs/tools-tab").is_none());
    assert!(rt.find("prs/auto-merge").is_none());
    let last = || serde_json::from_str::<serde_json::Value>(&fs::read_to_string("last-body").unwrap()).unwrap();
    let request = || fs::read_to_string("last-request").unwrap().trim().to_owned();
    rt.click("prs/guided-review");
    settle(&mut rt);
    assert_eq!(rt.state.prs_ui.tab, PrTab::Guided);
    assert!(rt.state.review.is_none());
    assert!(rt.find("prs/collaboration").is_none());
    assert!(rt.find("prs/guided-review").is_none());
    rt.click("prs/mark");
    settle(&mut rt);
    rt.click("prs/files");
    settle(&mut rt);
    assert_eq!(rt.state.prs_ui.tab, PrTab::Files);
    assert!(guided_button::shows(&rt, "Review complete"));
    fs::write("changed", "").unwrap();
    rt.click("prs/refresh");
    settle(&mut rt);
    assert!(guided_button::shows(&rt, "Review new changes"));
    fs::remove_file("changed").unwrap();
    rt.click("prs/refresh");
    settle(&mut rt);
    ctrl(&mut rt, 'r', false);
    assert_eq!(rt.state.prs_ui.tab, PrTab::Guided);
    rt.click("prs/conversation");
    settle(&mut rt);
    fs::write("reject", "").unwrap();
    rt.update(|s, _| s.prs_ui.comment.replace_text("comment with @file"));
    settle(&mut rt);
    rt.click("prs/comment-button");
    settle(&mut rt);
    assert_eq!(rt.state.github.error.as_deref(), Some("Permission denied"));
    assert_eq!(rt.state.prs_ui.comment.text, "comment with @file");
    fs::remove_file("reject").unwrap();
    rt.click("prs/comment-button");
    settle(&mut rt);
    assert_eq!(request(), "POST repos/test/project/issues/42/comments");
    assert_eq!(last()["body"], "comment with @file");
    assert!(rt.state.prs_ui.comment.text.is_empty());
    for (kind, event) in [
        (ReviewKind::Approve, "APPROVE"),
        (ReviewKind::RequestChanges, "REQUEST_CHANGES"),
        (ReviewKind::Comment, "COMMENT"),
    ] {
        rt.update(|s, _| {
            s.prs_ui.review_kind = kind;
            s.prs_ui.review.replace_text("review");
        });
        settle(&mut rt);
        rt.click("prs/submit-review");
        settle(&mut rt);
        assert_eq!(request(), "POST repos/test/project/pulls/42/reviews");
        assert_eq!(last()["event"], event);
        assert_eq!(last()["commit_id"], "abc");
    }
    ctrl(&mut rt, 'r', false);
    assert_eq!(rt.state.prs_ui.tab, PrTab::Guided);
    rt.update(|s, _| {
        s.prs_ui.line_draft = Some(LineDraft {
            number: 42,
            file: "test.rs".into(),
            side: crate::guide::Side::Additions,
            start: 1,
            end: 1,
        });
        s.prs_ui.line_text.replace_text("line comment");
    });
    settle(&mut rt);
    rt.click("prs/line-composer/save");
    settle(&mut rt);
    assert_eq!(request(), "POST repos/test/project/pulls/42/comments");
    assert_eq!(last()["side"], "RIGHT");
    assert_eq!(last()["line"], 1);
    // Queue two notes without posting. A rejected review must retain both.
    for (side, body) in [(crate::guide::Side::Deletions, "old"), (crate::guide::Side::Additions, "new")] {
        rt.update(|s, _| {
            s.prs_ui.line_draft = Some(LineDraft {
                number: 42,
                file: "test.rs".into(),
                side,
                start: 1,
                end: 1,
            });
            s.prs_ui.line_text.replace_text(body);
        });
        settle(&mut rt);
        rt.click("prs/line-composer/queue");
        settle(&mut rt);
    }
    assert_eq!(last()["body"], "line comment");
    rt.click("prs/back");
    settle(&mut rt);
    assert_eq!(rt.state.prs_ui.tab, PrTab::Conversation);
    rt.click("sidebar/pending-reviews");
    settle(&mut rt);
    assert_eq!(rt.state.github.live.as_ref().unwrap().filter, crate::state::PrFilter::Pending);
    assert!(rt.find("prs/row/42").is_some());
    rt.click("prs/finish");
    settle(&mut rt);
    rt.update(|s, _| s.prs_ui.review.replace_text("Review both sides"));
    settle(&mut rt);
    fs::write("reject", "").unwrap();
    rt.click("prs/pending/confirm");
    settle(&mut rt);
    assert!(rt.find("prs/remove/1").is_some());
    fs::remove_file("reject").unwrap();
    rt.click("prs/pending/confirm");
    settle(&mut rt);
    assert_eq!(request(), "POST repos/test/project/pulls/42/reviews");
    assert_eq!(last()["event"], "COMMENT");
    assert_eq!(last()["comments"][0]["side"], "LEFT");
    assert_eq!(last()["comments"][1]["body"], "new");
    assert!(last()["comments"][0].get("commit_id").is_none());
    assert!(rt.find("prs/submit-review").is_some());
    let previous_request = request();
    fs::write("changed", "").unwrap();
    rt.click("prs/merge");
    settle(&mut rt);
    rt.click("prs/confirm/confirm");
    settle(&mut rt);
    assert!(rt.state.github.error.as_ref().unwrap().contains("changed"));
    assert_eq!(request(), previous_request);
    rt.click("prs/confirm/cancel");
    fs::remove_file("changed").unwrap();
    settle(&mut rt);
    for button in ["prs/merge", "prs/close", "prs/push", "prs/create"] {
        rt.click(button);
        settle(&mut rt);
        rt.click("prs/confirm/confirm");
        settle(&mut rt);
        assert_eq!(rt.state.github.error, None);
        match button {
            "prs/merge" => {
                assert_eq!(request(), "PUT repos/test/project/pulls/42/merge");
                assert_eq!(last()["merge_method"], "squash");
                assert_eq!(last()["sha"], "abc");
            }
            "prs/close" => {
                assert_eq!(request(), "PATCH repos/test/project/pulls/42");
                assert_eq!(last()["state"], "closed");
            }
            "prs/push" => assert!(Path::new("remote.git/refs/heads/topic/one").exists()),
            _ => {
                assert_eq!(request(), "POST repos/test/project/pulls");
                assert_eq!(last()["base"], "main");
                assert_eq!(last()["head"], "topic/one");
            }
        }
    }
    rt.click("prs/disconnect");
    settle(&mut rt);
    assert!(rt.state.github.live.is_none());
    assert_eq!(rt.state.prs_ui.comment.text, "demo draft");
    back(&rt);
}

/// The child process supplies both GitHub CLI and origin fixtures.
fn local_create_stops_at_confirmation() {
    let repo = crate::local::fixture::Repo::new();
    repo.git(&["commit", "--allow-empty", "-m", "Base"]);
    repo.git(&["switch", "-c", "fix/check-out"]);
    let mut rt = crate::local::tests::open_local(&repo);
    crate::local::tests::click(&mut rt, "sidebar/prs");
    crate::local::tests::click(&mut rt, "prs/create");
    assert!(rt.find("prs/folder").is_some());
    rt.click("prs/confirm/confirm");
    settle(&mut rt);
    assert_eq!(rt.state.github.error, None);
    assert!(rt.find("prs/title").is_some());
    assert_eq!(rt.state.github.title.text, "check out");
    assert_eq!(rt.state.github.base.text, "main");
    rt.click("prs/confirm/cancel");
    settle(&mut rt);
    rt.click("prs/disconnect");
    settle(&mut rt);
    assert!(rt.state.is_local());
    assert!(rt.state.github.live.is_none());
    rt.click("prs/create");
    settle(&mut rt);
    repo.git(&["switch", "--detach"]);
    rt.click("prs/confirm/confirm");
    settle(&mut rt);
    assert!(rt.state.github.error.is_some());
    assert!(rt.find("prs/folder").is_some());
    rt.click("prs/confirm/cancel");
    settle(&mut rt);
    rt.click("prs/filter/mine");
    settle(&mut rt);
    rt.click("prs/connect");
    settle(&mut rt);
    rt.click("prs/confirm/confirm");
    settle(&mut rt);
    assert_eq!(rt.state.github.live.as_ref().unwrap().filter, crate::state::PrFilter::Yours);
    assert!(!Path::new("last-request").exists());
    assert_eq!(repo.git(&["status", "--porcelain"]), "");
}
