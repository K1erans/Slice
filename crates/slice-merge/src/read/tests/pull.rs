use super::*;

#[test]
fn a_docs_only_pull_request_fills_every_field() {
    let read = read_one(pr(7));
    assert_eq!(read.number, 7);
    let s = &read.snapshot;
    assert_eq!(s.author, "ann");
    assert_eq!(s.base, "main");
    assert_eq!(s.head_ref, "ann/docs");
    assert_eq!(s.head, "h7");
    assert_eq!(s.head_since, Some(time(SUITE_TIME)));
    assert_eq!(s.state, PrState::Open);
    assert!(!s.fork);
    assert_eq!(s.body, "Fixes the docs");
    assert_eq!(s.labels, vec!["docs".to_string()]);
    assert_eq!(
        s.files,
        Some(vec![Changed {
            path: "docs/a.md".into(),
            added: 3,
            removed: 1
        }])
    );
    assert!(s.moved_from.is_empty());
    assert_eq!(s.mergeable, Mergeable::Clean);
    assert_eq!(s.review_decision, None);
    assert!(s.reviews.is_empty());
    assert_eq!(s.unresolved_threads, Some(0));
    assert!(s.checks.is_empty());
    assert!(s.comments.is_empty());
    assert_eq!(s.sensitive, risk::defaults());
    assert_eq!(s.viewer, None);
    assert_eq!(s.assessed, None);
    assert!(s.jev.is_empty());
    assert_eq!(
        read.patches,
        vec![FilePatch {
            path: "docs/a.md".into(),
            patch: Some("@@ -1 +1 @@\n-a\n+b".into())
        }]
    );
    assert_eq!(read.own_check, None);
}

#[test]
fn a_null_body_is_empty_text() {
    let mut p = pr(1);
    p.pull["body"] = Value::Null;
    assert_eq!(read_one(p).snapshot.body, "");
}

#[test]
fn a_file_with_no_content_change_has_an_empty_patch_and_a_binary_or_huge_file_has_none() {
    let mut p = pr(1);
    p.files = json!([
        {"filename": "docs/moved.md", "previous_filename": "docs/was.md", "status": "renamed",
         "additions": 0, "deletions": 0, "changes": 0},
        {"filename": "docs/copy.md", "previous_filename": "docs/orig.md", "status": "copied",
         "additions": 0, "deletions": 0, "changes": 0},
        {"filename": "bin/run.sh", "status": "changed", "additions": 0, "deletions": 0, "changes": 0},
        {"filename": "img/new.png", "status": "added", "additions": 0, "deletions": 0, "changes": 0},
        {"filename": "img/old.png", "status": "modified", "additions": 0, "deletions": 0, "changes": 0},
        {"filename": "big.json", "status": "modified", "additions": 9000, "deletions": 2, "changes": 9002},
        {"filename": "docs/edited.md", "previous_filename": "docs/e.md", "status": "renamed",
         "additions": 4, "deletions": 0, "changes": 4},
        {"filename": "docs/blank.md", "status": "renamed", "additions": 0, "deletions": 0,
         "patch": "@@ -0,0 +0,0 @@"},
    ]);
    let read = read_one(p);
    assert_eq!(
        read.snapshot.moved_from,
        vec![
            "docs/was.md".to_string(),
            "docs/orig.md".into(),
            "docs/e.md".into()
        ]
    );
    let patches: Vec<(String, Option<String>)> = read
        .patches
        .into_iter()
        .map(|f| (f.path, f.patch))
        .collect();
    let empty = Some(String::new());
    assert_eq!(
        patches,
        vec![
            ("docs/moved.md".into(), empty.clone()),
            ("docs/copy.md".into(), empty.clone()),
            ("bin/run.sh".into(), empty),
            ("img/new.png".into(), None),
            ("img/old.png".into(), None),
            ("big.json".into(), None),
            ("docs/edited.md".into(), None),
            ("docs/blank.md".into(), Some("@@ -0,0 +0,0 @@".into())),
        ]
    );
}

#[test]
fn a_pull_request_from_a_fork_or_a_deleted_fork_is_a_fork() {
    let mut other = pr(1);
    other.pull["head"]["repo"] = json!({"full_name": "mallory/r"});
    assert!(read_one(other).snapshot.fork);
    let mut deleted = pr(2);
    deleted.pull["head"]["repo"] = Value::Null;
    assert!(read_one(deleted).snapshot.fork);
}

#[test]
fn a_draft_is_draft() {
    let mut p = pr(1);
    p.pull["draft"] = json!(true);
    p.pull["mergeable_state"] = json!("draft");
    let s = read_one(p).snapshot;
    assert_eq!(s.state, PrState::Draft);
    assert_eq!(s.mergeable, Mergeable::Draft);
}

#[test]
fn each_mergeable_state_maps() {
    let cases = [
        ("clean", Mergeable::Clean),
        ("has_hooks", Mergeable::Clean),
        ("unstable", Mergeable::Unstable),
        ("blocked", Mergeable::Blocked),
        ("behind", Mergeable::Behind),
        ("dirty", Mergeable::Dirty),
        ("draft", Mergeable::Draft),
        ("unknown", Mergeable::Unknown),
        ("something new", Mergeable::Unknown),
    ];
    let prs: Vec<Pr> = cases
        .iter()
        .enumerate()
        .map(|(i, (state, _))| {
            let mut p = pr(i as u64 + 1);
            p.pull["mergeable_state"] = json!(state);
            p
        })
        .collect();
    let mut missing = pr(99);
    missing
        .pull
        .as_object_mut()
        .unwrap()
        .remove("mergeable_state");
    let fake = FakeGithub::start();
    serve(
        &fake,
        Some(VALID_RULES),
        &prs.into_iter().chain([missing]).collect::<Vec<_>>(),
    );
    let read = read_all(&fake);
    let got: Vec<Mergeable> = read.prs.iter().map(|p| p.snapshot.mergeable).collect();
    let mut want: Vec<Mergeable> = cases.iter().map(|(_, m)| *m).collect();
    want.push(Mergeable::Unknown);
    assert_eq!(got, want);
}

