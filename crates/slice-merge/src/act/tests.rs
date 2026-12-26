use super::*;
use crate::github::Github;
use crate::testing::{FakeGithub, Response};
use serde_json::{Value, json};
use slice_core::rules::{
    self, Changed, CheckKind, CheckState, CommitCheck, Mergeable, ParseOptions, PrState, Review,
    ReviewState, RulesFile, SettingsFile, Snapshot, Verdict,
};

const HEAD: &str = "4f2a9c1";
const REPO: &str = "o/r";

const RULES: &str = r#"version: 1
trusted: [kk]
rules:
  - name: Docs
    mode: automatic
    merge_method: squash
    approvals: 0
    when:
      only_touches: ["docs/**", "**/*.md"]
  - name: Small refactors
    mode: ask
    approvals: 1
    when:
      only_touches: ["src/**"]
      checks_passed: ["ci / test"]
"#;

fn file() -> RulesFile {
    RulesFile::Rules(rules::parse(RULES, ParseOptions::default()).expect("the fixture parses"))
}

fn changed(path: &str) -> Changed {
    Changed {
        path: path.into(),
        added: 2,
        removed: 0,
    }
}

fn ci(state: CheckState) -> CommitCheck {
    CommitCheck {
        name: "ci / test".into(),
        kind: CheckKind::Run,
        state,
        required: false,
        commit: HEAD.into(),
        poster: None,
        description: String::new(),
        summary: String::new(),
        updated_at: 0,
        suite: String::new(),
    }
}

/// README.md only, mergeable: Docs (automatic) is Ready.
fn docs_pr() -> Snapshot {
    Snapshot {
        author: "sam".into(),
        base: "main".into(),
        head_ref: "sam/typo".into(),
        head: HEAD.into(),
        head_since: Some(1_000),
        mergeable: Mergeable::Clean,
        files: Some(vec![changed("README.md")]),
        ..Snapshot::default()
    }
}

/// src/lib.rs, approved by alice, CI green: Small refactors (Ask me) is Ready.
fn refactor_pr() -> Snapshot {
    Snapshot {
        files: Some(vec![changed("src/lib.rs")]),
        reviews: vec![Review {
            author: "alice".into(),
            state: ReviewState::Approved,
            commit: HEAD.into(),
            body: String::new(),
            can_write: true,
            submitted_at: 0,
        }],
        checks: vec![ci(CheckState::Passed)],
        ..docs_pr()
    }
}

fn decide(snap: &Snapshot) -> Decision {
    rules::decide(&file(), &SettingsFile::Missing, &[], snap)
}

fn judged(decision: &Decision) -> CheckOutput {
    output(&Situation {
        decision,
        missing_rules: false,
        paused: None,
        refused: None,
        report: None,
    })
}

/// The summary's `- ` lines, in order.
fn bullets(summary: &str) -> Vec<&str> {
    summary
        .lines()
        .filter_map(|l| l.strip_prefix("- "))
        .collect()
}

fn reason_texts(decision: &Decision) -> Vec<&str> {
    decision
        .shared
        .as_ref()
        .expect("a shared outcome")
        .verdict
        .reasons()
        .iter()
        .map(|r| r.text.as_str())
        .collect()
}

// ---- output ----

#[test]
fn an_automatic_ready_verdict_is_green_and_names_the_rule() {
    let d = decide(&docs_pr());
    let out = judged(&d);
    assert_eq!(out.status, Status::Completed(Conclusion::Success));
    assert_eq!(out.title, "Ready: merging with rule Docs");
    assert!(out.summary.contains("Ready"), "{}", out.summary);
    assert!(out.summary.contains("Docs"), "{}", out.summary);
    assert!(out.summary.contains("automatic"), "{}", out.summary);
    assert!(bullets(&out.summary).is_empty(), "{}", out.summary);
}

#[test]
fn an_ask_me_ready_verdict_says_to_merge_it_in_slice() {
    let d = decide(&refactor_pr());
    let out = judged(&d);
    assert_eq!(out.status, Status::Completed(Conclusion::Success));
    assert_eq!(out.title, "Ready: merge it in Slice (rule Small refactors)");
    assert!(out.summary.contains("Ask me"), "{}", out.summary);
}

#[test]
fn a_waiting_verdict_is_in_progress_with_every_reason_line_as_the_queue_shows_it() {
    let mut snap = refactor_pr();
    snap.checks[0].state = CheckState::Pending;
    snap.mergeable = Mergeable::Unknown;
    let d = decide(&snap);
    assert!(matches!(
        d.shared.as_ref().map(|o| &o.verdict),
        Some(Verdict::Waiting(_))
    ));
    let out = judged(&d);
    assert_eq!(out.status, Status::InProgress);
    let texts = reason_texts(&d);
    assert!(texts.len() >= 2, "{texts:?}");
    assert_eq!(out.title, format!("Waiting: {}", texts[0]));
    assert_eq!(bullets(&out.summary), texts);
}

