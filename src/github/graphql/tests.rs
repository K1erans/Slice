//! The GraphQL boundary: replies GitHub may send, mapped to Slice's types.
use super::*;

fn pr(extra: Value) -> Value {
    let mut v = json!({
        "number": 7, "title": "Fix", "body": null, "createdAt": "2026-12-01T10:00:00Z",
        "state": "OPEN", "isDraft": false, "isCrossRepository": false,
        "headRefName": "fix", "headRefOid": "abc", "baseRefName": "main",
        "additions": 3, "deletions": 1, "author": {"login": "sam"},
        "reviewRequests": {"nodes": [{"requestedReviewer": {"__typename": "User", "login": "Tester"}}]},
    });
    for (k, val) in extra.as_object().unwrap() {
        v[k] = val.clone();
    }
    v
}

fn listed(extra: Value) -> PullRequest {
    let data = json!({"repository": {"pullRequests": {"nodes": [pr(extra)]}}});
    list(&data, "tester").unwrap().remove(0)
}

fn detailed(extra: Value) -> PullRequest {
    let data = json!({"repository": {"pullRequest": pr(extra)}});
    detail(&data, "tester", 7).unwrap().0
}

fn rolled(state: Value) -> Value {
    json!({"nodes": [{"commit": {"statusCheckRollup": state}}]})
}

#[test]
fn a_list_entry_maps_the_summary_with_real_stats() {
    let p = listed(json!({}));
    assert_eq!(
        (p.number, p.title.as_str(), p.author.as_str()),
        (7, "Fix", "sam")
    );
    assert_eq!((p.additions, p.deletions), (3, 1));
    assert_eq!(
        (p.head.as_str(), p.head_ref.as_str(), p.fork),
        ("fix", "fix", false)
    );
    assert!(p.review_requested && !p.mine);
    assert!(
        p.age.ends_with(" ago"),
        "a relative age, not a date: {}",
        p.age
    );
    assert_eq!(p.state, PrState::Open);
    let r = p.readiness.unwrap();
    assert_eq!((r.status, r.decision), (MergeStatus::Unknown, None));
    assert!(r.approved_by.is_empty() && p.check_runs.is_empty() && p.threads.is_empty());
}

#[test]
fn missing_fields_fail_or_fall_back() {
    let data = json!({"repository": {"pullRequests": {"nodes": [{"number": 1}]}}});
    assert!(list(&data, "me").is_err());
    assert!(list(&json!({}), "me").is_err());
    let p = listed(json!({"author": null, "additions": null, "reviewRequests": null}));
    assert_eq!((p.author.as_str(), p.additions), ("ghost", 0));
    assert!(!p.review_requested);
}

#[test]
fn a_fork_keeps_owner_and_branch_apart() {
    let p = listed(json!({"isCrossRepository": true, "headRepositoryOwner": {"login": "kim"}}));
    assert_eq!(
        (p.head.as_str(), p.head_ref.as_str(), p.fork),
        ("kim:fix", "fix", true)
    );
}

#[test]
fn the_rollup_maps_to_list_checks() {
    for (state, checks) in [
        (json!({"state": "SUCCESS"}), ChecksState::Passing),
        (json!({"state": "FAILURE"}), ChecksState::Failing),
        (json!({"state": "ERROR"}), ChecksState::Failing),
        (json!({"state": "PENDING"}), ChecksState::Pending),
        (json!({"state": "EXPECTED"}), ChecksState::Pending),
        (json!({"state": "SOMETHING_NEW"}), ChecksState::Pending),
        (Value::Null, ChecksState::Unavailable),
    ] {
        assert_eq!(listed(json!({"commits": rolled(state)})).checks, checks);
    }
    assert_eq!(
        listed(json!({"commits": {"nodes": []}})).checks,
        ChecksState::Unavailable
    );
}

#[test]
fn merge_status_folds_hooks_and_conflicts_and_unknown_is_safe() {
    let status = |extra| listed(extra).readiness.unwrap().status;
    for (s, expected) in [
        ("CLEAN", MergeStatus::Clean),
        ("HAS_HOOKS", MergeStatus::Clean),
        ("UNSTABLE", MergeStatus::Unstable),
        ("BLOCKED", MergeStatus::Blocked),
        ("BEHIND", MergeStatus::Behind),
        ("DIRTY", MergeStatus::Dirty),
        ("DRAFT", MergeStatus::Draft),
        ("UNKNOWN", MergeStatus::Unknown),
        ("NEW_STATUS", MergeStatus::Unknown),
    ] {
        assert_eq!(status(json!({"mergeStateStatus": s})), expected, "{s}");
    }
    assert_eq!(
        status(json!({"mergeStateStatus": "CLEAN", "mergeable": "CONFLICTING"})),
        MergeStatus::Dirty
    );
    let decision = |d: &str| {
        listed(json!({"reviewDecision": d}))
            .readiness
            .unwrap()
            .decision
    };
    assert_eq!(decision("APPROVED"), Some(ReviewDecision::Approved));
    assert_eq!(
        decision("CHANGES_REQUESTED"),
        Some(ReviewDecision::ChangesRequested)
    );
    assert_eq!(
        decision("REVIEW_REQUIRED"),
        Some(ReviewDecision::ReviewRequired)
    );
    assert_eq!(decision("SOMETHING"), None);
}

