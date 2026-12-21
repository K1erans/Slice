//! The risk tier and size of a change, computed with no AI.

use super::glob::glob_ignoring_case;
use super::noise::lock_file;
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

/// Lock files ([`lock_file`]) left out of every count; minified, bundled and source-map files count like any other
/// file, since they can hold any code. Full: more than 50 files, or any file, lock files included, matches a
/// `sensitive` glob (ignoring case). Trivial: 10 or fewer lines and 20 or fewer files. Lite: 100 or fewer lines and 20
/// or fewer files. Full otherwise.
pub fn tier(files: &[Changed], sensitive: &[String]) -> Tier {
    tier_with_renames(files, &[], sensitive)
}

/// [`tier`], with the old paths of renamed files (`moved_from`) also checked against `sensitive`: moving a file out
/// of `src/auth/` is still a change to it.
pub fn tier_with_renames(files: &[Changed], moved_from: &[String], sensitive: &[String]) -> Tier {
    let (lines, count) = size(files);
    let touches_sensitive = files
        .iter()
        .map(|f| f.path.as_str())
        .chain(moved_from.iter().map(String::as_str))
        .any(|path| sensitive.iter().any(|g| glob_ignoring_case(g, path)));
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

/// Added plus removed lines, and the number of files, lock files left out.
pub fn size(files: &[Changed]) -> (usize, usize) {
    counted(files).fold((0, 0), |(lines, count), f| {
        (lines + f.added + f.removed, count + 1)
    })
}

/// The files that count for size: all but lock files.
fn counted(files: &[Changed]) -> impl Iterator<Item = &Changed> {
    files.iter().filter(|f| !lock_file(&f.path))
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
