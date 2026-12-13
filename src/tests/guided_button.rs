use super::*;
use crate::views::review::{
    self,
    frame::{self, Stop},
};

pub(super) fn shows(rt: &Runtime<State>, label: &str) -> bool {
    rt.elements().iter().any(|e| !e.exiting && e.text.as_deref() == Some(label))
}

#[test]
fn guide_resumes_the_same_chapter_and_step_after_a_pr_switch() {
    let mut rt = app();
    rt.click("sidebar/prs");
    run(&mut rt, 0.2);
    assert!(shows(&rt, "Start guided review"));
    rt.update(|s, _| {
        review::scene_ready_pr(s);
        frame::go(s, Stop::Card(1), frame::READ);
        s.route = Route::PullRequests(PrFilter::All);
    });
    run(&mut rt, 0.2);
    assert!(shows(&rt, "Resume review · 1/3"));
    rt.click("prs/row/1479");
    run(&mut rt, 0.2);
    assert!(shows(&rt, "Start guided review"));
    rt.click("prs/guided-review");
    run(&mut rt, 0.2);
    assert!(rt.find("sidebar").is_none());
    assert!(rt.find("prs/guided-review").is_none());
    rt.click("prs/back");
    run(&mut rt, 0.2);
    assert_eq!(rt.state.route, Route::PullRequests(PrFilter::All));
    assert!(rt.find("sidebar").is_some());
    rt.click("prs/row/1482");
    run(&mut rt, 0.2);
    assert!(shows(&rt, "Resume review · 1/3"));
    ctrl(&mut rt, 'r', false);
    assert_eq!(rt.state.review_ui.frame.stop, Stop::Card(1));
    assert_eq!(rt.state.review_ui.frame.acts[&1], frame::READ);
    assert_eq!(review::active_chapter(&rt.state), 1);
}

#[test]
fn a_changed_patch_takes_precedence_over_a_completed_guide() {
    let mut rt = app();
    rt.set_viewport((960.0, 600.0), 1.0);
    rt.update(|s, _| {
        review::scene_ready_pr(s);
        s.review.as_mut().unwrap().reviewed.fill(true);
        s.open_pull_request(1482);
    });
    run(&mut rt, 0.2);
    assert!(shows(&rt, "Review complete"));
    rt.update(|s, _| s.review.as_mut().unwrap().files[0].blob = Some("old revision".into()));
    run(&mut rt, 0.2);
    assert!(shows(&rt, "Review new changes"));
    rt.click("prs/guided-review");
    run(&mut rt, 0.2);
    let review = rt.state.review.as_ref().unwrap();
    assert!(matches!(review.status, crate::guide::ReviewStatus::Generating { .. }));
    assert_ne!(review.files[0].blob.as_deref(), Some("old revision"));
}

#[test]
fn grouped_sidebar_keeps_tools_and_review_filters_with_their_parent() {
    let mut rt = app();
    rt.set_viewport((960.0, 600.0), 1.0);
    run(&mut rt, 0.2);
    for key in ["changes", "history", "branches", "more", "prs", "auto-merge"] {
        assert!(rt.find(&format!("sidebar/{key}")).is_some());
    }
    for key in [
        "review-requests",
        "my-prs",
        "pending-reviews",
        "stashes",
        "tags",
        "api-bot",
        "autowiki",
    ] {
        assert!(rt.find(&format!("sidebar/{key}")).is_none());
    }
    rt.click("sidebar/more");
    run(&mut rt, 0.2);
    for key in ["stashes", "tags", "api-bot", "autowiki"] {
        assert!(rt.find(&format!("sidebar/{key}")).is_some());
    }
    rt.click("sidebar/more");
    run(&mut rt, 0.2);
    assert!(rt.find("sidebar/tools").is_none());
    rt.click("sidebar/prs");
    run(&mut rt, 0.2);
    assert!(rt.find("prs/filters").is_some());
    assert!(shows(&rt, "Diff"));
    assert!(rt.find("prs/guided-review").is_some());
}

#[test]
fn sidebar_review_picker_opens_the_diff_for_the_chosen_pr() {
    let mut rt = app();
    for key in [
        "sidebar/appearance",
        "settings/appearance/review/segment1",
        "settings/done",
        "sidebar/review",
    ] {
        rt.click(key);
        run(&mut rt, 0.2);
    }
    assert!(rt.find("review/start-local").is_some());
    assert!(rt.find("review/start-branch").is_some());
    rt.click("review/recent/1479");
    run(&mut rt, 0.2);
    rt.click("prs/files");
    run(&mut rt, 0.2);
    assert_eq!(rt.state.selected_pr, Some(1479));
    assert!(rt.find("prs/1479/file/0/card").is_some());
}

