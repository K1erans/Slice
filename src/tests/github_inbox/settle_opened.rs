//! A PR opened while GitHub is still working out whether it can merge: asked about once more after about two seconds.
use super::*;
use crate::state::{MergeStatus, Route};
use crate::views::pull_requests::{Dialog, open, send};

/// A test running `body: fn(Opened)` in the fixture with the checkout opened locally: the read doesn't care where Git
/// runs.
macro_rules! one {
    ($name:ident, $body:expr) => {
        #[test]
        fn $name() {
            $crate::tests::github_inbox::variant(module_path!(), stringify!($name), false, $body);
        }
    };
}

/// PR `n`, open at head `@SHA@`, as every read of it alone gives it: `state` is its mergeStateStatus.
fn serve(n: u32, state: &str) {
    serve_as(n, state, |_| {});
}

fn serve_as(n: u32, state: &str, edit: impl FnOnce(&mut Value)) {
    let mut reply = detail_reply();
    let pr = &mut reply["data"]["repository"]["pullRequest"];
    pr["number"] = json!(n);
    pr["mergeStateStatus"] = json!(state);
    edit(pr);
    let meta = json!({"number": n, "state": "open", "head": {"sha": pr["headRefOid"]}, "base": {"ref": pr["baseRefName"]}});
    gql(&format!("PullRequest.{n}"), reply);
    fs::create_dir_all("rest").unwrap();
    fs::write(
        format!("rest/repos_test_project_pulls_{n}.json"),
        meta.to_string(),
    )
    .unwrap();
}

/// The open list: #42 and #43, both with mergeStateStatus `state`.
fn list_both(state: &str) {
    let nodes = [42, 43].map(|n| {
        let mut pr = pr_42();
        pr["number"] = json!(n);
        pr["mergeStateStatus"] = json!(state);
        pr
    });
    gql(
        "PullRequests",
        json!({"data": {"repository": {"pullRequests": {"nodes": nodes}}}}),
    );
}

fn calls() -> Vec<String> {
    fs::read_to_string("fixture-calls")
        .unwrap_or_default()
        .lines()
        .map(String::from)
        .collect()
}

fn forget() {
    let _ = fs::remove_file("fixture-calls");
}

/// Waits until neither the page, the refresh nor the merge queue is reading; the app's clock hardly moves.
fn idle(rt: &mut Runtime<State>) {
    let until = Instant::now() + Duration::from_secs(20);
    rt.frame(0.0);
    while rt.state.github.busy() || rt.state.github.refreshing() || queue_busy(rt) {
        assert!(Instant::now() < until, "stuck waiting for the reads");
        std::thread::sleep(Duration::from_millis(5));
        rt.frame(0.0);
    }
}

fn queue_busy(rt: &Runtime<State>) -> bool {
    rt.state
        .github
        .live
        .as_ref()
        .is_some_and(|l| l.merge.busy())
}

/// `secs` of the app's clock pass, each read landing as soon as it is started.
fn pass(rt: &mut Runtime<State>, secs: f64) {
    for _ in 0..(secs * 10.0).round() as usize {
        rt.frame(0.1);
        idle(rt);
    }
}

fn status(rt: &Runtime<State>, n: u32) -> MergeStatus {
    let live = rt.state.github.live.as_ref().unwrap();
    live.prs
        .iter()
        .find(|p| p.number == n)
        .unwrap()
        .readiness
        .as_ref()
        .unwrap()
        .status
}

fn sha(rt: &Runtime<State>) -> Option<String> {
    rt.state.github.live.as_ref().unwrap().sha.clone()
}

/// Whether Merge is on: a press asks to confirm. Leaves nothing open.
fn merge_on(rt: &mut Runtime<State>) -> bool {
    rt.click("prs/merge");
    run(rt, 0.05);
    matches!(rt.state.github.dialog.take(), Some(Dialog::Merge(..)))
}

/// Connected with #42 open and `state` as its merge state, and all reads done.
fn opened_as(opened: Opened, state: &str) -> Runtime<State> {
    let mut rt = opened.rt;
    serve(42, state);
    connect(&mut rt);
    idle(&mut rt);
    forget();
    rt
}

one!(merge_turns_on_soon_after_opening, turns_on);

