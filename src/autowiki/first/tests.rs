//! A first wiki in the real app loop, with a stand-in for the machine that holds the repository: nothing here runs Git
//! or a coding tool.

pub(in crate::autowiki) mod fake;
mod trouble;

use super::*;

use crate::autowiki::{Refusal, Store};
use crate::local::Location;
use crate::slots::MAX_RUNNING;
use fake::{Fake, error, job_use};
use rune::{App, Env, Runtime};
use slice_core::harness::Harness;
use slice_core::job::JobErrorKind;
use slice_core::wiki::plan::{JobKind, LeftOut};
use slice_core::wiki::setup::{self, Setup};
use slice_core::wiki::{NEW_GROUP, Origin, Page, Signed, Text};
use std::fs;
use std::path::{Path, PathBuf};

const WITHIN: Duration = Duration::from_secs(20);

pub(in crate::autowiki) fn planned(title: &str) -> Planned {
    Planned {
        default: setup::DEFAULTS
            .iter()
            .find(|d| d.title == Some(title))
            .map(|d| d.id),
        title: title.into(),
        group: "Engineering".into(),
        questions: vec![format!("What is {title}?")],
        start_from: Vec::new(),
    }
}

pub(in crate::autowiki) fn location() -> Location {
    Location::Local("/repo".into())
}

pub(in crate::autowiki) fn store(config: &Path) -> Store {
    Store::new(config, &location())
}

/// A window on the repository, its wiki in `config`.
pub(in crate::autowiki) fn window(fake: &Arc<Fake>, config: Option<&Path>) -> Runtime<State> {
    let mut rt = App::new(crate::spec()).headless_runtime((1440.0, 900.0), Env::new(true, 1.0));
    rt.frame(0.0);
    rt.state.local.set_location(Some(location()));
    rt.state.review_ui.engine = Some(job::Engine {
        tools: slice_core::harness::Tools::fixture(Path::new("no-tools")),
        harness: Harness::Claude,
        store: PathBuf::new(),
    });
    rt.state.autowiki = Wiki::open(config.map(store));
    rt.state.autowiki.first_work.machine = Some(fake.clone());
    rt
}

pub(in crate::autowiki) fn wait(
    rt: &mut Runtime<State>,
    what: &str,
    done: impl Fn(&State) -> bool,
) {
    let until = Instant::now() + WITHIN;
    while !done(&rt.state) {
        assert!(Instant::now() < until, "stuck waiting for {what}");
        std::thread::sleep(Duration::from_millis(3));
        rt.frame(0.1);
    }
}

pub(in crate::autowiki) fn settled(what: &str, done: impl Fn() -> bool) {
    let until = Instant::now() + WITHIN;
    while !done() {
        assert!(Instant::now() < until, "stuck waiting for {what}");
        std::thread::sleep(Duration::from_millis(3));
    }
}

fn outlined(rt: &mut Runtime<State>) {
    rt.update(plan);
    assert!(matches!(rt.state.autowiki.first, First::Planning(_)));
    wait(rt, "the outline", |s| {
        matches!(s.autowiki.first, First::Planned(_))
    });
}

/// Outlined and confirmed.
fn generating(fake: &Arc<Fake>, config: Option<&Path>) -> Runtime<State> {
    let mut rt = window(fake, config);
    let hold = fake.hold.swap(false, Ordering::AcqRel);
    outlined(&mut rt);
    fake.hold(hold);
    rt.update(generate);
    assert!(matches!(rt.state.autowiki.first, First::Writing(_)));
    rt
}

/// No run is left, and the pages on disk have been read.
fn finished(s: &State) -> bool {
    matches!(s.autowiki.first, First::None) && !s.autowiki.busy()
}

fn paused(s: &State) -> Option<&Record> {
    match &s.autowiki.first {
        First::Paused(record) => Some(record),
        _ => None,
    }
}

fn wait_paused(rt: &mut Runtime<State>) -> Record {
    wait(rt, "the run to pause", |s| {
        paused(s).is_some() && !s.autowiki.busy()
    });
    paused(&rt.state).unwrap().clone()
}

fn proposed(rt: &mut Runtime<State>) -> &mut Proposed {
    match &mut rt.state.autowiki.first {
        First::Planned(p) => p,
        _ => panic!("no outline"),
    }
}

fn titles(s: &State) -> Vec<&str> {
    let mut pages: Vec<&Page> = s.autowiki.pages.iter().collect();
    pages.sort_by_key(|p| p.order);
    pages.into_iter().map(Page::title).collect()
}