#[test]
fn a_blocked_verdict_is_neutral_with_blocking_reasons_first() {
    let snap = Snapshot {
        state: PrState::Draft,
        labels: vec!["do-not-merge".into()],
        mergeable: Mergeable::Unknown,
        ..docs_pr()
    };
    let d = decide(&snap);
    let out = judged(&d);
    assert_eq!(out.status, Status::Completed(Conclusion::Neutral));
    let texts = reason_texts(&d);
    assert_eq!(out.title, format!("Blocked: {}", texts[0]));
    assert_eq!(bullets(&out.summary), texts);
    assert!(out.summary.contains("Blocked"), "{}", out.summary);
}

#[test]
fn a_behind_branch_on_an_automatic_rule_waits_for_the_update() {
    let snap = Snapshot {
        mergeable: Mergeable::Behind,
        ..docs_pr()
    };
    let d = decide(&snap);
    let out = judged(&d);
    assert_eq!(out.status, Status::InProgress);
    assert_eq!(bullets(&out.summary), reason_texts(&d));
}

#[test]
fn no_rule_applying_is_neutral_and_lists_each_skipped_rule_and_why() {
    let snap = Snapshot {
        files: Some(vec![changed("src/lib.rs"), changed("README.md")]),
        ..docs_pr()
    };
    let d = decide(&snap);
    assert_eq!(d.shared, None);
    assert_eq!(d.skipped.len(), 2);
    let out = judged(&d);
    assert_eq!(out.status, Status::Completed(Conclusion::Neutral));
    assert_eq!(out.title, "No merge rule applies");
    let lines = bullets(&out.summary);
    assert_eq!(lines.len(), 2, "{}", out.summary);
    for (line, skip) in lines.iter().zip(&d.skipped) {
        assert!(line.contains(&skip.rule), "{line}");
        assert!(line.contains(&skip.text), "{line}");
    }
}

#[test]
fn a_rules_file_with_no_rules_says_so() {
    let empty = rules::parse("version: 1\nrules: []\n", ParseOptions::default())
        .expect("an empty rules list parses");
    let d = rules::decide(
        &RulesFile::Rules(empty),
        &SettingsFile::Missing,
        &[],
        &docs_pr(),
    );
    let out = judged(&d);
    assert_eq!(out.title, "No merge rule applies");
    assert_eq!(out.status, Status::Completed(Conclusion::Neutral));
    assert!(!out.summary.trim().is_empty());
}

#[test]
fn a_broken_rules_file_is_a_failure_with_the_parse_error() {
    let error = rules::parse("version: 9\nrules: []\n", ParseOptions::default())
        .expect_err("version 9 is unknown");
    let d = rules::decide(
        &RulesFile::Broken(error),
        &SettingsFile::Missing,
        &[],
        &docs_pr(),
    );
    let out = judged(&d);
    assert_eq!(out.status, Status::Completed(Conclusion::Failure));
    let texts = reason_texts(&d);
    assert!(out.title.starts_with("Blocked: "), "{}", out.title);
    assert_eq!(bullets(&out.summary), texts);
}

#[test]
fn a_broken_settings_file_is_a_failure_that_names_the_file() {
    let error = rules::parse_settings("jev:\n  skip: oops\n").expect_err("skip needs a list");
    let d = rules::decide(&file(), &SettingsFile::Broken(error), &[], &docs_pr());
    let out = judged(&d);
    assert_eq!(out.status, Status::Completed(Conclusion::Failure));
    assert!(
        out.title
            .starts_with("Blocked: The review settings file .github/slice-review.yml"),
        "{}",
        out.title
    );
    assert!(
        out.summary.starts_with(
            "**Blocked**: the review settings file `.github/slice-review.yml` can't be used"
        ),
        "{}",
        out.summary
    );
    assert_eq!(bullets(&out.summary), reason_texts(&d));
}

#[test]
fn a_broken_rules_file_and_settings_file_name_both() {
    let rules_error = rules::parse("version: 9\nrules: []\n", ParseOptions::default())
        .expect_err("version 9 is unknown");
    let settings_error = rules::parse_settings("bots: 3\n").expect_err("bots needs a map");
    let d = rules::decide(
        &RulesFile::Broken(rules_error),
        &SettingsFile::Broken(settings_error),
        &[],
        &docs_pr(),
    );
    let out = judged(&d);
    assert_eq!(out.status, Status::Completed(Conclusion::Failure));
    assert!(
        out.summary.starts_with(
            "**Blocked**: the rules file `.github/slice-merge.yml` and the review settings file \
             `.github/slice-review.yml` can't be used"
        ),
        "{}",
        out.summary
    );
    assert_eq!(bullets(&out.summary).len(), 2);
}

#[test]
fn the_merge_comment_names_the_rule_method_head_and_each_met_line() {
    let met = vec![
        "Required checks passed".to_string(),
        "No changes requested".to_string(),
    ];
    assert_eq!(
        merge_comment("Docs", Method::Squash, "4f2a1c9e0b", &met),
        "**Auto-merged** by Slice merge under rule **Docs** (squash, at 4f2a1c9).\n\n\
         - \u{2713} Required checks passed\n- \u{2713} No changes requested"
    );
    assert_eq!(
        merge_comment("Docs", Method::Rebase, "abc", &[]),
        "**Auto-merged** by Slice merge under rule **Docs** (rebase, at abc)."
    );
}

