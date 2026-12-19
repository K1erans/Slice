//! A verdict for one pull request: the floor (AM-05), one rule (AM-04), and every rule together (AM-13).

use super::checks;
use super::condition::{Check, Ctx, Id, Mode, check};
use super::file::{MergeRule, MergeRules, Method, ParseError};
use super::review;
use super::snapshot::{CheckState, Mergeable, PrState, ReviewDecision, ReviewState, Snapshot};
use super::verdict::{Reason, Verdict};
use super::words::has_label;

/// The shared rules file as the caller found it on the default branch.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RulesFile {
    /// The repository has none: no verdicts.
    Missing,
    /// It can't be used: every pull request is Blocked with the error.
    Broken(ParseError),
    /// Read and valid.
    Rules(MergeRules),
}

/// One rule's answer for one pull request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Applies {
    /// A who-and-where or what-changed condition is false. Every such line, in rule order.
    No(Vec<String>),
    /// The rule applies; the floor first, then its own conditions.
    Yes(Verdict),
}

/// What the rules say about one pull request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Decision {
    /// From shared rules only: the queue's status, the `Slice merge` check run, and whether the App merges.
    /// `None`: no rules file, or no shared rule applies.
    pub shared: Option<Outcome>,
    /// Each shared rule that doesn't apply, in file order, with why.
    pub skipped: Vec<Skip>,
    /// The viewer's own steps before they click Merge, one per personal rule that applies, when the winning shared
    /// rule is Ask me. They never change `shared`.
    pub steps: Vec<Step>,
    /// Personal rules ignored, with why ("Your rule Fast lane is set to merge automatically; personal rules can't").
    pub warnings: Vec<String>,
}

/// The shared verdict and the rule behind it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Outcome {
    /// Ready, Waiting or Blocked, with reasons.
    pub verdict: Verdict,
    /// The rule it came from. `None` for a broken rules file.
    pub rule: Option<RuleRef>,
}

/// The rule a verdict came from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RuleRef {
    /// The rule's name.
    pub name: String,
    /// Whether the App merges on its own.
    pub mode: Mode,
    /// How it merges.
    pub merge_method: Method,
}

/// A shared rule that doesn't apply.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Skip {
    /// The rule's name.
    pub rule: String,
    /// The first who-and-where or what-changed line that's false ("Touches src/main.rs").
    pub text: String,
}

/// A personal rule's local step, labelled as the viewer's own.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Step {
    /// The personal rule's name.
    pub rule: String,
    /// Ready: the step is done.
    pub verdict: Verdict,
}

/// `rule` against `snap`: the floor, then `approvals`, then each condition. `trusted` is the rules file's list.
pub fn evaluate(rule: &MergeRule, snap: &Snapshot, trusted: &[String]) -> Applies {
    let ctx = Ctx {
        mode: rule.mode,
        trusted,
    };
    judge(rule, snap, &ctx, floor(snap, rule))
}

/// Every shared rule in `file`, then `personal` rules, for `snap`.
pub fn decide(file: &RulesFile, personal: &[MergeRule], snap: &Snapshot) -> Decision {
    let (shared, skipped, trusted) = match file {
        RulesFile::Missing => {
            return Decision {
                shared: None,
                skipped: vec![],
                steps: vec![],
                warnings: vec![],
            };
        }
        RulesFile::Broken(error) => {
            let reason = Reason::blocked(
                Id::RulesFile,
                error.line.to_string(),
                format!("The rules file can't be read: {error}"),
            );
            let outcome = Outcome {
                verdict: Verdict::Blocked(vec![reason]),
                rule: None,
            };
            (Some(outcome), vec![], &[][..])
        }
        RulesFile::Rules(rules) => {
            let (shared, skipped) = combine(rules, snap);
            (shared, skipped, rules.trusted.as_slice())
        }
    };
    let (steps, warnings) = personal_steps(personal, shared.as_ref(), snap, trusted);
    Decision {
        shared,
        skipped,
        steps,
        warnings,
    }
}

