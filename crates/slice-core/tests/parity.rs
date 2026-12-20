//! The parity fixture (`tests/parity/`) through slice-core's own interface: the merge App and Slice's queue read the
//! same two files and the same pull request through their own paths and must say the same.

use slice_core::rules::{
    self, Changed, CheckKind, CheckState, Comment, CommitCheck, Mergeable, ParseOptions, Poster,
    Review, ReviewState, RulesFile, SettingsFile, Snapshot, Verdict, app_report,
};

/// The pull request `tests/parity/README.md` describes.
fn snapshot() -> Snapshot {
    let changed = |path: &str, added, removed| Changed {
        path: path.into(),
        added,
        removed,
    };
    Snapshot {
        author: "sam".into(),
        base: "main".into(),
        head_ref: "sam/invoice".into(),
        head: "p4r1ty0".into(),
        head_since: Some(1_000),
        mergeable: Mergeable::Clean,
        files: Some(vec![
            changed("billing/invoice.rs", 3, 1),
            changed("vendor/lib/x.c", 1, 0),
        ]),
        comments: vec![Comment {
            author: "greptile-apps[bot]".into(),
            body: "**Confidence score: 3/5**".into(),
            created_at: 1_100,
            updated_at: 1_100,
        }],
        ..Snapshot::default()
    }
}

/// A verdict as `expected.txt` spells it: the verdict, the rule, then each reason.
fn lines(verdict: &Verdict, rule: &str) -> String {
    let word = match verdict {
        Verdict::Ready => "Ready",
        Verdict::Waiting(_) => "Waiting",
        Verdict::Blocked(_) => "Blocked",
    };
    let mut out = format!("{word}\n{rule}\n");
    for reason in verdict.reasons() {
        out.push_str(&reason.text);
        out.push('\n');
    }
    out
}

#[test]
fn the_parity_fixture_gives_the_expected_verdict() {
    let rules = rules::parse(
        include_str!("parity/slice-merge.yml"),
        ParseOptions::default(),
    )
    .expect("the fixture's rules parse");
    let settings = rules::parse_settings(include_str!("parity/slice-review.yml"))
        .expect("the fixture's review settings parse");
    let decision = rules::decide(
        &RulesFile::Rules(rules),
        &SettingsFile::Settings(settings),
        &[],
        &snapshot(),
    );
    let outcome = decision.shared.expect("a shared rule applies");
    let rule = outcome.rule.expect("from a rule");
    assert_eq!(
        lines(&outcome.verdict, &rule.name),
        include_str!("parity/expected.txt")
    );
}

#[test]
fn without_the_review_settings_the_fixture_would_say_something_else() {
    let rules = rules::parse(
        include_str!("parity/slice-merge.yml"),
        ParseOptions::default(),
    )
    .expect("the fixture's rules parse");
    let decision = rules::decide(
        &RulesFile::Rules(rules),
        &SettingsFile::Missing,
        &[],
        &snapshot(),
    );
    let outcome = decision.shared.expect("a shared rule applies");
    assert_eq!(
        outcome.rule.expect("from a rule").name,
        "Small changes",
        "billing/** is not sensitive by default"
    );
    assert_ne!(
        lines(&outcome.verdict, "Small changes"),
        include_str!("parity/expected.txt")
    );
}

// ---- the shapes the two snapshot builders read differently (tests/parity/<shape>/) ----

/// Judges `snap` under `rules` and the review settings `settings` (`None`: no file, the built-in settings) as the
/// shared verdict, in `expected.txt`'s form.
fn shared(rules: &str, settings: Option<&str>, snap: &Snapshot) -> String {
    let rules = rules::parse(rules, ParseOptions::default()).expect("the shape's rules parse");
    let settings = match settings {
        Some(yaml) => SettingsFile::Settings(
            rules::parse_settings(yaml).expect("the shape's review settings parse"),
        ),
        None => SettingsFile::Missing,
    };
    let decision = rules::decide(&RulesFile::Rules(rules), &settings, &[], snap);
    let outcome = decision.shared.expect("a shared rule applies");
    let rule = outcome.rule.expect("from a rule");
    lines(&outcome.verdict, &rule.name)
}

/// The pull request every shape starts from: `sam/x` into `main` at head `abc1234`, clean, arrived at 1000, changing
/// `src/a.rs` (+1).
fn plain() -> Snapshot {
    Snapshot {
        author: "sam".into(),
        base: "main".into(),
        head_ref: "sam/x".into(),
        head: "abc1234".into(),
        head_since: Some(1_000),
        mergeable: Mergeable::Clean,
        files: Some(vec![Changed {
            path: "src/a.rs".into(),
            added: 1,
            removed: 0,
        }]),
        ..Snapshot::default()
    }
}

