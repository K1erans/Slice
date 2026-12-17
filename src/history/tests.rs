//! Branch commits on a temporary repository, and PR stack chains over an inbox list.
use super::*;
use crate::state::PrState;
use std::process::Command;

/// A temporary Git repository, removed on drop.
struct Scratch(std::path::PathBuf);

impl Scratch {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("slice-history-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let scratch = Self(dir.canonicalize().unwrap());
        scratch.git(&["init", "-q", "-b", "main"]);
        scratch.commit("readme.md", "hello\n", "Start");
        scratch
    }

    fn git(&self, args: &[&str]) {
        let ok = Command::new("git")
            .args([
                "-c",
                "user.name=Tester",
                "-c",
                "user.email=test@example.org",
            ])
            .args(args)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .current_dir(&self.0)
            .status()
            .unwrap()
            .success();
        assert!(ok, "git {args:?}");
    }

    fn commit(&self, file: &str, text: &str, message: &str) {
        std::fs::write(self.0.join(file), text).unwrap();
        self.git(&["add", file]);
        self.git(&["commit", "-qm", message]);
    }

    fn source(&self, base: &str) -> Source {
        Source::Checkout {
            location: Location::Local(self.0.clone()),
            base: base.into(),
        }
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn history_branch_commits_since_the_base_newest_first_with_files_on_demand() {
    let repo = Scratch::new("branch");
    repo.git(&["checkout", "-qb", "feature"]);
    repo.commit("a.rs", "fn a() {}\n", "Add a");
    repo.commit("b.rs", "fn b() {}\n", "Add b\n\nWhy b.");
    let source = repo.source("refs/heads/main");
    let commits = commits(&source).unwrap();
    let summaries: Vec<_> = commits.iter().map(|c| c.summary.as_str()).collect();
    assert_eq!(summaries, ["Add b", "Add a"]);
    assert_eq!(commits[0].description, "Why b.");
    assert_eq!(commits[0].author, "Tester");
    assert!(
        commits.iter().all(|c| c.files.is_empty()),
        "files load on demand"
    );
    let files = files(&source, &commits[1].sha).unwrap();
    assert_eq!(files.len(), 1);
    assert_eq!(files[0].path, "a.rs");
    assert!(files[0].unified.contains("+fn a() {}"));
}

#[test]
fn history_local_changes_with_no_commits_beyond_the_base_are_empty() {
    let repo = Scratch::new("local");
    std::fs::write(repo.0.join("readme.md"), "edited\n").unwrap();
    assert!(commits(&repo.source("refs/heads/main")).unwrap().is_empty());
}

#[test]
fn history_rejects_a_base_or_commit_git_would_read_as_an_option() {
    let repo = Scratch::new("options");
    for base in ["--output=x", "", "-n1"] {
        assert!(commits(&repo.source(base)).is_err(), "{base:?}");
    }
    assert!(!repo.0.join("x").exists());
    let source = repo.source("refs/heads/main");
    assert!(files(&source, "--output=y").is_err());
    assert!(files(&source, "0000000000000000000000000000000000000000").is_err());
    assert!(!repo.0.join("y").exists());
}

#[test]
fn history_a_missing_base_is_an_error() {
    let repo = Scratch::new("missing");
    assert!(commits(&repo.source("refs/heads/nope")).is_err());
}

fn pr(number: u32, head: &str, base: &str) -> PullRequest {
    let mut pr = crate::mock::pull_requests().remove(0);
    pr.number = number;
    pr.title = format!("PR {number}");
    pr.head = head.into();
    pr.head_ref = head.into();
    pr.base = base.into();
    pr.fork = false;
    pr.state = PrState::Open;
    pr
}

fn numbers(layers: &[Layer]) -> Vec<u32> {
    layers.iter().map(|l| l.number).collect()
}

#[test]
fn history_stack_of_a_pr_on_the_default_branch_is_itself() {
    let open = [pr(1, "a", "main"), pr(2, "b", "main")];
    assert_eq!(numbers(&stack(&open[0], &open)), [1]);
    assert_eq!(numbers(&stack(&open[0], &[])), [1], "an empty inbox");
}

#[test]
fn history_stack_follows_the_base_chain_bottom_first() {
    let open = [
        pr(3, "c", "b"),
        pr(2, "b", "a"),
        pr(1, "a", "main"),
        pr(9, "z", "c"),
    ];
    let layers = stack(&open[0], &open);
    assert_eq!(
        numbers(&layers),
        [1, 2, 3],
        "only layers below, not PRs stacked above"
    );
    assert_eq!(
        (
            layers[1].title.as_str(),
            layers[1].base.as_str(),
            layers[1].head.as_str()
        ),
        ("PR 2", "a", "b")
    );
    let two = [pr(2, "b", "a"), pr(1, "a", "main")];
    assert_eq!(numbers(&stack(&two[0], &two)), [1, 2]);
}

#[test]
fn history_stack_stops_at_a_cycle_and_duplicates() {
    let open = [pr(1, "a", "b"), pr(2, "b", "a"), pr(2, "b", "a")];
    assert_eq!(numbers(&stack(&open[0], &open)), [2, 1]);
    let own = pr(5, "x", "x");
    assert_eq!(numbers(&stack(&own, std::slice::from_ref(&own))), [5]);
}

#[test]
fn history_stack_skips_forks_and_closed_prs() {
    let mut fork = pr(2, "a", "main");
    fork.fork = true;
    fork.head = "someone:a".into();
    let mut closed = pr(4, "a", "main");
    closed.state = PrState::Closed;
    let open = [pr(3, "b", "a"), fork, closed];
    assert_eq!(numbers(&stack(&open[0], &open)), [3]);
    let mut draft = pr(6, "a", "main");
    draft.state = PrState::Draft;
    let open = [pr(3, "b", "a"), draft];
    assert_eq!(
        numbers(&stack(&open[0], &open)),
        [6, 3],
        "a draft is still open"
    );
}

#[test]
fn history_stack_of_a_long_chain_is_complete() {
    let open: Vec<_> = (1..=300)
        .map(|n| pr(n, &format!("b{n}"), &format!("b{}", n - 1)))
        .collect();
    let layers = stack(&open[299], &open);
    assert_eq!(layers.len(), 300);
    assert_eq!((layers[0].number, layers[0].base.as_str()), (1, "b0"));
}
