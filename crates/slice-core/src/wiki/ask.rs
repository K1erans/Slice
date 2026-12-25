//! Asking a coding tool for a structured answer about a repository: the prompt's untrusted parts, the one retry, and
//! the answer's JSON.

use super::copy::CleanCopy;
use super::plan::{JobKind, JobUse, RunJob, Runner, Worked};
use crate::job::{JobErrorKind, JobOutput, JobRequest, Policy, error};
use serde_json::Value;
use std::time::Instant;

/// How long one job may take.
const LIMIT_SECS: u64 = 600;
/// How often a job is tried.
pub const TRIES: usize = 2;

/// A job in `copy` that answers in the shape of `schema`. Claude Code may read files in the copy and nowhere else, without
/// those that `skip` (globs) matches. Codex can't be held to that: it reads what its read-only sandbox reads.
pub fn job(
    runner: &Runner,
    copy: &CleanCopy,
    skip: Vec<String>,
    prompt: String,
    schema: Value,
) -> JobRequest {
    JobRequest {
        harness: runner.harness,
        model: runner.model.clone(),
        effort: runner.effort.clone(),
        cwd: copy.root.clone(),
        prompt,
        schema: Some(schema),
        policy: Policy::CleanCopy {
            checkout: copy.repo.clone(),
            skip,
        },
        limit_secs: LIMIT_SECS,
    }
}

/// Runs `job` until `read` takes its answer, twice at most. A usage limit, a sign-out, a missing tool or a cancel
/// ends it at once.
pub fn ask<T>(
    run: &mut RunJob,
    kind: JobKind,
    job: &JobRequest,
    read: impl Fn(&Value) -> Option<T>,
) -> Worked<T> {
    let read = |answer: &Value| read(answer).ok_or_else(String::new);
    ask_telling(run, kind, TRIES, |_| job.clone(), read)
}

/// As [`ask`], `tries` times at most (one or more). `read` says what is wrong with an answer it doesn't take, and `job`
/// makes the next request with it.
pub fn ask_telling<T>(
    run: &mut RunJob,
    kind: JobKind,
    tries: usize,
    job: impl Fn(Option<&str>) -> JobRequest,
    read: impl Fn(&Value) -> Result<T, String>,
) -> Worked<T> {
    use JobErrorKind::{Cancelled, InvalidOutput, Limited, NotInstalled, SignedOut};
    let mut jobs = Vec::new();
    let mut wrong: Option<String> = None;
    loop {
        let request = job(wrong.as_deref());
        let harness = request.harness;
        let started = Instant::now();
        let reply = run(request);
        let secs = started.elapsed().as_secs();
        let usage = reply.as_ref().ok().and_then(|output| output.usage);
        let result = reply.and_then(|output| {
            answer(&output, &read).map_err(|why| {
                wrong = Some(why);
                error(harness, InvalidOutput, None)
            })
        });
        let failed = result.as_ref().err().map(|e| e.kind);
        // Without the tool, no job ran.
        if failed != Some(NotInstalled) {
            jobs.push(JobUse {
                kind,
                usage,
                secs,
                ok: failed.is_none(),
            });
        }
        let ends = matches!(
            failed,
            None | Some(Limited | SignedOut | NotInstalled | Cancelled)
        );
        if ends || jobs.len() >= tries {
            return Worked { result, jobs };
        }
    }
}

/// What `read` takes from the structured answer, or else from the text once repaired.
fn answer<T>(output: &JobOutput, read: impl Fn(&Value) -> Result<T, String>) -> Result<T, String> {
    let structured = output.structured.as_ref().map(&read);
    let wrong = match structured {
        Some(Ok(taken)) => return Ok(taken),
        Some(Err(wrong)) => Some(wrong),
        None => None,
    };
    match repaired(&output.text) {
        Some(value) => read(&value).map_err(|new| wrong.unwrap_or(new)),
        None => Err(wrong.unwrap_or_else(|| "It wasn't JSON.".into())),
    }
}

/// Near-JSON as an object: a code fence or prose around it and trailing commas go. Content is never rewritten.
fn repaired(text: &str) -> Option<Value> {
    let object = text.get(text.find('{')?..=text.rfind('}')?)?;
    serde_json::from_str(object)
        .or_else(|_| serde_json::from_str(&without_trailing_commas(object)))
        .ok()
}

/// A comma before `}` or `]`, outside a string, goes.
fn without_trailing_commas(json: &str) -> String {
    let mut out = String::with_capacity(json.len());
    let (mut in_string, mut escaped) = (false, false);
    for (i, c) in json.char_indices() {
        if in_string {
            in_string = escaped || c != '"';
            escaped = c == '\\' && !escaped;
        } else if c == '"' {
            in_string = true;
        } else if c == ',' && json[i + 1..].trim_start().starts_with(['}', ']']) {
            continue;
        }
        out.push(c);
    }
    out
}

/// `template` with each `{{name}}` replaced. A value is never searched for names, so repository text can't pull in
/// another part.
pub fn fill(template: &str, values: &[(&str, &str)]) -> String {
    let mut parts = template.split("{{");
    let mut out = parts.next().unwrap_or_default().to_owned();
    for part in parts {
        let (name, rest) = part.split_once("}}").expect("a template closes its names");
        let value = values.iter().find(|(n, _)| *n == name);
        out.push_str(value.expect("a template's names have values").1);
        out.push_str(rest);
    }
    out
}

/// `text` in a code fence longer than any run of backticks in it, so untrusted text can't close the fence. At most
/// `max` bytes with the fence: what is past that is cut.
pub fn fenced(lang: &str, text: &str, max: usize) -> String {
    let mut keep = text.len().min(max);
    loop {
        let shown = cut(text, keep);
        let longest = shown.split(|c| c != '`').map(str::len).max().unwrap_or(0);
        let fence = "`".repeat(longest.max(2) + 1);
        let block = format!("{fence}{lang}\n{}\n{fence}", shown.trim_end_matches('\n'));
        let over = block.len().saturating_sub(max);
        if over == 0 || keep == 0 {
            return block;
        }
        keep = keep.saturating_sub(over);
    }
}

/// The first `keep` bytes of `text`, whole lines when there are any, and a line saying that it was cut.
fn cut(text: &str, keep: usize) -> String {
    if text.len() <= keep {
        return text.to_owned();
    }
    let kept = &text[..text.floor_char_boundary(keep)];
    let kept = kept.rfind('\n').map_or(kept, |end| &kept[..end]);
    format!("{kept}\n… (cut here)")
}
