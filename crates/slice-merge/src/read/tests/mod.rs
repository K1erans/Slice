use super::*;
use crate::github::unix_time;
use crate::testing::{FakeGithub, Response};
use serde_json::{Value, json};
use slice_core::rules::{
    Changed, CheckKind, CheckState, Comment, CommitCheck, Mergeable, Poster, PrState, Review,
    ReviewDecision, ReviewState,
};
use std::collections::HashMap;

const BOT: &str = "slice-merge[bot]";
const NOW: i64 = 1_800_000_000;
const SUITE_TIME: &str = "2026-12-19T00:00:00Z";
const VALID_RULES: &str = "version: 1\nrules:\n  - name: Docs\n    mode: automatic\n    merge_method: squash\n    approvals: 0\n    when:\n      only_touches: [\"docs/**\"]\n";

/// One open pull request as the fake GitHub serves it: every REST body and the GraphQL `pullRequest`.
struct Pr {
    number: u64,
    pull: Value,
    reviews: Value,
    files: Value,
    comments: Value,
    runs: Value,
    statuses: Value,
    suites: Value,
    graphql: Value,
    /// The head commit's GraphQL `statusCheckRollup`.
    rollup: Value,
}

/// A docs-only pull request by `ann` at head `h<number>`, with one check suite and nothing else.
fn pr(number: u64) -> Pr {
    let head = format!("h{number}");
    Pr {
        number,
        pull: json!({
            "number": number, "state": "open", "draft": false,
            "user": {"login": "ann"}, "body": "Fixes the docs", "labels": [{"name": "docs"}],
            "base": {"ref": "main", "sha": "b0", "repo": {"full_name": "o/r"}},
            "head": {"ref": "ann/docs", "sha": head, "repo": {"full_name": "o/r"}},
            "mergeable_state": "clean",
        }),
        reviews: json!([]),
        files: json!([{
            "filename": "docs/a.md", "status": "modified", "additions": 3, "deletions": 1,
            "patch": "@@ -1 +1 @@\n-a\n+b",
        }]),
        comments: json!([]),
        runs: json!({"total_count": 0, "check_runs": []}),
        statuses: json!([]),
        suites: json!({"total_count": 1, "check_suites": [{"id": 1, "created_at": SUITE_TIME}]}),
        graphql: json!({
            "reviewDecision": null,
            "reviewThreads": {"nodes": [], "pageInfo": {"hasNextPage": false}},
            "reviews": {"nodes": []},
            "timelineItems": {"nodes": []},
        }),
        rollup: Value::Null,
    }
}

/// Routes `o/r` with default branch `main`, `rules` (None: no file) and `prs`.
fn serve(fake: &FakeGithub, rules: Option<&str>, prs: &[Pr]) {
    fake.route("GET", "/repos/o/r", 200, json!({"default_branch": "main"}));
    match rules {
        Some(text) => fake.route(
            "GET",
            "/repos/o/r/contents/.github/slice-merge.yml?ref=main",
            200,
            file_body(text.as_bytes()),
        ),
        None => fake.unroute(
            "GET",
            "/repos/o/r/contents/.github/slice-merge.yml?ref=main",
        ),
    }
    let list: Vec<Value> = prs
        .iter()
        .map(|p| json!({"number": p.number, "head": {"sha": p.pull["head"]["sha"]}}))
        .collect();
    fake.route("GET", "/repos/o/r/pulls", 200, Value::Array(list));
    let mut graphql = HashMap::new();
    for p in prs {
        let n = p.number;
        let head = p.pull["head"]["sha"]
            .as_str()
            .unwrap_or_default()
            .to_string();
        fake.route("GET", &format!("/repos/o/r/pulls/{n}"), 200, p.pull.clone());
        fake.route(
            "GET",
            &format!("/repos/o/r/pulls/{n}/reviews"),
            200,
            p.reviews.clone(),
        );
        let base = p.pull["base"]["sha"].as_str().unwrap_or_default();
        fake.route(
            "GET",
            &format!("/repos/o/r/compare/{base}...{head}"),
            200,
            json!({"status": "ahead", "commits": [], "files": p.files}),
        );
        fake.route(
            "GET",
            &format!("/repos/o/r/issues/{n}/comments"),
            200,
            p.comments.clone(),
        );
        fake.route(
            "GET",
            &format!("/repos/o/r/commits/{head}/check-runs"),
            200,
            p.runs.clone(),
        );
        fake.route(
            "GET",
            &format!("/repos/o/r/commits/{head}/statuses"),
            200,
            p.statuses.clone(),
        );
        fake.route(
            "GET",
            &format!("/repos/o/r/commits/{head}/check-suites"),
            200,
            p.suites.clone(),
        );
        graphql.insert(n, (head, p.graphql.clone(), p.rollup.clone()));
    }
    fake.route_with("POST", "/graphql", move |req| {
        let vars = &req.json()["variables"];
        assert_eq!(vars["owner"], "o");
        assert_eq!(vars["name"], "r");
        match vars["number"].as_u64().and_then(|n| graphql.get(&n)) {
            // GitHub knows only the served head; any other oid is an object it doesn't have.
            Some((head, pr, rollup)) => {
                let object = match vars["head"] == json!(head) {
                    true => json!({"statusCheckRollup": rollup}),
                    false => Value::Null,
                };
                Response::json(
                    200,
                    json!({"data": {"repository": {"pullRequest": pr, "object": object}}}),
                )
            }
            None => Response::json(
                200,
                json!({"errors": [{"message": "no such pull request"}]}),
            ),
        }
    });
}

fn file_body(bytes: &[u8]) -> Value {
    use base64::Engine;
    let encoded = base64::engine::general_purpose::STANDARD.encode(bytes);
    // GitHub wraps the base64 at 60 columns.
    let wrapped: Vec<String> = encoded
        .as_bytes()
        .chunks(60)
        .map(|c| String::from_utf8_lossy(c).into_owned())
        .collect();
    json!({"type": "file", "encoding": "base64", "size": bytes.len(), "content": wrapped.join("\n") + "\n"})
}

fn token() -> Token {
    Token::new("t0ken", i64::MAX)
}

fn read_all(fake: &FakeGithub) -> RepoRead {
    let gh = Github::new(&fake.url);
    Reader::new()
        .repo(&gh, &token(), "o/r", BOT, NOW)
        .expect("the repository reads")
}

fn read_one(p: Pr) -> PrRead {
    let fake = FakeGithub::start();
    serve(&fake, Some(VALID_RULES), &[p]);
    let mut read = read_all(&fake);
    assert_eq!(read.prs.len(), 1);
    read.prs.remove(0)
}

fn time(text: &str) -> i64 {
    unix_time(text).expect("a GitHub time")
}

mod checks;
mod head_since;
mod missing;
mod polling;
mod pull;
mod reviews;
mod rules;
mod settings;
