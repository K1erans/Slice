use super::*;
use crate::testing::{FakeGithub, Response, config, private_file};
use base64::Engine;
use serde_json::{Value, json};
use slice_core::rules::{ChunkScore, JevState, ReviewSettings};
use std::path::Path;
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

const REPO: &str = "o/r";
const HEAD: &str = "abc123";
const BASE: &str = "base99";
const KEY: &str = "ts_test-key.1";

/// A fake GitHub that is also the stand-in Jev: every chunk scores 0.9 unless its code holds `low`, then 0.2.
fn fake() -> FakeGithub {
    let gh = FakeGithub::start();
    gh.route_with("POST", "/v1/systemone", |req| {
        let code = req.json()["state"]["code"]
            .as_str()
            .unwrap_or("")
            .to_string();
        let score = if code.contains("low") { 0.2 } else { 0.9 };
        Response::json(200, json!({"answers": {"q0": {"noul": score}}}))
    });
    gh
}

fn serve_file(gh: &FakeGithub, path: &str, text: &str) {
    let content = base64::engine::general_purpose::STANDARD.encode(text);
    // GitHub wraps its base64 at 60 columns.
    let wrapped: Vec<String> = content
        .as_bytes()
        .chunks(60)
        .map(|c| String::from_utf8_lossy(c).into_owned())
        .collect();
    gh.route(
        "GET",
        &format!("/repos/{REPO}/contents/{}?ref={HEAD}", read::encode(path, true)),
        200,
        json!({"type": "file", "encoding": "base64", "content": wrapped.join("\n")}),
    );
}

struct Rig {
    gh: FakeGithub,
    dir: tempfile::TempDir,
}

impl Rig {
    fn new() -> Rig {
        Rig {
            gh: fake(),
            dir: tempfile::tempdir().expect("temp dir"),
        }
    }

    fn config(&self, key: Option<&str>) -> Config {
        let mut c = config(self.dir.path(), &self.gh.url);
        c.jev_url = self.gh.url.clone();
        c.jev_key_path = key.map(|k| private_file(self.dir.path(), "jev-key", k));
        c
    }

    fn start(&self, key: Option<&str>) -> (JevServer, Receiver<Wake>) {
        let (tx, rx) = channel();
        let github = Arc::new(Github::new(&self.gh.url));
        (JevServer::start(&self.config(key), github, tx), rx)
    }

    fn jev_calls(&self) -> usize {
        self.gh.requests_to("POST", "/v1/systemone").len()
    }
}

fn token() -> Token {
    Token::new("ghs_secret", i64::MAX)
}

fn patch(path: &str, diff: Option<&str>) -> FilePatch {
    FilePatch {
        path: path.to_string(),
        previous: None,
        patch: diff.map(str::to_string),
    }
}

fn statements(list: &[&str]) -> Vec<String> {
    list.iter().map(|s| s.to_string()).collect()
}

fn results(server: &JevServer, statements: &[String], patches: &[FilePatch]) -> Vec<JevResult> {
    results_with(server, statements, patches, &ReviewSettings::default())
}

fn results_with(
    server: &JevServer,
    statements: &[String],
    patches: &[FilePatch],
    settings: &ReviewSettings,
) -> Vec<JevResult> {
    let token = token();
    server.results(&JevJob {
        repo: REPO,
        head: HEAD,
        base: BASE,
        token: &token,
        statements,
        patches,
        settings,
    })
}

fn wait_wake(rx: &Receiver<Wake>) {
    assert_eq!(
        rx.recv_timeout(Duration::from_secs(10)),
        Ok(Wake::Repo(REPO.into())),
        "the worker wakes the poller for the repository"
    );
}

fn states(results: &[JevResult]) -> Vec<JevState> {
    results.iter().map(|r| r.state.clone()).collect()
}

fn scored(chunks: &[(&str, f64)]) -> JevState {
    JevState::Scored(
        chunks
            .iter()
            .map(|(chunk, score)| ChunkScore {
                chunk: chunk.to_string(),
                score: *score,
            })
            .collect(),
    )
}

const A_RS: &str = "fn one() {\n    1\n}\n\nfn two() {\n    low()\n}\n";
/// Adds line 2 (in `one`) and line 6 (in `two`).
const A_PATCH: &str = "@@ -1,3 +1,3 @@\n fn one() {\n-    0\n+    1\n }\n@@ -4,3 +4,3 @@\n \n fn two() {\n+    low()\n }";

#[test]
fn first_call_is_pending_then_a_wake_then_scores() {
    let rig = Rig::new();
    serve_file(&rig.gh, "src/a.rs", A_RS);
    let (server, rx) = rig.start(Some(KEY));
    let stmts = statements(&["is correct"]);
    let patches = [patch("src/a.rs", Some(A_PATCH))];

    let first = results(&server, &stmts, &patches);
    assert_eq!(first.len(), 1);
    assert_eq!(first[0].statement, "is correct");
    assert_eq!(first[0].state, JevState::Pending);

    wait_wake(&rx);
    let second = results(&server, &stmts, &patches);
    assert_eq!(
        states(&second),
        vec![scored(&[("src/a.rs:1-3", 0.9), ("src/a.rs:5-7", 0.2)])]
    );
    assert_eq!(rig.jev_calls(), 2);

    let call = &rig.gh.requests_to("POST", "/v1/systemone")[0];
    assert_eq!(
        call.header("authorization"),
        Some(format!("Bearer {KEY}").as_str())
    );
    let body = call.json();
    assert_eq!(body["model"], MODEL);
    assert_eq!(body["state"]["path"], "");
    assert_eq!(body["questions"]["q0"]["type"], "noul");
    assert_eq!(
        body["questions"]["q0"]["instructions"],
        "The `code` is correct"
    );
    let contents = rig.gh.requests_to("GET", "/repos/o/r/contents/src/a.rs");
    assert_eq!(
        contents[0].header("authorization"),
        Some("token ghs_secret")
    );
}

