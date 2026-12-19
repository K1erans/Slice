//! The repository's review settings (`.github/slice-review.yml`) on the inbox fixture: read with the rules file, the
//! settings in force for the queue, Automations and the review tools (the file when it exists and parses, the built-in
//! defaults when it is broken, this device's sensitive paths when there is none), a broken file blocking shared
//! verdicts, saving it by path, and the parity fixture judged through the queue.
//!
//! The fixture's pull requests change `test.rs`; the device's sensitive paths start as the built-in defaults, which
//! don't match it.
use super::merge_queue::{
    fixture, open, pr, prs, q, reasons, rules_file, settings_file, statuses, tick,
};
use super::*;
use crate::automations::eval::Verdict as AutomationVerdict;
use crate::automations::risk::Tier;
use crate::automations::{Condition, Event, engine, store};
use crate::merge_queue::{self, Status};
use slice_core::rules::{ReviewSettings, SETTINGS_PATH, SettingsFile};

macro_rules! one {
    ($name:ident, $body:expr) => {
        #[test]
        fn $name() {
            $crate::tests::github_inbox::variant(module_path!(), stringify!($name), false, $body);
        }
    };
}

/// One shared rule that applies only to Full-risk changes labelled backend.
const FULL_RISK: &str = "version: 1
rules:
  - name: Careful
    mode: ask
    approvals: 0
    when:
      label: [backend]
      risk_tier: [full]
";

/// This device's sensitive paths for the connected repository.
fn device(rt: &mut Runtime<State>, sensitive: &[&str]) {
    let sensitive: Vec<String> = sensitive.iter().map(|g| (*g).to_owned()).collect();
    rt.update(move |s, _| {
        let mut rules = engine::rules(s).clone();
        rules.sensitive = sensitive.clone();
        engine::save_rules(s, rules).unwrap();
        merge_queue::recompute(s);
    });
}

/// An automation that runs on Full-risk changes, previewed against #42 once its files are read.
fn automation_on_42(rt: &mut Runtime<State>) -> AutomationVerdict {
    rt.update(engine::want_files);
    run(rt, 0.3);
    let mut rule = store::new_rule("Full risk");
    rule.when = Event::Opened;
    rule.conditions = vec![Condition::RiskTier(vec![Tier::Full])];
    engine::preview(&rt.state, &rule)
        .into_iter()
        .find(|(n, _)| *n == 42)
        .expect("#42 in the inbox")
        .1
}

/// The sensitive paths an automation run hands the review tools (their specialists' risk tier).
fn tools_sensitive(rt: &Runtime<State>) -> Vec<String> {
    crate::automations::work::context(&rt.state)
        .expect("connected")
        .sensitive()
        .to_vec()
}

one!(
    the_review_settings_file_wins_over_the_device_list_everywhere,
    file_wins
);

fn file_wins(opened: Opened) {
    fixture(Some(FULL_RISK));
    // Whitespace around a glob is the YAML's to keep: a quoted padded glob stays as written; plain ones trim.
    settings_file(Some("risk:\n  sensitive: [test.rs, \"docs/**\"]\n"));
    let mut rt = open(opened);
    let queue = q(&rt);
    assert_eq!(queue.error, None);
    let read = queue.settings_read.as_ref().unwrap();
    assert_eq!(
        (read.branch.as_str(), read.blob.as_deref()),
        ("main", Some("5e77"))
    );
    assert!(matches!(queue.settings, Some(SettingsFile::Settings(_))));
    assert_eq!(
        statuses(&rt)[0],
        (42, Status::Ready),
        "test.rs is sensitive"
    );
    let sensitive = vec!["test.rs".to_owned(), "docs/**".to_owned()];
    assert_eq!(merge_queue::review_settings(&rt.state).sensitive, sensitive);
    assert!(matches!(
        automation_on_42(&mut rt),
        AutomationVerdict::Match(_)
    ));
    assert_eq!(tools_sensitive(&rt), sensitive);
    // The file says nothing is sensitive; the device list says test.rs is: the file still wins.
    settings_file(Some("risk:\n  sensitive: []\n"));
    device(&mut rt, &["test.rs"]);
    tick(&mut rt);
    assert_eq!(statuses(&rt)[0], (42, Status::NoRule));
    assert!(merge_queue::review_settings(&rt.state).sensitive.is_empty());
    assert!(matches!(
        automation_on_42(&mut rt),
        AutomationVerdict::Miss(_)
    ));
    assert!(tools_sensitive(&rt).is_empty());
}