#[test]
fn a_comment_is_posted_on_the_pull_requests_conversation() {
    let (fake, gh, token) = setup();
    fake.route(
        "POST",
        "/repos/o/r/issues/12/comments",
        201,
        json!({"id": 5}),
    );
    assert_eq!(comment(&gh, &token, REPO, 12, "hello"), Ok(()));
    let sent = fake.requests_to("POST", "/repos/o/r/issues/12/comments");
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].json(), json!({"body": "hello"}));
    fake.route(
        "POST",
        "/repos/o/r/issues/12/comments",
        403,
        json!({"message": "Resource not accessible by integration"}),
    );
    assert!(comment(&gh, &token, REPO, 12, "hello").is_err());
}

#[test]
fn a_missing_rules_file_is_neutral_and_names_the_file() {
    let d = rules::decide(&RulesFile::Missing, &SettingsFile::Missing, &[], &docs_pr());
    let out = output(&Situation {
        decision: &d,
        missing_rules: true,
        paused: None,
        refused: None,
        report: None,
    });
    assert_eq!(out.status, Status::Completed(Conclusion::Neutral));
    assert_eq!(out.title, "No rules file");
    assert!(
        out.summary.contains(".github/slice-merge.yml"),
        "{}",
        out.summary
    );
    assert!(out.summary.contains("default branch"), "{}", out.summary);
}

#[test]
fn a_paused_repository_is_neutral_says_who_and_when_and_keeps_the_verdict_below() {
    let mut snap = refactor_pr();
    snap.checks[0].state = CheckState::Pending;
    let d = decide(&snap);
    let by = Pauser {
        by: "kk".into(),
        at: 1_766_110_500, // 2025-12-19 02:15:00 UTC
        keep_updating_branches: false,
    };
    let out = output(&Situation {
        decision: &d,
        missing_rules: false,
        paused: Some(&by),
        refused: None,
        report: None,
    });
    assert_eq!(out.status, Status::Completed(Conclusion::Neutral));
    assert_eq!(out.title, "Paused by kk");
    assert!(
        out.summary.contains("2025-12-19 02:15 UTC"),
        "{}",
        out.summary
    );
    assert!(out.summary.contains("resumed"), "{}", out.summary);
    assert_eq!(bullets(&out.summary), reason_texts(&d));
}

#[test]
fn a_pause_that_keeps_updating_branches_says_branches_are_still_brought_up_to_date() {
    let d = decide(&docs_pr());
    let out = |keep_updating_branches| {
        let by = Pauser {
            by: "kk".into(),
            at: 0,
            keep_updating_branches,
        };
        output(&Situation {
            decision: &d,
            missing_rules: false,
            paused: Some(&by),
            refused: None,
            report: None,
        })
    };
    let on = out(true);
    assert_eq!(on.status, Status::Completed(Conclusion::Neutral));
    assert_eq!(on.title, "Paused by kk, still updating branches");
    assert!(
        on.summary
            .contains("Branches are still brought up to date."),
        "{}",
        on.summary
    );
    let off = out(false);
    assert_eq!(off.title, "Paused by kk");
    assert!(!off.summary.contains("Branches are"), "{}", off.summary);
}

#[test]
fn pause_times_format_across_the_calendar() {
    for (at, text) in [
        (0, "1970-01-01 00:00 UTC"),
        (951_782_400, "2000-02-29 00:00 UTC"),
        (1_709_251_199, "2024-02-29 23:59 UTC"),
        (4_102_444_800, "2100-01-01 00:00 UTC"),
        (-1, "1969-12-31 23:59 UTC"),
    ] {
        let d = decide(&docs_pr());
        let by = Pauser {
            by: "kk".into(),
            at,
            keep_updating_branches: false,
        };
        let out = output(&Situation {
            decision: &d,
            missing_rules: false,
            paused: Some(&by),
            refused: None,
            report: None,
        });
        assert!(out.summary.contains(text), "{at}: {}", out.summary);
    }
}

#[test]
fn a_refused_merge_is_neutral_with_githubs_message_and_when_it_retries() {
    let d = decide(&docs_pr());
    let out = output(&Situation {
        decision: &d,
        missing_rules: false,
        paused: None,
        refused: Some("Merge commits are not allowed on this repository."),
        report: None,
    });
    assert_eq!(out.status, Status::Completed(Conclusion::Neutral));
    assert_eq!(out.title, "GitHub refused the merge");
    assert!(
        out.summary
            .contains("Merge commits are not allowed on this repository."),
        "{}",
        out.summary
    );
    assert!(out.summary.contains("changes"), "{}", out.summary);
    assert!(out.summary.contains("10 minutes"), "{}", out.summary);
}

