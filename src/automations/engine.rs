//! Runs automations for the connected inbox: detects events on each refresh, evaluates rules, queues and runs their
//! actions (at most `MAX_RUNNING` jobs at once), and keeps the ledger and run log.
//!
//! CHECKPOINT STUB: the public functions below are the contract the editor codes against. Lane `engine` replaces the
//! bodies; until then rules live in memory only and nothing runs.

use super::eval::{self, Facts, Verdict};
use super::store::{self, LogEntry};
use super::Rule;
use crate::jobs::Trigger;
use crate::state::State;
use rune::Tx;

/// Automatic jobs running at once across repositories; the rest wait in order.
pub const MAX_RUNNING: usize = 2;

#[derive(Default)]
pub struct Runtime {
    rules: store::Rules,
}

/// The connected repository's rules and sensitive globs. The defaults when no inbox is connected.
pub fn rules(s: &State) -> &store::Rules {
    &s.automations.rules
}

/// Replaces the connected repository's rules and saves them. `Err`: a message for the editor to show.
pub fn save_rules(s: &mut State, rules: store::Rules) -> Result<(), String> {
    s.automations.rules = rules;
    Ok(())
}

/// The connected repository's run log, newest last.
pub fn log(s: &State) -> &[LogEntry] {
    let _ = s;
    &[]
}

/// `rule`'s conditions (not its event) against each pull request in the inbox, in inbox order. Files come from the
/// cache `want_files` fills; doors from the job results store.
pub fn preview(s: &State, rule: &Rule) -> Vec<(u32, Verdict)> {
    let Some(live) = s.github.live.as_ref() else {
        return Vec::new();
    };
    let sensitive = &s.automations.rules.sensitive;
    live.prs
        .iter()
        .map(|pr| {
            let facts = Facts {
                pr,
                me: &live.repo.login,
                files: None,
                assessed: None,
                sensitive,
            };
            (pr.number, eval::evaluate(rule, &facts))
        })
        .collect()
}

/// Starts reading the changed files of every pull request in the inbox that isn't cached for its head yet.
pub fn want_files(s: &mut State, tx: &mut Tx) {
    let _ = (s, tx);
}

/// From `state::poll`. True when something changed on screen.
pub fn poll(s: &mut State, now: f64, tx: &mut Tx) -> bool {
    let _ = (s, now, tx);
    false
}

/// What a job's header says about who started it. `None` for a manual job.
pub fn label(trigger: &Trigger) -> Option<String> {
    match trigger {
        Trigger::Manual => None,
        Trigger::Automation { name, .. } => Some(format!("Started by automation “{name}”")),
    }
}
