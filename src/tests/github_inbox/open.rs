//! Open by number or URL, Open on GitHub, Check out and read-only PRs (lane D).
use super::{Opened, connect, gql, pr_42, settle};
use crate::state::{PrState, State};
use rune::Runtime;
use serde_json::{Value, json};
use std::{fs, process::Command};

pair!(
    opens_a_merged_pr_by_number_read_only,
    opens_a_merged_pr_by_number_read_only_on_a_remote_repository,
    open_number
);
pair!(
    open_on_github_opens_the_pr,
    open_on_github_opens_the_pr_on_a_remote_repository,
    open_on_github
);
pair!(
    checks_out_the_pr_branch,
    checks_out_the_pr_branch_on_a_remote_repository,
    check_out
);
pair!(
    checks_out_a_fork_pr,
    checks_out_a_fork_pr_on_a_remote_repository,
    check_out_fork
);

/// Answers a REST GET of `endpoint` with `reply` (`@SHA@` becomes the head sha).
fn rest(endpoint: &str, reply: Value) {
    fs::create_dir_all("rest").unwrap();
    let name: String = endpoint
        .chars()
        .map(|c| if matches!(c, '/' | '?' | '=') { '_' } else { c })
        .collect();
    fs::write(format!("rest/{name}.json"), reply.to_string()).unwrap();
}

fn search(rt: &mut Runtime<State>, query: &str) {
    rt.update(|s, _| s.github.search.replace_text(query));
    settle(rt);
}

fn shows(rt: &Runtime<State>, label: &str) -> bool {
    crate::tests::guided_button::shows(rt, label)
}

/// Merged PR #7, served by GraphQL and REST but absent from the open list.
fn serve_merged_7() {
    let mut pr = pr_42();
    pr["number"] = json!(7);
    pr["title"] = json!("Old fix");
    pr["state"] = json!("MERGED");
    pr["headRefName"] = json!("old-fix");
    pr["changedFiles"] = json!(1);
    pr["reviewRequests"] = json!({"nodes": []});
    pr["latestOpinionatedReviews"] = json!({"nodes": []});
    pr["commits"] = json!({"nodes": [{"commit": {"statusCheckRollup": null}}]});
    pr["reviewThreads"] = json!({"nodes": []});
    gql(
        "PullRequest",
        json!({"data": {"repository": {"pullRequest": pr}}}),
    );
    rest(
        "repos/test/project/pulls/7",
        json!({"number": 7, "state": "closed", "head": {"ref": "old-fix", "sha": "@SHA@"}, "base": {"ref": "main"}}),
    );
}

fn open_number(opened: Opened) {
    let mut rt = opened.rt;
    connect(&mut rt);
    // Garbage and listed numbers offer nothing.
    for query in [
        "#",
        "#0",
        "#-1",
        "#4294967296",
        "# 7",
        "http://github.com/test/project/pull/7",
        "https://gitlab.com/test/project/pull/7",
        "#42",
    ] {
        search(&mut rt, query);
        assert!(rt.find("prs/open-number").is_none(), "{query}");
    }
    search(&mut rt, "https://github.com/other/repo/pull/3");
    assert!(rt.find("prs/open-number").is_none());
    assert!(shows(&rt, "That PR belongs to other/repo"));

    // A number GitHub can't find shows GitHub's error.
    gql(
        "PullRequest",
        json!({"errors": [{"message": "Could not resolve to a PullRequest with the number of 8."}]}),
    );
    search(&mut rt, "#8");
    rt.click("prs/open-number");
    settle(&mut rt);
    assert_eq!(
        rt.state.github.error.as_deref(),
        Some("Could not resolve to a PullRequest with the number of 8.")
    );
    assert_eq!(rt.state.github.live.as_ref().unwrap().selected, Some(42));

    serve_merged_7();
    search(
        &mut rt,
        "  https://GitHub.com/Test/Project/pull/7/files?w=1#top  ",
    );
    assert!(shows(&rt, "Open #7"));
    search(&mut rt, "#7");
    assert!(shows(&rt, "Open #7"));
    rt.click("prs/open-number");
    settle(&mut rt);
    assert_eq!(rt.state.github.error, None);
    let live = rt.state.github.live.as_ref().unwrap();
    assert_eq!(live.selected, Some(7));
    assert!(live.sha.is_some(), "the detail is loaded");
    assert_eq!(
        live.prs.iter().find(|p| p.number == 7).unwrap().state,
        PrState::Merged
    );
    assert!(shows(&rt, "Merged"));
    assert!(shows(&rt, "Old fix #7"));
    for key in [
        "prs/review",
        "prs/submit-review",
        "prs/composer",
        "prs/merge",
        "prs/close",
        "prs/push",
        "prs/create",
    ] {
        assert!(rt.find(key).is_none(), "{key} hidden on a merged PR");
    }
    assert!(rt.find("prs/open-github").is_some());
    assert!(rt.find("prs/check-out").is_some());
    // Files stay readable but take no new line comments.
    rt.click("prs/files");
    settle(&mut rt);
    assert!(shows(&rt, "test.rs") || rt.find("prs/7/file/0/card").is_some());
    assert!(rt.find("prs/line-composer").is_none());
}

