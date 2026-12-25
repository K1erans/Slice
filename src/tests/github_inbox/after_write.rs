//! What a comment, review or thread write re-reads: the selected PR while the page waits, then the list and the merge
//! queue in the background.
use super::*;
use crate::guide::Side;
use crate::state::PrFilter;
use crate::views::pull_requests::{REFRESH_SECS, send};

pair!(
    a_write_reloads_only_its_pr,
    a_write_reloads_only_its_pr_on_a_remote_repository,
    only_its_pr
);
pair!(
    a_failed_reload_blocks_a_second_write,
    a_failed_reload_blocks_a_second_write_on_a_remote_repository,
    failed_reload
);
pair!(
    a_submitted_review_updates_the_filters,
    a_submitted_review_updates_the_filters_on_a_remote_repository,
    review
);
pair!(
    a_write_leaves_a_pr_merged_elsewhere,
    a_write_leaves_a_pr_merged_elsewhere_on_a_remote_repository,
    merged_elsewhere
);
pair!(
    a_write_leaves_a_pr_merged_elsewhere_for_one_just_opened,
    a_write_leaves_a_pr_merged_elsewhere_for_one_just_opened_on_a_remote_repository,
    merged_with_a_new_one
);
pair!(
    pending_leaves_a_pr_merged_elsewhere,
    pending_leaves_a_pr_merged_elsewhere_on_a_remote_repository,
    merged_while_pending
);
pair!(
    a_write_during_a_refresh_drops_its_list,
    a_write_during_a_refresh_drops_its_list_on_a_remote_repository,
    during_refresh
);
pair!(
    a_second_write_overtakes_the_list_read,
    a_second_write_overtakes_the_list_read_on_a_remote_repository,
    overtaken
);
pair!(
    a_failed_list_read_after_a_write_waits_for_the_next_tick,
    a_failed_list_read_after_a_write_waits_for_the_next_tick_on_a_remote_repository,
    failed_list
);
pair!(
    a_write_reads_the_list_after_the_page_is_left,
    a_write_reads_the_list_after_the_page_is_left_on_a_remote_repository,
    page_left
);
pair!(
    a_head_moved_since_the_reload_loads_at_once,
    a_head_moved_since_the_reload_loads_at_once_on_a_remote_repository,
    moved_since
);

pair!(
    a_base_changed_since_the_reload_waits_for_its_files,
    a_base_changed_since_the_reload_waits_for_its_files_on_a_remote_repository,
    base_changed
);
pair!(
    a_base_changed_while_the_page_is_left_refuses_a_merge_on_return,
    a_base_changed_while_the_page_is_left_refuses_a_merge_on_return_on_a_remote_repository,
    base_changed_off_the_page
);

/// The calls since the last [`forget`], without the merge queue's own background reads.
fn calls() -> Vec<String> {
    let log = fs::read_to_string("fixture-calls").unwrap_or_default();
    let queue = |c: &str| c.contains("/contents/") || c.starts_with("MergeQueue");
    log.lines()
        .filter(|c| !queue(c))
        .map(String::from)
        .collect()
}

/// The merge queue reads since the last [`forget`]: the fixture has no rules file reply, so each stops at that call.
fn queue_reads() -> usize {
    let log = fs::read_to_string("fixture-calls").unwrap_or_default();
    log.lines().filter(|c| c.contains("/contents/")).count()
}

/// Waits until neither the page, the refresh nor the merge queue is reading, in far less than a refresh interval.
pub(super) fn idle(rt: &mut Runtime<State>) {
    let until = Instant::now() + Duration::from_secs(20);
    let mut quiet = 0;
    while quiet < 5 {
        assert!(Instant::now() < until, "stuck waiting for the reads");
        std::thread::sleep(Duration::from_millis(5));
        rt.frame(0.01);
        let g = &rt.state.github;
        let queue = g.live.as_ref().is_some_and(|l| l.merge.busy());
        quiet = if g.busy() || g.refreshing() || queue {
            0
        } else {
            quiet + 1
        };
    }
}

/// `calls` with one background list read after them.
fn then_list(mut calls: Vec<&str>) -> Vec<&str> {
    calls.push("PullRequests");
    calls
}

fn forget() {
    let _ = fs::remove_file("fixture-calls");
}

