//! The rules file and review settings in `docs/AUTO_MERGE.md`, read from the doc itself and judged through the public
//! interface only, the way Slice and the merge App call it.

use slice_core::rules::{
    self, Applies, Changed, CheckKind, CheckState, ChunkScore, Comment, CommitCheck, Condition,
    DOOR_STATUS, Id, JevResult, JevState, MergeRule, Mergeable, Method, Mode, ParseOptions, Poster,
    Review, ReviewState, RulesFile, SettingsFile, Snapshot, Verdict, Viewer,
};

const HEAD: &str = "4f2a9c1";

/// The `nth` YAML block under the doc's "Rules file" heading, counted from 0.
fn doc_block(nth: usize) -> &'static str {
    let doc = include_str!("../../../docs/AUTO_MERGE.md");
    let mut rest = &doc[doc
        .find("## Rules file")
        .expect("the doc has a Rules file section")..];
    for _ in 0..nth {
        let start = rest.find("```yaml\n").expect("a yaml block") + "```yaml\n".len();
        rest = &rest[start..];
        rest = &rest[rest.find("```").expect("the block ends") + 3..];
    }
    let start = rest.find("```yaml\n").expect("a yaml block") + "```yaml\n".len();
    let end = start + rest[start..].find("```").expect("the block ends");
    &rest[start..end]
}

/// The rules file: the section's first block.
fn doc_rules() -> &'static str {
    doc_block(0)
}

fn file() -> RulesFile {
    RulesFile::Rules(
        rules::parse(doc_rules(), ParseOptions::default()).expect("the doc's example parses"),
    )
}

/// The review settings: the section's second block.
fn settings() -> SettingsFile {
    SettingsFile::Settings(
        rules::parse_settings(doc_block(1)).expect("the doc's review settings parse"),
    )
}

fn changed(path: &str, lines: usize) -> Changed {
    Changed {
        path: path.into(),
        added: lines,
        removed: 0,
    }
}