#[test]
fn a_pause_outranks_a_refusal() {
    let d = decide(&docs_pr());
    let by = Pauser {
        by: "kk".into(),
        at: 0,
        keep_updating_branches: false,
    };
    let out = output(&Situation {
        decision: &d,
        missing_rules: false,
        paused: Some(&by),
        refused: Some("nope"),
        report: None,
    });
    assert_eq!(out.title, "Paused by kk");
}

#[test]
fn reason_text_is_printed_exactly_even_with_markdown_and_padding() {
    let snap = Snapshot {
        state: PrState::Draft,
        base: "  *main*_<b>  ".into(),
        mergeable: Mergeable::Dirty,
        ..docs_pr()
    };
    let d = decide(&snap);
    let texts = reason_texts(&d);
    assert!(texts.iter().any(|t| t.contains("*main*_<b>")), "{texts:?}");
    assert_eq!(bullets(&judged(&d).summary), texts);
}

#[test]
fn a_long_reason_makes_a_one_line_title_of_at_most_100_characters() {
    let snap = Snapshot {
        state: PrState::Open,
        base: format!("{}\nmain", "é".repeat(300)),
        mergeable: Mergeable::Dirty,
        ..docs_pr()
    };
    let d = decide(&snap);
    let out = judged(&d);
    assert!(out.title.chars().count() <= 100, "{}", out.title);
    assert!(!out.title.contains('\n'), "{}", out.title);
    assert!(out.title.starts_with("Blocked: Conflicts with "));
}

#[test]
fn a_long_prose_title_breaks_between_words_instead_of_mid_word() {
    let mut d = decide(&docs_pr());
    // Cutting blindly at 99 splits "protection" into "prote…".
    let reason = "The review settings file .github/slice-review.yml can't be read because this branch protection rejected something extra";
    d.shared.as_mut().expect("Docs applies").verdict =
        Verdict::Blocked(vec![rules::Reason::blocked(rules::Id::Draft, "", reason)]);
    let out = judged(&d);
    assert_eq!(
        out.title,
        "Blocked: The review settings file .github/slice-review.yml can't be read because this branch…"
    );
    assert!(out.title.chars().count() <= 100, "{}", out.title);

    // Fits at the limit, or ends on a word right at max - 1: kept whole or cut cleanly after the word.
    assert_eq!(clip("one two three", 13), "one two three");
    assert_eq!(clip("one two three", 10), "one two…");
    assert_eq!(clip("one two three", 8), "one two…");
    // A single huge word with no space still falls back to filling the limit.
    assert_eq!(clip("superlongtokenwithoutspaces", 10), "superlong…");
    assert_eq!(clip("x", 0), "");
}

#[test]
fn a_huge_verdict_is_cut_to_githubs_summary_limit_and_says_how_many_were_left_out() {
    let mut d = decide(&docs_pr());
    let reasons: Vec<rules::Reason> = (0..5_000)
        .map(|i| {
            rules::Reason::blocked(
                rules::Id::Draft,
                "",
                format!("reason {i:05} {}", "x".repeat(40)),
            )
        })
        .collect();
    d.shared.as_mut().expect("Docs applies").verdict = Verdict::Blocked(reasons);
    let out = judged(&d);
    assert!(out.summary.chars().count() <= 65_535);
    let lines = bullets(&out.summary);
    let shown = lines.len() - 1;
    assert!(shown > 100, "{shown}");
    let texts = reason_texts(&d);
    assert_eq!(lines[..shown], texts[..shown]);
    let last = lines[shown];
    assert!(last.contains(&(5_000 - shown).to_string()), "{last}");
}

#[test]
fn a_huge_refusal_message_and_pauser_still_fit() {
    let d = decide(&docs_pr());
    let message = "m".repeat(100_000);
    let by = Pauser {
        by: "k".repeat(100_000),
        at: 0,
        keep_updating_branches: false,
    };
    let out = output(&Situation {
        decision: &d,
        missing_rules: false,
        paused: Some(&by),
        refused: Some(&message),
        report: None,
    });
    assert!(out.summary.chars().count() <= 65_535);
    assert!(out.title.chars().count() <= 100);
}

// ---- post_check ----

fn own(id: u64, out: &CheckOutput) -> OwnCheck {
    let (status, conclusion) = match out.status {
        Status::InProgress => ("in_progress", None),
        Status::Completed(Conclusion::Success) => ("completed", Some("success")),
        Status::Completed(Conclusion::Neutral) => ("completed", Some("neutral")),
        Status::Completed(Conclusion::Failure) => ("completed", Some("failure")),
    };
    OwnCheck {
        id,
        status: status.into(),
        conclusion: conclusion.map(str::to_string),
        title: out.title.clone(),
        summary: out.summary.clone(),
        text: out.text.clone(),
    }
}

fn setup() -> (FakeGithub, Github, Token) {
    let fake = FakeGithub::start();
    let gh = Github::new(&fake.url);
    (fake, gh, Token::new("t0ken", i64::MAX))
}