#[test]
fn detail_states_include_closed_merged_and_draft() {
    assert_eq!(detailed(json!({"state": "MERGED"})).state, PrState::Merged);
    assert_eq!(
        detailed(json!({"state": "CLOSED", "isDraft": true})).state,
        PrState::Closed
    );
    assert_eq!(detailed(json!({"isDraft": true})).state, PrState::Draft);
    let data = json!({"repository": {"pullRequest": null}});
    assert!(detail(&data, "me", 7).unwrap_err().contains("#7"));
    let data = json!({"repository": {"pullRequest": pr(json!({}))}});
    assert!(
        detail(&data, "me", 8).is_err(),
        "a reply for another number"
    );
    let data = json!({"repository": {"pullRequest": pr(json!({"headRefOid": null}))}});
    assert!(detail(&data, "me", 7).is_err());
}

#[test]
fn detail_lists_each_check_and_drops_unsafe_links() {
    let contexts = json!({"state": "FAILURE", "contexts": {"nodes": [
        {"__typename": "CheckRun", "name": "build", "status": "COMPLETED", "conclusion": "SUCCESS",
         "detailsUrl": "https://github.com/o/r/runs/1", "isRequired": true},
        {"__typename": "CheckRun", "name": "lint\nx", "status": "COMPLETED", "conclusion": "FAILURE",
         "detailsUrl": "http://ci.example.org/2", "isRequired": false},
        {"__typename": "CheckRun", "name": "slow", "status": "IN_PROGRESS", "conclusion": null},
        {"__typename": "CheckRun", "name": "odd", "status": "COMPLETED", "conclusion": "NEW_THING"},
        {"__typename": "StatusContext", "context": "ci/legacy", "state": "ERROR",
         "targetUrl": "javascript:alert(1)", "isRequired": true},
        {"__typename": "StatusContext", "context": "deploy", "state": "EXPECTED", "targetUrl": null},
        {"__typename": "FutureCheck", "name": "x"},
        {"__typename": "CheckRun", "status": "COMPLETED"},
    ]}});
    let p = detailed(json!({"commits": rolled(contexts)}));
    assert_eq!(p.checks, ChecksState::Failing);
    let got: Vec<_> = p
        .check_runs
        .iter()
        .map(|c| (c.name.as_str(), c.state, c.required, c.url.as_deref()))
        .collect();
    assert_eq!(
        got,
        [
            (
                "build",
                ChecksState::Passing,
                true,
                Some("https://github.com/o/r/runs/1")
            ),
            ("lint x", ChecksState::Failing, false, None),
            ("slow", ChecksState::Pending, false, None),
            ("odd", ChecksState::Pending, false, None),
            ("ci/legacy", ChecksState::Failing, true, None),
            ("deploy", ChecksState::Pending, false, None),
        ]
    );
    let none = json!({"state": "SUCCESS", "contexts": {"nodes": []}});
    assert_eq!(
        detailed(json!({"commits": rolled(none)})).checks,
        ChecksState::Unavailable
    );
    assert_eq!(
        detailed(json!({"commits": rolled(Value::Null)})).checks,
        ChecksState::Unavailable
    );
}

