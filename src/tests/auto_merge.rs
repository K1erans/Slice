use super::guided_button::shows;
use super::*;
use crate::state::PrState;

fn click(rt: &mut Runtime<State>, key: &str) {
    rt.click(&format!("prs/{key}"));
    run(rt, 0.14);
}

fn open(n: u32) -> Runtime<State> {
    let mut rt = app();
    rt.set_viewport((960., 600.), 1.);
    rt.state.navigate(Route::PullRequests(PrFilter::All));
    run(&mut rt, 0.2);
    click(&mut rt, &format!("row/{n}"));
    click(&mut rt, "auto-merge");
    rt
}

#[test]
fn scores_do_not_override_one_way_doors_or_failed_checks() {
    let mut rt = open(1482);
    assert!(shows(&rt, "One-way change"));
    assert!(shows(&rt, "2 requirements unmet"));
    click(&mut rt, "auto/rabbit/plus");
    assert!(shows(&rt, "3 requirements unmet"));
    click(&mut rt, "auto/cancel");
    click(&mut rt, "auto-merge");
    assert!(shows(&rt, "2 requirements unmet"));
    click(&mut rt, "auto/confirm");
    assert!(rt.find("prs/auto/indicator/1482").is_some());
    click(&mut rt, "submit-review");
    assert_eq!(rt.state.pull_requests[0].state, PrState::Open);
    click(&mut rt, "auto-merge");
    assert!(shows(&rt, "1 requirement unmet"));
    click(&mut rt, "auto/disable");
    assert!(rt.find("prs/auto/indicator/1482").is_none());
    click(&mut rt, "row/1479");
    click(&mut rt, "auto-merge");
    assert!(shows(&rt, "No score"));
    assert!(shows(&rt, "Checks failed"));
    click(&mut rt, "auto/greptile/minus");
    click(&mut rt, "auto/rabbit");
    click(&mut rt, "auto/approval");
    assert!(shows(&rt, "0 of 3 ready to merge"));
    click(&mut rt, "auto/confirm");
    assert_eq!(rt.state.pull_requests[1].state, PrState::Open);
}

#[test]
fn custom_rules_are_shared_but_sample_outcomes_belong_to_individual_prs() {
    let mut rt = open(1471);
    assert!(shows(&rt, "1 of 4 ready to merge"));
    click(&mut rt, "auto/custom");
    click(&mut rt, "auto/input");
    type_text(&mut rt, "No API breakage");
    click(&mut rt, "auto/add");
    assert!(shows(&rt, "No API breakage"));
    assert!(shows(&rt, "1 requirement unmet"));
    click(&mut rt, "auto/custom/0/fail");
    click(&mut rt, "auto/confirm");
    assert!(rt.find("prs/auto/indicator/1471").is_some());
    click(&mut rt, "row/1482");
    click(&mut rt, "auto-merge");
    click(&mut rt, "auto/custom");
    assert!(shows(&rt, "No API breakage"));
    click(&mut rt, "auto/custom/0/pass");
    assert!(shows(&rt, "0 of 4 ready to merge"));
    click(&mut rt, "auto/preview/1471");
    assert!(shows(&rt, "Preview #1471"));
    click(&mut rt, "auto/cancel");
    click(&mut rt, "row/1471");
    click(&mut rt, "auto-merge");
    click(&mut rt, "auto/custom");
    assert!(shows(&rt, "No API breakage"));
    click(&mut rt, "auto/custom/0/pass");
    assert!(shows(&rt, "Ready to merge"));
    click(&mut rt, "auto/custom/0/edit");
    click(&mut rt, "auto/input");
    type_text(&mut rt, " today");
    click(&mut rt, "auto/add");
    assert!(shows(&rt, "1 requirement unmet"));
    click(&mut rt, "auto/custom/0/remove");
    click(&mut rt, "auto/sample/1");
    assert!(shows(&rt, "1 requirement unmet"));
    click(&mut rt, "auto/custom/0/pass");
    assert!(shows(&rt, "1 of 4 ready to merge"));
    click(&mut rt, "auto/confirm");
    assert_eq!(
        rt.state.pull_requests.iter().find(|p| p.number == 1471).unwrap().state,
        PrState::Merged
    );
    assert!(rt.state.github.live.is_none());
}

#[test]
fn waiting_demo_can_finish_when_the_review_is_approved() {
    let mut rt = open(1482);
    click(&mut rt, "auto/doors");
    click(&mut rt, "auto/confirm");
    assert_eq!(rt.state.pull_requests[0].state, PrState::Open);
    click(&mut rt, "submit-review");
    assert_eq!(rt.state.pull_requests[0].state, PrState::Merged);
}

