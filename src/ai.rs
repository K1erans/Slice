//! AI tools on a real change: AI review, Custom review, Code tour, Semantic changes and Ask AI, each an AI job
//! through the preferred harness, read-only, on the machine that holds the repository.
//!
//! [`prepare`] says what will be sent (run A's [`Outgoing`], generalized with a task), [`Run`] runs one tool off the
//! UI thread and stores its [`Outcome`] in the jobs store, and [`Ask`] keeps a conversation going. Model output is
//! untrusted: every finding, stop and change is checked against the patch that was sent, and anything that points
//! outside it is dropped.

mod ask;
mod parse;
mod patch;
mod prompt;
mod rules;
mod run;

use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use slice_core::context::RepoContext;
use slice_core::harness::{self, Harness};
use slice_core::job::Policy;

use crate::automations::risk::{self, Tier};
use crate::guide::Severity;
use crate::guide::send::{self, Inputs, Outgoing, Task};
use crate::jobs::{JobKind, JobRecord, JobStatus, Revision, Store};
use crate::local::Backend;
use crate::state::FileDiff;

pub use ask::{Ask, AskEvent, Selection, Side, Turn};
pub use rules::Rules;
pub use run::{Run, Update};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Tool {
    Review,
    Custom,
    Tour,
    Semantic,
    Ask,
}

impl Tool {
    /// Where its results are stored. Ask AI's conversation is not stored.
    pub fn kind(self) -> Option<JobKind> {
        match self {
            Self::Review => Some(JobKind::Review),
            Self::Custom => Some(JobKind::Custom),
            Self::Tour => Some(JobKind::Tour),
            Self::Semantic => Some(JobKind::Semantic),
            Self::Ask => None,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Review => "AI review",
            Self::Custom => "Custom review",
            Self::Tour => "Code tour",
            Self::Semantic => "Semantic changes",
            Self::Ask => "Ask AI",
        }
    }
}

