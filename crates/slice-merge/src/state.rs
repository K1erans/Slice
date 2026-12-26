//! AM-27 and AM-28: the state folder's pause file, decision log, and `heads.json` (when the App first saw each open
//! pull request's head). Pause and rotating JSON-lines log storage live in [`slice_app_kit::pause`].

use crate::SPEC;
use slice_app_kit::fs::{create_dir, replace};
use std::fs;
use std::io;
use std::path::Path;

pub use slice_core::merge_app::{EVERY_REPO, Entry, Event, Pause, Pauser};

#[cfg(test)]
mod tests;

#[cfg(test)]
const PAUSE: &str = slice_app_kit::pause::PAUSE_FILE;
#[cfg(test)]
const LOG_CAP: u64 = slice_app_kit::pause::LOG_CAP;

/// The file of heads the App has seen.
const HEADS: &str = "heads.json";
/// The most heads remembered; past it the longest-seen are forgotten (their pull requests are then seen anew, later:
/// the safe side).
pub const MAX_HEADS: usize = 10_000;

/// When the App first saw each open pull request's head, kept in `heads.json` so a restart doesn't forget it. GitHub
/// doesn't record when a commit arrived on a pull request by fast-forward, so this is the App's own record: one entry
/// per pull request, replaced when its head changes and dropped when it closes.
#[derive(Debug, Default)]
pub struct HeadsSeen {
    entries: Vec<HeadSeen>,
    changed: bool,
}

/// One pull request's head and when the App first saw it there.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
struct HeadSeen {
    repo: String,
    pr: u64,
    head: String,
    /// Unix seconds.
    seen: i64,
}

impl HeadsSeen {
    /// The heads in `dir`. Missing: none. Unreadable or invalid: none, said once on stderr; every head then counts
    /// from now, which only ever makes the App wait longer.
    pub fn load(dir: &Path) -> HeadsSeen {
        let path = dir.join(HEADS);
        let entries = match fs::read(&path) {
            Ok(bytes) => serde_json::from_slice(&bytes).unwrap_or_else(|e| {
                eprintln!(
                    "slice-merge: {} is invalid ({e}); every head counts from now",
                    path.display()
                );
                Vec::new()
            }),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Vec::new(),
            Err(e) => {
                eprintln!(
                    "slice-merge: can't read {} ({e}); every head counts from now",
                    path.display()
                );
                Vec::new()
            }
        };
        HeadsSeen {
            entries,
            changed: false,
        }
    }

    /// When the App first saw `head` on pull request `pr` of `repo`: now, the first time it's asked.
    pub fn see(&mut self, repo: &str, pr: u64, head: &str, now: i64) -> i64 {
        let at = self
            .entries
            .iter()
            .position(|e| e.repo == repo && e.pr == pr);
        if let Some(i) = at {
            if self.entries[i].head == head {
                return self.entries[i].seen;
            }
            self.entries.remove(i);
        }
        self.entries.push(HeadSeen {
            repo: repo.to_string(),
            pr,
            head: head.to_string(),
            seen: now,
        });
        if self.entries.len() > MAX_HEADS
            && let Some(oldest) = (0..self.entries.len()).min_by_key(|&i| self.entries[i].seen)
        {
            self.entries.remove(oldest);
        }
        self.changed = true;
        now
    }

    /// Forgets every pull request (repository, number) `keep` says no to.
    pub fn retain(&mut self, keep: impl Fn(&str, u64) -> bool) {
        let before = self.entries.len();
        self.entries.retain(|e| keep(&e.repo, e.pr));
        self.changed |= self.entries.len() != before;
    }

    /// Writes the file when something changed since it was read or last written.
    pub fn save(&mut self, dir: &Path) -> Result<(), String> {
        if !self.changed {
            return Ok(());
        }
        let path = dir.join(HEADS);
        let text = serde_json::to_vec(&self.entries).map_err(|e| e.to_string())?;
        create_dir(dir)
            .and_then(|()| replace(&path, &text))
            .map_err(|e| format!("Can't write {}: {e}", path.display()))?;
        self.changed = false;
        Ok(())
    }
}

/// The pause file in `dir`. Missing: nothing paused. Unreadable or invalid: `Err`, which callers treat as paused.
pub fn read_pause(dir: &Path) -> Result<Pause, String> {
    slice_app_kit::pause::read_pause(&SPEC, dir)
}

/// Pauses `repo`, or everything when `None`; with `keep_updating_branches` the App still brings branches up to date.
pub fn pause(
    dir: &Path,
    repo: Option<&str>,
    by: &str,
    keep_updating_branches: bool,
    now: i64,
) -> Result<(), String> {
    slice_app_kit::pause::pause(&SPEC, dir, repo, by, keep_updating_branches, now)
}

/// Resumes `repo`, or everything (every repository too) when `None`.
pub fn resume(dir: &Path, repo: Option<&str>) -> Result<(), String> {
    slice_app_kit::pause::resume(&SPEC, dir, repo)
}

/// Appends `entry` to `dir/log.jsonl`, first moving a full log (4 MiB) over `log.1.jsonl`.
pub fn append(dir: &Path, entry: &Entry) -> Result<(), String> {
    slice_app_kit::pause::append_log(dir, entry)
}

/// The log's lines, oldest first, from both files; only `repo`'s (in any case) when given.
pub fn read_log(dir: &Path, repo: Option<&str>) -> Result<Vec<String>, String> {
    slice_app_kit::pause::read_log(dir, |line| keep(line, repo))
}

/// A whole entry for `repo` (any repository when `None`); entries for [`EVERY_REPO`] belong to every repository.
fn keep(line: &str, repo: Option<&str>) -> bool {
    let Ok(entry) = serde_json::from_str::<Entry>(line) else {
        return false;
    };
    repo.is_none_or(|repo| entry.repo.eq_ignore_ascii_case(repo) || entry.repo == EVERY_REPO)
}
