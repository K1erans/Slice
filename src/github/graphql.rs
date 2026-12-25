//! GitHub's GraphQL API: the PR list and detail reads and the review-thread writes.
//! Every field is checked here and mapped to Slice's own types; an unknown enum value
//! maps to the safe side (check → Pending, merge status → Unknown, decision → None).
use serde_json::{Value, json};

use super::{Result, initials};
use crate::state::{
    Check, ChecksState, MergeStatus, PrComment, PrState, PullRequest, Readiness, ReviewDecision,
    Thread,
};

/// Fields the list and the detail share. `$n` is unused by the list.
const SUMMARY: &str = "
fragment Summary on PullRequest {
  number title body createdAt state isDraft isCrossRepository
  headRefName headRefOid baseRefName additions deletions
  reviewDecision mergeable
  author { login }
  headRepositoryOwner { login }
  reviewRequests(first: 50) { nodes { requestedReviewer { __typename ... on User { login } } } }
  labels(first: 20) { nodes { name } }
}";

/// One page of open PRs, newest first, with the head commit's check rollup, and where the default branch is. Without
/// `mergeStateStatus`: GitHub works it out per PR, which is slow, and only a PR's own page shows it. Pages stay small
/// because GitHub timed out (HTTP 502) on a page of 100 in a busy repository.
pub(super) const LIST: &str = "
query PullRequests($owner: String!, $name: String!, $after: String) {
  repository(owner: $owner, name: $name) {
    defaultBranchRef { name target { oid } }
    pullRequests(states: OPEN, first: 40, after: $after, orderBy: {field: CREATED_AT, direction: DESC}) {
      pageInfo { hasNextPage endCursor }
      nodes { ...Summary commits(last: 1) { nodes { commit { statusCheckRollup { state } } } } }
    }
  }
}";

/// Where the default branch is.
pub(super) const DEFAULT_BRANCH: &str = "
query DefaultBranch($owner: String!, $name: String!) {
  repository(owner: $owner, name: $name) { defaultBranchRef { name target { oid } } }
}";

/// One PR in any state, with each check, the review threads and the latest verdicts.
pub(super) const DETAIL: &str = "
query PullRequest($owner: String!, $name: String!, $n: Int!) {
  repository(owner: $owner, name: $name) {
    pullRequest(number: $n) {
      ...Summary mergeStateStatus changedFiles
      latestOpinionatedReviews(first: 20) { nodes { author { login } state } }
      commits(last: 1) { nodes { commit { statusCheckRollup { state contexts(first: 100) { nodes {
        __typename
        ... on CheckRun { name conclusion status detailsUrl isRequired(pullRequestNumber: $n) }
        ... on StatusContext { context state targetUrl isRequired(pullRequestNumber: $n) }
      } } } } } }
      reviewThreads(first: 100) { nodes {
        id isResolved isOutdated path line originalLine
        comments(first: 100) { nodes { author { __typename login } body createdAt diffHunk } }
      } }
    }
  }
}";

pub(super) const RESOLVE: &str = "
mutation Resolve($thread: ID!) {
  resolveReviewThread(input: {threadId: $thread}) { thread { id isResolved } }
}";

pub(super) const REOPEN: &str = "
mutation Reopen($thread: ID!) {
  unresolveReviewThread(input: {threadId: $thread}) { thread { id isResolved } }
}";

pub(super) const REPLY: &str = "
mutation Reply($thread: ID!, $body: String!) {
  addPullRequestReviewThreadReply(input: {pullRequestReviewThreadId: $thread, body: $body}) { comment { id } }
}";

/// The account's latest review on one PR, with its inline comments: what a post just became.
pub(super) const LANDED: &str = "
query PostedReview($owner: String!, $name: String!, $n: Int!, $login: String!) {
  repository(owner: $owner, name: $name) {
    pullRequest(number: $n) {
      reviews(last: 1, author: $login) { nodes { id comments(first: 100) { nodes { id path body } } } }
    }
  }
}";

pub(super) const REVIEW_BODY: &str = "
query ReviewBody($id: ID!) {
  node(id: $id) { ... on PullRequestReview { body } }
}";

