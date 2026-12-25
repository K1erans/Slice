use super::*;

#[test]
fn no_open_pull_requests_read_as_an_empty_list() {
    let fake = FakeGithub::start();
    serve(&fake, Some(VALID_RULES), &[]);
    let read = read_all(&fake);
    assert_eq!(read.default_branch, "main");
    assert!(read.prs.is_empty());
    assert!(fake.requests_to("POST", "/graphql").is_empty());
}

#[test]
fn a_second_read_of_an_unchanged_repository_costs_only_304s() {
    let mut reviewed = pr(1);
    reviewed.statuses = json!([{"context": "Slice / door", "state": "success", "description": "",
        "creator": {"login": "kk"}, "updated_at": "2026-12-19T02:00:00Z"}]);
    let fake = FakeGithub::start();
    serve(&fake, Some(VALID_RULES), &[reviewed, pr(2)]);
    // A missing settings file is a 404 for the first reads (GitHub sends no ETag with one), so serve one.
    fake.route(
        "GET",
        "/repos/o/r/contents/.github/slice-review.yml?ref=main",
        200,
        file_body(b"jev:\n  skip: [\"vendor/**\"]\n"),
    );
    fake.route(
        "GET",
        "/repos/o/r/collaborators/kk/permission",
        200,
        json!({"role_name": "admin"}),
    );
    let gh = Github::new(&fake.url);
    let mut reader = Reader::new();
    let first = reader
        .repo(&gh, &token(), "o/r", BOT, NOW)
        .expect("first read");
    assert_eq!(fake.requests_to("POST", "/graphql").len(), 2);
    fake.clear_requests();
    let before = gh.requests();
    let second = reader
        .repo(&gh, &token(), "o/r", BOT, NOW + 60)
        .expect("second read");
    assert_eq!(second, first);
    let after = gh.requests();
    let sent = after.sent - before.sent;
    assert!(sent > 0);
    assert_eq!(
        after.not_modified - before.not_modified,
        sent,
        "every request was a 304"
    );
    let requests = fake.requests();
    assert!(
        requests
            .iter()
            .all(|r| r.method == "GET" && r.header("if-none-match").is_some())
    );
    assert!(fake.requests_to("POST", "/graphql").is_empty());
    // Ten minutes after the last GraphQL read, GraphQL again.
    reader
        .repo(&gh, &token(), "o/r", BOT, NOW + 600)
        .expect("third read");
    assert_eq!(fake.requests_to("POST", "/graphql").len(), 2);
}

#[test]
fn a_changed_pull_request_reads_graphql_again_and_only_that_one() {
    let fake = FakeGithub::start();
    serve(&fake, Some(VALID_RULES), &[pr(1), pr(2)]);
    let gh = Github::new(&fake.url);
    let mut reader = Reader::new();
    reader
        .repo(&gh, &token(), "o/r", BOT, NOW)
        .expect("first read");
    fake.clear_requests();
    fake.route(
        "GET",
        "/repos/o/r/issues/2/comments",
        200,
        json!([{"user": {"login": "bob"}, "body": "hi", "created_at": SUITE_TIME, "updated_at": SUITE_TIME}]),
    );
    let read = reader
        .repo(&gh, &token(), "o/r", BOT, NOW + 60)
        .expect("second read");
    assert_eq!(read.prs[1].snapshot.comments.len(), 1);
    let graphql = fake.requests_to("POST", "/graphql");
    assert_eq!(graphql.len(), 1);
    assert_eq!(graphql[0].json()["variables"]["number"], 2);
}

#[test]
fn a_new_pull_request_reads_graphql_for_itself() {
    let fake = FakeGithub::start();
    serve(&fake, Some(VALID_RULES), &[pr(1)]);
    let gh = Github::new(&fake.url);
    let mut reader = Reader::new();
    reader
        .repo(&gh, &token(), "o/r", BOT, NOW)
        .expect("first read");
    serve(&fake, Some(VALID_RULES), &[pr(1), pr(2)]);
    fake.clear_requests();
    let read = reader
        .repo(&gh, &token(), "o/r", BOT, NOW + 60)
        .expect("second read");
    assert_eq!(read.prs.len(), 2);
    let graphql = fake.requests_to("POST", "/graphql");
    assert_eq!(graphql.len(), 1);
    assert_eq!(graphql[0].json()["variables"]["number"], 2);
}

