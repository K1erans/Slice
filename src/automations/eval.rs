//! Whether a rule's conditions hold for one pull request. Pure: the same facts always give the same verdict.

use super::{Changed, Rule};
use crate::guide::DoorKind;
use crate::state::PullRequest;

/// What is known about one pull request at one head commit.
pub struct Facts<'a> {
    pub pr: &'a PullRequest,
    /// The viewer's GitHub login.
    pub me: &'a str,
    /// Changed files at this head, noise included (evaluation leaves noise out of counts).
    /// `None`: not read yet.
    pub files: Option<&'a [Changed]>,
    /// Chapter doors a guide assessed for this head, in chapter order. `None`: no guide for this head yet.
    pub assessed: Option<&'a [Option<DoorKind>]>,
    /// The repository's sensitive-path globs (risk tier).
    pub sensitive: &'a [String],
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Verdict {
    /// Every condition holds. One plain-English line per condition, in rule order ("Author is you").
    Match(Vec<String>),
    /// The first condition that fails, in plain English ("Base branch is develop, not main").
    Miss(String),
    /// No condition failed, but one needs facts not known yet.
    Waiting(Need),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Need {
    /// The changed files (paths, size, risk tier).
    Files,
    /// A guide's assessed doors for this head.
    Doors,
}

/// The rule's conditions against `facts`. The event is the caller's to match (`rule.when`). A condition that fails on
/// known facts wins over one still waiting, so a rule never waits for a guide it can already rule out.
pub fn evaluate(rule: &Rule, facts: &Facts) -> Verdict {
    let _ = (rule, facts);
    todo!("lane model")
}
