//! Whether a rule's conditions hold for one pull request. Pure: the same facts always give the same verdict.
//!
//! An adapter: each condition is checked by `slice_core::rules::check`, the same code merge rules use.

use super::{Changed, Condition, Rule};
use crate::guide::DoorKind;
use crate::state::{PrState, PullRequest};
use slice_core::rules::{self, Check, Ctx, ReviewSettings, Snapshot, Viewer};

/// One-way if any chapter is; two-way if some chapter has a door and none is one-way; none otherwise.
pub use slice_core::rules::doors::overall;
/// What is known about one pull request at one head commit.
pub struct Facts<'a> {
    pub pr: &'a PullRequest,
    /// The viewer's GitHub login.
    pub me: &'a str,
    /// Changed files at this head, noise included: the line count and the risk tier leave noise out, the file count
    /// takes every file.
    /// `None`: not read yet.
    pub files: Option<&'a [Changed]>,
    /// Old paths of renamed files at this head, so moving a file out of a watched path still counts.
    pub moved_from: &'a [String],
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
    let snap = snapshot(facts);
    let settings = ReviewSettings {
        sensitive: facts.sensitive.to_vec(),
        ..ReviewSettings::NONE
    };
    let ctx = Ctx {
        settings: &settings,
        ..Ctx::default()
    };
    let checks: Vec<(&Condition, Check)> = rule
        .conditions
        .iter()
        .map(|c| (c, rules::check(c, &snap, &ctx)))
        .collect();
    if let Some(reason) = checks.iter().find_map(|(_, c)| match c {
        Check::Skips(reason) => Some(reason.clone()),
        _ => None,
    }) {
        return Verdict::Miss(reason);
    }
    let unmet: Vec<&Condition> = checks
        .iter()
        .filter(|(_, c)| matches!(c, Check::Unmet(_)))
        .map(|(condition, _)| *condition)
        .collect();
    // Files before doors: once the files are read, a size or path miss may make the guide moot.
    if unmet.iter().any(|c| needs_files(c)) {
        return Verdict::Waiting(Need::Files);
    }
    if !unmet.is_empty() {
        return Verdict::Waiting(Need::Doors);
    }
    Verdict::Match(
        checks
            .into_iter()
            .filter_map(|(_, c)| match c {
                Check::Holds(line) => Some(line),
                _ => None,
            })
            .collect(),
    )
}

/// Conditions that wait for the changed files rather than a guide.
fn needs_files(condition: &Condition) -> bool {
    matches!(
        condition,
        Condition::ChangedPaths(_)
            | Condition::SizeUnder(_)
            | Condition::RiskTier(_)
            | Condition::OnlyTouches(_)
            | Condition::NeverTouches(_)
            | Condition::FilesAtMost(_)
    )
}

/// The facts as the snapshot `slice_core::rules` reads.
fn snapshot(facts: &Facts) -> Snapshot {
    let pr = facts.pr;
    Snapshot {
        author: pr.author.clone(),
        base: pr.base.clone(),
        head_ref: head_branch(pr).to_owned(),
        state: match pr.state {
            PrState::Open => rules::PrState::Open,
            PrState::Draft => rules::PrState::Draft,
            PrState::Merged => rules::PrState::Merged,
            PrState::Closed => rules::PrState::Closed,
        },
        body: pr.body.clone(),
        labels: pr.labels.clone(),
        files: facts.files.map(<[Changed]>::to_vec),
        moved_from: facts.moved_from.to_vec(),
        assessed: facts.assessed.map(<[Option<DoorKind>]>::to_vec),
        viewer: Some(Viewer {
            login: facts.me.to_owned(),
            unread_files: None,
            unpublished_comments: None,
        }),
        ..Snapshot::default()
    }
}

/// The head branch name alone: `headRefName` when known, else `head` without a fork's `owner:`.
fn head_branch(pr: &PullRequest) -> &str {
    if !pr.head_ref.is_empty() {
        return &pr.head_ref;
    }
    pr.head
        .split_once(':')
        .map_or(pr.head.as_str(), |(_, branch)| branch)
}

#[cfg(test)]
mod tests;