/// The reviewer's decision on a finding, kept across rounds.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum State {
    #[default]
    Open,
    Dismissed,
    /// Queued as a comment in the reviewer's pending review.
    Queued,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Source {
    pub harness: Harness,
    pub model: Option<String>,
    /// "Code quality", "Security", "Performance", "Documentation", or "Rule: <the rule's first line>".
    pub reviewer: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Finding {
    /// Stable across rounds while the file, title and code stay the same.
    pub id: String,
    pub file: String,
    /// New-side lines, inside the patch.
    pub start: u32,
    pub end: u32,
    #[serde(with = "severity")]
    pub severity: Severity,
    pub title: String,
    pub body: String,
    pub source: Source,
    /// The code at `file:start..=end` when found, to tell whether it changed by the next round.
    pub anchor: String,
    pub state: State,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Report {
    pub findings: Vec<Finding>,
    /// The passes that answered, in order.
    pub reviewers: Vec<String>,
    /// 1 for the first run on a target, then one more per re-review.
    pub round: u32,
    /// Findings left out because they named a file or lines outside the patch, or didn't parse.
    #[serde(default)]
    pub dropped: u32,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Stop {
    pub file: String,
    pub start: u32,
    pub end: u32,
    pub title: String,
    pub narration: String,
    pub question: String,
    pub answer: String,
}

/// One semantic change. `start` and `end` are 0 when it has no lines on the new side (a removed function).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Change {
    /// "added", "removed", "changed", "renamed" or "moved".
    pub kind: String,
    pub name: String,
    pub before: String,
    pub after: String,
    pub file: String,
    pub start: u32,
    pub end: u32,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Outcome {
    Report(Report),
    Tour(Vec<Stop>),
    Semantic(Vec<Change>),
}

/// What the change is, with its own strings.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Subject {
    LocalChanges {
        branch: String,
    },
    /// `base` names what the branch is compared with.
    Branch {
        branch: String,
        base: String,
    },
    PullRequest {
        number: u32,
        title: String,
        body: String,
        head: String,
        base: String,
    },
}

/// Who runs the tool, with which model, and where.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Runner {
    pub harness: Harness,
    pub model: Option<String>,
    pub effort: Option<String>,
    /// "This computer", or the repository host's name.
    pub place: String,
}

/// Everything a tool needs about a real target: the patch at one revision and where to run.
#[derive(Clone)]
pub struct Setup {
    /// The repository's machine.
    pub backend: Backend,
    /// This computer's harness tools (a local repository's job runs with them).
    pub tools: harness::Tools,
    /// The checkout root on the machine that runs the job.
    pub cwd: PathBuf,
    pub revision: Revision,
    pub subject: Subject,
    /// The real patch at `revision`.
    pub files: Vec<FileDiff>,
    /// Glossary, generated markers, plan.
    pub context: RepoContext,
    /// The reviewer's standing instructions; empty for none. Custom review sends its rules instead.
    pub instructions: String,
    pub runner: Runner,
    /// `None`: nothing is stored (no config folder).
    pub store: Option<Store>,
    /// The repository's sensitive-path globs (risk tier).
    pub sensitive: Vec<String>,
}

impl Setup {
    /// A pull request may also be read with `gh pr view` and `gh pr diff`.
    pub fn policy(&self) -> Policy {
        match self.subject {
            Subject::PullRequest { .. } => Policy::ReadOnlyPr,
            _ => Policy::ReadOnly,
        }
    }
}

/// What a tool will send, and the passes it will run. The summary card shows it; [`Run`] sends exactly it.
#[derive(Clone, Debug)]
pub struct Plan {
    pub tool: Tool,
    pub outgoing: Outgoing,
    /// The passes in order: "Code quality", "Security" … "Judge"; one for the other tools.
    pub passes: Vec<String>,
    /// The last round on this target, for a re-review (AI review and Custom review).
    pub previous: Option<Report>,
    /// Custom review's rules, as sent.
    pub rules: Vec<String>,
    /// Who started it; recorded on the job.
    pub trigger: crate::jobs::Trigger,
}

/// What `tool` will send for `setup`. `rules`: the repository's rules (Custom review only).
pub fn prepare(setup: &Setup, tool: Tool, rules: &[String]) -> Plan {
    let rules: Vec<String> = match tool {
        Tool::Custom => rules::clean(rules),
        _ => Vec::new(),
    };
    let instructions = match tool {
        Tool::Custom => rules::numbered(&rules),
        _ => setup.instructions.clone(),
    };
    let subject = match &setup.subject {
        Subject::LocalChanges { branch } => send::Subject::LocalChanges { branch },
        Subject::Branch { branch, base } => send::Subject::Branch { branch, base },
        Subject::PullRequest {
            number,
            title,
            body,
            head,
            base,
        } => send::Subject::PullRequest {
            number: *number,
            title,
            body,
            head,
            base,
            patch: &setup.files,
        },
    };
    let outgoing = send::prepare_for(
        Task::Tool {
            rules: tool == Tool::Custom,
        },
        Inputs {
            subject,
            files: &setup.files,
            context: &setup.context,
            instructions: &instructions,
            tests: crate::guide::TestsMode::Last,
            harness: setup.runner.harness,
            model: setup.runner.model.as_deref(),
            effort: setup.runner.effort.as_deref(),
            place: &setup.runner.place,
        },
    );
    let passes = match tool {
        Tool::Review => {
            let mut passes: Vec<String> = review_specialists(setup, &outgoing)
                .iter()
                .map(|s| s.name().to_owned())
                .collect();
            passes.push(prompt::JUDGE.into());
            passes
        }
        Tool::Custom => vec!["Rules".into()],
        other => vec![other.name().into()],
    };
    let previous = tool
        .kind()
        .filter(|_| matches!(tool, Tool::Review | Tool::Custom))
        .and_then(|kind| setup.store.as_ref()?.latest(&setup.revision, kind))
        .filter(|r| r.status == JobStatus::Done)
        .and_then(|r| serde_json::from_value::<Outcome>(r.result?).ok())
        .and_then(|o| match o {
            Outcome::Report(r) => Some(r),
            _ => None,
        });
    Plan {
        tool,
        outgoing,
        passes,
        previous,
        rules,
        trigger: crate::jobs::Trigger::Manual,
    }
}

/// One AI review specialist pass.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Specialist {
    Quality,
    Security,
    Performance,
    Documentation,
}

