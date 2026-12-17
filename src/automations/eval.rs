//! Whether a rule's conditions hold for one pull request. Pure: the same facts always give the same verdict.

use super::risk::{self, glob};
use super::{Authors, Changed, Condition, Rule};
use crate::guide::{DoorKind, doors};
use crate::state::{PrState, PullRequest};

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
    let checks: Vec<Check> = rule.conditions.iter().map(|c| check(c, facts)).collect();
    if let Some(reason) = checks.iter().find_map(|c| match c {
        Check::Fails(reason) => Some(reason.clone()),
        _ => None,
    }) {
        return Verdict::Miss(reason);
    }
    // Files before doors: once the files are read, a size or path miss may make the guide moot.
    for need in [Need::Files, Need::Doors] {
        if checks
            .iter()
            .any(|c| matches!(c, Check::Needs(n) if *n == need))
        {
            return Verdict::Waiting(need);
        }
    }
    Verdict::Match(
        checks
            .into_iter()
            .filter_map(|c| match c {
                Check::Holds(line) => Some(line),
                _ => None,
            })
            .collect(),
    )
}

/// One condition's verdict.
enum Check {
    Holds(String),
    Fails(String),
    Needs(Need),
}

fn check(condition: &Condition, facts: &Facts) -> Check {
    let pr = facts.pr;
    let holds = |ok: bool, yes: String, no: String| {
        if ok {
            Check::Holds(yes)
        } else {
            Check::Fails(no)
        }
    };
    match condition {
        Condition::Author(Authors::Me) => holds(
            same_login(&pr.author, facts.me),
            "Author is you".into(),
            format!("Author is {}, not you", pr.author),
        ),
        Condition::Author(Authors::Anyone) => Check::Holds("Any author".into()),
        Condition::Author(Authors::List(names)) => holds(
            names.iter().any(|n| same_login(n, &pr.author)),
            format!("Author is {}", pr.author),
            if names.is_empty() {
                format!("Author is {}, and no authors are listed", pr.author)
            } else {
                format!("Author is {}, not {}", pr.author, or_list(names))
            },
        ),
        Condition::BaseBranch(pattern) => holds(
            glob(pattern, &pr.base),
            format!("Base branch matches {}", pattern.trim()),
            format!("Base branch is {}, not {}", pr.base, pattern.trim()),
        ),
        Condition::BranchPattern(pattern) => {
            let branch = head_branch(pr);
            holds(
                glob(pattern, branch),
                format!("Branch matches {}", pattern.trim()),
                format!("Branch is {branch}, not {}", pattern.trim()),
            )
        }
        Condition::Draft(want) => match (want, pr.state) {
            (true, PrState::Draft) => Check::Holds("Draft".into()),
            (false, PrState::Open) => Check::Holds("Ready for review".into()),
            (true, PrState::Open) => Check::Fails("Ready for review, not a draft".into()),
            (false, PrState::Draft) => Check::Fails("Draft, not ready for review".into()),
            (_, PrState::Merged) => Check::Fails("Merged".into()),
            (_, PrState::Closed) => Check::Fails("Closed".into()),
        },
        Condition::Label(label) => {
            let want = label.trim();
            holds(
                pr.labels
                    .iter()
                    .any(|l| l.trim().to_lowercase() == want.to_lowercase()),
                format!("Label {want}"),
                format!("No label {want}"),
            )
        }
        Condition::ChangedPaths(patterns) => {
            let Some(files) = facts.files else {
                return Check::Needs(Need::Files);
            };
            let hit = files
                .iter()
                .find(|f| patterns.iter().any(|p| glob(p, &f.path)));
            match hit {
                Some(f) => Check::Holds(format!("Changes {}", f.path)),
                None => Check::Fails(format!("No changed file matches {}", or_list(patterns))),
            }
        }
        Condition::SizeUnder(limit) => {
            let Some(files) = facts.files else {
                return Check::Needs(Need::Files);
            };
            let (lines, _) = risk::size(files);
            holds(
                lines < *limit,
                format!("Size {}, under {limit}", plural(lines, "line")),
                format!("Size {}, not under {limit}", plural(lines, "line")),
            )
        }
        Condition::RiskTier(tiers) => {
            let Some(files) = facts.files else {
                return Check::Needs(Need::Files);
            };
            let tier = risk::tier(files, facts.sensitive);
            let (lines, count) = risk::size(files);
            let said = format!(
                "Risk tier {} ({}, {})",
                tier.label().to_lowercase(),
                plural(lines, "line"),
                plural(count, "file")
            );
            let names: Vec<String> = tiers.iter().map(|t| t.label().to_lowercase()).collect();
            holds(
                tiers.contains(&tier),
                said.clone(),
                format!("{said}, not {}", or_list(&names)),
            )
        }
        Condition::DeclaredDoor(want) => {
            let declared = doors::declared(&pr.body);
            holds(
                declared == *want,
                format!("Declares {}", door(declared)),
                format!(
                    "Declares {}, not {}",
                    door(declared),
                    want.map_or("none".into(), |w| door(Some(w)))
                ),
            )
        }
        Condition::AnyOneWay => {
            let Some(assessed) = facts.assessed else {
                return Check::Needs(Need::Doors);
            };
            holds(
                overall(assessed) == Some(DoorKind::OneWay),
                "A chapter is a one-way door".into(),
                "No chapter is a one-way door".into(),
            )
        }
        Condition::DoorsDisagree => {
            let declared = doors::declared(&pr.body);
            let Some(assessed) = facts.assessed else {
                // Nothing declared can never disagree: no need to wait for a guide to say so.
                return match declared {
                    None => Check::Fails("Declares no door".into()),
                    Some(_) => Check::Needs(Need::Doors),
                };
            };
            match (declared, overall(assessed)) {
                (None, _) => Check::Fails("Declares no door".into()),
                (Some(_), None) => Check::Fails("No door assessed".into()),
                (Some(d), Some(a)) if d == a => {
                    Check::Fails(format!("Declared and assessed doors agree: {}", kind(a)))
                }
                (Some(d), Some(a)) => Check::Holds(format!(
                    "Declares {}, a guide assessed {}",
                    door(Some(d)),
                    kind(a)
                )),
            }
        }
    }
}

/// One-way if any chapter is; two-way if some chapter has a door and none is one-way; none otherwise.
pub(crate) fn overall(assessed: &[Option<DoorKind>]) -> Option<DoorKind> {
    let doors = || assessed.iter().flatten();
    if doors().any(|d| *d == DoorKind::OneWay) {
        Some(DoorKind::OneWay)
    } else {
        doors().next().copied()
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

fn same_login(a: &str, b: &str) -> bool {
    a.trim().to_lowercase() == b.trim().to_lowercase()
}

/// "one-way" / "two-way".
fn kind(d: DoorKind) -> String {
    d.label().to_lowercase()
}

/// "a one-way door" / "no door".
fn door(d: Option<DoorKind>) -> String {
    match d {
        Some(d) => format!("a {} door", kind(d)),
        None => "no door".into(),
    }
}

/// "a", "a or b", "a, b or c".
fn or_list(items: &[String]) -> String {
    let items: Vec<&str> = items.iter().map(|s| s.trim()).collect();
    match items.split_last() {
        None => String::new(),
        Some((last, [])) => (*last).to_owned(),
        Some((last, rest)) => format!("{} or {last}", rest.join(", ")),
    }
}

fn plural(n: usize, one: &str) -> String {
    if n == 1 {
        format!("1 {one}")
    } else {
        format!("{n} {one}s")
    }
}

#[cfg(test)]
mod tests;
