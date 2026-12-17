//! Events from two inbox snapshots: the state last seen for a repository (persisted) and a fresh list.

use super::Event;
use crate::state::PullRequest;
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
    let _ = (before, now);
    todo!("lane model")
}

/// What to persist after `now` was handled: `now`'s pull requests, an unknown head keeping its `before` entry.
pub fn snapshot(before: Option<&Seen>, now: &[PullRequest]) -> Seen {
    let _ = (before, now);
    todo!("lane model")
}
