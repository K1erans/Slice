use super::*;
use serde_json::json;

/// A pull request node with every field a snapshot reads.
fn node() -> Value {
    let mut pr = json!({
        "number": 7, "state": "OPEN", "isDraft": false, "isCrossRepository": false, "body": "Fixes it.",
        "headRefName": "fix/one", "headRefOid": "aaa111", "baseRefName": "main",
        "mergeable": "MERGEABLE", "mergeStateStatus": "HAS_HOOKS", "reviewDecision": "APPROVED",
        "author": {"login": "sam"},
        "labels": {"nodes": [{"name": "backend"}, {"name": ""}]},
        "reviews": {"nodes": [
            {"author": {"login": "alex"}, "state": "APPROVED", "body": "Looks good", "submittedAt": "2026-12-01T10:00:00Z",
             "authorCanPushToRepository": true, "commit": {"oid": "aaa111"}},
            {"author": null, "state": "CHANGES_REQUESTED", "body": "", "submittedAt": "2026-12-01T09:00:00Z",
             "authorCanPushToRepository": false, "commit": null},
            {"author": {"login": "kk"}, "state": "PENDING", "body": "draft", "submittedAt": null,
             "authorCanPushToRepository": true, "commit": {"oid": "aaa111"}},
        ]},
        "reviewThreads": {"totalCount": 3, "nodes": [{"isResolved": true}, {"isResolved": false}, {"isResolved": false}]},
        "comments": {"nodes": [
            {"author": {"__typename": "Bot", "login": "greptile-apps"}, "body": "Confidence score: 4/5", "createdAt": "2026-12-01T10:00:00Z",
             "lastEditedAt": "2026-12-01T11:00:00Z"},
            {"author": {"login": "sam"}, "body": "ping", "createdAt": "2026-12-01T12:00:00Z", "lastEditedAt": null},
        ]},
    });
    pr["commits"] = json!({"nodes": [{"commit": {"oid": "aaa111", "statusCheckRollup": {"contexts": {"nodes": contexts()}}}}]});
    pr
}

/// The head commit's checks: runs in every state, and statuses.
fn contexts() -> Value {
    json!([
            {"__typename": "CheckRun", "name": "ci / test", "status": "COMPLETED", "conclusion": "NEUTRAL",
             "title": "All good", "summary": "12 passed", "startedAt": "2026-12-01T10:00:00Z",
             "completedAt": "2026-12-01T10:05:00Z", "isRequired": true, "checkSuite": {"app": {"slug": "github-actions"}}},
            {"__typename": "CheckRun", "name": "lint", "status": "IN_PROGRESS", "conclusion": null, "title": null,
             "summary": null, "startedAt": "2026-12-01T10:01:00Z", "completedAt": null, "isRequired": false,
             "checkSuite": {"app": null}},
            {"__typename": "CheckRun", "name": "e2e", "status": "COMPLETED", "conclusion": "TIMED_OUT",
             "isRequired": false, "checkSuite": {"app": {"slug": "ci"}}},
            {"__typename": "CheckRun", "name": "old", "status": "COMPLETED", "conclusion": "CANCELLED",
             "isRequired": false, "checkSuite": {"app": {"slug": "ci"}}},
            {"__typename": "CheckRun", "name": "odd", "status": "COMPLETED", "conclusion": "SOMETHING_NEW",
             "isRequired": false, "checkSuite": {"app": {"slug": "ci"}}},
            {"__typename": "StatusContext", "context": "Slice / door", "state": "SUCCESS", "description": "Two-way door",
             "createdAt": "2026-12-01T10:02:00Z", "isRequired": false, "creator": {"login": "kk"}},
            {"__typename": "StatusContext", "context": "deploy", "state": "ERROR", "description": null,
             "createdAt": "2026-12-01T10:03:00Z", "isRequired": true, "creator": null},
            {"__typename": "StatusContext", "context": "preview", "state": "EXPECTED", "description": "",
             "createdAt": "2026-12-01T10:04:00Z", "isRequired": false, "creator": {"login": "vercel[bot]"}},
    ])
}

fn reply(prs: &[(u32, Value)]) -> Value {
    let repo: serde_json::Map<String, Value> = prs
        .iter()
        .map(|(n, v)| (format!("pr{n}"), v.clone()))
        .collect();
    json!({"repository": repo})
}

const T: i64 = 1_796_119_200; // 2026-12-01T10:00:00Z

