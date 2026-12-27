//! Merge conflict lifecycle: resolving single and concurrent files (including files that
//! share a stem), external edits, marker checks, Continue and Abort.
use serde::{Deserialize, Serialize};
use slice_core::{Action, ConflictFile, Resolution, Snapshot, fixture::Repo, read, worktree};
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
enum TargetFile {
    ATxt,
    AMd,
}

impl TargetFile {
    fn name(self) -> &'static str {
        match self {
            Self::ATxt => "a.txt",
            Self::AMd => "a.md",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
enum Side {
    Ours,
    Theirs,
    Both,
}

impl Side {
    fn to_resolution(self) -> Resolution {
        match self {
            Self::Ours => Resolution::Ours,
            Self::Theirs => Resolution::Theirs,
            Self::Both => Resolution::Both,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
enum EditKind {
    Clean,
    LeftoverMarker,
    NoNewline,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(tag = "op")]
enum Step {
    Merge,
    Resolve { file: TargetFile, side: Side },
    ResolveStale { file: TargetFile, side: Side },
    ResolveExternal { file: TargetFile },
    ExternalEdit { file: TargetFile, kind: EditKind },
    Continue,
    Abort,
}

struct Checkout {
    repo: Repo,
    base_head: String,
    /// Snapshot captured when the merge opened (used to test stale-conflict rejection).
    initial_conflicts: Vec<ConflictFile>,
    merging: bool,
}

impl Checkout {
    fn snap(&self) -> Result<Snapshot, Failure> {
        read::snapshot(&self.repo.root).map_err(|e| Failure::assert("snapshot", e))
    }

    fn resolve_one(
        root: &std::path::Path,
        target: &slice_core::Target,
        mut file: ConflictFile,
        side: Side,
        inject_bug: bool,
    ) -> Result<(), Failure> {
        for h in &mut file.hunks {
            h.resolution = Some(side.to_resolution());
        }
        let had_hunks = !file.hunks.is_empty();
        let name = file.path.clone();
        worktree::apply(target, &Action::Resolve(file))
            .map_err(|e| Failure::assert("resolve-fresh", format!("{name}: {e}")))?;
        let text = fs::read_to_string(root.join(&name))
            .map_err(|e| Failure::assert("read-resolved", e.to_string()))?;
        if inject_bug {
            fs::write(root.join(&name), format!("<<<<<<< bug\n{text}")).unwrap();
        }
        let text = fs::read_to_string(root.join(&name))
            .map_err(|e| Failure::assert("read-resolved", e.to_string()))?;
        ensure(
            "no-markers-after-resolve",
            !text.contains("<<<<<<<") && !text.contains(">>>>>>>"),
            format!("{name} still has conflict markers:\n{text}"),
        )?;
        if had_hunks {
            match side {
                Side::Ours => {
                    ensure(
                        "ours-kept",
                        text.contains("ours"),
                        format!("{name} missing ours content:\n{text}"),
                    )?;
                    ensure(
                        "theirs-dropped",
                        !text.contains("theirs"),
                        format!("{name} kept theirs content:\n{text}"),
                    )?;
                }
                Side::Theirs => {
                    ensure(
                        "theirs-kept",
                        text.contains("theirs"),
                        format!("{name} missing theirs content:\n{text}"),
                    )?;
                    ensure(
                        "ours-dropped",
                        !text.contains("ours"),
                        format!("{name} kept ours content:\n{text}"),
                    )?;
                }
                Side::Both => {
                    ensure(
                        "both-kept",
                        text.contains("ours") && text.contains("theirs"),
                        format!("{name} missing both sides:\n{text}"),
                    )?;
                }
            }
        }
        Ok(())
    }
}

struct Conflicts;

impl Host for Conflicts {
    type App = Checkout;
    type Action = Step;
    type Reply = ();
    type Snap = bool;

    fn open(&self, _: &HostCtx) -> Result<Checkout, Failure> {
        let repo = Repo::new();
        // Base commit with two files sharing the same stem (`a.txt` and `a.md`).
        fs::write(repo.root.join("a.txt"), "top\nbase-txt\nbottom\n").unwrap();
        // Second file intentionally lacks a trailing newline on the conflicting line.
        fs::write(repo.root.join("a.md"), "top\nbase-md").unwrap();
        repo.git(&["add", "a.txt", "a.md"]);
        repo.git(&["commit", "-m", "base"]);
        repo.git(&["branch", "feat"]);

        // Ours on main
        fs::write(repo.root.join("a.txt"), "top\nours-txt\nbottom\n").unwrap();
        fs::write(repo.root.join("a.md"), "top\nours-md").unwrap();
        repo.git(&["commit", "-am", "ours"]);
        let base_head = repo.git(&["rev-parse", "HEAD"]);

        // Theirs on feat
        repo.git(&["switch", "feat"]);
        fs::write(repo.root.join("a.txt"), "top\ntheirs-txt\nbottom\n").unwrap();
        fs::write(repo.root.join("a.md"), "top\ntheirs-md").unwrap();
        repo.git(&["commit", "-am", "theirs"]);
        repo.git(&["switch", "main"]);

        Ok(Checkout {
            repo,
            base_head,
            initial_conflicts: Vec::new(),
            merging: false,
        })
    }

    fn act(&self, app: &mut Checkout, step: Step, ctx: &HostCtx) -> Result<(), Failure> {
        let inject_bug = ctx.bug.as_deref() == Some("leave-marker");
        match step {
            Step::Merge => {
                let snap = app.snap()?;
                let res = worktree::apply(&snap.target, &Action::Merge("feat".into()));
                ensure(
                    "merge-conflicts-reported",
                    res.is_err(),
                    "divergent merge unexpectedly succeeded without conflict",
                )?;
                let after = app.snap()?;
                let merge = after
                    .merge
                    .ok_or_else(|| Failure::assert("merge-state-present", "missing merge state"))?;
                ensure(
                    "two-conflicted-files",
                    merge.files.len() == 2,
                    format!("expected 2 conflicted files, got {}", merge.files.len()),
                )?;
                app.initial_conflicts = merge.files;
                app.merging = true;
            }
            Step::Resolve { file, side } => {
                let snap = app.snap()?;
                let Some(merge) = snap.merge else {
                    return Ok(());
                };
                let Some(cf) = merge.files.into_iter().find(|f| f.path == file.name()) else {
                    return Ok(());
                };
                if cf.hunks.is_empty() {
                    return Ok(());
                }
                Checkout::resolve_one(&app.repo.root, &snap.target, cf, side, inject_bug)?;
            }
            Step::ResolveStale { file, side } => {
                let snap = app.snap()?;
                let Some(mut cf) = app
                    .initial_conflicts
                    .iter()
                    .find(|f| f.path == file.name())
                    .cloned()
                else {
                    return Ok(());
                };
                if cf.hunks.is_empty() {
                    return Ok(());
                }
                for h in &mut cf.hunks {
                    h.resolution = Some(side.to_resolution());
                }
                let path = app.repo.root.join(file.name());
                let before = fs::read_to_string(&path).unwrap_or_default();
                let current_cf = snap
                    .merge
                    .as_ref()
                    .and_then(|m| m.files.iter().find(|f| f.path == file.name()));
                let same_hunks = |a: &[slice_core::ConflictHunk], b: &[slice_core::ConflictHunk]| {
                    a.len() == b.len()
                        && a.iter()
                            .zip(b)
                            .all(|(x, y)| x.line == y.line && x.ours == y.ours && x.theirs == y.theirs)
                };
                let changed = current_cf.is_none_or(|c| !same_hunks(&c.hunks, &cf.hunks));
                let res = worktree::apply(&snap.target, &Action::Resolve(cf));
                if changed {
                    ensure(
                        "stale-conflict-refused",
                        res.is_err(),
                        format!(
                            "stale conflict resolution unexpectedly succeeded on {}",
                            file.name()
                        ),
                    )?;
                    let after = fs::read_to_string(&path).unwrap_or_default();
                    expect_eq!("stale-preserves-file", after, before);
                }
            }
            Step::ResolveExternal { file } => {
                let snap = app.snap()?;
                let Some(merge) = snap.merge else {
                    return Ok(());
                };
                let Some(cf) = merge.files.into_iter().find(|f| f.path == file.name()) else {
                    return Ok(());
                };
                if !cf.hunks.is_empty() {
                    return Ok(());
                }
                let text = fs::read_to_string(app.repo.root.join(file.name())).unwrap_or_default();
                let has_marker = text.lines().any(|l| {
                    l.starts_with("<<<<<<<")
                        || l.starts_with("|||||||")
                        || l.starts_with(">>>>>>>")
                });
                let res = worktree::apply(&snap.target, &Action::Resolve(cf));
                if has_marker {
                    ensure(
                        "leftover-marker-refused",
                        res.is_err(),
                        format!(
                            "external resolve accepted leftover conflict markers in {}",
                            file.name()
                        ),
                    )?;
                } else {
                    ensure(
                        "clean-external-accepted",
                        res.is_ok(),
                        format!("clean external resolve failed on {}: {:?}", file.name(), res),
                    )?;
                }
            }
            Step::ExternalEdit { file, kind } => {
                if !app.merging {
                    return Ok(());
                }
                let body = match kind {
                    EditKind::Clean => "manually resolved\n",
                    EditKind::LeftoverMarker => "part\n<<<<<<< stray\n",
                    EditKind::NoNewline => "top\n<<<<<<< HEAD\nours\n=======\ntheirs\n>>>>>>> feat",
                };
                fs::write(app.repo.root.join(file.name()), body).unwrap();
            }
            Step::Continue => {
                if !app.merging {
                    return Ok(());
                }
                let snap = app.snap()?;
                let unresolved = snap.merge.as_ref().map_or(0, |m| m.files.len());
                let res = worktree::apply(&snap.target, &Action::Continue);
                if unresolved == 0 {
                    ensure(
                        "continue-succeeds-when-resolved",
                        res.is_ok(),
                        format!("Continue failed with 0 unresolved files: {:?}", res),
                    )?;
                    let after = app.snap()?;
                    ensure(
                        "merge-cleared-after-continue",
                        after.merge.is_none(),
                        "merge still active after Continue",
                    )?;
                    let parents = app.repo.git(&["log", "-1", "--format=%P", "HEAD"]);
                    ensure(
                        "merge-commit-has-two-parents",
                        parents.split_whitespace().count() == 2,
                        format!("expected 2 parents after Continue, got {parents:?}"),
                    )?;
                    // Reset back to base_head so subsequent steps can explore more merges.
                    app.repo.git(&["reset", "--hard", &app.base_head]);
                    app.merging = false;
                    app.initial_conflicts.clear();
                } else {
                    ensure(
                        "continue-refuses-unresolved",
                        res.is_err(),
                        format!("Continue succeeded with {unresolved} unresolved files"),
                    )?;
                }
            }
            Step::Abort => {
                if !app.merging {
                    return Ok(());
                }
                let snap = app.snap()?;
                let res = worktree::apply(&snap.target, &Action::Abort);
                if res.is_err() {
                    // Git refuses `merge --abort` when a staged resolution was later edited
                    // in the working tree so it won't overwrite those manual edits.
                    return Ok(());
                }
                let after = app.snap()?;
                ensure(
                    "merge-cleared-after-abort",
                    after.merge.is_none(),
                    "merge still active after Abort",
                )?;
                expect_eq!("head-restored-after-abort", after.target.head, app.base_head);
                // `git merge --abort` preserves unstaged manual edits on files whose index
                // matched HEAD; reset them here before starting another merge trial.
                app.repo.git(&["reset", "--hard", &app.base_head]);
                app.merging = false;
                app.initial_conflicts.clear();
            }
        }
        Ok(())
    }

    fn round(
        &self,
        app: &mut Checkout,
        actions: Vec<Step>,
        ctx: &HostCtx,
    ) -> Result<Vec<()>, Failure> {
        // When a round runs two `Resolve` actions on distinct files at once, run `worktree::apply`
        // concurrently on two threads with the same reviewed target — verifying that temp files
        // never collide (`File exists`) and that any thread rejected by Git's `index.lock` or
        // repository-changed guard rolls back its file cleanly without leaving `.tmp` files.
        if actions.len() == 2
            && let [
                Step::Resolve { file: f1, side: s1 },
                Step::Resolve { file: f2, side: s2 },
            ] = actions.as_slice()
            && f1 != f2
            && app.merging
        {
            let snap = app.snap()?;
            if let Some(merge) = snap.merge {
                let c1 = merge.files.iter().find(|f| f.path == f1.name()).cloned();
                let c2 = merge.files.iter().find(|f| f.path == f2.name()).cloned();
                if let (Some(mut c1), Some(mut c2)) = (c1, c2)
                    && !c1.hunks.is_empty()
                    && !c2.hunks.is_empty()
                {
                    for h in &mut c1.hunks {
                        h.resolution = Some(s1.to_resolution());
                    }
                    for h in &mut c2.hunks {
                        h.resolution = Some(s2.to_resolution());
                    }
                    let orig1 = fs::read_to_string(app.repo.root.join(f1.name())).unwrap();
                    let orig2 = fs::read_to_string(app.repo.root.join(f2.name())).unwrap();
                    let target = snap.target.clone();
                    let (r1, r2) = std::thread::scope(|scope| {
                        let target1 = &target;
                        let h1 = scope.spawn(move || worktree::apply(target1, &Action::Resolve(c1)));
                        let r2 = worktree::apply(&target, &Action::Resolve(c2));
                        (h1.join().unwrap(), r2)
                    });
                    for (name, res, orig) in [
                        (f1.name(), &r1, &orig1),
                        (f2.name(), &r2, &orig2),
                    ] {
                        match res {
                            Ok(()) => {
                                let text = fs::read_to_string(app.repo.root.join(name)).unwrap();
                                ensure(
                                    "no-markers-after-resolve",
                                    !text.contains("<<<<<<<") && !text.contains(">>>>>>>"),
                                    format!("{name} still has conflict markers:\n{text}"),
                                )?;
                            }
                            Err(e) => {
                                ensure(
                                    "no-temp-file-collision",
                                    !e.contains("os error 17") && !e.contains(".tmp"),
                                    format!("{name} hit a temp-file collision: {e}"),
                                )?;
                                let text = fs::read_to_string(app.repo.root.join(name)).unwrap();
                                expect_eq!("failed-resolve-rolls-back", text, *orig);
                            }
                        }
                    }
                    ensure(
                        "concurrent-resolve-progress",
                        r1.is_ok() || r2.is_ok(),
                        format!("both concurrent resolves failed: r1={r1:?}, r2={r2:?}"),
                    )?;
                    for entry in fs::read_dir(&app.repo.root).unwrap() {
                        let name = entry.unwrap().file_name().to_string_lossy().into_owned();
                        ensure(
                            "no-leftover-tmp-files",
                            !name.ends_with(".tmp"),
                            format!("leftover temp file in repo: {name}"),
                        )?;
                    }
                    return Ok(vec![(), ()]);
                }
            }
        }
        let mut replies = Vec::with_capacity(actions.len());
        for action in actions {
            replies.push(Host::act(self, app, action, ctx)?);
        }
        Ok(replies)
    }

    fn observe(&self, app: &Checkout, _: &HostCtx) -> Option<bool> {
        Some(app.merging)
    }
}

impl Test for Conflicts {
    type State = ();
    type Action = Step;

    fn info(&self) -> TestInfo {
        TestInfo {
            id: "conflicts".into(),
            description: Some(
                "Merge conflict resolution, concurrent file resolution, external edits, Continue and Abort".into(),
            ),
            max_steps: Some(12),
            bug: Some("leave-marker".into()),
            services: None,
            hosts: vec!["repo".into()],
            concurrency: Some(2),
            allow_pending: None,
            processes: None,
        }
    }

    fn hosts(&self) -> Hosts {
        Hosts::new().host("repo", Conflicts)
    }

    fn state(&self) {}

    fn choices(&self, w: &World<'_, ()>) -> Vec<Choice<Step>> {
        let app = w.app::<Checkout>("repo");
        if !app.merging {
            return vec![Choice::exact(Step::Merge)];
        }
        let choices = vec![
            Choice::exact(Step::Resolve {
                file: TargetFile::ATxt,
                side: Side::Ours,
            })
            .weight(2),
            Choice::exact(Step::Resolve {
                file: TargetFile::AMd,
                side: Side::Theirs,
            })
            .weight(2),
            Choice::exact(Step::Resolve {
                file: TargetFile::ATxt,
                side: Side::Both,
            }),
            Choice::exact(Step::Resolve {
                file: TargetFile::AMd,
                side: Side::Both,
            }),
            Choice::exact(Step::ExternalEdit {
                file: TargetFile::ATxt,
                kind: EditKind::Clean,
            }),
            Choice::exact(Step::ExternalEdit {
                file: TargetFile::ATxt,
                kind: EditKind::LeftoverMarker,
            }),
            Choice::exact(Step::ExternalEdit {
                file: TargetFile::AMd,
                kind: EditKind::NoNewline,
            }),
            Choice::exact(Step::ResolveExternal {
                file: TargetFile::ATxt,
            }),
            Choice::exact(Step::ResolveExternal {
                file: TargetFile::AMd,
            }),
            Choice::exact(Step::ResolveStale {
                file: TargetFile::ATxt,
                side: Side::Ours,
            }),
            Choice::exact(Step::Continue).weight(2),
            Choice::exact(Step::Abort),
        ];
        choices
    }

    fn act(&self, w: &mut World<'_, ()>, action: Step) -> Result<(), Failure> {
        w.send("repo", action);
        Ok(())
    }
}

fn main() -> std::io::Result<()> {
    serve_tests(vec![Box::new(Conflicts)])
}
