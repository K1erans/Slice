//! Shared runtime for Slice's self-hosted GitHub Apps (`slice-merge`, `slice-api`, ...).
//!
//! Each App family supplies an [`AppSpec`] describing its binary name, config/state folders, env vars and service
//! naming. Everything app-agnostic lives here:
//!
//! - [`spec`]: the [`AppSpec`] descriptor.
//! - [`fs`]: private-file checks, atomic 0600 writes, 0700 folders, state locks, safe URL checks and Unix time.
//! - [`paths`]: config root, per-App folders, state folders and `--config` / `--app` path resolution.
//! - [`github`]: REST and GraphQL client with ETags and rate-limit tracking; [`auth`]: JWT and installation tokens.
//! - [`service`]: `systemd --user` units and macOS launchd agents; [`pause`]: pause file and rotating JSONL log.
//! - [`status`]: last poll record and status reporting; [`install`] & [`setup`]: manifest flow, install, upgrade, rollback and uninstall.
//! - `testing` (feature `testing`): local fake GitHub server and throwaway RSA key for tests.

pub mod auth;
pub mod cli;
pub mod fs;
pub mod github;
pub mod install;
pub mod paths;
pub mod pause;
pub mod service;
pub mod setup;
pub mod spec;
pub mod status;

#[cfg(any(test, feature = "testing"))]
pub mod testing;

pub use spec::AppSpec;

/// The time now, in Unix seconds.
pub fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}
