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
/// Enough bytes for 4,000 chars of any script.
const GLOSSARY_BYTES: u64 = 16 * 1024;

/// Reads the context for `root` with the user's own home folder and Codex folder (`$CODEX_HOME`).
pub fn read(root: &Path, branch: &str, paths: &[String], plan: bool) -> crate::Result<RepoContext> {
    let (home, codex, now) = own_folders();
    read_with(&home, &codex, root, branch, paths, plan, now)
}

/// The user's home folder, Codex folder (`$CODEX_HOME`, else `~/.codex`) and the time now.
fn own_folders() -> (PathBuf, PathBuf, u64) {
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
    (home, codex, now)
}

/// The id of the user's newest `harness` session in the checkout at `root` (on `branch` when one
/// is), read with their own home and Codex folders, so a connector can resume it.
pub fn session(root: &Path, branch: &str, harness: Harness) -> crate::Result<Option<String>> {
    if !root.is_dir() {
        return Err("The repository folder is missing.".into());
    }
    let (home, codex, now) = own_folders();
    Ok(latest_session(&home, &codex, root, branch, harness, now))
}

/// [`session`] with the folders and clock given. Claude Code's id is its transcript's file
/// name; Codex's is the `id` its rollout's `session_meta` names. Sessions older than two weeks,
/// and ids that aren't [`session_id`]s, are skipped.
pub fn latest_session(
    home: &Path,
    codex_home: &Path,
    root: &Path,
    branch: &str,
    harness: Harness,
    now: u64,
) -> Option<String> {
    plan::latest_session(home, codex_home, root, branch, harness, now)
}

/// A session id that is safe as one command-line word: ASCII letters, digits, `-` and `_`,
/// not starting with `-` (so it can't read as an option), at most 128 characters. Real ids
/// are UUIDs.
pub fn session_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && !id.starts_with('-')
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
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
    let bytes = read_head(&root.join("GLOSSARY.md"), GLOSSARY_BYTES)?;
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
    // A folder on the way may be a link out of the checkout too.
    let mut full = root.to_path_buf();
    for dir in rel.parent().into_iter().flat_map(Path::iter) {
        full.push(dir);
        if !fs::symlink_metadata(&full).is_ok_and(|m| m.is_dir()) {
            return false;
        }
    }
    full.push(rel.file_name().unwrap_or_default());
    let Some(head) = read_head(&full, MARKER_BYTES) else {
        return false;
    };
    if head.contains(&0) {
        return false;
    }
    head.split(|&b| b == b'\n')
        .take(MARKER_LINES)
        .any(|line| line.windows(10).any(|w| w == b"@generated"))
}

/// The regular file at `path`, never through a symlink: a link, FIFO, device or folder is None. Checked again on the
/// open file, so one swapped in between is never read either.
fn open_regular(path: &Path) -> Option<fs::File> {
    use std::os::unix::fs::MetadataExt;
    let before = fs::symlink_metadata(path)
        .ok()
        .filter(fs::Metadata::is_file)?;
    let file = fs::File::open(path).ok()?;
    let after = file.metadata().ok()?;
    (after.is_file() && after.dev() == before.dev() && after.ino() == before.ino()).then_some(file)
}

/// At most the first `max` bytes of the regular file at `path`.
fn read_head(path: &Path, max: u64) -> Option<Vec<u8>> {
    let mut head = Vec::new();
    open_regular(path)?.take(max).read_to_end(&mut head).ok()?;
    Some(head)
}

#[cfg(test)]
mod tests;
