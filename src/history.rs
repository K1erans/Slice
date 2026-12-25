//! The data behind the Commits and PR stack tools: a change's commits, one commit's files,
//! and the chain of open PRs a PR is stacked on. Reads run Git or `gh`, so call them off
//! the UI thread; [`stack`] is pure.
use crate::github::Repo;
use crate::local::Location;
use crate::state::{FileDiff, PrState, PullRequest};
use slice_core::Commit;

pub type Result<T> = std::result::Result<T, String>;

/// Where a change's commits come from.
#[derive(Clone, Debug)]
pub enum Source {
    /// A branch or local changes: the commits on HEAD that `base` doesn't have. `base` is
    /// the reference the review compares with (`views::review::checkout::comparison`).
    Checkout { location: Location, base: String },
    /// A connected PR, read from GitHub.
    Pull { repo: Repo, number: u32 },
}

/// The change's commits, newest first, at most 100, without files. Local changes with no
/// commits beyond the base give an empty list.
pub fn commits(source: &Source) -> Result<Vec<Commit>> {
    match source {
        Source::Checkout { location, base } => {
            // Git would read a base like --output=x as an option.
            if base.is_empty() || base.starts_with('-') {
                return Err("Choose a branch to compare with.".into());
            }
            location.backend().commits(location.path(), base)
        }
        Source::Pull { repo, number } => repo.commits(*number),
    }
}

/// One commit's files with their patches, read when the commit is opened.
pub fn files(source: &Source, sha: &str) -> Result<Vec<FileDiff>> {
    match source {
        Source::Checkout { location, .. } => location.backend().patch(location.path(), sha),
        Source::Pull { repo, .. } => repo.commit_files(sha),
    }
}

/// One PR in a stack.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Layer {
    pub number: u32,
    pub title: String,
    pub base: String,
    pub head: String,
    /// The head commit: a push to the layer changes it (and its files).
    pub sha: String,
}

/// The PRs `pr` is stacked on, bottom first, ending with `pr` itself: the open PR whose
/// head branch is `pr`'s base, then that PR's, and so on. Only PRs from this repository
/// count (a fork's branch is another repository's); the chain stops at a cycle or a base
/// that no open PR has as its head. Of several open PRs with that head, the first in
/// `open` (the inbox's newest) wins.
pub fn stack(pr: &PullRequest, open: &[PullRequest]) -> Vec<Layer> {
    let mut seen = std::collections::HashSet::from([pr.number]);
    let mut chain = vec![pr];
    while let Some(below) = open.iter().find(|p| {
        let top = chain[chain.len() - 1];
        !p.fork
            && matches!(p.state, PrState::Open | PrState::Draft)
            && !p.head_ref.is_empty()
            && p.head_ref == top.base
    }) {
        if !seen.insert(below.number) {
            break;
        }
        chain.push(below);
    }
    chain
        .into_iter()
        .rev()
        .map(|p| Layer {
            number: p.number,
            title: p.title.clone(),
            base: p.base.clone(),
            head: p.head_ref.clone(),
            sha: p.head_sha.clone(),
        })
        .collect()
}

/// One layer's files, read on demand. The PR's whole detail is read only when the short read
/// can't vouch for them: a layer that moved since the inbox was read, or an incomplete list.
pub fn layer_files(repo: &Repo, layer: &Layer) -> Result<Vec<FileDiff>> {
    if !layer.sha.is_empty()
        && let Some(files) = repo.layer_files(layer.number, &layer.sha, &layer.base)
    {
        return Ok(files);
    }
    repo.detail(layer.number).map(|(pr, _)| pr.files)
}

#[cfg(test)]
mod tests;
