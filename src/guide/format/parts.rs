//! Coerces each part of an untrusted answer into the guide model, dropping
//! what is malformed. Caps and rules follow the reference app's sanitizers.

use std::collections::{BTreeSet, HashSet};

use serde_json::Value;

use super::questions::Tagged;
use crate::guide::{
    CallFrame, ChangeEvidence, CodeRef, Decision, Deviation, DiffRef, Door, Provenance, QuizKind,
    QuizQuestion, Section, Sketch, SketchFormat, Whiteboard, WrittenPrompt, doors,
};
use slice_core::job::invisible;

const NO_CAP: usize = usize::MAX;
/// No one field of model text is longer: the frame has to lay it out.
const TEXT_MAX_CHARS: usize = 20_000;

/// A section as parsed, its deep read's questions still tagged with the
/// decision they test.
pub(super) struct Chapter {
    pub section: Section,
    pub read: Option<Read>,
}

pub(super) struct Read {
    pub pseudocode: String,
    pub call_stack: Vec<CallFrame>,
    pub checks: Vec<Tagged<QuizQuestion>>,
    pub evidence: Option<ChangeEvidence>,
    pub prompts: Vec<Tagged<WrittenPrompt>>,
}

/// A whiteboard as parsed: `whiteboard.quiz` is empty, the quiz is in `quiz`.
pub(super) struct Board {
    pub whiteboard: Whiteboard,
    pub quiz: Vec<Tagged<QuizQuestion>>,
}

/// Model text is shown in the app: control characters (but newline and tab),
/// bidi overrides and other invisible characters could disguise what it says.
/// At most 20,000 characters.
pub(super) fn clean(s: &str) -> String {
    s.chars()
        .filter(|&c| !(c.is_control() && c != '\n' && c != '\t') && !invisible(c))
        .take(TEXT_MAX_CHARS)
        .collect()
}

/// Cleaned and trimmed, at most `max` characters; "" when not a string.
fn text(v: Option<&Value>, max: usize) -> String {
    let cleaned = clean(v.and_then(Value::as_str).unwrap_or(""));
    cleaned.trim().chars().take(max).collect()
}

/// A top-level string (title, intent), cleaned and trimmed.
pub(super) fn prose(v: Option<&Value>) -> String {
    text(v, NO_CAP)
}

/// At most the first `max` items; none when not an array.
fn list(v: Option<&Value>, max: usize) -> &[Value] {
    v.and_then(Value::as_array)
        .map_or(&[], |a| &a[..a.len().min(max)])
}

/// A whole number, from a JSON number or a numeric string.
fn int(v: Option<&Value>) -> Option<i64> {
    match v? {
        Value::Number(n) => n.as_i64().or_else(|| {
            n.as_f64()
                .filter(|f| f.fract() == 0.0 && f.abs() < 9e15)
                .map(|f| f as i64)
        }),
        Value::String(s) => s.trim().parse().ok(),
        _ => None,
    }
}

/// The index of the decision a question tests; none for -1 or nothing.
fn decision(v: Option<&Value>) -> Option<usize> {
    int(v).and_then(|d| usize::try_from(d).ok())
}

pub(super) fn chapter(raw: &Value, changed: &HashSet<&str>) -> Option<Chapter> {
    let s = raw.as_object()?;
    let title = clean(s.get("title").and_then(Value::as_str).unwrap_or(""));
    let overview = clean(s.get("overview").and_then(Value::as_str).unwrap_or(""));
    let diffs: Vec<DiffRef> = list(s.get("diffs"), NO_CAP)
        .iter()
        .filter_map(|d| {
            let file = d.get("file")?.as_str()?.trim();
            (!file.is_empty()).then(|| DiffRef {
                file: file.to_string(),
                summary: text(d.get("summary"), NO_CAP),
            })
        })
        .collect();
    if title.trim().is_empty() && overview.trim().is_empty() && diffs.is_empty() {
        return None;
    }
    // Its files were placed by the model, so the chapter stays, named.
    let title = if title.trim().is_empty() {
        "Untitled section".to_string()
    } else {
        title
    };
    Some(Chapter {
        section: Section {
            title,
            overview,
            door: door(s.get("door")),
            sketch: sketch(s.get("sketch")),
            diffs,
            deep_read: None,
            role: None,
        },
        read: deep_read(s.get("deepRead"), changed),
    })
}

/// An unknown door kind is no door: the chapter shows as unclassified.
fn door(raw: Option<&Value>) -> Option<Door> {
    let d = raw?.as_object()?;
    Some(Door {
        kind: doors::kind(d.get("kind")?.as_str()?)?,
        reason: text(d.get("reason"), NO_CAP),
        blast_radius: text(d.get("blastRadius"), NO_CAP),
        ramifications: text(d.get("ramifications"), NO_CAP),
    })
}

