//! Finds the reviewer's latest coding-tool session for a checkout, so a guide can be written against their plan.
//!
//! Claude Code keeps one JSONL transcript per session in `~/.claude/projects/<slug>/`; Codex keeps rollouts under
//! `$CODEX_HOME/sessions/YYYY/MM/DD/`, each opening with a `session_meta` record that names its working directory and
//! branch. Record shapes: RUN/research/codex-sessions.md.
use std::fs;
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use serde_json::Value;

use super::words::Words;
use super::{Plan, open_regular};
use crate::harness::Harness;

const MAX_AGE_SECS: u64 = 14 * 24 * 60 * 60;
/// How many of the newest sessions are read: older ones are rarely the plan, and each can be megabytes.
const MAX_CHECKED: usize = 12;
/// Codex nests sessions by date; deeper folders are not its own.
const CODEX_DEPTH: usize = 4;
/// A `session_meta` line can carry the tool's whole base instructions.
const META_BYTES: u64 = 1024 * 1024;
/// A longer record is a tool's output or a pasted file, never words worth keeping: it is skipped unread.
const LINE_BYTES: usize = 4 * 1024 * 1024;

struct Session {
    harness: Harness,
    path: PathBuf,
    modified: u64,
    /// A Codex session names its branch once, in its first record.
    branch: Option<String>,
}

/// The reviewer's words from the newest session on `branch` among the newest few for this checkout, else from the
/// newest session with any of their words. None when there is nothing to find.
pub(super) fn latest(
    home: &Path,
    codex: &Path,
    root: &Path,
    branch: &str,
    now: u64,
) -> Option<Plan> {
    let real_root = fs::canonicalize(root).ok();
    let in_root = |cwd: &Path| {
        cwd.starts_with(root)
            || real_root
                .as_deref()
                .is_some_and(|real| fs::canonicalize(cwd).is_ok_and(|c| c.starts_with(real)))
    };
    let mut sessions = claude_sessions(home, root);
    sessions.extend(codex_sessions(codex, root, real_root.as_deref(), now));
    sessions.retain(|s| now.saturating_sub(s.modified) < MAX_AGE_SECS);
    sessions.sort_by_key(|s| std::cmp::Reverse(s.modified));
    let mut fallback = None;
    for session in sessions.into_iter().take(MAX_CHECKED) {
        let Some(file) = open_regular(&session.path) else {
            continue;
        };
        let records = lines(file);
        let (words, on_branch) = match session.harness {
            Harness::Claude => {
                let (words, on_branch, cwd) = claude_words(records, branch);
                // Two checkouts can share a slug (`a-b` and `a/b`): the session must have run in this one.
                if !cwd.is_some_and(|cwd| in_root(&cwd)) {
                    continue;
                }
                (words, on_branch)
            }
            Harness::Codex => (codex_words(records), false),
        };
        if words.is_empty() {
            continue;
        }
        let on_branch = on_branch || session.branch.as_deref() == Some(branch);
        if on_branch || branch.is_empty() {
            return Some(plan(&session, &words));
        }
        fallback.get_or_insert((session, words));
    }
    fallback.map(|(session, words)| plan(&session, &words))
}

/// The id of the newest `harness` session that ran in `root`, preferring one on `branch`
/// among the newest few; see `context::latest_session`.
pub(super) fn latest_session(
    home: &Path,
    codex: &Path,
    root: &Path,
    branch: &str,
    harness: Harness,
    now: u64,
) -> Option<String> {
    let real_root = fs::canonicalize(root).ok();
    let mut sessions: Vec<(Session, String)> = match harness {
        Harness::Claude => claude_sessions(home, root)
            .into_iter()
            .filter_map(|s| {
                let id = s.path.file_stem()?.to_str()?.to_owned();
                Some((s, id))
            })
            .collect(),
        Harness::Codex => codex_sessions(codex, root, real_root.as_deref(), now)
            .into_iter()
            .filter_map(|s| {
                let id = codex_meta(&s.path)?["id"].as_str()?.to_owned();
                Some((s, id))
            })
            .collect(),
    };
    sessions
        .retain(|(s, id)| now.saturating_sub(s.modified) < MAX_AGE_SECS && super::session_id(id));
    sessions.sort_by_key(|(s, _)| std::cmp::Reverse(s.modified));
    let mut fallback = None;
    for (session, id) in sessions.into_iter().take(MAX_CHECKED) {
        let on_branch = match harness {
            Harness::Claude => {
                let Some(file) = open_regular(&session.path) else {
                    continue;
                };
                let (on_branch, cwd) = claude_place(lines(file), branch);
                // Two checkouts can share a slug (`a-b` and `a/b`): the session must have run in this one.
                let here = cwd.is_some_and(|cwd| {
                    cwd.starts_with(root)
                        || real_root.as_deref().is_some_and(|real| {
                            fs::canonicalize(&cwd).is_ok_and(|c| c.starts_with(real))
                        })
                });
                if !here {
                    continue;
                }
                on_branch
            }
            Harness::Codex => session.branch.as_deref() == Some(branch),
        };
        if on_branch || branch.is_empty() {
            return Some(id);
        }
        fallback.get_or_insert(id);
    }
    fallback
}

