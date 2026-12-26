//! A merge rule's verdict on one pull request at its head, with a reason per unmet condition.

use super::condition::Id;
use serde::{Deserialize, Serialize};

/// Ready, Waiting or Blocked.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Verdict {
    /// Every condition is met.
    Ready,
    /// Every unmet condition can still come true without anyone acting (checks running, a status not posted yet).
    Waiting(Vec<Reason>),
    /// Someone has to act. Every reason is listed, Blocked ones before Waiting ones.
    Blocked(Vec<Reason>),
}

/// Why a condition isn't met: stable fields for machines, one line for people. Slice's queue and the App's check
/// run print `text` as it is.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Reason {
    /// Which condition or floor item.
    pub id: Id,
    /// Waiting or Blocked.
    pub severity: Severity,
    /// The one fact behind it, such as a path, a check name, a login or a score. Empty when there's none.
    pub evidence: String,
    /// One plain-English line ("ci / test is still running").
    pub text: String,
}

/// Whether a reason waits or blocks.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Severity {
    /// It can still come true without anyone acting.
    Waiting,
    /// Someone has to act.
    Blocked,
}

impl Verdict {
    /// Ready with no reasons; Blocked if any reason blocks, with blocking reasons first and each group in the order
    /// given; Waiting otherwise.
    pub fn from_reasons(reasons: Vec<Reason>) -> Verdict {
        if reasons.is_empty() {
            return Verdict::Ready;
        }
        let (mut blocked, waiting): (Vec<Reason>, Vec<Reason>) = reasons
            .into_iter()
            .partition(|r| r.severity == Severity::Blocked);
        if blocked.is_empty() {
            Verdict::Waiting(waiting)
        } else {
            blocked.extend(waiting);
            Verdict::Blocked(blocked)
        }
    }

    /// Every reason, in order. Empty when Ready.
    pub fn reasons(&self) -> &[Reason] {
        match self {
            Verdict::Ready => &[],
            Verdict::Waiting(r) | Verdict::Blocked(r) => r,
        }
    }

    /// Each distinct reason line once, in order: a required check a rule also names comes back from
    /// both the floor and the rule.
    pub fn unique_reasons(&self) -> Vec<&Reason> {
        let mut out: Vec<&Reason> = Vec::new();
        for reason in self.reasons() {
            if !out.iter().any(|seen| seen.text == reason.text) {
                out.push(reason);
            }
        }
        out
    }

    /// Ready 0, Waiting 1, Blocked 2: lower is better.
    pub fn rank(&self) -> u8 {
        match self {
            Verdict::Ready => 0,
            Verdict::Waiting(_) => 1,
            Verdict::Blocked(_) => 2,
        }
    }
}

impl Reason {
    /// A reason that waits.
    pub fn waiting(id: Id, evidence: impl Into<String>, text: impl Into<String>) -> Reason {
        Reason {
            id,
            severity: Severity::Waiting,
            evidence: evidence.into(),
            text: text.into(),
        }
    }

    /// A reason that blocks.
    pub fn blocked(id: Id, evidence: impl Into<String>, text: impl Into<String>) -> Reason {
        Reason {
            id,
            severity: Severity::Blocked,
            evidence: evidence.into(),
            text: text.into(),
        }
    }
}

#[cfg(test)]
mod tests;
