use super::*;

#[test]
fn check_runs_map_their_state_poster_and_whether_they_are_required() {
    let run = |name: &str, status: &str, conclusion: Value, app: Value| {
        json!({
            "id": 1, "name": name, "head_sha": "h1", "status": status, "conclusion": conclusion,
            "started_at": "2026-12-19T01:00:00Z",
            "completed_at": if status == "completed" { json!("2026-12-19T01:05:00Z") } else { Value::Null },
            "output": {"title": format!("{name} title"), "summary": format!("{name} summary")},
            "app": app,
        })
    };
    let ci = json!({"slug": "ci"});
    let mut p = pr(1);
    p.runs = json!({"total_count": 11, "check_runs": [
        run("ok", "completed", json!("success"), ci.clone()),
        run("neutral", "completed", json!("neutral"), ci.clone()),
        run("skipped", "completed", json!("skipped"), ci.clone()),
        run("cancelled", "completed", json!("cancelled"), ci.clone()),
        run("failed", "completed", json!("failure"), ci.clone()),
        run("timed out", "completed", json!("timed_out"), ci.clone()),
        run("action", "completed", json!("action_required"), ci.clone()),
        run("queued", "queued", Value::Null, ci.clone()),
        run("running", "in_progress", Value::Null, ci.clone()),
        run("waiting", "waiting", Value::Null, ci.clone()),
        run("no app", "completed", json!("success"), Value::Null),
    ]});
    p.rollup = json!({"contexts": {"nodes": [
        {"__typename": "CheckRun", "name": "ok", "isRequired": true},
        {"__typename": "CheckRun", "name": "failed", "isRequired": false},
        {"__typename": "StatusContext", "context": "running", "isRequired": true},
    ]}});
    let checks = read_one(p).snapshot.checks;
    let by_name: HashMap<&str, &CommitCheck> =
        checks.iter().map(|c| (c.name.as_str(), c)).collect();
    assert_eq!(checks.len(), 11);
    for (name, state) in [
        ("ok", CheckState::Passed),
        ("neutral", CheckState::Passed),
        ("skipped", CheckState::Passed),
        ("cancelled", CheckState::Cancelled),
        ("failed", CheckState::Failed),
        ("timed out", CheckState::Failed),
        ("action", CheckState::Failed),
        ("queued", CheckState::Pending),
        ("running", CheckState::Pending),
        ("waiting", CheckState::Pending),
    ] {
        assert_eq!(by_name[name].state, state, "{name}");
    }
    assert_eq!(
        *by_name["ok"],
        CommitCheck {
            name: "ok".into(),
            kind: CheckKind::Run,
            state: CheckState::Passed,
            required: true,
            commit: "h1".into(),
            poster: Some(Poster {
                login: "ci[bot]".into(),
                maintainer: false
            }),
            description: "ok title".into(),
            summary: "ok summary".into(),
            updated_at: time("2026-12-19T01:05:00Z"),
            suite: String::new(),
        }
    );
    assert!(!by_name["failed"].required);
    // A status context's requirement doesn't carry over to a check run of the same name.
    assert!(!by_name["running"].required);
    assert_eq!(by_name["running"].updated_at, time("2026-12-19T01:00:00Z"));
    assert_eq!(by_name["no app"].poster, None);
}