pub(in crate::autowiki) fn toasted(s: &State, text: &str) -> bool {
    s.toasts.iter().any(|t| t.message.contains(text))
}

pub(in crate::autowiki) fn by_hand(title: &str) -> Page {
    let text = Text {
        title: title.into(),
        body: "Mine.\n".into(),
        summary: String::new(),
    };
    let by = Signed {
        name: "kk".into(),
        initials: "KK".into(),
        at: 1,
    };
    Page::new(new_id(), NEW_GROUP, 4, text, by, Origin::Person)
}

pub(in crate::autowiki) fn folder(config: &Path) -> PathBuf {
    let dirs = fs::read_dir(config.join("wiki")).unwrap();
    dirs.map(|d| d.unwrap().path()).next().unwrap()
}

/// The first run as it is on disk.
fn on_disk(config: &Path) -> Record {
    store(config).last_run().unwrap().record
}

#[test]
fn a_confirmed_outline_becomes_pages_two_at_once() {
    let dir = tempfile::tempdir().unwrap();
    let fake = Fake::held(&["Overview", "Refunds", "Testing", "Project map"]);
    let mut rt = window(&fake, Some(dir.path()));
    rt.update(plan);
    wait(
        &mut rt,
        "progress",
        |s| matches!(&s.autowiki.first, First::Planning(p) if p.progress == ["Reading README.md"]),
    );
    fake.hold(false);
    wait(&mut rt, "the outline", |s| {
        matches!(s.autowiki.first, First::Planned(_))
    });
    let p = proposed(&mut rt);
    assert_eq!(p.place, "This computer");
    assert_eq!((p.minutes, p.rows.len()), (None, 4));
    assert_eq!(
        fake.copies(),
        1,
        "the pages are written from the outline's copy"
    );

    fake.hold(true);
    rt.update(generate);
    wait(&mut rt, "two jobs", |s| match &s.autowiki.first {
        First::Writing(w) => w.running.iter().filter(|(_, d)| !d.is_empty()).count() == 2,
        _ => false,
    });
    let record = on_disk(dir.path());
    assert_eq!((record.pages.len(), record.done()), (4, 0), "saved first");
    fake.hold(false);
    wait(&mut rt, "the wiki", finished);
    assert!(toasted(&rt.state, "Your wiki is ready"));
    assert_eq!(
        titles(&rt.state),
        ["Overview", "Refunds", "Testing", "Project map"]
    );
    assert_eq!(fake.seen(|s| s.most), MAX_RUNNING);

    let page = rt.state.autowiki.find("Refunds").unwrap();
    assert_eq!(page.current().author, "AutoWiki");
    assert_eq!(page.baseline.as_deref(), Some("c1"));
    assert_eq!(page.gaps, ["Who uses it?"]);
    assert!(
        matches!(&page.current().origin, Origin::AutoWiki(w) if w.commit == "c1" && w.prs.is_empty())
    );
    let record = on_disk(dir.path());
    assert!(record.finished.is_some() && !record.unfinished());
    assert_eq!(record.jobs.len(), 1 + 4 * 2, "the outline's job too");
    let head: serde_json::Value =
        serde_json::from_slice(&fs::read(folder(dir.path()).join("wiki.json")).unwrap()).unwrap();
    assert_eq!(
        (&head["branch"], &head["commit"]),
        (&"main".into(), &"c1".into())
    );
    settled("the copy to go", || fake.copies() == 0);
    // Each page knows of the others, and never of itself.
    let request = fake.seen(|s| s.requests[0].clone());
    assert!(request.others.iter().all(|(t, _)| *t != request.page.title));
    assert_eq!(request.others.len(), 3);
}

#[test]
fn an_automation_goes_before_the_next_page() {
    let dir = tempfile::tempdir().unwrap();
    let fake = Fake::held(&["One", "Two", "Three"]);
    let mut rt = generating(&fake, Some(dir.path()));
    settled("two jobs", || fake.started().len() == 2);
    let slots = rt.state.local.slots.clone();
    assert!(slots.first().is_none(), "both places are taken");
    fake.pass();
    let mut review = None;
    settled("the review's place", || fake.seen(|s| s.running) == 1);
    std::thread::sleep(Duration::from_millis(150));
    assert_eq!(fake.started().len(), 2, "the page waits");
    settled_with(&mut review, || slots.first());
    fake.pass();
    settled("the third page", || fake.started().len() == 3);
    assert_eq!(fake.seen(|s| s.most), MAX_RUNNING);
    fake.hold(false);
    wait(&mut rt, "the wiki", finished);
    assert_eq!(rt.state.autowiki.pages.len(), 3);
}

