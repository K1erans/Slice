//! The merge queue's GitHub reads as GraphQL query text and the parsing of their replies: open pull request numbers,
//! each pull request's facts as a [`Snapshot`], force pushes, check suites, the rules file and a head's files.
//!
//! Every field is checked here. An unknown enum value maps to the safe side: a check to Pending, mergeability to
//! Unknown, a review decision to none.

use super::super::{Repo, Result, encode, get, unix};
use super::{AppRun, Fetched, FilePatch, HeadFiles, RulesRead};
use crate::state::FileDiff;
use serde_json::Value;
use slice_core::rules::{
    self, CheckKind, CheckState, Comment, CommitCheck, Mergeable, Poster, PrState, Review,
    ReviewDecision, ReviewState, Snapshot,
};
use std::collections::HashSet;

/// Open pull request numbers, newest first, a page of 100.
pub(super) const NUMBERS: &str = "
query MergeQueueNumbers($owner: String!, $name: String!, $after: String) {
  repository(owner: $owner, name: $name) {
    pullRequests(states: OPEN, first: 100, after: $after, orderBy: {field: CREATED_AT, direction: DESC}) {
      pageInfo { hasNextPage endCursor }
      nodes { number }
    }
  }
}";

/// Pull requests read in one request: GitHub works out merge state per pull request, and larger pages time out.
pub(super) const PAGE: usize = 10;

/// The force pushes on one pull request, newest last.
pub(super) const FORCE_PUSHES: &str = "
query ForcePushes($owner: String!, $name: String!, $n: Int!) {
  repository(owner: $owner, name: $name) {
    pullRequest(number: $n) {
      timelineItems(itemTypes: [HEAD_REF_FORCE_PUSHED_EVENT], last: 100) {
        nodes { ... on HeadRefForcePushedEvent { createdAt afterCommit { oid } } }
      }
    }
  }
}";

/// Review threads past the first 100 on one pull request.
pub(super) const THREADS_PAGE: &str = "
query MergeThreads($owner: String!, $name: String!, $n: Int!, $after: String!) {
  repository(owner: $owner, name: $name) {
    pullRequest(number: $n) {
      reviewThreads(first: 100, after: $after) {
        pageInfo { hasNextPage endCursor }
        nodes { isResolved }
      }
    }
  }
}";

/// Required checks on a pull request's head commit, paged past the first 100 contexts.
pub(super) const REQUIRED_CHECKS_PAGE: &str = "
query MergeRequiredChecks($owner: String!, $name: String!, $n: Int!, $head: GitObjectID!, $after: String) {
  repository(owner: $owner, name: $name) {
    object(oid: $head) {
      ... on Commit {
        statusCheckRollup {
          contexts(first: 100, after: $after) {
            pageInfo { hasNextPage endCursor }
            nodes {
              __typename
              ... on CheckRun { name isRequired(pullRequestNumber: $n) }
              ... on StatusContext { context isRequired(pullRequestNumber: $n) }
            }
          }
        }
      }
    }
  }
}";

/// One request for the pull requests `numbers`, each under the alias `pr<n>`. `isRequired` needs the pull request's
/// number as an argument, so each is spelled out rather than shared through a fragment.
pub(super) fn query(numbers: &[u32]) -> String {
    let prs: String = numbers
        .iter()
        .map(|&n| format!("pr{n}: pullRequest(number: {n}) {{ {} }}\n", fields(n)))
        .collect();
    format!(
        "query MergeSnapshots($owner: String!, $name: String!) {{\n  repository(owner: $owner, name: $name) {{\n{prs}  }}\n}}"
    )
}