#[test]
fn a_status_keeps_only_its_newest_report_and_its_own_requirement() {
    let mut p = pr(1);
    // GitHub lists statuses newest first.
    p.statuses = json!([
        {"context": "ci", "state": "success", "description": "Built", "creator": {"login": "ci-bot"},
         "updated_at": "2026-12-19T02:00:00Z"},
        {"context": "lint", "state": "error", "description": null, "creator": {"login": "ci-bot"},
         "updated_at": "2026-12-19T01:30:00Z"},
        {"context": "deploy", "state": "pending", "description": "", "creator": null,
         "updated_at": "2026-12-19T01:20:00Z"},
        {"context": "ci", "state": "failure", "description": "Broke", "creator": {"login": "ci-bot"},
         "updated_at": "2026-12-19T01:00:00Z"},
        {"context": "old", "state": "failure", "description": "", "creator": {"login": "ci-bot"},
         "updated_at": "2026-12-19T00:30:00Z"},
    ]);
    p.runs = json!({"total_count": 1, "check_runs": [{
        "id": 5, "name": "ci", "head_sha": "h1", "status": "completed", "conclusion": "failure",
        "started_at": "2026-12-19T00:10:00Z", "completed_at": "2026-12-19T00:20:00Z",
        "output": {"title": null, "summary": null}, "app": {"slug": "ci"},
    }]});
    p.rollup = json!({"contexts": {"nodes": [
        {"__typename": "StatusContext", "context": "ci", "isRequired": true},
    ]}});
    let checks = read_one(p).snapshot.checks;
    let named = |name: &str, kind| {
        checks
            .iter()
            .filter(|c| c.name == name && c.kind == kind)
            .collect::<Vec<_>>()
    };
    let status = named("ci", CheckKind::Status);
    assert_eq!(status.len(), 1);
    assert_eq!(
        *status[0],
        CommitCheck {
            name: "ci".into(),
            kind: CheckKind::Status,
            state: CheckState::Passed,
            required: true,
            commit: "h1".into(),
            poster: Some(Poster {
                login: "ci-bot".into(),
                maintainer: false
            }),
            description: "Built".into(),
            summary: String::new(),
            updated_at: time("2026-12-19T02:00:00Z"),
            suite: String::new(),
        }
    );
    let run = named("ci", CheckKind::Run);
    assert_eq!(run.len(), 1);
    assert!(!run[0].required);
    assert_eq!(run[0].state, CheckState::Failed);
    assert_eq!(run[0].description, "");
    assert_eq!(
        named("lint", CheckKind::Status)[0].state,
        CheckState::Failed
    );
    assert_eq!(named("lint", CheckKind::Status)[0].description, "");
    assert_eq!(
        named("deploy", CheckKind::Status)[0].state,
        CheckState::Pending
    );
    assert_eq!(named("deploy", CheckKind::Status)[0].poster, None);
    assert_eq!(named("old", CheckKind::Status)[0].state, CheckState::Failed);
    // Oldest first.
    let times: Vec<i64> = checks.iter().map(|c| c.updated_at).collect();
    let mut sorted = times.clone();
    sorted.sort();
    assert_eq!(times, sorted);
}

#[test]
fn a_slice_door_status_knows_whether_a_maintainer_posted_it() {
    let status = |context: &str, login: &str| {
        json!({"context": context, "state": "success", "description": "One-way door",
               "creator": {"login": login}, "updated_at": "2026-12-19T02:00:00Z"})
    };
    let mut door = pr(1);
    door.statuses = json!([
        status("Slice / door", "kk"),
        status("Slice / other", "kk"),
        status("ci", "kk")
    ]);
    let mut untrusted = pr(2);
    untrusted.statuses = json!([status("Slice / door", "mallory")]);
    let mut admin = pr(3);
    admin.statuses = json!([status("Slice / door", "boss")]);
    let mut stranger = pr(4);
    stranger.statuses = json!([status("Slice / door", "ghost")]);
    let fake = FakeGithub::start();
    serve(
        &fake,
        Some(VALID_RULES),
        &[door, untrusted, admin, stranger],
    );
    let perm = |role: &str| json!({"permission": "write", "role_name": role});
    fake.route(
        "GET",
        "/repos/o/r/collaborators/kk/permission",
        200,
        perm("maintain"),
    );
    fake.route(
        "GET",
        "/repos/o/r/collaborators/mallory/permission",
        200,
        perm("write"),
    );
    fake.route(
        "GET",
        "/repos/o/r/collaborators/boss/permission",
        200,
        perm("admin"),
    );
    let read = read_all(&fake);
    let poster = |pr: usize, context: &str| {
        read.prs[pr]
            .snapshot
            .checks
            .iter()
            .find(|c| c.name == context)
            .and_then(|c| c.poster.clone())
            .expect("a poster")
    };
    let maintainer = |login: &str, maintainer| Poster {
        login: login.into(),
        maintainer,
    };
    assert_eq!(poster(0, "Slice / door"), maintainer("kk", true));
    assert_eq!(poster(0, "Slice / other"), maintainer("kk", true));
    // Only `Slice /` statuses are worth a lookup.
    assert_eq!(poster(0, "ci"), maintainer("kk", false));
    assert_eq!(poster(1, "Slice / door"), maintainer("mallory", false));
    assert_eq!(poster(2, "Slice / door"), maintainer("boss", true));
    // Not a collaborator at all (404).
    assert_eq!(poster(3, "Slice / door"), maintainer("ghost", false));
    // Looked up once per poll.
    assert_eq!(
        fake.requests_to("GET", "/repos/o/r/collaborators/kk/permission")
            .len(),
        1
    );
}

