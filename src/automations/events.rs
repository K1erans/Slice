//! Events from two inbox snapshots: the state last seen for a repository (persisted) and a fresh list.

use super::Event;
use crate::state::{PrState, PullRequest};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// The inbox as last seen, per pull request number.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Seen {
    pub prs: BTreeMap<u32, SeenPr>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SeenPr {
    pub head: String,
    pub draft: bool,
    /// The viewer's review was requested.
    pub requested: bool,
}

/// `before` `None` (first refresh ever for the repository): no events, only a baseline. Otherwise, per pull request
/// in `now`, in number order: not in `before` → Opened (and ReviewRequested too if requested); head changed → Pushed;
/// draft → not draft → ReadyForReview; not requested → requested → ReviewRequested. A pull request that left the
/// inbox gives nothing. A pull request whose `head_sha` is empty (not known) gives nothing and keeps its old entry.
pub fn events(before: Option<&Seen>, now: &[PullRequest]) -> Vec<(u32, Event)> {
    let Some(before) = before else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for pr in known(now) {
        let seen = seen(pr);
        let Some(old) = before.prs.get(&pr.number) else {
            out.push((pr.number, Event::Opened));
            if seen.requested {
                out.push((pr.number, Event::ReviewRequested));
            }
            continue;
        };
        if seen.head != old.head {
            out.push((pr.number, Event::Pushed));
        }
        if old.draft && !seen.draft {
            out.push((pr.number, Event::ReadyForReview));
        }
        if !old.requested && seen.requested {
            out.push((pr.number, Event::ReviewRequested));
        }
    }
    out
}

/// What to persist after `now` was handled: `now`'s pull requests, an unknown head keeping its `before` entry.
pub fn snapshot(before: Option<&Seen>, now: &[PullRequest]) -> Seen {
    let prs = now
        .iter()
        .filter_map(|pr| {
            let entry = if pr.head_sha.is_empty() {
                before?.prs.get(&pr.number)?.clone()
            } else {
                seen(pr)
            };
            Some((pr.number, entry))
        })
        .collect();
    Seen { prs }
}

/// `now`'s pull requests whose head is known, in number order.
fn known(now: &[PullRequest]) -> Vec<&PullRequest> {
    let mut prs: Vec<&PullRequest> = now.iter().filter(|pr| !pr.head_sha.is_empty()).collect();
    prs.sort_by_key(|pr| pr.number);
    prs
}

fn seen(pr: &PullRequest) -> SeenPr {
    SeenPr {
        head: pr.head_sha.clone(),
        draft: pr.state == PrState::Draft,
        requested: pr.review_requested,
    }
}

#[cfg(test)]
mod tests;
