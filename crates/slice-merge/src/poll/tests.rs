use super::*;
use crate::config::Webhook;
use crate::testing::{FakeGithub, Request, Response, config, private_file};
use serde_json::{Value, json};
use std::time::Instant;
use tempfile::TempDir;

const REPO: &str = "o/r";
const AUTO_DOCS: &str = "version: 1\nrules:\n  - name: Docs\n    mode: automatic\n    merge_method: squash\n    approvals: 0\n    when:\n      only_touches: [\"docs/**\"]\n";
const AUTO_REBASE: &str = "version: 1\nrules:\n  - name: Docs\n    mode: automatic\n    merge_method: rebase\n    approvals: 0\n    when:\n      only_touches: [\"docs/**\"]\n";
const AUTO_APPROVED: &str = "version: 1\nrules:\n  - name: Reviewed\n    mode: automatic\n    merge_method: merge\n    approvals: 1\n";
const ASK_JEV: &str = "version: 1\nrules:\n  - name: Careful\n    mode: ask\n    merge_method: squash\n    approvals: 0\n    when:\n      jev:\n        - { statement: \"makes no network calls\", at_least: 0.9 }\n";
const BROKEN: &str = "version: 1\nrules:\n  - name: Docs\n    mode: sometimes\n";

/// One open pull request as the fake GitHub serves it.
#[derive(Clone)]
struct Pr {
    number: u64,
    pull: Value,
    files: Value,
    runs: Value,
}

/// A docs-only pull request by `ann` at head `h<number>`, clean, with one check suite.
fn pr(number: u64) -> Pr {
    Pr {
        number,
        pull: json!({
            "number": number, "state": "open", "draft": false,
            "user": {"login": "ann"}, "body": "Fixes the docs", "labels": [],
            "base": {"ref": "main", "sha": "b0", "repo": {"full_name": REPO}},
            "head": {"ref": "ann/docs", "sha": format!("h{number}"), "repo": {"full_name": REPO}},
            "mergeable_state": "clean",
        }),
        files: json!([{
            "filename": "docs/a.md", "status": "modified", "additions": 3, "deletions": 1,
            "patch": "@@ -1 +1 @@\n-a\n+b",
        }]),
        runs: json!({"total_count": 0, "check_runs": []}),
    }
}

impl Pr {
    fn head(&self) -> String {
        self.pull["head"]["sha"].as_str().unwrap().to_string()
    }
    fn with_head(mut self, sha: &str) -> Pr {
        self.pull["head"]["sha"] = json!(sha);
        self
    }
    fn with_state(mut self, state: &str) -> Pr {
        self.pull["mergeable_state"] = json!(state);
        self
    }
    fn with_label(mut self, label: &str) -> Pr {
        self.pull["labels"] = json!([{ "name": label }]);
        self
    }
    fn draft(mut self) -> Pr {
        self.pull["draft"] = json!(true);
        self.pull["mergeable_state"] = json!("draft");
        self
    }
    fn with_check(mut self, name: &str) -> Pr {
        let head = self.head();
        self.runs = json!({"total_count": 1, "check_runs": [{
            "id": 77, "name": name, "head_sha": head, "status": "in_progress", "conclusion": null,
            "started_at": "2026-12-19T00:00:00Z", "app": {"slug": "ci"}, "output": {"title": "", "summary": ""},
        }]});
        self
    }
}

struct Fixture {
    fake: FakeGithub,
    dir: TempDir,
    poller: Poller,
}

/// The App (installation 1 on `o`, holding `o/r`) with `rules` (None: no file) and `prs`.
fn fixture(rules: Option<&str>, prs: &[Pr]) -> Fixture {
    fixture_with(rules, prs, |_| {})
}

fn fixture_with(rules: Option<&str>, prs: &[Pr], tweak: impl FnOnce(&mut Config)) -> Fixture {
    let fake = FakeGithub::start();
    let dir = tempfile::tempdir().expect("temp dir");
    app_routes(&fake);
    serve(&fake, rules, prs);
    let mut config = config(dir.path(), &fake.url);
    tweak(&mut config);
    let poller = Poller::new(config).expect("the poller starts");
    Fixture { fake, dir, poller }
}

fn app_routes(fake: &FakeGithub) {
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
        json!({"total_count": 1, "repositories": [{"full_name": REPO}]}),
    );
    fake.route("POST", "/repos/o/r/check-runs", 201, json!({"id": 900}));
    fake.route(
        "PATCH",
        "/repos/o/r/check-runs/900",
        200,
        json!({"id": 900}),
    );
    fake.route_with("PUT", "/repos/o/r/pulls/1/merge", |_| {
        Response::json(200, json!({"merged": true}))
    });
}