/// What a snapshot needs of pull request `n`. Each list says whether GitHub has more than it sent (`pageInfo`), so
/// the rest is read over REST ([`Extras::more`]); checks are the head commit's only when `commits(last: 1)` is the head.
fn fields(n: u32) -> String {
    format!(
        "number state isDraft isCrossRepository body headRefName headRefOid baseRefName baseRefOid
  mergeable mergeStateStatus reviewDecision author {{ __typename login }}
  labels(first: 100) {{ pageInfo {{ hasNextPage }} nodes {{ name }} }}
  reviews(last: 100) {{ pageInfo {{ hasPreviousPage }} nodes {{ author {{ __typename login }} state body submittedAt authorCanPushToRepository commit {{ oid }} }} }}
  reviewThreads(first: 100) {{ totalCount pageInfo {{ hasNextPage endCursor }} nodes {{ isResolved }} }}
  comments(last: 100) {{ pageInfo {{ hasPreviousPage }} nodes {{ author {{ __typename login }} body createdAt lastEditedAt }} }}
  commits(last: 1) {{ nodes {{ commit {{ oid statusCheckRollup {{ contexts(first: 100) {{ pageInfo {{ hasNextPage endCursor }} nodes {{
    __typename
    ... on CheckRun {{ databaseId name status conclusion title summary startedAt completedAt isRequired(pullRequestNumber: {n}) checkSuite {{ databaseId app {{ databaseId slug }} }} }}
    ... on StatusContext {{ context state description createdAt isRequired(pullRequestNumber: {n}) creator {{ __typename login }} }}
  }} }} }} }} }} }}"
    )
}

/// The numbers of a [`NUMBERS`] page.
pub(super) fn numbers(data: &Value) -> Result<Vec<u32>> {
    let nodes = data["repository"]["pullRequests"]["nodes"]
        .as_array()
        .ok_or("GitHub did not return the pull requests.")?;
    nodes.iter().map(number).collect()
}

/// Pull request `n` of a [`query`] reply. `None`: GitHub has no such pull request.
pub(super) fn snapshot(data: &Value, n: u32) -> Result<Option<Snapshot>> {
    let pr = &data["repository"][format!("pr{n}")];
    if pr.is_null() {
        return Ok(None);
    }
    if number(pr)? != n {
        return Err("GitHub returned another pull request.".into());
    }
    let head = text(pr, "headRefOid");
    let state = match (pr["state"].as_str(), pr["isDraft"] == true) {
        (Some("MERGED"), _) => PrState::Merged,
        (Some("CLOSED"), _) => PrState::Closed,
        (Some("OPEN"), true) => PrState::Draft,
        (Some("OPEN"), false) => PrState::Open,
        _ => return Err("GitHub returned an unknown pull request state.".into()),
    };
    Ok(Some(Snapshot {
        author: login(&pr["author"]),
        base: text(pr, "baseRefName"),
        head_ref: text(pr, "headRefName"),
        state,
        fork: pr["isCrossRepository"] == true,
        body: text(pr, "body"),
        labels: nodes(&pr["labels"])
            .iter()
            .map(|l| text(l, "name"))
            .filter(|l| !l.is_empty())
            .collect(),
        mergeable: mergeable(pr),
        review_decision: match pr["reviewDecision"].as_str() {
            Some("APPROVED") => Some(ReviewDecision::Approved),
            Some("CHANGES_REQUESTED") => Some(ReviewDecision::ChangesRequested),
            Some("REVIEW_REQUIRED") => Some(ReviewDecision::ReviewRequired),
            _ => None,
        },
        reviews: nodes(&pr["reviews"]).iter().filter_map(review).collect(),
        unresolved_threads: unresolved(&pr["reviewThreads"]),
        checks: checks(pr),
        comments: nodes(&pr["comments"]).iter().map(comment).collect(),
        head,
        ..Snapshot::default()
    }))
}

/// What the queue needs of pull request `n` of a [`query`] reply beside its [`Snapshot`].
#[derive(Debug, Default, PartialEq)]
pub(super) struct Extras {
    /// `baseRefOid`.
    pub base_sha: String,
    /// The lists GitHub holds more of than the reply has, each read again over REST.
    pub more: More,
    /// The checks branch protection requires, by kind and trimmed name, as GraphQL marks them on the head.
    pub required: HashSet<(CheckKind, String)>,
    /// The `Slice merge` check runs on the head, without their text.
    pub app_runs: Vec<AppRun>,
    /// Cursor for review threads past the first 100, and how many unresolved threads page 1 held.
    pub threads_after: Option<String>,
    pub threads_unresolved: usize,
    /// Cursor for head-commit check contexts past the first 100 (`None` when `!on_head` or no more pages).
    pub checks_after: Option<String>,
    /// Whether `commits(last: 1)` in the snapshot reply matched the PR's head.
    pub checks_on_head: bool,
}

/// Which lists of one pull request GitHub cut short.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct More {
    pub reviews: bool,
    pub comments: bool,
    pub labels: bool,
    /// More check contexts than the reply has, or the reply's commit isn't the head.
    pub checks: bool,
}

