//! Worktree lifecycle: Stage, Unstage, Discard, Ignore, Commit, Undo, and Delete branch
//! with special filenames (spaces, globs, leading `#`/`!`, nested paths) and unborn repos.
use serde::{Deserialize, Serialize};
use slice_core::{Action, Snapshot, fixture::Repo, read, worktree};
use std::fs;
use tear_host::{
    Choice, Failure, Host, HostCtx, Hosts, Test, TestInfo, World, expect_eq, serve_tests,
};

fn ensure(name: &str, cond: bool, msg: impl Into<String>) -> Result<(), Failure> {
    if cond {
        Ok(())
    } else {
        Err(Failure::assert(name, msg))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
enum Name {
    Plain,
    Spaces,
    Glob,
    Hash,
    Bang,
    Nested,
}

impl Name {
    const ALL: [Self; 6] = [
        Self::Plain,
        Self::Spaces,
        Self::Glob,
        Self::Hash,
        Self::Bang,
        Self::Nested,
    ];

    fn path(self) -> &'static str {
        match self {
            Self::Plain => "note.txt",
            Self::Spaces => "my file.txt",
            Self::Glob => "a[1]*.txt",
            Self::Hash => "#draft.txt",
            Self::Bang => "!important.txt",
            Self::Nested => "sub/deep.txt",
        }
    }
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(tag = "op")]
enum Step {
    Write { file: Name, version: u8 },
    Remove { file: Name },
    Stage { file: Name },
    Unstage { file: Name },
    Discard { file: Name },
    Ignore { file: Name },
    Commit,
    Undo,
}

struct Checkout {
    repo: Repo,
    /// Path through a symlink pointing at `repo.root` (as on macOS `/tmp` -> `/private/tmp`
    /// or a symlinked `~/Code` folder).
    open_root: std::path::PathBuf,
    _link_dir: std::path::PathBuf,
    commits: usize,
}

impl Drop for Checkout {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self._link_dir);
    }
}

impl Checkout {
    fn snap(&self) -> Result<Snapshot, Failure> {
        read::snapshot(&self.open_root).map_err(|e| Failure::assert("snapshot", e))
    }

    fn write_file(&self, file: Name, body: &str) {
        let full = self.open_root.join(file.path());
        if let Some(parent) = full.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(full, body).unwrap();
    }
}

struct WorktreeModel;

impl Host for WorktreeModel {
    type App = Checkout;
    type Action = Step;
    type Reply = ();
    type Snap = usize;

    fn open(&self, ctx: &HostCtx) -> Result<Checkout, Failure> {
        // Start with an unborn repo (no commits yet) so unborn Stage/Unstage/Commit/Ignore
        // paths are exercised as well as post-commit Undo/Discard.
        let repo = Repo::new();
        let link_dir = repo.root.with_extension(format!("link-{}", ctx.seed));
        let _ = fs::remove_dir_all(&link_dir);
        fs::create_dir_all(&link_dir).unwrap();
        #[cfg(unix)]
        let open_root = {
            let link = link_dir.join("via-symlink");
            std::os::unix::fs::symlink(&repo.root, &link).unwrap();
            link
        };
        #[cfg(not(unix))]
        let open_root = repo.root.clone();
        Ok(Checkout {
            repo,
            open_root,
            _link_dir: link_dir,
            commits: 0,
        })
    }

