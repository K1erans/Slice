//! The state folder's pause file (`pause.json`) and rotating JSON-lines log (`log.jsonl` / `log.1.jsonl`), shared
//! by the running App and its `pause`, `resume` and `log` commands.
//!
//! Files are written whole to a temporary file and renamed into place, mode 0600, in a folder created 0700, so a
//! reader never sees half a file. The log is capped at two files of 4 MiB. Writers take the folder's `lock` file in
//! turn so a pause or rotated log is never lost to a race.

use crate::AppSpec;
use crate::fs::{create_dir, lock, replace};
use serde::Serialize;
use std::fs;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;

pub use slice_core::merge_app::{EVERY_REPO, Pause, Pauser};

/// The pause file's name in the state folder.
pub const PAUSE_FILE: &str = "pause.json";
/// The current log's name.
const LOG: &str = "log.jsonl";
/// The previous log's name, replaced at each rotation.
const OLD_LOG: &str = "log.1.jsonl";
/// The size at which the current log is moved over the previous one.
pub const LOG_CAP: u64 = 4 * 1024 * 1024;

/// The pause file in `dir`. Missing: nothing paused. Unreadable or invalid: `Err`, which callers treat as paused.
pub fn read_pause(spec: &AppSpec, dir: &Path) -> Result<Pause, String> {
    let path = dir.join(PAUSE_FILE);
    let text = match fs::read_to_string(&path) {
        Ok(text) => text,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Pause::default()),
        Err(e) => return Err(format!("Can't read the pause file {}: {e}", path.display())),
    };
    serde_json::from_str(&text).map_err(|e| {
        format!(
            "The pause file {} is invalid ({e}). Fix or delete it, or run: {} resume --all",
            path.display(),
            spec.program
        )
    })
}

/// Pauses `repo`, or everything when `None`; with `keep_updating_branches` the App still brings branches up to date.
pub fn pause(
    spec: &AppSpec,
    dir: &Path,
    repo: Option<&str>,
    by: &str,
    keep_updating_branches: bool,
    now: i64,
) -> Result<(), String> {
    let _lock = lock(dir)?;
    let mut state = read_pause(spec, dir)?;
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
pub fn resume(spec: &AppSpec, dir: &Path, repo: Option<&str>) -> Result<(), String> {
    let _lock = lock(dir)?;
    let state = match repo {
        Some(repo) => {
            let mut state = read_pause(spec, dir)?;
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
    let path = dir.join(PAUSE_FILE);
    let text = serde_json::to_string_pretty(state).map_err(|e| e.to_string())?;
    create_dir(dir)
        .and_then(|()| replace(&path, text.as_bytes()))
        .map_err(|e| format!("Can't write the pause file {}: {e}", path.display()))
}

/// Appends `entry` as one JSON line to `dir/log.jsonl`, first moving a full log (4 MiB) over `log.1.jsonl`.
pub fn append_log<T: Serialize>(dir: &Path, entry: &T) -> Result<(), String> {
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

/// The log's lines, oldest first, from both files, filtered by `keep`.
pub fn read_log(dir: &Path, keep: impl Fn(&str) -> bool) -> Result<Vec<String>, String> {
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
                .filter(|line| keep(line))
                .map(|line| line.trim().to_string()),
        );
    }
    Ok(lines)
}

/// Whether the file at `path` is non-empty and doesn't end with a newline.
fn ends_torn(path: &Path) -> io::Result<bool> {
    let mut file = fs::File::open(path)?;
    if file.metadata()?.len() == 0 {
        return Ok(false);
    }
    file.seek(SeekFrom::End(-1))?;
    let mut last = [0u8];
    file.read_exact(&mut last)?;
    Ok(last[0] != b'\n')
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const API_SPEC: AppSpec = AppSpec {
        program: "slice-api",
        subcommand: "api",
        label: "API Bot App",
        bin: slice_core::merge_app::BIN,
        legacy_bin: slice_core::merge_app::LEGACY_API_BIN,
        staging: slice_core::merge_app::STAGING,
        prev_bin: slice_core::merge_app::PREV_BIN,
        dir_name: "slice-api",
        config_env: "SLICE_API_CONFIG",
        api_url_env: "SLICE_API_API_URL",
        tools_env: "SLICE_API_TOOLS",
        watch_env: "SLICE_API_WATCH_SECS",
        unit_prefix: "slice-api-",
        unit_description: "Slice API Bot App",
        launchd_prefix: "dev.slice.api.",
        default_app: "slice-api",
        setup_again: "Start Set up API Bot App again.",
    };

    #[test]
    fn pause_resume_and_broken_error_use_the_specs_program_name() {
        let dir = tempfile::tempdir().unwrap();
        pause(&API_SPEC, dir.path(), Some("Acme/Billing"), "kk", false, 10).unwrap();
        assert_eq!(
            read_pause(&API_SPEC, dir.path())
                .unwrap()
                .for_repo("acme/billing")
                .map(|p| p.by.as_str()),
            Some("kk")
        );
        resume(&API_SPEC, dir.path(), Some("ACME/BILLING")).unwrap();
        assert_eq!(read_pause(&API_SPEC, dir.path()).unwrap(), Pause::default());

        fs::write(dir.path().join(PAUSE_FILE), "{").unwrap();
        let err = read_pause(&API_SPEC, dir.path()).unwrap_err();
        assert!(err.contains("slice-api resume --all"), "{err}");
        assert!(!err.contains("slice-merge"), "{err}");
    }

    #[test]
    fn append_log_and_read_log_recover_torn_lines_and_filter() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join(LOG), "{\"torn").unwrap();
        append_log(dir.path(), &json!({"repo": "acme/a", "n": 1})).unwrap();
        append_log(dir.path(), &json!({"repo": "acme/b", "n": 2})).unwrap();
        let lines = read_log(dir.path(), |l| l.contains("\"acme/a\"")).unwrap();
        assert_eq!(lines.len(), 1);
        assert!(lines[0].contains("\"n\":1"));
    }
}