/// Routes `o/r`'s default branch, rules file and pull requests (replacing earlier ones).
fn serve(fake: &FakeGithub, rules: Option<&str>, prs: &[Pr]) {
    fake.route("GET", "/repos/o/r", 200, json!({"default_branch": "main"}));
    let rules_path = "/repos/o/r/contents/.github/slice-merge.yml?ref=main";
    match rules {
        Some(text) => fake.route("GET", rules_path, 200, file_body(text)),
        None => fake.unroute("GET", rules_path),
    }
    let list: Vec<Value> = prs
        .iter()
        .map(|p| json!({"number": p.number, "head": {"sha": p.head()}}))
        .collect();
    fake.route("GET", "/repos/o/r/pulls", 200, Value::Array(list));
    let mut graphql = HashMap::new();
    for p in prs {
        let (n, head) = (p.number, p.head());
        fake.route("GET", &format!("/repos/o/r/pulls/{n}"), 200, p.pull.clone());
        fake.route(
            "GET",
            &format!("/repos/o/r/pulls/{n}/reviews"),
            200,
            json!([]),
        );
        fake.route(
            "GET",
            &format!("/repos/o/r/compare/b0...{head}"),
            200,
            json!({"files": p.files}),
        );
        fake.route(
            "GET",
            &format!("/repos/o/r/issues/{n}/comments"),
            200,
            json!([]),
        );
        let commit = format!("/repos/o/r/commits/{head}");
        fake.route("GET", &format!("{commit}/check-runs"), 200, p.runs.clone());
        fake.route("GET", &format!("{commit}/statuses"), 200, json!([]));
        fake.route(
            "GET",
            &format!("{commit}/check-suites"),
            200,
            json!({"total_count": 1, "check_suites": [{"id": 1, "created_at": "2026-12-19T00:00:00Z"}]}),
        );
        graphql.insert(n, head);
    }
    fake.route_with("POST", "/graphql", move |req| {
        let vars = &req.json()["variables"];
        match vars["number"].as_u64().and_then(|n| graphql.get(&n)) {
            Some(head) => Response::json(
                200,
                json!({"data": {"repository": {
                    "pullRequest": {
                        "reviewDecision": null,
                        "reviewThreads": {"nodes": [], "pageInfo": {"hasNextPage": false}},
                        "reviews": {"nodes": []},
                        "timelineItems": {"nodes": []},
                    },
                    "object": (vars["head"] == json!(head)).then(|| json!({"statusCheckRollup": null})),
                }}}),
            ),
            None => Response::json(
                200,
                json!({"errors": [{"message": "no such pull request"}]}),
            ),
        }
    });
}

fn file_body(text: &str) -> Value {
    use base64::Engine;
    let encoded = base64::engine::general_purpose::STANDARD.encode(text);
    json!({"type": "file", "encoding": "base64", "size": text.len(), "content": encoded})
}

impl Fixture {
    fn poll(&mut self) -> PollStats {
        self.poller.poll_once(None)
    }
    fn state(&self) -> std::path::PathBuf {
        self.dir.path().join("state")
    }
    /// Check-run writes, oldest first: (title, conclusion or status, summary).
    fn checks(&self) -> Vec<(String, String, String)> {
        self.fake
            .requests()
            .into_iter()
            .filter(|r| r.path_only().starts_with("/repos/o/r/check-runs"))
            .map(|r| {
                let b = r.json();
                let state = b["conclusion"]
                    .as_str()
                    .or(b["status"].as_str())
                    .unwrap_or_default()
                    .to_string();
                (
                    b["output"]["title"]
                        .as_str()
                        .unwrap_or_default()
                        .to_string(),
                    state,
                    b["output"]["summary"]
                        .as_str()
                        .unwrap_or_default()
                        .to_string(),
                )
            })
            .collect()
    }
    fn merges(&self, n: u64) -> Vec<Request> {
        self.fake
            .requests_to("PUT", &format!("/repos/o/r/pulls/{n}/merge"))
    }
    fn updates(&self, n: u64) -> Vec<Request> {
        self.fake
            .requests_to("PUT", &format!("/repos/o/r/pulls/{n}/update-branch"))
    }
    /// The decision log, each line parsed.
    fn log(&self) -> Vec<Value> {
        state::read_log(&self.state(), None)
            .unwrap_or_default()
            .iter()
            .map(|l| serde_json::from_str(l).expect("a JSON line"))
            .collect()
    }
    fn log_kind(&self, kind: &str) -> Vec<Value> {
        self.log()
            .into_iter()
            .filter(|e| e["kind"] == kind)
            .collect()
    }
}

#[test]
fn a_settled_repository_costs_only_304s_and_one_change_one_evaluation() {
    let mut f = fixture(Some(AUTO_APPROVED), &[pr(1)]);
    let first = f.poll();
    assert_eq!(
        (first.repos, first.evaluations, first.errors.len()),
        (1, 1, 0)
    );
    f.poll();
    f.fake.clear_requests();
    let before = f.poller.github.requests();
    let settled = f.poll();
    let after = f.poller.github.requests();
    assert_eq!(settled.evaluations, 0);
    assert!(settled.errors.is_empty());
    let sent = after.sent - before.sent;
    assert!(sent > 0);
    assert_eq!(
        after.not_modified - before.not_modified,
        sent,
        "every request was a 304"
    );
    assert!(
        f.fake.requests().iter().all(|r| r.method == "GET"),
        "no GraphQL, POST or PATCH"
    );

    serve(
        &f.fake,
        Some(AUTO_APPROVED),
        &[pr(1).with_check("ci / test")],
    );
    assert_eq!(f.poll().evaluations, 1);
    assert_eq!(f.poll().evaluations, 0);
}