#[test]
fn a_pull_request_node_fills_every_fact_the_model_reads() {
    let snap = snapshot(&reply(&[(7, node())]), 7).unwrap().unwrap();
    assert_eq!(snap.author, "sam");
    assert_eq!(
        (
            snap.base.as_str(),
            snap.head_ref.as_str(),
            snap.head.as_str()
        ),
        ("main", "fix/one", "aaa111")
    );
    assert_eq!(snap.state, PrState::Open);
    assert!(!snap.fork);
    assert_eq!(snap.body, "Fixes it.");
    assert_eq!(snap.labels, ["backend"]);
    assert_eq!(snap.mergeable, Mergeable::Clean, "HAS_HOOKS is clean");
    assert_eq!(snap.review_decision, Some(ReviewDecision::Approved));
    assert_eq!(snap.unresolved_threads, Some(2));
    // The pending review is the viewer's own unsent one: not a review yet.
    assert_eq!(snap.reviews.len(), 2);
    assert_eq!(
        snap.reviews[0],
        Review {
            author: "alex".into(),
            state: ReviewState::Approved,
            commit: "aaa111".into(),
            body: "Looks good".into(),
            can_write: true,
            submitted_at: T,
        }
    );
    assert_eq!(
        (
            snap.reviews[1].author.as_str(),
            snap.reviews[1].commit.as_str()
        ),
        ("ghost", "")
    );
    assert_eq!(snap.comments[0].created_at, T);
    assert_eq!(
        snap.comments[0].updated_at,
        T + 3600,
        "an edited comment speaks from its edit"
    );
    assert_eq!(snap.comments[1].updated_at, snap.comments[1].created_at);
    // Left for the caller.
    assert_eq!(
        (snap.files.clone(), snap.head_since, snap.viewer.clone()),
        (None, None, None)
    );
}

#[test]
fn bots_are_spelled_as_rules_spell_them_wherever_the_snapshot_names_one() {
    let mut pr = node();
    pr["author"] = json!({"__typename": "Bot", "login": "dependabot"});
    pr["reviews"]["nodes"][0]["author"] = json!({"__typename": "Bot", "login": "coderabbitai"});
    pr["commits"]["nodes"][0]["commit"]["statusCheckRollup"]["contexts"]["nodes"][5]["creator"] =
        json!({"__typename": "Bot", "login": "slice-merge"});
    let snap = snapshot(&reply(&[(7, pr)]), 7).unwrap().unwrap();
    assert_eq!(snap.author, "dependabot[bot]");
    assert_eq!(snap.reviews[0].author, "coderabbitai[bot]");
    assert_eq!(snap.comments[0].author, "greptile-apps[bot]");
    assert_eq!(snap.comments[1].author, "sam", "a person stays as is");
    let door = snap.checks.iter().find(|c| c.name == "Slice / door").unwrap();
    assert_eq!(door.poster.as_ref().unwrap().login, "slice-merge[bot]");
    // Already spelled with `[bot]`, or a user named so: never doubled.
    assert_eq!(
        actor(&json!({"__typename": "Bot", "login": "x[bot]"})).as_deref(),
        Some("x[bot]")
    );
    assert_eq!(actor(&json!({"__typename": "Bot", "login": ""})), None);
    assert_eq!(actor(&Value::Null), None);
}

#[test]
fn the_newest_reviews_are_read_so_a_cut_loses_only_old_ones() {
    let q = query(&[7]);
    assert!(q.contains("reviews(last: 100)"), "{q}");
    for actor in ["author { __typename login }", "creator { __typename login }"] {
        assert!(q.contains(actor), "{actor}");
    }
}

