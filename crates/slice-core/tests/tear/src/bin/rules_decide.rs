//! Auto-merge rules YAML round-trip and safety invariants (`slice_core::rules`):
//! `to_yaml` -> `parse` fidelity, floor safety (drafts, conflicts, change requests, stale
//! heads/approvals, never_touches, case-insensitive path guards, renames via `moved_from`).
use serde::{Deserialize, Serialize};
use slice_core::rules::{
    self, Authors, Bound, Changed, CheckKind, CheckState, CommitCheck, Condition, JevStatement,
    MergeRule, MergeRules, Mergeable, Method, Mode, ParseOptions, PrState, Review, ReviewDecision,
    ReviewState, RulesFile, Score, SettingsFile, Snapshot, Verdict,
};
use tear_host::{Choice, Failure, Host, HostCtx, Hosts, Test, TestInfo, World, serve_tests};

fn ensure(name: &str, cond: bool, msg: impl Into<String>) -> Result<(), Failure> {
    if cond {
        Ok(())
    } else {
        Err(Failure::assert(name, msg))
    }
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(tag = "op")]
enum Step {
    SetPrState { state: PrState },
    SetMergeable { mergeable: Mergeable },
    SetReviewDecision { decision: Option<ReviewDecision> },
    ToggleUnresolved { count: Option<usize> },
    AdvanceHead,
    AddApproval { reviewer: u8, stale: bool },
    AddChangesRequested { reviewer: u8, stale: bool },
    AddCheck { pass: bool, stale: bool },
    SetFiles { kind: u8 },
    SetMovedFrom { sensitive: bool },
    ToggleRule { kind: u8 },
    SetRuleName { kind: u8 },
    SetLabelCondition { kind: u8 },
    ToggleMode,
    CheckInvariants,
}

struct Harness {
    rules: MergeRules,
    snap: Snapshot,
    head_seq: u32,
}

impl Harness {
    fn new() -> Self {
        let rules = MergeRules {
            version: rules::VERSION,
            trusted: vec!["alice".into()],
            rules: vec![MergeRule {
                name: "Safe auto".into(),
                mode: Mode::Automatic,
                merge_method: Method::Squash,
                approvals: 1,
                conditions: vec![
                    Condition::NeverTouches(vec!["src/auth/**".into()]),
                    Condition::NoUnresolvedThreads,
                    Condition::ChecksPassed(vec!["ci".into()]),
                ],
            }],
        };
        let snap = Snapshot {
            author: "bob".into(),
            base: "main".into(),
            head_ref: "feat/x".into(),
            head: "1111111111111111111111111111111111111111".into(),
            head_since: Some(1_700_000_000),
            state: PrState::Open,
            fork: false,
            files: Some(vec![Changed {
                path: "docs/readme.md".into(),
                added: 5,
                removed: 1,
            }]),
            mergeable: Mergeable::Clean,
            review_decision: Some(ReviewDecision::Approved),
            unresolved_threads: Some(0),
            ..Snapshot::default()
        };
        Self {
            rules,
            snap,
            head_seq: 1,
        }
    }

    fn reviewer(id: u8) -> String {
        match id {
            0 => "alice".into(),
            1 => "bob".into(), // author!
            _ => "carol".into(),
        }
    }
}

struct RulesModel;

impl Host for RulesModel {
    type App = Harness;
    type Action = Step;
    type Reply = ();
    type Snap = u32;

    fn open(&self, _: &HostCtx) -> Result<Harness, Failure> {
        Ok(Harness::new())
    }

