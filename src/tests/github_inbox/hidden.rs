//! The auto-refresh while the window is hidden: it pauses unless an automation is on, an overdue one runs as the
//! window shows again, and work already started still finishes.
use super::merge_queue::{RULES, fixture, open, pr, prs, q, requests, tick, wait};
use super::*;
use crate::automations::engine;
use crate::automations::store::Rules;
use crate::automations::{Action, Event, Job, Rule};
use crate::merge_queue::{self, MergeState};
use crate::views::pull_requests::{REFRESH_SECS, send};

/// A test running `body: fn(Opened)` in the fixture with the checkout opened locally: the refresh doesn't care where
/// Git runs.
macro_rules! one {
    ($name:ident, $body:expr) => {
        #[test]
        fn $name() {
            $crate::tests::github_inbox::variant(module_path!(), stringify!($name), false, $body);
        }
    };
}

/// The merge queue's fixture with a line in `calls` for every `gh` started. A call waits while a file `slow` exists.
fn logged(opened: Opened) -> Runtime<State> {
    fixture(Some(RULES));
    fs::rename("gh", "gh-real").unwrap();
    script(
        Path::new("gh"),
        "#!/bin/sh\necho \"$6\" >> calls\nwhile test -f slow; do sleep 0.02; done\nexec \"$(dirname \"$0\")/gh-real\" \"$@\"\n",
    );
    let mut rt = open(opened);
    // The first queue read also fills its caches, so what follows is a steady refresh.
    tick(&mut rt);
    rt
}

fn calls() -> usize {
    fs::read_to_string("calls")
        .unwrap_or_default()
        .lines()
        .count()
}

/// Waits for a running refresh and the queue read it starts.
fn land(rt: &mut Runtime<State>) {
    let until = Instant::now() + Duration::from_secs(10);
    while rt.state.github.refreshing() || q(rt).busy() {
        assert!(Instant::now() < until, "stuck waiting for the refresh");
        std::thread::sleep(Duration::from_millis(5));
        rt.frame(0.0);
    }
}

/// `gh` calls over ten minutes of five-second frames.
fn ten_minutes(rt: &mut Runtime<State>) -> usize {
    let before = calls();
    for _ in 0..120 {
        rt.frame(5.0);
        land(rt);
    }
    calls() - before
}

fn automation(enabled: bool) -> Rules {
    Rules {
        rules: vec![Rule {
            id: "push".into(),
            name: "Guide each push".into(),
            enabled,
            when: Event::Pushed,
            conditions: vec![],
            actions: vec![Action::Run {
                job: Job::Guide,
                engine: None,
            }],
        }],
        ..Default::default()
    }
}

one!(
    a_hidden_window_reads_only_for_an_automation,
    ten_hidden_minutes
);

fn ten_hidden_minutes(opened: Opened) {
    let mut rt = logged(opened);
    let shown = ten_minutes(&mut rt);
    rt.set_live_visible(false);
    let hidden = ten_minutes(&mut rt);
    rt.update(|s, _| engine::save_rules(s, automation(false)).unwrap());
    let off = ten_minutes(&mut rt);
    rt.update(|s, _| engine::save_rules(s, automation(true)).unwrap());
    let on = ten_minutes(&mut rt);
    println!(
        "gh calls in 10 min: shown {shown}, hidden {hidden}, automation off {off}, automation on {on}"
    );
    assert!(shown > 0);
    assert_eq!(
        hidden, 0,
        "nobody sees a refresh while the window is hidden"
    );
    assert_eq!(off, 0, "a disabled automation needs no refresh");
    assert_eq!(on, shown, "an enabled automation keeps the whole refresh");
}

one!(an_overdue_refresh_runs_as_the_window_shows, comes_back);