    fn act(&self, app: &mut Checkout, step: Step, ctx: &HostCtx) -> Result<(), Failure> {
        match step {
            Step::Write { file, version } => {
                app.write_file(file, &format!("v{version}\n"));
            }
            Step::Remove { file } => {
                let full = app.repo.root.join(file.path());
                if full.is_file() {
                    fs::remove_file(full).unwrap();
                }
            }
            Step::Stage { file } => {
                let snap = app.snap()?;
                let Some(entry) = snap.changes.iter().find(|e| e.path == file.path()) else {
                    return Ok(());
                };
                if entry.unstaged.is_none() {
                    return Ok(());
                }
                worktree::apply(&snap.target, &Action::Stage(vec![file.path().into()]))
                    .map_err(|e| Failure::assert("stage-succeeds", format!("{}: {e}", file.path())))?;
                let after = app.snap()?;
                let after_entry = after.changes.iter().find(|e| e.path == file.path());
                ensure(
                    "stage-clears-unstaged",
                    after_entry.is_none_or(|e| e.unstaged.is_none()),
                    format!(
                        "{} still has unstaged diff after Stage: {:?}",
                        file.path(),
                        after_entry
                    ),
                )?;
            }
            Step::Unstage { file } => {
                let snap = app.snap()?;
                let Some(entry) = snap.changes.iter().find(|e| e.path == file.path()) else {
                    return Ok(());
                };
                if entry.staged.is_none() {
                    return Ok(());
                }
                let wt_before = fs::read(app.repo.root.join(file.path())).ok();
                worktree::apply(&snap.target, &Action::Unstage(vec![file.path().into()]))
                    .map_err(|e| Failure::assert("unstage-succeeds", format!("{}: {e}", file.path())))?;
                let wt_after = fs::read(app.repo.root.join(file.path())).ok();
                expect_eq!("unstage-keeps-worktree", wt_after, wt_before);
                let after = app.snap()?;
                let after_entry = after.changes.iter().find(|e| e.path == file.path());
                ensure(
                    "unstage-clears-staged",
                    after_entry.is_none_or(|e| e.staged.is_none()),
                    format!(
                        "{} still staged after Unstage: {:?}",
                        file.path(),
                        after_entry
                    ),
                )?;
            }
            Step::Discard { file } => {
                let snap = app.snap()?;
                let Some(entry) = snap.changes.iter().find(|e| e.path == file.path()) else {
                    return Ok(());
                };
                let can_discard =
                    entry.staged.is_none() && !entry.conflict && entry.original.is_none();
                let res = worktree::apply(&snap.target, &Action::Discard(file.path().into()));
                if can_discard {
                    ensure(
                        "discard-succeeds",
                        res.is_ok(),
                        format!("Discard failed on unstaged {}: {:?}", file.path(), res),
                    )?;
                    let after = app.snap()?;
                    ensure(
                        "discard-removes-change",
                        !after.changes.iter().any(|e| e.path == file.path()),
                        format!("{} still in changes after Discard", file.path()),
                    )?;
                } else {
                    ensure(
                        "discard-refuses-staged",
                        res.is_err(),
                        format!("Discard unexpectedly succeeded on staged {}", file.path()),
                    )?;
                }
            }
            Step::Ignore { file } => {
                let snap = app.snap()?;
                let Some(entry) = snap.changes.iter().find(|e| e.path == file.path()) else {
                    return Ok(());
                };
                let is_untracked = entry.staged.is_none()
                    && entry.status == slice_core::FileStatus::Added
                    && !entry.conflict
                    && entry.original.is_none();
                let res = worktree::apply(&snap.target, &Action::Ignore(file.path().into()));
                if is_untracked {
                    ensure(
                        "ignore-succeeds",
                        res.is_ok(),
                        format!("Ignore failed on untracked {}: {:?}", file.path(), res),
                    )?;
                    if ctx.bug.as_deref() == Some("ignore-drops-entry") {
                        fs::write(app.repo.root.join(".gitignore"), "").unwrap();
                    }
                    let after = app.snap()?;
                    ensure(
                        "ignored-file-hidden",
                        !after.changes.iter().any(|e| e.path == file.path()),
                        format!(
                            "{} still shows in changes after Ignore; .gitignore={:?}",
                            file.path(),
                            fs::read_to_string(app.repo.root.join(".gitignore"))
                                .unwrap_or_default()
                        ),
                    )?;
                } else {
                    ensure(
                        "ignore-refuses-tracked",
                        res.is_err(),
                        format!(
                            "Ignore unexpectedly succeeded on tracked/staged {}",
                            file.path()
                        ),
                    )?;
                }
            }
            Step::Commit => {
                let snap = app.snap()?;
                if !snap.changes.iter().any(|e| e.staged.is_some()) {
                    return Ok(());
                }
                worktree::apply(&snap.target, &Action::Commit(format!("c{}", app.commits)))
                    .map_err(|e| Failure::assert("commit-succeeds", e))?;
                app.commits += 1;
                let after = app.snap()?;
                ensure(
                    "commit-clears-staged",
                    !after.changes.iter().any(|e| e.staged.is_some()),
                    "staged changes remained after Commit",
                )?;
            }
            Step::Undo => {
                let snap = app.snap()?;
                if snap.target.head.is_empty() {
                    return Ok(());
                }
                let head_before = snap.target.head.clone();
                let wt_before: Vec<_> = Name::ALL
                    .into_iter()
                    .map(|n| (n.path(), fs::read(app.repo.root.join(n.path())).ok()))
                    .collect();
                let res = worktree::apply(&snap.target, &Action::Undo(head_before.clone()));
                if app.commits >= 2 {
                    ensure(
                        "undo-succeeds",
                        res.is_ok(),
                        format!("Undo failed with {} commits: {:?}", app.commits, res),
                    )?;
                    app.commits -= 1;
                    let after = app.snap()?;
                    ensure(
                        "undo-moves-head",
                        after.target.head != head_before,
                        "HEAD did not move after Undo",
                    )?;
                    let wt_after: Vec<_> = Name::ALL
                        .into_iter()
                        .map(|n| (n.path(), fs::read(app.repo.root.join(n.path())).ok()))
                        .collect();
                    expect_eq!("undo-preserves-worktree", wt_after, wt_before);
                } else {
                    ensure(
                        "undo-refuses-initial",
                        res.is_err(),
                        "Undo unexpectedly succeeded on initial commit",
                    )?;
                }
            }
        }
        Ok(())
    }

