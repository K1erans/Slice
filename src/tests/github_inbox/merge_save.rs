//! The merge rule editor's GitHub reads and writes, against the fixture `gh`: recent bot posts, whether the default
//! branch is protected, and saving the rules file as a commit or a pull request.
use crate::github::{BotPost, RULES_PATH, Repo, SaveHow, Saved};
use crate::local::Location;
use serde_json::{Value, json};
use std::{env, fs};

/// A test whose body runs in the inbox fixture child (cwd = the fixture dir, fake `gh` on PATH).
macro_rules! rig {
    ($name:ident, $body:expr) => {
        #[test]
        fn $name() {
            if env::var_os("SLICE_INBOX_FIXTURE").is_some() {
                $body();
                return;
            }
            super::in_fixture(concat!("merge_save::", stringify!($name)), None);
        }
    };
}

fn repo() -> Repo {
    Repo {
        location: Location::Local(env::current_dir().unwrap()),
        name: "test/project".into(),
        login: "tester".into(),
        branch: "topic/one".into(),
        commit: String::new(),
        base: "main".into(),
        methods: Vec::new(),
    }
}

/// Writes `name` (`rest/…` or `reply/…`) in the fixture dir.
fn canned(name: &str, text: &str) {
    fs::create_dir_all(name.rsplit_once('/').unwrap().0).unwrap();
    fs::write(name, text).unwrap();
}

fn requests() -> Vec<String> {
    fs::read_to_string("requests")
        .unwrap_or_default()
        .lines()
        .map(String::from)
        .collect()
}

fn bodies() -> Vec<Value> {
    let text = fs::read_to_string("request-bodies").unwrap_or_default();
    text.lines()
        .filter(|l| !l.is_empty())
        .map(|l| serde_json::from_str(l).unwrap())
        .collect()
}

const CONTENTS: &str = "repos/test/project/contents/.github/slice-merge.yml";
const YAML: &str = "rules: []\n";
const YAML_BASE64: &str = "cnVsZXM6IFtdCg==";

rig!(a_commit_save_puts_the_file_on_the_default_branch, || {
    canned(
        "reply/PUT_repos_test_project_contents_.github_slice-merge.yml.json",
        r#"{"content":{"sha":"b2"},"commit":{"sha":"c0ffee"}}"#,
    );
    let how = SaveHow::Commit {
        message: "Update merge rules".into(),
    };
    let saved = repo()
        .save_file(RULES_PATH, YAML, Some("b1"), &how)
        .unwrap();
    assert_eq!(
        saved,
        Saved::Committed {
            commit: "c0ffee".into()
        }
    );
    assert_eq!(requests(), [format!("PUT {CONTENTS}")]);
    assert_eq!(
        bodies(),
        [
            json!({"message": "Update merge rules", "content": YAML_BASE64, "sha": "b1", "branch": "main"})
        ]
    );
});

rig!(a_commit_save_creating_the_file_sends_no_sha, || {
    canned(
        "reply/PUT_repos_test_project_contents_.github_slice-merge.yml.json",
        r#"{"commit":{"sha":"c0ffee"}}"#,
    );
    let how = SaveHow::Commit {
        message: "Add merge rules".into(),
    };
    assert_eq!(
        repo().save_file(RULES_PATH, YAML, None, &how),
        Ok(Saved::Committed {
            commit: "c0ffee".into()
        })
    );
    assert_eq!(bodies()[0].get("sha"), None);
});

rig!(a_pull_request_save_branches_commits_and_opens, || {
    canned(
        "rest/repos_test_project_git_ref_heads_main.json",
        r#"{"object":{"sha":"base1"}}"#,
    );
    canned(
        "reply/POST_repos_test_project_pulls.json",
        r#"{"number":7,"html_url":"https://github.com/test/project/pull/7"}"#,
    );
    let how = SaveHow::PullRequest {
        title: "Merge rules".into(),
        body: "Adds a rule.".into(),
    };
    let saved = repo()
        .save_file(RULES_PATH, YAML, Some("b1"), &how)
        .unwrap();
    assert_eq!(
        saved,
        Saved::Opened {
            number: 7,
            url: "https://github.com/test/project/pull/7".into()
        }
    );
    assert_eq!(
        requests(),
        [
            "POST repos/test/project/git/refs".to_owned(),
            format!("PUT {CONTENTS}"),
            "POST repos/test/project/pulls".to_owned()
        ]
    );
    let bodies = bodies();
    let reference = bodies[0]["ref"].as_str().unwrap();
    let branch = reference
        .strip_prefix("refs/heads/slice/merge-rules-")
        .expect("a slice/merge-rules-<secs> ref");
    assert!(branch.parse::<u64>().is_ok(), "{reference}");
    assert_eq!(bodies[0]["sha"], "base1");
    let branch = reference.strip_prefix("refs/heads/").unwrap();
    assert_eq!(
        bodies[1],
        json!({"message": "Merge rules", "content": YAML_BASE64, "sha": "b1", "branch": branch})
    );
    assert_eq!(
        bodies[2],
        json!({"title": "Merge rules", "body": "Adds a rule.", "head": branch, "base": "main"})
    );
});

