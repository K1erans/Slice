//! Isolate CLI fixtures in a child test process so other tests keep their PATH.
//! Git pushes and fetches go only to a temporary bare repository. No network or auth required.
//!
//! The fixture `gh` answers REST calls for PR #42 and GraphQL from `gql/<OperationName>.json`
//! in the fixture directory (`@SHA@` becomes the head sha: `abc`, or `def` once a file
//! `changed` exists). A mutation appends `GRAPHQL <field>` to `graphql-log` and its body to
//! `graphql-bodies`, and answers `gql/<field>.json` or `{"data":{}}`. A file `reject` makes
//! every write fail. Each call appends `<method> <endpoint>`, or `<GraphQL operation or mutation field>`, to `fixture-calls`.
//! While a file `hold-<operation>` exists, that query waits with the reply it already read.
//! A GET answers `rest/<endpoint, `/?=` as `_`>.json` when it exists. Lanes add tests in the submodules below with [`pair!`].
use super::*;
use crate::github;
use crate::views::pull_requests::{LineDraft, PrTab, ReviewKind};
use serde_json::{Value, json};
use std::{
    env, fs,
    os::unix::fs::PermissionsExt,
    path::Path,
    process::Command,
    time::{Duration, Instant},
};

/// Declares two tests running `body: fn(Opened)` in the fixture: `$local` with the checkout
/// opened locally (the demo connects it) and `$remote` with it opened as a remote repository.
macro_rules! pair {
    ($local:ident, $remote:ident, $body:expr) => {
        #[test]
        fn $local() {
            $crate::tests::github_inbox::variant(module_path!(), stringify!($local), false, $body);
        }
        #[test]
        fn $remote() {
            $crate::tests::github_inbox::variant(module_path!(), stringify!($remote), true, $body);
        }
    };
}

mod checks;
mod click_while_loading;
mod connect;
mod detail;
mod drafts;
mod history;
mod history_ui;
#[path = "guide_post.rs"]
mod guide_post;
#[path = "ai_ui_pr.rs"]
mod ai_ui_pr;
#[path = "guide_follow_up.rs"]
mod guide_follow_up;
#[path = "guide_memory.rs"]
mod guide_memory;
#[path = "guide_paired.rs"]
mod guide_paired;
#[path = "guide_pr.rs"]
mod guide_pr;
mod merged;
mod open;
mod threads;
mod after_write;
mod settle_opened;
mod wiki;
mod wiki_update;
#[path = "automations_work.rs"] mod automations_work;
#[path = "automations_engine.rs"] mod automations_engine;
#[path = "github_inbox/merge_save.rs"] mod merge_save;
#[path = "automations_ui.rs"]
mod automations_ui;
#[path = "github_inbox/merge_queue.rs"] mod merge_queue;
#[path = "github_inbox/editor_files.rs"] mod editor_files;
#[path = "github_inbox/merge_app_status.rs"] mod merge_app_status;
#[path = "github_inbox/review_settings.rs"] mod review_settings;
mod hidden;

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

/// One variant of a [`pair!`] test: in the child process, `body` runs on the opened
/// checkout; otherwise the child is started. `module` is the caller's `module_path!()`.
pub(super) fn variant(module: &str, name: &str, remote: bool, body: fn(Opened)) {
    if remote && let Some(server) = env::var_os("SLICE_INBOX_SERVER") {
        let ssh = crate::remote::test_sshd::FakeSsh::new();
        body(self::remote(&ssh, Path::new(&server)));
        return;
    }
    if !remote && env::var_os("SLICE_INBOX_FIXTURE").is_some() {
        body(demo());
        return;
    }
    let (_, below) = module.split_once("tests::github_inbox").expect("a test under tests::github_inbox");
    let test = match below.strip_prefix("::") {
        Some(module) => format!("{module}::{name}"),
        None => name.to_owned(),
    };
    let server = remote.then(crate::remote::test_sshd::server_binary);
    in_fixture(&test, server);
}

pair!(thread_actions_send_their_mutation, thread_actions_send_their_mutation_on_a_remote_repository, thread_actions);