/// Replies to the detail query with PR #42 as `edit` leaves it.
fn detail(edit: impl FnOnce(&mut Value)) {
    let mut reply = detail_reply();
    edit(&mut reply["data"]["repository"]["pullRequest"]);
    gql("PullRequest", reply);
}

/// The open list: #42, unless it `left`, and a newer #43.
fn list_with_43(left: bool) {
    let mut newer = pr_42();
    newer["number"] = json!(43);
    let nodes = if left {
        vec![newer]
    } else {
        vec![newer, pr_42()]
    };
    gql(
        "PullRequests",
        json!({"data": {"repository": {"pullRequests": {"nodes": nodes}}}}),
    );
}

/// Replies to every read of PR #43, open.
fn serve_43() {
    let mut reply = detail_reply();
    let pr = &mut reply["data"]["repository"]["pullRequest"];
    pr["number"] = json!(43);
    let meta = json!({"number": 43, "head": {"sha": pr["headRefOid"]}, "base": {"ref": pr["baseRefName"]}});
    gql("PullRequest.43", reply);
    fs::create_dir_all("rest").unwrap();
    fs::write("rest/repos_test_project_pulls_43.json", meta.to_string()).unwrap();
}

/// #43 is the only PR left, selected and loaded.
fn on_43(rt: &Runtime<State>) {
    assert_eq!(rt.state.github.error, None);
    assert_eq!(numbers(rt), [43]);
    let live = rt.state.github.live.as_ref().unwrap();
    assert_eq!(live.selected, Some(43));
    assert!(live.sha.is_some() && !live.prs[0].files.is_empty());
}

fn resolve(rt: &mut Runtime<State>) {
    rt.update(|s, tx| send(s, 42, github::Action::Resolve("PRRT_1".into()), tx));
}

fn numbers(rt: &Runtime<State>) -> Vec<u32> {
    let live = rt.state.github.live.as_ref().unwrap();
    live.prs.iter().map(|p| p.number).collect()
}

const DETAIL: [&str; 5] = [
    "PullRequest",
    "GET repos/test/project/pulls/42/files?per_page=100",
    "GET repos/test/project/issues/42/comments?per_page=100",
    "GET repos/test/project/pulls/42/reviews?per_page=100",
    "GET repos/test/project/pulls/42",
];

fn only_its_pr(opened: Opened) {
    let mut rt = opened.rt;
    connect(&mut rt);
    idle(&mut rt);
    // The files answer once GraphQL, the comments and the reviews are asked for, so the check after them is last.
    super::detail::wrap_gh(
        r#"case "$6" in */files\?*)
    tries=0
    while test "$(grep -cE '^PullRequest$|^GET .*(comments|reviews)\?per_page' fixture-calls)" -lt 3; do
        tries=$((tries + 1))
        if test $tries -gt 100; then echo "Files read alone" >&2; exit 1; fi
        sleep 0.05
    done ;;
esac"#,
    );
    let thread = |field| vec!["GET user", field];
    let rest = |write| vec!["GET user", "GET repos/test/project/pulls/42", write];
    let line = github::Inline {
        body: "Line".into(),
        path: "test.rs".into(),
        left: false,
        start: 1,
        end: 1,
    };
    let review = github::Action::Review {
        event: "COMMENT",
        body: "Review".into(),
        comments: vec![],
    };
    let reply = github::Action::Reply {
        thread: "PRRT_1".into(),
        body: "Because".into(),
    };
    for (action, write) in [
        (
            github::Action::Resolve("PRRT_1".into()),
            thread("resolveReviewThread"),
        ),
        (
            github::Action::Reopen("PRRT_1".into()),
            thread("unresolveReviewThread"),
        ),
        (reply, thread("addPullRequestReviewThreadReply")),
        (
            github::Action::Comment("Hi".into()),
            rest("POST repos/test/project/issues/42/comments"),
        ),
        (
            github::Action::Line(line),
            rest("POST repos/test/project/pulls/42/comments"),
        ),
        (review, rest("POST repos/test/project/pulls/42/reviews")),
    ] {
        // The reload brings the selected row up to date.
        let title = write.last().unwrap().to_string();
        detail(|pr| {
            pr["title"] = json!(title);
            pr["reviewThreads"]["nodes"][0]["isResolved"] = json!(true);
        });
        let mut list = list_reply();
        list["data"]["repository"]["pullRequests"]["nodes"][0]["title"] = json!(title);
        gql("PullRequests", list);
        idle(&mut rt);
        forget();
        rt.update(|s, tx| send(s, 42, action, tx));
        idle(&mut rt);
        assert_eq!(rt.state.github.error, None);
        // GraphQL, the files, the comments and the reviews may be read in any order. The check stays last.
        let reads_in_order = |mut calls: Vec<String>| {
            let read = |c: &String| c == "PullRequest" || c.ends_with("?per_page=100");
            let from = calls.iter().position(read).unwrap();
            let to = calls.iter().rposition(read).unwrap();
            calls[from..=to].sort();
            calls
        };
        let expected = then_list([write, DETAIL.to_vec()].concat());
        assert_eq!(
            reads_in_order(calls()),
            reads_in_order(expected.into_iter().map(String::from).collect())
        );
        assert_eq!(queue_reads(), 1);
        let live = rt.state.github.live.as_ref().unwrap();
        assert!(live.sha.is_some());
        assert_eq!(live.prs[0].title, title);
        assert!(live.prs[0].threads[0].resolved, "the list keeps the detail");
        assert_eq!(live.prs[0].files.len(), 1);
    }
}