#[test]
fn detail_reads_threads_with_bots_and_latest_verdicts() {
    let p = detailed(json!({
        "latestOpinionatedReviews": {"nodes": [
            {"author": {"login": "alex"}, "state": "APPROVED"},
            {"author": {"login": "kim"}, "state": "CHANGES_REQUESTED"},
            {"author": {"login": "lee"}, "state": "COMMENTED"},
        ]},
        "reviewThreads": {"nodes": [
            {"id": "T1", "isResolved": false, "isOutdated": true, "path": "a.rs", "line": null, "originalLine": 4,
             "comments": {"nodes": [
                {"author": {"__typename": "Bot", "login": "ci"}, "body": "hi", "createdAt": "2026-12-01T10:05:00Z", "diffHunk": "@@ -1 +1 @@"},
                {"author": {"__typename": "User", "login": "dependabot[bot]"}, "body": "b", "createdAt": "2026-12-01T10:06:00Z"},
                {"author": {"__typename": "User", "login": "alex"}, "body": "c", "createdAt": "x"},
                {"author": null, "body": "gone"},
             ]}},
            {"id": "T2", "isResolved": true, "path": "b.rs", "line": 9, "originalLine": 8, "comments": {"nodes": []}},
            {"isResolved": false, "path": "c.rs", "comments": {"nodes": []}},
            {"id": "T4", "comments": {"nodes": []}},
        ]},
    }));
    let r = p.readiness.unwrap();
    assert_eq!(
        (r.approved_by, r.changes_by),
        (vec!["alex".to_string()], vec!["kim".to_string()])
    );
    assert_eq!(
        p.threads.len(),
        2,
        "threads without an id or a path are dropped"
    );
    let t = &p.threads[0];
    assert_eq!(
        (t.id.as_str(), t.path.as_str(), t.line, t.original_line),
        ("T1", "a.rs", None, Some(4))
    );
    assert!(!t.resolved && t.outdated);
    assert_eq!(t.hunk, "@@ -1 +1 @@");
    let bots: Vec<_> = t
        .comments
        .iter()
        .map(|c| (c.author.as_str(), c.bot))
        .collect();
    assert_eq!(
        bots,
        [
            ("ci", true),
            ("dependabot[bot]", true),
            ("alex", false),
            ("ghost", false)
        ]
    );
    assert_eq!(t.comments[0].at, "2026-12-01T10:05:00Z");
    assert!(t.comments[0].age.ends_with(" ago"), "{}", t.comments[0].age);
    assert!(t.comments.iter().all(|c| c.location.is_none()));
    assert!(p.threads[1].resolved && p.threads[1].hunk.is_empty());
    assert_eq!(p.threads[1].line, Some(9));
}

#[test]
fn errors_and_empty_replies_are_reported() {
    assert_eq!(
        data(json!({"data": null, "errors": [{"message": "Could not resolve to a Repository"}]}))
            .unwrap_err(),
        "Could not resolve to a Repository"
    );
    assert!(data(json!({})).is_err());
    assert_eq!(data(json!({"data": {}})).unwrap(), json!({}));
}

#[test]
fn request_bodies_are_one_line_with_the_fragment() {
    let b = body(LIST, json!({"owner": "o", "name": "r"}));
    let q = b["query"].as_str().unwrap();
    assert!(q.starts_with("query PullRequests(") && q.contains("fragment Summary on PullRequest"));
    assert!(!q.contains('\n') && !q.contains("  "));
    let m = body(RESOLVE, json!({"thread": "T1"}));
    assert!(
        m["query"]
            .as_str()
            .unwrap()
            .starts_with("mutation Resolve($thread: ID!) { resolveReviewThread(")
    );
    assert!(!m["query"].as_str().unwrap().contains("fragment"));
}

/// GitHub works `mergeStateStatus` out per pull request, which makes the list slow.
#[test]
fn only_the_detail_asks_for_the_merge_state() {
    let asks = |query, field: &str| {
        let b = body(query, json!({}));
        b["query"].as_str().unwrap().split(' ').any(|w| w == field)
    };
    assert!(asks(LIST, "mergeable") && !asks(LIST, "mergeStateStatus"));
    assert!(asks(DETAIL, "mergeable") && asks(DETAIL, "mergeStateStatus"));
    // So a row never says it can merge.
    for (mergeable, status) in [
        ("MERGEABLE", MergeStatus::Unknown),
        ("UNKNOWN", MergeStatus::Unknown),
        ("CONFLICTING", MergeStatus::Dirty),
    ] {
        let row = listed(json!({"mergeable": mergeable}));
        assert_eq!(row.readiness.unwrap().status, status, "{mergeable}");
    }
}

#[test]
fn a_list_page_names_the_next_one_only_when_there_is_one() {
    let page =
        |info: Value| json!({"repository": {"pullRequests": {"pageInfo": info, "nodes": []}}});
    assert_eq!(
        next_page(&page(json!({"hasNextPage": true, "endCursor": "Y3Vy"}))),
        Some("Y3Vy".to_owned())
    );
    assert_eq!(
        next_page(&page(json!({"hasNextPage": false, "endCursor": "Y3Vy"}))),
        None
    );
    assert_eq!(
        next_page(&page(json!({"hasNextPage": true, "endCursor": null}))),
        None
    );
    assert_eq!(
        next_page(&page(json!({"hasNextPage": true, "endCursor": ""}))),
        None
    );
    assert_eq!(
        next_page(&json!({"repository": {"pullRequests": {"nodes": []}}})),
        None
    );
}

#[test]
fn only_gateway_timeouts_are_worth_a_second_read() {
    for e in [
        "gh: HTTP 502",
        "gh: HTTP 504",
        "unexpected end of JSON input",
    ] {
        assert!(transient(e), "{e}");
    }
    for e in [
        "gh: HTTP 401",
        "Could not resolve to a Repository",
        "GitHub account changed.",
    ] {
        assert!(!transient(e), "{e}");
    }
}