impl Specialist {
    pub fn name(self) -> &'static str {
        match self {
            Self::Quality => "Code quality",
            Self::Security => "Security",
            Self::Performance => "Performance",
            Self::Documentation => "Documentation",
        }
    }
}

/// Which specialists review a change of this risk tier: code quality and security always; performance and
/// documentation too on a lite or full change.
pub fn specialists(tier: Tier) -> Vec<Specialist> {
    let mut out = vec![Specialist::Quality, Specialist::Security];
    if tier != Tier::Trivial {
        out.extend([Specialist::Performance, Specialist::Documentation]);
    }
    out
}

/// The specialists for what `setup` sends: the risk tier of the files sent (noise and generated files are not)
/// against the repository's sensitive paths, including the old paths of renamed files that are sent.
fn review_specialists(setup: &Setup, outgoing: &Outgoing) -> Vec<Specialist> {
    let moved_from: Vec<String> = setup
        .files
        .iter()
        .filter(|f| outgoing.files.iter().any(|o| o.path == f.path))
        .filter_map(|f| f.previous.clone())
        .collect();
    specialists(risk::tier_with_renames(
        &outgoing.files,
        &moved_from,
        &setup.sensitive,
    ))
}

/// The next round's findings from the last round's and this round's. Pure.
///
/// An open finding comes back when it is found again and goes when it isn't (fixed). A dismissed one stays
/// dismissed while the code at its lines is unchanged, and comes back open when it is found again on changed code.
/// A queued one stays queued: it is in the pending review. Anything found for the first time is open.
/// A finding is the same as an earlier one when its id matches, or else its file and title do.
pub fn rereview(previous: &[Finding], fresh: Vec<Finding>, files: &[FileDiff]) -> Vec<Finding> {
    let lines = patch::Lines::new(files, &[]);
    let mut fresh: Vec<Option<Finding>> = fresh.into_iter().map(Some).collect();
    // Exact ids first, so two findings that share a file and title each find their own; then file and title among
    // what is left.
    let mut matches: Vec<Option<Finding>> = previous
        .iter()
        .map(|p| take(&mut fresh, |f| f.id == p.id))
        .collect();
    for (p, m) in previous.iter().zip(&mut matches) {
        if m.is_none() {
            *m = take(&mut fresh, |f| same_place(p, f));
        }
    }
    let mut out: Vec<Finding> = Vec::new();
    for (p, matched) in previous.iter().zip(matches) {
        // Where the earlier finding's code is now, if it is still there unchanged (and not only in copies of it).
        let relocated = || {
            lines
                .find(&p.file, &p.anchor, (p.start, p.end))
                .map(|(start, end)| Finding {
                    start,
                    end,
                    ..p.clone()
                })
        };
        let next = match (p.state, matched) {
            (State::Open, found) => found,
            (State::Dismissed, Some(f)) if f.anchor == p.anchor => Some(Finding {
                state: State::Dismissed,
                ..f
            }),
            (State::Dismissed, Some(f)) => Some(f),
            (State::Dismissed, None) => relocated(),
            (State::Queued, Some(f)) => Some(Finding {
                start: f.start,
                end: f.end,
                anchor: f.anchor,
                ..p.clone()
            }),
            (State::Queued, None) => Some(relocated().unwrap_or_else(|| p.clone())),
        };
        out.extend(next);
    }
    out.extend(fresh.into_iter().flatten());
    let mut seen = std::collections::HashSet::new();
    out.retain(|f| seen.insert(f.id.clone()));
    out
}

/// The first finding left in `fresh` that `hit` picks, taken out.
fn take(fresh: &mut [Option<Finding>], hit: impl Fn(&Finding) -> bool) -> Option<Finding> {
    fresh.iter_mut().find(|f| f.as_ref().is_some_and(&hit))?.take()
}

fn same_place(a: &Finding, b: &Finding) -> bool {
    let title = |f: &Finding| f.title.trim().to_lowercase();
    a.file == b.file && title(a) == title(b)
}

/// A finding's id: its file, title and code.
pub fn finding_id(file: &str, title: &str, anchor: &str) -> String {
    let mut h = blake3::Hasher::new();
    for part in [file, title, anchor] {
        h.update(part.as_bytes());
        h.update(b"\0");
    }
    h.finalize().to_hex()[..16].to_owned()
}

