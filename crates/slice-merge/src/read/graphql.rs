//! The GraphQL reads per pull request: the facts REST doesn't give, paged past 100 for review threads and
//! head-commit required-check contexts.

use super::CHECK_NAME;
use super::rest::list;
use crate::github::{Auth, Error, Github, unix_time};
use serde_json::{Value, json};
use slice_core::rules::{CheckKind, ReviewDecision};
use std::collections::{HashMap, HashSet};

/// At most this many pages of 100 items (3,000 items, matching GitHub's REST list limits).
const MAX_PAGES: usize = 30;

const QUERY: &str = r#"query($owner: String!, $name: String!, $number: Int!, $head: GitObjectID!) {
  repository(owner: $owner, name: $name) {
    pullRequest(number: $number) {
      reviewDecision
      reviewThreads(first: 100) { nodes { isResolved } pageInfo { hasNextPage endCursor } }
      reviews(first: 100) { nodes { databaseId authorCanPushToRepository } }
      timelineItems(itemTypes: [HEAD_REF_FORCE_PUSHED_EVENT], last: 20) {
        nodes { ... on HeadRefForcePushedEvent { createdAt afterCommit { oid } } }
      }
    }
    object(oid: $head) { ... on Commit { statusCheckRollup { contexts(first: 100) {
      pageInfo { hasNextPage endCursor }
      nodes {
        __typename
        ... on CheckRun { name isRequired(pullRequestNumber: $number) checkSuite { app { slug } } }
        ... on StatusContext { context isRequired(pullRequestNumber: $number) }
      }
    } } } }
  }
}"#;

const THREADS_PAGE: &str = r#"query($owner: String!, $name: String!, $number: Int!, $after: String!) {
  repository(owner: $owner, name: $name) {
    pullRequest(number: $number) {
      reviewThreads(first: 100, after: $after) {
        nodes { isResolved }
        pageInfo { hasNextPage endCursor }
      }
    }
  }
}"#;

const CONTEXTS_PAGE: &str = r#"query($owner: String!, $name: String!, $number: Int!, $head: GitObjectID!, $after: String!) {
  repository(owner: $owner, name: $name) {
    object(oid: $head) { ... on Commit { statusCheckRollup { contexts(first: 100, after: $after) {
      pageInfo { hasNextPage endCursor }
      nodes {
        __typename
        ... on CheckRun { name isRequired(pullRequestNumber: $number) checkSuite { app { slug } } }
        ... on StatusContext { context isRequired(pullRequestNumber: $number) }
      }
    } } } }
  }
}"#;

/// What GraphQL said about one pull request.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Extras {
    /// The head `required` is about. `None` when GitHub didn't know the head yet, so nothing reads as required.
    pub head: Option<String>,
    pub review_decision: Option<ReviewDecision>,
    /// `None` when more threads exist than could be read and none of the read ones is unresolved.
    pub unresolved_threads: Option<usize>,
    /// Review ID -> the reviewer can push to the repository.
    pub can_write: HashMap<u64, bool>,
    /// Check runs and status contexts branch protection requires on the head.
    pub required: HashSet<(CheckKind, String)>,
    /// Whether branch protection requires the App's own `Slice merge` check run on the head.
    pub own_required: bool,
    /// Force pushes: the commit pushed and when.
    pub force_pushes: Vec<(String, i64)>,
}

impl Extras {
    /// The newest force push onto `head`.
    pub fn pushed_onto(&self, head: &str) -> Option<i64> {
        self.force_pushes
            .iter()
            .filter(|(oid, _)| oid == head)
            .map(|(_, at)| *at)
            .max()
    }
}

/// Reads pull request `number` of `owner/name`, with the required checks of commit `head`, paging review threads and
/// head-commit check contexts past 100. `bot_login` is the App's own login (`<slug>[bot]`) so its own `Slice merge`
/// check run can be told apart from another App's.
pub(super) fn read(
    gh: &Github,
    auth: Auth,
    repo: &str,
    number: u64,
    head: &str,
    bot_login: &str,
) -> Result<Extras, Error> {
    let (owner, name) = repo
        .split_once('/')
        .ok_or_else(|| Error::Decode(format!("{repo} isn't owner/name")))?;
    let data = gh.graphql(
        auth,
        QUERY,
        json!({ "owner": owner, "name": name, "number": number, "head": head }),
    )?;
    let pr = &data["repository"]["pullRequest"];
    if !pr.is_object() {
        return Err(Error::Decode(format!(
            "GraphQL has no pull request {number} in {repo}"
        )));
    }
    let commit = &data["repository"]["object"];
    let mut extras = parse(pr, commit, head, bot_login);

    // Page review threads past the first 100 when GitHub gives a cursor.
    let threads = &pr["reviewThreads"];
    if let Some(cursor) = next_cursor(threads) {
        let mut unresolved = count_unresolved(threads);
        let more = page_connection(
            cursor,
            |after| {
                let page = gh.graphql(
                    auth,
                    THREADS_PAGE,
                    json!({ "owner": owner, "name": name, "number": number, "after": after }),
                )?;
                Ok(page["repository"]["pullRequest"]["reviewThreads"].clone())
            },
            |batch| unresolved += count_unresolved(batch),
        )?;
        extras.unresolved_threads = (unresolved > 0 || !more).then_some(unresolved);
    }

    // Page status-check contexts past the first 100 so required checks beyond 100 aren't missed.
    let contexts = &commit["statusCheckRollup"]["contexts"];
    if contexts["pageInfo"]["hasNextPage"] == true {
        let cursor = next_cursor(contexts).ok_or_else(|| {
            Error::Decode(format!(
                "GraphQL cut short check contexts for {repo}#{number} without a cursor"
            ))
        })?;
        let more = page_connection(
            cursor,
            |after| {
                let page = gh.graphql(
                    auth,
                    CONTEXTS_PAGE,
                    json!({ "owner": owner, "name": name, "number": number, "head": head, "after": after }),
                )?;
                Ok(page["repository"]["object"]["statusCheckRollup"]["contexts"].clone())
            },
            |batch| collect_required(batch, bot_login, &mut extras.required, &mut extras.own_required),
        )?;
        if more {
            return Err(Error::Decode(format!(
                "GraphQL has more check contexts for {repo}#{number} than Slice reads"
            )));
        }
    }

    Ok(extras)
}

