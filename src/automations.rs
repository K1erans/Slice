//! Automations: per-repository When / If / Then rules that start AI jobs on connected pull requests.
//!
//! A rule is data. Whether it fires is decided with no AI: [`eval::evaluate`] reads the pull request's facts,
//! [`events::events`] compares the inbox with the last state seen for the repository, and the [`engine`] starts
//! at most one run per rule, pull request and head commit, even across restarts.

pub mod engine;
pub mod eval;
pub mod events;
pub mod risk;
pub mod store;
pub mod work;

/// One changed file with its line counts, as counted for size and risk.
pub use crate::guide::send::Changed;
use serde::{Deserialize, Serialize};
use slice_core::harness::Harness;
/// A rule's conditions: Automations' own eleven keep their saved form, so `rules.json` files still load.
pub use slice_core::rules::{Authors, Condition};

/// One automation: When `when` happens to a pull request, If every condition holds, Then run `actions` in order.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rule {
    /// Stable across renames; part of the dedupe key.
    pub id: String,
    pub name: String,
    /// New rules start off.
    pub enabled: bool,
    pub when: Event,
    /// All must hold. Empty: every pull request the event happens to.
    pub conditions: Vec<Condition>,
    /// Run in order. A job action finishes before the next action starts.
    pub actions: Vec<Action>,
}

/// What happened to a pull request between two inbox refreshes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Event {
    /// A pull request appeared in the inbox.
    Opened,
    /// Its head commit changed.
    Pushed,
    /// The viewer's review was requested.
    ReviewRequested,
    /// A draft was marked ready for review.
    ReadyForReview,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Action {
    /// Start an AI job. `engine` `None`: the preferred harness with its saved model and effort.
    Run { job: Job, engine: Option<Engine> },
    /// Send the findings of this rule's last review (AI review or Custom review) for this head to a connector.
    SendFindings { connector: String },
    /// Publish the assessed door of this head as a GitHub commit status: context "Slice / door", state success,
    /// description "One-way door" or "Two-way door".
    PublishDoor,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Job {
    Guide,
    AiReview,
    CustomReview,
}

/// A harness with an explicit model and effort. `None` fields take the saved Guided review choice.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Engine {
    pub harness: Harness,
    pub model: Option<String>,
    pub effort: Option<String>,
}

impl Job {
    pub fn name(self) -> &'static str {
        match self {
            Self::Guide => "Guided review",
            Self::AiReview => "AI review",
            Self::CustomReview => "Custom review",
        }
    }
}

impl Event {
    pub const ALL: [Event; 4] = [
        Self::Opened,
        Self::Pushed,
        Self::ReviewRequested,
        Self::ReadyForReview,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Opened => "Pull request opened",
            Self::Pushed => "New commits",
            Self::ReviewRequested => "My review requested",
            Self::ReadyForReview => "Marked ready for review",
        }
    }
}
