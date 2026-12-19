//! Jev statements about the changed code (AM-12): function-sized chunks to send, their cache key, and the check
//! over the scores the caller got back. The model never calls Jev.

use super::condition::{Check, Id, JevStatement};
use super::settings::SETTINGS_PATH;
use super::snapshot::{JevState, Snapshot};
use super::verdict::{Reason, Severity};
use super::words::and_list;

#[cfg(test)]
mod tests;

/// The most lines one chunk holds. About a long function: enough for Jev to see what the code does, short enough that
/// a low score points a reviewer at one screenful. A longer block is cut into windows this size around its changes.
pub const MAX_CHUNK_LINES: usize = 120;

/// A run of lines in a file's new version.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Chunk {
    /// The file's path.
    pub path: String,
    /// First line, counted from 1.
    pub start: usize,
    /// Last line, inclusive.
    pub end: usize,
    /// Those lines, joined with `\n`.
    pub text: String,
}

impl Chunk {
    /// `path:start-end`, the name [`super::snapshot::ChunkScore::chunk`] carries.
    pub fn label(&self) -> String {
        format!("{}:{}-{}", self.path, self.start, self.end)
    }
}

/// The chunks to score for one file: each changed line range (1-based, inclusive, in the new file) widened to the
/// blank-line-separated block around it, overlapping or touching blocks merged, in file order. A block longer than
/// [`MAX_CHUNK_LINES`] is cut into windows around its changed lines; no changed line is dropped. Ranges past the end
/// are clamped, and a range over blank lines only gives no chunk. Blank: only whitespace.
pub fn chunks(path: &str, new_text: &str, changed: &[(usize, usize)]) -> Vec<Chunk> {
    let lines: Vec<&str> = new_text.lines().collect();
    let blank = |line: usize| lines[line - 1].trim().is_empty();
    // Each range clamped and trimmed of blank lines at its edges, then widened to the blank lines around it.
    let mut trimmed: Vec<(usize, usize)> = changed
        .iter()
        .filter_map(|&(a, b)| {
            let (mut from, mut to) = (a.min(b).max(1), a.max(b).min(lines.len()));
            while from <= to && blank(from) {
                from += 1;
            }
            while to >= from && blank(to) {
                to -= 1;
            }
            (from <= to).then_some((from, to))
        })
        .collect();
    trimmed.sort_unstable();
    let mut blocks: Vec<(usize, usize)> = Vec::new();
    for &(mut from, mut to) in &trimmed {
        while from > 1 && !blank(from - 1) {
            from -= 1;
        }
        while to < lines.len() && !blank(to + 1) {
            to += 1;
        }
        match blocks.last_mut() {
            Some(last) if from <= last.1 + 1 => last.1 = last.1.max(to),
            _ => blocks.push((from, to)),
        }
    }
    blocks
        .into_iter()
        .flat_map(|block| windows(block, &trimmed))
        .map(|(start, end)| Chunk {
            path: path.to_string(),
            start,
            end,
            text: lines[start - 1..end].join("\n"),
        })
        .collect()
}

/// `block` as it is when it fits [`MAX_CHUNK_LINES`], else consecutive windows that size, each centred on the next
/// run of changed lines it can hold. `changed` is sorted; ranges outside the block are ignored.
fn windows((first, last): (usize, usize), changed: &[(usize, usize)]) -> Vec<(usize, usize)> {
    if last - first < MAX_CHUNK_LINES {
        return vec![(first, last)];
    }
    let inside: Vec<(usize, usize)> = changed
        .iter()
        .filter(|&&(from, to)| from <= last && to >= first)
        .map(|&(from, to)| (from.max(first), to.min(last)))
        .collect();
    let mut found = Vec::new();
    let mut next = first; // The first line no window holds yet.
    while let Some(change) = inside
        .iter()
        .find(|&&(_, to)| to >= next)
        .map(|&(from, _)| from.max(next))
    {
        let reach = change + MAX_CHUNK_LINES - 1;
        let changed_end = inside
            .iter()
            .filter(|&&(from, _)| from <= reach)
            .map(|&(_, to)| to.min(reach))
            .max()
            .unwrap_or(change);
        let spare = MAX_CHUNK_LINES - (changed_end - change + 1);
        let end = (change.saturating_sub(spare / 2).max(next) + MAX_CHUNK_LINES - 1).min(last);
        let start = (end + 1).saturating_sub(MAX_CHUNK_LINES).max(next);
        found.push((start, end));
        next = end + 1;
    }
    found
}

/// The cache key for one score: hex blake3 over statement, chunk text and Jev model, each length-prefixed so no two
/// different triples share a key.
pub fn cache_key(statement: &str, chunk_text: &str, model: &str) -> String {
    let mut hasher = blake3::Hasher::new();
    for field in [statement, chunk_text, model] {
        hasher.update(&(field.len() as u64).to_le_bytes());
        hasher.update(field.as_bytes());
    }
    hasher.finalize().to_hex().to_string()
}

/// Every statement scored at or above its minimum on every chunk. Of the statements that aren't, the first one that
/// blocks is reported, else the first one waiting. A score that isn't a number counts as under the minimum.
pub(super) fn check(statements: &[JevStatement], snap: &Snapshot) -> Check {
    let unmet: Vec<Reason> = statements
        .iter()
        .filter_map(|s| statement_unmet(s, snap))
        .collect();
    if let Some(reason) = unmet
        .iter()
        .find(|r| r.severity == Severity::Blocked)
        .or(unmet.first())
    {
        return Check::Unmet(reason.clone());
    }
    let quoted: Vec<String> = statements
        .iter()
        .map(|s| format!("“{}”", s.statement))
        .collect();
    if quoted.is_empty() {
        return Check::Holds("Jev: no statements to score".into());
    }
    Check::Holds(format!("Jev: every chunk meets {}", and_list(&quoted)))
}

/// Why one statement isn't met, or `None` when every chunk meets it. The last result for the statement counts.
fn statement_unmet(statement: &JevStatement, snap: &Snapshot) -> Option<Reason> {
    let text = &statement.statement;
    let state = snap
        .jev
        .iter()
        .rev()
        .find(|r| &r.statement == text)
        .map(|r| &r.state);
    let scores = match state {
        None | Some(JevState::Pending) => {
            return Some(Reason::waiting(
                Id::Jev,
                text,
                format!("Jev hasn't scored “{text}” yet"),
            ));
        }
        Some(JevState::Unavailable(why)) => return Some(Reason::waiting(Id::Jev, text, why)),
        Some(JevState::Unreadable(path)) => {
            return Some(Reason::blocked(
                Id::Jev,
                path,
                format!("Jev can't read {path}: leave it out with jev.skip in {SETTINGS_PATH}"),
            ));
        }
        Some(JevState::Scored(scores)) => scores,
    };
    let at_least = statement.at_least.0;
    // NaN sorts lowest so a broken score is the one reported.
    let key = |score: f64| {
        if score.is_nan() {
            f64::NEG_INFINITY
        } else {
            score
        }
    };
    let lowest = scores
        .iter()
        .filter(|c| c.score.is_nan() || c.score < at_least)
        .min_by(|a, b| key(a.score).total_cmp(&key(b.score)))?;
    Some(Reason::blocked(
        Id::Jev,
        &lowest.chunk,
        format!(
            "“{text}”: {} scored {}, needs {at_least}",
            lowest.chunk, lowest.score
        ),
    ))
}
