//! The live merge queue on the inbox fixture (AM-14, AM-15, AM-20): the rules file read from the default branch,
//! each open pull request's verdict and reasons, and the Merge button's re-read, re-judge and pinned-head merge.
//!
//! The fixture repository: #42 Ready under the Ask me rule Backend, #43 Waiting on a running `ci / test`, #44 a
//! Blocked draft, #45 covered by no rule. Heads are hex (#42's is `abc1234`, `def5678` after a push).
use super::*;
use crate::merge_queue::{self, MergeButton, MergeState, Status};
use crate::views::pull_requests::REFRESH_SECS;
use slice_core::rules::{self, MergeRule, Mode, RulesFile, Verdict};

/// A test running `body: fn(Opened)` in the fixture with the checkout opened locally: the queue doesn't care where
/// Git runs.
macro_rules! one {
    ($name:ident, $body:expr) => {
        #[test]
        fn $name() {
            $crate::tests::github_inbox::variant(module_path!(), stringify!($name), false, $body);
        }
    };
}

pub(super) const RULES: &str = "version: 1
rules:
  - name: Backend
    mode: ask
    merge_method: squash
    approvals: 0
    when:
      label: [backend]
      checks_passed: [\"ci / test\"]
";

const RULES_FILE: &str = "rest/repos_test_project_contents_.github_slice-merge.yml_ref_main";
const SETTINGS_FILE: &str = "rest/repos_test_project_contents_.github_slice-review.yml_ref_main";

/// Hex heads, the fixture's pull requests and `yaml` as the rules file on main (`None`: GitHub answers 404).
pub(super) fn fixture(yaml: Option<&str>) {
    let gh = fs::read_to_string("gh").unwrap();
    let gh = gh
        .replacen("sha=abc\n", "sha=abc1234\n", 1)
        .replacen("sha=def;", "sha=def5678;", 1);
    script(Path::new("gh"), &gh);
    rules_file(yaml);
    prs(&[
        (42, pr(42, "@SHA@", "OPEN", &["backend"], "SUCCESS")),
        (43, pr(43, "4343434", "OPEN", &["backend"], "PENDING")),
        (44, pr(44, "4444444", "DRAFT", &["backend"], "SUCCESS")),
        (45, pr(45, "4545454", "OPEN", &[], "SUCCESS")),
    ]);
}

/// The rules file on main from now on.
pub(super) fn rules_file(yaml: Option<&str>) {
    fs::create_dir_all("rest").unwrap();
    let _ = fs::remove_file(format!("{RULES_FILE}.json"));
    let _ = fs::remove_file(format!("{RULES_FILE}.err"));
    match yaml {
        Some(yaml) => {
            let reply = json!({"type": "file", "encoding": "base64", "sha": "b10b", "content": base64(yaml)});
            fs::write(format!("{RULES_FILE}.json"), reply.to_string()).unwrap();
        }
        None => fs::write(format!("{RULES_FILE}.err"), "gh: Not Found (HTTP 404)").unwrap(),
    }
}

/// The review settings file on main from now on (`None`: GitHub answers 404).
pub(super) fn settings_file(yaml: Option<&str>) {
    fs::create_dir_all("rest").unwrap();
    let _ = fs::remove_file(format!("{SETTINGS_FILE}.json"));
    let _ = fs::remove_file(format!("{SETTINGS_FILE}.err"));
    match yaml {
        Some(yaml) => {
            let reply = json!({"type": "file", "encoding": "base64", "sha": "5e77", "content": base64(yaml)});
            fs::write(format!("{SETTINGS_FILE}.json"), reply.to_string()).unwrap();
        }
        None => fs::write(format!("{SETTINGS_FILE}.err"), "gh: Not Found (HTTP 404)").unwrap(),
    }
}

/// The inbox list, the open numbers and the snapshot reply all give `prs`, in this order (newest first).
pub(super) fn prs(prs: &[(u32, Value)]) {
    let rows: Vec<Value> = prs
        .iter()
        .map(|(_, p)| {
            let mut row = p.clone();
            row["title"] = json!(format!("Change {}", p["number"]));
            row["createdAt"] = json!("2026-12-01T10:00:00Z");
            row["additions"] = json!(1);
            row["deletions"] = json!(1);
            row["reviewRequests"] = json!({"nodes": []});
            row["commits"] =
                json!({"nodes": [{"commit": {"statusCheckRollup": {"state": "SUCCESS"}}}]});
            row
        })
        .collect();
    gql(
        "PullRequests",
        json!({"data": {"repository": {"pullRequests": {"nodes": rows}}}}),
    );
    let numbers: Vec<Value> = prs.iter().map(|(n, _)| json!({"number": n})).collect();
    gql(
        "MergeQueueNumbers",
        json!({"data": {"repository": {"pullRequests": {"nodes": numbers}}}}),
    );
    let snaps: serde_json::Map<String, Value> = prs
        .iter()
        .map(|(n, p)| (format!("pr{n}"), p.clone()))
        .collect();
    gql("MergeSnapshots", json!({"data": {"repository": snaps}}));
    for (n, p) in prs {
        if *n != 42 {
            fs::write(
                format!("rest/repos_test_project_pulls_{n}.json"),
                json!({"number": n, "head": {"sha": p["headRefOid"]}}).to_string(),
            )
            .unwrap();
        }
    }
}

/// A pull request as both the list and the snapshot query return it. `ci` is `ci / test`'s state on the head.
pub(super) fn pr(n: u32, head: &str, state: &str, labels: &[&str], ci: &str) -> Value {
    let (status, conclusion) = match ci {
        "PENDING" => ("IN_PROGRESS", Value::Null),
        done => ("COMPLETED", json!(done)),
    };
    json!({
        "number": n, "state": "OPEN", "isDraft": state == "DRAFT", "isCrossRepository": false, "body": "",
        "headRefName": format!("topic-{n}"), "headRefOid": head, "baseRefName": "main",
        "mergeable": "MERGEABLE", "mergeStateStatus": if state == "DRAFT" { "DRAFT" } else { "CLEAN" },
        "reviewDecision": null, "author": {"login": "sam"},
        "labels": {"nodes": labels.iter().map(|l| json!({"name": l})).collect::<Vec<_>>()},
        "reviews": {"nodes": []},
        "reviewThreads": {"totalCount": 0, "nodes": []},
        "comments": {"nodes": []},
        "commits": {"nodes": [{"commit": {"oid": head, "statusCheckRollup": {"contexts": {"nodes": [
            {"__typename": "CheckRun", "name": "ci / test", "status": status, "conclusion": conclusion,
             "isRequired": false, "checkSuite": {"app": {"slug": "github-actions"}}},
        ]}}}}]},
    })
}

pub(super) fn base64(text: &str) -> String {
    const ABC: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for chunk in text.as_bytes().chunks(3) {
        let b = [
            chunk[0],
            *chunk.get(1).unwrap_or(&0),
            *chunk.get(2).unwrap_or(&0),
        ];
        let n = u32::from(b[0]) << 16 | u32::from(b[1]) << 8 | u32::from(b[2]);
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(ABC[(n >> (18 - 6 * i) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

/// Connects and waits for the queue's first read.
pub(super) fn open(opened: Opened) -> Runtime<State> {
    let mut rt = opened.rt;
    connect(&mut rt);
    wait(&mut rt);
    rt
}

/// Waits until no queue read or merge is running.
pub(super) fn wait(rt: &mut Runtime<State>) {
    let until = Instant::now() + Duration::from_secs(10);
    run(rt, 0.1);
    while merge_queue::queue(&rt.state).is_some_and(|q| q.busy()) {
        assert!(Instant::now() < until, "stuck waiting for the merge queue");
        std::thread::sleep(Duration::from_millis(5));
        rt.frame(0.08);
    }
    run(rt, 0.1);
}

/// Lets one auto-refresh interval pass and waits for the inbox and the queue to read again.
pub(super) fn tick(rt: &mut Runtime<State>) {
    rt.frame(REFRESH_SECS + 1.0);
    let until = Instant::now() + Duration::from_secs(10);
    while rt.state.github.refreshing() {
        assert!(Instant::now() < until, "stuck waiting for the refresh tick");
        std::thread::sleep(Duration::from_millis(5));
        rt.frame(0.08);
    }
    wait(rt);
}

pub(super) fn q(rt: &Runtime<State>) -> &merge_queue::MergeQueue {
    merge_queue::queue(&rt.state).expect("connected")
}

/// Each entry's number and status, in queue order.
pub(super) fn statuses(rt: &Runtime<State>) -> Vec<(u32, Status)> {
    q(rt)
        .entries
        .iter()
        .map(|e| (e.number, e.status()))
        .collect()
}

/// The reasons' texts on pull request `n`.
pub(super) fn reasons(rt: &Runtime<State>, n: u32) -> Vec<String> {
    let entry = q(rt).entry(n).unwrap();
    let outcome = entry.decision.shared.as_ref().expect("a verdict");
    outcome
        .verdict
        .reasons()
        .iter()
        .map(|r| r.text.clone())
        .collect()
}

pub(super) fn requests() -> String {
    fs::read_to_string("requests").unwrap_or_default()
}

/// Clicks Merge on `n` (the call the button makes) and waits for it to finish.
fn merge(rt: &mut Runtime<State>, n: u32) -> MergeState {
    rt.update(|s, _| merge_queue::merge(s, n));
    let merging = q(rt).merging.clone().unwrap();
    assert_eq!((merging.number, merging.state), (n, MergeState::Checking));
    wait(rt);
    q(rt).merging.clone().unwrap().state
}

one!(
    the_queue_judges_every_open_pull_request,
    judges_every_open_pull_request
);

fn judges_every_open_pull_request(opened: Opened) {
    fixture(Some(RULES));
    let rt = open(opened);
    let queue = q(&rt);
    assert_eq!(queue.error, None);
    assert!(!queue.loading);
    assert!(matches!(queue.file, Some(RulesFile::Rules(_))));
    let read = queue.read.as_ref().unwrap();
    assert_eq!(
        (
            read.branch.as_str(),
            read.yaml.as_deref(),
            read.blob.as_deref()
        ),
        ("main", Some(RULES), Some("b10b"))
    );
    assert_eq!(
        statuses(&rt),
        [
            (42, Status::Ready),
            (43, Status::Waiting),
            (44, Status::Blocked),
            (45, Status::NoRule)
        ],
        "inbox order, drafts included"
    );
    let counts = queue.counts();
    assert_eq!(
        (counts.ready, counts.waiting, counts.blocked, counts.no_rule),
        (1, 1, 1, 1)
    );
    assert!(
        reasons(&rt, 43).iter().any(|r| r.contains("ci / test")),
        "{:?}",
        reasons(&rt, 43)
    );
    assert_eq!(reasons(&rt, 44)[0], "Draft");
    let none = queue.entry(45).unwrap();
    assert_eq!(none.decision.skipped.len(), 1);
    assert_eq!(none.decision.skipped[0].rule, "Backend");
    // The buttons: Ask me and Ready merges; Waiting says why; no rule, no button.
    assert_eq!(queue.entry(42).unwrap().button(), MergeButton::Ready);
    assert_eq!(
        queue.entry(43).unwrap().button(),
        MergeButton::Disabled(reasons(&rt, 43)[0].clone())
    );
    assert_eq!(
        queue.entry(44).unwrap().button(),
        MergeButton::Disabled("Draft".into())
    );
    assert_eq!(none.button(), MergeButton::Hidden);
    // The facts filled beside GitHub's: files at the head, and the viewer's own progress.
    let snap = &queue.entry(42).unwrap().snap;
    assert_eq!(snap.head, "abc1234");
    assert_eq!(snap.files.as_ref().unwrap()[0].path, "test.rs");
    let viewer = snap.viewer.as_ref().unwrap();
    assert_eq!(
        (
            viewer.login.as_str(),
            viewer.unread_files,
            viewer.unpublished_comments
        ),
        ("tester", Some(1), Some(0))
    );
    assert_eq!(requests(), "", "reading the queue writes nothing");
}

one!(
    editing_the_rules_file_changes_verdicts_within_one_refresh,
    edited_rules
);

/// AM-14: the file is read again on each refresh.
fn edited_rules(opened: Opened) {
    fixture(Some(RULES));
    let mut rt = open(opened);
    assert_eq!(q(&rt).entry(43).unwrap().status(), Status::Waiting);
    rules_file(Some(
        &RULES.replace("      checks_passed: [\"ci / test\"]\n", ""),
    ));
    tick(&mut rt);
    assert_eq!(q(&rt).entry(43).unwrap().status(), Status::Ready);
    assert_eq!(q(&rt).entry(42).unwrap().status(), Status::Ready);
}

one!(
    a_rules_file_only_on_a_branch_has_no_effect,
    branch_only_rules
);

/// AM-14: only `?ref=main` is read. Without a file on main the queue lists every open pull request GitHub lists, with
/// no verdict but with the facts read, so the editor's preview of a first rule judges them.
fn branch_only_rules(opened: Opened) {
    fixture(None);
    fs::write(
        "rest/repos_test_project_contents_.github_slice-merge.yml_ref_topic-43.json",
        "{}",
    )
    .unwrap();
    let rt = open(opened);
    let queue = q(&rt);
    assert_eq!(queue.error, None);
    assert_eq!(queue.file, Some(RulesFile::Missing));
    assert_eq!(queue.read.as_ref().unwrap().yaml, None);
    assert_eq!(
        statuses(&rt),
        [
            (42, Status::NoRule),
            (43, Status::NoRule),
            (44, Status::NoRule),
            (45, Status::NoRule)
        ]
    );
    assert!(
        queue
            .entries
            .iter()
            .all(|e| e.button() == MergeButton::Hidden)
    );
    assert_eq!(queue.entry(44).unwrap().snap.state, rules::PrState::Draft);
    let snap = &queue.entry(42).unwrap().snap;
    assert_eq!(snap.mergeable, rules::Mergeable::Clean, "GitHub's facts");
    assert_eq!(snap.checks[0].name, "ci / test");
    assert_eq!(snap.files.as_ref().unwrap()[0].path, "test.rs");
}

one!(
    without_a_rules_file_the_queue_lists_pull_requests_the_inbox_does_not,
    missing_file_lists_github
);

/// The open numbers come from GitHub, not from the inbox's list.
fn missing_file_lists_github(opened: Opened) {
    fixture(None);
    let mut rt = open(opened);
    let one = pr(42, "@SHA@", "OPEN", &["backend"], "SUCCESS");
    // The inbox lists #42 only; GitHub's open numbers also have #46.
    prs(&[(42, one.clone())]);
    let inbox = fs::read_to_string("gql/PullRequests.json").unwrap();
    prs(&[(46, pr(46, "4646464", "OPEN", &[], "SUCCESS")), (42, one)]);
    fs::write("gql/PullRequests.json", inbox).unwrap();
    tick(&mut rt);
    assert_eq!(q(&rt).error, None);
    assert_eq!(
        statuses(&rt),
        [(42, Status::NoRule), (46, Status::NoRule)],
        "inbox order, then the ones the inbox doesn't list"
    );
}

one!(
    a_broken_rules_file_blocks_every_pull_request_with_its_line,
    broken_rules
);

fn broken_rules(opened: Opened) {
    fixture(Some(
        "version: 1\nrules:\n  - name: Backend\n    mode: sometimes\n",
    ));
    let mut rt = open(opened);
    let queue = q(&rt);
    assert!(matches!(queue.file, Some(RulesFile::Broken(_))));
    assert_eq!(queue.counts().blocked, 4);
    for entry in &queue.entries {
        let reason = &entry.decision.shared.as_ref().unwrap().verdict.reasons()[0];
        assert_eq!(reason.evidence, "4", "the line");
        assert!(
            reason.text.starts_with("The rules file can't be read"),
            "{}",
            reason.text
        );
        assert!(matches!(entry.button(), MergeButton::Hidden));
    }
    // A failed read keeps the last verdicts and says why.
    fs::write(format!("{RULES_FILE}.err"), "gh: Server Error (HTTP 500)").unwrap();
    tick(&mut rt);
    assert_eq!(q(&rt).error.as_deref(), Some("gh: Server Error (HTTP 500)"));
    assert_eq!(q(&rt).counts().blocked, 4);
    // A good read clears it.
    rules_file(Some(RULES));
    tick(&mut rt);
    assert_eq!(q(&rt).error, None);
    assert_eq!(q(&rt).counts().ready, 1);
}

one!(
    merge_judges_the_new_head_again_and_does_not_merge_it_unready,
    pushed_before_merge
);

/// AM-20: a push between the verdict and the click. The re-read sees the new head with `ci / test` running again.
fn pushed_before_merge(opened: Opened) {
    fixture(Some(RULES));
    let mut rt = open(opened);
    assert_eq!(q(&rt).entry(42).unwrap().button(), MergeButton::Ready);
    fs::write("changed", "").unwrap();
    prs(&[(42, pr(42, "@SHA@", "OPEN", &["backend"], "PENDING"))]);
    let state = merge(&mut rt, 42);
    let MergeState::Failed(why) = state else {
        panic!("merged: {state:?}")
    };
    assert!(why.contains("ci / test"), "{why}");
    assert_eq!(requests(), "", "nothing sent to GitHub");
    let entry = q(&rt).entry(42).unwrap();
    assert_eq!(
        (entry.snap.head.as_str(), entry.status()),
        ("def5678", Status::Waiting),
        "the row shows the new head"
    );
}

one!(github_refusing_the_merge_shows_its_reason, refused);

/// AM-20: a push after the re-read: GitHub refuses the pinned head and Merging ends Failed with GitHub's words.
fn refused(opened: Opened) {
    fixture(Some(RULES));
    let mut rt = open(opened);
    fs::create_dir_all("reply").unwrap();
    let refusal = "gh: Head branch was modified. Review and try the merge again. (HTTP 409)";
    fs::write("reply/PUT_repos_test_project_pulls_42_merge.err", refusal).unwrap();
    assert_eq!(merge(&mut rt, 42), MergeState::Failed(refusal.into()));
    assert_eq!(requests(), "PUT repos/test/project/pulls/42/merge\n");
}

one!(merge_pins_the_head_it_judged, merged);

/// AM-20: the merge names the re-read head, not the one the queue showed, with the rule's method; then the queue reads
/// again.
fn merged(opened: Opened) {
    fixture(Some(RULES));
    let mut rt = open(opened);
    assert_eq!(q(&rt).entry(42).unwrap().snap.head, "abc1234");
    fs::write("changed", "").unwrap();
    // Merged: GitHub lists it no more.
    gql(
        "MergeQueueNumbers",
        json!({"data": {"repository": {"pullRequests": {"nodes": [{"number": 43}]}}}}),
    );
    assert_eq!(merge(&mut rt, 42), MergeState::Merged);
    assert_eq!(requests(), "PUT repos/test/project/pulls/42/merge\n");
    let body: Value =
        serde_json::from_str(fs::read_to_string("last-body").unwrap().trim()).unwrap();
    assert_eq!(body, json!({"sha": "def5678", "merge_method": "squash"}));
    assert_eq!(
        statuses(&rt),
        [(43, Status::Waiting)],
        "read again after merging"
    );
    // One merge at a time: a second click while one runs is ignored.
    rt.update(|s, _| {
        merge_queue::merge(s, 43);
        merge_queue::merge(s, 42);
    });
    assert_eq!(q(&rt).merging.as_ref().unwrap().number, 43);
    wait(&mut rt);
}

one!(
    merge_refuses_a_method_the_repository_does_not_allow,
    method_not_allowed
);

/// The fixture repository turns off merge commits.
fn method_not_allowed(opened: Opened) {
    fixture(Some(
        &RULES.replace("merge_method: squash", "merge_method: merge"),
    ));
    let mut rt = open(opened);
    let MergeState::Failed(why) = merge(&mut rt, 42) else {
        panic!("merged")
    };
    assert!(why.contains("doesn't allow"), "{why}");
    assert_eq!(requests(), "");
}

one!(
    the_disabled_button_names_an_unfinished_personal_step,
    personal_step
);

/// A personal rule adds the viewer's own step to the button, labelled as theirs, without changing the shared verdict.
fn personal_step(opened: Opened) {
    fixture(Some(RULES));
    let mut rt = open(opened);
    rt.update(|s, _| {
        let mut saved = crate::automations::engine::rules(s).clone();
        saved.merge = vec![MergeRule {
            name: "Read it myself".into(),
            mode: Mode::Ask,
            merge_method: rules::Method::Squash,
            approvals: 0,
            conditions: vec![rules::Condition::AllFilesReviewed],
        }];
        crate::automations::engine::save_rules(s, saved).unwrap();
        merge_queue::recompute(s);
    });
    let entry = q(&rt).entry(42).unwrap();
    assert_eq!(
        entry.status(),
        Status::Ready,
        "personal rules never change the shared verdict"
    );
    assert_eq!(
        entry.button(),
        MergeButton::Disabled("Your rule Read it myself: 1 file unread".into())
    );
    assert_eq!(
        merge(&mut rt, 42),
        MergeState::Failed("Your rule Read it myself: 1 file unread".into())
    );
    assert_eq!(requests(), "");
}

one!(
    a_bot_score_counts_comments_after_the_head_appeared,
    bot_score_since
);

/// `head_since` is the later of the head's first check suite and the newest force push onto it; with neither the
/// score waits. #42 has neither, #43 a suite before the bot's comment, #44 a force push after it.
fn bot_score_since(opened: Opened) {
    let yaml = "version: 1
rules:
  - name: Scored
    mode: ask
    approvals: 0
    when:
      bot_score: { from: \"greptile-apps[bot]\", at_least: 4 }
";
    fixture(Some(yaml));
    // The template is the review settings file's, read by the queue itself.
    settings_file(Some(
        "bots:\n  \"greptile-apps[bot]\": { find: \"Confidence score: {n}/5\" }\n",
    ));
    let scored = |n: u32, head: &str| {
        let mut p = pr(n, head, "OPEN", &[], "SUCCESS");
        // GitHub names a bot without `[bot]`; the rule spells it with.
        p["comments"] = json!({"nodes": [{"author": {"__typename": "Bot", "login": "greptile-apps"}, "body": "**Confidence score: 5/5**",
            "createdAt": "2026-12-01T10:00:00Z", "lastEditedAt": null}]});
        (n, p)
    };
    prs(&[
        scored(42, "@SHA@"),
        scored(43, "4343434"),
        scored(44, "4444444"),
    ]);
    let suites = |sha: &str, at: Option<&str>| {
        let list: Vec<Value> = at.into_iter().map(|at| json!({"created_at": at})).collect();
        let reply = json!({"total_count": list.len(), "check_suites": list});
        fs::write(
            format!("rest/repos_test_project_commits_{sha}_check-suites_per_page_100.json"),
            reply.to_string(),
        )
        .unwrap();
    };
    suites("abc1234", None);
    suites("4343434", Some("2026-12-01T09:00:00Z"));
    suites("4444444", Some("2026-12-01T09:00:00Z"));
    // The fixture answers one force-push list for every pull request; only pushes onto each one's own head count.
    gql(
        "ForcePushes",
        json!({"data": {"repository": {"pullRequest": {"timelineItems": {"nodes": [
            {"createdAt": "2026-12-01T11:00:00Z", "afterCommit": {"oid": "4444444"}},
            {"createdAt": "2026-12-01T12:00:00Z", "afterCommit": {"oid": "9999999"}},
        ]}}}}}),
    );
    let mut rt = open(opened);
    assert_eq!(q(&rt).error, None);
    assert_eq!(q(&rt).entry(42).unwrap().snap.head_since, None);
    let waits = Verdict::Waiting(vec![rules::Reason::waiting(
        rules::Id::BotScore,
        "greptile-apps[bot]",
        "greptile-apps[bot] hasn't scored the latest push yet",
    )]);
    let verdict = |rt: &Runtime<State>, n: u32| {
        q(rt)
            .entry(n)
            .unwrap()
            .decision
            .shared
            .clone()
            .unwrap()
            .verdict
    };
    assert_eq!(
        verdict(&rt, 42),
        waits,
        "neither: the comment can't be placed"
    );
    assert_eq!(
        verdict(&rt, 43),
        Verdict::Ready,
        "a suite before the comment"
    );
    assert_eq!(verdict(&rt, 44), waits, "a force push after the comment");
    assert_eq!(
        q(&rt).entry(44).unwrap().snap.head_since,
        Some(1_796_122_800)
    );
    // GitHub makes the suite later: an unknown time isn't asked again on every refresh, only every five minutes.
    suites("abc1234", Some("2026-12-01T09:30:00Z"));
    tick(&mut rt);
    assert_eq!(q(&rt).entry(42).unwrap().snap.head_since, None);
    assert_eq!(verdict(&rt, 42), waits);
}

one!(
    a_jev_condition_waits_on_the_merge_app,
    jev_waits
);

/// Jev runs in the merge App, not in Slice: the queue shows the condition waiting and says who checks it.
fn jev_waits(opened: Opened) {
    fixture(Some(
        "version: 1
rules:
  - name: Careful
    mode: ask
    approvals: 0
    when:
      label: [backend]
      jev:
        - { statement: \"makes no network calls\", at_least: 0.9 }
",
    ));
    let rt = open(opened);
    assert_eq!(q(&rt).error, None);
    assert_eq!(q(&rt).entry(42).unwrap().status(), Status::Waiting);
    let entry = q(&rt).entry(42).unwrap();
    let reason = &entry.decision.shared.as_ref().unwrap().verdict.reasons()[0];
    assert_eq!(
        (reason.evidence.as_str(), reason.text.as_str()),
        ("makes no network calls", "Checked by the merge App")
    );
    assert_eq!(
        entry.button(),
        MergeButton::Disabled("Checked by the merge App".into())
    );
}

one!(
    the_queue_reads_every_pull_request_whatever_the_inbox_filter_and_search,
    whatever_the_inbox_shows
);

/// The inbox's filter tab and search narrow its own list, never the queue.
fn whatever_the_inbox_shows(opened: Opened) {
    fixture(Some(RULES));
    let mut rt = opened.rt;
    connect(&mut rt);
    rt.update(|s, _| {
        s.github.live.as_mut().unwrap().filter = crate::state::PrFilter::Yours;
        s.github.search.replace_text("nothing matches this");
    });
    wait(&mut rt);
    tick(&mut rt);
    assert_eq!(q(&rt).error, None);
    assert_eq!(
        statuses(&rt),
        [
            (42, Status::Ready),
            (43, Status::Waiting),
            (44, Status::Blocked),
            (45, Status::NoRule)
        ]
    );
}
