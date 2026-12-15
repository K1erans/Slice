//! The connected inbox's Git reads and its push, run on the machine that holds the checkout:
//! in process for a local repository, in the Slice server for a remote one. GitHub API calls
//! stay with the client; only Git runs here.
use crate::{Result, git};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// What the inbox knows about a checkout. Each value is read fresh before a push, and the push
/// goes ahead only when all of them still match.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Checkout {
    /// The checkout's canonical folder on its own machine.
    pub path: PathBuf,
    /// `git remote get-url origin`.
    pub origin: String,
    /// `git remote get-url --push --all origin`, empty when it can't be read.
    pub push: String,
    /// The current branch, empty when HEAD is detached.
    pub branch: String,
    /// The HEAD commit, empty on an unborn branch.
    pub head: String,
}

fn trimmed(path: &Path, args: &[&str]) -> Result<String> {
    git(path, args).map(|s| s.trim_end().to_owned())
}

pub fn read(path: &Path) -> Result<Checkout> {
    let path = path
        .canonicalize()
        .map_err(|e| format!("Check the repository folder. {e}"))?;
    Ok(Checkout {
        origin: trimmed(&path, &["remote", "get-url", "origin"])?,
        push: trimmed(&path, &["remote", "get-url", "--push", "--all", "origin"])
            .unwrap_or_default(),
        branch: trimmed(&path, &["branch", "--show-current"])?,
        head: trimmed(&path, &["rev-parse", "--verify", "HEAD"]).unwrap_or_default(),
        path,
    })
}

/// Pushes `expected.head` to `expected.branch` at `expected.push`, only when a fresh read of
/// the checkout still matches `expected` in every field.
pub fn push(expected: &Checkout) -> Result<()> {
    if expected.branch.is_empty()
        || expected.head.is_empty()
        || expected.push.is_empty()
        || read(&expected.path)? != *expected
    {
        return Err("The checkout changed. Refresh before continuing.".into());
    }
    let spec = format!("{}:refs/heads/{}", expected.head, expected.branch);
    git(
        &expected.path,
        &[
            "push",
            "--no-force",
            "--no-follow-tags",
            &expected.push,
            &spec,
        ],
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixture::Repo;

    #[test]
    fn a_push_whose_checkout_moved_since_its_read_is_refused_and_pushes_nothing() {
        let remote = Repo::new();
        remote.git(&["commit", "--allow-empty", "-m", "base"]);
        let local = Repo::new();
        let url = format!("file://{}", remote.root.display());
        local.git(&["remote", "add", "origin", &url]);
        local.git(&["checkout", "-b", "topic"]);
        local.git(&["commit", "--allow-empty", "-m", "first"]);
        let stale = read(&local.root).unwrap();
        local.git(&["commit", "--allow-empty", "-m", "second"]);

        assert_eq!(
            push(&stale).unwrap_err(),
            "The checkout changed. Refresh before continuing."
        );
        assert_eq!(remote.git(&["branch", "--list", "topic"]), "");

        // The same checkout read afresh pushes its current head.
        let fresh = read(&local.root).unwrap();
        push(&fresh).unwrap();
        assert_eq!(remote.git(&["rev-parse", "topic"]), fresh.head);
    }
}
