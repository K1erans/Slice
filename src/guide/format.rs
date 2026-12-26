//! The guide output format: the JSON schema the harness answers in, and the
//! parse, repair and validation that turn its answer into a [`Guide`].
//! Ported from the reference app (agent.ts, guide-prompt.ts, guide-doors.ts,
//! guide-sketches.ts, guide-whiteboard.ts, guide-deep-read.ts).
//!
//! Model output is untrusted. Everything here is a pure function of it and the
//! real list of changed files, so a guide never points at a file outside the
//! change and every changed file is either in a chapter or listed as missed.

mod parts;
mod questions;
mod repair;
mod schema;
#[cfg(test)]
mod tests;

use std::collections::HashSet;

use serde_json::Value;

use super::{Guide, TestsMode, tests_mode};
use questions::Asked;

/// Part of the guide cache key: bump it when the schema or the validation
/// changes, so a cached guide is never read under different rules.
pub const SCHEMA_VERSION: u32 = 2;

const MALFORMED: &str = "Guide generation returned empty or malformed output.";
const NO_SECTIONS: &str = "Guide generation returned no usable sections.";
/// The methodology's hard maximum: "Never more than 10."
const MAX_CHAPTERS: usize = 10;

/// The JSON schema passed to the harness for its final answer.
pub fn schema() -> Value {
    schema::schema()
}

/// The guide in a harness's answer: `structured` when it holds a section,
/// otherwise whatever near-JSON `text` repairs to, validated against the
/// paths that really changed. `skipped` changed too but was left out of what
/// was sent (lock files, bundles, generated files): a chapter citing one
/// drops it, without counting it as outside the change.
pub fn parse(
    structured: Option<&Value>,
    text: &str,
    changed: &[String],
    skipped: &[String],
    tests: TestsMode,
) -> Result<Guide, String> {
    let repaired;
    let raw = match structured.filter(|v| has_sections(v)) {
        Some(raw) => raw,
        None => {
            repaired = repair::repair(text).ok_or(MALFORMED)?;
            &repaired
        }
    };
    validate(raw, changed, skipped).map(|guide| tests_mode::separate_tests(guide, tests))
}

fn has_sections(raw: &Value) -> bool {
    raw.get("sections")
        .and_then(Value::as_array)
        .is_some_and(|s| !s.is_empty())
}

/// Holds the answer to the coverage rule: a ref to a file outside the change
/// is dropped, a file placed twice keeps its first placement, and a chapter
/// that lost every file to that goes too. Past ten chapters the rest go, their
/// files listed as not placed.
fn validate(raw: &Value, changed: &[String], skipped: &[String]) -> Result<Guide, String> {
    let changed_set: HashSet<&str> = changed.iter().map(String::as_str).collect();
    let mut placed: HashSet<String> = HashSet::new();
    let mut outside: Vec<String> = Vec::new();
    let mut chapters = Vec::new();
    for item in raw
        .get("sections")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        if chapters.len() == MAX_CHAPTERS {
            break;
        }
        let Some(mut chapter) = parts::chapter(item, &changed_set) else {
            continue;
        };
        let listed = chapter.section.diffs.len();
        chapter.section.diffs.retain(|d| {
            if skipped.contains(&d.file) {
                return false;
            }
            if !changed_set.contains(d.file.as_str()) {
                if !outside.contains(&d.file) {
                    outside.push(d.file.clone());
                }
                return false;
            }
            placed.insert(d.file.clone())
        });
        // A chapter with no files stays only when the model wrote it that way,
        // as context prose.
        let prose = listed == 0 && !chapter.section.overview.trim().is_empty();
        if chapter.section.diffs.is_empty() && !prose {
            continue;
        }
        chapters.push(chapter);
    }
    if chapters.is_empty() {
        return Err(if outside.is_empty() {
            NO_SECTIONS.to_string()
        } else {
            outside_error(&outside)
        });
    }

    let mut unplaced: Vec<String> = Vec::new();
    let listed = raw
        .get("unplacedFiles")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str);
    for file in listed
        .map(str::trim)
        .chain(changed.iter().map(String::as_str))
    {
        if changed_set.contains(file)
            && !placed.contains(file)
            && !unplaced.iter().any(|u| u == file)
        {
            unplaced.push(file.to_string());
        }
    }

    // No question on a decision the reviewer stated (they know why), and no
    // question twice: the quiz first, then each chapter in order.
    let stated = parts::stated_decisions(raw.get("whiteboard"));
    let mut asked: Vec<Asked> = Vec::new();
    let whiteboard = parts::whiteboard(raw.get("whiteboard"), &changed_set).map(|board| {
        let quiz = questions::without_stated(board.quiz, &stated);
        asked.extend(quiz.iter().map(Asked::from));
        super::Whiteboard {
            quiz: questions::untag(quiz),
            ..board.whiteboard
        }
    });
    let sections = chapters
        .into_iter()
        .map(|chapter| {
            let mut section = chapter.section;
            section.deep_read = chapter.read.map(|read| {
                let checks = questions::without_repeats(
                    questions::without_stated(read.checks, &stated),
                    &mut asked,
                );
                let prompts = questions::without_repeats(
                    questions::without_stated(read.prompts, &stated),
                    &mut asked,
                );
                super::DeepRead {
                    pseudocode: read.pseudocode,
                    call_stack: read.call_stack,
                    checks: questions::untag(checks),
                    evidence: read.evidence,
                    prompts: questions::untag(prompts),
                }
            });
            section
        })
        .collect();

    let title = parts::prose(raw.get("title"));
    Ok(Guide {
        title: if title.is_empty() {
            "Guided review".to_string()
        } else {
            title
        },
        intent: parts::prose(raw.get("intent")),
        overview: None,
        sections,
        unplaced,
        tests: Vec::new(),
        tests_overview: String::new(),
        whiteboard,
        plan: None,
    })
}

/// Usually the model guided a different commit than the one under review.
fn outside_error(outside: &[String]) -> String {
    let mut shown: Vec<String> = outside
        .iter()
        .take(3)
        .map(|f| parts::clean(f).chars().take(120).collect())
        .collect();
    if outside.len() > 3 {
        shown.push("…".to_string());
    }
    let files = if outside.len() == 1 { "file" } else { "files" };
    format!(
        "The guide referenced {} {files} outside the change under review ({}). It may have guided a different commit.",
        outside.len(),
        shown.join(", ")
    )
}