fn turns_on(opened: Opened) {
    let mut rt = opened_as(opened, "UNKNOWN");
    assert!(!merge_on(&mut rt));
    // Opened again, so the time counts from here.
    rt.update(|s, tx| open(s, 42, tx));
    idle(&mut rt);
    forget();
    serve(42, "CLEAN");
    // Nothing is read before its time.
    pass(&mut rt, 1.0);
    assert_eq!(calls(), [""; 0]);
    let mut waited = 1.0;
    while status(&rt, 42) == MergeStatus::Unknown {
        pass(&mut rt, 0.1);
        waited += 0.1;
        assert!(waited < 100.0);
    }
    println!(
        "Merge turned on {waited:.1} s after opening, calls: {:?}",
        calls()
    );
    assert!(waited < 2.5, "{waited}");
    assert!(merge_on(&mut rt));
    assert_eq!(calls(), ["PullRequest"], "one query, not the whole refresh");
    // The normal refresh keeps its time: nothing before the minute is over, then all of it.
    forget();
    pass(&mut rt, 54.0);
    assert_eq!(calls(), [""; 0]);
    pass(&mut rt, 5.0);
    assert_eq!(calls().iter().filter(|c| *c == "PullRequests").count(), 1);
}

one!(a_pr_that_never_settles_is_asked_about_once, never_settles);

fn never_settles(opened: Opened) {
    let mut rt = opened_as(opened, "UNKNOWN");
    pass(&mut rt, 55.0);
    println!("Calls in 55 s, never settled: {:?}", calls());
    assert_eq!(calls(), ["PullRequest"]);
    // Nor does the refresh's own read of it ask for another.
    pass(&mut rt, 5.0);
    println!("Calls with the minute's refresh: {:?}", calls());
    assert!(calls().contains(&"PullRequests".into()));
    forget();
    pass(&mut rt, 50.0);
    assert_eq!(calls(), [""; 0]);
    // Opening it again does.
    rt.update(|s, tx| open(s, 42, tx));
    idle(&mut rt);
    forget();
    pass(&mut rt, 3.0);
    assert_eq!(calls().iter().filter(|c| *c == "PullRequest").count(), 1);
}

one!(an_unknown_pr_nobody_opened_causes_no_reads, not_opened);

fn not_opened(opened: Opened) {
    list_both("UNKNOWN");
    let mut rt = opened_as(opened, "CLEAN");
    assert_eq!(status(&rt, 43), MergeStatus::Unknown);
    pass(&mut rt, 55.0);
    assert_eq!(calls(), [""; 0]);
}

one!(merged_and_closed_prs_are_not_asked_about_again, closed);

fn closed(opened: Opened) {
    let mut rt = opened_as(opened, "CLEAN");
    for (n, state) in [(7, "MERGED"), (8, "CLOSED")] {
        serve_as(n, "UNKNOWN", |pr| pr["state"] = json!(state));
        rt.update(|s, tx| open(s, n, tx));
        idle(&mut rt);
        assert_eq!(rt.state.github.live.as_ref().unwrap().selected, Some(n));
        assert_eq!(status(&rt, n), MergeStatus::Unknown);
        forget();
        pass(&mut rt, 10.0);
        assert_eq!(calls(), [""; 0], "{state}");
    }
}

one!(what_is_typed_and_where_it_is_scrolled_stay, keeps);

fn keeps(opened: Opened) {
    let mut rt = opened.rt;
    let body = "A long description.\n\n".repeat(80);
    serve_as(42, "UNKNOWN", |pr| pr["body"] = json!(body));
    connect(&mut rt);
    idle(&mut rt);
    rt.update(|s, tx| {
        s.prs_ui.comment.replace_text("Half a comment");
        s.prs_ui.review.replace_text("Half a review");
        s.prs_ui.line_text.replace_text("Half a line comment");
        s.prs_ui.line_draft = Some(LineDraft {
            number: 42,
            file: "test.rs".into(),
            side: crate::guide::Side::Additions,
            start: 1,
            end: 1,
        });
        tx.scroll_into_view("prs/composer");
    });
    run(&mut rt, 0.5);
    let place = |rt: &Runtime<State>| {
        let all = rt.elements();
        all.iter()
            .find(|e| e.key.as_deref() == Some("prs/composer"))
            .unwrap()
            .rect
    };
    let at = place(&rt);
    serve_as(42, "CLEAN", |pr| pr["body"] = json!(body));
    for dialog in [None, Some(Dialog::Close(42)), Some(Dialog::Review(42))] {
        // Each round opens the PR again, with its dialog up before the answer lands.
        serve_as(42, "UNKNOWN", |pr| pr["body"] = json!(body));
        rt.update(|s, tx| open(s, 42, tx));
        idle(&mut rt);
        run(&mut rt, 0.2);
        rt.update(|_, tx| tx.scroll_into_view("prs/composer"));
        run(&mut rt, 0.5);
        assert_eq!(place(&rt), at);
        rt.update(|s, _| s.github.dialog = dialog);
        serve_as(42, "CLEAN", |pr| pr["body"] = json!(body));
        forget();
        pass(&mut rt, 3.0);
        assert_eq!(calls(), ["PullRequest"]);
        assert_eq!(status(&rt, 42), MergeStatus::Clean);
        assert!(rt.state.github.dialog == dialog, "the dialog stays open");
        assert_eq!(rt.state.github.progress, None);
        rt.update(|s, _| s.github.dialog = None);
        run(&mut rt, 0.5);
        assert_eq!(place(&rt), at, "the page stays where it was scrolled");
        let ui = &rt.state.prs_ui;
        assert_eq!(ui.comment.text, "Half a comment");
        assert_eq!(ui.review.text, "Half a review");
        assert_eq!(ui.line_text.text, "Half a line comment");
        assert!(ui.line_draft.is_some());
    }
}