rig!(a_stale_blob_returns_githubs_message, || {
    let message = "gh: .github/slice-merge.yml does not match b1 (HTTP 409)";
    canned(
        "reply/PUT_repos_test_project_contents_.github_slice-merge.yml.err",
        message,
    );
    let how = SaveHow::Commit {
        message: "Update merge rules".into(),
    };
    assert_eq!(
        repo().save_file(RULES_PATH, YAML, Some("b1"), &how),
        Err(message.into())
    );
    assert_eq!(requests().len(), 1, "a write is never retried");
});

rig!(a_failed_pull_request_step_names_the_branch_it_left, || {
    canned(
        "rest/repos_test_project_git_ref_heads_main.json",
        r#"{"object":{"sha":"base1"}}"#,
    );
    canned(
        "reply/POST_repos_test_project_pulls.err",
        "gh: Validation Failed (HTTP 422)",
    );
    let how = SaveHow::PullRequest {
        title: "Merge rules".into(),
        body: String::new(),
    };
    let error = repo()
        .save_file(RULES_PATH, YAML, Some("b1"), &how)
        .unwrap_err();
    assert!(error.contains("Validation Failed (HTTP 422)"), "{error}");
    assert!(error.contains("slice/merge-rules-"), "{error}");
    assert_eq!(requests().len(), 3, "nothing is deleted");
});

rig!(a_rejected_save_fails_cleanly, || {
    fs::write("reject", "").unwrap();
    let commit = SaveHow::Commit {
        message: "Update merge rules".into(),
    };
    assert_eq!(
        repo().save_file(RULES_PATH, YAML, Some("b1"), &commit),
        Err("Permission denied".into())
    );
    canned(
        "rest/repos_test_project_git_ref_heads_main.json",
        r#"{"object":{"sha":"base1"}}"#,
    );
    let pr = SaveHow::PullRequest {
        title: "Merge rules".into(),
        body: String::new(),
    };
    let error = repo()
        .save_file(RULES_PATH, YAML, Some("b1"), &pr)
        .unwrap_err();
    assert_eq!(
        error, "Permission denied",
        "no branch was made, so none is named"
    );
    assert_eq!(requests().len(), 2, "one refused write each, nothing after");
});

const BRANCH: &str = "rest/repos_test_project_branches_main.json";
const RULES: &str = "rest/repos_test_project_rules_branches_main.json";

