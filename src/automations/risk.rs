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
///
/// Dynamic programming over (pattern segment, path segment), from the end: `ok[i][j]` is whether `pattern[i..]`
/// matches `path[j..]`. Polynomial however many `**` a pattern stacks; a hostile glob must not freeze the UI.
fn segments(pattern: &[&str], path: &[&str]) -> bool {
    let (p, n) = (pattern.len(), path.len());
    let mut ok = vec![vec![false; n + 1]; p + 1];
    ok[p][n] = true;
    for i in (0..p).rev() {
        for j in (0..=n).rev() {
            ok[i][j] = match pattern[i] {
                "**" if i == p - 1 => j < n,
                "**" => ok[i + 1][j] || (j < n && ok[i][j + 1]),
                one => j < n && ok[i + 1][j + 1] && segment(one, path[j]),
            };
        }
    }
    ok[0][0]
}

/// One segment: `*` any run of characters, `?` exactly one. The greedy two-pointer match: on a mismatch, the last
/// `*` takes one more character and matching resumes after it. At most pattern × name steps.
fn segment(pattern: &str, name: &str) -> bool {
    let pattern: Vec<char> = pattern.chars().collect();
    let name: Vec<char> = name.chars().collect();
    let (mut p, mut n) = (0, 0);
    // The last `*` seen and the name position it was tried at.
    let mut star: Option<(usize, usize)> = None;
    while n < name.len() {
        if p < pattern.len() && pattern[p] == '*' {
            star = Some((p, n));
            p += 1;
        } else if p < pattern.len() && (pattern[p] == '?' || pattern[p] == name[n]) {
            p += 1;
            n += 1;
        } else if let Some((sp, sn)) = star {
            star = Some((sp, sn + 1));
            p = sp + 1;
            n = sn + 1;
        } else {
            return false;
        }
    }
    pattern[p..].iter().all(|&c| c == '*')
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