#[test]
fn the_apps_own_check_run_is_kept_apart() {
    let run = |id: u64, slug: &str| {
        json!({
            "id": id, "name": CHECK_NAME, "head_sha": "h1", "status": "completed", "conclusion": "neutral",
            "started_at": "2026-12-19T01:00:00Z", "completed_at": "2026-12-19T01:00:01Z",
            "output": {"title": "No rules file", "summary": "Add one"}, "app": {"slug": slug},
        })
    };
    let mut p = pr(1);
    p.runs = json!({"total_count": 2, "check_runs": [run(40, "slice-merge"), run(41, "impostor")]});
    let read = read_one(p);
    assert_eq!(
        read.own_check,
        Some(OwnCheck {
            id: 40,
            status: "completed".into(),
            conclusion: Some("neutral".into()),
            title: "No rules file".into(),
            summary: "Add one".into(),
            text: String::new(),
        })
    );
    let checks = &read.snapshot.checks;
    assert_eq!(checks.len(), 1);
    assert_eq!(
        checks[0].poster.as_ref().map(|p| p.login.as_str()),
        Some("impostor[bot]")
    );
}

#[test]
fn an_unfinished_own_check_run_has_no_conclusion() {
    let mut p = pr(1);
    p.runs = json!({"total_count": 1, "check_runs": [{
        "id": 40, "name": CHECK_NAME, "head_sha": "h1", "status": "in_progress", "conclusion": null,
        "started_at": "2026-12-19T01:00:00Z", "completed_at": null,
        "output": {"title": null, "summary": null}, "app": {"slug": "slice-merge"},
    }]});
    let own = read_one(p).own_check.expect("own check");
    assert_eq!(own.status, "in_progress");
    assert_eq!(own.conclusion, None);
    assert_eq!(own.title, "");
    assert_eq!(own.summary, "");
}

#[test]
fn an_own_check_run_without_an_id_is_skipped() {
    let mut p = pr(1);
    p.runs = json!({"total_count": 1, "check_runs": [{
        "name": CHECK_NAME, "head_sha": "h1", "status": "completed", "conclusion": "success",
        "output": {"title": "Ready", "summary": ""}, "app": {"slug": "slice-merge"},
    }]});
    let read = read_one(p);
    assert_eq!(read.own_check, None);
    assert!(read.snapshot.checks.is_empty());
}

#[test]
fn a_check_run_names_its_app_and_check_suite_and_runs_sort_oldest_first() {
    let run = |id: u64, conclusion: &str, at: &str, app: Value, suite: Value| {
        json!({
            "id": id, "name": "test", "head_sha": "h1", "status": "completed", "conclusion": conclusion,
            "started_at": at, "completed_at": at, "output": {"title": "", "summary": ""},
            "app": app, "check_suite": suite,
        })
    };
    let mut p = pr(1);
    // GitHub lists newest first: frontend's passing run, then backend's failing one.
    p.runs = json!({"total_count": 4, "check_runs": [
        run(2, "success", "2026-12-19T02:00:00Z", json!({"id": 15368, "slug": "github-actions"}), json!({"id": 222})),
        run(1, "failure", "2026-12-19T01:00:00Z", json!({"id": 15368, "slug": "github-actions"}), json!({"id": 111})),
        run(3, "success", "2026-12-19T00:30:00Z", json!({"slug": "ci"}), json!({"id": 333})),
        run(4, "success", "2026-12-19T00:10:00Z", json!({"id": "7", "slug": "odd"}), Value::Null),
    ]});
    let checks = read_one(p).snapshot.checks;
    let got: Vec<(&str, CheckState)> = checks.iter().map(|c| (c.suite.as_str(), c.state)).collect();
    assert_eq!(
        got,
        vec![
            // Without both ids as numbers, no suite.
            ("", CheckState::Passed),
            ("", CheckState::Passed),
            ("15368/111", CheckState::Failed),
            ("15368/222", CheckState::Passed),
        ]
    );
}

