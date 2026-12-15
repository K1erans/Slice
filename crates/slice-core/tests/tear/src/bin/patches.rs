use serde::{Deserialize, Serialize};
use slice_core::{FileDiff, fixture::Repo, read};
use std::fs;
use tear_host::{
    Choice, Failure, Host, HostCtx, Hosts, Test, TestInfo, World, expect_eq, serve_tests,
};

const FILE: &str = "one [1]";
const MOVED: &str = "-two\t[2]";
const OTHER: &str = "other";

#[derive(Serialize, Deserialize)]
enum Action {
    Edit,
    EditOther,
    Stage,
    Rename,
}

struct Patches;

impl Host for Patches {
    type App = Repo;
    type Action = Action;
    type Reply = ();
    type Snap = ();

    fn open(&self, _: &HostCtx) -> Result<Repo, Failure> {
        let repo = Repo::new();
        for name in [FILE, OTHER] {
            fs::write(repo.root.join(name), format!("{name}\na\nb\nc\nd\n")).unwrap();
        }
        repo.git(&["add", "."]);
        repo.git(&["commit", "-m", "base"]);
        Ok(repo)
    }

    fn act(&self, repo: &mut Repo, action: Action, ctx: &HostCtx) -> Result<(), Failure> {
        let (path, dest) = if repo.root.join(FILE).exists() {
            (FILE, MOVED)
        } else {
            (MOVED, FILE)
        };
        match action {
            // A literal U+FFFD is valid UTF-8 even beside a non-UTF-8 change.
            Action::Edit => {
                let file = repo.root.join(path);
                let suffix = if fs::read(&file).unwrap().ends_with(b"1") {
                    2
                } else {
                    1
                };
                fs::write(file, format!("++\u{fffd}\na\nb\nc\nd\n{suffix}")).unwrap();
            }
            Action::EditOther => fs::write(repo.root.join(OTHER), b"other\xff\n").unwrap(),
            Action::Stage => {
                repo.git(&["add", "."]);
            }
            Action::Rename => {
                repo.git(&["mv", "--", path, dest]);
            }
        }

        let mut changes = read::snapshot(&repo.root)
            .map_err(|e| Failure::assert("snapshot-readable", e))?
            .changes;
        if ctx.bug.as_deref() == Some("drop-staged") {
            for change in &mut changes {
                change.staged = None;
            }
        }
        // Porcelain v1 lists the destination first in -z mode.
        let status = repo.git(&["status", "--porcelain=v1", "-z", "--find-renames"]);
        let mut records = status.split_terminator('\0');
        let mut count = 0;
        while let Some(record) = records.next() {
            let path = &record[3..];
            let original = record.starts_with('R').then(|| records.next().unwrap());
            let entry = changes
                .iter()
                .find(|e| e.path == path)
                .ok_or_else(|| Failure::assert("changed-path", path))?;
            expect_eq!("rename-source", entry.original.as_deref(), original);
            for (staged, diff, code) in [
                (true, &entry.staged, record.as_bytes()[0]),
                (false, &entry.unstaged, record.as_bytes()[1]),
            ] {
                expect_eq!("patch-present", diff.is_some(), code != b' ');
                if let Some(diff) = diff {
                    check_patch(repo, path, original, staged, diff)?;
                }
            }
            count += 1;
        }
        expect_eq!("changed-count", changes.len(), count);
        Ok(())
    }
}

// Compare Slice's batched preview against Git diff restricted to one change.
fn check_patch(
    repo: &Repo,
    path: &str,
    original: Option<&str>,
    staged: bool,
    diff: &FileDiff,
) -> Result<(), Failure> {
    let mut args = vec!["diff", "--find-renames"];
    if staged {
        args.push("--cached");
    }
    args.extend(["--", path]);
    if staged {
        args.extend(original);
    }
    let output =
        slice_core::run(&repo.root, &args, None).map_err(|e| Failure::assert("git-diff", e))?;
    if !output.status.success() {
        return Err(Failure::assert(
            "git-diff",
            String::from_utf8_lossy(&output.stderr),
        ));
    }
    expect_eq!("patch-path", diff.path.as_str(), path);
    let Ok(git) = std::str::from_utf8(&output.stdout) else {
        expect_eq!("non-utf8-preview", diff.unified.contains("non-UTF-8"), true);
        return Ok(());
    };
    if let Some(start) = git.find("\n@@ ") {
        expect_eq!(
            "patch-hunks",
            diff.unified.trim_end(),
            git[start + 1..].trim_end()
        );
    } else if let Some(from) = original {
        expect_eq!(
            "rename-preview",
            diff.unified.as_str(),
            format!("Renamed from {from}")
        );
    }
    Ok(())
}

impl Test for Patches {
    type State = ();
    type Action = Action;
    fn info(&self) -> TestInfo {
        TestInfo {
            id: "patches".into(),
            description: Some("Compare staged and unstaged previews with Git".into()),
            max_steps: Some(10),
            bug: Some("drop-staged".into()),
            hosts: vec!["repo".into()],
            services: None,
            concurrency: None,
            allow_pending: None,
            processes: None,
        }
    }
    fn state(&self) {}
    fn hosts(&self) -> Hosts {
        Hosts::new().host("repo", Patches)
    }
    fn choices(&self, _: &World<'_, ()>) -> Vec<Choice<Action>> {
        [
            Action::Edit,
            Action::EditOther,
            Action::Stage,
            Action::Rename,
        ]
        .map(Choice::exact)
        .into()
    }
    fn act(&self, w: &mut World<'_, ()>, action: Action) -> Result<(), Failure> {
        w.send("repo", action);
        Ok(())
    }
}

fn main() -> std::io::Result<()> {
    serve_tests(vec![Box::new(Patches)])
}