#[test]
fn check_runs_and_statuses_map_to_the_models_states_and_posters() {
    let snap = snapshot(&reply(&[(7, node())]), 7).unwrap().unwrap();
    let by = |name: &str| snap.checks.iter().find(|c| c.name == name).unwrap().clone();
    let test = by("ci / test");
    assert_eq!(
        (test.kind, test.state, test.required),
        (CheckKind::Run, CheckState::Passed, true),
        "neutral passes"
    );
    assert_eq!(
        test.poster,
        Some(Poster {
            login: "github-actions[bot]".into(),
            maintainer: false
        })
    );
    assert_eq!(
        (test.description.as_str(), test.summary.as_str()),
        ("All good", "12 passed")
    );
    assert_eq!(
        test.updated_at,
        T + 300,
        "a finished run counts from its completion"
    );
    assert_eq!(test.commit, "aaa111");
    let lint = by("lint");
    assert_eq!(
        (lint.state, lint.poster, lint.updated_at),
        (CheckState::Pending, None, T + 60)
    );
    assert_eq!(by("e2e").state, CheckState::Failed);
    assert_eq!(by("old").state, CheckState::Cancelled);
    assert_eq!(
        by("odd").state,
        CheckState::Pending,
        "an unknown conclusion is the safe side"
    );
    let door = by("Slice / door");
    assert_eq!(
        (door.kind, door.state),
        (CheckKind::Status, CheckState::Passed)
    );
    assert_eq!(
        door.poster,
        Some(Poster {
            login: "kk".into(),
            maintainer: false
        })
    );
    assert_eq!(door.description, "Two-way door");
    let deploy = by("deploy");
    assert_eq!(
        (deploy.state, deploy.required, deploy.poster),
        (CheckState::Failed, true, None)
    );
    assert_eq!(
        by("preview").state,
        CheckState::Pending,
        "expected is still to come"
    );
}

/// Both sides take "the newest run" from the same order: oldest first by time, GitHub's order among equals. A run's
/// suite is `<app id>/<check suite id>`, as the merge App builds it from REST.
#[test]
fn checks_come_oldest_first_with_each_runs_app_and_suite() {
    let mut pr = node();
    pr["commits"]["nodes"][0]["commit"]["statusCheckRollup"]["contexts"]["nodes"] = json!([
        {"__typename": "CheckRun", "name": "test", "status": "COMPLETED", "conclusion": "SUCCESS",
         "completedAt": "2026-12-01T10:09:00Z", "checkSuite": {"databaseId": 222, "app": {"databaseId": 15368, "slug": "github-actions"}}},
        {"__typename": "CheckRun", "name": "test", "status": "COMPLETED", "conclusion": "FAILURE",
         "completedAt": "2026-12-01T10:01:00Z", "checkSuite": {"databaseId": 111, "app": {"databaseId": 99, "slug": "other-ci"}}},
        {"__typename": "CheckRun", "name": "same-time-a", "status": "COMPLETED", "conclusion": "SUCCESS",
         "completedAt": "2026-12-01T10:05:00Z", "checkSuite": {"databaseId": 7, "app": null}},
        {"__typename": "CheckRun", "name": "same-time-b", "status": "COMPLETED", "conclusion": "SUCCESS",
         "completedAt": "2026-12-01T10:05:00Z", "checkSuite": null},
        {"__typename": "StatusContext", "context": "deploy", "state": "SUCCESS", "createdAt": "2026-12-01T10:03:00Z"},
    ]);
    let snap = snapshot(&reply(&[(7, pr)]), 7).unwrap().unwrap();
    let order: Vec<(&str, &str)> = snap
        .checks
        .iter()
        .map(|c| (c.name.as_str(), c.suite.as_str()))
        .collect();
    assert_eq!(
        order,
        [
            ("test", "99/111"),
            ("deploy", ""),
            ("same-time-a", ""),
            ("same-time-b", ""),
            ("test", "15368/222"),
        ]
    );
}

/// Each list GitHub cut short is named for reading again; checks also when the last commit isn't the head. Required
/// checks and `Slice merge` runs come only from the head.
#[test]
fn extras_name_the_lists_to_read_again_and_the_apps_runs() {
    let quiet = extras(&reply(&[(7, node())]), 7);
    assert_eq!(quiet.more, More::default());
    assert!(
        quiet
            .required
            .contains(&(CheckKind::Run, "ci / test".into()))
    );
    assert!(quiet.app_runs.is_empty());
    let mut pr = node();
    pr["baseRefOid"] = json!("bbb222");
    pr["reviews"]["pageInfo"] = json!({"hasPreviousPage": true});
    pr["comments"]["pageInfo"] = json!({"hasPreviousPage": true});
    pr["labels"]["pageInfo"] = json!({"hasNextPage": true});
    let contexts = &mut pr["commits"]["nodes"][0]["commit"]["statusCheckRollup"]["contexts"];
    contexts["pageInfo"] = json!({"hasNextPage": true});
    contexts["nodes"].as_array_mut().unwrap().push(
        json!({"__typename": "CheckRun", "databaseId": 777,
        "name": " Slice merge ", "status": "COMPLETED", "conclusion": "NEUTRAL",
        "checkSuite": {"databaseId": 9, "app": {"databaseId": 15368, "slug": "slice-merge-kk"}}}),
    );
    let busy = extras(&reply(&[(7, pr.clone())]), 7);
    assert_eq!(busy.base_sha, "bbb222");
    assert_eq!(
        busy.more,
        More {
            reviews: true,
            comments: true,
            labels: true,
            checks: true
        }
    );
    let runs: Vec<(&str, u64, Option<&String>, bool)> = busy
        .app_runs
        .iter()
        .map(|r| (r.slug.as_str(), r.id, r.text.as_ref(), r.version.is_empty()))
        .collect();
    assert_eq!(runs, [("slice-merge-kk", 777, None, false)]);
    // The last commit isn't the head: none of its checks count as the head's.
    pr["commits"]["nodes"][0]["commit"]["statusCheckRollup"]["contexts"]["pageInfo"] = json!({});
    pr["commits"]["nodes"][0]["commit"]["oid"] = json!("ccc333");
    let behind = extras(&reply(&[(7, pr)]), 7);
    assert!(behind.more.checks);
    assert!(behind.required.is_empty() && behind.app_runs.is_empty());
}

