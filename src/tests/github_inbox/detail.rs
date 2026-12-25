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

/// Lets the four first reads go only once all have started, so one after another the first gives up. Comments and
/// reviews also wait for the head check to start.
const ALL_AT_ONCE: &str = r#"wait_for() {
    tries=0
    while test "$(grep -cE "$1" calls)" -lt "$2"; do
        tries=$((tries + 1))
        if test $tries -gt 150; then echo "Read alone" >&2; exit 1; fi
        sleep 0.05
    done
}
case "$6" in graphql|*\?per_page=100) wait_for '^start (graphql|.*per_page=100)$' 4 ;; esac
case "$6" in */comments\?*|*/reviews\?*) wait_for '^start .*/pulls/42$' 1 ;; esac"#;

/// `calls` are one read of #42 with everything started at once, and the check after the files.
fn all_at_once(calls: &[String]) {
    assert_eq!(calls.len(), 10, "five calls: {calls:?}");
    assert!(
        calls[..4].iter().all(|c| c.starts_with("start ")),
        "{calls:?}"
    );
    let at = |what: String| calls.iter().position(|c| *c == what).unwrap();
    assert!(
        at(format!("end {FILES}")) < at(format!("start {HEAD}")),
        "the check waits for the files: {calls:?}"
    );
}

#[test]
fn a_listed_pr_reads_all_at_once_and_checks_after_the_files() {
    fixture(
        "a_listed_pr_reads_all_at_once_and_checks_after_the_files",
        || {
            wrap_gh(ALL_AT_ONCE);
            let (pr, sha) = repo().detail_listed(42, "abc", "main").unwrap();
            all_at_once(&calls());
            assert_eq!((sha.as_str(), pr.base.as_str()), ("abc", "main"));
            assert_eq!(pr.files[0].path, "test.rs");
            assert_eq!(pr.comments.len(), 1, "alex's review");
        },
    );
}

/// Makes GitHub answer GraphQL (G), files (F) and the head check (K) in the `order` a test writes, one at a time, and
/// change #42 after `slot` answers as `event` says. Reads past the order answer at once. Each version has its own file.
const IN_TURN: &str = r#"case "$6" in graphql) me=G ;; */files\?*) me=F ;; */pulls/42) me=K ;; *) me= ;; esac
if test -n "$me"; then
    tries=0
    while ! grep -q $me answered && test "$(sed -n "$(($(wc -l < answered) + 1))p" order)" != $me; do
        tries=$((tries + 1))
        if test $tries -gt 500; then echo "No turn for $me" >&2; exit 1; fi
        sleep 0.02
    done
    sha=abc; base=main; file=test.rs
    if test "$(wc -l < answered)" -ge "$(cat slot)"; then
        case "$(cat event)" in push) sha=def; file=pushed.rs ;; retarget) base=release; file=release.rs ;; esac
    fi
    case $me in
        G) cat > /dev/null; reply=$(sed "s/@SHA@/$sha/g; s/\"baseRefName\":\"main\"/\"baseRefName\":\"$base\"/" gql/PullRequest.json) ;;
        F) reply='[[{"filename":"'$file'","patch":"@@ -1 +1 @@\n-old\n+new"}]]' ;;
        K) reply='{"number":42,"head":{"sha":"'$sha'"},"base":{"ref":"'$base'"}}' ;;
    esac
    echo "end $6" >> calls
    echo $me >> answered
    printf '%s\n' "$reply"
    exit
fi"#;

/// Reads #42, whose row named `row`, while GitHub answers in `order` and `event` lands after `slot` answers. Gives
/// what the page would show (head, base, file) and how often the files were read.
fn read_in_turn(
    row: (&str, &str),
    order: &str,
    event: &str,
    slot: usize,
) -> (Result<[String; 3], String>, usize) {
    let lines: String = order.chars().map(|c| format!("{c}\n")).collect();
    for (name, text) in [
        ("order", lines.as_str()),
        ("event", event),
        ("slot", &slot.to_string()),
        ("answered", ""),
    ] {
        fs::write(name, text).unwrap();
    }
    let read = repo().detail_listed(42, row.0, row.1);
    let files = calls()
        .iter()
        .filter(|c| **c == format!("start {FILES}"))
        .count();
    (
        read.map(|(pr, sha)| [sha, pr.base, pr.files[0].path.clone()]),
        files,
    )
}