#[test]
fn the_check_run_carries_the_verdicts_reasons() {
    let mut f = fixture(Some(AUTO_APPROVED), &[pr(1).draft()]);
    f.poll();
    let checks = f.checks();
    assert_eq!(checks.len(), 1);
    let post = &f.fake.requests_to("POST", "/repos/o/r/check-runs")[0].json();
    assert_eq!(post["head_sha"], "h1");
    assert_eq!(post["name"], "Slice merge");
    assert!(checks[0].2.contains("Draft"), "{:?}", checks[0]);
    assert!(f.merges(1).is_empty());
}

#[test]
fn a_missing_rules_file_gives_every_pull_request_a_neutral_check_and_merges_nothing() {
    let mut f = fixture(None, &[pr(1), pr(2)]);
    let stats = f.poll();
    assert_eq!(stats.evaluations, 2);
    let checks = f.checks();
    assert_eq!(checks.len(), 2);
    for (title, state, _) in &checks {
        assert_eq!(
            (title.as_str(), state.as_str()),
            ("No rules file", "neutral")
        );
    }
    assert!(f.merges(1).is_empty() && f.merges(2).is_empty());
    assert_eq!(stats.merges, 0);
}

#[test]
fn a_broken_rules_file_fails_the_check_and_merges_nothing() {
    let mut f = fixture(Some(BROKEN), &[pr(1)]);
    f.poll();
    let checks = f.checks();
    assert_eq!(checks.len(), 1);
    assert_eq!(checks[0].1, "failure");
    assert!(f.merges(1).is_empty());
    assert_eq!(f.log_kind("verdict")[0]["verdict"], "error");
}

#[test]
fn a_ready_automatic_rule_merges_once_with_the_head_pinned() {
    let mut f = fixture(Some(AUTO_REBASE), &[pr(1)]);
    let stats = f.poll();
    assert_eq!(stats.merges, 1);
    let merges = f.merges(1);
    assert_eq!(merges.len(), 1);
    assert_eq!(
        merges[0].json(),
        json!({"sha": "h1", "merge_method": "rebase"})
    );
    // The check run went out before the merge.
    let order: Vec<String> = f
        .fake
        .requests()
        .iter()
        .filter(|r| r.method != "GET")
        .map(|r| r.method.clone())
        .collect();
    let post = order.iter().position(|m| m == "POST").unwrap();
    assert!(order.iter().rposition(|m| m == "PUT").unwrap() > post);
    assert_eq!(f.poll().merges, 0);
    assert_eq!(f.merges(1).len(), 1);
    let log = f.log_kind("merge");
    assert_eq!(log.len(), 1);
    assert_eq!(log[0]["outcome"], "merged");
    assert_eq!(log[0]["method"], "rebase");
    assert_eq!(log[0]["head"], "h1");
}

#[test]
fn a_push_during_the_merge_merges_nothing_and_the_next_poll_judges_the_new_head() {
    let mut f = fixture(Some(AUTO_DOCS), &[pr(1)]);
    f.fake.route_with("PUT", "/repos/o/r/pulls/1/merge", |req| {
        match req.json()["sha"].as_str() {
            Some("h1") => Response::json(
                409,
                json!({"message": "Head branch was modified. Review and try the merge again."}),
            ),
            _ => Response::json(200, json!({"merged": true})),
        }
    });
    f.poll();
    assert_eq!(f.log_kind("merge")[0]["outcome"], "head_moved");
    assert_eq!(f.poll().merges, 0, "the same head isn't tried again");
    serve(&f.fake, Some(AUTO_DOCS), &[pr(1).with_head("h1b")]);
    assert_eq!(f.poll().merges, 1);
    let shas: Vec<Value> = f
        .merges(1)
        .iter()
        .map(|r| r.json()["sha"].clone())
        .collect();
    assert_eq!(shas, vec![json!("h1"), json!("h1b")]);
    assert_eq!(f.log_kind("merge")[1]["outcome"], "merged");
}

#[test]
fn a_refusal_shows_on_the_check_run_and_is_retried_only_after_the_pull_request_changes() {
    let mut f = fixture(Some(AUTO_DOCS), &[pr(1)]);
    f.fake.route_with("PUT", "/repos/o/r/pulls/1/merge", |_| {
        Response::json(405, json!({"message": "Repository rule violations found"}))
    });
    f.poll();
    let checks = f.checks();
    let last = checks.last().unwrap();
    assert_eq!(last.0, "GitHub refused the merge");
    assert!(last.2.contains("Repository rule violations found"));
    assert_eq!(f.log_kind("merge")[0]["outcome"], "refused");
    // One run on the head: created once, then updated with the refusal, never a second run.
    assert_eq!(f.fake.requests_to("POST", "/repos/o/r/check-runs").len(), 1);
    assert_eq!(
        f.fake
            .requests_to("PATCH", "/repos/o/r/check-runs/900")
            .len(),
        1
    );

    let again = f.poll();
    assert_eq!((again.evaluations, again.merges), (0, 0));
    assert_eq!(f.merges(1).len(), 1);

    serve(&f.fake, Some(AUTO_DOCS), &[pr(1).with_label("docs")]);
    assert_eq!(f.poll().merges, 1);
    assert_eq!(f.merges(1).len(), 2);
}