/// Resolve, Reopen and Reply each send one GraphQL mutation naming the thread, then reload.
fn thread_actions(opened: Opened) {
    let mut rt = opened.rt;
    connect(&mut rt);
    let live = rt.state.github.live.as_ref().unwrap();
    let pr = &live.prs[0];
    assert_eq!(pr.checks, crate::state::ChecksState::Failing);
    assert_eq!(pr.check_runs.len(), 2);
    assert_eq!(pr.threads[0].id, "PRRT_1");
    assert_eq!(pr.threads[0].comments[0].body, "Why new?");
    assert!(pr.comments.iter().all(|c| c.location.is_none()), "inline comments live in threads");
    let actions = [
        (github::Action::Resolve("PRRT_1".into()), "resolveReviewThread", "Thread resolved"),
        (github::Action::Reopen("PRRT_1".into()), "unresolveReviewThread", "Thread reopened"),
        (
            github::Action::Reply {
                thread: "PRRT_1".into(),
                body: "Because".into(),
            },
            "addPullRequestReviewThreadReply",
            "Reply posted",
        ),
    ];
    for (i, (action, field, toast)) in actions.into_iter().enumerate() {
        rt.update(|s, tx| crate::views::pull_requests::send(s, 42, action, tx));
        settle(&mut rt);
        assert_eq!(rt.state.github.error, None);
        assert_eq!(graphql_log().len(), i + 1);
        assert_eq!(graphql_log()[i], format!("GRAPHQL {field}"));
        assert_eq!(last_graphql()["variables"]["thread"], "PRRT_1");
        assert!(rt.state.toasts.iter().any(|t| t.message == toast), "{toast}");
        assert!(rt.state.github.live.as_ref().unwrap().sha.is_some(), "the PR reloaded");
    }
    assert_eq!(last_graphql()["variables"]["body"], "Because");
    fs::write("reject", "").unwrap();
    rt.update(|s, tx| crate::views::pull_requests::send(s, 42, github::Action::Resolve("PRRT_1".into()), tx));
    settle(&mut rt);
    fs::remove_file("reject").unwrap();
    assert_eq!(rt.state.github.error.as_deref(), Some("Permission denied"));
}

/// Runs `test` (its path under `tests::github_inbox`) again in a child process whose PATH
/// starts with fixture `git` and `gh` scripts, inside a checkout that pushes to and fetches
/// from a temporary bare repository.
fn in_fixture(test: &str, server: Option<&Path>) {
    let dir = env::temp_dir().join(format!("slice-pr-test-{}-{}", std::process::id(), test.replace("::", "-")));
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
    test "$4" = --recurse-submodules=no
    test "$5" = --
    test "$6" = https://github.com/test/project.git
    exec /usr/bin/git push "$2" "$3" "$4" -- ./remote.git "$7" ;;
  fetch)
    shift
    n=$#
    for a in "$@"; do
      case "$a" in origin|https://github.com/test/project.git) a=./remote.git ;; esac
      set -- "$@" "$a"
    done
    shift "$n"
    exec /usr/bin/git fetch "$@" ;;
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
sha=abc
if test -f changed; then sha=def; fi
if test "$endpoint" = graphql; then
    test "$method $7 $8" = "POST --input -"
    # One body file per call: the app can have two GraphQL calls in flight at once.
    body="graphql-body.$$"
    cat > "$body"
    trap 'rm -f "$body"' EXIT
    if grep -q '"query":"mutation' "$body"; then
        field=$(sed -n 's/.*"query":"mutation[^{]*{ *\([A-Za-z]*\).*/\1/p' "$body")
        echo "$field" >> fixture-calls
        echo "GRAPHQL $field" >> graphql-log
        printf '%s\n' "$(cat "$body")" >> graphql-bodies
        if test -f reject; then echo "Permission denied" >&2; exit 1; fi
        if test -f "gql/$field.json"; then cat "gql/$field.json"; else echo '{"data":{}}'; fi
    else
        op=$(sed -n 's/.*"query":"query \([A-Za-z]*\).*/\1/p' "$body")
        echo "$op" >> fixture-calls
        # Reads of what merged are logged, and gql/<op>.next/ holds replies for its next calls, each used once.
        case "$op" in Merged*) printf '%s\n' "$(cat "$body")" >> graphql-merged ;; esac
        next=$(ls "gql/$op.next" 2>/dev/null | head -n 1)
        if test -n "$next"; then cat "gql/$op.next/$next"; rm "gql/$op.next/$next"; exit; fi
        if ! test -f "gql/$op.json"; then echo "No fixture reply gql/$op.json" >&2; exit 1; fi
        # gql/<operation>.<n>.json, if there, answers for PR n alone.
        one="gql/$op.$(sed -n 's/.*"n":\([0-9]*\).*/\1/p' "$body").json"
        if ! test -f "$one"; then one="gql/$op.json"; fi
        reply=$(sed "s/@SHA@/$sha/g" "$one")
        while test -f "hold-$op"; do sleep 0.02; done
        printf '%s\n' "$reply"
    fi
    exit
