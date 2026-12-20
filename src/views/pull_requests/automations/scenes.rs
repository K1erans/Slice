//! Headless scenes (`app::SCENES`). Scenes can't connect a real inbox or run jobs, so they fake a connected inbox
//! with the demo pull requests and show a fixed run log and preview ([`super::Sample`]). The merge scenes fill the
//! merge queue with a rules file and each pull request's facts, and answer GitHub's writes with fixed replies.

use super::merge::{Canned, Scope};
use super::{Sample, show, ui_mut};
use crate::automations::eval::{Need, Verdict};
use crate::automations::risk::Tier;
use crate::automations::store::{LogEntry, Outcome, Rules};
use crate::automations::{Action, Authors, Condition, Engine, Event, Job, Rule, engine};
use crate::connectors::Connector;
use crate::github::{BotPost, RulesRead, Saved};
use crate::merge_queue;
use crate::state::State;
use slice_core::harness::Harness;
use slice_core::rules::{
    self, BotTemplate, CheckKind, CheckState, CommitCheck, Mergeable, MergeRule, MergeRules, Method, Mode, PrState,
    Review, ReviewSettings, ReviewState, RulesFile, Snapshot,
};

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

// ---------------------------------------------------------------------------
// Merge rules (AM-16, AM-18, AM-19)

/// The shared rules the merge scenes read from `.github/slice-merge.yml`.
fn shared_rules() -> MergeRules {
    MergeRules {
        version: rules::VERSION,
        trusted: Vec::new(),
        rules: vec![
            MergeRule {
                name: "Backend with review".into(),
                mode: Mode::Ask,
                merge_method: Method::Squash,
                approvals: 1,
                conditions: vec![
                    Condition::BaseBranch("main".into()),
                    Condition::Label("backend".into()),
                ],
            },
            MergeRule {
                name: "Dependency updates".into(),
                mode: Mode::Automatic,
                merge_method: Method::Squash,
                approvals: 0,
                conditions: vec![Condition::Author(Authors::List(vec!["renovate[bot]".into()]))],
            },
        ],
    }
}

/// The viewer's personal merge rule.
fn personal_rule() -> MergeRule {
    MergeRule {
        name: "Read it myself".into(),
        mode: Mode::Ask,
        merge_method: Method::Squash,
        approvals: 0,
        conditions: vec![Condition::AllFilesReviewed, Condition::NoUnpublishedComments],
    }
}

/// Each demo pull request's merge facts: one ready, one short of an approval, one waiting for CI, one a draft.
fn snapshots(s: &State) -> Vec<(u32, Snapshot)> {
    let Some(live) = &s.github.live else { return Vec::new() };
    live.prs
        .iter()
        .enumerate()
        .map(|(i, p)| {
            let mut snap = Snapshot {
                author: p.author.clone(),
                base: p.base.clone(),
                head_ref: p.head_ref.clone(),
                head: p.head_sha.clone(),
                labels: p.labels.clone(),
                mergeable: Mergeable::Clean,
                unresolved_threads: Some(0),
                files: Some(Vec::new()),
                ..Snapshot::default()
            };
            let approve = |who: &str, head: &str| Review {
                author: who.into(),
                state: ReviewState::Approved,
                commit: head.into(),
                body: String::new(),
                can_write: true,
                submitted_at: 0,
            };
            match i {
                0 => snap.reviews = vec![approve("sam", &p.head_sha)],
                2 => {
                    snap.checks = vec![CommitCheck {
                        name: "ci / test".into(),
                        kind: CheckKind::Run,
                        state: CheckState::Pending,
                        required: true,
                        commit: p.head_sha.clone(),
                        poster: None,
                        description: String::new(),
                        summary: String::new(),
                        updated_at: 0,
                        suite: String::new(),
                    }];
                    snap.labels = vec!["backend".into()];
                    snap.reviews = vec![approve("priya", &p.head_sha)];
                }
                3 => {
                    snap.state = PrState::Draft;
                    snap.mergeable = Mergeable::Draft;
                }
                _ => {}
            }
            (p.number, snap)
        })
        .collect()
}

