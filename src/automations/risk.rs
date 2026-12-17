//! The risk tier of a change, computed with no AI, and the glob matching rules use for paths and branches.

use super::Changed;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Tier {
    Trivial,
    Lite,
    Full,
}

/// Sensitive-path globs a repository starts with.
pub const SENSITIVE: [&str; 4] = ["**/auth/**", "**/crypto/**", "**/security/**", "**/*secret*"];

pub fn defaults() -> Vec<String> {
    SENSITIVE.iter().map(|s| s.to_string()).collect()
}

/// Noise files (`guide::noise::noise`) left out of every count. Full: more than 50 files, or any file matches a
/// `sensitive` glob. Trivial: 10 or fewer lines and 20 or fewer files. Lite: 100 or fewer lines and 20 or fewer
/// files. Full otherwise.
pub fn tier(files: &[Changed], sensitive: &[String]) -> Tier {
    let _ = (files, sensitive);
    todo!("lane model")
}

/// Whether `path` matches `pattern`. `*` matches within one path segment, `?` one character, `**/` zero or more
/// whole segments, a trailing `/**` everything below. Case-sensitive, like Git paths.
pub fn glob(pattern: &str, path: &str) -> bool {
    let _ = (pattern, path);
    todo!("lane model")
}

impl Tier {
    pub fn label(self) -> &'static str {
        match self {
            Self::Trivial => "Trivial",
            Self::Lite => "Lite",
            Self::Full => "Full",
        }
    }
}