    fn observe(&self, app: &Checkout, _: &HostCtx) -> Option<usize> {
        Some(app.commits)
    }
}

impl Test for WorktreeModel {
    type State = ();
    type Action = Step;

    fn info(&self) -> TestInfo {
        TestInfo {
            id: "worktree".into(),
            description: Some(
                "Stage, Unstage, Discard, Ignore, Commit and Undo across special filenames and unborn repos".into(),
            ),
            max_steps: Some(14),
            bug: Some("ignore-drops-entry".into()),
            services: None,
            hosts: vec!["repo".into()],
            concurrency: None,
            allow_pending: None,
            processes: None,
        }
    }

    fn hosts(&self) -> Hosts {
        Hosts::new().host("repo", WorktreeModel)
    }

    fn state(&self) {}

    fn choices(&self, w: &World<'_, ()>) -> Vec<Choice<Step>> {
        let app = w.app::<Checkout>("repo");
        let mut choices = Vec::new();
        for file in Name::ALL {
            choices.push(Choice::exact(Step::Write { file, version: 1 }));
            choices.push(Choice::exact(Step::Write { file, version: 2 }));
            choices.push(Choice::exact(Step::Remove { file }));
            choices.push(Choice::exact(Step::Stage { file }).weight(2));
            choices.push(Choice::exact(Step::Unstage { file }));
            choices.push(Choice::exact(Step::Discard { file }));
            choices.push(Choice::exact(Step::Ignore { file }));
        }
        choices.push(Choice::exact(Step::Commit).weight(3));
        if app.commits > 0 {
            choices.push(Choice::exact(Step::Undo).weight(2));
        }
        choices
    }

    fn act(&self, w: &mut World<'_, ()>, action: Step) -> Result<(), Failure> {
        w.send("repo", action);
        Ok(())
    }
}

fn main() -> std::io::Result<()> {
    serve_tests(vec![Box::new(WorktreeModel)])
}