one!(a_moved_head_or_base_waits_for_the_refresh, moved);

/// The answer is about another revision than the files on screen: it is dropped, so Merge stays off.
fn moved(opened: Opened) {
    let mut rt = opened_as(opened, "UNKNOWN");
    for (field, value) in [
        ("headRefOid", "def"),
        ("baseRefName", "release"),
        ("state", "MERGED"),
    ] {
        serve(42, "UNKNOWN");
        rt.update(|s, tx| open(s, 42, tx));
        idle(&mut rt);
        serve_as(42, "CLEAN", |pr| pr[field] = json!(value));
        forget();
        pass(&mut rt, 5.0);
        assert_eq!(calls(), ["PullRequest"], "{field}");
        assert_eq!(status(&rt, 42), MergeStatus::Unknown, "{field}");
        assert_eq!(sha(&rt).as_deref(), Some("abc"));
        assert_eq!(rt.state.github.error, None);
        assert!(!merge_on(&mut rt));
    }
}

one!(a_failed_second_read_is_silent, failed);

fn failed(opened: Opened) {
    let mut rt = opened_as(opened, "UNKNOWN");
    fs::remove_file("gql/PullRequest.42.json").unwrap();
    gql("PullRequest", json!({"errors": [{"message": "Bad"}]}));
    pass(&mut rt, 50.0);
    assert_eq!(calls(), ["PullRequest"]);
    assert_eq!(rt.state.github.error, None);
    assert_eq!(rt.state.github.stale, None);
    assert_eq!(status(&rt, 42), MergeStatus::Unknown);
}

one!(leaving_the_page_holds_the_second_read, leaves);

fn leaves(opened: Opened) {
    let mut rt = opened_as(opened, "UNKNOWN");
    let page = rt.state.route.clone();
    for away in [Route::History, Route::AutoMerge] {
        serve(42, "UNKNOWN");
        rt.update(|s, tx| open(s, 42, tx));
        idle(&mut rt);
        serve(42, "CLEAN");
        rt.update(|s, _| s.navigate(away.clone()));
        idle(&mut rt);
        forget();
        pass(&mut rt, 10.0);
        assert!(!calls().contains(&"PullRequest".into()), "{:?}", calls());
        // Back on the page, where the PR still says Checking.
        rt.update(|s, _| s.navigate(page.clone()));
        pass(&mut rt, 0.2);
        assert_eq!(calls().iter().filter(|c| *c == "PullRequest").count(), 1);
        assert_eq!(status(&rt, 42), MergeStatus::Clean);
    }
}

one!(another_pr_or_repository_drops_the_second_read, switches);

fn switches(opened: Opened) {
    list_both("CLEAN");
    serve(43, "CLEAN");
    let mut rt = opened_as(opened, "UNKNOWN");
    pass(&mut rt, 1.0);
    rt.update(|s, tx| open(s, 43, tx));
    idle(&mut rt);
    forget();
    pass(&mut rt, 10.0);
    assert_eq!(calls(), [""; 0], "#43 is settled and #42 is gone");

    // Its answer is on its way as another PR opens.
    rt.update(|s, tx| open(s, 42, tx));
    idle(&mut rt);
    fs::write("hold-PullRequest", "").unwrap();
    rt.frame(2.5);
    assert!(rt.state.github.refreshing());
    rt.update(|s, tx| open(s, 43, tx));
    fs::remove_file("hold-PullRequest").unwrap();
    idle(&mut rt);
    assert_eq!(rt.state.github.live.as_ref().unwrap().selected, Some(43));
    forget();
    pass(&mut rt, 10.0);
    assert_eq!(calls(), [""; 0]);

    rt.update(|s, tx| open(s, 42, tx));
    idle(&mut rt);
    rt.click("prs/disconnect");
    idle(&mut rt);
    assert!(rt.state.github.live.is_none());
    forget();
    pass(&mut rt, 10.0);
    assert_eq!(calls(), [""; 0]);
}