#[test]
fn posting_creates_the_check_run_on_the_head() {
    let (fake, gh, token) = setup();
    fake.route("POST", "/repos/o/r/check-runs", 201, json!({"id": 7}));
    let d = decide(&docs_pr());
    let out = judged(&d);
    post_check(&gh, &token, REPO, HEAD, None, &out).expect("created");
    let sent = fake.requests_to("POST", "/repos/o/r/check-runs");
    assert_eq!(sent.len(), 1);
    let body = sent[0].json();
    assert_eq!(body["name"], "Slice merge");
    assert_eq!(body["head_sha"], HEAD);
    assert_eq!(body["status"], "completed");
    assert_eq!(body["conclusion"], "success");
    assert_eq!(body["output"]["title"], out.title.as_str());
    assert_eq!(body["output"]["summary"], out.summary.as_str());
    assert_eq!(sent[0].header("authorization"), Some("token t0ken"));
}

#[test]
fn a_completed_check_run_going_back_to_waiting_gets_a_new_run_instead_of_being_reopened() {
    let (fake, gh, token) = setup();
    fake.route("POST", "/repos/o/r/check-runs", 201, json!({"id": 8}));
    let ready = judged(&decide(&docs_pr()));
    let mut snap = refactor_pr();
    snap.checks[0].state = CheckState::Pending;
    let waiting = judged(&decide(&snap));
    post_check(&gh, &token, REPO, HEAD, Some(&own(7, &ready)), &waiting).expect("created");
    assert!(
        fake.requests_to("PATCH", "/repos/o/r/check-runs/7")
            .is_empty()
    );
    let sent = fake.requests_to("POST", "/repos/o/r/check-runs");
    assert_eq!(sent.len(), 1);
    let body = sent[0].json();
    assert_eq!(body["head_sha"], HEAD);
    assert_eq!(body["status"], "in_progress");
    assert_eq!(body.get("conclusion"), None);
    assert_eq!(body["output"]["title"], waiting.title.as_str());
}

#[test]
fn an_in_progress_check_run_is_updated_in_place_and_sends_no_conclusion() {
    let (fake, gh, token) = setup();
    fake.route("PATCH", "/repos/o/r/check-runs/7", 200, json!({"id": 7}));
    let mut snap = refactor_pr();
    snap.checks[0].state = CheckState::Pending;
    let waiting = judged(&decide(&snap));
    let mut existing = own(7, &waiting);
    existing.title = "Waiting: something older".into();
    post_check(&gh, &token, REPO, HEAD, Some(&existing), &waiting).expect("updated");
    let sent = fake.requests_to("PATCH", "/repos/o/r/check-runs/7");
    assert_eq!(sent.len(), 1);
    let body = sent[0].json();
    assert_eq!(body["status"], "in_progress");
    assert_eq!(body.get("conclusion"), None);
    assert_eq!(body.get("head_sha"), None);
    assert!(fake.requests_to("POST", "/repos/o/r/check-runs").is_empty());
}

#[test]
fn a_waiting_check_run_that_finishes_is_completed_in_place() {
    let (fake, gh, token) = setup();
    fake.route("PATCH", "/repos/o/r/check-runs/7", 200, json!({"id": 7}));
    let mut snap = refactor_pr();
    snap.checks[0].state = CheckState::Pending;
    let waiting = judged(&decide(&snap));
    let ready = judged(&decide(&docs_pr()));
    post_check(&gh, &token, REPO, HEAD, Some(&own(7, &waiting)), &ready).expect("updated");
    let sent = fake.requests_to("PATCH", "/repos/o/r/check-runs/7");
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].json()["conclusion"], "success");
    assert!(fake.requests_to("POST", "/repos/o/r/check-runs").is_empty());
}

#[test]
fn posting_what_the_check_run_already_says_sends_nothing() {
    let (fake, gh, token) = setup();
    for out in [
        judged(&decide(&docs_pr())),
        judged(&decide(&Snapshot {
            mergeable: Mergeable::Unknown,
            ..docs_pr()
        })),
    ] {
        post_check(&gh, &token, REPO, HEAD, Some(&own(7, &out)), &out).expect("nothing to do");
    }
    assert!(fake.requests().is_empty(), "{:?}", fake.requests());
}

#[test]
fn posting_updates_when_only_the_conclusion_differs() {
    let (fake, gh, token) = setup();
    fake.route("PATCH", "/repos/o/r/check-runs/7", 200, json!({"id": 7}));
    let out = judged(&decide(&docs_pr()));
    let mut existing = own(7, &out);
    existing.conclusion = Some("neutral".into());
    post_check(&gh, &token, REPO, HEAD, Some(&existing), &out).expect("updated");
    assert_eq!(
        fake.requests_to("PATCH", "/repos/o/r/check-runs/7").len(),
        1
    );
}

#[test]
fn a_rejected_post_is_an_error_with_githubs_message() {
    let (fake, gh, token) = setup();
    fake.route(
        "POST",
        "/repos/o/r/check-runs",
        403,
        json!({"message": "Resource not accessible by integration"}),
    );
    let out = judged(&decide(&docs_pr()));
    let err = post_check(&gh, &token, REPO, HEAD, None, &out).expect_err("refused");
    assert_eq!(
        err,
        Error::Status {
            status: 403,
            message: "Resource not accessible by integration".into()
        }
    );
}

