//! Review tools on real changes, headless: a fixture repository, a fake Claude Code that answers
//! each pass from files, and the review page's Review tools tab from the summary card to the
//! findings, re-runs, cancel, errors and Ask AI.
use crate::ai::{self, Tool};
use crate::jobs::{JobKind, JobStatus, Revision, Store};
use crate::local::fixture::Repo;
use crate::local::tests::{click, open_local, settle};
use crate::state::State;
use crate::tests::guide_engine::alive;
use crate::views::review::job::Engine;
use rune::Runtime;
use serde_json::{Value, json};
use slice_core::harness::{self, Harness};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

static ID: AtomicUsize = AtomicUsize::new(0);

/// A fake Claude Code that answers each pass from files in its folder (also its HOME), chosen by
/// the brief's heading: `<pass>.json` (structured), `<pass>.fail` (an overloaded API),
/// `<pass>.slow` (hangs until stopped). Ask AI's turns answer "Answer <turn of this process>".
pub(crate) struct Fake {
    dir: PathBuf,
}

const CLAUDE: &str = r#"#!/bin/sh
echo $$ >> "$HOME/pids"
echo run >> "$HOME/runs"
echo '{"type":"system","subtype":"init"}'
turn=0
while IFS= read -r line; do
  case "$line" in
    *'"control_request"'*)
      echo '{"type":"control_response","response":{"subtype":"success","request_id":"slice-interrupt"}}'
      echo '{"type":"result","subtype":"error_during_execution","is_error":true,"result":""}'
      continue
      ;;
  esac
  printf '%s\n' "$line" >> "$HOME/prompts"
  turn=$((turn+1))
  pass=ask
  case "$line" in
    *'# Code quality review'*) pass=quality ;;
    *'# Security review'*) pass=security ;;
    *'# Performance review'*) pass=performance ;;
    *'# Documentation review'*) pass=documentation ;;
    *'# Judge the review'*) pass=judge ;;
    *'# Custom review'*) pass=custom ;;
    *'# Code tour'*) pass=tour ;;
    *'# Semantic changes'*) pass=semantic ;;
  esac
  echo "$pass" >> "$HOME/passes"
  echo '{"type":"assistant","message":{"content":[{"type":"tool_use","name":"Read","input":{"file_path":"a.rs"}}]}}'
  if test -f "$HOME/$pass.slow"; then sleep 600; fi
  if test -f "$HOME/$pass.fail"; then
    echo '{"type":"result","subtype":"error_during_execution","is_error":true,"result":"API Error: 529 Overloaded"}'
    exit 1
  fi
  if test -f "$HOME/$pass.json"; then
    printf '{"type":"result","subtype":"success","is_error":false,"result":"","structured_output":%s}\n' "$(cat "$HOME/$pass.json")"
  else
    printf '{"type":"result","subtype":"success","is_error":false,"result":"Answer %s"}\n' "$turn"
  fi
done
"#;

