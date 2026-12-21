//! Plain-English words for rules: the one-line When / If / Then summary in the list, the names of conditions and
//! actions in the editor, which conditions a draft may hold, and the preview's verdicts.

use crate::automations::eval::{Need, Verdict};
use crate::automations::risk::Tier;
use crate::automations::{Action, Authors, Condition, Job, Rule};
use crate::guide::DoorKind;
use slice_core::rules::{BotScore, Bound, Mode, Score};

/// What the draft in the editor is, for which conditions it may hold.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Target {
    /// An automation (When / If / Then).
    Automation,
    /// A merge rule.
    Merge {
        /// Saved on this device rather than in the shared file.
        personal: bool,
        mode: slice_core::rules::Mode,
    },
}

/// What the editor's draft is.
pub(super) fn target(editor: &super::editor::Editor) -> Target {
    match &editor.merge {
        None => Target::Automation,
        Some(m) => Target::Merge {
            personal: m.scope == super::merge::Scope::Personal,
            mode: m.mode,
        },
    }
}

/// Whether a `target` may hold `condition`. Automations hold their own conditions and the merge conditions they can
/// read (labels and changed files: they have no reviews, checks, statuses or bot posts). Merge rules hold what the
/// rules file can spell; Jev only in Ask me rules (AM-12), and the viewer's own review state only in personal Ask me
/// rules (AM-16).
pub(super) fn allowed(condition: &Condition, target: Target) -> bool {
    let merge = matches!(target, Target::Merge { .. });
    match condition {
        Condition::Author(Authors::List(_))
        | Condition::BaseBranch(_)
        | Condition::BranchPattern(_)
        | Condition::Label(_)
        | Condition::ChangedPaths(_)
        | Condition::SizeUnder(_)
        | Condition::RiskTier(_)
        | Condition::LabelAbsent(_)
        | Condition::OnlyTouches(_)
        | Condition::NeverTouches(_)
        | Condition::FilesAtMost(_) => true,
        Condition::Author(Authors::Me | Authors::Anyone)
        | Condition::Draft(_)
        | Condition::DeclaredDoor(_)
        | Condition::AnyOneWay
        | Condition::DoorsDisagree => !merge,
        Condition::ApprovedBy(_)
        | Condition::NoUnresolvedThreads
        | Condition::ChecksPassed(_)
        | Condition::TwoWayDoorsOnly
        | Condition::DeclaredDoorMatches
        | Condition::BotScore(_) => merge,
        Condition::Jev(_) => matches!(target, Target::Merge { mode: Mode::Ask, .. }),
        Condition::AllFilesReviewed | Condition::NoUnpublishedComments => {
            target
                == Target::Merge {
                    personal: true,
                    mode: Mode::Ask,
                }
        }
    }
}

/// Why `target` can't hold `condition`, naming it: "Files reviewed only works in a personal Ask me rule."
pub(super) fn not_allowed(condition: &Condition, target: Target) -> Option<String> {
    if allowed(condition, target) {
        return None;
    }
    let only = match condition {
        Condition::AllFilesReviewed | Condition::NoUnpublishedComments => {
            "only works in a personal Ask me rule"
        }
        Condition::Jev(_) => "only works in an Ask me rule",
        Condition::Author(_) => "in a merge rule needs a list of logins",
        _ if target == Target::Automation => "only works in a merge rule",
        _ => "only works in an automation",
    };
    Some(format!("{} {only}.", kind(condition)))
}