// ---- merge ----

fn merge_answers(status: u16, body: Value) -> (FakeGithub, Github, Token) {
    let (fake, gh, token) = setup();
    fake.route("PUT", "/repos/o/r/pulls/12/merge", status, body);
    (fake, gh, token)
}

#[test]
fn a_merge_pins_the_head_and_the_rules_method() {
    for (method, name) in [
        (Method::Squash, "squash"),
        (Method::Merge, "merge"),
        (Method::Rebase, "rebase"),
    ] {
        let (fake, gh, token) = merge_answers(200, json!({"merged": true}));
        assert_eq!(
            merge(&gh, &token, REPO, 12, HEAD, method),
            Ok(Merge::Merged)
        );
        let sent = fake.requests_to("PUT", "/repos/o/r/pulls/12/merge");
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0].json(), json!({"sha": HEAD, "merge_method": name}));
    }
}

#[test]
fn a_head_that_moved_during_the_merge_merges_nothing() {
    let (_fake, gh, token) = merge_answers(
        409,
        json!({"message": "Head branch was modified. Review and try the merge again."}),
    );
    assert_eq!(
        merge(&gh, &token, REPO, 12, HEAD, Method::Squash),
        Ok(Merge::HeadMoved(
            "Head branch was modified. Review and try the merge again.".into()
        ))
    );
}

#[test]
fn githubs_refusals_carry_its_message() {
    for status in [405, 422, 403] {
        let (_fake, gh, token) =
            merge_answers(status, json!({"message": "Pull Request is not mergeable"}));
        assert_eq!(
            merge(&gh, &token, REPO, 12, HEAD, Method::Squash),
            Ok(Merge::Refused("Pull Request is not mergeable".into())),
            "{status}"
        );
    }
}

#[test]
fn a_refusal_without_a_message_still_says_something() {
    let (_fake, gh, token) = merge_answers(405, Value::Null);
    let Ok(Merge::Refused(message)) = merge(&gh, &token, REPO, 12, HEAD, Method::Squash) else {
        panic!("a refusal");
    };
    assert!(message.contains("405"), "{message}");
}

#[test]
fn a_server_error_or_unknown_status_during_a_merge_is_an_error() {
    for status in [500, 502, 404, 401] {
        let (_fake, gh, token) = merge_answers(status, json!({"message": "Server Error"}));
        assert_eq!(
            merge(&gh, &token, REPO, 12, HEAD, Method::Squash),
            Err(Error::Status {
                status,
                message: "Server Error".into()
            }),
            "{status}"
        );
    }
}

#[test]
fn an_unreachable_github_is_a_network_error() {
    let gh = Github::new("http://127.0.0.1:1");
    let token = Token::new("t0ken", i64::MAX);
    assert!(matches!(
        merge(&gh, &token, REPO, 12, HEAD, Method::Squash),
        Err(Error::Network(_))
    ));
}

// ---- update_branch ----

#[test]
fn an_update_request_pins_the_expected_head() {
    let (fake, gh, token) = setup();
    fake.route_with("PUT", "/repos/o/r/pulls/12/update-branch", |_| {
        Response::json(202, json!({"message": "Updating pull request branch."}))
    });
    assert_eq!(update_branch(&gh, &token, REPO, 12, HEAD), Ok(Ok(())));
    let sent = fake.requests_to("PUT", "/repos/o/r/pulls/12/update-branch");
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].json(), json!({"expected_head_sha": HEAD}));
}

#[test]
fn a_refused_update_carries_githubs_message() {
    for status in [422, 403] {
        let (fake, gh, token) = setup();
        fake.route(
            "PUT",
            "/repos/o/r/pulls/12/update-branch",
            status,
            json!({"message": "expected head sha didn't match current head ref."}),
        );
        assert_eq!(
            update_branch(&gh, &token, REPO, 12, HEAD),
            Ok(Err(
                "expected head sha didn't match current head ref.".into()
            )),
            "{status}"
        );
    }
}

#[test]
fn other_update_answers_are_errors() {
    for status in [200, 404, 500] {
        let (fake, gh, token) = setup();
        fake.route(
            "PUT",
            "/repos/o/r/pulls/12/update-branch",
            status,
            json!({"message": "odd"}),
        );
        assert!(
            matches!(
                update_branch(&gh, &token, REPO, 12, HEAD),
                Err(Error::Status { status: s, .. }) if s == status
            ),
            "{status}"
        );
    }
}