fn settled_with<T>(into: &mut Option<T>, get: impl Fn() -> Option<T>) {
    let until = Instant::now() + WITHIN;
    while into.is_none() {
        assert!(Instant::now() < until, "stuck waiting");
        std::thread::sleep(Duration::from_millis(3));
        *into = get();
    }
}

#[test]
fn stop_keeps_the_finished_pages_and_resume_writes_only_the_rest() {
    let dir = tempfile::tempdir().unwrap();
    let fake = Fake::held(&["One", "Two", "Three", "Four"]);
    let mut rt = generating(&fake, Some(dir.path()));
    settled("two jobs", || fake.started().len() == 2);
    fake.pass();
    wait(&mut rt, "a finished page to show", |s| {
        s.autowiki.pages.len() == 1
    });
    rt.update(|s, _| stop(s));
    assert!(matches!(&rt.state.autowiki.first, First::Writing(w) if w.stopping));
    let record = wait_paused(&mut rt);
    assert_eq!(
        (record.done(), record.stopped, record.finished),
        (1, None, None)
    );
    settled("the copy to go", || fake.copies() == 0);

    let kept = rt.state.autowiki.pages[0].title().to_owned();
    *fake.commit.lock().unwrap() = "c2".into();
    fake.hold(false);
    fake.seen(|s| s.pages.clear());
    rt.update(resume);
    wait(&mut rt, "the wiki", finished);
    let mut again = fake.started();
    again.sort();
    assert_eq!(again.len(), 3);
    assert!(
        !again.contains(&kept),
        "a finished page isn't written again"
    );
    assert_eq!(titles(&rt.state), ["One", "Two", "Three", "Four"]);
    assert_eq!(
        fake.seen(|s| s.asked.clone()),
        [None, Some("c1".into())],
        "the commit the first pages describe"
    );
    let baselines: Vec<_> = rt
        .state
        .autowiki
        .pages
        .iter()
        .map(|p| p.baseline.clone())
        .collect();
    assert_eq!(baselines, vec![Some("c1".to_owned()); 4]);
}

#[test]
fn a_usage_limit_stops_everything_and_says_so_after_a_restart() {
    for kind in [
        JobErrorKind::Limited,
        JobErrorKind::SignedOut,
        JobErrorKind::NotInstalled,
    ] {
        let dir = tempfile::tempdir().unwrap();
        let fake = Fake::held(&["One", "Two", "Three", "Four"]);
        fake.fail(
            "Two",
            vec![error(kind, "Claude Code is over its usage limit.")],
        );
        let mut rt = generating(&fake, Some(dir.path()));
        settled("two jobs", || fake.started().len() == 2);
        fake.pass();
        fake.pass();
        let record = wait_paused(&mut rt);
        assert_eq!(
            record.stopped.as_deref(),
            Some("Claude Code is over its usage limit.")
        );
        assert!(
            record
                .pages
                .iter()
                .all(|p| !matches!(p.state, PageState::Failed { .. }))
        );
        assert!(fake.started().len() <= 3, "nothing starts after it");
        drop(rt);
        let rt = window(&fake, Some(dir.path()));
        assert_eq!(paused(&rt.state), Some(&record), "as before the restart");
    }
}

#[test]
fn a_failed_page_leaves_the_others_and_is_tried_again_by_resume() {
    let dir = tempfile::tempdir().unwrap();
    let fake = Fake::new(&["One", "Two", "Three"]);
    fake.fail(
        "Two",
        vec![error(JobErrorKind::InvalidOutput, "No usable answer.")],
    );
    let mut rt = generating(&fake, Some(dir.path()));
    let record = wait_paused(&mut rt);
    assert_eq!(
        record.pages[1].state,
        PageState::Failed {
            why: "No usable answer.".into()
        }
    );
    assert_eq!(record.done(), 2);
    assert!(record.finished.is_some() && record.stopped.is_none());
    assert!(
        !folder(dir.path()).join("wiki.json").exists(),
        "not complete"
    );
    rt.update(resume);
    wait(&mut rt, "the wiki", finished);
    assert_eq!(titles(&rt.state), ["One", "Two", "Three"]);
    assert_eq!(fake.started().len(), 4);
}