#[test]
fn scores_survive_a_restart_without_calling_jev_again() {
    let rig = Rig::new();
    serve_file(&rig.gh, "src/a.rs", A_RS);
    let stmts = statements(&["is correct"]);
    let patches = [patch("src/a.rs", Some(A_PATCH))];
    {
        let (server, rx) = rig.start(Some(KEY));
        results(&server, &stmts, &patches);
        wait_wake(&rx);
    }
    assert_eq!(rig.jev_calls(), 2);
    let cache = rig.dir.path().join("state/jev-cache.json");
    let mode = std::fs::metadata(&cache)
        .expect("cache saved")
        .permissions();
    use std::os::unix::fs::PermissionsExt;
    assert_eq!(mode.mode() & 0o777, 0o600);
    let saved: Value = serde_json::from_str(&std::fs::read_to_string(&cache).unwrap()).unwrap();
    assert_eq!(saved.as_object().map(|o| o.len()), Some(2));
    assert!(
        !std::fs::read_to_string(&cache).unwrap().contains(KEY),
        "the key never lands in the cache"
    );

    let (server, rx) = rig.start(Some(KEY));
    let mut got = results(&server, &stmts, &patches);
    if got[0].state == JevState::Pending {
        wait_wake(&rx);
        got = results(&server, &stmts, &patches);
    }
    assert_eq!(
        states(&got),
        vec![scored(&[("src/a.rs:1-3", 0.9), ("src/a.rs:5-7", 0.2)])]
    );
    assert_eq!(rig.jev_calls(), 2, "the restart paid for nothing");
}

#[test]
fn no_usable_key_is_not_set_up() {
    let rig = Rig::new();
    serve_file(&rig.gh, "src/a.rs", A_RS);
    let stmts = statements(&["is correct", "is fast"]);
    let patches = [patch("src/a.rs", Some(A_PATCH))];
    let not_set_up = vec![JevState::Unavailable(NOT_SET_UP.into()); 2];

    // No key configured.
    let (server, _rx) = rig.start(None);
    assert_eq!(states(&results(&server, &stmts, &patches)), not_set_up);

    // A key that isn't one: spaces, quotes, empty.
    for bad in ["two words", "quo\"te", "", "  \n"] {
        let (server, _rx) = rig.start(Some(bad));
        assert_eq!(
            states(&results(&server, &stmts, &patches)),
            not_set_up,
            "{bad:?}"
        );
    }

    // A key file others can read.
    let mut cfg = rig.config(Some(KEY));
    use std::os::unix::fs::PermissionsExt;
    let path = cfg.jev_key_path.clone().unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
    let (tx, _rx) = channel();
    let server = JevServer::start(&cfg, Arc::new(Github::new(&rig.gh.url)), tx.clone());
    assert_eq!(states(&results(&server, &stmts, &patches)), not_set_up);

    // A key file that isn't there.
    cfg.jev_key_path = Some(rig.dir.path().join("missing"));
    let server = JevServer::start(&cfg, Arc::new(Github::new(&rig.gh.url)), tx);
    assert_eq!(states(&results(&server, &stmts, &patches)), not_set_up);

    std::thread::sleep(Duration::from_millis(100));
    assert!(
        rig.gh.requests().is_empty(),
        "nothing is fetched without a key"
    );
}

#[test]
fn a_key_with_a_trailing_newline_works() {
    let rig = Rig::new();
    serve_file(&rig.gh, "src/a.rs", A_RS);
    let (server, rx) = rig.start(Some(&format!("  {KEY}\n")));
    let stmts = statements(&["is correct"]);
    let patches = [patch("src/a.rs", Some(A_PATCH))];
    results(&server, &stmts, &patches);
    wait_wake(&rx);
    assert!(matches!(
        results(&server, &stmts, &patches)[0].state,
        JevState::Scored(_)
    ));
    let call = &rig.gh.requests_to("POST", "/v1/systemone")[0];
    assert_eq!(
        call.header("authorization"),
        Some(format!("Bearer {KEY}").as_str())
    );
}

#[test]
fn a_refused_key_makes_every_later_result_unavailable() {
    let rig = Rig::new();
    serve_file(&rig.gh, "src/a.rs", A_RS);
    rig.gh.route_with("POST", "/v1/systemone", |_| {
        Response::json(401, json!({"message": "bad key"}))
    });
    let (server, rx) = rig.start(Some(KEY));
    let stmts = statements(&["is correct", "is fast"]);
    let patches = [patch("src/a.rs", Some(A_PATCH))];
    assert_eq!(
        states(&results(&server, &stmts, &patches)),
        vec![JevState::Pending; 2]
    );
    wait_wake(&rx);
    let refused = vec![JevState::Unavailable("Jev refused the server's key".into()); 2];
    assert_eq!(states(&results(&server, &stmts, &patches)), refused);
    assert_eq!(rig.jev_calls(), 1, "no retry after a refusal");

    // Even once Jev would answer, the server stays refused until it restarts.
    rig.gh.route_with("POST", "/v1/systemone", |_| {
        Response::json(200, json!({"answers": {"q0": {"noul": 1.0}}}))
    });
    assert_eq!(states(&results(&server, &stmts, &patches)), refused);
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(rig.jev_calls(), 1);
}

#[test]
fn a_403_is_a_refusal_too() {
    let rig = Rig::new();
    serve_file(&rig.gh, "src/a.rs", A_RS);
    rig.gh
        .route_with("POST", "/v1/systemone", |_| Response::json(403, json!({})));
    let (server, rx) = rig.start(Some(KEY));
    let stmts = statements(&["is correct"]);
    let patches = [patch("src/a.rs", Some(A_PATCH))];
    results(&server, &stmts, &patches);
    wait_wake(&rx);
    assert_eq!(
        states(&results(&server, &stmts, &patches)),
        vec![JevState::Unavailable("Jev refused the server's key".into())]
    );
}

#[test]
fn a_5xx_is_retried_once() {
    let rig = Rig::new();
    serve_file(&rig.gh, "src/a.rs", "fn one() {\n    1\n}\n");
    let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let seen = calls.clone();
    rig.gh.route_with("POST", "/v1/systemone", move |_| {
        if seen.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 0 {
            Response::json(502, json!({}))
        } else {
            Response::json(200, json!({"answers": {"q0": {"noul": 0.75}}}))
        }
    });
    let (server, rx) = rig.start(Some(KEY));
    let stmts = statements(&["is correct"]);
    let patches = [patch(
        "src/a.rs",
        Some("@@ -0,0 +1,3 @@\n+fn one() {\n+    1\n+}"),
    )];
    results(&server, &stmts, &patches);
    wait_wake(&rx);
    assert_eq!(
        states(&results(&server, &stmts, &patches)),
        vec![scored(&[("src/a.rs:1-3", 0.75)])]
    );
    assert_eq!(rig.jev_calls(), 2);
}

