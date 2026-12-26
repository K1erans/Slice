//! Jev statements about the changed code (AM-12): which changed files are judged and the lines each changes
//! ([`judged_files`]), function-sized chunks to send ([`read_chunks`]), the request ([`request`]), its cache key, and
//! the check over the scores the caller got back. The model never calls Jev: the merge App and Slice's personal rules
//! both pick and cut code here, so they send Jev the same chunks for the same pull request.

use super::condition::{Bound, Check, Id, JevStatement, Score};
use super::noise::lock_file;
use super::settings::{ReviewSettings, SETTINGS_PATH};
use super::snapshot::{ChunkScore, JevState, Snapshot};
use super::verdict::{Reason, Severity};
use super::words::and_list;
use std::collections::{HashMap, VecDeque};

#[cfg(test)]
mod tests;

/// The Jev model every caller asks (the merge App, Slice's personal rules, guided review): TypeSafe's long-term
/// support release, supported to December 2028. Part of every score's [`cache_key`], so a change asks again.
pub const MODEL: &str = "jev-1.16.0";

/// The most code Jev is sent for one chunk, in characters. A longer chunk is never cut: its statements can't be
/// judged ([`read_chunks`]).
pub const MAX_CODE: usize = 24_000;

/// The most lines one chunk holds. About a long function: enough for Jev to see what the code does, short enough that
/// a low score points a reviewer at one screenful. A longer block is cut into windows this size around its changes.
pub const MAX_CHUNK_LINES: usize = 120;

/// A run of lines in a file's new version, or in its old version for code a change only removed.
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
    /// The lines are from the file's old version: code this change removed, with the lines around it
    /// ([`removed_chunks`]).
    pub removed: bool,
}

impl Chunk {
    /// `path:start-end`, the name [`super::snapshot::ChunkScore::chunk`] carries; `path:start-end (removed)` for
    /// lines from the old version.
    pub fn label(&self) -> String {
        let removed = if self.removed { " (removed)" } else { "" };
        format!("{}:{}-{}{removed}", self.path, self.start, self.end)
    }
}

/// The chunks to score for lines a change only removes: each removed line range (1-based, inclusive, in the OLD file)
/// widened as [`chunks`] widens added ranges, cut from `old_text`, and marked [`Chunk::removed`]. Jev then reads what
/// was taken out with its context, so a change that deletes a check is still judged.
pub fn removed_chunks(path: &str, old_text: &str, removed: &[(usize, usize)]) -> Vec<Chunk> {
    chunks(path, old_text, removed)
        .into_iter()
        .map(|chunk| Chunk {
            removed: true,
            ..chunk
        })
        .collect()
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
            removed: false,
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

/// Line ranges, 1-based and inclusive.
pub type Ranges = Vec<(usize, usize)>;

/// One changed file as GitHub lists it, what [`judged_files`] picks from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FileDiff<'a> {
    /// The path at the head.
    pub path: &'a str,
    /// The path before a rename or copy; `None` when the file kept its path.
    pub previous: Option<&'a str>,
    /// The unified diff's hunks; `None` when GitHub sent none ([`listed_patch`]).
    pub patch: Option<&'a str>,
}

/// One file Jev judges.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Judged {
    /// The path at the head: added lines are read there.
    pub path: String,
    /// The path where the diff starts: removed lines are read there.
    pub old_path: String,
    /// The new-file line ranges the patch adds.
    pub added: Ranges,
    /// The old-file line ranges it only removes, with nothing but blank lines added in their place
    /// ([`changed_ranges`]). A line it changes is judged by its new version alone.
    pub removed: Ranges,
}

/// A file's diff as a changed-files list gives it (`patch`, `status`, `additions`, `deletions`). A rename, copy or
/// mode change with no line changed comes without a patch but has nothing to score: an empty diff. Any other file
/// without one (a binary, which GitHub counts as no lines too, or a diff too large to show) is `None`.
pub fn listed_patch(
    patch: Option<&str>,
    status: &str,
    additions: u64,
    deletions: u64,
) -> Option<String> {
    let moved = matches!(status, "renamed" | "copied" | "changed" | "unchanged");
    match patch {
        Some(patch) => Some(patch.to_owned()),
        None if moved && additions == 0 && deletions == 0 => Some(String::new()),
        None => None,
    }
}

/// The files Jev judges and the lines each adds and only removes ([`changed_ranges`]): not lock files, not skipped
/// by the review `settings`, with a line changed. Err with the path of the first one that would be judged but has no
/// patch (a binary) or one that can't be read.
pub fn judged_files<'a>(
    files: impl IntoIterator<Item = FileDiff<'a>>,
    settings: &ReviewSettings,
) -> Result<Vec<Judged>, String> {
    let mut judged = Vec::new();
    for file in files
        .into_iter()
        .filter(|f| !lock_file(f.path) && !settings.jev_skips(f.path))
    {
        let Some((added, removed)) = file.patch.and_then(changed_ranges) else {
            return Err(file.path.to_owned());
        };
        if !added.is_empty() || !removed.is_empty() {
            judged.push(Judged {
                path: file.path.to_owned(),
                old_path: file.previous.unwrap_or(file.path).to_owned(),
                added,
                removed,
            });
        }
    }
    Ok(judged)
}

