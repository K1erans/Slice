//! Review memory through the real lifecycle: what a reviewer did on a real guide comes back
//! after a restart (a new runtime over the same reviews folder, or the connected inbox
//! reconnected), and on a new revision unchanged work is kept, changed chapters are flagged
//! and last round's comments come back classified. Local changes and a branch run against a
//! fixture repository and the fake `claude`; the connected pull request through the inbox's
//! fixture `gh`. Mounted under `tests::github_inbox` for that rig.
use super::*;
use crate::guide::{CarryStatus, PostMark, ReviewAction, ReviewTarget, Side};
use crate::local::tests::{open_local, settle as local_settle};
use crate::tests::guide_engine::{Fake, phase_is};
use crate::views::review::chapters::{self, Draft};
use crate::views::review::frame::{self, LeftTab, Stop};
use crate::views::review::job::{self, Phase};
use crate::views::review::{deep_read, dialogs, memory};
use slice_core::fixture::Repo;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};

static ID: AtomicUsize = AtomicUsize::new(0);

/// A reviews folder of its own, deleted on drop.
struct Dir(PathBuf);

impl Dir {
    fn new() -> Self {
        let d = env::temp_dir().join(format!(
            "slice-guide-memory-{}-{}",
            std::process::id(),
            ID.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&d).unwrap();
        Self(d)
    }

    fn records(&self) -> Vec<PathBuf> {
        let mut out: Vec<PathBuf> = fs::read_dir(&self.0)
            .map(|d| d.flatten().map(|e| e.path()).collect())
            .unwrap_or_default();
        out.sort();
        out
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Two two-way chapters, one per file; the first asks one check.
fn two_chapters(first: &str, second: &str, unplaced: &[&str]) -> Value {
    let chapter = |title: &str, file: &str, checks: Value| {
        json!({
            "title": title,
            "overview": "What it does.",
            "diffs": [{"file": file, "summary": "Changed."}],
            "door": {"kind": "two-way", "reason": "Easy to undo.", "blastRadius": "Small.", "ramifications": "None."},
            "deepRead": {
                "pseudocode": "", "callStack": [], "checks": checks, "prompts": [],
                "evidence": {"before": "", "after": "", "proof": ""},
            },
        })
    };
    let check = json!([{
        "kind": "behaviour", "question": "  What does it call now?  ", "options": ["retry", "nothing"],
        "answer": 0, "explanation": "It retries.", "refs": [], "decision": 0,
    }]);
    json!({
        "title": "Retry and log",
        "intent": "Retries, and logs it.",
        "unplacedFiles": unplaced,
        "sections": [
            chapter("The retry itself", first, check),
            chapter("The logging", second, json!([])),
        ],
    })
}

/// `guide` with its second chapter a one-way door with a call stack: its card has two acts.
fn one_way_second(mut guide: Value) -> Value {
    let second = &mut guide["sections"][1];
    second["door"]["kind"] = json!("one-way");
    second["deepRead"]["callStack"] =
        json!([{"fn": "log", "file": "lib.rs", "line": 1, "note": ""}]);
    guide
}

fn wait_for(rt: &mut Runtime<State>, what: &str, done: impl Fn(&State) -> bool) {
    let until = Instant::now() + Duration::from_secs(60);
    while !done(&rt.state) {
        assert!(Instant::now() < until, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(10));
        rt.frame(0.05);
    }
    for _ in 0..4 {
        rt.frame(0.05);
    }
}

/// Frames past the memory's quiet second: what changed is written.
fn quiet(rt: &mut Runtime<State>) {
    for _ in 0..30 {
        rt.frame(0.05);
    }
}

fn review(rt: &Runtime<State>) -> &crate::guide::Review {
    rt.state.review.as_ref().expect("a review")
}

/// A comment on lines `start..=end` of `file`, through the line composer.
fn comment(rt: &mut Runtime<State>, file: &str, start: u32, end: u32, text: &str) {
    rt.update(|s, _| {
        s.review_ui.chapters.draft = Some(Draft {
            file: file.into(),
            side: Side::Additions,
            start,
            end,
            editing: None,
        });
        s.review_ui.chapters.draft_text = rune::TextEdit::new(text);
        chapters::lines::save_draft(s);
    });
}

fn texts_shown(rt: &Runtime<State>, label: &str) -> usize {
    rt.elements()
        .iter()
        .filter(|e| !e.exiting && e.text.as_deref() == Some(label))
        .count()
}

/// The local runtime over `repo` with the fake harness and the reviews folder `dir`.
fn local(repo: &Repo, fake: &Fake, dir: &Dir) -> Runtime<State> {
    let mut rt = open_local(repo);
    rt.state.review_ui.engine = Some(fake.engine());
    rt.state.review_ui.memory_dir = Some(dir.0.clone());
    rt
}

fn open_ready(rt: &mut Runtime<State>, target: ReviewTarget) {
    rt.update(|s, tx| job::open(s, target, tx));
    wait_for(rt, "the guide or its card", |s| {
        phase_is(s, |p| matches!(p, Phase::Idle(_) | Phase::Ready(_)))
    });
    if phase_is(&rt.state, |p| matches!(p, Phase::Idle(_))) {
        rt.update(job::generate);
        wait_for(rt, "the guide", job::ready_shown);
    }
}

const A_BASE: &str = "fn a() {}\n";
const A_EDIT: &str = "fn a() {\n    let tries = 2;\n    retry(tries);\n}\n";
const B_EDIT: &str = "fn b() {\n    log(\"b\");\n}\n";

/// a.rs and b.rs committed, then both edited.
fn edited_repo() -> Repo {
    let repo = Repo::new();
    fs::write(repo.root.join("a.rs"), A_BASE).unwrap();
    fs::write(repo.root.join("b.rs"), "fn b() {}\n").unwrap();
    repo.git(&["add", "."]);
    repo.git(&["commit", "-m", "base"]);
    fs::write(repo.root.join("a.rs"), A_EDIT).unwrap();
    fs::write(repo.root.join("b.rs"), B_EDIT).unwrap();
    repo
}

#[test]
fn local_changes_come_back_after_a_restart_and_flag_what_changed() {
    let repo = edited_repo();
    let fake = Fake::new(&one_way_second(two_chapters("a.rs", "b.rs", &[])));
    let dir = Dir::new();

    // First run: tick both chapters, answer the check, comment, move to chapter 2.
    let mut rt = local(&repo, &fake, &dir);
    open_ready(&mut rt, ReviewTarget::LocalChanges);
    assert_eq!(fake.runs(), 1);
    rt.update(|s, _| {
        chapters::set_reviewed(s, 0, true);
        chapters::set_reviewed(s, 1, true);
        deep_read::answer_check(s, 0, 0, 1);
    });
    comment(&mut rt, "a.rs", 3, 3, "Why two tries?");
    comment(&mut rt, "b.rs", 2, 2, "Log the error too.");
    rt.update(|s, _| frame::go(s, Stop::Card(1), 1));
    assert!(
        dir.records().is_empty(),
        "written once it is quiet, not at once"
    );
    quiet(&mut rt);
    assert_eq!(dir.records().len(), 1, "one record for these local changes");
    drop(rt);

    // A new runtime over the same folder: everything is back, from the cached guide.
    let mut rt = local(&repo, &fake, &dir);
    open_ready(&mut rt, ReviewTarget::LocalChanges);
    assert_eq!(fake.runs(), 1, "no second run");
    let r = review(&rt);
    assert_eq!(r.reviewed, [true, true]);
    assert_eq!(r.check_answers.get(&0), Some(&vec![Some(1)]));
    let comments: Vec<(&str, u32, &str)> = r
        .line_comments
        .iter()
        .map(|c| (c.file.as_str(), c.start, c.text.as_str()))
        .collect();
    assert_eq!(
        comments,
        [
            ("a.rs", 3, "Why two tries?"),
            ("b.rs", 2, "Log the error too.")
        ]
    );
    assert!(r.changed.is_empty() && r.carry_over.is_empty());
    assert_eq!(
        frame::current(&rt.state),
        (Stop::Card(1), 1),
        "the card and the act the reader was on"
    );
    assert!(rt.find("review/out-of-date").is_none());

    // Chapter 1's file changes under the commented line: the guide stays, over the new patch.
    fs::write(
        repo.root.join("a.rs"),
        "fn a() {\n    let tries = 2;\n    retry_with_backoff(tries);\n}\n",
    )
    .unwrap();
    rt.update(crate::local::refresh);
    local_settle(&mut rt);
    wait_for(&mut rt, "the change read again", |s| {
        s.review.as_ref().is_some_and(|r| !r.changed.is_empty())
    });
    let r = review(&rt);
    assert_eq!(
        r.changed.iter().copied().collect::<Vec<_>>(),
        [0],
        "chapter 1 is flagged"
    );
    assert_eq!(
        r.reviewed,
        [false, true],
        "its tick is cleared, chapter 2 keeps its own"
    );
    assert_eq!(
        r.check_answers.get(&0),
        Some(&vec![Some(1)]),
        "the same question keeps its answer"
    );
    assert!(
        r.files
            .iter()
            .any(|f| f.unified.contains("retry_with_backoff")),
        "the frame reads the new patch"
    );
    assert_eq!(
        r.line_comments.len(),
        1,
        "the unchanged line keeps its comment"
    );
    assert_eq!(r.line_comments[0].file, "b.rs");
    let unsent: Vec<_> = r.carry_over.iter().filter(|e| e.never_sent).collect();
    assert_eq!(unsent.len(), 1);
    assert_eq!(unsent[0].status, CarryStatus::Changed);
    assert_eq!(unsent[0].text, "Why two tries?");
    assert_eq!(fake.runs(), 1, "the earlier guide is reused, nothing runs");
    assert!(
        rt.find("review/out-of-date/regenerate").is_some(),
        "written for the earlier revision: it says so, with Regenerate"
    );
    assert_eq!(
        frame::current(&rt.state),
        (Stop::Card(1), 1),
        "still on chapter 2, on the same act"
    );
    rt.update(|s, _| frame::go(s, Stop::Card(0), 0));
    for _ in 0..4 {
        rt.frame(0.05);
    }
    assert!(
        rt.find("review/card/0/changed").is_some(),
        "the card says so"
    );
    rt.update(|s, _| frame::show_tab(s, LeftTab::LastReview));
    for _ in 0..4 {
        rt.frame(0.05);
    }
    assert!(
        texts_shown(&rt, "Never sent") >= 1,
        "on the Last review tab"
    );

    // The flag survives a restart; leaving the card after reading it clears it.
    quiet(&mut rt);
    drop(rt);
    let mut rt = local(&repo, &fake, &dir);
    open_ready(&mut rt, ReviewTarget::LocalChanges);
    assert_eq!(fake.runs(), 1);
    let r = review(&rt);
    assert_eq!(
        r.changed.iter().copied().collect::<Vec<_>>(),
        [0],
        "still flagged"
    );
    assert_eq!(r.reviewed, [false, true]);
    assert_eq!(frame::current(&rt.state), (Stop::Card(0), 0));
    rt.update(|s, _| frame::go(s, Stop::Card(1), 0));
    for _ in 0..4 {
        rt.frame(0.05);
    }
    assert!(review(&rt).changed.is_empty(), "read again");

    // Ticking it again, and a restart remembers both.
    rt.update(|s, _| chapters::set_reviewed(s, 0, true));
    quiet(&mut rt);
    drop(rt);
    let mut rt = local(&repo, &fake, &dir);
    open_ready(&mut rt, ReviewTarget::LocalChanges);
    let r = review(&rt);
    assert_eq!(r.reviewed, [true, true]);
    assert!(r.changed.is_empty());
    assert_eq!(
        r.carry_over.len(),
        1,
        "the unsent comment is still there to decide"
    );
    assert_eq!(fake.runs(), 1);
}

#[test]
fn a_sent_local_review_is_carried_over_and_still_applies_keeps_its_id() {
    let repo = edited_repo();
    let fake = Fake::new(&two_chapters("a.rs", "b.rs", &[]));
    let dir = Dir::new();
    let mut rt = local(&repo, &fake, &dir);
    open_ready(&mut rt, ReviewTarget::LocalChanges);
    comment(&mut rt, "a.rs", 3, 3, "Why two tries?");
    comment(&mut rt, "b.rs", 2, 2, "Log the error too.");
    let ids: Vec<u64> = review(&rt).line_comments.iter().map(|c| c.id).collect();
    // Send feedback prints it: that is the last round.
    click_send_feedback(&mut rt);
    drop(rt);

    // A line away from both comments changes.
    fs::write(
        repo.root.join("a.rs"),
        "pub fn a() {\n    let tries = 2;\n    retry(tries);\n}\n",
    )
    .unwrap();
    let mut rt = local(&repo, &fake, &dir);
    open_ready(&mut rt, ReviewTarget::LocalChanges);
    let r = review(&rt);
    let statuses: Vec<(u64, CarryStatus, bool)> = r
        .carry_over
        .iter()
        .map(|e| (e.id, e.status, e.never_sent))
        .collect();
    assert_eq!(
        statuses,
        [
            (ids[0], CarryStatus::Same, false),
            (ids[1], CarryStatus::Same, false)
        ],
        "both lines read as they did: code unchanged"
    );
    assert!(r.line_comments.is_empty(), "sent ones wait to be decided");
    assert!(!r.round_at.is_empty(), "when it was sent");
    rt.update(|s, _| memory::keep(s, ids[0]));
    let r = review(&rt);
    assert_eq!(r.line_comments.len(), 1);
    assert_eq!(
        r.line_comments[0].id, ids[0],
        "Still applies keeps the original id"
    );
    // A new comment never takes a carried-over id.
    comment(&mut rt, "b.rs", 1, 1, "New one");
    let r = review(&rt);
    let new = r
        .line_comments
        .iter()
        .find(|c| c.text == "New one")
        .unwrap();
    assert!(!ids.contains(&new.id));
    quiet(&mut rt);
    drop(rt);

    // The decision is remembered.
    let mut rt = local(&repo, &fake, &dir);
    open_ready(&mut rt, ReviewTarget::LocalChanges);
    let r = review(&rt);
    let kept = r.carry_over.iter().find(|e| e.id == ids[0]).unwrap();
    assert_eq!(kept.decision, crate::guide::CarryDecision::Kept);
    assert!(r.line_comments.iter().any(|c| c.id == ids[0]));
    assert!(r.line_comments.iter().any(|c| c.text == "New one"));
}

/// "Send feedback" on a local guide (the header's button prints the review).
fn click_send_feedback(rt: &mut Runtime<State>) {
    rt.update(|s, _| s.route = Route::Review);
    for _ in 0..4 {
        rt.frame(0.05);
    }
    assert!(
        rt.find("review/send-feedback").is_some(),
        "missing Send feedback"
    );
    rt.click("review/send-feedback");
    for _ in 0..4 {
        rt.frame(0.05);
    }
    assert!(matches!(
        review(rt).submitted,
        Some(crate::guide::Submitted::Printed { .. })
    ));
}

#[test]
fn a_branch_review_comes_back_after_a_restart() {
    let repo = Repo::new();
    fs::write(repo.root.join("base.rs"), "fn base() {}\n").unwrap();
    repo.git(&["add", "."]);
    repo.git(&["commit", "-m", "base"]);
    repo.git(&["switch", "-c", "topic"]);
    fs::write(repo.root.join("a.rs"), A_EDIT).unwrap();
    fs::write(repo.root.join("b.rs"), B_EDIT).unwrap();
    repo.git(&["add", "."]);
    repo.git(&["commit", "-m", "a and b"]);
    let fake = Fake::new(&one_way_second(two_chapters("a.rs", "b.rs", &[])));
    let dir = Dir::new();
    let mut rt = local(&repo, &fake, &dir);
    open_ready(&mut rt, ReviewTarget::Branch);
    rt.update(|s, _| {
        chapters::set_reviewed(s, 1, true);
        frame::go(s, Stop::Card(1), 1);
    });
    comment(&mut rt, "a.rs", 2, 2, "Name the constant.");
    // Back writes it at once.
    rt.update(|s, _| job::back(s));
    assert_eq!(dir.records().len(), 1);
    drop(rt);

    let mut rt = local(&repo, &fake, &dir);
    open_ready(&mut rt, ReviewTarget::Branch);
    assert_eq!(fake.runs(), 1);
    let r = review(&rt);
    assert_eq!(r.reviewed, [false, true]);
    assert_eq!(r.line_comments.len(), 1);
    assert_eq!(frame::current(&rt.state), (Stop::Card(1), 1));
}

/// A save that fails (a full disk) is not taken for saved: once storage is back, quitting
/// writes what was done before the failure, and so does the next try without quitting.
#[test]
fn a_failed_save_is_written_once_storage_is_back() {
    let repo = edited_repo();
    let fake = Fake::new(&two_chapters("a.rs", "b.rs", &[]));
    let dir = Dir::new();
    let mut rt = local(&repo, &fake, &dir);
    open_ready(&mut rt, ReviewTarget::LocalChanges);
    quiet(&mut rt);
    // A file stands where the reviews folder's parent should be: nothing can be written.
    let blocked = dir.0.join("blocked");
    fs::write(&blocked, "").unwrap();
    let saved_lines = |dir: &Dir| -> Vec<String> {
        let record = dir
            .records()
            .into_iter()
            .find(|p| p.extension().is_some_and(|e| e == "json"))
            .expect("a record");
        let saved: Value = serde_json::from_slice(&fs::read(record).unwrap()).unwrap();
        saved["memory"]["comments"]["lines"]
            .as_array()
            .map(|a| {
                a.iter()
                    .map(|l| l["comment"]["text"].as_str().unwrap_or_default().to_owned())
                    .collect()
            })
            .unwrap_or_default()
    };
    let failed = |rt: &Runtime<State>| {
        rt.state
            .toasts
            .iter()
            .filter(|t| t.is_error && t.message.starts_with("Could not save review progress."))
            .count()
    };

    rt.state.review_ui.memory_dir = Some(blocked.join("reviews"));
    comment(&mut rt, "a.rs", 2, 3, "Two tries is arbitrary.");
    quiet(&mut rt);
    for _ in 0..20 {
        rt.frame(0.05);
    }
    assert_eq!(failed(&rt), 1, "said once, not every second");
    // Storage is back, and the reviewer quits without touching the review.
    rt.state.review_ui.memory_dir = Some(dir.0.clone());
    rt.update(|s, _| job::remember::flush(s));
    assert_eq!(saved_lines(&dir), ["Two tries is arbitrary."]);

    // Fails again, then storage comes back while the review stays open: tried again.
    rt.state.review_ui.memory_dir = Some(blocked.join("reviews"));
    comment(&mut rt, "a.rs", 1, 1, "Name the retry.");
    quiet(&mut rt);
    rt.state.review_ui.memory_dir = Some(dir.0.clone());
    for _ in 0..140 {
        rt.frame(0.05);
    }
    assert_eq!(saved_lines(&dir).len(), 2, "written on the next try");
}

#[test]
fn an_unreadable_memory_is_set_aside_and_the_review_starts_clean() {
    let repo = edited_repo();
    let fake = Fake::new(&two_chapters("a.rs", "b.rs", &[]));
    let dir = Dir::new();
    let mut rt = local(&repo, &fake, &dir);
    open_ready(&mut rt, ReviewTarget::LocalChanges);
    rt.update(|s, _| chapters::set_reviewed(s, 0, true));
    quiet(&mut rt);
    drop(rt);
    let record = dir.records().pop().unwrap();
    fs::write(&record, "\u{0}not json").unwrap();

    let mut rt = local(&repo, &fake, &dir);
    open_ready(&mut rt, ReviewTarget::LocalChanges);
    assert_eq!(review(&rt).reviewed, [false, false], "starts clean");
    assert!(
        rt.state
            .toasts
            .iter()
            .any(|t| t.is_error && t.message.starts_with("Could not restore review.")),
        "one plain sentence says so: {:?}",
        rt.state
            .toasts
            .iter()
            .map(|t| &t.message)
            .collect::<Vec<_>>()
    );
    assert!(record.with_extension("json.bad").exists(), "set aside");
    // And what is done next is saved again.
    rt.update(|s, _| chapters::set_reviewed(s, 1, true));
    quiet(&mut rt);
    let saved: Value = serde_json::from_slice(&fs::read(&record).unwrap()).unwrap();
    assert_eq!(saved["memory"]["chapters"][1]["reviewed"], true);
}

/// A record whose `memory` a newer Slice wrote (a decision this one doesn't know): the
/// guide starts fresh and says so once, the saved memory stays as it was until the reviewer
/// changes the review, and the rest of the record is never set aside.
#[test]
fn a_newer_memory_stays_as_written_until_the_review_changes() {
    let repo = edited_repo();
    let fake = Fake::new(&two_chapters("a.rs", "b.rs", &[]));
    let dir = Dir::new();
    let mut rt = local(&repo, &fake, &dir);
    open_ready(&mut rt, ReviewTarget::LocalChanges);
    rt.update(|s, _| chapters::set_reviewed(s, 0, true));
    quiet(&mut rt);
    drop(rt);
    let record = dir.records().pop().unwrap();
    let newer = json!({"stop": 1, "decisions": {"7": "Snoozed"}, "later": [1, 2]});
    fs::write(
        &record,
        json!({"someday": true, "memory": newer}).to_string(),
    )
    .unwrap();

    let mut rt = local(&repo, &fake, &dir);
    open_ready(&mut rt, ReviewTarget::LocalChanges);
    run(&mut rt, 0.1);
    assert_eq!(review(&rt).reviewed, [false, false], "starts fresh");
    let errors: Vec<&String> = rt
        .state
        .toasts
        .iter()
        .filter(|t| t.is_error)
        .map(|t| &t.message)
        .collect();
    assert_eq!(
        errors,
        ["Your saved progress on this guide couldn't be read, so it starts fresh."]
    );
    // Nothing changed: leaving writes nothing over it.
    quiet(&mut rt);
    rt.update(|s, _| job::back(s));
    let saved = || -> Value { serde_json::from_slice(&fs::read(&record).unwrap()).unwrap() };
    assert_eq!(saved()["memory"], newer, "written back as it was");
    assert!(
        !record.with_extension("json.bad").exists(),
        "never set aside"
    );

    // A change replaces it; the rest of the record stays.
    open_ready(&mut rt, ReviewTarget::LocalChanges);
    rt.update(|s, _| chapters::set_reviewed(s, 1, true));
    quiet(&mut rt);
    let saved = saved();
    assert_eq!(saved["memory"]["chapters"][1]["reviewed"], true);
    assert_eq!(
        saved["memory"]["decisions"].get("7"),
        None,
        "the unread one is replaced"
    );
    assert_eq!(saved["someday"], true);
}

// ---------------------------------------------------------------------------
// A connected pull request

#[test]
fn a_connected_pr_remembers_its_review_and_carries_it_over_to_a_new_head() {
    variant(
        module_path!(),
        "a_connected_pr_remembers_its_review_and_carries_it_over_to_a_new_head",
        false,
        pr_memory,
    );
}

#[test]
fn a_record_from_before_memory_still_opens_with_its_notes_and_viewed_marks() {
    variant(
        module_path!(),
        "a_record_from_before_memory_still_opens_with_its_notes_and_viewed_marks",
        false,
        old_record,
    );
}

const TEST_ABC: &str = "@@ -0,0 +1,10 @@\n+fn total(items: &[u32]) -> u32 {\n+    let sum = items.iter().sum();\n+    log_total(sum);\n+    check(sum);\n+    let doubled = sum * 2;\n+    store(doubled);\n+    notify();\n+    let rate = 0.15;\n+    apply(rate);\n+}";
/// Two lines in above `doubled`, `rate` rewritten.
const TEST_DEF: &str = "@@ -0,0 +1,12 @@\n+fn total(items: &[u32]) -> u32 {\n+    let sum = items.iter().sum();\n+    log_total(sum);\n+    check(sum);\n+    trace(sum);\n+    audit(sum);\n+    let doubled = sum * 2;\n+    store(doubled);\n+    notify();\n+    let rate = config::rate();\n+    apply(rate);\n+}";
const KEPT: &str = "@@ -0,0 +1,2 @@\n+fn kept() {}\n+// unchanged";
const HELP: &str = "@@ -0,0 +1,2 @@\n+fn help() {}\n+// leaves";

/// The PR's files as the REST fixture answers them.
fn pr_files(files: &[(&str, &str)]) {
    let list: Vec<Value> = files
        .iter()
        .map(|(f, p)| json!({"filename": f, "patch": p}))
        .collect();
    // The detail says how many files there are: a shorter list reads as incomplete.
    let mut detail = detail_reply();
    detail["data"]["repository"]["pullRequest"]["changedFiles"] = json!(files.len());
    gql("PullRequest", detail);
    fs::create_dir_all("rest").unwrap();
    fs::write(
        "rest/repos_test_project_pulls_42_files_per_page_100.json",
        json!([list]).to_string(),
    )
    .unwrap();
}

fn reconnect(rt: &mut Runtime<State>) {
    rt.update(|s, _| {
        s.review_ui.real = None;
        s.review = None;
        s.route = Route::PullRequests(crate::state::PrFilter::All);
    });
    run(rt, 0.1);
    rt.click("prs/disconnect");
    settle(rt);
    assert!(rt.state.github.live.is_none());
    connect(rt);
}

fn open_pr_guide(rt: &mut Runtime<State>) {
    rt.update(|s, tx| job::open(s, ReviewTarget::PullRequest(42), tx));
    wait_for(rt, "the guide or its card", |s| {
        phase_is(s, |p| matches!(p, Phase::Idle(_) | Phase::Ready(_)))
    });
    if phase_is(&rt.state, |p| matches!(p, Phase::Idle(_))) {
        rt.update(job::generate);
        wait_for(rt, "the guide", job::ready_shown);
    }
    settle(rt);
}

/// The last review POSTed to the fixture: its inline comments' bodies.
fn last_review_comments() -> Vec<String> {
    let sent: Value = serde_json::from_str(&fs::read_to_string("last-body").unwrap()).unwrap();
    sent["comments"]
        .as_array()
        .map(|c| {
            c.iter()
                .map(|c| c["body"].as_str().unwrap().to_owned())
                .collect()
        })
        .unwrap_or_default()
}

fn post_review(rt: &mut Runtime<State>) {
    // A comment review carries a summary.
    rt.update(|s, _| s.prs_ui.review.replace_text("Summary."));
    rt.update(|s, tx| dialogs::open_submit(s, ReviewAction::Comment, tx));
    run(rt, 0.1);
    rt.update(dialogs::post);
    settle(rt);
    assert_eq!(rt.state.github.error, None);
}

fn pr_memory(opened: Opened) {
    let mut rt = opened.rt;
    pr_files(&[("test.rs", TEST_ABC), ("kept.rs", KEPT), ("help.rs", HELP)]);
    connect(&mut rt);
    let fake = Fake::new(&one_way_second(two_chapters(
        "test.rs",
        "kept.rs",
        &["help.rs"],
    )));
    rt.state.review_ui.engine = Some(fake.engine());
    open_pr_guide(&mut rt);
    assert_eq!(fake.runs(), 1);

    // Read both chapters, comment on four places, post.
    rt.update(|s, _| {
        chapters::set_reviewed(s, 0, true);
        chapters::set_reviewed(s, 1, true);
        deep_read::answer_check(s, 0, 0, 0);
    });
    comment(&mut rt, "test.rs", 3, 3, "Same lines next time");
    comment(&mut rt, "test.rs", 6, 6, "These lines move");
    comment(&mut rt, "test.rs", 8, 8, "This gets rewritten");
    comment(&mut rt, "help.rs", 1, 1, "This file leaves");
    rt.update(|s, _| frame::go(s, Stop::Card(1), 1));
    post_review(&mut rt);
    assert_eq!(last_review_comments().len(), 4);
    let ids: Vec<u64> = review(&rt).line_comments.iter().map(|c| c.id).collect();
    // A posted comment deleted here: a new comment never takes its id (an edit of it
    // would update the wrong comment on GitHub).
    let last = *ids.last().unwrap();
    rt.update(|s, _| chapters::lines::delete_line_comment(s, last));
    comment(&mut rt, "test.rs", 1, 1, "Throwaway");
    let throwaway = review(&rt)
        .line_comments
        .iter()
        .find(|c| c.text == "Throwaway")
        .unwrap()
        .id;
    assert!(
        !ids.contains(&throwaway),
        "{throwaway} is a posted comment's id"
    );
    rt.update(|s, _| {
        chapters::lines::delete_line_comment(s, throwaway);
        s.review
            .as_mut()
            .unwrap()
            .line_comments
            .push(crate::guide::LineComment {
                id: last,
                file: "help.rs".into(),
                side: Side::Additions,
                start: 1,
                end: 1,
                text: "This file leaves".into(),
                severity: Default::default(),
                from_last_round: false,
            });
    });
    quiet(&mut rt);
    settle(&mut rt);

    // Restart: the reading state comes back from the PR's reviews record.
    reconnect(&mut rt);
    open_pr_guide(&mut rt);
    assert_eq!(fake.runs(), 1, "the cached guide");
    let r = review(&rt);
    assert_eq!(r.reviewed, [true, true]);
    assert_eq!(r.check_answers.get(&0), Some(&vec![Some(0)]));
    assert_eq!(r.posted.len(), 1, "the posted log");
    assert_eq!(r.line_comments.len(), 4);
    assert!(
        r.line_comments
            .iter()
            .all(|c| r.post_mark(c.id, &c.text, c.severity) == PostMark::Posted),
        "every comment reads as posted"
    );
    assert!(r.outgoing().is_empty(), "nothing to post twice");
    assert!(r.carry_over.is_empty(), "same head: nothing carried over");
    assert_eq!(frame::current(&rt.state), (Stop::Card(1), 1));

    // A new head: test.rs changed, help.rs left the PR, kept.rs is as it was.
    pr_files(&[("test.rs", TEST_DEF), ("kept.rs", KEPT)]);
    fs::write("changed", "").unwrap();
    reconnect(&mut rt);
    assert_eq!(
        rt.state.github.live.as_ref().unwrap().sha.as_deref(),
        Some("def")
    );
    open_pr_guide(&mut rt);
    assert_eq!(fake.runs(), 1, "the guide for abc, shown over def");
    assert!(rt.state.route == Route::Review);
    assert!(
        job::out_of_date(&rt.state),
        "says it was written for an earlier head"
    );
    let r = review(&rt);
    assert_eq!(r.changed.iter().copied().collect::<Vec<_>>(), [0]);
    assert_eq!(r.reviewed, [false, true]);
    let status = |id: u64| r.carry_over.iter().find(|e| e.id == id).map(|e| e.status);
    assert_eq!(status(ids[0]), Some(CarryStatus::Same));
    assert_eq!(status(ids[1]), Some(CarryStatus::Moved));
    assert_eq!(status(ids[2]), Some(CarryStatus::Changed));
    assert_eq!(status(ids[3]), Some(CarryStatus::Gone));
    assert!(
        r.carry_over.iter().all(|e| !e.never_sent),
        "all of them were posted"
    );
    assert!(r.line_comments.is_empty());
    assert!(!r.round_at.is_empty());

    // Still applies on a posted one: back under its id, so posting again leaves it out.
    rt.update(|s, _| memory::keep(s, ids[0]));
    comment(&mut rt, "test.rs", 2, 2, "A new one");
    let r = review(&rt);
    let kept = r.line_comments.iter().find(|c| c.id == ids[0]).unwrap();
    assert_eq!(
        r.post_mark(kept.id, &kept.text, kept.severity),
        PostMark::Posted
    );
    post_review(&mut rt);
    assert_eq!(last_review_comments(), ["A new one"]);
}

/// A reviews record from before review memory: notes and viewed marks only.
fn old_record(opened: Opened) {
    let mut rt = opened.rt;
    // Connect once to learn the record's name and the file's fingerprint, then write the
    // record the way Slice did before memory, disconnected.
    connect(&mut rt);
    let (name, path, print) = {
        let live = rt.state.github.live.as_ref().unwrap();
        let p = live.prs.iter().find(|p| p.number == 42).unwrap();
        let f = &p.files[0];
        let key = format!("github.com/{}/{}/42", live.repo.login, live.repo.name).to_lowercase();
        (
            blake3::hash(key.as_bytes()).to_hex().to_string(),
            f.path.clone(),
            crate::guide::memory::fingerprint(f),
        )
    };
    rt.click("prs/disconnect");
    settle(&mut rt);
    let mut viewed = serde_json::Map::new();
    viewed.insert(path.clone(), json!(print));
    let record = json!({
        "viewed": viewed,
        "notes": [{"line": {"body": "Mine", "path": path, "left": false, "start": 1, "end": 1},
                   "fingerprint": print, "excerpt": "new"}],
    });
    fs::create_dir_all("reviews").unwrap();
    let file = PathBuf::from(format!("reviews/{name}.json"));
    fs::write(&file, record.to_string()).unwrap();
    connect(&mut rt);
    assert_eq!(rt.state.prs_ui.queued(42).len(), 1, "the note is back");
    let fake = Fake::new(&crate::tests::guide_engine::guide(&["test.rs"]));
    rt.state.review_ui.engine = Some(fake.engine());
    open_pr_guide(&mut rt);
    let r = review(&rt);
    assert!(r.reviewed.iter().all(|t| !t) && r.carry_over.is_empty());
    rt.update(|s, _| chapters::set_reviewed(s, 0, true));
    quiet(&mut rt);
    settle(&mut rt);
    let saved: Value = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
    assert_eq!(
        saved["notes"][0]["line"]["body"], "Mine",
        "the note is kept"
    );
    assert_eq!(saved["viewed"][&path], json!(print), "and the viewed mark");
    assert_eq!(saved["memory"]["chapters"][0]["reviewed"], true);
}

#[test]
fn a_guide_that_becomes_ready_while_another_pr_is_selected_keeps_its_memory() {
    variant(
        module_path!(),
        "a_guide_that_becomes_ready_while_another_pr_is_selected_keeps_its_memory",
        false,
        pr_switch,
    );
}

#[test]
fn a_session_kept_across_a_reconnect_to_another_repo_keeps_to_its_own_record() {
    variant(
        module_path!(),
        "a_session_kept_across_a_reconnect_to_another_repo_keeps_to_its_own_record",
        false,
        other_repo,
    );
}

/// PR `n`'s reviews record in the fixture's config folder, for the repository connected now.
fn pr_record(rt: &Runtime<State>, n: u32) -> PathBuf {
    let live = rt.state.github.live.as_ref().unwrap();
    let key = format!("github.com/{}/{}/{n}", live.repo.login, live.repo.name).to_lowercase();
    PathBuf::from(format!("reviews/{}.json", blake3::hash(key.as_bytes())))
}

fn pr_switch(opened: Opened) {
    let mut rt = opened.rt;
    pr_files(&[("test.rs", TEST_ABC), ("kept.rs", KEPT), ("help.rs", HELP)]);
    connect(&mut rt);
    let fake = Fake::new(&two_chapters("test.rs", "kept.rs", &["help.rs"]));
    rt.state.review_ui.engine = Some(fake.engine());
    open_pr_guide(&mut rt);
    rt.update(|s, _| chapters::set_reviewed(s, 0, true));
    comment(&mut rt, "test.rs", 3, 3, "Keep me");
    post_review(&mut rt);
    quiet(&mut rt);
    settle(&mut rt);

    // Restart. Open the guide, and while it is read pick another pull request in the
    // inbox (what workspace::switch does: PR 42's PullRequestsUi is stashed).
    reconnect(&mut rt);
    rt.update(|s, tx| job::open(s, ReviewTarget::PullRequest(42), tx));
    let stash = std::mem::take(&mut rt.state.prs_ui);
    rt.state.github.live.as_mut().unwrap().selected = Some(43);
    wait_for(&mut rt, "the guide", job::ready_shown);
    let r = review(&rt);
    let on_open = (r.posted.len(), r.line_comments.len(), r.reviewed.clone());
    // A change while the other PR is selected is saved too.
    rt.update(|s, _| frame::go(s, Stop::Card(1), 0));
    quiet(&mut rt);

    // Back on PR 42 (its stashed record comes back): tick the other chapter, then restart.
    rt.state.prs_ui = stash;
    rt.state.github.live.as_mut().unwrap().selected = Some(42);
    rt.update(|s, _| chapters::set_reviewed(s, 1, true));
    quiet(&mut rt);
    settle(&mut rt);
    reconnect(&mut rt);
    open_pr_guide(&mut rt);
    let r = review(&rt);
    let after = (r.posted.len(), r.line_comments.len(), r.reviewed.clone());
    assert_eq!(
        (on_open, after),
        ((1, 1, vec![true, false]), (1, 1, vec![true, true])),
        "(posted log, comments, ticks) when the guide opened, and after the next restart"
    );
    assert_eq!(frame::current(&rt.state), (Stop::Card(1), 0));
}

fn other_repo(opened: Opened) {
    let mut rt = opened.rt;
    pr_files(&[("test.rs", TEST_ABC), ("kept.rs", KEPT), ("help.rs", HELP)]);
    connect(&mut rt);
    let fake = Fake::new(&two_chapters("test.rs", "kept.rs", &["help.rs"]));
    rt.state.review_ui.engine = Some(fake.engine());
    open_pr_guide(&mut rt);
    rt.update(|s, _| chapters::set_reviewed(s, 0, true));
    quiet(&mut rt);
    let mine = pr_record(&rt, 42);
    let ticks = |path: &PathBuf| -> Vec<Value> {
        let saved: Value = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
        saved["memory"]["chapters"]
            .as_array()
            .unwrap()
            .iter()
            .map(|c| c["reviewed"].clone())
            .collect()
    };
    assert_eq!(ticks(&mine), [json!(true), json!(false)]);

    // Reconnected to another repository that has a PR #42 too; this session stays open.
    rt.state.github.live.as_mut().unwrap().repo.name = "elsewhere".into();
    let theirs = pr_record(&rt, 42);
    rt.update(|s, _| chapters::set_reviewed(s, 1, true));
    quiet(&mut rt);
    assert!(
        !theirs.exists(),
        "nothing written into the other repository's #42"
    );
    assert_eq!(
        ticks(&mine),
        [json!(true), json!(true)],
        "still saved where it belongs"
    );

    // Opening the other repository's #42 is a session of its own, not this one.
    rt.update(|s, tx| job::open(s, ReviewTarget::PullRequest(42), tx));
    assert!(
        !job::ready_shown(&rt.state),
        "not the other repository's guide"
    );
    assert_eq!(ticks(&mine), [json!(true), json!(true)]);
    rt.state.review_ui.real = None;
}

fn type_into(rt: &mut Runtime<State>, text: &str) {
    rt.key(rune::KeyEvent {
        key: rune::Key::Text(text.into()),
        mods: rune::Mods::default(),
    });
    for _ in 0..4 {
        rt.frame(0.05);
    }
}

fn click_now(rt: &mut Runtime<State>, key: &str) {
    assert!(rt.find(key).is_some(), "setup: {key} is drawn");
    rt.click(key);
    for _ in 0..6 {
        rt.frame(0.05);
    }
}

fn go_tab(rt: &mut Runtime<State>, stop: Stop, act: usize, tab: LeftTab) {
    rt.update(|s, _| {
        frame::go(s, stop, act);
        frame::show_tab(s, tab);
    });
    for _ in 0..6 {
        rt.frame(0.05);
    }
}

fn two_targets_repo() -> Repo {
    let repo = Repo::new();
    fs::write(repo.root.join("a.rs"), A_BASE).unwrap();
    fs::write(repo.root.join("b.rs"), "fn b() {}\n").unwrap();
    repo.git(&["add", "."]);
    repo.git(&["commit", "-m", "base"]);
    repo.git(&["switch", "-c", "topic"]);
    fs::write(repo.root.join("a.rs"), "fn a() { one(); }\n").unwrap();
    fs::write(repo.root.join("b.rs"), "fn b() { one(); }\n").unwrap();
    repo.git(&["commit", "-am", "topic"]);
    fs::write(repo.root.join("a.rs"), A_EDIT).unwrap();
    fs::write(repo.root.join("b.rs"), B_EDIT).unwrap();
    repo
}

fn switch_to_branch(rt: &mut Runtime<State>, fake: &Fake) {
    assert_eq!(review(rt).target, ReviewTarget::LocalChanges);
    rt.update(|s, _| job::back(s));
    open_ready(rt, ReviewTarget::Branch);
    assert_eq!(review(rt).target, ReviewTarget::Branch);
    assert_eq!(fake.runs(), 2, "setup: the branch got a guide of its own");
}

#[test]
fn an_open_chapter_comment_stays_with_its_guide() {
    let repo = two_targets_repo();
    let fake = Fake::new(&two_chapters("a.rs", "b.rs", &[]));
    let dir = Dir::new();
    let mut rt = local(&repo, &fake, &dir);
    open_ready(&mut rt, ReviewTarget::LocalChanges);
    go_tab(&mut rt, Stop::Card(0), 0, LeftTab::Main);
    click_now(&mut rt, "review/card/0/comment");
    type_into(&mut rt, "Only about local changes");
    assert_eq!(
        rt.state.review_ui.chapters.section_text.text,
        "Only about local changes"
    );

    switch_to_branch(&mut rt, &fake);
    go_tab(&mut rt, Stop::Card(0), 0, LeftTab::Main);
    assert!(rt.find("review/card/0/composer").is_none());
}

#[test]
fn a_cancelled_comment_is_not_restored_in_another_guide() {
    let repo = two_targets_repo();
    let fake = Fake::new(&two_chapters("a.rs", "b.rs", &[]));
    let dir = Dir::new();
    let mut rt = local(&repo, &fake, &dir);
    open_ready(&mut rt, ReviewTarget::LocalChanges);
    go_tab(&mut rt, Stop::Card(0), 0, LeftTab::Main);
    click_now(&mut rt, "review/card/0/comment");
    type_into(&mut rt, "Cancelled on local changes");
    rt.key(rune::KeyEvent {
        key: rune::Key::Escape,
        mods: rune::Mods::default(),
    });
    quiet(&mut rt);
    assert!(rt.find("review/card/0/composer").is_none());

    switch_to_branch(&mut rt, &fake);
    go_tab(&mut rt, Stop::Card(0), 0, LeftTab::Main);
    click_now(&mut rt, "review/card/0/comment");
    assert_eq!(rt.state.review_ui.chapters.section_text.text, "");
}

#[test]
fn an_open_edit_does_not_overwrite_another_guides_comment() {
    let repo = two_targets_repo();
    let fake = Fake::new(&two_chapters("a.rs", "b.rs", &[]));
    let dir = Dir::new();
    let mut rt = local(&repo, &fake, &dir);
    open_ready(&mut rt, ReviewTarget::Branch);
    go_tab(&mut rt, Stop::Card(0), 0, LeftTab::Main);
    click_now(&mut rt, "review/card/0/comment");
    type_into(&mut rt, "Branch comment");
    click_now(&mut rt, "review/card/0/composer/save");
    quiet(&mut rt);
    rt.update(|s, _| job::back(s));

    open_ready(&mut rt, ReviewTarget::LocalChanges);
    go_tab(&mut rt, Stop::Card(0), 0, LeftTab::Main);
    click_now(&mut rt, "review/card/0/comment");
    type_into(&mut rt, "Local comment");
    click_now(&mut rt, "review/card/0/composer/save");
    let id = review(&rt).section_comments[0].id;
    click_now(&mut rt, &format!("review/sc/{id}/edit"));
    quiet(&mut rt);
    rt.update(|s, _| job::back(s));

    open_ready(&mut rt, ReviewTarget::Branch);
    go_tab(&mut rt, Stop::Card(0), 0, LeftTab::Main);
    assert_eq!(review(&rt).section_comments[0].text, "Branch comment");
    assert!(rt.find("review/card/0/composer").is_none());
}

#[test]
fn whiteboard_and_deep_read_state_stays_with_its_guide() {
    let repo = two_targets_repo();
    let mut guide = one_way_second(two_chapters("a.rs", "b.rs", &[]));
    guide["sections"][1]["deepRead"]["prompts"] = json!([{
        "question": "What happens when it fails?",
        "answer": "It is logged.",
        "refs": [{"file": "b.rs", "start": 1, "end": 1}],
        "decision": 0,
    }]);
    guide["whiteboard"] = json!({
        "summary": "Retries, and logs it.",
        "deviations": [],
        "weakestPoint": "The retry.",
        "decisions": [{
            "area": "Retry",
            "choice": "Two tries",
            "provenance": "default",
            "evidence": "",
            "alternative": "One",
            "matters": "More load",
            "refs": [{"file": "a.rs", "start": 1, "end": 1}],
        }],
        "hardestQuestion": {"question": "Why two?", "answer": "Because."},
        "failures": [],
        "notVerified": [],
        "quiz": [],
    });
    let fake = Fake::new(&guide);
    let dir = Dir::new();
    let mut rt = local(&repo, &fake, &dir);
    open_ready(&mut rt, ReviewTarget::LocalChanges);

    go_tab(&mut rt, Stop::Briefing, 0, LeftTab::Whiteboard);
    assert!(rt.find("review/wb/decision-body/0").is_none());
    click_now(&mut rt, "review/wb/decision/0");
    click_now(&mut rt, "review/wb/hardest-reveal");
    click_now(&mut rt, "review/wb/hardest-had");

    let explain = |rt: &mut Runtime<State>| {
        go_tab(rt, Stop::Card(1), frame::EXPLAIN, LeftTab::Main);
        if rt.find("review/full-diff").is_some() {
            click_now(rt, "review/work-mode/segment1");
        }
        assert!(rt.find("review/dr/1/written/0/input").is_some());
    };
    explain(&mut rt);
    click_now(&mut rt, "review/dr/1/written/0/input");
    type_into(&mut rt, "Unsaved local answer");

    switch_to_branch(&mut rt, &fake);
    go_tab(&mut rt, Stop::Briefing, 0, LeftTab::Whiteboard);
    assert!(rt.find("review/wb/hardest-reveal").is_some());
    assert!(rt.find("review/wb/decision-body/0").is_none());
    explain(&mut rt);
    assert!(
        !rt.state.review_ui.deep.drafts.contains_key(&(1, 0)),
        "no unsaved answer carried over"
    );
}

// ---------------------------------------------------------------------------
// A guide kept after only the pull request's words changed

macro_rules! on_pr_42 {
    ($($name:ident => $body:ident),* $(,)?) => {
        $(#[test]
        fn $name() {
            variant(module_path!(), stringify!($name), false, $body);
        })*
    };
}

on_pr_42!(
    a_description_edit_keeps_the_guide_and_says_so => description_edit,
    a_title_edit_keeps_the_guide_and_says_so => title_edit,
    ticks_and_comments_come_back_after_a_description_edit => ticks_after_an_edit,
    regenerate_after_a_description_edit_writes_a_guide_without_the_note => regenerate_after_an_edit,
    a_push_after_a_description_edit_shows_the_older_guide => push_after_an_edit,
    a_push_after_a_cancelled_regenerate_shows_the_older_guide => push_after_a_cancelled_regenerate,
    a_change_besides_the_words_still_needs_a_new_guide => other_changes_miss,
    a_record_from_before_change_keys_matches_only_the_same_words => old_guide_record,
    a_kept_guide_shows_the_door_the_new_description_declares => new_declared_door,
    a_run_without_a_guide_is_not_kept_after_a_description_edit => no_guide_to_keep,
);

const NOTE: &str = "This guide was written before the title or description changed.";
const FIRST_FILES: &[(&str, &str)] = &[("test.rs", TEST_ABC), ("kept.rs", KEPT), ("help.rs", HELP)];

/// What GitHub answers for PR #42 from now on; the inbox reads it when it connects.
fn on_github(files: &[(&str, &str)], title: &str, body: &str) {
    pr_files(files);
    let words = |pr: &mut Value| {
        pr["title"] = json!(title);
        pr["body"] = json!(body);
    };
    let mut detail: Value =
        serde_json::from_slice(&fs::read("gql/PullRequest.json").unwrap()).unwrap();
    words(&mut detail["data"]["repository"]["pullRequest"]);
    gql("PullRequest", detail);
    let mut list = list_reply();
    words(&mut list["data"]["repository"]["pullRequests"]["nodes"][0]);
    gql("PullRequests", list);
}

/// PR #42 with its guide written once, from the title "Example" and the body "First words."
fn guide_written(rt: &mut Runtime<State>) -> Fake {
    on_github(FIRST_FILES, "Example", "First words.");
    connect(rt);
    let fake = Fake::new(&one_way_second(two_chapters(
        "test.rs",
        "kept.rs",
        &["help.rs"],
    )));
    rt.state.review_ui.engine = Some(fake.engine());
    open_pr_guide(rt);
    assert_eq!(fake.runs(), 1);
    assert!(!noted(rt), "just written");
    quiet(rt);
    fake
}

/// Slice started again and the PR's guide page opened: whether it shows a guide, not the card.
fn reopened(rt: &mut Runtime<State>) -> bool {
    reconnect(rt);
    rt.update(|s, tx| job::open(s, ReviewTarget::PullRequest(42), tx));
    wait_for(rt, "the guide or its card", |s| {
        phase_is(s, |p| matches!(p, Phase::Idle(_) | Phase::Ready(_)))
    });
    settle(rt);
    job::ready_shown(&rt.state)
}

/// The note under the header.
fn noted(rt: &Runtime<State>) -> bool {
    texts_shown(rt, NOTE) == 1
}

fn description_edit(opened: Opened) {
    let mut rt = opened.rt;
    let fake = guide_written(&mut rt);
    assert!(reopened(&mut rt) && !noted(&rt), "nothing edited: no note");

    on_github(
        FIRST_FILES,
        "Example",
        "First words.\n\n## Summary by a bot\n* More.",
    );
    reconnect(&mut rt);
    open_pr_guide(&mut rt);
    assert_eq!(
        fake.runs(),
        1,
        "AI runs once the reviewer has a guide again"
    );
    assert!(noted(&rt));
    assert!(
        !job::out_of_date(&rt.state),
        "no banner: the code is the same"
    );

    // The words back as they were: the guide fits them again.
    on_github(FIRST_FILES, "Example", "First words.");
    assert!(reopened(&mut rt) && !noted(&rt));
    assert_eq!(fake.runs(), 1);
}

fn title_edit(opened: Opened) {
    let mut rt = opened.rt;
    let fake = guide_written(&mut rt);
    on_github(FIRST_FILES, "Drop the ledger table", "First words.");
    assert!(reopened(&mut rt), "the guide, not the card");
    assert_eq!(fake.runs(), 1);
    assert!(noted(&rt));

    // Whole at the smallest window and wider, in each layout, on a chapter as on the Briefing.
    let mut whole = 0.0;
    for size in [(1440.0, 900.0), (1000.0, 700.0), (960.0, 600.0)] {
        for layout in crate::state::Layout::ALL {
            for stop in [Stop::Briefing, Stop::Card(1)] {
                rt.set_viewport(size, 1.0);
                rt.update(|s, _| {
                    s.settings.layout = layout;
                    frame::go(s, stop, 0);
                });
                run(&mut rt, 0.3);
                let drawn = rt.elements();
                let shown = drawn.iter().find(|e| e.text.as_deref() == Some(NOTE));
                let r = shown.expect("the note").rect;
                whole = f32::max(whole, r[2]);
                assert!(
                    r[2] == whole && r[3] < 20.0 && r[0] + r[2] <= size.0,
                    "one whole line at {size:?}, {layout:?}, {stop:?}: {r:?}"
                );
            }
        }
    }
}

fn ticks_after_an_edit(opened: Opened) {
    let mut rt = opened.rt;
    let fake = guide_written(&mut rt);
    rt.update(|s, _| {
        chapters::set_reviewed(s, 0, true);
    });
    comment(&mut rt, "test.rs", 3, 3, "Mine");
    quiet(&mut rt);
    settle(&mut rt);

    on_github(FIRST_FILES, "Example", "Other words.");
    assert!(reopened(&mut rt));
    assert_eq!(fake.runs(), 1);
    let r = review(&rt);
    assert_eq!(r.reviewed, [true, false]);
    assert_eq!(r.line_comments.len(), 1);
    assert_eq!(r.line_comments[0].text, "Mine");
    assert!(r.changed.is_empty() && r.carry_over.is_empty());
}

fn regenerate_after_an_edit(opened: Opened) {
    let mut rt = opened.rt;
    let fake = guide_written(&mut rt);
    on_github(FIRST_FILES, "Example", "Other words.");
    assert!(reopened(&mut rt) && noted(&rt));
    rt.update(job::regenerate);
    wait_for(&mut rt, "the new guide", |s| {
        fake.runs() == 2 && job::ready_shown(s)
    });
    assert!(!noted(&rt), "written from the new words");
    assert!(reopened(&mut rt) && !noted(&rt), "and after a restart");
    assert_eq!(fake.runs(), 2);
}

/// A new head: the guide for the first one shows over it, out of date, without the note.
fn older_guide_after_a_push(rt: &mut Runtime<State>, fake: &Fake) {
    let runs = fake.runs();
    quiet(rt);
    settle(rt);
    on_github(
        &[("test.rs", TEST_DEF), ("kept.rs", KEPT)],
        "Example",
        "Other words.",
    );
    fs::write("changed", "").unwrap();
    assert!(reopened(rt), "the older guide, not the card");
    assert!(job::out_of_date(&rt.state), "its own banner");
    assert!(!noted(rt), "the banner says enough");
    assert_eq!(fake.runs(), runs);
}

fn push_after_an_edit(opened: Opened) {
    let mut rt = opened.rt;
    let fake = guide_written(&mut rt);
    on_github(FIRST_FILES, "Example", "Other words.");
    assert!(reopened(&mut rt));
    older_guide_after_a_push(&mut rt, &fake);
}

fn push_after_a_cancelled_regenerate(opened: Opened) {
    let mut rt = opened.rt;
    let fake = guide_written(&mut rt);
    on_github(FIRST_FILES, "Example", "Other words.");
    assert!(reopened(&mut rt));
    fake.touch("slow");
    rt.update(job::regenerate);
    wait_for(&mut rt, "the second run", |s| {
        fake.runs() == 2 && phase_is(s, |p| matches!(p, Phase::Running(_)))
    });
    rt.update(|s, _| job::cancel(s));
    settle(&mut rt);
    assert!(job::ready_shown(&rt.state), "back to the guide");
    assert!(noted(&rt), "still from the first words");
    rt.update(|s, _| {
        chapters::set_reviewed(s, 0, true);
    });
    older_guide_after_a_push(&mut rt, &fake);
}

fn other_changes_miss(opened: Opened) {
    let mut rt = opened.rt;
    // A Claude Code session in this checkout, found only once "Read my plan" is on.
    let root = env::current_dir().unwrap().canonicalize().unwrap();
    let slug = root
        .to_str()
        .unwrap()
        .replace(|c: char| !c.is_ascii_alphanumeric(), "-");
    let sessions = root.join("home/.claude/projects").join(slug);
    fs::create_dir_all(&sessions).unwrap();
    let said = json!({
        "type": "user", "cwd": root, "gitBranch": "feature",
        "message": {"content": "Retry twice, then give up and log the failure."},
    });
    fs::write(sessions.join("plan.jsonl"), said.to_string()).unwrap();
    // SAFETY: this test has its process to itself, and nothing reads the variables yet.
    unsafe {
        env::set_var("HOME", root.join("home"));
        env::set_var("CODEX_HOME", root.join("home/.codex"));
    }
    let fake = guide_written(&mut rt);
    // Each on top of a description edit, through what GitHub, the checkout or Settings says.
    let mut opens = |what: &str, change: &dyn Fn(&mut State)| {
        on_github(FIRST_FILES, "Example", "Other words.");
        reconnect(&mut rt);
        rt.state.settings.guide = Default::default();
        change(&mut rt.state);
        rt.update(|s, tx| job::open(s, ReviewTarget::PullRequest(42), tx));
        wait_for(&mut rt, what, |s| {
            phase_is(s, |p| matches!(p, Phase::Idle(_) | Phase::Ready(_)))
        });
        settle(&mut rt);
        job::ready_shown(&rt.state)
    };
    fn pr(s: &mut State) -> &mut crate::state::PullRequest {
        let prs = &mut s.github.live.as_mut().unwrap().prs;
        prs.iter_mut().find(|p| p.number == 42).unwrap()
    }
    assert!(opens("only the words", &|_| {}));
    assert!(!opens("base branch", &|s| pr(s).base = "release".into()));
    assert!(!opens("patch at the same head", &|s| {
        pr(s).files[0].unified.push_str("\n+x")
    }));
    assert!(!opens("model", &|s| {
        s.settings.guide.claude.model = Some("opus".into())
    }));
    assert!(!opens("effort", &|s| {
        s.settings.guide.claude.effort = Some("low".into())
    }));
    assert!(!opens("instructions", &|s| {
        s.settings.guide.instructions = "Be brief.".into()
    }));
    fs::write("GLOSSARY.md", "Ledger: a book.").unwrap();
    assert!(!opens("glossary", &|_| {}));
    fs::remove_file("GLOSSARY.md").unwrap();
    assert!(!opens("plan", &|s| s.settings.guide.read_plan = true));
    assert!(opens("only the words again", &|_| {}));
    assert_eq!(fake.runs(), 1);
}

fn old_guide_record(opened: Opened) {
    let mut rt = opened.rt;
    let fake = guide_written(&mut rt);
    let mut old = 0;
    for file in fs::read_dir(fake.engine().store).unwrap() {
        let path = file.unwrap().path();
        let mut record: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        if record
            .as_object_mut()
            .unwrap()
            .remove("change_key")
            .is_some()
        {
            fs::write(&path, record.to_string()).unwrap();
            old += 1;
        }
    }
    assert_eq!(old, 1, "the guide's record");
    on_github(FIRST_FILES, "Example", "Other words.");
    assert!(!reopened(&mut rt), "the card, as before");
    on_github(FIRST_FILES, "Example", "First words.");
    assert!(reopened(&mut rt) && !noted(&rt), "the same words");
    assert_eq!(fake.runs(), 1);
    assert!(
        fs::read_dir(fake.engine().store).unwrap().all(|f| f
            .unwrap()
            .path()
            .extension()
            .is_some_and(|e| e == "json")),
        "nothing set aside as .bad"
    );
}

fn new_declared_door(opened: Opened) {
    let mut rt = opened.rt;
    let fake = guide_written(&mut rt);
    let declared = |rt: &Runtime<State>| review(rt).real.as_ref().unwrap().declared;
    assert_eq!(declared(&rt), None);
    on_github(
        FIRST_FILES,
        "Example",
        "First words.\n\n## Merge Danger\n**Door:** one-way\n",
    );
    assert!(reopened(&mut rt) && noted(&rt));
    assert_eq!(declared(&rt), Some(crate::guide::DoorKind::OneWay));
    assert_eq!(fake.runs(), 1);
}

fn no_guide_to_keep(opened: Opened) {
    let mut rt = opened.rt;
    on_github(FIRST_FILES, "Example", "First words.");
    connect(&mut rt);
    let fake = Fake::new(&two_chapters("test.rs", "kept.rs", &["help.rs"]));
    rt.state.review_ui.engine = Some(fake.engine());
    assert!(!reopened(&mut rt));

    fake.touch("slow");
    rt.update(job::generate);
    wait_for(&mut rt, "the run", |s| {
        fake.runs() == 1 && phase_is(s, |p| matches!(p, Phase::Running(_)))
    });
    rt.update(|s, _| job::cancel(s));
    on_github(FIRST_FILES, "Example", "Other words.");
    assert!(!reopened(&mut rt), "cancelled: the card");

    fs::remove_file(fake.engine().store.parent().unwrap().join("slow")).unwrap();
    fake.touch("overload");
    rt.update(job::generate);
    wait_for(&mut rt, "the failure", |s| {
        phase_is(s, |p| matches!(p, Phase::Failed(..)))
    });
    on_github(FIRST_FILES, "Example", "Third words.");
    assert!(!reopened(&mut rt), "failed: the card");
}
