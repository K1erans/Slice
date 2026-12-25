//! Actions run on the worker after it validates the reviewed repository snapshot.

mod resolution;
#[cfg(test)]
mod tests;

use super::{Action, Result, Target, git, run};
pub use resolution::conflict;
use std::path::Path;

pub const REMOTE_PREFIX: &str = "Remote · ";

pub fn apply(t: &Target, action: &Action) -> Result<()> {
    let root = t.root.as_path();
    let execute = |args: &[&str]| git(root, args).map(|_| ());
    match action {
        Action::Create(name) => {
            branch_name(root, name)?;
            execute(&["switch", "--no-overwrite-ignore", "-c", name])
        }
        Action::Switch(name) => {
            branch_name(root, name)?;
            execute(&["switch", "--no-overwrite-ignore", "--no-guess", "--", name])
        }
        Action::Rename(old, new) => {
            branch_name(root, old)?;
            branch_name(root, new)?;
            execute(&["branch", "-m", "--", old, new])
        }
        Action::Delete(name) => {
            branch_name(root, name)?;
            // Git -d may accept a branch merged into its upstream but absent from HEAD.
            let branch = format!("refs/heads/{name}");
            if !run(
                root,
                &["merge-base", "--is-ancestor", &branch, "HEAD"],
                None,
            )?
            .status
            .success()
            {
                return Err("Merge this branch into the current branch before deleting it.".into());
            }
            execute(&["branch", "-d", "--", name])
        }
        Action::Merge(name) => {
            if t.detached || t.head.is_empty() {
                return Err("Switch to a local branch with a commit before merging.".into());
            }
            let from = match name.strip_prefix(REMOTE_PREFIX) {
                Some(remote) => format!("refs/remotes/{remote}"),
                None => format!("refs/heads/{name}"),
            };
            execute(&["check-ref-format", &from])?;
            clean_index_and_worktree(root)?;
            execute(&[
                "merge",
                "--no-edit",
                "--no-autostash",
                "--no-overwrite-ignore",
                "--",
                &from,
            ])
        }
        Action::Undo(sha) => undo(t, sha),
        Action::Revert(sha) => {
            if t.detached {
                return Err("Switch to a local branch before reverting a commit.".into());
            }
            commit_id(sha)?;
            clean_index_and_worktree(root)?;
            execute(&["revert", "--no-edit", "--", sha])
        }
        Action::Stash => {
            let changes = git(root, &["status", "--porcelain", "--untracked-files=all"])?;
            if changes.is_empty() {
                return Err("There are no changes to stash.".into());
            }
            // There are no user paths here. Stash internally uses the :/ pathspec
            // to remove the untracked files it saved, which literal mode breaks.
            execute(&[
                "--no-literal-pathspecs",
                "stash",
                "push",
                "--include-untracked",
            ])
        }
        Action::Apply(i) | Action::Pop(i) => {
            clean_index_and_worktree(root)?;
            let verb = if matches!(action, Action::Pop(_)) {
                "pop"
            } else {
                "apply"
            };
            execute(&["stash", verb, "--index", &format!("stash@{{{i}}}")])
        }
        Action::Drop(i) => execute(&["stash", "drop", &format!("stash@{{{i}}}")]),
        Action::Tag(name, sha, message) => {
            commit_id(sha)?;
            if message.is_empty() {
                execute(&["tag", "--", name, sha])
            } else {
                execute(&["tag", "-a", "-m", message, "--", name, sha])
            }
        }
        Action::PushTag(name) => {
            let remote = t
                .remote
                .as_deref()
                .ok_or("Configure a remote before pushing tags.")?;
            super::worktree::push_destination(root, remote)?;
            let tag = format!("refs/tags/{name}");
            execute(&["check-ref-format", &tag])?;
            super::command::git_slow(
                root,
                &[
                    "push",
                    "--no-follow-tags",
                    "--recurse-submodules=no",
                    "--",
                    remote,
                    &format!("{tag}:{tag}"),
                ],
            )
            .map(|_| ())
        }
        Action::DeleteTag(name) => execute(&["tag", "-d", "--", name]),
        Action::Resolve(file) => resolution::stage(root, file),
        Action::Continue | Action::Abort => {
            let verb = if matches!(action, Action::Continue) {
                "--continue"
            } else {
                "--abort"
            };
            for (head, command) in [("MERGE_HEAD", "merge"), ("REVERT_HEAD", "revert")] {
                if run(root, &["rev-parse", "--verify", "-q", head], None)?
                    .status
                    .success()
                {
                    return execute(&[command, verb]);
                }
            }
            Err("No merge or revert in progress. Review staged changes in Changes.".into())
        }
        _ => Err("This operation is unavailable here.".into()),
    }
}

fn branch_name(root: &Path, name: &str) -> Result<()> {
    // --branch alone accepts @{-1} and substitutes a previous checkout.
    if name == "@"
        || name.starts_with('-')
        || git(root, &["check-ref-format", "--branch", name])?.trim_end() != name
    {
        return Err("Enter a valid local branch name.".into());
    }
    Ok(())
}

fn clean_index_and_worktree(root: &Path) -> Result<()> {
    if !git(root, &["status", "--porcelain", "--untracked-files=no"])?.is_empty() {
        return Err("Commit or stash tracked changes before proceeding.".into());
    }
    Ok(())
}

pub(super) fn commit_id(sha: &str) -> Result<()> {
    if !matches!(sha.len(), 40 | 64) || !sha.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err("Select a commit from History.".into());
    }
    Ok(())
}

fn undo(t: &Target, sha: &str) -> Result<()> {
    commit_id(sha)?;
    let root = &t.root;
    if t.detached || t.head != sha {
        return Err("Only the latest commit on a local branch can be undone.".into());
    }
    let parents = git(root, &["log", "-1", "--format=%P", "HEAD"])?;
    let parent = parents.trim();
    if commit_id(parent).is_err() {
        return Err(
            "Use Revert for an initial commit. Merge commits cannot be undone here.".into(),
        );
    }
    if !git(
        root,
        &[
            "for-each-ref",
            "--contains=HEAD",
            "--format=%(refname)",
            "refs/remotes",
            "refs/tags",
        ],
    )?
    .is_empty()
    {
        return Err("A remote branch or tag contains this commit. Use Revert instead.".into());
    }
    for remote in git(root, &["remote"])?.lines() {
        if git(
            root,
            &[
                "for-each-ref",
                "--count=1",
                "--format=%(refname)",
                &format!("refs/remotes/{remote}/"),
            ],
        )?
        .is_empty()
        {
            let empty = crate::command::run_with_timeout(
                root,
                &["ls-remote", "--heads", "--tags", "--", remote],
                None,
                std::time::Duration::from_secs(5),
            )
            .is_ok_and(|out| out.status.success() && out.stdout.iter().all(u8::is_ascii_whitespace));
            if !empty {
                return Err(format!("Fetch {remote} before undoing a commit."));
            }
        }
    }
    // Move just the reviewed branch, and only if it still points at this tip.
    // This preserves both newer staged edits and the working tree.
    let branch = format!("refs/heads/{}", t.branch);
    if git(root, &["symbolic-ref", "HEAD"])?.trim_end() != branch {
        return Err("The current branch changed. Refresh and review it again.".into());
    }
    git(
        root,
        &["update-ref", "-m", "Slice: undo tip", &branch, parent, sha],
    )
    .map(|_| ())
}