pub(super) const UPDATE_COMMENT: &str = "
mutation UpdateComment($id: ID!, $body: String!) {
  updatePullRequestReviewComment(input: {pullRequestReviewCommentId: $id, body: $body}) { pullRequestReviewComment { id } }
}";

pub(super) const UPDATE_REVIEW: &str = "
mutation UpdateReview($id: ID!, $body: String!) {
  updatePullRequestReview(input: {pullRequestReviewId: $id, body: $body}) { pullRequestReview { id } }
}";

/// The request body `gh api graphql --input -` sends: one line, the fragment appended to
/// the queries that use it.
pub(super) fn body(query: &str, variables: Value) -> Value {
    let mut text = query.to_owned();
    if query.contains("...Summary") {
        text.push_str(SUMMARY);
    }
    let query = text.split_whitespace().collect::<Vec<_>>().join(" ");
    json!({"query": query, "variables": variables})
}

/// `data` of a reply, or GitHub's first error as the message.
pub(super) fn data(reply: Value) -> Result<Value> {
    if let Some(error) = reply["errors"].as_array().and_then(|e| e.first()) {
        let message = error["message"]
            .as_str()
            .unwrap_or("GitHub could not answer.");
        return Err(message.chars().take(420).collect());
    }
    match reply.get("data") {
        Some(data) if data.is_object() => Ok(data.clone()),
        _ => Err("Invalid GitHub response. No data.".into()),
    }
}

/// The cursor of the page after this list reply, when GitHub says there is one.
pub(super) fn next_page(data: &Value) -> Option<String> {
    let info = &data["repository"]["pullRequests"]["pageInfo"];
    (info["hasNextPage"] == true)
        .then(|| info["endCursor"].as_str())
        .flatten()
        .filter(|c| !c.is_empty())
        .map(str::to_owned)
}

/// A `gh` failure that a second read may not hit: GitHub's gateway timing out a costly query.
pub(super) fn transient(error: &str) -> bool {
    ["HTTP 502", "HTTP 504", "unexpected end of JSON input"]
        .iter()
        .any(|e| error.contains(e))
}

/// The open PRs of a list reply.
pub(super) fn list(data: &Value, login: &str) -> Result<Vec<PullRequest>> {
    let nodes = data["repository"]["pullRequests"]["nodes"]
        .as_array()
        .ok_or("GitHub did not return the pull requests.")?;
    nodes
        .iter()
        .map(|v| {
            let mut pr = summary(v, login)?;
            pr.checks = rollup(&head_commit(v)["statusCheckRollup"]);
            Ok(pr)
        })
        .collect()
}

/// A detail reply: the PR with checks, readiness and threads, its head sha, and GitHub's
/// count of changed files.
pub(super) fn detail(
    data: &Value,
    login: &str,
    n: u32,
) -> Result<(PullRequest, String, Option<u64>)> {
    let v = &data["repository"]["pullRequest"];
    if v.is_null() {
        return Err(format!(
            "Pull request #{n} was not found in this repository."
        ));
    }
    let mut pr = summary(v, login)?;
    if pr.number != n {
        return Err("GitHub returned a different pull request.".into());
    }
    let sha = text(v, "headRefOid")
        .filter(|s| !s.chars().any(char::is_whitespace))
        .ok_or("GitHub did not return the head commit.")?;
    let rollup_value = &head_commit(v)["statusCheckRollup"];
    pr.check_runs = nodes(&rollup_value["contexts"]).filter_map(check).collect();
    pr.checks = if pr.check_runs.is_empty() {
        ChecksState::Unavailable
    } else {
        rollup(rollup_value)
    };
    if let Some(readiness) = &mut pr.readiness {
        for review in nodes(&v["latestOpinionatedReviews"]) {
            let who = author(&review["author"]).0;
            match review["state"].as_str() {
                Some("APPROVED") => readiness.approved_by.push(who),
                Some("CHANGES_REQUESTED") => readiness.changes_by.push(who),
                _ => {}
            }
        }
    }
    pr.threads = nodes(&v["reviewThreads"]).filter_map(thread).collect();
    Ok((pr, sha, v["changedFiles"].as_u64()))
}

