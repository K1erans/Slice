//! GitHub reads and writes for merge rules: the rules file on the default branch (AM-14), every open pull request as
//! a [`Snapshot`] for the queue (AM-15) and the Merge button (AM-20), a head's changed files, maintainers, recent bot
//! posts for the bot score editor (AM-17), and saving the rules file as a commit or a pull request (AM-18). The review
//! settings file (`slice_core::rules::SETTINGS_PATH`) is read and saved the same way, by path.
//!
//! Reads only fill facts; judging stays in `slice_core::rules`.

use super::{Repo, Result, api, encode, get, list, read};
use serde_json::{Value, json};
use slice_core::rules::{self, Snapshot};
use std::collections::HashMap;

mod bots;
mod rest;
mod save;
mod snapshots;

pub(super) use snapshots::actor;

/// The most items Slice reads of one list of one pull request (reviews, comments, labels, check runs, statuses), as
/// the merge App reads them. Past it the list is unknown.
const MOST_ITEMS: usize = 3000;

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

/// A repository file as [`Repo::fetch_file`] found it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Fetched {
    /// Its text, or no such file (`yaml: None`).
    Read(RulesRead),
    /// There, but not a text file Slice can read (a folder, a symlink, over 1 MiB, not UTF-8). `why` names the file,
    /// in the merge App's words. `read.yaml` is `None`; `read.blob` is GitHub's sha when it gave one.
    Unreadable { read: RulesRead, why: String },
}

/// One open pull request as the merge queue reads it: GitHub's facts and what the queue needs beside them.
#[derive(Clone, Debug, Default)]
pub struct PrRead {
    /// GitHub's facts, filled as [`Repo::merge_snapshots`] says.
    pub snap: Snapshot,
    /// The base branch's commit (`baseRefOid`). Changed files are read per head and base, so a retargeted pull
    /// request's files are read again.
    pub base_sha: String,
    /// The lists that couldn't be read in full, each a sentence naming it and why. The queue doesn't judge a pull
    /// request with any: its verdict waits.
    pub unread: Vec<String>,
    /// The `Slice merge` check runs on the head, whichever App posted them.
    pub app_runs: Vec<AppRun>,
}

/// A `Slice merge` check run on a pull request's head.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AppRun {
    /// The GitHub App that posted it, by slug.
    pub slug: String,
    /// Its id, to read its text with [`Repo::check_run_text`].
    pub id: u64,
    /// Its output text, when already read.
    pub text: Option<String>,
    /// What GitHub shows of the run beside its text (status, conclusion, times, title, summary), hashed: the App
    /// rewrites its run in place, so a text read is kept only while this stays the same. Empty when `text` is read.
    pub version: String,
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
    /// Each file's patch as GitHub lists it, in its order: what personal rules' Jev statements are scored on.
    pub patches: Vec<FilePatch>,
}