#[test]
fn dropping_the_window_mid_run_removes_the_copy_and_the_next_one_can_resume() {
    let dir = tempfile::tempdir().unwrap();
    let fake = Fake::held(&["One", "Two", "Three"]);
    let mut rt = generating(&fake, Some(dir.path()));
    settled("two jobs", || fake.started().len() == 2);
    fake.pass();
    wait(&mut rt, "a page", |s| s.autowiki.pages.len() == 1);
    drop(rt);
    assert_eq!((fake.copies(), fake.seen(|s| s.running)), (0, 0));

    fake.hold(false);
    let mut rt = window(&fake, Some(dir.path()));
    assert_eq!(paused(&rt.state).unwrap().done(), 1);
    assert_eq!(rt.state.autowiki.pages.len(), 1);
    rt.update(resume);
    wait(&mut rt, "the wiki", finished);
    assert_eq!(rt.state.autowiki.pages.len(), 3);
}

#[test]
fn quitting_ends_the_jobs_and_removes_the_copies_without_dropping_anything() {
    let dir = tempfile::tempdir().unwrap();
    let fake = Fake::held(&["One", "Two", "Three"]);
    let mut rt = generating(&fake, Some(dir.path()));
    settled("two jobs", || fake.started().len() == 2);
    quit(&mut rt.state);
    assert_eq!((fake.copies(), fake.seen(|s| s.running)), (0, 0));
    assert!(on_disk(dir.path()).unfinished());

    // An outline nobody confirmed has a copy too.
    let dir = tempfile::tempdir().unwrap();
    let fake = Fake::new(&["One"]);
    let mut rt = window(&fake, Some(dir.path()));
    outlined(&mut rt);
    assert_eq!(fake.copies(), 1);
    quit(&mut rt.state);
    assert_eq!(fake.copies(), 0);
    let mut rt = window(&fake, Some(dir.path()));
    rt.update(plan);
    settled("the outline, which nobody looks at", || {
        rt.state.autowiki.first_work.threads.0.borrow()[0].is_finished()
    });
    quit(&mut rt.state);
    assert_eq!(fake.copies(), 0);
}

#[test]
fn a_page_saved_just_before_a_crash_is_not_written_twice() {
    let dir = tempfile::tempdir().unwrap();
    let fake = Fake::held(&["One", "Two"]);
    let rt = generating(&fake, Some(dir.path()));
    settled("two jobs", || fake.started().len() == 2);
    drop(rt);
    let id = on_disk(dir.path()).pages[0].id;
    let saved = Page {
        id,
        ..by_hand("One")
    };
    store(dir.path()).create(&saved).unwrap();
    fake.seen(|s| s.pages.clear());
    fake.hold(false);
    let mut rt = window(&fake, Some(dir.path()));
    rt.update(resume);
    wait(&mut rt, "the wiki", finished);
    assert_eq!(fake.started(), ["Two"]);
    assert_eq!(rt.state.autowiki.page(id).unwrap().body(), "Mine.\n");
}

#[test]
fn a_second_window_follows_the_run_and_never_starts_it() {
    let dir = tempfile::tempdir().unwrap();
    let fake = Fake::held(&["One", "Two", "Three"]);
    let mut rt = generating(&fake, Some(dir.path()));
    settled("two jobs", || fake.started().len() == 2);
    let mut other = window(&fake, Some(dir.path()));
    assert!(matches!(other.state.autowiki.first, First::Elsewhere(_)));
    other.update(resume);
    other.update(plan);
    other.update(|s, _| dismiss(s));
    assert!(matches!(other.state.autowiki.first, First::Elsewhere(_)));
    fake.pass();
    wait(&mut rt, "a page", |s| s.autowiki.pages.len() == 1);
    wait(&mut other, "the page in the other window", |s| {
        s.autowiki.pages.len() == 1
    });
    fake.hold(false);
    wait(&mut rt, "the wiki", finished);
    wait(&mut other, "the wiki in the other window", finished);
    assert_eq!(other.state.autowiki.pages.len(), 3);
    assert_eq!(fake.started().len(), 3);
}

#[test]
fn a_run_whose_window_closed_can_be_resumed_from_another() {
    let dir = tempfile::tempdir().unwrap();
    let fake = Fake::held(&["One", "Two"]);
    let rt = generating(&fake, Some(dir.path()));
    settled("two jobs", || fake.started().len() == 2);
    let mut other = window(&fake, Some(dir.path()));
    drop(rt);
    wait_paused(&mut other);
    fake.hold(false);
    other.update(resume);
    wait(&mut other, "the wiki", finished);
    assert_eq!(other.state.autowiki.pages.len(), 2);
}

