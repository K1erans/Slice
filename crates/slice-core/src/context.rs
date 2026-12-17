//! What a guide needs from the repository's own machine: its glossary, generated-file markers and the reviewer's plan.
//!
//! It runs where the checkout is (in process, or in `slice-server` on the repository host), because that is where the
//! files and the reviewer's coding-tool sessions live. Nothing here fails on a missing or unreadable file: a file that
//! can't be read just isn't there.
use std::fs;
use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::harness::Harness;

mod plan;
mod words;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RepoContext {
    /// GLOSSARY.md at the checkout root, capped at 4,000 chars.
    pub glossary: Option<String>,
    /// Those of the asked paths with an `@generated` marker in their first 5 lines (migrations exempt).
    pub generated: Vec<String>,
    /// Only when asked.
    pub plan: Option<Plan>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Plan {
    /// Whose session.
    pub harness: Harness,
    /// Unix seconds of the session file.
    pub modified: u64,
    /// How many of the reviewer's messages were kept.
    pub messages: u32,
    /// The reviewer's own words, ≤20,000 chars, ≤3,000 per message.
    pub text: String,
}

const GLOSSARY_MAX_CHARS: usize = 4_000;
/// How many lines may hold a generated marker: tools write it in the file's header comment.
const MARKER_LINES: usize = 5;
/// Enough bytes for five lines of any header worth reading.
const MARKER_BYTES: u64 = 16 * 1024;

/// Reads the context for `root` with the user's own home folder and Codex folder (`$CODEX_HOME`).
pub fn read(root: &Path, branch: &str, paths: &[String], plan: bool) -> crate::Result<RepoContext> {
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_default();
    let codex = match std::env::var_os("CODEX_HOME") {
        Some(dir) if !dir.is_empty() => PathBuf::from(dir),
        _ => home.join(".codex"),
    };
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    read_with(&home, &codex, root, branch, paths, plan, now)
}

/// [`read`] with the home folder and clock given, for tests. Codex sessions are read from `<home>/.codex`.
pub fn read_in(
    home: &Path,
    root: &Path,
    branch: &str,
    paths: &[String],
    plan: bool,
    now: u64,
) -> crate::Result<RepoContext> {
    read_with(home, &home.join(".codex"), root, branch, paths, plan, now)
}

fn read_with(
    home: &Path,
    codex: &Path,
    root: &Path,
    branch: &str,
    paths: &[String],
    plan: bool,
    now: u64,
) -> crate::Result<RepoContext> {
    if !root.is_dir() {
        return Err("The repository folder is missing.".into());
    }
    let mut generated: Vec<String> = Vec::new();
    for path in paths {
        if !generated.contains(path) && is_generated(root, path) {
            generated.push(path.clone());
        }
    }
    Ok(RepoContext {
        glossary: glossary(root),
        generated,
        plan: if plan {
            plan::latest(home, codex, root, branch, now)
        } else {
            None
        },
    })
}

fn glossary(root: &Path) -> Option<String> {
    let bytes = fs::read(root.join("GLOSSARY.md")).ok()?;
    let text = String::from_utf8_lossy(&bytes);
    let text = text.trim();
    (!text.is_empty()).then(|| text.chars().take(GLOSSARY_MAX_CHARS).collect())
}

/// A file a tool wrote, by the marker tools put in its header. Migrations are exempt: they carry the marker too, but
/// a person reviews what they do to the data.
fn is_generated(root: &Path, path: &str) -> bool {
    let rel = Path::new(path);
    // Paths come from the diff (and over the wire from the app): never read outside the checkout.
    if path.is_empty() || !rel.components().all(|c| matches!(c, Component::Normal(_))) {
        return false;
    }
    if rel
        .parent()
        .is_some_and(|dir| dir.iter().any(|s| s == "migrations" || s == "migrate"))
    {
        return false;
    }
    let full = root.join(rel);
    if !fs::symlink_metadata(&full).is_ok_and(|m| m.is_file()) {
        return false;
    }
    let mut head = Vec::new();
    if fs::File::open(&full)
        .and_then(|f| f.take(MARKER_BYTES).read_to_end(&mut head))
        .is_err()
        || head.contains(&0)
    {
        return false;
    }
    head.split(|&b| b == b'\n')
        .take(MARKER_LINES)
        .any(|line| line.windows(10).any(|w| w == b"@generated"))
}

#[cfg(test)]
mod tests;
