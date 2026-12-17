//! Commits and PR stack pages on a real target, drawn alone: `ensure` + `poll` + `view` on a
//! temporary repository (a branch with two commits, local changes with no commits, no base).
use super::*;
use crate::guide::ReviewTarget;
use crate::local::fixture::Repo;
use crate::views::pull_requests::history;
use rune::{Cx, El, col};
use std::cell::RefCell;
use std::time::{Duration, Instant};

thread_local! {
    /// The page drawn instead of the app, once a test shows one.
    static PAGE: RefCell<Option<(ReviewTarget, bool)>> = const { RefCell::new(None) };
}

fn page(s: &State, cx: &mut Cx<State>) -> El {
    let Some((target, stack)) = PAGE.with(|p| p.borrow().clone()) else {
        return crate::app::view(s, cx);
    };
    crate::theme::apply(&s.settings.theme().palette);
    let k = crate::theme::kit();
    rune_kit::root(
        col()
            .w_full()
            .h_full()
            .child(history::view(s, &target, stack, &k)),
        Vec::new(),
    )
}

/// The app, tall enough to draw a whole page without scrolling.
pub(super) fn runtime() -> Runtime<State> {
    PAGE.with(|p| p.take());
    let spec = rune::AppSpec {
        view: page,
        ..crate::spec()
    };
    let mut rt = App::new(spec).headless_runtime((1440.0, 2400.0), Env::new(true, 1.0));
    rt.frame(0.0);
    rt
}

/// Shows the Commits (or PR stack) page of `target` and waits for its reads.
pub(super) fn show(rt: &mut Runtime<State>, target: ReviewTarget, stack: bool) {
    PAGE.with(|p| *p.borrow_mut() = Some((target.clone(), stack)));
    rt.update(|s, tx| history::ensure(s, &target, tx));
    wait(rt);
}

/// Advances frames until nothing on the page says it is loading.
pub(super) fn wait(rt: &mut Runtime<State>) {
    let until = Instant::now() + Duration::from_secs(15);
    rt.frame(0.05);
    while texts(rt).iter().any(|t| t.starts_with("Loading")) {
        assert!(Instant::now() < until, "still loading: {:?}", texts(rt));
        std::thread::sleep(Duration::from_millis(5));
        rt.frame(0.05);
    }
    rt.frame(0.05);
}

pub(super) fn texts(rt: &Runtime<State>) -> Vec<String> {
    rt.elements()
        .iter()
        .filter(|e| !e.exiting)
        .filter_map(|e| e.text.clone())
        .collect()
}

pub(super) fn shows(rt: &Runtime<State>, text: &str) -> bool {
    texts(rt).iter().any(|t| t == text)
}

/// Opens `repo` as the local repository, as Add repository does.
fn open(repo: &Repo) -> Runtime<State> {
    let mut rt = runtime();
    rt.update(|s, tx| crate::local::open(s, crate::local::Open::Existing(repo.root.clone()), tx));
    crate::local::tests::settle(&mut rt);
    assert_eq!(rt.state.local.error, None);
    assert!(rt.state.is_local());
    rt
}

fn commit(repo: &Repo, file: &str, message: &str) {
    std::fs::write(repo.root.join(file), format!("{message}\n")).unwrap();
    repo.git(&["add", file]);
    repo.git(&["commit", "-qm", message]);
}

#[test]
fn history_ui_branch_commits_open_the_older_ones_files() {
    let repo = Repo::new();
    commit(&repo, "readme.md", "Start");
    repo.git(&["checkout", "-qb", "feature"]);
    commit(&repo, "a.rs", "Add a");
    commit(&repo, "b.rs", "Add b");
    let mut rt = open(&repo);
    show(&mut rt, ReviewTarget::Branch, false);
    assert!(shows(&rt, "Since main"), "{:?}", texts(&rt));
    assert!(shows(&rt, "Add b") && shows(&rt, "Add a"));
    assert!(shows(&rt, "Commit 1 of 2"));
    let newest = repo.git(&["rev-parse", "--short=7", "HEAD"]);
    let older = repo.git(&["rev-parse", "--short=7", "HEAD~1"]);
    assert!(
        rt.find(&format!("prs/history/{newest}/0")).is_some(),
        "the newest commit's files"
    );
    rt.click("prs/history/commit/1");
    wait(&mut rt);
    assert!(shows(&rt, "Commit 2 of 2"));
    assert!(
        rt.find(&format!("prs/history/{older}/0")).is_some(),
        "{:?}",
        texts(&rt)
    );
    assert!(
        rt.find(&format!("prs/history/{older}/1")).is_none(),
        "one file: a.rs"
    );
    assert!(rt.find(&format!("prs/history/{newest}/0")).is_none());
    assert!(texts(&rt).iter().any(|t| t.contains("a.rs")));
    rt.click("prs/history/previous");
    wait(&mut rt);
    assert!(shows(&rt, "Commit 1 of 2"));
}

#[test]
fn history_ui_local_changes_with_no_commits_and_no_base_say_so() {
    let repo = Repo::new();
    commit(&repo, "readme.md", "Start");
    repo.git(&["checkout", "-qb", "feature"]);
    std::fs::write(repo.root.join("readme.md"), "edited\n").unwrap();
    let mut rt = open(&repo);
    show(&mut rt, ReviewTarget::LocalChanges, false);
    assert!(
        shows(&rt, "No commits yet. Your changes aren't committed."),
        "{:?}",
        texts(&rt)
    );
    show(&mut rt, ReviewTarget::Branch, false);
    assert!(shows(&rt, "No commits since main."), "{:?}", texts(&rt));
    show(&mut rt, ReviewTarget::LocalChanges, true);
    assert!(
        texts(&rt).iter().any(|t| t.starts_with("PR stack shows")),
        "no stack outside a PR"
    );

    // On main itself there is no other branch to compare with.
    let repo = Repo::new();
    commit(&repo, "readme.md", "Start");
    let mut rt = open(&repo);
    show(&mut rt, ReviewTarget::Branch, false);
    assert!(
        texts(&rt)
            .iter()
            .any(|t| t.starts_with("No branch to compare with.")),
        "{:?}",
        texts(&rt)
    );
}
