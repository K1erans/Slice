//! The risk tier of a change, computed with no AI, and the glob matching rules use for paths and branches.

use super::Changed;
use crate::guide::noise::noise;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Tier {
    Trivial,
    Lite,
    Full,
}

/// Sensitive-path globs a repository starts with.
pub const SENSITIVE: [&str; 4] = [
    "**/auth/**",
    "**/crypto/**",
    "**/security/**",
    "**/*secret*",
];

pub fn defaults() -> Vec<String> {
    SENSITIVE.iter().map(|s| s.to_string()).collect()
}

/// Noise files (`guide::noise::noise`) left out of every count. Full: more than 50 files, or any file matches a
/// `sensitive` glob. Trivial: 10 or fewer lines and 20 or fewer files. Lite: 100 or fewer lines and 20 or fewer
/// files. Full otherwise.
pub fn tier(files: &[Changed], sensitive: &[String]) -> Tier {
    let (lines, count) = size(files);
    let touches_sensitive = counted(files).any(|f| sensitive.iter().any(|g| glob(g, &f.path)));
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

/// Whether `path` matches `pattern`. `*` matches within one path segment, `?` one character, `**/` zero or more
/// whole segments, a trailing `/**` everything below. Case-sensitive, like Git paths.
///
/// The pattern is trimmed first (a stray space typed in the editor never makes a rule silently miss), and an empty
/// pattern matches nothing.
pub fn glob(pattern: &str, path: &str) -> bool {
    let pattern = pattern.trim();
    if pattern.is_empty() {
        return false;
    }
    let pattern: Vec<&str> = pattern.split('/').collect();
    let path: Vec<&str> = path.split('/').collect();
    segments(&pattern, &path)
}

/// Whole segments against whole segments. `**` takes zero or more of them, except last, where it takes at least
/// one (what is below a folder, not the folder itself); a pattern that is only `**` takes everything.
fn segments(pattern: &[&str], path: &[&str]) -> bool {
    match pattern.split_first() {
        None => path.is_empty(),
        Some((&"**", [])) => !path.is_empty(),
        Some((&"**", rest)) => (0..=path.len()).any(|skip| segments(rest, &path[skip..])),
        Some((first, rest)) => match path.split_first() {
            Some((name, below)) => {
                let chars = |s: &str| s.chars().collect::<Vec<char>>();
                segment(&chars(first), &chars(name)) && segments(rest, below)
            }
            None => false,
        },
    }
}

/// One segment: `*` any run of characters, `?` exactly one.
fn segment(pattern: &[char], name: &[char]) -> bool {
    match pattern.split_first() {
        None => name.is_empty(),
        Some(('*', rest)) => (0..=name.len()).any(|skip| segment(rest, &name[skip..])),
        Some((c, rest)) => match name.split_first() {
            Some((n, after)) => (*c == '?' || c == n) && segment(rest, after),
            None => false,
        },
    }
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

#[cfg(test)]
mod tests;
