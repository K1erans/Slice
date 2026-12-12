use crate::guide::ReviewTarget;
use crate::local::{
    fixture::Repo,
    tests::{click, open_local, settle},
};
use crate::state::{Route, State};
use rune::Runtime;
use std::{
    fs,
    time::{Duration, Instant},
};

fn shows(rt: &Runtime<State>, label: &str) -> bool {
    rt.elements()
        .iter()
        .any(|e| !e.exiting && e.text.as_deref().is_some_and(|t| t.contains(label)))
}

#[test]
fn review_local_staged_and_unstaged_without_changing_git() {
    let repo = Repo::new();
    let file = repo.root.join("hello.txt");
    fs::write(&file, "staged-edit\n").unwrap();
    repo.git(&["add", "hello.txt"]);
    fs::write(&file, "later-edit\n").unwrap();
    let mut rt = open_local(&repo);
    for separate in [false, true] {
        if separate {
            rt.set_viewport((960., 600.), 1.);
        }
        rt.update(|s, _| s.local.set_separate(separate));
        settle(&mut rt);
        click(&mut rt, "changes/review");
        assert!(shows(&rt, "staged-edit"));
        assert!(!shows(&rt, "later-edit"));
        click(&mut rt, "review/mark");
        click(&mut rt, "review/next");
        assert!(shows(&rt, "later-edit"));
        click(&mut rt, "review/previous");
        assert!(shows(&rt, "Reviewed"));
        click(&mut rt, "prs/back");
        assert_eq!(rt.state.route, Route::Changes);
    }
    assert_eq!(repo.git(&["show", ":hello.txt"]), "staged-edit");
    assert_eq!(fs::read_to_string(file).unwrap(), "later-edit\n");
}

#[test]
fn review_local_picker_reads_whole_branch_and_returns_to_it() {
    let repo = Repo::new();
    repo.git(&["commit", "--allow-empty", "-m", "base"]);
    repo.git(&["switch", "-c", "topic"]);
    for file in ["one", "two"] {
        fs::write(repo.root.join(file), format!("change-{file}\n")).unwrap();
        repo.git(&["add", file]);
        repo.git(&["commit", "-m", file]);
    }
    let mut rt = open_local(&repo);
    rt.update(|s, _| super::choose_source(s));
    settle(&mut rt);
    click(&mut rt, "review/start-branch");
    let started = Instant::now();
    while rt.find("review/next").is_none() {
        assert!(started.elapsed() < Duration::from_secs(4), "missing branch walkthrough");
        std::thread::sleep(Duration::from_millis(10));
        settle(&mut rt);
    }
    assert!(shows(&rt, "change-one"));
    click(&mut rt, "review/next");
    assert!(shows(&rt, "change-two"));
    click(&mut rt, "prs/back");
    assert_eq!(rt.state.route, Route::Branch(rt.state.current_branch));
    assert!(repo.git(&["status", "--porcelain"]).is_empty());
    repo.git(&["switch", "main"]);
    rt.update(crate::local::refresh);
    settle(&mut rt);
    rt.update(|s, tx| super::start(s, ReviewTarget::Branch, tx));
    settle(&mut rt);
    assert!(shows(&rt, "Latest commit"));
    assert!(!shows(&rt, "change-two"));
}

#[test]
fn review_local_refresh_drops_stale_steps_and_marks() {
    let repo = Repo::new();
    let file = repo.root.join("note");
    fs::write(&file, "before-refresh\n").unwrap();
    let mut rt = open_local(&repo);
    click(&mut rt, "changes/review");
    click(&mut rt, "review/mark");
    assert!(shows(&rt, "1 of 1 reviewed"));
    fs::write(&file, "after-refresh\n").unwrap();
    rt.update(crate::local::refresh);
    settle(&mut rt);
    assert!(shows(&rt, "0 of 1 reviewed"));
    assert!(shows(&rt, "after-refresh"));
    assert!(!shows(&rt, "before-refresh"));
    click(&mut rt, "review/source-picker");
    click(&mut rt, "review/open-pr");
    assert!(matches!(rt.state.route, Route::PullRequests(_)));
    assert!(rt.state.github.live.is_none() && !rt.state.github.busy());
}