fn comes_back(opened: Opened) {
    let mut rt = logged(opened);
    rt.set_live_visible(false);
    rt.frame(10.0);
    rt.set_live_visible(true);
    rt.frame(0.0);
    assert!(
        !rt.state.github.refreshing(),
        "back within the minute: nothing is due"
    );

    rt.set_live_visible(false);
    ten_minutes(&mut rt);
    prs(&[
        (46, pr(46, "4646464", "OPEN", &[], "SUCCESS")),
        (42, pr(42, "@SHA@", "OPEN", &[], "SUCCESS")),
    ]);
    rt.set_live_visible(true);
    rt.frame(0.0);
    assert!(
        rt.state.github.refreshing(),
        "overdue: it starts with the first poll"
    );
    land(&mut rt);
    let live = rt.state.github.live.as_ref().unwrap();
    assert!(
        live.prs.iter().any(|p| p.number == 46),
        "the new pull request shows"
    );
    assert_eq!(live.selected, Some(42));
}

one!(switching_back_and_forth_starts_no_extra_reads, switching);

fn switching(opened: Opened) {
    let mut rt = logged(opened);
    let before = calls();
    rt.frame(REFRESH_SECS + 1.0);
    land(&mut rt);
    let one = calls() - before;

    rt.set_live_visible(false);
    rt.frame(REFRESH_SECS * 5.0);
    let before = calls();
    // The first return starts the overdue read, and switching goes on while it runs and after it lands.
    fs::write("slow", "").unwrap();
    for i in 0..40 {
        rt.set_live_visible(i % 2 == 0);
        rt.frame(1.0);
        if i == 20 {
            fs::remove_file("slow").unwrap();
            land(&mut rt);
        }
    }
    land(&mut rt);
    assert_eq!(
        calls() - before,
        one,
        "one refresh for forty switches in 40 seconds"
    );
}

one!(work_in_flight_finishes_while_hidden, in_flight);

fn in_flight(opened: Opened) {
    let mut rt = logged(opened);
    // A refresh, with the queue read that follows it.
    prs(&[
        (46, pr(46, "4646464", "OPEN", &[], "SUCCESS")),
        (42, pr(42, "@SHA@", "OPEN", &["backend"], "SUCCESS")),
    ]);
    fs::write("slow", "").unwrap();
    rt.frame(REFRESH_SECS + 1.0);
    assert!(rt.state.github.refreshing());
    rt.set_live_visible(false);
    rt.frame(0.1);
    fs::remove_file("slow").unwrap();
    land(&mut rt);
    let listed = |rt: &Runtime<State>| {
        rt.state
            .github
            .live
            .as_ref()
            .unwrap()
            .prs
            .iter()
            .any(|p| p.number == 46)
    };
    assert!(listed(&rt), "the refresh landed");
    assert!(q(&rt).entry(46).is_some(), "so did the queue read");

    // A merge.
    rt.set_live_visible(true);
    fs::write("slow", "").unwrap();
    rt.update(|s, _| merge_queue::merge(s, 42));
    rt.set_live_visible(false);
    rt.frame(0.1);
    assert!(q(&rt).busy(), "the merge still runs");
    fs::remove_file("slow").unwrap();
    wait(&mut rt);
    assert_eq!(
        q(&rt).merging.as_ref().map(|m| &m.state),
        Some(&MergeState::Merged)
    );
    assert!(requests().contains("/pulls/42/merge"), "{}", requests());
}

one!(a_write_still_reads_the_list_while_hidden, written);

/// Hiding the window right after a write doesn't lose the one list read the write asked for.
fn written(opened: Opened) {
    let mut rt = logged(opened);
    prs(&[
        (46, pr(46, "4646464", "OPEN", &[], "SUCCESS")),
        (42, pr(42, "@SHA@", "OPEN", &[], "SUCCESS")),
    ]);
    rt.update(|s, tx| send(s, 42, github::Action::Comment("Looks good".into()), tx));
    rt.set_live_visible(false);
    settle(&mut rt);
    rt.frame(0.1);
    land(&mut rt);
    assert_eq!(rt.state.github.error, None);
    let live = rt.state.github.live.as_ref().unwrap();
    assert!(live.prs.iter().any(|p| p.number == 46));
    assert_eq!(ten_minutes(&mut rt), 0, "and then it pauses");
}