#[test]
fn two_windows_with_an_outline_write_one_wiki() {
    let dir = tempfile::tempdir().unwrap();
    let fake = Fake::held(&["One", "Two"]);
    let (mut late, mut later) = (
        window(&fake, Some(dir.path())),
        window(&fake, Some(dir.path())),
    );
    fake.hold(false);
    outlined(&mut late);
    outlined(&mut later);
    fake.hold(true);
    let mut rt = generating(&fake, Some(dir.path()));
    settled("two jobs", || fake.started().len() == 2);
    late.update(generate);
    wait(&mut late, "the run in the first window", |s| {
        matches!(s.autowiki.first, First::Elsewhere(_))
    });
    fake.hold(false);
    wait(&mut rt, "the wiki", finished);
    assert_eq!(fake.started().len(), 2);

    // Too late for that: each page is there already.
    let mut other = later;
    other.update(generate);
    let record = wait_paused(&mut other);
    let taken = "You already have a page named One.";
    assert!(matches!(&record.pages[0].state, PageState::Failed { why } if why == taken));
    assert_eq!(other.state.autowiki.pages.len(), 2, "nothing twice");
    assert_eq!(fake.started().len(), 2, "and no job for it");

    // Dismissing keeps the wiki and forgets the pages that failed.
    other.update(|s, _| dismiss(s));
    assert!(matches!(other.state.autowiki.first, First::None));
    wait(&mut other, "the record", |s| {
        s.autowiki.first_work.task.is_none()
    });
    wait(&mut other, "the pages again", finished);
    drop(other);
    assert!(finished(&window(&fake, Some(dir.path())).state));
}

#[test]
fn a_run_goes_on_while_another_repository_is_open() {
    let dir = tempfile::tempdir().unwrap();
    let repo = crate::local::fixture::Repo::new();
    let fake = Fake::held(&["One", "Two", "Three"]);
    let mut rt = crate::local::tests::open_local_after(&repo, |s| {
        s.local.config = Some(dir.path().to_owned());
    });
    rt.state.review_ui.engine = Some(job::Engine {
        tools: slice_core::harness::Tools::fixture(Path::new("no-tools")),
        harness: Harness::Claude,
        store: PathBuf::new(),
    });
    rt.state.autowiki.first_work.machine = Some(fake.clone());
    fake.hold(false);
    outlined(&mut rt);
    fake.hold(true);
    rt.update(generate);
    settled("two jobs", || fake.started().len() == 2);
    let here = rt.state.local.location().unwrap().clone();
    let slots = rt.state.local.slots.clone();

    let second = crate::local::fixture::Repo::new();
    let path = second.root.clone();
    rt.update(|s, tx| crate::local::open(s, crate::local::Open::Existing(path), tx));
    crate::local::tests::settle(&mut rt);
    assert_ne!(rt.state.local.location(), Some(&here));
    assert!(finished(&rt.state) && rt.state.autowiki.pages.is_empty());
    assert!(slots.first().is_none(), "its jobs still have both places");
    slots.first_done();

    fake.hold(false);
    let saved = Store::new(dir.path(), &here);
    settled("the pages", || {
        saved
            .last_run()
            .is_some_and(|run| !run.record.unfinished() && !run.held)
    });
    let path = repo.root.clone();
    rt.update(|s, tx| crate::local::open(s, crate::local::Open::Existing(path), tx));
    crate::local::tests::settle(&mut rt);
    wait(&mut rt, "the wiki", finished);
    assert_eq!(titles(&rt.state), ["One", "Two", "Three"]);
    assert!(toasted(&rt.state, "Your wiki is ready"));
}

#[test]
fn a_lost_connection_gets_one_new_copy_at_the_same_commit() {
    let dir = tempfile::tempdir().unwrap();
    let fake = Fake::held(&["One", "Two", "Three"]);
    let gone = || error(JobErrorKind::Failed, "Lost connection to devbox.");
    for title in ["One", "Two"] {
        fake.fail(title, vec![gone()]);
    }
    let mut rt = generating(&fake, Some(dir.path()));
    settled("two jobs", || fake.started().len() == 2);
    *fake.commit.lock().unwrap() = "c2".into();
    fake.lost.store(true, Ordering::Release);
    fake.hold(false);
    wait(&mut rt, "the wiki", finished);
    assert_eq!(rt.state.autowiki.pages.len(), 3);
    assert_eq!(
        fake.seen(|s| s.asked.clone())[..2],
        [None, Some("c1".into())]
    );
    settled("both copies to go", || fake.copies() == 0);

    // It doesn't come back.
    let dir = tempfile::tempdir().unwrap();
    let fake = Fake::held(&["One", "Two"]);
    fake.fail("One", vec![gone()]);
    let mut rt = generating(&fake, Some(dir.path()));
    settled("two jobs", || fake.started().len() == 2);
    fake.lost.store(true, Ordering::Release);
    *fake.unreachable.lock().unwrap() = Some("Couldn't reach devbox.".into());
    fake.hold(false);
    let record = wait_paused(&mut rt);
    assert_eq!(record.stopped.as_deref(), Some("Couldn't reach devbox."));
    assert_eq!(record.pages[0].state, PageState::Waiting);

    rt.update(resume);
    let record = wait_paused(&mut rt);
    assert_eq!(record.stopped.as_deref(), Some("Couldn't reach devbox."));
    assert_eq!(record.pages[0].state, PageState::Waiting);
}