#[test]
fn a_refusal_isnt_sent_again_when_the_check_run_cant_be_updated() {
    let mut f = fixture(Some(AUTO_DOCS), &[pr(1)]);
    f.fake.route_with("PUT", "/repos/o/r/pulls/1/merge", |_| {
        Response::json(405, json!({"message": "Base branch was modified"}))
    });
    f.fake.route(
        "PATCH",
        "/repos/o/r/check-runs/900",
        500,
        json!({"message": "Server Error"}),
    );
    f.poll();
    assert_eq!(f.merges(1).len(), 1);
    f.poll();
    f.poll();
    assert_eq!(
        f.merges(1).len(),
        1,
        "a refused merge was sent again with nothing changed"
    );
}

#[test]
fn behind_with_a_zero_approval_rule_updates_the_branch_once_per_head() {
    let mut f = fixture(Some(AUTO_DOCS), &[pr(1).with_state("behind")]);
    f.fake
        .route("PUT", "/repos/o/r/pulls/1/update-branch", 202, json!({}));
    f.poll();
    let updates = f.updates(1);
    assert_eq!(updates.len(), 1);
    assert_eq!(updates[0].json(), json!({"expected_head_sha": "h1"}));
    assert!(f.merges(1).is_empty());
    // A change on the same head: judged again, no second update.
    serve(
        &f.fake,
        Some(AUTO_DOCS),
        &[pr(1).with_state("behind").with_label("x")],
    );
    assert_eq!(f.poll().evaluations, 1);
    assert_eq!(f.updates(1).len(), 1);
    // A new head that's still behind: one more.
    serve(
        &f.fake,
        Some(AUTO_DOCS),
        &[pr(1).with_state("behind").with_head("h1b")],
    );
    f.poll();
    assert_eq!(f.updates(1).len(), 2);
    let log = f.log_kind("update_branch");
    assert_eq!(log.len(), 2);
    assert!(log.iter().all(|e| e["outcome"] == "requested"));
}

#[test]
fn behind_with_an_approvals_rule_isnt_updated_and_the_check_says_behind() {
    let mut f = fixture(Some(AUTO_APPROVED), &[pr(1).with_state("behind")]);
    f.poll();
    assert!(f.updates(1).is_empty());
    let checks = f.checks();
    assert!(checks[0].2.contains("Behind main"), "{:?}", checks[0]);
    assert!(checks[0].0.starts_with("Blocked"), "{:?}", checks[0]);
    assert_eq!(checks[0].1, "neutral", "{:?}", checks[0]);
    let verdicts = f.log_kind("verdict");
    assert_eq!(verdicts.len(), 1);
    assert_eq!(verdicts[0]["verdict"], "blocked");
}

#[test]
fn a_paused_repository_says_so_and_merges_nothing_until_resumed() {
    let mut f = fixture(Some(AUTO_DOCS), &[pr(1)]);
    state::pause(&f.state(), Some(REPO), "kk", 1_766_000_000).unwrap();
    f.poll();
    assert_eq!(f.checks()[0].0, "Paused by kk");
    assert!(f.merges(1).is_empty());
    assert_eq!(f.poll().evaluations, 0);
    state::resume(&f.state(), Some(REPO)).unwrap();
    assert_eq!(f.poll().merges, 1);
    assert_eq!(f.merges(1).len(), 1);
}

#[test]
fn an_unreadable_pause_file_counts_as_paused() {
    let mut f = fixture(Some(AUTO_DOCS), &[pr(1)]);
    std::fs::create_dir_all(f.state()).unwrap();
    std::fs::write(f.state().join("pause.json"), "{not json").unwrap();
    f.poll();
    assert!(f.merges(1).is_empty());
    assert_eq!(f.checks()[0].0, "Paused by an unreadable pause file");
}

#[test]
fn a_pause_after_the_verdict_cancels_the_merge_and_resume_lets_it_through() {
    let mut f = fixture(Some(AUTO_DOCS), &[pr(1)]);
    let state = f.state();
    f.fake
        .route_with("POST", "/repos/o/r/check-runs", move |_| {
            state::pause(&state, Some(REPO), "kk", 1_766_000_000).unwrap();
            Response::json(201, json!({"id": 900}))
        });
    let stats = f.poll();
    assert_eq!(stats.merges, 0);
    assert!(f.merges(1).is_empty(), "the merge wasn't sent");
    let log = f.log_kind("merge");
    assert_eq!(log.len(), 1);
    assert_eq!(log[0]["outcome"], "cancelled");

    f.fake
        .route("POST", "/repos/o/r/check-runs", 201, json!({"id": 901}));
    f.poll();
    assert_eq!(f.checks().last().unwrap().0, "Paused by kk");
    assert!(f.merges(1).is_empty());
    assert_eq!(
        f.log_kind("merge").len(),
        1,
        "a pause seen at the verdict isn't a cancelled merge"
    );

    state::resume(&f.state(), None).unwrap();
    assert_eq!(f.poll().merges, 1);
    assert_eq!(f.log_kind("merge")[1]["outcome"], "merged");
}