/// Waits until Jev has had `n` calls; panics after 10 s.
fn until_calls(rig: &Rig, n: usize) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while rig.jev_calls() < n {
        assert!(
            Instant::now() < deadline,
            "Jev got {} calls, not {n}",
            rig.jev_calls()
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Lets every remembered Jev failure be tried again now, as if ten minutes had passed.
fn forget_failures(server: &JevServer) {
    let running = server.running.as_ref().expect("Jev is running");
    for at in lock(&running.shared.failed).values_mut() {
        *at = Instant::now();
    }
}

#[test]
fn a_failing_chunk_stays_pending_and_isnt_asked_again_for_ten_minutes() {
    let rig = Rig::new();
    serve_file(&rig.gh, "src/a.rs", "fn one() {\n    1\n}\n");
    rig.gh
        .route_with("POST", "/v1/systemone", |_| Response::json(422, json!({})));
    let (server, rx) = rig.start(Some(KEY));
    let stmts = statements(&["is correct"]);
    let patches = [patch(
        "src/a.rs",
        Some("@@ -0,0 +1,3 @@\n+fn one() {\n+    1\n+}"),
    )];
    results(&server, &stmts, &patches);
    until_calls(&rig, 1);
    // The file was read, which is news, so the worker woke the poller once.
    wait_wake(&rx);
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(rig.jev_calls(), 1, "a 4xx isn't retried at once");

    // Every poll asks again; none of them pays for another call while the failure is remembered.
    for _ in 0..5 {
        assert_eq!(
            states(&results(&server, &stmts, &patches)),
            vec![JevState::Pending]
        );
    }
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(rig.jev_calls(), 1);

    // Ten minutes on: tried again, and a reply that isn't a score in 0..=1 is a failure too.
    rig.gh.route_with("POST", "/v1/systemone", |_| {
        Response::json(200, json!({"answers": {"q0": {"noul": 1.5}}}))
    });
    forget_failures(&server);
    assert_eq!(
        states(&results(&server, &stmts, &patches)),
        vec![JevState::Pending]
    );
    until_calls(&rig, 2);
    std::thread::sleep(Duration::from_millis(200));
    results(&server, &stmts, &patches);
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(rig.jev_calls(), 2, "the bad reply is remembered too");

    // And once Jev answers, the score comes through.
    rig.gh.route_with("POST", "/v1/systemone", |_| {
        Response::json(200, json!({"answers": {"q0": {"noul": 0.5}}}))
    });
    forget_failures(&server);
    results(&server, &stmts, &patches);
    wait_wake(&rx);
    assert_eq!(
        states(&results(&server, &stmts, &patches)),
        vec![scored(&[("src/a.rs:1-3", 0.5)])]
    );
}

#[test]
fn a_5xx_after_its_retry_is_remembered_too() {
    let rig = Rig::new();
    serve_file(&rig.gh, "src/a.rs", "fn one() {\n    1\n}\n");
    rig.gh
        .route_with("POST", "/v1/systemone", |_| Response::json(500, json!({})));
    let (server, _rx) = rig.start(Some(KEY));
    let stmts = statements(&["is correct"]);
    let patches = [patch(
        "src/a.rs",
        Some("@@ -0,0 +1,3 @@\n+fn one() {\n+    1\n+}"),
    )];
    results(&server, &stmts, &patches);
    until_calls(&rig, 2);
    std::thread::sleep(Duration::from_millis(200));
    results(&server, &stmts, &patches);
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(
        rig.jev_calls(),
        2,
        "one retry, then nothing until the failure is old"
    );
}

#[test]
fn a_hunk_header_that_doesnt_parse_makes_its_file_unreadable() {
    let rig = Rig::new();
    let (server, _rx) = rig.start(Some(KEY));
    let stmts = statements(&["is correct"]);
    let patches = [patch(
        "src/a.rs",
        Some("@@ -1 +99999999999999999999999 @@\n+fn evil() {}"),
    )];
    let got = states(&results(&server, &stmts, &patches));
    assert!(got == [JevState::Unreadable("src/a.rs".into())], "{got:?}");
    assert_eq!(rig.jev_calls(), 0);
}

#[test]
fn a_lock_file_only_change_has_nothing_to_score() {
    let rig = Rig::new();
    let (server, rx) = rig.start(Some(KEY));
    let stmts = statements(&["is correct"]);
    let patches = [
        patch("Cargo.lock", Some("@@ -1,1 +1,1 @@\n-a\n+b")),
        patch("web/package-lock.json", None),
        // A rename with no line changed.
        patch("src/moved.rs", Some("")),
    ];
    assert_eq!(
        states(&results(&server, &stmts, &patches)),
        vec![JevState::Scored(vec![])]
    );
    std::thread::sleep(Duration::from_millis(100));
    assert!(rig.gh.requests().is_empty());
    assert!(rx.try_recv().is_err());
}

/// Waits for the worker, then the results once they aren't Pending.
fn settled(
    server: &JevServer,
    rx: &Receiver<Wake>,
    stmts: &[String],
    patches: &[FilePatch],
) -> Vec<JevResult> {
    let first = results(server, stmts, patches);
    if first.iter().all(|r| r.state != JevState::Pending) {
        return first;
    }
    let until = Instant::now() + Duration::from_secs(10);
    loop {
        let _ = rx.recv_timeout(Duration::from_millis(50));
        let now = results(server, stmts, patches);
        if now.iter().all(|r| r.state != JevState::Pending) || Instant::now() > until {
            return now;
        }
    }
}

#[test]
fn noise_named_code_is_read_like_any_other_file() {
    let rig = Rig::new();
    serve_file(&rig.gh, "web/app.min.js", "function low(){}\n");
    let (server, rx) = rig.start(Some(KEY));
    let stmts = statements(&["is correct"]);
    let patches = [patch(
        "web/app.min.js",
        Some("@@ -0,0 +1 @@\n+function low(){}"),
    )];
    assert_eq!(
        states(&settled(&server, &rx, &stmts, &patches)),
        vec![scored(&[("web/app.min.js:1-1", 0.2)])]
    );
    // One GitHub sends no diff for is unreadable, not skipped.
    let patches = [patch("web/app.js.map", None)];
    assert_eq!(
        states(&results(&server, &stmts, &patches)),
        vec![JevState::Unreadable("web/app.js.map".into())]
    );
}

/// Serves `path` at commit `at`.
fn serve_at(gh: &FakeGithub, path: &str, at: &str, text: &str) {
    let content = base64::engine::general_purpose::STANDARD.encode(text);
    gh.route(
        "GET",
        &format!("/repos/{REPO}/contents/{}?ref={at}", read::encode(path, true)),
        200,
        json!({"type": "file", "encoding": "base64", "content": content}),
    );
}

const GUARD_RS: &str =
    "fn serve(req: Req) {\n    check_auth(&req)?;\n    low(req)\n}\n\nfn other() {}\n";

#[test]
fn a_change_that_only_removes_lines_is_judged_by_what_it_removed() {
    let rig = Rig::new();
    serve_at(&rig.gh, "src/guard.rs", BASE, GUARD_RS);
    let (server, rx) = rig.start(Some(KEY));
    let stmts = statements(&["keeps every auth check"]);
    let patches = [patch(
        "src/guard.rs",
        Some("@@ -1,4 +1,3 @@\n fn serve(req: Req) {\n-    check_auth(&req)?;\n     low(req)\n }"),
    )];
    assert_eq!(
        states(&settled(&server, &rx, &stmts, &patches)),
        vec![scored(&[("src/guard.rs:1-4 (removed)", 0.2)])]
    );
    let sent = &rig.gh.requests_to("POST", "/v1/systemone")[0];
    assert!(
        sent.json()["state"]["code"]
            .as_str()
            .is_some_and(|c| c.contains("check_auth")),
        "Jev reads the removed line"
    );
    // The head's text isn't read: the file only lost lines.
    assert!(
        rig.gh
            .requests()
            .iter()
            .all(|r| !r.path.contains(&format!("ref={HEAD}")))
    );
}

#[test]
fn a_check_deleted_in_a_file_that_also_adds_code_is_judged_by_what_it_removed() {
    let rig = Rig::new();
    serve_at(&rig.gh, "src/guard.rs", BASE, GUARD_RS);
    serve_file(
        &rig.gh,
        "src/guard.rs",
        "fn serve(req: Req) {\n    low(req)\n}\n\nfn other() {}\n\nfn added() {}\n",
    );
    let (server, rx) = rig.start(Some(KEY));
    let stmts = statements(&["keeps every auth check"]);
    let patches = [patch(
        "src/guard.rs",
        Some(
            "@@ -1,6 +1,7 @@\n fn serve(req: Req) {\n-    check_auth(&req)?;\n     low(req)\n }\n \n fn other() {}\n\
             +\n+fn added() {}\n",
        ),
    )];
    assert_eq!(
        states(&settled(&server, &rx, &stmts, &patches)),
        vec![scored(&[
            ("src/guard.rs:7-7", 0.9),
            ("src/guard.rs:1-4 (removed)", 0.2)
        ])]
    );
    let sent = rig.gh.requests_to("POST", "/v1/systemone");
    assert!(
        sent.iter().any(|r| r.json()["state"]["code"]
            .as_str()
            .is_some_and(|c| c.contains("check_auth"))),
        "Jev reads the deleted check"
    );
}

#[test]
fn a_deleted_or_renamed_file_is_read_at_its_old_path() {
    let rig = Rig::new();
    serve_at(&rig.gh, "src/old_guard.rs", BASE, GUARD_RS);
    let (server, rx) = rig.start(Some(KEY));
    let stmts = statements(&["keeps every auth check"]);
    let renamed = FilePatch {
        path: "src/guard.rs".into(),
        previous: Some("src/old_guard.rs".into()),
        patch: Some("@@ -5,2 +5,0 @@\n-\n-fn other() {}".into()),
    };
    assert_eq!(
        states(&settled(&server, &rx, &stmts, &[renamed])),
        vec![scored(&[("src/old_guard.rs:6-6 (removed)", 0.9)])]
    );
}

#[test]
fn a_file_that_adds_lines_is_judged_by_them_alone() {
    let rig = Rig::new();
    serve_file(&rig.gh, "src/a.rs", A_RS);
    let (server, rx) = rig.start(Some(KEY));
    let stmts = statements(&["is correct"]);
    let patches = [patch("src/a.rs", Some(A_PATCH))];
    let got = settled(&server, &rx, &stmts, &patches);
    assert_eq!(
        states(&got),
        vec![scored(&[("src/a.rs:1-3", 0.9), ("src/a.rs:5-7", 0.2)])]
    );
    assert!(rig.gh.requests().iter().all(|r| !r.path.contains(BASE)));
}

#[test]
fn removed_lines_whose_old_text_is_gone_make_the_file_unreadable() {
    let rig = Rig::new();
    let (server, rx) = rig.start(Some(KEY));
    let stmts = statements(&["keeps every auth check"]);
    // No route: GitHub answers 404 for the old text.
    let patches = [patch(
        "src/gone.rs",
        Some("@@ -1,2 +0,0 @@\n-fn gone() {}\n-"),
    )];
    assert_eq!(
        states(&settled(&server, &rx, &stmts, &patches)),
        vec![JevState::Unreadable("src/gone.rs".into())]
    );
    assert_eq!(rig.jev_calls(), 0);
}

#[test]
fn removed_lines_that_are_all_blank_leave_nothing_to_read() {
    let rig = Rig::new();
    serve_at(&rig.gh, "src/a.rs", BASE, "fn a() {}\n\n\nfn b() {}\n");
    let (server, rx) = rig.start(Some(KEY));
    let stmts = statements(&["is correct"]);
    let patches = [patch("src/a.rs", Some("@@ -2,2 +2,1 @@\n \n-\n fn b() {}"))];
    assert_eq!(
        states(&settled(&server, &rx, &stmts, &patches)),
        vec![JevState::Scored(vec![])]
    );
    assert_eq!(rig.jev_calls(), 0);
}

#[test]
fn a_file_without_a_patch_cannot_be_judged() {
    let rig = Rig::new();
    serve_file(&rig.gh, "src/a.rs", A_RS);
    let (server, _rx) = rig.start(Some(KEY));
    let stmts = statements(&["is correct", "is fast"]);
    let patches = [
        patch("src/a.rs", Some(A_PATCH)),
        patch("img/logo.png", None),
    ];
    assert_eq!(
        states(&results(&server, &stmts, &patches)),
        vec![JevState::Unreadable("img/logo.png".into()); 2]
    );
}

#[test]
fn a_file_the_review_settings_skip_is_left_out_and_any_other_still_stops_jev() {
    let rig = Rig::new();
    serve_file(&rig.gh, "src/a.rs", A_RS);
    let (server, rx) = rig.start(Some(KEY));
    let stmts = statements(&["is correct"]);
    let skip_vendor = ReviewSettings {
        jev_skip: vec!["vendor/**".into()],
        ..ReviewSettings::default()
    };
    let skipped = [
        patch("src/a.rs", Some(A_PATCH)),
        patch("vendor/logo.png", None),
    ];
    assert_eq!(
        states(&results_with(&server, &stmts, &skipped, &skip_vendor)),
        vec![JevState::Pending]
    );
    wait_wake(&rx);
    let only_a = |r: &[JevResult]| match &r[0].state {
        JevState::Scored(scores) => scores.iter().all(|s| s.chunk.starts_with("src/a.rs")),
        _ => false,
    };
    let mut done = results_with(&server, &stmts, &skipped, &skip_vendor);
    let until = Instant::now() + Duration::from_secs(10);
    while matches!(done[0].state, JevState::Pending) && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(20));
        done = results_with(&server, &stmts, &skipped, &skip_vendor);
    }
    assert!(only_a(&done), "{done:?}");
    // Only the contents of the judged file were read.
    assert!(
        rig.gh.requests().iter().all(|r| !r.path.contains("vendor")),
        "the skipped file was read"
    );

    let other = [
        patch("src/a.rs", Some(A_PATCH)),
        patch("assets/logo.png", None),
    ];
    assert_eq!(
        states(&results_with(&server, &stmts, &other, &skip_vendor)),
        vec![JevState::Unreadable("assets/logo.png".into())]
    );
}

