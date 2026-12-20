use super::*;
use serde_json::json;

#[test]
fn rest_reviews_comments_and_labels_fill_what_graphql_fills() {
    let entries = [
        json!({"user": {"login": "bob", "type": "User"}, "state": "CHANGES_REQUESTED", "body": "No",
            "commit_id": "aaa111", "submitted_at": "2026-12-01T10:00:00Z"}),
        json!({"user": {"login": "kk", "type": "User"}, "state": "PENDING"}),
        json!({"user": null, "state": "APPROVED"}),
        json!({"user": {"login": "bob", "type": "User"}, "state": "COMMENTED"}),
        json!({"user": {"login": "coderabbitai[bot]", "type": "Bot"}, "state": "COMMENTED"}),
    ];
    assert_eq!(reviewers(&entries), ["bob", "kk"]);
    let reviews = reviews(&entries, &HashMap::from([("bob".to_owned(), true)]));
    assert_eq!(reviews.len(), 4, "pending left out");
    assert_eq!(
        (
            reviews[0].author.as_str(),
            reviews[0].state,
            reviews[0].can_write,
            reviews[0].commit.as_str(),
            reviews[0].submitted_at
        ),
        (
            "bob",
            ReviewState::ChangesRequested,
            true,
            "aaa111",
            1_796_119_200
        )
    );
    assert_eq!(
        (reviews[1].author.as_str(), reviews[1].can_write),
        ("ghost", false)
    );
    assert!(can_push(
        &json!({"permission": "write", "role_name": "write"})
    ));
    assert!(can_push(&json!({"permission": "admin"})));
    assert!(can_push(
        &json!({"permission": "write", "role_name": "maintain"})
    ));
    assert!(!can_push(
        &json!({"permission": "read", "role_name": "triage"})
    ));
    assert!(!can_push(&json!({})));
    let comments = comments(&[
        json!({"user": {"login": "greptile", "type": "Bot"}, "body": "4/5",
        "created_at": "2026-12-01T10:00:00Z", "updated_at": null}),
    ]);
    assert_eq!(
        (comments[0].author.as_str(), comments[0].updated_at),
        ("greptile[bot]", 1_796_119_200)
    );
    assert_eq!(
        labels(&[json!({"name": "a"}), json!({"name": ""}), json!({})]),
        ["a"]
    );
}

#[test]
fn rest_checks_carry_suite_required_and_the_apps_report_text() {
    let required = HashSet::from([(CheckKind::Run, "ci".to_owned())]);
    let runs = [
        json!({"id": 1, "name": "ci", "status": "completed", "conclusion": "stale", "app": {"id": 3, "slug": "gha"},
            "check_suite": {"id": 4}, "completed_at": "2026-12-01T10:00:00Z"}),
        json!({"id": 2, "name": "Slice merge", "status": "in_progress", "app": {"id": 5, "slug": "slice-merge-kk"},
            "check_suite": {"id": 6}, "started_at": "2026-12-01T10:00:00Z", "output": {"text": "report"}}),
        json!({"id": 3, "name": "Slice merge", "status": "completed", "conclusion": "success", "app": null}),
    ];
    let (checks, app_runs) = check_runs(&runs, "aaa111", &required);
    assert_eq!(
        (
            checks[0].state,
            checks[0].required,
            checks[0].suite.as_str()
        ),
        (CheckState::Failed, true, "3/4"),
        "an unknown conclusion fails, as the App reads it"
    );
    assert_eq!(
        (checks[1].state, checks[1].suite.as_str()),
        (CheckState::Pending, "5/6")
    );
    assert_eq!(checks[2].suite, "");
    assert_eq!(
        app_runs,
        [AppRun {
            slug: "slice-merge-kk".into(),
            id: 2,
            text: Some("report".into()),
            version: String::new(),
        }],
        "a run with no App is no App's report"
    );
    let statuses = statuses(
        &[
            json!({"context": "d", "state": "error", "updated_at": "2026-12-01T10:00:00Z", "creator": null}),
            json!({"context": "d", "state": "success"}),
            json!({"context": "e", "state": "pending", "creator": {"login": "kk", "type": "User"}}),
        ],
        "aaa111",
        &required,
    );
    assert_eq!(statuses.len(), 2, "each context's newest");
    assert_eq!(
        (statuses[0].state, statuses[0].poster.clone()),
        (CheckState::Failed, None)
    );
    assert_eq!(statuses[1].poster.as_ref().unwrap().login, "kk");
}
