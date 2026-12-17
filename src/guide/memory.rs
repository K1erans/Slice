//! Review memory: what Slice remembers about one review target between runs and across
//! new revisions (ticks, answers, comments with the text of their lines, the posted log
//! and the last review sent). Pure: no state, no IO (the store is
//! `views::pull_requests::memory_store`).
//!
//! Each line comment keeps the text of the lines it was written on (its anchor). On the
//! next run or the next push it is found again by that text (ported from guided-review
//! `src/core/review-memory.ts`, same rules):
//!
//! - `Same`: the lines are still there, unchanged, where they were.
//! - `Moved`: the same lines, unchanged, elsewhere in the file.
//! - `Changed`: the lines are gone or rewritten. Probably addressed.
//! - `Gone`: the file is no longer in the diff.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use super::{
    Attempt, CarryDecision, CarryEntry, CarryPlace, CarryStatus, GlobalComment, LineComment,
    PostedReview, Review, ReviewAction, Section, SectionComment, Severity, Side,
};
use crate::jobs::Revision;
use crate::state::FileDiff;

#[cfg(test)]
mod tests;

/// Where a comment's lines read, captured when it is written. Empty anchor = nothing to compare.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Anchor {
    /// Text of lines start..=end on the comment's side, when the patch shows them all.
    pub lines: Vec<String>,
    /// The lines just above and below, when the patch shows them: what tells one `}` from another.
    pub before: Option<String>,
    pub after: Option<String>,
}

/// `@@ -old[,n] +new[,n] @@` → (old, new).
fn hunk_start(row: &str) -> Option<(u32, u32)> {
    let rest = row.strip_prefix("@@ -")?;
    let digits = |s: &str| s.find(|c: char| !c.is_ascii_digit()).unwrap_or(s.len());
    let n = digits(rest);
    let old = rest[..n].parse().ok()?;
    let mut rest = &rest[n..];
    if let Some(count) = rest.strip_prefix(',') {
        let n = digits(count);
        if n == 0 {
            return None;
        }
        rest = &count[n..];
    }
    let rest = rest.strip_prefix(" +")?;
    let n = digits(rest);
    let new = rest[..n].parse().ok()?;
    Some((old, new))
}

/// Every line one side of a file's patch shows, numbered (context lines appear on both sides).
pub fn side_lines(unified: &str, side: Side) -> Vec<(u32, String)> {
    let mut out = Vec::new();
    let (mut old, mut new, mut in_hunk) = (0u32, 0u32, false);
    for row in unified.split('\n') {
        if let Some((o, n)) = hunk_start(row) {
            (old, new, in_hunk) = (o, n, true);
            continue;
        }
        if row.starts_with("diff --git") {
            in_hunk = false;
            continue;
        }
        if !in_hunk || row.starts_with('\\') {
            continue;
        }
        let mut chars = row.chars();
        let kind = chars.next();
        let text = chars.as_str();
        match kind {
            Some(' ') => {
                out.push((
                    if side == Side::Additions { new } else { old },
                    text.to_owned(),
                ));
                old = old.saturating_add(1);
                new = new.saturating_add(1);
            }
            Some('+') => {
                if side == Side::Additions {
                    out.push((new, text.to_owned()));
                }
                new = new.saturating_add(1);
            }
            Some('-') => {
                if side == Side::Deletions {
                    out.push((old, text.to_owned()));
                }
                old = old.saturating_add(1);
            }
            _ => {}
        }
    }
    out
}

/// The text of lines start..=end on one side of a patch (empty when the patch doesn't show
/// them all), and the lines just around them.
pub fn anchor(unified: &str, side: Side, start: u32, end: u32) -> Anchor {
    let all = side_lines(unified, side);
    let picked: Vec<String> = all
        .iter()
        .filter(|(l, _)| (start..=end).contains(l))
        .map(|(_, t)| t.clone())
        .collect();
    let whole = end >= start && picked.len() as u64 == u64::from(end - start) + 1;
    let at =
        |n: Option<u32>| n.and_then(|n| all.iter().find(|(l, _)| *l == n).map(|(_, t)| t.clone()));
    Anchor {
        lines: if whole { picked } else { Vec::new() },
        before: at(start.checked_sub(1)),
        after: at(end.checked_add(1)),
    }
}