const OLD: [&str; 3] = ["abc", "main", "test.rs"];
const EVENTS: [(&str, [&str; 3]); 2] = [
    ("push", ["def", "main", "pushed.rs"]),
    ("retarget", ["abc", "release", "release.rs"]),
];

/// A push or a new base at each point between the reads, in every order they can end: an error, or one version whole.
#[test]
fn a_listed_pr_never_mixes_versions() {
    fixture("a_listed_pr_never_mixes_versions", || {
        wrap_gh(IN_TURN);
        for (event, new) in EVENTS {
            let [old, new] = [OLD, new].map(|v| Ok(v.map(String::from)));
            let moved = Err(MOVED.to_owned());
            // What each `slot` gives: before all three reads, after one, after two, after all.
            for (order, expected) in [
                ("GFK", [&new, &moved, &moved, &old]),
                ("FGK", [&new, &new, &moved, &old]),
                ("FKG", [&new, &new, &new, &old]),
            ] {
                for (slot, shown) in expected.into_iter().enumerate() {
                    let (read, _) = read_in_turn(("abc", "main"), order, event, slot);
                    assert_eq!(&read, shown, "{event} after {slot} of {order}");
                }
            }
        }
    });
}

/// A row that was behind costs one more read of the files, with its own check after it.
#[test]
fn a_listed_pr_whose_row_was_behind_reads_its_files_again() {
    fixture(
        "a_listed_pr_whose_row_was_behind_reads_its_files_again",
        || {
            wrap_gh(IN_TURN);
            let old = Ok(OLD.map(String::from));
            let moved = Err(MOVED.to_owned());
            for row in [("before", "main"), ("abc", "before"), ("before", "before")] {
                for (event, new) in EVENTS {
                    let new = Ok(new.map(String::from));
                    for order in ["GFK", "FGK", "FKG"] {
                        // The first three answers, then the files again (the fourth) and the check (the fifth).
                        for (slot, shown) in [(0, &new), (3, &moved), (4, &moved), (5, &old)] {
                            let read = read_in_turn(row, order, event, slot);
                            assert_eq!(
                                read,
                                (shown.clone(), 2),
                                "{row:?}: {event} after {slot}, {order}"
                            );
                        }
                    }
                }
            }
            read_in_turn(("before", "main"), "GFK", "none", 0)
                .0
                .unwrap();
            fs::write("answered", "").unwrap();
            repo().detail_listed(42, "before", "main").unwrap();
            let calls = calls();
            assert_eq!(calls.len(), 14, "two calls more: {calls:?}");
            let again = [FILES, HEAD].map(|e| [format!("start {e}"), format!("end {e}")]);
            assert_eq!(calls[10..], again.concat(), "{calls:?}");
        },
    );
}