fn check(name: &str, state: CheckState) -> CommitCheck {
    CommitCheck {
        name: name.into(),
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

fn door(by: &str, maintainer: bool, says: &str) -> CommitCheck {
    CommitCheck {
        name: DOOR_STATUS.into(),
        kind: CheckKind::Status,
        state: CheckState::Passed,
        required: false,
        commit: HEAD.into(),
        poster: Some(Poster {
            login: by.into(),
            maintainer,
        }),
        description: says.into(),
        summary: String::new(),
        updated_at: 0,
        suite: String::new(),
    }
}

/// A pull request touching README.md only, mergeable, nothing else known.
fn docs_pr() -> Snapshot {
    Snapshot {
        author: "sam".into(),
        base: "main".into(),
        head_ref: "sam/typo".into(),
        head: HEAD.into(),
        head_since: Some(1_000),
        mergeable: Mergeable::Clean,
        files: Some(vec![changed("README.md", 2)]),
        ..Snapshot::default()
    }
}

/// A 120-line change in src/ with every Small refactors requirement met.
fn refactor_pr() -> Snapshot {
    Snapshot {
        head_ref: "sam/tidy".into(),
        files: Some(vec![changed("src/lib.rs", 120)]),
        reviews: vec![Review {
            author: "alice".into(),
            state: ReviewState::Approved,
            commit: HEAD.into(),
            body: String::new(),
            can_write: true,
            submitted_at: 0,
        }],
        checks: vec![
            check("ci / test", CheckState::Passed),
            door("kk", false, "Two-way door"),
        ],
        comments: vec![Comment {
            author: "greptile-apps[bot]".into(),
            body: "## Summary\n\n**Confidence score: 4/5**".into(),
            created_at: 900,
            updated_at: 1_100,
        }],
        jev: vec![JevResult {
            statement: "makes network calls".into(),
            state: JevState::Scored(vec![ChunkScore {
                chunk: "src/lib.rs:1-120".into(),
                score: 0.03,
            }]),
        }],
        ..docs_pr()
    }
}

fn verdict(snap: &Snapshot) -> Verdict {
    rules::decide(&file(), &settings(), &[], snap)
        .shared
        .expect("a shared rule applies")
        .verdict
}

fn ids(v: &Verdict) -> Vec<Id> {
    v.reasons().iter().map(|r| r.id).collect()
}

#[test]
fn the_docs_example_parses_and_round_trips() {
    let RulesFile::Rules(parsed) = file() else {
        unreachable!()
    };
    assert_eq!(parsed.trusted, ["kk"]);
    let names: Vec<&str> = parsed.rules.iter().map(|r| r.name.as_str()).collect();
    assert_eq!(names, ["Docs", "Small refactors"]);
    assert_eq!(parsed.rules[0].mode, Mode::Automatic);
    assert_eq!(parsed.rules[1].merge_method, Method::Squash);
    let yaml = rules::to_yaml(&parsed).expect("every condition in the doc can be written");
    assert_eq!(rules::parse(&yaml, ParseOptions::default()), Ok(parsed));
}

#[test]
fn a_docs_only_change_with_green_checks_is_ready_to_merge_on_its_own() {
    let decision = rules::decide(&file(), &settings(), &[], &docs_pr());
    let outcome = decision.shared.expect("Docs applies");
    assert_eq!(outcome.verdict, Verdict::Ready);
    let rule = outcome.rule.expect("from a rule");
    assert_eq!((rule.name.as_str(), rule.mode), ("Docs", Mode::Automatic));
    assert_eq!(decision.skipped.len(), 1);
    assert_eq!(decision.skipped[0].rule, "Small refactors");
}

#[test]
fn a_refactor_waits_for_ci_then_is_ready_for_a_click() {
    let mut snap = refactor_pr();
    snap.checks[0].state = CheckState::Pending;
    let waiting = verdict(&snap);
    assert!(matches!(waiting, Verdict::Waiting(_)), "{waiting:?}");
    assert_eq!(ids(&waiting), [Id::ChecksPassed]);

    let decision = rules::decide(&file(), &settings(), &[], &refactor_pr());
    let outcome = decision.shared.expect("Small refactors applies");
    assert_eq!(outcome.verdict, Verdict::Ready);
    assert_eq!(outcome.rule.expect("from a rule").mode, Mode::Ask);
    assert_eq!(decision.skipped[0].rule, "Docs");
}

#[test]
fn a_change_too_big_for_every_rule_gets_no_verdict_and_says_why() {
    let snap = Snapshot {
        files: Some(vec![changed("src/lib.rs", 400)]),
        ..refactor_pr()
    };
    let decision = rules::decide(&file(), &settings(), &[], &snap);
    assert_eq!(decision.shared, None);
    let skipped: Vec<&str> = decision.skipped.iter().map(|s| s.rule.as_str()).collect();
    assert_eq!(skipped, ["Docs", "Small refactors"]);
    assert!(
        decision.skipped[1].text.contains("400"),
        "{:?}",
        decision.skipped[1]
    );
}

#[test]
fn a_one_way_door_blocks_and_an_untrusted_door_status_waits() {
    let mut snap = refactor_pr();
    snap.checks[1] = door("kk", false, "One-way door");
    let blocked = verdict(&snap);
    assert!(matches!(blocked, Verdict::Blocked(_)), "{blocked:?}");
    assert_eq!(ids(&blocked), [Id::TwoWayDoorsOnly]);

    snap.checks[1] = door("mallory", false, "Two-way door");
    let waiting = verdict(&snap);
    assert!(matches!(waiting, Verdict::Waiting(_)), "{waiting:?}");
    assert!(waiting.reasons()[0].text.contains("mallory"), "{waiting:?}");

    snap.checks[1] = door("mallory", true, "Two-way door");
    assert_eq!(
        verdict(&snap),
        Verdict::Ready,
        "a maintainer counts without being listed"
    );
}

#[test]
fn an_approval_of_an_older_commit_still_counts_for_the_ask_me_rule() {
    let mut snap = refactor_pr();
    snap.reviews[0].commit = "0ld".into();
    assert_eq!(verdict(&snap), Verdict::Ready);
}

#[test]
fn a_stale_bot_score_and_a_high_jev_score_hold_the_refactor() {
    let mut snap = refactor_pr();
    snap.comments[0].updated_at = 999;
    let waiting = verdict(&snap);
    assert_eq!(ids(&waiting), [Id::BotScore]);
    assert!(matches!(waiting, Verdict::Waiting(_)));

    let mut snap = refactor_pr();
    snap.jev[0].state = JevState::Scored(vec![ChunkScore {
        chunk: "src/lib.rs:10-24".into(),
        score: 0.92,
    }]);
    let blocked = verdict(&snap);
    assert_eq!(ids(&blocked), [Id::Jev]);
    assert_eq!(
        blocked.reasons()[0].text,
        "“makes network calls”: src/lib.rs:10-24 scored 0.92, must be at most 0.3"
    );
}

#[test]
fn the_floor_holds_back_a_docs_change_that_is_a_draft_or_labelled_do_not_merge() {
    let snap = Snapshot {
        state: rules::PrState::Draft,
        labels: vec!["Do-Not-Merge".into()],
        ..docs_pr()
    };
    let blocked = verdict(&snap);
    assert!(matches!(blocked, Verdict::Blocked(_)));
    assert_eq!(ids(&blocked), [Id::Draft, Id::DoNotMerge]);
}

#[test]
fn a_personal_rule_adds_a_step_before_merge_but_never_changes_the_shared_verdict() {
    let snap = Snapshot {
        viewer: Some(Viewer {
            login: "kk".into(),
            unread_files: Some(3),
            unpublished_comments: Some(0),
        }),
        ..refactor_pr()
    };
    let mine = MergeRule {
        name: "Read it myself".into(),
        mode: Mode::Ask,
        merge_method: Method::Squash,
        approvals: 0,
        conditions: vec![Condition::AllFilesReviewed],
    };
    let decision = rules::decide(&file(), &settings(), std::slice::from_ref(&mine), &snap);
    assert_eq!(
        decision.shared.expect("shared applies").verdict,
        Verdict::Ready
    );
    assert_eq!(decision.steps.len(), 1);
    assert!(decision.steps[0].verdict.reasons()[0].text.contains('3'));

    let docs = rules::decide(
        &file(),
        &settings(),
        &[mine],
        &Snapshot {
            viewer: snap.viewer,
            ..docs_pr()
        },
    );
    assert!(
        docs.steps.is_empty(),
        "an automatic merge isn't held by a personal rule"
    );
}

#[test]
fn a_broken_rules_file_blocks_every_pull_request_with_its_line() {
    let broken = format!("{}      whne: true\n", doc_rules());
    let error = rules::parse(&broken, ParseOptions::default()).expect_err("an unknown key");
    assert!(error.line > 20, "{error}");
    let decision = rules::decide(
        &RulesFile::Broken(error.clone()),
        &settings(),
        &[],
        &docs_pr(),
    );
    let verdict = decision.shared.expect("blocked").verdict;
    assert_eq!(ids(&verdict), [Id::RulesFile]);
    assert!(
        verdict.reasons()[0].text.contains(&error.line.to_string()),
        "{verdict:?}"
    );
}

#[test]
fn one_rule_on_its_own_and_the_bot_matcher_for_the_editor() {
    let RulesFile::Rules(parsed) = file() else {
        unreachable!()
    };
    assert!(matches!(
        rules::evaluate(
            &parsed.rules[0],
            &refactor_pr(),
            &parsed.trusted,
            settings().in_force()
        ),
        Applies::No(_)
    ));
    let cleaned = rules::bot::clean("**Confidence   score:** 4.5/5");
    assert_eq!(
        rules::bot::find(&cleaned, "Confidence score: {n}/5"),
        Some(4.5)
    );
}

#[test]
fn the_docs_review_settings_parse_round_trip_and_feed_the_rules() {
    let SettingsFile::Settings(parsed) = settings() else {
        unreachable!()
    };
    assert_eq!(parsed.sensitive, ["**/auth/**", "migrations/**"]);
    assert_eq!(parsed.jev_skip, ["vendor/**"]);
    assert_eq!(
        parsed.template("greptile-apps[bot]"),
        Some("Confidence score: {n}/5")
    );
    let yaml = rules::settings_to_yaml(&parsed).expect("the doc's settings can be written");
    assert_eq!(rules::parse_settings(&yaml), Ok(parsed));

    let decision = rules::decide(&file(), &SettingsFile::Missing, &[], &refactor_pr());
    let blocked = decision.shared.expect("Small refactors applies").verdict;
    assert_eq!(
        ids(&blocked),
        [Id::BotScore],
        "no template without the settings"
    );
}

#[test]
fn a_ready_outcome_lists_what_the_rule_met_for_the_merge_comment() {
    let outcome = rules::decide(&file(), &settings(), &[], &docs_pr())
        .shared
        .expect("Docs applies");
    assert_eq!(outcome.verdict, Verdict::Ready);
    let lines: Vec<&str> = outcome.met.iter().map(|m| m.text.as_str()).collect();
    assert_eq!(
        lines,
        [
            "Open and not a draft",
            "Not from a fork",
            "No conflicts, and branch protection is satisfied",
            "No required checks",
            "No changes requested",
            "Not labelled do-not-merge",
            "Only touches docs/** or **/*.md",
        ]
    );
}
