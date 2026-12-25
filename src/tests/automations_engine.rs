//! The automations engine on the inbox fixture: events from list changes, dedupe across refreshes and restarts, the
//! run queue and its cap, cancel on new commits, door waits, the files cache and the off-page refresh. Actions run on
//! a fake worker (`Runtime.worker`), so no harness starts.
use super::*;
use crate::automations::engine;
use crate::automations::eval::Verdict;
use crate::automations::store::{Outcome, Rules};
use crate::automations::work::Target;
use crate::automations::{Action, Condition, Event, Job, Rule};
use crate::guide::DoorKind;
use crate::jobs::Trigger;
use crate::slots::MAX_RUNNING;
use crate::state::Route;
use crate::views::pull_requests::REFRESH_SECS;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

/// A test running `body: fn(Opened)` in the fixture with the checkout opened locally. The engine doesn't care where
/// Git runs, so there is no remote twin.
macro_rules! one {
    ($name:ident, $body:expr) => {
        #[test]
        fn $name() {
            $crate::tests::github_inbox::variant(module_path!(), stringify!($name), false, $body);
        }
    };
}

/// What the fake worker was asked to do, and a switch that holds every action until it is released.
#[derive(Clone, Default)]
struct Fake {
    calls: Arc<Mutex<Vec<(Target, Action, Trigger)>>>,
    hold: Arc<AtomicBool>,
}

impl Fake {
    fn install(rt: &mut Runtime<State>) -> Fake {
        let fake = Fake::default();
        let (calls, hold) = (fake.calls.clone(), fake.hold.clone());
        rt.state.automations.worker =
            Some(Arc::new(move |_ctx, target, action, trigger, cancel| {
                calls
                    .lock()
                    .unwrap()
                    .push((target.clone(), action.clone(), trigger.clone()));
                while hold.load(Ordering::Acquire) {
                    if cancel.load(Ordering::Acquire) {
                        return Outcome::Cancelled("Stopped".into());
                    }
                    std::thread::sleep(Duration::from_millis(5));
                }
                Outcome::Done("Fine".into())
            }));
        fake
    }

    fn held(rt: &mut Runtime<State>) -> Fake {
        let fake = Self::install(rt);
        fake.hold.store(true, Ordering::Release);
        fake
    }

    fn release(&self) {
        self.hold.store(false, Ordering::Release);
    }

    fn calls(&self) -> Vec<(Target, Action, Trigger)> {
        self.calls.lock().unwrap().clone()
    }

