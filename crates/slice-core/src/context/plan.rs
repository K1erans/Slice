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

use super::Plan;
use super::words::Words;
use crate::harness::Harness;

const MAX_AGE_SECS: u64 = 14 * 24 * 60 * 60;
/// How many of the newest sessions are read: older ones are rarely the plan, and each can be megabytes.
const MAX_CHECKED: usize = 12;
/// Codex nests sessions by date; deeper folders are not its own.
const CODEX_DEPTH: usize = 4;
/// A `session_meta` line can carry the tool's whole base instructions.
const META_BYTES: u64 = 1024 * 1024;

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
    let mut sessions = claude_sessions(home, root);
    sessions.extend(codex_sessions(codex, root, now));
    sessions.retain(|s| now.saturating_sub(s.modified) < MAX_AGE_SECS);
    sessions.sort_by_key(|s| std::cmp::Reverse(s.modified));
    let mut fallback = None;
    for session in sessions.into_iter().take(MAX_CHECKED) {
        let Ok(bytes) = fs::read(&session.path) else {
            continue;
        };
        let text = String::from_utf8_lossy(&bytes);
        let (words, on_branch) = match session.harness {
            Harness::Claude => claude_words(&text, branch),
            Harness::Codex => (codex_words(&text), false),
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

fn claude_words(transcript: &str, branch: &str) -> (Words, bool) {
    let mut words = Words::default();
    let mut on_branch = false;
    for line in transcript.lines() {
        let Ok(record) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        on_branch |= record["gitBranch"].as_str() == Some(branch);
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
                        Some("tool_result") => words.tool_result(&tool_text(&part["content"])),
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
                        && let Some(plan) = part["input"]["plan"].as_str()
                    {
                        words.plan(plan);
                    }
                }
            }
            _ => {}
        }
    }
    (words, on_branch)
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
fn codex_sessions(codex: &Path, root: &Path, now: u64) -> Vec<Session> {
    let real_root = fs::canonicalize(root).ok();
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
                && let Some(meta) =
                    codex_meta(&path).filter(|meta| ran_in(meta, root, real_root.as_deref()))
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
    BufReader::new(fs::File::open(path).ok()?.take(META_BYTES))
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

fn codex_words(rollout: &str) -> Words {
    let mut words = Words::default();
    for line in rollout.lines() {
        let Ok(record) = serde_json::from_str::<Value>(line) else {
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
                    words.reviewer(part["text"].as_str().unwrap_or_default());
                }
            }
            Some("assistant") => {
                for text in parts
                    .filter(|p| p["type"] == "output_text")
                    .filter_map(|p| p["text"].as_str())
                {
                    words.agent(text);
                    // Plan mode ends its turn with the plan for the reviewer to accept.
                    if let Some(plan) = between(text, "<proposed_plan>", "</proposed_plan>") {
                        words.plan(plan.trim());
                    }
                }
            }
            _ => {}
        }
    }
    words
}

fn between<'a>(text: &'a str, open: &str, close: &str) -> Option<&'a str> {
    let start = text.find(open)? + open.len();
    let end = text[start..].find(close)? + start;
    Some(&text[start..end])
}
