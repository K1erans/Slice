//! The parity fixture (`tests/parity/`) through slice-core's own interface: the merge App and Slice's queue read the
//! same two files and the same pull request through their own paths and must say the same.

use slice_core::rules::{
    self, Changed, Comment, Mergeable, ParseOptions, RulesFile, SettingsFile, Snapshot, Verdict,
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