#[test]
fn the_log_holds_one_verdict_per_change() {
    let mut f = fixture(Some(AUTO_APPROVED), &[pr(1)]);
    f.poll();
    f.poll();
    // A label changes the snapshot but not the verdict.
    serve(&f.fake, Some(AUTO_APPROVED), &[pr(1).with_label("x")]);
    assert_eq!(f.poll().evaluations, 1);
    assert_eq!(f.log_kind("verdict").len(), 1);
    serve(&f.fake, Some(AUTO_APPROVED), &[pr(1).draft()]);
    f.poll();
    let verdicts = f.log_kind("verdict");
    assert_eq!(verdicts.len(), 2);
    assert_eq!(verdicts[0]["rule"], "Reviewed");
    assert_eq!(verdicts[1]["pr"], 1);
    assert!(
        verdicts[1]["reasons"]
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r == "Draft")
    );
}

#[test]
fn without_a_jev_key_a_jev_condition_says_jev_isnt_set_up() {
    let mut f = fixture(Some(ASK_JEV), &[pr(1)]);
    f.poll();
    let checks = f.checks();
    assert!(
        checks[0].2.contains(crate::jev::NOT_SET_UP),
        "{:?}",
        checks[0]
    );
    assert!(f.merges(1).is_empty());
}

#[test]
fn a_repository_that_cant_be_read_is_an_error_logged_once_and_nothing_is_posted() {
    let mut f = fixture(Some(AUTO_DOCS), &[pr(1)]);
    f.fake
        .route("GET", "/repos/o/r", 500, json!({"message": "Server Error"}));
    let stats = f.poll();
    assert_eq!(stats.errors.len(), 1);
    assert!(stats.errors[0].contains("o/r"), "{:?}", stats.errors);
    assert_eq!(f.poll().errors.len(), 1);
    assert_eq!(f.log_kind("error").len(), 1);
    assert!(f.checks().is_empty() && f.merges(1).is_empty());
    let log = std::fs::read_to_string(f.state().join("log.jsonl")).unwrap();
    assert!(!log.contains("ghs_secret"));
    // Recovered: it merges.
    f.fake
        .route("GET", "/repos/o/r", 200, json!({"default_branch": "main"}));
    assert_eq!(f.poll().merges, 1);
}

#[test]
fn closed_pull_requests_and_uninstalled_repositories_are_forgotten() {
    let mut f = fixture(Some(AUTO_APPROVED), &[pr(1), pr(2)]);
    f.poll();
    assert_eq!(f.poller.prs.len(), 2);
    serve(&f.fake, Some(AUTO_APPROVED), &[pr(2)]);
    f.poll();
    assert_eq!(f.poller.prs.len(), 1);
    f.fake.route(
        "GET",
        "/installation/repositories",
        200,
        json!({"total_count": 0, "repositories": []}),
    );
    let stats = f.poll();
    assert_eq!(stats.repos, 0);
    assert!(f.poller.prs.is_empty());
}

