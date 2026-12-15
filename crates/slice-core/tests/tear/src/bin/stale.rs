use serde::{Deserialize, Serialize};
use slice_core::{Action, Target, fixture::Repo, read, worktree};
use std::fs;
use tear_host::{
    Choice, Failure, Host, HostCtx, Hosts, Test, TestInfo, World, expect_eq, serve_tests,
};

#[derive(Serialize, Deserialize)]
enum Step {
    Review,
    MoveLine,
    Stage,
    Normalize,
}

struct Checkout {
    repo: Repo,
    reviewed: Target,
    blob: String,
    staged: bool,
}

fn review(repo: &Repo) -> Result<Target, Failure> {
    read::target(&repo.root).map_err(|e| Failure::assert("read-target", e))
}

// Ask Git which blob it would stage, including any configured conversions.
fn blob(repo: &Repo) -> String {
    repo.git(&["hash-object", "--path=a", "a"])
}

struct Git;

impl Host for Git {
    type App = Checkout;
    type Action = Step;
    type Reply = ();
    type Snap = ();

    fn open(&self, _: &HostCtx) -> Result<Checkout, Failure> {
        let repo = Repo::new();
        fs::write(repo.root.join("a"), "one\r\n").unwrap();
        fs::write(repo.root.join("b"), "two\r\nthree\r\n").unwrap();
        Ok(Checkout {
            reviewed: review(&repo)?,
            blob: blob(&repo),
            repo,
            staged: false,
        })
    }

    fn act(&self, app: &mut Checkout, step: Step, ctx: &HostCtx) -> Result<(), Failure> {
        let repo = &app.repo;
        match step {
            Step::Review => {
                app.reviewed = review(repo)?;
                app.blob = blob(repo);
            }
            Step::MoveLine => {
                // Keep both paths untracked and their concatenated contents unchanged.
                let a = repo.root.join("a");
                let b = repo.root.join("b");
                if fs::read(&a).unwrap() == b"one\r\n" {
                    fs::write(a, "one\r\ntwo\r\n").unwrap();
                    fs::write(b, "three\r\n").unwrap();
                } else {
                    fs::write(a, "one\r\n").unwrap();
                    fs::write(b, "two\r\nthree\r\n").unwrap();
                }
            }
            Step::Normalize => {
                repo.git(&["config", "core.autocrlf", "input"]);
            }
            Step::Stage => {
                if ctx.bug.as_deref() == Some("refresh-without-review") {
                    app.reviewed = review(repo)?;
                }
                let fresh = blob(repo) == app.blob;
                let result = worktree::apply(&app.reviewed, &Action::Stage(vec!["a".into()]));
                app.staged = result.is_ok();
                if app.staged {
                    expect_eq!(
                        "stage-reviewed-blob",
                        repo.git(&["rev-parse", ":a"]),
                        &app.blob
                    );
                } else {
                    expect_eq!("rejection-keeps-index-empty", repo.git(&["ls-files"]), "");
                }
                expect_eq!("stage-only-if-fresh", app.staged, fresh);
            }
        }
        Ok(())
    }
}

struct Stale;

impl Test for Stale {
    type State = ();
    type Action = Step;

    fn info(&self) -> TestInfo {
        TestInfo {
            id: "stale".into(),
            description: Some("Stage only the blob reviewed before external edits".into()),
            max_steps: Some(10),
            bug: Some("refresh-without-review".into()),
            services: None,
            hosts: vec!["git".into()],
            concurrency: None,
            allow_pending: None,
            processes: None,
        }
    }

    fn hosts(&self) -> Hosts {
        Hosts::new().host("git", Git)
    }

    fn state(&self) {}

    fn choices(&self, w: &World<'_, ()>) -> Vec<Choice<Step>> {
        if w.app::<Checkout>("git").staged {
            return vec![];
        }
        vec![
            Choice::exact(Step::Review),
            Choice::exact(Step::MoveLine),
            Choice::exact(Step::Stage),
            Choice::exact(Step::Normalize),
        ]
    }

    fn act(&self, w: &mut World<'_, ()>, step: Step) -> Result<(), Failure> {
        w.send("git", step);
        Ok(())
    }
}

fn main() -> std::io::Result<()> {
    serve_tests(vec![Box::new(Stale)])
}