/// The merge queue as read: the shared file (a comment above Slice's layout, as people write it by hand) and every
/// pull request judged.
fn merge_queue(s: &mut State, file: MergeRules) {
    let yaml = format!(
        "# Shared merge rules. Slice and the merge App both read this file.\n{}",
        rules::to_yaml(&file).expect("the scene's rules write out")
    );
    let file = RulesFile::Rules(file);
    let personal = merge_queue::personal(s);
    // Shared rules use the repository's review settings (built in without a file, as the queue and the App do);
    // personal rules this device's fallback.
    let shared = merge_queue::queue(s)
        .and_then(|q| q.settings.clone())
        .unwrap_or(rules::SettingsFile::Missing);
    let mine = merge_queue::review_settings(s);
    let entries = snapshots(s)
        .into_iter()
        .map(|(number, snap)| merge_queue::Entry {
            number,
            decision: rules::decide_with_personal_settings(&file, &shared, &mine, &personal, &snap),
            snap,
        })
        .collect();
    let Some(live) = s.github.live.as_mut() else { return };
    live.merge.file = Some(file);
    live.merge.read = Some(RulesRead {
        branch: "main".into(),
        yaml: Some(yaml),
        blob: Some("5b1f0c2e9a".into()),
    });
    live.merge.entries = entries;
}

/// Answers GitHub's branch protection check and the save with these instead of calling GitHub.
pub fn scene_merge_github(s: &mut State, protected: Result<bool, String>, save: Result<Saved, String>) {
    ui_mut(s).merge.canned = Some(Canned { protected, save });
}

/// The page with shared rules from the file, a personal rule, and the automations below.
pub fn scene_merge_list(s: &mut State) {
    scene_list(s);
    let mut stored = engine::rules(s).clone();
    stored.merge = vec![personal_rule()];
    let _ = engine::save_rules(s, stored);
    merge_queue(s, shared_rules());
    scene_merge_github(
        s,
        Ok(false),
        Ok(Saved::Opened {
            number: 1490,
            url: "https://github.com/acme/slice/pull/1490".into(),
        }),
    );
}

/// The editor open on a shared Ask me rule: its settings, the locked floor, its conditions and the preview.
pub fn scene_merge_editor(s: &mut State) {
    scene_merge_list(s);
    super::merge::open(s, Some((Scope::Shared, 0)));
}

/// A shared rule that needs a door status while no automation here posts one: the gold callout in the editor.
pub fn scene_merge_warning(s: &mut State) {
    scene_merge_list(s);
    let mut stored = engine::rules(s).clone();
    stored.rules.retain(|r| !r.actions.contains(&Action::PublishDoor));
    let _ = engine::save_rules(s, stored);
    let mut file = shared_rules();
    file.rules[0].conditions.push(Condition::TwoWayDoorsOnly);
    merge_queue(s, file);
    super::merge::open(s, Some((Scope::Shared, 0)));
}

/// A new merge rule named "Draft rule", saved `personal`ly or shared, holding `conditions`.
#[cfg(test)]
pub fn scene_merge_draft(s: &mut State, personal: bool, conditions: Vec<Condition>) {
    scene_merge_list(s);
    super::merge::open(s, None);
    let ui = ui_mut(s);
    if let Some(ed) = ui.editor.as_mut() {
        let mut fresh = super::editor::Editor::new(
            Rule {
                name: "Draft rule".into(),
                conditions,
                ..ed.draft.clone()
            },
            true,
        );
        fresh.merge = ed.merge.clone().map(|mut m| {
            m.scope = if personal { Scope::Personal } else { Scope::Shared };
            m
        });
        *ed = fresh;
    }
}

/// The shared save dialog: the first rule now needs two approvals, as a diff of the whole file.
pub fn scene_merge_save(s: &mut State) {
    scene_merge_editor(s);
    super::merge::set(s, |m| m.approvals = 2);
    let mut tx = rune::Tx::default();
    super::merge::save(s, &mut tx);
}

// ---------------------------------------------------------------------------
// Review settings (`.github/slice-review.yml`)

/// The review settings the scenes read: two sensitive globs, a Jev skip and greptile's template.
fn review_settings() -> ReviewSettings {
    ReviewSettings {
        sensitive: vec![
            "**/auth/**".into(),
            "billing/**".into(),
            "migrations/**".into(),
        ],
        jev_skip: vec!["vendor/**".into()],
        bots: vec![BotTemplate {
            login: "greptile-apps[bot]".into(),
            find: "Confidence score: {n}/5".into(),
        }],
    }
}

/// The review settings file as the queue read it: `yaml` (`None`: there is none), and the verdicts judged again.
fn review_file(s: &mut State, yaml: Option<&str>) {
    let file = merge_queue::parse_settings(yaml);
    let Some(live) = s.github.live.as_mut() else {
        return;
    };
    live.merge.settings = Some(file);
    live.merge.settings_read = Some(RulesRead {
        branch: "main".into(),
        yaml: yaml.map(str::to_owned),
        blob: yaml.map(|_| "7c3e91ab40".into()),
    });
    merge_queue::recompute(s);
}