/// Whether a transcript's record names `branch`, and the folder the session started in.
fn claude_place(transcript: impl Iterator<Item = String>, branch: &str) -> (bool, Option<PathBuf>) {
    let mut on_branch = false;
    let mut cwd = None;
    for line in transcript {
        let Ok(record) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        on_branch |= record["gitBranch"].as_str() == Some(branch);
        if cwd.is_none() {
            cwd = record["cwd"].as_str().map(PathBuf::from);
        }
        if on_branch && cwd.is_some() {
            break;
        }
    }
    (on_branch, cwd)
}

fn plan(session: &Session, words: &Words) -> Plan {
    let (text, messages) = words.capped();
    Plan {
        harness: session.harness,
        modified: session.modified,
        messages,
        text,
    }
}

fn modified(path: &Path) -> Option<u64> {
    let meta = fs::symlink_metadata(path).ok()?;
    if !meta.is_file() {
        return None;
    }
    Some(
        meta.modified()
            .ok()?
            .duration_since(UNIX_EPOCH)
            .ok()?
            .as_secs(),
    )
}

/// Claude Code's folder for a project: the absolute path with every character other than a letter or digit as `-`.
fn claude_sessions(home: &Path, root: &Path) -> Vec<Session> {
    let slug: String = root
        .to_string_lossy()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect();
    let Ok(entries) = fs::read_dir(home.join(".claude").join("projects").join(slug)) else {
        return Vec::new();
    };
    entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "jsonl"))
        .filter_map(|path| {
            Some(Session {
                harness: Harness::Claude,
                modified: modified(&path)?,
                path,
                branch: None,
            })
        })
        .collect()
}

/// The reviewer's words, whether a record names `branch`, and the folder the session started in (its first `cwd`).
fn claude_words(
    transcript: impl Iterator<Item = String>,
    branch: &str,
) -> (Words, bool, Option<PathBuf>) {
    let mut words = Words::default();
    let mut on_branch = false;
    let mut cwd = None;
    let mut pending_plans: std::collections::HashMap<String, String> =
        std::collections::HashMap::new();
    for line in transcript {
        let Ok(record) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        on_branch |= record["gitBranch"].as_str() == Some(branch);
        if cwd.is_none() {
            cwd = record["cwd"].as_str().map(PathBuf::from);
        }
        // A subagent's turns: its "user" is the main agent.
        if record["isSidechain"].as_bool() == Some(true) {
            continue;
        }
        let content = &record["message"]["content"];
        match record["type"].as_str() {
            Some("user") => {
                if let Some(text) = content.as_str() {
                    words.reviewer(text);
                }
                for part in content.as_array().into_iter().flatten() {
                    match part["type"].as_str() {
                        Some("text") => words.reviewer(part["text"].as_str().unwrap_or_default()),
                        Some("tool_result") => {
                            let result_text = tool_text(&part["content"]);
                            if let Some(plan) = part["tool_use_id"]
                                .as_str()
                                .and_then(|id| pending_plans.remove(id))
                            {
                                if part["is_error"].as_bool() != Some(true)
                                    && claude_plan_approved(&result_text)
                                {
                                    let approved =
                                        claude_edited_plan(&result_text).unwrap_or(plan.as_str());
                                    words.plan(approved);
                                }
                            } else {
                                words.tool_result(&result_text);
                            }
                        }
                        _ => {}
                    }
                }
            }
            Some("assistant") => {
                for part in content.as_array().into_iter().flatten() {
                    if let Some(text) = part["text"].as_str().filter(|_| part["type"] == "text") {
                        words.agent(text);
                    }
                    if part["type"] == "tool_use"
                        && part["name"] == "ExitPlanMode"
                        && let Some(id) = part["id"].as_str()
                        && let Some(plan) = part["input"]["plan"].as_str()
                    {
                        pending_plans.insert(id.to_owned(), plan.to_owned());
                    }
                }
            }
            _ => {}
        }
    }
    (words, on_branch, cwd)
}

const EDITED_PLAN_MARKER: &str = "Approved Plan (edited by user):";

fn claude_plan_approved(result: &str) -> bool {
    let (header, has_edited) = match result.split_once(EDITED_PLAN_MARKER) {
        Some((head, _)) => (head, true),
        None => (result, false),
    };
    let lower = header.to_ascii_lowercase();
    !lower.contains("doesn't want to proceed")
        && !lower.contains("rejected")
        && (has_edited || lower.contains("approved") || lower.contains("start coding"))
}

fn claude_edited_plan(result: &str) -> Option<&str> {
    let (_, rest) = result.split_once(EDITED_PLAN_MARKER)?;
    let edited = rest.trim();
    (!edited.is_empty()).then_some(edited)
}

