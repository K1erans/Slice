//! Headless scenes (`app::SCENES`). Scenes can't connect a real inbox or run jobs, so they fake a connected inbox
//! with the demo pull requests and show a fixed run log and preview ([`super::Sample`]).

use super::{Sample, show, ui_mut};
use crate::automations::eval::{Need, Verdict};
use crate::automations::risk::Tier;
use crate::automations::store::{LogEntry, Outcome, Rules};
use crate::automations::{Action, Authors, Condition, Engine, Event, Job, Rule, engine};
use crate::connectors::Connector;
use crate::state::State;
use slice_core::harness::Harness;

/// The demo pull requests as a connected inbox would list them: heads, labels and one draft.
fn connected(s: &mut State) {
    let mut prs = crate::mock::pull_requests();
    let heads = ["9f3c2a1e", "4be07d55", "c81f9a02", "27d4e6b3"];
    for (p, head) in prs.iter_mut().zip(heads) {
        p.head_ref = p.head.clone();
        p.head_sha = format!("{head}0f1e2d3c4b5a69788796a5b4c3d2e1f0a9b8c7");
    }
    prs[0].labels = vec!["backend".into(), "payments".into()];
    prs[1].labels = vec!["backend".into()];
    super::super::workspace::scene_live(s, prs, 1482);
}

fn rules() -> Vec<Rule> {
    vec![
        Rule {
            id: "guide-backend".into(),
            name: "Guide backend changes".into(),
            enabled: true,
            when: Event::Pushed,
            conditions: vec![
                Condition::BaseBranch("main".into()),
                Condition::Label("backend".into()),
                Condition::RiskTier(vec![Tier::Lite, Tier::Full]),
            ],
            actions: vec![
                Action::Run {
                    job: Job::Guide,
                    engine: None,
                },
                Action::Run {
                    job: Job::AiReview,
                    engine: Some(Engine {
                        harness: Harness::Claude,
                        model: Some("opus".into()),
                        effort: Some("high".into()),
                    }),
                },
                Action::SendFindings {
                    connector: "claude".into(),
                },
            ],
        },
        Rule {
            id: "one-way-status".into(),
            name: "Flag one-way doors on GitHub".into(),
            enabled: false,
            when: Event::ReviewRequested,
            conditions: vec![Condition::Author(Authors::Anyone), Condition::AnyOneWay],
            actions: vec![Action::PublishDoor],
        },
    ]
}

fn log() -> Vec<LogEntry> {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let entry = |id: u64, ago: u64, pr: u32, head: &str, action: &str, outcome: Outcome| LogEntry {
        id,
        rule: "guide-backend".into(),
        rule_name: "Guide backend changes".into(),
        pr,
        head: head.into(),
        event: Event::Pushed,
        matched: vec![
            "Base branch matches main".into(),
            "Label backend".into(),
            "Risk tier lite (42 lines, 3 files)".into(),
        ],
        action: action.into(),
        outcome,
        at: now.saturating_sub(ago),
    };
    vec![
        entry(
            1,
            7200,
            1479,
            "4be07d55",
            "Guided review",
            Outcome::Cancelled("New commits on the pull request".into()),
        ),
        entry(
            2,
            3600,
            1479,
            "5ac19e20",
            "Guided review",
            Outcome::Done("Two-way door".into()),
        ),
        entry(
            3,
            3500,
            1479,
            "5ac19e20",
            "AI review",
            Outcome::Failed("Claude Code isn't signed in on this computer".into()),
        ),
        entry(
            4,
            3500,
            1479,
            "5ac19e20",
            "Send findings to Claude Code",
            Outcome::Skipped("An earlier action failed".into()),
        ),
        entry(
            5,
            600,
            1482,
            "9f3c2a1e",
            "Guided review",
            Outcome::Done("One-way door".into()),
        ),
        entry(
            6,
            240,
            1482,
            "9f3c2a1e",
            "AI review",
            Outcome::Done("3 findings".into()),
        ),
    ]
}

fn claude_connector(s: &mut State) {
    let mut c = Connector::from_template(0);
    c.id = "claude".into();
    s.connectors.list = vec![c];
}

/// Two rules, one on, and a run log with every way a run ends.
pub fn scene_list(s: &mut State) {
    connected(s);
    claude_connector(s);
    let _ = engine::save_rules(
        s,
        Rules {
            rules: rules(),
            ..Default::default()
        },
    );
    show(s);
    ui_mut(s).sample = Some(Sample {
        log: log(),
        preview: None,
    });
}

/// The editor open on the first rule, previewed against a match, two misses and a wait.
pub fn scene_editor(s: &mut State) {
    scene_list(s);
    let rule = rules().remove(0);
    let lines = vec![
        "Base branch matches main".into(),
        "Label backend".into(),
        "Risk tier lite (42 lines, 3 files)".into(),
    ];
    let ui = ui_mut(s);
    ui.sample = Some(Sample {
        log: log(),
        preview: Some(vec![
            (1482, Verdict::Match(lines)),
            (1479, Verdict::Waiting(Need::Files)),
            (1475, Verdict::Miss("No label backend".into())),
            (
                1471,
                Verdict::Miss("Base branch is release/2.4, not main".into()),
            ),
        ]),
    });
    ui.editor = Some(super::editor::Editor::new(rule, false));
}

/// Connected, with no rules and no runs yet.
pub fn scene_empty(s: &mut State) {
    connected(s);
    let _ = engine::save_rules(s, Rules::default());
    show(s);
    ui_mut(s).sample = Some(Sample::default());
}