#[test]
fn a_signed_webhook_polls_its_repository_before_the_interval() {
    let secret_dir = tempfile::tempdir().unwrap();
    let secret = private_file(secret_dir.path(), "hook", "  s3cret\n");
    let mut f = fixture_with(Some(AUTO_APPROVED), &[pr(1)], |c| {
        c.webhook = Some(Webhook {
            listen: "127.0.0.1:0".into(),
            secret_path: secret.clone(),
        })
    });
    f.poll();
    serve(&f.fake, Some(AUTO_APPROVED), &[pr(1).draft()]);
    let addr = f.poller._listener.as_ref().unwrap().local_addr();
    let body = r#"{"action":"edited","repository":{"full_name":"o/r"}}"#;
    let tag = ring::hmac::sign(
        &ring::hmac::Key::new(ring::hmac::HMAC_SHA256, b"s3cret"),
        body.as_bytes(),
    );
    let hex: String = tag.as_ref().iter().map(|b| format!("{b:02x}")).collect();
    let request = format!(
        "POST / HTTP/1.1\r\nHost: x\r\nContent-Type: application/json\r\nX-GitHub-Event: pull_request\r\nX-GitHub-Delivery: d-1\r\nX-Hub-Signature-256: sha256={hex}\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    );
    use std::io::{Read, Write};
    let mut s = std::net::TcpStream::connect(addr).unwrap();
    s.write_all(request.as_bytes()).unwrap();
    let mut reply = String::new();
    let _ = s.read_to_string(&mut reply);
    assert!(reply.starts_with("HTTP/1.1 202"), "{reply}");

    let start = Instant::now();
    let stats = f.poller.step();
    assert!(start.elapsed() < Duration::from_secs(30));
    assert_eq!((stats.repos, stats.evaluations), (1, 1));
    assert!(f.checks().last().unwrap().2.contains("Draft"));
}

#[test]
fn without_a_webhook_the_interval_picks_the_change_up() {
    let mut f = fixture(Some(AUTO_APPROVED), &[pr(1)]);
    f.poller.interval = Duration::from_millis(100);
    // The interval runs from the start of the last full poll, so time from there: a slow poll on a busy machine
    // leaves less of the interval for `step` to wait.
    let start = Instant::now();
    f.poll();
    serve(&f.fake, Some(AUTO_APPROVED), &[pr(1).draft()]);
    let stats = f.poller.step();
    assert!(start.elapsed() >= Duration::from_millis(90));
    assert_eq!(stats.evaluations, 1);
}

#[test]
fn a_wake_for_an_unknown_repository_polls_everything() {
    let mut f = fixture(Some(AUTO_APPROVED), &[pr(1)]);
    f.poll();
    serve(&f.fake, Some(AUTO_APPROVED), &[pr(1).draft()]);
    f.poller._sender.send(Wake::Repo("x/y".into())).unwrap();
    let before = f.fake.requests_to("GET", "/app/installations").len();
    let stats = f.poller.step();
    assert_eq!(
        f.fake.requests_to("GET", "/app/installations").len(),
        before + 1
    );
    assert_eq!((stats.repos, stats.evaluations), (1, 1));
}

#[test]
fn new_explains_a_key_github_rejects() {
    let fake = FakeGithub::start();
    fake.route(
        "GET",
        "/app",
        401,
        json!({"message": "A JSON web token could not be decoded"}),
    );
    let dir = tempfile::tempdir().unwrap();
    let Err(e) = Poller::new(config(dir.path(), &fake.url)) else {
        panic!("a rejected key starts nothing");
    };
    assert!(
        e.contains("app_id") && e.contains("A JSON web token could not be decoded"),
        "{e}"
    );
    assert!(!e.contains("BEGIN"));
}

#[test]
fn new_refuses_a_webhook_secret_others_can_read() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let secret = private_file(dir.path(), "hook", "s3cret");
    std::fs::set_permissions(&secret, std::fs::Permissions::from_mode(0o644)).unwrap();
    let fake = FakeGithub::start();
    app_routes(&fake);
    let mut c = config(dir.path(), &fake.url);
    c.webhook = Some(Webhook {
        listen: "127.0.0.1:0".into(),
        secret_path: secret,
    });
    let Err(e) = Poller::new(c) else {
        panic!("a readable secret starts nothing");
    };
    assert!(e.contains("chmod 600"), "{e}");
    assert!(!e.contains("s3cret"));
}

#[test]
fn new_refuses_an_empty_webhook_secret() {
    let dir = tempfile::tempdir().unwrap();
    let secret = private_file(dir.path(), "hook", " \n");
    let fake = FakeGithub::start();
    app_routes(&fake);
    let mut c = config(dir.path(), &fake.url);
    c.webhook = Some(Webhook {
        listen: "127.0.0.1:0".into(),
        secret_path: secret,
    });
    assert!(Poller::new(c).is_err());
}

/// Sends `Wake::Repo(REPO)` every 20 ms until the returned flag is set.
fn wake_steadily(
    f: &Fixture,
) -> (
    Arc<std::sync::atomic::AtomicBool>,
    std::thread::JoinHandle<()>,
) {
    let sender = f.poller._sender.clone();
    let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let flag = stop.clone();
    let thread = std::thread::spawn(move || {
        while !flag.load(std::sync::atomic::Ordering::SeqCst) {
            let _ = sender.send(Wake::Repo(REPO.into()));
            std::thread::sleep(Duration::from_millis(20));
        }
    });
    (stop, thread)
}

#[test]
fn a_steady_stream_of_wakes_for_one_repository_doesnt_hold_off_the_full_pass() {
    let mut f = fixture(Some(AUTO_APPROVED), &[pr(1)]);
    f.poller.interval = Duration::from_millis(150);
    f.poll();
    let before = f.fake.requests_to("GET", "/app/installations").len();
    let (stop, thread) = wake_steadily(&f);
    let start = Instant::now();
    while start.elapsed() < Duration::from_millis(1500) {
        f.poller.step();
    }
    stop.store(true, std::sync::atomic::Ordering::SeqCst);
    thread.join().unwrap();
    let full = f.fake.requests_to("GET", "/app/installations").len() - before;
    assert!(
        full >= 5,
        "{full} full passes in 1.5 s with a 150 ms interval"
    );
}

