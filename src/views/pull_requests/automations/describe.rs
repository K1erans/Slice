//! Plain-English words for rules: the one-line When / If / Then summary in the list, the names of conditions and
//! actions in the editor, and the preview's verdicts.

use crate::automations::eval::{Need, Verdict};
use crate::automations::risk::Tier;
use crate::automations::{Action, Authors, Condition, Job, Rule};
use crate::guide::DoorKind;

/// The kinds of condition the editor can add, in menu order: a key part, the menu label and a fresh condition.
pub(super) fn condition_kinds() -> [(&'static str, &'static str, Condition); 11] {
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
            "paths",
            "Changed paths",
            Condition::ChangedPaths(Vec::new()),
        ),
        ("size", "Size", Condition::SizeUnder(200)),
        ("risk", "Risk tier", Condition::RiskTier(vec![Tier::Full])),
        (
            "declared",
            "Declared door",
            Condition::DeclaredDoor(Some(DoorKind::OneWay)),
        ),
        ("one-way", "A chapter is one-way", Condition::AnyOneWay),
        ("disagree", "Doors disagree", Condition::DoorsDisagree),
    ]
}

/// The editor's label for a condition's kind.
pub(super) fn kind(c: &Condition) -> &'static str {
    condition_kinds()
        .into_iter()
        .find(|(_, _, x)| std::mem::discriminant(x) == std::mem::discriminant(c))
        .map_or("Condition", |(_, label, _)| label)
}

fn or_list(items: &[String]) -> String {
    match items {
        [] => String::new(),
        [one] => one.clone(),
        [rest @ .., last] => format!("{} or {last}", rest.join(", ")),
    }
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
        // Merge rules' own conditions: Automations can't hold them yet.
        Condition::LabelAbsent(_)
        | Condition::OnlyTouches(_)
        | Condition::NeverTouches(_)
        | Condition::FilesAtMost(_)
        | Condition::ApprovedBy(_)
        | Condition::NoUnresolvedThreads
        | Condition::ChecksPassed(_)
        | Condition::TwoWayDoorsOnly
        | Condition::DeclaredDoorMatches
        | Condition::BotScore(_)
        | Condition::Jev(_)
        | Condition::AllFilesReviewed
        | Condition::NoUnpublishedComments => String::new(),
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