/// [`Extras`] of pull request `n` (present: [`snapshot`] read it).
pub(super) fn extras(data: &Value, n: u32) -> Extras {
    let pr = &data["repository"][format!("pr{n}")];
    let head = text(pr, "headRefOid");
    let commit = &pr["commits"]["nodes"][0]["commit"];
    let on_head = !head.is_empty() && commit["oid"] == head.as_str();
    let contexts = &commit["statusCheckRollup"]["contexts"];
    let mut required = HashSet::new();
    let mut app_runs = Vec::new();
    for c in nodes(contexts).iter().filter(|_| on_head) {
        let (kind, name) = match c["__typename"].as_str() {
            Some("CheckRun") => (CheckKind::Run, text(c, "name")),
            Some("StatusContext") => (CheckKind::Status, text(c, "context")),
            _ => continue,
        };
        if c["isRequired"] == true {
            required.insert((kind, name.trim().to_owned()));
        }
        if kind == CheckKind::Run
            && name.trim() == rules::app_report::CHECK_NAME
            && let (Some(slug), Some(id)) = (
                c["checkSuite"]["app"]["slug"]
                    .as_str()
                    .filter(|s| !s.is_empty()),
                c["databaseId"].as_u64(),
            )
        {
            let seen: Vec<&str> = [
                "status",
                "conclusion",
                "startedAt",
                "completedAt",
                "title",
                "summary",
            ]
            .iter()
            .map(|k| c[*k].as_str().unwrap_or_default())
            .collect();
            app_runs.push(AppRun {
                slug: slug.to_owned(),
                id,
                text: None,
                version: blake3::hash(seen.join("\0").as_bytes()).to_hex().to_string(),
            });
        }
    }
    let threads = &pr["reviewThreads"];
    Extras {
        base_sha: text(pr, "baseRefOid"),
        more: More {
            reviews: pr["reviews"]["pageInfo"]["hasPreviousPage"] == true,
            comments: pr["comments"]["pageInfo"]["hasPreviousPage"] == true,
            labels: pr["labels"]["pageInfo"]["hasNextPage"] == true,
            checks: !head.is_empty() && (!on_head || contexts["pageInfo"]["hasNextPage"] == true),
        },
        required,
        app_runs,
        threads_after: next_cursor(threads),
        threads_unresolved: unresolved_in(threads),
        checks_after: on_head.then(|| next_cursor(contexts)).flatten(),
        checks_on_head: on_head,
    }
}

/// Cursor to continue a GraphQL connection whose `pageInfo.hasNextPage` is true.
pub(super) fn next_cursor(connection: &Value) -> Option<String> {
    (connection["pageInfo"]["hasNextPage"] == true)
        .then(|| {
            connection["pageInfo"]["endCursor"]
                .as_str()
                .filter(|c| !c.is_empty())
                .map(str::to_owned)
        })
        .flatten()
}

/// Unresolved threads in one GraphQL `reviewThreads` page.
pub(super) fn unresolved_in(threads: &Value) -> usize {
    nodes(threads)
        .iter()
        .filter(|t| t["isResolved"] != true)
        .count()
}

/// Adds every required check context from a GraphQL `statusCheckRollup.contexts` page into `required`.
pub(super) fn collect_required(contexts: &Value, required: &mut HashSet<(CheckKind, String)>) {
    for c in nodes(contexts) {
        let (kind, name) = match c["__typename"].as_str() {
            Some("CheckRun") => (CheckKind::Run, text(c, "name")),
            Some("StatusContext") => (CheckKind::Status, text(c, "context")),
            _ => continue,
        };
        if c["isRequired"] == true {
            required.insert((kind, name.trim().to_owned()));
        }
    }
}

/// GitHub's `mergeStateStatus`, with `HAS_HOOKS` as Clean and a `CONFLICTING` pull request as Dirty.
fn mergeable(pr: &Value) -> Mergeable {
    if pr["mergeable"] == "CONFLICTING" {
        return Mergeable::Dirty;
    }
    match pr["mergeStateStatus"].as_str() {
        Some("CLEAN" | "HAS_HOOKS") => Mergeable::Clean,
        Some("UNSTABLE") => Mergeable::Unstable,
        Some("BLOCKED") => Mergeable::Blocked,
        Some("BEHIND") => Mergeable::Behind,
        Some("DIRTY") => Mergeable::Dirty,
        Some("DRAFT") => Mergeable::Draft,
        _ => Mergeable::Unknown,
    }
}