impl Fake {
    pub(crate) fn new() -> Self {
        let dir = std::env::temp_dir().join(format!(
            "slice-ai-ui-{}-{}",
            std::process::id(),
            ID.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&dir).unwrap();
        let claude = dir.join("claude");
        fs::write(&claude, CLAUDE).unwrap();
        fs::set_permissions(&claude, fs::Permissions::from_mode(0o700)).unwrap();
        Self { dir }
    }

    pub(crate) fn engine(&self) -> Engine {
        Engine {
            tools: harness::Tools::fixture(&self.dir),
            harness: Harness::Claude,
            store: self.dir.join("store"),
        }
    }

    pub(crate) fn store(&self) -> Store {
        Store::at(self.dir.join("store"))
    }

    pub(crate) fn answer(&self, pass: &str, value: &Value) {
        fs::write(self.dir.join(format!("{pass}.json")), value.to_string()).unwrap();
    }

    pub(crate) fn touch(&self, name: &str) {
        fs::write(self.dir.join(name), "").unwrap();
    }

    pub(crate) fn remove(&self, name: &str) {
        let _ = fs::remove_file(self.dir.join(name));
    }

    fn read(&self, name: &str) -> String {
        fs::read_to_string(self.dir.join(name)).unwrap_or_default()
    }

    pub(crate) fn runs(&self) -> usize {
        self.read("runs").lines().count()
    }

    /// Every line the fake was sent (prompts and follow-ups), across its sessions.
    pub(crate) fn prompts(&self) -> String {
        self.read("prompts")
    }

    pub(crate) fn pids(&self) -> Vec<String> {
        self.read("pids").lines().map(String::from).collect()
    }

    /// AI review answers: Code quality and Security each find one problem on `files`' first
    /// lines, and the judge keeps both.
    pub(crate) fn review(&self, files: [&str; 2]) {
        let finding = |file: &str, severity: &str, title: &str| json!({"file": file, "start": 1, "end": 1, "severity": severity, "title": title, "body": "Because."});
        self.answer(
            "quality",
            &json!({"findings": [finding(files[0], "critical", "Retry has no limit")]}),
        );
        self.answer(
            "security",
            &json!({"findings": [finding(files[1], "warning", "Log leaks the key")]}),
        );
        let mut judged = vec![
            finding(files[0], "critical", "Retry has no limit"),
            finding(files[1], "warning", "Log leaks the key"),
        ];
        judged[0]["from"] = json!(["c1"]);
        judged[1]["from"] = json!(["c2"]);
        self.answer("judge", &json!({ "findings": judged }));
    }
}

impl Drop for Fake {
    fn drop(&mut self) {
        // A hung fake must not outlive the test.
        for pid in self.pids() {
            let _ = std::process::Command::new("kill")
                .args(["-9", &pid])
                .stderr(std::process::Stdio::null())
                .status();
        }
        let _ = fs::remove_dir_all(&self.dir);
    }
}

pub(crate) fn wait(rt: &mut Runtime<State>, what: &str, done: impl Fn(&Runtime<State>) -> bool) {
    let start = Instant::now();
    while !done(rt) {
        assert!(
            start.elapsed() < Duration::from_secs(60),
            "timed out waiting for {what}"
        );
        std::thread::sleep(Duration::from_millis(10));
        rt.frame(0.05);
    }
    for _ in 0..4 {
        rt.frame(0.05);
    }
}

pub(crate) fn shows(rt: &Runtime<State>, label: &str) -> bool {
    rt.elements()
        .iter()
        .any(|e| !e.exiting && e.text.as_deref().is_some_and(|t| t.contains(label)))
}

pub(crate) fn drawn(key: &'static str) -> impl Fn(&Runtime<State>) -> bool {
    move |rt| rt.find(key).is_some()
}

/// a.rs, b.rs and Cargo.lock committed, then all three edited and new.rs added.
pub(crate) fn changed_repo() -> Repo {
    let repo = Repo::new();
    for (file, body) in [
        ("a.rs", "fn a() {}\n"),
        ("b.rs", "fn b() {}\n"),
        ("Cargo.lock", "version = 3\n"),
    ] {
        fs::write(repo.root.join(file), body).unwrap();
    }
    repo.git(&["add", "."]);
    repo.git(&["commit", "-m", "base"]);
    for (file, body) in [
        ("a.rs", "fn a() { retry(); }\n"),
        ("b.rs", "fn b() { log(); }\n"),
        ("Cargo.lock", "version = 4\n"),
        ("new.rs", "fn new() {}\n"),
    ] {
        fs::write(repo.root.join(file), body).unwrap();
    }
    repo
}

/// The review page of the repository's local changes, on its Review tools tab.
pub(crate) fn tools_tab(repo: &Repo, fake: &Fake) -> Runtime<State> {
    let mut rt = open_local(repo);
    rt.state.review_ui.engine = Some(fake.engine());
    click(&mut rt, "changes/review");
    click(&mut rt, "review/tab/tools");
    wait(&mut rt, "the summary card", drawn("tools/summary"));
    rt
}

pub(crate) fn press(rt: &mut Runtime<State>, key: &str) {
    assert!(rt.find(key).is_some(), "missing {key}");
    rt.click(key);
    settle(rt);
}

#[test]
fn ai_review_on_local_changes_keeps_decisions_across_a_rerun() {
    let repo = changed_repo();
    let fake = Fake::new();
    fake.review(["a.rs", "b.rs"]);
    let mut rt = tools_tab(&repo, &fake);

    // The card says what will be sent; nothing runs before Run.
    assert!(shows(&rt, "What will be sent"));
    assert!(shows(&rt, "Code quality · Security · Judge"), "the passes");
    assert!(
        shows(&rt, "Cargo.lock"),
        "the lock file is listed as left out"
    );
    assert_eq!(fake.runs(), 0);
    assert!(!shows(&rt, "Sample"), "no sample text on a real target");

    press(&mut rt, "tools/run");
    wait(&mut rt, "the findings", drawn("tools/findings"));
    assert!(shows(&rt, "Retry has no limit") && shows(&rt, "Log leaks the key"));
    assert!(
        shows(&rt, "Claude Code · ") && shows(&rt, " · Code quality"),
        "the source"
    );
    assert!(shows(&rt, "Blocking") && shows(&rt, "a.rs:1"));

    // View code shows the real patch line; Dismiss hides a finding; Add to review queues one.
    press(&mut rt, "tools/code/0");
    assert!(
        shows(&rt, "fn a() { retry(); }"),
        "the snippet comes from the patch"
    );
    press(&mut rt, "tools/dismiss/0");
    assert!(
        rt.find("tools/finding/0").is_none(),
        "dismissed findings are hidden"
    );
    assert!(shows(&rt, "Show dismissed (1)"));
    press(&mut rt, "tools/queue/1");
    assert!(shows(&rt, "Queued"));

    // Queued findings go out through a connector: the Send dialog opens with them, nothing sent.
    press(&mut rt, "tools/send-queued");
    let send = rt.state.connectors.send.as_ref().expect("the Send dialog");
    assert_eq!(send.feedback.items.len(), 1);
    assert_eq!(send.feedback.items[0].file.as_deref(), Some("b.rs"));
    assert!(send.feedback.target.starts_with("Local changes on "));
    rt.state.connectors.send = None;
    settle(&mut rt);

    // The decisions are stored with the report.
    let store = fake.store();
    let states = |store: &Store| -> Vec<(String, ai::State)> {
        let (_, outcome) = store_last(store);
        match outcome {
            ai::Outcome::Report(r) => r
                .findings
                .iter()
                .map(|f| (f.title.clone(), f.state))
                .collect(),
            _ => panic!("a report"),
        }
    };
    assert_eq!(
        states(&store),
        [
            ("Retry has no limit".into(), ai::State::Dismissed),
            ("Log leaks the key".into(), ai::State::Queued)
        ]
    );

    // Run again: the summary card again, then a re-review that keeps both decisions.
    press(&mut rt, "tools/again");
    wait(&mut rt, "the summary card again", drawn("tools/summary"));
    assert!(shows(&rt, "Round 1 findings and your decisions on them"));
    press(&mut rt, "tools/run");
    wait(&mut rt, "the second round", |rt| {
        rt.find("tools/findings").is_some() && shows(rt, "round 2")
    });
    assert!(rt.find("tools/finding/0").is_none(), "still dismissed");
    assert!(shows(&rt, "Queued"), "still queued");
    assert_eq!(fake.runs(), 6, "two rounds of three passes");
}

#[test]
fn ai_out_of_date_results_offer_send_but_not_add_to_review() {
    let repo = changed_repo();
    let fake = Fake::new();
    fake.review(["a.rs", "b.rs"]);
    let mut rt = tools_tab(&repo, &fake);
    press(&mut rt, "tools/run");
    wait(&mut rt, "the findings", drawn("tools/findings"));
    assert!(rt.find("tools/queue/0").is_some());
    drop(rt);

    // The change has moved on since: the stored round is of an older revision.
    let store = fake.store();
    let any = Revision::LocalChanges {
        hash: String::new(),
    };
    let mut record = store.latest(&any, JobKind::Review).expect("a stored review");
    record.revision = Revision::LocalChanges {
        hash: "older".into(),
    };
    store.put_latest(&record).unwrap();
    let mut rt = open_local(&repo);
    rt.state.review_ui.engine = Some(fake.engine());
    click(&mut rt, "changes/review");
    click(&mut rt, "review/tab/tools");
    wait(&mut rt, "the older findings", drawn("tools/findings"));
    assert!(rt.find("tools/send/0").is_some(), "Send to… stays");
    assert!(
        rt.find("tools/queue/0").is_none() && rt.find("tools/queue/1").is_none(),
        "its lines may name other code now"
    );
}

/// The newest stored AI review of local changes, whatever its revision.
fn store_last(store: &Store) -> (Revision, ai::Outcome) {
    let any = Revision::LocalChanges {
        hash: String::new(),
    };
    ai::last(store, &any, Tool::Review).expect("a stored review")
}

#[test]
fn cancel_stops_the_harness_and_try_again_recovers_from_an_error() {
    let repo = changed_repo();
    let fake = Fake::new();
    fake.review(["a.rs", "b.rs"]);
    fake.touch("quality.slow");
    fake.touch("security.slow");
    let mut rt = tools_tab(&repo, &fake);
    press(&mut rt, "tools/run");
    wait(&mut rt, "the running page", |rt| {
        rt.find("tools/running").is_some() && fake.pids().len() == 2
    });
    assert!(shows(&rt, "Running AI review"));
    press(&mut rt, "tools/cancel");
    assert!(
        rt.find("tools/summary").is_some(),
        "back to the summary card"
    );
    let start = Instant::now();
    while fake.pids().iter().any(|p| alive(p)) {
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "the harness is stopped"
        );
        std::thread::sleep(Duration::from_millis(20));
    }