#[test]
fn mergeability_states_and_drafts_map_as_the_model_documents() {
    for (mergeable, status, want) in [
        ("MERGEABLE", "CLEAN", Mergeable::Clean),
        ("MERGEABLE", "UNSTABLE", Mergeable::Unstable),
        ("MERGEABLE", "BLOCKED", Mergeable::Blocked),
        ("MERGEABLE", "BEHIND", Mergeable::Behind),
        ("CONFLICTING", "BLOCKED", Mergeable::Dirty),
        ("UNKNOWN", "DIRTY", Mergeable::Dirty),
        ("MERGEABLE", "DRAFT", Mergeable::Draft),
        ("UNKNOWN", "UNKNOWN", Mergeable::Unknown),
        ("UNKNOWN", "SOMETHING_NEW", Mergeable::Unknown),
    ] {
        let mut pr = node();
        pr["mergeable"] = json!(mergeable);
        pr["mergeStateStatus"] = json!(status);
        assert_eq!(
            snapshot(&reply(&[(7, pr)]), 7).unwrap().unwrap().mergeable,
            want,
            "{mergeable} {status}"
        );
    }
    for (state, draft, want) in [
        ("OPEN", true, PrState::Draft),
        ("MERGED", false, PrState::Merged),
        ("CLOSED", true, PrState::Closed),
    ] {
        let mut pr = node();
        pr["state"] = json!(state);
        pr["isDraft"] = json!(draft);
        assert_eq!(
            snapshot(&reply(&[(7, pr)]), 7).unwrap().unwrap().state,
            want
        );
    }
    let mut pr = node();
    pr["state"] = json!("WHATEVER");
    assert!(snapshot(&reply(&[(7, pr)]), 7).is_err());
}

#[test]
fn sparse_or_missing_fields_read_as_unknown_not_as_met() {
    let mut pr = node();
    pr["reviewDecision"] = Value::Null;
    pr["reviewThreads"] = json!({"totalCount": 150, "nodes": [{"isResolved": true}]});
    pr["commits"] = json!({"nodes": []});
    pr["author"] = Value::Null;
    pr["headRefOid"] = Value::Null;
    let snap = snapshot(&reply(&[(7, pr)]), 7).unwrap().unwrap();
    assert_eq!(snap.review_decision, None);
    assert_eq!(snap.unresolved_threads, None, "more threads than were read");
    assert!(snap.checks.is_empty());
    assert_eq!(snap.author, "ghost");
    assert_eq!(snap.head, "", "an unknown head is on no commit");
}

#[test]
fn a_missing_or_mismatched_pull_request_is_told_apart() {
    assert_eq!(snapshot(&reply(&[(7, Value::Null)]), 7).unwrap(), None);
    assert_eq!(snapshot(&json!({"repository": {}}), 9).unwrap(), None);
    let mut other = node();
    other["number"] = json!(8);
    assert!(snapshot(&reply(&[(7, other)]), 7).is_err());
}

