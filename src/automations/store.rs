//! Automations on disk, per GitHub repository: `<config>/automations/<key>/rules.json` (what the reviewer built; only
//! the editor writes it) and `<config>/automations/<key>/ledger.json` (what the engine saw and did; only the engine
//! writes it). Two files so the two writers never share one. Written with `private_file::write`. A missing or unreadable
//! file reads as the default (no rules, no ledger), and one that doesn't parse is renamed to `.bad` first, as `jobs.rs`
//! does.

use super::events::Seen;
use super::{Action, Event, Job, Rule};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

/// Run log entries kept per repository, newest last.
pub const LOG_KEEP: usize = 200;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Rules {
    pub rules: Vec<Rule>,
    /// Sensitive-path globs for the risk tier.
    pub sensitive: Vec<String>,
    /// The viewer's personal merge rules: always Ask me; they only add steps before the viewer's own Merge click.
    pub merge: Vec<slice_core::rules::MergeRule>,
}

impl Default for Rules {
    fn default() -> Self {
        Self {
            rules: Vec::new(),
            sensitive: super::risk::defaults(),
            merge: Vec::new(),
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
    let id = format!("github.com/{repo}").to_lowercase();
    dir.join(blake3::hash(id.as_bytes()).to_hex().as_str())
}

/// `<rule id>|<pr>|<head>`.
pub fn fired_key(rule: &str, pr: u32, head: &str) -> String {
    format!("{rule}|{pr}|{head}")
}

pub fn load_rules(repo_dir: &Path) -> Rules {
    read(&repo_dir.join(RULES)).unwrap_or_default()
}

pub fn save_rules(repo_dir: &Path, rules: &Rules) -> io::Result<()> {
    write(&repo_dir.join(RULES), rules)
}

pub fn load_ledger(repo_dir: &Path) -> Ledger {
    read(&repo_dir.join(LEDGER)).unwrap_or_default()
}

/// Trims `log` to the newest `LOG_KEEP` before writing.
pub fn save_ledger(repo_dir: &Path, ledger: &Ledger) -> io::Result<()> {
    let path = repo_dir.join(LEDGER);
    let extra = ledger.log.len().saturating_sub(LOG_KEEP);
    if extra == 0 {
        return write(&path, ledger);
    }
    let trimmed = Ledger {
        log: ledger.log[extra..].to_vec(),
        ..ledger.clone()
    };
    write(&path, &trimmed)
}

/// A new rule: off, a fresh unique id, When Pushed, no conditions, Then Guided review with the preferred engine.
pub fn new_rule(name: &str) -> Rule {
    Rule {
        id: new_id(),
        name: name.to_owned(),
        enabled: false,
        when: Event::Pushed,
        conditions: Vec::new(),
        actions: vec![Action::Run {
            job: Job::Guide,
            engine: None,
        }],
    }
}

const RULES: &str = "rules.json";
const LEDGER: &str = "ledger.json";

/// The time in nanoseconds, the process and a counter: unique across fast calls, threads and restarts.
fn new_id() -> String {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    format!("{nanos:x}-{:x}-{n:x}", std::process::id())
}

/// `None` when missing or unreadable. A file that reads but doesn't parse is renamed to `.bad` so it is kept, not
/// overwritten; any other I/O error (permissions, a disk error) leaves the file alone, so good rules never vanish.
fn read<T: DeserializeOwned>(path: &Path) -> Option<T> {
    let bytes = fs::read(path).ok()?;
    match serde_json::from_slice(&bytes) {
        Ok(value) => Some(value),
        Err(_) => {
            let _ = fs::rename(path, path.with_extension("json.bad"));
            None
        }
    }
}

fn write(path: &Path, data: &impl Serialize) -> io::Result<()> {
    crate::private_file::write(path, &serde_json::to_vec_pretty(data)?)
}

#[cfg(test)]
mod tests;