/// The new-file line ranges of a unified diff's `+` lines, and the old-file ranges of the `-` lines it only removes:
/// those of each change (the `-` and `+` lines between two context lines) that adds nothing but blank lines. A
/// change that adds code is judged by its new version, so its `-` lines are left out. Text before the first hunk is
/// skipped. `None` when a hunk header doesn't parse, since its lines can't be placed.
pub fn changed_ranges(patch: &str) -> Option<(Ranges, Ranges)> {
    let mut added: Ranges = Vec::new();
    let mut removed: Ranges = Vec::new();
    // The old-file and new-file lines the next line of the hunk is.
    let mut next: Option<(usize, usize)> = None;
    let push = |ranges: &mut Ranges, n: usize| match ranges.last_mut() {
        Some(last) if last.1 + 1 == n => last.1 = n,
        _ => ranges.push((n, n)),
    };
    // The change being read: the old-file lines it removes, and whether it adds a line that isn't blank.
    let mut taken: Option<(usize, usize)> = None;
    let mut adds_code = false;
    for line in patch.lines() {
        let first = line.as_bytes().first();
        if !matches!(first, Some(b'+' | b'-' | b'\\')) {
            // A context line or a hunk header ends the change.
            if let (Some(lines), false) = (taken.take(), std::mem::take(&mut adds_code)) {
                removed.push(lines);
            }
        }
        if line.starts_with("@@") {
            next = Some(hunk_start(line)?);
            continue;
        }
        let Some((old, new)) = next.as_mut() else {
            continue;
        };
        match first {
            Some(b'+') => {
                push(&mut added, *new);
                adds_code |= !line[1..].trim().is_empty();
                *new += 1;
            }
            Some(b'-') => {
                taken = Some((taken.map_or(*old, |(from, _)| from), *old));
                *old += 1;
            }
            Some(b'\\') => {}
            // Context, including an empty line that lost its leading space.
            _ => {
                *old += 1;
                *new += 1;
            }
        }
    }
    if let (Some(lines), false) = (taken, adds_code) {
        removed.push(lines);
    }
    Some((added, removed))
}

/// `(a, c)` from `@@ -a,b +c,d @@ ...`.
fn hunk_start(header: &str) -> Option<(usize, usize)> {
    let mut parts = header.strip_prefix("@@ ")?.split(' ');
    let old = parts.next()?.strip_prefix('-')?;
    let new = parts.next()?.strip_prefix('+')?;
    Some((
        old.split(',').next()?.parse().ok()?,
        new.split(',').next()?.parse().ok()?,
    ))
}

/// The chunks of every judged file, file by file: around its added lines at `head`, then around the lines it only
/// removes at `base`, the commit the diff starts from (the merge base). `text(path, commit)` reads a file: `Ok(None)`
/// when there is no text for it there. `Ok(Err(label))` names a file with no text, or a chunk longer than
/// [`MAX_CODE`] characters; `Err` is the first failed read.
pub fn read_chunks<E>(
    files: &[Judged],
    head: &str,
    base: &str,
    mut text: impl FnMut(&str, &str) -> Result<Option<String>, E>,
) -> Result<Result<Vec<Chunk>, String>, E> {
    let mut found = Vec::new();
    for file in files {
        let mut got = Vec::new();
        if !file.added.is_empty() {
            let Some(text) = text(&file.path, head)? else {
                return Ok(Err(file.path.clone()));
            };
            got = chunks(&file.path, &text, &file.added);
        }
        if !file.removed.is_empty() {
            let Some(text) = text(&file.old_path, base)? else {
                return Ok(Err(file.old_path.clone()));
            };
            got.extend(removed_chunks(&file.old_path, &text, &file.removed));
        }
        if let Some(long) = got.iter().find(|c| c.text.chars().count() > MAX_CODE) {
            return Ok(Err(long.label()));
        }
        found.extend(got);
    }
    Ok(Ok(found))
}

/// Jev's request body for `statement` about `code`: [`MODEL`], the code alone as the state, and the statement as
/// "The `code` …".
pub fn request(statement: &str, code: &str) -> serde_json::Value {
    serde_json::json!({
        "model": MODEL,
        "state": {"path": "", "code": code},
        "questions": {"q0": {"type": "noul", "instructions": format!("The `code` {statement}")}},
    })
}