/// The write landed but its reload failed: nothing can be sent until a later read succeeds.
fn failed_reload(opened: Opened) {
    let mut rt = opened.rt;
    connect(&mut rt);
    fs::remove_file("gql/PullRequest.json").unwrap();
    list_with_43(false);
    let comment = |rt: &mut Runtime<State>| {
        rt.update(|s, tx| send(s, 42, github::Action::Comment("Once".into()), tx));
        settle(rt);
    };
    comment(&mut rt);
    assert!(
        rt.state
            .toasts
            .iter()
            .any(|t| t.message == "Comment posted")
    );
    idle(&mut rt);
    assert_eq!(numbers(&rt), [43, 42], "the list is read all the same");
    let error = rt.state.github.error.clone().unwrap_or_default();
    assert!(error.contains("PullRequest.json"), "{error}");
    assert_eq!(rt.state.github.live.as_ref().unwrap().sha, None);
    assert!(
        rt.find("prs/composer").is_none(),
        "no composer without a loaded PR"
    );
    comment(&mut rt);
    resolve(&mut rt);
    settle(&mut rt);
    assert_eq!(fs::read_to_string("requests").unwrap().lines().count(), 1);
    assert!(graphql_log().is_empty());

    detail(|_| {});
    rt.click("prs/refresh");
    settle(&mut rt);
    assert_eq!(rt.state.github.error, None);
    comment(&mut rt);
    assert_eq!(fs::read_to_string("requests").unwrap().lines().count(), 2);
}

/// A submitted review clears the pending marker, shows All, and leaves Waiting on you once GitHub no longer asks.
fn review(opened: Opened) {
    let mut rt = opened.rt;
    connect(&mut rt);
    rt.update(|s, _| {
        s.prs_ui.tab = PrTab::Files;
        s.prs_ui.line_draft = Some(LineDraft {
            number: 42,
            file: "test.rs".into(),
            side: Side::Additions,
            start: 1,
            end: 1,
        });
        s.prs_ui.line_text.replace_text("queued");
    });
    settle(&mut rt);
    rt.click("prs/line-composer/queue");
    settle(&mut rt);
    rt.click("prs/conversation");
    settle(&mut rt);
    // A sidebar row's tooltip ends with its count, and has none at zero.
    let help = |rt: &Runtime<State>, key: &str| {
        let row = rt
            .elements()
            .into_iter()
            .find(|e| !e.exiting && e.key.as_deref() == Some(key));
        row.and_then(|e| e.help).unwrap()
    };
    assert_eq!(help(&rt, "sidebar/pending-reviews"), "Pending reviews · 1");
    assert_eq!(help(&rt, "sidebar/review-requests"), "Review requests · 1");
    rt.update(|s, tx| crate::views::pull_requests::filter(s, PrFilter::Pending, tx));
    settle(&mut rt);
    detail(|pr| pr["reviewRequests"]["nodes"] = json!([]));
    let mut list = list_reply();
    list["data"]["repository"]["pullRequests"]["nodes"][0]["reviewRequests"]["nodes"] = json!([]);
    gql("PullRequests", list);
    rt.click("prs/finish");
    settle(&mut rt);
    rt.update(|s, _| s.prs_ui.review.replace_text("Done"));
    settle(&mut rt);
    rt.click("prs/pending/confirm");
    settle(&mut rt);
    assert_eq!(rt.state.github.error, None);
    assert!(
        rt.state
            .toasts
            .iter()
            .any(|t| t.message == "Review submitted")
    );
    assert_eq!(help(&rt, "sidebar/pending-reviews"), "Pending reviews");
    assert_eq!(help(&rt, "sidebar/review-requests"), "Review requests");
    assert_eq!(help(&rt, "sidebar/prs"), "Pull requests · 1");
    let live = rt.state.github.live.as_ref().unwrap();
    assert_eq!((live.filter, live.selected), (PrFilter::All, Some(42)));
    assert!(live.sha.is_some());
}