/// A submitted review. A pending one (the viewer's own, not sent yet) is none.
fn review(v: &Value) -> Option<Review> {
    let state = match v["state"].as_str()? {
        "APPROVED" => ReviewState::Approved,
        "CHANGES_REQUESTED" => ReviewState::ChangesRequested,
        "COMMENTED" => ReviewState::Commented,
        "DISMISSED" => ReviewState::Dismissed,
        _ => return None,
    };
    Some(Review {
        author: login(&v["author"]),
        state,
        commit: v["commit"]["oid"].as_str().unwrap_or_default().to_owned(),
        body: text(v, "body"),
        can_write: v["authorCanPushToRepository"] == true,
        submitted_at: time(&v["submittedAt"]).unwrap_or(0),
    })
}

/// Unresolved threads, when every thread was read.
fn unresolved(threads: &Value) -> Option<usize> {
    let read = nodes(threads);
    let total = threads["totalCount"].as_u64()? as usize;
    (read.len() >= total).then(|| read.iter().filter(|t| t["isResolved"] != true).count())
}

/// The last commit's check runs and statuses, oldest first by `updated_at` (GitHub's order among equals), as the
/// merge App sorts them.
fn checks(pr: &Value) -> Vec<CommitCheck> {
    let commit = &pr["commits"]["nodes"][0]["commit"];
    let oid = text(commit, "oid");
    let mut checks: Vec<CommitCheck> = nodes(&commit["statusCheckRollup"]["contexts"])
        .iter()
        .filter_map(|c| match c["__typename"].as_str()? {
            "CheckRun" => Some(CommitCheck {
                name: text(c, "name"),
                kind: CheckKind::Run,
                state: run_state(c),
                required: c["isRequired"] == true,
                commit: oid.clone(),
                poster: c["checkSuite"]["app"]["slug"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .map(|slug| Poster {
                        login: format!("{slug}[bot]"),
                        maintainer: false,
                    }),
                description: text(c, "title"),
                summary: text(c, "summary"),
                updated_at: time(&c["completedAt"])
                    .or_else(|| time(&c["startedAt"]))
                    .unwrap_or(0),
                suite: suite(c),
            }),
            "StatusContext" => Some(CommitCheck {
                name: text(c, "context"),
                kind: CheckKind::Status,
                state: match c["state"].as_str() {
                    Some("SUCCESS") => CheckState::Passed,
                    Some("FAILURE" | "ERROR") => CheckState::Failed,
                    _ => CheckState::Pending,
                },
                required: c["isRequired"] == true,
                commit: oid.clone(),
                poster: actor(&c["creator"]).map(|login| Poster {
                    login,
                    maintainer: false,
                }),
                description: text(c, "description"),
                summary: String::new(),
                updated_at: time(&c["createdAt"]).unwrap_or(0),
                suite: String::new(),
            }),
            _ => None,
        })
        .collect();
    checks.sort_by_key(|c| c.updated_at);
    checks
}

/// A check run's `<app id>/<check suite id>` ([`CommitCheck::suite`]); empty when GitHub doesn't give both.
fn suite(c: &Value) -> String {
    let suite = &c["checkSuite"];
    match (
        suite["app"]["databaseId"].as_u64(),
        suite["databaseId"].as_u64(),
    ) {
        (Some(app), Some(id)) => format!("{app}/{id}"),
        _ => String::new(),
    }
}

/// A check run's result: neutral and skipped pass; queued, running and anything unknown are pending.
fn run_state(c: &Value) -> CheckState {
    if c["status"] != "COMPLETED" {
        return CheckState::Pending;
    }
    match c["conclusion"].as_str() {
        Some("SUCCESS" | "NEUTRAL" | "SKIPPED") => CheckState::Passed,
        Some("CANCELLED") => CheckState::Cancelled,
        Some("FAILURE" | "TIMED_OUT" | "ACTION_REQUIRED" | "STARTUP_FAILURE" | "ERROR") => {
            CheckState::Failed
        }
        _ => CheckState::Pending,
    }
}

fn comment(v: &Value) -> Comment {
    let created_at = time(&v["createdAt"]).unwrap_or(0);
    Comment {
        author: login(&v["author"]),
        body: text(v, "body"),
        created_at,
        updated_at: time(&v["lastEditedAt"]).unwrap_or(created_at),
    }
}

/// When `head` was force-pushed onto the pull request last, from a [`FORCE_PUSHES`] reply.
pub(super) fn force_pushed(data: &Value, head: &str) -> Option<i64> {
    let items = &data["repository"]["pullRequest"]["timelineItems"];
    nodes(items)
        .iter()
        .filter(|e| !head.is_empty() && e["afterCommit"]["oid"] == head)
        .filter_map(|e| time(&e["createdAt"]))
        .max()
}

/// When GitHub first made a check suite for a commit, from `GET commits/{sha}/check-suites`.
pub(super) fn first_suite(reply: &Value) -> Option<i64> {
    reply["check_suites"]
        .as_array()?
        .iter()
        .filter_map(|s| time(&s["created_at"]))
        .min()
}

/// Whether a `collaborators/{login}/permission` reply gives the maintain or admin role.
pub(super) fn maintains(reply: &Value) -> bool {
    matches!(reply["role_name"].as_str(), Some("admin" | "maintain"))
        || reply["permission"] == "admin"
}

/// A `GET contents/{path}?ref=` reply as the file at `path` on `branch`: its text, or why it can't be read, in the
/// merge App's words, so both name the same problem the same way.
pub(super) fn file_read(reply: &Value, branch: &str, path: &str) -> Fetched {
    let read = RulesRead {
        branch: branch.to_owned(),
        yaml: None,
        blob: reply["sha"]
            .as_str()
            .filter(|s| !s.is_empty())
            .map(str::to_owned),
    };
    match file_text(reply, path) {
        Ok(text) if read.blob.is_some() => Fetched::Read(RulesRead {
            yaml: Some(text),
            ..read
        }),
        Ok(_) => Fetched::Unreadable {
            read,
            why: format!(
                "GitHub didn't send {}'s version",
                file_name(path).to_lowercase()
            ),
        },
        Err(why) => Fetched::Unreadable { read, why },
    }
}

impl Repo {
    /// The commit pull request diffs from `base_sha` (the base branch's commit) to `head` start from: their merge
    /// base, where the merge App's Jev reads removed lines.
    pub fn merge_base(&self, base_sha: &str, head: &str) -> Result<String> {
        // GitHub sends the changed files, patches and all, on page 1 only; every page names the merge base.
        let reply = get(&format!(
            "repos/{}/compare/{}...{}?per_page=1&page=2",
            self.name,
            encode(base_sha),
            encode(head)
        ))?;
        Ok(merge_base(&reply, base_sha))
    }
}

/// A `compare` reply's merge base; `base_sha` when it names none, as the merge App takes it.
pub(super) fn merge_base(reply: &Value, base_sha: &str) -> String {
    match reply["merge_base_commit"]["sha"].as_str().map(str::trim) {
        Some(sha) if !sha.is_empty() => sha.to_owned(),
        _ => base_sha.to_owned(),
    }
}

/// A contents reply's text as the merge App's Jev reads it: base64 `content`, invalid UTF-8 replaced. `None` for
/// anything else (a folder, a symlink, a file too large for the contents API).
pub(super) fn lossy_text(reply: &Value) -> Option<String> {
    if reply["type"] != "file" || reply["encoding"] != "base64" {
        return None;
    }
    let bytes = base64(reply["content"].as_str()?)?;
    Some(String::from_utf8_lossy(&bytes).into_owned())
}

/// The largest rules or review settings file either side reads, as the merge App limits it.
const MOST_FILE_BYTES: usize = 1024 * 1024;

/// How messages name the file at `path`.
pub(super) fn file_name(path: &str) -> String {
    match path {
        super::RULES_PATH => "The rules file".into(),
        rules::SETTINGS_PATH => "The review settings file".into(),
        other => format!("The file {other}"),
    }
}

fn file_text(reply: &Value, path: &str) -> std::result::Result<String, String> {
    let name = file_name(path);
    if reply.is_array() {
        return Err(format!("{name} is a folder, not a file"));
    }
    if reply["type"] != "file" {
        return Err(format!("{name} isn't a plain file"));
    }
    if reply["encoding"] != "base64" {
        return Err(format!(
            "GitHub didn't send the text of {}; keep it under 1 MiB",
            name.to_lowercase()
        ));
    }
    let bytes = base64(reply["content"].as_str().unwrap_or_default()).ok_or_else(|| {
        format!(
            "GitHub sent {} in a form that couldn't be decoded",
            name.to_lowercase()
        )
    })?;
    if bytes.len() > MOST_FILE_BYTES {
        return Err(format!("{name} is over 1 MiB"));
    }
    String::from_utf8(bytes).map_err(|_| format!("{name} isn't UTF-8 text"))
}

/// GitHub lists at most this many files of a pull request.
const MOST_FILES: usize = 3000;

/// `GET pulls/{n}/files` entries as one head's files. Fingerprints are made as the review's own file list makes them
/// (`super::super::files`), so the viewer's viewed marks compare.
pub(super) fn head_files(entries: &[Value], head: &str) -> Result<HeadFiles> {
    let mut changed = Vec::new();
    let mut moved_from = Vec::new();
    let mut fingerprints = Vec::new();
    let mut patches = Vec::new();
    for f in entries {
        let path = text(f, "filename");
        if path.is_empty() {
            return Err("GitHub did not return filename.".into());
        }
        let count = |key: &str| f[key].as_u64().unwrap_or(0) as usize;
        changed.push(rules::Changed {
            path: path.clone(),
            added: count("additions"),
            removed: count("deletions"),
        });
        if let Some(old) = f["previous_filename"].as_str().filter(|p| !p.is_empty()) {
            moved_from.push(old.to_owned());
        }
        patches.push(FilePatch {
            path: path.clone(),
            previous: f["previous_filename"]
                .as_str()
                .filter(|p| !p.is_empty())
                .map(str::to_owned),
            patch: rules::jev::listed_patch(
                f["patch"].as_str(),
                f["status"].as_str().unwrap_or_default(),
                f["additions"].as_u64().unwrap_or(0),
                f["deletions"].as_u64().unwrap_or(0),
            ),
        });
        let mut diff = FileDiff::new(&path, f["patch"].as_str().unwrap_or(""));
        diff.blob = f["sha"].as_str().map(str::to_owned);
        fingerprints.push((path, crate::guide::memory::fingerprint(&diff)));
    }
    Ok(HeadFiles {
        head: head.to_owned(),
        changed: (changed.len() < MOST_FILES).then_some(changed),
        moved_from,
        fingerprints,
        patches,
    })
}

fn nodes(v: &Value) -> &[Value] {
    v["nodes"].as_array().map_or(&[], Vec::as_slice)
}

fn text(v: &Value, key: &str) -> String {
    v[key].as_str().unwrap_or_default().to_owned()
}

/// A deleted account shows as `ghost`, as on GitHub.
fn login(author: &Value) -> String {
    actor(author).unwrap_or_else(|| "ghost".into())
}

/// An `Actor { __typename login }`'s login as rules spell it: GitHub gives a bot's login without `[bot]`
/// (`greptile-apps`), rules and the From picker write `greptile-apps[bot]`. `None`: no actor or no login.
pub(in crate::github) fn actor(v: &Value) -> Option<String> {
    actor_login(v, &v["__typename"])
}

/// [`actor`] for any reply: `kind` is GraphQL's `__typename` or REST's `type`, `Bot` for a bot.
pub(super) fn actor_login(v: &Value, kind: &Value) -> Option<String> {
    let login = v["login"].as_str().filter(|l| !l.is_empty())?;
    if kind == "Bot" && !login.ends_with("[bot]") {
        Some(format!("{login}[bot]"))
    } else {
        Some(login.to_owned())
    }
}

fn number(v: &Value) -> Result<u32> {
    v["number"]
        .as_u64()
        .and_then(|n| u32::try_from(n).ok())
        .ok_or_else(|| "Missing pull request number.".into())
}

fn time(v: &Value) -> Option<i64> {
    unix(v.as_str()?)
}

/// Standard base64, line breaks ignored, as GitHub encodes file contents.
fn base64(text: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(text.len() * 3 / 4);
    let (mut bits, mut held) = (0u32, 0u32);
    let mut ended = false;
    for b in text.bytes().filter(|b| !b.is_ascii_whitespace()) {
        let v = match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            b'=' => {
                ended = true;
                continue;
            }
            _ => return None,
        };
        if ended {
            return None;
        }
        bits = bits << 6 | u32::from(v);
        held += 6;
        if held >= 8 {
            held -= 8;
            out.push((bits >> held) as u8);
            bits &= (1 << held) - 1;
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests;
