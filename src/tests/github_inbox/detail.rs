//! `Repo::detail`'s requests against the fixture `gh`: which run together, and what each failure reports.
use super::*;

const FILES: &str = "repos/test/project/pulls/42/files?per_page=100";
const COMMENTS: &str = "repos/test/project/issues/42/comments?per_page=100";
const REVIEWS: &str = "repos/test/project/pulls/42/reviews?per_page=100";
const HEAD: &str = "repos/test/project/pulls/42";
const MOVED: &str = "This pull request changed while loading. Refresh to load the latest version.";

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

/// Runs `name` in the fixture as a child test process.
fn fixture(name: &str, body: fn()) {
    if env::var_os("SLICE_INBOX_FIXTURE").is_some() {
        body();
        return;
    }
    in_fixture(&format!("detail::{name}"), None);
}

/// Puts `before` (shell, with the endpoint in `$6`) in front of the fixture `gh`, and logs each call's start and
/// end to `calls`.
pub(super) fn wrap_gh(before: &str) {
    fs::rename("gh", "gh-fixture").unwrap();
    script(
        Path::new("gh"),
        &format!(
            "#!/bin/sh\necho \"start $6\" >> calls\n{before}\n./gh-fixture \"$@\"\ncode=$?\necho \"end $6\" >> calls\nexit $code\n"
        ),
    );
}

/// The calls logged since the last look, in order.
pub(super) fn calls() -> Vec<String> {
    let log = fs::read_to_string("calls").unwrap_or_default();
    let _ = fs::remove_file("calls");
    log.lines().map(String::from).collect()
}

pub(super) fn rest_path(endpoint: &str, extension: &str) -> String {
    format!(
        "rest/{}.{extension}",
        endpoint.replace(['/', '?', '='], "_")
    )
}

pub(super) fn rest(endpoint: &str, reply: &Value) {
    fs::create_dir_all("rest").unwrap();
    fs::write(rest_path(endpoint, "json"), reply.to_string()).unwrap();
}

/// Makes the read of `endpoint` fail with `error`.
pub(super) fn fail(endpoint: &str, error: &str) {
    fs::create_dir_all("rest").unwrap();
    fs::write(rest_path(endpoint, "err"), error).unwrap();
}

#[test]
fn detail_reads_files_comments_and_reviews_together() {
    fixture("detail_reads_files_comments_and_reviews_together", || {
        // Each of the three waits until all three have started: one after another, the first gives up.
        wrap_gh(
            r#"case "$6" in *\?per_page=100)
    touch "started-$(echo "$6" | tr '/?=' '___')"
    tries=0
    while test "$(ls started-* | wc -l)" -lt 3; do
        tries=$((tries + 1))
        if test $tries -gt 100; then echo "Read alone: $6" >&2; exit 1; fi
        sleep 0.05
    done ;;
esac"#,
        );
        repo().detail(42).unwrap();
        let calls = calls();
        assert_eq!(calls.len(), 10, "five calls: {calls:?}");
        assert_eq!(
            calls[..2],
            ["start graphql", "end graphql"],
            "the head is read first"
        );
        assert_eq!(
            calls[8..],
            [format!("start {HEAD}"), format!("end {HEAD}")],
            "the head is checked once every read is done"
        );
    });
}

#[test]
fn detail_orders_the_timeline_whichever_read_ends_first() {
    fixture(
        "detail_orders_the_timeline_whichever_read_ends_first",
        || {
            let at = |day: u32| format!("2026-12-{day:02}T10:00:00Z");
            let comment = |body: &str, day| json!({"user": {"login": "sam"}, "body": body, "created_at": at(day)});
            let review = |body: &str, day| json!({"user": {"login": "alex"}, "body": body, "state": "COMMENTED", "submitted_at": at(day)});
            // Two pages of comments; "tie" shares its time with a review, and comments go first.
            rest(
                COMMENTS,
                &json!([
                    [comment("second", 2)],
                    [comment("tie", 3), comment("last", 5)]
                ]),
            );
            rest(
                REVIEWS,
                &json!([[
                    review("first", 1),
                    review("tied review", 3),
                    review("fourth", 4)
                ]]),
            );
            wrap_gh(r#"if test -f slow && grep -qxF "$6" slow; then sleep 0.3; fi"#);
            for slow in [FILES, COMMENTS, REVIEWS] {
                fs::write("slow", slow).unwrap();
                let (pr, sha) = repo().detail(42).unwrap();
                let bodies: Vec<_> = pr.comments.iter().map(|c| c.body.as_str()).collect();
                assert_eq!(
                    bodies,
                    ["first", "second", "tie", "tied review", "fourth", "last"],
                    "slow {slow}"
                );
                assert_eq!(sha, "abc");
                assert_eq!(pr.files.len(), 1);
                assert_eq!(pr.files[0].path, "test.rs");
            }
        },
    );
}

#[test]
fn detail_reports_the_first_failure_in_reading_order() {
    fixture("detail_reports_the_first_failure_in_reading_order", || {
        // The files answer last, so the order of the errors is not the order they arrive in.
        wrap_gh(r#"case "$6" in */files\?*) sleep 0.3 ;; esac"#);
        let error = || repo().detail(42).unwrap_err();
        fail(REVIEWS, "No reviews");
        assert_eq!(error(), "No reviews");
        fail(COMMENTS, "No comments");
        assert_eq!(error(), "No comments");
        // An incomplete file list is reported before a failed comment read, as is a file without a name.
        rest(FILES, &json!([[]]));
        assert_eq!(
            error(),
            "GitHub returned an incomplete file list. Review this PR on GitHub."
        );
        rest(FILES, &json!([[{"patch": ""}]]));
        assert_eq!(error(), "GitHub did not return filename.");
        fail(FILES, "No files");
        assert_eq!(error(), "No files");
        // The incomplete list alone, and before a moved head.
        for endpoint in [FILES, COMMENTS, REVIEWS] {
            fs::remove_file(rest_path(endpoint, "err")).unwrap();
        }
        rest(FILES, &json!([[]]));
        assert_eq!(
            error(),
            "GitHub returned an incomplete file list. Review this PR on GitHub."
        );
    });
}

#[test]
fn detail_catches_a_head_that_moves_during_any_read() {
    fixture("detail_catches_a_head_that_moves_during_any_read", || {
        // The push lands at the end of the slowest read, after the other two are done.
        wrap_gh(r#"if grep -qxF "$6" moves; then sleep 0.3; touch changed; fi"#);
        for during in [FILES, COMMENTS, REVIEWS] {
            fs::write("moves", during).unwrap();
            assert_eq!(repo().detail(42).unwrap_err(), MOVED, "{during}");
            fs::remove_file("changed").unwrap();
        }
        fs::write("moves", "").unwrap();
        assert_eq!(repo().detail(42).unwrap().1, "abc");
    });
}