/// #42 was merged on GitHub: the write's reload leaves it for the first open PR, as a full reload does.
fn merged_elsewhere(opened: Opened) {
    let mut rt = opened.rt;
    connect(&mut rt);
    list_with_43(false);
    rt.frame(REFRESH_SECS + 1.0);
    idle(&mut rt);
    assert_eq!(numbers(&rt), [43, 42]);
    list_with_43(true);
    detail(|pr| pr["state"] = json!("MERGED"));
    serve_43();
    forget();
    resolve(&mut rt);
    idle(&mut rt);
    on_43(&rt);
    let loads = calls().iter().filter(|c| *c == "PullRequest").count();
    assert_eq!(loads, 2, "#42, then #43");
}

/// #42 was the only PR listed: the one opened since is selected once the list shows it.
fn merged_with_a_new_one(opened: Opened) {
    let mut rt = opened.rt;
    connect(&mut rt);
    idle(&mut rt);
    assert_eq!(numbers(&rt), [42]);
    list_with_43(true);
    detail(|pr| pr["state"] = json!("MERGED"));
    serve_43();
    resolve(&mut rt);
    idle(&mut rt);
    on_43(&rt);
}

/// The same under Pending reviews: nothing else is pending, so nothing stays selected.
fn merged_while_pending(opened: Opened) {
    let mut rt = opened.rt;
    connect(&mut rt);
    rt.update(|s, _| {
        s.prs_ui.tab = PrTab::Files;
        s.prs_ui.line_draft = Some(LineDraft {
            number: 42,
            file: "test.rs".into(),
            side: Side::Additions,
            start: 1,
            end: 1,
        });
        s.prs_ui.line_text.replace_text("queued");
    });
    settle(&mut rt);
    rt.click("prs/line-composer/queue");
    settle(&mut rt);
    rt.update(|s, tx| crate::views::pull_requests::filter(s, PrFilter::Pending, tx));
    resolve(&mut rt);
    idle(&mut rt);
    let live = rt.state.github.live.as_ref().unwrap();
    assert_eq!(live.selected, Some(42), "still open and pending");
    list_with_43(true);
    detail(|pr| pr["state"] = json!("MERGED"));
    resolve(&mut rt);
    idle(&mut rt);
    assert_eq!(rt.state.github.error, None);
    let live = rt.state.github.live.as_ref().unwrap();
    assert_eq!((live.filter, live.selected), (PrFilter::Pending, None));
    assert_eq!(numbers(&rt), [43]);
}

/// A refresh tick is reading when the reader resolves a thread: its list predates the write and is dropped, the
/// write's own reload shows, and the list is read again without waiting for the next tick.
fn during_refresh(opened: Opened) {
    let mut rt = opened.rt;
    connect(&mut rt);
    idle(&mut rt);
    forget();
    fs::write("hold-PullRequests", "").unwrap();
    rt.frame(REFRESH_SECS + 1.0);
    assert!(rt.state.github.refreshing());
    until_called(&mut rt, 1);
    list_with_43(false);
    detail(|pr| pr["reviewThreads"]["nodes"][0]["isResolved"] = json!(true));
    resolve(&mut rt);
    settle(&mut rt);
    assert_eq!(rt.state.github.error, None);
    assert_eq!(graphql_log(), ["GRAPHQL resolveReviewThread"]);
    let live = rt.state.github.live.as_ref().unwrap();
    assert!(live.sha.is_some());
    assert!(live.prs[0].threads[0].resolved);
    fs::remove_file("hold-PullRequests").unwrap();
    idle(&mut rt);
    assert_eq!(numbers(&rt), [43, 42]);
    assert_eq!(lists(), 2);
    assert_eq!(queue_reads(), 1, "the dropped list starts none");
}