fn sketch(raw: Option<&Value>) -> Option<Sketch> {
    let s = raw?.as_object()?;
    let content = strip_outer_fence(&clean(s.get("content")?.as_str()?));
    if content.is_empty() {
        return None;
    }
    let format = match text(s.get("format"), NO_CAP).to_lowercase().as_str() {
        "diff" => SketchFormat::Diff,
        "tree" => SketchFormat::Tree,
        "pseudocode" => SketchFormat::Pseudocode,
        _ if content
            .lines()
            .any(|l| l.starts_with("+ ") || l.starts_with("- ")) =>
        {
            SketchFormat::Diff
        }
        _ => SketchFormat::Tree,
    };
    Some(Sketch {
        format,
        label: text(s.get("label"), NO_CAP),
        content,
    })
}

/// Only blank edge lines go, so the sketch keeps its indentation.
fn trim_blank_edge_lines(text: &str) -> String {
    let lines: Vec<&str> = text.split('\n').collect();
    let Some(first) = lines.iter().position(|l| !l.trim().is_empty()) else {
        return String::new();
    };
    let last = lines
        .iter()
        .rposition(|l| !l.trim().is_empty())
        .unwrap_or(first);
    lines[first..=last].join("\n")
}

fn strip_outer_fence(text: &str) -> String {
    let trimmed = trim_blank_edge_lines(text);
    let lines: Vec<&str> = trimmed.split('\n').collect();
    match lines.as_slice() {
        [open, inner @ .., close]
            if open.trim_start().starts_with("```") && close.trim() == "```" =>
        {
            trim_blank_edge_lines(&inner.join("\n"))
        }
        _ => trimmed,
    }
}

/// At most 4 refs, each to a changed file, `start` ≥ 1; a backwards range
/// collapses to its start and a long one stops 200 lines on.
fn refs(raw: Option<&Value>, changed: &HashSet<&str>) -> Vec<CodeRef> {
    list(raw, 4)
        .iter()
        .filter_map(|r| {
            let r = r.as_object()?;
            let file = text(r.get("file"), 500);
            if !changed.contains(file.as_str()) {
                return None;
            }
            let start = int(r.get("start")).filter(|&s| s >= 1)?;
            let end = int(r.get("end"))
                .filter(|&e| e >= start)
                .map_or(start, |e| e.min(start.saturating_add(200)));
            Some(CodeRef {
                file,
                start: u32::try_from(start).ok()?,
                end: u32::try_from(end).ok()?,
            })
        })
        .collect()
}

/// Multiple-choice questions whose answer is one of their distinct options.
fn quiz(raw: Option<&Value>, changed: &HashSet<&str>, max: usize) -> Vec<Tagged<QuizQuestion>> {
    list(raw, max)
        .iter()
        .filter_map(|q| {
            let q = q.as_object()?;
            let question = text(q.get("question"), 500);
            let options: Vec<String> = list(q.get("options"), 5)
                .iter()
                .map(|o| text(Some(o), 300))
                .filter(|o| !o.is_empty())
                .collect();
            let distinct: HashSet<&String> = options.iter().collect();
            if question.is_empty() || options.len() < 2 || distinct.len() != options.len() {
                return None;
            }
            let answer = usize::try_from(int(q.get("answer"))?)
                .ok()
                .filter(|&a| a < options.len())?;
            let kind = match text(q.get("kind"), NO_CAP).to_lowercase().as_str() {
                "why" => QuizKind::Why,
                "tradeoff" => QuizKind::Tradeoff,
                "fails" => QuizKind::Fails,
                "attack" => QuizKind::Attack,
                _ => QuizKind::Behaviour,
            };
            // A "why X rather than Y" question is a trade-off, however it was labelled.
            let kind = match kind {
                QuizKind::Why | QuizKind::Tradeoff
                    if super::questions::asks_tradeoff(&question) =>
                {
                    QuizKind::Tradeoff
                }
                kind => kind,
            };
            let item = QuizQuestion {
                kind,
                question,
                options,
                answer,
                explanation: text(q.get("explanation"), 800),
                refs: refs(q.get("refs"), changed),
            };
            Some(Tagged {
                item,
                decision: decision(q.get("decision")),
            })
        })
        .collect()
}

/// Indexes into the model's own decisions list (the one questions point
/// into) of those it marked stated.
pub(super) fn stated_decisions(whiteboard: Option<&Value>) -> BTreeSet<usize> {
    let decisions = whiteboard
        .and_then(|w| w.get("decisions"))
        .and_then(Value::as_array);
    let stated = |d: &Value| {
        d.get("provenance")
            .and_then(Value::as_str)
            .is_some_and(|p| p.trim().eq_ignore_ascii_case("stated"))
    };
    decisions
        .into_iter()
        .flatten()
        .enumerate()
        .filter(|(_, d)| stated(d))
        .map(|(i, _)| i)
        .collect()
}

