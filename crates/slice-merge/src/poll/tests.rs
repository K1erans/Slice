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
    comments: Value,
    /// When the head's check suite was created.
    suite_at: String,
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
        comments: json!([]),
        suite_at: "2026-12-19T00:00:00Z".into(),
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
    fake.route(
        "POST",
        "/repos/o/r/issues/1/comments",
        201,
        json!({"id": 3}),
    );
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
            p.comments.clone(),
        );
        let commit = format!("/repos/o/r/commits/{head}");
        fake.route("GET", &format!("{commit}/check-runs"), 200, p.runs.clone());
        fake.route("GET", &format!("{commit}/statuses"), 200, json!([]));
        fake.route(
            "GET",
            &format!("{commit}/check-suites"),
            200,
            json!({"total_count": 1, "check_suites": [{"id": 1, "created_at": p.suite_at}]}),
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

/// Routes `o/r`'s review settings file on `main` (None: no file).
fn serve_settings(fake: &FakeGithub, settings: Option<&str>) {
    let path = "/repos/o/r/contents/.github/slice-review.yml?ref=main";
    match settings {
        Some(text) => fake.route("GET", path, 200, file_body(text)),
        None => fake.unroute("GET", path),
    }
}

/// Routes the commit `o/r`'s `main` points at.
fn serve_tip(fake: &FakeGithub, sha: &str) {
    fake.route(
        "GET",
        "/repos/o/r/git/ref/heads/main",
        200,
        json!({"ref": "refs/heads/main", "object": {"sha": sha, "type": "commit"}}),
    );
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
    /// Comments posted on pull request `n`'s conversation: their bodies.
    fn comments(&self, n: u64) -> Vec<String> {
        self.fake
            .requests_to("POST", &format!("/repos/o/r/issues/{n}/comments"))
            .iter()
            .map(|r| r.json()["body"].as_str().unwrap_or_default().to_string())
            .collect()
    }
    /// The App's report in each check-run write that carries one, oldest first.
    fn reports(&self) -> Vec<AppReport> {
        self.fake
            .requests()
            .into_iter()
            .filter(|r| r.path_only().starts_with("/repos/o/r/check-runs"))
            .filter_map(|r| {
                slice_core::rules::app_report::read(r.json()["output"]["text"].as_str()?)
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
    serve_tip(&f.fake, "c1");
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

/// GitHub sends no ETag with a 404, so asking for a missing file again is never a free 304.
#[test]
fn a_missing_rules_or_settings_file_costs_nothing_once_settled() {
    let mut charged = vec![];
    for (rules, settings) in [
        (Some(AUTO_APPROVED), Some("{}\n")),
        (Some(AUTO_APPROVED), None),
        (None, Some("{}\n")),
        (None, None),
    ] {
        let mut f = fixture(rules, &[pr(1)]);
        serve_settings(&f.fake, settings);
        serve_tip(&f.fake, "c1");
        f.poll();
        f.poll();
        let before = f.poller.github.requests();
        assert!(f.poll().errors.is_empty());
        let after = f.poller.github.requests();
        charged.push((after.sent - before.sent) - (after.not_modified - before.not_modified));
    }
    assert_eq!(charged, [0, 0, 0, 0], "charged requests per settled pass");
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

/// Each pull request in `prs` with the check run the App last posted on its head, as GitHub lists it.
fn with_posted(f: &Fixture, prs: &[Pr]) -> Vec<Pr> {
    let posts = f.fake.requests_to("POST", "/repos/o/r/check-runs");
    prs.iter()
        .map(|p| {
            let mut p = p.clone();
            let head = json!(p.head());
            if let Some(post) = posts.iter().rev().find(|r| r.json()["head_sha"] == head) {
                let mut run = post.json();
                run["id"] = json!(900);
                run["app"] = json!({"slug": "slice-merge"});
                p.runs = json!({"total_count": 1, "check_runs": [run]});
            }
            p
        })
        .collect()
}

/// The App can only say "No rules file" here, so it reads what that takes: the list, and each head's check runs.
#[test]
fn without_a_rules_file_a_settled_pass_reads_only_the_list_and_each_heads_check_runs() {
    let prs: Vec<Pr> = (1..=5).map(pr).collect();
    let mut f = fixture(None, &prs);
    serve_tip(&f.fake, "c1");
    f.poll();
    serve(&f.fake, None, &with_posted(&f, &prs));
    f.poll();
    f.fake.clear_requests();
    let before = f.poller.github.requests();
    let stats = f.poll();
    let after = f.poller.github.requests();
    assert_eq!((stats.evaluations, stats.errors.len()), (0, 0));
    let sent = after.sent - before.sent;
    let charged = sent - (after.not_modified - before.not_modified);
    let mut asked: Vec<String> = f
        .fake
        .requests()
        .iter()
        .map(|r| format!("{} {}", r.method, r.path_only()))
        .collect();
    asked.sort();
    assert_eq!(
        asked,
        [
            "GET /app/installations",
            "GET /installation/repositories",
            "GET /repos/o/r",
            "GET /repos/o/r/commits/h1/check-runs",
            "GET /repos/o/r/commits/h2/check-runs",
            "GET /repos/o/r/commits/h3/check-runs",
            "GET /repos/o/r/commits/h4/check-runs",
            "GET /repos/o/r/commits/h5/check-runs",
            "GET /repos/o/r/git/ref/heads/main",
            "GET /repos/o/r/pulls",
        ],
        "{sent} sent, {charged} charged"
    );
    assert_eq!((sent, charged), (10, 0));
}

#[test]
fn without_a_rules_file_every_pull_request_gets_the_same_check_report_and_log_line() {
    let mut fork = pr(2);
    fork.pull["head"]["repo"] = json!({"full_name": "someone/r"});
    let prs = [pr(1).draft(), fork, pr(3).with_state("behind")];
    let mut f = fixture_with(None, &prs, |c| {
        let mut heads = HeadsSeen::load(&c.state_dir);
        for n in 1..=3 {
            heads.see(REPO, n, &format!("h{n}"), 1_000);
        }
        heads.save(&c.state_dir).expect("the heads file is written");
    });
    serve_settings(&f.fake, Some("bots: nonsense\n"));
    assert!(f.poll().errors.is_empty());
    let posts = f.fake.requests_to("POST", "/repos/o/r/check-runs");
    let bodies: Vec<Value> = posts.iter().map(Request::json).collect();
    let want: Vec<Value> = (1..=3)
        .map(|n| {
            json!({
                "name": "Slice merge", "status": "completed", "conclusion": "neutral",
                "head_sha": format!("h{n}"),
                "output": {
                    "title": "No rules file",
                    "summary": "This repository has no `.github/slice-merge.yml` on its default branch, so the App \
                                merges nothing here until one is added there.",
                    "text": format!(
                        "<!-- slice-merge-report v1 {{\"head\":\"h{n}\",\"head_seen\":1000,\"jev\":[]}} -->"
                    ),
                },
            })
        })
        .collect();
    assert_eq!(bodies, want);
    let verdicts = f.log_kind("verdict");
    let logged: Vec<_> = verdicts
        .iter()
        .map(|e| (e["pr"].clone(), e["head"].clone(), e["verdict"].clone()))
        .collect();
    let want: Vec<_> = (1..=3)
        .map(|n| (json!(n), json!(format!("h{n}")), json!("none")))
        .collect();
    assert_eq!(logged, want);

    // Nothing is posted or logged again: not on the next pass, not while paused, not after a restart.
    serve(&f.fake, None, &with_posted(&f, &prs));
    f.fake.clear_requests();
    f.poll();
    state::pause(&f.state(), Some(REPO), "kim", false, 5).expect("pause");
    f.poll();
    assert_eq!(f.log_kind("verdict").len(), 3);
    let mut again = Poller::new(config_like(&f)).expect("the poller starts");
    again.poll_once(None);
    assert!(f.checks().is_empty(), "{:?}", f.checks());
    assert!(f.updates(3).is_empty());
}

#[test]
fn a_rules_file_added_later_is_read_and_judged_in_full_in_that_pass() {
    let mut f = fixture(None, &[pr(1)]);
    f.poll();
    f.poll();
    serve(&f.fake, Some(AUTO_DOCS), &[pr(1)]);
    f.fake.clear_requests();
    let stats = f.poll();
    assert_eq!((stats.evaluations, stats.merges), (1, 1));
    assert_eq!(f.merges(1).len(), 1);

    // A broken one is judged too.
    let mut f = fixture(None, &[pr(1)]);
    f.poll();
    serve(&f.fake, Some(BROKEN), &with_posted(&f, &[pr(1)]));
    f.poll();
    assert_eq!(f.checks().last().map(|c| c.1.as_str()), Some("failure"));
}

#[test]
fn a_deleted_rules_file_is_said_on_the_next_pass_with_nothing_more_read() {
    let mut f = fixture(Some(BROKEN), &[pr(1)]);
    f.poll();
    serve(&f.fake, None, &with_posted(&f, &[pr(1)]));
    f.fake.clear_requests();
    f.poll();
    assert!(f.fake.requests_to("GET", "/repos/o/r/pulls/1").is_empty());
    assert_eq!(
        f.checks().last().map(|c| c.0.as_str()),
        Some("No rules file")
    );
}

/// When a head arrived decides which bot scores count for it, so it's recorded while there are no rules yet.
#[test]
fn a_head_is_first_seen_when_it_arrives_though_there_is_no_rules_file_yet() {
    let mut f = fixture_with(None, &[pr(1)], |c| {
        let mut heads = HeadsSeen::load(&c.state_dir);
        heads.see(REPO, 1, "h1", 1_000);
        heads.save(&c.state_dir).expect("the heads file is written");
    });
    f.poll();
    // Kept while the head stays, into the pass that finds a rules file.
    serve(&f.fake, Some(AUTO_APPROVED), &[pr(1)]);
    f.poll();
    assert_eq!(f.reports().last().and_then(|r| r.head_seen), Some(1_000));
    // A new head counts from the pass that lists it.
    let pushed = [pr(1).with_head("h1b")];
    serve(&f.fake, None, &pushed);
    f.poll();
    assert!(head_recorded(&f, 1, "h1b"));
    let report = f.reports().pop().expect("a report");
    assert_eq!(report.head, "h1b");
    assert!(report.head_seen.is_some_and(|at| at > 1_000));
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
    state::pause(&f.state(), Some(REPO), "kk", false, 1_766_000_000).unwrap();
    f.poll();
    assert_eq!(f.checks()[0].0, "Paused by kk");
    assert!(f.merges(1).is_empty());
    assert_eq!(f.poll().evaluations, 0);
    state::resume(&f.state(), Some(REPO)).unwrap();
    assert_eq!(f.poll().merges, 1);
    assert_eq!(f.merges(1).len(), 1);
}

#[test]
fn a_pause_that_keeps_updating_branches_updates_a_behind_branch_and_merges_nothing() {
    let mut f = fixture(Some(AUTO_DOCS), &[pr(1).with_state("behind"), pr(2)]);
    f.fake
        .route("PUT", "/repos/o/r/pulls/1/update-branch", 202, json!({}));
    state::pause(&f.state(), Some(REPO), "kk", true, 1_766_000_000).unwrap();
    f.poll();
    assert_eq!(
        f.updates(1).len(),
        1,
        "the behind branch is brought up to date"
    );
    assert!(f.merges(2).is_empty(), "a ready pull request isn't merged");
    assert_eq!(f.log_kind("update_branch")[0]["outcome"], "requested");
    assert!(f.log_kind("merge").is_empty());
}

#[test]
fn a_pause_without_branch_updates_leaves_a_behind_branch_alone() {
    let mut f = fixture(Some(AUTO_DOCS), &[pr(1).with_state("behind")]);
    f.fake
        .route("PUT", "/repos/o/r/pulls/1/update-branch", 202, json!({}));
    state::pause(&f.state(), None, "kk", false, 1_766_000_000).unwrap();
    f.poll();
    assert!(f.updates(1).is_empty());
    assert!(f.log_kind("update_branch").is_empty());
}

#[test]
fn a_pause_without_branch_updates_after_the_verdict_cancels_the_update() {
    let mut f = fixture(Some(AUTO_DOCS), &[pr(1).with_state("behind")]);
    f.fake
        .route("PUT", "/repos/o/r/pulls/1/update-branch", 202, json!({}));
    state::pause(&f.state(), Some(REPO), "kk", true, 1_766_000_000).unwrap();
    let state = f.state();
    f.fake
        .route_with("POST", "/repos/o/r/check-runs", move |_| {
            state::pause(&state, Some(REPO), "kk", false, 1_766_000_001).unwrap();
            Response::json(201, json!({"id": 900}))
        });
    f.poll();
    assert!(f.updates(1).is_empty(), "the update wasn't sent");
    assert_eq!(f.log_kind("update_branch")[0]["outcome"], "cancelled");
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
            state::pause(&state, Some(REPO), "kk", false, 1_766_000_000).unwrap();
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

/// The verdict comes from facts read at the start of the poll; the pull request is read once more right before the
/// merge, and a change the verdict didn't see cancels it until the next poll judges it again.
#[test]
fn a_pull_request_that_changed_since_the_verdict_isnt_merged() {
    type Change = fn(Pr) -> Pr;
    let changes: [(&str, Change); 7] = [
        ("labelled do-not-merge", |p| p.with_label(" Do-Not-Merge")),
        ("a draft", Pr::draft),
        ("closed", |mut p| {
            p.pull["state"] = json!("closed");
            p
        }),
        ("merged", |mut p| {
            p.pull["state"] = json!("closed");
            p.pull["merged"] = json!(true);
            p
        }),
        ("pushed to", |p| p.with_head("h1b")),
        ("retargeted", |mut p| {
            p.pull["base"]["sha"] = json!("b1");
            p
        }),
        // A `base_branch` rule judged the old branch's name.
        ("retargeted to a branch at the same commit", |mut p| {
            p.pull["base"]["ref"] = json!("release");
            p
        }),
    ];
    for (what, change) in changes {
        let mut f = fixture(Some(AUTO_DOCS), &[pr(1)]);
        let (before, after) = (pr(1).pull, change(pr(1)).pull);
        let reads = std::sync::atomic::AtomicUsize::new(0);
        // The poll's own read sees the pull request as it was; the next one, as it is now.
        f.fake.route_with("GET", "/repos/o/r/pulls/1", move |_| {
            match reads.fetch_add(1, std::sync::atomic::Ordering::SeqCst) {
                0 => Response::json(200, before.clone()),
                _ => Response::json(200, after.clone()),
            }
        });
        let stats = f.poll();
        assert_eq!(stats.merges, 0, "{what}");
        assert!(f.merges(1).is_empty(), "{what}: the merge wasn't sent");
        let log = f.log_kind("merge");
        assert_eq!(log.len(), 1, "{what}");
        assert_eq!(log[0]["outcome"], "cancelled", "{what}");
        assert!(
            log[0]["message"]
                .as_str()
                .is_some_and(|m| m.ends_with("since the verdict")),
            "{what}: {log:?}"
        );
    }
    // Unchanged, it merges after the one extra read.
    let mut f = fixture(Some(AUTO_DOCS), &[pr(1)]);
    assert_eq!(f.poll().merges, 1);
    assert_eq!(f.fake.requests_to("GET", "/repos/o/r/pulls/1").len(), 2);
}

/// Merges docs changes on its own once `test` passed, unless labelled `hold`.
const HELD_DOCS: &str = "version: 1\nrules:\n  - name: Docs\n    mode: automatic\n    merge_method: squash\n    approvals: 0\n    when:\n      only_touches: [\"docs/**\"]\n      label_absent: [hold]\n      checks_passed: [test]\n";

/// The check runs on pr(1)'s head: `test`, completed as `conclusion`.
fn tested(conclusion: &str) -> Value {
    json!({"total_count": 1, "check_runs": [{
        "id": 7, "name": "test", "head_sha": "h1", "status": "completed", "conclusion": conclusion,
        "completed_at": "2026-12-19T00:01:00Z", "app": {"id": 2, "slug": "ci"}, "check_suite": {"id": 1},
        "output": {"title": "", "summary": ""},
    }]})
}

/// Any fact a rule reads can change between the poll's read and the merge: the pull request is read and judged again
/// right before the merge, and a verdict no longer Ready cancels it with the new verdict's reason.
#[test]
fn a_change_the_rules_see_after_the_read_cancels_the_merge() {
    let change_request = json!([{"id": 1, "user": {"login": "bob"}, "state": "CHANGES_REQUESTED", "body": "",
        "commit_id": "h1", "submitted_at": "2026-12-19T00:02:00Z"}]);
    let changes = [
        (
            "/repos/o/r/pulls/1",
            pr(1).pull,
            pr(1).with_label("hold").pull,
            "Has label hold",
        ),
        (
            "/repos/o/r/pulls/1/reviews",
            json!([]),
            change_request,
            "bob requested changes",
        ),
        (
            "/repos/o/r/commits/h1/check-runs",
            tested("success"),
            tested("failure"),
            "test failed",
        ),
    ];
    for (path, before, after, why) in changes {
        let mut p = pr(1);
        p.runs = tested("success");
        let mut f = fixture(Some(HELD_DOCS), &[p]);
        let reads = std::sync::atomic::AtomicUsize::new(0);
        // The poll's own read sees it as it was; every later one, as it is now.
        f.fake.route_with("GET", path, move |_| {
            match reads.fetch_add(1, std::sync::atomic::Ordering::SeqCst) {
                0 => Response::json(200, before.clone()),
                _ => Response::json(200, after.clone()),
            }
        });
        assert_eq!(f.poll().merges, 0, "{why}");
        assert!(f.merges(1).is_empty(), "{why}: the merge wasn't sent");
        let log = f.log_kind("merge");
        assert_eq!(log.len(), 1, "{why}");
        assert_eq!(log[0]["outcome"], "cancelled", "{why}");
        assert_eq!(
            log[0]["message"],
            format!("{why} since the verdict"),
            "{why}"
        );
        // The next poll judges it as it is now.
        f.poll();
        assert!(f.merges(1).is_empty(), "{why}");
        assert_eq!(f.log_kind("merge").len(), 1, "{why}");
    }
    // Unchanged, the same rule merges it once.
    let mut p = pr(1);
    p.runs = tested("success");
    let mut f = fixture(Some(HELD_DOCS), &[p]);
    assert_eq!(f.poll().merges, 1);
    assert_eq!(f.poll().merges, 0);
    assert_eq!(f.log_kind("merge")[0]["outcome"], "merged");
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
    let mut passes = Vec::new();
    let start = Instant::now();
    while passes.len() < 5 && start.elapsed() < Duration::from_secs(20) {
        f.poller.step();
        let full = f.fake.requests_to("GET", "/app/installations").len() - before;
        if full > passes.len() {
            passes.push(Instant::now());
        }
    }
    stop.store(true, std::sync::atomic::Ordering::SeqCst);
    thread.join().unwrap();
    assert_eq!(passes.len(), 5, "full passes in 20 s with a 150 ms interval");
    // A busy machine may delay some passes, but not every one.
    let quickest = passes.windows(2).map(|w| w[1] - w[0]).min().unwrap();
    assert!(quickest < Duration::from_secs(1), "{quickest:?} between passes");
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

/// Pull requests 1 to `count`, all Ready under [`AUTO_DOCS`]. Each merge moves `main`, and then GitHub reports the
/// others' mergeability as `unknown` for the next `unknown_reads(number)` reads.
fn ready_together(
    count: u64,
    unknown_reads: impl Fn(u64) -> usize + Copy + Send + Sync + 'static,
) -> Fixture {
    let prs: Vec<Pr> = (1..=count).map(pr).collect();
    let f = fixture(Some(AUTO_DOCS), &prs);
    serve_settings(&f.fake, Some("{}\n"));
    // The pull requests merged so far, and how often each open one was read since the last merge.
    let state = Arc::new(std::sync::Mutex::new((vec![], HashMap::new())));
    let reply = |req: &Request, tag: String, body: Value| {
        let status = match req.header("if-none-match") == Some(tag.as_str()) {
            true => 304,
            false => 200,
        };
        let mut reply = Response::json(status, body);
        if status == 304 {
            reply.body.clear();
        }
        reply.headers.push(("ETag".into(), tag));
        reply
    };
    let (shared, all) = (state.clone(), prs.clone());
    f.fake.route_with("GET", "/repos/o/r/pulls", move |req| {
        let merged = &shared.lock().unwrap().0;
        let open = all.iter().filter(|p| !merged.contains(&p.number));
        let list = open
            .map(|p| json!({"number": p.number, "head": {"sha": p.head()}}))
            .collect();
        reply(req, format!("\"{merged:?}\""), Value::Array(list))
    });
    for p in prs {
        let n = p.number;
        for merges in 1..count {
            let compare = format!("/repos/o/r/compare/b{merges}...h{n}");
            f.fake
                .route("GET", &compare, 200, json!({"files": p.files}));
        }
        let shared = state.clone();
        f.fake
            .route_with("GET", &format!("/repos/o/r/pulls/{n}"), move |req| {
                let (merged, reads) = &mut *shared.lock().unwrap();
                let read = reads.entry(n).or_insert(0);
                *read += 1;
                let merges = merged.len();
                let known = merges == 0 || *read > unknown_reads(n);
                let mut p = p.clone();
                p.pull["base"]["sha"] = json!(format!("b{merges}"));
                p = p.with_state(if known { "clean" } else { "unknown" });
                reply(req, format!("\"{n} {merges} {known}\""), p.pull)
            });
        let shared = state.clone();
        f.fake
            .route_with("PUT", &format!("/repos/o/r/pulls/{n}/merge"), move |_| {
                let (merged, reads) = &mut *shared.lock().unwrap();
                merged.push(n);
                reads.clear();
                Response::json(200, json!({"merged": true}))
            });
        let comments = format!("/repos/o/r/issues/{n}/comments");
        f.fake.route("POST", &comments, 201, json!({"id": 3}));
    }
    f
}

/// Runs `step` until a pass that lists the installations again: the next full pass. The repository's early polls
/// before it.
fn early_polls(f: &mut Fixture) -> usize {
    let lists = |f: &Fixture, path: &str| f.fake.requests_to("GET", path).len();
    let full = lists(f, "/app/installations");
    let before = lists(f, "/repos/o/r/pulls");
    while lists(f, "/app/installations") == full {
        f.poller.step();
    }
    lists(f, "/repos/o/r/pulls") - before - 1
}

#[test]
fn a_merge_that_cancels_others_polls_the_repository_again_after_the_gap() {
    // GitHub settles mergeability on the first poll after the merge, then only on the second.
    for (unknown_reads, polls) in [(1, 2), (2, 4)] {
        let mut f = ready_together(3, move |_| unknown_reads);
        f.fake.clear_requests();
        let start = Instant::now();
        let due = start + f.poller.interval;
        let mut merges = f.poller.step().merges;
        assert_eq!(merges, 1);
        for _ in 0..polls {
            merges += f.poller.step().merges;
        }
        assert_eq!(merges, 3, "{unknown_reads}");
        let took = start.elapsed();
        assert!(took >= WAKE_GAP * polls, "{took:?}");
        assert!(took < f.poller.interval, "{took:?}");
        assert!(f.poller.woken.is_empty(), "nothing is left to merge");
        let next = f.poller.next_full.saturating_duration_since(due);
        assert!(
            next < WAKE_GAP,
            "the next full pass is pushed back {next:?}"
        );
        // Each merge came right after its own re-check, whose last read is GraphQL.
        let requests = f.fake.requests();
        for n in 1..=3 {
            let merge = format!("/repos/o/r/pulls/{n}/merge");
            let at = requests.iter().position(|r| r.path == merge).unwrap();
            let graphql = &requests[at - 1];
            assert_eq!(graphql.path, "/graphql", "#{n}");
            assert_eq!(graphql.json()["variables"]["number"], json!(n));
        }
    }
}

#[test]
fn a_single_merge_causes_no_early_poll() {
    let mut f = ready_together(1, |_| 1);
    f.poller.interval = Duration::from_secs(3);
    assert_eq!(f.poller.step().merges, 1);
    assert_eq!(early_polls(&mut f), 0);

    // Nor does one beside a pull request that wasn't going to merge.
    let mut f = ready_together(2, |_| 1);
    f.fake.route(
        "GET",
        "/repos/o/r/pulls/2",
        200,
        pr(2).with_state("unknown").pull,
    );
    f.poller.interval = Duration::from_secs(3);
    assert_eq!(f.poller.step().merges, 1);
    assert_eq!(early_polls(&mut f), 0);
}

#[test]
fn a_mergeability_that_stays_unknown_is_retried_three_times() {
    let mut f = ready_together(2, |_| usize::MAX);
    f.poller.interval = Duration::from_secs(12);
    assert_eq!(f.poller.step().merges, 1);
    assert_eq!(early_polls(&mut f), 1 + UNKNOWN_RETRIES);
    assert!(f.poller.woken.is_empty(), "the full pass starts no more");
    assert!(f.merges(2).is_empty());
}

#[test]
fn a_cancelled_merge_still_unknown_is_retried_after_another_one_merges() {
    // #3 merges on the first early poll; #2 needs the full number of retries after that.
    let mut f = ready_together(3, |n| if n == 2 { UNKNOWN_RETRIES } else { 1 });
    assert_eq!(f.poller.step().merges, 1);
    assert_eq!(f.poller.step().merges, 1);
    assert_eq!((f.merges(2).len(), f.merges(3).len()), (0, 1));
    for _ in 0..UNKNOWN_RETRIES {
        assert_eq!(f.poller.step().merges, 0);
    }
    assert_eq!(f.poller.step().merges, 1);
    assert_eq!(f.merges(2).len(), 1);
}

#[test]
fn a_pause_stops_the_merges_and_the_early_polls_after_a_merge() {
    // Paused between the first merge and the early poll.
    let mut f = ready_together(3, |_| 1);
    assert_eq!(f.poller.step().merges, 1);
    state::pause(&f.state(), Some(REPO), "kk", false, 1_766_000_000).unwrap();
    assert_eq!(f.poller.step().merges, 0);
    assert!(f.merges(2).is_empty() && f.merges(3).is_empty());
    assert!(f.poller.woken.is_empty());

    // Paused right after the first merge: the pause cancels the others, so there's nothing to poll again for.
    let mut f = ready_together(3, |_| 1);
    let state = f.state();
    f.fake
        .route_with("POST", "/repos/o/r/issues/1/comments", move |_| {
            state::pause(&state, Some(REPO), "kk", false, 1_766_000_000).unwrap();
            Response::json(201, json!({"id": 3}))
        });
    assert_eq!(f.poller.step().merges, 1);
    assert!(f.poller.woken.is_empty());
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
    state::pause(&f.state(), Some("O/R"), "kk", false, 1_766_000_000).unwrap();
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

// ---- review settings ----

const BOT_SCORE: &str = "version: 1\nrules:\n  - name: Scored\n    mode: ask\n    approvals: 0\n    when:\n      bot_score: { from: \"greptile-apps[bot]\", at_least: 4 }\n";
const GREPTILE: &str = "bots:\n  \"greptile-apps[bot]\": { find: \"Confidence score: {n}/5\" }\n";

#[test]
fn without_a_settings_file_the_defaults_hold_and_with_one_its_templates_do() {
    let mut f = fixture(Some(BOT_SCORE), &[pr(1)]);
    f.poll();
    let first = f.checks();
    assert!(
        first[0]
            .2
            .contains("No template for greptile-apps[bot] in .github/slice-review.yml"),
        "{first:?}"
    );
    serve_settings(&f.fake, Some(GREPTILE));
    assert_eq!(f.poll().evaluations, 1, "a settings change judges again");
    let last = f.checks().last().cloned().expect("a check run");
    assert!(!last.2.contains("No template"), "{last:?}");
    assert!(last.2.contains("greptile-apps[bot]"), "{last:?}");
    assert_eq!(f.poll().evaluations, 0);
}

#[test]
fn a_settings_change_judges_every_pull_request_again() {
    let mut f = fixture(Some(AUTO_APPROVED), &[pr(1), pr(2)]);
    assert_eq!(f.poll().evaluations, 2);
    assert_eq!(f.poll().evaluations, 0);
    serve_settings(&f.fake, Some("jev:\n  skip: [\"vendor/**\"]\n"));
    assert_eq!(f.poll().evaluations, 2);
    assert_eq!(f.poll().evaluations, 0);
    serve_settings(&f.fake, None);
    assert_eq!(f.poll().evaluations, 2, "removing the file counts too");
}

#[test]
fn a_broken_settings_file_fails_the_check_naming_the_file_and_merges_nothing() {
    let mut f = fixture(Some(AUTO_DOCS), &[pr(1)]);
    serve_settings(&f.fake, Some("risk:\n  sensitive: oops\n"));
    let stats = f.poll();
    assert_eq!(stats.merges, 0);
    assert!(f.merges(1).is_empty());
    let checks = f.checks();
    assert_eq!(checks.len(), 1);
    let (title, state, summary) = &checks[0];
    assert_eq!(state, "failure");
    assert!(
        title.starts_with(
            "Blocked: The review settings file .github/slice-review.yml can't be read: line 2"
        ),
        "{title}"
    );
    assert!(summary.contains("`.github/slice-review.yml`"), "{summary}");
    assert_eq!(f.log_kind("verdict")[0]["verdict"], "error");
    // Fixed: judged again, and merged.
    serve_settings(&f.fake, Some("risk:\n  sensitive: []\n"));
    assert_eq!(f.poll().merges, 1);
}

// ---- Jev skips ----

const PNG: &str = "vendor/logo.png";

/// pr(1) with a binary file GitHub sent no diff for.
fn with_binary() -> Pr {
    let mut p = pr(1);
    p.files.as_array_mut().expect("a list").push(json!({
        "filename": PNG, "status": "added", "additions": 0, "deletions": 0,
    }));
    p
}

/// The App with a Jev key, Jev answering at the fake GitHub.
fn jev_fixture(settings: Option<&str>) -> Fixture {
    let f = fixture_with(Some(ASK_JEV), &[with_binary()], |c| {
        let dir = c.key_path.parent().expect("a folder").to_path_buf();
        c.jev_key_path = Some(private_file(&dir, "jev-key", "ts_test-key"));
        c.jev_url = c.api_url.clone();
    });
    serve_settings(&f.fake, settings);
    f
}

#[test]
fn a_binary_jev_skips_is_left_out_and_one_it_doesnt_stops_jev_naming_the_file() {
    let mut skipped = jev_fixture(Some("jev:\n  skip: [\"vendor/**\"]\n"));
    skipped.poll();
    let summary = &skipped.checks()[0].2;
    assert!(!summary.contains(PNG), "{summary}");
    assert!(summary.contains("Jev hasn't scored"), "{summary}");

    let mut judged = jev_fixture(None);
    judged.poll();
    let (title, _, summary) = &judged.checks()[0];
    let why =
        format!("Jev can't read {PNG}: leave it out with jev.skip in .github/slice-review.yml");
    assert!(title.starts_with("Blocked: "), "{title}");
    assert!(summary.contains(&why), "{summary}");
}

/// The file each head changes at two places, so Jev has two chunks to score, both naming `head`.
fn two_chunks(head: &str) -> String {
    format!("fn one() {{\n    {head}()\n}}\n\nfn two() {{\n    {head}()\n}}\n")
}

/// Pull request `number`, changing two chunks of code no other head has.
fn with_code(number: u64) -> Pr {
    let mut p = pr(number);
    p.files = json!([{
        "filename": "src/a.rs", "status": "modified", "additions": 2, "deletions": 2,
        "patch": format!(
            "@@ -1,3 +1,3 @@\n fn one() {{\n-    0\n+    h{number}()\n }}\n@@ -5,3 +5,3 @@\n fn two() {{\n-    0\n+    h{number}()\n }}"
        ),
    }]);
    p
}

/// The `src/a.rs` reads at `head` and the Jev calls about `head`'s code.
fn bought(f: &Fixture, head: &str) -> (usize, usize) {
    let reads = f.fake.requests_to("GET", "/repos/o/r/contents/src/a.rs");
    let calls = f.fake.requests_to("POST", "/v1/systemone");
    (
        reads
            .iter()
            .filter(|r| r.path.ends_with(&format!("ref={head}")))
            .count(),
        calls
            .iter()
            .filter(|r| r.body.contains(&format!("{head}()")))
            .count(),
    )
}

#[test]
fn a_fork_buys_no_jev_scores_and_reads_no_files_while_others_still_do() {
    // From another repository, and from one deleted since.
    let mut fork = with_code(1);
    fork.pull["head"]["repo"] = json!({"full_name": "stranger/r"});
    let mut deleted = with_code(2);
    deleted.pull["head"]["repo"] = Value::Null;
    let mut f = fixture_with(Some(ASK_JEV), &[fork, deleted, with_code(3)], |c| {
        let dir = c.key_path.parent().expect("a folder").to_path_buf();
        c.jev_key_path = Some(private_file(&dir, "jev-key", "ts_test-key"));
        c.jev_url = c.api_url.clone();
    });
    f.fake.route(
        "POST",
        "/v1/systemone",
        200,
        json!({"answers": {"q0": {"noul": 0.95}}}),
    );
    for head in ["h1", "h2", "h3"] {
        let path = format!("/repos/o/r/contents/src/a.rs?ref={head}");
        f.fake
            .route("GET", &path, 200, file_body(&two_chunks(head)));
    }
    f.poll();
    // The one worker takes the heads in turn, so once h3 is scored, anything asked for the forks is done too.
    let deadline = Instant::now() + Duration::from_secs(10);
    while bought(&f, "h3").1 < 2 {
        assert!(Instant::now() < deadline, "h3 is never scored");
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(bought(&f, "h3"), (1, 2));
    assert_eq!(
        [bought(&f, "h1"), bought(&f, "h2")],
        [(0, 0), (0, 0)],
        "(file reads, Jev calls)"
    );

    // Both stay Blocked for being forks, and the check run says why there are no scores, to people and to Slice.
    let (checks, reports) = (f.checks(), f.reports());
    for head in ["h1", "h2"] {
        let at = reports
            .iter()
            .position(|r| r.head == head)
            .expect("a report");
        let (title, _, summary) = &checks[at];
        assert!(title.starts_with("Blocked: "), "{title}");
        assert!(summary.contains("Opened from a fork"), "{summary}");
        assert!(summary.contains(JEV_FORK), "{summary}");
        assert_eq!(reports[at].jev.len(), 1);
        assert_eq!(
            reports[at].jev[0].state,
            JevState::Unavailable(JEV_FORK.into())
        );
    }
}

// ---- the merge comment ----

const DOCS_COMMENT: &str = "**Auto-merged** by Slice merge under rule **Docs** (squash, at h1).\n\n\
- \u{2713} Open and not a draft\n\
- \u{2713} Not from a fork\n\
- \u{2713} No conflicts, and branch protection is satisfied\n\
- \u{2713} No required checks\n\
- \u{2713} No changes requested\n\
- \u{2713} Not labelled do-not-merge\n\
- \u{2713} Only touches docs/\\*\\*";

#[test]
fn a_confirmed_merge_posts_one_comment_saying_why_and_logs_the_met_lines() {
    let mut f = fixture(Some(AUTO_DOCS), &[pr(1)]);
    f.poll();
    assert_eq!(f.comments(1), vec![DOCS_COMMENT.to_string()]);
    // The comment follows GitHub's confirmation.
    let writes: Vec<String> = f
        .fake
        .requests()
        .iter()
        .filter(|r| r.method != "GET")
        .map(|r| format!("{} {}", r.method, r.path_only()))
        .collect();
    let merged = writes
        .iter()
        .position(|w| w == "PUT /repos/o/r/pulls/1/merge");
    let commented = writes
        .iter()
        .position(|w| w == "POST /repos/o/r/issues/1/comments");
    assert!(merged < commented, "{writes:?}");
    let log = f.log_kind("merge");
    assert_eq!(log[0]["outcome"], "merged");
    let met: Vec<&str> = log[0]["met"]
        .as_array()
        .expect("met lines")
        .iter()
        .filter_map(Value::as_str)
        .collect();
    assert_eq!(met.last(), Some(&"Only touches docs/**"));
    assert_eq!(met.len(), 7);

    // Never twice: not on the next pass, nor after a restart, once GitHub lists it as merged (no longer open).
    f.poll();
    assert_eq!(f.comments(1).len(), 1);
    serve(&f.fake, Some(AUTO_DOCS), &[]);
    let config = config_like(&f);
    let mut restarted = Poller::new(config).expect("the poller starts again");
    restarted.poll_once(None);
    assert_eq!(f.comments(1).len(), 1);
    assert_eq!(f.merges(1).len(), 1);
}

/// The config `f`'s poller runs with, for a second poller on the same state.
fn config_like(f: &Fixture) -> Config {
    f.poller.config.clone()
}

#[test]
fn no_comment_for_a_refused_or_head_moved_or_cancelled_merge() {
    for answer in [405, 409] {
        let mut f = fixture(Some(AUTO_DOCS), &[pr(1)]);
        f.fake
            .route_with("PUT", "/repos/o/r/pulls/1/merge", move |_| {
                Response::json(answer, json!({"message": "No"}))
            });
        f.poll();
        assert_eq!(f.merges(1).len(), 1);
        assert!(f.comments(1).is_empty(), "HTTP {answer}");
        assert!(f.log_kind("merge")[0].get("met").is_none());
    }
    let mut failed = fixture(Some(AUTO_DOCS), &[pr(1)]);
    failed
        .fake
        .route_with("PUT", "/repos/o/r/pulls/1/merge", |_| {
            Response::json(500, json!({"message": "Server Error"}))
        });
    failed.poll();
    assert!(failed.comments(1).is_empty());
}

#[test]
fn a_comment_github_refuses_is_logged_as_an_error_and_not_sent_again() {
    let mut f = fixture(Some(AUTO_DOCS), &[pr(1)]);
    f.fake.route(
        "POST",
        "/repos/o/r/issues/1/comments",
        403,
        json!({"message": "Resource not accessible by integration"}),
    );
    f.poll();
    assert_eq!(f.comments(1).len(), 1);
    assert_eq!(f.log_kind("merge")[0]["outcome"], "merged");
    let errors = f.log_kind("error");
    assert_eq!(errors.len(), 1, "{errors:?}");
    let message = errors[0]["message"].as_str().unwrap_or_default();
    assert!(message.contains("o/r#1"), "{message}");
    assert!(message.contains("Resource not accessible"), "{message}");
    assert_eq!(errors[0]["pr"], 1);
    f.poll();
    assert_eq!(f.comments(1).len(), 1, "not retried");
    assert_eq!(f.merges(1).len(), 1);
}

// ---- parity with slice-core and Slice's queue ----

/// The parity fixture's pull request (bot comment at 1100, check suite at 1000) through the App, which first saw its
/// head at `seen` (None: on its first poll).
fn parity_fixture(seen: Option<i64>) -> Fixture {
    let mut p = pr(1);
    p.pull = json!({
        "number": 1, "state": "open", "draft": false,
        "user": {"login": "sam"}, "body": "", "labels": [],
        "base": {"ref": "main", "sha": "b0", "repo": {"full_name": REPO}},
        "head": {"ref": "sam/invoice", "sha": "p4r1ty0", "repo": {"full_name": REPO}},
        "mergeable_state": "clean",
    });
    p.files = json!([
        {"filename": "billing/invoice.rs", "status": "modified", "additions": 3, "deletions": 1,
         "patch": "@@ -1 +1,3 @@\n-a\n+b\n+c\n+d"},
        {"filename": "vendor/lib/x.c", "status": "modified", "additions": 1, "deletions": 0,
         "patch": "@@ -1 +1,2 @@\n a\n+b"},
    ]);
    p.suite_at = "1970-01-01T00:16:40Z".into(); // 1000
    p.comments = json!([{
        "user": {"login": "greptile-apps[bot]"}, "body": "**Confidence score: 3/5**",
        "created_at": "1970-01-01T00:18:20Z", "updated_at": "1970-01-01T00:18:20Z",
    }]); // 1100
    let f = fixture_with(
        Some(include_str!(
            "../../../slice-core/tests/parity/slice-merge.yml"
        )),
        &[p],
        |c| {
            if let Some(at) = seen {
                let mut heads = HeadsSeen::load(&c.state_dir);
                heads.see(REPO, 1, "p4r1ty0", at);
                heads.save(&c.state_dir).expect("the heads file is written");
            }
        },
    );
    serve_settings(
        &f.fake,
        Some(include_str!(
            "../../../slice-core/tests/parity/slice-review.yml"
        )),
    );
    f
}

/// The first verdict logged: the word, the rule and each reason, a line each.
fn first_verdict(f: &Fixture) -> String {
    let verdict = &f.log_kind("verdict")[0];
    let mut got = format!(
        "{}\n{}\n",
        match verdict["verdict"].as_str() {
            Some("ready") => "Ready",
            Some("waiting") => "Waiting",
            Some("blocked") => "Blocked",
            other => panic!("not a rule's verdict: {other:?}"),
        },
        verdict["rule"].as_str().unwrap_or_default()
    );
    for reason in verdict["reasons"].as_array().expect("reasons") {
        got.push_str(reason.as_str().unwrap_or_default());
        got.push('\n');
    }
    got
}

#[test]
fn the_parity_fixture_gives_the_expected_verdict_through_the_app() {
    // The App saw the head arrive with its check suite.
    let mut f = parity_fixture(Some(1000));
    let stats = f.poll();
    assert!(stats.errors.is_empty(), "{:?}", stats.errors);
    assert_eq!(
        first_verdict(&f),
        include_str!("../../../slice-core/tests/parity/expected.txt")
    );
    assert!(f.merges(1).is_empty());
}

// The shapes Slice's queue reads differently (slice-core/tests/parity/<shape>/), through the App's own reads.

/// The latest verdict logged, as [`first_verdict`] spells it.
fn last_verdict(f: &Fixture) -> String {
    let all = f.log_kind("verdict");
    let mut got = String::new();
    let verdict = all.last().expect("a verdict");
    got.push_str(match verdict["verdict"].as_str() {
        Some("ready") => "Ready",
        Some("waiting") => "Waiting",
        Some("blocked") => "Blocked",
        other => panic!("not a rule's verdict: {other:?}"),
    });
    got.push('\n');
    got.push_str(verdict["rule"].as_str().unwrap_or_default());
    got.push('\n');
    for reason in verdict["reasons"].as_array().expect("reasons") {
        got.push_str(reason.as_str().unwrap_or_default());
        got.push('\n');
    }
    got
}

/// The pull request every shape starts from: `sam/x` into `main` at head `abc1234`, clean, its check suite created
/// at 1000, changing `src/a.rs` (+1).
fn plain() -> Pr {
    let mut p = pr(1).with_head("abc1234");
    p.pull["user"]["login"] = json!("sam");
    p.pull["head"]["ref"] = json!("sam/x");
    p.files = json!([{"filename": "src/a.rs", "status": "modified", "additions": 1, "deletions": 0,
        "patch": "@@ -1 +1,2 @@\n a\n+b"}]);
    p.suite_at = "1970-01-01T00:16:40Z".into();
    p
}

/// The App on `p` under `rules` with no review settings file, having first seen the head at 1000.
fn shape(rules: &str, p: Pr) -> Fixture {
    fixture_with(Some(rules), &[p], |c| {
        let mut heads = HeadsSeen::load(&c.state_dir);
        heads.see(REPO, 1, "abc1234", 1_000);
        heads.save(&c.state_dir).expect("the heads file is written");
    })
}

/// Polls once and returns the verdict, which must come without errors.
fn judged(f: &mut Fixture) -> String {
    let stats = f.poll();
    assert!(stats.errors.is_empty(), "{:?}", stats.errors);
    last_verdict(f)
}

#[test]
fn a_failing_check_hidden_behind_a_newer_same_named_one_blocks_in_the_app_too() {
    let mut p = plain();
    // Newest first, as GitHub lists them.
    p.runs = json!({"total_count": 2, "check_runs": [
        {"id": 6, "name": "test", "head_sha": "abc1234", "status": "completed", "conclusion": "success",
         "completed_at": "1970-01-01T00:35:00Z", "app": {"id": 2, "slug": "ci-2"}, "check_suite": {"id": 22},
         "output": {"title": "", "summary": ""}},
        {"id": 5, "name": "test", "head_sha": "abc1234", "status": "completed", "conclusion": "failure",
         "completed_at": "1970-01-01T00:33:20Z", "app": {"id": 1, "slug": "ci-1"}, "check_suite": {"id": 11},
         "output": {"title": "", "summary": ""}},
    ]});
    let mut f = shape(
        include_str!("../../../slice-core/tests/parity/two-suites/slice-merge.yml"),
        p,
    );
    assert_eq!(
        judged(&mut f),
        include_str!("../../../slice-core/tests/parity/two-suites/expected.txt")
    );
}

/// A REST review of the head by `login` (a bot when it ends in `[bot]`).
fn rest_review(id: u64, login: &str, state: &str, at: i64) -> Value {
    json!({"id": id, "user": {"login": login}, "state": state, "body": "", "commit_id": "abc1234",
        "submitted_at": iso(at)})
}

/// `at` (Unix seconds, under a day) as GitHub writes a time.
fn iso(at: i64) -> String {
    format!(
        "1970-01-01T{:02}:{:02}:{:02}Z",
        at / 3600,
        at / 60 % 60,
        at % 60
    )
}

/// The App reading `reviews` over REST, GraphQL answering write access for the first 100 of them: `writers` can push.
fn with_reviews(f: &Fixture, reviews: Vec<Value>, writers: &[&str]) {
    f.fake.route(
        "GET",
        "/repos/o/r/pulls/1/reviews",
        200,
        Value::Array(reviews.clone()),
    );
    let first: Vec<Value> = reviews
        .iter()
        .take(100)
        .map(|r| json!({"databaseId": r["id"], "authorCanPushToRepository": writers.contains(&r["user"]["login"].as_str().unwrap_or_default())}))
        .collect();
    f.fake.route_with("POST", "/graphql", move |_| {
        Response::json(
            200,
            json!({"data": {"repository": {
                "pullRequest": {
                    "reviewDecision": null,
                    "reviewThreads": {"nodes": [], "pageInfo": {"hasNextPage": false}},
                    "reviews": {"nodes": first},
                    "timelineItems": {"nodes": []},
                },
                "object": {"statusCheckRollup": null},
            }}}),
        )
    });
    for login in writers {
        f.fake.route(
            "GET",
            &format!("/repos/o/r/collaborators/{login}/permission"),
            200,
            json!({"permission": "write", "role_name": "write"}),
        );
    }
}

/// 100 comment-only reviews by a bot, at 2000 to 2099, IDs from 10.
fn bot_chatter() -> Vec<Value> {
    (0..100)
        .map(|i| rest_review(10 + i, "coderabbitai[bot]", "COMMENTED", 2_000 + i as i64))
        .collect()
}

#[test]
fn a_change_request_before_a_hundred_newer_reviews_still_blocks_in_the_app_too() {
    let rules = include_str!("../../../slice-core/tests/parity/old-change-request/slice-merge.yml");
    let mut f = shape(rules, plain());
    let reviews = std::iter::once(rest_review(1, "bob", "CHANGES_REQUESTED", 1_500))
        .chain(bot_chatter())
        .chain([rest_review(500, "carl", "APPROVED", 3_000)])
        .collect();
    with_reviews(&f, reviews, &["bob", "carl"]);
    assert_eq!(
        judged(&mut f),
        include_str!("../../../slice-core/tests/parity/old-change-request/expected.txt")
    );
}

#[test]
fn an_approval_after_a_hundred_reviews_counts_in_the_app_too() {
    let rules = include_str!("../../../slice-core/tests/parity/late-approval/slice-merge.yml");
    let mut f = shape(rules, plain());
    let reviews = bot_chatter()
        .into_iter()
        .chain([rest_review(500, "carl", "APPROVED", 3_000)])
        .collect();
    with_reviews(&f, reviews, &["carl"]);
    assert_eq!(
        judged(&mut f),
        include_str!("../../../slice-core/tests/parity/late-approval/expected.txt")
    );
}

/// `plain()` changing `count` docs files, which compare cuts at 300; the pull request's own list holds them all.
fn docs_files(count: usize) -> Pr {
    let mut p = plain();
    p.files = Value::Array(
        (0..count.min(300))
            .map(|i| {
                json!({"filename": format!("docs/f{i}.md"), "status": "added", "additions": 1,
                    "deletions": 0, "patch": "@@ -0,0 +1 @@\n+ok"})
            })
            .collect(),
    );
    p
}

#[test]
fn four_hundred_changed_files_are_all_read_by_the_app_too() {
    let rules = include_str!("../../../slice-core/tests/parity/many-files/slice-merge.yml");
    let mut f = shape(rules, docs_files(400));
    serve_pull_files(&f.fake, 400);
    assert_eq!(
        judged(&mut f),
        include_str!("../../../slice-core/tests/parity/many-files/expected.txt")
    );
}

#[test]
fn more_files_than_github_lists_block_in_the_app_too() {
    let rules = include_str!("../../../slice-core/tests/parity/too-many-files/slice-merge.yml");
    let mut f = shape(rules, docs_files(3_000));
    serve_pull_files(&f.fake, 3_000);
    assert_eq!(
        judged(&mut f),
        include_str!("../../../slice-core/tests/parity/too-many-files/expected.txt")
    );
}

#[test]
fn without_a_review_settings_file_the_app_uses_the_built_in_sensitive_paths() {
    let mut p = plain();
    p.files = json!([{"filename": "billing/invoice.rs", "status": "modified", "additions": 3,
        "deletions": 1, "patch": "@@ -1 +1,3 @@\n-a\n+b\n+c\n+d"}]);
    let rules = include_str!("../../../slice-core/tests/parity/no-review-settings/slice-merge.yml");
    let mut f = shape(rules, p);
    assert_eq!(
        judged(&mut f),
        include_str!("../../../slice-core/tests/parity/no-review-settings/expected.txt")
    );
}

#[test]
fn the_apps_report_on_the_head_is_the_one_slice_reads() {
    let mut p = plain();
    p.files = json!([{"filename": "src/net.rs", "status": "added", "additions": 1, "deletions": 0,
        "patch": "@@ -0,0 +1 @@\n+fetch()"}]);
    let rules = include_str!("../../../slice-core/tests/parity/app-report/slice-merge.yml");
    let mut f = fixture_with(Some(rules), &[p], |c| {
        let mut heads = HeadsSeen::load(&c.state_dir);
        heads.see(REPO, 1, "abc1234", 1_000);
        heads.save(&c.state_dir).expect("the heads file is written");
        let dir = c.key_path.parent().expect("a folder").to_path_buf();
        c.jev_key_path = Some(private_file(&dir, "jev-key", "ts_test-key"));
        c.jev_url = c.api_url.clone();
    });
    f.fake.route(
        "GET",
        "/repos/o/r/contents/src/net.rs",
        200,
        file_body("fetch()\n"),
    );
    f.fake.route(
        "POST",
        "/v1/systemone",
        200,
        json!({"answers": {"q0": {"noul": 0.2}}}),
    );
    let report = poll_until_scored(&mut f);
    assert_eq!(
        Some(report),
        slice_core::rules::app_report::read(include_str!(
            "../../../slice-core/tests/parity/app-report/report.txt"
        ))
    );
    f.poll();
    assert_eq!(
        last_verdict(&f),
        include_str!("../../../slice-core/tests/parity/app-report/expected.txt")
    );
}

// ---- when the head arrived ----

#[test]
fn a_bot_post_from_before_the_app_saw_the_head_doesnt_count_for_it() {
    // GitHub's suite time (1000) predates the bot's post (1100), as when a commit pushed elsewhere first is
    // fast-forwarded onto the pull request: only the App's own first sighting (now) is safe.
    let mut f = parity_fixture(None);
    let stats = f.poll();
    assert!(stats.errors.is_empty(), "{:?}", stats.errors);
    let got = first_verdict(&f);
    assert!(
        got.contains("greptile-apps[bot] hasn't scored the latest push yet"),
        "{got}"
    );
    let report = f.reports().pop().expect("a report");
    let seen = report.head_seen.expect("when the App saw the head");
    assert!((crate::now() - seen).abs() < 60, "{seen}");
}

#[test]
fn when_the_app_first_saw_a_head_survives_a_restart_and_resets_with_a_new_head() {
    let mut f = fixture(Some(AUTO_APPROVED), &[pr(1), pr(2)]);
    f.poll();
    let seen = |f: &Fixture, n: u64| {
        let mut heads = HeadsSeen::load(&f.state());
        let head = format!("h{n}");
        // Far in the future: a head the file doesn't hold would answer it.
        heads.see(REPO, n, &head, i64::MAX)
    };
    let first = seen(&f, 1);
    assert!(first < i64::MAX, "the head was recorded");
    assert_eq!(
        f.reports().last().map(|r| r.head_seen),
        Some(Some(seen(&f, 2)))
    );

    // A second poller on the same state reads the same time.
    let mut again = Poller::new(config_like(&f)).expect("the poller starts");
    f.fake.clear_requests();
    again.poll_once(None);
    let reports = f.reports();
    assert!(
        reports
            .iter()
            .all(|r| r.head_seen == Some(first) || r.head != "h1"),
        "{reports:?}"
    );

    // A new head starts again; a closed pull request is forgotten.
    serve(&f.fake, Some(AUTO_APPROVED), &[pr(1).with_head("h1b")]);
    f.poll();
    let mut heads = HeadsSeen::load(&f.state());
    assert!(heads.see(REPO, 1, "h1b", i64::MAX) < i64::MAX);
    assert_eq!(heads.see(REPO, 2, "h2", i64::MAX), i64::MAX);
}

/// Whether the heads file in `f`'s state folder still holds `head` on pull request `n` of `o/r`.
fn head_recorded(f: &Fixture, n: u64, head: &str) -> bool {
    // Far in the future: a head the file doesn't hold would answer it.
    HeadsSeen::load(&f.state()).see(REPO, n, head, i64::MAX) < i64::MAX
}

/// The parity pull request after a restart whose first pass couldn't list the installation's repositories (`status`
/// and `headers` make the listing fail), then a pass that lists them again.
fn listed_late(status: u16, headers: &[(&str, &str)]) -> Fixture {
    let mut f = parity_fixture(Some(1000));
    f.fake.route_headers(
        "GET",
        "/installation/repositories",
        status,
        json!({"message": "listing failed"}),
        headers,
    );
    let stats = f.poll();
    assert_eq!(stats.repos, 0);
    assert!(head_recorded(&f, 1, "p4r1ty0"));
    f.fake.route(
        "GET",
        "/installation/repositories",
        200,
        json!({"total_count": 1, "repositories": [{"full_name": REPO}]}),
    );
    f
}

#[test]
fn an_installation_that_fails_to_list_after_a_restart_keeps_when_its_heads_were_first_seen() {
    let mut f = listed_late(500, &[]);
    let stats = f.poll();
    assert!(stats.errors.is_empty(), "{:?}", stats.errors);
    // The bot's post (1100) still counts: the head was first seen at 1000, not now.
    assert_eq!(
        last_verdict(&f),
        include_str!("../../../slice-core/tests/parity/expected.txt")
    );
    assert_eq!(f.reports().pop().and_then(|r| r.head_seen), Some(1000));
}

#[test]
fn an_installation_rate_limited_while_listing_after_a_restart_keeps_when_its_heads_were_first_seen()
{
    let mut f = listed_late(429, &[("retry-after", "1")]);
    std::thread::sleep(Duration::from_millis(2100));
    let stats = f.poll();
    assert!(stats.errors.is_empty(), "{:?}", stats.errors);
    assert_eq!(f.reports().pop().and_then(|r| r.head_seen), Some(1000));
}

/// After a start no repository is known yet, so none would say the installation waits: the listing's rate limit is
/// the poll's error, logged once, until the installation lists again.
#[test]
fn a_rate_limit_listing_an_installation_with_no_known_repository_is_the_polls_error() {
    let mut f = fixture(Some(AUTO_DOCS), &[pr(1)]);
    f.fake.route_headers(
        "GET",
        "/installation/repositories",
        429,
        json!({"message": "slow down"}),
        &[("retry-after", "600")],
    );
    for _ in 0..2 {
        let stats = f.poll();
        assert_eq!(stats.repos, 0);
        assert_eq!(stats.errors.len(), 1, "{:?}", stats.errors);
        assert!(
            stats.errors[0].contains("GitHub's rate limit: waiting until "),
            "{:?}",
            stats.errors
        );
        let text = std::fs::read_to_string(f.state().join("status.json")).unwrap();
        let record = serde_json::from_str::<status::PollRecord>(&text).unwrap();
        assert_eq!(record.error.as_ref(), stats.errors.last());
    }
    assert_eq!(f.log_kind("error").len(), 1);
}

#[test]
fn a_ready_pull_request_merges_once_its_installation_lists_again_after_a_restart() {
    let mut f = fixture_with(Some(AUTO_DOCS), &[pr(1)], |c| {
        let mut heads = HeadsSeen::load(&c.state_dir);
        heads.see(REPO, 1, "h1", 1_000);
        heads.save(&c.state_dir).expect("the heads file is written");
    });
    f.fake.route(
        "GET",
        "/installation/repositories",
        502,
        json!({"message": "bad gateway"}),
    );
    assert_eq!(f.poll().merges, 0);
    f.fake.route(
        "GET",
        "/installation/repositories",
        200,
        json!({"total_count": 1, "repositories": [{"full_name": REPO}]}),
    );
    assert_eq!(f.poll().merges, 1);
    assert_eq!(f.reports().pop().and_then(|r| r.head_seen), Some(1000));
}

#[test]
fn a_repository_no_longer_installed_forgets_its_heads_once_the_listing_works() {
    let mut f = fixture(Some(AUTO_APPROVED), &[pr(1)]);
    f.poll();
    assert!(head_recorded(&f, 1, "h1"));
    f.fake.route(
        "GET",
        "/installation/repositories",
        200,
        json!({"total_count": 0, "repositories": []}),
    );
    f.poll();
    // Nothing else is polled, so the file is written on the repository's next pass: look at the poller's own record.
    assert_eq!(f.poller.heads.see(REPO, 1, "h1", i64::MAX), i64::MAX);
}

// ---- the report for Slice ----

const JEV_RS: &str = "fn one() {}\n\nfn low() {}\n";

/// pr(1) changing two functions of docs/a.md, Jev scoring the one that says `low` 0.2 and the other 0.95.
fn scored_fixture(rules: &str) -> Fixture {
    let mut p = pr(1);
    p.files = json!([{
        "filename": "docs/a.md", "status": "modified", "additions": 2, "deletions": 2,
        "patch": "@@ -1,3 +1,3 @@\n-x\n+fn one() {}\n \n-y\n+fn low() {}",
    }]);
    let f = fixture_with(Some(rules), &[p], |c| {
        let dir = c.key_path.parent().expect("a folder").to_path_buf();
        c.jev_key_path = Some(private_file(&dir, "jev-key", "ts_test-key"));
        c.jev_url = c.api_url.clone();
    });
    f.fake.route(
        "GET",
        "/repos/o/r/contents/docs/a.md",
        200,
        file_body(JEV_RS),
    );
    f.fake.route_with("POST", "/v1/systemone", |req| {
        let code = req.json()["state"]["code"]
            .as_str()
            .unwrap_or("")
            .to_string();
        let score = if code.contains("low") { 0.2 } else { 0.95 };
        Response::json(200, json!({"answers": {"q0": {"noul": score}}}))
    });
    f
}

/// Polls until a report holds a score, or 20 seconds pass.
fn poll_until_scored(f: &mut Fixture) -> AppReport {
    let start = Instant::now();
    loop {
        f.poll();
        let scored = f
            .reports()
            .into_iter()
            .rev()
            .find(|r| r.jev.iter().any(|j| matches!(j.state, JevState::Scored(_))));
        if let Some(report) = scored {
            return report;
        }
        assert!(
            start.elapsed() < Duration::from_secs(20),
            "Jev never scored"
        );
        std::thread::sleep(Duration::from_millis(100));
    }
}

#[test]
fn every_check_run_carries_the_report_with_each_statements_lowest_and_highest_chunk() {
    let mut f = scored_fixture(ASK_JEV);
    let report = poll_until_scored(&mut f);
    assert_eq!(report.head, "h1");
    assert!(report.head_seen.is_some());
    let score = |chunk: &str, score| slice_core::rules::ChunkScore {
        chunk: chunk.into(),
        score,
    };
    assert_eq!(
        report.jev,
        vec![JevResult {
            statement: "makes no network calls".into(),
            state: JevState::Scored(vec![
                score("docs/a.md:1-1", 0.95),
                score("docs/a.md:3-3", 0.2)
            ]),
        }]
    );
    // Every write carried one, the first (Jev pending) too.
    let writes = f
        .fake
        .requests()
        .into_iter()
        .filter(|r| r.path_only().starts_with("/repos/o/r/check-runs"))
        .count();
    assert_eq!(f.reports().len(), writes);
    assert_eq!(
        f.reports()[0].jev[0].state,
        JevState::Pending,
        "{:?}",
        f.reports()
    );
}

/// An automatic rule may ask Jev (AM-01): it merges once every chunk is within the statement's bound, and only then.
#[test]
fn an_automatic_rule_with_a_jev_statement_merges_once_every_chunk_is_within_its_bound() {
    let rules = |bound: &str| {
        format!(
            "version: 1\nrules:\n  - name: Quiet\n    mode: automatic\n    merge_method: squash\n    approvals: 0\n    when:\n      jev:\n        - {{ statement: \"makes network calls\", {bound} }}\n"
        )
    };
    let mut f = scored_fixture(&rules("at_most: 0.3"));
    poll_until_scored(&mut f);
    f.poll();
    assert!(f.merges(1).is_empty(), "docs/a.md:1-1 scored 0.95");
    assert!(
        f.checks()
            .last()
            .unwrap()
            .2
            .contains("docs/a.md:1-1 scored 0.95, must be at most 0.3"),
        "{:?}",
        f.checks().last()
    );

    let mut f = scored_fixture(&rules("at_most: 0.96"));
    poll_until_scored(&mut f);
    f.poll();
    assert_eq!(f.merges(1).len(), 1);
}

/// Merges on its own anything labelled `ship`; asks Jev for the Ask me rule.
const SHIP_OR_JEV: &str = "version: 1\nrules:\n  - name: Ship\n    mode: automatic\n    merge_method: squash\n    approvals: 0\n    when:\n      label: [ship]\n  - name: Careful\n    mode: ask\n    merge_method: squash\n    approvals: 0\n    when:\n      jev:\n        - { statement: \"makes no network calls\", at_least: 0.9 }\n";

/// Judging the pull request again before the merge reads Jev's scores for the head from memory: neither Jev nor the
/// file text is asked for again.
#[test]
fn judging_again_before_the_merge_asks_jev_nothing_more() {
    let mut f = scored_fixture(SHIP_OR_JEV);
    poll_until_scored(&mut f);
    assert!(f.merges(1).is_empty());
    let asked = |f: &Fixture| {
        (
            f.fake.requests_to("POST", "/v1/systemone").len(),
            f.fake
                .requests_to("GET", "/repos/o/r/contents/docs/a.md")
                .len(),
        )
    };
    let before = asked(&f);
    f.fake.route(
        "GET",
        "/repos/o/r/pulls/1",
        200,
        pr(1).with_label("ship").pull,
    );
    assert_eq!(f.poll().merges, 1);
    assert_eq!(asked(&f), before);
}

#[test]
fn a_paused_or_refused_check_run_carries_the_report_too() {
    let mut f = fixture(Some(AUTO_DOCS), &[pr(1)]);
    state::pause(&f.state(), Some(REPO), "kk", false, 0).expect("paused");
    f.poll();
    assert!(f.checks().last().unwrap().0.starts_with("Paused"));
    assert_eq!(f.reports().len(), f.checks().len());

    let mut f = fixture(Some(AUTO_DOCS), &[pr(1)]);
    f.fake.route_with("PUT", "/repos/o/r/pulls/1/merge", |_| {
        Response::json(405, json!({"message": "Repository rule violations found"}))
    });
    f.poll();
    assert_eq!(f.checks().last().unwrap().0, "GitHub refused the merge");
    assert_eq!(f.reports().len(), f.checks().len());
    assert_eq!(f.reports().last().unwrap().head, "h1");
}

// ---- refused merges ----

const BASE_MOVED: &str = "Base branch was modified. Review and try the merge again.";

/// pr(1) under AUTO_DOCS with every merge refused with `message`.
fn refusing(message: &'static str) -> Fixture {
    let f = fixture(Some(AUTO_DOCS), &[pr(1)]);
    f.fake
        .route_with("PUT", "/repos/o/r/pulls/1/merge", move |_| {
            Response::json(405, json!({ "message": message }))
        });
    f
}

#[test]
fn a_refused_merge_is_sent_again_once_the_base_branch_moves_on() {
    let mut f = refusing(BASE_MOVED);
    f.poll();
    assert_eq!(f.merges(1).len(), 1);
    f.poll();
    assert_eq!(f.merges(1).len(), 1, "nothing changed yet");
    // Another pull request merged: a new base commit, the same head.
    f.fake.route_with("PUT", "/repos/o/r/pulls/1/merge", |_| {
        Response::json(200, json!({"merged": true}))
    });
    let mut moved = pr(1);
    moved.pull["base"]["sha"] = json!("b1");
    serve(&f.fake, Some(AUTO_DOCS), &[moved.clone()]);
    f.fake.route(
        "GET",
        "/repos/o/r/compare/b1...h1",
        200,
        json!({"files": moved.files}),
    );
    f.poll();
    assert_eq!(f.merges(1).len(), 2);
    assert_eq!(f.log_kind("merge").last().unwrap()["outcome"], "merged");
}

#[test]
fn a_refused_merge_is_sent_again_after_ten_minutes_and_logged_once() {
    let mut f = refusing(BASE_MOVED);
    f.poll();
    f.poll();
    assert_eq!(f.merges(1).len(), 1);
    // Ten minutes pass.
    let due = |f: &mut Fixture| {
        for seen in f.poller.prs.values_mut() {
            let retry = seen.retry.expect("a retry is set");
            assert!(retry > Instant::now() + Duration::from_secs(9 * 60));
            seen.retry = Some(Instant::now());
        }
    };
    due(&mut f);
    f.poll();
    assert_eq!(f.merges(1).len(), 2);
    due(&mut f);
    f.poll();
    assert_eq!(f.merges(1).len(), 3);
    // GitHub said the same each time: one log line.
    let refused: Vec<Value> = f
        .log_kind("merge")
        .into_iter()
        .filter(|e| e["outcome"] == "refused")
        .collect();
    assert_eq!(refused.len(), 1, "{refused:?}");
    // A different message is news.
    f.fake.route_with("PUT", "/repos/o/r/pulls/1/merge", |_| {
        Response::json(422, json!({"message": "Required status check is expected"}))
    });
    due(&mut f);
    f.poll();
    assert_eq!(
        f.log_kind("merge")
            .iter()
            .filter(|e| e["outcome"] == "refused")
            .count(),
        2
    );
}

/// Merges docs changes on its own once every review thread is resolved.
const RESOLVED_DOCS: &str = "version: 1\nrules:\n  - name: Docs\n    mode: automatic\n    merge_method: squash\n    approvals: 0\n    when:\n      only_touches: [\"docs/**\"]\n      no_unresolved_threads: true\n";

/// Five polls of pr(1), Ready under RESOLVED_DOCS, while bob's review with an unresolved thread arrives between the first
/// poll's read and the read right before the merge, whose GraphQL query answers `recheck`. Per poll: the pull
/// request's check run afterwards, the merges logged so far as `outcome`, and the GraphQL queries sent so far.
fn polls_with_a_late_thread(recheck: u16, outcome: &str) -> Vec<(String, usize, usize)> {
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst};
    let mut f = fixture(Some(RESOLVED_DOCS), &[pr(1)]);
    let arrived = Arc::new(AtomicBool::new(false));
    // The check run is posted between the two reads.
    let flag = arrived.clone();
    f.fake
        .route_with("POST", "/repos/o/r/check-runs", move |_| {
            flag.store(true, SeqCst);
            Response::json(201, json!({"id": 900}))
        });
    // With an ETag, as GitHub: without one every read would look changed, and GraphQL be asked each time anyway.
    let flag = arrived.clone();
    f.fake
        .route_with("GET", "/repos/o/r/pulls/1/reviews", move |req| {
            let (tag, body) = match flag.load(SeqCst) {
                false => ("\"none\"", json!([])),
                true => (
                    "\"bob\"",
                    json!([{"id": 1, "user": {"login": "bob"}, "state": "COMMENTED", "body": "",
                        "commit_id": "h1", "submitted_at": "2026-12-19T00:02:00Z"}]),
                ),
            };
            let mut response = Response::json(200, body);
            if req.header("if-none-match") == Some(tag) {
                (response.status, response.body) = (304, String::new());
            }
            response.with_header("ETag", tag)
        });
    let queries = AtomicUsize::new(0);
    f.fake.route_with("POST", "/graphql", move |_| {
        let threads = match arrived.load(SeqCst) {
            false => json!([]),
            true => json!([{"isResolved": false}]),
        };
        let status = match queries.fetch_add(1, SeqCst) {
            1 => recheck,
            _ => 200,
        };
        Response::json(
            status,
            json!({"data": {"repository": {
                "pullRequest": {
                    "reviewDecision": null,
                    "reviewThreads": {"nodes": threads, "pageInfo": {"hasNextPage": false}},
                    "reviews": {"nodes": []},
                    "timelineItems": {"nodes": []},
                },
                "object": {"statusCheckRollup": null},
            }}}),
        )
    });
    let polls = (0..5)
        .map(|_| {
            f.poll();
            let merges = f.log_kind("merge");
            (
                f.checks().last().expect("a check run").0.clone(),
                merges.iter().filter(|e| e["outcome"] == outcome).count(),
                f.fake.requests_to("POST", "/graphql").len(),
            )
        })
        .collect();
    assert!(f.merges(1).is_empty(), "no merge was sent");
    polls
}

/// The read right before the merge takes the changed replies, so the next poll gets only 304s: it must still judge the
/// pull request as it is now, not on the GraphQL facts from before.
#[test]
fn the_poll_after_a_called_off_merge_judges_what_called_it_off() {
    // The merge is called off by what that read saw, or because the read failed.
    for (recheck, outcome) in [(200, "cancelled"), (502, "failed")] {
        let blocked = "Blocked: 1 unresolved review thread";
        let expected = [
            ("Ready: merging with rule Docs", 1, 2),
            (blocked, 1, 3),
            (blocked, 1, 3),
            (blocked, 1, 3),
            (blocked, 1, 3),
        ]
        .map(|(title, logged, queries)| (title.to_string(), logged, queries));
        assert_eq!(
            polls_with_a_late_thread(recheck, outcome),
            expected,
            "{outcome}: (check run, merges logged, GraphQL queries) after each poll"
        );
    }
}

/// Reading GraphQL again after a refused merge finds nothing new, so it isn't a reason to send the merge again.
#[test]
fn a_refused_merge_costs_one_more_graphql_read_and_still_waits() {
    let mut f = refusing(BASE_MOVED);
    let mut asked = vec![];
    for _ in 0..4 {
        f.poll();
        asked.push(f.fake.requests_to("POST", "/graphql").len());
        assert_eq!(f.merges(1).len(), 1);
    }
    assert_eq!(asked, [2, 3, 3, 3]);
}

// ---- branch updates ----

#[test]
fn a_behind_pull_request_someone_has_to_act_on_gets_no_branch_update() {
    let mut f = fixture(
        Some(AUTO_DOCS),
        &[pr(1).with_state("behind").with_label("do-not-merge")],
    );
    f.fake
        .route("PUT", "/repos/o/r/pulls/1/update-branch", 202, json!({}));
    f.poll();
    assert!(f.checks()[0].0.starts_with("Blocked"), "{:?}", f.checks());
    assert!(f.updates(1).is_empty());
}

#[test]
fn a_behind_pull_request_waiting_on_more_than_being_behind_gets_no_branch_update() {
    let mut f = fixture(
        Some(AUTO_DOCS),
        &[pr(1).with_state("behind").with_check("ci / test")],
    );
    f.fake
        .route("PUT", "/repos/o/r/pulls/1/update-branch", 202, json!({}));
    let rules = AUTO_DOCS.replace(
        "only_touches: [\"docs/**\"]",
        "only_touches: [\"docs/**\"]\n      checks_passed: [\"ci / test\"]",
    );
    serve(
        &f.fake,
        Some(&rules),
        &[pr(1).with_state("behind").with_check("ci / test")],
    );
    f.poll();
    assert!(f.checks()[0].0.starts_with("Waiting"), "{:?}", f.checks());
    assert!(f.updates(1).is_empty());
}

// ---- too many files ----

/// Routes `/pulls/1/files` with `count` docs files, 100 a page.
fn serve_pull_files(fake: &FakeGithub, count: usize) {
    let file = |i: usize| {
        json!({"filename": format!("docs/f{i}.md"), "status": "added", "additions": 1, "deletions": 0,
            "patch": "@@ -0,0 +1 @@\n+ok"})
    };
    let pages = count.div_ceil(100);
    for page in 0..pages {
        let items: Vec<Value> = (page * 100..((page + 1) * 100).min(count))
            .map(file)
            .collect();
        let path = match page {
            0 => "/repos/o/r/pulls/1/files?per_page=100".to_string(),
            _ => format!("/repos/o/r/pulls/1/files?per_page=100&page={}", page + 1),
        };
        let next = format!(
            "<{}/repos/o/r/pulls/1/files?per_page=100&page={}>; rel=\"next\"",
            fake.url,
            page + 2
        );
        let headers: Vec<(&str, &str)> = match page + 1 < pages {
            true => vec![("Link", next.as_str())],
            false => vec![],
        };
        fake.route_headers("GET", &path, 200, Value::Array(items), &headers);
    }
}

#[test]
fn a_pull_request_with_more_files_than_github_lists_never_passes_on_jev() {
    let mut p = pr(1);
    p.files = Value::Array(
        (0..300)
            .map(|i| {
                json!({"filename": format!("docs/f{i}.md"), "status": "added", "additions": 1,
                    "deletions": 0, "patch": "@@ -0,0 +1 @@\n+ok"})
            })
            .collect(),
    );
    let mut f = fixture_with(Some(ASK_JEV), &[p], |c| {
        let dir = c.key_path.parent().expect("a folder").to_path_buf();
        c.jev_key_path = Some(private_file(&dir, "jev-key", "ts_test-key"));
        c.jev_url = c.api_url.clone();
    });
    serve_pull_files(&f.fake, 3_000);
    f.fake.route(
        "POST",
        "/v1/systemone",
        200,
        json!({"answers": {"q0": {"noul": 0.99}}}),
    );
    for _ in 0..3 {
        let stats = f.poll();
        assert!(stats.errors.is_empty(), "{:?}", stats.errors);
        std::thread::sleep(Duration::from_millis(100));
    }
    let checks = f.checks();
    let (title, state, _) = checks.last().expect("a check run");
    assert_ne!(state, "success", "{title}");
    assert!(title.starts_with("Blocked"), "{title}");
    assert!(f.fake.requests_to("POST", "/v1/systemone").is_empty());
    assert_eq!(
        f.reports().last().unwrap().jev[0].state,
        JevState::Unreadable(TOO_MANY_FILES.into())
    );
}

// ---- archived repositories ----

/// Lists `o/r` as the App's only repository, archived or not. As GitHub does, an archived one takes no writes.
fn list_archived(fake: &FakeGithub, archived: bool) {
    fake.route(
        "GET",
        "/installation/repositories",
        200,
        json!({"total_count": 1, "repositories": [{"full_name": REPO, "archived": archived}]}),
    );
    let (status, body) = match archived {
        true => (
            403,
            json!({"message": "Repository was archived so is read-only."}),
        ),
        false => (201, json!({"id": 900})),
    };
    fake.route("POST", "/repos/o/r/check-runs", status, body.clone());
    fake.route("PATCH", "/repos/o/r/check-runs/900", status, body);
}

/// The error the last full pass recorded for Slice.
fn recorded_error(f: &Fixture) -> Option<String> {
    let text = std::fs::read_to_string(f.state().join("status.json")).unwrap();
    serde_json::from_str::<status::PollRecord>(&text)
        .unwrap()
        .error
}

#[test]
fn an_archived_repository_costs_nothing_but_its_listing_and_isnt_an_error() {
    let mut f = fixture(Some(AUTO_APPROVED), &[pr(1), pr(2)]);
    list_archived(&f.fake, true);
    f.poll();
    f.poll();
    let before = f.poller.github.requests();
    let stats = f.poll();
    let after = f.poller.github.requests();
    let sent = after.sent - before.sent;
    let charged = sent - (after.not_modified - before.not_modified);
    // The installations and the installation's repositories, both 304s.
    assert_eq!((sent, charged), (2, 0));
    assert_eq!((stats.repos, stats.errors.len()), (0, 0));
    assert_eq!(recorded_error(&f), None);
}

#[test]
fn a_wake_for_an_archived_repository_is_dropped() {
    let mut f = fixture(Some(AUTO_APPROVED), &[pr(1)]);
    list_archived(&f.fake, true);
    f.poller.interval = Duration::from_millis(400);
    let start = Instant::now();
    f.poll();
    f.fake.clear_requests();
    f.poller._sender.send(Wake::Repo(REPO.into())).unwrap();
    // The step waits for the interval's full pass, and that pass is the only one.
    assert_eq!(f.poller.step().repos, 0);
    assert!(start.elapsed() >= Duration::from_millis(390));
    assert_eq!(f.fake.requests_to("GET", "/app/installations").len(), 1);
    assert!(f.poller.woken.is_empty());
}

#[test]
fn a_repository_archived_between_passes_leaves_nothing_behind_and_unarchived_is_polled_again() {
    let mut f = fixture(Some(AUTO_APPROVED), &[pr(1)]);
    f.poll();
    // Archived on GitHub while the poller still knows it as open: the post of a new text fails.
    list_archived(&f.fake, true);
    serve(&f.fake, Some(AUTO_APPROVED), &[pr(1).draft()]);
    assert_eq!(f.poller.poll_once(Some(REPO)).errors.len(), 1);
    f.fake
        .route("GET", "/repos/o/r", 500, json!({"message": "Server Error"}));
    assert_eq!(f.poller.poll_once(Some(REPO)).errors.len(), 1);
    assert!(f.poller.errors.contains_key(REPO));
    f.poller.woken.insert(REPO.into());

    let stats = f.poll();
    assert!(stats.errors.is_empty(), "{:?}", stats.errors);
    assert_eq!(recorded_error(&f), None);
    assert!(f.poller.prs.is_empty() && f.poller.errors.is_empty() && f.poller.woken.is_empty());
    // Its heads can't move while it's archived: when each was first seen still holds.
    assert!(f.poller.heads.see(REPO, 1, "h1", i64::MAX) < i64::MAX);

    list_archived(&f.fake, false);
    serve(&f.fake, Some(AUTO_APPROVED), &[pr(1).draft()]);
    f.fake.clear_requests();
    let stats = f.poll();
    assert_eq!((stats.repos, stats.evaluations), (1, 1));
    assert!(stats.errors.is_empty(), "{:?}", stats.errors);
    assert!(f.checks().last().unwrap().2.contains("Draft"));
    // Wakes for it count again.
    f.poller._sender.send(Wake::Repo(REPO.into())).unwrap();
    f.fake.clear_requests();
    assert_eq!(f.poller.step().repos, 1);
    assert!(f.fake.requests_to("GET", "/app/installations").is_empty());
}

#[test]
fn a_listing_that_fails_changes_nothing_about_which_repositories_are_archived() {
    for path in ["/app/installations", "/installation/repositories"] {
        for archived in [false, true] {
            let mut f = fixture(Some(AUTO_APPROVED), &[pr(1)]);
            list_archived(&f.fake, archived);
            f.poll();
            f.fake
                .route("GET", path, 500, json!({"message": "Server Error"}));
            let stats = f.poll();
            assert_eq!(stats.repos, usize::from(!archived), "{path}");
            assert_eq!(stats.errors.len(), 1, "{:?}", stats.errors);
            assert_eq!(f.poller.installations.contains_key(REPO), !archived);
            assert_eq!(f.poller.archived.contains_key(REPO), archived);
        }
    }
}

/// Routes GraphQL with `Slice merge` reported as required (from this App) on `head`.
fn serve_own_required_graphql(fake: &FakeGithub, head: &'static str, required: bool) {
    fake.route_with("POST", "/graphql", move |req| {
        let vars = &req.json()["variables"];
        Response::json(
            200,
            json!({"data": {"repository": {
                "pullRequest": {
                    "reviewDecision": null,
                    "reviewThreads": {"nodes": [], "pageInfo": {"hasNextPage": false}},
                    "reviews": {"nodes": []},
                    "timelineItems": {"nodes": []},
                },
                "object": (vars["head"] == json!(head)).then(|| json!({"statusCheckRollup": {
                    "contexts": {"nodes": [{
                        "__typename": "CheckRun",
                        "name": "Slice merge",
                        "isRequired": required,
                        "checkSuite": {"app": {"slug": "slice-merge"}},
                    }]}
                }})),
            }}}),
        )
    });
}

#[test]
fn requiring_slice_merge_does_not_flash_blocked_for_a_poll_when_an_in_progress_check_turns_ready() {
    let mut p = pr(1);
    p.pull["mergeable_state"] = json!("blocked");
    p.runs = json!({"total_count": 1, "check_runs": [{
        "id": 70, "name": "Slice merge", "head_sha": "h1", "status": "in_progress", "conclusion": null,
        "output": {"title": "Waiting: ci is still running", "summary": ""}, "app": {"slug": "slice-merge"},
    }]});
    let mut f = fixture(Some(AUTO_DOCS), &[p.clone()]);
    serve_own_required_graphql(&f.fake, "h1", true);

    // Once the App PATCHes `Slice merge` to completed/success, GitHub flips mergeable_state to clean.
    let completed = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let c1 = completed.clone();
    f.fake
        .route_with("PATCH", "/repos/o/r/check-runs/70", move |req| {
            let body = req.json();
            if body["status"] == "completed" && body["conclusion"] == "success" {
                c1.store(true, std::sync::atomic::Ordering::SeqCst);
            }
            Response::json(200, json!({"id": 70}))
        });
    let c2 = completed.clone();
    let pull_base = p.pull.clone();
    f.fake.route_with("GET", "/repos/o/r/pulls/1", move |_| {
        let mut body = pull_base.clone();
        if c2.load(std::sync::atomic::Ordering::SeqCst) {
            body["mergeable_state"] = json!("clean");
        }
        Response::json(200, body)
    });

    let stats = f.poll();
    assert!(stats.errors.is_empty(), "{:?}", stats.errors);
    assert_eq!(f.merges(1).len(), 1, "merged on the first poll");
    let patches = f.fake.requests_to("PATCH", "/repos/o/r/check-runs/70");
    assert_eq!(patches.len(), 1);
    assert_eq!(patches[0].json()["conclusion"], "success");
    assert_eq!(
        patches[0].json()["output"]["title"],
        "Ready: merging with rule Docs"
    );
    let verdicts = f.log_kind("verdict");
    assert!(
        verdicts.iter().all(|v| v["verdict"] != "blocked"),
        "never logged Blocked: {verdicts:?}"
    );
}

#[test]
fn requiring_slice_merge_via_ruleset_avoids_blocked_on_a_fresh_pr_and_repoll_merges_when_github_catches_up()
{
    let mut p = pr(1);
    p.pull["mergeable_state"] = json!("blocked");
    let mut f = fixture(Some(AUTO_DOCS), &[p.clone()]);
    f.fake.route(
        "GET",
        "/repos/o/r/rules/branches/main?per_page=100",
        200,
        json!([{
            "type": "required_status_checks",
            "parameters": {"required_status_checks": [{"context": "Slice merge"}]}
        }]),
    );

    // GitHub stays `blocked` on the immediate recheck, so Poll 1 posts Ready and schedules an early repoll.
    let stats = f.poll();
    assert!(stats.errors.is_empty(), "{:?}", stats.errors);
    assert!(f.merges(1).is_empty(), "never merges while GitHub says blocked");
    assert_eq!(f.checks().len(), 1);
    assert_eq!(f.checks()[0].0, "Ready: merging with rule Docs");
    assert!(f.poller.woken.contains(REPO), "early repoll scheduled");
    assert!(
        f.log_kind("merge").is_empty(),
        "no spurious cancelled merge logged"
    );

    // 2s later, GitHub has flipped to clean and the App's completed check is on the head: now it merges.
    let mut p2 = pr(1);
    p2.pull["mergeable_state"] = json!("clean");
    p2.runs = json!({"total_count": 1, "check_runs": [{
        "id": 7, "name": "Slice merge", "head_sha": "h1", "status": "completed", "conclusion": "success",
        "output": {"title": "Ready: merging with rule Docs", "summary": "**Ready** under rule **Docs**, which merges automatically (squash)."},
        "app": {"slug": "slice-merge"},
    }]});
    serve(&f.fake, Some(AUTO_DOCS), &[p2]);
    f.fake
        .route("PATCH", "/repos/o/r/check-runs/7", 200, json!({"id": 7}));
    let stats = f.poller.poll_once(Some(REPO));
    assert!(stats.errors.is_empty(), "{:?}", stats.errors);
    assert_eq!(f.merges(1).len(), 1);
}

#[test]
fn requiring_slice_merge_still_reports_blocked_when_another_branch_protection_blocks_the_pr() {
    let mut p = pr(1);
    p.pull["mergeable_state"] = json!("blocked");
    p.runs = json!({"total_count": 1, "check_runs": [{
        "id": 70, "name": "Slice merge", "head_sha": "h1", "status": "in_progress", "conclusion": null,
        "output": {"title": "Waiting: ci is still running", "summary": ""}, "app": {"slug": "slice-merge"},
    }]});
    let mut f = fixture(Some(AUTO_DOCS), &[p.clone()]);
    serve_own_required_graphql(&f.fake, "h1", true);
    f.fake
        .route("PATCH", "/repos/o/r/check-runs/70", 200, json!({"id": 70}));

    // Poll 1 completes Slice merge to break the cycle and schedules an early repoll.
    f.poll();
    assert!(f.merges(1).is_empty());

    // Poll 2: Slice merge is now passing, yet GitHub STILL reports blocked (e.g. signed commits required).
    let mut p2 = p.clone();
    p2.runs = json!({"total_count": 1, "check_runs": [{
        "id": 70, "name": "Slice merge", "head_sha": "h1", "status": "completed", "conclusion": "success",
        "output": {"title": "Ready: merging with rule Docs", "summary": ""}, "app": {"slug": "slice-merge"},
    }]});
    serve(&f.fake, Some(AUTO_DOCS), &[p2]);
    serve_own_required_graphql(&f.fake, "h1", true);
    f.fake
        .route("PATCH", "/repos/o/r/check-runs/70", 200, json!({"id": 70}));
    f.poller.poll_once(Some(REPO));
    assert!(f.merges(1).is_empty());
    let last = f
        .fake
        .requests_to("PATCH", "/repos/o/r/check-runs/70")
        .pop()
        .expect("updated to blocked");
    assert_eq!(last.json()["conclusion"], "neutral");
    assert_eq!(
        last.json()["output"]["title"],
        "Blocked: GitHub's branch protection isn't satisfied"
    );
}

#[test]
fn requiring_slice_merge_keeps_a_waiting_pr_in_progress_without_flashing_blocked() {
    let mut p = pr(1);
    p.pull["mergeable_state"] = json!("blocked");
    p.runs = json!({"total_count": 2, "check_runs": [
        {
            "id": 70, "name": "Slice merge", "head_sha": "h1", "status": "in_progress", "conclusion": null,
            "output": {"title": "Waiting: ci / test is still running", "summary": ""}, "app": {"slug": "slice-merge"},
        },
        {
            "id": 71, "name": "ci / test", "head_sha": "h1", "status": "in_progress", "conclusion": null,
            "output": {"title": "", "summary": ""}, "app": {"slug": "github-actions"},
        }
    ]});
    let rules = r#"version: 1
rules:
  - name: Docs
    mode: automatic
    approvals: 0
    when:
      only_touches: ["docs/**", "**/*.md"]
      checks_passed: ["ci / test"]
"#;
    let mut f = fixture(Some(rules), &[p]);
    serve_own_required_graphql(&f.fake, "h1", true);
    f.fake
        .route("PATCH", "/repos/o/r/check-runs/70", 200, json!({"id": 70}));

    f.poll();
    let patches = f.fake.requests_to("PATCH", "/repos/o/r/check-runs/70");
    assert_eq!(patches.len(), 1);
    assert_eq!(patches[0].json()["status"], "in_progress");
    assert_eq!(
        patches[0].json()["output"]["title"],
        "Waiting: ci / test is still running"
    );
    // Steady state: no oscillation on the next poll.
    f.poll();
    assert_eq!(
        f.fake.requests_to("PATCH", "/repos/o/r/check-runs/70").len(),
        1
    );
}

/// A blocked pull request without a `Slice merge` run yet, on a branch whose ruleset requires one.
fn required_by_ruleset(rules: &str) -> Fixture {
    let f = fixture(Some(rules), &[pr(1).with_state("blocked")]);
    f.fake.route(
        "GET",
        "/repos/o/r/rules/branches/main?per_page=100",
        200,
        json!([{
            "type": "required_status_checks",
            "parameters": {"required_status_checks": [{"context": "Slice merge"}]}
        }]),
    );
    f
}

#[test]
fn an_ask_me_pull_request_blocked_only_by_slice_merge_is_polled_again_soon() {
    let mut f = required_by_ruleset(&AUTO_DOCS.replace("automatic", "ask"));
    f.poll();
    assert!(f.checks()[0].0.starts_with("Ready"), "{:?}", f.checks());
    assert!(f.merges(1).is_empty());
    assert!(f.poller.woken.contains(REPO), "GitHub's own answer is read soon");
}

#[test]
fn a_missing_review_still_shows_blocked_when_slice_merge_is_required_too() {
    let mut p = pr(1).with_state("blocked");
    p.runs = json!({"total_count": 1, "check_runs": [{
        "id": 70, "name": "Slice merge", "head_sha": "h1", "status": "in_progress", "conclusion": null,
        "output": {"title": "Waiting", "summary": ""}, "app": {"slug": "slice-merge"},
    }]});
    let mut f = fixture(Some(AUTO_DOCS), &[p]);
    f.fake.route(
        "POST",
        "/graphql",
        200,
        json!({"data": {"repository": {
            "pullRequest": {"reviewDecision": "REVIEW_REQUIRED",
                "reviewThreads": {"nodes": [], "pageInfo": {"hasNextPage": false}},
                "reviews": {"nodes": []}, "timelineItems": {"nodes": []}},
            "object": {"statusCheckRollup": {"contexts": {"nodes": [{
                "__typename": "CheckRun", "name": "Slice merge", "isRequired": true,
                "checkSuite": {"app": {"slug": "slice-merge"}},
            }]}}},
        }}}),
    );
    f.fake
        .route("PATCH", "/repos/o/r/check-runs/70", 200, json!({"id": 70}));
    f.poll();
    let posted = f.fake.requests_to("PATCH", "/repos/o/r/check-runs/70");
    assert_ne!(posted[0].json()["conclusion"], "success", "{}", posted[0].json());
    assert!(f.merges(1).is_empty());
}

#[test]
fn a_ruleset_that_requires_slice_merge_counts_after_the_app_posted_its_check() {
    let mut f = required_by_ruleset(AUTO_DOCS);
    // An earlier poll waited on something else and posted the run; GitHub's GraphQL doesn't call it required.
    let mut p = pr(1).with_state("blocked");
    p.runs = json!({"total_count": 1, "check_runs": [{
        "id": 70, "name": "Slice merge", "head_sha": "h1", "status": "in_progress", "conclusion": null,
        "output": {"title": "Waiting: ci is still running", "summary": ""}, "app": {"slug": "slice-merge"},
    }]});
    serve(&f.fake, Some(AUTO_DOCS), &[p]);
    f.fake
        .route("PATCH", "/repos/o/r/check-runs/70", 200, json!({"id": 70}));
    f.poll();
    let posted = f.fake.requests_to("PATCH", "/repos/o/r/check-runs/70");
    assert_eq!(posted[0].json()["conclusion"], "success", "{}", posted[0].json());
    assert!(f.poller.woken.contains(REPO));
}

#[test]
fn a_ruleset_check_pinned_to_another_app_isnt_this_apps() {
    // The test config's App is 1.
    for (pinned, ready) in [(json!(1), true), (json!(null), true), (json!(2), false)] {
        let mut f = fixture(Some(AUTO_DOCS), &[pr(1).with_state("blocked")]);
        f.fake.route(
            "GET",
            "/repos/o/r/rules/branches/main?per_page=100",
            200,
            json!([{
                "type": "required_status_checks",
                "parameters": {"required_status_checks": [{"context": "Slice merge", "integration_id": pinned}]}
            }]),
        );
        f.poll();
        let title = f.checks()[0].0.clone();
        assert_eq!(title.starts_with("Ready"), ready, "{pinned}: {title}");
    }
}

#[test]
fn a_ruleset_on_the_second_page_that_requires_slice_merge_counts() {
    let mut f = fixture(Some(AUTO_DOCS), &[pr(1).with_state("blocked")]);
    let rules = "/repos/o/r/rules/branches/main?per_page=100";
    let pinned = |app: u64| {
        json!([{
            "type": "required_status_checks",
            "parameters": {"required_status_checks": [{"context": "Slice merge", "integration_id": app}]}
        }])
    };
    // The test config's App is 1.
    let next = format!("<{}{rules}&page=2>; rel=\"next\"", f.fake.url);
    f.fake.route_headers("GET", rules, 200, pinned(2), &[("Link", &next)]);
    f.fake.route("GET", &format!("{rules}&page=2"), 200, pinned(1));
    f.poll();
    let title = f.checks()[0].0.clone();
    assert!(title.starts_with("Ready"), "{title}");
}

#[test]
fn a_ruleset_lookup_that_fails_keeps_what_an_earlier_one_said() {
    // A 404 is an answer: the ruleset is gone. The others leave it open, also on a later page.
    for (status, page, ready) in [(503, 1, true), (503, 2, true), (403, 1, true), (404, 1, false)] {
        let mut f = required_by_ruleset(AUTO_DOCS);
        f.poll();
        assert!(f.checks()[0].0.starts_with("Ready"), "{:?}", f.checks());

        let mut p = pr(1).with_state("blocked");
        p.runs = json!({"total_count": 1, "check_runs": [{
            "id": 70, "name": "Slice merge", "head_sha": "h1", "status": "in_progress", "conclusion": null,
            "output": {"title": "Waiting: ci is still running", "summary": ""}, "app": {"slug": "slice-merge"},
        }]});
        serve(&f.fake, Some(AUTO_DOCS), &[p]);
        f.fake
            .route("PATCH", "/repos/o/r/check-runs/70", 200, json!({"id": 70}));
        let rules = "/repos/o/r/rules/branches/main?per_page=100";
        let error = json!({"message": "no"});
        if page == 1 {
            f.fake.route("GET", rules, status, error);
        } else {
            let next = format!("<{}{rules}&page=2>; rel=\"next\"", f.fake.url);
            f.fake.route_headers("GET", rules, 200, json!([]), &[("Link", &next)]);
            f.fake.route("GET", &format!("{rules}&page=2"), status, error);
        }
        f.poll();
        let posted = f.fake.requests_to("PATCH", "/repos/o/r/check-runs/70");
        let last = posted.last().expect("posted").json();
        assert_eq!(last["conclusion"] == "success", ready, "{status} on page {page}: {last}");
    }
}
