//! Shared change, evidence, impact verdict, and triage types produced by every API Bot source adapter.

use crate::api_bot::feeds::FeedEntry;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};

/// Severity / category of an upstream API change.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChangeKind {
    Breaking,
    Deprecation,
    Behavior,
    Additive,
}

/// How an [`ApiChange`] was detected.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Detection {
    /// Deterministic structural schema diff or lockfile semver comparison.
    Deterministic,
    /// Extracted by a read-only AI job with a verbatim quote verified by `slice-core`.
    AiExtracted,
}

/// Supporting proof shown in the UI and GitHub Issues.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Evidence {
    SpecDiff {
        before: String,
        after: String,
    },
    QuotedExcerpt {
        quote: String,
        url: Option<String>,
        title: String,
    },
}

/// One normalized upstream API change emitted by any source adapter.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApiChange {
    /// Stable content hash (`blake3` hex prefix) for deduplication, issue markers, and dismissal tracking.
    pub id: String,
    pub api_id: String,
    pub source_label: String,
    pub kind: ChangeKind,
    pub summary: String,
    /// Concrete search targets (HTTP paths, parameter/field names, webhook names, SDK symbols).
    pub targets: Vec<String>,
    /// Optional ISO date (`YYYY-MM-DD`) when a deprecated endpoint/version retires.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sunset_date: Option<String>,
    pub evidence: Evidence,
    pub detection: Detection,
    /// Unix seconds when detected.
    pub detected_at: i64,
}

impl ApiChange {
    /// Computes a deterministic, stable 16-hex-char change ID from its identity tuple.
    pub fn make_id(api_id: &str, source_label: &str, kind: ChangeKind, key: &str) -> String {
        let mut h = blake3::Hasher::new();
        h.update(api_id.as_bytes());
        h.update(b"\0");
        h.update(source_label.as_bytes());
        h.update(b"\0");
        h.update(format!("{kind:?}").as_bytes());
        h.update(b"\0");
        h.update(key.as_bytes());
        let hex = h.finalize().to_hex();
        hex[..16].to_string()
    }
}

/// How an [`ApiChange`] impacts a specific repository.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ImpactVerdict {
    AffectsBreaking,
    AffectsDeprecation,
    Relevant,
    NeedsCheck,
    NotUsedHere,
}

/// A verified call site in a repository's default branch.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CallSite {
    pub path: String,
    pub start_line: usize,
    pub end_line: usize,
    pub excerpt: String,
}

/// Code-usage impact assessment for one [`ApiChange`] against one repository.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImpactReport {
    pub verdict: ImpactVerdict,
    pub explanation: String,
    pub call_sites: Vec<CallSite>,
    /// Whether an AI job verified the verdict (false = deterministic search only).
    pub ai_verified: bool,
}

/// Triage state for an alert in a repository.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum TriageStatus {
    #[default]
    Open,
    Dismissed {
        note: Option<String>,
        at: i64,
    },
    Resolved {
        issue: u64,
    },
}

/// A held upstream OpenAPI change that tripped the >50% sudden endpoint-drop circuit breaker.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SuspiciousDrop {
    pub api_id: String,
    pub before_operations: usize,
    pub after_operations: usize,
    pub reason: String,
}

/// One stored alert combining the detected change, its impact report, linked GitHub Issue, and triage status.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AlertRecord {
    pub change: ApiChange,
    pub impact: ImpactReport,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub issue_number: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub issue_url: Option<String>,
    #[serde(default)]
    pub triage: TriageStatus,
}

/// One entry in `slice-api`'s JSON-lines log.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApiLogEntry {
    pub at: i64,
    pub repo: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_id: Option<String>,
    pub kind: String,
    pub message: String,
}

/// One pending prose RSS entry fetched 24/7 by `slice-api` and waiting for quote-verified AI review in Slice.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingFeedEntry {
    pub api_id: String,
    pub source_url: String,
    pub entry: FeedEntry,
    pub fetched_at: i64,
}

/// One diagnostic warning surfaced in Slice's API Bot status strip (missing `<org>/.github`, unreachable `git_spec`,
/// missing `auth_env` secret, broken manifest, etc.).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerWarning {
    pub repo: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_id: Option<String>,
    pub message: String,
}

/// Lightweight view of `slice-api` state printed by `slice-api export` and read by Slice over SSH.
/// Omits raw `openapi_snapshots`, `http_cache`, and `seen_feeds` so stdout stays small even with huge specs.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExportView {
    #[serde(default)]
    pub alerts: BTreeMap<String, Vec<AlertRecord>>,
    #[serde(default)]
    pub pending_feeds: BTreeMap<String, Vec<PendingFeedEntry>>,
    #[serde(default)]
    pub held_drops: BTreeMap<String, SuspiciousDrop>,
    #[serde(default)]
    pub allow_drop_once: HashSet<String>,
    #[serde(default)]
    pub repo_apis: BTreeMap<String, Vec<String>>,
    #[serde(default)]
    pub installed_repos: Vec<String>,
    #[serde(default)]
    pub paused_apis: Vec<String>,
    #[serde(default)]
    pub warnings: Vec<ServerWarning>,
    #[serde(default)]
    pub last_poll: Option<i64>,
}