#[test]
fn a_resumed_page_records_the_newer_commit_when_the_old_one_is_gone() {
    let dir = tempfile::tempdir().unwrap();
    let fake = Fake::new(&["One", "Two"]);
    fake.fail("Two", vec![error(JobErrorKind::TimedOut, "Too slow.")]);
    let mut rt = generating(&fake, Some(dir.path()));
    wait_paused(&mut rt);
    *fake.commit.lock().unwrap() = "c2".into();
    fake.rewritten.store(true, Ordering::Release);
    rt.update(resume);
    wait(&mut rt, "the wiki", finished);
    let baseline = |title| rt.state.autowiki.find(title).unwrap().baseline.clone();
    assert_eq!(baseline("One").as_deref(), Some("c1"));
    assert_eq!(baseline("Two").as_deref(), Some("c2"));
    assert_eq!(
        on_disk(dir.path()).commit,
        "c1",
        "updates start from the older one"
    );
}

#[test]
fn a_title_that_is_taken_is_off_and_says_why_when_switched_on() {
    let dir = tempfile::tempdir().unwrap();
    store(dir.path()).create(&by_hand("Over-view")).unwrap();
    let fake = Fake::new(&["Over view", "Testing", "Refunds"]);
    let mut rt = window(&fake, Some(dir.path()));
    outlined(&mut rt);
    assert_eq!(
        proposed(&mut rt)
            .rows
            .iter()
            .map(|r| r.on)
            .collect::<Vec<_>>(),
        [false, true, true]
    );
    assert_eq!(row_error(&rt.state, 0), None, "it is off");
    proposed(&mut rt).rows[0].on = true;
    assert_eq!(
        row_error(&rt.state, 0).as_deref(),
        Some("You already have a page named Over-view.")
    );
    rt.update(generate);
    assert!(
        matches!(rt.state.autowiki.first, First::Planned(_)),
        "nothing starts"
    );

    let p = proposed(&mut rt);
    p.rows[0].plan.title = " refunds ".into();
    assert!(row_error(&rt.state, 0).is_some() && row_error(&rt.state, 2).is_some());
    for bad in ["", "   ", "a|b", "[[x]]", "- _"] {
        proposed(&mut rt).rows[0].plan.title = bad.into();
        assert!(row_error(&rt.state, 0).is_some(), "{bad:?}");
    }
    let p = proposed(&mut rt);
    p.rows[0].plan.title = "  Welcome  ".into();
    p.rows[0].plan.questions = vec![" ".into()];
    assert!(row_error(&rt.state, 0).is_some(), "no question");
    proposed(&mut rt).rows[0].plan.questions = vec![" ".into(), " What is it? ".into()];
    assert_eq!(row_error(&rt.state, 0), None);
    assert_eq!(row_error(&rt.state, 99), None);
    rt.update(generate);
    wait(&mut rt, "the wiki", finished);
    let page = rt.state.autowiki.find("Welcome").unwrap();
    assert_eq!(page.title(), "Welcome", "without the spaces");
    assert_eq!(page.questions, [Question::Own("What is it?".into())]);
    assert_eq!(titles(&rt.state)[0], "Over-view", "new pages list after it");
    let request = fake.seen(|s| s.requests[0].clone());
    assert!(request.others.iter().any(|(t, _)| t == "Over-view"));
}