    /// Waits until the worker was called `n` times: a Running entry shows just before its call.
    fn settled(&self, n: usize) {
        let until = Instant::now() + Duration::from_secs(10);
        while self.calls().len() < n {
            assert!(
                Instant::now() < until,
                "the worker was called {} times",
                self.calls().len()
            );
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn heads(&self) -> Vec<(u32, String)> {
        self.calls()
            .into_iter()
            .map(|(t, ..)| (t.pr, t.head))
            .collect()
    }
}

fn rule(id: &str, when: Event, conditions: Vec<Condition>) -> Rule {
    Rule {
        id: id.into(),
        name: format!("Rule {id}"),
        enabled: true,
        when,
        conditions,
        actions: vec![Action::Run {
            job: Job::Guide,
            engine: None,
        }],
    }
}

fn save(rt: &mut Runtime<State>, rules: Vec<Rule>) {
    rt.update(|s, _| {
        engine::save_rules(
            s,
            Rules {
                rules,
                sensitive: Vec::new(),
                merge: Vec::new(),
                shares: Vec::new(),
            },
        )
        .unwrap()
    });
}

/// A list row: PR #42's fields with another number and head.
fn row(n: u32, head: &str, edit: impl FnOnce(&mut Value)) -> Value {
    let mut pr = pr_42();
    pr["number"] = json!(n);
    pr["headRefOid"] = json!(head);
    pr["commits"] = json!({"nodes": []});
    edit(&mut pr);
    pr
}

/// The list query answers these rows from now on. PR #42 (head `@SHA@`) stays first, so it stays selected.
fn list(rows: Vec<Value>) {
    let mut nodes = vec![list_reply()["data"]["repository"]["pullRequests"]["nodes"][0].clone()];
    nodes.extend(rows);
    gql(
        "PullRequests",
        json!({"data": {"repository": {"pullRequests": {"nodes": nodes}}}}),
    );
}

/// Lets one auto-refresh interval pass and waits for the tick's read to land.
fn tick(rt: &mut Runtime<State>) {
    rt.frame(REFRESH_SECS + 1.0);
    let until = Instant::now() + Duration::from_secs(10);
    while rt.state.github.refreshing() {
        assert!(Instant::now() < until, "stuck waiting for the refresh tick");
        std::thread::sleep(Duration::from_millis(5));
        rt.frame(0.08);
    }
    run(rt, 0.15);
}

/// Frames until `done` holds.
fn wait(rt: &mut Runtime<State>, what: &str, done: impl Fn(&State) -> bool) {
    let until = Instant::now() + Duration::from_secs(10);
    while !done(&rt.state) {
        assert!(
            Instant::now() < until,
            "stuck waiting for {what}: {:#?}",
            engine::log(&rt.state)
        );
        std::thread::sleep(Duration::from_millis(5));
        rt.frame(0.05);
    }
}

fn outcomes(s: &State) -> Vec<(u32, String, Outcome)> {
    engine::log(s)
        .iter()
        .map(|e| (e.pr, e.head.clone(), e.outcome.clone()))
        .collect()
}

fn count(s: &State, outcome: &Outcome) -> usize {
    engine::log(s)
        .iter()
        .filter(|e| &e.outcome == outcome)
        .count()
}

fn done(s: &State) -> usize {
    engine::log(s)
        .iter()
        .filter(|e| matches!(e.outcome, Outcome::Done(_)))
        .count()
}

fn reconnect(rt: &mut Runtime<State>) {
    rt.click("prs/disconnect");
    settle(rt);
    assert!(rt.state.github.live.is_none());
    connect(rt);
}

fn push(rt: &mut Runtime<State>) {
    fs::write("changed", "").unwrap();
    tick(rt);
}

one!(a_push_runs_an_enabled_rule_once, pushed);

/// The first connect is a baseline. A push runs the enabled Pushed rule once with the automation trigger and logs
/// Queued → Running → Done with the matched lines; seeing the same head again (refresh, reconnect, a new app) never
/// runs it again. A disabled rule and a rule for another event do nothing.
fn pushed(opened: Opened) {
    let mut rt = opened.rt;
    let fake = Fake::held(&mut rt);
    connect(&mut rt);
    let mut off = rule("off", Event::Pushed, vec![]);
    off.enabled = false;
    save(
        &mut rt,
        vec![
            rule(
                "push",
                Event::Pushed,
                vec![Condition::Label("backend".into())],
            ),
            off,
            rule("ready", Event::ReadyForReview, vec![]),
        ],
    );
    tick(&mut rt);
    assert!(fake.calls().is_empty(), "the first refresh is a baseline");
    assert!(engine::log(&rt.state).is_empty());

    push(&mut rt);
    wait(&mut rt, "the run to start", |s| {
        count(s, &Outcome::Running) == 1
    });
    let entry = engine::log(&rt.state)[0].clone();
    assert_eq!(
        (entry.rule.as_str(), entry.pr, entry.head.as_str()),
        ("push", 42, "def")
    );
    assert_eq!(
        (entry.event, entry.action.as_str()),
        (Event::Pushed, "Guided review")
    );
    assert_eq!(entry.rule_name, "Rule push");
    assert_eq!(entry.matched.len(), 1, "one line per condition");
    fake.release();
    wait(&mut rt, "the run to finish", |s| done(s) == 1);
    assert_eq!(
        engine::log(&rt.state).len(),
        1,
        "the disabled and the ReadyForReview rules did nothing"
    );
    let (target, action, trigger) = fake.calls()[0].clone();
    assert_eq!(
        target,
        Target {
            pr: 42,
            head: "def".into()
        }
    );
    assert!(matches!(
        action,
        Action::Run {
            job: Job::Guide,
            ..
        }
    ));
    assert_eq!(
        trigger,
        Trigger::Automation {
            rule: "push".into(),
            name: "Rule push".into()
        }
    );

    tick(&mut rt);
    rt.click("prs/refresh");
    settle(&mut rt);
    reconnect(&mut rt);
    tick(&mut rt);
    run(&mut rt, 0.3);
    assert_eq!(fake.calls().len(), 1, "the same head never runs twice");
    drop(rt);
    let mut rt = demo().rt;
    let fake = Fake::install(&mut rt);
    connect(&mut rt);
    tick(&mut rt);
    run(&mut rt, 0.3);
    assert!(fake.calls().is_empty(), "a restart remembers what ran");
    assert_eq!(done(&rt.state), 1);
    fs::remove_file("changed").unwrap();
}

one!(
    a_review_asked_for_again_starts_its_event,
    asked_again_before_the_list
);
one!(
    a_review_asked_for_again_after_a_failed_reload_starts_its_event,
    asked_again_after_the_list
);

/// PR #42 without a review request, as GitHub returns it once the review is in.
fn reviewed(op: &str) {
    let mut reply = match op {
        "PullRequest" => detail_reply(),
        _ => list_reply(),
    };
    let repo = &mut reply["data"]["repository"];
    let pr = match op {
        "PullRequest" => &mut repo["pullRequest"],
        _ => &mut repo["pullRequests"]["nodes"][0],
    };
    pr["reviewRequests"] = json!({"nodes": []});
    gql(op, reply);
}

/// Connects with a ReviewRequested rule on, PR #42 already asking.
fn asked(rt: &mut Runtime<State>) -> Fake {
    let fake = Fake::install(rt);
    connect(rt);
    save(rt, vec![rule("asked", Event::ReviewRequested, vec![])]);
    tick(rt);
    assert!(fake.calls().is_empty(), "a baseline");
    fake
}

fn submit_review(rt: &mut Runtime<State>) {
    let review = github::Action::Review {
        event: "COMMENT",
        body: "Review".into(),
        comments: vec![],
    };
    rt.update(|s, tx| crate::views::pull_requests::send(s, 42, review, tx));
    settle(rt);
}

/// The review answers its request, and another comes before the list is read: the reload saw the first one gone, so
/// the rule runs, without waiting for a refresh interval. A new pull request in that list starts its event too.
fn asked_again_before_the_list(opened: Opened) {
    let mut rt = opened.rt;
    let fake = asked(&mut rt);
    reviewed("PullRequest");
    list(vec![row(8, "s8", |_| {})]);
    submit_review(&mut rt);
    wait(&mut rt, "both review requests", |s| done(s) == 2);
    let mut heads = fake.heads();
    heads.sort();
    assert_eq!(heads, [(8, "s8".into()), (42, "abc".into())]);
}

/// The reload fails, so only the list read after it sees the request gone: one made before the next tick still counts.
fn asked_again_after_the_list(opened: Opened) {
    let mut rt = opened.rt;
    let fake = asked(&mut rt);
    fs::remove_file("gql/PullRequest.json").unwrap();
    reviewed("PullRequests");
    submit_review(&mut rt);
    let until = Instant::now() + Duration::from_secs(10);
    while rt.state.github.refreshing() {
        assert!(Instant::now() < until, "stuck waiting for the list");
        std::thread::sleep(Duration::from_millis(5));
        rt.frame(0.01);
    }
    assert!(fake.calls().is_empty());
    gql("PullRequest", detail_reply());
    list(vec![]);
    tick(&mut rt);
    wait(&mut rt, "the review request", |s| done(s) == 1);
    assert_eq!(fake.heads(), [(42, "abc".into())]);
}

one!(list_changes_start_their_events, list_events);

/// Opened, ReviewRequested and ReadyForReview come from list changes; a request removed and made again on the same
/// head doesn't run twice.
fn list_events(opened: Opened) {
    let mut rt = opened.rt;
    let fake = Fake::install(&mut rt);
    list(vec![row(7, "s7", |p| {
        p["isDraft"] = json!(true);
        p["reviewRequests"] = json!({"nodes": []});
    })]);
    connect(&mut rt);
    save(
        &mut rt,
        vec![
            rule("opened", Event::Opened, vec![]),
            rule("ready", Event::ReadyForReview, vec![]),
            rule("asked", Event::ReviewRequested, vec![]),
        ],
    );
    tick(&mut rt);
    assert!(fake.calls().is_empty());

    list(vec![
        row(7, "s7", |p| p["reviewRequests"] = json!({"nodes": []})),
        row(8, "s8", |_| {}),
    ]);
    tick(&mut rt);
    wait(&mut rt, "Opened and ReadyForReview", |s| done(s) == 3);
    let mut fired: Vec<(String, u32)> = engine::log(&rt.state)
        .iter()
        .map(|e| (e.rule.clone(), e.pr))
        .collect();
    fired.sort();
    assert_eq!(
        fired,
        [
            ("asked".into(), 8),
            ("opened".into(), 8),
            ("ready".into(), 7)
        ],
        "a new PR requesting a review is Opened and ReviewRequested"
    );

    list(vec![row(7, "s7", |_| {}), row(8, "s8", |_| {})]);
    tick(&mut rt);
    wait(&mut rt, "ReviewRequested", |s| done(s) == 4);
    list(vec![
        row(7, "s7", |p| p["reviewRequests"] = json!({"nodes": []})),
        row(8, "s8", |_| {}),
    ]);
    tick(&mut rt);
    list(vec![row(7, "s7", |_| {}), row(8, "s8", |_| {})]);
    tick(&mut rt);
    run(&mut rt, 0.3);
    assert_eq!(fake.calls().len(), 4, "the same rule, PR and head run once");
}

one!(runs_queue_beyond_the_cap_and_new_commits_cancel, queue);

/// Three pushes at once: two run, the third waits, then runs. New commits on a running PR cancel its run and start
/// one run on the new head.
fn queue(opened: Opened) {
    let mut rt = opened.rt;
    let fake = Fake::held(&mut rt);
    list(vec![row(7, "a7", |_| {}), row(8, "a8", |_| {})]);
    connect(&mut rt);
    save(&mut rt, vec![rule("push", Event::Pushed, vec![])]);
    tick(&mut rt);
    list(vec![row(7, "b7", |_| {}), row(8, "b8", |_| {})]);
    push(&mut rt);
    wait(&mut rt, "two runs", |s| {
        count(s, &Outcome::Running) == MAX_RUNNING
    });
    fake.settled(2);
    run(&mut rt, 0.3);
    assert_eq!(count(&rt.state, &Outcome::Running), 2);
    assert_eq!(
        count(&rt.state, &Outcome::Queued),
        1,
        "{:?}",
        outcomes(&rt.state)
    );
    assert_eq!(fake.calls().len(), 2);

    let running: Vec<u32> = engine::log(&rt.state)
        .iter()
        .filter(|e| e.outcome == Outcome::Running)
        .map(|e| e.pr)
        .collect();
    let moved = running[0];
    let rows = |n: u32, head: &str| {
        if n == moved {
            head.to_owned()
        } else {
            format!("b{n}")
        }
    };
    list(vec![
        row(7, &rows(7, "c7"), |_| {}),
        row(8, &rows(8, "c8"), |_| {}),
    ]);
    if moved == 42 {
        fs::remove_file("changed").unwrap();
    }
    tick(&mut rt);
    let new = engine::log(&rt.state)
        .iter()
        .find(|e| {
            e.pr == moved
                && e.outcome == Outcome::Cancelled("New commits on the pull request".into())
        })
        .cloned();
    assert!(new.is_some(), "{:?}", outcomes(&rt.state));
    fake.release();
    wait(&mut rt, "every run", |s| done(s) == 3);
    run(&mut rt, 0.3);
    let on_moved: Vec<String> = fake
        .heads()
        .into_iter()
        .filter(|(n, _)| *n == moved)
        .map(|(_, h)| h)
        .collect();
    assert_eq!(
        on_moved.len(),
        2,
        "one run on the old head, one on the new: {on_moved:?}"
    );
    assert_ne!(on_moved[0], on_moved[1]);
    let _ = fs::remove_file("changed");
}

one!(quitting_cancels_a_run_and_never_reruns_it, quit);

fn quit(opened: Opened) {
    let mut rt = opened.rt;
    let _fake = Fake::held(&mut rt);
    connect(&mut rt);
    save(&mut rt, vec![rule("push", Event::Pushed, vec![])]);
    tick(&mut rt);
    push(&mut rt);
    wait(&mut rt, "the run", |s| count(s, &Outcome::Running) == 1);
    drop(rt);
    let mut rt = demo().rt;
    let fake = Fake::install(&mut rt);
    connect(&mut rt);
    run(&mut rt, 0.2);
    assert_eq!(
        outcomes(&rt.state),
        [(42, "def".into(), Outcome::Cancelled("Slice quit".into()))]
    );
    tick(&mut rt);
    run(&mut rt, 0.3);
    assert!(fake.calls().is_empty(), "a quit run's key stays fired");
    fs::remove_file("changed").unwrap();
}

one!(a_rule_waits_for_doors_then_fires_once, doors);

/// A rule needing a guide's doors waits, fires once when doors for that head appear, and its wait is dropped when
/// the head moves.
fn doors(opened: Opened) {
    let mut rt = opened.rt;
    let fake = Fake::install(&mut rt);
    connect(&mut rt);
    save(
        &mut rt,
        vec![rule("door", Event::Pushed, vec![Condition::AnyOneWay])],
    );
    tick(&mut rt);
    push(&mut rt);
    run(&mut rt, 0.3);
    assert!(fake.calls().is_empty());
    let waits: Vec<(String, u32, String)> = engine::waiting(&rt.state)
        .iter()
        .map(|p| (p.rule.clone(), p.pr, p.head.clone()))
        .collect();
    assert_eq!(waits, [("door".into(), 42, "def".into())]);
    let store = crate::automations::work::context(&rt.state)
        .unwrap()
        .store
        .expect("a job store in the fixture");
    store
        .set_doors(42, "def", None, &[Some(DoorKind::OneWay)])
        .unwrap();
    wait(&mut rt, "the waiting rule", |s| done(s) == 1);
    assert!(engine::waiting(&rt.state).is_empty());
    tick(&mut rt);
    run(&mut rt, 0.3);
    assert_eq!(fake.heads(), [(42, "def".into())]);

    save(
        &mut rt,
        vec![rule("door2", Event::Pushed, vec![Condition::AnyOneWay])],
    );
    fs::remove_file("changed").unwrap();
    tick(&mut rt);
    assert_eq!(
        engine::waiting(&rt.state)
            .iter()
            .map(|p| p.head.as_str())
            .collect::<Vec<_>>(),
        ["abc"]
    );
    push(&mut rt);
    assert_eq!(
        engine::waiting(&rt.state)
            .iter()
            .map(|p| p.head.as_str())
            .collect::<Vec<_>>(),
        Vec::<&str>::new(),
        "the wait on abc left with its head; def already has its doors and fired"
    );
    wait(&mut rt, "door2 on def", |s| done(s) == 2);
    fs::remove_file("changed").unwrap();
}

/// Every `pulls/42/files` GET so far that didn't come from a detail read (each detail read also reads the issue
/// comments).
fn file_reads() -> usize {
    let gets = fs::read_to_string("gets").unwrap_or_default();
    let n = |endpoint: &str| gets.lines().filter(|l| *l == endpoint).count();
    n("repos/test/project/pulls/42/files?per_page=100")
        - n("repos/test/project/issues/42/comments?per_page=100")
}

one!(file_conditions_read_files_once_per_head, files);

fn files(opened: Opened) {
    let mut rt = opened.rt;
    fs::rename("gh", "gh-real").unwrap();
    script(
        Path::new("gh"),
        "#!/bin/sh\necho \"$6\" >> gets\nexec \"$(dirname \"$0\")/gh-real\" \"$@\"\n",
    );
    let fake = Fake::install(&mut rt);
    connect(&mut rt);
    save(
        &mut rt,
        vec![
            rule(
                "rs",
                Event::Pushed,
                vec![Condition::ChangedPaths(vec!["*.rs".into()])],
            ),
            rule("small", Event::Pushed, vec![Condition::SizeUnder(100)]),
        ],
    );
    tick(&mut rt);
    assert_eq!(file_reads(), 0);
    push(&mut rt);
    wait(&mut rt, "both rules", |s| done(s) == 2);
    assert_eq!(file_reads(), 1, "one read for both rules");
    rt.update(engine::want_files);
    run(&mut rt, 0.3);
    let preview = engine::preview(
        &rt.state,
        &rule("p", Event::Opened, vec![Condition::SizeUnder(100)]),
    );
    assert!(
        matches!(preview[..], [(42, Verdict::Match(_))]),
        "{preview:?}"
    );
    tick(&mut rt);
    assert_eq!(file_reads(), 1, "cached for the head");
    assert_eq!(fake.calls().len(), 2);
    fs::remove_file("changed").unwrap();
    fs::rename("gh-real", "gh").unwrap();
}

one!(refresh_continues_off_the_page_while_a_rule_is_on, off_page);

fn off_page(opened: Opened) {
    let mut rt = opened.rt;
    connect(&mut rt);
    let refreshes = |rt: &mut Runtime<State>| {
        rt.frame(REFRESH_SECS + 1.0);
        let on = rt.state.github.refreshing();
        settle(rt);
        tick(rt);
        on
    };
    rt.update(|s, _| s.navigate(Route::Automations));
    assert!(
        !refreshes(&mut rt),
        "no rules: the refresh stops off the page"
    );
    let mut off = rule("off", Event::Pushed, vec![]);
    off.enabled = false;
    save(&mut rt, vec![off.clone()]);
    assert!(!refreshes(&mut rt), "a disabled rule keeps nothing running");
    off.enabled = true;
    save(&mut rt, vec![off]);
    assert!(
        refreshes(&mut rt),
        "an enabled rule keeps the refresh running"
    );
}

one!(a_push_runs_a_rule_while_the_window_is_hidden, hidden_push);

/// The refresh pauses in a hidden window only without an enabled rule, so a push still starts one there.
fn hidden_push(opened: Opened) {
    let mut rt = opened.rt;
    let fake = Fake::install(&mut rt);
    connect(&mut rt);
    save(&mut rt, vec![rule("push", Event::Pushed, vec![])]);
    rt.set_live_visible(false);
    push(&mut rt);
    wait(&mut rt, "the push to run its rule", |s| done(s) == 1);
    assert_eq!(fake.heads(), [(42, "def".into())]);
}

one!(preview_and_saved_rules, preview);

/// The preview judges every inbox PR without the event; saved rules come back after a reconnect.
fn preview(opened: Opened) {
    let mut rt = opened.rt;
    connect(&mut rt);
    assert!(engine::rules(&rt.state).rules.is_empty());
    let label = rule(
        "label",
        Event::Opened,
        vec![Condition::Label("backend".into())],
    );
    let draft = rule("draft", Event::Opened, vec![Condition::Draft(true)]);
    assert!(matches!(
        engine::preview(&rt.state, &label)[..],
        [(42, Verdict::Match(_))]
    ));
    assert!(matches!(
        engine::preview(&rt.state, &draft)[..],
        [(42, Verdict::Miss(_))]
    ));
    save(&mut rt, vec![label.clone(), draft.clone()]);
    reconnect(&mut rt);
    assert_eq!(engine::rules(&rt.state).rules, [label, draft]);
}

/// Without the inbox fixture: the queue, its cap and the run log work on the engine's own, with no config folder.
#[test]
fn the_queue_runs_two_at_once_and_a_failure_skips_the_rest() {
    let mut rt = app();
    let pr = |n: u32| {
        let mut pr = crate::mock::pull_requests().into_iter().next().unwrap();
        pr.number = n;
        pr.head_sha = format!("h{n}");
        pr
    };
    rt.update(|s, _| {
        crate::views::pull_requests::scene_live_list(s);
        s.github.live.as_mut().unwrap().prs = vec![pr(1), pr(2), pr(3)];
    });
    let fake = Fake::held(&mut rt);
    let mut failing = rule("two", Event::Pushed, vec![]);
    failing.actions = vec![Action::PublishDoor, Action::PublishDoor];
    rt.update(|s, _| {
        for n in 1..=3 {
            let rule = if n == 3 {
                &failing
            } else {
                &rule("one", Event::Pushed, vec![])
            };
            engine::queue_for_test(s, rule, n, Event::Pushed);
        }
    });
    wait(&mut rt, "two runs", |s| count(s, &Outcome::Running) == 2);
    fake.settled(2);
    run(&mut rt, 0.2);
    assert_eq!(
        count(&rt.state, &Outcome::Queued),
        2,
        "the third run's two actions wait"
    );
    let mut heads = fake.heads();
    heads.sort();
    assert_eq!(heads, [(1, "h1".into()), (2, "h2".into())]);
    let fail = Arc::new(AtomicBool::new(true));
    let calls = fake.calls.clone();
    rt.state.automations.worker = Some(Arc::new(move |_, target, action, trigger, _| {
        calls
            .lock()
            .unwrap()
            .push((target.clone(), action.clone(), trigger.clone()));
        if fail.swap(false, Ordering::AcqRel) {
            Outcome::Failed("Broken".into())
        } else {
            Outcome::Done("Fine".into())
        }
    }));
    fake.release();
    wait(&mut rt, "every run", |s| {
        engine::log(s)
            .iter()
            .all(|e| !matches!(e.outcome, Outcome::Queued | Outcome::Running))
    });
    let third: Vec<Outcome> = engine::log(&rt.state)
        .iter()
        .filter(|e| e.pr == 3)
        .map(|e| e.outcome.clone())
        .collect();
    assert_eq!(
        third,
        [
            Outcome::Failed("Broken".into()),
            Outcome::Skipped("An earlier action failed".into())
        ]
    );
    assert_eq!(done(&rt.state), 2);
}

one!(a_guide_rule_chains_into_a_door_rule, chain);

/// The two-step chain with real actions and fake harnesses: a push runs rule "guide" (Guided review), whose one-way
/// chapter lets the waiting rule "doors" (any chapter one-way → AI review) fire once on the same head. Nothing is
/// selected and the review page stays closed throughout.
fn chain(opened: Opened) {
    let mut rt = opened.rt;
    connect(&mut rt);
    let fake = crate::tests::ai_ui::Fake::new();
    fake.answer("ask", &crate::tests::guide_engine::guide(&["test.rs"]));
    fake.review(["test.rs", "test.rs"]);
    rt.state.review_ui.engine = Some(fake.engine());
    let mut doors = rule("doors", Event::Pushed, vec![Condition::AnyOneWay]);
    doors.actions = vec![Action::Run {
        job: Job::AiReview,
        engine: None,
    }];
    save(&mut rt, vec![rule("guide", Event::Pushed, vec![]), doors]);
    tick(&mut rt);
    {
        let live = rt.state.github.live.as_mut().unwrap();
        (live.selected, live.sha) = (None, None);
    }

    push(&mut rt);
    let until = Instant::now() + Duration::from_secs(60);
    while done(&rt.state) < 2 {
        assert!(
            Instant::now() < until,
            "the chain stalled: {:#?}",
            engine::log(&rt.state)
        );
        assert!(
            !engine::log(&rt.state).iter().any(|e| matches!(
                e.outcome,
                Outcome::Failed(_) | Outcome::Cancelled(_) | Outcome::Skipped(_)
            )),
            "{:#?}",
            engine::log(&rt.state)
        );
        std::thread::sleep(Duration::from_millis(10));
        rt.frame(0.05);
    }
    let log: Vec<(String, String, Outcome)> = engine::log(&rt.state)
        .iter()
        .map(|e| (e.rule.clone(), e.action.clone(), e.outcome.clone()))
        .collect();
    assert_eq!(
        log,
        [
            (
                "guide".into(),
                "Guided review".into(),
                Outcome::Done("One-way door".into())
            ),
            (
                "doors".into(),
                "AI review".into(),
                Outcome::Done("2 findings".into())
            ),
        ]
    );
    let doors_entry = &engine::log(&rt.state)[1];
    assert_eq!(doors_entry.head, "def");
    assert_eq!(doors_entry.matched, ["A chapter is a one-way door"]);
    let store = fake.store();
    assert_eq!(
        store.assessed_doors(42, "def"),
        Some(vec![Some(DoorKind::OneWay)])
    );
    let revision = crate::jobs::Revision::PullRequest {
        number: 42,
        head: "def".into(),
    };
    let review = store
        .get(&revision, crate::jobs::JobKind::Review)
        .expect("an AI review record");
    assert_eq!(
        review.trigger,
        Trigger::Automation {
            rule: "doors".into(),
            name: "Rule doors".into()
        }
    );
    assert!(
        rt.state.review_ui.real.is_none(),
        "the review page stayed closed"
    );

    // Another refresh on the same head starts nothing.
    let runs = fake.runs();
    tick(&mut rt);
    run(&mut rt, 0.5);
    assert_eq!(fake.runs(), runs);
    assert_eq!(engine::log(&rt.state).len(), 2);
    fs::remove_file("changed").unwrap();
}

one!(
    a_run_new_commits_cancelled_runs_again_on_the_new_head,
    worker_saw_new_commits
);

/// `work::run` finds the head moved before a refresh saw it and ends the run Cancelled(new commits). The next refresh
/// sees the new head and considers the Opened rule there once with its original event.
fn worker_saw_new_commits(opened: Opened) {
    let mut rt = opened.rt;
    let fake = Fake::default();
    let calls = fake.calls.clone();
    rt.state.automations.worker = Some(Arc::new(move |_c, t, a, tr, _cancel| {
        let mut c = calls.lock().unwrap();
        c.push((t.clone(), a.clone(), tr.clone()));
        if c.len() == 1 {
            Outcome::Cancelled("New commits on the pull request".into())
        } else {
            Outcome::Done("Fine".into())
        }
    }));
    connect(&mut rt);
    save(&mut rt, vec![rule("open", Event::Opened, vec![])]);
    tick(&mut rt);
    list(vec![row(7, "s7", |_| {})]);
    tick(&mut rt);
    wait(&mut rt, "the first run to end", |s| {
        count(
            s,
            &Outcome::Cancelled("New commits on the pull request".into()),
        ) == 1
    });
    tick(&mut rt);
    run(&mut rt, 0.3);
    assert_eq!(
        fake.heads(),
        [(7, "s7".into())],
        "the same head waits for its push"
    );
    list(vec![row(7, "t7", |_| {})]);
    tick(&mut rt);
    wait(&mut rt, "the run on the new head", |s| done(s) == 1);
    tick(&mut rt);
    run(&mut rt, 0.3);
    assert_eq!(fake.heads(), [(7, "s7".into()), (7, "t7".into())]);
    let last = engine::log(&rt.state).last().unwrap().clone();
    assert_eq!((last.head.as_str(), last.event), ("t7", Event::Opened));
    assert!(engine::waiting(&rt.state).is_empty());
}

one!(a_door_wait_moves_to_the_new_head, door_wait_moves);

/// An Opened rule waiting for doors on a head that moves waits again on the new head with its event.
fn door_wait_moves(opened: Opened) {
    let mut rt = opened.rt;
    let fake = Fake::install(&mut rt);
    connect(&mut rt);
    save(
        &mut rt,
        vec![rule("door", Event::Opened, vec![Condition::AnyOneWay])],
    );
    tick(&mut rt);
    list(vec![row(7, "s7", |_| {})]);
    tick(&mut rt);
    let heads = |s: &State| -> Vec<(u32, String)> {
        engine::waiting(s)
            .iter()
            .map(|p| (p.pr, p.head.clone()))
            .collect()
    };
    assert_eq!(heads(&rt.state), [(7, "s7".into())]);
    list(vec![row(7, "t7", |_| {})]);
    tick(&mut rt);
    assert_eq!(heads(&rt.state), [(7, "t7".into())]);
    assert_eq!(engine::waiting(&rt.state)[0].event, Event::Opened);
    let store = crate::views::review::job::pr_store(&rt.state).unwrap();
    store
        .set_doors(7, "t7", None, &[Some(DoorKind::OneWay)])
        .unwrap();
    wait(&mut rt, "the waiting rule", |s| done(s) == 1);
    assert_eq!(fake.heads(), [(7, "t7".into())]);
}

one!(deleting_a_rule_cancels_its_runs, deleted);

/// Three runs, two slots: deleting the rule cancels the queued run and stops both running ones.
fn deleted(opened: Opened) {
    let mut rt = opened.rt;
    let fake = Fake::held(&mut rt);
    list(vec![row(7, "a7", |_| {}), row(8, "a8", |_| {})]);
    connect(&mut rt);
    save(&mut rt, vec![rule("push", Event::Pushed, vec![])]);
    tick(&mut rt);
    list(vec![row(7, "b7", |_| {}), row(8, "b8", |_| {})]);
    push(&mut rt);
    wait(&mut rt, "two runs", |s| {
        count(s, &Outcome::Running) == MAX_RUNNING
    });
    fake.settled(2);
    save(&mut rt, vec![]);
    assert_eq!(
        count(&rt.state, &Outcome::Cancelled("Rule deleted".into())),
        3,
        "{:?}",
        outcomes(&rt.state)
    );
    fake.release();
    run(&mut rt, 0.5);
    assert_eq!(fake.calls().len(), 2, "the queued run never ran");
    assert_eq!(
        count(&rt.state, &Outcome::Cancelled("Rule deleted".into())),
        3,
        "a stopped run's late outcome is ignored"
    );
    fs::remove_file("changed").unwrap();
}

one!(
    changing_or_disabling_a_rule_cancels_its_queued_runs,
    changed_rule
);

/// Editing a rule cancels its queued run and lets the running ones finish; turning it off stops them all.
fn changed_rule(opened: Opened) {
    let mut rt = opened.rt;
    let fake = Fake::held(&mut rt);
    list(vec![row(7, "a7", |_| {}), row(8, "a8", |_| {})]);
    connect(&mut rt);
    let mut push_rule = rule("push", Event::Pushed, vec![]);
    save(&mut rt, vec![push_rule.clone()]);
    tick(&mut rt);
    list(vec![row(7, "b7", |_| {}), row(8, "b8", |_| {})]);
    push(&mut rt);
    wait(&mut rt, "two runs", |s| {
        count(s, &Outcome::Running) == MAX_RUNNING
    });
    fake.settled(2);
    push_rule.name = "Renamed".into();
    save(&mut rt, vec![push_rule.clone()]);
    assert_eq!(
        count(&rt.state, &Outcome::Cancelled("Rule changed".into())),
        1
    );
    assert_eq!(count(&rt.state, &Outcome::Running), 2);
    push_rule.enabled = false;
    save(&mut rt, vec![push_rule]);
    assert_eq!(
        count(&rt.state, &Outcome::Cancelled("Rule turned off".into())),
        2
    );
    fake.release();
    run(&mut rt, 0.5);
    assert_eq!(fake.calls().len(), 2);
    fs::remove_file("changed").unwrap();
}

/// The run log names a connector by its name when the entry is written, and by its id once it is gone.
#[test]
fn the_log_names_the_connector() {
    let mut rt = app();
    rt.update(|s, _| {
        crate::views::pull_requests::scene_live_list(s);
        let pr = &mut s.github.live.as_mut().unwrap().prs[0];
        pr.head_sha = "h1".into();
        s.connectors.list = vec![crate::connectors::Connector {
            id: "c1".into(),
            name: "Claude Code".into(),
            command: "true".into(),
            mode: crate::connectors::Mode::Background,
            session: None,
        }];
    });
    let _fake = Fake::held(&mut rt);
    let n = rt.state.github.live.as_ref().unwrap().prs[0].number;
    let mut send = rule("send", Event::Pushed, vec![]);
    send.actions = vec![
        Action::SendFindings {
            connector: "c1".into(),
        },
        Action::SendFindings {
            connector: "gone".into(),
        },
    ];
    rt.update(|s, _| engine::queue_for_test(s, &send, n, Event::Pushed));
    let actions: Vec<String> = engine::log(&rt.state)
        .iter()
        .map(|e| e.action.clone())
        .collect();
    assert_eq!(
        actions,
        ["Send findings to Claude Code", "Send findings to gone"]
    );
}

one!(idle_polls_and_previews_build_no_context, no_context);

/// With nothing waiting, polling doesn't build an action context; a preview needs only the job store.
fn no_context(opened: Opened) {
    let mut rt = opened.rt;
    let _fake = Fake::install(&mut rt);
    connect(&mut rt);
    save(&mut rt, vec![rule("push", Event::Pushed, vec![])]);
    let before = engine::contexts();
    run(&mut rt, 5.0);
    let _ = engine::preview(&rt.state, &rule("p", Event::Opened, vec![]));
    assert_eq!(engine::contexts(), before);
}

one!(a_files_wait_survives_a_restart, files_restart);

/// A rule waiting on changed files whose read failed still runs after Slice restarts.
fn files_restart(opened: Opened) {
    let mut rt = opened.rt;
    let fake = Fake::install(&mut rt);
    // The fixture doesn't answer `pulls/7` until it is written below, so reading #7's files fails.
    let pr7 = "rest/repos_test_project_pulls_7.json";
    list(vec![row(7, "a7", |_| {})]);
    connect(&mut rt);
    save(
        &mut rt,
        vec![rule(
            "rs",
            Event::Pushed,
            vec![Condition::ChangedPaths(vec!["*.rs".into()])],
        )],
    );
    tick(&mut rt);
    list(vec![row(7, "b7", |_| {})]);
    tick(&mut rt);
    run(&mut rt, 0.3);
    assert!(fake.calls().is_empty(), "the read failed");
    drop(rt);
    fs::create_dir_all("rest").unwrap();
    fs::write(pr7, r#"{"number":7,"head":{"sha":"b7"}}"#).unwrap();
    let mut rt = demo().rt;
    let fake = Fake::install(&mut rt);
    connect(&mut rt);
    wait(&mut rt, "the waiting rule", |s| done(s) == 1);
    assert_eq!(fake.heads(), [(7, "b7".into())]);
}

/// The connected repository's ledger file.
fn ledger(s: &State) -> std::path::PathBuf {
    let dir = crate::theme::store::config_dir()
        .unwrap()
        .join("automations");
    let name = &s.github.live.as_ref().unwrap().repo.name;
    crate::automations::store::repo_dir(&dir, name).join("ledger.json")
}

one!(off_the_page_the_tick_reads_only_the_list, off_page_list);

/// Off the Pull requests page a refresh reads the list but not the selected PR's detail, keeps that PR's files, still
/// starts its events, and writes the ledger only when something changed.
fn off_page_list(opened: Opened) {
    let mut rt = opened.rt;
    fs::rename("gh", "gh-real").unwrap();
    script(
        Path::new("gh"),
        "#!/bin/sh\necho \"$6\" >> gets\nexec \"$(dirname \"$0\")/gh-real\" \"$@\"\n",
    );
    let details = || {
        fs::read_to_string("gets")
            .unwrap_or_default()
            .lines()
            .filter(|l| *l == "repos/test/project/issues/42/comments?per_page=100")
            .count()
    };
    let fake = Fake::install(&mut rt);
    connect(&mut rt);
    save(&mut rt, vec![rule("push", Event::Pushed, vec![])]);
    rt.update(|s, _| s.navigate(Route::Automations));
    tick(&mut rt);
    let read = details();
    let files = rt.state.github.live.as_ref().unwrap().prs[0].files.len();
    assert!(files > 0);
    fs::remove_file(ledger(&rt.state)).unwrap();
    tick(&mut rt);
    assert!(
        !ledger(&rt.state).exists(),
        "an unchanged refresh doesn't write the ledger"
    );
    push(&mut rt);
    wait(&mut rt, "the push on the selected PR", |s| done(s) == 1);
    assert_eq!(fake.heads(), [(42, "def".into())]);
    assert_eq!(details(), read, "no detail read off the page");
    assert_eq!(
        rt.state.github.live.as_ref().unwrap().prs[0].files.len(),
        files,
        "the selected PR keeps its files"
    );
    assert!(ledger(&rt.state).exists());
    fs::remove_file("changed").unwrap();
    fs::rename("gh-real", "gh").unwrap();
}

/// Merged PR #9, served by number but absent from the open list.
fn serve_merged_9() {
    let mut pr = row(9, "@SHA@", |p| {
        p["state"] = json!("MERGED");
        p["headRefName"] = json!("old-fix");
    });
    pr["changedFiles"] = json!(1);
    pr["latestOpinionatedReviews"] = json!({"nodes": []});
    pr["commits"] = json!({"nodes": [{"commit": {"statusCheckRollup": null}}]});
    pr["reviewThreads"] = json!({"nodes": []});
    gql(
        "PullRequest",
        json!({"data": {"repository": {"pullRequest": pr}}}),
    );
    fs::create_dir_all("rest").unwrap();
    fs::write(
        "rest/repos_test_project_pulls_9.json",
        json!({"number": 9, "state": "closed", "head": {"ref": "old-fix", "sha": "@SHA@"}, "base": {"ref": "main"}})
            .to_string(),
    )
    .unwrap();
}

one!(a_merged_pr_opened_by_number_starts_nothing, opened_merged);

/// Opening an old merged PR by number lists it while selected, but it never opened in the inbox: an Opened rule
/// (also one asking for "Ready for review") doesn't run on it, and the preview doesn't match it.
fn opened_merged(opened: Opened) {
    let mut rt = opened.rt;
    let fake = Fake::install(&mut rt);
    connect(&mut rt);
    let ready = rule("ready", Event::Opened, vec![Condition::Draft(false)]);
    save(
        &mut rt,
        vec![rule("open", Event::Opened, vec![]), ready.clone()],
    );
    tick(&mut rt);
    serve_merged_9();
    settle(&mut rt);
    rt.update(|s, _| s.github.search.replace_text("#9"));
    settle(&mut rt);
    assert!(rt.find("prs/open-number").is_some(), "Open #9 is offered");
    rt.click("prs/open-number");
    settle(&mut rt);
    assert_eq!(rt.state.github.error, None);
    assert_eq!(rt.state.github.live.as_ref().unwrap().selected, Some(9));
    tick(&mut rt);
    tick(&mut rt);
    run(&mut rt, 0.3);
    assert!(fake.calls().is_empty(), "{:?}", fake.heads());
    assert!(engine::log(&rt.state).is_empty());
    assert!(engine::waiting(&rt.state).is_empty());
    let preview = engine::preview(&rt.state, &ready);
    assert!(
        preview
            .iter()
            .any(|(n, v)| *n == 9 && matches!(v, Verdict::Miss(_))),
        "{preview:?}"
    );
}

one!(
    a_rule_whose_when_changed_while_running_does_not_restart_on_a_push,
    when_changed
);

/// Editing a rule's When lets its running run finish. New commits then stop that run, and the rule doesn't start
/// again on the new head for the event it no longer has.
fn when_changed(opened: Opened) {
    let mut rt = opened.rt;
    let fake = Fake::held(&mut rt);
    connect(&mut rt);
    let mut open = rule("open", Event::Opened, vec![]);
    save(&mut rt, vec![open.clone()]);
    tick(&mut rt);
    list(vec![row(7, "s7", |_| {})]);
    tick(&mut rt);
    wait(&mut rt, "the run", |s| count(s, &Outcome::Running) == 1);
    fake.settled(1);
    open.when = Event::ReadyForReview;
    save(&mut rt, vec![open]);
    assert_eq!(
        count(&rt.state, &Outcome::Running),
        1,
        "an edit lets it run"
    );
    list(vec![row(7, "t7", |_| {})]);
    tick(&mut rt);
    fake.release();
    run(&mut rt, 0.5);
    tick(&mut rt);
    run(&mut rt, 0.3);
    assert_eq!(
        fake.heads(),
        [(7, "s7".into())],
        "{:?}",
        outcomes(&rt.state)
    );
    assert!(engine::waiting(&rt.state).is_empty());
}

one!(
    feedback_on_a_pr_that_left_the_inbox_has_nowhere_to_go,
    left_inbox
);

/// Feedback on a pull request goes to its head branch. Once the PR leaves the inbox (merged while another one is
/// selected) Slice no longer knows that branch, so there is nowhere to send it rather than the checkout's branch.
fn left_inbox(opened: Opened) {
    use crate::guide::ReviewTarget;
    let mut rt = opened.rt;
    list(vec![row(7, "s7", |p| p["headRefName"] = json!("seven"))]);
    connect(&mut rt);
    let place = |s: &State| crate::connectors::place_of(s, &ReviewTarget::PullRequest(7));
    assert_eq!(place(&rt.state).map(|p| p.branch), Some("seven".into()));
    list(vec![]);
    tick(&mut rt);
    assert_eq!(rt.state.github.live.as_ref().unwrap().selected, Some(42));
    assert_eq!(place(&rt.state), None);
}

one!(a_door_wait_ends_when_its_pr_is_merged, merged_while_waiting);

/// A rule waiting on a PR's doors doesn't fire once that PR is merged in Slice: the merge rewrites the listed row
/// before the next list refresh, and the doors arriving then end the wait instead of starting a run.
fn merged_while_waiting(opened: Opened) {
    let mut rt = opened.rt;
    let fake = Fake::install(&mut rt);
    connect(&mut rt);
    save(
        &mut rt,
        vec![rule("door", Event::Pushed, vec![Condition::AnyOneWay])],
    );
    tick(&mut rt);
    push(&mut rt);
    run(&mut rt, 0.3);
    assert_eq!(engine::waiting(&rt.state).len(), 1);
    rt.update(|s, _| {
        let live = s.github.live.as_mut().unwrap();
        live.prs.iter_mut().find(|p| p.number == 42).unwrap().state = crate::state::PrState::Merged;
    });
    let store = crate::automations::work::context(&rt.state)
        .unwrap()
        .store
        .expect("a job store in the fixture");
    store
        .set_doors(42, "def", None, &[Some(DoorKind::OneWay)])
        .unwrap();
    wait(&mut rt, "the wait to end", |s| {
        engine::waiting(s).is_empty()
    });
    run(&mut rt, 0.3);
    assert!(fake.calls().is_empty(), "{:?}", fake.heads());
    assert_eq!(done(&rt.state), 0);
    fs::remove_file("changed").unwrap();
}

one!(a_queued_run_goes_before_a_wiki_page, before_wiki);

/// Both places are taken by wiki pages: the run queues, and gets the next free place before a page that waited longer.
fn before_wiki(opened: Opened) {
    let mut rt = opened.rt;
    let fake = Fake::held(&mut rt);
    connect(&mut rt);
    save(&mut rt, vec![rule("push", Event::Pushed, vec![])]);
    let slots = rt.state.local.slots.clone();
    let cancel = Arc::new(AtomicBool::new(false));
    let (one, two) = (slots.wait(&cancel).unwrap(), slots.wait(&cancel).unwrap());
    let (send, page) = std::sync::mpsc::channel();
    let flag = cancel.clone();
    std::thread::spawn(move || send.send(slots.wait(&flag)));
    push(&mut rt);
    assert_eq!(count(&rt.state, &Outcome::Queued), 1);
    drop(one);
    wait(&mut rt, "the run", |s| count(s, &Outcome::Running) == 1);
    assert!(page.try_recv().is_err(), "the page still waits");
    drop(two);
    assert!(page.recv_timeout(Duration::from_secs(10)).unwrap().is_some());
    fake.release();
    wait(&mut rt, "the run to finish", |s| done(s) == 1);
    fs::remove_file("changed").unwrap();
}

one!(old_paths_of_renamed_files_count, old_paths);

fn old_paths(opened: Opened) {
    use crate::automations::risk::Tier;
    let mut rt = opened.rt;
    let fake = Fake::install(&mut rt);
    let files = "rest/repos_test_project_pulls_42_files_per_page_100.json";
    fs::create_dir_all("rest").unwrap();
    // Control: the file edited in place.
    fs::write(
        files,
        r#"[[{"filename":"src/auth/a.rs","status":"modified","patch":"@@ -1 +1 @@\n-old\n+new"}]]"#,
    )
    .unwrap();
    connect(&mut rt);
    let never = || vec![Condition::NeverTouches(vec!["src/auth/**".into()])];
    rt.update(|s, _| {
        let rules = vec![rule("never", Event::Pushed, never())];
        let sensitive = vec!["**/auth/**".into()];
        engine::save_rules(
            s,
            Rules {
                rules,
                sensitive,
                merge: Vec::new(),
                shares: Vec::new(),
            },
        )
        .unwrap()
    });
    tick(&mut rt);
    let verdicts = |rt: &mut Runtime<State>| {
        rt.update(engine::want_files);
        wait(rt, "changed files", |s| {
            let head = &s
                .github
                .live
                .as_ref()
                .unwrap()
                .prs
                .iter()
                .find(|p| p.number == 42)
                .unwrap()
                .head_sha;
            engine::files_for_test(s, 42, head).is_some()
        });
        [
            never(),
            vec![Condition::ChangedPaths(vec!["src/auth/**".into()])],
            vec![Condition::RiskTier(vec![Tier::Full])],
        ]
        .map(|c| {
            matches!(
                engine::preview(&rt.state, &rule("p", Event::Opened, c))[..],
                [(42, Verdict::Match(_))]
            )
        })
    };
    assert_eq!(verdicts(&mut rt), [false, true, true], "control: in place");
    // The push moves the same file out of src/auth.
    fs::write(
        files,
        r#"[[{"filename":"src/util/a.rs","previous_filename":"src/auth/a.rs","status":"renamed","patch":"@@ -1 +1 @@\n-old\n+new"}]]"#,
    )
    .unwrap();
    push(&mut rt);
    run(&mut rt, 0.5);
    let got = verdicts(&mut rt);
    let ran = fake.calls().len();
    fs::remove_file("changed").unwrap();
    assert_eq!(
        (got, ran),
        ([false, true, true], 0),
        "[never touches, changed paths, tier Full] match, and runs of the Never touches rule"
    );
}

one!(unreadable_automations_files_are_never_overwritten, unreadable_store_files);

fn unreadable_store_files(opened: Opened) {
    let mut rt = opened.rt;
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().to_path_buf();
    rt.state.automations.dir = Some(dir.clone());
    let repo_dir = crate::automations::store::repo_dir(&dir, "test/project");
    fs::create_dir_all(&repo_dir).unwrap();
    let rules_path = repo_dir.join("rules.json");
    let ledger_path = repo_dir.join("ledger.json");
    // Directories at the file paths produce deterministic I/O errors regardless of process privileges.
    fs::create_dir(&rules_path).unwrap();
    fs::create_dir(&ledger_path).unwrap();

    connect(&mut rt);
    tick(&mut rt);
    let mut err = Ok(());
    rt.update(|s, _| err = engine::save_rules(s, Rules::default()));
    assert!(err.is_err(), "save_rules refuses to overwrite unreadable rules.json");
    assert!(rules_path.is_dir(), "rules.json stays untouched");
    assert!(ledger_path.is_dir(), "ledger.json stays untouched");
    assert!(!repo_dir.join("rules.json.bad").exists());
    assert!(!repo_dir.join("ledger.json.bad").exists());

    // Once the user moves/removes the unreadable rules.json, saving resumes without reconnecting.
    fs::remove_dir(&rules_path).unwrap();
    let mut ok = Err(String::new());
    rt.update(|s, _| ok = engine::save_rules(s, Rules::default()));
    assert!(ok.is_ok(), "save_rules resumes after rules.json is cleared: {ok:?}");
    assert!(rules_path.is_file());
}
