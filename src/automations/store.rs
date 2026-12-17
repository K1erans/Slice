//! Automations on disk, per GitHub repository: `<config>/automations/<key>/rules.json` (what the reviewer built; only
//! the editor writes it) and `<config>/automations/<key>/ledger.json` (what the engine saw and did; only the engine
//! writes it). Two files so the two writers never share one. Written with `private_file::write`. A missing or unreadable
//! file reads as the default (no rules, no ledger), and an unreadable one is renamed to `.bad` first, as `jobs.rs` does.

use super::events::Seen;
use super::{Event, Rule};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::io;
use std::path::{Path, PathBuf};

/// Run log entries kept per repository, newest last.
pub const LOG_KEEP: usize = 200;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Rules {
    pub rules: Vec<Rule>,
    /// Sensitive-path globs for the risk tier.
    pub sensitive: Vec<String>,
}

impl Default for Rules {
    fn default() -> Self {
        Self {
            rules: Vec::new(),
            sensitive: super::risk::defaults(),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Ledger {
    /// The inbox last handled. `None` until the first refresh: that refresh is a baseline with no events.
    pub seen: Option<Seen>,
    /// Dedupe keys of runs already started (`fired_key`).
    pub fired: BTreeSet<String>,
    /// Rules whose conditions wait for a guide's doors on a head.
    pub pending: Vec<Pending>,
    /// Newest last, at most `LOG_KEEP`.
    pub log: Vec<LogEntry>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Pending {
    pub rule: String,
    pub pr: u32,
    pub head: String,
    pub event: Event,
    /// Unix seconds.
    pub since: u64,
}

/// One action a rule started on one head.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LogEntry {
    /// Unique within the ledger; the engine updates an entry by it as the action progresses.
    pub id: u64,
    pub rule: String,
    /// The rule's name when it fired.
    pub rule_name: String,
    pub pr: u32,
    pub head: String,
    pub event: Event,
    /// `eval::Verdict::Match` lines.
    pub matched: Vec<String>,
    /// "Guided review", "AI review", "Send findings to <connector>", "Publish door status".
    pub action: String,
    pub outcome: Outcome,
    /// Unix seconds: queued, then updated when it finishes.
    pub at: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Outcome {
    Queued,
    Running,
    /// A short result ("3 findings", "One-way door", "Sent").
    Done(String),
    Failed(String),
    /// Why ("New commits on the pull request", "Slice quit").
    Cancelled(String),
    /// Why it did nothing ("No findings to send", "No assessed door yet").
    Skipped(String),
}

/// `<dir>/<blake3 of "github.com/<owner/name>" lowercased>`, `dir` being `<config>/automations`.
pub fn repo_dir(dir: &Path, repo: &str) -> PathBuf {
    let _ = (dir, repo);
    todo!("lane model")
}

/// `<rule id>|<pr>|<head>`.
pub fn fired_key(rule: &str, pr: u32, head: &str) -> String {
    format!("{rule}|{pr}|{head}")
}

pub fn load_rules(repo_dir: &Path) -> Rules {
    let _ = repo_dir;
    todo!("lane model")
}

pub fn save_rules(repo_dir: &Path, rules: &Rules) -> io::Result<()> {
    let _ = (repo_dir, rules);
    todo!("lane model")
}

pub fn load_ledger(repo_dir: &Path) -> Ledger {
    let _ = repo_dir;
    todo!("lane model")
}

/// Trims `log` to the newest `LOG_KEEP` before writing.
pub fn save_ledger(repo_dir: &Path, ledger: &Ledger) -> io::Result<()> {
    let _ = (repo_dir, ledger);
    todo!("lane model")
}

/// A new rule: off, a fresh unique id, When Pushed, no conditions, Then Guided review with the preferred engine.
pub fn new_rule(name: &str) -> Rule {
    let _ = name;
    todo!("lane model")
}
