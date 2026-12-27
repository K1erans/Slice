//! Merge rules and Automations conditions: which pull requests a rule applies to, and its verdict on each.
//!
//! Pure: no I/O, no clock, no processes. Callers read GitHub and fill a [`Snapshot`]; the same rules and the same
//! snapshot give the same verdict in Slice and in the merge App.
//!
//! The interface:
//!
//! - [`parse`] reads `.github/slice-merge.yml` into [`MergeRules`], or a [`ParseError`] naming its line.
//! - [`parse_settings`] reads `.github/slice-review.yml` ([`SETTINGS_PATH`]) into [`ReviewSettings`]: how reviewers
//!   look at code (sensitive paths, what Jev skips, how each bot's score is read). The two files parse apart.
//! - [`decide`] gives a pull request's [`Decision`]: the shared verdict (Ready, Waiting or Blocked, with a [`Reason`]
//!   per unmet condition and a [`Met`] line for each thing the winning rule needs that holds), the shared rules that
//!   don't apply and why, and the viewer's own steps from personal rules.
//! - [`evaluate`] is one rule on its own; [`check`] is one condition (Automations call it through the app's adapter).
//!
//! Each rule's conditions come in two kinds. Who-and-where and what-changed conditions (author, branches, labels,
//! paths, size, risk tier) decide whether the rule applies at all. The floor, approvals and every other condition
//! judge a pull request the rule applies to: Waiting when it can still come true without anyone acting, Blocked when
//! someone has to act.
//!
//! The merge App, after each poll:
//!
//! ```
//! use slice_core::rules::{self, ParseOptions, RulesFile, SettingsFile, Snapshot};
//!
//! let yaml = "version: 1\nrules: []\n"; // .github/slice-merge.yml on the default branch
//! let file = match rules::parse(yaml, ParseOptions::default()) {
//!     Ok(rules) => RulesFile::Rules(rules),
//!     Err(error) => RulesFile::Broken(error),
//! };
//! let review: Option<&str> = None; // .github/slice-review.yml on the default branch, if there is one
//! let settings = match review.map(rules::parse_settings) {
//!     None => SettingsFile::Missing,
//!     Some(Ok(settings)) => SettingsFile::Settings(settings),
//!     Some(Err(error)) => SettingsFile::Broken(error),
//! };
//! let snap = Snapshot { head: "4f2a…".into(), ..Snapshot::default() }; // filled from the PR's GitHub reads
//! let decision = rules::decide(&file, &settings, &[], &snap);
//! if let Some(outcome) = &decision.shared {
//!     for reason in outcome.verdict.reasons() {
//!         println!("{}", reason.text); // the `Slice merge` check run's lines
//!     }
//!     for met in &outcome.met {
//!         println!("✓ {}", met.text); // what the rule needed that holds
//!     }
//! }
//! ```
//!
//! Slice, for its queue, falls back to the device's sensitive paths when the repository has no settings file, passes
//! the viewer's personal rules too and shows their steps as the viewer's own:
//!
//! ```
//! use slice_core::rules::{self, RulesFile, SettingsFile, Snapshot, Viewer};
//!
//! # let file = RulesFile::Missing;
//! let settings = SettingsFile::Missing.or_device(vec!["billing/**".into()]);
//! let snap = Snapshot {
//!     viewer: Some(Viewer { login: "kk".into(), unread_files: Some(3), unpublished_comments: Some(0) }),
//!     ..Snapshot::default()
//! };
//! let decision = rules::decide(&file, &settings, &[/* personal MergeRules */], &snap);
//! for step in &decision.steps {
//!     println!("{}: {:?}", step.rule, step.verdict);
//! }
//! ```

pub mod app_report;
pub mod bot;
mod checks;
mod condition;
mod decide;
pub mod doors;
mod file;
pub mod glob;
pub mod jev;
mod legacy;
pub mod noise;
mod paths;
mod review;
pub mod risk;
mod settings;
mod snapshot;
mod verdict;
mod words;

pub use checks::DOOR_STATUS;
pub use condition::{
    Authors, BotScore, Bound, Check, Condition, Ctx, Id, JevStatement, Mode, Score, check,
};
pub use decide::{
    Applies, Decision, Met, Outcome, RuleRef, RulesFile, Skip, Step, app_jev_statements, decide,
    decide_with_personal_settings, evaluate, rule_jev_statements,
};
pub use doors::DoorKind;
/// Reading a hand-written YAML file with errors that name their line, for the other files Slice shares.
pub(crate) mod yaml {
    pub(crate) use super::file::{
        Given, at, blank, checked_glob, given, library, needs, options_for_rules,
    };
}
pub use file::{MergeRule, MergeRules, Method, ParseError, ParseOptions, VERSION, parse, to_yaml};
pub use risk::Tier;
pub use settings::{
    BotTemplate, ReviewSettings, SETTINGS_PATH, SettingsFile, parse_settings, settings_to_yaml,
};
pub use snapshot::{
    Changed, CheckKind, CheckState, ChunkScore, Comment, CommitCheck, JevResult, JevState,
    Mergeable, Poster, PrState, Review, ReviewDecision, ReviewState, Snapshot, Viewer,
};
pub use verdict::{Reason, Severity, Verdict};
