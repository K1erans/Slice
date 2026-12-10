//! Headless interaction tests: drive the real app (view, `on_key`, `poll`) with
//! clicks, typing and shortcuts on Rune's virtual clock, and check the mock state.

use rune::{App, Env, Key, KeyEvent, Mods, Runtime};

use crate::state::{PrFilter, Route, State};

fn app() -> Runtime<State> {
    let mut rt = App::new(crate::spec()).headless_runtime((1440.0, 900.0), Env::new(true, 1.0));
    rt.frame(0.0);
    rt
}

/// Advance the virtual clock by `secs` in 60 Hz frames.
fn run(rt: &mut Runtime<State>, secs: f64) {
    for _ in 0..(secs * 60.0).ceil() as usize {
        rt.frame(1.0 / 60.0);
    }
}

fn type_text(rt: &mut Runtime<State>, s: &str) {
    rt.key(KeyEvent { key: Key::Text(s.into()), mods: Mods::default() });
    run(rt, 0.1);
}

/// Ctrl+<c> (the platform's primary modifier off macOS).
fn ctrl(rt: &mut Runtime<State>, c: char, shift: bool) {
    let mods = Mods { cmd: true, ctrl: true, shift, ..Mods::default() };
    rt.key(KeyEvent { key: Key::Command(c), mods });
    run(rt, 0.1);
}

#[test]
fn commit_moves_included_files_into_history() {
    let mut rt = app();
    let (commits, changes, ahead) = (rt.state.commits.len(), rt.state.changes.len(), rt.state.branch().ahead);
    let included = rt.state.included_count();
    assert!(included > 0);

    rt.click("changes/summary");
    run(&mut rt, 0.1);
    type_text(&mut rt, "Make ledger timeouts configurable");
    rt.click("changes/commit");
    run(&mut rt, 0.2);

    let s = &rt.state;
    assert_eq!(s.commits.len(), commits + 1, "a commit was added");
    assert_eq!(s.commits[0].summary, "Make ledger timeouts configurable");
    assert!(s.commits[0].unpushed);
    assert_eq!(s.changes.len(), changes - included, "included files left Changes");
    assert_eq!(s.branch().ahead, ahead + 1);
    assert!(!s.toasts.is_empty(), "a toast confirms it");
}

#[test]
fn commit_button_does_nothing_without_a_summary() {
    let mut rt = app();
    let commits = rt.state.commits.len();
    rt.click("changes/commit");
    run(&mut rt, 0.2);
    assert_eq!(rt.state.commits.len(), commits);
}

#[test]
fn push_runs_then_clears_the_ahead_count() {
    let mut rt = app();
    rt.state.route = Route::History;
    run(&mut rt, 0.1);
    assert!(rt.state.unpushed_count() > 0);

    rt.click("toolbar/sync");
    run(&mut rt, 0.2);
    assert!(rt.state.op.is_some(), "push is in flight");
    run(&mut rt, 2.0);

    let s = &rt.state;
    assert!(s.op.is_none(), "push finished");
    assert_eq!(s.branch().ahead, 0);
    assert_eq!(s.unpushed_count(), 0);
}

#[test]
fn toasts_expire() {
    let mut rt = app();
    rt.click("toolbar/sync");
    run(&mut rt, 2.0);
    assert!(!rt.state.toasts.is_empty());
    run(&mut rt, 4.0);
    assert!(rt.state.toasts.is_empty(), "toasts clear after ~3s");
}

#[test]
fn discard_confirmation_removes_the_file() {
    let mut rt = app();
    crate::views::changes::scene_discard_dialog(&mut rt.state);
    run(&mut rt, 0.3);
    let changes = rt.state.changes.len();
    rt.click("changes/discard/confirm");
    run(&mut rt, 0.3);
    assert_eq!(rt.state.changes.len(), changes - 1);
}

#[test]
fn submitting_an_approval_clears_the_review_request() {
    let mut rt = app();
    rt.state.navigate(Route::PullRequests(PrFilter::WaitingOnYou));
    run(&mut rt, 0.2);
    let pr = |s: &State| s.pull_requests.iter().find(|p| p.number == 1482).unwrap().clone();
    assert!(pr(&rt.state).review_requested);
    let comments = pr(&rt.state).comments.len();

    rt.click("prs/submit-review");
    run(&mut rt, 0.3);

    let after = pr(&rt.state);
    assert!(!after.review_requested, "review submitted");
    assert_eq!(after.comments.len(), comments + 1, "a review comment was added");
}

#[test]
fn shortcuts_navigate_and_toggle() {
    let mut rt = app();
    ctrl(&mut rt, '2', false);
    assert_eq!(rt.state.route, Route::History);
    ctrl(&mut rt, '4', false);
    assert_eq!(rt.state.route, Route::PullRequests(PrFilter::Yours));
    ctrl(&mut rt, '1', false);
    assert_eq!(rt.state.route, Route::Changes);
    ctrl(&mut rt, '\\', false);
    assert!(!rt.state.sidebar_visible);
}

#[test]
fn clicking_a_branch_opens_its_overview() {
    let mut rt = app();
    let key = (0..10)
        .map(|i| format!("sidebar/branch/{i}"))
        .find(|k| rt.find(k).is_some());
    let Some(key) = key else { panic!("no sidebar branch row keys found") };
    rt.click(&key);
    run(&mut rt, 0.2);
    assert!(matches!(rt.state.route, Route::Branch(_)));
}
