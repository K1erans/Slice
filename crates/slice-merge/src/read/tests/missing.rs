//! A rules or review settings file that's missing: remembered with the commit it's missing at, and with nothing less.

use super::polling::with_required_ci;
use super::{BOT, NOW, VALID_RULES, file_body, pr, serve, token};
use crate::github::Github;
use crate::read::{RULES_PATH, Reader, RepoRead};
use crate::testing::FakeGithub;
use serde_json::{Value, json};
use slice_core::rules::{RulesFile, SETTINGS_PATH, SettingsFile};

const VALID_SETTINGS: &str = "jev:\n  skip: [\"vendor/**\"]\n";

/// `o/r` read again and again by one reader.
struct Rig {
    fake: FakeGithub,
    gh: Github,
    reader: Reader,
}

/// `o/r` with pull request 1, neither file, and `main` at `c1`.
fn rig() -> Rig {
    let fake = FakeGithub::start();
    serve(&fake, None, &[pr(1)]);
    tip(&fake, "main", "c1");
    let gh = Github::new(&fake.url);
    Rig {
        fake,
        gh,
        reader: Reader::new(),
    }
}

/// Points `branch` (as it stands in a URL) at `sha`.
fn tip(fake: &FakeGithub, branch: &str, sha: &str) {
    fake.route(
        "GET",
        &format!("/repos/o/r/git/ref/heads/{branch}"),
        200,
        json!({"object": {"sha": sha, "type": "commit"}}),
    );
}

fn contents(path: &str, at: &str) -> String {
    format!("/repos/o/r/contents/{path}?ref={at}")
}

fn text_of(path: &str) -> &'static str {
    match path {
        RULES_PATH => VALID_RULES,
        _ => VALID_SETTINGS,
    }
}

/// Pushes `sha` to `main`, holding `files` and no other.
fn push(fake: &FakeGithub, sha: &str, files: &[&str]) {
    tip(fake, "main", sha);
    for path in [RULES_PATH, SETTINGS_PATH] {
        for at in ["main", sha] {
            match files.contains(&path) {
                true => fake.route(
                    "GET",
                    &contents(path, at),
                    200,
                    file_body(text_of(path).as_bytes()),
                ),
                false => fake.unroute("GET", &contents(path, at)),
            }
        }
    }
}

/// GitHub's 404 for a commit it doesn't know.
fn no_commit(sha: &str) -> Value {
    json!({"message": format!("No commit found for the ref {sha}")})
}

impl Rig {
    fn read(&mut self) -> RepoRead {
        self.reader
            .repo(&self.gh, &token(), "o/r", BOT, NOW)
            .expect("the repository reads")
    }
    /// Reads, and says whether the rules file and the settings file were there.
    fn found(&mut self) -> (bool, bool) {
        let read = self.read();
        (
            matches!(read.rules, RulesFile::Rules(_)),
            matches!(read.settings, SettingsFile::Settings(_)),
        )
    }
    /// Reads, and counts the requests GitHub charged for.
    fn charged(&mut self) -> u64 {
        let before = self.gh.requests();
        self.read();
        let after = self.gh.requests();
        (after.sent - before.sent) - (after.not_modified - before.not_modified)
    }
}

#[test]
fn a_file_added_between_two_polls_applies_on_the_next() {
    for (files, want) in [
        (&[RULES_PATH][..], (true, false)),
        (&[SETTINGS_PATH], (false, true)),
        (&[RULES_PATH, SETTINGS_PATH], (true, true)),
    ] {
        // After the first miss, after it was tied to a commit, and long settled.
        for polls in 1..5 {
            let mut r = rig();
            for _ in 0..polls {
                assert_eq!(r.found(), (false, false));
            }
            push(&r.fake, "c2", files);
            assert_eq!(r.found(), want, "{files:?} after {polls} polls");
            assert_eq!(r.found(), want, "{files:?} after {polls} polls, again");
        }
    }
}

#[test]
fn a_push_without_the_files_is_read_once_at_its_commit() {
    let mut r = rig();
    r.read();
    r.read();
    assert_eq!(r.charged(), 0);
    push(&r.fake, "c2", &[]);
    r.fake.clear_requests();
    assert_eq!(r.charged(), 3, "the ref and each file at c2");
    for path in [RULES_PATH, SETTINGS_PATH] {
        let asked = r
            .fake
            .requests_to("GET", &format!("/repos/o/r/contents/{path}"));
        assert_eq!(asked.len(), 1);
        assert_eq!(asked[0].path, contents(path, "c2"));
    }
    assert_eq!(r.charged(), 0);
}

