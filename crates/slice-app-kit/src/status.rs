//! What `status` prints, and a poller's record of its last poll (`status.json` in the state folder: when the last
//! poll finished and its error, written whole, 0600, after every poll).

use crate::AppSpec;
use crate::fs::{create_dir, replace};
use crate::pause::{self, Pause, Pauser};
use crate::service::{self, Tools};
use serde::{Deserialize, Serialize};
use slice_core::merge_app::{Build, Status};
use std::path::Path;

#[cfg(test)]
mod tests;

/// `status.json`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PollRecord {
    /// When the last poll finished, Unix seconds.
    pub at: i64,
    /// Its error, if it failed: rate limit, network, a bad key.
    pub error: Option<String>,
}

/// The record's file name in the state folder.
const FILE: &str = "status.json";

/// Who [`read_with`] names as pausing everything when the pause file can't be read.
pub const UNREADABLE_PAUSE: &str = "an unreadable pause file";

/// Records a finished poll in `state_dir` (the poller calls this after every poll). Errors are ignored by the
/// caller: status is best effort.
pub fn record_poll(state_dir: &Path, record: &PollRecord) -> Result<(), String> {
    let path = state_dir.join(FILE);
    let text = serde_json::to_string(record).map_err(|e| e.to_string())?;
    create_dir(state_dir)
        .and_then(|()| replace(&path, text.as_bytes()))
        .map_err(|e| format!("Can't write {}: {e}", path.display()))
}

/// The last poll's record in `state_dir`: `None` before the first poll.
pub fn read_record(state_dir: &Path) -> Result<Option<PollRecord>, String> {
    let path = state_dir.join(FILE);
    match std::fs::read_to_string(&path) {
        Ok(text) => serde_json::from_str(&text).map(Some).map_err(|e| {
            format!(
                "The poll record {} is invalid ({e}); the next poll replaces it.",
                path.display()
            )
        }),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!(
            "Can't read the poll record {}: {e}.",
            path.display()
        )),
    }
}

/// The App's status with `tools` for the service manager.
///
/// `last_error` is the last poll's own error, whole. A status.json that can't be read stands in for it (the poll's
/// error is unknown then). A pause file that can't be read shows only as everything paused by [`UNREADABLE_PAUSE`],
/// as the poller treats it, so it never reads as a failed poll.
#[allow(clippy::too_many_arguments)]
pub fn read_with(
    spec: &AppSpec,
    app_id: u64,
    state_dir: &Path,
    interval_secs: u64,
    version: &str,
    build: Option<Build>,
    now: i64,
    tools: &Tools,
) -> Status {
    let app = crate::paths::app_of(spec, state_dir);
    let (last_poll, last_error) = match read_record(state_dir) {
        Ok(Some(record)) => (Some(record.at), record.error),
        Ok(None) => (None, None),
        Err(e) => (None, Some(e)),
    };
    let pause = pause::read_pause(spec, state_dir).unwrap_or_else(|_| Pause {
        all: Some(Pauser {
            by: UNREADABLE_PAUSE.into(),
            at: now,
            keep_updating_branches: false,
        }),
        ..Pause::default()
    });
    let (version, build) = if service::needs_migration(spec, &app, tools) {
        ("legacy".into(), None)
    } else {
        (version.into(), build)
    };
    Status {
        service: service::state(spec, &app, tools),
        app,
        app_id,
        version,
        build,
        interval_secs,
        last_poll,
        last_error,
        pause,
        linger: service::lingers(tools),
        now,
    }
}

/// One line per pause in `pause`, everything first: who paused what, and whether branches are still brought up to
/// date. `status` prints them after the sentence, which never mentions a pause.
pub fn pause_lines(pause: &Pause) -> Vec<String> {
    let line = |what: &str, p: &Pauser| {
        let updating = if p.keep_updating_branches {
            " Branches are still brought up to date."
        } else {
            ""
        };
        format!("{what} is paused by {}.{updating}", p.by)
    };
    let all = pause.all.iter().map(|p| line("Every repository", p));
    all.chain(pause.repos.iter().map(|(repo, p)| line(repo, p)))
        .collect()
}
