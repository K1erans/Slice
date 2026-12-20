use super::*;

fn waiting(text: &str) -> Reason {
    Reason::waiting(Id::RequiredChecks, text, text)
}

fn blocked(text: &str) -> Reason {
    Reason::blocked(Id::Mergeable, text, text)
}

#[test]
fn no_reasons_is_ready() {
    assert_eq!(Verdict::from_reasons(vec![]), Verdict::Ready);
    assert_eq!(Verdict::Ready.reasons(), &[]);
}

#[test]
fn only_waiting_reasons_wait_in_the_order_given() {
    let verdict = Verdict::from_reasons(vec![waiting("b"), waiting("a")]);
    assert_eq!(verdict, Verdict::Waiting(vec![waiting("b"), waiting("a")]));
}

#[test]
fn one_blocking_reason_blocks_and_lists_every_reason_blocked_first() {
    let verdict = Verdict::from_reasons(vec![
        waiting("w1"),
        blocked("b1"),
        waiting("w2"),
        blocked("b2"),
    ]);
    assert_eq!(
        verdict,
        Verdict::Blocked(vec![
            blocked("b1"),
            blocked("b2"),
            waiting("w1"),
            waiting("w2")
        ])
    );
}

#[test]
fn duplicate_reasons_are_all_kept() {
    let verdict = Verdict::from_reasons(vec![blocked("same"), blocked("same")]);
    assert_eq!(verdict.reasons().len(), 2);
}

#[test]
fn rank_orders_ready_waiting_blocked() {
    assert!(Verdict::Ready.rank() < Verdict::Waiting(vec![]).rank());
    assert!(Verdict::Waiting(vec![]).rank() < Verdict::Blocked(vec![]).rank());
}