fi
echo "$method $endpoint" >> fixture-calls
if test "$method" != GET; then
    test "$7 $8" = "--input -"
    cat > last-body
    echo "$method $endpoint" > last-request
    echo "$method $endpoint" >> requests
    cat last-body >> request-bodies
    echo >> request-bodies
    if test -f reject; then echo "Permission denied" >&2; exit 1; fi
    # A test's own reply to one write: reply/<METHOD_endpoint, with " /?=" as _>.json, or .err to fail with its text.
    reply="reply/$(echo "$method $endpoint" | tr ' /?=' '____')"
    if test -f "$reply.err"; then cat "$reply.err" >&2; exit 1; fi
    if test -f "$reply.json"; then sed "s/@SHA@/$sha/g" "$reply.json"; exit; fi
    case "$endpoint" in
      */merge) echo '{"merged":true}' ;;
      */pulls) echo '{"number":43}' ;;
      */pulls/42) echo '{"state":"closed"}' ;;
      *) echo '{}' ;;
    esac
    exit
fi
rest="rest/$(echo "$endpoint" | tr '/?=' '___').json"
# rest/<endpoint>.err fails the read with its text (a 404 is "gh: Not Found (HTTP 404)").
if test -f "${rest%.json}.err"; then cat "${rest%.json}.err" >&2; exit 1; fi
if test -f "$rest"; then sed "s/@SHA@/$sha/g" "$rest"; exit; fi
pr='{"number":42,"user":{"login":"sam"},"title":"Example","state":"open","requested_reviewers":[{"login":"tester"}],"head":{"ref":"feature","sha":"'$sha'"},"base":{"ref":"main"},"changed_files":1}'
case "$endpoint" in
  user) echo '{"login":"tester"}' ;;
  repos/test/project) echo '{"full_name":"test/project","default_branch":"main","allow_merge_commit":false}' ;;
  */pulls/42) echo "$pr" ;;
  */files\?per_page=100) printf '%s\n' '[[{"filename":"test.rs","patch":"@@ -1 +1 @@\n-old\n+new"}]]' ;;
  */reviews\?per_page=100) echo '[[{"user":{"login":"alex"},"state":"APPROVED"}]]' ;;
  */comments\?per_page=100) echo '[[]]' ;;
  */git/ref/heads/topic/one) echo '{"object":{"sha":"'$(/usr/bin/git rev-parse HEAD)'"}}' ;;
  # No review settings file unless a test writes rest/<its endpoint>.json.
  */contents/.github/slice-review.yml\?ref=*) echo "gh: Not Found (HTTP 404)" >&2; exit 1 ;;
  *) echo "Unexpected endpoint $endpoint" >&2; exit 1 ;;