#[test]
fn a_commit_github_doesnt_know_yet_is_never_remembered() {
    for path in [RULES_PATH, SETTINGS_PATH] {
        let mut r = rig();
        r.read();
        r.read();
        // The file is in c2, which the ref already names and contents doesn't know, neither by sha nor by branch.
        push(&r.fake, "c2", &[path]);
        for at in ["c2", "main"] {
            r.fake
                .route("GET", &contents(path, at), 404, no_commit("c2"));
        }
        assert_eq!(r.found(), (false, false));
        assert_eq!(r.found(), (false, false));
        push(&r.fake, "c2", &[path]);
        let want = (path == RULES_PATH, path == SETTINGS_PATH);
        assert_eq!(r.found(), want, "the tip is still c2");
    }
}

#[test]
fn a_commit_github_doesnt_know_yet_reads_both_files_at_the_branch() {
    let mut r = rig();
    r.read();
    push(&r.fake, "c2", &[RULES_PATH, SETTINGS_PATH]);
    for path in [RULES_PATH, SETTINGS_PATH] {
        r.fake
            .route("GET", &contents(path, "c2"), 404, no_commit("c2"));
    }
    assert_eq!(r.found(), (true, true));
}

#[test]
fn a_commit_github_loses_between_the_two_files_reads_both_at_the_branch() {
    let mut r = rig();
    r.read();
    // The branch moved on to a commit with both files. The ref still names c2, which lacks the rules.
    push(&r.fake, "c2", &[RULES_PATH, SETTINGS_PATH]);
    r.fake.route(
        "GET",
        &contents(RULES_PATH, "c2"),
        404,
        json!({"message": "Not Found"}),
    );
    r.fake
        .route("GET", &contents(SETTINGS_PATH, "c2"), 404, no_commit("c2"));
    assert_eq!(r.found(), (true, true));
}

#[test]
fn a_deleted_file_is_missing_from_the_next_poll_and_found_when_restored() {
    for path in [RULES_PATH, SETTINGS_PATH] {
        let there = (path == RULES_PATH, path == SETTINGS_PATH);
        let mut r = rig();
        push(&r.fake, "c1", &[path]);
        assert_eq!(r.found(), there);
        push(&r.fake, "c2", &[]);
        assert_eq!(r.found(), (false, false));
        r.read();
        assert_eq!(r.charged(), 0);
        // A force push back to the commit that had it.
        push(&r.fake, "c1", &[path]);
        assert_eq!(r.found(), there);
        assert_eq!(r.found(), there);
    }
}

#[test]
fn a_renamed_default_branch_is_read_by_its_new_name() {
    let mut r = rig();
    r.read();
    r.read();
    let rename = |r: &Rig, to: &str| {
        r.fake
            .route("GET", "/repos/o/r", 200, json!({"default_branch": to}))
    };
    // The same commit under a new name: still missing.
    rename(&r, "trunk");
    tip(&r.fake, "trunk", "c1");
    assert_eq!(r.found(), (false, false));
    assert_eq!(r.charged(), 0);
    // Another default branch, holding both files. `main` stays at c1.
    rename(&r, "next");
    tip(&r.fake, "next", "n1");
    for path in [RULES_PATH, SETTINGS_PATH] {
        for at in ["next", "n1"] {
            let body = file_body(text_of(path).as_bytes());
            r.fake.route("GET", &contents(path, at), 200, body);
        }
    }
    assert_eq!(r.found(), (true, true));
    assert_eq!(r.found(), (true, true));
}

#[test]
fn a_branch_name_with_a_slash_settles_too() {
    let mut r = rig();
    r.fake.route(
        "GET",
        "/repos/o/r",
        200,
        json!({"default_branch": "release/2"}),
    );
    tip(&r.fake, "release%2F2", "c1");
    r.read();
    r.read();
    assert_eq!(r.charged(), 0);
    tip(&r.fake, "release%2F2", "c2");
    let body = file_body(VALID_RULES.as_bytes());
    r.fake
        .route("GET", &contents(RULES_PATH, "c2"), 200, body.clone());
    r.fake
        .route("GET", &contents(RULES_PATH, "release%2F2"), 200, body);
    assert_eq!(r.found(), (true, false));
    assert_eq!(r.found(), (true, false));
}

