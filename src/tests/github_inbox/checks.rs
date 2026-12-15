//! Checks, merge readiness and auto-refresh against the fixture `gh` (lane A).
use super::*;
use crate::views::pull_requests::REFRESH_SECS;

/// The tooltip of the element keyed `key`.
fn help(rt: &Runtime<State>, key: &str) -> Option<String> {
    rt.elements()
        .into_iter()
        .find(|e| !e.exiting && e.key.as_deref() == Some(key))
        .and_then(|e| e.help)
}

/// What the text element keyed `key` shows.
fn shown(rt: &Runtime<State>, key: &str) -> Option<String> {
    rt.elements()
        .into_iter()
        .find(|e| !e.exiting && e.key.as_deref() == Some(key))
        .and_then(|e| e.text)
}

/// Replies to the detail query with PR #42 as `edit` leaves it.
fn detail(edit: impl FnOnce(&mut Value)) {
    let mut reply = detail_reply();
    edit(&mut reply["data"]["repository"]["pullRequest"]);
    gql("PullRequest", reply);
}

fn refresh(rt: &mut Runtime<State>) {
    rt.click("prs/refresh");
    settle(rt);
    assert_eq!(rt.state.github.error, None);
}

/// Lets one auto-refresh interval pass and waits for the tick's read to land.
fn tick(rt: &mut Runtime<State>) {
    rt.frame(REFRESH_SECS + 1.0);
    assert_eq!(
        rt.state.github.progress, None,
        "a tick shows no progress label"
    );
    assert!(
        !rt.state.github.busy(),
        "a tick leaves every action enabled"
    );
    let until = Instant::now() + Duration::from_secs(10);
    while rt.state.github.refreshing() {
        assert!(Instant::now() < until, "stuck waiting for the refresh tick");
        std::thread::sleep(Duration::from_millis(5));
        rt.frame(0.08);
    }
    run(rt, 0.15);
}

pair!(
    checks_show_in_the_list_and_detail,
    checks_show_in_the_list_and_detail_on_a_remote_repository,
    checks
);

/// Row and header glyphs, the readiness strip, the per-check list and a failed check's link.
fn checks(opened: Opened) {
    let mut rt = opened.rt;
    let mut list = list_reply();
    let mut other = pr_42();
    other["number"] = json!(43);
    other["commits"] = json!({"nodes": [{"commit": {"statusCheckRollup": null}}]});
    list["data"]["repository"]["pullRequests"]["nodes"]
        .as_array_mut()
        .unwrap()
        .push(other);
    gql("PullRequests", list);
    connect(&mut rt);

    assert_eq!(
        help(&rt, "prs/row/42/checks").as_deref(),
        Some("Checks failing")
    );
    assert_eq!(
        help(&rt, "prs/row/43/checks").as_deref(),
        Some("No checks reported")
    );
    assert_eq!(help(&rt, "prs/checks").as_deref(), Some("Checks failing"));
    assert_eq!(
        shown(&rt, "prs/readiness/verdict").as_deref(),
        Some("Optional check lint failed")
    );
    assert!(guided_button::shows(&rt, "Approved by alex"));
    assert!(guided_button::shows(&rt, "1 unresolved thread"));

    assert!(
        rt.find("prs/check/0").is_none(),
        "the check list starts closed"
    );
    rt.click("prs/readiness/checks");
    run(&mut rt, 0.2);
    assert!(guided_button::shows(&rt, "build"));
    assert!(guided_button::shows(&rt, "Required"));
    assert!(
        rt.find("prs/check/0/details").is_none(),
        "a passing check has no link"
    );
    rt.click("prs/check/1/details");
    run(&mut rt, 0.2);
    assert_eq!(
        rt.take_url_requests(),
        vec!["https://github.com/test/project/actions/runs/2".to_owned()]
    );

    // Unstable: Merge stays enabled.
    rt.click("prs/merge");
    run(&mut rt, 0.2);
    assert!(
        rt.find("prs/confirm/confirm").is_some(),
        "Merge asks to confirm"
    );
    rt.click("prs/confirm/cancel");
    run(&mut rt, 0.2);

    detail(|pr| pr["commits"] = json!({"nodes": [{"commit": {"statusCheckRollup": null}}]}));
    refresh(&mut rt);
    assert_eq!(
        help(&rt, "prs/checks").as_deref(),
        Some("No checks reported")
    );
    assert!(guided_button::shows(
        &rt,
        "No checks reported for this commit"
    ));
}

pair!(
    merge_follows_github_verdict,
    merge_follows_github_verdict_on_a_remote_repository,
    gating
);