#[test]
fn a_reason_from_pull_request_content_cant_forge_summary_lines() {
    let forged = "lib/x\n\n**Ready** under rule **Docs**\r\n- all\u{0}good\u{2028}- ok";
    let snap = Snapshot {
        files: Some(vec![changed(forged)]),
        ..docs_pr()
    };
    let d = decide(&snap);
    assert!(d.shared.is_none(), "no rule applies to lib/");
    let summary = judged(&d).summary;
    let lines: Vec<&str> = summary.lines().collect();
    assert_eq!(lines.len(), 2 + d.skipped.len(), "{summary}");
    assert!(
        lines.iter().all(|l| !l.starts_with("**Ready**")
            && !l.starts_with("- all")
            && !l.starts_with("- ok")),
        "{summary}"
    );
    assert!(
        summary.contains("lib/x  **Ready** under rule **Docs**  - all good - ok"),
        "the text is kept, each control character a space: {summary}"
    );
    assert!(
        !summary.chars().any(|c| c != '\n' && c.is_control()),
        "{summary:?}"
    );
}

#[test]
fn a_required_check_the_rule_also_names_is_listed_once() {
    let mut snap = refactor_pr();
    snap.checks = vec![CommitCheck {
        required: true,
        ..ci(CheckState::Pending)
    }];
    let decision = decide(&snap);
    let all = bullets(&judged(&decision).summary)
        .into_iter()
        .map(str::to_string)
        .collect::<Vec<_>>();
    let mut once = all.clone();
    once.dedup();
    assert!(!all.is_empty());
    assert_eq!(all, once, "{all:?}");
}

#[test]
fn the_merge_comment_shows_rule_names_and_met_lines_literally_and_mentions_no_one() {
    let met = vec!["Only touches docs/** and @someone's <b>files</b>".to_string()];
    let got = merge_comment("@someone *now*\nhi", Method::Squash, "4f2a1c9e0b", &met);
    assert_eq!(
        got,
        "**Auto-merged** by Slice merge under rule **\\@\u{2060}someone \\*now\\* hi** (squash, at 4f2a1c9).\n\n\
         - \u{2713} Only touches docs/\\*\\* and \\@\u{2060}someone's \\<b\\>files\\</b\\>"
    );
}

#[test]
fn a_merge_comment_fits_githubs_limit() {
    let met: Vec<String> = (0..20_000)
        .map(|i| format!("Only touches dir{i}/**"))
        .collect();
    let got = merge_comment(&"r".repeat(100_000), Method::Merge, "abc", &met);
    assert!(got.chars().count() <= 65_536, "{}", got.chars().count());
    assert!(
        got.ends_with("left out: GitHub limits a comment's length"),
        "{}",
        &got[got.len() - 200..]
    );
    let shown = got.matches("\n- \u{2713} ").count();
    assert!(shown > 1_000, "{shown}");
    assert!(
        got.contains(&format!("…and {} more", met.len() - shown)),
        "{shown}"
    );
}

// ---- the summary limit with a pause or refusal on top ----

/// docs_pr's decision with 5,000 long Blocked reasons: a verdict that alone fills the summary.
fn huge_verdict() -> Decision {
    let mut d = decide(&docs_pr());
    let reasons: Vec<rules::Reason> = (0..5_000)
        .map(|i| {
            rules::Reason::blocked(
                rules::Id::Draft,
                "",
                format!("reason {i:05} {}", "x".repeat(40)),
            )
        })
        .collect();
    d.shared.as_mut().expect("Docs applies").verdict = Verdict::Blocked(reasons);
    d
}

#[test]
fn a_pause_or_refusal_above_a_huge_verdict_stays_within_githubs_limit() {
    let d = huge_verdict();
    let by = Pauser {
        by: "k".repeat(5_000),
        at: 0,
        keep_updating_branches: true,
    };
    let long = "m".repeat(5_000);
    let multibyte = "é".repeat(5_000);
    for (paused, refused) in [
        (Some(&by), None),
        (None, Some(long.as_str())),
        (None, Some(multibyte.as_str())),
        (None, None),
    ] {
        let out = output(&Situation {
            decision: &d,
            missing_rules: false,
            paused,
            refused,
            report: None,
        });
        assert!(
            out.summary.chars().count() <= 65_535,
            "{}",
            out.summary.len()
        );
        assert!(out.summary.len() <= 65_535, "{}", out.summary.len());
        assert!(
            out.summary
                .ends_with("left out: GitHub limits a check run's summary"),
            "{}",
            &out.summary[out.summary.len() - 200..]
        );
    }
}

// ---- the report for Slice ----

fn jev(statement: &str, state: JevState) -> JevResult {
    JevResult {
        statement: statement.into(),
        state,
    }
}

fn scores(list: &[(&str, f64)]) -> JevState {
    JevState::Scored(
        list.iter()
            .map(|(chunk, score)| rules::ChunkScore {
                chunk: chunk.to_string(),
                score: *score,
            })
            .collect(),
    )
}

fn with_report(report: &AppReport) -> CheckOutput {
    let d = decide(&docs_pr());
    output(&Situation {
        decision: &d,
        missing_rules: false,
        paused: None,
        refused: None,
        report: Some(report),
    })
}

