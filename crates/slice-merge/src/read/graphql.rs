//! The one GraphQL query per pull request: the facts REST doesn't give.

use super::rest::list;
use crate::github::{Auth, Error, Github, unix_time};
use serde_json::{Value, json};
use slice_core::rules::{CheckKind, ReviewDecision};
use std::collections::{HashMap, HashSet};

const QUERY: &str = r#"query($owner: String!, $name: String!, $number: Int!, $head: GitObjectID!) {
  repository(owner: $owner, name: $name) {
    pullRequest(number: $number) {
      reviewDecision
      reviewThreads(first: 100) { nodes { isResolved } pageInfo { hasNextPage } }
      reviews(first: 100) { nodes { databaseId authorCanPushToRepository } }
      timelineItems(itemTypes: [HEAD_REF_FORCE_PUSHED_EVENT], last: 20) {
        nodes { ... on HeadRefForcePushedEvent { createdAt afterCommit { oid } } }
      }
    }
    object(oid: $head) { ... on Commit { statusCheckRollup { contexts(first: 100) { nodes {
      __typename
      ... on CheckRun { name isRequired(pullRequestNumber: $number) }
      ... on StatusContext { context isRequired(pullRequestNumber: $number) }
    } } } } }
  }
}"#;

/// What GraphQL said about one pull request.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Extras {
    /// The head `required` is about. `None` when GitHub didn't know the head yet, so nothing reads as required.
    pub head: Option<String>,
    pub review_decision: Option<ReviewDecision>,
    /// `None` when more threads exist than the first 100 and none of those is unresolved.
    pub unresolved_threads: Option<usize>,
    /// Review ID -> the reviewer can push to the repository.
    pub can_write: HashMap<u64, bool>,
    /// Check runs and status contexts branch protection requires on the head.
    pub required: HashSet<(CheckKind, String)>,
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

/// Reads pull request `number` of `owner/name`, with the required checks of commit `head`.
pub(super) fn read(
    gh: &Github,
    auth: Auth,
    repo: &str,
    number: u64,
    head: &str,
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
    Ok(parse(pr, &data["repository"]["object"], head))
}

/// `commit` is GraphQL's object for `head`: null when GitHub doesn't know it yet.
fn parse(pr: &Value, commit: &Value, head: &str) -> Extras {
    let review_decision = match pr["reviewDecision"].as_str() {
        Some("APPROVED") => Some(ReviewDecision::Approved),
        Some("CHANGES_REQUESTED") => Some(ReviewDecision::ChangesRequested),
        Some("REVIEW_REQUIRED") => Some(ReviewDecision::ReviewRequired),
        _ => None,
    };
    let threads = &pr["reviewThreads"];
    let unresolved = list(&threads["nodes"])
        .filter(|t| t["isResolved"] == false)
        .count();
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
    let required = list(&commit["statusCheckRollup"]["contexts"]["nodes"])
        .filter(|c| c["isRequired"] == true)
        .filter_map(|c| match c["__typename"].as_str() {
            Some("CheckRun") => Some((CheckKind::Run, c["name"].as_str()?.to_string())),
            Some("StatusContext") => Some((CheckKind::Status, c["context"].as_str()?.to_string())),
            _ => None,
        })
        .collect();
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
        force_pushes,
    }
}
