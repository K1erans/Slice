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
    let mut rule = store::new_rule("Full risk");
    rule.when = Event::Opened;
    rule.conditions = vec![Condition::RiskTier(vec![Tier::Full])];
    let until = Instant::now() + Duration::from_secs(60);
    loop {
        run(rt, 0.1);
        let verdict = engine::preview(&rt.state, &rule)
            .into_iter()
            .find(|(n, _)| *n == 42)
            .expect("#42 in the inbox")
            .1;
        if !matches!(verdict, AutomationVerdict::Waiting(_)) || Instant::now() > until {
            return verdict;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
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
    without_a_review_settings_file_shared_verdicts_use_the_built_in_list_and_the_rest_the_device_list,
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
        (42, Status::NoRule),
        "shared verdicts use the built-in list, as the App does"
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
// Saving against the file the edit started from (item 19).

const SETTINGS_PUT: &str = "reply/PUT_repos_test_project_contents_.github_slice-review.yml";

/// A teammate's commit of `yaml` to the review settings file, blob `blob`.
fn teammate_commits(yaml: &str, blob: &str) {
    let reply = json!({"type": "file", "encoding": "base64", "sha": blob, "content": super::merge_queue::base64(yaml)});
    fs::write(
        "rest/repos_test_project_contents_.github_slice-review.yml_ref_main.json",
        reply.to_string(),
    )
    .unwrap();
    let _ = fs::remove_file("rest/repos_test_project_contents_.github_slice-review.yml_ref_main.err");
}

/// The Automations page, tall enough for the review settings editor's footer.
fn automations(rt: &mut Runtime<State>) {
    rt.set_viewport((1440., 1600.), 1.);
    rt.update(|s, _| crate::views::pull_requests::automations::show(s));
    run(rt, 0.2);
}

fn press(rt: &mut Runtime<State>, key: &str) {
    assert!(rt.find(key).is_some(), "{key} is on screen");
    rt.click(key);
    run(rt, 0.2);
}

/// The open editor's sensitive paths field.
fn sensitive_field(rt: &Runtime<State>) -> String {
    let all = rt.elements();
    let field = all
        .iter()
        .find(|e| !e.exiting && e.key.as_deref() == Some("automations/review/edit/sensitive"))
        .expect("the editor is open");
    all.iter()
        .filter(|e| !e.exiting && e.path.starts_with(&field.path))
        .filter_map(|e| e.text.clone())
        .collect::<Vec<_>>()
        .join("\n")
}

/// Save in the editor, then Commit in the dialog.
fn save_as_commit(rt: &mut Runtime<State>) {
    press(rt, "automations/review/edit/save");
    run(rt, 0.3);
    press(rt, "automations/merge/save/how/segment1");
    press(rt, "automations/merge/save/confirm");
}

/// Waits for the dialog's write to come back: refused, failed, or done and the dialog closed.
fn settle(rt: &mut Runtime<State>) {
    let until = Instant::now() + Duration::from_secs(60);
    while rt.find("automations/merge/save/conflict").is_none()
        && rt.find("automations/merge/save/error").is_none()
        && rt.find("automations/merge/save/diff").is_some()
    {
        assert!(Instant::now() < until, "the write never came back");
        std::thread::sleep(Duration::from_millis(5));
        rt.frame(0.08);
    }
    run(rt, 0.2);
}

fn puts() -> usize {
    fs::read_to_string("requests")
        .unwrap_or_default()
        .lines()
        .filter(|l| l.starts_with("PUT"))
        .count()
}

one!(
    a_review_settings_save_never_writes_over_a_newer_file,
    newer_file
);

/// The editor opens on read 1; a teammate's commit lands and the queue reads it; Save says the file changed and
/// sends nothing; Reload opens the editor on the teammate's file.
fn newer_file(opened: Opened) {
    fixture(Some(FULL_RISK));
    settings_file(Some("risk:\n  sensitive: [\"a/**\"]\n"));
    let mut rt = open(opened);
    automations(&mut rt);
    press(&mut rt, "automations/review/edit-button");
    teammate_commits("risk:\n  sensitive: [\"a/**\", \"b/**\"]\n", "beef");
    rt.update(|s, _| crate::merge_queue::refreshed(s));
    super::merge_queue::wait(&mut rt);
    assert_eq!(
        q(&rt).settings_read.as_ref().unwrap().blob.as_deref(),
        Some("beef")
    );
    assert!(!sensitive_field(&rt).contains("b/**"), "the draft is read 1's");
    press(&mut rt, "automations/review/edit/save");
    run(&mut rt, 0.3);
    assert!(rt.find("automations/merge/save/conflict").is_some());
    assert!(rt.elements().iter().any(|e| !e.exiting
        && e.text.as_deref() == Some("The file changed since you started editing")));
    press(&mut rt, "automations/merge/save/how/segment1");
    press(&mut rt, "automations/merge/save/confirm");
    run(&mut rt, 0.5);
    assert_eq!(puts(), 0, "nothing is written over the teammate's file");
    press(&mut rt, "automations/merge/save/conflict/reload");
    super::merge_queue::wait(&mut rt);
    run(&mut rt, 0.3);
    assert!(rt.find("automations/merge/save/diff").is_none(), "the dialog closed");
    assert!(
        sensitive_field(&rt).contains("b/**"),
        "the editor reopened on the newest file: {}",
        sensitive_field(&rt)
    );
}

one!(
    github_refusing_a_stale_review_settings_save_offers_to_reload,
    refused_stale
);

/// The queue hasn't seen the teammate's commit, so the dialog opens; GitHub refuses the stale blob.
fn refused_stale(opened: Opened) {
    fixture(Some(FULL_RISK));
    settings_file(Some("risk:\n  sensitive: [\"a/**\"]\n"));
    let mut rt = open(opened);
    automations(&mut rt);
    press(&mut rt, "automations/review/edit-button");
    press(&mut rt, "automations/review/edit/add-bot");
    rt.click("automations/review/edit/bot/0/login");
    type_text(&mut rt, "greptile-apps[bot]");
    rt.click("automations/review/edit/bot/0/find");
    type_text(&mut rt, "Confidence score: {n}/5");
    run(&mut rt, 0.2);
    fs::create_dir_all("reply").unwrap();
    fs::write(
        format!("{SETTINGS_PUT}.err"),
        "gh: .github/slice-review.yml does not match 5e77 (HTTP 409)",
    )
    .unwrap();
    save_as_commit(&mut rt);
    settle(&mut rt);
    assert_eq!(puts(), 1);
    let body: Value = serde_json::from_str(&fs::read_to_string("last-body").unwrap()).unwrap();
    assert_eq!(body["sha"], "5e77", "saved against the blob the edit started from");
    assert!(rt.find("automations/merge/save/conflict").is_some());
    assert!(
        rt.find("automations/merge/save/error").is_none(),
        "the conflict, not GitHub's words"
    );
    // Any other refusal keeps GitHub's reason.
    press(&mut rt, "automations/merge/save/cancel");
    rt.update(|s, _| crate::views::pull_requests::automations::show(s));
    run(&mut rt, 0.2);
    press(&mut rt, "automations/review/edit-button");
    press(&mut rt, "automations/review/edit/add-bot");
    rt.click("automations/review/edit/bot/0/login");
    type_text(&mut rt, "greptile-apps[bot]");
    rt.click("automations/review/edit/bot/0/find");
    type_text(&mut rt, "Confidence score: {n}/5");
    fs::write(format!("{SETTINGS_PUT}.err"), "gh: Validation Failed (HTTP 422)").unwrap();
    save_as_commit(&mut rt);
    settle(&mut rt);
    assert!(rt.find("automations/merge/save/conflict").is_none());
    assert!(rt.find("automations/merge/save/error").is_some());
}

one!(
    a_create_file_draft_refuses_when_the_file_now_exists,
    created_meanwhile
);

fn created_meanwhile(opened: Opened) {
    fixture(Some(FULL_RISK));
    settings_file(None);
    let mut rt = open(opened);
    automations(&mut rt);
    press(&mut rt, "automations/review/create");
    // The queue reads the file a teammate just added.
    teammate_commits("risk:\n  sensitive: [\"b/**\"]\n", "beef");
    rt.update(|s, _| crate::merge_queue::refreshed(s));
    super::merge_queue::wait(&mut rt);
    press(&mut rt, "automations/review/edit/save");
    run(&mut rt, 0.3);
    assert!(rt.find("automations/merge/save/conflict").is_some());
    assert!(rt.elements().iter().any(|e| !e.exiting
        && e.text.as_deref().is_some_and(|t| t.contains("now exists"))));
    press(&mut rt, "automations/merge/save/how/segment1");
    press(&mut rt, "automations/merge/save/confirm");
    run(&mut rt, 0.5);
    assert_eq!(puts(), 0);
    // The queue hasn't seen it: GitHub refuses a create without the file's blob.
    press(&mut rt, "automations/merge/save/cancel");
    settings_file(None);
    rt.update(|s, _| crate::views::pull_requests::automations::show(s));
    rt.update(|s, _| crate::merge_queue::refreshed(s));
    super::merge_queue::wait(&mut rt);
    press(&mut rt, "automations/review/create");
    fs::create_dir_all("reply").unwrap();
    fs::write(
        format!("{SETTINGS_PUT}.err"),
        "gh: Invalid request.\n\n\"sha\" wasn't supplied. (HTTP 422)",
    )
    .unwrap();
    save_as_commit(&mut rt);
    settle(&mut rt);
    assert_eq!(puts(), 1);
    let body: Value = serde_json::from_str(&fs::read_to_string("last-body").unwrap()).unwrap();
    assert_eq!(body.get("sha"), None, "a create sends no blob");
    assert!(rt.find("automations/merge/save/conflict").is_some());
}

one!(
    reload_after_a_conflict_does_not_wait_for_a_personal_jev_job,
    reload_beside_jev
);

/// A personal Jev rule's job hangs on #42 while the review settings save finds a newer file: Reload reopens the editor
/// on it as soon as the queue's read lands, not once Jev answers.
fn reload_beside_jev(opened: Opened) {
    use crate::jev::tests::{KEY, Reply, fake};
    fixture(Some(super::merge_queue::RULES));
    prs(&[(42, pr(42, "@SHA@", "OPEN", &["backend"], "SUCCESS"))]);
    fs::write(
        "rest/repos_test_project_contents_test.rs_ref_abc1234.json",
        json!({"type": "file", "encoding": "base64", "sha": "f00d", "content": super::merge_queue::base64("new\n")})
            .to_string(),
    )
    .unwrap();
    settings_file(Some("risk:\n  sensitive: [\"a/**\"]\n"));
    let jev = fake(vec![Reply::Hang]);
    let mut rt = open(opened);
    fs::write("jev-key", KEY).unwrap();
    let base = jev.base.clone();
    rt.update(move |s, _| {
        s.settings.guide.jev_key = Some(crate::jev::KeyStore::File);
        s.github.live.as_mut().unwrap().merge.work.jev.base = Some(base.clone());
        let mut saved = engine::rules(s).clone();
        saved.merge = vec![slice_core::rules::MergeRule {
            name: "Careful".into(),
            mode: slice_core::rules::Mode::Ask,
            merge_method: slice_core::rules::Method::Squash,
            approvals: 0,
            conditions: vec![Condition::Jev(vec![slice_core::rules::JevStatement {
                statement: "makes network calls".into(),
                bound: slice_core::rules::Bound::AtMost(slice_core::rules::Score(0.3)),
            }])],
        }];
        engine::save_rules(s, saved).unwrap();
        merge_queue::recompute(s);
    });
    run(&mut rt, 0.3);
    assert!(q(&rt).jev_running(42), "Jev is scoring #42");
    automations(&mut rt);
    press(&mut rt, "automations/review/edit-button");
    teammate_commits("risk:\n  sensitive: [\"a/**\", \"b/**\"]\n", "beef");
    rt.update(|s, _| crate::merge_queue::refreshed(s));
    let until = Instant::now() + Duration::from_secs(60);
    while q(&rt).reading() && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(5));
        rt.frame(0.08);
    }
    press(&mut rt, "automations/review/edit/save");
    run(&mut rt, 0.3);
    assert!(rt.find("automations/merge/save/conflict").is_some());
    press(&mut rt, "automations/merge/save/conflict/reload");
    let until = Instant::now() + Duration::from_secs(60);
    while !(rt.find("automations/review/edit/sensitive").is_some() && sensitive_field(&rt).contains("b/**"))
        && Instant::now() < until
    {
        std::thread::sleep(Duration::from_millis(5));
        rt.frame(0.08);
    }
    assert!(q(&rt).jev_running(42), "Jev is still scoring #42");
    assert!(
        sensitive_field(&rt).contains("b/**"),
        "the editor reopened on the newest file while Jev runs"
    );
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

/// #42's shared verdict in `expected.txt`'s form: the verdict, the rule, then each reason.
fn shared_lines(rt: &Runtime<State>) -> String {
    assert_eq!(q(rt).error, None);
    let outcome = q(rt)
        .entry(42)
        .expect("#42 in the queue")
        .decision
        .shared
        .clone()
        .expect("a shared rule applies");
    let word = match outcome.verdict {
        slice_core::rules::Verdict::Ready => "Ready",
        slice_core::rules::Verdict::Waiting(_) => "Waiting",
        slice_core::rules::Verdict::Blocked(_) => "Blocked",
    };
    let mut lines = format!("{word}\n{}\n", outcome.rule.expect("from a rule").name);
    for reason in outcome.verdict.reasons() {
        lines.push_str(&reason.text);
        lines.push('\n');
    }
    lines
}

/// `at` (Unix seconds, under a day) as GitHub writes a time.
fn iso(at: i64) -> String {
    format!(
        "1970-01-01T{:02}:{:02}:{:02}Z",
        at / 3600,
        at / 60 % 60,
        at % 60
    )
}

/// The pull request each shape starts from (`crates/slice-core/tests/parity.rs`'s `plain`): #42 by `sam`, `sam/x` into
/// `main` at head `abc1234`, clean, no checks, its head arrived at 1000, changing `files` (`src/a.rs` +1 when `None`).
/// Returns it as the snapshot query does, for the shape to adjust before [`serve`].
fn plain(rules: &str, files: Option<Vec<Value>>) -> Value {
    fixture(Some(rules));
    let files = files.unwrap_or_else(|| {
        vec![
            json!({"filename": "src/a.rs", "additions": 1, "deletions": 0, "status": "modified",
            "patch": "@@ -1 +1,2 @@\n a\n+b"}),
        ]
    });
    let count = files.len();
    fs::write(
        "rest/repos_test_project_pulls_42_files_per_page_100.json",
        json!([files]).to_string(),
    )
    .unwrap();
    fs::write(
        "rest/repos_test_project_pulls_42.json",
        json!({"number": 42, "user": {"login": "sam"}, "title": "Example", "state": "open",
            "requested_reviewers": [{"login": "tester"}], "head": {"ref": "sam/x", "sha": "@SHA@"},
            "base": {"ref": "main"}, "changed_files": count})
        .to_string(),
    )
    .unwrap();
    // The inbox's own detail of #42 counts the same files.
    let mut detail: Value =
        serde_json::from_str(&fs::read_to_string("gql/PullRequest.json").unwrap()).unwrap();
    detail["data"]["repository"]["pullRequest"]["changedFiles"] = json!(count);
    gql("PullRequest", detail);
    fs::write(
        "rest/repos_test_project_commits_abc1234_check-suites_per_page_100.json",
        json!({"total_count": 1, "check_suites": [{"created_at": iso(1_000)}]}).to_string(),
    )
    .unwrap();
    gql(
        "ForcePushes",
        json!({"data": {"repository": {"pullRequest": {"timelineItems": {"nodes": []}}}}}),
    );
    let mut p = pr(42, "@SHA@", "OPEN", &[], "SUCCESS");
    p["headRefName"] = json!("sam/x");
    p["commits"] = json!({"nodes": [{"commit": {"oid": "@SHA@", "statusCheckRollup": null}}]});
    p
}

/// Serves `p` as the only open pull request.
fn serve(p: Value) {
    prs(&[(42, p)]);
}

one!(
    a_failing_check_hidden_behind_a_newer_same_named_one_blocks_in_slice_too,
    two_suites
);

fn two_suites(opened: Opened) {
    let mut p = plain(
        include_str!("../../../crates/slice-core/tests/parity/two-suites/slice-merge.yml"),
        None,
    );
    let run = |id: u64, conclusion: &str, at: i64, app: u64, suite: u64| {
        json!({"__typename": "CheckRun", "databaseId": id, "name": "test", "status": "COMPLETED",
            "conclusion": conclusion, "title": "", "summary": "", "isRequired": false,
            "startedAt": iso(at - 60), "completedAt": iso(at),
            "checkSuite": {"databaseId": suite, "app": {"databaseId": app, "slug": format!("ci-{app}")}}})
    };
    // Newest first: GitHub's rollup order isn't by time.
    p["commits"]["nodes"][0]["commit"]["statusCheckRollup"] = json!({"contexts": {"nodes": [
        run(6, "SUCCESS", 2_100, 2, 22),
        run(5, "FAILURE", 2_000, 1, 11),
    ]}});
    serve(p);
    let rt = open(opened);
    assert_eq!(
        shared_lines(&rt),
        include_str!("../../../crates/slice-core/tests/parity/two-suites/expected.txt")
    );
}

/// A review of the head by `login`: as REST lists it, then as GraphQL does.
fn reviewed(login: &str, state: &str, at: i64) -> [Value; 2] {
    let bot = login.ends_with("[bot]");
    let name = login.trim_end_matches("[bot]");
    [
        json!({"id": at, "user": {"login": login, "type": if bot { "Bot" } else { "User" }}, "state": state,
            "body": "", "commit_id": "abc1234", "submitted_at": iso(at)}),
        json!({"author": {"__typename": if bot { "Bot" } else { "User" }, "login": name}, "state": state,
            "body": "", "submittedAt": iso(at), "authorCanPushToRepository": !bot,
            "commit": {"oid": "abc1234"}}),
    ]
}

/// `p` with `reviews` (oldest first): GraphQL holds the newest 100 and says there are more, REST lists them all, and
/// every human reviewer can push.
fn with_reviews(mut p: Value, reviews: &[[Value; 2]]) -> Value {
    let newest: Vec<Value> = reviews
        .iter()
        .skip(reviews.len().saturating_sub(100))
        .map(|[_, gql]| gql.clone())
        .collect();
    p["reviews"] = json!({"pageInfo": {"hasPreviousPage": reviews.len() > 100}, "nodes": newest});
    let all: Vec<Value> = reviews.iter().map(|[rest, _]| rest.clone()).collect();
    fs::write(
        "rest/repos_test_project_pulls_42_reviews_per_page_100.json",
        json!([all]).to_string(),
    )
    .unwrap();
    for [rest, _] in reviews {
        if rest["user"]["type"] == "User" {
            fs::write(
                format!(
                    "rest/repos_test_project_collaborators_{}_permission.json",
                    rest["user"]["login"].as_str().unwrap()
                ),
                json!({"permission": "write", "role_name": "write"}).to_string(),
            )
            .unwrap();
        }
    }
    p
}

/// 100 comment-only reviews by a bot, at 2000 to 2099.
fn bot_chatter() -> Vec<[Value; 2]> {
    (0..100)
        .map(|i| reviewed("coderabbitai[bot]", "COMMENTED", 2_000 + i))
        .collect()
}

one!(
    a_change_request_before_a_hundred_newer_reviews_still_blocks_in_slice_too,
    old_change_request
);

fn old_change_request(opened: Opened) {
    let p = plain(
        include_str!("../../../crates/slice-core/tests/parity/old-change-request/slice-merge.yml"),
        None,
    );
    let reviews: Vec<[Value; 2]> = std::iter::once(reviewed("bob", "CHANGES_REQUESTED", 1_500))
        .chain(bot_chatter())
        .chain([reviewed("carl", "APPROVED", 3_000)])
        .collect();
    serve(with_reviews(p, &reviews));
    let rt = open(opened);
    assert_eq!(
        shared_lines(&rt),
        include_str!("../../../crates/slice-core/tests/parity/old-change-request/expected.txt")
    );
}

one!(
    an_approval_after_a_hundred_reviews_counts_in_slice_too,
    late_approval
);

fn late_approval(opened: Opened) {
    let p = plain(
        include_str!("../../../crates/slice-core/tests/parity/late-approval/slice-merge.yml"),
        None,
    );
    let reviews: Vec<[Value; 2]> = bot_chatter()
        .into_iter()
        .chain([reviewed("carl", "APPROVED", 3_000)])
        .collect();
    serve(with_reviews(p, &reviews));
    let rt = open(opened);
    assert_eq!(
        shared_lines(&rt),
        include_str!("../../../crates/slice-core/tests/parity/late-approval/expected.txt")
    );
}

/// `count` docs files as `pulls/42/files` lists them.
fn docs_files(count: usize) -> Vec<Value> {
    (0..count)
        .map(|i| {
            json!({"filename": format!("docs/f{i}.md"), "additions": 1, "deletions": 0, "status": "added",
                "patch": "@@ -0,0 +1 @@\n+ok"})
        })
        .collect()
}

one!(
    four_hundred_changed_files_are_all_read_by_slice_too,
    many_files
);

fn many_files(opened: Opened) {
    serve(plain(
        include_str!("../../../crates/slice-core/tests/parity/many-files/slice-merge.yml"),
        Some(docs_files(400)),
    ));
    let rt = open(opened);
    assert_eq!(
        shared_lines(&rt),
        include_str!("../../../crates/slice-core/tests/parity/many-files/expected.txt")
    );
}

one!(more_files_than_github_lists_block_in_slice_too, too_many_files);

fn too_many_files(opened: Opened) {
    serve(plain(
        include_str!("../../../crates/slice-core/tests/parity/too-many-files/slice-merge.yml"),
        Some(docs_files(3_000)),
    ));
    let rt = open(opened);
    assert_eq!(
        shared_lines(&rt),
        include_str!("../../../crates/slice-core/tests/parity/too-many-files/expected.txt")
    );
}

one!(
    without_a_review_settings_file_slice_uses_the_built_in_sensitive_paths_too,
    no_review_settings
);

/// This device's sensitive paths include `billing/**`; the shared verdict still follows the built-in list.
fn no_review_settings(opened: Opened) {
    let files = vec![
        json!({"filename": "billing/invoice.rs", "additions": 3, "deletions": 1, "status": "modified",
            "patch": "@@ -1 +1,3 @@\n-a\n+b\n+c\n+d"}),
    ];
    serve(plain(
        include_str!("../../../crates/slice-core/tests/parity/no-review-settings/slice-merge.yml"),
        Some(files),
    ));
    settings_file(None);
    let mut rt = open(opened);
    device(&mut rt, &["billing/**"]);
    assert_eq!(
        shared_lines(&rt),
        include_str!("../../../crates/slice-core/tests/parity/no-review-settings/expected.txt")
    );
}

/// `p` with the merge App's `Slice merge` check run on its head, whose output text holds `report`.
fn with_report(mut p: Value, report: &str) -> Value {
    p["commits"]["nodes"][0]["commit"]["statusCheckRollup"] = json!({"contexts": {"nodes": [
        {"__typename": "CheckRun", "databaseId": 777, "name": "Slice merge", "status": "COMPLETED",
         "conclusion": "NEUTRAL", "title": "Blocked", "summary": "Blocked", "isRequired": false,
         "completedAt": iso(1_200),
         "checkSuite": {"databaseId": 9, "app": {"databaseId": 15368, "slug": "slice-merge-kk"}}},
    ]}});
    fs::write(
        "rest/repos_test_project_check-runs_777.json",
        json!({"id": 777, "output": {"title": "Blocked", "summary": "Blocked", "text": report}})
            .to_string(),
    )
    .unwrap();
    p
}

const REPORT: &str = include_str!("../../../crates/slice-core/tests/parity/app-report/report.txt");

one!(
    the_apps_report_on_the_head_gives_slice_the_apps_jev_verdict,
    app_report
);

fn app_report(opened: Opened) {
    let p = plain(
        include_str!("../../../crates/slice-core/tests/parity/app-report/slice-merge.yml"),
        None,
    );
    serve(with_report(p, REPORT));
    let rt = open(opened);
    assert_eq!(
        shared_lines(&rt),
        include_str!("../../../crates/slice-core/tests/parity/app-report/expected.txt")
    );
}

one!(
    the_apps_report_on_another_head_leaves_slice_waiting,
    app_report_elsewhere
);

fn app_report_elsewhere(opened: Opened) {
    let p = plain(
        include_str!("../../../crates/slice-core/tests/parity/app-report/slice-merge.yml"),
        None,
    );
    serve(with_report(p, &REPORT.replace("abc1234", "0123abc")));
    let rt = open(opened);
    assert_eq!(
        shared_lines(&rt),
        "Waiting\nCareful\nChecked by the merge App\n"
    );
}
