//! Real Jev grading of a real guide's written answers, off the UI thread: what is sent (the
//! answer, the code its prompt points at, a control from another file) and where each grade lands.
use std::thread::{self, JoinHandle};

use rune::Tx;

use super::{MAX_ATTEMPTS, needs_retry};
use crate::guide::{CodeRef, JevVerdict};
use crate::jev::{self, Ask, Grade};
use crate::state::*;

/// A real guide's written answer on its way to Jev and back.
pub struct Grading {
    pub chapter: usize,
    pub prompt: usize,
    pub attempt: usize,
    /// The answer sent: a grade lands only on the attempt that still says this.
    text: String,
    job: JoinHandle<Result<Grade, String>>,
}

/// Where a real grade goes: the key (None: the keychain's, read off the UI thread) and Jev's
/// server. Tests point it at a fake server (`DeepReadUi.jev_test`).
pub(super) struct Endpoint {
    key: Option<String>,
    base: String,
}

pub(super) fn endpoint(_s: &State) -> Endpoint {
    #[cfg(test)]
    if let Some((key, base)) = _s.review_ui.deep.jev_test.clone() {
        return Endpoint {
            key: Some(key),
            base,
        };
    }
    Endpoint {
        key: None,
        base: jev::BASE.to_owned(),
    }
}

/// Land each grade Jev has answered on its attempt, or its error beside it.
pub(super) fn poll(s: &mut State, now: f64, tx: &mut Tx) -> bool {
    if s.review_ui.deep.grading.is_empty() {
        return false;
    }
    let (done, waiting): (Vec<Grading>, Vec<Grading>) = s
        .review_ui
        .deep
        .grading
        .drain(..)
        .partition(|g| g.job.is_finished());
    s.review_ui.deep.grading = waiting;
    if !s.review_ui.deep.grading.is_empty() {
        tx.wake_at(now + 0.05);
    }
    if done.is_empty() {
        return false;
    }
    for g in done {
        let result = g
            .job
            .join()
            .unwrap_or_else(|_| Err("Jev grading stopped.".into()));
        let Some(tries) = s
            .review
            .as_mut()
            .and_then(|r| r.attempts.get_mut(&g.chapter))
            .and_then(|v| v.get_mut(g.prompt))
        else {
            continue;
        };
        // A new review, or this answer was replaced since: the grade is for something no longer here.
        let Some(a) = tries.get_mut(g.attempt).filter(|a| a.text == g.text) else {
            continue;
        };
        let key = format!("review/dr/{}/written/{}", g.chapter, g.prompt);
        match result {
            Ok(grade) => {
                a.verdict = Some(verdict_of(grade));
                let retry = tries.len() < MAX_ATTEMPTS && needs_retry(tries);
                tx.scroll_into_view(if retry {
                    format!("{key}/retry")
                } else {
                    format!("{key}/attempt/{}/jev", g.attempt)
                });
            }
            Err(e) => {
                s.review_ui
                    .deep
                    .failed
                    .insert((g.chapter, g.prompt, g.attempt), e);
                tx.scroll_into_view(format!("{key}/attempt/{}/jev", g.attempt));
            }
        }
    }
    true
}

fn verdict_of(grade: Grade) -> JevVerdict {
    match grade {
        Grade::Match => JevVerdict::Matches,
        Grade::Partial => JevVerdict::Partly,
        Grade::Generic => JevVerdict::Generic,
        Grade::Miss => JevVerdict::Contradicts,
    }
}

/// Send attempt `attempt` of a real guide's prompt `p` to Jev, off the UI thread: the reviewer's
/// answer, the code its prompt points at, and a control from another changed file. Reading the
/// key can wait on a keyring prompt, so that happens off the UI thread too.
pub(super) fn start_grade(
    s: &mut State,
    chapter: usize,
    p: usize,
    attempt: usize,
    to: Endpoint,
    tx: &mut Tx,
) {
    let Some(r) = s.review.as_ref() else { return };
    let Some(wp) = r
        .guide
        .as_ref()
        .and_then(|g| g.sections.get(chapter))
        .and_then(|sec| sec.deep_read.as_ref())
        .and_then(|d| d.prompts.get(p))
    else {
        return;
    };
    let Some(text) = r
        .attempts
        .get(&chapter)
        .and_then(|v| v.get(p))
        .and_then(|v| v.get(attempt))
        .map(|a| a.text.clone())
    else {
        return;
    };
    let skipped = r
        .real
        .as_ref()
        .map_or(&[][..], |real| real.skipped.as_slice());
    let chapter_files: Vec<&str> = r.guide.as_ref().map_or_else(Vec::new, |g| {
        g.sections[chapter]
            .diffs
            .iter()
            .map(|d| d.file.as_str())
            .collect()
    });
    let (path, code) = code_for_refs(&r.files, &wp.refs).unwrap_or_default();
    let control = control_code(&r.files, &path, &chapter_files, skipped);
    let (question, expected) = (wp.question.clone(), wp.answer.clone());
    let Endpoint { key, base } = to;
    let answer = text.clone();
    let job = thread::spawn(move || {
        let key = key
            .or_else(jev::load_key)
            .ok_or("Slice can’t find your Jev key. Connect Jev again in Settings.")?;
        let ask = Ask {
            question: &question,
            expected: &expected,
            answer: &answer,
            code: &code,
            control: &control,
        };
        jev::grade(&key, &ask, &base)
    });
    let ui = &mut s.review_ui.deep;
    ui.failed.remove(&(chapter, p, attempt));
    ui.grading.push(Grading {
        chapter,
        prompt: p,
        attempt,
        text,
        job,
    });
    tx.wake_at(tx.clock() + 0.05);
}