/// How many times the list was asked for since the last [`forget`].
fn lists() -> usize {
    calls().iter().filter(|c| *c == "PullRequests").count()
}

/// Frames until the list was asked for `n` times.
fn until_called(rt: &mut Runtime<State>, n: usize) {
    let until = Instant::now() + Duration::from_secs(10);
    while lists() < n {
        assert!(Instant::now() < until, "stuck waiting for list read {n}");
        std::thread::sleep(Duration::from_millis(5));
        rt.frame(0.01);
    }
}

/// The page is free while the list is read, so a second write can overtake it. That list is dropped, and read again as
/// soon as the second write's reload is done.
fn overtaken(opened: Opened) {
    let mut rt = opened.rt;
    connect(&mut rt);
    idle(&mut rt);
    forget();
    fs::write("hold-PullRequests", "").unwrap();
    resolve(&mut rt);
    settle(&mut rt);
    until_called(&mut rt, 1);
    assert!(!rt.state.github.busy() && rt.state.github.refreshing());
    assert!(rt.state.github.live.as_ref().unwrap().sha.is_some());
    assert!(rt.find("prs/composer").is_some(), "free to write again");
    list_with_43(false);
    resolve(&mut rt);
    assert!(rt.state.github.busy());
    settle(&mut rt);
    assert_eq!(numbers(&rt), [42]);
    fs::remove_file("hold-PullRequests").unwrap();
    idle(&mut rt);
    assert_eq!(numbers(&rt), [43, 42]);
    assert_eq!(graphql_log().len(), 2);
    assert_eq!((lists(), queue_reads()), (2, 1));
}

/// The list read fails: a muted note, the loaded PR stays, and the next try is the next tick's.
fn failed_list(opened: Opened) {
    let mut rt = opened.rt;
    connect(&mut rt);
    idle(&mut rt);
    fs::remove_file("gql/PullRequests.json").unwrap();
    forget();
    resolve(&mut rt);
    idle(&mut rt);
    run(&mut rt, 2.0);
    idle(&mut rt);
    assert_eq!((lists(), queue_reads()), (1, 0));
    assert_eq!(rt.state.github.error, None);
    assert!(rt.state.github.stale.is_some());
    assert!(rt.state.github.live.as_ref().unwrap().sha.is_some());
    assert!(rt.find("prs/composer").is_some());
    list_with_43(false);
    rt.frame(REFRESH_SECS + 1.0);
    idle(&mut rt);
    assert_eq!(numbers(&rt), [43, 42]);
    assert_eq!(rt.state.github.stale, None);
}

/// Leaving the page during the write doesn't lose the list read, and it is only one.
fn page_left(opened: Opened) {
    let mut rt = opened.rt;
    connect(&mut rt);
    idle(&mut rt);
    list_with_43(false);
    forget();
    resolve(&mut rt);
    rt.update(|s, _| s.navigate(crate::state::Route::History));
    idle(&mut rt);
    assert_eq!(numbers(&rt), [43, 42]);
    rt.frame(REFRESH_SECS + 1.0);
    idle(&mut rt);
    assert_eq!(lists(), 1);
}