one!(
    without_a_review_settings_file_the_device_list_is_used,
    device_fallback
);

fn device_fallback(opened: Opened) {
    fixture(Some(FULL_RISK));
    let mut rt = open(opened);
    assert_eq!(q(&rt).settings, Some(SettingsFile::Missing));
    assert_eq!(q(&rt).settings_read.as_ref().unwrap().yaml, None);
    assert_eq!(statuses(&rt)[0], (42, Status::NoRule), "built-in defaults");
    // Duplicates and blank lines are the editor's to tidy; the device list is used as saved.
    device(&mut rt, &["test.rs"]);
    assert_eq!(
        statuses(&rt)[0],
        (42, Status::Ready),
        "judged again at once"
    );
    assert_eq!(
        merge_queue::review_settings(&rt.state),
        ReviewSettings {
            sensitive: vec!["test.rs".into()],
            ..ReviewSettings::NONE
        },
        "no Jev skips, no bot templates"
    );
    assert!(matches!(
        automation_on_42(&mut rt),
        AutomationVerdict::Match(_)
    ));
    assert_eq!(tools_sensitive(&rt), ["test.rs"]);
    // An empty file is the built-in settings, not the device's.
    settings_file(Some(""));
    tick(&mut rt);
    assert_eq!(
        q(&rt).settings,
        Some(SettingsFile::Settings(ReviewSettings::default()))
    );
    assert_eq!(statuses(&rt)[0], (42, Status::NoRule));
    // So is a file of only comments.
    settings_file(Some("# Review settings come later.\n"));
    tick(&mut rt);
    assert_eq!(
        merge_queue::review_settings(&rt.state),
        ReviewSettings::default()
    );
}

one!(
    a_broken_review_settings_file_blocks_shared_verdicts_and_uses_the_built_in_defaults_elsewhere,
    broken_settings
);

fn broken_settings(opened: Opened) {
    fixture(Some(FULL_RISK));
    // The same bot twice (case and spaces aside) is an error on its second line.
    settings_file(Some(
        "bots:\n  \"greptile-apps[bot]\": { find: \"Score {n}\" }\n  \" Greptile-Apps[bot] \": { find: \"Score {n}\" }\n",
    ));
    let mut rt = open(opened);
    device(&mut rt, &["test.rs"]);
    assert!(matches!(q(&rt).settings, Some(SettingsFile::Broken(_))));
    for (n, status) in statuses(&rt) {
        assert_eq!(status, Status::Blocked, "#{n}");
        let reasons = reasons(&rt, n);
        assert!(
            reasons
                .iter()
                .any(|r| r.contains(SETTINGS_PATH) && r.contains("line 3")),
            "#{n}: {reasons:?}"
        );
    }
    assert!(
        q(&rt)
            .entry(42)
            .unwrap()
            .decision
            .shared
            .as_ref()
            .unwrap()
            .rule
            .is_none(),
        "no rule wins"
    );
    // Everything else uses the built-in defaults, as the queue does for personal rules, never the device's list.
    assert_eq!(
        merge_queue::review_settings(&rt.state),
        ReviewSettings::default()
    );
    assert!(matches!(
        automation_on_42(&mut rt),
        AutomationVerdict::Miss(_)
    ));
    assert_eq!(tools_sensitive(&rt), ReviewSettings::default().sensitive);
    // Malformed YAML too.
    settings_file(Some("risk:\n  sensitive: [unclosed\n"));
    tick(&mut rt);
    assert!(matches!(q(&rt).settings, Some(SettingsFile::Broken(_))));
    assert_eq!(q(&rt).counts().blocked, 4);
    // Fixed on GitHub: the next read uses it.
    settings_file(Some("risk:\n  sensitive: [test.rs]\n"));
    tick(&mut rt);
    assert_eq!(statuses(&rt)[0], (42, Status::Ready));
    // Without a rules file there are no verdicts, broken settings or not.
    settings_file(Some("jev: {skip: [\"[\"]}\n"));
    rules_file(None);
    tick(&mut rt);
    assert!(matches!(q(&rt).settings, Some(SettingsFile::Broken(_))));
    assert!(statuses(&rt).iter().all(|(_, s)| *s == Status::NoRule));
}

one!(
    a_failed_review_settings_read_fails_the_queue_read,
    settings_read_fails
);