/// The best verdict among the shared rules that apply, and every rule that doesn't.
fn combine(rules: &MergeRules, snap: &Snapshot) -> (Option<Outcome>, Vec<Skip>) {
    let mut skipped = vec![];
    let mut best: Option<((u8, bool), Outcome)> = None;
    for rule in &rules.rules {
        match evaluate(rule, snap, &rules.trusted) {
            Applies::No(lines) => skipped.push(Skip {
                rule: rule.name.clone(),
                text: lines.into_iter().next().unwrap_or_default(),
            }),
            Applies::Yes(verdict) => {
                // Lower is better: the verdict's rank, then automatic before Ask me among Ready. A tie keeps the
                // rule listed first.
                let key = (
                    verdict.rank(),
                    verdict == Verdict::Ready && rule.mode == Mode::Ask,
                );
                if best.as_ref().is_none_or(|(best, _)| key < *best) {
                    let rule = RuleRef {
                        name: rule.name.clone(),
                        mode: rule.mode,
                        merge_method: rule.merge_method,
                    };
                    best = Some((
                        key,
                        Outcome {
                            verdict,
                            rule: Some(rule),
                        },
                    ));
                }
            }
        }
    }
    (best.map(|(_, outcome)| outcome), skipped)
}

/// Personal rules' steps and warnings, given the shared outcome. Steps only when an Ask me rule wins; an automatic
/// winner merges without the viewer, so personal rules stay silent then.
fn personal_steps(
    personal: &[MergeRule],
    shared: Option<&Outcome>,
    snap: &Snapshot,
    trusted: &[String],
) -> (Vec<Step>, Vec<String>) {
    let winner = shared.and_then(|o| o.rule.as_ref()).map(|r| r.mode);
    let ctx = Ctx {
        mode: Mode::Ask,
        trusted,
    };
    let mut steps = vec![];
    let mut warnings = vec![];
    for rule in personal {
        if rule.mode == Mode::Automatic {
            warnings.push(format!(
                "Your rule {} is set to merge automatically; personal rules can only add steps before you click Merge",
                rule.name
            ));
            continue;
        }
        if winner == Some(Mode::Automatic) {
            continue;
        }
        let Applies::Yes(verdict) = judge(rule, snap, &ctx, vec![]) else {
            continue;
        };
        if winner.is_some() {
            steps.push(Step {
                rule: rule.name.clone(),
                verdict,
            });
        } else if shared.is_none() {
            warnings.push(format!(
                "Your rule {} can't make this mergeable: no shared rule covers it",
                rule.name
            ));
        }
    }
    (steps, warnings)
}

/// `rule`'s conditions and approvals after the `first` reasons. Any condition that skips makes the rule not apply.
fn judge(rule: &MergeRule, snap: &Snapshot, ctx: &Ctx, first: Vec<Reason>) -> Applies {
    let mut skips = vec![];
    let mut unmet = vec![];
    for condition in &rule.conditions {
        match check(condition, snap, ctx) {
            Check::Holds(_) => {}
            Check::Skips(line) => skips.push(line),
            Check::Unmet(reason) => unmet.push(reason),
        }
    }
    if !skips.is_empty() {
        return Applies::No(skips);
    }
    let mut reasons = first;
    if let Check::Unmet(reason) = review::approvals(rule.approvals, snap, ctx.mode) {
        reasons.push(reason);
    }
    reasons.extend(unmet);
    Applies::Yes(Verdict::from_reasons(reasons))
}

