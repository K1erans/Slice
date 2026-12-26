//! A verdict for one pull request: the floor (AM-05), one rule (AM-04), and every rule together (AM-13).

use super::checks;
use super::condition::{Check, Condition, Ctx, Id, JevStatement, Mode, check};
use super::file::{MergeRule, MergeRules, Method, ParseError};
use super::review;
use super::settings::{ReviewSettings, SETTINGS_PATH, SettingsFile};
use super::snapshot::{CheckState, Mergeable, PrState, ReviewDecision, ReviewState, Snapshot};
use super::verdict::{Reason, Verdict};
use super::words::{files_unknown_reason, has_label};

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
    /// The rule it came from. `None` for a broken rules or review settings file.
    pub rule: Option<RuleRef>,
    /// What holds for that rule, in reason order: each floor item that holds, its approvals when it needs any, then
    /// each of its conditions that holds. Empty for a broken file.
    pub met: Vec<Met>,
}

/// One floor item, approval count or condition that holds.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Met {
    /// Which one.
    pub id: Id,
    /// One plain-English line ("Required checks passed", "Only touches docs/**, *.md").
    pub text: String,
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

/// Every Jev statement `rule` asks about, in order.
pub fn rule_jev_statements(rule: &MergeRule) -> impl Iterator<Item = &JevStatement> {
    rule.conditions
        .iter()
        .flat_map(|condition| match condition {
            Condition::Jev(list) => list.as_slice(),
            _ => &[],
        })
}

/// The distinct Jev statements every applying shared rule in `file` asks about on `snap` under
/// `settings`, in rule order: what the merge App scores and reports on the head.
pub fn app_jev_statements(
    file: &RulesFile,
    settings: &SettingsFile,
    snap: &Snapshot,
) -> Vec<String> {
    let RulesFile::Rules(rules) = file else {
        return Vec::new();
    };
    let settings = settings.in_force();
    let mut out = Vec::new();
    for rule in &rules.rules {
        if !matches!(evaluate(rule, snap, &rules.trusted, settings), Applies::Yes(_)) {
            continue;
        }
        for s in rule_jev_statements(rule) {
            if !out.contains(&s.statement) {
                out.push(s.statement.clone());
            }
        }
    }
    out
}

/// `rule` against `snap`: the floor, then `approvals`, then each condition. `trusted` is the rules file's list;
/// `settings` are the review settings in force.
pub fn evaluate(
    rule: &MergeRule,
    snap: &Snapshot,
    trusted: &[String],
    settings: &ReviewSettings,
) -> Applies {
    judged(rule, snap, trusted, settings).0
}

/// [`evaluate`], with what holds.
fn judged(
    rule: &MergeRule,
    snap: &Snapshot,
    trusted: &[String],
    settings: &ReviewSettings,
) -> (Applies, Vec<Met>) {
    let ctx = Ctx {
        mode: rule.mode,
        trusted,
        settings,
    };
    judge(rule, snap, &ctx, floor(snap, rule))
}

/// Every shared rule in `file`, then `personal` rules, for `snap`, with the review `settings` file in force. A
/// broken settings file blocks the shared verdict when there is a rules file, after a broken rules file's own reason.
pub fn decide(
    file: &RulesFile,
    settings: &SettingsFile,
    personal: &[MergeRule],
    snap: &Snapshot,
) -> Decision {
    decide_with_personal_settings(file, settings, settings.in_force(), personal, snap)
}

/// [`decide`], with the personal rules judged under `personal_settings` instead of the shared file's: Slice judges
/// shared rules with the repository's file (or the built-in settings when it has none), as the merge App does, and
/// the viewer's own rules with this device's fallback.
pub fn decide_with_personal_settings(
    file: &RulesFile,
    settings: &SettingsFile,
    personal_settings: &ReviewSettings,
    personal: &[MergeRule],
    snap: &Snapshot,
) -> Decision {
    let in_force = settings.in_force();
    let settings_broken = match settings {
        SettingsFile::Broken(error) => Some(Reason::blocked(
            Id::SettingsFile,
            error.line.to_string(),
            format!("The review settings file {SETTINGS_PATH} can't be read: {error}"),
        )),
        SettingsFile::Missing | SettingsFile::Settings(_) => None,
    };
    let blocked = |reasons: Vec<Reason>| Outcome {
        verdict: Verdict::Blocked(reasons),
        rule: None,
        met: vec![],
    };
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
            let mut reasons = vec![Reason::blocked(
                Id::RulesFile,
                error.line.to_string(),
                format!("The rules file can't be read: {error}"),
            )];
            reasons.extend(settings_broken);
            (Some(blocked(reasons)), vec![], &[][..])
        }
        RulesFile::Rules(rules) => {
            let (shared, skipped) = match settings_broken {
                Some(reason) => (Some(blocked(vec![reason])), vec![]),
                None => combine(rules, snap, in_force),
            };
            (shared, skipped, rules.trusted.as_slice())
        }
    };
    let (steps, warnings) =
        personal_steps(personal, shared.as_ref(), snap, trusted, personal_settings);
    Decision {
        shared,
        skipped,
        steps,
        warnings,
    }
}

