//! Commits and PR stack data from GitHub's REST API, against the fixture `gh`.
use super::*;
use crate::history::{self, Source};

/// The fixture repository as `Repo::connect` would describe it, without the UI.
fn repo() -> github::Repo {
    github::Repo {
        location: crate::local::Location::Local(env::current_dir().unwrap()),
        name: "test/project".into(),
        login: "tester".into(),
        branch: "topic/one".into(),
        commit: String::new(),
        base: "main".into(),
        methods: Vec::new(),
    }
}

fn pull(number: u32) -> Source {
    Source::Pull {
        repo: repo(),
        number,
    }
}

/// Writes the fake `gh`'s reply to a REST GET of `endpoint`.
fn rest(endpoint: &str, reply: Value) {
    fs::create_dir_all("rest").unwrap();
    let name: String = endpoint
        .chars()
        .map(|c| if "/?=".contains(c) { '_' } else { c })
        .collect();
    fs::write(format!("rest/{name}.json"), reply.to_string()).unwrap();
}

fn sha(n: usize) -> String {
    format!("{n:040x}")
}

fn entry(n: usize, message: &str) -> Value {
    json!({
        "sha": sha(n),
        "commit": {"message": message, "author": {"name": "Sam Doe", "date": "2026-12-14T09:10:00Z"}},
        "author": {"login": "sam"},
    })
}

/// Runs `name` in the fixture as a child test process.
fn fixture(name: &str, body: fn()) {
    if env::var_os("SLICE_INBOX_FIXTURE").is_some() {
        body();
        return;
    }
    in_fixture(&format!("history::{name}"), None);
}

#[test]
fn history_pr_commits_newest_first_capped_and_deduplicated() {
    fixture(
        "history_pr_commits_newest_first_capped_and_deduplicated",
        || {
            // GitHub lists oldest first, in pages; 102 entries, one repeated.
            let mut first: Vec<Value> = (0..60).map(|n| entry(n, &format!("Commit {n}"))).collect();
            first[1] = entry(1, "Fix \u{202e}txt.exe\u{200b}\n\nWhy:\n- \u{7}because");
            first[2]["author"] = Value::Null;
            let mut second: Vec<Value> = (60..101)
                .map(|n| entry(n, &format!("Commit {n}")))
                .collect();
            second.push(entry(30, "Commit 30"));
            rest(
                "repos/test/project/pulls/42/commits?per_page=100",
                json!([first, second]),
            );
            let commits = history::commits(&pull(42)).unwrap();
            assert_eq!(commits.len(), 100, "at most 100");
            assert_eq!(commits[0].sha, sha(100), "newest first");
            assert_eq!(commits[0].summary, "Commit 100");
            assert_eq!(commits.iter().filter(|c| c.sha == sha(30)).count(), 1);
            let fix = commits.iter().find(|c| c.sha == sha(1)).unwrap();
            assert_eq!(fix.summary, "Fix txt.exe");
            assert_eq!(fix.description, "Why:\n- because");
            assert_eq!(fix.author, "sam");
            assert_eq!(
                commits.iter().find(|c| c.sha == sha(2)).unwrap().author,
                "Sam Doe"
            );
            assert!(
                commits
                    .iter()
                    .all(|c| c.files.is_empty() && !c.age.is_empty())
            );
            assert!(
                commits.iter().all(|c| c.sha != sha(0)),
                "the oldest falls past the cap"
            );
        },
    );
}

#[test]
fn history_pr_commits_empty_malformed_and_failed_replies() {
    fixture(
        "history_pr_commits_empty_malformed_and_failed_replies",
        || {
            rest(
                "repos/test/project/pulls/7/commits?per_page=100",
                json!([[]]),
            );
            assert!(history::commits(&pull(7)).unwrap().is_empty());
            rest(
                "repos/test/project/pulls/8/commits?per_page=100",
                json!([[{"commit": {"message": "x"}}]]),
            );
            assert!(history::commits(&pull(8)).is_err(), "no sha");
            rest(
                "repos/test/project/pulls/9/commits?per_page=100",
                json!({"message": "Not Found"}),
            );
            assert!(history::commits(&pull(9)).is_err());
            rest(
                "repos/test/project/pulls/10/commits?per_page=100",
                json!([[entry(1, "a")], [{"sha": "../../x", "commit": {}}]]),
            );
            assert!(
                history::commits(&pull(10)).is_err(),
                "a sha that is not a commit id"
            );
            let error = history::commits(&pull(11)).unwrap_err();
            assert!(error.contains("Unexpected endpoint"), "{error}");
        },
    );
}

#[test]
fn history_one_pr_commit_files_across_pages() {
    fixture("history_one_pr_commit_files_across_pages", || {
        let id = sha(5);
        let page = |files: Value| json!({"sha": id, "files": files});
        rest(
            &format!("repos/test/project/commits/{id}?per_page=100"),
            json!([
                page(
                    json!([{"filename": "src/a.rs", "sha": "b1", "patch": "@@ -1 +1 @@\n-old\n+new"}])
                ),
                page(json!([{"filename": "logo.png", "sha": "b2"}])),
            ]),
        );
        let files = history::files(&pull(42), &id).unwrap();
        let paths: Vec<_> = files.iter().map(|f| f.path.as_str()).collect();
        assert_eq!(paths, ["src/a.rs", "logo.png"]);
        assert_eq!(files[0].unified, "@@ -1 +1 @@\n-old\n+new");
        assert_eq!(files[0].blob.as_deref(), Some("b1"));
        assert_eq!(files[1].unified, "", "a binary file has no patch");

        let other = sha(6);
        rest(
            &format!("repos/test/project/commits/{other}?per_page=100"),
            json!([{"sha": sha(7), "files": []}]),
        );
        assert!(
            history::files(&pull(42), &other).is_err(),
            "GitHub answered for another commit"
        );
        let empty = sha(8);
        rest(
            &format!("repos/test/project/commits/{empty}?per_page=100"),
            json!([{"sha": empty}]),
        );
        assert!(history::files(&pull(42), &empty).is_err(), "no file list");
        for bad in ["../pulls/42", "", "abc?x=1", "--paginate"] {
            assert!(history::files(&pull(42), bad).is_err(), "{bad:?}");
        }
    });
}

#[test]
fn history_stack_layer_files_come_from_the_pr_detail() {
    fixture("history_stack_layer_files_come_from_the_pr_detail", || {
        let files = history::layer_files(&repo(), 42).unwrap();
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].path, "test.rs");
        assert!(history::layer_files(&repo(), 43).is_err());
    });
}