esac
"#,
    );
    fs::create_dir(dir.join("gql")).unwrap();
    for (name, reply) in [("PullRequests", list_reply()), ("PullRequest", detail_reply())] {
        fs::write(dir.join(format!("gql/{name}.json")), reply.to_string()).unwrap();
    }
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
    // A fake `gh` the child started can still be writing here for a moment.
    let removed = (0..100).any(|_| {
        fs::remove_dir_all(&dir).is_ok() || {
            std::thread::sleep(Duration::from_millis(20));
            false
        }
    });
    assert!(result.unwrap().success());
    assert!(removed, "{} could not be removed", dir.display());
}

/// PR #42 as the list query returns it: requested from `tester`, one optional check failing.
fn pr_42() -> Value {
    json!({
        "number": 42, "title": "Example", "body": "", "createdAt": "2026-12-01T10:00:00Z",
        "state": "OPEN", "isDraft": false, "isCrossRepository": false,
        "headRefName": "feature", "headRefOid": "@SHA@", "baseRefName": "main",
        "additions": 1, "deletions": 1, "author": {"login": "sam"},
        "reviewRequests": {"nodes": [{"requestedReviewer": {"__typename": "User", "login": "tester"}}]},
        "labels": {"nodes": [{"name": "backend"}]},
        "reviewDecision": "APPROVED", "mergeable": "MERGEABLE", "mergeStateStatus": "UNSTABLE",
    })
}

fn list_reply() -> Value {
    let mut pr = pr_42();
    pr["commits"] = json!({"nodes": [{"commit": {"statusCheckRollup": {"state": "FAILURE"}}}]});
    json!({"data": {"repository": {"pullRequests": {"nodes": [pr]}}}})
}

/// PR #42 in detail: a required passing `build`, an optional failing `lint`, alex's approval
/// and one open thread `PRRT_1` on test.rs line 1.
fn detail_reply() -> Value {
    let mut pr = pr_42();
    pr["changedFiles"] = json!(1);
    pr["latestOpinionatedReviews"] = json!({"nodes": [{"author": {"login": "alex"}, "state": "APPROVED"}]});
    pr["commits"] = json!({"nodes": [{"commit": {"statusCheckRollup": {"state": "FAILURE", "contexts": {"nodes": [
        {"__typename": "CheckRun", "name": "build", "status": "COMPLETED", "conclusion": "SUCCESS",
         "detailsUrl": "https://github.com/test/project/actions/runs/1", "isRequired": true},
        {"__typename": "CheckRun", "name": "lint", "status": "COMPLETED", "conclusion": "FAILURE",
         "detailsUrl": "https://github.com/test/project/actions/runs/2", "isRequired": false},
    ]}}}}]});
    pr["reviewThreads"] = json!({"nodes": [{
        "id": "PRRT_1", "isResolved": false, "isOutdated": false, "path": "test.rs", "line": 1, "originalLine": 1,
        "comments": {"nodes": [{"author": {"__typename": "User", "login": "alex"}, "body": "Why new?",
            "createdAt": "2026-12-01T11:00:00Z", "diffHunk": "@@ -1 +1 @@\n-old\n+new"}]},
    }]});
    json!({"data": {"repository": {"pullRequest": pr}}})
}

/// Writes the fixture's reply to GraphQL operation or mutation field `name`.
pub(super) fn gql(name: &str, reply: Value) {
    fs::create_dir_all("gql").unwrap();
    fs::write(format!("gql/{name}.json"), reply.to_string()).unwrap();
}

/// `GRAPHQL <mutation field>` for each mutation sent so far.
pub(super) fn graphql_log() -> Vec<String> {
    fs::read_to_string("graphql-log").unwrap_or_default().lines().map(String::from).collect()
}

/// The body (`query` and `variables`) of the last mutation sent.
pub(super) fn last_graphql() -> Value {
    let bodies = fs::read_to_string("graphql-bodies").expect("no mutation was sent");
    serde_json::from_str(bodies.lines().last().unwrap()).unwrap()
}