pub(super) fn whiteboard(raw: Option<&Value>, changed: &HashSet<&str>) -> Option<Board> {
    let w = raw?.as_object()?;
    let decisions: Vec<Decision> = list(w.get("decisions"), 10)
        .iter()
        .filter_map(|d| {
            let d = d.as_object()?;
            let provenance = match text(d.get("provenance"), NO_CAP).to_lowercase().as_str() {
                "stated" => Provenance::Stated,
                "inferred" => Provenance::Inferred,
                "default" => Provenance::Default,
                "guess" => Provenance::Guess,
                _ => return None,
            };
            let area = text(d.get("area"), 80);
            let choice = text(d.get("choice"), 400);
            (!area.is_empty() && !choice.is_empty()).then(|| Decision {
                area,
                choice,
                provenance,
                evidence: text(d.get("evidence"), 600),
                alternative: text(d.get("alternative"), 400),
                matters: text(d.get("matters"), 400),
                refs: refs(d.get("refs"), changed),
            })
        })
        .collect();
    let quiz = quiz(w.get("quiz"), changed, 8);
    let hardest = w.get("hardestQuestion");
    let failures: Vec<(String, String)> = list(w.get("failures"), 6)
        .iter()
        .map(|f| (text(f.get("trigger"), 300), text(f.get("outcome"), 300)))
        .filter(|(trigger, outcome)| !trigger.is_empty() && !outcome.is_empty())
        .collect();
    let deviations: Vec<Deviation> = list(w.get("deviations"), 8)
        .iter()
        .filter(|d| d.is_object())
        .map(|d| Deviation {
            planned: text(d.get("planned"), 400),
            built: text(d.get("built"), 400),
            refs: refs(d.get("refs"), changed),
        })
        .filter(|d| !d.built.is_empty())
        .collect();
    let summary = text(w.get("summary"), 2000);
    if summary.is_empty() && decisions.is_empty() && quiz.is_empty() && deviations.is_empty() {
        return None;
    }
    let whiteboard = Whiteboard {
        summary,
        deviations,
        decisions,
        weakest_point: text(w.get("weakestPoint"), 600),
        hardest_question: (
            text(hardest.and_then(|h| h.get("question")), 500),
            text(hardest.and_then(|h| h.get("answer")), 1200),
        ),
        failures,
        not_verified: list(w.get("notVerified"), 6)
            .iter()
            .map(|n| text(Some(n), 300))
            .filter(|n| !n.is_empty())
            .collect(),
        quiz: Vec::new(),
    };
    Some(Board { whiteboard, quiz })
}

/// Call frames may name files outside the change (the entry point often is);
/// the questions' refs may not.
fn deep_read(raw: Option<&Value>, changed: &HashSet<&str>) -> Option<Read> {
    let r = raw?.as_object()?;
    let call_stack: Vec<CallFrame> = list(r.get("callStack"), 8)
        .iter()
        .filter_map(|f| {
            let f = f.as_object()?;
            let func = text(f.get("fn"), 160);
            let file = text(f.get("file"), 500);
            if func.is_empty() || file.is_empty() {
                return None;
            }
            let line = int(f.get("line"))
                .and_then(|l| u32::try_from(l).ok())
                .unwrap_or(0);
            Some(CallFrame {
                func,
                file,
                line,
                note: text(f.get("note"), 240),
            })
        })
        .collect();
    let checks = quiz(r.get("checks"), changed, 3);
    let pseudocode = pseudocode(r.get("pseudocode"));
    let evidence = r.get("evidence");
    let evidence = ChangeEvidence {
        before: text(evidence.and_then(|e| e.get("before")), 600),
        after: text(evidence.and_then(|e| e.get("after")), 600),
        proof: text(evidence.and_then(|e| e.get("proof")), 600),
    };
    let evidence = (!evidence.before.is_empty() || !evidence.after.is_empty()).then_some(evidence);
    let prompts: Vec<Tagged<WrittenPrompt>> = list(r.get("prompts"), 3)
        .iter()
        .filter_map(|p| {
            let p = p.as_object()?;
            let question = text(p.get("question"), 500);
            if question.is_empty() {
                return None;
            }
            let item = WrittenPrompt {
                question,
                answer: text(p.get("answer"), 1500),
                refs: refs(p.get("refs"), changed),
            };
            Some(Tagged {
                item,
                decision: decision(p.get("decision")),
            })
        })
        .collect();
    if call_stack.is_empty()
        && checks.is_empty()
        && prompts.is_empty()
        && pseudocode.trim().is_empty()
        && evidence.is_none()
    {
        return None;
    }
    Some(Read {
        pseudocode,
        call_stack,
        checks,
        evidence,
        prompts,
    })
}

/// Blank edge lines dropped, at most 30 lines and 3,000 characters.
fn pseudocode(raw: Option<&Value>) -> String {
    let s = clean(raw.and_then(Value::as_str).unwrap_or(""));
    let lead = s.len() - s.trim_start().len();
    let start = s[..lead].rfind('\n').map_or(0, |i| i + 1);
    let content_end = s.trim_end().len();
    let end = s[content_end..]
        .find('\n')
        .map_or(s.len(), |i| content_end + i);
    if start >= end {
        return String::new();
    }
    let body: Vec<&str> = s[start..end].split('\n').take(30).collect();
    body.join("\n").chars().take(3000).collect()
}