/// The list shows a head pushed after the write's reload: the PR loads again at once, not a tick later, so its files
/// don't stay behind its row.
fn moved_since(opened: Opened) {
    let mut rt = opened.rt;
    connect(&mut rt);
    idle(&mut rt);
    fs::write("hold-PullRequest", "").unwrap();
    forget();
    resolve(&mut rt);
    let until = Instant::now() + Duration::from_secs(10);
    while !calls().contains(&"PullRequest".into()) {
        assert!(Instant::now() < until, "stuck waiting for the reload");
        std::thread::sleep(Duration::from_millis(5));
        rt.frame(0.01);
    }
    let mut pushed = pr_42();
    pushed["headRefOid"] = json!("def");
    gql(
        "PullRequests",
        json!({"data": {"repository": {"pullRequests": {"nodes": [pushed]}}}}),
    );
    fs::write("hold-PullRequests", "").unwrap();
    fs::remove_file("hold-PullRequest").unwrap();
    settle(&mut rt);
    let sha = |rt: &Runtime<State>| rt.state.github.live.as_ref().unwrap().sha.clone();
    assert_eq!(sha(&rt).as_deref(), Some("abc"));
    fs::write("changed", "").unwrap();
    fs::remove_file("hold-PullRequests").unwrap();
    idle(&mut rt);
    assert_eq!(sha(&rt).as_deref(), Some("def"));
    assert_eq!(rt.state.github.error, None);
    assert_eq!(lists(), 2);
}

/// The list shows another base before the files are read against it: a merge is refused until both are read.
fn base_changed(opened: Opened) {
    let mut rt = to_another_base(opened);
    fs::write("hold-PullRequest", "").unwrap();
    fs::remove_file("hold-PullRequests").unwrap();
    let details = || calls().iter().filter(|c| *c == "PullRequest").count();
    let until = Instant::now() + Duration::from_secs(10);
    while details() < 3 {
        assert!(Instant::now() < until, "stuck waiting for the new files");
        std::thread::sleep(Duration::from_millis(5));
        rt.frame(0.01);
    }
    refused_merge(&mut rt);
    fs::remove_file("hold-PullRequest").unwrap();
    rt.update(|s, _| s.github.error = None);
    rt.frame(REFRESH_SECS + 1.0);
    idle(&mut rt);
    assert_eq!(rt.state.github.error, None);
    let live = rt.state.github.live.as_ref().unwrap();
    assert_eq!(live.prs[0].base, "release");
    merge(&mut rt);
    assert_eq!(rt.state.github.error, None, "both are read");
    assert_eq!(merges(), 1);
}

/// The same, with the list landing while another page shows: nothing reads the files again there, so on return they
/// are still for the old base.
fn base_changed_off_the_page(opened: Opened) {
    let mut rt = to_another_base(opened);
    rt.update(|s, _| s.navigate(crate::state::Route::History));
    fs::remove_file("hold-PullRequests").unwrap();
    idle(&mut rt);
    rt.update(|s, tx| crate::views::pull_requests::filter(s, PrFilter::All, tx));
    refused_merge(&mut rt);
}

/// #42 moved to `release` after its files were read, and the list that shows it is held.
fn to_another_base(opened: Opened) -> Runtime<State> {
    let mut rt = opened.rt;
    connect(&mut rt);
    idle(&mut rt);
    fs::write("hold-PullRequests", "").unwrap();
    forget();
    resolve(&mut rt);
    let mut moved = pr_42();
    moved["baseRefName"] = json!("release");
    gql(
        "PullRequests",
        json!({"data": {"repository": {"pullRequests": {"nodes": [moved]}}}}),
    );
    settle(&mut rt);
    // The list in flight holds the old reply: a second write drops it, and the next one shows the new base.
    resolve(&mut rt);
    settle(&mut rt);
    detail(|pr| pr["baseRefName"] = json!("release"));
    let meta = json!({"number": 42, "head": {"sha": "abc"}, "base": {"ref": "release"}, "state": "open"});
    fs::create_dir_all("rest").unwrap();
    fs::write("rest/repos_test_project_pulls_42.json", meta.to_string()).unwrap();
    rt
}

fn merge(rt: &mut Runtime<State>) {
    rt.update(|s, tx| send(s, 42, github::Action::Merge(github::Method::Squash), tx));
    settle(rt);
}

/// How many merges GitHub was sent since the last [`forget`].
fn merges() -> usize {
    calls().iter().filter(|c| c.contains("/pulls/42/merge")).count()
}

/// The row shows the new base and the files are for the old one: a merge isn't sent.
fn refused_merge(rt: &mut Runtime<State>) {
    merge(rt);
    let error = rt.state.github.error.as_deref();
    assert!(error.is_some_and(|e| e.contains("This pull request changed")), "{error:?}");
    assert_eq!(merges(), 0);
}
