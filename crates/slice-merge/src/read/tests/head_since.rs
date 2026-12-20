use super::*;

fn force_push(at: &str, oid: &str) -> Value {
    json!({"createdAt": at, "afterCommit": {"oid": oid}})
}

#[test]
fn head_since_is_the_earliest_check_suite_without_a_force_push() {
    let mut p = pr(1);
    p.suites = json!({"total_count": 2, "check_suites": [
        {"id": 2, "created_at": "2026-12-19T05:00:00Z"},
        {"id": 1, "created_at": "2026-12-19T04:00:00Z"},
    ]});
    // A force push onto another commit says nothing about this head.
    p.graphql["timelineItems"] = json!({"nodes": [force_push("2026-12-19T09:00:00Z", "other")]});
    assert_eq!(
        read_one(p).snapshot.head_since,
        Some(time("2026-12-19T04:00:00Z"))
    );
}

#[test]
fn head_since_is_a_later_force_push_onto_the_head() {
    let mut p = pr(1);
    p.graphql["timelineItems"] = json!({"nodes": [
        force_push("2026-12-19T06:00:00Z", "h1"),
        force_push("2026-12-19T07:00:00Z", "h1"),
        force_push("2026-12-19T08:00:00Z", "other"),
    ]});
    assert_eq!(
        read_one(p).snapshot.head_since,
        Some(time("2026-12-19T07:00:00Z"))
    );
}

#[test]
fn head_since_keeps_the_suite_when_it_is_later_than_the_force_push() {
    let mut p = pr(1);
    p.graphql["timelineItems"] = json!({"nodes": [force_push("2026-12-18T06:00:00Z", "h1")]});
    assert_eq!(read_one(p).snapshot.head_since, Some(time(SUITE_TIME)));
}

#[test]
fn head_since_is_unknown_with_neither() {
    let mut p = pr(1);
    p.suites = json!({"total_count": 0, "check_suites": []});
    assert_eq!(read_one(p).snapshot.head_since, None);
    let mut p = pr(1);
    p.suites = json!({"total_count": 0, "check_suites": []});
    p.graphql["timelineItems"] = json!({"nodes": [force_push("2026-12-19T06:00:00Z", "h1")]});
    assert_eq!(
        read_one(p).snapshot.head_since,
        Some(time("2026-12-19T06:00:00Z"))
    );
}
