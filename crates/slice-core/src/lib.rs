//! Slice's Git layer: reads a checkout into a snapshot and applies actions to it.
//! It has no UI, so the same code runs in the app and in `slice-server` on another host.
pub mod actions;
pub mod api_bot;
mod command;
pub mod context;
pub mod exec;
pub mod find;
pub mod fingerprint;
#[cfg(any(test, feature = "fixture"))]
pub mod fixture;
pub mod harness;
pub mod inbox;
pub mod job;
pub mod merge_app;
pub mod protocol;
pub mod read;
pub mod rules;
mod types;
pub mod wiki;
pub mod worktree;

pub use command::{git, run};
pub use types::*;
