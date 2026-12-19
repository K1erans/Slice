//! The merge queue's GitHub reads as GraphQL query text and the parsing of their replies: open pull request numbers,
//! each pull request's facts as a [`Snapshot`], force pushes, check suites, the rules file and a head's files.
//!
//! Every field is checked here. An unknown enum value maps to the safe side: a check to Pending, mergeability to
//! Unknown, a review decision to none.

use super::super::{Result, unix};
use super::{HeadFiles, RulesRead};
use crate::state::FileDiff;
use serde_json::Value;
use slice_core::rules::{
    self, CheckKind, CheckState, Comment, CommitCheck, Mergeable, Poster, PrState, Review,
    ReviewDecision, ReviewState, Snapshot,
};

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

/// What a snapshot needs of pull request `n`.
fn fields(n: u32) -> String {
    format!(
        "number state isDraft isCrossRepository body headRefName headRefOid baseRefName
  mergeable mergeStateStatus reviewDecision author {{ __typename login }}
  labels(first: 100) {{ nodes {{ name }} }}
  reviews(last: 100) {{ nodes {{ author {{ __typename login }} state body submittedAt authorCanPushToRepository commit {{ oid }} }} }}
  reviewThreads(first: 100) {{ totalCount nodes {{ isResolved }} }}
  comments(last: 100) {{ nodes {{ author {{ __typename login }} body createdAt lastEditedAt }} }}
  commits(last: 1) {{ nodes {{ commit {{ oid statusCheckRollup {{ contexts(first: 100) {{ nodes {{
    __typename
    ... on CheckRun {{ name status conclusion title summary startedAt completedAt isRequired(pullRequestNumber: {n}) checkSuite {{ app {{ slug }} }} }}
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

/// The head commit's check runs and statuses, as GitHub lists them.
fn checks(pr: &Value) -> Vec<CommitCheck> {
    let commit = &pr["commits"]["nodes"][0]["commit"];
    let oid = text(commit, "oid");
    nodes(&commit["statusCheckRollup"]["contexts"])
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
            }),
            _ => None,
        })
        .collect()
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

/// A `GET contents/{path}?ref=` reply as the rules file on `branch`.
pub(super) fn rules_read(reply: &Value, branch: &str) -> Result<RulesRead> {
    if reply["type"] != "file" {
        return Err(format!("{} on {branch} isn't a file.", super::RULES_PATH));
    }
    let blob = reply["sha"]
        .as_str()
        .filter(|s| !s.is_empty())
        .ok_or("GitHub did not return the rules file's sha.")?;
    if reply["encoding"] != "base64" {
        return Err("The rules file is too large to read.".into());
    }
    let bytes = base64(reply["content"].as_str().unwrap_or_default())
        .ok_or("GitHub returned the rules file garbled.")?;
    let yaml = String::from_utf8(bytes).map_err(|_| "The rules file isn't UTF-8 text.")?;
    Ok(RulesRead {
        branch: branch.to_owned(),
        yaml: Some(yaml),
        blob: Some(blob.to_owned()),
    })
}

/// GitHub lists at most this many files of a pull request.
const MOST_FILES: usize = 3000;

/// `GET pulls/{n}/files` entries as one head's files. Fingerprints are made as the review's own file list makes them
/// (`super::super::files`), so the viewer's viewed marks compare.
pub(super) fn head_files(entries: &[Value], head: &str) -> Result<HeadFiles> {
    let mut changed = Vec::new();
    let mut moved_from = Vec::new();
    let mut fingerprints = Vec::new();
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
        let mut diff = FileDiff::new(&path, f["patch"].as_str().unwrap_or(""));
        diff.blob = f["sha"].as_str().map(str::to_owned);
        fingerprints.push((path, crate::guide::memory::fingerprint(&diff)));
    }
    Ok(HeadFiles {
        head: head.to_owned(),
        changed: (changed.len() < MOST_FILES).then_some(changed),
        moved_from,
        fingerprints,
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
pub(super) fn actor(v: &Value) -> Option<String> {
    let login = v["login"].as_str().filter(|l| !l.is_empty())?;
    if v["__typename"] == "Bot" && !login.ends_with("[bot]") {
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