fn tool_text(content: &Value) -> String {
    match content {
        Value::String(text) => text.clone(),
        Value::Array(parts) => parts
            .iter()
            .map(|p| p["text"].as_str().unwrap_or_default())
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

/// Codex rollouts from the last two weeks whose session ran in `root`, leaving out subagents (their "user" is another
/// agent).
fn codex_sessions(codex: &Path, root: &Path, real_root: Option<&Path>, now: u64) -> Vec<Session> {
    let mut found = Vec::new();
    let mut dirs = vec![(codex.join("sessions"), 0)];
    while let Some((dir, depth)) = dirs.pop() {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            if kind.is_dir() && depth < CODEX_DEPTH {
                dirs.push((path, depth + 1));
            } else if kind.is_file()
                && path.extension().is_some_and(|x| x == "jsonl")
                && let Some(modified) = modified(&path)
                && now.saturating_sub(modified) < MAX_AGE_SECS
                && let Some(meta) = codex_meta(&path).filter(|meta| ran_in(meta, root, real_root))
            {
                let branch = meta["git"]["branch"].as_str().map(str::to_owned);
                found.push(Session {
                    harness: Harness::Codex,
                    path,
                    modified,
                    branch,
                });
            }
        }
    }
    found
}

/// The `session_meta` payload a rollout opens with.
fn codex_meta(path: &Path) -> Option<Value> {
    let mut first = String::new();
    BufReader::new(open_regular(path)?.take(META_BYTES))
        .read_line(&mut first)
        .ok()?;
    let record: Value = serde_json::from_str(&first).ok()?;
    (record["type"] == "session_meta").then(|| record["payload"].clone())
}

fn ran_in(meta: &Value, root: &Path, real_root: Option<&Path>) -> bool {
    if meta["thread_source"] == "subagent" || meta["source"].get("subagent").is_some() {
        return false;
    }
    let Some(cwd) = meta["cwd"].as_str().map(Path::new) else {
        return false;
    };
    cwd == root || real_root.is_some_and(|real| fs::canonicalize(cwd).is_ok_and(|c| c == real))
}

fn codex_words(rollout: impl Iterator<Item = String>) -> Words {
    let mut words = Words::default();
    let mut pending_plan: Option<String> = None;
    for line in rollout {
        let Ok(record) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        let payload = &record["payload"];
        if record["type"] != "response_item" || payload["type"] != "message" {
            continue;
        }
        let parts = payload["content"].as_array().into_iter().flatten();
        match payload["role"].as_str() {
            Some("user") => {
                for part in parts.filter(|p| p["type"] == "input_text") {
                    let text = part["text"].as_str().unwrap_or_default();
                    if let Some(plan) = pending_plan.take()
                        && codex_plan_accepted(text)
                    {
                        words.plan(&plan);
                    }
                    words.reviewer(text);
                }
            }
            Some("assistant") => {
                for text in parts
                    .filter(|p| p["type"] == "output_text")
                    .filter_map(|p| p["text"].as_str())
                {
                    words.agent(text);
                    // Hold a proposed plan until the reviewer's next message accepts it.
                    if let Some(plan) = between(text, "<proposed_plan>", "</proposed_plan>") {
                        pending_plan = Some(plan.trim().to_owned());
                    }
                }
            }
            _ => {}
        }
    }
    words
}

fn codex_plan_accepted(reply: &str) -> bool {
    let lower = reply.trim().to_ascii_lowercase();
    if lower.is_empty() {
        return false;
    }
    if lower.starts_with("please implement this plan") {
        return true;
    }
    let trimmed = lower.trim_end_matches(['.', '!', ' ']);
    matches!(
        trimmed,
        "yes"
            | "yep"
            | "yeah"
            | "y"
            | "ok"
            | "okay"
            | "sure"
            | "go ahead"
            | "proceed"
            | "approved"
            | "approve"
            | "looks good"
            | "lgtm"
            | "sounds good"
            | "do it"
            | "let's do it"
            | "implement"
            | "implement it"
            | "implement the plan"
    )
}

fn between<'a>(text: &'a str, open: &str, close: &str) -> Option<&'a str> {
    let start = text.find(open)? + open.len();
    let end = text[start..].find(close)? + start;
    Some(&text[start..end])
}

/// The file's lines, each read up to [`LINE_BYTES`]: a longer one is skipped, a read error ends them.
fn lines(file: fs::File) -> impl Iterator<Item = String> {
    let mut reader = BufReader::new(file);
    let mut line = Vec::new();
    std::iter::from_fn(move || {
        loop {
            line.clear();
            let read = (&mut reader)
                .take(LINE_BYTES as u64 + 1)
                .read_until(b'\n', &mut line)
                .ok()?;
            if read == 0 {
                return None;
            }
            if line.len() > LINE_BYTES && line.last() != Some(&b'\n') {
                skip_line(&mut reader)?;
                continue;
            }
            let text = String::from_utf8_lossy(&line);
            return Some(text.trim_end_matches(['\n', '\r']).to_owned());
        }
    })
}

/// Reads past the rest of the current line.
fn skip_line(reader: &mut impl BufRead) -> Option<()> {
    loop {
        let buf = reader.fill_buf().ok()?;
        if buf.is_empty() {
            return Some(());
        }
        if let Some(at) = buf.iter().position(|&b| b == b'\n') {
            reader.consume(at + 1);
            return Some(());
        }
        let len = buf.len();
        reader.consume(len);
    }
}
