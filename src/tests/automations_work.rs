//! Automation actions run headless on a connected pull request: `work::context` + `work::run`
//! called directly (no engine), with fake harnesses, a fake connector and the fixture `gh`. The
//! review page and the tools panels are never touched; what a job leaves in the store is what
//! the pages find afterwards. Mounted under `tests::github_inbox` for its fixture rig.
use super::*;
use crate::ai::{self, Tool};
use crate::automations::store::Outcome;
use crate::automations::work::{self, Target};
use crate::automations::{Action, Engine, Job};
use crate::connectors::{Connector, Connectors, Mode};
use crate::guide::{DoorKind, HarnessChoice};
use crate::jobs::{JobKind, Revision, Store, Trigger};
use crate::tests::guide_engine::alive;
use crate::views::review::job::{self, Phase};
use slice_core::harness::Harness;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

fn trigger() -> Trigger {
    Trigger::Automation {
        rule: "r1".into(),
        name: "Nightly guide".into(),
    }
}

const LABEL: &str = "Started by automation “Nightly guide”";

fn target(head: &str) -> Target {
    Target {
        pr: 42,
        head: head.into(),
    }
}

fn run_job(job: Job, engine: Option<Engine>) -> Action {
    Action::Run { job, engine }
}

/// Runs `action` on PR #42 at `head` with the inbox's context as of now.
fn run(rt: &Runtime<State>, head: &str, action: &Action) -> Outcome {
    let ctx = work::context(&rt.state).expect("a connected inbox");
    work::run(
        &ctx,
        &target(head),
        action,
        &trigger(),
        &AtomicBool::new(false),
    )
}

/// No pull request is selected: nothing the reviewer looks at is about #42.
fn deselect(rt: &mut Runtime<State>) -> (Option<u32>, Option<String>) {
    let live = rt.state.github.live.as_mut().unwrap();
    (live.selected.take(), live.sha.take())
}

fn reselect(rt: &mut Runtime<State>, was: (Option<u32>, Option<String>)) {
    let live = rt.state.github.live.as_mut().unwrap();
    (live.selected, live.sha) = was;
    settle(rt);
}

fn wait(rt: &mut Runtime<State>, what: &str, done: impl Fn(&Runtime<State>) -> bool) {
    let until = Instant::now() + Duration::from_secs(60);
    while !done(rt) {
        assert!(Instant::now() < until, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(10));
        rt.frame(0.05);
    }
    settle(rt);
}

fn shows(rt: &Runtime<State>, label: &str) -> bool {
    rt.elements()
        .iter()
        .any(|e| !e.exiting && e.text.as_deref().is_some_and(|t| t.contains(label)))
}

fn revision(head: &str) -> Revision {
    Revision::PullRequest {
        number: 42,
        head: head.into(),
    }
}

// ---------------------------------------------------------------------------
// Guided review

#[test]
fn an_automatic_guide_runs_headless_and_the_review_page_finds_it() {
    variant(
        module_path!(),
        "an_automatic_guide_runs_headless_and_the_review_page_finds_it",
        false,
        automatic_guide,
    );
}

