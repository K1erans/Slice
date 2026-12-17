use super::{Seen, SeenPr, events, snapshot};
use crate::automations::Event::{self, *};
use crate::state::{PrState, PullRequest};

fn pr(number: u32, head: &str) -> PullRequest {
    let mut pr = crate::mock::pull_requests().remove(0);
    pr.number = number;
    pr.head_sha = head.into();
    pr.state = PrState::Open;
    pr.review_requested = false;
    pr
}

fn draft(mut pr: PullRequest) -> PullRequest {
    pr.state = PrState::Draft;
    pr
}

fn requested(mut pr: PullRequest) -> PullRequest {
    pr.review_requested = true;
    pr
}

fn seen(prs: &[PullRequest]) -> Seen {
    snapshot(None, prs)
}

#[test]
fn the_first_refresh_is_a_baseline_with_no_events() {
    let now = [requested(pr(1, "a")), pr(2, "b")];
    assert_eq!(events(None, &now), vec![]);
}

#[test]
fn a_new_pull_request_is_opened() {
    let before = seen(&[pr(1, "a")]);
    assert_eq!(
        events(Some(&before), &[pr(1, "a"), pr(2, "b")]),
        vec![(2, Opened)]
    );
}

#[test]
fn a_new_pull_request_asking_for_review_is_opened_and_requested() {
    let before = Seen::default();
    assert_eq!(
        events(Some(&before), &[requested(pr(7, "a"))]),
        vec![(7, Opened), (7, ReviewRequested)]
    );
}

#[test]
fn a_new_head_is_pushed() {
    let before = seen(&[pr(1, "a")]);
    assert_eq!(events(Some(&before), &[pr(1, "b")]), vec![(1, Pushed)]);
    assert_eq!(
        events(Some(&before), &[pr(1, "a")]),
        vec![],
        "nothing changed"
    );
}

#[test]
fn a_draft_marked_ready_is_ready_for_review() {
    let before = seen(&[draft(pr(1, "a"))]);
    assert_eq!(
        events(Some(&before), &[pr(1, "a")]),
        vec![(1, ReadyForReview)]
    );
    let before = seen(&[pr(1, "a")]);
    assert_eq!(
        events(Some(&before), &[draft(pr(1, "a"))]),
        vec![],
        "back to draft is no event"
    );
}

#[test]
fn a_new_review_request_is_requested() {
    let before = seen(&[pr(1, "a")]);
    assert_eq!(
        events(Some(&before), &[requested(pr(1, "a"))]),
        vec![(1, ReviewRequested)]
    );
    let before = seen(&[requested(pr(1, "a"))]);
    assert_eq!(events(Some(&before), &[requested(pr(1, "a"))]), vec![]);
    assert_eq!(
        events(Some(&before), &[pr(1, "a")]),
        vec![],
        "a withdrawn request is no event"
    );
}

#[test]
fn several_changes_on_one_pull_request_come_in_order() {
    let before = seen(&[draft(pr(1, "a"))]);
    assert_eq!(
        events(Some(&before), &[requested(pr(1, "b"))]),
        vec![(1, Pushed), (1, ReadyForReview), (1, ReviewRequested)]
    );
}

#[test]
fn a_pull_request_that_left_the_inbox_gives_nothing() {
    let before = seen(&[pr(1, "a"), pr(2, "b")]);
    assert_eq!(events(Some(&before), &[pr(2, "b")]), vec![]);
    assert_eq!(snapshot(Some(&before), &[pr(2, "b")]), seen(&[pr(2, "b")]));
}

#[test]
fn an_unknown_head_gives_nothing_and_keeps_the_old_entry() {
    let before = seen(&[pr(1, "a")]);
    let now = [requested(draft(pr(1, ""))), pr(2, "")];
    assert_eq!(events(Some(&before), &now), vec![]);
    let after = snapshot(Some(&before), &now);
    assert_eq!(
        after, before,
        "1 keeps its entry; 2 waits until its head is known"
    );
    assert_eq!(snapshot(None, &[pr(3, "")]), Seen::default());
}

#[test]
fn pull_requests_come_in_number_order() {
    let before = seen(&[pr(5, "a"), pr(9, "a")]);
    let now = [pr(9, "b"), pr(12, "c"), pr(5, "b"), pr(3, "d")];
    let got: Vec<(u32, Event)> = events(Some(&before), &now);
    assert_eq!(
        got,
        vec![(3, Opened), (5, Pushed), (9, Pushed), (12, Opened)]
    );
}

#[test]
fn the_snapshot_records_head_draft_and_request() {
    let s = snapshot(None, &[requested(draft(pr(4, "x")))]);
    assert_eq!(
        s.prs.get(&4),
        Some(&SeenPr {
            head: "x".into(),
            draft: true,
            requested: true
        })
    );
}