/// Only a 404 means no file: any other failure keeps the last verdicts and says why.
fn settings_read_fails(opened: Opened) {
    fixture(Some(FULL_RISK));
    settings_file(Some("risk:\n  sensitive: [test.rs]\n"));
    let mut rt = open(opened);
    assert_eq!(statuses(&rt)[0], (42, Status::Ready));
    fs::write(
        "rest/repos_test_project_contents_.github_slice-review.yml_ref_main.err",
        "gh: Server Error (HTTP 500)",
    )
    .unwrap();
    tick(&mut rt);
    assert_eq!(q(&rt).error.as_deref(), Some("gh: Server Error (HTTP 500)"));
    assert_eq!(statuses(&rt)[0], (42, Status::Ready));
    assert!(matches!(q(&rt).settings, Some(SettingsFile::Settings(_))));
}

// ---------------------------------------------------------------------------
// Parity: crates/slice-core/tests/parity through the queue's own reads.

one!(
    the_parity_fixture_gives_the_same_verdict_through_the_queue,
    parity
);

/// The pull request `crates/slice-core/tests/parity/README.md` describes, served as GitHub would. The head is hex
/// (`abc1234`, not the README's `p4r1ty0`) because the queue reads the head's check suites by commit id; the head
/// plays no part in the verdict.
fn parity(opened: Opened) {
    fixture(Some(include_str!(
        "../../../crates/slice-core/tests/parity/slice-merge.yml"
    )));
    settings_file(Some(include_str!(
        "../../../crates/slice-core/tests/parity/slice-review.yml"
    )));
    let mut one = pr(42, "@SHA@", "OPEN", &[], "SUCCESS");
    one["headRefName"] = json!("sam/invoice");
    one["commits"] = json!({"nodes": [{"commit": {"oid": "@SHA@", "statusCheckRollup": null}}]});
    one["comments"] = json!({"nodes": [{"author": {"__typename": "Bot", "login": "greptile-apps"},
        "body": "**Confidence score: 3/5**", "createdAt": "1970-01-01T00:18:20Z", "lastEditedAt": null}]});
    prs(&[(42, one)]);
    fs::write(
        "rest/repos_test_project_pulls_42_files_per_page_100.json",
        json!([[
            {"filename": "billing/invoice.rs", "additions": 3, "deletions": 1, "status": "modified", "patch": "@@ -1 +1,3 @@\n-a\n+b\n+c\n+d"},
            {"filename": "vendor/lib/x.c", "additions": 1, "deletions": 0, "status": "added", "patch": "@@ -0,0 +1 @@\n+x"},
        ]])
        .to_string(),
    )
    .unwrap();
    fs::write(
        "rest/repos_test_project_pulls_42.json",
        json!({"number": 42, "user": {"login": "sam"}, "title": "Example", "state": "open",
            "requested_reviewers": [{"login": "tester"}], "head": {"ref": "sam/invoice", "sha": "@SHA@"},
            "base": {"ref": "main"}, "changed_files": 2})
        .to_string(),
    )
    .unwrap();
    // The inbox's own detail of #42 counts the same two files.
    let mut detail: Value =
        serde_json::from_str(&fs::read_to_string("gql/PullRequest.json").unwrap()).unwrap();
    detail["data"]["repository"]["pullRequest"]["changedFiles"] = json!(2);
    gql("PullRequest", detail);
    // The head arrived at 1000: its first check suite.
    fs::write(
        "rest/repos_test_project_commits_abc1234_check-suites_per_page_100.json",
        json!({"total_count": 1, "check_suites": [{"created_at": "1970-01-01T00:16:40Z"}]})
            .to_string(),
    )
    .unwrap();
    gql(
        "ForcePushes",
        json!({"data": {"repository": {"pullRequest": {"timelineItems": {"nodes": []}}}}}),
    );
    let rt = open(opened);
    assert_eq!(q(&rt).error, None);
    let entry = q(&rt).entry(42).unwrap();
    assert_eq!(entry.snap.head_since, Some(1_000));
    let outcome = entry
        .decision
        .shared
        .as_ref()
        .expect("a shared rule applies");
    let word = match outcome.verdict {
        slice_core::rules::Verdict::Ready => "Ready",
        slice_core::rules::Verdict::Waiting(_) => "Waiting",
        slice_core::rules::Verdict::Blocked(_) => "Blocked",
    };
    let mut lines = format!("{word}\n{}\n", outcome.rule.as_ref().unwrap().name);
    for reason in outcome.verdict.reasons() {
        lines.push_str(&reason.text);
        lines.push('\n');
    }
    assert_eq!(
        lines,
        include_str!("../../../crates/slice-core/tests/parity/expected.txt")
    );
}