#[test]
fn one_policy_applies_across_filters_and_to_later_pull_requests() {
    let mut rt = app();
    queue_click(&mut rt, "sidebar/prs");
    rt.click("prs/filter/requests");
    run(&mut rt, 0.2);
    assert!(rt.find("prs/row/1471").is_none());
    click(&mut rt, "auto-merge");
    assert!(rt.find("prs/auto/preview/1471").is_some());
    click(&mut rt, "auto/confirm");
    let state = |rt: &Runtime<State>, n| rt.state.pull_requests.iter().find(|p| p.number == n).unwrap().state;
    assert_eq!(state(&rt, 1471), PrState::Merged);
    assert_eq!(state(&rt, 1475), PrState::Draft);
    assert_eq!(state(&rt, 1479), PrState::Open);
    assert!(rt.find("prs/auto/indicator/1479").is_some());
    click(&mut rt, "auto-merge");
    for key in ["doors", "greptile", "rabbit", "approval"] {
        click(&mut rt, &format!("auto/{key}"));
    }
    click(&mut rt, "auto/confirm");
    assert_eq!(state(&rt, 1482), PrState::Merged);
    rt.update(|s, _| {
        let mut p = s.pull_requests[0].clone();
        p.number = 1500;
        p.state = PrState::Open;
        p.checks = crate::state::ChecksState::Pending;
        s.pull_requests.push(p);
    });
    run(&mut rt, 0.2);
    assert_eq!(state(&rt, 1500), PrState::Open);
    rt.update(|s, _| s.pull_requests.last_mut().unwrap().checks = crate::state::ChecksState::Passing);
    run(&mut rt, 0.2);
    assert_eq!(state(&rt, 1500), PrState::Merged);
    click(&mut rt, "auto-merge");
    click(&mut rt, "auto/disable");
    rt.update(|s, _| s.pull_requests.iter_mut().find(|p| p.number == 1479).unwrap().checks = crate::state::ChecksState::Passing);
    run(&mut rt, 0.2);
    assert_eq!(state(&rt, 1479), PrState::Open);
}

fn queue_click(rt: &mut Runtime<State>, key: &str) {
    rt.click(key);
    run(rt, 0.2);
}

#[test]
fn empty_inbox_search_still_shows_open_prs_and_drafts_in_the_queue() {
    let mut rt = app();
    rt.update(|s, _| {
        s.pull_requests[1].state = PrState::Closed;
        s.pull_requests[3].state = PrState::Merged;
    });
    queue_click(&mut rt, "sidebar/prs");
    queue_click(&mut rt, "prs/search");
    type_text(&mut rt, "#9999");
    assert!(shows(&rt, "No matching pull requests"));
    queue_click(&mut rt, "sidebar/auto-merge");
    for pr in &rt.state.pull_requests {
        assert_eq!(
            rt.find(&format!("queue/row/{}", pr.number)).is_some(),
            matches!(pr.state, PrState::Open | PrState::Draft),
            "PR #{}",
            pr.number,
        );
    }
    assert!(shows(&rt, "Awaiting approval"));
}

#[test]
fn queue_shows_every_pr_and_all_blockers_across_layouts() {
    let mut rt = app();
    rt.set_viewport((960., 600.), 1.);
    for layout in crate::state::Layout::ALL {
        rt.update(|s, _| s.settings.layout = layout);
        run(&mut rt, 0.12);
        if layout == crate::state::Layout::Sidebar {
            queue_click(&mut rt, "sidebar/prs");
            queue_click(&mut rt, "prs/filter/requests");
        } else {
            queue_click(&mut rt, "sidebar/review-requests");
        }
        queue_click(&mut rt, "prs/search");
        type_text(&mut rt, "#1482");
        queue_click(&mut rt, "sidebar/auto-merge");
        assert_eq!(rt.state.route, Route::AutoMerge);
        for n in [1482, 1479, 1475, 1471] {
            assert!(rt.find(&format!("queue/row/{n}")).is_some());
        }
        assert!(shows(&rt, "One-way change") && shows(&rt, "Awaiting approval"));
        assert!(shows(&rt, "Checks failed") && shows(&rt, "Greptile · 3/5 (min 4/5)"));
        assert!(shows(&rt, "All requirements passed"));
        queue_click(&mut rt, "queue/filter/draft");
        assert!(rt.find("queue/row/1475").is_some() && rt.find("queue/row/1471").is_none());
        queue_click(&mut rt, "queue/filter/ready");
        assert!(rt.find("queue/row/1471").is_some() && rt.find("queue/row/1475").is_none());
        queue_click(&mut rt, "queue/filter/blocked");
        assert!(rt.find("queue/row/1471").is_none());
        queue_click(&mut rt, "queue/row/1479");
        assert!(rt.find("queue/details/1479").is_some());
        assert!(shows(&rt, "Two-way change"));
        queue_click(&mut rt, "queue/open/1479");
        assert_eq!(rt.state.route, Route::PullRequests(PrFilter::All));
        assert_eq!(rt.state.selected_pr, Some(1479));
        assert!(rt.find("prs/row/1479").is_some());
    }
}

#[test]
fn queue_respects_custom_rules_and_refreshes_after_a_demo_merge() {
    let mut rt = app();
    rt.update(|s, _| {
        s.sidebar_visible = false;
        s.navigate(Route::PullRequests(PrFilter::All));
    });
    run(&mut rt, 0.2);
    queue_click(&mut rt, "sidebar/auto-merge");
    queue_click(&mut rt, "queue/row/1471");
    click(&mut rt, "auto-merge");
    assert!(shows(&rt, "Preview #1471"));
    click(&mut rt, "auto/custom");
    click(&mut rt, "auto/sample/1");
    click(&mut rt, "auto/custom/0/fail");
    click(&mut rt, "auto/confirm");
    assert!(shows(&rt, "Failed · Test coverage is at least 90%"));
    assert!(shows(&rt, "Waiting · Test coverage is at least 90%"));
    click(&mut rt, "auto-merge");
    click(&mut rt, "auto/custom");
    click(&mut rt, "auto/custom/0/pass");
    click(&mut rt, "auto/confirm");
    assert_eq!(rt.state.pull_requests[3].state, PrState::Merged);
    assert!(rt.find("queue/row/1471").is_none());
    queue_click(&mut rt, "queue/filter/ready");
    assert!(shows(&rt, "No matching pull requests"));
    rt.update(|s, _| s.pull_requests.clear());
    run(&mut rt, 0.2);
    assert!(shows(&rt, "No open pull requests"));
}
