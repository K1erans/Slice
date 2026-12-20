use super::*;

#[test]
fn reviews_keep_their_commit_skip_pending_and_know_write_access() {
    let mut p = pr(1);
    p.reviews = json!([
        {"id": 11, "user": {"login": "bob"}, "state": "APPROVED", "commit_id": "old",
         "body": "lgtm", "submitted_at": "2026-12-18T10:00:00Z"},
        {"id": 12, "user": {"login": "cat"}, "state": "DISMISSED", "commit_id": "h1",
         "body": "", "submitted_at": "2026-12-18T11:00:00Z"},
        {"id": 13, "user": {"login": "dan"}, "state": "PENDING", "commit_id": "h1", "body": ""},
        {"id": 14, "user": {"login": "eve"}, "state": "CHANGES_REQUESTED", "commit_id": null,
         "body": "no", "submitted_at": "2026-12-18T12:00:00Z"},
        {"id": 15, "user": {"login": "fay"}, "state": "COMMENTED", "commit_id": "h1",
         "body": "hm", "submitted_at": "2026-12-18T13:00:00Z"},
    ]);
    p.graphql["reviewDecision"] = json!("CHANGES_REQUESTED");
    p.graphql["reviews"] = json!({"nodes": [
        {"databaseId": 11, "authorCanPushToRepository": true},
        {"databaseId": 14, "authorCanPushToRepository": false},
        {"databaseId": 15, "authorCanPushToRepository": true},
    ]});
    let s = read_one(p).snapshot;
    assert_eq!(s.review_decision, Some(ReviewDecision::ChangesRequested));
    let review = |author: &str, state, commit: &str, body: &str, can_write, at| Review {
        author: author.into(),
        state,
        commit: commit.into(),
        body: body.into(),
        can_write,
        submitted_at: time(at),
    };
    assert_eq!(
        s.reviews,
        vec![
            review(
                "bob",
                ReviewState::Approved,
                "old",
                "lgtm",
                true,
                "2026-12-18T10:00:00Z"
            ),
            // Absent from GraphQL's list: no write access known.
            review(
                "cat",
                ReviewState::Dismissed,
                "h1",
                "",
                false,
                "2026-12-18T11:00:00Z"
            ),
            review(
                "eve",
                ReviewState::ChangesRequested,
                "",
                "no",
                false,
                "2026-12-18T12:00:00Z"
            ),
            review(
                "fay",
                ReviewState::Commented,
                "h1",
                "hm",
                true,
                "2026-12-18T13:00:00Z"
            ),
        ]
    );
}

#[test]
fn each_review_decision_maps() {
    for (text, want) in [
        ("APPROVED", Some(ReviewDecision::Approved)),
        ("CHANGES_REQUESTED", Some(ReviewDecision::ChangesRequested)),
        ("REVIEW_REQUIRED", Some(ReviewDecision::ReviewRequired)),
    ] {
        let mut p = pr(1);
        p.graphql["reviewDecision"] = json!(text);
        assert_eq!(read_one(p).snapshot.review_decision, want, "{text}");
    }
}

#[test]
fn unresolved_threads_are_counted_and_unknown_past_the_first_page() {
    let threads = |resolved: &[bool], more: bool| {
        let nodes: Vec<Value> = resolved.iter().map(|r| json!({"isResolved": r})).collect();
        json!({"nodes": nodes, "pageInfo": {"hasNextPage": more}})
    };
    for (resolved, more, want) in [
        (&[true, false, false][..], false, Some(2)),
        (&[true, true][..], true, None),
        (&[true, false][..], true, Some(1)),
    ] {
        let mut p = pr(1);
        p.graphql["reviewThreads"] = threads(resolved, more);
        assert_eq!(read_one(p).snapshot.unresolved_threads, want);
    }
}

fn approval(id: u64, login: &str) -> Value {
    json!({"id": id, "user": {"login": login}, "state": "APPROVED", "commit_id": "h1", "body": "",
        "submitted_at": "2026-12-18T10:00:00Z"})
}

/// pr(1) with 100 bot comments GraphQL knows about, then `later` reviews it doesn't.
fn busy(later: Vec<Value>) -> Pr {
    let mut p = pr(1);
    let mut reviews: Vec<Value> = (0..100)
        .map(|i| {
            json!({"id": i, "user": {"login": "bot[bot]"}, "state": "COMMENTED", "commit_id": "h1",
            "body": "", "submitted_at": "2026-12-18T09:00:00Z"})
        })
        .collect();
    reviews.extend(later);
    p.reviews = Value::Array(reviews);
    let nodes: Vec<Value> = (0..100)
        .map(|i| json!({"databaseId": i, "authorCanPushToRepository": false}))
        .collect();
    p.graphql["reviews"] = json!({ "nodes": nodes });
    p
}

#[test]
fn an_approver_past_graphqls_first_hundred_reviews_has_their_write_access_looked_up() {
    let p = busy(vec![
        approval(101, "carl"),
        approval(102, "dora"),
        approval(103, "erin"),
        approval(104, "carl"),
        approval(105, "fred"),
    ]);
    let fake = FakeGithub::start();
    serve(&fake, Some(VALID_RULES), &[p]);
    let role = |permission: &str, role: &str| json!({"permission": permission, "role_name": role});
    let at = |login: &str| format!("/repos/o/r/collaborators/{login}/permission");
    fake.route("GET", &at("carl"), 200, role("write", "write"));
    fake.route("GET", &at("dora"), 200, role("read", "triage"));
    fake.route("GET", &at("erin"), 200, role("write", "maintain"));
    // fred: not a collaborator (404).
    let read = read_all(&fake);
    assert!(read.errors.is_empty(), "{:?}", read.errors);
    let can_write: Vec<(String, bool)> = read.prs[0]
        .snapshot
        .reviews
        .iter()
        .skip(100)
        .map(|r| (r.author.clone(), r.can_write))
        .collect();
    assert_eq!(
        can_write,
        vec![
            ("carl".into(), true),
            ("dora".into(), false),
            ("erin".into(), true),
            ("carl".into(), true),
            ("fred".into(), false),
        ]
    );
    // Once per login, and never for a review GraphQL answered for.
    assert_eq!(fake.requests_to("GET", &at("carl")).len(), 1);
    assert!(fake.requests_to("GET", &at("bot%5Bbot%5D")).is_empty());
}

#[test]
fn an_approvers_role_that_cant_be_read_leaves_the_pull_request_out() {
    let fake = FakeGithub::start();
    serve(
        &fake,
        Some(VALID_RULES),
        &[busy(vec![approval(101, "carl")])],
    );
    fake.route(
        "GET",
        "/repos/o/r/collaborators/carl/permission",
        500,
        json!({"message": "boom"}),
    );
    let read = read_all(&fake);
    assert!(read.prs.is_empty());
    assert_eq!(read.errors.len(), 1, "{:?}", read.errors);
}