#[test]
fn comments_keep_their_times() {
    let mut p = pr(1);
    p.comments = json!([
        {"user": {"login": "greptile-apps[bot]"}, "body": "Confidence 5/5",
         "created_at": "2026-12-19T01:00:00Z", "updated_at": "2026-12-19T03:00:00Z"},
        {"user": {"login": "bob"}, "body": "ok", "created_at": "2026-12-19T02:00:00Z",
         "updated_at": "2026-12-19T02:00:00Z"},
    ]);
    assert_eq!(
        read_one(p).snapshot.comments,
        vec![
            Comment {
                author: "greptile-apps[bot]".into(),
                body: "Confidence 5/5".into(),
                created_at: time("2026-12-19T01:00:00Z"),
                updated_at: time("2026-12-19T03:00:00Z"),
            },
            Comment {
                author: "bob".into(),
                body: "ok".into(),
                created_at: time("2026-12-19T02:00:00Z"),
                updated_at: time("2026-12-19T02:00:00Z"),
            },
        ]
    );
}

#[test]
fn three_hundred_files_are_an_incomplete_list() {
    let file = |i: usize| json!({"filename": format!("f{i}"), "status": "added", "additions": 1, "deletions": 0});
    let mut p = pr(1);
    p.files = Value::Array((0..299).map(file).collect());
    let read = read_one(p);
    assert_eq!(read.snapshot.files.map(|f| f.len()), Some(299));
    let mut p = pr(1);
    p.files = Value::Array((0..300).map(file).collect());
    let read = read_one(p);
    assert_eq!(read.snapshot.files, None);
    assert_eq!(read.patches.len(), 300);
}

#[test]
fn a_compare_without_a_file_list_has_unknown_files() {
    let fake = FakeGithub::start();
    serve(&fake, Some(VALID_RULES), &[pr(1)]);
    fake.route(
        "GET",
        "/repos/o/r/compare/b0...h1",
        200,
        json!({"status": "ahead", "commits": []}),
    );
    let read = read_all(&fake).prs.remove(0);
    assert_eq!(read.snapshot.files, None);
    assert!(read.patches.is_empty());
}

#[test]
fn the_files_are_the_read_heads_even_once_the_pull_request_moved_on() {
    // `/pulls/1` says head hA; the pull request's own file list already shows a later head's docs-only diff.
    let mut p = pr(1);
    p.pull["head"]["sha"] = json!("hA");
    p.files = json!([{"filename": "src/auth.rs", "status": "modified", "additions": 1, "deletions": 0,
        "patch": "@@ -1 +1,2 @@\n a\n+b"}]);
    let fake = FakeGithub::start();
    serve(&fake, Some(VALID_RULES), &[p]);
    fake.route(
        "GET",
        "/repos/o/r/pulls/1/files",
        200,
        json!([{"filename": "docs/a.md", "status": "modified", "additions": 1, "deletions": 0}]),
    );
    let read = read_all(&fake).prs.remove(0);
    assert_eq!(read.snapshot.head, "hA");
    assert_eq!(
        read.snapshot.files,
        Some(vec![Changed {
            path: "src/auth.rs".into(),
            added: 1,
            removed: 0
        }])
    );
    assert_eq!(read.patches[0].path, "src/auth.rs");
    assert!(
        fake.requests_to("GET", "/repos/o/r/pulls/1/files")
            .is_empty()
    );
}

#[test]
fn the_compare_runs_from_the_base_commit_whatever_the_branch_is_called() {
    let mut p = pr(1);
    p.pull["base"]["ref"] = json!("rel/1 é");
    let fake = FakeGithub::start();
    serve(&fake, Some(VALID_RULES), &[p]);
    let read = read_all(&fake);
    assert!(read.errors.is_empty(), "{:?}", read.errors);
    assert_eq!(read.prs[0].snapshot.base, "rel/1 é");
    assert_eq!(
        fake.requests_to("GET", "/repos/o/r/compare/b0...h1").len(),
        1
    );
    // Unchanged, the same compare is a 304.
    let gh = Github::new(&fake.url);
    let mut reader = Reader::new();
    reader.repo(&gh, &token(), "o/r", BOT, NOW).expect("read");
    fake.clear_requests();
    let read = reader
        .repo(&gh, &token(), "o/r", BOT, NOW + 60)
        .expect("read");
    assert!(!read.prs.is_empty());
    let compares = fake.requests_to("GET", "/repos/o/r/compare/b0...h1");
    assert_eq!(compares.len(), 1);
    assert!(compares[0].header("if-none-match").is_some());
}

#[test]
fn a_pull_request_without_a_base_commit_is_left_out() {
    for sha in [Value::Null, json!(""), json!("  ")] {
        let mut p = pr(1);
        p.pull["base"]["sha"] = sha.clone();
        let fake = FakeGithub::start();
        serve(&fake, Some(VALID_RULES), &[p]);
        let read = read_all(&fake);
        assert!(read.prs.is_empty(), "{sha}");
        assert_eq!(read.errors.len(), 1, "{sha}");
        assert_eq!(read.errors[0].0, 1);
        assert!(
            read.errors[0].1.contains("no base commit"),
            "{:?}",
            read.errors
        );
    }
}