one!(a_job_running_when_it_is_due_only_delays_it, busy);

fn busy(opened: Opened) {
    let mut rt = opened_as(opened, "UNKNOWN");
    // A comment whose reload is slow. Its read of the PR still says unknown.
    fs::write("hold-PullRequest", "").unwrap();
    rt.update(|s, tx| send(s, 42, github::Action::Comment("Hi".into()), tx));
    let until = Instant::now() + Duration::from_secs(10);
    while !calls().contains(&"PullRequest".into()) {
        assert!(Instant::now() < until, "stuck waiting for the reload");
        std::thread::sleep(Duration::from_millis(5));
        rt.frame(0.0);
    }
    for _ in 0..50 {
        rt.frame(0.1);
    }
    assert!(rt.state.github.busy());
    assert_eq!(calls().iter().filter(|c| *c == "PullRequest").count(), 1);
    serve(42, "CLEAN");
    forget();
    fs::remove_file("hold-PullRequest").unwrap();
    pass(&mut rt, 0.5);
    assert_eq!(status(&rt, 42), MergeStatus::Clean);
    assert_eq!(
        calls().iter().filter(|c| *c == "PullRequest").count(),
        1,
        "{:?}",
        calls()
    );
}

one!(a_write_overtaking_it_asks_again_after_the_reload, overtaken);

fn overtaken(opened: Opened) {
    let mut rt = opened_as(opened, "UNKNOWN");
    fs::write("hold-PullRequest", "").unwrap();
    rt.frame(2.5);
    assert!(rt.state.github.refreshing());
    rt.update(|s, tx| send(s, 42, github::Action::Comment("Hi".into()), tx));
    fs::remove_file("hold-PullRequest").unwrap();
    idle(&mut rt);
    pass(&mut rt, 20.0);
    let asked = calls().iter().filter(|c| *c == "PullRequest").count();
    assert_eq!(
        asked,
        3,
        "the dropped read, the reload and one more: {:?}",
        calls()
    );
}

one!(the_reload_after_a_write_asks_for_nothing_more, reload);

/// The PR was settled when it was opened. A write isn't an opening, so its reload saying unknown waits for the refresh.
fn reload(opened: Opened) {
    let mut rt = opened_as(opened, "CLEAN");
    serve(42, "UNKNOWN");
    rt.update(|s, tx| send(s, 42, github::Action::Comment("Hi".into()), tx));
    idle(&mut rt);
    assert_eq!(status(&rt, 42), MergeStatus::Unknown);
    pass(&mut rt, 20.0);
    assert_eq!(
        calls().iter().filter(|c| *c == "PullRequest").count(),
        1,
        "{:?}",
        calls()
    );
}

one!(
    a_failed_refresh_leaves_the_second_read_waiting,
    refresh_fails
);

fn refresh_fails(opened: Opened) {
    let mut rt = opened_as(opened, "CLEAN");
    pass(&mut rt, 58.5);
    assert_eq!(calls(), [""; 0]);
    serve(42, "UNKNOWN");
    rt.update(|s, tx| open(s, 42, tx));
    idle(&mut rt);
    serve(42, "CLEAN");
    gql("PullRequests", json!({"errors": [{"message": "Bad"}]}));
    forget();
    pass(&mut rt, 1.7);
    assert!(rt.state.github.stale.is_some(), "the refresh failed first");
    assert!(!calls().contains(&"PullRequest".into()), "{:?}", calls());
    pass(&mut rt, 1.0);
    assert_eq!(calls().iter().filter(|c| *c == "PullRequest").count(), 1);
    assert_eq!(status(&rt, 42), MergeStatus::Clean);
}

one!(
    the_next_pr_after_a_merge_is_asked_about_again,
    next_after_merge
);