fn read_err(fake: &FakeGithub) -> Error {
    let gh = Github::new(&fake.url);
    Reader::new()
        .repo(&gh, &token(), "o/r", BOT, NOW)
        .expect_err("the read fails")
}

#[test]
fn an_error_reading_the_repository_its_rules_or_its_list_fails_the_read() {
    for path in [
        "/repos/o/r",
        "/repos/o/r/contents/.github/slice-merge.yml?ref=main",
        "/repos/o/r/pulls",
    ] {
        let fake = FakeGithub::start();
        serve(&fake, Some(VALID_RULES), &[pr(1)]);
        fake.route("GET", path, 500, json!({"message": "Server Error"}));
        let err = read_err(&fake);
        assert!(
            matches!(err, Error::Status { status: 500, .. }),
            "{path}: {err:?}"
        );
    }
    // Any answer but 404 for the rules file is an error, not a missing file.
    let fake = FakeGithub::start();
    serve(&fake, None, &[]);
    fake.route(
        "GET",
        "/repos/o/r/contents/.github/slice-merge.yml",
        403,
        json!({"message": "Forbidden"}),
    );
    assert!(matches!(read_err(&fake), Error::Status { status: 403, .. }));
}

/// Reads `o/r` with pull requests 1 and 2 after `break_one` broke something of pull request 2's.
fn read_with_two_broken(break_one: impl FnOnce(&FakeGithub)) -> RepoRead {
    let fake = FakeGithub::start();
    serve(&fake, Some(VALID_RULES), &[pr(1), pr(2)]);
    break_one(&fake);
    read_all(&fake)
}

#[test]
fn a_pull_request_that_cant_be_read_is_left_out_and_named() {
    for (path, status) in [
        ("/repos/o/r/pulls/2", 500),
        ("/repos/o/r/pulls/2/reviews", 404),
        ("/repos/o/r/compare/b0...h2", 500),
        ("/repos/o/r/issues/2/comments", 502),
        ("/repos/o/r/commits/h2/check-runs", 500),
        ("/repos/o/r/commits/h2/statuses", 500),
        ("/repos/o/r/commits/h2/check-suites", 500),
    ] {
        let read = read_with_two_broken(|fake| {
            fake.route("GET", path, status, json!({"message": "Broken"}));
        });
        let numbers: Vec<u64> = read.prs.iter().map(|p| p.number).collect();
        assert_eq!(numbers, vec![1], "{path}");
        assert_eq!(
            read.errors,
            vec![(
                2,
                format!("Can't read pull request #2 in o/r: GitHub answered HTTP {status}: Broken")
            )],
            "{path}"
        );
    }
}

#[test]
fn a_pull_request_with_no_head_or_a_graphql_error_is_left_out() {
    let read = read_with_two_broken(|fake| {
        let mut p = pr(2);
        p.pull["head"]["sha"] = Value::Null;
        fake.route("GET", "/repos/o/r/pulls/2", 200, p.pull);
    });
    assert_eq!(read.prs.len(), 1);
    assert!(read.errors[0].0 == 2, "{:?}", read.errors);
    assert!(
        read.errors[0].1.contains("no head commit"),
        "{:?}",
        read.errors
    );

    let fake = FakeGithub::start();
    serve(&fake, Some(VALID_RULES), &[pr(1)]);
    fake.route_with("POST", "/graphql", |_| {
        Response::json(200, json!({"errors": [{"message": "rate limited"}]}))
    });
    let read = read_all(&fake);
    assert!(read.prs.is_empty());
    assert_eq!(
        read.errors,
        vec![(
            1,
            "Can't read pull request #1 in o/r: GitHub's GraphQL API said: rate limited"
                .to_string()
        )]
    );
}

/// A check run `ci` on `p`'s head, which the head's GraphQL rollup says is required.
pub(super) fn with_required_ci(mut p: Pr) -> Pr {
    p.runs = json!({"total_count": 1, "check_runs": [{
        "id": 7, "name": "ci", "head_sha": "h1", "status": "completed", "conclusion": "success",
        "started_at": "2026-12-19T01:00:00Z", "completed_at": "2026-12-19T01:05:00Z",
        "output": {"title": "", "summary": ""}, "app": {"slug": "ci"},
    }]});
    p.rollup = json!({"contexts": {"nodes": [
        {"__typename": "CheckRun", "name": "ci", "isRequired": true},
    ]}});
    p
}