fn automatic_guide(opened: Opened) {
    let mut rt = opened.rt;
    connect(&mut rt);
    let fake =
        crate::tests::guide_engine::Fake::new(&crate::tests::guide_engine::guide(&["test.rs"]));
    rt.state.review_ui.engine = Some(fake.engine());
    rt.state.settings.guide.claude = HarnessChoice {
        model: Some("haiku".into()),
        effort: Some("low".into()),
    };
    let was = deselect(&mut rt);
    assert!(rt.state.review_ui.real.is_none());
    let tab = rt.state.prs_ui.tab;

    // The preferred harness with its saved model and effort.
    let out = run(&rt, "abc", &run_job(Job::Guide, None));
    assert_eq!(out, Outcome::Done("One-way door".into()));
    let argv: Vec<String> = fake.read("argv").lines().map(String::from).collect();
    let flag = |name: &str| {
        argv.iter()
            .position(|a| a == name)
            .map(|i| argv[i + 1].clone())
    };
    assert_eq!(flag("--model").as_deref(), Some("haiku"), "{argv:?}");
    assert_eq!(flag("--effort").as_deref(), Some("low"), "{argv:?}");
    assert!(
        argv.iter().any(|a| a.contains("Bash(gh pr view:*)")),
        "ReadOnlyPr: {argv:?}"
    );
    let store = Store::at(fake.engine().store);
    assert_eq!(
        store.assessed_doors(42, "abc"),
        Some(vec![Some(DoorKind::OneWay)])
    );
    assert_eq!(store.declared_door(42, "abc"), Some(None));
    let record = store
        .get(&revision("abc"), JobKind::Guide)
        .expect("a guide record");
    assert_eq!(record.trigger, trigger());
    assert!(
        rt.state.review_ui.real.is_none(),
        "the review page is untouched"
    );
    assert!(rt.state.review.as_ref().is_none_or(|r| r.real.is_none()));
    assert_eq!(rt.state.prs_ui.tab, tab, "the inbox is where it was");
    assert_eq!(fake.runs(), 1);

    // The same request again is the cached guide: nothing runs.
    let out = run(&rt, "abc", &run_job(Job::Guide, None));
    assert_eq!(out, Outcome::Done("One-way door".into()));
    assert_eq!(fake.runs(), 1, "a cached guide is not written again");

    // Opening the PR's guide finds it, and says who started it.
    reselect(&mut rt, was);
    rt.click("prs/guided-review");
    settle(&mut rt);
    rt.click("prs/generate-guide");
    settle(&mut rt);
    wait(&mut rt, "the cached guide", |rt| {
        job::ready_shown(&rt.state)
    });
    assert_eq!(fake.runs(), 1, "the page found the automatic guide");
    let x = rt.state.review_ui.real.as_ref().unwrap();
    assert!(matches!(x.phase, Phase::Ready(_)));
    let source = job::source(&rt.state, x);
    assert!(
        source.contains("cached guide") && source.contains(LABEL),
        "{source}"
    );
    assert!(shows(&rt, LABEL), "the header shows it");

    // An explicit engine: its own model, the saved effort where it names none.
    let engine = Engine {
        harness: Harness::Claude,
        model: Some("opus".into()),
        effort: None,
    };
    let out = run(&rt, "abc", &run_job(Job::Guide, Some(engine)));
    assert_eq!(out, Outcome::Done("One-way door".into()));
    assert_eq!(fake.runs(), 2);
    let argv: Vec<String> = fake.read("argv").lines().map(String::from).collect();
    let flag = |name: &str| {
        argv.iter()
            .position(|a| a == name)
            .map(|i| argv[i + 1].clone())
    };
    assert_eq!(flag("--model").as_deref(), Some("opus"), "{argv:?}");
    assert_eq!(flag("--effort").as_deref(), Some("low"), "{argv:?}");
}

#[test]
fn an_automatic_guide_stops_for_new_commits_cancel_and_failure() {
    variant(
        module_path!(),
        "an_automatic_guide_stops_for_new_commits_cancel_and_failure",
        false,
        guide_stops,
    );
}

fn guide_stops(opened: Opened) {
    let mut rt = opened.rt;
    connect(&mut rt);
    let fake =
        crate::tests::guide_engine::Fake::new(&crate::tests::guide_engine::guide(&["test.rs"]));
    rt.state.review_ui.engine = Some(fake.engine());
    let store = Store::at(fake.engine().store);

    // GitHub's head moved on: nothing runs.
    fs::write("changed", "").unwrap();
    let out = run(&rt, "abc", &run_job(Job::Guide, None));
    fs::remove_file("changed").unwrap();
    assert_eq!(
        out,
        Outcome::Cancelled("New commits on the pull request".into())
    );
    assert_eq!(fake.runs(), 0);
    assert!(store.get(&revision("abc"), JobKind::Guide).is_none());

    // Cancelled mid-job: the harness is stopped.
    fake.touch("slow");
    let ctx = work::context(&rt.state).unwrap();
    let cancel = Arc::new(AtomicBool::new(false));
    let flag = cancel.clone();
    let worker = std::thread::spawn(move || {
        work::run(
            &ctx,
            &target("abc"),
            &run_job(Job::Guide, None),
            &trigger(),
            &flag,
        )
    });
    let until = Instant::now() + Duration::from_secs(20);
    while fake.read("pid").trim().is_empty() {
        assert!(Instant::now() < until, "the harness never started");
        std::thread::sleep(Duration::from_millis(10));
    }
    std::thread::sleep(Duration::from_millis(100));
    cancel.store(true, std::sync::atomic::Ordering::Release);
    let out = worker.join().unwrap();
    assert!(matches!(out, Outcome::Cancelled(_)), "{out:?}");
    let pid = fake.read("pid").trim().to_owned();
    let until = Instant::now() + Duration::from_secs(5);
    while alive(&pid) {
        assert!(Instant::now() < until, "the harness is still running");
        std::thread::sleep(Duration::from_millis(10));
    }
    let record = store.get(&revision("abc"), JobKind::Guide).unwrap();
    assert_eq!(record.status, crate::jobs::JobStatus::Cancelled);

    // The harness fails: why, in plain words.
    fs::remove_file(fake.engine().store.parent().unwrap().join("slow")).unwrap();
    fake.touch("overload");
    let out = run(&rt, "abc", &run_job(Job::Guide, None));
    let Outcome::Failed(reason) = out else {
        panic!("{out:?}")
    };
    assert!(reason.contains("busy or over its usage limit"), "{reason}");
    assert!(store.assessed_doors(42, "abc").is_none());
}

