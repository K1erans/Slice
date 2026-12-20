//! The risk tier of a change, computed with no AI, and the glob matching rules use for paths and branches. Both live
//! in `slice_core::rules`.

#[cfg(test)]
use slice_core::rules::glob::glob;
pub use slice_core::rules::risk::{Tier, defaults, tier};

#[cfg(test)]
mod tests;