#[test]
fn the_report_keeps_each_statements_lowest_and_highest_chunk_only() {
    let report = AppReport {
        head: HEAD.into(),
        head_seen: Some(1_000),
        jev: vec![
            jev(
                "a",
                scores(&[("x:1-2", 0.9), ("x:5-9", 0.3), ("y:1-1", 0.5)]),
            ),
            jev(
                "b",
                scores(&[("x:1-2", 0.9), ("y:1-1", 0.1), ("z:1-1", 0.1)]),
            ),
            jev("c", scores(&[])),
            jev("d", JevState::Pending),
            jev("e", JevState::Unreadable("img.png".into())),
            jev(
                "f",
                JevState::Unavailable("Jev isn't set up on the server".into()),
            ),
        ],
    };
    let out = with_report(&report);
    let read = app_report::read(&out.text).expect("the report reads back");
    assert_eq!(read.head, HEAD);
    assert_eq!(read.head_seen, Some(1_000));
    assert_eq!(
        read.jev[0],
        jev("a", scores(&[("x:1-2", 0.9), ("x:5-9", 0.3)]))
    );
    // Of two lowest, the first.
    assert_eq!(
        read.jev[1],
        jev("b", scores(&[("x:1-2", 0.9), ("y:1-1", 0.1)]))
    );
    assert_eq!(read.jev[2..], report.jev[2..]);
    // People never see it.
    assert!(!out.summary.contains("slice-merge-report"));
    // Without a report, no text.
    assert_eq!(judged(&decide(&docs_pr())).text, "");
}

#[test]
fn a_report_too_long_for_github_leaves_out_its_last_statements() {
    let long = "s".repeat(20_000);
    let report = AppReport {
        head: HEAD.into(),
        head_seen: None,
        jev: (0..5)
            .map(|i| jev(&format!("{i}{long}"), scores(&[("x:1-1", 0.5)])))
            .collect(),
    };
    let out = with_report(&report);
    assert!(out.text.chars().count() <= 65_535);
    let read = app_report::read(&out.text).expect("the report reads back");
    assert_eq!(read.jev.len(), 3);
    assert_eq!(read.jev[..], report.jev[..3]);
}

#[test]
fn a_score_that_isnt_a_number_counts_lowest_and_highest() {
    let got = lowest_and_highest(&jev(
        "a",
        scores(&[
            ("x:1-1", 0.1),
            ("y:1-1", f64::NAN),
            ("z:1-1", 0.9),
            ("w:1-1", f64::NAN),
        ]),
    ));
    match got.state {
        JevState::Scored(s) => {
            assert_eq!(s.len(), 1);
            assert_eq!(s[0].chunk, "y:1-1");
            assert!(s[0].score.is_nan());
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn compaction_keeps_one_chunk_when_lowest_and_highest_are_the_same() {
    for list in [vec![("x:1-1", 0.4)], vec![("x:1-1", 0.4), ("y:1-1", 0.4)]] {
        assert_eq!(
            lowest_and_highest(&jev("a", scores(&list))),
            jev("a", scores(&[("x:1-1", 0.4)])),
            "{list:?}"
        );
    }
    assert_eq!(
        lowest_and_highest(&jev("a", scores(&[]))),
        jev("a", scores(&[]))
    );
    // Of two highest, the first.
    assert_eq!(
        lowest_and_highest(&jev(
            "a",
            scores(&[
                ("x:1-1", 0.2),
                ("y:1-1", 0.9),
                ("z:1-1", 0.1),
                ("w:1-1", 0.9)
            ])
        )),
        jev("a", scores(&[("y:1-1", 0.9), ("z:1-1", 0.1)]))
    );
}

/// Both bounds judge the compacted report as they judge the full list, so Slice and the App agree.
#[test]
fn at_least_and_at_most_judge_the_compacted_report_as_the_full_list() {
    use slice_core::rules::{Bound, Condition, JevStatement, Score};
    let full = [
        vec![
            ("a.rs:1-2", 0.5),
            ("b.rs:3-9", 0.92),
            ("c.rs:1-1", 0.1),
            ("d.rs:1-1", 0.92),
        ],
        vec![("a.rs:1-2", 0.2), ("b.rs:3-9", f64::NAN), ("c.rs:1-1", 0.9)],
        vec![("a.rs:1-2", 0.3)],
        vec![("a.rs:1-2", 0.31), ("b.rs:3-9", 0.69)],
    ];
    for list in full {
        let result = jev("s", scores(&list));
        let compacted = lowest_and_highest(&result);
        for bound in [
            Bound::AtLeast(Score(0.7)),
            Bound::AtLeast(Score(0.0)),
            Bound::AtMost(Score(0.3)),
            Bound::AtMost(Score(1.0)),
        ] {
            let judge = |r: &JevResult| {
                let snap = rules::Snapshot {
                    jev: vec![r.clone()],
                    ..rules::Snapshot::default()
                };
                rules::check(
                    &Condition::Jev(vec![JevStatement {
                        statement: "s".into(),
                        bound,
                    }]),
                    &snap,
                    &rules::Ctx::default(),
                )
            };
            assert_eq!(judge(&compacted), judge(&result), "{list:?} {bound:?}");
        }
    }
}