/// Recent posts by greptile on four pull requests: three scores and one post without one.
fn bot_posts(s: &mut State) {
    let post = |pr: u32, text: &str, at: i64| BotPost {
        pr,
        author: "greptile-apps[bot]".into(),
        text: text.into(),
        at,
    };
    ui_mut(s).bots.posts = Some(vec![
        // Re-reviewed after a push: the last score in the post is the one merge rules read (4).
        post(
            1482,
            "Previous confidence score: 2/5\n\n**Confidence score: 4/5**\n\nSafe to merge after the nit.",
            400,
        ),
        post(
            1479,
            "Confidence score: 2 / 5. The retry loop never backs off.",
            300,
        ),
        // Newer than its scored post: the merge rules still read 2 there.
        post(1479, "Reviewed 1 new commit. No new comments.", 350),
        post(1475, "Greptile is reviewing this pull request…", 200),
        post(1471, "### Summary\nConfidence score: **5/5**", 100),
    ]);
}

/// The page with the repository's review settings under the merge rules.
pub fn scene_review(s: &mut State) {
    scene_merge_list(s);
    let yaml = rules::settings_to_yaml(&review_settings()).expect("the scene's settings write out");
    review_file(s, Some(&yaml));
}

/// No review settings file: Slice says it uses this device's sensitive paths and offers to create the file.
pub fn scene_review_missing(s: &mut State) {
    scene_merge_list(s);
    review_file(s, None);
}

/// A review settings file Slice can't read: its line, and no editing until it is fixed on GitHub.
pub fn scene_review_broken(s: &mut State) {
    scene_merge_list(s);
    review_file(
        s,
        Some(
            "risk:\n  sensitive: [\"**/auth/**\"]\nbots:\n  \"greptile-apps[bot]\": { find: \"Confidence score\" }\n",
        ),
    );
}

/// The editor open, greptile's template tried on its recent posts and a second bot being added.
pub fn scene_review_editor(s: &mut State) {
    scene_review(s);
    bot_posts(s);
    let mut tx = rune::Tx::default();
    super::review::edit(s, &mut tx);
    super::review::scene_change(s, "coderabbitai[bot]", "", None);
}

/// Saving the edited settings: the diff of `.github/slice-review.yml`.
pub fn scene_review_save(s: &mut State) {
    scene_review(s);
    bot_posts(s);
    let mut tx = rune::Tx::default();
    super::review::edit(s, &mut tx);
    super::review::scene_change(s, "coderabbitai[bot]", "Score: {n}/10", Some("payments/**"));
    super::review::save(s);
}

/// The file changed on GitHub after the review settings editor opened: the save dialog says so and offers Reload.
pub fn scene_review_conflict(s: &mut State) {
    scene_review(s);
    bot_posts(s);
    let mut tx = rune::Tx::default();
    super::review::edit(s, &mut tx);
    super::review::scene_change(s, "coderabbitai[bot]", "Score: {n}/10", Some("payments/**"));
    // A teammate's commit, read by the queue while the editor stayed open.
    if let Some(read) = s.github.live.as_mut().and_then(|l| l.merge.settings_read.as_mut()) {
        read.blob = Some("d41c07be2f".into());
    }
    super::review::save(s);
}

/// The shared rules file changed on GitHub after the merge rule editor opened: the save dialog says so and offers
/// Reload.
pub fn scene_merge_conflict(s: &mut State) {
    scene_merge_editor(s);
    super::merge::set(s, |m| m.approvals = 2);
    if let Some(read) = s.github.live.as_mut().and_then(|l| l.merge.read.as_mut()) {
        read.blob = Some("e8a1f4c370".into());
    }
    let mut tx = rune::Tx::default();
    super::merge::save(s, &mut tx);
}

/// A merge rule reading greptile's score while the review settings have no template for it.
pub fn scene_merge_bot_template(s: &mut State) {
    scene_review_missing(s);
    let mut file = shared_rules();
    file.rules[0]
        .conditions
        .push(Condition::BotScore(rules::BotScore {
            from: "greptile-apps[bot]".into(),
            at_least: rules::Score(4.0),
        }));
    merge_queue(s, file);
    bot_posts(s);
    super::merge::open(s, Some((Scope::Shared, 0)));
}

/// The same merge rule while the review settings file is broken: the row says Slice can't read the file.
pub fn scene_merge_bot_template_broken(s: &mut State) {
    scene_merge_bot_template(s);
    review_file(
        s,
        Some("bots:\n  \"greptile-apps[bot]\": { find: \"Confidence score\" }\n"),
    );
}
