//! `slice-merge run` as a process, against the fake GitHub: it merges a Ready docs pull request on its own, and
//! refuses to start with a key other users can read.

#[path = "../src/testing/fake_github.rs"]
mod fake_github;

use base64::Engine;
use fake_github::{FakeGithub, Response};
use serde_json::json;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

const RULES: &str = "version: 1\nrules:\n  - name: Docs\n    mode: automatic\n    merge_method: squash\n    approvals: 0\n    when:\n      only_touches: [\"docs/**\"]\n";

fn new_key() -> String {
    let out = Command::new("openssl")
        .args(["genrsa", "-traditional", "2048"])
        .output()
        .expect("openssl makes the test key");
    assert!(out.status.success(), "openssl genrsa failed");
    String::from_utf8(out.stdout).expect("PEM is text")
}

/// Writes the key (with `mode`) and a config polling `api_url` every second into `dir`; returns the config's path.
fn setup(dir: &Path, mode: u32, api_url: &str) -> PathBuf {
    let key_path = dir.join("app.pem");
    std::fs::write(&key_path, new_key()).unwrap();
    std::fs::set_permissions(&key_path, std::fs::Permissions::from_mode(mode)).unwrap();
    let config = dir.join("config.json");
    let body = json!({
        "app_id": 7,
        "key_path": key_path,
        "state_dir": dir.join("state"),
        "interval_secs": 1,
        "api_url": api_url,
    });
    std::fs::write(&config, body.to_string()).unwrap();
    config
}

fn start(config: &Path) -> Child {
    Command::new(env!("CARGO_BIN_EXE_slice-merge"))
        .arg("--config")
        .arg(config)
        .arg("run")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("start slice-merge")
}

/// One installation holding `o/r`, whose pull request 1 only touches docs.
fn fake() -> FakeGithub {
    let fake = FakeGithub::start();
    fake.route("GET", "/app", 200, json!({"slug": "slice-merge"}));
    fake.route(
        "GET",
        "/app/installations",
        200,
        json!([{"id": 1, "account": {"login": "o"}}]),
    );
    fake.route(
        "POST",
        "/app/installations/1/access_tokens",
        201,
        json!({"token": "ghs_secret", "expires_at": "2099-01-01T00:00:00Z"}),
    );
    fake.route(
        "GET",
        "/installation/repositories",
        200,
        json!({"total_count": 1, "repositories": [{"full_name": "o/r"}]}),
    );
    fake.route("GET", "/repos/o/r", 200, json!({"default_branch": "main"}));
    let rules = base64::engine::general_purpose::STANDARD.encode(RULES);
    fake.route(
        "GET",
        "/repos/o/r/contents/.github/slice-merge.yml?ref=main",
        200,
        json!({"type": "file", "encoding": "base64", "size": RULES.len(), "content": rules}),
    );
    fake.route(
        "GET",
        "/repos/o/r/pulls",
        200,
        json!([{"number": 1, "head": {"sha": "h1"}}]),
    );
    fake.route(
        "GET",
        "/repos/o/r/pulls/1",
        200,
        json!({
            "number": 1, "state": "open", "draft": false,
            "user": {"login": "ann"}, "body": "", "labels": [],
            "base": {"ref": "main", "sha": "b0", "repo": {"full_name": "o/r"}},
            "head": {"ref": "ann/docs", "sha": "h1", "repo": {"full_name": "o/r"}},
            "mergeable_state": "clean",
        }),
    );
    fake.route("GET", "/repos/o/r/pulls/1/reviews", 200, json!([]));
    fake.route(
        "GET",
        "/repos/o/r/compare/b0...h1",
        200,
        json!({"files": [{"filename": "docs/a.md", "status": "modified", "additions": 1, "deletions": 1, "patch": "@@ -1 +1 @@\n-a\n+b"}]}),
    );
    fake.route("GET", "/repos/o/r/issues/1/comments", 200, json!([]));
    fake.route(
        "GET",
        "/repos/o/r/commits/h1/check-runs",
        200,
        json!({"total_count": 0, "check_runs": []}),
    );
    fake.route("GET", "/repos/o/r/commits/h1/statuses", 200, json!([]));
    fake.route(
        "GET",
        "/repos/o/r/commits/h1/check-suites",
        200,
        json!({"total_count": 1, "check_suites": [{"id": 1, "created_at": "2026-12-19T00:00:00Z"}]}),
    );
    fake.route_with("POST", "/graphql", |_| {
        Response::json(
            200,
            json!({"data": {"repository": {
                "pullRequest": {
                    "reviewDecision": null,
                    "reviewThreads": {"nodes": [], "pageInfo": {"hasNextPage": false}},
                    "reviews": {"nodes": []},
                    "timelineItems": {"nodes": []},
                },
                "object": {"statusCheckRollup": null},
            }}}),
        )
    });
    fake.route("POST", "/repos/o/r/check-runs", 201, json!({"id": 900}));
    fake.route(
        "PUT",
        "/repos/o/r/pulls/1/merge",
        200,
        json!({"merged": true}),
    );
    fake
}

#[test]
fn run_merges_a_ready_pull_request_with_the_head_pinned() {
    let fake = fake();
    let dir = tempfile::tempdir().unwrap();
    let config = setup(dir.path(), 0o600, &fake.url);
    let mut child = start(&config);
    let deadline = Instant::now() + Duration::from_secs(20);
    let merged = loop {
        let merges = fake.requests_to("PUT", "/repos/o/r/pulls/1/merge");
        if !merges.is_empty() {
            break Some(merges[0].json());
        }
        if Instant::now() > deadline || child.try_wait().ok().flatten().is_some() {
            break None;
        }
        std::thread::sleep(Duration::from_millis(100));
    };
    let _ = child.kill();
    let _ = child.wait();
    assert_eq!(
        merged,
        Some(json!({"sha": "h1", "merge_method": "squash"})),
        "the merge PUT arrived"
    );
}

#[test]
fn run_refuses_a_key_others_can_read() {
    let fake = fake();
    let dir = tempfile::tempdir().unwrap();
    let config = setup(dir.path(), 0o644, &fake.url);
    let out = Command::new(env!("CARGO_BIN_EXE_slice-merge"))
        .arg("--config")
        .arg(&config)
        .arg("run")
        .output()
        .expect("run slice-merge");
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("chmod 600"), "{stderr}");
    assert!(fake.requests().is_empty(), "nothing was sent to GitHub");
}
