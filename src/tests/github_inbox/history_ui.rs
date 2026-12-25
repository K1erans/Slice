//! Commits and PR stack pages for a connected PR, read through the fixture `gh`.
use super::*;
use crate::guide::ReviewTarget;
use crate::tests::history_ui::{runtime, show, shows, texts, wait};

/// Runs `name` in the fixture as a child test process.
fn fixture(name: &str, body: fn()) {
    if env::var_os("SLICE_INBOX_FIXTURE").is_some() {
        body();
        return;
    }
    in_fixture(&format!("history_ui::{name}"), None);
}

/// Writes the fake `gh`'s reply to a REST GET of `endpoint`.
fn rest(endpoint: &str, reply: Value) {
    fs::create_dir_all("rest").unwrap();
    let name: String = endpoint
        .chars()
        .map(|c| if "/?=".contains(c) { '_' } else { c })
        .collect();
    fs::write(format!("rest/{name}.json"), reply.to_string()).unwrap();
}

/// The demo connected to PR #42, drawn by the page runtime.
fn connected() -> Runtime<State> {
    let Opened { mut rt, .. } = demo();
    connect(&mut rt);
    let mut page = runtime();
    page.state = std::mem::replace(&mut rt.state, State::new());
    page
}

#[test]
fn history_ui_pr_commits_and_one_commits_files() {
    fixture("history_ui_pr_commits_and_one_commits_files", || {
        let (first, second) = ("1".repeat(40), "2".repeat(40));
        let entry = |sha: &str, message: &str| json!({"sha": sha, "commit": {"message": message, "author": {"name": "Sam", "date": "2026-12-14T09:10:00Z"}}, "author": {"login": "sam"}});
        rest(
            "repos/test/project/pulls/42/commits?per_page=100",
            json!([[
                entry(&first, "First \u{202e}change"),
                entry(&second, "Second change")
            ]]),
        );
        let files = |sha: &str, path: &str| json!([{"sha": sha, "files": [{"filename": path, "sha": "b", "patch": "@@ -1 +1 @@\n-old\n+new"}]}]);
        rest(
            &format!("repos/test/project/commits/{second}?per_page=100"),
            files(&second, "src/second.rs"),
        );
        rest(
            &format!("repos/test/project/commits/{first}?per_page=100"),
            files(&first, "src/first.rs"),
        );
        let mut rt = connected();
        show(&mut rt, ReviewTarget::PullRequest(42), false);
        assert!(
            shows(&rt, "Second change") && shows(&rt, "First change"),
            "{:?}",
            texts(&rt)
        );
        assert!(shows(&rt, "Commit 1 of 2"));
        assert!(
            rt.find("prs/history/2222222/0").is_some(),
            "the newest commit's files"
        );
        rt.click("prs/history/next");
        wait(&mut rt);
        assert!(shows(&rt, "Commit 2 of 2"));
        assert!(
            rt.find("prs/history/1111111/0").is_some(),
            "{:?}",
            texts(&rt)
        );
        assert!(texts(&rt).iter().any(|t| t.contains("src/first.rs")));

        // A failed read says so and tries again.
        fs::remove_file("rest/repos_test_project_pulls_42_commits_per_page_100.json").unwrap();
        rest(
            "repos/test/project/pulls/42/commits?per_page=100",
            json!({"message": "Not Found"}),
        );
        rt.state.prs_ui.history = Default::default();
        show(&mut rt, ReviewTarget::PullRequest(42), false);
        assert!(
            rt.find("prs/history/commits/retry").is_some(),
            "{:?}",
            texts(&rt)
        );
        rest(
            "repos/test/project/pulls/42/commits?per_page=100",
            json!([[entry(&first, "First change")]]),
        );
        rt.click("prs/history/commits/retry");
        wait(&mut rt);
        assert!(shows(&rt, "Commit 1 of 1"), "{:?}", texts(&rt));
    });
}