/// The floor (AM-05): what every merge rule needs and none can remove, in a fixed order.
fn floor(snap: &Snapshot, rule: &MergeRule) -> Vec<Reason> {
    let mut reasons = vec![];
    let state = match (snap.state, snap.mergeable) {
        (PrState::Open, Mergeable::Draft) | (PrState::Draft, _) => Some((Id::Draft, "Draft")),
        (PrState::Open, _) => None,
        (PrState::Merged, _) => Some((Id::Closed, "Already merged")),
        (PrState::Closed, _) => Some((Id::Closed, "Closed")),
    };
    reasons.extend(state.map(|(id, text)| Reason::blocked(id, "", text)));
    if snap.fork {
        reasons.push(Reason::blocked(Id::Fork, "", "Opened from a fork"));
    }
    if snap.head.is_empty() {
        reasons.push(Reason::waiting(
            Id::Head,
            "",
            "The head commit isn't known yet",
        ));
    }
    reasons.extend(mergeable(snap, rule));
    reasons.extend(required_checks(snap));
    reasons.extend(changes_requested(snap));
    if has_label(snap, DO_NOT_MERGE) {
        reasons.push(Reason::blocked(
            Id::DoNotMerge,
            DO_NOT_MERGE,
            "Labelled do-not-merge",
        ));
    }
    reasons
}

const DO_NOT_MERGE: &str = "do-not-merge";

/// GitHub's mergeability. A draft says nothing here: the state already did.
fn mergeable(snap: &Snapshot, rule: &MergeRule) -> Option<Reason> {
    let base = snap.base.as_str();
    match snap.mergeable {
        Mergeable::Clean | Mergeable::Unstable | Mergeable::Draft => None,
        // GitHub says BLOCKED while a required check still runs; that check's own reason waits. Reviews it still
        // wants are someone's to give, so those stay blocked.
        Mergeable::Blocked
            if !matches!(
                snap.review_decision,
                Some(ReviewDecision::ReviewRequired | ReviewDecision::ChangesRequested)
            ) && checks::results_on_head(snap)
                .iter()
                .any(|r| r.required && r.state == CheckState::Pending) =>
        {
            None
        }
        Mergeable::Blocked => Some(Reason::blocked(
            Id::Mergeable,
            "",
            "GitHub's branch protection isn't satisfied",
        )),
        // The App updates the branch only for a rule it merges on its own, and an update would void approvals of
        // the head.
        Mergeable::Behind if rule.mode == Mode::Automatic && rule.approvals == 0 => {
            Some(Reason::waiting(
                Id::Mergeable,
                base,
                format!("Behind {base}, the merge App updates the branch"),
            ))
        }
        Mergeable::Behind => Some(Reason::blocked(
            Id::Mergeable,
            base,
            format!("Behind {base}"),
        )),
        Mergeable::Dirty => Some(Reason::blocked(
            Id::Mergeable,
            base,
            format!("Conflicts with {base}"),
        )),
        Mergeable::Unknown => Some(Reason::waiting(
            Id::Mergeable,
            "",
            "GitHub is still checking whether it can merge",
        )),
    }
}

/// Each required check on the head by its result, in the order the names first appear.
fn required_checks(snap: &Snapshot) -> Vec<Reason> {
    checks::results_on_head(snap)
        .iter()
        .filter(|r| r.required)
        .filter_map(|r| checks::unmet(Id::RequiredChecks, r))
        .collect()
}

/// Each reviewer whose latest approval, change request or dismissal requests changes, by name, whatever their access
/// or commit; GitHub's decision alone when no review says who.
fn changes_requested(snap: &Snapshot) -> Vec<Reason> {
    let reasons: Vec<Reason> = review::latest_reviews(snap)
        .into_iter()
        .map(|(_, r)| r)
        .filter(|r| r.state == ReviewState::ChangesRequested)
        .map(|r| {
            let login = r.author.trim();
            Reason::blocked(
                Id::ChangesRequested,
                login,
                format!("{login} requested changes"),
            )
        })
        .collect();
    if reasons.is_empty() && snap.review_decision == Some(ReviewDecision::ChangesRequested) {
        return vec![Reason::blocked(
            Id::ChangesRequested,
            "",
            "Changes requested",
        )];
    }
    reasons
}

#[cfg(test)]
mod tests;