#[test]
fn the_query_names_each_pull_request_and_its_required_checks_by_number() {
    let q = query(&[42, 7]);
    assert!(q.starts_with("query MergeSnapshots("));
    assert!(q.contains("pr42: pullRequest(number: 42)"));
    assert!(q.contains("pr7: pullRequest(number: 7)"));
    assert!(q.contains("isRequired(pullRequestNumber: 42)"));
    assert!(q.contains("isRequired(pullRequestNumber: 7)"));
    assert_eq!(q.matches('{').count(), q.matches('}').count());
}

#[test]
fn numbers_come_in_list_order() {
    let data = json!({"repository": {"pullRequests": {"nodes": [{"number": 9}, {"number": 3}]}}});
    assert_eq!(numbers(&data).unwrap(), [9, 3]);
    assert!(numbers(&json!({"repository": null})).is_err());
    assert!(
        numbers(&json!({"repository": {"pullRequests": {"nodes": [{"number": -1}]}}})).is_err()
    );
}

#[test]
fn head_since_parts_take_the_newest_push_of_this_head_and_the_first_suite() {
    let data = json!({"repository": {"pullRequest": {"timelineItems": {"nodes": [
        {"createdAt": "2026-12-01T10:00:00Z", "afterCommit": {"oid": "aaa111"}},
        {"createdAt": "2026-12-01T10:30:00Z", "afterCommit": {"oid": "bbb222"}},
        {"createdAt": "2026-12-01T11:00:00Z", "afterCommit": {"oid": "aaa111"}},
        {"createdAt": "2026-12-01T12:00:00Z", "afterCommit": null},
    ]}}}});
    assert_eq!(force_pushed(&data, "aaa111"), Some(T + 3600));
    assert_eq!(force_pushed(&data, "ccc333"), None);
    assert_eq!(force_pushed(&data, ""), None);
    assert_eq!(force_pushed(&json!({}), "aaa111"), None);
    let suites = json!({"total_count": 3, "check_suites": [
        {"created_at": "2026-12-01T10:05:00Z"}, {"created_at": "2026-12-01T10:01:00Z"}, {"created_at": "bad"},
    ]});
    assert_eq!(first_suite(&suites), Some(T + 60));
    assert_eq!(
        first_suite(&json!({"total_count": 0, "check_suites": []})),
        None
    );
}

#[test]
fn only_maintain_and_admin_roles_maintain() {
    assert!(maintains(
        &json!({"permission": "admin", "role_name": "admin"})
    ));
    assert!(maintains(
        &json!({"permission": "write", "role_name": "maintain"})
    ));
    assert!(!maintains(
        &json!({"permission": "write", "role_name": "write"})
    ));
    assert!(!maintains(
        &json!({"permission": "read", "role_name": "triage"})
    ));
    assert!(!maintains(&json!({})));
}

#[test]
fn the_rules_file_decodes_from_githubs_base64() {
    let yaml = "version: 1\nrules: []\n# é\n";
    let reply = json!({"type": "file", "encoding": "base64", "sha": "b10b",
        "content": "dmVyc2lvbjogMQpydWxlczog\nW10KIyDDqQo=\n"});
    let Fetched::Read(read) = file_read(&reply, "main", super::super::RULES_PATH) else {
        panic!("not read")
    };
    assert_eq!(
        read,
        RulesRead {
            branch: "main".into(),
            yaml: Some(yaml.into()),
            blob: Some("b10b".into())
        }
    );
    assert_eq!(base64(""), Some(vec![]));
    assert_eq!(base64("YQ=="), Some(b"a".to_vec()));
    assert_eq!(base64("YWI="), Some(b"ab".to_vec()));
    assert_eq!(base64("YW*="), None);
    assert_eq!(base64("YQ==YQ"), None, "nothing after the padding");
}