#[test]
fn the_required_checks_are_read_from_the_head_commit_whatever_the_commit_list_says() {
    // The pull request's commit list ends elsewhere (over 250 commits, or ordered by date): it doesn't matter.
    let mut p = with_required_ci(pr(1));
    p.graphql["commits"] =
        json!({"nodes": [{"commit": {"oid": "c250", "statusCheckRollup": null}}]});
    let fake = FakeGithub::start();
    serve(&fake, Some(VALID_RULES), &[p]);
    let gh = Github::new(&fake.url);
    let mut reader = Reader::new();
    for now in [NOW, NOW + 60, NOW + 120] {
        let read = reader.repo(&gh, &token(), "o/r", BOT, now).expect("read");
        assert!(read.errors.is_empty(), "{:?}", read.errors);
        assert!(read.prs[0].snapshot.checks[0].required);
    }
    let asked = fake.requests_to("POST", "/graphql");
    assert_eq!(asked.len(), 1, "unchanged, GraphQL isn't asked again");
    assert_eq!(asked[0].json()["variables"]["head"], "h1");
    assert!(
        asked[0].json()["query"]
            .as_str()
            .unwrap()
            .contains("object(oid: $head)")
    );
}

#[test]
fn a_head_github_doesnt_know_yet_has_no_required_checks_until_it_does() {
    let fake = FakeGithub::start();
    serve(&fake, Some(VALID_RULES), &[with_required_ci(pr(1))]);
    let mut unknown = pr(1);
    unknown.rollup = Value::Null;
    fake.route_with("POST", "/graphql", move |_| {
        Response::json(
            200,
            json!({"data": {"repository": {"pullRequest": unknown.graphql, "object": null}}}),
        )
    });
    let gh = Github::new(&fake.url);
    let mut reader = Reader::new();
    let read = reader.repo(&gh, &token(), "o/r", BOT, NOW).expect("read");
    assert!(read.errors.is_empty(), "{:?}", read.errors);
    assert!(!read.prs[0].snapshot.checks[0].required);
    // REST is unchanged (all 304s), but GraphQL is asked again, and now knows the head.
    serve(&fake, Some(VALID_RULES), &[with_required_ci(pr(1))]);
    fake.clear_requests();
    let read = reader
        .repo(&gh, &token(), "o/r", BOT, NOW + 60)
        .expect("read");
    assert_eq!(fake.requests_to("POST", "/graphql").len(), 1);
    assert!(read.prs[0].snapshot.checks[0].required);
}

#[test]
fn a_malformed_repository_or_list_fails_the_read() {
    let fake = FakeGithub::start();
    serve(&fake, Some(VALID_RULES), &[]);
    fake.route("GET", "/repos/o/r", 200, json!({"name": "r"}));
    assert!(matches!(read_err(&fake), Error::Decode(_)));
    let fake = FakeGithub::start();
    serve(&fake, Some(VALID_RULES), &[]);
    fake.route(
        "GET",
        "/repos/o/r/pulls",
        200,
        json!([{"title": "no number"}]),
    );
    assert!(matches!(read_err(&fake), Error::Decode(_)));
}

#[test]
fn an_unchanged_read_after_a_graphql_failure_tries_graphql_again() {
    let fake = FakeGithub::start();
    serve(&fake, Some(VALID_RULES), &[pr(1)]);
    let gh = Github::new(&fake.url);
    let mut reader = Reader::new();
    fake.route_with("POST", "/graphql", |_| {
        Response::json(502, json!({"message": "Bad Gateway"}))
    });
    let read = reader.repo(&gh, &token(), "o/r", BOT, NOW).expect("read");
    assert!(read.prs.is_empty());
    assert_eq!(read.errors.len(), 1);
    serve(&fake, Some(VALID_RULES), &[pr(1)]);
    fake.clear_requests();
    let read = reader
        .repo(&gh, &token(), "o/r", BOT, NOW + 60)
        .expect("second read");
    assert_eq!(fake.requests_to("POST", "/graphql").len(), 1);
    assert_eq!(read.prs[0].snapshot.unresolved_threads, Some(0));
    assert!(read.errors.is_empty());
}