#[test]
fn two_statements_over_two_files() {
    let rig = Rig::new();
    serve_file(&rig.gh, "src/a.rs", A_RS);
    serve_file(&rig.gh, "src/my file.rs", "\n\nfn low() {}\n");
    rig.gh.route_with("POST", "/v1/systemone", |req| {
        let body = req.json();
        let code = body["state"]["code"].as_str().unwrap_or("");
        let fast = body["questions"]["q0"]["instructions"]
            .as_str()
            .unwrap_or("")
            .contains("fast");
        let score = match (code.contains("low"), fast) {
            (true, true) => 0.1,
            (true, false) => 0.2,
            (false, true) => 0.6,
            (false, false) => 0.9,
        };
        Response::json(200, json!({"answers": {"q0": {"noul": score}}}))
    });
    let (server, rx) = rig.start(Some(KEY));
    // A duplicate statement gets its own result but costs nothing more.
    let stmts = statements(&["is correct", "is fast", "is correct"]);
    let patches = [
        patch("src/a.rs", Some(A_PATCH)),
        patch(
            "src/my file.rs",
            Some("@@ -0,0 +1,3 @@\n+\n+\n+fn low() {}"),
        ),
    ];
    assert_eq!(
        states(&results(&server, &stmts, &patches)),
        vec![JevState::Pending; 3]
    );
    wait_wake(&rx);
    let correct = scored(&[
        ("src/a.rs:1-3", 0.9),
        ("src/a.rs:5-7", 0.2),
        ("src/my file.rs:3-3", 0.2),
    ]);
    let fast = scored(&[
        ("src/a.rs:1-3", 0.6),
        ("src/a.rs:5-7", 0.1),
        ("src/my file.rs:3-3", 0.1),
    ]);
    let got = results(&server, &stmts, &patches);
    assert_eq!(
        got.iter().map(|r| r.statement.as_str()).collect::<Vec<_>>(),
        ["is correct", "is fast", "is correct"]
    );
    assert_eq!(states(&got), vec![correct.clone(), fast, correct]);
    assert_eq!(rig.jev_calls(), 6);
    assert_eq!(
        rig.gh
            .requests_to("GET", "/repos/o/r/contents/src/my%20file.rs")
            .len(),
        1
    );
}