/// Connects the opened checkout (Connect, then confirm) and waits for PR #42's detail.
pub(super) fn connect(rt: &mut Runtime<State>) {
    rt.click("prs/connect");
    settle(rt);
    rt.click("prs/confirm/confirm");
    settle(rt);
    assert_eq!(rt.state.github.error, None);
    let live = rt.state.github.live.as_ref().unwrap();
    assert_eq!(live.selected, Some(42));
    assert!(live.sha.is_some(), "the detail is loaded");
}

pub(super) fn settle(rt: &mut Runtime<State>) {
    let until = Instant::now() + Duration::from_secs(60);
    run(rt, 0.15);
    while rt.state.github.busy() || rt.state.autowiki.busy() {
        assert!(Instant::now() < until, "stuck waiting for {:?}", rt.state.github.progress);
        std::thread::sleep(Duration::from_millis(5));
        // About the time that passed, so a slow reply doesn't outlast the toast it shows.
        rt.frame(0.005);
    }
    run(rt, 0.15);
}

/// Where the inbox connects from, and how its page looks once disconnected.
pub(super) struct Opened {
    pub(super) rt: Runtime<State>,
    /// Checks the state `prs/disconnect` returns to.
    pub(super) back: fn(&Runtime<State>),
}

/// The demo, connecting the folder the dialog suggests: the fixture checkout.
pub(super) fn demo() -> Opened {
    let mut rt = app();
    rt.state.open_pull_request(1482);
    Opened {
        rt,
        back: |rt| assert_eq!(rt.state.selected_pr, Some(1482)),
    }
}

/// The fixture checkout opened as a remote repository through `ssh`.
pub(super) fn remote(ssh: &crate::remote::test_sshd::FakeSsh, server: &Path) -> Opened {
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
    assert_eq!(live.prs[0].comments[0].verdict, Some(crate::state::Verdict::Approved));
    assert!(rt.state.prs_ui.comment.text.is_empty());
    assert!(rt.find("sidebar").is_none());
    assert!(rt.find("prs/tools-tab").is_some(), "Review tools on a connected PR");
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
    rt.update(|s, tx| {
        s.prs_ui.comment.replace_text("comment with @file");
        tx.scroll_into_view("prs/comment-button");
    });
    settle(&mut rt);
    rt.click("prs/comment-button");
    settle(&mut rt);
    assert_eq!(rt.state.github.error.as_deref(), Some("Permission denied"));
    assert_eq!(rt.state.prs_ui.comment.text, "comment with @file");
    fs::remove_file("reject").unwrap();
    rt.update(|_, tx| tx.scroll_into_view("prs/comment-button"));
    settle(&mut rt);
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

#[test]
fn connectors_survive_a_switch_to_the_demo() {
    variant(module_path!(), "connectors_survive_a_switch_to_the_demo", false, |_| {
        use crate::state::{Route, SettingsTab};
        let saved = || -> Vec<String> {
            let list: Value = serde_json::from_slice(&fs::read("connectors.json").unwrap()).unwrap();
            list.as_array().unwrap().iter().map(|c| c["name"].as_str().unwrap().to_owned()).collect()
        };
        let repo = crate::local::fixture::Repo::new();
        // A real start (State::new reads the config folder), then a local repository.
        let mut rt = crate::local::tests::open_local(&repo);
        rt.update(|s, _| s.navigate(Route::Settings(SettingsTab::Connectors)));
        settle(&mut rt);
        rt.click("settings/connectors/template/0");
        settle(&mut rt);
        assert_eq!(saved(), ["Claude Code"], "setup: saved");
        rt.update(|s, tx| crate::local::select(s, 0, tx));
        settle(&mut rt);
        assert!(!rt.state.is_local());
        let shown: Vec<String> = rt.state.connectors.list.iter().map(|c| c.name.clone()).collect();
        rt.update(|s, _| s.navigate(Route::Settings(SettingsTab::Connectors)));
        settle(&mut rt);
        rt.click("settings/connectors/template/1");
        settle(&mut rt);
        assert_eq!(
            (shown, saved()),
            (vec!["Claude Code".to_owned()], vec!["Claude Code".to_owned(), "Codex".to_owned()]),
            "in the demo, then on disk after adding Codex there"
        );
    });
}