/// A merge moves the base, so GitHub checks the other PRs again. The one opened next counts as opened.
fn next_after_merge(opened: Opened) {
    list_both("CLEAN");
    let mut rt = opened_as(opened, "CLEAN");
    let mut left = pr_42();
    left["number"] = json!(43);
    gql(
        "PullRequests",
        json!({"data": {"repository": {"pullRequests": {"nodes": [left]}}}}),
    );
    serve(43, "UNKNOWN");
    rt.update(|s, tx| send(s, 42, github::Action::Merge(github::Method::Squash), tx));
    idle(&mut rt);
    assert_eq!(rt.state.github.live.as_ref().unwrap().selected, Some(43));
    assert_eq!(status(&rt, 43), MergeStatus::Unknown);
    serve(43, "CLEAN");
    forget();
    pass(&mut rt, 2.5);
    assert_eq!(calls().iter().filter(|c| *c == "PullRequest").count(), 1);
    assert_eq!(status(&rt, 43), MergeStatus::Clean);
}

/// The open list as GitHub answers its query: #42 and #43, without mergeStateStatus.
fn list_without() {
    let nodes = [42, 43].map(|n| {
        let mut pr = pr_42();
        pr["number"] = json!(n);
        pr.as_object_mut().unwrap().remove("mergeStateStatus");
        pr
    });
    gql(
        "PullRequests",
        json!({"data": {"repository": {"pullRequests": {"nodes": nodes}}}}),
    );
}

one!(
    the_list_without_a_merge_state_changes_nothing_opened,
    listed_without
);

/// A row says unknown until its PR's own read lands. Only what that read says asks again, and no list read undoes it.
fn listed_without(opened: Opened) {
    list_without();
    serve(43, "UNKNOWN");
    let mut rt = opened_as(opened, "CLEAN");
    assert_eq!(status(&rt, 43), MergeStatus::Unknown);
    assert!(merge_on(&mut rt));
    pass(&mut rt, 10.0);
    assert_eq!(calls(), [""; 0], "#42 is settled");

    // GitHub is still checking #43.
    rt.update(|s, tx| open(s, 43, tx));
    idle(&mut rt);
    assert!(!merge_on(&mut rt));
    serve(43, "CLEAN");
    forget();
    pass(&mut rt, 1.5);
    assert_eq!(calls(), [""; 0]);
    pass(&mut rt, 1.0);
    assert_eq!(calls(), ["PullRequest"]);
    assert_eq!(status(&rt, 43), MergeStatus::Clean);
    assert!(merge_on(&mut rt));

    // The list alone is read after a comment.
    rt.update(|s, tx| send(s, 43, github::Action::Comment("Hi".into()), tx));
    idle(&mut rt);
    forget();
    pass(&mut rt, 5.0);
    assert!(!calls().contains(&"PullRequest".into()), "{:?}", calls());
    assert_eq!(status(&rt, 43), MergeStatus::Clean);
    assert!(merge_on(&mut rt));
}

one!(
    merge_waits_for_the_prs_own_read_whatever_its_row_says,
    own_read
);

fn own_read(opened: Opened) {
    let mut rt = opened_as(opened, "CLEAN");
    let has = |rt: &Runtime<State>, key: &str| {
        let all = rt.elements();
        all.iter()
            .any(|e| !e.exiting && e.key.as_deref() == Some(key))
    };
    for lists in [list_without as fn(), || list_both("CLEAN")] {
        lists();
        serve(42, "CLEAN");
        rt.click("prs/refresh");
        idle(&mut rt);
        rt.update(|s, tx| open(s, 42, tx));
        idle(&mut rt);
        run(&mut rt, 0.2);
        assert!(has(&rt, "prs/merge"));

        // Its read is on its way, then fails.
        gql("PullRequest.43", json!({"errors": [{"message": "Bad"}]}));
        fs::write("hold-PullRequest", "").unwrap();
        rt.update(|s, tx| open(s, 43, tx));
        run(&mut rt, 0.5);
        assert!(rt.state.github.busy());
        assert!(!has(&rt, "prs/merge") && !has(&rt, "prs/readiness"));
        fs::remove_file("hold-PullRequest").unwrap();
        idle(&mut rt);
        assert_eq!(rt.state.github.live.as_ref().unwrap().selected, Some(43));
        assert_eq!(sha(&rt), None);
        forget();
        for _ in 0..5 {
            pass(&mut rt, 1.0);
            assert!(!has(&rt, "prs/merge") && !has(&rt, "prs/readiness"));
        }
        assert_eq!(calls(), [""; 0], "a row's state asks for nothing");
    }
}