/// A [`LANDED`] reply. Comments without a usable id or path are left out: they can't be
/// matched or updated.
pub(super) fn landed(data: &Value) -> Result<super::Landed> {
    let review = data["repository"]["pullRequest"]["reviews"]["nodes"]
        .as_array()
        .and_then(|n| n.last())
        .ok_or("GitHub did not return the review.")?;
    let id = text(review, "id")
        .filter(|id| plain(id))
        .ok_or("GitHub did not return the review.")?;
    let comments = nodes(&review["comments"])
        .filter_map(|c| {
            let id = text(c, "id").filter(|id| plain(id))?;
            let path = text(c, "path").filter(|p| !p.chars().any(char::is_control))?;
            Some((id, path, c["body"].as_str().unwrap_or("").to_owned()))
        })
        .collect();
    Ok(super::Landed {
        review: id,
        comments,
    })
}

/// A [`REVIEW_BODY`] reply: the review's summary as GitHub has it now.
pub(super) fn review_body(data: &Value) -> Result<String> {
    data["node"]["body"]
        .as_str()
        .map(str::to_owned)
        .ok_or_else(|| "GitHub did not return the review.".into())
}

fn summary(v: &Value, login: &str) -> Result<PullRequest> {
    let number = v["number"]
        .as_u64()
        .and_then(|n| u32::try_from(n).ok())
        .ok_or("Missing pull request number.")?;
    let title = text(v, "title").ok_or("GitHub did not return title.")?;
    let head_ref = text(v, "headRefName").ok_or("GitHub did not return headRefName.")?;
    let base = text(v, "baseRefName").ok_or("GitHub did not return baseRefName.")?;
    let (author, _) = author(&v["author"]);
    let fork = v["isCrossRepository"] == true;
    let head = match v["headRepositoryOwner"]["login"].as_str() {
        Some(owner) if fork && plain(owner) => format!("{owner}:{head_ref}"),
        _ => head_ref.clone(),
    };
    let requested = nodes(&v["reviewRequests"]).any(|r| {
        r["requestedReviewer"]["login"]
            .as_str()
            .is_some_and(|l| l.eq_ignore_ascii_case(login))
    });
    let state = match v["state"].as_str() {
        Some("MERGED") => PrState::Merged,
        Some("CLOSED") => PrState::Closed,
        _ if v["isDraft"] == true => PrState::Draft,
        _ => PrState::Open,
    };
    Ok(PullRequest {
        number,
        title,
        body: v["body"].as_str().unwrap_or("").into(),
        author_initials: initials(&author),
        mine: author.eq_ignore_ascii_case(login),
        author,
        head,
        base,
        state,
        checks: ChecksState::Unavailable,
        age: super::ago(v["createdAt"].as_str().unwrap_or("")),
        additions: v["additions"].as_u64().unwrap_or(0) as usize,
        deletions: v["deletions"].as_u64().unwrap_or(0) as usize,
        review_requested: requested,
        head_sha: text(v, "headRefOid").unwrap_or_default(),
        labels: nodes(&v["labels"])
            .filter_map(|l| l["name"].as_str().map(str::to_owned))
            .collect(),
        unread: false,
        comments: vec![],
        files: vec![],
        fork,
        head_ref,
        check_runs: vec![],
        readiness: Some(readiness(v)),
        threads: vec![],
    })
}

fn readiness(v: &Value) -> Readiness {
    let status = if v["mergeable"] == "CONFLICTING" {
        MergeStatus::Dirty
    } else {
        match v["mergeStateStatus"].as_str() {
            Some("CLEAN" | "HAS_HOOKS") => MergeStatus::Clean,
            Some("UNSTABLE") => MergeStatus::Unstable,
            Some("BLOCKED") => MergeStatus::Blocked,
            Some("BEHIND") => MergeStatus::Behind,
            Some("DIRTY") => MergeStatus::Dirty,
            Some("DRAFT") => MergeStatus::Draft,
            _ => MergeStatus::Unknown,
        }
    };
    let decision = match v["reviewDecision"].as_str() {
        Some("APPROVED") => Some(ReviewDecision::Approved),
        Some("CHANGES_REQUESTED") => Some(ReviewDecision::ChangesRequested),
        Some("REVIEW_REQUIRED") => Some(ReviewDecision::ReviewRequired),
        _ => None,
    };
    Readiness {
        status,
        decision,
        approved_by: vec![],
        changes_by: vec![],
    }
}