/// Each way a file can't be read, named for the file it is: the merge App's words, so both say the same.
#[test]
fn an_unreadable_file_says_why_and_names_the_file() {
    let reply = json!({"type": "file", "encoding": "base64", "sha": "5e77", "content": "YQ=="});
    let why = |reply: &Value, path: &str| match file_read(reply, "main", path) {
        Fetched::Unreadable { read, why } => {
            assert_eq!((read.branch.as_str(), read.yaml), ("main", None));
            why
        }
        Fetched::Read(read) => panic!("read {read:?}"),
    };
    let settings = rules::SETTINGS_PATH;
    let mut bad = reply.clone();
    bad["content"] = json!("//79");
    assert_eq!(
        why(&bad, settings),
        "The review settings file isn't UTF-8 text"
    );
    assert_eq!(
        why(&bad, super::super::RULES_PATH),
        "The rules file isn't UTF-8 text"
    );
    let mut link = reply.clone();
    link["type"] = json!("symlink");
    assert_eq!(
        why(&link, settings),
        "The review settings file isn't a plain file"
    );
    assert_eq!(
        why(&json!([{"name": "a"}]), settings),
        "The review settings file is a folder, not a file"
    );
    let mut large = reply.clone();
    large["encoding"] = json!("none");
    large["content"] = json!("");
    assert_eq!(
        why(&large, settings),
        "GitHub didn't send the text of the review settings file; keep it under 1 MiB"
    );
    let mut garbled = reply.clone();
    garbled["content"] = json!("Y*==");
    assert_eq!(
        why(&garbled, settings),
        "GitHub sent the review settings file in a form that couldn't be decoded"
    );
    // Over 1 MiB once decoded: "aaa" is "YWFh".
    let mut huge = reply.clone();
    huge["content"] = json!("YWFh".repeat(1024 * 1024 / 3 + 1));
    assert_eq!(
        why(&huge, settings),
        "The review settings file is over 1 MiB"
    );
    let mut no_sha = reply;
    no_sha["sha"] = Value::Null;
    assert_eq!(
        why(&no_sha, settings),
        "GitHub didn't send the review settings file's version"
    );
}

#[test]
fn head_files_keep_githubs_counts_renames_and_review_fingerprints() {
    let entries = [
        json!({"filename": "src/a.rs", "additions": 3, "deletions": 1, "sha": "f1", "patch": "@@ -1 +1 @@\n-a\n+b"}),
        json!({"filename": "src/new.rs", "previous_filename": "src/old.rs", "additions": 0, "deletions": 0, "sha": "f2"}),
    ];
    let files = head_files(&entries, "aaa111").unwrap();
    assert_eq!(files.head, "aaa111");
    assert_eq!(
        files.changed.unwrap(),
        [
            rules::Changed {
                path: "src/a.rs".into(),
                added: 3,
                removed: 1
            },
            rules::Changed {
                path: "src/new.rs".into(),
                added: 0,
                removed: 0
            },
        ]
    );
    assert_eq!(files.moved_from, ["src/old.rs"]);
    let mut diff = FileDiff::new("src/a.rs", "@@ -1 +1 @@\n-a\n+b");
    diff.blob = Some("f1".into());
    assert_eq!(
        files.fingerprints[0],
        (
            "src/a.rs".to_owned(),
            crate::guide::memory::fingerprint(&diff)
        )
    );
    assert!(head_files(&[json!({"additions": 1})], "aaa111").is_err());
    assert_eq!(head_files(&[], "aaa111").unwrap().changed, Some(vec![]));
    let many: Vec<Value> = (0..MOST_FILES)
        .map(|i| json!({"filename": format!("f{i}")}))
        .collect();
    assert_eq!(
        head_files(&many, "aaa111").unwrap().changed,
        None,
        "GitHub's list stops at 3,000"
    );
}

#[test]
fn a_rename_without_a_patch_has_an_empty_one_and_a_binary_none() {
    let entries = [
        json!({"filename": "src/new.rs", "previous_filename": "src/old.rs", "status": "renamed", "additions": 0,
            "deletions": 0}),
        json!({"filename": "logo.png", "status": "modified", "additions": 0, "deletions": 0}),
    ];
    let files = head_files(&entries, "aaa111").unwrap();
    assert_eq!(files.patches[0].patch.as_deref(), Some(""));
    assert_eq!(files.patches[1].patch, None);
}

#[test]
fn the_merge_base_is_compares_else_the_base_commit() {
    let reply = json!({"merge_base_commit": {"sha": "f0rk000"}});
    assert_eq!(merge_base(&reply, "babe000"), "f0rk000");
    // Page 2 when the head is 0 or 1 commits ahead: nothing left to list, and still the merge base.
    for (status, ahead) in [("identical", 0), ("ahead", 1)] {
        let reply = json!({"status": status, "ahead_by": ahead, "total_commits": ahead,
            "merge_base_commit": {"sha": "f0rk000"}, "commits": [], "files": []});
        assert_eq!(merge_base(&reply, "babe000"), "f0rk000");
    }
    for none in [
        json!({}),
        json!({"merge_base_commit": {"sha": "  "}}),
        json!({"merge_base_commit": null}),
    ] {
        assert_eq!(merge_base(&none, "babe000"), "babe000");
    }
}
