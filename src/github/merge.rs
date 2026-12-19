//! GitHub reads and writes for merge rules: the rules file on the default branch (AM-14), every open pull request as
//! a [`Snapshot`] for the queue (AM-15) and the Merge button (AM-20), a head's changed files, maintainers, recent bot
//! posts for the bot score editor (AM-17), and saving the rules file as a commit or a pull request (AM-18). The review
//! settings file (`slice_core::rules::SETTINGS_PATH`) is read and saved the same way, by path.
//!
//! Reads only fill facts; judging stays in `slice_core::rules`.

use super::{Repo, Result, encode, get, list, read};
use serde_json::json;
use slice_core::rules::{self, Snapshot};

mod bots;
mod save;
mod snapshots;

/// Where the shared rules live, from the repository root.
pub const RULES_PATH: &str = ".github/slice-merge.yml";

/// A repository file as read from the default branch: the rules file or the review settings file.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RulesRead {
    /// The default branch it was read from.
    pub branch: String,
    /// The file's text. `None`: the default branch has no such file (GitHub answered 404).
    pub yaml: Option<String>,
    /// The file's blob sha, to save over exactly this version. `None` when there's no file.
    pub blob: Option<String>,
}

/// One pull request's changed files at one head.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HeadFiles {
    /// The head these files are for.
    pub head: String,
    /// Path and line counts as GitHub reports them (`additions`, `deletions`), noise included. `None`: GitHub's list
    /// is incomplete (it lists at most 3,000 files).
    pub changed: Option<Vec<rules::Changed>>,
    /// The old paths of renamed files (`previous_filename`).
    pub moved_from: Vec<String>,
    /// Each file's `crate::guide::memory::fingerprint`, by path: the viewer's viewed marks are compared with these.
    pub fingerprints: Vec<(String, String)>,
}

/// One post by a bot account on one of the repository's recent pull requests: what the bot score editor live-tests
/// its template against.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BotPost {
    /// The pull request it is on.
    pub pr: u32,
    /// The bot's login, as rules spell it (`greptile-apps[bot]`).
    pub author: String,
    /// The text a bot score reads: a comment or review body, a check run's title and summary, or a status's
    /// description.
    pub text: String,
    /// When it last changed, in Unix seconds.
    pub at: i64,
}

/// How a save lands on GitHub.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SaveHow {
    /// One commit straight to the default branch.
    Commit { message: String },
    /// A new branch from the default branch's head, one commit on it, and a pull request into the default branch.
    PullRequest { title: String, body: String },
}

/// What a save did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Saved {
    /// Committed to the default branch.
    Committed { commit: String },
    /// Opened this pull request.
    Opened { number: u32, url: String },
}

impl Repo {
    /// [`RULES_PATH`] on the default branch (`self.base`). A 404 is `yaml: None`, not an error.
    pub fn rules_file(&self) -> Result<RulesRead> {
        self.repo_file(RULES_PATH)
    }

    /// The file at `path` (from the repository root) on the default branch (`self.base`). A 404 is `yaml: None`,
    /// not an error.
    pub fn repo_file(&self, path: &str) -> Result<RulesRead> {
        let endpoint = format!(
            "repos/{}/contents/{path}?ref={}",
            self.name,
            encode(&self.base)
        );
        match get(&endpoint) {
            Ok(reply) => snapshots::rules_read(&reply, &self.base),
            Err(e) if e.contains("HTTP 404") => Ok(RulesRead {
                branch: self.base.clone(),
                yaml: None,
                blob: None,
            }),
            Err(e) => Err(e),
        }
    }

    /// Every open pull request, drafts included, newest first, by number. One GraphQL query, in pages of at most 10
    /// pull requests. Fills author, base, head_ref, head, state, fork, body, labels, mergeable, review_decision,
    /// reviews (commit, body, can_write, submitted_at), unresolved_threads, checks (kind, state, required, commit,
    /// description, summary, updated_at, poster login with `maintainer: false`) and comments (created_at,
    /// updated_at). Leaves the rest to the caller: files, moved_from, head_since, sensitive, viewer, assessed, jev,
    /// and `Poster::maintainer`.
    pub fn merge_snapshots(&self) -> Result<Vec<(u32, Snapshot)>> {
        let mut numbers = Vec::new();
        let mut vars = self.variables(None);
        for _ in 0..10 {
            let data = read(snapshots::NUMBERS, vars.clone())?;
            numbers.extend(snapshots::numbers(&data)?);
            match super::graphql::next_page(&data) {
                Some(cursor) if vars["after"] != cursor.as_str() => vars["after"] = json!(cursor),
                _ => break,
            }
        }
        let mut seen = std::collections::HashSet::new();
        numbers.retain(|n| seen.insert(*n));
        let mut out = Vec::with_capacity(numbers.len());
        for page in numbers.chunks(snapshots::PAGE) {
            let data = read(&snapshots::query(page), self.variables(None))?;
            for &n in page {
                // Merged or closed since the numbers were read: no longer in the queue.
                if let Some(snap) = snapshots::snapshot(&data, n)?
                    && matches!(snap.state, rules::PrState::Open | rules::PrState::Draft)
                {
                    out.push((n, snap));
                }
            }
        }
        Ok(out)
    }

    /// Pull request `n` alone, in any state, filled as [`Repo::merge_snapshots`] fills each one.
    pub fn merge_snapshot(&self, n: u32) -> Result<Snapshot> {
        let data = read(&snapshots::query(&[n]), self.variables(None))?;
        snapshots::snapshot(&data, n)?.ok_or_else(|| format!("GitHub has no pull request #{n}."))
    }

    /// Pull request `n`'s changed files at `head`. Fails if the head is no longer `head`.
    pub fn head_files(&self, n: u32, head: &str) -> Result<HeadFiles> {
        let endpoint = format!("repos/{}/pulls/{n}", self.name);
        let files = snapshots::head_files(&list(&format!("{endpoint}/files"))?, head)?;
        if get(&endpoint)?["head"]["sha"] != head {
            return Err(
                "This pull request changed while loading. Refresh to load the latest version."
                    .into(),
            );
        }
        Ok(files)
    }

    /// Whether `login` has the maintain or admin role on this repository.
    pub fn maintainer(&self, login: &str) -> Result<bool> {
        match get(&format!(
            "repos/{}/collaborators/{}/permission",
            self.name,
            encode(login)
        )) {
            Ok(reply) => Ok(snapshots::maintains(&reply)),
            // Not a collaborator, or no such account.
            Err(e) if e.contains("HTTP 404") => Ok(false),
            Err(e) => Err(e),
        }
    }

    /// When GitHub first showed `head` on pull request `n` ([`Snapshot::head_since`]): the later of the head's
    /// earliest check suite and the newest force push onto it. `None` when GitHub shows neither yet.
    pub fn head_since(&self, n: u32, head: &str) -> Result<Option<i64>> {
        let sha = super::commits::commit_id(head)?;
        let suites = get(&format!(
            "repos/{}/commits/{sha}/check-suites?per_page=100",
            self.name
        ))?;
        let pushed = snapshots::force_pushed(
            &read(snapshots::FORCE_PUSHES, self.variables(Some(n)))?,
            head,
        );
        Ok(snapshots::first_suite(&suites).max(pushed))
    }
}