/// The latest stored result of `tool` on `revision`'s target, with the revision it was for (an older one means the
/// change has moved on since).
pub fn last(store: &Store, revision: &Revision, tool: Tool) -> Option<(Revision, Outcome)> {
    let record = store.latest(revision, tool.kind()?)?;
    let outcome = serde_json::from_value(record.result?).ok()?;
    Some((record.revision, outcome))
}

/// Saves the reviewer's decision on finding `id` in the stored report of `revision`: in the target's latest round
/// when it is of `revision` (what a reload shows, even after a failed or cancelled re-run at the same revision), and
/// in `revision`'s own record when that holds the report. `Ok(false)`: no such finding.
pub fn set_state(
    store: &Store,
    revision: &Revision,
    tool: Tool,
    id: &str,
    state: State,
) -> std::io::Result<bool> {
    let Some(kind) = tool.kind() else {
        return Ok(false);
    };
    let own = store.get(revision, kind);
    let mut saved = false;
    if let Some(mut latest) = store.latest(revision, kind).filter(|l| l.revision == *revision)
        && decide(&mut latest, id, state)
    {
        // This also writes `revision`'s own record; it is put back right after.
        store.put_latest(&latest)?;
        saved = true;
    }
    if let Some(mut record) = own {
        let holds = decide(&mut record, id, state);
        if holds || saved {
            store.put(&record)?;
        }
        saved |= holds;
    }
    Ok(saved)
}

/// Sets finding `id`'s state in `record`'s report. `false`: the record holds no such finding.
fn decide(record: &mut JobRecord, id: &str, state: State) -> bool {
    let Some(Outcome::Report(mut report)) = record
        .result
        .clone()
        .and_then(|v| serde_json::from_value(v).ok())
    else {
        return false;
    };
    let Some(finding) = report.findings.iter_mut().find(|f| f.id == id) else {
        return false;
    };
    finding.state = state;
    record.result = serde_json::to_value(Outcome::Report(report)).ok();
    true
}

/// `guide::Severity` in a stored report: critical, warning, suggestion.
mod severity {
    use super::Severity;
    use serde::{Deserialize, Deserializer, Serializer};

    pub fn serialize<S: Serializer>(s: &Severity, out: S) -> Result<S::Ok, S::Error> {
        out.serialize_str(super::parse::severity_word(*s))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Severity, D::Error> {
        let word = String::deserialize(d)?;
        super::parse::severity(&word)
            .ok_or_else(|| serde::de::Error::custom(format!("unknown severity {word:?}")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renaming_a_file_out_of_a_sensitive_path_runs_all_four_specialists() {
        let mut file = FileDiff::new("src/util/a.rs", "@@ -1 +1 @@\n-old\n+new");
        file.previous = Some("src/auth/a.rs".into());
        let setup = Setup {
            backend: Backend::Local,
            tools: harness::Tools::system(),
            cwd: PathBuf::from("/tmp/repo"),
            subject: Subject::LocalChanges {
                branch: "topic".into(),
            },
            revision: Revision::LocalChanges {
                hash: "abc".into(),
            },
            files: vec![file],
            context: RepoContext {
                glossary: None,
                generated: Vec::new(),
                plan: None,
            },
            instructions: String::new(),
            runner: Runner {
                harness: Harness::Claude,
                model: None,
                effort: None,
                place: "This computer".into(),
            },
            store: None,
            sensitive: crate::automations::risk::defaults(),
        };
        let plan = prepare(&setup, Tool::Review, &[]);
        assert_eq!(
            plan.passes,
            vec![
                "Code quality",
                "Security",
                "Performance",
                "Documentation",
                prompt::JUDGE,
            ]
        );
        // A generated file skipped from the request does not pull in extra passes via its old path.
        let mut skipped = setup;
        skipped.context.generated = vec!["src/util/a.rs".into()];
        let plan = prepare(&skipped, Tool::Review, &[]);
        assert_eq!(
            plan.passes,
            vec!["Code quality", "Security", prompt::JUDGE]
        );
    }
}