#[test]
fn runs_with_the_same_time_keep_githubs_order() {
    let run = |id: u64, suite: u64| {
        json!({
            "id": id, "name": "test", "head_sha": "h1", "status": "completed", "conclusion": "success",
            "started_at": "2026-12-19T01:00:00Z", "completed_at": "2026-12-19T01:00:00Z",
            "output": {"title": "", "summary": ""}, "app": {"id": 1, "slug": "ci"}, "check_suite": {"id": suite},
        })
    };
    let mut p = pr(1);
    p.runs = json!({"total_count": 3, "check_runs": [run(1, 30), run(2, 10), run(3, 20)]});
    let suites: Vec<String> = read_one(p)
        .snapshot
        .checks
        .into_iter()
        .map(|c| c.suite)
        .collect();
    assert_eq!(suites, vec!["1/30", "1/10", "1/20"]);
}

#[test]
fn required_check_contexts_are_paged_past_the_first_hundred() {
    let mut p = pr(1);
    p.runs = json!({"total_count": 3, "check_runs": [
        {"id": 1, "name": "ci / first", "head_sha": "h1", "status": "completed", "conclusion": "success",
         "output": {"title": "", "summary": ""}, "app": {"slug": "github-actions"}},
        {"id": 2, "name": "ci / late", "head_sha": "h1", "status": "completed", "conclusion": "failure",
         "output": {"title": "", "summary": ""}, "app": {"slug": "github-actions"}},
        {"id": 3, "name": CHECK_NAME, "head_sha": "h1", "status": "in_progress", "conclusion": null,
         "output": {"title": "", "summary": ""}, "app": {"slug": "slice-merge"}},
    ]});
    p.statuses = json!([
        {"context": "deploy / late", "state": "success", "description": "", "updated_at": "2026-12-19T01:00:00Z"},
    ]);
    let fake = FakeGithub::start();
    serve(&fake, Some(VALID_RULES), &[p]);
    fake.route_with("POST", "/graphql", |req| {
        let body = req.json();
        let vars = &body["variables"];
        if let Some(after) = vars["after"].as_str() {
            assert_eq!(after, "c1");
            return Response::json(
                200,
                json!({"data": {"repository": {"object": {"statusCheckRollup": {"contexts": {
                    "pageInfo": {"hasNextPage": false, "endCursor": null},
                    "nodes": [
                        {"__typename": "CheckRun", "name": "ci / late", "isRequired": true,
                         "checkSuite": {"app": {"slug": "github-actions"}}},
                        {"__typename": "CheckRun", "name": CHECK_NAME, "isRequired": true,
                         "checkSuite": {"app": {"slug": "slice-merge"}}},
                        {"__typename": "StatusContext", "context": "deploy / late", "isRequired": true},
                    ],
                }}}}}}),
            );
        }
        Response::json(
            200,
            json!({"data": {"repository": {
                "pullRequest": {
                    "reviewDecision": null,
                    "reviewThreads": {"nodes": [], "pageInfo": {"hasNextPage": false, "endCursor": null}},
                    "reviews": {"nodes": []},
                    "timelineItems": {"nodes": []},
                },
                "object": {"statusCheckRollup": {"contexts": {
                    "pageInfo": {"hasNextPage": true, "endCursor": "c1"},
                    "nodes": [
                        {"__typename": "CheckRun", "name": "ci / first", "isRequired": true,
                         "checkSuite": {"app": {"slug": "github-actions"}}},
                    ],
                }}},
            }}}),
        )
    });
    let read = read_all(&fake);
    assert!(read.errors.is_empty(), "{:?}", read.errors);
    let pr = &read.prs[0];
    assert_eq!(pr.own_check_required, Some(true), "required Slice merge on page 2");
    let required: Vec<(&str, bool)> = pr
        .snapshot
        .checks
        .iter()
        .map(|c| (c.name.as_str(), c.required))
        .collect();
    assert!(required.contains(&("ci / first", true)), "{required:?}");
    assert!(required.contains(&("ci / late", true)), "{required:?}");
    assert!(required.contains(&("deploy / late", true)), "{required:?}");
    assert_eq!(fake.requests_to("POST", "/graphql").len(), 2);
}

#[test]
fn another_apps_required_slice_merge_check_isnt_this_apps() {
    for (slug, want) in [("slice-merge", true), ("someone-else", false)] {
        let mut p = pr(1);
        p.rollup = json!({"contexts": {"nodes": [
            {"__typename": "CheckRun", "name": CHECK_NAME, "isRequired": true, "checkSuite": {"app": {"slug": slug}}},
        ]}});
        assert_eq!(read_one(p).own_check_required == Some(true), want, "{slug}");
    }
}