#[test]
fn a_listed_pr_reports_the_first_failure_in_reading_order() {
    fixture(
        "a_listed_pr_reports_the_first_failure_in_reading_order",
        || {
            // GraphQL answers last, then the files, so the order of the errors is not the order they arrive in.
            wrap_gh(r#"case "$6" in graphql) sleep 0.4 ;; */files\?*) sleep 0.2 ;; esac"#);
            const INCOMPLETE: &str =
                "GitHub returned an incomplete file list. Review this PR on GitHub.";
            for row in ["abc", "before"] {
                let error = || repo().detail_listed(42, row, "main").unwrap_err();
                rest(
                    HEAD,
                    &json!({"number": 42, "head": {"sha": "other"}, "base": {"ref": "main"}}),
                );
                assert_eq!(error(), MOVED, "{row}");
                fail(HEAD, "No check");
                assert_eq!(error(), "No check", "{row}");
                fail(REVIEWS, "No reviews");
                assert_eq!(error(), "No reviews", "{row}");
                fail(COMMENTS, "No comments");
                assert_eq!(error(), "No comments", "{row}");
                rest(FILES, &json!([[]]));
                assert_eq!(error(), INCOMPLETE, "{row}");
                fail(FILES, "No files");
                assert_eq!(error(), "No files", "{row}");
                fs::rename("gql/PullRequest.json", "gql/away").unwrap();
                assert_eq!(error(), "No fixture reply gql/PullRequest.json", "{row}");
                fs::rename("gql/away", "gql/PullRequest.json").unwrap();
                fs::remove_dir_all("rest").unwrap();
            }
        },
    );
}

/// Sends `action` for #42 and waits for the reload after it.
fn write(rt: &mut Runtime<State>, action: github::Action) {
    rt.update(|s, tx| crate::views::pull_requests::send(s, 42, action, tx));
    settle(rt);
    assert_eq!(rt.state.github.error, None);
}

/// Connected to the fixture with #42 loaded and nothing reading, then `gh` wrapped with `before`.
fn connected(before: &str) -> Runtime<State> {
    let mut rt = demo().rt;
    connect(&mut rt);
    after_write::idle(&mut rt);
    wrap_gh(before);
    rt
}

/// The calls that read PR #`n`'s detail.
fn detail_calls(n: u32) -> Vec<String> {
    let of = [format!("/pulls/{n}"), format!("/issues/{n}/")];
    let mut calls = calls();
    calls.retain(|c| c.ends_with(" graphql") || of.iter().any(|of| c.contains(of)));
    calls
}

#[test]
fn opening_and_reloading_a_listed_pr_read_all_at_once() {
    fixture("opening_and_reloading_a_listed_pr_read_all_at_once", || {
        let mut rt = connected(ALL_AT_ONCE);
        rt.click("prs/row/42");
        settle(&mut rt);
        assert_eq!(rt.state.github.error, None);
        all_at_once(&detail_calls(42));
        // The same after a write. Its own GraphQL call goes ahead, unlogged; the list is read last.
        fs::copy("gh", "gated").unwrap();
        fs::write("ungated", "").unwrap();
        script(
            Path::new("gh"),
            "#!/bin/sh\nif test -f ungated && test \"$6\" = graphql; then rm ungated; exec ./gh-fixture \"$@\"; fi\nexec ./gated \"$@\"\n",
        );
        write(&mut rt, github::Action::Resolve("PRRT_1".into()));
        assert!(rt.state.github.live.as_ref().unwrap().sha.is_some());
        let mut calls = detail_calls(42);
        calls.truncate(10);
        all_at_once(&calls);
        after_write::idle(&mut rt);
    });
}

/// Without a row to compare with, and for the refresh nobody waits for, GraphQL still goes first.
#[test]
fn a_pr_without_a_known_head_reads_graphql_first() {
    fixture("a_pr_without_a_known_head_reads_graphql_first", || {
        let mut rt = connected(r#"if test "$6" = graphql; then sleep 0.1; fi"#);
        let graphql_first = |calls: Vec<String>, what: &str| {
            assert_eq!(calls.len(), 10, "{what}: {calls:?}");
            assert_eq!(calls[..2], ["start graphql", "end graphql"], "{what}");
            assert!(
                calls[8].starts_with("start ") && calls[8].contains("/pulls/"),
                "{what}: {calls:?}"
            );
        };
        rt.update(|s, _| s.github.live.as_mut().unwrap().prs[0].head_sha.clear());
        rt.click("prs/row/42");
        settle(&mut rt);
        assert_eq!(rt.state.github.error, None);
        graphql_first(detail_calls(42), "a row without a head");
        // The refresh reads the list first.
        rt.frame(crate::views::pull_requests::REFRESH_SECS + 1.0);
        after_write::idle(&mut rt);
        graphql_first(detail_calls(42).split_off(2), "the refresh");
        // #43 isn't listed.
        let mut reply = detail_reply();
        reply["data"]["repository"]["pullRequest"]["number"] = json!(43);
        gql("PullRequest.43", reply);
        rest(
            "repos/test/project/pulls/43",
            &json!({"number": 43, "head": {"sha": "abc"}, "base": {"ref": "main"}}),
        );
        rt.update(|s, _| s.github.search.replace_text("#43"));
        settle(&mut rt);
        rt.click("prs/open-number");
        settle(&mut rt);
        assert_eq!(rt.state.github.error, None);
        assert_eq!(rt.state.github.live.as_ref().unwrap().selected, Some(43));
        graphql_first(detail_calls(43), "a PR opened by number");
    });
}

/// GitHub's list can lag behind a write, or a push or new base from elsewhere. The page shows the new version whole.
#[test]
fn a_row_left_behind_by_a_write_loads_the_new_version() {
    fixture("a_row_left_behind_by_a_write_loads_the_new_version", || {
        let mut rt = connected("");
        // What the page shows of the selected PR, and how often its files were read for it.
        let shown = |rt: &Runtime<State>, n: u32| {
            let live = rt.state.github.live.as_ref().unwrap();
            assert_eq!(live.selected, Some(n));
            let pr = live.prs.iter().find(|p| p.number == n).unwrap();
            let files = detail_calls(n)
                .iter()
                .filter(|c| c.starts_with("start ") && c.contains("/files?"))
                .count();
            (
                live.sha.clone().unwrap(),
                pr.base.clone(),
                pr.files[0].path.clone(),
                files,
            )
        };
        let is = |sha: &str, base: &str, file: &str, files| {
            (sha.to_owned(), base.to_owned(), file.to_owned(), files)
        };
        // GitHub's #`n` is at `sha` against `base`, whatever the list says.
        let github = |n: u32, sha: &str, base: &str, file: &str| {
            let mut reply = detail_reply();
            let pr = &mut reply["data"]["repository"]["pullRequest"];
            pr["number"] = json!(n);
            pr["headRefOid"] = json!(sha);
            pr["baseRefName"] = json!(base);
            gql(&format!("PullRequest.{n}"), reply);
            let at = format!("repos/test/project/pulls/{n}");
            rest(
                &at,
                &json!({"number": n, "state": "open", "head": {"sha": sha}, "base": {"ref": base}}),
            );
            rest(
                &format!("{at}/files?per_page=100"),
                &json!([[{"filename": file, "patch": "@@ -1 +1 @@\n-a\n+b"}]]),
            );
        };
        let resolve = || github::Action::Resolve("PRRT_1".into());

        // Updated from its base on GitHub, then retargeted there, each behind a list still at `abc` and `main`.
        github(42, "def", "main", "updated.rs");
        // That list is held while the page is looked at.
        fs::write("hold-PullRequests", "").unwrap();
        write(&mut rt, resolve());
        assert_eq!(shown(&rt, 42), is("def", "main", "updated.rs", 2));
        fs::remove_file("hold-PullRequests").unwrap();
        after_write::idle(&mut rt);
        github(42, "def", "release", "release.rs");
        calls();
        fs::write("hold-PullRequests", "").unwrap();
        write(&mut rt, resolve());
        assert_eq!(shown(&rt, 42), is("def", "release", "release.rs", 2));
        fs::remove_file("hold-PullRequests").unwrap();
        // A push reads the list again, and that still says `abc` and `main`.
        after_write::idle(&mut rt);
        github(42, "123", "release", "pushed.rs");
        calls();
        write(&mut rt, github::Action::Push);
        assert_eq!(shown(&rt, 42), is("123", "release", "pushed.rs", 2));
        // Closing moves neither, so the row is right even where the list still has it open.
        after_write::idle(&mut rt);
        github(42, "abc", "main", "test.rs");
        write(&mut rt, resolve());
        after_write::idle(&mut rt);
        calls();
        write(&mut rt, github::Action::Close);
        assert_eq!(shown(&rt, 42), is("abc", "main", "test.rs", 1));
        // Merging #42 moves on to #43, stacked on it. GitHub retargets that one to `main`, and the list is behind.
        after_write::idle(&mut rt);
        let mut stacked = pr_42();
        stacked["number"] = json!(43);
        stacked["baseRefName"] = json!("feature");
        gql(
            "PullRequests",
            json!({"data": {"repository": {"pullRequests": {"nodes": [stacked]}}}}),
        );
        github(43, "abc", "main", "stacked.rs");
        calls();
        write(&mut rt, github::Action::Merge(github::Method::Squash));
        assert_eq!(shown(&rt, 43), is("abc", "main", "stacked.rs", 2));
    });
}