/// The best verdict among the shared rules that apply, and every rule that doesn't.
fn combine(
    rules: &MergeRules,
    snap: &Snapshot,
    settings: &ReviewSettings,
) -> (Option<Outcome>, Vec<Skip>) {
    let mut skipped = vec![];
    let mut best: Option<((u8, bool), Outcome)> = None;
    for rule in &rules.rules {
        let (applies, met) = judged(rule, snap, &rules.trusted, settings);
        match applies {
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
                            met,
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
    settings: &ReviewSettings,
) -> (Vec<Step>, Vec<String>) {
    let winner = shared.and_then(|o| o.rule.as_ref()).map(|r| r.mode);
    let ctx = Ctx {
        mode: Mode::Ask,
        trusted,
        settings,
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
        let (Applies::Yes(verdict), _) = judge(rule, snap, &ctx, Floor::default()) else {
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

/// `rule`'s conditions and approvals after the floor's. Any condition that skips makes the rule not apply.
fn judge(rule: &MergeRule, snap: &Snapshot, ctx: &Ctx, floor: Floor) -> (Applies, Vec<Met>) {
    let mut skips = vec![];
    let mut unmet = vec![];
    let mut held = vec![];
    for condition in &rule.conditions {
        match check(condition, snap, ctx) {
            Check::Holds(text) => held.push(Met {
                id: condition.id(),
                text,
            }),
            Check::Skips(line) => skips.push(line),
            Check::Unmet(reason) => unmet.push(reason),
        }
    }
    if !skips.is_empty() {
        return (Applies::No(skips), vec![]);
    }
    let Floor {
        mut reasons,
        mut met,
    } = floor;
    match review::approvals(rule.approvals, snap, ctx.mode) {
        Check::Unmet(reason) => reasons.push(reason),
        Check::Holds(text) if rule.approvals > 0 => met.push(Met {
            id: Id::Approvals,
            text,
        }),
        Check::Holds(_) | Check::Skips(_) => {}
    }
    // A condition that says what a floor item already said (too many changed files) adds no line.
    for reason in unmet {
        if !reasons
            .iter()
            .any(|r| r.severity == reason.severity && r.text == reason.text)
        {
            reasons.push(reason);
        }
    }
    met.extend(held);
    (Applies::Yes(Verdict::from_reasons(reasons)), met)
}

/// The floor's answer: a reason for each item that doesn't hold, a line for each that does.
#[derive(Default)]
struct Floor {
    reasons: Vec<Reason>,
    met: Vec<Met>,
}

impl Floor {
    fn holds(&mut self, id: Id, text: &str) {
        self.met.push(Met {
            id,
            text: text.into(),
        });
    }
}

/// The floor (AM-05): what every merge rule needs and none can remove, in a fixed order. Each item that holds says so
/// in words, except the head being known: a verdict is always about the head, so that line would say nothing.
fn floor(snap: &Snapshot, rule: &MergeRule) -> Floor {
    let mut floor = Floor::default();
    let state = match (snap.state, snap.mergeable) {
        (PrState::Open, Mergeable::Draft) | (PrState::Draft, _) => Some((Id::Draft, "Draft")),
        (PrState::Open, _) => None,
        (PrState::Merged, _) => Some((Id::Closed, "Already merged")),
        (PrState::Closed, _) => Some((Id::Closed, "Closed")),
    };
    match state {
        Some((id, text)) => floor.reasons.push(Reason::blocked(id, "", text)),
        None => floor.holds(Id::Draft, "Open and not a draft"),
    }
    if snap.fork {
        floor
            .reasons
            .push(Reason::blocked(Id::Fork, "", "Opened from a fork"));
    } else {
        floor.holds(Id::Fork, "Not from a fork");
    }
    if snap.head.is_empty() {
        floor.reasons.push(Reason::waiting(
            Id::Head,
            "",
            "The head commit isn't known yet",
        ));
    }
    match mergeable(snap, rule) {
        Some(reason) => floor.reasons.push(reason),
        // Blocked with a required check pending says nothing yet; that check's own reason waits.
        None if matches!(snap.mergeable, Mergeable::Clean | Mergeable::Unstable) => floor.holds(
            Id::Mergeable,
            "No conflicts, and branch protection is satisfied",
        ),
        None => {}
    }
    let required = required_checks(snap);
    if !required.is_empty() {
        floor.reasons.extend(required);
    } else if checks::results_on_head(snap).iter().any(|r| r.required) {
        floor.holds(Id::RequiredChecks, "Required checks passed");
    } else {
        floor.holds(Id::RequiredChecks, "No required checks");
    }
    let changes = changes_requested(snap);
    if changes.is_empty() {
        floor.holds(Id::ChangesRequested, "No changes requested");
    } else {
        floor.reasons.extend(changes);
    }
    if rule.mode == Mode::Automatic {
        floor.reasons.extend(rules_changes(snap));
    }
    if has_label(snap, DO_NOT_MERGE) {
        floor.reasons.push(Reason::blocked(
            Id::DoNotMerge,
            DO_NOT_MERGE,
            "Labelled do-not-merge",
        ));
    } else {
        floor.holds(Id::DoNotMerge, "Not labelled do-not-merge");
    }
    floor
}

const DO_NOT_MERGE: &str = "do-not-merge";

/// Automatic rules only: one Blocked reason for each kind of file that decides how pull requests merge which the
/// pull request changes, by new or old path, naming the first such path. Merging it would let it loosen the rules for
/// itself and every pull request after it, so a person merges it. Paths compare ignoring ASCII case: a look-alike only
/// costs a manual merge. Nothing when none is changed: like the head being known, that line would say nothing.
fn rules_changes(snap: &Snapshot) -> Vec<Reason> {
    let Some(files) = snap.files.as_deref() else {
        return vec![files_unknown_reason(Id::RulesChange, snap)];
    };
    let paths: Vec<&str> = files
        .iter()
        .map(|f| f.path.as_str())
        .chain(snap.moved_from.iter().map(String::as_str))
        .collect();
    KINDS
        .iter()
        .enumerate()
        .filter_map(|(kind, what)| {
            let path = paths.iter().find(|p| rules_kind(p) == Some(kind))?;
            Some(Reason::blocked(
                Id::RulesChange,
                *path,
                format!("Changes {what} ({path}): merge it in Slice or on GitHub"),
            ))
        })
        .collect()
}

/// What each kind of rules file is, as [`rules_kind`] numbers them.
const KINDS: [&str; 4] = [
    "the merge rules",
    "the review settings",
    "a workflow",
    "the code owners",
];

/// Which of [`KINDS`] `path` is, ignoring ASCII case.
fn rules_kind(path: &str) -> Option<usize> {
    let under_workflows = path
        .get(..WORKFLOWS.len())
        .is_some_and(|dir| dir.eq_ignore_ascii_case(WORKFLOWS))
        && path.len() > WORKFLOWS.len();
    if path.eq_ignore_ascii_case(RULES_PATH) {
        Some(0)
    } else if path.eq_ignore_ascii_case(SETTINGS_PATH) {
        Some(1)
    } else if under_workflows {
        Some(2)
    } else if CODEOWNERS.iter().any(|c| path.eq_ignore_ascii_case(c)) {
        Some(3)
    } else {
        None
    }
}

/// The shared rules file.
const RULES_PATH: &str = ".github/slice-merge.yml";
/// GitHub Actions workflows: a workflow can post any check result.
const WORKFLOWS: &str = ".github/workflows/";
/// Where GitHub reads code owners from.
const CODEOWNERS: [&str; 3] = ["CODEOWNERS", ".github/CODEOWNERS", "docs/CODEOWNERS"];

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
