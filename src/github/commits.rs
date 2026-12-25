//! A PR's commits, one commit's files and a stack layer's files from GitHub's REST API, mapped
//! to Slice's own types. Every sha GitHub returns is checked before it reaches a URL or Git.
use serde_json::Value;

use super::{Repo, Result, ago, files as pull_files, get, initials, number, required};
use crate::state::FileDiff;
use slice_core::Commit;

/// GitHub lists at most 250 commits on a PR; the tools show the newest 100, like a branch.
const CAP: usize = 100;

impl Repo {
    /// PR `n`'s changed files with their patches, in two REST GETs. `None` unless both reads
    /// succeed, the PR is still at commit `head` into branch `base`, and GitHub listed as many
    /// files as it counts: [`Repo::detail`] then reads them, or says why it can't.
    pub fn layer_files(&self, n: u32, head: &str, base: &str) -> Option<Vec<FileDiff>> {
        let endpoint = format!("repos/{}/pulls/{n}", self.name);
        let files = pull_files(&endpoint).ok()?;
        let meta = get(&endpoint).ok()?;
        (number(&meta) == Ok(n)
            && meta["head"]["sha"] == head
            && meta["base"]["ref"] == base
            && meta["changed_files"].as_u64() == Some(files.len() as u64))
        .then_some(files)
    }
}

/// A full or abbreviated hex commit id; anything else could name another endpoint.
pub(super) fn commit_id(sha: &str) -> Result<&str> {
    if (7..=64).contains(&sha.len()) && sha.bytes().all(|b| b.is_ascii_hexdigit()) {
        Ok(sha)
    } else {
        Err("Not a commit id.".into())
    }
}

/// Drops control and invisible characters, which could disguise what the text says.
/// `lines` keeps line breaks and tabs (a description); otherwise they go too (a summary).
pub(super) fn clean(text: &str, lines: bool) -> String {
    text.chars()
        .filter(|&c| {
            !(c.is_control() && !(lines && matches!(c, '\n' | '\t')))
                && !slice_core::job::invisible(c)
        })
        .collect()
}

/// `pulls/<n>/commits`, slurped pages of oldest-first entries, as newest-first commits
/// without files. A sha listed twice keeps its first entry.
pub(super) fn list(pages: Value) -> Result<Vec<Commit>> {
    let pages: Vec<Vec<Value>> = serde_json::from_value(pages)
        .map_err(|_| "GitHub returned an invalid commit list.".to_owned())?;
    let mut seen = std::collections::HashSet::new();
    let mut commits = Vec::new();
    for v in pages.into_iter().flatten() {
        let sha = commit_id(&required(&v, "sha")?)?.to_owned();
        if !seen.insert(sha.clone()) {
            continue;
        }
        let message = v["commit"]["message"].as_str().unwrap_or("");
        let (summary, body) = message.split_once('\n').unwrap_or((message, ""));
        let author = v["author"]["login"]
            .as_str()
            .or_else(|| v["commit"]["author"]["name"].as_str())
            .map_or_else(|| "ghost".to_owned(), |name| clean(name, false));
        commits.push(Commit {
            summary: clean(summary, false),
            description: clean(body.trim(), true),
            author_initials: initials(&author),
            author,
            age: ago(v["commit"]["author"]["date"].as_str().unwrap_or("")),
            unpushed: false,
            tags: Vec::new(),
            files: Vec::new(),
            stats: None,
            sha,
        });
    }
    commits.reverse();
    commits.truncate(CAP);
    Ok(commits)
}

/// `commits/<sha>`, slurped pages of the commit with a slice of its files each, as one
/// file list. Every page must describe `sha`.
pub(super) fn files(pages: Value, sha: &str) -> Result<Vec<FileDiff>> {
    let pages = pages
        .as_array()
        .filter(|p| !p.is_empty())
        .ok_or("GitHub returned an invalid commit.")?;
    let mut files = Vec::new();
    for page in pages {
        // `sha` may be abbreviated; GitHub answers with the full id.
        if !page["sha"]
            .as_str()
            .unwrap_or("")
            .to_ascii_lowercase()
            .starts_with(&sha.to_ascii_lowercase())
        {
            return Err("GitHub returned a different commit.".into());
        }
        for f in page["files"]
            .as_array()
            .ok_or("GitHub did not return the commit's files.")?
        {
            let mut file =
                FileDiff::new(&required(f, "filename")?, f["patch"].as_str().unwrap_or(""));
            file.blob = f["sha"].as_str().map(str::to_owned);
            file.previous = f["previous_filename"].as_str().map(str::to_owned);
            files.push(file);
        }
    }
    Ok(files)
}