/// "Grade again" after a failed grade, and "Grade with Jev" on an answer written before Jev was connected.
pub(super) fn regrade(s: &mut State, chapter: usize, p: usize, attempt: usize, tx: &mut Tx) {
    if s.settings.guide.jev_key.is_some() && !grading(s, chapter, p, attempt) {
        start_grade(s, chapter, p, attempt, endpoint(s), tx);
    }
}

pub(super) fn grading(s: &State, chapter: usize, p: usize, attempt: usize) -> bool {
    s.review_ui
        .deep
        .grading
        .iter()
        .any(|g| g.chapter == chapter && g.prompt == p && g.attempt == attempt)
}

/// The most code sent for one side of a grade.
const MAX_CODE: usize = 24_000;

/// A unified diff's hunks: (first new-side line, new-side line count, the hunk's lines).
fn hunks(unified: &str) -> Vec<(u32, u32, Vec<&str>)> {
    let mut out: Vec<(u32, u32, Vec<&str>)> = Vec::new();
    for l in unified.lines() {
        if let Some(rest) = l.strip_prefix("@@") {
            let plus = rest
                .split_whitespace()
                .find(|t| t.starts_with('+'))
                .unwrap_or("+1");
            let mut it = plus[1..].split(',');
            let start = it.next().and_then(|n| n.parse().ok()).unwrap_or(1);
            let count = it.next().and_then(|n| n.parse().ok()).unwrap_or(1);
            out.push((start, count, Vec::new()));
        } else if let Some(h) = out.last_mut()
            && !l.starts_with("+++")
            && !l.starts_with("---")
        {
            h.2.push(l);
        }
    }
    out
}

/// The new side of a hunk: added and unchanged lines, in order.
fn hunk_code(lines: &[&str]) -> String {
    let kept: Vec<&str> = lines
        .iter()
        .filter(|l| !l.starts_with('-') && !l.starts_with('\\'))
        .map(|l| l.get(1..).unwrap_or(""))
        .collect();
    kept.join("\n")
}

fn capped(code: String) -> String {
    if code.chars().count() <= MAX_CODE {
        code
    } else {
        code.chars().take(MAX_CODE).collect()
    }
}

/// The code a written answer is about (the reference app's `codeForRefs`): the new side of every
/// hunk the first ref in the change touches. `None` when no ref touches a hunk.
fn code_for_refs(files: &[FileDiff], refs: &[CodeRef]) -> Option<(String, String)> {
    refs.iter().find_map(|cr| {
        let file = files.iter().find(|f| f.path == cr.file)?;
        let touched: Vec<String> = hunks(&file.unified)
            .iter()
            .filter(|(start, count, _)| cr.start < start + count && cr.end >= *start)
            .map(|h| hunk_code(&h.2))
            .collect();
        (!touched.is_empty()).then(|| (cr.file.clone(), capped(touched.join("\n\n"))))
    })
}

/// Code from the change the answer is not about (`controlCode`): the largest hunk of another file,
/// files outside the chapter first. Never a file left out of what was sent. Empty when there is none.
fn control_code(files: &[FileDiff], target: &str, avoid: &[&str], skipped: &[String]) -> String {
    let others: Vec<&FileDiff> = files
        .iter()
        .filter(|f| f.path != target && !skipped.contains(&f.path))
        .collect();
    let ordered = others
        .iter()
        .filter(|f| !avoid.contains(&f.path.as_str()))
        .chain(others.iter().filter(|f| avoid.contains(&f.path.as_str())));
    for f in ordered {
        let Some(biggest) = hunks(&f.unified).into_iter().max_by_key(|h| h.2.len()) else {
            continue;
        };
        let code = hunk_code(&biggest.2);
        if code.trim().lines().count() >= 3 {
            return capped(code);
        }
    }
    String::new()
}
