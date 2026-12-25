//! Git actions driven through the real window, against a temporary checkout.
use crate::local::{Action, Result, fixture::Repo, read};
use crate::state::{Route, State};
use rune::{App, Env, Runtime};
use std::fs;

fn act(r: &Repo, action: Action) -> Result<()> {
    slice_core::actions::apply(&read::target(&r.root)?, &action)
}

fn commit(r: &Repo, contents: &str) -> String {
    fs::write(r.root.join("file"), contents).unwrap();
    r.git(&["add", "file"]);
    r.git(&["commit", "-m", contents.trim()]);
    r.git(&["rev-parse", "HEAD"])
}

fn conflicted() -> Repo {
    let r = Repo::new();
    commit(&r, "first\nbase\nlast\n");
    r.git(&["switch", "-c", "topic"]);
    commit(&r, "first\ntheirs\nlast\n");
    r.git(&["switch", "main"]);
    commit(&r, "first\nours\nlast\n");
    assert!(act(&r, Action::Merge("topic".into())).is_err());
    assert!(!r.git(&["ls-files", "-u"]).is_empty());
    r
}

fn app(r: &Repo) -> Runtime<State> {
    let mut rt = App::new(crate::spec()).headless_runtime((1360.0, 820.0), Env::new(true, 1.0));
    rt.state.local = Default::default();
    let snapshot = read::snapshot(&r.root).unwrap();
    rt.state.local.location = Some(crate::local::Location::Local(snapshot.target.root.clone()));
    crate::local::replace(&mut rt.state, snapshot);
    settle(&mut rt);
    rt
}

fn settle(rt: &mut Runtime<State>) {
    for _ in 0..20 {
        rt.frame(1.0 / 60.0);
    }
    let start = std::time::Instant::now();
    while rt.state.local.busy() || rt.state.local.reading_stats() {
        assert!(start.elapsed().as_secs() < 60, "Git action timed out");
        std::thread::sleep(std::time::Duration::from_millis(5));
        rt.frame(0.05);
    }
    assert_eq!(rt.state.local.error, None);
}

#[test]
fn conflict_controls_stage_then_continue_against_git() {
    let r = conflicted();
    let mut rt = app(&r);
    assert_eq!(rt.state.route, Route::Conflicts);
    rt.click("conflicts/hunk/0/0/use-theirs");
    settle(&mut rt);
    assert!(!r.git(&["ls-files", "-u"]).is_empty());
    rt.click("conflicts/stage");
    settle(&mut rt);
    assert_eq!(r.git(&["show", ":file"]), "first\ntheirs\nlast");
    rt.click("conflicts/continue");
    settle(&mut rt);
    assert_eq!(
        r.git(&["rev-parse", "HEAD^2"]),
        r.git(&["rev-parse", "topic"])
    );
    assert!(rt.state.merge.is_none());
}

#[test]
fn history_loads_selected_patch_and_cancel_preserves_tip() {
    let r = Repo::new();
    let first = commit(&r, "before");
    let second = commit(&r, "after");
    let mut rt = app(&r);
    rt.state.route = Route::History;
    settle(&mut rt);
    // Cards read each commit's files without loading its patch.
    let stats = rt.state.commits[1].stats.as_ref().expect("stats for an older commit");
    assert_eq!((stats.len(), stats[0].additions), (1, 1));
    assert!(rt.state.commits[1].files.is_empty());
    rt.click(&format!("history/commit/{first}"));
    settle(&mut rt);
    assert!(rt.state.commits[1].files[0].unified.contains("+before"));
    assert!(rt.find("history/undo").is_none());
    rt.click("history/back");
    settle(&mut rt);
    rt.click(&format!("history/commit/{second}"));
    settle(&mut rt);
    rt.click("history/undo");
    settle(&mut rt);
    assert!(rt.state.local.confirmation.is_some());
    rt.click("local/confirm/cancel");
    settle(&mut rt);
    assert!(rt.state.local.confirmation.is_none());
    assert_eq!(r.git(&["rev-parse", "HEAD"]), second);
}

#[test]
fn branch_creation_and_tag_deletion_use_the_real_checkout() {
    use rune::{Key, KeyEvent, Mods};
    let r = Repo::new();
    let tip = commit(&r, "sample");
    let mut rt = app(&r);
    rt.state.route = Route::Branch(rt.state.current_branch);
    settle(&mut rt);
    rt.click("branch/new");
    settle(&mut rt);
    for key in [Key::Text("topic".into()), Key::Enter] {
        rt.key(KeyEvent {
            key,
            mods: Mods::default(),
        });
        settle(&mut rt);
    }
    assert_eq!(r.git(&["branch", "--show-current"]), "topic");
    assert!(rt.find("branch/review").is_some());
    rt.state.route = Route::Tags;
    settle(&mut rt);
    rt.click("tags/new");
    settle(&mut rt);
    rt.key(KeyEvent {
        key: Key::Text("v1".into()),
        mods: Mods::default(),
    });
    settle(&mut rt);
    rt.click("tags/create/confirm");
    settle(&mut rt);
    assert_eq!(r.git(&["rev-parse", "v1"]), tip);
    rt.click("tags/delete");
    settle(&mut rt);
    rt.click("tags/delete/cancel");
    settle(&mut rt);
    assert_eq!(r.git(&["tag"]), "v1");
    rt.click("tags/delete");
    settle(&mut rt);
    rt.click("tags/delete/confirm");
    settle(&mut rt);
    assert!(r.git(&["tag"]).is_empty());
}

#[test]
fn external_conflict_controls_stage_only_after_confirmation() {
    let r = conflicted();
    fs::write(r.root.join("file"), "external\n").unwrap();
    let mut rt = app(&r);
    rt.click("conflicts/mark-resolved");
    settle(&mut rt);
    assert!(rt.state.local.confirmation.is_some());
    assert!(!r.git(&["ls-files", "-u"]).is_empty());
    rt.click("local/confirm/confirm");
    settle(&mut rt);
    assert_eq!(r.git(&["show", ":file"]), "external");
}