fn open_on_github(opened: Opened) {
    let mut rt = opened.rt;
    connect(&mut rt);
    rt.take_url_requests();
    rt.click("prs/open-github");
    settle(&mut rt);
    assert_eq!(
        rt.take_url_requests(),
        ["https://github.com/test/project/pull/42"]
    );
}

fn git(args: &[&str]) -> String {
    let out = Command::new("/usr/bin/git")
        .args(args)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap().trim().to_owned()
}

/// A checkout whose own fixture files don't count as changes, with `origin` set up so
/// branches can track it (the fixture `git` sends its fetches to `./remote.git`).
fn prepare_checkout() {
    fs::write(".git/info/exclude", "*\n").unwrap();
    git(&[
        "remote",
        "add",
        "origin",
        "https://github.com/test/project.git",
    ]);
}

fn check_out(opened: Opened) {
    let mut rt = opened.rt;
    prepare_checkout();
    git(&["push", "-q", "./remote.git", "HEAD:refs/heads/feature"]);
    connect(&mut rt);

    // A changed file asks first; Cancel leaves the branch alone.
    fs::write("notes.txt", "draft").unwrap();
    git(&["add", "-f", "notes.txt"]);
    rt.click("prs/check-out");
    settle(&mut rt);
    let warning =
        "You have 1 changed file. Git carries it to the PR branch, or stops if it conflicts.";
    assert!(
        rt.elements()
            .iter()
            .any(|e| !e.exiting && e.text.as_deref().is_some_and(|t| t.contains(warning)))
    );
    rt.click("prs/confirm/cancel");
    settle(&mut rt);
    assert_eq!(git(&["branch", "--show-current"]), "topic/one");
    assert!(rt.state.github.dialog.is_none());

    // A clean tree switches straight away.
    git(&["rm", "-q", "--cached", "notes.txt"]);
    rt.click("prs/check-out");
    settle(&mut rt);
    assert_eq!(rt.state.github.error, None);
    assert_eq!(git(&["branch", "--show-current"]), "feature");
    assert!(
        rt.state
            .toasts
            .iter()
            .any(|t| t.message == "Checked out feature")
    );
    assert_eq!(
        rt.state.github.live.as_ref().unwrap().repo.branch,
        "feature"
    );

    // Confirming carries the change along.
    git(&["switch", "-q", "topic/one"]);
    git(&["add", "-f", "notes.txt"]);
    rt.click("prs/check-out");
    settle(&mut rt);
    rt.click("prs/confirm/confirm");
    settle(&mut rt);
    assert_eq!(rt.state.github.error, None);
    assert_eq!(git(&["branch", "--show-current"]), "feature");
    assert_eq!(git(&["diff", "--cached", "--name-only"]), "notes.txt");
}

fn check_out_fork(opened: Opened) {
    let mut rt = opened.rt;
    prepare_checkout();
    git(&["push", "-q", "./remote.git", "HEAD:refs/pull/42/head"]);
    let mut detail: Value =
        serde_json::from_str(&fs::read_to_string("gql/PullRequest.json").unwrap()).unwrap();
    detail["data"]["repository"]["pullRequest"]["isCrossRepository"] = json!(true);
    gql("PullRequest", detail);
    connect(&mut rt);
    assert!(rt.state.github.live.as_ref().unwrap().prs[0].fork);
    rt.click("prs/check-out");
    settle(&mut rt);
    assert_eq!(rt.state.github.error, None);
    assert_eq!(git(&["branch", "--show-current"]), "pr/42");
    assert!(
        rt.state
            .toasts
            .iter()
            .any(|t| t.message == "Checked out pr/42")
    );
}