#[test]
fn history_ui_pr_stack_of_two_layers() {
    fixture("history_ui_pr_stack_of_two_layers", || {
        // #41's head branch is #42's base, so #42 is stacked on it.
        let mut lower = pr_42();
        lower["number"] = json!(41);
        lower["title"] = json!("Lower layer");
        lower["headRefName"] = json!("main");
        lower["baseRefName"] = json!("trunk");
        let mut list = list_reply();
        list["data"]["repository"]["pullRequests"]["nodes"]
            .as_array_mut()
            .unwrap()
            .push(lower.clone());
        gql("PullRequests", list);
        let mut rt = connected();
        // Reading #41's files asks GitHub for its detail.
        let mut detail = detail_reply();
        for field in ["number", "title", "headRefName", "baseRefName"] {
            detail["data"]["repository"]["pullRequest"][field] = lower[field].clone();
        }
        gql("PullRequest", detail);
        rest(
            "repos/test/project/pulls/41",
            json!({"number": 41, "head": {"ref": "main", "sha": "abc"}, "base": {"ref": "trunk"}}),
        );
        show(&mut rt, ReviewTarget::PullRequest(42), true);
        assert!(
            shows(&rt, "#41  ·  Lower layer") && shows(&rt, "#42  ·  Example"),
            "{:?}",
            texts(&rt)
        );
        assert!(shows(&rt, "trunk  ←  main") && shows(&rt, "main  ←  feature"));
        assert!(
            rt.find("prs/history/layer/41/files/0").is_some(),
            "{:?}",
            texts(&rt)
        );
        rt.click("prs/history/layer/0");
        wait(&mut rt);
        assert!(shows(&rt, "#41  ·  Lower layer"));
        assert!(!shows(&rt, "#42  ·  Example"), "one layer");
        rt.click("prs/history/all-layers");
        wait(&mut rt);
        assert!(shows(&rt, "#42  ·  Example"));

        // A PR with nothing below says so.
        rt.state
            .github
            .live
            .as_mut()
            .unwrap()
            .prs
            .retain(|p| p.number == 42);
        show(&mut rt, ReviewTarget::PullRequest(42), true);
        assert!(
            shows(&rt, "This PR isn't stacked on another open PR."),
            "{:?}",
            texts(&rt)
        );
    });
}

#[test]
fn history_ui_pr_stack_reads_a_lower_layer_again_after_a_push() {
    fixture(
        "history_ui_pr_stack_reads_a_lower_layer_again_after_a_push",
        || {
            let mut lower = pr_42();
            lower["number"] = json!(41);
            lower["title"] = json!("Lower layer");
            lower["headRefName"] = json!("main");
            lower["baseRefName"] = json!("trunk");
            let mut list = list_reply();
            list["data"]["repository"]["pullRequests"]["nodes"]
                .as_array_mut()
                .unwrap()
                .push(lower.clone());
            gql("PullRequests", list);
            let mut rt = connected();
            let mut detail = detail_reply();
            for field in ["number", "title", "headRefName", "baseRefName"] {
                detail["data"]["repository"]["pullRequest"][field] = lower[field].clone();
            }
            gql("PullRequest", detail);
            rest(
                "repos/test/project/pulls/41",
                json!({"number": 41, "head": {"ref": "main", "sha": "abc"}, "base": {"ref": "trunk"}}),
            );
            show(&mut rt, ReviewTarget::PullRequest(42), true);
            assert!(
                texts(&rt).iter().any(|t| t.contains("test.rs")),
                "{:?}",
                texts(&rt)
            );

            // #41 gets a new commit: the inbox's next list has its new head, and its files changed.
            rest(
                "repos/test/project/pulls/41/files?per_page=100",
                json!([[{"filename": "lower.rs", "patch": "@@ -1 +1 @@\n-a\n+b"}]]),
            );
            let row = |rt: &mut Runtime<State>| {
                let live = rt.state.github.live.as_mut().unwrap();
                live.prs
                    .iter_mut()
                    .find(|p| p.number == 41)
                    .unwrap()
                    .head_sha = "f00d".into();
            };
            row(&mut rt);
            show(&mut rt, ReviewTarget::PullRequest(42), true);
            assert!(
                texts(&rt).iter().any(|t| t.contains("lower.rs")),
                "All layers shows #41's files now: {:?}",
                texts(&rt)
            );
        },
    );
}

#[test]
fn history_ui_pr_stack_reads_its_lower_layers_together() {
    fixture(
        "history_ui_pr_stack_reads_its_lower_layers_together",
        || {
            // #42 on #41 on #40.
            let mut list = list_reply();
            for (number, head, base) in [(41, "main", "first"), (40, "first", "trunk")] {
                let mut pr = pr_42();
                pr["number"] = json!(number);
                pr["headRefName"] = json!(head);
                pr["baseRefName"] = json!(base);
                list["data"]["repository"]["pullRequests"]["nodes"]
                    .as_array_mut()
                    .unwrap()
                    .push(pr);
                rest(
                    &format!("repos/test/project/pulls/{number}"),
                    json!({"number": number, "head": {"sha": "abc"}, "base": {"ref": base}, "changed_files": 1}),
                );
            }
            gql("PullRequests", list);
            let mut rt = connected();
            // Each layer's file read waits until both have started: one after another, the first gives up.
            fs::rename("gh", "gh-fixture").unwrap();
            script(
                Path::new("gh"),
                r#"#!/bin/sh
case "$6" in */files\?*)
    touch "started-$(echo "$6" | tr '/?=' '___')"
    tries=0
    while test "$(ls started-* | wc -l)" -lt 2; do
        tries=$((tries + 1))
        if test $tries -gt 100; then echo "Read alone: $6" >&2; exit 1; fi
        sleep 0.05
    done ;;
esac
exec ./gh-fixture "$@"
"#,
            );
            show(&mut rt, ReviewTarget::PullRequest(42), true);
            for number in [40, 41] {
                assert!(
                    rt.find(&format!("prs/history/layer/{number}/files/0"))
                        .is_some(),
                    "#{number}: {:?}",
                    texts(&rt)
                );
            }
        },
    );
}
