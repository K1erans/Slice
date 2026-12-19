//! Merge rules and Automations conditions: which pull requests a rule applies to, and its verdict on each.
//!
//! Pure: no I/O, no clock, no processes. Callers read GitHub and fill a [`Snapshot`]; the same rules and the same
//! snapshot give the same verdict in Slice and in the merge App.
//!
//! The interface:
//!
//! - [`parse`] reads `.github/slice-merge.yml` into [`MergeRules`], or a [`ParseError`] naming its line.
//! - [`decide`] gives a pull request's [`Decision`]: the shared verdict (Ready, Waiting or Blocked, with a [`Reason`]
//!   per unmet condition), the shared rules that don't apply and why, and the viewer's own steps from personal rules.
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
//! use slice_core::rules::{self, ParseOptions, RulesFile, Snapshot};
//!
//! let yaml = "version: 1\nrules: []\n"; // .github/slice-merge.yml on the default branch
//! let file = match rules::parse(yaml, ParseOptions::default()) {
//!     Ok(rules) => RulesFile::Rules(rules),
//!     Err(error) => RulesFile::Broken(error),
//! };
//! let snap = Snapshot { head: "4f2a…".into(), ..Snapshot::default() }; // filled from the PR's GitHub reads
//! let decision = rules::decide(&file, &[], &snap);
//! if let Some(outcome) = &decision.shared {
//!     for reason in outcome.verdict.reasons() {
//!         println!("{}", reason.text); // the `Slice merge` check run's lines
//!     }
//! }
//! ```
//!
//! Slice, for its queue, passes the viewer's personal rules too and shows their steps as the viewer's own:
//!
//! ```
//! use slice_core::rules::{self, RulesFile, Snapshot, Viewer};
//!
//! # let file = RulesFile::Missing;
//! let snap = Snapshot {
//!     viewer: Some(Viewer { login: "kk".into(), unread_files: Some(3), unpublished_comments: Some(0) }),
//!     ..Snapshot::default()
//! };
//! let decision = rules::decide(&file, &[/* personal MergeRules */], &snap);
//! for step in &decision.steps {
//!     println!("{}: {:?}", step.rule, step.verdict);
//! }
//! ```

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
mod snapshot;
mod verdict;
mod words;

pub use checks::DOOR_STATUS;
pub use condition::{
    Authors, BotScore, Check, Condition, Ctx, Id, JevStatement, Mode, Score, check,
};
pub use decide::{Applies, Decision, Outcome, RuleRef, RulesFile, Skip, Step, decide, evaluate};
pub use doors::DoorKind;
pub use file::{MergeRule, MergeRules, Method, ParseError, ParseOptions, VERSION, parse, to_yaml};
pub use risk::Tier;
pub use snapshot::{
    Changed, CheckKind, CheckState, ChunkScore, Comment, CommitCheck, JevResult, JevState,
    Mergeable, Poster, PrState, Review, ReviewDecision, ReviewState, Snapshot, Viewer,
};
pub use verdict::{Reason, Severity, Verdict};