#[test]
fn no_statements_no_results() {
    let rig = Rig::new();
    let (server, _rx) = rig.start(Some(KEY));
    assert!(results(&server, &[], &[patch("src/a.rs", Some(A_PATCH))]).is_empty());
    let (server, _rx) = rig.start(None);
    assert!(results(&server, &[], &[]).is_empty());
}

/// Two chunks for 10,001 statements are more scores than the cache keeps: a restart would buy the evicted ones
/// again, so none is bought and every statement blocks, saying why.
#[test]
fn a_head_needing_more_scores_than_the_cache_keeps_is_unreadable_and_costs_nothing() {
    let rig = Rig::new();
    serve_file(&rig.gh, "src/a.rs", A_RS);
    let (server, rx) = rig.start(Some(KEY));
    let stmts: Vec<String> = (0..10_001).map(|i| format!("is fine {i}")).collect();
    let patches = [patch("src/a.rs", Some(A_PATCH))];
    let why = JevState::Unreadable(
        "this much changed code at once (2 chunks for 10001 statements)".into(),
    );
    assert_eq!(
        states(&settled(&server, &rx, &stmts, &patches)),
        vec![why; 10_001]
    );
    assert_eq!(rig.jev_calls(), 0);
}

#[test]
fn a_chunk_longer_than_jev_reads_is_unreadable_never_cut() {
    let rig = Rig::new();
    let line = format!("    let x = \"{}\";", "é".repeat(400));
    let mut text = String::from("fn big() {\n");
    for _ in 0..100 {
        text.push_str(&line);
        text.push('\n');
    }
    text.push_str("}\n");
    serve_file(&rig.gh, "src/big.rs", &text);
    serve_file(&rig.gh, "src/a.rs", A_RS);
    let (server, rx) = rig.start(Some(KEY));
    let stmts = statements(&["is correct", "is fast"]);
    let patches = [
        patch("src/a.rs", Some(A_PATCH)),
        patch(
            "src/big.rs",
            Some("@@ -1,1 +1,1 @@\n-fn big() {\n+fn big() {"),
        ),
    ];
    assert_eq!(
        states(&settled(&server, &rx, &stmts, &patches)),
        vec![JevState::Unreadable("src/big.rs:1-102".into()); 2]
    );
    assert_eq!(rig.jev_calls(), 0, "nothing is sent cut short");
}

