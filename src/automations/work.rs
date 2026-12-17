//! One automation action on one pull request head, run to completion on a worker thread. Touches no UI state: the
//! review page, the tools panels and the Send dialog are left alone, so an automatic job never disturbs what the
//! reviewer is looking at.
//!
//! CHECKPOINT STUB: lane `jobs` builds this module. `Ctx` may gain fields; only this module constructs it.

use super::Action;
use super::store::Outcome;
use crate::github::Repo;
use crate::jobs::{Store, Trigger};
use crate::state::State;
use std::sync::atomic::AtomicBool;

/// Everything an action needs, copied from `State` on the UI thread so the worker never reads it.
#[derive(Clone)]
pub struct Ctx {
    /// The connected repository.
    pub repo: Repo,
    /// The repository's job results store. `None`: no config folder, nothing is recorded.
    pub store: Option<Store>,
}

/// One pull request at one head commit.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Target {
    pub pr: u32,
    pub head: String,
}

/// The context for the connected inbox. `Err`: why no automatic job can run now ("Connect the pull request inbox").
pub fn context(s: &State) -> Result<Ctx, String> {
    let live = s.github.live.as_ref().ok_or("Connect the pull request inbox.")?;
    Ok(Ctx {
        repo: live.repo.clone(),
        store: None,
    })
}

/// Runs `action` on `target`, blocking until it finishes or `cancel` is set. Reads the pull request at
/// `target.head` first: if GitHub's head moved on, returns `Cancelled("New commits on the pull request")` without
/// running. A job action records its job in the store with `trigger`. `SendFindings` sends the latest AI review or
/// Custom review findings stored for `target` and records the send in the connector log; `PublishDoor` publishes the
/// door assessed for `target`.
pub fn run(ctx: &Ctx, target: &Target, action: &Action, trigger: &Trigger, cancel: &AtomicBool) -> Outcome {
    let _ = (ctx, target, action, trigger, cancel);
    Outcome::Skipped("Not built yet".into())
}