    fn act(&self, app: &mut Harness, step: Step, ctx: &HostCtx) -> Result<(), Failure> {
        match step {
            Step::SetPrState { state } => app.snap.state = state,
            Step::SetMergeable { mergeable } => app.snap.mergeable = mergeable,
            Step::SetReviewDecision { decision } => app.snap.review_decision = decision,
            Step::ToggleUnresolved { count } => app.snap.unresolved_threads = count,
            Step::AdvanceHead => {
                app.head_seq += 1;
                app.snap.head = format!("{:040x}", app.head_seq);
            }
            Step::AddApproval { reviewer, stale } => {
                let commit = if stale {
                    "0000000000000000000000000000000000000000".into()
                } else {
                    app.snap.head.clone()
                };
                app.snap.reviews.push(Review {
                    author: Harness::reviewer(reviewer),
                    state: ReviewState::Approved,
                    commit,
                    body: String::new(),
                    submitted_at: 1_700_000_100,
                    can_write: reviewer == 0,
                });
            }
            Step::AddChangesRequested { reviewer, stale } => {
                let commit = if stale {
                    "0000000000000000000000000000000000000000".into()
                } else {
                    app.snap.head.clone()
                };
                app.snap.reviews.push(Review {
                    author: Harness::reviewer(reviewer),
                    state: ReviewState::ChangesRequested,
                    commit,
                    body: String::new(),
                    submitted_at: 1_700_000_200,
                    can_write: reviewer == 0,
                });
            }
            Step::AddCheck { pass, stale } => {
                let commit = if stale {
                    "0000000000000000000000000000000000000000".into()
                } else {
                    app.snap.head.clone()
                };
                app.snap.checks.push(CommitCheck {
                    name: "ci".into(),
                    kind: CheckKind::Run,
                    state: if pass {
                        CheckState::Passed
                    } else {
                        CheckState::Failed
                    },
                    required: true,
                    commit,
                    poster: None,
                    description: String::new(),
                    summary: String::new(),
                    updated_at: 1_700_000_300,
                    suite: String::new(),
                });
            }
            Step::SetFiles { kind } => {
                app.snap.files = match kind {
                    0 => Some(vec![Changed {
                        path: "docs/readme.md".into(),
                        added: 4,
                        removed: 2,
                    }]),
                    1 => Some(vec![Changed {
                        path: "src/Auth/Login.rs".into(),
                        added: 10,
                        removed: 0,
                    }]),
                    2 => None,
                    _ => Some(vec![
                        Changed {
                            path: "docs/a.md".into(),
                            added: 1,
                            removed: 0,
                        },
                        Changed {
                            path: "docs/b.md".into(),
                            added: 1,
                            removed: 0,
                        },
                        Changed {
                            path: "docs/c.md".into(),
                            added: 1,
                            removed: 0,
                        },
                    ]),
                };
            }
            Step::SetMovedFrom { sensitive } => {
                app.snap.moved_from = if sensitive {
                    vec!["src/auth/old.rs".into()]
                } else {
                    vec![]
                };
            }
            Step::ToggleRule { kind } => {
                let rule = &mut app.rules.rules[0];
                match kind {
                    0 => rule.approvals = (rule.approvals + 1) % 3,
                    1 => {
                        rule.conditions = vec![
                            Condition::Author(Authors::List(vec!["bob".into()])),
                            Condition::OnlyTouches(vec!["docs/**".into()]),
                            Condition::NeverTouches(vec!["src/auth/**".into()]),
                            Condition::FilesAtMost(2),
                            Condition::NoUnresolvedThreads,
                            Condition::ChecksPassed(vec!["ci".into()]),
                        ];
                    }
                    2 => {
                        rule.conditions = vec![
                            Condition::NeverTouches(vec!["src/auth/**".into()]),
                            Condition::NoUnresolvedThreads,
                            Condition::ChecksPassed(vec!["ci".into()]),
                            Condition::Jev(vec![JevStatement {
                                statement: "touches: auth # or \"secrets\"".into(),
                                bound: Bound::AtMost(Score(0.2)),
                            }]),
                        ];
                    }
                    _ => {
                        rule.conditions = vec![
                            Condition::NeverTouches(vec!["src/auth/**".into()]),
                            Condition::NoUnresolvedThreads,
                            Condition::ChecksPassed(vec!["ci".into()]),
                        ];
                    }
                }
            }
            Step::SetRuleName { kind } => {
                let rule = &mut app.rules.rules[0];
                rule.name = match kind {
                    0 => "Safe auto".into(),
                    1 => "yes".into(),
                    2 => "Docs: auto #1".into(),
                    3 => "Rule 'quoted' \"name\"".into(),
                    _ => "123".into(),
                };
            }
            Step::SetLabelCondition { kind } => {
                let label: String = match kind {
                    0 => "automerge".into(),
                    1 => "true".into(),
                    2 => "priority: high".into(),
                    _ => "#urgent".into(),
                };
                let rule = &mut app.rules.rules[0];
                rule.conditions.retain(|c| !matches!(c, Condition::Label(_)));
                // Keep `when` key order: Author comes before Label, everything else after.
                let pos = rule
                    .conditions
                    .iter()
                    .position(|c| !matches!(c, Condition::Author(_)))
                    .unwrap_or(rule.conditions.len());
                rule.conditions.insert(pos, Condition::Label(label.clone()));
                app.snap.labels = vec![label];
            }
            Step::ToggleMode => {
                let rule = &mut app.rules.rules[0];
                rule.mode = if rule.mode == Mode::Automatic {
                    Mode::Ask
                } else {
                    Mode::Automatic
                };
            }
            Step::CheckInvariants => {
                // 1. YAML serialization -> parse round-trip must preserve rules and decisions.
                let yaml = rules::to_yaml(&app.rules)
                    .map_err(|e| Failure::assert("yaml-format", e))?;
                let reparsed = rules::parse(&yaml, ParseOptions::default())
                    .map_err(|e| Failure::assert("yaml-roundtrip-parse", format!("{e}\n{yaml}")))?;
                let d1 = rules::decide(
                    &RulesFile::Rules(app.rules.clone()),
                    &SettingsFile::Missing,
                    &[],
                    &app.snap,
                );
                let mut d2 = rules::decide(
                    &RulesFile::Rules(reparsed),
                    &SettingsFile::Missing,
                    &[],
                    &app.snap,
                );
                if ctx.bug.as_deref() == Some("drop-roundtrip") {
                    d2.shared = None;
                }
                ensure(
                    "yaml-roundtrip-decision",
                    d2 == d1,
                    format!("decision changed after YAML round-trip:\noriginal: {d1:?}\nreparsed: {d2:?}\nyaml:\n{yaml}"),
                )?;

                // 2. Safety invariants whenever the shared outcome is Ready.
                if let Some(outcome) = &d1.shared
                    && outcome.verdict == Verdict::Ready
                {
                    ensure(
                        "ready-requires-open",
                        app.snap.state == PrState::Open,
                        format!("Ready on non-open PR {:?}", app.snap.state),
                    )?;
                    ensure(
                        "ready-requires-mergeable",
                        matches!(app.snap.mergeable, Mergeable::Clean | Mergeable::Unstable),
                        format!("Ready on non-mergeable PR {:?}", app.snap.mergeable),
                    )?;
                    ensure(
                        "ready-forbids-changes-requested",
                        app.snap.review_decision != Some(ReviewDecision::ChangesRequested),
                        "Ready when review_decision is ChangesRequested",
                    )?;
                    ensure(
                        "ready-forbids-unresolved-threads",
                        app.snap.unresolved_threads == Some(0),
                        format!(
                            "Ready with unresolved_threads={:?}",
                            app.snap.unresolved_threads
                        ),
                    )?;
                    let touches_auth = app.snap.files.as_ref().is_some_and(|fs| {
                        fs.iter()
                            .any(|f| f.path.to_ascii_lowercase().starts_with("src/auth/"))
                    }) || app
                        .snap
                        .moved_from
                        .iter()
                        .any(|p| p.to_ascii_lowercase().starts_with("src/auth/"));
                    ensure(
                        "ready-forbids-never-touches",
                        !touches_auth,
                        format!(
                            "Ready despite NeverTouches(src/auth/**): files={:?}, moved_from={:?}",
                            app.snap.files, app.snap.moved_from
                        ),
                    )?;
                    ensure(
                        "ready-forbids-unknown-files",
                        app.snap.files.is_some(),
                        "Ready when files list is None under path conditions",
                    )?;
                }
            }
        }
        Ok(())
    }

