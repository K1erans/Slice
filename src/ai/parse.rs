//! Model answers into findings, stops and changes, checked against the patch that was sent.
//!
//! Model output is untrusted: text is stripped of control and invisible characters and capped, and anything that
//! names a file or lines outside the patch is dropped and counted.
use serde_json::Value;
use slice_core::job::JobOutput;

use super::patch::Lines;
use super::{Change, Finding, Source, State, Stop};
use crate::guide::Severity;

const MAX_FINDINGS: usize = 50;
const MAX_STOPS: usize = 20;
const MAX_CHANGES: usize = 100;
const TITLE_MAX: usize = 160;
const TEXT_MAX: usize = 4_000;
/// An Ask AI answer.
pub(super) const ANSWER_MAX: usize = 20_000;

pub(super) fn severity(word: &str) -> Option<Severity> {
    match word.trim().to_ascii_lowercase().as_str() {
        "critical" | "blocking" => Some(Severity::Blocking),
        "warning" | "should fix" | "should-fix" => Some(Severity::ShouldFix),
        "suggestion" | "nit" => Some(Severity::Nit),
        _ => None,
    }
}

pub(super) fn severity_word(s: Severity) -> &'static str {
    match s {
        Severity::Blocking => "critical",
        Severity::ShouldFix => "warning",
        Severity::Nit => "suggestion",
    }
}

/// The answer's object holding the array `key`: the structured answer, or the text once repaired.
pub(super) fn object(out: &JobOutput, key: &str) -> Option<Value> {
    let has = |v: &Value| v.get(key).is_some_and(Value::is_array);
    if let Some(v) = out.structured.as_ref().filter(|v| has(v)) {
        return Some(v.clone());
    }
    repair(&out.text).filter(has)
}

/// A finding read from `item`, or `None` when it doesn't fit the patch. `source` names who found it; `None` drops it.
pub(super) fn finding(item: &Value, lines: &Lines, source: Option<Source>) -> Option<Finding> {
    let (file, start, end, anchor) = place(item, lines)?;
    let title = line(item.get("title"), TITLE_MAX);
    if title.is_empty() {
        return None;
    }
    let severity = severity(item.get("severity")?.as_str()?)?;
    Some(Finding {
        id: super::finding_id(&file, &title, &anchor),
        file,
        start,
        end,
        severity,
        title,
        body: text(item.get("body"), TEXT_MAX),
        source: source?,
        anchor,
        state: State::Open,
    })
}

/// The array `key` of `raw`, at most `max` items: what is past the cap is counted as dropped.
pub(super) fn items<'a>(raw: &'a Value, key: &str, max: usize) -> (Vec<&'a Value>, u32) {
    let all: Vec<&Value> = raw
        .get(key)
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .collect();
    let over = all.len().saturating_sub(max) as u32;
    (all.into_iter().take(max).collect(), over)
}

/// Findings from `raw["findings"]`, each sourced by `source`; duplicates (same id) keep the first. Also how many
/// were dropped.
pub(super) fn findings(
    raw: &Value,
    lines: &Lines,
    mut source: impl FnMut(&Value) -> Option<Source>,
) -> (Vec<Finding>, u32) {
    let (list, mut dropped) = items(raw, "findings", MAX_FINDINGS);
    let mut out: Vec<Finding> = Vec::new();
    for item in list {
        match finding(item, lines, source(item)) {
            Some(f) if !out.iter().any(|o| o.id == f.id) => out.push(f),
            Some(_) => {}
            None => dropped += 1,
        }
    }
    (out, dropped)
}

pub(super) fn stops(raw: &Value, lines: &Lines) -> (Vec<Stop>, u32) {
    let (list, mut dropped) = items(raw, "stops", MAX_STOPS);
    let mut out = Vec::new();
    for item in list {
        let stop = place(item, lines).and_then(|(file, start, end, _)| {
            let title = line(item.get("title"), TITLE_MAX);
            (!title.is_empty()).then(|| Stop {
                file,
                start,
                end,
                title,
                narration: text(item.get("narration"), TEXT_MAX),
                question: text(item.get("question"), TEXT_MAX),
                answer: text(item.get("answer"), TEXT_MAX),
            })
        });
        match stop {
            Some(s) => out.push(s),
            None => dropped += 1,
        }
    }
    (out, dropped)
}