/// The overall state of the head commit's checks; no rollup means GitHub reports none.
fn rollup(v: &Value) -> ChecksState {
    match v["state"].as_str() {
        _ if v.is_null() => ChecksState::Unavailable,
        Some("SUCCESS") => ChecksState::Passing,
        Some("FAILURE" | "ERROR") => ChecksState::Failing,
        _ => ChecksState::Pending,
    }
}

fn check(v: &Value) -> Option<Check> {
    let (name, state, url) = match v["__typename"].as_str()? {
        "CheckRun" => {
            let state = if v["status"] != "COMPLETED" {
                ChecksState::Pending
            } else {
                match v["conclusion"].as_str() {
                    Some("SUCCESS" | "NEUTRAL" | "SKIPPED") => ChecksState::Passing,
                    Some(
                        "FAILURE" | "TIMED_OUT" | "CANCELLED" | "ACTION_REQUIRED"
                        | "STARTUP_FAILURE",
                    ) => ChecksState::Failing,
                    _ => ChecksState::Pending,
                }
            };
            (text(v, "name")?, state, &v["detailsUrl"])
        }
        "StatusContext" => {
            let state = match v["state"].as_str() {
                Some("SUCCESS") => ChecksState::Passing,
                Some("FAILURE" | "ERROR") => ChecksState::Failing,
                _ => ChecksState::Pending,
            };
            (text(v, "context")?, state, &v["targetUrl"])
        }
        _ => return None,
    };
    Some(Check {
        name: one_line(&name),
        state,
        required: v["isRequired"] == true,
        url: url.as_str().filter(|u| https(u)).map(str::to_owned),
    })
}

fn thread(v: &Value) -> Option<Thread> {
    let comments: Vec<_> = nodes(&v["comments"]).collect();
    Some(Thread {
        id: text(v, "id").filter(|id| plain(id))?,
        path: text(v, "path").filter(|p| !p.chars().any(char::is_control))?,
        line: line(&v["line"]),
        original_line: line(&v["originalLine"]),
        resolved: v["isResolved"] == true,
        outdated: v["isOutdated"] == true,
        hunk: comments
            .first()
            .and_then(|c| c["diffHunk"].as_str())
            .unwrap_or("")
            .into(),
        comments: comments.into_iter().map(comment).collect(),
    })
}

fn comment(v: &Value) -> PrComment {
    let (author, bot) = author(&v["author"]);
    PrComment {
        author_initials: initials(&author),
        author,
        age: super::ago(v["createdAt"].as_str().unwrap_or("")),
        at: v["createdAt"].as_str().unwrap_or("").into(),
        verdict: None,
        body: v["body"].as_str().unwrap_or("").into(),
        location: None,
        bot,
    }
}

/// The login ("ghost" for a deleted account) and whether it is a bot.
fn author(v: &Value) -> (String, bool) {
    let login = v["login"].as_str().filter(|l| plain(l)).unwrap_or("ghost");
    (
        login.to_owned(),
        v["__typename"] == "Bot" || login.ends_with("[bot]"),
    )
}

fn head_commit(v: &Value) -> &Value {
    &v["commits"]["nodes"][0]["commit"]
}

fn nodes(v: &Value) -> impl Iterator<Item = &Value> {
    v["nodes"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|n| n.is_object())
}

fn text(v: &Value, key: &str) -> Option<String> {
    v[key].as_str().filter(|s| !s.is_empty()).map(String::from)
}

fn line(v: &Value) -> Option<u32> {
    v.as_u64()
        .and_then(|n| u32::try_from(n).ok())
        .filter(|&n| n > 0)
}

/// One line, bounded, no control characters: names Slice shows or compares.
fn plain(s: &str) -> bool {
    !s.is_empty() && s.chars().count() <= 200 && !s.chars().any(char::is_control)
}

fn one_line(s: &str) -> String {
    s.chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .take(200)
        .collect()
}

/// Only `https://` links may open in the browser.
fn https(url: &str) -> bool {
    url.len() > "https://".len()
        && url.starts_with("https://")
        && !url.chars().any(|c| c.is_whitespace() || c.is_control())
}

#[cfg(test)]
mod tests;
