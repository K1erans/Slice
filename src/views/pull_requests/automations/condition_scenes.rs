//! Headless scenes and test hooks for the rule editor's conditions (AM-17): every merge condition's row, and the bot
//! score row with its live test against recent bot posts. Scenes can't read GitHub, so the bot posts are injected.

use slice_core::rules::{BotScore, Bound, JevStatement, Mode, Score};

use super::editor::Editor;
use super::merge::{Scope, Settings};
use super::{Sample, ui_mut};
use crate::automations::eval::{Need, Verdict};
use crate::automations::{Condition, store};
use crate::github::BotPost;
use crate::state::State;

/// What the editor's draft is, for tests.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Draft {
    #[cfg(test)]
    Automation,
    /// A rule in the shared file, in this mode.
    Shared(Mode),
    /// A personal rule (always Ask me).
    Personal,
}

/// Opens the editor on a new draft of kind `draft` holding `conditions`, over the scenes' connected inbox.
pub fn open(s: &mut State, draft: Draft, conditions: Vec<Condition>) {
    super::scene_list(s);
    let mut rule = store::new_rule("Small backend changes");
    rule.conditions = conditions;
    let mut ed = Editor::new(rule, true);
    let settings = |scope, mode| Settings {
        scope,
        mode,
        method: slice_core::rules::Method::Squash,
        approvals: 1,
        was: None,
        base: None,
    };
    ed.merge = match draft {
        #[cfg(test)]
        Draft::Automation => None,
        Draft::Shared(mode) => Some(settings(Scope::Shared, mode)),
        Draft::Personal => Some(settings(Scope::Personal, Mode::Ask)),
    };
    let ui = ui_mut(s);
    ui.editor = Some(ed);
    ui.sample = None;
}

/// The draft's conditions as they stand.
#[cfg(test)]
pub fn conditions(s: &State) -> Vec<Condition> {
    super::ui(s)
        .editor
        .as_ref()
        .map(|ed| ed.draft.conditions.clone())
        .unwrap_or_default()
}

/// The draft's conditions in a few words, as the rule list's summary reads them.
#[cfg(test)]
pub fn summary(s: &State) -> String {
    conditions(s)
        .iter()
        .map(super::describe::condition)
        .collect::<Vec<_>>()
        .join(", ")
}

/// Sets the page's recent bot posts as if the read had answered.
pub fn bot_posts(s: &mut State, posts: Vec<BotPost>) {
    let bots = &mut ui_mut(s).bots;
    bots.posts = Some(posts);
    bots.error = None;
}

/// Sets the page's recent bot posts read as failed.
#[cfg(test)]
pub fn bot_error(s: &mut State, error: &str) {
    let bots = &mut ui_mut(s).bots;
    bots.posts = None;
    bots.error = Some(error.to_owned());
}

fn bot() -> BotScore {
    BotScore {
        from: "greptile-apps[bot]".into(),
        at_least: Score(4.0),
    }
}

/// Posts by two bots on four recent pull requests: Greptile scored three, and its newest on #1471 has no score.
pub fn sample_posts() -> Vec<BotPost> {
    let post = |pr, author: &str, text: &str, at| BotPost {
        pr,
        author: author.into(),
        text: text.into(),
        at,
    };
    vec![
        post(
            1482,
            "greptile-apps[bot]",
            "## Greptile Summary\n\n**Confidence score: 4/5**\n\nSafe to merge after the nit.",
            1_766_100_000,
        ),
        post(
            1479,
            "greptile-apps[bot]",
            "Confidence Score: 2 / 5 — the migration drops a column.",
            1_766_090_000,
        ),
        post(
            1479,
            "coderabbitai[bot]",
            "Walkthrough: the migration drops a column.",
            1_766_080_000,
        ),
        post(
            1475,
            "greptile-apps[bot]",
            "Confidence score: 5/5",
            1_766_070_000,
        ),
        post(
            1471,
            "greptile-apps[bot]",
            "Reviewing… I'll post a summary when done.",
            1_766_060_000,
        ),
    ]
}

/// One of each merge condition, with values in every field.
pub fn every_condition() -> Vec<Condition> {
    vec![
        Condition::LabelAbsent("wip".into()),
        Condition::OnlyTouches(vec!["docs/**".into(), "migrations".into()]),
        Condition::NeverTouches(vec!["src/payments/**".into()]),
        Condition::FilesAtMost(10),
        Condition::ApprovedBy(vec!["sam".into(), "kim".into()]),
        Condition::NoUnresolvedThreads,
        Condition::ChecksPassed(vec!["test".into(), "lint".into()]),
        Condition::TwoWayDoorsOnly,
        Condition::DeclaredDoorMatches,
        Condition::BotScore(bot()),
        Condition::Jev(vec![JevStatement {
            statement: "Makes no network calls".into(),
            bound: Bound::AtLeast(Score(0.8)),
        }]),
        Condition::AllFilesReviewed,
        Condition::NoUnpublishedComments,
    ]
}

/// Every merge condition's row, in a personal Ask me rule (the only kind that can hold them all).
pub fn scene_conditions(s: &mut State) {
    open(s, Draft::Personal, every_condition());
    bot_posts(s, sample_posts());
    fixed_preview(s);
}

/// The rows below the fold of [`scene_conditions`]: checks, doors, Jev and the viewer's own review state.
pub fn scene_conditions_review(s: &mut State) {
    open(
        s,
        Draft::Personal,
        vec![
            Condition::ChecksPassed(vec!["test".into(), "lint".into()]),
            Condition::TwoWayDoorsOnly,
            Condition::DeclaredDoorMatches,
            jev_true_and_false(),
            Condition::AllFilesReviewed,
            Condition::NoUnpublishedComments,
        ],
    );
    fixed_preview(s);
}

/// Two Jev statements: one that should be false (at most 0.3), one that should be true (at least 0.7).
fn jev_true_and_false() -> Condition {
    Condition::Jev(vec![
        JevStatement {
            statement: "Makes network calls".into(),
            bound: Bound::AtMost(Score(0.3)),
        },
        JevStatement {
            statement: "Keeps the public API unchanged".into(),
            bound: Bound::AtLeast(Score(0.7)),
        },
    ])
}

/// The Jev row in a shared Ask me rule: each statement should be true or false, with its number beside it.
pub fn scene_conditions_jev(s: &mut State) {
    open(
        s,
        Draft::Shared(Mode::Ask),
        vec![jev_true_and_false()],
    );
    fixed_preview(s);
}

/// The bot score row alone in a shared Ask me rule, its template tried on four pull requests.
pub fn scene_bot_score(s: &mut State) {
    open(
        s,
        Draft::Shared(Mode::Ask),
        vec![
            Condition::OnlyTouches(vec!["src/**".into(), "tests/**".into()]),
            Condition::BotScore(bot()),
        ],
    );
    bot_posts(s, sample_posts());
    fixed_preview(s);
}

/// A fixed preview, so the scenes don't depend on how the merge preview evaluates.
fn fixed_preview(s: &mut State) {
    ui_mut(s).sample = Some(Sample {
        log: Vec::new(),
        preview: Some(vec![
            (
                1482,
                Verdict::Match(vec!["greptile-apps[bot] scored 4, at least 4".into()]),
            ),
            (
                1479,
                Verdict::Miss("greptile-apps[bot] scored 2, needs 4".into()),
            ),
            (1475, Verdict::Waiting(Need::Files)),
            (1471, Verdict::Miss("Changes src/payments/ledger.rs".into())),
        ]),
    });
}
