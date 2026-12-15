use serde::{Deserialize, Serialize};
use slice_core::{Action, fixture::Repo, read, worktree};
use std::fs;
use tear_host::{
    Choice, Failure, Host, HostCtx, Hosts, Test, TestInfo, World, expect_eq, serve_tests,
};

#[derive(Serialize, Deserialize)]
enum Step {
    Edit,
    Stage,
    Stash,
    Pop,
}

#[derive(Serialize, PartialEq)]
struct Contents {
    index: String,
    worktree: String,
}

impl Contents {
    fn read(repo: &Repo) -> Self {
        Self {
            index: repo.git(&["show", ":file"]),
            worktree: fs::read_to_string(repo.root.join("file")).unwrap(),
        }
    }
}

struct Checkout {
    repo: Repo,
    // Keep the last observation across stash/pop for the round-trip check.
    current: Contents,
    stashed: bool,
}

struct Stash;

impl Host for Stash {
    type App = Checkout;
    type Action = Step;
    type Reply = ();
    type Snap = ();

    fn open(&self, _: &HostCtx) -> Result<Checkout, Failure> {
        let repo = Repo::new();
        fs::write(repo.root.join("file"), "base").unwrap();
        repo.git(&["add", "file"]);
        repo.git(&["commit", "-m", "base"]);
        Ok(Checkout {
            current: Contents::read(&repo),
            repo,
            stashed: false,
        })
    }

    fn act(&self, app: &mut Checkout, step: Step, ctx: &HostCtx) -> Result<(), Failure> {
        let repo = &app.repo;
        let apply = |op| {
            read::target(&repo.root)
                .and_then(|target| worktree::apply(&target, &op))
                .map_err(|err| Failure::assert("stash-action", err))
        };
        match step {
            Step::Edit => {
                let text = if app.current.worktree == "base" {
                    "edited"
                } else {
                    "base"
                };
                fs::write(repo.root.join("file"), text).unwrap();
            }
            Step::Stage => apply(Action::Stage(vec!["file".into()]))?,
            Step::Stash => {
                apply(Action::Stash)?;
                app.stashed = true;
                return Ok(());
            }
            Step::Pop => {
                let snapshot = read::snapshot(&repo.root)
                    .map_err(|err| Failure::assert("stash-snapshot", err))?;
                let stash = snapshot
                    .stashes
                    .first()
                    .ok_or_else(|| Failure::assert("stash-snapshot", "missing newest stash"))?;
                let paths: Vec<_> = stash.files.iter().map(|file| file.path.as_str()).collect();
                worktree::apply(&snapshot.target, &Action::Pop(0))
                    .map_err(|err| Failure::assert("stash-action", err))?;
                if ctx.bug.as_deref() == Some("lose-edit") {
                    fs::write(repo.root.join("file"), "lost").unwrap();
                }
                expect_eq!("stash-round-trip", Contents::read(repo), app.current);
                // The preview should name the file whose changes Pop just restored.
                expect_eq!("stash-preview", paths, ["file"]);
                app.stashed = false;
                return Ok(());
            }
        }
        app.current = Contents::read(repo);
        Ok(())
    }
}

impl Test for Stash {
    type State = ();
    type Action = Step;

    fn info(&self) -> TestInfo {
        TestInfo {
            id: "stash".into(),
            description: Some("A stash previews and restores a partially staged file".into()),
            max_steps: Some(10),
            bug: Some("lose-edit".into()),
            services: None,
            hosts: vec!["repo".into()],
            concurrency: None,
            allow_pending: None,
            processes: None,
        }
    }

    fn hosts(&self) -> Hosts {
        Hosts::new().host("repo", Stash)
    }

    fn state(&self) {}

    fn choices(&self, w: &World<'_, ()>) -> Vec<Choice<Step>> {
        let app = w.app::<Checkout>("repo");
        if app.stashed {
            return vec![Choice::exact(Step::Pop)];
        }
        let mut choices = vec![Choice::exact(Step::Edit)];
        if app.current.index != app.current.worktree {
            choices.push(Choice::exact(Step::Stage));
        }
        if app.current.index != "base" || app.current.worktree != "base" {
            choices.push(Choice::exact(Step::Stash));
        }
        choices
    }

    fn act(&self, w: &mut World<'_, ()>, action: Step) -> Result<(), Failure> {
        w.send("repo", action);
        Ok(())
    }
}

fn main() -> std::io::Result<()> {
    serve_tests(vec![Box::new(Stash)])
}