#[test]
fn without_a_usable_ref_the_files_are_read_at_the_branch_each_time() {
    let empty = json!({"message": "Git Repository is empty."});
    for (status, body) in [
        (409, empty),
        (404, json!({"message": "Not Found"})),
        (500, json!({"message": "Server Error"})),
        (200, json!([])),
    ] {
        let mut r = rig();
        let at = "/repos/o/r/git/ref/heads/main";
        r.fake.route("GET", at, status, body.clone());
        for _ in 0..3 {
            assert_eq!(r.found(), (false, false));
        }
        // The first push, or the ref still failing: found either way.
        push(&r.fake, "c1", &[RULES_PATH, SETTINGS_PATH]);
        r.fake.route("GET", at, status, body);
        assert_eq!(r.found(), (true, true), "{status}");
    }
    // A ref that fails once the miss is remembered: the memory isn't used.
    let mut r = rig();
    r.read();
    r.read();
    push(&r.fake, "c2", &[RULES_PATH, SETTINGS_PATH]);
    r.fake.unroute("GET", "/repos/o/r/git/ref/heads/main");
    assert_eq!(r.found(), (true, true));
}

#[test]
fn an_error_reading_at_the_tip_fails_the_read_and_is_not_a_miss() {
    let mut r = rig();
    r.read();
    push(&r.fake, "c2", &[SETTINGS_PATH]);
    let at = contents(SETTINGS_PATH, "c2");
    r.fake
        .route("GET", &at, 500, json!({"message": "Server Error"}));
    assert!(r.reader.repo(&r.gh, &token(), "o/r", BOT, NOW).is_err());
    push(&r.fake, "c2", &[SETTINGS_PATH]);
    assert_eq!(r.found(), (false, true));
}

/// `fresh` (what makes a pull request's GraphQL due) is about its own URLs: neither the ref nor a push counts.
#[test]
fn reading_the_ref_doesnt_make_a_pull_request_look_changed() {
    let mut r = rig();
    push(&r.fake, "c1", &[RULES_PATH]);
    r.read();
    r.read();
    push(&r.fake, "c2", &[RULES_PATH]);
    r.read();
    assert_eq!(r.fake.requests_to("POST", "/graphql").len(), 1);
    // Nor do they hide a change.
    r.fake.route(
        "GET",
        "/repos/o/r/pulls/1/reviews",
        200,
        json!([{"user": {"login": "bob"}, "state": "COMMENTED", "commit_id": "h1",
            "submitted_at": super::SUITE_TIME}]),
    );
    push(&r.fake, "c3", &[RULES_PATH]);
    r.read();
    assert_eq!(r.fake.requests_to("POST", "/graphql").len(), 2);
}

/// The reads without rules take the check runs' `fresh` with them, so what GraphQL said before can't be kept.
#[test]
fn a_rules_file_back_after_a_pass_without_one_is_judged_with_the_required_checks_of_now() {
    for fails_once in [false, true] {
        let mut r = rig();
        push(&r.fake, "c1", &[RULES_PATH]);
        assert!(r.read().prs[0].snapshot.checks.is_empty());
        // `ci` starts, required, while there is no rules file: that pass is the first to read the new check runs.
        serve(&r.fake, None, &[with_required_ci(pr(1))]);
        push(&r.fake, "c2", &[]);
        if fails_once {
            // The first pass without the file forgets GraphQL too, though it can't read the pull request.
            r.fake.route(
                "GET",
                "/repos/o/r/commits/h1/check-runs",
                500,
                json!({"message": "Server Error"}),
            );
            assert_eq!(r.read().errors.len(), 1);
            serve(&r.fake, None, &[with_required_ci(pr(1))]);
        }
        r.fake.clear_requests();
        assert_eq!(r.read().rules, RulesFile::Missing);
        assert!(r.fake.requests_to("POST", "/graphql").is_empty());
        push(&r.fake, "c3", &[RULES_PATH]);
        let read = r.read();
        assert!(matches!(read.rules, RulesFile::Rules(_)));
        assert!(read.prs[0].snapshot.checks[0].required);
        assert!(read.prs[0].snapshot.files.is_some());
    }
}

/// Ten minutes on, a repository with rules reads GraphQL again; one without has nothing to ask it.
#[test]
fn without_a_rules_file_graphql_is_never_asked() {
    let mut r = rig();
    let prs: Vec<_> = (1..=5).map(pr).collect();
    serve(&r.fake, None, &prs);
    for at in [0, 30, 600, 1_200] {
        let read = r.reader.repo(&r.gh, &token(), "o/r", BOT, NOW + at);
        assert_eq!(read.expect("the repository reads").prs.len(), 5);
    }
    assert_eq!(r.fake.requests_to("POST", "/graphql").len(), 0);
}