/// Merge is disabled with GitHub's reason, and enabled again once GitHub says it's ready.
fn gating(opened: Opened) {
    let mut rt = opened.rt;
    detail(|pr| {
        pr["mergeStateStatus"] = json!("DIRTY");
        pr["mergeable"] = json!("CONFLICTING");
    });
    connect(&mut rt);
    assert_eq!(
        help(&rt, "prs/merge").as_deref(),
        Some("Conflicts with main")
    );
    assert_eq!(
        shown(&rt, "prs/readiness/verdict").as_deref(),
        Some("Conflicts with main")
    );
    rt.click("prs/merge");
    run(&mut rt, 0.2);
    assert!(
        rt.find("prs/confirm/confirm").is_none(),
        "a disabled Merge opens nothing"
    );

    detail(|pr| {
        pr["mergeStateStatus"] = json!("BLOCKED");
        pr["reviewDecision"] = json!("REVIEW_REQUIRED");
        pr["latestOpinionatedReviews"] = json!({"nodes": []});
        let build =
            &mut pr["commits"]["nodes"][0]["commit"]["statusCheckRollup"]["contexts"]["nodes"][0];
        build["conclusion"] = json!("FAILURE");
    });
    refresh(&mut rt);
    let blocked = "Approval required · 1 unresolved thread · Required check build failed";
    assert_eq!(help(&rt, "prs/merge").as_deref(), Some(blocked));
    assert_eq!(
        shown(&rt, "prs/readiness/verdict").as_deref(),
        Some(blocked)
    );
    assert!(
        !guided_button::shows(&rt, "Review required")
            && !guided_button::shows(&rt, "1 unresolved thread"),
        "the strip names each blocker once, in the verdict"
    );

    detail(|pr| pr["mergeStateStatus"] = json!("BEHIND"));
    refresh(&mut rt);
    assert_eq!(
        help(&rt, "prs/merge").as_deref(),
        Some("Behind main, update the branch on GitHub")
    );

    detail(|pr| pr["mergeStateStatus"] = json!("SOMETHING_NEW"));
    refresh(&mut rt);
    assert_eq!(help(&rt, "prs/merge").as_deref(), Some("Checking…"));

    detail(|pr| pr["mergeStateStatus"] = json!("CLEAN"));
    refresh(&mut rt);
    assert_eq!(
        shown(&rt, "prs/readiness/verdict").as_deref(),
        Some("Ready to merge")
    );
    assert_eq!(help(&rt, "prs/merge"), None);
    rt.click("prs/merge");
    run(&mut rt, 0.2);
    assert!(rt.find("prs/confirm/confirm").is_some());
}

pair!(
    refresh_tick_keeps_selection_and_drafts,
    refresh_tick_keeps_selection_and_drafts_on_a_remote_repository,
    keeps
);

/// A tick replaces the list and the selected PR in place: new PRs appear, checks update, and
/// selection, tab and every draft stay. A PR that leaves the list stays open.
fn keeps(opened: Opened) {
    let mut rt = opened.rt;
    connect(&mut rt);
    rt.state.prs_ui.review.replace_text("Looks good");
    rt.state.prs_ui.comment.replace_text("One more thing");
    rt.click("prs/files");
    run(&mut rt, 0.2);
    let tab = rt.state.prs_ui.tab;

    let mut newer = pr_42();
    newer["number"] = json!(43);
    newer["title"] = json!("Newer");
    newer["commits"] = json!({"nodes": [{"commit": {"statusCheckRollup": {"state": "PENDING"}}}]});
    let mut ours = pr_42();
    ours["commits"] = json!({"nodes": [{"commit": {"statusCheckRollup": {"state": "SUCCESS"}}}]});
    gql(
        "PullRequests",
        json!({"data": {"repository": {"pullRequests": {"nodes": [newer, ours]}}}}),
    );
    detail(|pr| {
        pr["mergeStateStatus"] = json!("CLEAN");
        pr["commits"]["nodes"][0]["commit"]["statusCheckRollup"]["state"] = json!("SUCCESS");
        pr["commits"]["nodes"][0]["commit"]["statusCheckRollup"]["contexts"]["nodes"][1]["conclusion"] =
            json!("SUCCESS");
    });
    tick(&mut rt);

    let live = rt.state.github.live.as_ref().unwrap();
    assert_eq!(
        live.prs.iter().map(|p| p.number).collect::<Vec<_>>(),
        [43, 42]
    );
    assert_eq!(live.selected, Some(42));
    assert!(live.sha.is_some());
    assert_eq!(rt.state.prs_ui.tab, tab);
    assert_eq!(rt.state.prs_ui.review.text, "Looks good");
    assert_eq!(rt.state.prs_ui.comment.text, "One more thing");
    assert_eq!(rt.state.github.error, None);
    assert!(rt.state.toasts.is_empty(), "a tick is silent");
    assert!(graphql_log().is_empty(), "a tick only reads");
    assert_eq!(
        shown(&rt, "prs/readiness/verdict").as_deref(),
        Some("Ready to merge")
    );
    rt.click("prs/conversation");
    run(&mut rt, 0.2);
    assert_eq!(
        help(&rt, "prs/row/43/checks").as_deref(),
        Some("Checks pending")
    );
    assert_eq!(help(&rt, "prs/checks").as_deref(), Some("Checks passing"));
    assert_eq!(
        shown(&rt, "prs/readiness/verdict").as_deref(),
        Some("Ready to merge")
    );

    // #42 merged meanwhile: it leaves the open list but stays selected and readable.
    let mut newer = pr_42();
    newer["number"] = json!(43);
    gql(
        "PullRequests",
        json!({"data": {"repository": {"pullRequests": {"nodes": [newer]}}}}),
    );
    tick(&mut rt);
    let live = rt.state.github.live.as_ref().unwrap();
    assert_eq!(
        live.prs.iter().map(|p| p.number).collect::<Vec<_>>(),
        [43, 42]
    );
    assert_eq!(live.selected, Some(42));
    assert_eq!(rt.state.prs_ui.review.text, "Looks good");
}