    fn observe(&self, app: &Harness, _: &HostCtx) -> Option<u32> {
        Some(app.head_seq)
    }
}

impl Test for RulesModel {
    type State = ();
    type Action = Step;

    fn info(&self) -> TestInfo {
        TestInfo {
            id: "rules-decide".into(),
            description: Some("Auto-merge rules YAML round-trip and safety invariants".into()),
            max_steps: Some(16),
            bug: Some("drop-roundtrip".into()),
            services: None,
            hosts: vec!["rules".into()],
            concurrency: None,
            allow_pending: None,
            processes: None,
        }
    }

    fn hosts(&self) -> Hosts {
        Hosts::new().host("rules", RulesModel)
    }

    fn state(&self) {}

    fn choices(&self, _w: &World<'_, ()>) -> Vec<Choice<Step>> {
        vec![
            Choice::exact(Step::SetPrState { state: PrState::Open }),
            Choice::exact(Step::SetPrState { state: PrState::Draft }),
            Choice::exact(Step::SetPrState { state: PrState::Closed }),
            Choice::exact(Step::SetMergeable { mergeable: Mergeable::Clean }),
            Choice::exact(Step::SetMergeable { mergeable: Mergeable::Dirty }),
            Choice::exact(Step::SetMergeable { mergeable: Mergeable::Behind }),
            Choice::exact(Step::SetMergeable { mergeable: Mergeable::Blocked }),
            Choice::exact(Step::SetReviewDecision { decision: Some(ReviewDecision::Approved) }),
            Choice::exact(Step::SetReviewDecision { decision: Some(ReviewDecision::ChangesRequested) }),
            Choice::exact(Step::SetReviewDecision { decision: None }),
            Choice::exact(Step::ToggleUnresolved { count: Some(0) }),
            Choice::exact(Step::ToggleUnresolved { count: Some(2) }),
            Choice::exact(Step::ToggleUnresolved { count: None }),
            Choice::exact(Step::AdvanceHead),
            Choice::exact(Step::AddApproval { reviewer: 0, stale: false }),
            Choice::exact(Step::AddApproval { reviewer: 1, stale: false }),
            Choice::exact(Step::AddApproval { reviewer: 2, stale: true }),
            Choice::exact(Step::AddChangesRequested { reviewer: 0, stale: false }),
            Choice::exact(Step::AddChangesRequested { reviewer: 2, stale: true }),
            Choice::exact(Step::AddCheck { pass: true, stale: false }),
            Choice::exact(Step::AddCheck { pass: false, stale: false }),
            Choice::exact(Step::AddCheck { pass: true, stale: true }),
            Choice::exact(Step::SetFiles { kind: 0 }),
            Choice::exact(Step::SetFiles { kind: 1 }),
            Choice::exact(Step::SetFiles { kind: 2 }),
            Choice::exact(Step::SetFiles { kind: 3 }),
            Choice::exact(Step::SetMovedFrom { sensitive: true }),
            Choice::exact(Step::SetMovedFrom { sensitive: false }),
            Choice::exact(Step::ToggleRule { kind: 0 }),
            Choice::exact(Step::ToggleRule { kind: 1 }),
            Choice::exact(Step::ToggleRule { kind: 2 }),
            Choice::exact(Step::ToggleRule { kind: 3 }),
            Choice::exact(Step::SetRuleName { kind: 0 }),
            Choice::exact(Step::SetRuleName { kind: 1 }),
            Choice::exact(Step::SetRuleName { kind: 2 }),
            Choice::exact(Step::SetRuleName { kind: 3 }),
            Choice::exact(Step::SetRuleName { kind: 4 }),
            Choice::exact(Step::SetLabelCondition { kind: 0 }),
            Choice::exact(Step::SetLabelCondition { kind: 1 }),
            Choice::exact(Step::SetLabelCondition { kind: 2 }),
            Choice::exact(Step::SetLabelCondition { kind: 3 }),
            Choice::exact(Step::ToggleMode),
            Choice::exact(Step::CheckInvariants).weight(6),
        ]
    }

    fn act(&self, w: &mut World<'_, ()>, action: Step) -> Result<(), Failure> {
        w.send("rules", action);
        Ok(())
    }
}

fn main() -> std::io::Result<()> {
    serve_tests(vec![Box::new(RulesModel)])
}
