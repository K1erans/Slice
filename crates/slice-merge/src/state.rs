//! AM-27 and AM-28: the state folder's pause file and decision log, shared by the running App and the `pause`,
//! `resume` and `log` commands (which Slice runs over SSH).
//!
//! Files are written whole to a temporary file and renamed into place, mode 0600, in a folder created 0700, so a
//! reader never sees half a file. The log is JSON lines, capped at two files of 4 MiB. Writers (the App and any
//! number of CLI calls) take the folder's `lock` file in turn, so a pause or the older log is never lost to a race.

use std::fs;
use std::io::{self, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

pub use slice_core::merge_app::{EVERY_REPO, Entry, Event, Pause, Pauser};

#[cfg(test)]
mod tests;

/// The pause file's name in the state folder.
const PAUSE: &str = "pause.json";
/// The current log's name.
const LOG: &str = "log.jsonl";
/// The previous log's name, replaced at each rotation.
const OLD_LOG: &str = "log.1.jsonl";
/// The lock file writers hold while they change the folder.
const LOCK: &str = "lock";
/// The size at which the current log is moved over the previous one.
const LOG_CAP: u64 = 4 * 1024 * 1024;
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
    let path = dir.join(PAUSE);
    let text = match fs::read_to_string(&path) {
        Ok(text) => text,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Pause::default()),
        Err(e) => return Err(format!("Can't read the pause file {}: {e}", path.display())),
    };
    serde_json::from_str(&text).map_err(|e| {
        format!(
            "The pause file {} is invalid ({e}). Fix or delete it, or run: slice-merge resume --all",
            path.display()
        )
    })
}

/// Pauses `repo`, or everything when `None`; with `keep_updating_branches` the App still brings branches up to date.
pub fn pause(
    dir: &Path,
    repo: Option<&str>,
    by: &str,
    keep_updating_branches: bool,
    now: i64,
) -> Result<(), String> {
    let _lock = lock(dir)?;
    let mut state = read_pause(dir)?;
    let pauser = Pauser {
        by: by.to_string(),
        at: now,
        keep_updating_branches,
    };
    match repo {
        Some(repo) => {
            state
                .repos
                .retain(|name, _| !name.eq_ignore_ascii_case(repo));
            state.repos.insert(repo.to_ascii_lowercase(), pauser);
        }
        None => state.all = Some(pauser),
    }
    write_pause(dir, &state)
}

/// Resumes `repo`, or everything (every repository too) when `None`.
pub fn resume(dir: &Path, repo: Option<&str>) -> Result<(), String> {
    let _lock = lock(dir)?;
    let state = match repo {
        Some(repo) => {
            let mut state = read_pause(dir)?;
            state
                .repos
                .retain(|name, _| !name.eq_ignore_ascii_case(repo));
            state
        }
        // Clearing everything needs no read, so it also repairs a broken file.
        None => Pause::default(),
    };
    write_pause(dir, &state)
}

fn write_pause(dir: &Path, state: &Pause) -> Result<(), String> {
    let path = dir.join(PAUSE);
    let text = serde_json::to_string_pretty(state).map_err(|e| e.to_string())?;
    create_dir(dir)
        .and_then(|()| replace(&path, text.as_bytes()))
        .map_err(|e| format!("Can't write the pause file {}: {e}", path.display()))
}

/// Creates the state folder if needed and holds its lock file (0600) until the returned file is dropped. The lock is
/// per open file, so it also keeps threads of one process apart.
fn lock(dir: &Path) -> Result<fs::File, String> {
    let path = dir.join(LOCK);
    let fail = |e: io::Error| format!("Can't lock the state folder ({}): {e}", path.display());
    create_dir(dir).map_err(fail)?;
    let file = fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .open(&path)
        .map_err(fail)?;
    file.lock().map_err(fail)?;
    Ok(file)
}

/// Creates the state folder, 0700, when it's missing.
pub(crate) fn create_dir(dir: &Path) -> io::Result<()> {
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)
}

/// Writes `data` to a temp file created 0600 beside `path`, then renames it over `path`.
pub(crate) fn replace(path: &Path, data: &[u8]) -> io::Result<()> {
    // Unique per write, so two threads replacing the same file never share a temp file.
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let tmp = path.with_extension(format!(
        "{}.{}.tmp",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    let result = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&tmp)
        .and_then(|mut file| {
            file.write_all(data)?;
            file.sync_all()?;
            fs::rename(&tmp, path)
        });
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result
}

/// Appends `entry` to `dir/log.jsonl`, first moving a full log (4 MiB) over `log.1.jsonl`.
pub fn append(dir: &Path, entry: &Entry) -> Result<(), String> {
    let path = dir.join(LOG);
    let fail = |e: io::Error| format!("Can't write the decision log {}: {e}", path.display());
    let mut line = serde_json::to_string(entry).map_err(|e| e.to_string())?;
    line.push('\n');
    let _lock = lock(dir)?;
    match fs::metadata(&path) {
        Ok(meta) if meta.is_file() && meta.len() >= LOG_CAP => {
            fs::rename(&path, dir.join(OLD_LOG)).map_err(fail)?
        }
        Ok(_) => {}
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(fail(e)),
    }
    let mut file = fs::OpenOptions::new()
        .append(true)
        .create(true)
        .mode(0o600)
        .open(&path)
        .map_err(fail)?;
    // A torn last line (a crash mid-write) would swallow this entry, so start on a fresh line.
    if ends_torn(&path).map_err(fail)? {
        line.insert(0, '\n');
    }
    // One write of the whole line, so O_APPEND keeps lines whole even beside a writer that doesn't lock.
    file.write_all(line.as_bytes()).map_err(fail)
}

/// The log's lines, oldest first, from both files; only `repo`'s (in any case) when given.
pub fn read_log(dir: &Path, repo: Option<&str>) -> Result<Vec<String>, String> {
    let mut lines = Vec::new();
    for name in [OLD_LOG, LOG] {
        let path = dir.join(name);
        let bytes = match fs::read(&path) {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            Err(e) => {
                return Err(format!(
                    "Can't read the decision log {}: {e}",
                    path.display()
                ));
            }
        };
        lines.extend(
            bytes
                .split(|&b| b == b'\n')
                .filter_map(|line| std::str::from_utf8(line).ok())
                .filter(|line| keep(line, repo))
                .map(|line| line.trim().to_string()),
        );
    }
    Ok(lines)
}

/// Whether the file at `path` is non-empty and doesn't end with a newline.
fn ends_torn(path: &Path) -> io::Result<bool> {
    use std::io::{Read, Seek, SeekFrom};
    let mut file = fs::File::open(path)?;
    if file.metadata()?.len() == 0 {
        return Ok(false);
    }
    file.seek(SeekFrom::End(-1))?;
    let mut last = [0u8];
    file.read_exact(&mut last)?;
    Ok(last[0] != b'\n')
}

/// A whole entry for `repo` (any repository when `None`); entries for [`EVERY_REPO`] belong to every repository.
fn keep(line: &str, repo: Option<&str>) -> bool {
    let Ok(entry) = serde_json::from_str::<Entry>(line) else {
        return false;
    };
    repo.is_none_or(|repo| entry.repo.eq_ignore_ascii_case(repo) || entry.repo == EVERY_REPO)
}