#[test]
fn switching_default_pages_off_and_on_is_kept_in_the_setup() {
    let dir = tempfile::tempdir().unwrap();
    let store = store(dir.path());
    let before = Setup {
        off: vec![DefaultId::Dependencies],
        instructions: vec!["Use British English.".into()],
        skip: vec!["private/**".into()],
        ..Setup::default()
    };
    store.save_setup(&before).unwrap();
    let fake = Fake::new(&["Overview", "Testing"]);
    let feature = |title: &str| Planned {
        default: Some(DefaultId::Features),
        ..planned(title)
    };
    if let Ok(outline) = &mut *fake.outline.lock().unwrap() {
        outline
            .pages
            .extend([feature("Refunds"), feature("Payouts")]);
        outline.left_out = vec![LeftOut {
            page: DefaultId::Release,
            reason: "No build files.".into(),
        }];
    }
    let mut rt = window(&fake, Some(dir.path()));
    outlined(&mut rt);
    assert_eq!(
        fake.seen(|s| s.plans[0].off.clone()),
        [DefaultId::Dependencies]
    );
    let p = proposed(&mut rt);
    let row = |p: &mut Proposed, title: &str| p.rows.iter().position(|r| r.plan.title == title);
    let release = row(p, "Release and deployment").unwrap();
    assert_eq!(p.rows[release].left_out.as_deref(), Some("No build files."));
    assert!(!p.rows[release].on);
    let groups: Vec<_> = p.rows.iter().map(|r| r.plan.group.as_str()).collect();
    assert!(groups.is_sorted(), "Engineering, then Process: {groups:?}");
    let (testing, refunds, dependencies) = (
        row(p, "Testing").unwrap(),
        row(p, "Refunds").unwrap(),
        row(p, "Dependencies").unwrap(),
    );
    p.rows[testing].on = false;
    p.rows[refunds].on = false;
    p.rows[dependencies].on = true;
    rt.update(generate);
    wait(&mut rt, "the wiki", finished);
    assert_eq!(
        store.setup().unwrap(),
        Setup {
            off: vec![DefaultId::Testing],
            ..before
        },
        "one feature page is still on, and one the outline left out isn't off"
    );
    assert_eq!(titles(&rt.state), ["Overview", "Payouts", "Dependencies"]);
    assert!(fake.seen(|s| s.requests.iter().all(|r| r.skip == ["private/**"])));
}

#[test]
fn a_broken_setup_file_names_its_line_and_is_never_overwritten() {
    let dir = tempfile::tempdir().unwrap();
    let store = store(dir.path());
    store.save_setup(&Setup::default()).unwrap();
    let file = folder(dir.path()).join("setup.yml");
    let good = fs::read(&file).unwrap();
    let fake = Fake::new(&["Overview", "Testing"]);
    let mut rt = window(&fake, Some(dir.path()));
    let broken = "version: 1\nnonsense: 3\n";
    fs::write(&file, broken).unwrap();
    rt.update(plan);
    wait(
        &mut rt,
        "the error",
        |s| matches!(&s.autowiki.first, First::NoPlan(why) if why.contains("setup.yml") && why.contains("line 2")),
    );
    assert_eq!(fake.copies(), 0);
    assert!(matches!(
        store.save_setup(&Setup::default()),
        Err(Refusal::Failed(_))
    ));

    // Broken only after the outline was made: the outline stays.
    fs::write(&file, good).unwrap();
    outlined(&mut rt);
    fs::write(&file, broken).unwrap();
    proposed(&mut rt).rows[1].on = false;
    rt.update(generate);
    wait(&mut rt, "the outline again", |s| {
        matches!(s.autowiki.first, First::Planned(_))
    });
    assert!(toasted(&rt.state, "line 2"));
    assert_eq!(fs::read_to_string(&file).unwrap(), broken);
    assert!(store.last_run().is_none() && fake.started().is_empty());
    assert_eq!(fake.copies(), 1);
    fs::remove_file(&file).unwrap();
    rt.update(generate);
    wait(&mut rt, "the wiki", finished);
    assert_eq!(rt.state.autowiki.pages.len(), 1);
}

#[test]
fn an_outline_that_fails_says_why_and_one_that_is_left_removes_its_copy() {
    let dir = tempfile::tempdir().unwrap();
    let fake = Fake::new(&[]);
    *fake.outline.lock().unwrap() = Err(error(JobErrorKind::Failed, "Claude Code stopped."));
    let mut rt = window(&fake, Some(dir.path()));
    rt.update(plan);
    wait(
        &mut rt,
        "the failure",
        |s| matches!(&s.autowiki.first, First::NoPlan(why) if why == "Claude Code stopped."),
    );
    assert_eq!(fake.copies(), 0);

    // Nothing to write is nothing to generate.
    *fake.outline.lock().unwrap() = Fake::new(&[]).outline.lock().unwrap().clone();
    outlined(&mut rt);
    rt.update(generate);
    assert!(matches!(rt.state.autowiki.first, First::Planned(_)));
    rt.update(|s, _| drop_plan(s));
    assert!(finished(&rt.state));
    settled("the copy to go", || fake.copies() == 0);

    fake.hold(true);
    rt.update(plan);
    settled("the job", || fake.seen(|s| s.running) == 1);
    rt.update(|s, _| drop_plan(s));
    settled("the job to end", || fake.seen(|s| s.running) == 0);
    settled("its copy to go", || fake.copies() == 0);
    rt.frame(1.0);
    assert!(finished(&rt.state));
}

