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
        .replacen("sha=def;", "sha=def5678;", 1)
        // Where each pull request's diff starts, unless a test writes rest/<its compare endpoint>.json.
        .replacen(
            "  user) echo",
            "  */compare/*) echo '{\"merge_base_commit\":{\"sha\":\"ba5e000\"}}' ;;\n  user) echo",
            1,
        );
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
                json!({"number": n, "head": {"sha": p["headRefOid"]}, "base": {"ref": p["baseRefName"]}})
                    .to_string(),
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
    let until = Instant::now() + Duration::from_secs(60);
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
    let until = Instant::now() + Duration::from_secs(60);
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

/// Jev runs in the merge App, not in Slice: until the App reports on the head, the queue shows the condition waiting
/// and says who checks it.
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

// ---------------------------------------------------------------------------
// The merge App's report on the head (Jev results and when it first saw the head).

/// One Ask me rule with a Jev statement.
const JEV_RULES: &str = "version: 1
rules:
  - name: Careful
    mode: ask
    approvals: 0
    when:
      label: [backend]
      jev:
        - { statement: \"makes no network calls\", at_least: 0.9 }
";

/// The merge App's report on `head`, Jev scoring `score` for the rule's statement.
fn report(head: &str, score: f64, head_seen: Option<i64>) -> rules::app_report::AppReport {
    rules::app_report::AppReport {
        head: head.into(),
        head_seen,
        jev: vec![rules::JevResult {
            statement: "makes no network calls".into(),
            state: rules::JevState::Scored(vec![rules::ChunkScore {
                chunk: "test.rs:1-1".into(),
                score,
            }]),
        }],
    }
}

/// `p` with a `Slice merge` check run on its head posted by App `slug`, whose text holds `report` after a summary.
/// The App rewrites its run when what it reports changes, so the summary changes with `report` too.
fn with_app_run(mut p: Value, slug: &str, report: &rules::app_report::AppReport) -> Value {
    let summary = format!("Ready: merge it in Slice ({})", blake3::hash(rules::app_report::write(report).as_bytes()));
    let run = json!({"__typename": "CheckRun", "databaseId": 777, "name": "Slice merge", "status": "COMPLETED",
        "conclusion": "NEUTRAL", "title": "Ready", "summary": summary, "isRequired": false,
        "completedAt": "2026-12-01T10:00:00Z",
        "checkSuite": {"databaseId": 9, "app": {"databaseId": 15368, "slug": slug}}});
    p["commits"]["nodes"][0]["commit"]["statusCheckRollup"]["contexts"]["nodes"]
        .as_array_mut()
        .unwrap()
        .push(run);
    let text = format!(
        "Jev scored every statement.\n\n{}",
        rules::app_report::write(report)
    );
    fs::write(
        "rest/repos_test_project_check-runs_777.json",
        json!({"id": 777, "output": {"title": "Ready", "summary": "Ready", "text": text}})
            .to_string(),
    )
    .unwrap();
    p
}

/// Remembers merge App `app` for the fixture repository's owner, as Set up merge App does.
fn remember(rt: &mut Runtime<State>, app: &str) {
    let set_up = crate::merge_app::SetUp {
        owner: "test".into(),
        app: slice_core::merge_app::AppName::parse(app).unwrap(),
        app_id: 15368,
        host: crate::remote::Host::parse("merge.example.com").unwrap(),
        replaced_by: None,
    };
    rt.update(move |s, _| s.merge_apps.list = vec![set_up.clone()]);
}

one!(
    a_trusted_report_with_passing_scores_makes_an_ask_me_jev_rule_ready,
    trusted_report
);

/// The App scored the statement on the head: the queue takes its result, so the rule can be merged in Slice.
fn trusted_report(opened: Opened) {
    fixture(Some(JEV_RULES));
    let p = pr(42, "@SHA@", "OPEN", &["backend"], "SUCCESS");
    prs(&[(
        42,
        with_app_run(p, "slice-merge-kk", &report("abc1234", 0.95, None)),
    )]);
    let mut rt = opened.rt;
    remember(&mut rt, "slice-merge-kk");
    connect(&mut rt);
    wait(&mut rt);
    assert_eq!(q(&rt).error, None);
    let entry = q(&rt).entry(42).unwrap();
    assert_eq!(entry.status(), Status::Ready, "{:?}", entry.decision.shared);
    assert_eq!(entry.button(), MergeButton::Ready);
    // A low score holds it back like any unmet condition.
    let p = pr(42, "@SHA@", "OPEN", &["backend"], "SUCCESS");
    prs(&[(
        42,
        with_app_run(p, "slice-merge-kk", &report("abc1234", 0.2, None)),
    )]);
    tick(&mut rt);
    assert_ne!(q(&rt).entry(42).unwrap().status(), Status::Ready);
}

one!(
    a_fork_the_app_doesnt_score_is_blocked_and_says_so,
    fork_unscored
);

/// The App doesn't score a pull request from a fork: the queue shows its words, and the fork stays Blocked.
fn fork_unscored(opened: Opened) {
    fixture(Some(JEV_RULES));
    let why = "Jev doesn't score pull requests from forks";
    let mut p = pr(42, "@SHA@", "OPEN", &["backend"], "SUCCESS");
    p["isCrossRepository"] = json!(true);
    let mut unscored = report("abc1234", 0.95, None);
    unscored.jev[0].state = rules::JevState::Unavailable(why.into());
    prs(&[(42, with_app_run(p, "slice-merge-kk", &unscored))]);
    let mut rt = open(opened);
    assert_eq!(q(&rt).entry(42).unwrap().status(), Status::Blocked);
    assert_eq!(reasons(&rt, 42), ["Opened from a fork", why]);
    expand_42(&mut rt);
    let shown = texts(&rt);
    assert!(shown.iter().any(|t| t.contains(why)), "{shown:?}");
}

one!(a_report_for_another_head_waits, report_for_another_head);

/// The App's report is about the previous head: the condition waits on the App again.
fn report_for_another_head(opened: Opened) {
    fixture(Some(JEV_RULES));
    let p = pr(42, "@SHA@", "OPEN", &["backend"], "SUCCESS");
    prs(&[(
        42,
        with_app_run(p, "slice-merge-kk", &report("0123abc", 0.95, None)),
    )]);
    let rt = open(opened);
    assert_eq!(q(&rt).entry(42).unwrap().status(), Status::Waiting);
    assert_eq!(reasons(&rt, 42), ["Checked by the merge App"]);
}

one!(an_untrusted_posters_report_is_ignored, untrusted_report);

/// A report counts only from the merge App Slice set up for the owner; with none set up, from any App but GitHub
/// Actions, whose runs a pull request's own workflow can post.
fn untrusted_report(opened: Opened) {
    fixture(Some(JEV_RULES));
    let passing = report("abc1234", 0.95, None);
    let p = pr(42, "@SHA@", "OPEN", &["backend"], "SUCCESS");
    prs(&[(42, with_app_run(p, "github-actions", &passing))]);
    let mut rt = open(opened);
    assert_eq!(
        reasons(&rt, 42),
        ["Checked by the merge App"],
        "GitHub Actions"
    );
    // Another App than the one remembered for the owner.
    let p = pr(42, "@SHA@", "OPEN", &["backend"], "SUCCESS");
    prs(&[(42, with_app_run(p, "someone-elses-app", &passing))]);
    remember(&mut rt, "slice-merge-kk");
    tick(&mut rt);
    assert_eq!(
        reasons(&rt, 42),
        ["Checked by the merge App"],
        "not the owner's App"
    );
    // The remembered App, named in another case, is believed.
    let p = pr(42, "@SHA@", "OPEN", &["backend"], "SUCCESS");
    prs(&[(42, with_app_run(p, "slice-merge-kk", &passing))]);
    remember(&mut rt, "slice-merge-kk");
    tick(&mut rt);
    assert_eq!(q(&rt).entry(42).unwrap().status(), Status::Ready);
}

one!(
    the_apps_first_sight_of_the_head_hides_older_bot_scores,
    head_seen
);

/// A fast-forward keeps the head's older check suite time; the App's report says when the head reached the pull
/// request, and a bot's score from before then doesn't count.
fn head_seen(opened: Opened) {
    let yaml = "version: 1
rules:
  - name: Scored
    mode: ask
    approvals: 0
    when:
      bot_score: { from: \"greptile-apps[bot]\", at_least: 4 }
";
    fixture(Some(yaml));
    settings_file(Some(
        "bots:\n  \"greptile-apps[bot]\": { find: \"Confidence score: {n}/5\" }\n",
    ));
    let scored = |seen: Option<i64>| {
        let mut p = pr(42, "@SHA@", "OPEN", &[], "SUCCESS");
        p["comments"] = json!({"nodes": [{"author": {"__typename": "Bot", "login": "greptile-apps"},
            "body": "Confidence score: 5/5", "createdAt": "2026-12-01T10:00:00Z", "lastEditedAt": null}]});
        // The App's report has no Jev results here: the rule has no Jev condition.
        let mut r = report("abc1234", 1.0, seen);
        r.jev.clear();
        with_app_run(p, "slice-merge-kk", &r)
    };
    prs(&[(42, scored(None))]);
    fs::write(
        "rest/repos_test_project_commits_abc1234_check-suites_per_page_100.json",
        json!({"total_count": 1, "check_suites": [{"created_at": "2026-12-01T09:00:00Z"}]})
            .to_string(),
    )
    .unwrap();
    gql(
        "ForcePushes",
        json!({"data": {"repository": {"pullRequest": {"timelineItems": {"nodes": []}}}}}),
    );
    let mut rt = open(opened);
    assert_eq!(
        q(&rt).entry(42).unwrap().status(),
        Status::Ready,
        "GitHub's time alone"
    );
    // The App saw the head arrive at 11:00, after the score.
    prs(&[(42, scored(Some(1_796_122_800)))]);
    tick(&mut rt);
    let entry = q(&rt).entry(42).unwrap();
    assert_eq!(entry.snap.head_since, Some(1_796_122_800));
    assert_eq!(entry.status(), Status::Waiting);
    // An earlier App time never moves GitHub's back.
    prs(&[(42, scored(Some(1_796_110_000)))]);
    tick(&mut rt);
    assert_eq!(
        q(&rt).entry(42).unwrap().snap.head_since,
        Some(1_796_115_600)
    );
    assert_eq!(q(&rt).entry(42).unwrap().status(), Status::Ready);
}

// ---------------------------------------------------------------------------
// Reading every list a verdict depends on.

one!(
    a_change_request_older_than_the_newest_hundred_reviews_still_counts,
    busy_reviews
);

/// GitHub's query holds the newest 100 reviews and says there are more: the queue reads them all over REST, with each
/// reviewer's push access, and bob's old change request still blocks.
fn busy_reviews(opened: Opened) {
    fixture(Some(RULES));
    let mut p = pr(42, "@SHA@", "OPEN", &["backend"], "SUCCESS");
    let commented: Vec<Value> = (0..100)
        .map(|i| {
            json!({"author": {"__typename": "Bot", "login": "coderabbitai"}, "state": "COMMENTED",
            "body": "", "submittedAt": format!("2026-12-01T10:{:02}:00Z", i % 60),
            "authorCanPushToRepository": false, "commit": {"oid": "abc1234"}})
        })
        .collect();
    p["reviews"] = json!({"pageInfo": {"hasPreviousPage": true}, "nodes": commented});
    prs(&[(42, p)]);
    let all: Vec<Value> = std::iter::once(json!({"id": 1, "user": {"login": "bob", "type": "User"},
        "state": "CHANGES_REQUESTED", "body": "No", "commit_id": "abc1234", "submitted_at": "2026-12-01T09:00:00Z"}))
        .chain((0..100).map(|i| json!({"id": 2 + i, "user": {"login": "coderabbitai[bot]", "type": "Bot"},
            "state": "COMMENTED", "body": "", "commit_id": "abc1234", "submitted_at": "2026-12-01T10:00:00Z"})))
        .collect();
    let reviews = "rest/repos_test_project_pulls_42_reviews_per_page_100";
    fs::write(format!("{reviews}.json"), json!([all]).to_string()).unwrap();
    fs::write(
        "rest/repos_test_project_collaborators_bob_permission.json",
        json!({"permission": "write", "role_name": "write"}).to_string(),
    )
    .unwrap();
    let mut rt = open(opened);
    assert_eq!(q(&rt).error, None);
    let entry = q(&rt).entry(42).unwrap();
    assert_eq!(entry.snap.reviews.len(), 101);
    assert!(entry.snap.reviews[0].can_write, "bob can push");
    assert_eq!(entry.status(), Status::Blocked, "{:?}", reasons(&rt, 42));
    // When the rest can't be read, the queue doesn't judge on part of them: it waits and says why, and Merge stays
    // off.
    fs::remove_file(format!("{reviews}.json")).unwrap();
    fs::write(format!("{reviews}.err"), "gh: Server Error (HTTP 502)").unwrap();
    // The inbox's own detail of #42 reads the reviews too: read only the queue again.
    let again = |rt: &mut Runtime<State>| {
        rt.update(|s, _| merge_queue::refreshed(s));
        wait(rt);
    };
    again(&mut rt);
    assert_eq!(
        q(&rt).error,
        None,
        "the other pull requests are still judged"
    );
    assert_eq!(q(&rt).entry(42).unwrap().status(), Status::Waiting);
    let why = "Slice couldn't read every review: gh: Server Error (HTTP 502)";
    assert_eq!(reasons(&rt, 42), [why]);
    assert_eq!(
        q(&rt).entry(42).unwrap().button(),
        MergeButton::Disabled(why.into())
    );
    assert_eq!(merge(&mut rt, 42), MergeState::Failed(why.into()));
    assert_eq!(requests(), "");
    // More than 3,000 is more than either side reads.
    fs::remove_file(format!("{reviews}.err")).unwrap();
    let many: Vec<Value> = (0..3001)
        .map(|i| {
            json!({"id": i, "user": {"login": "carl", "type": "User"}, "state": "COMMENTED",
            "commit_id": "abc1234", "submitted_at": "2026-12-01T10:00:00Z"})
        })
        .collect();
    fs::write(format!("{reviews}.json"), json!([many]).to_string()).unwrap();
    again(&mut rt);
    assert_eq!(
        reasons(&rt, 42),
        ["Slice couldn't read every review: there are more than 3,000 of them"]
    );
}

one!(
    comments_and_labels_past_the_first_hundred_are_read,
    busy_comments_and_labels
);

/// A bot's score edited in place on an old comment, and a `do-not-merge` label past the 100th, still count.
fn busy_comments_and_labels(opened: Opened) {
    fixture(Some(RULES));
    let mut p = pr(42, "@SHA@", "OPEN", &["backend"], "SUCCESS");
    p["labels"]["pageInfo"] = json!({"hasNextPage": true});
    p["comments"] = json!({"pageInfo": {"hasPreviousPage": true}, "nodes": []});
    prs(&[(42, p)]);
    fs::write(
        "rest/repos_test_project_issues_42_labels_per_page_100.json",
        json!([[{"name": "backend"}, {"name": ""}, {"name": "do-not-merge"}]]).to_string(),
    )
    .unwrap();
    fs::write(
        "rest/repos_test_project_issues_42_comments_per_page_100.json",
        json!([[{"user": {"login": "greptile-apps[bot]", "type": "Bot"}, "body": "Confidence score: 2/5",
            "created_at": "2026-12-01T10:00:00Z", "updated_at": "2026-12-01T11:00:00Z"}]])
        .to_string(),
    )
    .unwrap();
    let rt = open(opened);
    let entry = q(&rt).entry(42).unwrap();
    assert_eq!(entry.snap.labels, ["backend", "do-not-merge"]);
    assert_eq!(
        (
            entry.snap.comments[0].author.as_str(),
            entry.snap.comments[0].updated_at
        ),
        ("greptile-apps[bot]", 1_796_122_800)
    );
    assert_eq!(entry.status(), Status::Blocked, "{:?}", reasons(&rt, 42));
}

one!(
    checks_come_from_the_head_commit_oldest_first_with_their_suites,
    head_checks
);

/// GitHub's last commit isn't the head (or the head has more than 100 checks): the queue reads the head's check runs
/// and statuses over REST, newest status per context, oldest first, each run with its App and check suite.
fn head_checks(opened: Opened) {
    fixture(Some(RULES));
    let mut p = pr(42, "@SHA@", "OPEN", &["backend"], "SUCCESS");
    p["commits"]["nodes"][0]["commit"]["oid"] = json!("0123abc");
    prs(&[(42, p)]);
    gql(
        "MergeRequiredChecks",
        json!({"data": {"repository": {"object": {"statusCheckRollup": {"contexts": {
            "pageInfo": {"hasNextPage": false, "endCursor": null},
            "nodes": [{"__typename": "StatusContext", "context": "deploy", "isRequired": true}],
        }}}}}}),
    );
    fs::write(
        "rest/repos_test_project_commits_abc1234_check-runs_per_page_100.json",
        json!([{"total_count": 2, "check_runs": [
            {"id": 5, "name": "ci / test", "status": "completed", "conclusion": "success",
             "completed_at": "2026-12-01T10:05:00Z", "app": {"id": 15368, "slug": "github-actions"},
             "check_suite": {"id": 222}, "output": {"title": "ok", "summary": "", "text": null}},
            {"id": 4, "name": "ci / test", "status": "completed", "conclusion": "failure",
             "completed_at": "2026-12-01T10:01:00Z", "app": {"id": 99, "slug": "other-ci"},
             "check_suite": {"id": 111}, "output": {"title": "broken"}},
        ]}])
        .to_string(),
    )
    .unwrap();
    fs::write(
        "rest/repos_test_project_commits_abc1234_statuses_per_page_100.json",
        json!([[
            {"context": "deploy", "state": "success", "updated_at": "2026-12-01T10:09:00Z", "creator": {"login": "vercel[bot]", "type": "Bot"}},
            {"context": "deploy", "state": "failure", "updated_at": "2026-12-01T10:00:00Z", "creator": {"login": "vercel[bot]", "type": "Bot"}},
        ]])
        .to_string(),
    )
    .unwrap();
    let mut rt = open(opened);
    let snap = &q(&rt).entry(42).unwrap().snap;
    let required: Vec<&str> = (snap.checks.iter().filter(|c| c.required))
        .map(|c| c.name.as_str())
        .collect();
    assert_eq!(required, ["deploy"]);
    let checks: Vec<(&str, &str, rules::CheckState, &str)> = snap
        .checks
        .iter()
        .map(|c| {
            (
                c.name.as_str(),
                c.suite.as_str(),
                c.state,
                c.commit.as_str(),
            )
        })
        .collect();
    assert_eq!(
        checks,
        [
            ("ci / test", "99/111", rules::CheckState::Failed, "abc1234"),
            (
                "ci / test",
                "15368/222",
                rules::CheckState::Passed,
                "abc1234"
            ),
            ("deploy", "", rules::CheckState::Passed, "abc1234"),
        ]
    );
    let again = |rt: &mut Runtime<State>| {
        rt.update(|s, _| merge_queue::refreshed(s));
        wait(rt);
    };
    // GitHub not knowing the head isn't the same as the head requiring nothing.
    gql("MergeRequiredChecks", json!({"data": {"repository": {"object": null}}}));
    again(&mut rt);
    let why = reasons(&rt, 42);
    assert!(why.iter().any(|r| r.contains("left out a page")), "{why:?}");
    // A head without any check has none to require.
    gql(
        "MergeRequiredChecks",
        json!({"data": {"repository": {"object": {"statusCheckRollup": null}}}}),
    );
    again(&mut rt);
    let why = reasons(&rt, 42);
    assert!(!why.iter().any(|r| r.contains("left out a page")), "{why:?}");
}

one!(
    review_threads_and_required_checks_past_the_first_hundred_are_paged,
    paged_threads_and_required_checks
);

/// Review threads and required checks past the first 100 are paged over GraphQL so unresolved threads and late
/// required checks still count in the queue.
fn paged_threads_and_required_checks(opened: Opened) {
    fixture(Some(
        "version: 1
rules:
  - name: Backend
    mode: ask
    approvals: 0
    when:
      label: [backend]
      no_unresolved_threads: true
",
    ));
    let mut p = pr(42, "@SHA@", "OPEN", &["backend"], "SUCCESS");
    p["reviewThreads"] = json!({
        "totalCount": 102,
        "pageInfo": {"hasNextPage": true, "endCursor": "t1"},
        "nodes": [{"isResolved": true}],
    });
    p["commits"]["nodes"][0]["commit"]["statusCheckRollup"]["contexts"]["pageInfo"] =
        json!({"hasNextPage": true, "endCursor": "c1"});
    prs(&[(42, p)]);
    gql(
        "MergeThreads",
        json!({"data": {"repository": {"pullRequest": {"reviewThreads": {
            "pageInfo": {"hasNextPage": false, "endCursor": null},
            "nodes": [{"isResolved": true}, {"isResolved": false}],
        }}}}}),
    );
    gql(
        "MergeRequiredChecks",
        json!({"data": {"repository": {"object": {"statusCheckRollup": {"contexts": {
            "pageInfo": {"hasNextPage": false, "endCursor": null},
            "nodes": [
                {"__typename": "CheckRun", "name": "ci / late", "isRequired": true},
            ],
        }}}}}}),
    );
    fs::write(
        "rest/repos_test_project_commits_abc1234_check-runs_per_page_100.json",
        json!([{"total_count": 2, "check_runs": [
            {"id": 1, "name": "ci / test", "status": "completed", "conclusion": "success",
             "completed_at": "2026-12-01T10:05:00Z", "app": {"id": 15368, "slug": "github-actions"},
             "check_suite": {"id": 222}, "output": {"title": "ok", "summary": "", "text": null}},
            {"id": 2, "name": "ci / late", "status": "completed", "conclusion": "failure",
             "completed_at": "2026-12-01T10:06:00Z", "app": {"id": 15368, "slug": "github-actions"},
             "check_suite": {"id": 222}, "output": {"title": "failed", "summary": "", "text": null}},
        ]}])
        .to_string(),
    )
    .unwrap();
    fs::write(
        "rest/repos_test_project_commits_abc1234_statuses_per_page_100.json",
        json!([[]]).to_string(),
    )
    .unwrap();
    let rt = open(opened);
    let entry = q(&rt).entry(42).unwrap();
    assert_eq!(entry.snap.unresolved_threads, Some(1));
    let late = entry
        .snap
        .checks
        .iter()
        .find(|c| c.name == "ci / late")
        .expect("late check read over REST");
    assert!(late.required, "required flag paged from GraphQL");
    assert_eq!(entry.status(), Status::Blocked);
    let why = reasons(&rt, 42);
    assert!(why.iter().any(|r| r.contains("ci / late")), "{why:?}");
    assert!(why.iter().any(|r| r.contains("unresolved")), "{why:?}");
}

// ---------------------------------------------------------------------------
// The base, the settings file and the failed merge note.

/// `pulls/42` as the fixture answers it, on base branch `base`; the inbox's own detail of #42 agrees.
fn detail_42(base: &str) -> Value {
    let mut detail: Value =
        serde_json::from_str(&fs::read_to_string("gql/PullRequest.json").unwrap()).unwrap();
    detail["data"]["repository"]["pullRequest"]["baseRefName"] = json!(base);
    gql("PullRequest", detail);
    json!({"number": 42, "user": {"login": "sam"}, "title": "Example", "state": "open",
        "requested_reviewers": [{"login": "tester"}], "head": {"ref": "feature", "sha": "@SHA@"},
        "base": {"ref": base}, "changed_files": 1})
}

one!(
    a_retargeted_pull_request_is_judged_and_merged_on_its_new_files,
    retargeted
);

/// #42's head stays the same while its base moves from release to main: GitHub's file list changes, and the queue and
/// the Merge button read it again.
fn retargeted(opened: Opened) {
    let docs_only = "version: 1
rules:
  - name: Docs
    mode: ask
    merge_method: squash
    approvals: 0
    when:
      only_touches: [\"docs/**\"]
";
    fixture(Some(docs_only));
    let files = "rest/repos_test_project_pulls_42_files_per_page_100.json";
    let detail = |base: &str| {
        fs::write(
            "rest/repos_test_project_pulls_42.json",
            detail_42(base).to_string(),
        )
        .unwrap();
    };
    fs::write(
        files,
        r#"[[{"filename":"docs/a.md","patch":"@@ -1 +1 @@\n-a\n+b"}]]"#,
    )
    .unwrap();
    let mut on_release = pr(42, "@SHA@", "OPEN", &["backend"], "SUCCESS");
    on_release["baseRefName"] = json!("release");
    on_release["baseRefOid"] = json!("7e1ea5e");
    prs(&[(42, on_release)]);
    detail("release");
    let mut rt = open(opened);
    assert_eq!(q(&rt).entry(42).unwrap().status(), Status::Ready);
    // Retargeted onto main: GitHub's file list for the same head now includes auth code.
    let mut on_main = pr(42, "@SHA@", "OPEN", &["backend"], "SUCCESS");
    on_main["baseRefOid"] = json!("3a14000");
    prs(&[(42, on_main)]);
    detail("main");
    fs::write(
        files,
        r#"[[{"filename":"docs/a.md","patch":"@@ -1 +1 @@\n-a\n+b"},{"filename":"src/auth/login.rs","patch":"@@ -1 +1 @@\n-a\n+b"}]]"#,
    )
    .unwrap();
    // The queue's own read (the inbox's detail of #42 would refuse two files where it counted one).
    rt.update(|s, _| merge_queue::refreshed(s));
    wait(&mut rt);
    let entry = q(&rt).entry(42).unwrap();
    let paths: Vec<&str> = entry
        .snap
        .files
        .iter()
        .flatten()
        .map(|c| c.path.as_str())
        .collect();
    assert_eq!(paths, ["docs/a.md", "src/auth/login.rs"]);
    assert_eq!(entry.status(), Status::NoRule);
    assert!(matches!(merge(&mut rt, 42), MergeState::Failed(_)));
    assert_eq!(requests(), "", "nothing merged");
}

one!(
    a_retarget_while_merge_checks_reads_the_files_again,
    retargeted_before_merge
);

/// The queue showed #42 Ready on release; it is retargeted before Merge is clicked. The Merge button's own re-read
/// sees the new base and reads the files again instead of reusing the old list.
fn retargeted_before_merge(opened: Opened) {
    let docs_only = "version: 1
rules:
  - name: Docs
    mode: ask
    merge_method: squash
    approvals: 0
    when:
      only_touches: [\"docs/**\"]
";
    fixture(Some(docs_only));
    let files = "rest/repos_test_project_pulls_42_files_per_page_100.json";
    fs::write(
        files,
        r#"[[{"filename":"docs/a.md","patch":"@@ -1 +1 @@\n-a\n+b"}]]"#,
    )
    .unwrap();
    let mut on_release = pr(42, "@SHA@", "OPEN", &["backend"], "SUCCESS");
    on_release["baseRefName"] = json!("release");
    prs(&[(42, on_release)]);
    fs::write(
        "rest/repos_test_project_pulls_42.json",
        detail_42("release").to_string(),
    )
    .unwrap();
    let mut rt = open(opened);
    assert_eq!(q(&rt).entry(42).unwrap().button(), MergeButton::Ready);
    prs(&[(42, pr(42, "@SHA@", "OPEN", &["backend"], "SUCCESS"))]);
    fs::write(
        "rest/repos_test_project_pulls_42.json",
        detail_42("main").to_string(),
    )
    .unwrap();
    fs::write(
        files,
        r#"[[{"filename":"src/auth/login.rs","patch":"@@ -1 +1 @@\n-a\n+b"}]]"#,
    )
    .unwrap();
    assert!(matches!(merge(&mut rt, 42), MergeState::Failed(_)));
    assert_eq!(requests(), "", "nothing merged");
}

one!(
    without_a_review_settings_file_shared_verdicts_use_the_built_in_settings,
    built_in_for_shared
);

/// As the merge App does: this device's sensitive paths don't change a shared verdict. They still judge personal
/// rules.
fn built_in_for_shared(opened: Opened) {
    fixture(Some(
        "version: 1
rules:
  - name: Careful
    mode: ask
    approvals: 0
    when:
      label: [backend]
      risk_tier: [full]
",
    ));
    let mut rt = open(opened);
    let device = |rt: &mut Runtime<State>, sensitive: &[&str]| {
        let sensitive: Vec<String> = sensitive.iter().map(|g| (*g).to_owned()).collect();
        rt.update(move |s, _| {
            let mut saved = crate::automations::engine::rules(s).clone();
            saved.sensitive = sensitive.clone();
            crate::automations::engine::save_rules(s, saved).unwrap();
            merge_queue::recompute(s);
        });
    };
    device(&mut rt, &["test.rs"]);
    assert_eq!(
        statuses(&rt)[0],
        (42, Status::NoRule),
        "test.rs isn't Full by the built-in list"
    );
    // A personal rule that applies to Full-risk changes and asks for every file read: a step only while the device
    // list makes test.rs sensitive.
    rules_file(Some(RULES));
    tick(&mut rt);
    rt.update(|s, _| {
        let mut saved = crate::automations::engine::rules(s).clone();
        saved.merge = vec![MergeRule {
            name: "Read risky ones".into(),
            mode: Mode::Ask,
            merge_method: rules::Method::Squash,
            approvals: 0,
            conditions: vec![
                rules::Condition::RiskTier(vec![rules::Tier::Full]),
                rules::Condition::AllFilesReviewed,
            ],
        }];
        crate::automations::engine::save_rules(s, saved).unwrap();
        merge_queue::recompute(s);
    });
    assert_eq!(
        q(&rt).entry(42).unwrap().button(),
        MergeButton::Disabled("Your rule Read risky ones: 1 file unread".into())
    );
    device(&mut rt, &[]);
    assert_eq!(q(&rt).entry(42).unwrap().button(), MergeButton::Ready);
}

one!(
    an_unreadable_review_settings_file_is_broken_and_the_queue_still_reads,
    unreadable_settings
);

/// Not UTF-8, a folder, a symlink, over 1 MiB: the file is broken, named, as the merge App reports it. Shared verdicts
/// are Blocked; the queue's read itself succeeds.
fn unreadable_settings(opened: Opened) {
    fixture(Some(RULES));
    let settings = "rest/repos_test_project_contents_.github_slice-review.yml_ref_main.json";
    let write = |reply: Value| fs::write(settings, reply.to_string()).unwrap();
    write(json!({"type": "file", "encoding": "base64", "sha": "5e77", "content": "//79"}));
    let mut rt = open(opened);
    let broken = |rt: &Runtime<State>, why: &str| {
        assert_eq!(q(rt).error, None);
        let Some(rules::SettingsFile::Broken(error)) = &q(rt).settings else {
            panic!("{:?}", q(rt).settings)
        };
        assert_eq!(error.message, why);
        assert_eq!(q(rt).counts().blocked, 4);
        assert_eq!(
            reasons(rt, 42),
            [format!(
                "The review settings file .github/slice-review.yml can't be read: line 1: {why}"
            )]
        );
    };
    broken(&rt, "The review settings file isn't UTF-8 text");
    write(json!([{"name": "a.yml", "type": "file"}]));
    tick(&mut rt);
    broken(&rt, "The review settings file is a folder, not a file");
    write(json!({"type": "symlink", "target": "x.yml", "sha": "5e77"}));
    tick(&mut rt);
    broken(&rt, "The review settings file isn't a plain file");
    write(json!({"type": "file", "encoding": "none", "content": "", "sha": "5e77"}));
    tick(&mut rt);
    broken(
        &rt,
        "GitHub didn't send the text of the review settings file; keep it under 1 MiB",
    );
}

one!(
    an_unreadable_rules_file_is_broken_and_the_queue_still_reads,
    unreadable_rules
);

fn unreadable_rules(opened: Opened) {
    fixture(None);
    fs::remove_file(format!("{RULES_FILE}.err")).unwrap();
    fs::write(
        "rest/repos_test_project_contents_.github_slice-merge.yml_ref_main.json",
        json!([{"name": "x", "type": "dir"}]).to_string(),
    )
    .unwrap();
    let rt = open(opened);
    assert_eq!(q(&rt).error, None);
    let Some(RulesFile::Broken(error)) = &q(&rt).file else {
        panic!("{:?}", q(&rt).file)
    };
    assert_eq!(error.message, "The rules file is a folder, not a file");
    assert_eq!(q(&rt).counts().blocked, 4);
    assert_eq!(
        reasons(&rt, 42)[0],
        "The rules file can't be read: line 1: The rules file is a folder, not a file"
    );
}

one!(
    a_failed_merge_note_clears_when_the_verdict_changes,
    stale_failure
);

/// "Not merged: ci / test is still running" goes once the pull request turns Ready; a refusal on an unchanged row
/// stays.
fn stale_failure(opened: Opened) {
    fixture(Some(RULES));
    let mut rt = open(opened);
    fs::write("changed", "").unwrap();
    prs(&[(42, pr(42, "@SHA@", "OPEN", &["backend"], "PENDING"))]);
    assert!(matches!(merge(&mut rt, 42), MergeState::Failed(_)));
    tick(&mut rt);
    assert!(
        matches!(
            q(&rt).merging.as_ref().unwrap().state,
            MergeState::Failed(_)
        ),
        "nothing changed: the note stays"
    );
    prs(&[(42, pr(42, "@SHA@", "OPEN", &["backend"], "SUCCESS"))]);
    tick(&mut rt);
    assert_eq!(q(&rt).entry(42).unwrap().status(), Status::Ready);
    assert_eq!(q(&rt).merging, None);
    // GitHub refused the merge: the row is still Ready on the same head, so the note stays until the head moves.
    fs::create_dir_all("reply").unwrap();
    let refusal = "gh: Base branch was modified. Review and try the merge again. (HTTP 405)";
    fs::write("reply/PUT_repos_test_project_pulls_42_merge.err", refusal).unwrap();
    assert_eq!(merge(&mut rt, 42), MergeState::Failed(refusal.into()));
    tick(&mut rt);
    assert_eq!(
        q(&rt).merging.as_ref().map(|m| m.state.clone()),
        Some(MergeState::Failed(refusal.into()))
    );
    fs::remove_file("changed").unwrap();
    tick(&mut rt);
    assert_eq!(q(&rt).entry(42).unwrap().snap.head, "abc1234");
    assert_eq!(q(&rt).merging, None, "a new head");
}

// ---------------------------------------------------------------------------
// Personal rules' Jev statements, scored by Slice with the viewer's key.

use crate::jev::tests::{Fake, Reply, fake};

/// The viewer's personal rule Careful, asking Jev each `(statement, at_least)`.
fn jev_rule(statements: &[(&str, f64)]) -> MergeRule {
    MergeRule {
        name: "Careful".into(),
        mode: Mode::Ask,
        merge_method: rules::Method::Squash,
        approvals: 0,
        conditions: vec![rules::Condition::Jev(
            statements
                .iter()
                .map(|(statement, at_least)| rules::JevStatement {
                    statement: (*statement).into(),
                    bound: rules::Bound::AtLeast(rules::Score(*at_least)),
                })
                .collect(),
        )],
    }
}

/// `text` as GitHub's contents API gives `path` at commit `at`.
fn file_at(path: &str, at: &str, text: &str) {
    fs::write(
        format!(
            "rest/repos_test_project_contents_{}_ref_{at}.json",
            path.replace('/', "_")
        ),
        json!({"type": "file", "encoding": "base64", "sha": "f00d", "content": base64(text)}).to_string(),
    )
    .unwrap();
}

/// Points personal Jev at the stand-in `jev`; with `key`, connects Jev as Settings does (a key file in Slice's
/// config folder, which is the fixture's folder).
fn use_jev(rt: &mut Runtime<State>, jev: &Fake, key: bool) {
    if key {
        fs::write("jev-key", crate::jev::tests::KEY).unwrap();
    }
    let base = jev.base.clone();
    rt.update(move |s, _| {
        if key {
            s.settings.guide.jev_key = Some(crate::jev::KeyStore::File);
        }
        s.github.live.as_mut().unwrap().merge.work.jev.base = Some(base.clone());
    });
}

/// Saves `rules` as the viewer's personal merge rules, judges again and waits for any Jev job.
fn personal_rules(rt: &mut Runtime<State>, rules: Vec<MergeRule>) {
    start_personal_rules(rt, rules);
    wait(rt);
}

/// The same without waiting: a Jev job may be running after it.
fn start_personal_rules(rt: &mut Runtime<State>, rules: Vec<MergeRule>) {
    rt.update(move |s, _| {
        let mut saved = crate::automations::engine::rules(s).clone();
        saved.merge = rules.clone();
        crate::automations::engine::save_rules(s, saved).unwrap();
        merge_queue::recompute(s);
    });
}

/// Opens the merge queue page with #42 expanded.
fn expand_42(rt: &mut Runtime<State>) {
    rt.set_viewport((1440., 1600.), 1.);
    rt.update(|s, _| s.route = crate::state::Route::AutoMerge);
    run(rt, 0.2);
    rt.click("queue/row/42");
    run(rt, 0.2);
}

/// What the stand-in was asked: each request's code and statement.
fn asked(jev: &Fake) -> Vec<(String, String)> {
    jev.seen
        .lock()
        .unwrap()
        .iter()
        .map(|seen| {
            (
                seen.body["state"]["code"].as_str().unwrap_or_default().to_owned(),
                seen.body["questions"]["q0"]["instructions"]
                    .as_str()
                    .unwrap_or_default()
                    .to_owned(),
            )
        })
        .collect()
}

one!(
    a_personal_jev_statement_is_scored_by_slice_and_kept_on_this_device,
    personal_jev_scored
);

/// The viewer's own rule asks Jev about #42's changed code: Slice asks with the connected key, exactly as the App
/// asks, keeps the score in a private file, asks nothing again for the same code (even after a restart), and asks
/// again on Re-run.
fn personal_jev_scored(opened: Opened) {
    fixture(Some(RULES));
    prs(&[(42, pr(42, "@SHA@", "OPEN", &["backend"], "SUCCESS"))]);
    file_at("test.rs", "abc1234", "new\n");
    let jev = fake(vec![Reply::Answer(|_| 0.95), Reply::Answer(|_| 0.2)]);
    let mut rt = open(opened);
    use_jev(&mut rt, &jev, true);
    personal_rules(&mut rt, vec![jev_rule(&[("makes network calls", 0.7)])]);
    assert_eq!(q(&rt).entry(42).unwrap().button(), MergeButton::Ready);
    let body = jev.seen.lock().unwrap()[0].body.clone();
    assert_eq!(
        body,
        json!({"model": rules::jev::MODEL, "state": {"path": "", "code": "new"},
            "questions": {"q0": {"type": "noul", "instructions": "The `code` makes network calls"}}})
    );
    use std::os::unix::fs::PermissionsExt;
    let mode = fs::metadata("jev-scores.json").unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o600, "the scores file is private");
    // A queue read and a restart (a fresh runner reading the file) ask nothing again.
    tick(&mut rt);
    let base = jev.base.clone();
    rt.update(move |s, _| {
        let jev = &mut s.github.live.as_mut().unwrap().merge.work.jev;
        *jev = Default::default();
        jev.base = Some(base.clone());
        merge_queue::recompute(s);
    });
    wait(&mut rt);
    assert_eq!(asked(&jev).len(), 1);
    assert_eq!(q(&rt).entry(42).unwrap().button(), MergeButton::Ready);
    // Re-run asks again for the head, whatever the cache holds; the new score counts.
    rt.update(|s, _| merge_queue::rerun_jev(s, 42));
    wait(&mut rt);
    assert_eq!(asked(&jev).len(), 2);
    let blocked = "Your rule Careful: “makes network calls”: test.rs:1-1 scored 0.2, needs 0.7";
    assert_eq!(
        q(&rt).entry(42).unwrap().button(),
        MergeButton::Disabled(blocked.into())
    );
    // The step shows the statement with the chunk and score that decide it, and Re-run.
    expand_42(&mut rt);
    assert!(rt.find("queue/jev/42/Careful/rerun").is_some());
    assert!(rt.find("queue/jev/42/Careful/connect").is_none());
    rt.click("queue/jev/42/Careful/rerun");
    wait(&mut rt);
    assert_eq!(asked(&jev).len(), 3, "the button re-runs");
}

one!(
    a_personal_jev_statement_waits_for_a_key_with_a_link_to_connect_jev,
    personal_jev_no_key
);

/// No Jev key: nothing is sent, and the step waits with a link to Settings → Guided review. Once connected, Slice
/// scores it.
fn personal_jev_no_key(opened: Opened) {
    fixture(Some(RULES));
    prs(&[(42, pr(42, "@SHA@", "OPEN", &["backend"], "SUCCESS"))]);
    file_at("test.rs", "abc1234", "new\n");
    let jev = fake(vec![Reply::Answer(|_| 0.95)]);
    let mut rt = open(opened);
    use_jev(&mut rt, &jev, false);
    personal_rules(&mut rt, vec![jev_rule(&[("makes network calls", 0.7)])]);
    assert_eq!(
        q(&rt).entry(42).unwrap().button(),
        MergeButton::Disabled("Your rule Careful: Connect Jev in Settings to score this".into())
    );
    assert!(asked(&jev).is_empty());
    expand_42(&mut rt);
    assert!(rt.find("queue/jev/42/Careful/rerun").is_none(), "nothing to re-run without a key");
    rt.click("queue/jev/42/Careful/connect");
    assert_eq!(
        rt.state.route,
        crate::state::Route::Settings(crate::state::SettingsTab::GuidedReview)
    );
    use_jev(&mut rt, &jev, true);
    rt.update(|s, _| merge_queue::recompute(s));
    wait(&mut rt);
    assert_eq!(asked(&jev).len(), 1);
    assert_eq!(q(&rt).entry(42).unwrap().button(), MergeButton::Ready);
}

one!(
    a_refused_key_or_a_failed_call_waits_until_re_run,
    personal_jev_errors
);

/// A refused key says so, as the guide does, with a link to connect Jev again, and is never sent again; a queue read
/// looks for a new key. A rate limit waits on the step: neither a queue read nor judging again asks again; Re-run
/// does.
fn personal_jev_errors(opened: Opened) {
    fixture(Some(RULES));
    prs(&[(42, pr(42, "@SHA@", "OPEN", &["backend"], "SUCCESS"))]);
    file_at("test.rs", "abc1234", "new\n");
    let jev = fake(vec![
        Reply::Status(401, "{}"),
        Reply::Status(429, "{}"),
        Reply::Answer(|_| 0.95),
    ]);
    let mut rt = open(opened);
    use_jev(&mut rt, &jev, true);
    personal_rules(&mut rt, vec![jev_rule(&[("makes network calls", 0.7)])]);
    assert_eq!(
        q(&rt).entry(42).unwrap().button(),
        MergeButton::Disabled(format!("Your rule Careful: {}", crate::jev::REFUSED))
    );
    rt.update(|s, _| merge_queue::recompute(s));
    wait(&mut rt);
    assert_eq!(asked(&jev).len(), 1, "the refused key isn't sent again on its own");
    expand_42(&mut rt);
    assert!(rt.find("queue/jev/42/Careful/connect").is_some(), "a link to connect Jev again");
    // A queue read looks for another key: the same one still isn't sent.
    tick(&mut rt);
    assert_eq!(asked(&jev).len(), 1);
    // A new key is: this time Jev is rate limited.
    fs::write("jev-key", "tsk_AnotherKey_77").unwrap();
    tick(&mut rt);
    assert_eq!(asked(&jev).len(), 2);
    assert_eq!(
        q(&rt).entry(42).unwrap().button(),
        MergeButton::Disabled(
            "Your rule Careful: Jev couldn't score it. Jev answered HTTP 429. Re-run to try again.".into()
        )
    );
    tick(&mut rt);
    rt.update(|s, _| merge_queue::recompute(s));
    wait(&mut rt);
    assert_eq!(asked(&jev).len(), 2, "a failure waits for Re-run or a new head");
    rt.update(|s, _| merge_queue::rerun_jev(s, 42));
    wait(&mut rt);
    assert_eq!(asked(&jev).len(), 3);
    assert_eq!(q(&rt).entry(42).unwrap().button(), MergeButton::Ready);
}

/// #42 changes `n` files, src/f0.rs on, each one chunk of its own.
fn files_42(n: usize) {
    let files: Vec<Value> = (0..n)
        .map(|i| {
            file_at(&format!("src/f{i}.rs"), "abc1234", &format!("a\nfile{i}\n"));
            json!({"filename": format!("src/f{i}.rs"), "status": "modified", "additions": 1, "deletions": 0,
                "patch": format!("@@ -1 +1,2 @@\n a\n+file{i}")})
        })
        .collect();
    fs::write(
        "rest/repos_test_project_pulls_42_files_per_page_100.json",
        json!([files]).to_string(),
    )
    .unwrap();
    let mut detail = detail_42("main");
    detail["changed_files"] = json!(n);
    fs::write("rest/repos_test_project_pulls_42.json", detail.to_string()).unwrap();
    let mut gql_detail: Value =
        serde_json::from_str(&fs::read_to_string("gql/PullRequest.json").unwrap()).unwrap();
    gql_detail["data"]["repository"]["pullRequest"]["changedFiles"] = json!(n);
    gql("PullRequest", gql_detail);
}

/// Presses Re-run on #42 and waits; how many requests it made.
fn rerun_42(rt: &mut Runtime<State>, jev: &Fake) -> usize {
    let before = asked(jev).len();
    rt.update(|s, _| merge_queue::rerun_jev(s, 42));
    wait(rt);
    asked(jev).len() - before
}

one!(
    re_run_after_a_failure_partway_asks_only_what_the_failed_attempt_did_not_get,
    personal_jev_resumes
);

/// Two statements on ten chunks, and Jev is rate limited on the 15th request: Re-run asks the six left, not all
/// twenty. Re-run after that finished run asks all twenty again.
fn personal_jev_resumes(opened: Opened) {
    fixture(Some(RULES));
    prs(&[(42, pr(42, "@SHA@", "OPEN", &["backend"], "SUCCESS"))]);
    files_42(10);
    let mut replies = vec![Reply::Answer(|_| 0.95); 14];
    replies.extend([Reply::Status(429, "{}"), Reply::Answer(|_| 0.95)]);
    let jev = fake(replies);
    let mut rt = open(opened);
    use_jev(&mut rt, &jev, true);
    personal_rules(&mut rt, vec![jev_rule(&[("makes network calls", 0.7), ("logs", 0.7)])]);
    assert_eq!(asked(&jev).len(), 15);
    let resumed = rerun_42(&mut rt, &jev);
    let total = asked(&jev).len();
    let fresh = rerun_42(&mut rt, &jev);
    println!("requests: first attempt 15, Re-run {resumed}, total {total}, Re-run after a finished run {fresh}");
    assert_eq!((resumed, total, fresh), (6, 21, 20));
    let asked = asked(&jev);
    assert_eq!(asked[14], asked[15], "it goes on from the request that failed");
    assert_eq!(q(&rt).entry(42).unwrap().button(), MergeButton::Ready);
}

one!(
    re_run_after_a_failed_re_run_never_keeps_an_older_score,
    personal_jev_never_mixes
);

/// Every chunk has an older, low score. A Re-run that fails partway, twice, keeps what those attempts got and asks
/// again for the rest, so no older score is left when it finishes.
fn personal_jev_never_mixes(opened: Opened) {
    fixture(Some(RULES));
    prs(&[(42, pr(42, "@SHA@", "OPEN", &["backend"], "SUCCESS"))]);
    files_42(3);
    let (old, new) = (Reply::Answer(|_| 0.2), Reply::Answer(|_| 0.95));
    let limited = Reply::Status(429, "{}");
    let jev = fake(vec![
        old.clone(),
        old.clone(),
        old,
        new.clone(),
        limited.clone(),
        new.clone(),
        limited,
        new,
    ]);
    let mut rt = open(opened);
    use_jev(&mut rt, &jev, true);
    personal_rules(&mut rt, vec![jev_rule(&[("makes network calls", 0.7)])]);
    assert_eq!(asked(&jev).len(), 3);
    let failed = MergeButton::Disabled(
        "Your rule Careful: Jev couldn't score it. Jev answered HTTP 429. Re-run to try again.".into(),
    );
    assert_eq!(rerun_42(&mut rt, &jev), 2, "the older scores don't count");
    assert_eq!(q(&rt).entry(42).unwrap().button(), failed);
    assert_eq!(rerun_42(&mut rt, &jev), 2, "the first is kept");
    assert_eq!(q(&rt).entry(42).unwrap().button(), failed);
    assert_eq!(rerun_42(&mut rt, &jev), 1, "both attempts' scores are kept");
    assert_eq!(q(&rt).entry(42).unwrap().button(), MergeButton::Ready, "every score is new");
    assert_eq!(rerun_42(&mut rt, &jev), 3, "the run finished: everything again");
}

one!(
    re_run_with_a_new_key_goes_on_from_where_the_old_key_was_refused,
    personal_jev_resumes_with_new_key
);

/// Jev turns the key down partway through a Re-run. Re-run with that key sends nothing and forgets nothing; with
/// another key it asks only what is left, and no older score counts.
fn personal_jev_resumes_with_new_key(opened: Opened) {
    fixture(Some(RULES));
    prs(&[(42, pr(42, "@SHA@", "OPEN", &["backend"], "SUCCESS"))]);
    files_42(3);
    let (old, new) = (Reply::Answer(|_| 0.2), Reply::Answer(|_| 0.95));
    let jev = fake(vec![
        old.clone(),
        old.clone(),
        old,
        new.clone(),
        Reply::Status(401, "{}"),
        new,
    ]);
    let mut rt = open(opened);
    use_jev(&mut rt, &jev, true);
    personal_rules(&mut rt, vec![jev_rule(&[("makes network calls", 0.7)])]);
    assert_eq!(rerun_42(&mut rt, &jev), 2);
    assert_eq!(rerun_42(&mut rt, &jev), 0, "the refused key isn't sent again");
    fs::write("jev-key", "tsk_AnotherKey_77").unwrap();
    assert_eq!(rerun_42(&mut rt, &jev), 2);
    assert_eq!(q(&rt).entry(42).unwrap().button(), MergeButton::Ready, "every score is new");
}

one!(
    personal_jev_scores_are_saved_after_each_pull_request,
    personal_jev_saves_each
);

/// One pull request's scores are on disk while the same job still waits for Jev about the next, so quitting then
/// loses none of them.
fn personal_jev_saves_each(opened: Opened) {
    fixture(Some(RULES));
    prs(&[
        (42, pr(42, "@SHA@", "OPEN", &["backend"], "SUCCESS")),
        (43, pr(43, "4343434", "OPEN", &["backend"], "SUCCESS")),
    ]);
    file_at("test.rs", "abc1234", "fn f() {}\n");
    file_at("test.rs", "4343434", "fn g() {}\n");
    let jev = fake(vec![Reply::Answer(|_| 0.95), Reply::Hang, Reply::Answer(|_| 0.95)]);
    let mut rt = open(opened);
    use_jev(&mut rt, &jev, true);
    rt.update(|s, _| {
        let mut saved = crate::automations::engine::rules(s).clone();
        saved.merge = vec![jev_rule(&[("makes network calls", 0.7)])];
        crate::automations::engine::save_rules(s, saved).unwrap();
        merge_queue::recompute(s);
    });
    let until = Instant::now() + Duration::from_secs(10);
    while asked(&jev).len() < 2 {
        assert!(Instant::now() < until, "the second pull request was never asked about");
        std::thread::sleep(Duration::from_millis(5));
    }
    let saved = || -> usize {
        fs::read_to_string("jev-scores.json")
            .map_or(0, |t| serde_json::from_str::<Vec<Value>>(&t).unwrap().len())
    };
    assert_eq!(saved(), 1, "the first pull request's score is saved already");
    wait(&mut rt);
    assert_eq!(saved(), 2);
}

one!(
    only_personal_statements_on_pull_requests_the_rule_covers_are_sent,
    personal_jev_scope
);

/// A statement a shared rule names stays the merge App's; a pull request no shared rule covers (#45) gets no step,
/// so nothing about it is sent; a pull request whose files can't be judged (a binary) is Unreadable and not sent.
fn personal_jev_scope(opened: Opened) {
    fixture(Some(
        "version: 1
rules:
  - name: Backend
    mode: ask
    approvals: 0
    when:
      label: [backend]
      jev:
        - { statement: \"touches the database\", at_least: 0.5 }
",
    ));
    for head in ["abc1234", "4343434", "4444444", "4545454"] {
        file_at("test.rs", head, &format!("fn at_{head}() {{}}\n"));
    }
    fs::write(
        "rest/repos_test_project_pulls_43_files_per_page_100.json",
        json!([[{"filename": "logo.png"}]]).to_string(),
    )
    .unwrap();
    let jev = fake(vec![Reply::Answer(|_| 0.95)]);
    let mut rt = open(opened);
    use_jev(&mut rt, &jev, true);
    personal_rules(
        &mut rt,
        vec![jev_rule(&[("makes network calls", 0.7), ("touches the database", 0.5)])],
    );
    let mut asked = asked(&jev);
    asked.sort();
    assert_eq!(
        asked,
        [
            ("fn at_4444444() {}".to_owned(), "The `code` makes network calls".to_owned()),
            ("fn at_abc1234() {}".to_owned(), "The `code` makes network calls".to_owned()),
        ]
    );
    let entry = q(&rt).entry(43).unwrap();
    let step = &entry.decision.steps[0];
    assert!(
        step.verdict.reasons().iter().any(|r| r.text.contains("Jev can't read logo.png")),
        "{:?}",
        step.verdict
    );
    assert!(q(&rt).entry(45).unwrap().decision.steps.is_empty());
}

one!(
    an_unchanged_app_run_is_read_once,
    report_read_once
);

/// The App's report is read once per run as GitHub shows it: an unchanged run isn't read again on the next queue
/// read; one the App rewrote is.
fn report_read_once(opened: Opened) {
    fixture(Some(JEV_RULES));
    let p = pr(42, "@SHA@", "OPEN", &["backend"], "SUCCESS");
    prs(&[(42, with_app_run(p.clone(), "slice-merge-kk", &report("abc1234", 0.95, None)))]);
    let mut rt = opened.rt;
    remember(&mut rt, "slice-merge-kk");
    connect(&mut rt);
    wait(&mut rt);
    assert_eq!(q(&rt).entry(42).unwrap().status(), Status::Ready);
    // The text changes without the run changing: Slice keeps what it read.
    let low = with_app_run(p.clone(), "slice-merge-kk", &report("abc1234", 0.2, None));
    tick(&mut rt);
    assert_eq!(q(&rt).entry(42).unwrap().status(), Status::Ready, "not read again");
    // The App rewrites the run (a new summary): read again.
    let mut rewritten = low;
    rewritten["commits"]["nodes"][0]["commit"]["statusCheckRollup"]["contexts"]["nodes"][1]["summary"] =
        json!("Blocked: Jev");
    prs(&[(42, rewritten)]);
    tick(&mut rt);
    assert_ne!(q(&rt).entry(42).unwrap().status(), Status::Ready);
}
one!(
    a_personal_statement_a_shared_rule_names_is_scored_by_slice_where_that_rule_does_not_apply,
    personal_jev_shared_rule_elsewhere
);

/// The shared rule Db names the viewer's statement but applies only to #43 (label db): on #42, where only Backend
/// applies, the App never reports the statement, so Slice scores it; on #43 it stays the App's and nothing is sent.
fn personal_jev_shared_rule_elsewhere(opened: Opened) {
    fixture(Some(
        "version: 1
rules:
  - name: Backend
    mode: ask
    approvals: 0
    when:
      label: [backend]
  - name: Db
    mode: ask
    approvals: 0
    when:
      label: [db]
      jev:
        - { statement: \"touches the database\", at_least: 0.5 }
",
    ));
    prs(&[
        (42, pr(42, "@SHA@", "OPEN", &["backend"], "SUCCESS")),
        (43, pr(43, "4343434", "OPEN", &["db"], "SUCCESS")),
    ]);
    file_at("test.rs", "abc1234", "fn f() {}\n");
    file_at("test.rs", "4343434", "fn g() {}\n");
    let jev = fake(vec![Reply::Answer(|_| 0.95)]);
    let mut rt = open(opened);
    use_jev(&mut rt, &jev, true);
    personal_rules(&mut rt, vec![jev_rule(&[("touches the database", 0.5)])]);
    assert_eq!(
        asked(&jev),
        [(
            "fn f() {}".to_owned(),
            "The `code` touches the database".to_owned()
        )]
    );
    assert_eq!(q(&rt).entry(42).unwrap().button(), MergeButton::Ready);
    assert_eq!(
        q(&rt)
            .jev_statements("Careful")
            .iter()
            .map(|s| s.statement.as_str())
            .collect::<Vec<_>>(),
        ["touches the database"],
        "the step's Jev panel lists the statement a shared rule also names, with Re-run"
    );
    assert_eq!(
        q(&rt).entry(43).unwrap().button(),
        MergeButton::Disabled("Checked by the merge App".into()),
        "where Db applies, the App's report decides"
    );
    assert_eq!(
        reasons_of_steps(&rt, 43),
        ["Checked by the merge App"],
        "and the viewer's step waits on it too"
    );
}

/// The texts of pull request `n`'s personal steps' reasons.
fn reasons_of_steps(rt: &Runtime<State>, n: u32) -> Vec<String> {
    q(rt)
        .entry(n)
        .unwrap()
        .decision
        .steps
        .iter()
        .flat_map(|s| s.verdict.reasons().iter().map(|r| r.text.clone()))
        .collect()
}

one!(
    a_rename_with_no_line_changed_leaves_personal_jev_to_the_rest,
    personal_jev_pure_rename
);

/// #42 changes src/a.rs and renames src/old_name.rs without changing a line (GitHub sends no patch for it): as the
/// App does, the rename has nothing to score, and the change is scored.
fn personal_jev_pure_rename(opened: Opened) {
    fixture(Some(RULES));
    prs(&[(42, pr(42, "@SHA@", "OPEN", &["backend"], "SUCCESS"))]);
    fs::write(
        "rest/repos_test_project_pulls_42_files_per_page_100.json",
        json!([[
            {"filename": "src/a.rs", "status": "modified", "additions": 1, "deletions": 0,
             "patch": "@@ -1 +1,2 @@\n a\n+b"},
            {"filename": "src/new_name.rs", "previous_filename": "src/old_name.rs", "status": "renamed",
             "additions": 0, "deletions": 0},
        ]])
        .to_string(),
    )
    .unwrap();
    file_at("src/a.rs", "abc1234", "a\nb\n");
    let mut detail = detail_42("main");
    detail["changed_files"] = json!(2);
    fs::write("rest/repos_test_project_pulls_42.json", detail.to_string()).unwrap();
    let mut gql_detail: Value =
        serde_json::from_str(&fs::read_to_string("gql/PullRequest.json").unwrap()).unwrap();
    gql_detail["data"]["repository"]["pullRequest"]["changedFiles"] = json!(2);
    gql("PullRequest", gql_detail);
    let jev = fake(vec![Reply::Answer(|_| 0.95)]);
    let mut rt = open(opened);
    use_jev(&mut rt, &jev, true);
    personal_rules(&mut rt, vec![jev_rule(&[("makes network calls", 0.7)])]);
    assert_eq!(
        asked(&jev),
        [(
            "a\nb".to_owned(),
            "The `code` makes network calls".to_owned()
        )]
    );
    assert_eq!(q(&rt).entry(42).unwrap().button(), MergeButton::Ready);
}

one!(
    a_new_jev_skip_reads_personal_jev_heads_again_without_the_skipped_files,
    personal_jev_skip_changed
);

/// #42 changes src/a.rs and src/gen.rs, and gen.rs scores low. Once the review settings skip gen.rs, Slice reads the
/// head again without it, so its low score stops counting.
fn personal_jev_skip_changed(opened: Opened) {
    fixture(Some(RULES));
    settings_file(None);
    prs(&[(42, pr(42, "@SHA@", "OPEN", &["backend"], "SUCCESS"))]);
    fs::write(
        "rest/repos_test_project_pulls_42_files_per_page_100.json",
        json!([[
            {"filename": "src/a.rs", "status": "modified", "additions": 1, "deletions": 0,
             "patch": "@@ -1 +1,2 @@\n a\n+b"},
            {"filename": "src/gen.rs", "status": "modified", "additions": 1, "deletions": 0,
             "patch": "@@ -1 +1,2 @@\n g\n+gen"},
        ]])
        .to_string(),
    )
    .unwrap();
    file_at("src/a.rs", "abc1234", "a\nb\n");
    file_at("src/gen.rs", "abc1234", "g\ngen\n");
    let mut detail = detail_42("main");
    detail["changed_files"] = json!(2);
    fs::write("rest/repos_test_project_pulls_42.json", detail.to_string()).unwrap();
    let mut gql_detail: Value =
        serde_json::from_str(&fs::read_to_string("gql/PullRequest.json").unwrap()).unwrap();
    gql_detail["data"]["repository"]["pullRequest"]["changedFiles"] = json!(2);
    gql("PullRequest", gql_detail);
    let jev = fake(vec![Reply::Answer(|code| {
        if code.contains("gen") { 0.2 } else { 0.95 }
    })]);
    let mut rt = open(opened);
    use_jev(&mut rt, &jev, true);
    personal_rules(&mut rt, vec![jev_rule(&[("makes network calls", 0.7)])]);
    assert_eq!(asked(&jev).len(), 2);
    let low = "Your rule Careful: “makes network calls”: src/gen.rs:1-2 scored 0.2, needs 0.7";
    assert_eq!(
        q(&rt).entry(42).unwrap().button(),
        MergeButton::Disabled(low.into())
    );
    settings_file(Some("jev:\n  skip: [\"src/gen.rs\"]\n"));
    tick(&mut rt);
    wait(&mut rt);
    assert_eq!(asked(&jev).len(), 2, "a.rs's score is cached");
    assert_eq!(q(&rt).entry(42).unwrap().button(), MergeButton::Ready);
}

one!(
    personal_jev_reads_removed_lines_at_the_merge_base_and_keeps_its_work_when_the_base_moves,
    personal_jev_merge_base
);

/// A deletion-only change whose base branch moved on after it branched: the patch's old line numbers are about the
/// merge base, so Slice reads the removed lines there, as the App does, not at the base branch's tip. A failure on
/// show stays when the base branch moves again (the merge base doesn't), and isn't asked about again on its own.
fn personal_jev_merge_base(opened: Opened) {
    fixture(Some(RULES));
    let with_base = |sha: &str| {
        let mut p = pr(42, "@SHA@", "OPEN", &["backend"], "SUCCESS");
        p["baseRefOid"] = json!(sha);
        p
    };
    prs(&[(42, with_base("babe000"))]);
    fs::write(
        "rest/repos_test_project_pulls_42_files_per_page_100.json",
        json!([[{"filename": "src/auth.rs", "status": "modified", "additions": 0, "deletions": 1,
            "patch": "@@ -1,2 +1 @@\n fn handler() {\n-check_auth();"}]])
        .to_string(),
    )
    .unwrap();
    for tip in ["babe000", "babe001"] {
        fs::write(
            format!("rest/repos_test_project_compare_{tip}...abc1234_per_page_1&page_2.json"),
            json!({"merge_base_commit": {"sha": "f0rk000"}, "commits": [], "files": []}).to_string(),
        )
        .unwrap();
        // At the base branch's tip (another pull request merged since) the file reads differently.
        file_at(
            "src/auth.rs",
            tip,
            "// licence header\nfn handler() {\ncheck_auth();\n",
        );
    }
    file_at("src/auth.rs", "f0rk000", "fn handler() {\ncheck_auth();\n");
    let jev = fake(vec![Reply::Status(429, "{}"), Reply::Answer(|_| 0.1)]);
    let mut rt = open(opened);
    use_jev(&mut rt, &jev, true);
    personal_rules(&mut rt, vec![jev_rule(&[("removes an auth check", 0.7)])]);
    assert_eq!(
        asked(&jev),
        [(
            "fn handler() {\ncheck_auth();".to_owned(),
            "The `code` removes an auth check".to_owned()
        )]
    );
    let failed = MergeButton::Disabled(
        "Your rule Careful: Jev couldn't score it. Jev answered HTTP 429. Re-run to try again."
            .into(),
    );
    assert_eq!(q(&rt).entry(42).unwrap().button(), failed);
    // The base branch moves on; the merge base stays.
    prs(&[(42, with_base("babe001"))]);
    tick(&mut rt);
    wait(&mut rt);
    assert_eq!(
        asked(&jev).len(),
        1,
        "the failure on show isn't asked about again"
    );
    assert_eq!(q(&rt).entry(42).unwrap().button(), failed);
    rt.update(|s, _| merge_queue::rerun_jev(s, 42));
    wait(&mut rt);
    assert_eq!(asked(&jev).len(), 2);
    assert_eq!(
        q(&rt).entry(42).unwrap().button(),
        MergeButton::Disabled(
            "Your rule Careful: “removes an auth check”: src/auth.rs:1-2 (removed) scored 0.1, needs 0.7".into()
        )
    );
}
/// `p` branching off the base branch at commit `sha`.
fn on_base(mut p: Value, sha: &str) -> Value {
    p["baseRefOid"] = json!(sha);
    p
}

/// Makes GitHub's compare of `base...head` answer `err` (`None`: answer the merge base ba5e000).
fn compare_fails_with(base: &str, head: &str, err: Option<&str>) {
    let path = format!("rest/repos_test_project_compare_{base}...{head}_per_page_1&page_2.err");
    match err {
        Some(err) => fs::write(path, err).unwrap(),
        None => _ = fs::remove_file(path),
    }
}

/// The texts on show.
fn texts(rt: &Runtime<State>) -> Vec<String> {
    rt.elements()
        .iter()
        .filter(|e| !e.exiting)
        .filter_map(|e| e.text.clone())
        .collect()
}

const BASE_UNREAD: &str = "Slice couldn't read where this pull request branches from. It tries again on the next refresh, or Re-run to try now.";

one!(
    a_personal_jev_step_says_when_the_merge_base_cant_be_read_and_tries_again,
    personal_jev_base_unread
);

/// GitHub won't say where #42 and #43 branch from (a server error, then a 404 that may be permanent): their personal
/// Jev steps say why rather than waiting on a score, nothing is sent, and Merge stays off. Re-run on #42 reads it
/// again at once; #43 is read again on the next refresh.
fn personal_jev_base_unread(opened: Opened) {
    fixture(Some(RULES));
    prs(&[
        (
            42,
            on_base(pr(42, "@SHA@", "OPEN", &["backend"], "SUCCESS"), "babe000"),
        ),
        (
            43,
            on_base(
                pr(43, "4343434", "OPEN", &["backend"], "SUCCESS"),
                "babe000",
            ),
        ),
    ]);
    file_at("test.rs", "abc1234", "fn f() {}\n");
    file_at("test.rs", "4343434", "fn g() {}\n");
    compare_fails_with("babe000", "abc1234", Some("gh: Server Error (HTTP 500)"));
    compare_fails_with("babe000", "4343434", Some("gh: Not Found (HTTP 404)"));
    let jev = fake(vec![Reply::Answer(|_| 0.95), Reply::Answer(|_| 0.95)]);
    let mut rt = open(opened);
    use_jev(&mut rt, &jev, true);
    personal_rules(&mut rt, vec![jev_rule(&[("makes network calls", 0.7)])]);
    let why = format!("Your rule Careful: {BASE_UNREAD}");
    for n in [42, 43] {
        assert_eq!(reasons_of_steps(&rt, n), [BASE_UNREAD], "#{n}");
        assert_eq!(
            q(&rt).entry(n).unwrap().button(),
            MergeButton::Disabled(why.clone())
        );
    }
    // A refresh that still can't read it says the same and sends nothing.
    compare_fails_with("babe000", "abc1234", Some("gh: Not Found (HTTP 404)"));
    tick(&mut rt);
    assert!(asked(&jev).is_empty());
    assert_eq!(reasons_of_steps(&rt, 42), [BASE_UNREAD]);
    expand_42(&mut rt);
    let line = format!("“makes network calls”: {BASE_UNREAD}");
    assert!(texts(&rt).contains(&line), "{:?}", texts(&rt));
    // GitHub answers again: Re-run reads it and scores #42 without waiting for a refresh.
    compare_fails_with("babe000", "abc1234", None);
    rt.click("queue/jev/42/Careful/rerun");
    wait(&mut rt);
    assert_eq!(
        asked(&jev),
        [(
            "fn f() {}".to_owned(),
            "The `code` makes network calls".to_owned()
        )]
    );
    assert_eq!(q(&rt).entry(42).unwrap().button(), MergeButton::Ready);
    assert_eq!(
        reasons_of_steps(&rt, 43),
        [BASE_UNREAD],
        "#43's 404 still stands"
    );
    // The next refresh reads #43's.
    compare_fails_with("babe000", "4343434", None);
    tick(&mut rt);
    assert_eq!(asked(&jev).len(), 2);
    assert!(reasons_of_steps(&rt, 43).is_empty());
}

one!(
    a_personal_step_marks_the_statements_the_merge_app_scores_and_re_runs_only_its_own,
    personal_jev_app_owned
);

/// The shared rule Careful names “makes no network calls” and applies to #42, so the merge App scores it there. The
/// viewer's own step lists it marked as the App's, with no Re-run while every statement is the App's. With a
/// statement of its own the step offers Re-run, which asks only about that one.
fn personal_jev_app_owned(opened: Opened) {
    fixture(Some(JEV_RULES));
    let p = pr(42, "@SHA@", "OPEN", &["backend"], "SUCCESS");
    prs(&[(
        42,
        with_app_run(p, "slice-merge-kk", &report("abc1234", 0.95, None)),
    )]);
    file_at("test.rs", "abc1234", "fn f() {}\n");
    let jev = fake(vec![Reply::Answer(|_| 0.95), Reply::Answer(|_| 0.95)]);
    let mut rt = opened.rt;
    remember(&mut rt, "slice-merge-kk");
    connect(&mut rt);
    wait(&mut rt);
    use_jev(&mut rt, &jev, true);
    let mine = |statements: &[(&str, f64)]| MergeRule {
        name: "Mine".into(),
        ..jev_rule(statements)
    };
    personal_rules(&mut rt, vec![mine(&[("makes no network calls", 0.5)])]);
    assert!(asked(&jev).is_empty());
    assert_eq!(q(&rt).entry(42).unwrap().button(), MergeButton::Ready);
    expand_42(&mut rt);
    assert!(
        rt.find("queue/jev/42/Mine/rerun").is_none(),
        "nothing of Slice's to re-run"
    );
    let app = "Scored by the merge App";
    assert_eq!(
        texts(&rt).iter().filter(|t| *t == app).count(),
        1,
        "{:?}",
        texts(&rt)
    );
    // A statement only the viewer's rule names: Slice scores it, and Re-run asks about it alone.
    personal_rules(
        &mut rt,
        vec![mine(&[("makes no network calls", 0.5), ("is tidy", 0.5)])],
    );
    run(&mut rt, 0.2);
    assert_eq!(asked(&jev).len(), 1);
    assert!(rt.find("queue/jev/42/Mine/rerun").is_some());
    assert_eq!(
        texts(&rt).iter().filter(|t| *t == app).count(),
        1,
        "only the App's statement is marked"
    );
    rt.click("queue/jev/42/Mine/rerun");
    wait(&mut rt);
    let instructions: Vec<String> = asked(&jev).into_iter().map(|(_, i)| i).collect();
    assert_eq!(instructions, ["The `code` is tidy", "The `code` is tidy"]);
    // Before the App reports, the step waits on it and still offers no Re-run for it.
    let p = pr(42, "@SHA@", "OPEN", &["backend"], "SUCCESS");
    prs(&[(42, p)]);
    personal_rules(&mut rt, vec![mine(&[("makes no network calls", 0.5)])]);
    tick(&mut rt);
    assert_eq!(reasons_of_steps(&rt, 42), ["Checked by the merge App"]);
    assert!(rt.find("queue/jev/42/Mine/rerun").is_none());
}

one!(
    a_queue_read_shares_its_pull_requests_between_four_workers,
    shared_between_workers
);

/// 20 pull requests: the workers find what reading them one at a time finds, with at most four `gh` calls at once, and
/// a failed read leaves only its own pull request waiting.
fn shared_between_workers(opened: Opened) {
    fixture(Some(
        "version: 1
rules:
  - name: One file
    mode: ask
    approvals: 0
    when:
      only_touches: [\"test.rs\"]
",
    ));
    let head = |n: u32| match n {
        42 => "abc1234".to_owned(),
        n => format!("{n:07}"),
    };
    let many: Vec<(u32, Value)> = (42..62)
        .map(|n| {
            let mut p = on_base(pr(n, &head(n), "OPEN", &[], "SUCCESS"), "ba5e111");
            let run = json!({"__typename": "CheckRun", "databaseId": n, "name": "Slice merge", "status": "COMPLETED",
                "conclusion": "NEUTRAL", "title": "Ready", "summary": "Ready", "isRequired": false,
                "checkSuite": {"databaseId": 9, "app": {"databaseId": 15368, "slug": "slice-merge-kk"}}});
            // Every third door status is from ann, who doesn't maintain.
            let poster = if n % 3 == 0 { "ann" } else { "kk" };
            let door = json!({"__typename": "StatusContext", "context": "Slice / door", "state": "SUCCESS",
                "description": "Two-way door", "createdAt": "2026-12-01T10:00:00Z", "isRequired": false,
                "creator": {"__typename": "User", "login": poster}});
            p["commits"]["nodes"][0]["commit"]["statusCheckRollup"]["contexts"]["nodes"]
                .as_array_mut()
                .unwrap()
                .extend([run, door]);
            let text = rules::app_report::write(&report(&head(n), 0.95, None));
            fs::write(
                format!("rest/repos_test_project_check-runs_{n}.json"),
                json!({"id": n, "output": {"text": text}}).to_string(),
            )
            .unwrap();
            // GitHub has no time yet for every other head.
            let suites = if n % 2 == 0 { json!([]) } else { json!([{"created_at": "2026-12-01T09:00:00Z"}]) };
            fs::write(
                format!("rest/repos_test_project_commits_{}_check-suites_per_page_100.json", head(n)),
                json!({"check_suites": suites}).to_string(),
            )
            .unwrap();
            (n, p)
        })
        .collect();
    prs(&many);
    gql(
        "ForcePushes",
        json!({"data": {"repository": {"pullRequest": {"timelineItems": {"nodes": []}}}}}),
    );
    for (login, role) in [("kk", "maintain"), ("ann", "write")] {
        fs::write(
            format!("rest/repos_test_project_collaborators_{login}_permission.json"),
            json!({"permission": "write", "role_name": role}).to_string(),
        )
        .unwrap();
    }
    fs::write(
        "rest/repos_test_project_pulls_45_files_per_page_100.err",
        "gh: Server Error (HTTP 502)",
    )
    .unwrap();
    slow_gh("0.05", "*");
    let mut rt = opened.rt;
    connect(&mut rt);
    let until = Instant::now() + Duration::from_secs(60);
    while q(&rt).busy() {
        assert!(Instant::now() < until, "stuck waiting for the merge queue");
        std::thread::sleep(Duration::from_millis(5));
        rt.frame(0.08);
    }
    run(&mut rt, 0.1);
    assert_eq!(q(&rt).error, None);
    let expected: Vec<(u32, Status)> = (42..62)
        .map(|n| (n, if n == 45 { Status::Waiting } else { Status::Ready }))
        .collect();
    assert_eq!(statuses(&rt), expected);
    // Only the queue asks for these; the inbox reads beside it.
    let calls = gh_calls();
    let (count, peak) = overlap(&calls, |e| e.contains("/compare/") || e.contains("/check-suites"));
    let (roles, ..) = overlap(&calls, |e| e.contains("/collaborators/"));
    println!(
        "queue read: {} gh calls in all, {roles} about roles, {count} watched, peak {peak}",
        calls.len() / 2
    );
    assert_eq!(count, 40);
    assert!((2..=4).contains(&peak), "{peak} at once");
    assert!(roles <= 8, "each worker asks about a poster once at most: {roles}");
    fs::rename("gh-fixture", "gh").unwrap();
    let repo = rt.state.github.live.as_ref().unwrap().repo.clone();
    let [one_by_one, shared] = merge_queue::read_both_ways(&repo);
    assert_eq!(shared, one_by_one);
    let found = |fact: &str| shared.iter().filter(|line| line.starts_with(fact)).count();
    assert_eq!(
        ["files", "merge base", "since", "unknown", "maintainer", "text", "marks", "report"].map(found),
        [19, 20, 10, 10, 2, 20, 20, 20]
    );
}

one!(
    a_panicking_worker_stops_the_read_and_keeps_the_queue,
    worker_panics
);

/// One worker's panic is the whole read's: the queue says so, keeps its last verdicts and reads again on a refresh.
fn worker_panics(opened: Opened) {
    fixture(Some(RULES));
    let mut rt = open(opened);
    let before = statuses(&rt);
    rt.update(|s, _| s.github.live.as_mut().unwrap().merge.read_that_panics());
    wait(&mut rt);
    assert_eq!(
        q(&rt).error.as_deref(),
        Some("The merge queue's read stopped. Refresh to try again.")
    );
    assert_eq!(statuses(&rt), before);
    tick(&mut rt);
    assert_eq!(q(&rt).error, None);
}

/// From now on each `gh` call logs its start and end to `calls`, and one whose endpoint matches the shell pattern
/// `slow` takes `secs` longer.
fn slow_gh(secs: &str, slow: &str) {
    fs::rename("gh", "gh-fixture").unwrap();
    script(
        Path::new("gh"),
        &format!(
            "#!/bin/sh
echo \"+ $6\" >> calls
case \"$6\" in {slow}) sleep {secs};; esac
code=0
./gh-fixture \"$@\" || code=$?
echo \"- $6\" >> calls
exit $code
"
        ),
    );
}

/// Each logged start (`true`) and end of a `gh` call, in order, and its endpoint.
fn gh_calls() -> Vec<(bool, String)> {
    fs::read_to_string("calls")
        .unwrap_or_default()
        .lines()
        .map(|line| {
            let (mark, endpoint) = line.split_once(' ').unwrap();
            (mark == "+", endpoint.to_owned())
        })
        .collect()
}

/// Of the calls whose endpoint is `watched`: how many, and the most at once.
fn overlap(calls: &[(bool, String)], watched: impl Fn(&str) -> bool) -> (usize, usize) {
    let (mut count, mut now, mut peak) = (0, 0, 0);
    for (start, _) in calls.iter().filter(|(_, e)| watched(e)) {
        if *start {
            count += 1;
            now += 1;
            peak = peak.max(now);
        } else {
            now -= 1;
        }
    }
    (count, peak)
}

// ---------------------------------------------------------------------------
// Personal Jev reads one pull request's files together.

/// The files [`changes`] makes, as an endpoint pattern for [`slow_gh`].
const CHANGED: &str = "*/contents/p4*";

/// Pull request `n` at `head` changes `count` files, each adding one line of its own.
fn changes(n: u32, head: &str, count: usize) {
    let files = (0..count)
        .map(|i| {
            let path = format!("p{n}/f{i}.rs");
            file_at(&path, head, &format!("a\nfile {n}/{i} at {head}\n"));
            json!({"filename": path, "status": "modified", "additions": 1, "deletions": 0,
                "patch": format!("@@ -1 +1,2 @@\n a\n+file {n}/{i} at {head}")})
        })
        .collect();
    changed_files(n, files);
}

/// GitHub lists `files` as what pull request `n` changes.
fn changed_files(n: u32, files: Vec<Value>) {
    if n == 42 {
        let mut detail = detail_42("main");
        detail["changed_files"] = json!(files.len());
        fs::write("rest/repos_test_project_pulls_42.json", detail.to_string()).unwrap();
        let mut detail: Value =
            serde_json::from_str(&fs::read_to_string("gql/PullRequest.json").unwrap()).unwrap();
        detail["data"]["repository"]["pullRequest"]["changedFiles"] = json!(files.len());
        gql("PullRequest", detail);
    }
    fs::write(
        format!("rest/repos_test_project_pulls_{n}_files_per_page_100.json"),
        json!([files]).to_string(),
    )
    .unwrap();
}

/// #42 and #43 open, both covered by Backend, #43 at `head_43`.
fn prs_42_43(head_43: &str) {
    prs(&[
        (42, pr(42, "@SHA@", "OPEN", &["backend"], "SUCCESS")),
        (43, pr(43, head_43, "OPEN", &["backend"], "SUCCESS")),
    ]);
}

/// Slice restarts: personal Jev knows only what its scores file holds.
fn restart_jev(rt: &mut Runtime<State>, jev: &Fake) {
    let base = jev.base.clone();
    rt.update(move |s, _| {
        let jev = &mut s.github.live.as_mut().unwrap().merge.work.jev;
        *jev = Default::default();
        jev.base = Some(base.clone());
        merge_queue::recompute(s);
    });
}

fn button(rt: &Runtime<State>, n: u32) -> MergeButton {
    q(rt).entry(n).unwrap().button()
}

one!(
    a_restart_reads_a_pull_requests_files_four_at_a_time_and_asks_jev_nothing,
    personal_jev_reads_together
);

/// #42 and #43 change six files each, all scored already. After a restart Slice reads the files again, at most four
/// at once, asks Jev nothing, and Merge is on.
fn personal_jev_reads_together(opened: Opened) {
    fixture(Some(RULES));
    prs_42_43("4343434");
    changes(42, "abc1234", 6);
    changes(43, "4343434", 6);
    let jev = fake(vec![Reply::Answer(|_| 0.95)]);
    let mut rt = open(opened);
    use_jev(&mut rt, &jev, true);
    personal_rules(&mut rt, vec![jev_rule(&[("makes network calls", 0.7)])]);
    assert_eq!(asked(&jev).len(), 12);
    slow_gh("0.5", CHANGED);
    let start = Instant::now();
    restart_jev(&mut rt, &jev);
    assert_ne!(button(&rt, 42), MergeButton::Ready);
    wait(&mut rt);
    let took = start.elapsed();
    let (count, peak) = overlap(&gh_calls(), |e| e.contains("/contents/p4"));
    println!("restart: Merge on after {took:.1?}, {count} file reads, peak {peak}");
    assert_eq!(asked(&jev).len(), 12, "every score is saved");
    for n in [42, 43] {
        assert_eq!(button(&rt, n), MergeButton::Ready, "#{n}");
    }
    assert_eq!(count, 12);
    assert!((2..=4).contains(&peak), "{peak} at once");
}

one!(
    personal_jev_asks_about_files_read_together_in_their_order,
    personal_jev_order
);

/// Files with added and removed lines, a rename and a slow first file: Jev is asked about the same chunks in the
/// order GitHub lists the files, added lines before removed ones, pull request by pull request.
fn personal_jev_order(opened: Opened) {
    fixture(Some(RULES));
    prs_42_43("4343434");
    changed_files(
        42,
        vec![
            json!({"filename": "p42/both.rs", "status": "modified", "additions": 1, "deletions": 1,
                "patch": "@@ -1,4 +1,4 @@\n a\n+new\n b\n-old\n c"}),
            json!({"filename": "p42/now.rs", "previous_filename": "p42/was.rs", "status": "renamed",
                "additions": 1, "deletions": 1, "patch": "@@ -1,4 +1,4 @@\n d\n+moved in\n e\n-moved out\n f"}),
            json!({"filename": "p42/last.rs", "status": "added", "additions": 1, "deletions": 0,
                "patch": "@@ -0,0 +1 @@\n+last"}),
        ],
    );
    file_at("p42/both.rs", "abc1234", "a\nnew\nb\nc\n");
    file_at("p42/both.rs", "ba5e000", "a\nb\nold\nc\n");
    file_at("p42/now.rs", "abc1234", "d\nmoved in\ne\nf\n");
    file_at("p42/was.rs", "ba5e000", "d\ne\nmoved out\nf\n");
    file_at("p42/last.rs", "abc1234", "last\n");
    changes(43, "4343434", 2);
    let jev = fake(vec![Reply::Answer(|_| 0.95)]);
    let mut rt = open(opened);
    use_jev(&mut rt, &jev, true);
    slow_gh("0.3", "*/both.rs*");
    let statements = ["makes network calls", "is tidy"];
    personal_rules(&mut rt, vec![jev_rule(&statements.map(|s| (s, 0.7)))]);
    let of_42 = [
        "a\nnew\nb\nc",
        "a\nb\nold\nc",
        "d\nmoved in\ne\nf",
        "d\ne\nmoved out\nf",
        "last",
    ];
    let of_43 = ["a\nfile 43/0 at 4343434", "a\nfile 43/1 at 4343434"];
    let expected: Vec<(String, String)> = [&of_42[..], &of_43[..]]
        .iter()
        .flat_map(|codes| {
            statements.iter().flat_map(|s| {
                codes
                    .iter()
                    .map(move |c| ((*c).to_owned(), format!("The `code` {s}")))
            })
        })
        .collect();
    assert_eq!(asked(&jev), expected);
    assert_eq!(button(&rt, 42), MergeButton::Ready);
}

one!(
    a_failed_file_read_stops_its_pull_requests_reads_and_no_other,
    personal_jev_failed_read
);

/// Only the first of #42's 20 files can be read: only the reads already handed out finish, Jev is asked nothing about
/// #42, whose step says why, and #43 is scored.
fn personal_jev_failed_read(opened: Opened) {
    fixture(Some(RULES));
    prs_42_43("4343434");
    changes(42, "abc1234", 20);
    changes(43, "4343434", 2);
    for i in 1..20 {
        let bad = format!("rest/repos_test_project_contents_p42_f{i}.rs_ref_abc1234");
        fs::remove_file(format!("{bad}.json")).unwrap();
        fs::write(format!("{bad}.err"), "gh: secondary rate limit (HTTP 403)").unwrap();
    }
    let jev = fake(vec![Reply::Answer(|_| 0.95)]);
    let mut rt = open(opened);
    use_jev(&mut rt, &jev, true);
    slow_gh("0.2", CHANGED);
    personal_rules(&mut rt, vec![jev_rule(&[("makes network calls", 0.7)])]);
    let (count, _) = overlap(&gh_calls(), |e| e.contains("/contents/p42/"));
    println!("a failed read: {count} of 20 files read");
    assert!(count <= 5, "{count} reads after an early failure");
    let why = reasons_of_steps(&rt, 42);
    assert!(why[0].contains("secondary rate limit"), "{why:?}");
    assert_ne!(button(&rt, 42), MergeButton::Ready);
    assert_eq!(button(&rt, 43), MergeButton::Ready);
    let codes: Vec<String> = asked(&jev).into_iter().map(|(code, _)| code).collect();
    assert_eq!(
        codes,
        ["a\nfile 43/0 at 4343434", "a\nfile 43/1 at 4343434"]
    );
}

one!(
    a_push_while_files_are_read_never_uses_the_old_heads_scores,
    personal_jev_push_mid_job
);

/// #43 is pushed to while a job reads its old head, whose code scores well. The new head's code scores badly: Merge
/// is never on for it.
fn personal_jev_push_mid_job(opened: Opened) {
    fixture(Some(RULES));
    prs_42_43("4343434");
    changes(42, "abc1234", 6);
    changes(43, "4343434", 6);
    let jev = fake(vec![Reply::Answer(|code| {
        if code.contains("beefbee") { 0.2 } else { 0.95 }
    })]);
    let mut rt = open(opened);
    use_jev(&mut rt, &jev, true);
    slow_gh("0.7", CHANGED);
    start_personal_rules(&mut rt, vec![jev_rule(&[("makes network calls", 0.7)])]);
    changes(43, "beefbee", 6);
    prs_42_43("beefbee");
    refresh_during_job(&mut rt);
    assert_eq!(q(&rt).entry(43).unwrap().snap.head, "beefbee");
    until_idle(&mut rt, |rt| assert_ne!(button(rt, 43), MergeButton::Ready));
    let low = "Your rule Careful: “makes network calls”: p43/f0.rs:1-2 scored 0.2, needs 0.7";
    assert_eq!(button(&rt, 43), MergeButton::Disabled(low.into()));
    assert_eq!(button(&rt, 42), MergeButton::Ready);
    assert_eq!(asked(&jev).len(), 18, "both heads of #43, and #42 once");
}

one!(
    a_new_jev_skip_while_files_are_read_drops_what_the_job_read,
    personal_jev_skip_mid_job
);

/// The review settings skip each f0.rs, which scores badly, while a job reads it: what that job read is dropped, and
/// the next one reads the other files.
fn personal_jev_skip_mid_job(opened: Opened) {
    fixture(Some(RULES));
    settings_file(None);
    prs_42_43("4343434");
    changes(42, "abc1234", 6);
    changes(43, "4343434", 6);
    let jev = fake(vec![Reply::Answer(|code| {
        if code.contains("/0 at") { 0.2 } else { 0.95 }
    })]);
    let mut rt = open(opened);
    use_jev(&mut rt, &jev, true);
    slow_gh("0.7", CHANGED);
    start_personal_rules(&mut rt, vec![jev_rule(&[("makes network calls", 0.7)])]);
    settings_file(Some("jev:\n  skip: [\"**/f0.rs\"]\n"));
    refresh_during_job(&mut rt);
    until_idle(&mut rt, |rt| {
        for n in [42, 43] {
            let why = reasons_of_steps(rt, n);
            assert!(!why.iter().any(|w| w.contains("f0.rs")), "{why:?}");
        }
    });
    for n in [42, 43] {
        assert_eq!(button(&rt, n), MergeButton::Ready, "#{n}");
        let rules::JevState::Scored(chunks) = &q(&rt).entry(n).unwrap().snap.jev[0].state else {
            panic!("#{n} isn't scored");
        };
        assert_eq!(chunks.len(), 5, "#{n} without f0.rs");
    }
    assert_eq!(asked(&jev).len(), 12, "the scores bought are kept");
}

one!(
    a_panicking_file_read_says_so_on_every_pull_request_and_re_run_works,
    personal_jev_read_panics
);

/// One file read's panic is the whole job's: both its pull requests say the check stopped, and Re-run scores each.
fn personal_jev_read_panics(opened: Opened) {
    fixture(Some(RULES));
    prs_42_43("4343434");
    changes(42, "abc1234", 2);
    changes(43, "4343434", 2);
    let jev = fake(vec![Reply::Answer(|_| 0.95)]);
    let mut rt = open(opened);
    use_jev(&mut rt, &jev, true);
    personal_rules(&mut rt, vec![jev_rule(&[("makes network calls", 0.7)])]);
    rt.update(|s, _| {
        let live = s.github.live.as_mut().unwrap();
        live.merge.work.jev.job_that_panics();
    });
    wait(&mut rt);
    let stopped = MergeButton::Disabled(
        "Your rule Careful: Jev couldn't score it. Slice's Jev check stopped. Re-run to try again.".into(),
    );
    for n in [42, 43] {
        assert_eq!(button(&rt, n), stopped, "#{n}");
    }
    for n in [42, 43] {
        rt.update(move |s, _| merge_queue::rerun_jev(s, n));
        wait(&mut rt);
        assert_eq!(button(&rt, n), MergeButton::Ready, "#{n}");
    }
}

/// Reads the queue again while a personal Jev job runs, which must outlast that read.
fn refresh_during_job(rt: &mut Runtime<State>) {
    rt.update(|s, _| merge_queue::refreshed(s));
    assert!(q(rt).reading());
    let until = Instant::now() + Duration::from_secs(60);
    while q(rt).reading() {
        assert!(Instant::now() < until, "stuck waiting for the queue read");
        std::thread::sleep(Duration::from_millis(5));
        rt.frame(0.08);
    }
    assert!(q(rt).work.jev.running(43), "the job is still running");
}

/// Waits as [`wait`] does, with `each` checked on every frame.
fn until_idle(rt: &mut Runtime<State>, each: impl Fn(&Runtime<State>)) {
    let until = Instant::now() + Duration::from_secs(60);
    while q(rt).busy() {
        assert!(Instant::now() < until, "stuck waiting for the merge queue");
        each(rt);
        std::thread::sleep(Duration::from_millis(5));
        rt.frame(0.08);
    }
    each(rt);
}

// ---------------------------------------------------------------------------
// After a merge, what GitHub was still working out is asked about once more.

/// Pull request `n` under Backend at its usual head, as GitHub says it can merge: `state` is its `mergeStateStatus`.
fn row(n: u32, state: &str) -> (u32, Value) {
    let head = match n {
        42 => "abc1234",
        43 => "4343434",
        _ => "4444444",
    };
    let mut p = pr(n, head, "OPEN", &["backend"], "SUCCESS");
    p["mergeStateStatus"] = json!(state);
    (n, p)
}

/// The snapshot reads from now on get these replies, one each, and then `gql/MergeSnapshots.json` again. Each
/// request is logged ([`snapshot_reads`]).
fn next_snapshots(replies: &[&[(u32, Value)]]) {
    let gh = fs::read_to_string("gh").unwrap();
    script(
        Path::new("gh"),
        &gh.replacen("Merged*) ", "Merged*|MergeSnapshots) ", 1),
    );
    fs::create_dir_all("gql/MergeSnapshots.next").unwrap();
    for (i, rows) in replies.iter().enumerate() {
        let snaps: serde_json::Map<String, Value> = rows
            .iter()
            .map(|(n, p)| (format!("pr{n}"), p.clone()))
            .collect();
        fs::write(
            format!("gql/MergeSnapshots.next/{i}"),
            json!({"data": {"repository": snaps}}).to_string(),
        )
        .unwrap();
    }
}

/// The pull requests each snapshot read since [`next_snapshots`] asked about, in order of number.
fn snapshot_reads() -> Vec<Vec<u32>> {
    fs::read_to_string("graphql-merged")
        .unwrap_or_default()
        .lines()
        .map(|body| {
            (42..50)
                .filter(|n| body.contains(&format!("pullRequest(number: {n})")))
                .collect()
        })
        .collect()
}

/// #42, #43 and #44 Ready on the queue, and GitHub lists only #43 and #44 from now on. `replies` answer the snapshot
/// reads that follow, first the Merge button's own of #42.
fn about_to_merge(opened: Opened, replies: &[&[(u32, Value)]]) -> Runtime<State> {
    fixture(Some(RULES));
    prs(&[row(42, "CLEAN"), row(43, "CLEAN"), row(44, "CLEAN")]);
    // When GitHub first showed #43's head: known, so it is asked once.
    fs::write(
        "rest/repos_test_project_commits_4343434_check-suites_per_page_100.json",
        json!({"check_suites": [{"created_at": "2026-12-01T09:00:00Z"}]}).to_string(),
    )
    .unwrap();
    gql(
        "ForcePushes",
        json!({"data": {"repository": {"pullRequest": {"timelineItems": {"nodes": []}}}}}),
    );
    let rt = open(opened);
    assert_eq!(q(&rt).counts().ready, 3);
    prs(&[row(43, "CLEAN"), row(44, "CLEAN")]);
    next_snapshots(replies);
    rt
}

/// Runs until `done`.
fn until(rt: &mut Runtime<State>, done: impl Fn(&Runtime<State>) -> bool) {
    let until = Instant::now() + Duration::from_secs(60);
    while !done(rt) {
        assert!(Instant::now() < until, "stuck waiting for the merge queue");
        std::thread::sleep(Duration::from_millis(5));
        rt.frame(0.001);
    }
}

fn settle_after(ms: u64) {
    merge_queue::SETTLE_MS.store(ms, std::sync::atomic::Ordering::Relaxed);
}

/// Merges #42, after which GitHub is working out #43, and gives how #43 ends up when the second ask gets `second`.
/// Only #43 is asked about again, once, and nothing else is read for it.
fn second_ask(opened: Opened, second: (u32, Value)) -> Runtime<State> {
    let mut rt = about_to_merge(
        opened,
        &[
            &[row(42, "CLEAN")],
            &[row(43, "UNKNOWN"), row(44, "CLEAN")],
            &[second],
        ],
    );
    rt.update(|s, _| merge_queue::merge(s, 42));
    until(&mut rt, |rt| q(rt).settling());
    // What GitHub had settled shows before the second ask.
    assert_eq!(statuses(&rt), [(43, Status::Waiting), (44, Status::Ready)]);
    assert!(!q(&rt).loading);
    let calls = || fs::read_to_string("fixture-calls").unwrap().lines().count();
    let before = calls();
    wait(&mut rt);
    assert!(calls() <= before + 1, "one request at most");
    assert_eq!(snapshot_reads(), [vec![42], vec![43, 44], vec![43]]);
    assert_eq!(q(&rt).error, None);
    assert_eq!(q(&rt).entry(44).unwrap().status(), Status::Ready);
    rt
}

one!(
    after_a_merge_a_pull_request_github_was_still_checking_turns_ready_without_a_refresh,
    settles_after_merge
);

fn settles_after_merge(opened: Opened) {
    let rt = second_ask(opened, row(43, "CLEAN"));
    assert_eq!(button(&rt, 43), MergeButton::Ready);
    let snap = &q(&rt).entry(43).unwrap().snap;
    assert_eq!(snap.files.as_ref().unwrap()[0].path, "test.rs");
    assert_eq!(snap.viewer.as_ref().unwrap().unread_files, Some(1));
}

one!(
    a_pull_request_github_never_settles_is_asked_about_once_more_and_no_refresh_asks_twice,
    never_settles
);

fn never_settles(opened: Opened) {
    let mut rt = second_ask(opened, row(43, "UNKNOWN"));
    assert_eq!(statuses(&rt)[0], (43, Status::Waiting));
    prs(&[row(43, "UNKNOWN"), row(44, "CLEAN")]);
    tick(&mut rt);
    tick(&mut rt);
    assert_eq!(snapshot_reads()[3..], [[43, 44], [43, 44]]);
}

one!(
    a_second_ask_that_finds_conflicts_blocks,
    settles_to_conflicts
);

fn settles_to_conflicts(opened: Opened) {
    let rt = second_ask(opened, row(43, "DIRTY"));
    assert_eq!(statuses(&rt)[0], (43, Status::Blocked));
}

one!(
    a_second_ask_about_another_head_is_dropped,
    settles_on_another_head
);

fn settles_on_another_head(opened: Opened) {
    let moved = pr(43, "9999999", "OPEN", &["backend"], "SUCCESS");
    let rt = second_ask(opened, (43, moved));
    assert_eq!(statuses(&rt)[0], (43, Status::Waiting));
    assert_eq!(q(&rt).entry(43).unwrap().snap.head, "4343434");
}

one!(
    a_second_ask_after_the_base_moved_is_dropped,
    settles_on_another_base
);

fn settles_on_another_base(opened: Opened) {
    let (n, moved) = row(43, "CLEAN");
    let rt = second_ask(opened, (n, on_base(moved, "ba5e222")));
    assert_eq!(statuses(&rt)[0], (43, Status::Waiting));
}

one!(
    a_second_ask_after_a_retarget_is_dropped,
    settles_after_retarget
);

fn settles_after_retarget(opened: Opened) {
    let (n, mut moved) = row(43, "CLEAN");
    moved["baseRefName"] = json!("release");
    let rt = second_ask(opened, (n, moved));
    assert_eq!(statuses(&rt)[0], (43, Status::Waiting));
    assert_eq!(q(&rt).entry(43).unwrap().snap.base, "main");
}

one!(a_failed_second_ask_changes_nothing, second_ask_fails);

/// The rows and the page stay as they were, and the next refresh is an ordinary one.
fn second_ask_fails(opened: Opened) {
    let mut rt = about_to_merge(
        opened,
        &[&[row(42, "CLEAN")], &[row(43, "UNKNOWN"), row(44, "CLEAN")]],
    );
    fs::write(
        "gql/MergeSnapshots.next/2",
        r#"{"errors": [{"message": "Something went wrong"}]}"#,
    )
    .unwrap();
    assert_eq!(merge(&mut rt, 42), MergeState::Merged);
    assert_eq!(q(&rt).error, None);
    assert_eq!(statuses(&rt), [(43, Status::Waiting), (44, Status::Ready)]);
    prs(&[row(43, "UNKNOWN"), row(44, "CLEAN")]);
    tick(&mut rt);
    assert_eq!(snapshot_reads()[2..], [vec![43], vec![43, 44]]);
}

one!(
    the_second_ask_waits_for_a_good_read_when_the_one_after_the_merge_fails,
    read_after_merge_fails
);

/// The next good read asks again, once: the merge's second ask is neither lost nor kept.
fn read_after_merge_fails(opened: Opened) {
    let mut rt = about_to_merge(opened, &[&[row(42, "CLEAN")]]);
    let numbers = "gql/MergeQueueNumbers.json";
    let good = fs::read_to_string(numbers).unwrap();
    fs::write(
        numbers,
        r#"{"errors": [{"message": "Something went wrong"}]}"#,
    )
    .unwrap();
    assert_eq!(merge(&mut rt, 42), MergeState::Merged);
    assert!(q(&rt).error.is_some());
    assert_eq!(snapshot_reads(), [[42]]);
    fs::write(numbers, good).unwrap();
    prs(&[row(43, "UNKNOWN"), row(44, "CLEAN")]);
    tick(&mut rt);
    assert_eq!(q(&rt).error, None);
    assert_eq!(snapshot_reads()[1..], [vec![43, 44], vec![43]]);
    tick(&mut rt);
    assert_eq!(snapshot_reads()[3..], [[43, 44]], "an ordinary refresh");
}

one!(
    a_merge_while_the_queue_is_being_read_still_gets_its_second_ask,
    merge_during_read
);

/// The read that was running started before the merge, so it doesn't use up the second ask: the one after it does.
fn merge_during_read(opened: Opened) {
    let unsettled = [row(43, "UNKNOWN"), row(44, "CLEAN")];
    let mut rt = about_to_merge(
        opened,
        &[
            &[row(42, "CLEAN")],
            &unsettled,
            &unsettled,
            &[row(43, "CLEAN")],
        ],
    );
    fs::write("hold-MergeQueueNumbers", "").unwrap();
    rt.update(|s, _| {
        merge_queue::refreshed(s);
        merge_queue::merge(s, 42);
    });
    until(&mut rt, |rt| {
        q(rt).merging.as_ref().unwrap().state == MergeState::Merged
    });
    assert!(q(&rt).reading());
    fs::remove_file("hold-MergeQueueNumbers").unwrap();
    wait(&mut rt);
    assert_eq!(
        snapshot_reads(),
        [vec![42], vec![43, 44], vec![43, 44], vec![43]]
    );
    assert_eq!(statuses(&rt), [(43, Status::Ready), (44, Status::Ready)]);
}

one!(
    refresh_during_the_wait_reads_at_once_and_keeps_the_second_ask,
    refresh_during_wait
);

fn refresh_during_wait(opened: Opened) {
    let unsettled = [row(43, "UNKNOWN"), row(44, "CLEAN")];
    let mut rt = about_to_merge(
        opened,
        &[
            &[row(42, "CLEAN")],
            &unsettled,
            &unsettled,
            &[row(43, "CLEAN")],
        ],
    );
    // Longer than `wait` allows.
    settle_after(600_000);
    rt.update(|s, _| merge_queue::merge(s, 42));
    until(&mut rt, |rt| q(rt).settling());
    settle_after(50);
    rt.update(|s, _| merge_queue::refreshed(s));
    assert!(q(&rt).reading() && !q(&rt).settling());
    wait(&mut rt);
    assert_eq!(
        snapshot_reads(),
        [vec![42], vec![43, 44], vec![43, 44], vec![43]]
    );
    assert_eq!(statuses(&rt), [(43, Status::Ready), (44, Status::Ready)]);
}

one!(
    disconnecting_ends_the_wait_and_the_second_ask,
    disconnect_during_wait
);

/// Disconnecting works at once and nothing more is asked; connecting again starts with an ordinary read.
fn disconnect_during_wait(opened: Opened) {
    let unsettled = [row(43, "UNKNOWN"), row(44, "CLEAN")];
    let mut rt = about_to_merge(opened, &[&[row(42, "CLEAN")], &unsettled]);
    settle_after(500);
    rt.update(|s, _| merge_queue::merge(s, 42));
    until(&mut rt, |rt| q(rt).settling());
    rt.click("prs/disconnect");
    assert!(rt.state.github.live.is_none());
    std::thread::sleep(Duration::from_millis(800));
    assert_eq!(snapshot_reads(), [vec![42], vec![43, 44]]);
    prs(&[row(42, "CLEAN"), row(43, "UNKNOWN"), row(44, "CLEAN")]);
    settle_after(50);
    connect(&mut rt);
    wait(&mut rt);
    assert_eq!(snapshot_reads()[2..], [[42, 43, 44]]);
}

one!(
    a_second_ask_is_judged_on_the_merge_apps_newest_report,
    settles_with_new_report
);

/// The App wrote a new report between the two asks: the old report's passing score can't turn Merge on beside
/// GitHub's new answer.
fn settles_with_new_report(opened: Opened) {
    fixture(Some(JEV_RULES));
    let run = |state: &str, id: u32, score: f64| {
        let (n, p) = row(43, state);
        let mut p = with_app_run(p, "slice-merge-kk", &report("4343434", score, None));
        let nodes =
            &mut p["commits"]["nodes"][0]["commit"]["statusCheckRollup"]["contexts"]["nodes"];
        nodes[1]["databaseId"] = json!(id);
        fs::rename(
            "rest/repos_test_project_check-runs_777.json",
            format!("rest/repos_test_project_check-runs_{id}.json"),
        )
        .unwrap();
        (n, p)
    };
    let (first, second) = (run("UNKNOWN", 801, 0.95), run("CLEAN", 802, 0.2));
    let p = with_app_run(
        row(42, "CLEAN").1,
        "slice-merge-kk",
        &report("abc1234", 0.95, None),
    );
    prs(&[(42, p.clone())]);
    let mut rt = open(opened);
    assert_eq!(button(&rt, 42), MergeButton::Ready);
    prs(std::slice::from_ref(&second));
    next_snapshots(&[&[(42, p)], &[first], &[second]]);
    assert_eq!(merge(&mut rt, 42), MergeState::Merged);
    assert_eq!(snapshot_reads(), [[42], [43], [43]]);
    let entry = q(&rt).entry(43).unwrap();
    assert_eq!(entry.snap.mergeable, rules::Mergeable::Clean);
    assert_eq!(entry.status(), Status::Blocked, "{:?}", reasons(&rt, 43));
}