/// One changed file's diff, as `pulls/{n}/files` gives it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FilePatch {
    /// The path at the head.
    pub path: String,
    /// The path before a rename (`previous_filename`).
    pub previous: Option<String>,
    /// The unified diff's hunks. `None`: GitHub sent none (a binary file, or a diff too large to show).
    pub patch: Option<String>,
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
    /// The file at `path` (from the repository root) on the default branch (`self.base`). A 404 is `yaml: None`,
    /// not an error; a file Slice can't read is an error naming it. The queue reads with [`Repo::fetch_file`].
    #[cfg(test)]
    pub fn repo_file(&self, path: &str) -> Result<RulesRead> {
        match self.fetch_file(path)? {
            Fetched::Read(read) => Ok(read),
            Fetched::Unreadable { why, .. } => Err(format!("{why}.")),
        }
    }

    /// [`Repo::repo_file`], telling a file Slice can't read apart from a failed read: only the read can fail.
    pub fn fetch_file(&self, path: &str) -> Result<Fetched> {
        let endpoint = format!(
            "repos/{}/contents/{path}?ref={}",
            self.name,
            encode(&self.base)
        );
        match get(&endpoint) {
            Ok(reply) => Ok(snapshots::file_read(&reply, &self.base, path)),
            Err(e) if e.contains("HTTP 404") => Ok(Fetched::Read(RulesRead {
                branch: self.base.clone(),
                yaml: None,
                blob: None,
            })),
            Err(e) => Err(e),
        }
    }

    /// Every open pull request, drafts included, newest first, by number. One GraphQL query, in pages of at most 10
    /// pull requests. Fills author, base, head_ref, head, state, fork, body, labels, mergeable, review_decision,
    /// reviews (commit, body, can_write, submitted_at), unresolved_threads, checks (kind, state, required, commit,
    /// description, summary, updated_at, suite, poster login with `maintainer: false`; oldest first) and comments
    /// (created_at, updated_at). A list the query holds only part of (reviews, comments, labels, the head's checks) is
    /// read in full over REST; one that still can't be is named in [`PrRead::unread`]. Leaves the rest to the
    /// caller: files, moved_from, head_since, sensitive, viewer, assessed, jev, and `Poster::maintainer`.
    pub fn merge_snapshots(&self) -> Result<Vec<(u32, PrRead)>> {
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
        self.snapshots_of(&numbers)
    }

    /// The open ones of pull requests `numbers`, in that order, filled as [`Repo::merge_snapshots`] says.
    pub fn snapshots_of(&self, numbers: &[u32]) -> Result<Vec<(u32, PrRead)>> {
        let mut out = Vec::with_capacity(numbers.len());
        for page in numbers.chunks(snapshots::PAGE) {
            let data = read(&snapshots::query(page), self.variables(None))?;
            for &n in page {
                // Merged or closed since the numbers were read: no longer in the queue.
                if let Some(snap) = snapshots::snapshot(&data, n)?
                    && matches!(snap.state, rules::PrState::Open | rules::PrState::Draft)
                {
                    out.push((n, self.complete(n, snap, snapshots::extras(&data, n))));
                }
            }
        }
        Ok(out)
    }

    /// Pull request `n` alone, in any state, filled as [`Repo::merge_snapshots`] fills each one.
    pub fn merge_snapshot(&self, n: u32) -> Result<PrRead> {
        let data = read(&snapshots::query(&[n]), self.variables(None))?;
        let snap = snapshots::snapshot(&data, n)?
            .ok_or_else(|| format!("GitHub has no pull request #{n}."))?;
        Ok(self.complete(n, snap, snapshots::extras(&data, n)))
    }

    /// `snap` with every list GraphQL cut short read again over REST or paged GraphQL.
    fn complete(&self, n: u32, mut snap: Snapshot, mut extras: snapshots::Extras) -> PrRead {
        let mut unread = Vec::new();
        let more = extras.more;
        let mut app_runs = extras.app_runs;
        let pr = format!("repos/{}/pulls/{n}", self.name);
        let issue = format!("repos/{}/issues/{n}", self.name);
        if more.reviews {
            match self.reviews(&pr) {
                Ok(reviews) => snap.reviews = reviews,
                Err(why) => unread.push(format!("Slice couldn't read every review: {why}")),
            }
        }
        if more.comments {
            match capped(list(&format!("{issue}/comments"))) {
                Ok(comments) => snap.comments = rest::comments(&comments),
                Err(why) => unread.push(format!("Slice couldn't read every comment: {why}")),
            }
        }
        if more.labels {
            match capped(list(&format!("{issue}/labels"))) {
                Ok(labels) => snap.labels = rest::labels(&labels),
                Err(why) => unread.push(format!("Slice couldn't read every label: {why}")),
            }
        }
        if let Some(after) = extras.threads_after {
            match self.more_threads(n, extras.threads_unresolved, after) {
                Ok(count) => snap.unresolved_threads = count,
                Err(why) => {
                    unread.push(format!("Slice couldn't read every review thread: {why}"));
                }
            }
        }
        if more.checks {
            // `commits(last: 1)` can lag behind the head: then none of the head's required checks are known yet.
            let required_ok = match (extras.checks_on_head, extras.checks_after) {
                (true, None) => Ok(()),
                (_, after) => {
                    self.more_required_checks(n, &snap.head, after, &mut extras.required)
                }
            };
            match required_ok.and_then(|()| self.head_checks(&snap.head, &extras.required)) {
                Ok((checks, runs)) => {
                    snap.checks = checks;
                    app_runs = runs;
                }
                Err(why) => {
                    unread.push(format!(
                        "Slice couldn't read every check on the head: {why}"
                    ));
                    app_runs.clear();
                }
            }
        }
        PrRead {
            snap,
            base_sha: extras.base_sha,
            unread,
            app_runs,
        }
    }

    /// Pages `reviewThreads` past the first 100, up to [`MOST_ITEMS`].
    fn more_threads(&self, n: u32, mut unresolved: usize, cursor: String) -> Result<Option<usize>> {
        self.page_graphql(
            Some(cursor),
            MOST_ITEMS / 100 - 1,
            |after| {
                let mut vars = self.variables(Some(n));
                vars["after"] = json!(after);
                let data = read(snapshots::THREADS_PAGE, vars)?;
                Ok(data["repository"]["pullRequest"]["reviewThreads"].clone())
            },
            |batch| unresolved += snapshots::unresolved_in(batch),
        )?;
        Ok(Some(unresolved))
    }

    /// Pages `statusCheckRollup.contexts` on `head` past the first 100 (or from the start when `after` is `None`),
    /// inserting every required check into `required`.
    fn more_required_checks(
        &self,
        n: u32,
        head: &str,
        after: Option<String>,
        required: &mut std::collections::HashSet<(rules::CheckKind, String)>,
    ) -> Result<()> {
        let max = MOST_ITEMS / 100 - usize::from(after.is_some());
        self.page_graphql(
            after,
            max,
            |after| {
                let mut vars = self.variables(Some(n));
                vars["head"] = json!(head);
                vars["after"] = after.map_or(Value::Null, |c| json!(c));
                let data = read(snapshots::REQUIRED_CHECKS_PAGE, vars)?;
                let commit = &data["repository"]["object"];
                // A commit without any check has no rollup: nothing is required on it, and there's no next page.
                if after.is_none() && commit.is_object() && commit["statusCheckRollup"].is_null() {
                    return Ok(json!({}));
                }
                Ok(commit["statusCheckRollup"]["contexts"].clone())
            },
            |batch| snapshots::collect_required(batch, required),
        )
    }

    /// Walks up to `max_pages` pages of a GraphQL connection, failing if more pages remain past the cap.
    fn page_graphql(
        &self,
        mut after: Option<String>,
        max_pages: usize,
        mut fetch: impl FnMut(Option<&str>) -> Result<Value>,
        mut on_page: impl FnMut(&Value),
    ) -> Result<()> {
        let mut more = true;
        for _ in 0..max_pages {
            let batch = fetch(after.as_deref())?;
            // A list that is gone isn't the list's end.
            if !batch.is_object() {
                return Err("GitHub left out a page of them".into());
            }
            on_page(&batch);
            more = batch["pageInfo"]["hasNextPage"] == true;
            if !more {
                break;
            }
            match snapshots::next_cursor(&batch) {
                Some(next) if after.as_deref() != Some(next.as_str()) => after = Some(next),
                _ => break,
            }
        }
        if more {
            return Err("there are more than 3,000 of them".into());
        }
        Ok(())
    }

    /// Every review of the pull request at REST `pr`, each reviewer's push access asked once.
    fn reviews(&self, pr: &str) -> Result<Vec<rules::Review>> {
        let entries = capped(list(&format!("{pr}/reviews")))?;
        let mut can_write = HashMap::new();
        for login in rest::reviewers(&entries) {
            let endpoint = format!(
                "repos/{}/collaborators/{}/permission",
                self.name,
                encode(&login)
            );
            let push = match get(&endpoint) {
                Ok(reply) => rest::can_push(&reply),
                Err(e) if e.contains("HTTP 404") => false,
                Err(e) => return Err(e),
            };
            can_write.insert(login, push);
        }
        Ok(rest::reviews(&entries, &can_write))
    }

    /// `head`'s check runs and statuses, oldest first, and the `Slice merge` runs among them.
    fn head_checks(
        &self,
        head: &str,
        required: &std::collections::HashSet<(rules::CheckKind, String)>,
    ) -> Result<(Vec<rules::CommitCheck>, Vec<AppRun>)> {
        let sha = super::commits::commit_id(head)?;
        let commit = format!("repos/{}/commits/{sha}", self.name);
        let runs = capped(list_in(&format!("{commit}/check-runs"), "check_runs"))?;
        let statuses = capped(list(&format!("{commit}/statuses")))?;
        let (mut checks, app_runs) = rest::check_runs(&runs, head, required);
        checks.extend(rest::statuses(&statuses, head, required));
        checks.sort_by_key(|c| c.updated_at);
        Ok((checks, app_runs))
    }

    /// A check run's output text: where the merge App puts its report.
    pub fn check_run_text(&self, id: u64) -> Result<String> {
        let reply = get(&format!("repos/{}/check-runs/{id}", self.name))?;
        Ok(reply["output"]["text"]
            .as_str()
            .unwrap_or_default()
            .to_owned())
    }

    /// Pull request `n`'s changed files at `head` against base branch `base`. Fails if the head is no longer `head`
    /// or the pull request no longer targets `base` (it was retargeted while loading).
    pub fn head_files(&self, n: u32, head: &str, base: &str) -> Result<HeadFiles> {
        let endpoint = format!("repos/{}/pulls/{n}", self.name);
        let files = snapshots::head_files(&list(&format!("{endpoint}/files"))?, head)?;
        let now = get(&endpoint)?;
        if now["head"]["sha"] != head || now["base"]["ref"] != base {
            return Err(
                "This pull request changed while loading. Refresh to load the latest version."
                    .into(),
            );
        }
        Ok(files)
    }

    /// The text of `path` at commit `at`, as personal Jev reads it (the merge App's way: base64 contents, invalid
    /// UTF-8 replaced). `None` when GitHub has no text for it there: no such file, a folder, or a file over the
    /// contents API's limit. Only a failed read is an error.
    pub fn file_at(&self, path: &str, at: &str) -> Result<Option<String>> {
        let endpoint = format!(
            "repos/{}/contents/{}?ref={}",
            self.name,
            encode(path),
            encode(at)
        );
        match get(&endpoint) {
            Ok(reply) => Ok(snapshots::lossy_text(&reply)),
            Err(e) if e.contains("HTTP 404") => Ok(None),
            Err(e) => Err(e),
        }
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

/// Every item of a paged REST list whose pages are objects holding the items under `key` (`check-runs`).
fn list_in(endpoint: &str, key: &str) -> Result<Vec<Value>> {
    let pages = api("GET", &format!("{endpoint}?per_page=100"), None, true)?;
    let pages = pages
        .as_array()
        .ok_or("GitHub did not return pages of results.")?;
    let mut out = Vec::new();
    for page in pages {
        out.extend(
            page[key]
                .as_array()
                .ok_or_else(|| format!("GitHub did not return {key}."))?
                .iter()
                .cloned(),
        );
    }
    Ok(out)
}

/// A list read, unknown past [`MOST_ITEMS`].
fn capped(read: Result<Vec<Value>>) -> Result<Vec<Value>> {
    let items = read?;
    if items.len() > MOST_ITEMS {
        return Err("there are more than 3,000 of them".into());
    }
    Ok(items)
}