#[test]
fn a_chunk_exactly_as_long_as_jev_reads_is_sent_whole() {
    let rig = Rig::new();
    let text = format!("{}\n", "x".repeat(MAX_CODE));
    serve_file(&rig.gh, "src/edge.rs", &text);
    let (server, rx) = rig.start(Some(KEY));
    let stmts = statements(&["is correct"]);
    let patches = [patch("src/edge.rs", Some("@@ -0,0 +1 @@\n+x"))];
    assert_eq!(
        states(&settled(&server, &rx, &stmts, &patches)),
        vec![scored(&[("src/edge.rs:1-1", 0.9)])]
    );
    let call = &rig.gh.requests_to("POST", "/v1/systemone")[0];
    let code = call.json()["state"]["code"].as_str().unwrap().to_string();
    assert_eq!(code.chars().count(), MAX_CODE);
}

#[test]
fn a_file_github_sends_no_text_for_is_unreadable() {
    let rig = Rig::new();
    rig.gh.route(
        "GET",
        &format!("/repos/{REPO}/contents/src/huge.rs?ref={HEAD}"),
        200,
        json!({"type": "file", "encoding": "none", "content": ""}),
    );
    let (server, rx) = rig.start(Some(KEY));
    let stmts = statements(&["is correct"]);
    let patches = [patch("src/huge.rs", Some("@@ -1,1 +1,1 @@\n-a\n+b"))];
    results(&server, &stmts, &patches);
    wait_wake(&rx);
    assert_eq!(
        states(&results(&server, &stmts, &patches)),
        vec![JevState::Unreadable("src/huge.rs".into())]
    );
    assert_eq!(rig.jev_calls(), 0);
}

#[test]
fn the_cache_keeps_the_newest_entries_and_reads_back_in_order() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("state/jev-cache.json");
    let mut cache = cache::Cache::default();
    for i in 0..cache::MAX_ENTRIES + 5 {
        cache.insert(format!("k{i}"), 0.5);
    }
    assert_eq!(cache.get("k0"), None);
    assert_eq!(cache.get("k4"), None);
    assert_eq!(cache.get("k5"), Some(0.5));
    cache.save(&path).unwrap();
    let mut back = cache::Cache::load(&path);
    assert_eq!(back.get("k5"), Some(0.5));
    // Oldest first after a reload too.
    back.insert("new".into(), 1.0);
    assert_eq!(back.get("k5"), None);
    assert_eq!(back.get("k6"), Some(0.5));

    // A broken file, or one with scores out of range, gives what it can and never panics.
    std::fs::write(&path, "{not json").unwrap();
    assert_eq!(cache::Cache::load(&path).get("k6"), None);
    std::fs::write(&path, r#"{"a": 0.5, "b": 7, "c": "x", "d": 1}"#).unwrap();
    let odd = cache::Cache::load(&path);
    assert_eq!(
        (odd.get("a"), odd.get("b"), odd.get("c"), odd.get("d")),
        (Some(0.5), None, None, Some(1.0))
    );
    assert_eq!(
        cache::Cache::load(Path::new("/nonexistent/x.json")).get("a"),
        None
    );
}
/// r1: a file the review settings stop skipping, at a head Jev already read, must be read and judged.
#[test]
fn r1_unskipping_a_file_at_a_known_head_judges_it() {
    let rig = Rig::new();
    serve_file(&rig.gh, "src/a.rs", A_RS);
    serve_file(&rig.gh, "vendor/b.rs", A_RS);
    let (server, rx) = rig.start(Some(KEY));
    let stmts = statements(&["is correct"]);
    let skip_vendor = ReviewSettings {
        jev_skip: vec!["vendor/**".into()],
        ..ReviewSettings::default()
    };
    let patches = [
        patch("src/a.rs", Some(A_PATCH)),
        patch("vendor/b.rs", Some(A_PATCH)),
    ];
    results_with(&server, &stmts, &patches, &skip_vendor);
    wait_wake(&rx);
    let mut done = results_with(&server, &stmts, &patches, &skip_vendor);
    let until = Instant::now() + Duration::from_secs(10);
    while matches!(done[0].state, JevState::Pending) && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(20));
        done = results_with(&server, &stmts, &patches, &skip_vendor);
    }
    assert!(matches!(done[0].state, JevState::Scored(_)), "{done:?}");
    // The settings file drops the skip; same head.
    let now = results_with(&server, &stmts, &patches, &ReviewSettings::default());
    match &now[0].state {
        JevState::Scored(scores) => assert!(
            scores.iter().any(|s| s.chunk.starts_with("vendor/b.rs")),
            "vendor/b.rs no longer skipped but Jev's verdict covers only {:?}",
            scores.iter().map(|s| &s.chunk).collect::<Vec<_>>()
        ),
        other => assert!(matches!(other, JevState::Pending), "{other:?}"),
    }
}

/// r1: a file Jev couldn't read at a head stops counting once the review settings skip it.
#[test]
fn skipping_an_unreadable_file_at_a_known_head_judges_the_rest() {
    let rig = Rig::new();
    serve_file(&rig.gh, "src/a.rs", A_RS);
    rig.gh.route(
        "GET",
        &format!("/repos/{REPO}/contents/big.bin?ref={HEAD}"),
        200,
        json!({"type": "file", "encoding": "none", "content": ""}),
    );
    let (server, rx) = rig.start(Some(KEY));
    let stmts = statements(&["is correct"]);
    let patches = [
        patch("src/a.rs", Some(A_PATCH)),
        patch("big.bin", Some("@@ -1,1 +1,1 @@\n-a\n+b")),
    ];
    results(&server, &stmts, &patches);
    wait_wake(&rx);
    assert_eq!(
        states(&results(&server, &stmts, &patches)),
        vec![JevState::Unreadable("big.bin".into())]
    );
    let skip_big = ReviewSettings {
        jev_skip: vec!["big.bin".into()],
        ..ReviewSettings::default()
    };
    assert_eq!(
        states(&results_with(&server, &stmts, &patches, &skip_big)),
        vec![JevState::Pending]
    );
}