/// Drafts often get their real description just before another rule runs: an automation takes
/// only a guide written from the same words, a person opening the PR sees either.
#[test]
fn an_automatic_guide_is_written_again_for_a_new_description() {
    variant(
        module_path!(),
        "an_automatic_guide_is_written_again_for_a_new_description",
        false,
        guide_for_new_words,
    );
}

fn guide_for_new_words(opened: Opened) {
    let mut rt = opened.rt;
    connect(&mut rt);
    let fake =
        crate::tests::guide_engine::Fake::new(&crate::tests::guide_engine::guide(&["test.rs"]));
    rt.state.review_ui.engine = Some(fake.engine());
    let was = deselect(&mut rt);
    let edit = |rt: &mut Runtime<State>, body: &str| {
        // An automation reads the pull request from GitHub, the page has it from the inbox.
        let mut detail = detail_reply();
        detail["data"]["repository"]["pullRequest"]["body"] = json!(body);
        gql("PullRequest", detail);
        for pr in &mut rt.state.github.live.as_mut().unwrap().prs {
            pr.body = body.into();
        }
    };
    let done = Outcome::Done("One-way door".into());
    edit(&mut rt, "Draft.");
    assert_eq!(run(&rt, "abc", &run_job(Job::Guide, None)), done);
    assert_eq!(run(&rt, "abc", &run_job(Job::Guide, None)), done);
    assert_eq!(fake.runs(), 1, "the same words: nothing runs");
    edit(&mut rt, "Swaps old for new.");
    assert_eq!(run(&rt, "abc", &run_job(Job::Guide, None)), done);
    assert_eq!(fake.runs(), 2, "new words: a new guide");
    assert_eq!(run(&rt, "abc", &run_job(Job::Guide, None)), done);
    assert_eq!(fake.runs(), 2);

    // A person opening the PR after another edit gets the automatic guide, with the note.
    edit(
        &mut rt,
        "Swaps old for new.

## Summary by a bot",
    );
    reselect(&mut rt, was);
    rt.update(|s, tx| job::open(s, crate::guide::ReviewTarget::PullRequest(42), tx));
    wait(&mut rt, "the guide or its card", |rt| {
        rt.state
            .review_ui
            .real
            .as_ref()
            .is_some_and(|x| matches!(x.phase, Phase::Idle(_) | Phase::Ready(_)))
    });
    assert!(job::ready_shown(&rt.state), "the guide, not the card");
    assert_eq!(fake.runs(), 2);
    let source = job::source(&rt.state, rt.state.review_ui.real.as_ref().unwrap());
    assert!(
        source.contains(LABEL)
            && shows(
                &rt,
                "This guide was written before the title or description changed."
            ),
        "{source}"
    );
}

// ---------------------------------------------------------------------------
// AI review, Custom review, Send findings

#[test]
fn automatic_reviews_store_findings_and_send_them_once() {
    variant(
        module_path!(),
        "automatic_reviews_store_findings_and_send_them_once",
        false,
        reviews_and_send,
    );
}

/// A Background connector that records its arguments and stdin in the fixture folder.
fn recorder() -> Connector {
    let dir = env::current_dir().unwrap();
    let path = dir.join("recorder");
    script(
        &path,
        &format!(
            "#!/bin/sh\nprintf '%s\\n' \"$@\" > '{0}/rec-argv'\ncat > '{0}/rec-stdin'\n",
            dir.display()
        ),
    );
    Connector {
        id: "c1".into(),
        name: "Recorder".into(),
        command: format!("{} thread {{pr}} -", path.display()),
        mode: Mode::Background,
        session: None,
    }
}