/// A check run named `test` from App `app`'s suite `suite`, done at `at`.
fn test_run(state: CheckState, app: u64, suite: u64, at: i64) -> CommitCheck {
    CommitCheck {
        name: "test".into(),
        kind: CheckKind::Run,
        state,
        required: false,
        commit: "abc1234".into(),
        poster: Some(Poster {
            login: format!("ci-{app}[bot]"),
            maintainer: false,
        }),
        description: String::new(),
        summary: String::new(),
        updated_at: at,
        suite: format!("{app}/{suite}"),
    }
}

#[test]
fn a_failing_check_hidden_behind_a_newer_same_named_one_blocks() {
    let mut snap = plain();
    // Oldest first, as both builders sort them.
    snap.checks = vec![
        test_run(CheckState::Failed, 1, 11, 2_000),
        test_run(CheckState::Passed, 2, 22, 2_100),
    ];
    assert_eq!(
        shared(
            include_str!("parity/two-suites/slice-merge.yml"),
            None,
            &snap
        ),
        include_str!("parity/two-suites/expected.txt")
    );
}

/// `reviewer`'s review of the head at `at`.
fn review(author: &str, state: ReviewState, can_write: bool, at: i64) -> Review {
    Review {
        author: author.into(),
        state,
        commit: "abc1234".into(),
        body: String::new(),
        can_write,
        submitted_at: at,
    }
}

/// 100 comment-only reviews by a bot, at 2000 to 2099.
fn bot_chatter() -> Vec<Review> {
    (0..100)
        .map(|i| {
            review(
                "coderabbitai[bot]",
                ReviewState::Commented,
                false,
                2_000 + i,
            )
        })
        .collect()
}

#[test]
fn a_change_request_before_a_hundred_newer_reviews_still_blocks() {
    let mut snap = plain();
    snap.reviews = std::iter::once(review("bob", ReviewState::ChangesRequested, true, 1_500))
        .chain(bot_chatter())
        .chain([review("carl", ReviewState::Approved, true, 3_000)])
        .collect();
    assert_eq!(
        shared(
            include_str!("parity/old-change-request/slice-merge.yml"),
            None,
            &snap
        ),
        include_str!("parity/old-change-request/expected.txt")
    );
}

#[test]
fn an_approval_after_a_hundred_reviews_counts() {
    let mut snap = plain();
    snap.reviews = bot_chatter()
        .into_iter()
        .chain([review("carl", ReviewState::Approved, true, 3_000)])
        .collect();
    assert_eq!(
        shared(
            include_str!("parity/late-approval/slice-merge.yml"),
            None,
            &snap
        ),
        include_str!("parity/late-approval/expected.txt")
    );
}

/// `count` docs files, `docs/f0.md` on, each +1.
fn docs(count: usize) -> Vec<Changed> {
    (0..count)
        .map(|i| Changed {
            path: format!("docs/f{i}.md"),
            added: 1,
            removed: 0,
        })
        .collect()
}

#[test]
fn four_hundred_changed_files_are_all_read() {
    let mut snap = plain();
    snap.files = Some(docs(400));
    assert_eq!(
        shared(
            include_str!("parity/many-files/slice-merge.yml"),
            None,
            &snap
        ),
        include_str!("parity/many-files/expected.txt")
    );
}

#[test]
fn more_files_than_github_lists_block() {
    let mut snap = plain();
    snap.files = None;
    snap.too_many_files = true;
    assert_eq!(
        shared(
            include_str!("parity/too-many-files/slice-merge.yml"),
            None,
            &snap
        ),
        include_str!("parity/too-many-files/expected.txt")
    );
}

#[test]
fn without_a_review_settings_file_the_built_in_sensitive_paths_count() {
    let mut snap = plain();
    snap.files = Some(vec![Changed {
        path: "billing/invoice.rs".into(),
        added: 3,
        removed: 1,
    }]);
    assert_eq!(
        shared(
            include_str!("parity/no-review-settings/slice-merge.yml"),
            None,
            &snap
        ),
        include_str!("parity/no-review-settings/expected.txt")
    );
}

#[test]
fn the_apps_report_on_the_head_gives_the_jev_verdict() {
    let report = app_report::read(include_str!("parity/app-report/report.txt"))
        .expect("the fixture's report reads");
    let mut snap = plain();
    assert_eq!(report.head, snap.head);
    snap.jev = report.jev;
    assert_eq!(
        shared(
            include_str!("parity/app-report/slice-merge.yml"),
            None,
            &snap
        ),
        include_str!("parity/app-report/expected.txt")
    );
}