/// `n` one-line functions named after `file`, and the diff that adds them: `n` chunks no other file shares.
fn many(gh: &FakeGithub, file: &str, n: usize) -> FilePatch {
    let lines: Vec<String> = (0..n).map(|i| format!("fn {file}{i}() {{}}")).collect();
    let path = format!("src/{file}.rs");
    serve_file(gh, &path, &format!("{}\n\n", lines.join("\n\n")));
    let added: String = lines.iter().map(|l| format!("+{l}\n \n")).collect();
    let diff = format!("@@ -1,{n} +1,{} @@\n{added}", 2 * n);
    patch(&path, Some(&diff))
}

/// Cuts the shared score cache down to `limit` scores.
fn cut_cache(server: &JevServer, limit: usize) {
    let running = server.running.as_ref().expect("Jev is running");
    lock(&running.shared.cache).set_limit(limit);
}

/// Waits until the worker has nothing queued or running.
fn until_idle(server: &JevServer) {
    let running = server.running.as_ref().expect("Jev is running");
    let deadline = Instant::now() + Duration::from_secs(10);
    while !lock(&running.shared.busy).is_empty() {
        assert!(Instant::now() < deadline, "the worker never finished");
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// Two heads whose scores don't fit the cache together are each bought once, not again every pass.
#[test]
fn heads_that_dont_fit_the_cache_together_are_bought_once() {
    let rig = Rig::new();
    let heads = [[many(&rig.gh, "a", 6)], [many(&rig.gh, "b", 6)]];
    let (server, _rx) = rig.start(Some(KEY));
    cut_cache(&server, 10);
    let stmts = statements(&["is correct"]);
    let mut bought = Vec::new();
    let mut scored = Vec::new();
    for _ in 0..6 {
        let pass = heads.each_ref().map(|h| results(&server, &stmts, h));
        scored.push(
            pass.iter()
                .filter(|r| matches!(&r[0].state, JevState::Scored(s) if s.len() == 6))
                .count(),
        );
        until_idle(&server);
        bought.push(rig.jev_calls());
    }
    println!("calls after each pass: {bought:?}; heads scored in each pass: {scored:?}");
    assert_eq!(bought, [12; 6]);
    assert_eq!(scored, [0, 2, 2, 2, 2, 2]);
}

/// Another head filling the cache: every score in it is gone.
fn fill_cache(server: &JevServer) {
    let running = server.running.as_ref().expect("Jev is running");
    let mut cache = lock(&running.shared.cache);
    for i in 0..cache.limit() {
        cache.insert(format!("other {i}"), 0.5);
    }
}

/// Scores the cache already held count as the head's own once it has used them, for a new head and for a statement
/// new to a known one.
#[test]
fn a_heads_scores_from_the_cache_outlive_it_too() {
    let rig = Rig::new();
    let head = [many(&rig.gh, "a", 3)];
    let (one, two) = (statements(&["is correct"]), statements(&["is fast"]));
    {
        let (server, rx) = rig.start(Some(KEY));
        settled(&server, &rx, &one, &head);
        settled(&server, &rx, &two, &head);
        until_idle(&server);
    }
    assert_eq!(rig.jev_calls(), 6);
    let (server, rx) = rig.start(Some(KEY));
    let first = settled(&server, &rx, &one, &head);
    // Scored from the cache at once, and kept at once too.
    let second = results(&server, &two, &head);
    assert!(matches!(second[0].state, JevState::Scored(_)));
    until_idle(&server);
    cut_cache(&server, 10);
    fill_cache(&server);
    assert_eq!(results(&server, &one, &head), first);
    assert_eq!(results(&server, &two, &head), second);
    until_idle(&server);
    assert_eq!(rig.jev_calls(), 6);
}

/// Scores the poller found in the cache aren't bought again when another head, still being scored, pushes them out of
/// it before the worker gets to this one.
#[test]
fn scores_found_while_another_head_is_scored_arent_bought_again() {
    let rig = Rig::new();
    let (head, other) = ([many(&rig.gh, "a", 3)], [many(&rig.gh, "b", 1)]);
    let (one, two) = (statements(&["is correct"]), statements(&["is fast"]));
    {
        let (server, rx) = rig.start(Some(KEY));
        settled(&server, &rx, &one, &head);
        settled(&server, &rx, &two, &head);
        until_idle(&server);
    }
    let (server, rx) = rig.start(Some(KEY));
    settled(&server, &rx, &one, &head);
    until_idle(&server);
    assert_eq!(rig.jev_calls(), 6);
    let (release, held) = channel::<()>();
    let held = Mutex::new(held);
    rig.gh.route_with("POST", "/v1/systemone", move |_| {
        let _ = lock(&held).recv_timeout(Duration::from_secs(10));
        Response::json(200, json!({"answers": {"q0": {"noul": 0.5}}}))
    });
    results(&server, &one, &other);
    until_calls(&rig, 7);
    // The worker is busy with the other head: this one is scored from the cache, then the cache fills.
    let found = results(&server, &two, &head);
    assert!(matches!(found[0].state, JevState::Scored(_)));
    cut_cache(&server, 10);
    fill_cache(&server);
    drop(release);
    until_idle(&server);
    assert_eq!(results(&server, &two, &head), found);
    until_idle(&server);
    assert_eq!(rig.jev_calls(), 7);
}

#[test]
fn a_new_statement_at_a_known_head_buys_only_that_statement() {
    let rig = Rig::new();
    let head = [many(&rig.gh, "a", 3)];
    let (server, rx) = rig.start(Some(KEY));
    cut_cache(&server, 10);
    settled(&server, &rx, &statements(&["is correct"]), &head);
    until_idle(&server);
    fill_cache(&server);
    let both = statements(&["is correct", "is fast"]);
    assert_eq!(
        results(&server, &both, &head)[1].state,
        JevState::Pending,
        "the new one isn't scored yet"
    );
    let got = settled(&server, &rx, &both, &head);
    assert!(got.iter().all(|r| matches!(r.state, JevState::Scored(_))));
    let sent = rig.gh.requests_to("POST", "/v1/systemone");
    let asked = |what: &str| {
        let about = |r: &&crate::testing::Request| {
            r.json()["questions"]["q0"]["instructions"]
                .as_str()
                .is_some_and(|i| i.contains(what))
        };
        sent.iter().filter(about).count()
    };
    assert_eq!((asked("correct"), asked("fast")), (3, 3));
}

#[test]
fn a_failed_chunk_stays_pending_and_only_it_is_asked_again() {
    let rig = Rig::new();
    let head = [many(&rig.gh, "a", 3)];
    rig.gh.route_with(
        "POST",
        "/v1/systemone",
        |req| match req.json()["state"]["code"].as_str() {
            Some("fn a1() {}") => Response::json(422, json!({})),
            _ => Response::json(200, json!({"answers": {"q0": {"noul": 0.9}}})),
        },
    );
    let (server, rx) = rig.start(Some(KEY));
    cut_cache(&server, 10);
    let stmts = statements(&["is correct"]);
    results(&server, &stmts, &head);
    until_idle(&server);
    fill_cache(&server);
    for _ in 0..3 {
        assert_eq!(
            states(&results(&server, &stmts, &head)),
            vec![JevState::Pending]
        );
        until_idle(&server);
    }
    assert_eq!(rig.jev_calls(), 3);

    rig.gh.route_with("POST", "/v1/systemone", |_| {
        Response::json(200, json!({"answers": {"q0": {"noul": 0.5}}}))
    });
    forget_failures(&server);
    assert_eq!(
        states(&settled(&server, &rx, &stmts, &head)),
        vec![scored(&[
            ("src/a.rs:1-1", 0.9),
            ("src/a.rs:3-3", 0.5),
            ("src/a.rs:5-5", 0.9)
        ])]
    );
    assert_eq!(rig.jev_calls(), 4);
}

/// The kept scores belong to one base and one set of judged files: either changing asks again.
#[test]
fn a_changed_base_or_skip_doesnt_reuse_the_heads_scores() {
    let rig = Rig::new();
    let patches = [many(&rig.gh, "a", 2), many(&rig.gh, "b", 2)];
    let (server, rx) = rig.start(Some(KEY));
    cut_cache(&server, 10);
    let stmts = statements(&["is correct"]);
    settled(&server, &rx, &stmts, &patches);
    until_idle(&server);
    fill_cache(&server);
    let skip_b = ReviewSettings {
        jev_skip: vec!["src/b.rs".into()],
        ..ReviewSettings::default()
    };
    assert_eq!(
        states(&results_with(&server, &stmts, &patches, &skip_b)),
        vec![JevState::Pending]
    );
    until_idle(&server);
    assert_eq!(
        states(&results_with(&server, &stmts, &patches, &skip_b)),
        vec![scored(&[("src/a.rs:1-1", 0.9), ("src/a.rs:3-3", 0.9)])]
    );
    let retargeted = server.results(&JevJob {
        repo: REPO,
        head: HEAD,
        base: "base100",
        token: &token(),
        statements: &stmts,
        patches: &patches,
        settings: &ReviewSettings::default(),
    });
    assert_eq!(states(&retargeted), vec![JevState::Pending]);
}

#[test]
fn a_dropped_heads_scores_go_with_its_chunks() {
    let mut heads = Heads::default();
    let id = |i: usize| (REPO.to_string(), format!("head{i}"), String::new());
    for i in 0..KEPT_HEADS + 1 {
        heads.keep(id(i), Ok(vec![]));
        heads.scores.insert(id(i), Scores::new());
    }
    assert_eq!(
        (heads.chunks.len(), heads.scores.len()),
        (KEPT_HEADS, KEPT_HEADS)
    );
    assert!(!heads.scores.contains_key(&id(0)));
}

/// Statements a head is no longer asked about go once it would hold more than the cache's 20,000 scores.
#[test]
fn a_head_never_holds_more_scores_than_the_cache_keeps() {
    let rig = Rig::new();
    let head = [many(&rig.gh, "a", 2)];
    let (server, _rx) = rig.start(Some(KEY));
    let stmts = statements(&["is correct"]);
    results(&server, &stmts, &head);
    until_idle(&server);
    let shared = &server.running.as_ref().expect("Jev is running").shared;
    for scores in lock(&shared.heads).scores.values_mut() {
        for i in 1..cache::MAX_ENTRIES / 2 {
            scores.insert(format!("old {i}"), vec![Some(0.5); 2]);
        }
    }
    let new = statements(&["is correct", "is fast"]);
    results(&server, &new, &head);
    until_idle(&server);
    for scores in lock(&shared.heads).scores.values() {
        assert_eq!(scores.len(), 2);
    }
    assert_eq!(rig.jev_calls(), 4);
}

/// A save that failed is tried again, also when nothing more is bought: here the file's place is blocked until the
/// second chunk, which Jev gives no score.
#[test]
fn a_failed_save_is_tried_again() {
    let rig = Rig::new();
    let head = [many(&rig.gh, "a", 2)];
    let (server, _rx) = rig.start(Some(KEY));
    let cache = rig.dir.path().join("state/jev-cache.json");
    std::fs::create_dir_all(&cache).unwrap();
    let at = cache.clone();
    rig.gh.route_with("POST", "/v1/systemone", move |req| {
        if req.json()["state"]["code"].as_str() == Some("fn a0() {}") {
            return Response::json(200, json!({"answers": {"q0": {"noul": 0.9}}}));
        }
        let _ = std::fs::remove_dir(&at);
        Response::json(422, json!({}))
    });
    results(&server, &statements(&["is correct"]), &head);
    until_idle(&server);
    assert_eq!(rig.jev_calls(), 2);
    let text = std::fs::read_to_string(&cache).expect("saved");
    let scores: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(scores.as_object().map(|o| o.len()), Some(1));
}

/// Scores are saved while a head is still being scored, so a restart then loses few.
#[test]
fn scores_are_saved_before_the_head_is_done() {
    let rig = Rig::new();
    let head = [many(&rig.gh, "a", 3)];
    let cache = rig.dir.path().join("state/jev-cache.json");
    let (seen, at) = (Arc::new(Mutex::new(Vec::new())), cache.clone());
    let saved = seen.clone();
    rig.gh.route_with("POST", "/v1/systemone", move |_| {
        let text = std::fs::read_to_string(&at).unwrap_or("{}".into());
        let scores: Value = serde_json::from_str(&text).expect("the cache is JSON");
        lock(&saved).push(scores.as_object().map_or(0, |o| o.len()));
        Response::json(200, json!({"answers": {"q0": {"noul": 0.9}}}))
    });
    let (server, _rx) = rig.start(Some(KEY));
    results(&server, &statements(&["is correct"]), &head);
    until_idle(&server);
    assert_eq!(*lock(&seen), [0, 1, 2]);
}