#[test]
fn wakes_for_one_repository_poll_it_at_most_once_per_two_seconds() {
    let mut f = fixture(Some(AUTO_APPROVED), &[pr(1)]);
    f.poller.interval = Duration::from_secs(60);
    f.poll();
    let lists = |f: &Fixture| f.fake.requests_to("GET", "/repos/o/r/pulls").len();
    let base = lists(&f);
    f.poller._sender.send(Wake::Repo(REPO.into())).unwrap();
    let start = Instant::now();
    assert_eq!(f.poller.step().repos, 1);
    assert_eq!(lists(&f), base + 1);
    // A burst right after: held back to two seconds after the last wake-driven poll, then polled once.
    for _ in 0..20 {
        f.poller._sender.send(Wake::Repo(REPO.into())).unwrap();
    }
    assert_eq!(f.poller.step().repos, 1);
    assert!(
        start.elapsed() >= Duration::from_millis(1900),
        "{:?}",
        start.elapsed()
    );
    assert_eq!(lists(&f), base + 2, "the burst was one poll");
    // Nothing more is due: the next step waits on new wakes, not the old burst.
    f.poller._sender.send(Wake::Repo(REPO.into())).unwrap();
    let again = Instant::now();
    assert_eq!(f.poller.step().repos, 1);
    assert!(again.elapsed() >= Duration::from_millis(1900));
    assert_eq!(lists(&f), base + 3);
}

#[test]
fn a_merge_that_keeps_failing_is_logged_once_until_its_text_changes() {
    let mut f = fixture(Some(AUTO_DOCS), &[pr(1)]);
    f.fake.route_with("PUT", "/repos/o/r/pulls/1/merge", |_| {
        Response::json(502, json!({"message": "Bad Gateway"}))
    });
    for _ in 0..5 {
        assert_eq!(f.poll().errors.len(), 1);
    }
    assert_eq!(
        f.merges(1).len(),
        5,
        "retried each pass: the head is pinned"
    );
    assert_eq!(f.log_kind("merge").len(), 1);
    assert_eq!(f.log_kind("merge")[0]["outcome"], "failed");
    assert_eq!(f.log_kind("error").len(), 1);
    // A different failure is news.
    f.fake.route_with("PUT", "/repos/o/r/pulls/1/merge", |_| {
        Response::json(503, json!({"message": "Unavailable"}))
    });
    f.poll();
    f.poll();
    assert_eq!(f.log_kind("merge").len(), 2);
    assert_eq!(f.log_kind("error").len(), 2);
    // Merged at last.
    f.fake.route_with("PUT", "/repos/o/r/pulls/1/merge", |_| {
        Response::json(200, json!({"merged": true}))
    });
    f.poll();
    assert_eq!(f.log_kind("merge").last().unwrap()["outcome"], "merged");
}

#[test]
fn a_branch_update_that_keeps_failing_is_logged_once() {
    let mut f = fixture(Some(AUTO_DOCS), &[pr(1).with_state("behind")]);
    f.fake.route(
        "PUT",
        "/repos/o/r/pulls/1/update-branch",
        502,
        json!({"message": "Bad Gateway"}),
    );
    for _ in 0..5 {
        f.poll();
    }
    assert_eq!(f.updates(1).len(), 5);
    assert_eq!(f.log_kind("update_branch").len(), 1);
    assert_eq!(f.log_kind("error").len(), 1);
}

#[test]
fn a_pause_typed_in_another_case_stops_the_merge() {
    let mut f = fixture(Some(AUTO_DOCS), &[pr(1)]);
    state::pause(&f.state(), Some("O/R"), "kk", 1_766_000_000).unwrap();
    f.poll();
    assert!(f.merges(1).is_empty());
    assert_eq!(f.checks()[0].0, "Paused by kk");
}

#[test]
fn one_pass_that_cant_read_a_pull_request_keeps_what_the_poller_knew_about_it() {
    let mut f = fixture(Some(AUTO_DOCS), &[pr(1)]);
    f.fake.route_with("PUT", "/repos/o/r/pulls/1/merge", |_| {
        Response::json(405, json!({"message": "Repository rule violations found"}))
    });
    f.poll();
    f.fake.route(
        "GET",
        "/repos/o/r/pulls/1/reviews",
        502,
        json!({"message": "Bad Gateway"}),
    );
    assert_eq!(f.poll().errors.len(), 1);
    serve(&f.fake, Some(AUTO_DOCS), &[pr(1)]);
    f.poll();
    f.poll();
    assert_eq!(
        f.merges(1).len(),
        1,
        "the refused merge was sent again with nothing about the pull request changed"
    );
    assert_eq!(f.log_kind("verdict").len(), 1);
}

#[test]
fn one_pass_that_cant_read_a_behind_pull_request_doesnt_update_its_branch_again() {
    let mut f = fixture(Some(AUTO_DOCS), &[pr(1).with_state("behind")]);
    f.fake.route(
        "PUT",
        "/repos/o/r/pulls/1/update-branch",
        202,
        json!({"message": "Updating pull request branch."}),
    );
    f.poll();
    f.fake.route(
        "GET",
        "/repos/o/r/issues/1/comments",
        500,
        json!({"message": "Server Error"}),
    );
    f.poll();
    serve(&f.fake, Some(AUTO_DOCS), &[pr(1).with_state("behind")]);
    f.poll();
    assert_eq!(f.updates(1).len(), 1);
}

/// What the poll records while GitHub's rate limit holds until `until`.
fn waiting(until: i64) -> String {
    crate::github::Error::RateLimited { until }.to_string()
}

