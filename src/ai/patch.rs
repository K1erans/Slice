//! The new side of a patch, line by line: what a finding, stop or change may point at.
use std::collections::{BTreeMap, HashMap};

use crate::state::FileDiff;

/// The longest span a finding may cover.
const MAX_SPAN: u32 = 400;

/// Each file's new-side lines that appear in its hunks (added and context), by line number.
pub(super) struct Lines {
    files: HashMap<String, BTreeMap<u32, String>>,
}

impl Lines {
    /// `files` less `skipped`. A file listed twice (staged and unstaged) keeps its first reading of a line.
    pub fn new(files: &[FileDiff], skipped: &[String]) -> Lines {
        let mut out: HashMap<String, BTreeMap<u32, String>> = HashMap::new();
        for file in files.iter().filter(|f| !skipped.contains(&f.path)) {
            let lines = out.entry(file.path.clone()).or_default();
            for (n, text) in new_side(&file.unified) {
                lines.entry(n).or_insert(text);
            }
        }
        Lines { files: out }
    }

    /// The changed path `raw` names: verbatim, or once trimmed of whitespace, `./` and a diff's `b/`.
    pub fn path(&self, raw: &str) -> Option<String> {
        let raw = raw.trim();
        [
            Some(raw),
            raw.strip_prefix("./"),
            raw.strip_prefix("b/"),
            raw.strip_prefix('/'),
        ]
        .into_iter()
        .flatten()
        .find(|p| self.files.contains_key(*p))
        .map(str::to_owned)
    }

    /// The code at `start..=end` of `file`, when every one of those lines is in the patch.
    pub fn span(&self, file: &str, start: u32, end: u32) -> Option<String> {
        if start == 0 || end < start || end - start >= MAX_SPAN {
            return None;
        }
        let lines = self.files.get(file)?;
        let mut out: Vec<&str> = Vec::new();
        for n in start..=end {
            out.push(lines.get(&n)?);
        }
        Some(out.join("\n"))
    }

    /// Where `anchor` (lines of code) is in `file` now: still at `was` when those lines read the same, else the one
    /// run of patch lines that does. `None` when no run does, or more than one does (it can't say which).
    pub fn find(&self, file: &str, anchor: &str, was: (u32, u32)) -> Option<(u32, u32)> {
        if anchor.is_empty() {
            return None;
        }
        if self.span(file, was.0, was.1).as_deref() == Some(anchor) {
            return Some(was);
        }
        let want: Vec<&str> = anchor.split('\n').collect();
        let lines = self.files.get(file)?;
        let len = want.len() as u32;
        let mut runs = lines.keys().filter(|&&start| {
            want.iter()
                .enumerate()
                .all(|(i, w)| lines.get(&(start + i as u32)).is_some_and(|l| l == w))
        });
        match (runs.next(), runs.next()) {
            (Some(&start), None) => Some((start, start + len - 1)),
            _ => None,
        }
    }
}

/// The new-side lines of a unified diff's hunks, numbered.
fn new_side(unified: &str) -> Vec<(u32, String)> {
    let mut out = Vec::new();
    let mut at: Option<u32> = None;
    for line in unified.lines() {
        if line.starts_with("@@") {
            at = hunk_start(line);
            continue;
        }
        let Some(n) = at else {
            continue;
        };
        match line.chars().next() {
            Some(' ' | '+') => {
                out.push((n, line[1..].to_owned()));
                at = Some(n + 1);
            }
            // Some tools drop the space of an empty context line.
            None => {
                out.push((n, String::new()));
                at = Some(n + 1);
            }
            Some('-' | '\\') => {}
            // The next file's header.
            Some(_) => at = None,
        }
    }
    out
}

/// `@@ -a,b +c,d @@` → c.
fn hunk_start(header: &str) -> Option<u32> {
    let new = header.split_whitespace().find(|w| w.starts_with('+'))?;
    new[1..].split(',').next()?.parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hunks_number_the_new_side() {
        let file = FileDiff::new(
            "a.rs",
            "diff --git a/a.rs b/a.rs\n--- a/a.rs\n+++ b/a.rs\n@@ -1,3 +1,3 @@\n one\n-two\n+TWO\n three\n@@ -10,2 +10,3 @@\n ten\n+new\n\n",
        );
        let lines = Lines::new(&[file], &[]);
        assert_eq!(lines.span("a.rs", 1, 3).as_deref(), Some("one\nTWO\nthree"));
        assert_eq!(lines.span("a.rs", 10, 12).as_deref(), Some("ten\nnew\n"));
        assert_eq!(lines.span("a.rs", 3, 10), None, "the gap between hunks");
        assert_eq!(lines.span("a.rs", 0, 1), None);
        assert_eq!(lines.span("a.rs", 2, 1), None);
        assert_eq!(lines.find("a.rs", "TWO\nthree", (1, 2)), Some((2, 3)));
        assert_eq!(lines.find("a.rs", "gone", (1, 1)), None);
        assert_eq!(lines.path(" ./a.rs "), Some("a.rs".into()));
        assert_eq!(lines.path("b/a.rs"), Some("a.rs".into()));
        assert_eq!(lines.path("c.rs"), None);
    }
}