/// Printable ASCII with no space, quote or backslash: all a Typesafe API key holds.
pub fn valid_key(key: &str) -> bool {
    !key.is_empty()
        && key
            .bytes()
            .all(|b| b.is_ascii_graphic() && b != b'"' && b != b'\\')
}

/// Jev's score from a `/v1/systemone` reply: `answers.q0.noul`, in `0.0..=1.0`.
pub fn parse_score(reply: &str) -> Option<f64> {
    serde_json::from_str::<serde_json::Value>(reply).ok()?["answers"]["q0"]["noul"]
        .as_f64()
        .filter(|p| (0.0..=1.0).contains(p))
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

/// Every statement scored within its bound on every chunk: at or above an `at_least`, at or below an `at_most`. Of
/// the statements that aren't, the first one that blocks is reported, else the first one waiting. A score that isn't
/// a number is outside either bound, and a
/// statement scored on no chunk at all blocks: Jev had nothing to read. When the pull request changes too many files
/// to list, every statement blocks, whatever results the snapshot holds.
pub(super) fn check(statements: &[JevStatement], snap: &Snapshot) -> Check {
    if snap.files.is_none()
        && snap.too_many_files
        && let Some(first) = statements.first()
    {
        return Check::Unmet(Reason::blocked(
            Id::Jev,
            &first.statement,
            "Too many changed files to read",
        ));
    }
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

/// The chunk that decides a scored statement: the lowest score for `AtLeast`, the highest for
/// `AtMost`, with a non-number deciding first either way and ties broken by the first chunk.
pub fn deciding_chunk(scores: &[ChunkScore], bound: Bound) -> Option<&ChunkScore> {
    let key = |c: &ChunkScore| {
        if c.score.is_nan() {
            f64::NEG_INFINITY
        } else {
            match bound {
                Bound::AtLeast(_) => c.score,
                Bound::AtMost(_) => -c.score,
            }
        }
    };
    scores.iter().min_by(|a, b| key(a).total_cmp(&key(b)))
}

/// The most Jev scores kept in one bounded cache before the oldest entries are dropped.
pub const MAX_CACHE_ENTRIES: usize = 20_000;

/// Bounded insertion-order cache of Jev scores (`cache_key -> score` in `0.0..=1.0`).
#[derive(Clone, Debug)]
pub struct ScoreCache {
    scores: HashMap<String, f64>,
    order: VecDeque<String>,
    limit: usize,
}

impl Default for ScoreCache {
    fn default() -> Self {
        Self {
            scores: HashMap::new(),
            order: VecDeque::new(),
            limit: MAX_CACHE_ENTRIES,
        }
    }
}

impl ScoreCache {
    pub fn limit(&self) -> usize {
        self.limit
    }

    pub fn set_limit(&mut self, limit: usize) {
        self.limit = limit;
        while self.order.len() > self.limit {
            if let Some(old) = self.order.pop_front() {
                self.scores.remove(&old);
            }
        }
    }

    pub fn get(&self, key: &str) -> Option<f64> {
        self.scores.get(key).copied()
    }

    /// Keeps `score` under `key` when it is in `0.0..=1.0`, dropping the oldest entries past the
    /// limit. Replacing an existing key keeps its insertion order.
    pub fn insert(&mut self, key: String, score: f64) {
        if !(0.0..=1.0).contains(&score) {
            return;
        }
        if self.scores.insert(key.clone(), score).is_none() {
            self.order.push_back(key);
        }
        while self.order.len() > self.limit {
            if let Some(old) = self.order.pop_front() {
                self.scores.remove(&old);
            }
        }
    }

    /// Entries in insertion order, oldest first.
    pub fn iter(&self) -> impl Iterator<Item = (&String, f64)> {
        self.order
            .iter()
            .filter_map(|k| self.scores.get(k).map(|s| (k, *s)))
    }
}

/// Why one statement isn't met, or `None` when every chunk meets it. The last result for the statement counts.
pub fn statement_unmet(statement: &JevStatement, snap: &Snapshot) -> Option<Reason> {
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
        Some(JevState::Scored(scores)) if scores.is_empty() => {
            return Some(Reason::blocked(
                Id::Jev,
                text,
                format!("Jev has nothing to read for “{text}”"),
            ));
        }
        Some(JevState::Scored(scores)) => scores,
    };
    let worst = deciding_chunk(scores, statement.bound)?;
    let message = match statement.bound {
        Bound::AtLeast(Score(min)) if worst.score.is_nan() || worst.score < min => {
            format!("needs {min}")
        }
        Bound::AtMost(Score(max)) if worst.score.is_nan() || worst.score > max => {
            format!("must be at most {max}")
        }
        _ => return None,
    };
    Some(Reason::blocked(
        Id::Jev,
        &worst.chunk,
        format!(
            "“{text}”: {} scored {}, {message}",
            worst.chunk, worst.score
        ),
    ))
}