/// Whitespace-insensitive: a reindented line still matches.
fn norm(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// An anchor too plain to identify its place alone (`}`, `);`, `end`): it must match a neighbour too.
fn is_trivial(lines: &[String]) -> bool {
    lines
        .iter()
        .flat_map(|l| l.chars())
        .filter(char::is_ascii_alphanumeric)
        .count()
        < 8
}

/// Finds a comment on `file` lines start..=end again in the current revision (`files`: path ->
/// unified patch). Returns what happened to its lines and where it sits now (unchanged unless
/// `Moved`). A comment with no anchor has nothing to compare: `Same` while its file is in the
/// diff, `Gone` once it isn't.
pub fn relocate(
    file: &str,
    side: Side,
    start: u32,
    end: u32,
    anchor: &Anchor,
    files: &BTreeMap<String, String>,
) -> (CarryStatus, u32, u32) {
    let Some(patch) = files.get(file) else {
        return (CarryStatus::Gone, start, end);
    };
    if anchor.lines.is_empty() {
        return (CarryStatus::Same, start, end);
    }
    let lines = side_lines(patch, side);
    let want: Vec<String> = anchor.lines.iter().map(|l| norm(l)).collect();
    let by_line: BTreeMap<u32, String> = lines.iter().map(|(n, t)| (*n, norm(t))).collect();
    let (before, after) = (
        anchor.before.as_deref().map(norm),
        anchor.after.as_deref().map(norm),
    );
    let has_context = before.is_some() || after.is_some();
    let trivial = is_trivial(&anchor.lines);
    // How many of the saved neighbours sit around lines s..=e here.
    let context_score = |s: u32, e: u32| {
        let near = |n: Option<u32>, want: &Option<String>| {
            u32::from(want.is_some() && n.and_then(|n| by_line.get(&n)) == want.as_ref())
        };
        near(s.checked_sub(1), &before) + near(e.checked_add(1), &after)
    };
    // Every run of consecutive lines reading the same, its old place included: the one with
    // the most matching neighbours wins, then the nearest. So a copy that slid into the old
    // place does not beat the real one. A trivial anchor with neighbours on record must
    // match one of them; otherwise any `}` would do.
    let mut best: Option<(u32, u32)> = None;
    for window in lines.windows(want.len()) {
        let consecutive = window
            .windows(2)
            .all(|p| p[0].0.checked_add(1) == Some(p[1].0));
        if !consecutive || window.iter().zip(&want).any(|((_, t), w)| norm(t) != *w) {
            continue;
        }
        let s = window[0].0;
        let e = window[window.len() - 1].0;
        let score = context_score(s, e);
        if trivial && has_context && score == 0 {
            continue;
        }
        let closer = |a: u32, b: u32| a.abs_diff(start) < b.abs_diff(start);
        if best.is_none_or(|(b, bs)| score > bs || (score == bs && closer(s, b))) {
            best = Some((s, score));
        }
    }
    match best {
        None => (CarryStatus::Changed, start, end),
        Some((s, _)) if s == start => (CarryStatus::Same, start, end),
        Some((s, _)) => (CarryStatus::Moved, s, s + (want.len() as u32 - 1)),
    }
}

/// blake3 of (blob or "") NUL unified, hex: one file's content at a revision. Viewed marks
/// and chapter ticks come back only while it matches.
pub fn fingerprint(f: &FileDiff) -> String {
    let mut hash = blake3::Hasher::new();
    hash.update(f.blob.as_deref().unwrap_or("").as_bytes());
    hash.update(&[0]);
    hash.update(f.unified.as_bytes());
    hash.finalize().to_hex().to_string()
}

/// Everything Slice remembers about one review target between runs. Every field defaults, so any older or partial record loads.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Memory {
    /// The revision the guide being read was written for, and its job cache key (to fetch it from jobs::Store).
    pub guide: Option<(Revision, String)>,
    /// The revision `files`, `chapters` and `comments` were last saved against.
    pub revision: Option<Revision>,
    /// Path -> fingerprint at `revision`.
    pub files: BTreeMap<String, String>,
    pub chapters: Vec<ChapterMemory>,
    /// Where the reader was: `None` = Briefing, `Some(i)` = chapter card i; `act` = the act index on that card.
    pub stop: Option<usize>,
    pub act: usize,
    /// Whole-guide quiz: question text -> chosen option index.
    pub quiz: BTreeMap<String, usize>,
    pub comments: SavedComments,
    /// The posted log, oldest first (`Review::posted`), with GitHub ids.
    pub posted: Vec<PostedReview>,
    /// The last review sent (posted, or sent/printed for local changes and branches): what carry-over relocates.
    pub last_round: Option<Round>,
    /// Carry-over decisions taken so far, by comment id (Still applies / Resolved).
    pub decisions: BTreeMap<u64, CarryDecision>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ChapterMemory {
    pub title: String,
    pub files: Vec<String>,
    pub reviewed: bool,
    pub visited: bool,
    /// Check question text -> chosen option index.
    pub checks: BTreeMap<String, usize>,
    /// Written prompt text -> attempts (max 2).
    pub attempts: BTreeMap<String, Vec<Attempt>>,
    pub code_shown: bool,
    /// Flagged "Changed since you read it" and not read or ticked again since.
    pub changed: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SavedComments {
    pub lines: Vec<SavedLine>,
    /// Chapter comments carry their chapter's title (they match by title).
    pub chapters: Vec<(String, SectionComment)>,
    pub global: Vec<GlobalComment>,
}

impl SavedComments {
    fn ids(&self) -> impl Iterator<Item = u64> + '_ {
        let lines = self.lines.iter().map(|l| l.comment.id);
        lines
            .chain(self.chapters.iter().map(|(_, c)| c.id))
            .chain(self.global.iter().map(|c| c.id))
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SavedLine {
    pub comment: LineComment,
    #[serde(default)]
    pub anchor: Anchor,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Round {
    pub revision: Revision,
    /// Unix seconds.
    #[serde(default)]
    pub at: u64,
    /// `None` for a local send/print.
    #[serde(default)]
    pub action: Option<ReviewAction>,
    #[serde(default)]
    pub comments: SavedComments,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Restored {
    /// Indices into the current guide's sections: "Changed since you read it".
    pub changed: Vec<usize>,
    pub stop: Option<usize>,
    pub act: usize,
    pub visited: Vec<bool>,
}

/// Question text as a key: padding never splits one question in two.
fn key(question: &str) -> String {
    question.trim().to_owned()
}

fn chapter_files(sec: &Section) -> Vec<String> {
    sec.diffs.iter().map(|d| d.file.clone()).collect()
}

fn file_set(files: &[String]) -> BTreeSet<&str> {
    files.iter().map(String::as_str).collect()
}

impl Memory {
    pub fn is_empty(&self) -> bool {
        self == &Self::default()
    }

    /// Snapshot of a review: ticks, visited, answers keyed by question text, comments with
    /// anchors from `r.files`, posted log. `stop`/`act`/`visited` come from the frame.
    ///
    /// - `revision` is the shown guide's (`r.real`); left as it is for a review without one.
    /// - Chapters and quiz answers are left as they are while `r` has no guide (regenerating).
    /// - A chapter stays flagged changed while it is in `r.changed` and not ticked: the app
    ///   drops it from `r.changed` when the reader opens it again.
    /// - Saved comments that live only in `r.carry_over` (lines changed or gone, posted or
    ///   not) and are not from `last_round` are kept from the previous snapshot.
    /// - `decisions` takes every decided carry-over entry; `last_round` is left as it is.
    pub fn capture(&mut self, r: &Review, stop: Option<usize>, act: usize, visited: &[bool]) {
        if let Some(real) = &r.real {
            self.revision = Some(real.revision.clone());
        }
        self.files = r
            .files
            .iter()
            .map(|f| (f.path.clone(), fingerprint(f)))
            .collect();
        if let Some(g) = &r.guide {
            self.chapters = g
                .sections
                .iter()
                .enumerate()
                .map(|(i, sec)| {
                    let deep = sec.deep_read.as_ref();
                    let checks = r.check_answers.get(&i);
                    let attempts = r.attempts.get(&i);
                    ChapterMemory {
                        title: sec.title.clone(),
                        files: chapter_files(sec),
                        reviewed: r.reviewed.get(i).copied().unwrap_or(false),
                        visited: visited.get(i).copied().unwrap_or(false),
                        checks: deep
                            .into_iter()
                            .flat_map(|d| d.checks.iter().enumerate())
                            .filter_map(|(q, c)| Some((key(&c.question), (*checks?.get(q)?)?)))
                            .collect(),
                        attempts: deep
                            .into_iter()
                            .flat_map(|d| d.prompts.iter().enumerate())
                            .filter_map(|(p, w)| {
                                Some((key(&w.question), attempts?.get(p)?.clone()))
                            })
                            .filter(|(_, a)| !a.is_empty())
                            .collect(),
                        code_shown: r.code_shown.contains(&i),
                        changed: r.changed.contains(&i)
                            && !r.reviewed.get(i).copied().unwrap_or(false),
                    }
                })
                .collect();
            self.quiz = g
                .whiteboard
                .iter()
                .flat_map(|w| w.quiz.iter().enumerate())
                .filter_map(|(i, q)| Some((key(&q.question), (*r.quiz_answers.get(i)?)?)))
                .collect();
        }
        self.stop = stop;
        self.act = act;

        let in_round: BTreeSet<u64> = self
            .last_round
            .iter()
            .flat_map(|round| round.comments.ids())
            .collect();
        let carry: BTreeSet<u64> = r.carry_over.iter().map(|e| e.id).collect();
        let present: BTreeSet<u64> = r.comments().map(|(_, id, _, _)| id).collect();
        let carried =
            |id: u64| carry.contains(&id) && !in_round.contains(&id) && !present.contains(&id);
        let old = std::mem::take(&mut self.comments);
        let mut lines: Vec<SavedLine> = r
            .line_comments
            .iter()
            .map(|c| SavedLine {
                anchor: match r.file(&c.file) {
                    Some(f) => anchor(&f.unified, c.side, c.start, c.end),
                    None => old
                        .lines
                        .iter()
                        .find(|l| l.comment.id == c.id)
                        .map(|l| l.anchor.clone())
                        .unwrap_or_default(),
                },
                comment: c.clone(),
            })
            .collect();
        lines.extend(old.lines.iter().filter(|l| carried(l.comment.id)).cloned());
        let old_title = |id: u64| {
            old.chapters
                .iter()
                .find(|(_, c)| c.id == id)
                .map(|(t, _)| t.clone())
        };
        let mut chapters: Vec<(String, SectionComment)> = r
            .section_comments
            .iter()
            .map(|c| {
                (
                    r.card_title(c.section)
                        .or_else(|| old_title(c.id))
                        .unwrap_or_default(),
                    c.clone(),
                )
            })
            .collect();
        chapters.extend(old.chapters.iter().filter(|(_, c)| carried(c.id)).cloned());
        let mut global = r.global_comments.clone();
        global.extend(old.global.iter().filter(|c| carried(c.id)).cloned());
        self.comments = SavedComments {
            lines,
            chapters,
            global,
        };

        self.posted = r.posted.clone();
        for e in &r.carry_over {
            match e.decision {
                CarryDecision::Pending => self.decisions.remove(&e.id),
                d => self.decisions.insert(e.id, d),
            };
        }
    }

    /// Apply this memory to a freshly built review (`r.files` = current patch, `r.guide` =
    /// the guide shown). Replaces `r`'s comments, carry-over, posted log, ticks and answers.
    ///
    /// - Chapters match by title first, else by the same set of files. A tick comes back only
    ///   when the match's files are byte-identical; answers come back by question text (D3).
    /// - A matched chapter that was ticked or visited and whose files changed is flagged (D4),
    ///   and so is one still flagged when it was saved.
    /// - Unsent comments are relocated: same/moved ones stay on their lines, changed/gone ones
    ///   become `CarryEntry { never_sent: true }`.
    /// - When `last_round` was sent at another revision, its comments are the carry-over,
    ///   with saved decisions re-applied; Kept ones are back as comments under their own id.
    pub fn restore(&self, r: &mut Review, current: &Revision) -> Restored {
        let files: BTreeMap<String, String> = r
            .files
            .iter()
            .map(|f| (f.path.clone(), f.unified.clone()))
            .collect();
        let prints: BTreeMap<&str, String> = r
            .files
            .iter()
            .map(|f| (f.path.as_str(), fingerprint(f)))
            .collect();
        let sections: &[Section] = r.guide.as_ref().map_or(&[], |g| &g.sections);
        let n = sections.len();
        let matched = self.match_chapters(sections);
        let mut out = Restored {
            visited: vec![false; n],
            ..Default::default()
        };
        let mut reviewed = vec![false; n];
        let (mut check_answers, mut attempts, mut code_shown) =
            (BTreeMap::new(), BTreeMap::new(), BTreeSet::new());
        for (j, sec) in sections.iter().enumerate() {
            let Some(saved) = matched[j].map(|k| &self.chapters[k]) else {
                continue;
            };
            let current_files = chapter_files(sec);
            let unchanged = file_set(&saved.files) == file_set(&current_files)
                && current_files.iter().all(|f| {
                    self.files.get(f).map(String::as_str)
                        == prints.get(f.as_str()).map(String::as_str)
                });
            reviewed[j] = saved.reviewed && unchanged;
            if saved.changed || ((saved.reviewed || saved.visited) && !unchanged) {
                out.changed.push(j);
            }
            out.visited[j] = saved.visited;
            if saved.code_shown {
                code_shown.insert(j);
            }
            let Some(deep) = &sec.deep_read else { continue };
            let checks: Vec<Option<usize>> = deep
                .checks
                .iter()
                .map(|q| {
                    saved
                        .checks
                        .get(&key(&q.question))
                        .copied()
                        .filter(|a| *a < q.options.len())
                })
                .collect();
            if checks.iter().any(Option::is_some) {
                check_answers.insert(j, checks);
            }
            let tries: Vec<Vec<Attempt>> = deep
                .prompts
                .iter()
                .map(|p| {
                    saved
                        .attempts
                        .get(&key(&p.question))
                        .map(|a| a.iter().take(2).cloned().collect())
                        .unwrap_or_default()
                })
                .collect();
            if tries.iter().any(|a| !a.is_empty()) {
                attempts.insert(j, tries);
            }
        }
        let quiz: Vec<Option<usize>> = r
            .guide
            .iter()
            .flat_map(|g| g.whiteboard.iter())
            .flat_map(|w| w.quiz.iter())
            .map(|q| {
                self.quiz
                    .get(&key(&q.question))
                    .copied()
                    .filter(|a| *a < q.options.len())
            })
            .collect();

        // A stop past the saved chapters is "Everything else" or "Tests": the same card now.
        out.stop = self
            .stop
            .and_then(|k| match k.checked_sub(self.chapters.len()) {
                Some(past) => Some(n + past).filter(|j| r.card_title(*j).is_some()),
                None => matched.iter().position(|m| *m == Some(k)),
            });
        out.act = match (self.stop, out.stop) {
            (None, _) => self.act,
            (Some(_), Some(j)) if !out.changed.contains(&j) => self.act,
            _ => 0,
        };

        r.reviewed = reviewed;
        r.quiz_answers = quiz;
        r.check_answers = check_answers;
        r.attempts = attempts;
        r.code_shown = code_shown;
        r.changed = out.changed.iter().copied().collect();
        r.posted = self.posted.clone();
        self.restore_comments(r, current, &files);
        out
    }

    /// For each current section, the saved chapter it matches: same title and same set of
    /// files, then same title (in order), then (a chapter with files) the same set of files.
    /// A saved chapter matches at most one section.
    fn match_chapters(&self, sections: &[Section]) -> Vec<Option<usize>> {
        let mut used = vec![false; self.chapters.len()];
        let mut matched = vec![None; sections.len()];
        let files: Vec<Vec<String>> = sections.iter().map(chapter_files).collect();
        let same_title =
            |k: usize, j: usize| self.chapters[k].title.trim() == sections[j].title.trim();
        let same_files =
            |k: usize, j: usize| file_set(&self.chapters[k].files) == file_set(&files[j]);
        let passes: [&dyn Fn(usize, usize) -> bool; 3] = [
            &|k, j| same_title(k, j) && same_files(k, j),
            &same_title,
            &|k, j| !files[j].is_empty() && same_files(k, j),
        ];
        for pass in passes {
            for (j, m) in matched.iter_mut().enumerate() {
                if m.is_some() {
                    continue;
                }
                if let Some(k) = (0..self.chapters.len()).find(|&k| !used[k] && pass(k, j)) {
                    used[k] = true;
                    *m = Some(k);
                }
            }
        }
        matched
    }

    fn restore_comments(
        &self,
        r: &mut Review,
        current: &Revision,
        files: &BTreeMap<String, String>,
    ) {
        let round = self
            .last_round
            .as_ref()
            .filter(|round| &round.revision != current);
        let in_round: BTreeSet<u64> = round
            .map(|round| round.comments.ids().collect())
            .unwrap_or_default();
        let saved_ids: BTreeSet<u64> = self.comments.ids().collect();
        let posted: BTreeSet<u64> = self.posted.iter().flat_map(|p| p.comment_ids()).collect();
        let decision = |id: u64| {
            self.decisions
                .get(&id)
                .copied()
                .unwrap_or(CarryDecision::Pending)
        };
        let mut place = Placer::new(r, posted.clone());

        // The review's own comments. One from the last round is in the carry-over instead,
        // unless "Still applies" put it back: then this saved copy, edits and all, is it.
        for l in &self.comments.lines {
            let c = &l.comment;
            let from_round = in_round.contains(&c.id);
            if from_round && decision(c.id) != CarryDecision::Kept {
                continue;
            }
            let (status, start, end) = relocate(&c.file, c.side, c.start, c.end, &l.anchor, files);
            let moved = LineComment {
                start,
                end,
                ..c.clone()
            };
            if from_round || matches!(status, CarryStatus::Same | CarryStatus::Moved) {
                place.kept_line(moved, status);
                continue;
            }
            let e = line_entry(
                &moved,
                &l.anchor,
                status,
                decision(c.id),
                !posted.contains(&c.id),
            );
            if e.decision == CarryDecision::Kept {
                place.kept_line(moved, status);
            }
            place.carry.push(e);
        }
        for (title, c) in &self.comments.chapters {
            let from_round = in_round.contains(&c.id);
            if from_round && decision(c.id) != CarryDecision::Kept {
                continue;
            }
            let here = place.chapter(title);
            if from_round || here.is_some() {
                place.kept_chapter(title, c.id, &c.text, c.severity);
                continue;
            }
            let e = other_entry(
                c.id,
                &c.text,
                c.severity,
                CarryPlace::Chapter(title.clone()),
                CarryStatus::Gone,
                decision(c.id),
                !posted.contains(&c.id),
            );
            if e.decision == CarryDecision::Kept {
                place.kept_chapter(title, c.id, &c.text, c.severity);
            }
            place.carry.push(e);
        }
        for c in &self.comments.global {
            if !in_round.contains(&c.id) || decision(c.id) == CarryDecision::Kept {
                place.globals.push(c.clone());
            }
        }

        // The last review sent, as it relates to the code now.
        if let Some(round) = round {
            let unsaved_kept =
                |id: u64| decision(id) == CarryDecision::Kept && !saved_ids.contains(&id);
            for l in &round.comments.lines {
                let c = &l.comment;
                let (status, start, end) =
                    relocate(&c.file, c.side, c.start, c.end, &l.anchor, files);
                let moved = LineComment {
                    start,
                    end,
                    ..c.clone()
                };
                if unsaved_kept(c.id) {
                    place.kept_line(
                        LineComment {
                            from_last_round: true,
                            ..moved.clone()
                        },
                        status,
                    );
                }
                place
                    .carry
                    .push(line_entry(&moved, &l.anchor, status, decision(c.id), false));
            }
            for (title, c) in &round.comments.chapters {
                let status = if place.chapter(title).is_some() {
                    CarryStatus::Same
                } else {
                    CarryStatus::Gone
                };
                if unsaved_kept(c.id) {
                    place.kept_chapter(title, c.id, &c.text, c.severity);
                }
                place.carry.push(other_entry(
                    c.id,
                    &c.text,
                    c.severity,
                    CarryPlace::Chapter(title.clone()),
                    status,
                    decision(c.id),
                    false,
                ));
            }
            for c in &round.comments.global {
                if unsaved_kept(c.id) {
                    place.globals.push(c.clone());
                }
                place.carry.push(other_entry(
                    c.id,
                    &c.text,
                    c.severity,
                    CarryPlace::General,
                    CarryStatus::Same,
                    decision(c.id),
                    false,
                ));
            }
        }
        place.finish(r);
    }
}

fn line_entry(
    c: &LineComment,
    anchor: &Anchor,
    status: CarryStatus,
    decision: CarryDecision,
    never_sent: bool,
) -> CarryEntry {
    CarryEntry {
        id: c.id,
        file: c.file.clone(),
        line: c.start,
        side: c.side,
        end: c.end,
        anchor: anchor.lines.join("\n"),
        text: c.text.clone(),
        severity: c.severity,
        status,
        decision,
        place: CarryPlace::Line,
        never_sent,
    }
}

fn other_entry(
    id: u64,
    text: &str,
    severity: Severity,
    place: CarryPlace,
    status: CarryStatus,
    decision: CarryDecision,
    never_sent: bool,
) -> CarryEntry {
    CarryEntry {
        id,
        file: String::new(),
        line: 0,
        side: Side::Additions,
        end: 0,
        anchor: String::new(),
        text: text.to_owned(),
        severity,
        status,
        decision,
        place,
        never_sent,
    }
}

/// Collects the restored comments, then puts them on the review at once. Puts a comment
/// back where "Still applies" would (`views::review::memory::keep`), under its own id.
struct Placer {
    /// Card titles of the current guide, by index (chapters, then "Everything else", "Tests").
    titles: Vec<String>,
    lines: Vec<LineComment>,
    sections: Vec<SectionComment>,
    globals: Vec<GlobalComment>,
    carry: Vec<CarryEntry>,
    /// Ids already on the pull request: they keep their text, so they read Posted.
    posted: BTreeSet<u64>,
}

impl Placer {
    fn new(r: &Review, posted: BTreeSet<u64>) -> Self {
        let n = r.guide.as_ref().map_or(0, |g| g.sections.len());
        Self {
            titles: (0..n + 2)
                .map(|i| r.card_title(i).unwrap_or_default())
                .collect(),
            lines: Vec::new(),
            sections: Vec::new(),
            globals: Vec::new(),
            carry: Vec::new(),
            posted,
        }
    }

    fn chapter(&self, title: &str) -> Option<usize> {
        let title = title.trim();
        (!title.is_empty())
            .then(|| self.titles.iter().position(|t| t.trim() == title))
            .flatten()
    }

    /// On its lines while its file is in the diff; a general comment when not, naming them
    /// unless it is already posted (its text stays as posted, so it is not sent again).
    fn kept_line(&mut self, c: LineComment, status: CarryStatus) {
        if status == CarryStatus::Gone {
            let text = if self.posted.contains(&c.id) {
                c.text
            } else {
                format!(
                    "Earlier, on `{}` line {}: {}",
                    c.file,
                    c.start,
                    c.text.trim()
                )
            };
            self.globals.push(GlobalComment {
                id: c.id,
                text,
                severity: c.severity,
            });
        } else {
            self.lines.push(c);
        }
    }

    /// On the chapter of that title while there is one; a general comment when not, naming
    /// it unless it is already posted.
    fn kept_chapter(&mut self, title: &str, id: u64, text: &str, severity: Severity) {
        match self.chapter(title) {
            Some(section) => self.sections.push(SectionComment {
                id,
                section,
                text: text.to_owned(),
                severity,
            }),
            None => self.globals.push(GlobalComment {
                id,
                text: if self.posted.contains(&id) {
                    text.to_owned()
                } else {
                    format!("Earlier, on the chapter “{title}”: {}", text.trim())
                },
                severity,
            }),
        }
    }

    fn finish(self, r: &mut Review) {
        r.line_comments = self.lines;
        r.section_comments = self.sections;
        r.global_comments = self.globals;
        r.carry_over = self.carry;
    }
}