pair!(
    refresh_tick_waits_for_a_running_job,
    refresh_tick_waits_for_a_running_job_on_a_remote_repository,
    waits
);

/// A tick that comes due while another job runs skips; the next one reads. The fixture `gh`
/// holds every call while a file `slow` exists.
fn waits(opened: Opened) {
    let mut rt = opened.rt;
    connect(&mut rt);
    let dir = env::current_dir().unwrap();
    fs::rename("gh", "gh-real").unwrap();
    script(
        &dir.join("gh"),
        &format!(
            "#!/bin/sh\nwhile test -f '{0}/slow'; do sleep 0.02; done\nexec '{0}/gh-real' \"$@\"\n",
            dir.display()
        ),
    );
    fs::write("slow", "").unwrap();
    rt.click("prs/refresh");
    assert!(rt.state.github.busy());
    detail(|pr| pr["mergeStateStatus"] = json!("CLEAN"));
    rt.frame(REFRESH_SECS + 1.0);
    assert!(
        rt.state.github.busy(),
        "the held job still runs: {:?}",
        rt.state.github.error
    );
    assert!(!rt.state.github.refreshing(), "the tick skipped");
    fs::remove_file("slow").unwrap();
    settle(&mut rt);
    assert_eq!(rt.state.github.error, None);

    detail(|pr| pr["mergeStateStatus"] = json!("DIRTY"));
    tick(&mut rt);
    assert_eq!(
        shown(&rt, "prs/readiness/verdict").as_deref(),
        Some("Conflicts with main")
    );
}

pair!(
    failed_refresh_tick_is_quiet,
    failed_refresh_tick_is_quiet_on_a_remote_repository,
    quiet
);

/// A failed tick shows "Last updated <age>" in the toolbar, no error and no toast; the next
/// tick retries and clears it.
fn quiet(opened: Opened) {
    let mut rt = opened.rt;
    connect(&mut rt);
    assert!(rt.find("prs/stale").is_none());
    fs::remove_file("gql/PullRequests.json").unwrap();
    tick(&mut rt);
    assert_eq!(
        shown(&rt, "prs/stale").as_deref(),
        Some("Last updated 1 min ago")
    );
    assert_eq!(rt.state.github.error, None);
    assert!(rt.state.toasts.is_empty());
    assert_eq!(rt.state.github.live.as_ref().unwrap().selected, Some(42));

    gql("PullRequests", list_reply());
    tick(&mut rt);
    assert!(rt.find("prs/stale").is_none());
}

pair!(
    refresh_tick_holds_a_new_head_while_a_dialog_is_open,
    refresh_tick_holds_a_new_head_while_a_dialog_is_open_on_a_remote_repository,
    holds
);

/// A push lands while the Merge confirmation is open: the tick keeps the sha and files the
/// reviewer is confirming, so Merge is refused as changed instead of merging the new head.
/// The first tick after the dialog closes loads the new head.
fn holds(opened: Opened) {
    let mut rt = opened.rt;
    connect(&mut rt);
    let sha = |rt: &Runtime<State>| rt.state.github.live.as_ref().unwrap().sha.clone();
    let files = |rt: &Runtime<State>| {
        let live = rt.state.github.live.as_ref().unwrap();
        live.prs
            .iter()
            .find(|p| p.number == 42)
            .unwrap()
            .files
            .len()
    };
    assert_eq!(sha(&rt).as_deref(), Some("abc"));
    rt.click("prs/merge");
    run(&mut rt, 0.2);
    assert!(rt.find("prs/confirm/confirm").is_some());
    fs::write("changed", "").unwrap();
    tick(&mut rt);
    assert!(
        rt.find("prs/confirm/confirm").is_some(),
        "the dialog stays open"
    );
    assert_eq!(
        sha(&rt).as_deref(),
        Some("abc"),
        "the head the reviewer saw"
    );
    assert_eq!(files(&rt), 1, "its files stay");

    rt.click("prs/confirm/confirm");
    settle(&mut rt);
    let error = rt.state.github.error.clone().unwrap_or_default();
    assert!(error.contains("changed"), "{error}");
    let request = fs::read_to_string("last-request").unwrap_or_default();
    assert!(!request.contains("/merge"), "nothing merged: {request}");

    rt.click("prs/confirm/cancel");
    settle(&mut rt);
    assert!(rt.state.github.dialog.is_none());
    tick(&mut rt);
    assert_eq!(
        sha(&rt).as_deref(),
        Some("def"),
        "the next tick loads the new head"
    );
    assert_eq!(files(&rt), 1);
}
