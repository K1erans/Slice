//! AM-33: what `slice-merge status` prints, and the poller's record of its last poll (`status.json` in the state
//! folder: when the last poll finished and its error, written whole, 0600, after every poll).

use crate::config::Config;
use crate::service::{self, Tools};
use crate::state::{self, Pause, Pauser};
use serde::{Deserialize, Serialize};
use slice_core::merge_app::{AppName, Build, Status};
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

/// Records a finished poll in `state_dir` (the poller calls this after every poll). Errors are ignored by the
/// caller: status is best effort.
pub fn record_poll(state_dir: &Path, record: &PollRecord) -> Result<(), String> {
    let path = state_dir.join(FILE);
    let text = serde_json::to_string(record).map_err(|e| e.to_string())?;
    state::create_dir(state_dir)
        .and_then(|()| state::replace(&path, text.as_bytes()))
        .map_err(|e| format!("Can't write {}: {e}", path.display()))
}

/// The last poll's record in `state_dir`: `None` before the first poll.
fn read_record(state_dir: &Path) -> Result<Option<PollRecord>, String> {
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

/// The App's status: its service (via [`crate::service::Tools::system`]), last poll, pause file and linger. `now`
/// is this server's clock.
pub fn read(config: &Config, now: i64) -> Status {
    read_with(config, now, &Tools::system())
}

/// [`read`] with `tools` for the service manager.
///
/// `last_error` is the last poll's own error, whole. A status.json that can't be read stands in for it (the poll's
/// error is unknown then). A pause file that can't be read shows only as everything paused by
/// [`UNREADABLE_PAUSE`], as the poller treats it, so it never reads as a failed poll.
pub(crate) fn read_with(config: &Config, now: i64, tools: &Tools) -> Status {
    let app = app_of(config);
    let (last_poll, last_error) = match read_record(&config.state_dir) {
        Ok(Some(record)) => (Some(record.at), record.error),
        Ok(None) => (None, None),
        Err(e) => (None, Some(e)),
    };
    let pause = state::read_pause(&config.state_dir).unwrap_or_else(|_| Pause {
        all: Some(Pauser {
            by: UNREADABLE_PAUSE.into(),
            at: now,
            keep_updating_branches: false,
        }),
        ..Pause::default()
    });
    Status {
        service: service::state(&app, tools),
        app,
        app_id: config.app_id,
        version: env!("CARGO_PKG_VERSION").into(),
        build: build(),
        interval_secs: config.interval_secs,
        last_poll,
        last_error,
        pause,
        linger: service::lingers(tools),
        now,
    }
}

/// The release build this program came from (`SLICE_BUILD_NUMBER` and `SLICE_BUILD_SHA` when it was compiled, as the
/// release workflow sets them for Slice too); `None` for a development build.
pub fn build() -> Option<Build> {
    Build::from_env(
        option_env!("SLICE_BUILD_NUMBER"),
        option_env!("SLICE_BUILD_SHA"),
    )
}

/// Who [`read`] names as pausing everything when the pause file can't be read (the poller's words).
const UNREADABLE_PAUSE: &str = "an unreadable pause file";

/// The App `config` belongs to: its state folder's name when `install` made it (`.../apps/<app>`), else
/// `slice-merge` for a config made by hand.
pub(crate) fn app_of(config: &Config) -> AppName {
    let dir = &config.state_dir;
    dir.parent()
        .filter(|p| p.file_name().is_some_and(|n| n == "apps"))
        .and_then(|_| AppName::parse(dir.file_name()?.to_str()?).ok())
        .unwrap_or_else(|| AppName::parse("slice-merge").expect("a valid App name"))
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