/// The kinds of condition the editor can add, in menu order: a key part, the menu label and a fresh condition.
pub(super) fn condition_kinds() -> [(&'static str, &'static str, Condition); 24] {
    let bot = BotScore {
        from: String::new(),
        at_least: Score(4.0),
    };
    [
        ("author", "Author", Condition::Author(Authors::Me)),
        ("base", "Base branch", Condition::BaseBranch("main".into())),
        (
            "branch",
            "Head branch",
            Condition::BranchPattern(String::new()),
        ),
        ("draft", "Draft", Condition::Draft(false)),
        ("label", "Label", Condition::Label(String::new())),
        (
            "label-absent",
            "Without label",
            Condition::LabelAbsent(String::new()),
        ),
        (
            "paths",
            "Changed paths",
            Condition::ChangedPaths(Vec::new()),
        ),
        (
            "only-touches",
            "Only touches",
            Condition::OnlyTouches(Vec::new()),
        ),
        (
            "never-touches",
            "Never touches",
            Condition::NeverTouches(Vec::new()),
        ),
        ("size", "Size", Condition::SizeUnder(200)),
        ("files", "File count", Condition::FilesAtMost(10)),
        ("risk", "Risk tier", Condition::RiskTier(vec![Tier::Full])),
        (
            "declared",
            "Declared door",
            Condition::DeclaredDoor(Some(DoorKind::OneWay)),
        ),
        ("one-way", "A chapter is one-way", Condition::AnyOneWay),
        ("disagree", "Doors disagree", Condition::DoorsDisagree),
        (
            "approved-by",
            "Approved by",
            Condition::ApprovedBy(Vec::new()),
        ),
        ("threads", "Threads resolved", Condition::NoUnresolvedThreads),
        (
            "checks",
            "Checks passed",
            Condition::ChecksPassed(Vec::new()),
        ),
        ("two-way", "Two-way doors", Condition::TwoWayDoorsOnly),
        ("door-matches", "Door matches", Condition::DeclaredDoorMatches),
        ("bot-score", "Bot score", Condition::BotScore(bot)),
        ("jev", "Jev", Condition::Jev(Vec::new())),
        ("reviewed", "Files reviewed", Condition::AllFilesReviewed),
        (
            "unpublished",
            "Comments posted",
            Condition::NoUnpublishedComments,
        ),
    ]
}

/// The kinds `target` may hold, in menu order. A merge rule's author is always a list of logins.
pub(super) fn kinds_for(target: Target) -> Vec<(&'static str, &'static str, Condition)> {
    condition_kinds()
        .into_iter()
        .map(|(slug, label, fresh)| match fresh {
            Condition::Author(_) if target != Target::Automation => {
                (slug, label, Condition::Author(Authors::List(Vec::new())))
            }
            fresh => (slug, label, fresh),
        })
        .filter(|(_, _, fresh)| allowed(fresh, target))
        .collect()
}

/// The editor's label for a condition's kind.
pub(super) fn kind(c: &Condition) -> &'static str {
    condition_kinds()
        .into_iter()
        .find(|(_, _, x)| std::mem::discriminant(x) == std::mem::discriminant(c))
        .map_or("Condition", |(_, label, _)| label)
}

fn joined(items: &[String], word: &str) -> String {
    match items {
        [] => String::new(),
        [one] => one.clone(),
        [rest @ .., last] => format!("{} {word} {last}", rest.join(", ")),
    }
}

fn or_list(items: &[String]) -> String {
    joined(items, "or")
}

fn and_list(items: &[String]) -> String {
    joined(items, "and")
}

/// A condition in a few words, for the list's summary line.
pub(super) fn condition(c: &Condition) -> String {
    match c {
        Condition::Author(Authors::Me) => "author is you".into(),
        Condition::Author(Authors::Anyone) => "any author".into(),
        Condition::Author(Authors::List(who)) => format!("author is {}", or_list(who)),
        Condition::BaseBranch(g) => format!("base {g}"),
        Condition::BranchPattern(g) => format!("branch {g}"),
        Condition::Draft(true) => "drafts only".into(),
        Condition::Draft(false) => "ready for review".into(),
        Condition::Label(l) => format!("label {l}"),
        Condition::ChangedPaths(globs) => format!("changes {}", or_list(globs)),
        Condition::SizeUnder(n) => format!("under {n} lines"),
        Condition::RiskTier(tiers) => {
            let names: Vec<String> = tiers.iter().map(|t| t.label().to_lowercase()).collect();
            format!("risk {}", or_list(&names))
        }
        Condition::DeclaredDoor(Some(DoorKind::OneWay)) => "declares a one-way door".into(),
        Condition::DeclaredDoor(Some(DoorKind::TwoWay)) => "declares a two-way door".into(),
        Condition::DeclaredDoor(None) => "declares no door".into(),
        Condition::AnyOneWay => "a chapter is one-way".into(),
        Condition::DoorsDisagree => "declared and assessed doors disagree".into(),
        Condition::LabelAbsent(l) => format!("no label {l}"),
        Condition::OnlyTouches(globs) => format!("only changes {}", or_list(globs)),
        Condition::NeverTouches(globs) => format!("never changes {}", or_list(globs)),
        Condition::FilesAtMost(1) => "at most 1 file".into(),
        Condition::FilesAtMost(n) => format!("at most {n} files"),
        Condition::ApprovedBy(who) => format!("approved by {}", or_list(who)),
        Condition::NoUnresolvedThreads => "threads resolved".into(),
        Condition::ChecksPassed(names) => format!("{} passed", and_list(names)),
        Condition::TwoWayDoorsOnly => "two-way doors only".into(),
        Condition::DeclaredDoorMatches => "declared door matches".into(),
        Condition::BotScore(bot) => format!(
            "{} scores at least {}",
            bot.from.trim(),
            bot.at_least.0
        ),
        Condition::Jev(statements) => match statements.as_slice() {
            [one] => match one.bound {
                Bound::AtLeast(n) => format!("Jev: “{}” at least {}", one.statement, n.0),
                Bound::AtMost(n) => format!("Jev: “{}” at most {}", one.statement, n.0),
            },
            many => format!("Jev on {} statements", many.len()),
        },
        Condition::AllFilesReviewed => "you reviewed every file".into(),
        Condition::NoUnpublishedComments => "no unpublished comments".into(),
    }
}

