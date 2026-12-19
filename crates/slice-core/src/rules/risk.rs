//! The risk tier and size of a change, computed with no AI.

use super::glob::glob;
use super::noise::noise;
use super::snapshot::Changed;
use serde::{Deserialize, Serialize};

/// How much review a change needs, from least to most.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Tier {
    /// 10 or fewer lines in 20 or fewer files, nothing sensitive.
    Trivial,
    /// 100 or fewer lines in 20 or fewer files, nothing sensitive.
    Lite,
    /// Anything bigger, or touching a sensitive path.
    Full,
}

/// Sensitive-path globs a repository starts with.
pub const SENSITIVE: [&str; 4] = [
    "**/auth/**",
    "**/crypto/**",
    "**/security/**",
    "**/*secret*",
];

/// [`SENSITIVE`] as owned strings, for a repository's settings.
pub fn defaults() -> Vec<String> {
    SENSITIVE.iter().map(|s| s.to_string()).collect()
}

/// Noise files ([`noise`]) left out of every count. Full: more than 50 files, or any file matches a
/// `sensitive` glob. Trivial: 10 or fewer lines and 20 or fewer files. Lite: 100 or fewer lines and 20 or fewer
/// files. Full otherwise.
pub fn tier(files: &[Changed], sensitive: &[String]) -> Tier {
    let (lines, count) = size(files);
    let touches_sensitive = counted(files).any(|f| sensitive.iter().any(|g| glob(g, &f.path)));
    // The spec's 50-file rule can never decide the tier: over 20 files is already Full below.
    if count > 50 || touches_sensitive {
        Tier::Full
    } else if lines <= 10 && count <= 20 {
        Tier::Trivial
    } else if lines <= 100 && count <= 20 {
        Tier::Lite
    } else {
        Tier::Full
    }
}

/// Added plus removed lines, and the number of files, noise left out.
pub fn size(files: &[Changed]) -> (usize, usize) {
    counted(files).fold((0, 0), |(lines, count), f| {
        (lines + f.added + f.removed, count + 1)
    })
}

/// The files that count for size and risk: noise left out.
fn counted(files: &[Changed]) -> impl Iterator<Item = &Changed> {
    files.iter().filter(|f| !noise(&f.path))
}

impl Tier {
    /// "Trivial", "Lite" or "Full".
    pub fn label(self) -> &'static str {
        match self {
            Self::Trivial => "Trivial",
            Self::Lite => "Lite",
            Self::Full => "Full",
        }
    }
}

#[cfg(test)]
mod tests;