#[test]
fn a_rate_limited_installation_waits_for_the_reset_and_logs_one_error() {
    let mut f = fixture(Some(AUTO_DOCS), &[pr(1)]);
    let reset = crate::now() + 600;
    f.fake.route_headers(
        "GET",
        "/repos/o/r",
        403,
        json!({"message": "API rate limit exceeded for installation ID 1."}),
        &[
            ("x-ratelimit-remaining", "0"),
            ("x-ratelimit-reset", &reset.to_string()),
        ],
    );
    let stats = f.poll();
    assert_eq!(stats.errors, vec![waiting(reset)]);
    assert!(stats.errors[0].starts_with("GitHub's rate limit: waiting until "));
    assert!(stats.errors[0].ends_with(" UTC"));
    f.fake.clear_requests();
    for _ in 0..3 {
        let stats = f.poll();
        assert_eq!(stats.errors, vec![waiting(reset)]);
    }
    // The installation sent nothing more: no repository list, no token, no reads, no writes.
    let sent: Vec<String> = f
        .fake
        .requests()
        .iter()
        .map(|r| r.path_only().to_string())
        .collect();
    assert!(sent.iter().all(|p| p == "/app/installations"), "{sent:?}");
    let errors = f.log_kind("error");
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert_eq!(errors[0]["message"], json!(waiting(reset)));
    assert!(f.checks().is_empty() && f.merges(1).is_empty());
}

#[test]
fn a_rate_limit_hit_reading_one_pull_request_stops_the_rest_of_the_repository() {
    let mut f = fixture(Some(AUTO_DOCS), &[pr(1), pr(2)]);
    let reset = crate::now() + 600;
    f.fake.route_headers(
        "GET",
        "/repos/o/r/pulls/1",
        403,
        json!({"message": "API rate limit exceeded"}),
        &[
            ("x-ratelimit-remaining", "0"),
            ("x-ratelimit-reset", &reset.to_string()),
        ],
    );
    let stats = f.poll();
    assert_eq!(stats.errors, vec![waiting(reset)]);
    assert!(f.fake.requests_to("GET", "/repos/o/r/pulls/2").is_empty());
    assert!(f.checks().is_empty() && f.merges(1).is_empty() && f.merges(2).is_empty());
    assert_eq!(f.poll().errors, vec![waiting(reset)]);
    assert_eq!(f.log_kind("error").len(), 1);
}

#[test]
fn a_rate_limit_on_the_apps_own_requests_waits_too() {
    let mut f = fixture(Some(AUTO_DOCS), &[pr(1)]);
    f.fake.route_headers(
        "GET",
        "/app/installations",
        429,
        json!({"message": "You have exceeded a secondary rate limit."}),
        &[("retry-after", "600")],
    );
    let stats = f.poll();
    assert_eq!(stats.errors.len(), 1);
    let Some(text) = stats.errors.last() else {
        unreachable!()
    };
    assert!(
        text.starts_with("GitHub's rate limit: waiting until "),
        "{text}"
    );
    f.fake.clear_requests();
    assert_eq!(f.poll().errors, stats.errors);
    assert!(f.fake.requests().is_empty());
    assert_eq!(f.log_kind("error").len(), 1);
}

#[test]
fn once_the_wait_is_over_the_installation_is_polled_again() {
    let mut f = fixture(Some(AUTO_DOCS), &[pr(1)]);
    f.fake.route_headers(
        "GET",
        "/repos/o/r",
        429,
        json!({"message": "slow down"}),
        &[("retry-after", "1")],
    );
    assert_eq!(f.poll().errors.len(), 1);
    f.fake
        .route("GET", "/repos/o/r", 200, json!({"default_branch": "main"}));
    std::thread::sleep(Duration::from_millis(2100));
    let stats = f.poll();
    assert!(stats.errors.is_empty(), "{:?}", stats.errors);
    assert_eq!(stats.merges, 1);
}

#[test]
fn the_last_error_of_a_poll_is_what_it_records() {
    let mut f = fixture(Some(AUTO_DOCS), &[pr(1)]);
    assert_eq!(last_error(&f.poll()), None);
    f.fake
        .route("GET", "/repos/o/r", 500, json!({"message": "Server Error"}));
    let stats = f.poll();
    assert_eq!(last_error(&stats), stats.errors.last().cloned());
    assert!(last_error(&stats).is_some_and(|e| e.contains("o/r")));
}

#[test]
fn only_a_full_pass_records_the_poll() {
    let mut f = fixture(Some(AUTO_DOCS), &[pr(1)]);
    f.poll();
    f.fake.route(
        "GET",
        "/app/installations",
        500,
        json!({"message": "Server Error"}),
    );
    let failing = f.poll();
    let path = f.state().join("status.json");
    let recorded = || {
        let text = std::fs::read_to_string(&path).unwrap();
        serde_json::from_str::<status::PollRecord>(&text).unwrap()
    };
    let full = recorded();
    assert!(full.error.is_some(), "{:?}", failing.errors);
    // A webhook wakes one repository the poller already knows; that poll goes fine.
    let one = f.poller.poll_once(Some(REPO));
    assert_eq!(one.repos, 1);
    assert_eq!(recorded(), full, "the failing full pass still shows");
}
