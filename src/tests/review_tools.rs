use super::*;
use crate::views::pull_requests::{self as prs, PrTab};

fn click(rt: &mut Runtime<State>, key: &str) {
    rt.click(key);
    run(rt, 0.12);
}

#[test]
fn reviewers_filter_run_stop_dismiss_and_queue_without_posting() {
    let mut rt = app();
    click(&mut rt, "sidebar/prs");
    click(&mut rt, "prs/filter/requests");
    click(&mut rt, "prs/tools-tab");
    let before = rt.state.pull_requests[0].comments.len();
    click(&mut rt, "prs/tools/filter/1");
    assert!(rt.find("prs/tools/queue/1").is_none());
    click(&mut rt, "prs/tools/filter/0");
    click(&mut rt, "prs/tools/dismiss/0");
    assert!(rt.find("prs/tools/queue/0").is_none());
    click(&mut rt, "prs/tools/dismissed");
    click(&mut rt, "prs/tools/dismiss/0");
    click(&mut rt, "prs/tools/code/0");
    assert!(rt.find("prs/tools/file/0").is_some());
    click(&mut rt, "prs/tools/queue/0");
    assert!(rt.find("prs/tools/queue/0").is_none());
    click(&mut rt, "prs/method/custom");
    click(&mut rt, "prs/tools/check/0");
    click(&mut rt, "prs/tools/run");
    click(&mut rt, "prs/tools/stop");
    assert!(rt.find("prs/tools/code/0").is_none());
    click(&mut rt, "prs/tools/run");
    run(&mut rt, 1.8);
    assert!(rt.find("prs/tools/complete").is_some());
    assert!(rt.find("prs/tools/code/0").is_some());
    click(&mut rt, "prs/tools/queue/0");
    click(&mut rt, "prs/finish");
    assert!(rt.find("prs/remove/1").is_some());
    assert_eq!(rt.state.pull_requests[0].comments.len(), before);
    assert!(rt.state.github.live.is_none());
}

#[test]
fn tour_semantics_commits_and_stack_stay_inside_the_pr() {
    let mut rt = app();
    rt.update(|s, _| prs::scene_tools(s));
    run(&mut rt, 0.2);
    click(&mut rt, "prs/method/tour");
    click(&mut rt, "prs/tools/reveal");
    click(&mut rt, "prs/tools/next");
    click(&mut rt, "prs/tools/open");
    assert!(rt.find("prs/1482/file/1/card").is_some());
    click(&mut rt, "prs/tools-tab");
    click(&mut rt, "prs/method/semantic");
    click(&mut rt, "prs/tools/change/0");
    assert!(rt.find("prs/1482/file/0/card").is_some());
    click(&mut rt, "prs/method/commits");
    click(&mut rt, "prs/tools/next");
    assert!(rt.find("prs/1482/file/3/card").is_some());
    assert!(rt.find("prs/1482/file/0/card").is_none());
    click(&mut rt, "prs/method/stack");
    click(&mut rt, "prs/tools/revision/0");
    assert!(rt.find("prs/stack/0/0").is_some());
    assert!(rt.find("prs/1482/file/0/card").is_none());
    click(&mut rt, "prs/tools/all-layers");
    assert!(rt.find("prs/1482/file/0/card").is_some());
    assert_eq!(rt.state.selected_pr, Some(1482));
}

#[test]
fn selected_lines_can_be_queried_and_suggested_edits_stay_local() {
    let mut rt = app();
    rt.update(|s, _| prs::scene_line_comment(s));
    run(&mut rt, 0.3);
    click(&mut rt, "prs/line-composer/ask");
    assert_eq!(rt.state.prs_ui.tab, PrTab::Tools);
    click(&mut rt, "prs/tools/prompt/1");
    assert!(rt.find("prs/tools/answer/0").is_some());
    assert!(rt.find("prs/tools/clear").is_some());
    click(&mut rt, "prs/files");
    click(&mut rt, "prs/line-composer/suggest");
    assert!(rt.find("prs/line-composer/replacement").is_some());
    assert!(rt.state.prs_ui.line_text.text.contains("genuine refunds"));
}

#[test]
fn every_method_is_reachable_in_a_small_window() {
    let mut rt = app();
    rt.set_viewport((960.0, 600.0), 1.0);
    click(&mut rt, "sidebar/prs");
    click(&mut rt, "prs/tools-tab");
    for (method, control) in [
        ("custom", "check/0"),
        ("tour", "step/0"),
        ("ask", "send"),
        ("semantic", "change/0"),
        ("commits", "revision/0"),
        ("stack", "all-layers"),
        ("ai", "run"),
    ] {
        click(&mut rt, &format!("prs/method/{method}"));
        assert!(rt.find(&format!("prs/tools/{control}")).is_some(), "{method}");
    }
}

#[test]
fn suggested_replacement_appears_in_the_pending_review() {
    let mut rt = app();
    rt.update(|s, _| prs::scene_suggestion(s));
    run(&mut rt, 0.3);
    click(&mut rt, "prs/line-composer/queue");
    click(&mut rt, "prs/finish");
    assert!(rt.find("prs/remove/0").is_some());
    assert!(rt.state.github.live.is_none());
}