rig!(protected_by_the_branch_flag, || {
    canned(BRANCH, r#"{"name":"main","protected":true}"#);
    canned(RULES, "[]");
    assert_eq!(repo().base_protected(), Ok(true));
});

rig!(protected_by_a_ruleset, || {
    canned(BRANCH, r#"{"name":"main","protected":false}"#);
    canned(
        RULES,
        r#"[{"type":"deletion"},{"type":"pull_request","parameters":{}}]"#,
    );
    assert_eq!(repo().base_protected(), Ok(true));
});

rig!(unprotected_with_harmless_rules, || {
    canned(BRANCH, r#"{"name":"main","protected":false}"#);
    canned(RULES, r#"[{"type":"deletion"},{"type":"creation"}]"#);
    assert_eq!(repo().base_protected(), Ok(false));
});

rig!(a_failed_protection_read_is_an_error, || {
    canned(BRANCH, r#"{"name":"main","protected":false}"#);
    canned(
        "rest/repos_test_project_rules_branches_main.err",
        "gh: Not Found (HTTP 404)",
    );
    assert_eq!(
        repo().base_protected(),
        Err("gh: Not Found (HTTP 404)".into())
    );
    canned(
        "rest/repos_test_project_branches_main.err",
        "gh: Server Error (HTTP 500)",
    );
    assert!(repo().base_protected().is_err());
});

rig!(bot_posts_from_every_source_newest_first, || {
    let bot = |login: &str| json!({"__typename": "Bot", "login": login});
    let human = json!({"__typename": "User", "login": "sam"});
    let reply = json!({"data": {"repository": {"pullRequests": {
        "pageInfo": {"hasNextPage": false, "endCursor": null},
        "nodes": [
            {"number": 9,
             "comments": {"nodes": [
                {"author": bot("greptile-apps"), "body": "Confidence 4/5", "updatedAt": "2026-12-10T10:00:00Z"},
                {"author": human, "body": "LGTM", "updatedAt": "2026-12-10T11:00:00Z"},
                {"author": bot("renovate"), "body": "  \n", "updatedAt": "2026-12-10T12:00:00Z"},
             ]},
             "reviews": {"nodes": [
                {"author": bot("coderabbitai"), "body": "Looks fine", "submittedAt": "2026-12-10T09:00:00Z",
                 "updatedAt": "2026-12-10T13:00:00Z"},
                {"author": human, "body": "Approved", "submittedAt": "2026-12-10T14:00:00Z",
                 "updatedAt": "2026-12-10T14:00:00Z"},
             ]},
             "commits": {"nodes": [{"commit": {
                "checkSuites": {"nodes": [{"app": {"slug": "greptile-apps"}, "checkRuns": {"nodes": [
                    {"title": "Score 4", "summary": "Two issues", "completedAt": "2026-12-10T08:00:00Z",
                     "startedAt": "2026-12-10T07:00:00Z"},
                ]}}]},
                "status": {"contexts": [
                    {"creator": bot("ci-bot"), "description": "All good", "createdAt": "2026-12-10T07:30:00Z"},
                    {"creator": human, "description": "Manual", "createdAt": "2026-12-10T15:00:00Z"},
                ]},
             }}]}},
        ],
    }}}});
    super::gql("BotPosts", reply);
    let posts = repo().bot_posts(5).unwrap();
    // 2026-12-10T00:00:00Z, plus the hour and minute.
    let post = |author: &str, text: &str, h: i64, m: i64| BotPost {
        pr: 9,
        author: author.into(),
        text: text.into(),
        at: 1_796_860_800 + h * 3600 + m * 60,
    };
    assert_eq!(
        posts,
        [
            post("coderabbitai[bot]", "Looks fine", 13, 0),
            post("greptile-apps[bot]", "Confidence 4/5", 10, 0),
            post("greptile-apps[bot]", "Score 4\n\nTwo issues", 8, 0),
            post("ci-bot[bot]", "All good", 7, 30),
        ]
    );
});

rig!(no_recent_pull_requests_means_no_posts, || {
    super::gql(
        "BotPosts",
        json!({"data": {"repository": {"pullRequests": {"pageInfo": {"hasNextPage": false}, "nodes": []}}}}),
    );
    assert_eq!(repo().bot_posts(10), Ok(Vec::new()));
    assert_eq!(repo().bot_posts(0), Ok(Vec::new()));
});

// ---------------------------------------------------------------------------
// The review settings file, read and saved by path.

const SETTINGS: &str = "repos/test/project/contents/.github/slice-review.yml";
const SETTINGS_YAML: &str = "risk:\n  sensitive: [billing/**]\n";

rig!(
    the_review_settings_file_is_read_from_the_default_branch,
    || {
        use slice_core::rules::SETTINGS_PATH;
        let missing = repo().repo_file(SETTINGS_PATH).unwrap();
        assert_eq!(
            (missing.branch.as_str(), missing.yaml, missing.blob),
            ("main", None, None),
            "the fixture answers 404"
        );
        canned(
            "rest/repos_test_project_contents_.github_slice-review.yml_ref_main.json",
            &json!({"type": "file", "encoding": "base64", "sha": "5e77",
            "content": "cmlzazoKICBzZW5zaXRpdmU6IFtiaWxsaW5nLyoqXQo="})
            .to_string(),
        );
        let read = repo().repo_file(SETTINGS_PATH).unwrap();
        assert_eq!(read.yaml.as_deref(), Some(SETTINGS_YAML));
        assert_eq!(read.blob.as_deref(), Some("5e77"));
        assert_eq!(requests(), Vec::<String>::new(), "reads write nothing");
    }
);

rig!(
    a_commit_save_puts_the_review_settings_on_the_default_branch,
    || {
        use slice_core::rules::SETTINGS_PATH;
        canned(
            "reply/PUT_repos_test_project_contents_.github_slice-review.yml.json",
            r#"{"commit":{"sha":"5e7c0de"}}"#,
        );
        let how = SaveHow::Commit {
            message: "Add Slice review settings".into(),
        };
        assert_eq!(
            repo().save_file(SETTINGS_PATH, SETTINGS_YAML, None, &how),
            Ok(Saved::Committed {
                commit: "5e7c0de".into()
            })
        );
        assert_eq!(requests(), [format!("PUT {SETTINGS}")]);
        assert_eq!(
            bodies(),
            [json!({"message": "Add Slice review settings",
            "content": "cmlzazoKICBzZW5zaXRpdmU6IFtiaWxsaW5nLyoqXQo=", "branch": "main"})],
            "a new file: no sha"
        );
    }
);

rig!(
    a_pull_request_save_of_the_review_settings_names_its_branch,
    || {
        use slice_core::rules::SETTINGS_PATH;
        canned(
            "rest/repos_test_project_git_ref_heads_main.json",
            r#"{"object":{"sha":"base1"}}"#,
        );
        canned(
            "reply/POST_repos_test_project_pulls.json",
            r#"{"number":8,"html_url":"https://github.com/test/project/pull/8"}"#,
        );
        let how = SaveHow::PullRequest {
            title: "Update Slice review settings".into(),
            body: String::new(),
        };
        assert_eq!(
            repo().save_file(SETTINGS_PATH, SETTINGS_YAML, Some("5e77"), &how),
            Ok(Saved::Opened {
                number: 8,
                url: "https://github.com/test/project/pull/8".into()
            })
        );
        assert_eq!(
            requests(),
            [
                "POST repos/test/project/git/refs".to_owned(),
                format!("PUT {SETTINGS}"),
                "POST repos/test/project/pulls".to_owned()
            ]
        );
        let bodies = bodies();
        let reference = bodies[0]["ref"].as_str().unwrap();
        assert!(
            reference
                .strip_prefix("refs/heads/slice/review-settings-")
                .is_some_and(|secs| secs.parse::<u64>().is_ok()),
            "{reference}"
        );
        assert_eq!(bodies[1]["sha"], "5e77");
        assert_eq!(
            bodies[1]["branch"],
            reference.strip_prefix("refs/heads/").unwrap()
        );
    }
);

rig!(
    a_pull_request_save_of_the_wiki_setup_uses_its_own_branch_name,
    || {
        let wiki_path = slice_core::wiki::setup::WIKI_SETUP_PATH;
        canned(
            "rest/repos_test_project_git_ref_heads_main.json",
            r#"{"object":{"sha":"deadbeef"}}"#,
        );
        canned(
            "reply/POST_repos_test_project_git_refs.json",
            r#"{"ref":"refs/heads/slice/wiki-setup-1"}"#,
        );
        canned(
            "reply/PUT_repos_test_project_contents_.github_slice-wiki.yml.json",
            r#"{"commit":{"sha":"c0ffee"}}"#,
        );
        canned(
            "reply/POST_repos_test_project_pulls.json",
            r#"{"number":12,"html_url":"https://github.com/test/project/pull/12"}"#,
        );
        let how = SaveHow::PullRequest {
            title: "Add AutoWiki setup".into(),
            body: "Updates `.github/slice-wiki.yml` from Slice's AutoWiki setup.".into(),
        };
        assert_eq!(
            repo().save_file(wiki_path, "version: 1\n", None, &how),
            Ok(Saved::Opened {
                number: 12,
                url: "https://github.com/test/project/pull/12".into()
            })
        );
        let bodies = bodies();
        let reference = bodies[0]["ref"].as_str().unwrap();
        assert!(
            reference
                .strip_prefix("refs/heads/slice/wiki-setup-")
                .is_some_and(|secs| secs.parse::<u64>().is_ok()),
            "{reference}"
        );
    }
);