fn reviews_and_send(opened: Opened) {
    let mut rt = opened.rt;
    connect(&mut rt);
    let fake = crate::tests::ai_ui::Fake::new();
    fake.review(["test.rs", "test.rs"]);
    rt.state.review_ui.engine = Some(fake.engine());
    rt.state.connectors.list.push(recorder());
    let location = rt.state.github.live.as_ref().unwrap().repo.location.clone();
    ai::Rules::open(&location)
        .set(&["Never log payment details.".to_owned()])
        .unwrap();
    let was = deselect(&mut rt);
    let send = Action::SendFindings {
        connector: "c1".into(),
    };

    // Nothing to send yet.
    assert_eq!(
        run(&rt, "abc", &send),
        Outcome::Skipped("No findings to send".into())
    );
    assert!(!Path::new("rec-stdin").exists());

    // AI review: findings stored with the trigger.
    let out = run(&rt, "abc", &run_job(Job::AiReview, None));
    assert_eq!(out, Outcome::Done("2 findings".into()));
    let (_, outcome) =
        ai::last(&fake.store(), &revision("abc"), Tool::Review).expect("a stored review");
    let ai::Outcome::Report(report) = outcome else {
        panic!("a report")
    };
    assert_eq!(report.findings.len(), 2);
    let record = fake.store().get(&revision("abc"), JobKind::Review).unwrap();
    assert_eq!(record.trigger, trigger());

    // Sent to the connector, recorded in its log; the same findings again are skipped.
    assert_eq!(
        run(&rt, "abc", &send),
        Outcome::Done("Sent to Recorder".into())
    );
    let stdin = fs::read_to_string("rec-stdin").unwrap();
    assert!(
        stdin.contains("Retry has no limit") && stdin.contains("Log leaks the key"),
        "{stdin}"
    );
    let argv = fs::read_to_string("rec-argv").unwrap();
    assert_eq!(argv, "thread\n42\n-\n");
    let dir = rt.state.connectors.dir.clone().expect("a config folder");
    let log = Connectors::at(dir).log;
    assert_eq!(log.entries.len(), 1);
    assert_eq!(log.entries[0].connector, "c1");
    assert_eq!(log.entries[0].keys.len(), 2);
    fs::remove_file("rec-stdin").unwrap();
    assert_eq!(
        run(&rt, "abc", &send),
        Outcome::Skipped("Already sent to Recorder".into())
    );
    assert!(!Path::new("rec-stdin").exists());

    // Custom review with the repository's rules.
    fake.answer(
        "custom",
        &json!({"findings": [{"file": "test.rs", "start": 1, "end": 1, "severity": "warning",
            "title": "Logs the card", "body": "Because.", "rule": 1}]}),
    );
    let out = run(&rt, "abc", &run_job(Job::CustomReview, None));
    assert_eq!(out, Outcome::Done("1 finding".into()));
    let record = fake.store().get(&revision("abc"), JobKind::Custom).unwrap();
    assert_eq!(record.trigger, trigger());

    // The tools tab shows the stored AI review, and who started it.
    reselect(&mut rt, was);
    rt.click("prs/tools-tab");
    settle(&mut rt);
    wait(&mut rt, "the findings", |rt| {
        rt.find("tools/findings").is_some()
    });
    assert!(shows(&rt, "Retry has no limit"));
    assert!(shows(&rt, LABEL), "the results header names the automation");
    assert_eq!(fake.runs(), 3 + 1, "the page ran nothing");
}

// ---------------------------------------------------------------------------
// Door status

#[test]
fn the_assessed_door_is_published_as_a_commit_status() {
    variant(
        module_path!(),
        "the_assessed_door_is_published_as_a_commit_status",
        false,
        publish_door,
    );
}

fn publish_door(opened: Opened) {
    // A status needs a commit id: the fixture's heads become hex ones.
    let gh = fs::read_to_string("gh").unwrap();
    let gh = gh
        .replacen("sha=abc\n", "sha=abc1234\n", 1)
        .replacen("sha=def;", "sha=def5678;", 1);
    script(Path::new("gh"), &gh);
    let mut rt = opened.rt;
    connect(&mut rt);
    let fake =
        crate::tests::guide_engine::Fake::new(&crate::tests::guide_engine::guide(&["test.rs"]));
    rt.state.review_ui.engine = Some(fake.engine());
    let store = Store::at(fake.engine().store);
    let requests = || fs::read_to_string("requests").unwrap_or_default();

    // No guide yet: nothing to publish, nothing written.
    let out = run(&rt, "abc1234", &Action::PublishDoor);
    assert_eq!(out, Outcome::Skipped("No assessed door yet".into()));
    assert_eq!(requests(), "");

    store
        .set_doors(
            42,
            "abc1234",
            None,
            &[Some(DoorKind::TwoWay), Some(DoorKind::OneWay)],
        )
        .unwrap();
    let out = run(&rt, "abc1234", &Action::PublishDoor);
    assert_eq!(out, Outcome::Done("Published one-way door".into()));
    assert_eq!(requests(), "POST repos/test/project/statuses/abc1234\n");
    let body: Value = serde_json::from_str(
        fs::read_to_string("request-bodies")
            .unwrap()
            .lines()
            .last()
            .unwrap(),
    )
    .unwrap();
    assert_eq!(body["state"], "success");
    assert_eq!(body["context"], "Slice / door");
    assert_eq!(body["description"], "One-way door");

    // GitHub refuses the write.
    fs::write("reject", "").unwrap();
    let out = run(&rt, "abc1234", &Action::PublishDoor);
    fs::remove_file("reject").unwrap();
    assert_eq!(out, Outcome::Failed("Permission denied".into()));
}