#[test]
fn a_wiki_in_memory_gets_its_pages_and_has_nothing_to_resume() {
    let fake = Fake::new(&["One", "Two"]);
    fake.fail("Two", vec![error(JobErrorKind::Limited, "Over the limit.")]);
    let mut rt = generating(&fake, None);
    wait(&mut rt, "the end", finished);
    assert_eq!(titles(&rt.state), ["One"]);
    assert!(toasted(&rt.state, "1 page wasn't written. Over the limit."));
}

#[test]
fn the_demo_has_no_plan() {
    let fake = Fake::new(&["One"]);
    let mut rt = window(&fake, None);
    rt.state.local.set_location(None);
    rt.update(plan);
    assert!(finished(&rt.state));
    assert!(fake.seen(|s| s.asked.is_empty()));
}

#[test]
fn minutes_come_from_the_pages_this_computer_has_written() {
    let dir = tempfile::tempdir().unwrap();
    let elsewhere = Store::new(dir.path(), &Location::Local("/other".into()));
    let page = |secs| {
        [
            job_use(JobKind::Page, secs, true),
            job_use(JobKind::ReasonCheck, 10, true),
        ]
    };
    let mut record = Record {
        started: 1,
        finished: Some(2),
        runner: Runner {
            harness: Harness::Claude,
            model: None,
            effort: None,
        },
        branch: "main".into(),
        commit: "c0".into(),
        pages: Vec::new(),
        jobs: vec![job_use(JobKind::Outline, 900, true)],
        stopped: None,
    };
    record
        .jobs
        .extend([50, 110, 170].into_iter().flat_map(page));
    // Tried twice, then checked: 40 + 60 + 10. Then a page that failed twice and says nothing.
    record.jobs.extend([job_use(JobKind::Page, 40, false)]);
    record.jobs.extend(page(60));
    record
        .jobs
        .extend([999, 999].map(|secs| job_use(JobKind::Page, secs, false)));
    drop(elsewhere.new_run(&record).unwrap());
    let fake = Fake::new(&["One", "Two", "Three", "Four", "Five"]);
    let mut rt = window(&fake, Some(dir.path()));
    outlined(&mut rt);
    assert_eq!(proposed(&mut rt).minutes, None, "four pages are too few");
    rt.update(|s, _| drop_plan(s));

    record.jobs = page(230).to_vec();
    drop(elsewhere.new_run(&record).unwrap());
    outlined(&mut rt);
    // 60, 110, 120, 180, 240 seconds a page: 110 to 180, in three turns.
    assert_eq!(proposed(&mut rt).minutes, Some((6, 9)));
    for row in &mut proposed(&mut rt).rows[1..] {
        row.on = false;
    }
    rt.frame(0.1);
    rt.frame(0.1);
    assert_eq!(proposed(&mut rt).minutes, Some((2, 3)));
}

#[test]
fn a_damaged_run_is_set_aside_and_its_number_not_used_again() {
    let dir = tempfile::tempdir().unwrap();
    let fake = Fake::new(&["One"]);
    fake.fail("One", vec![error(JobErrorKind::TimedOut, "Too slow.")]);
    let mut rt = generating(&fake, Some(dir.path()));
    wait_paused(&mut rt);
    drop(rt);
    let updates = folder(dir.path()).join("updates");
    fs::write(updates.join("1.json"), "{\"version\": 1, \"pages\"").unwrap();
    let mut rt = window(&fake, Some(dir.path()));
    assert!(finished(&rt.state));
    assert!(updates.join("1.json.bad").exists());
    outlined(&mut rt);
    rt.update(generate);
    wait(&mut rt, "the wiki", finished);
    assert!(updates.join("2.json").exists());

    // One a newer Slice wrote is left alone.
    let newer = "{\"version\": 99}";
    fs::write(updates.join("3.json"), newer).unwrap();
    assert!(finished(&window(&fake, Some(dir.path())).state));
    assert_eq!(fs::read_to_string(updates.join("3.json")).unwrap(), newer);
}