/// An action's title: "Guided review", "Send findings to Claude Code", "Publish door status".
pub(super) fn action(a: &Action, connector: impl Fn(&str) -> Option<String>) -> String {
    match a {
        Action::Run { job, .. } => job.name().into(),
        Action::SendFindings { connector: id } if id.is_empty() => "Send findings".into(),
        Action::SendFindings { connector: id } => {
            format!(
                "Send findings to {}",
                connector(id).unwrap_or_else(|| "a removed connector".into())
            )
        }
        Action::PublishDoor => "Publish door status".into(),
    }
}

/// The kinds of action the editor can add, in menu order: a key part, the menu label and a fresh action.
pub(super) fn action_kinds() -> [(&'static str, &'static str, Action); 5] {
    let run = |job| Action::Run { job, engine: None };
    [
        ("guide", "Guided review", run(Job::Guide)),
        ("ai", "AI review", run(Job::AiReview)),
        ("custom", "Custom review", run(Job::CustomReview)),
        (
            "send",
            "Send findings to a connector",
            Action::SendFindings {
                connector: String::new(),
            },
        ),
        ("door", "Publish door status", Action::PublishDoor),
    ]
}

/// "When new commits · If author is you, base main · Then Guided review → AI review".
pub(super) fn summary(rule: &Rule, connector: impl Fn(&str) -> Option<String>) -> String {
    let event = rule.when.label();
    let mut out = format!("When {}{}", event[..1].to_lowercase(), &event[1..]);
    if !rule.conditions.is_empty() {
        let conditions: Vec<String> = rule.conditions.iter().map(condition).collect();
        out.push_str(&format!(" · If {}", conditions.join(", ")));
    }
    let actions: Vec<String> = rule.actions.iter().map(|a| action(a, &connector)).collect();
    if actions.is_empty() {
        out.push_str(" · No actions");
    } else {
        out.push_str(&format!(" · Then {}", actions.join(" → ")));
    }
    out
}

/// How a verdict reads in the preview: a headline, and whether the rule would run.
pub(super) fn verdict(v: &Verdict) -> &str {
    match v {
        Verdict::Match(_) => "Matches",
        Verdict::Miss(reason) => reason,
        Verdict::Waiting(Need::Doors) => "Waits for a guide on this commit",
        Verdict::Waiting(Need::Files) => "Reading changed files…",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::automations::Event;

    #[test]
    fn summary_reads_when_if_then() {
        let rule = Rule {
            id: "r".into(),
            name: "Backend".into(),
            enabled: false,
            when: Event::Pushed,
            conditions: vec![
                Condition::Author(Authors::List(vec![
                    "sam".into(),
                    "kim".into(),
                    "lee".into(),
                ])),
                Condition::Label("backend".into()),
                Condition::RiskTier(vec![Tier::Lite, Tier::Full]),
            ],
            actions: vec![
                Action::Run {
                    job: Job::Guide,
                    engine: None,
                },
                Action::SendFindings {
                    connector: "c1".into(),
                },
            ],
        };
        let name = |id: &str| (id == "c1").then(|| "Claude Code".to_owned());
        assert_eq!(
            summary(&rule, name),
            "When new commits · If author is sam, kim or lee, label backend, risk lite or full · Then Guided review → Send findings to Claude Code"
        );
        assert_eq!(kind(&Condition::SizeUnder(3)), "Size");
        assert_eq!(
            verdict(&Verdict::Waiting(Need::Files)),
            "Reading changed files…"
        );
    }
}