    // Every specialist fails: an error page in plain words, with Try again.
    fake.remove("quality.slow");
    fake.remove("security.slow");
    fake.touch("quality.fail");
    fake.touch("security.fail");
    press(&mut rt, "tools/run");
    wait(&mut rt, "the error page", drawn("tools/error"));
    assert!(shows(&rt, "AI review could not finish"));
    fake.remove("quality.fail");
    fake.remove("security.fail");
    press(&mut rt, "tools/try-again");
    wait(&mut rt, "the findings", drawn("tools/findings"));
    assert!(shows(&rt, "Retry has no limit"));
}

/// The review tools of the repository's local changes opened again, on a stored result.
fn reopen(repo: &Repo, fake: &Fake) -> Runtime<State> {
    let mut rt = open_local(repo);
    rt.state.review_ui.engine = Some(fake.engine());
    click(&mut rt, "changes/review");
    click(&mut rt, "review/tab/tools");
    wait(&mut rt, "the saved findings", drawn("tools/findings"));
    rt
}

#[test]
fn a_cancelled_dropped_or_failed_rerun_keeps_the_finished_review() {
    let repo = changed_repo();
    let fake = Fake::new();
    fake.review(["a.rs", "b.rs"]);
    let mut rt = tools_tab(&repo, &fake);
    press(&mut rt, "tools/run");
    wait(&mut rt, "the findings", drawn("tools/findings"));
    let store = fake.store();
    let (revision, _) = store_last(&store);
    let rerun = |rt: &mut Runtime<State>| {
        press(rt, "tools/again");
        wait(rt, "the summary card", drawn("tools/summary"));
        press(rt, "tools/run");
    };
    let running = |rt: &mut Runtime<State>, pids: usize| {
        wait(rt, "the running page", |rt| {
            rt.find("tools/running").is_some() && fake.pids().len() == pids
        });
    };
    let stopped = || {
        let start = Instant::now();
        while fake.pids().iter().any(|p| alive(p)) {
            assert!(
                start.elapsed() < Duration::from_secs(10),
                "the harness is stopped"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    };
    // Opened again: the findings with no run to get them back, and the revision's own record is
    // still the finished review.
    let kept = || -> Runtime<State> {
        let runs = fake.runs();
        let rt = reopen(&repo, &fake);
        assert!(shows(&rt, "Retry has no limit") && shows(&rt, "Log leaks the key"));
        assert_eq!(fake.runs(), runs);
        let record = store
            .get(&revision, JobKind::Review)
            .expect("the revision's record");
        assert_eq!(record.status, JobStatus::Done);
        let Ok(ai::Outcome::Report(r)) = serde_json::from_value(record.result.unwrap()) else {
            panic!("a report")
        };
        assert_eq!(r.findings.len(), 2);
        rt
    };

    // Cancel.
    fake.touch("quality.slow");
    fake.touch("security.slow");
    rerun(&mut rt);
    running(&mut rt, 5);
    press(&mut rt, "tools/cancel");
    stopped();
    drop(rt);
    let mut rt = kept();

    // The run dropped mid-way (another target, or Slice quit).
    rerun(&mut rt);
    running(&mut rt, 7);
    drop(rt);
    stopped();
    let mut rt = kept();

    // Every specialist fails: the error page, and the finished review when it is opened again.
    fake.remove("quality.slow");
    fake.remove("security.slow");
    fake.touch("quality.fail");
    fake.touch("security.fail");
    rerun(&mut rt);
    wait(&mut rt, "the error page", drawn("tools/error"));
    drop(rt);
    kept();
    assert_eq!(
        fake.runs(),
        9,
        "one review of three passes, three re-runs of two"
    );
}

#[test]
fn ask_ai_keeps_follow_ups_in_one_session() {
    let repo = changed_repo();
    let fake = Fake::new();
    let mut rt = tools_tab(&repo, &fake);
    press(&mut rt, "tools/method/ask");
    press(&mut rt, "tools/prompt/0");
    wait(&mut rt, "the first answer", |rt| shows(rt, "Answer 1"));
    assert!(shows(&rt, "What changed?"));
    press(&mut rt, "tools/prompt/2");
    wait(&mut rt, "the follow-up", |rt| shows(rt, "Answer 2"));
    assert_eq!(fake.runs(), 1, "the follow-up went to the same session");
    // Newest first.
    let y = |key: &str| rt.presented(key).expect(key).0[1];
    assert!(y("tools/answer/1") < y("tools/answer/0"));
}

#[test]
fn the_tabs_switch_between_the_walkthrough_and_the_tools() {
    let repo = changed_repo();
    let fake = Fake::new();
    let mut rt = tools_tab(&repo, &fake);
    assert!(
        rt.find("tools/method/stack").is_none(),
        "no PR stack for local changes"
    );
    press(&mut rt, "review/tab/guide");
    assert!(rt.find("tools/summary").is_none());
    assert!(rt.find("review/mark").is_some(), "the walkthrough is back");
    press(&mut rt, "review/tab/tools");
    assert!(
        rt.find("tools/summary").is_some(),
        "the tools kept their state"
    );
}

/// a.rs edited on disk after Slice last looked: reading the change fails ("The checkout changed")
/// until the edit is undone or the repository is refreshed.
fn edit_unseen(repo: &Repo) {
    fs::write(repo.root.join("a.rs"), "fn a() { backoff(); }\n").unwrap();
}

fn undo_edit(repo: &Repo) {
    fs::write(repo.root.join("a.rs"), "fn a() { retry(); }\n").unwrap();
}

/// A run of AI review, then Run again with the change unreadable: the error page.
fn review_then_fail_to_read(repo: &Repo, fake: &Fake) -> Runtime<State> {
    fake.review(["a.rs", "b.rs"]);
    let mut rt = tools_tab(repo, fake);
    press(&mut rt, "tools/run");
    wait(&mut rt, "the findings", drawn("tools/findings"));
    edit_unseen(repo);
    press(&mut rt, "tools/again");
    wait(&mut rt, "the read error", drawn("tools/error"));
    assert!(shows(&rt, "The change could not be read"));
    rt
}

#[test]
fn try_again_after_a_failed_read_shows_the_summary_card_and_sends_nothing() {
    let repo = changed_repo();
    let fake = Fake::new();
    let mut rt = review_then_fail_to_read(&repo, &fake);
    let runs = fake.runs();
    undo_edit(&repo);
    press(&mut rt, "tools/try-again");
    wait(&mut rt, "the change read", |rt| {
        ["tools/summary", "tools/running", "tools/findings"]
            .iter()
            .any(|k| rt.find(k).is_some())
    });
    assert!(
        rt.find("tools/summary").is_some(),
        "what will be sent, before anything is"
    );
    assert_eq!(fake.runs(), runs, "nothing runs until Run");
}

#[test]
fn ask_ai_shows_a_failed_read_and_tries_again() {
    let repo = changed_repo();
    let fake = Fake::new();
    let mut rt = review_then_fail_to_read(&repo, &fake);
    let runs = fake.runs();
    press(&mut rt, "tools/method/ask");
    assert!(
        rt.find("tools/read-error").is_some(),
        "the error, not \"Reading the change…\""
    );
    assert!(!shows(&rt, "Reading the change…"));
    undo_edit(&repo);
    press(&mut rt, "tools/try-again");
    wait(&mut rt, "the change read", |rt| {
        rt.find("tools/read-error").is_none() && !shows(rt, "Reading the change…")
    });
    assert_eq!(fake.runs(), runs, "Try again only reads the change");
    press(&mut rt, "tools/prompt/0");
    wait(&mut rt, "the answer", |rt| shows(rt, "Answer 1"));
}

#[test]
fn run_says_why_it_waits_while_another_tool_runs() {
    let repo = changed_repo();
    let fake = Fake::new();
    fake.touch("tour.slow");
    let mut rt = tools_tab(&repo, &fake);
    press(&mut rt, "tools/method/tour");
    wait(&mut rt, "the tour's card", drawn("tools/run"));
    press(&mut rt, "tools/run");
    wait(&mut rt, "the tour running", |rt| {
        rt.find("tools/running").is_some() && fake.pids().len() == 1
    });
    press(&mut rt, "tools/method/ai");
    wait(&mut rt, "AI review's card", drawn("tools/summary"));
    assert!(
        shows(&rt, "Code tour is running. One tool runs at a time."),
        "Run says why it waits"
    );
    rt.click("tools/run");
    settle(&mut rt);
    assert_eq!(fake.runs(), 1, "Run does nothing while the tour runs");
}

/// Code tour and Semantic changes answers: stops and a change on a.rs's and b.rs's first lines.
fn explore_answers(fake: &Fake) {
    let stop = |file: &str| json!({"file": file, "start": 1, "end": 1, "title": format!("Stop {file}"), "narration": "Here.", "question": "Why?", "answer": "Retries."});
    fake.answer("tour", &json!({"stops": [stop("a.rs"), stop("b.rs")]}));
    fake.answer(
        "semantic",
        &json!({"changes": [{"kind": "changed", "name": "a", "before": "Once.", "after": "Retried.", "file": "a.rs", "start": 1, "end": 1}]}),
    );
}

fn run_tool(rt: &mut Runtime<State>, fake: &Fake, method: &str, result: &'static str) {
    press(rt, &format!("tools/method/{method}"));
    wait(rt, "the card", drawn("tools/run"));
    let runs = fake.runs();
    press(rt, "tools/run");
    wait(rt, "the result", |rt| {
        fake.runs() > runs && rt.find(result).is_some() && rt.find("tools/running").is_none()
    });
}

#[test]
fn out_of_date_results_show_no_code_at_their_old_lines() {
    let repo = changed_repo();
    let fake = Fake::new();
    fake.review(["a.rs", "b.rs"]);
    explore_answers(&fake);
    let mut rt = tools_tab(&repo, &fake);
    run_tool(&mut rt, &fake, "ai", "tools/findings");
    run_tool(&mut rt, &fake, "tour", "tools/tour");
    assert!(shows(&rt, "fn a() { retry(); }"), "the stop's code");
    run_tool(&mut rt, &fake, "semantic", "tools/semantic");
    assert!(rt.find("tools/change/0/patch").is_some());

    // The change moves on: every result is of an older revision.
    edit_unseen(&repo);
    rt.update(crate::local::refresh);
    settle(&mut rt);
    press(&mut rt, "review/tab/tools");
    wait(&mut rt, "the out-of-date note", drawn("tools/out-of-date"));
    assert!(
        rt.find("tools/change/0/patch").is_none(),
        "no patch of today's code"
    );
    press(&mut rt, "tools/method/tour");
    assert!(rt.find("tools/out-of-date").is_some());
    assert!(
        !shows(&rt, "backoff()"),
        "no code of today at the stop's old line"
    );
    press(&mut rt, "tools/method/ai");
    assert!(rt.find("tools/out-of-date").is_some());
    assert!(
        rt.find("tools/code/0").is_none(),
        "no View code at old lines"
    );
    assert!(rt.find("tools/open/0").is_some(), "the file still opens");
}

#[test]
fn a_rerun_starts_the_tour_and_the_patches_afresh() {
    let repo = changed_repo();
    let fake = Fake::new();
    explore_answers(&fake);
    let mut rt = tools_tab(&repo, &fake);
    run_tool(&mut rt, &fake, "tour", "tools/tour");
    press(&mut rt, "tools/next");
    press(&mut rt, "tools/next");
    assert!(shows(&rt, "Tour complete"));
    press(&mut rt, "tools/again");
    wait(&mut rt, "the card", drawn("tools/run"));
    let runs = fake.runs();
    press(&mut rt, "tools/run");
    wait(&mut rt, "the new tour", |rt| {
        fake.runs() > runs && rt.find("tools/tour").is_some()
    });
    assert!(!shows(&rt, "Tour complete"), "a new tour, no stop visited");

    run_tool(&mut rt, &fake, "semantic", "tools/semantic");
    press(&mut rt, "tools/change/0/patch");
    assert!(rt.find("tools/patch/0").is_some());
    press(&mut rt, "tools/again");
    wait(&mut rt, "the card", drawn("tools/run"));
    let runs = fake.runs();
    press(&mut rt, "tools/run");
    wait(&mut rt, "the new changes", |rt| {
        fake.runs() > runs && rt.find("tools/semantic").is_some()
    });
    assert!(
        rt.find("tools/patch/0").is_none(),
        "no patch open on new results"
    );
}

#[test]
fn commits_reads_again_after_a_new_commit() {
    let repo = changed_repo();
    repo.git(&["switch", "-c", "topic"]);
    repo.git(&["commit", "-m", "First on topic", "a.rs"]);
    let fake = Fake::new();
    let mut rt = tools_tab(&repo, &fake);
    press(&mut rt, "tools/method/commits");
    wait(&mut rt, "the commits", |rt| shows(rt, "First on topic"));

    repo.git(&["commit", "-m", "Second on topic", "b.rs"]);
    rt.update(crate::local::refresh);
    settle(&mut rt);
    assert_eq!(
        rt.state.local.target.as_ref().unwrap().head,
        repo.git(&["rev-parse", "HEAD"]).trim(),
        "Slice saw the commit"
    );
    wait(&mut rt, "the new commit without pressing again", |rt| {
        shows(rt, "Second on topic")
    });
    assert!(!shows(&rt, "Loading commits"));
}