#[test]
fn paired_review_keeps_the_diff_and_chapter_steps_on_the_same_pr() {
    let mut rt = app();
    rt.update(|s, _| {
        review::scene_ready_pr(s);
        frame::go(s, Stop::Card(1), frame::READ);
        s.open_pull_request(1482);
    });
    run(&mut rt, 0.2);
    rt.click("prs/files");
    run(&mut rt, 0.2);
    assert!(rt.find("prs/1482/file/0/card").is_some());
    rt.click("prs/guided-review");
    run(&mut rt, 0.2);
    assert!(rt.find("prs/guide-tab").is_some());
    assert!(rt.find("review/left").is_some());
    assert!(rt.find("review/full-diff").is_some());
    let chapter = frame::current(&rt.state);
    for key in ["review/work-mode/segment1", "prs/files", "prs/guided-review"] {
        rt.click(key);
        run(&mut rt, 0.2);
    }
    assert_eq!(rt.state.selected_pr, Some(1482));
    assert_eq!(frame::current(&rt.state), chapter);
    assert!(rt.find("review/work").is_some());
    rt.click("review/work-mode/segment0");
    run(&mut rt, 0.2);
    assert!(rt.find("review/full-diff").is_some());
    rt.set_viewport((960.0, 600.0), 1.0);
    run(&mut rt, 0.2);
    assert!(rt.find("review/work-mode").is_none());
    assert!(rt.find("prs/files").is_some());
    rt.click("prs/files");
    run(&mut rt, 0.2);
    assert!(rt.find("prs/1482/file/0/card").is_some());
    assert!(shows(&rt, "Resume review · 1/3"));
    rt.click("prs/guided-review");
    run(&mut rt, 0.2);
    assert_eq!(rt.state.selected_pr, Some(1482));
    assert_eq!(frame::current(&rt.state), (Stop::Card(1), frame::READ));
    assert!(rt.find("prs/guide-tab").is_some());
    rt.set_viewport((1360.0, 820.0), 1.0);
    run(&mut rt, 0.2);
    assert!(rt.find("review/full-diff").is_some());
    assert_eq!(frame::current(&rt.state), chapter);
}

#[test]
fn side_by_side_shows_all_files_and_preserves_chapter_across_views() {
    let mut rt = app();
    rt.update(|s, _| {
        s.settings.review_layout = crate::state::ReviewLayout::SideBySide;
        review::scene_ready_pr(s);
        s.open_pull_request(1482);
    });
    run(&mut rt, 0.2);
    rt.click("prs/guided-review");
    run(&mut rt, 0.2);
    assert!(rt.find("review/full-diff").is_some());
    assert!(rt.find("review/left").is_some());
    for i in 0..rt.state.pull_requests[0].files.len() {
        assert!(rt.find(&format!("review/file/{i}/header")).is_some());
    }
    rt.click("review/bar/next");
    run(&mut rt, 0.2);
    rt.update(|s, _| frame::go(s, Stop::Card(1), frame::UNDERSTAND));
    run(&mut rt, 0.2);
    rt.key(KeyEvent {
        key: Key::Right,
        mods: Mods::default(),
    });
    run(&mut rt, 0.2);
    let chapter = frame::current(&rt.state);
    assert_eq!(chapter.0, Stop::Card(2));
    rt.click("review/work-mode/segment1");
    run(&mut rt, 0.2);
    assert!(rt.find("review/work").is_some());
    rt.click("review/work-mode/segment0");
    run(&mut rt, 0.2);
    assert!(rt.find("review/full-diff").is_some());
    rt.click("prs/files");
    run(&mut rt, 0.2);
    assert!(rt.find("prs/1482/file/0/card").is_some());
    rt.click("prs/guided-review");
    run(&mut rt, 0.2);
    assert_eq!(frame::current(&rt.state), chapter);
    rt.set_viewport((960.0, 600.0), 1.0);
    run(&mut rt, 0.2);
    assert!(rt.find("review/full-diff").is_none());
    assert!(rt.find("prs/files").is_some());
}