/// Walks pages 2..=[`MAX_PAGES`] of a GraphQL connection starting at `cursor`, calling `on_page` on each page.
/// Returns whether `hasNextPage` was still true when paging stopped (past the cap or without a fresh cursor).
fn page_connection(
    mut cursor: String,
    mut fetch: impl FnMut(&str) -> Result<Value, Error>,
    mut on_page: impl FnMut(&Value),
) -> Result<bool, Error> {
    let mut more = true;
    for _ in 1..MAX_PAGES {
        let batch = fetch(&cursor)?;
        // A list that is gone (the pull request or its head went away mid-read) isn't the list's end.
        if !batch.is_object() {
            return Err(Error::Decode("GraphQL left out a page of a list".into()));
        }
        on_page(&batch);
        more = batch["pageInfo"]["hasNextPage"] == true;
        if !more {
            break;
        }
        match next_cursor(&batch) {
            Some(next) if next != cursor => cursor = next,
            _ => break,
        }
    }
    Ok(more)
}

/// `commit` is GraphQL's object for `head`: null when GitHub doesn't know it yet.
fn parse(pr: &Value, commit: &Value, head: &str, bot_login: &str) -> Extras {
    let review_decision = match pr["reviewDecision"].as_str() {
        Some("APPROVED") => Some(ReviewDecision::Approved),
        Some("CHANGES_REQUESTED") => Some(ReviewDecision::ChangesRequested),
        Some("REVIEW_REQUIRED") => Some(ReviewDecision::ReviewRequired),
        _ => None,
    };
    let threads = &pr["reviewThreads"];
    let unresolved = count_unresolved(threads);
    let more = threads["pageInfo"]["hasNextPage"] == true;
    let unresolved_threads = (unresolved > 0 || !more).then_some(unresolved);
    let can_write = list(&pr["reviews"]["nodes"])
        .filter_map(|r| {
            Some((
                r["databaseId"].as_u64()?,
                r["authorCanPushToRepository"] == true,
            ))
        })
        .collect();
    let head = commit.is_object().then(|| head.to_string());
    let mut required = HashSet::new();
    let mut own_required = false;
    collect_required(
        &commit["statusCheckRollup"]["contexts"],
        bot_login,
        &mut required,
        &mut own_required,
    );
    let force_pushes = list(&pr["timelineItems"]["nodes"])
        .filter_map(|e| {
            let oid = e["afterCommit"]["oid"].as_str()?;
            Some((oid.to_string(), unix_time(e["createdAt"].as_str()?)?))
        })
        .collect();
    Extras {
        head,
        review_decision,
        unresolved_threads,
        can_write,
        required,
        own_required,
        force_pushes,
    }
}

fn count_unresolved(connection: &Value) -> usize {
    list(&connection["nodes"])
        .filter(|t| t["isResolved"] == false)
        .count()
}

fn next_cursor(connection: &Value) -> Option<String> {
    (connection["pageInfo"]["hasNextPage"] == true)
        .then(|| {
            connection["pageInfo"]["endCursor"]
                .as_str()
                .filter(|c| !c.is_empty())
                .map(str::to_string)
        })
        .flatten()
}

fn collect_required(
    contexts: &Value,
    bot_login: &str,
    required: &mut HashSet<(CheckKind, String)>,
    own_required: &mut bool,
) {
    for c in list(&contexts["nodes"]).filter(|c| c["isRequired"] == true) {
        match c["__typename"].as_str() {
            Some("CheckRun") => {
                if let Some(name) = c["name"].as_str() {
                    if name == CHECK_NAME
                        && c["checkSuite"]["app"]["slug"]
                            .as_str()
                            .is_none_or(|slug| format!("{slug}[bot]") == bot_login)
                    {
                        *own_required = true;
                    }
                    required.insert((CheckKind::Run, name.to_string()));
                }
            }
            Some("StatusContext") => {
                if let Some(context) = c["context"].as_str() {
                    required.insert((CheckKind::Status, context.to_string()));
                }
            }
            _ => {}
        }
    }
}