pub(super) fn changes(raw: &Value, lines: &Lines) -> (Vec<Change>, u32) {
    let (list, mut dropped) = items(raw, "changes", MAX_CHANGES);
    let mut out = Vec::new();
    for item in list {
        let kind = line(item.get("kind"), 20).to_ascii_lowercase();
        let name = line(item.get("name"), TITLE_MAX);
        let known = ["added", "removed", "changed", "renamed", "moved"].contains(&kind.as_str());
        // No new-side lines (a removed function) is 0..0 in a changed file.
        let at = match (int(item.get("start")), int(item.get("end"))) {
            (Some(0), Some(0)) => item
                .get("file")
                .and_then(Value::as_str)
                .and_then(|f| lines.path(f))
                .map(|f| (f, 0, 0)),
            _ => place(item, lines).map(|(f, s, e, _)| (f, s, e)),
        };
        match at.filter(|_| known && !name.is_empty()) {
            Some((file, start, end)) => out.push(Change {
                kind,
                name,
                before: text(item.get("before"), TEXT_MAX),
                after: text(item.get("after"), TEXT_MAX),
                file,
                start,
                end,
            }),
            None => dropped += 1,
        }
    }
    (out, dropped)
}

/// The file and new-side lines `item` names, with the code there, when they are in the patch. A missing or zero
/// `end` means the one line `start`.
fn place(item: &Value, lines: &Lines) -> Option<(String, u32, u32, String)> {
    let file = lines.path(item.get("file")?.as_str()?)?;
    let start = int(item.get("start"))?;
    let end = match int(item.get("end")) {
        Some(0) | None => start,
        Some(end) => end,
    };
    let anchor = lines.span(&file, start, end)?;
    Some((file, start, end, anchor))
}

fn int(v: Option<&Value>) -> Option<u32> {
    let v = v?;
    v.as_u64()
        .or_else(|| {
            v.as_f64()
                .filter(|f| f.fract() == 0.0 && *f >= 0.0)
                .map(|f| f as u64)
        })
        .or_else(|| v.as_str()?.trim().parse().ok())
        .and_then(|n| u32::try_from(n).ok())
}

/// Untrusted text kept to one line: invisible characters dropped, whitespace runs one space, at most `max` chars.
pub(super) fn line(v: Option<&Value>, max: usize) -> String {
    let raw = v.and_then(Value::as_str).unwrap_or_default();
    let mut out = String::new();
    for word in raw
        .split(|c: char| {
            c.is_whitespace() || c.is_control() || matches!(c, '\u{2028}' | '\u{2029}')
        })
        .map(|w| {
            w.chars()
                .filter(|c| !slice_core::job::invisible(*c))
                .collect::<String>()
        })
        .filter(|w| !w.is_empty())
    {
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(&word);
    }
    out.chars()
        .take(max)
        .collect::<String>()
        .trim_end()
        .to_owned()
}

/// Untrusted prose: line breaks and tabs kept, other control and invisible characters dropped, trimmed, at most
/// `max` chars.
pub(super) fn text(v: Option<&Value>, max: usize) -> String {
    prose(v.and_then(Value::as_str).unwrap_or_default(), max)
}

pub(super) fn prose(raw: &str, max: usize) -> String {
    raw.replace("\r\n", "\n")
        .chars()
        .map(|c| match c {
            '\u{2028}' | '\u{2029}' | '\r' => '\n',
            c => c,
        })
        .filter(|&c| !slice_core::job::invisible(c) && (c == '\n' || c == '\t' || !c.is_control()))
        .take(max)
        .collect::<String>()
        .trim()
        .to_owned()
}

/// Near-JSON into an object: a code fence, prose around the object and trailing commas are mended. Content is
/// never rewritten.
fn repair(text: &str) -> Option<Value> {
    let t = text.trim();
    let t = match t.strip_prefix("```") {
        Some(rest) => {
            let rest = rest.strip_prefix("json").unwrap_or(rest);
            rest.trim_end().strip_suffix("```").unwrap_or(rest)
        }
        None => t,
    };
    let sliced = match (t.find('{'), t.rfind('}')) {
        (Some(a), Some(b)) if b > a => &t[a..=b],
        _ => return None,
    };
    serde_json::from_str::<Value>(sliced)
        .ok()
        .or_else(|| serde_json::from_str(&strip_trailing_commas(sliced)).ok())
        .filter(Value::is_object)
}

/// A comma before `}` or `]`, outside a string, goes.
fn strip_trailing_commas(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len());
    let (mut in_string, mut escaped) = (false, false);
    for (i, &ch) in chars.iter().enumerate() {
        if !in_string && ch == ',' {
            let next = chars[i + 1..].iter().find(|c| !c.is_whitespace());
            if matches!(next, Some('}' | ']')) {
                continue;
            }
        }
        out.push(ch);
        if escaped {
            escaped = false;
        } else if ch == '\\' && in_string {
            escaped = true;
        } else if ch == '"' {
            in_string = !in_string;
        }
    }
    out
}
