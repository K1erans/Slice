//! The merge App: a self-hosted GitHub App that enforces a repository's shared Slice merge rules while nobody has
//! Slice open.
//!
//! Every polling interval (and early when a webhook or a finished Jev score says so) it reads each installed
//! repository's open pull requests from GitHub, fills slice-core's [`slice_core::rules::Snapshot`] for each, asks
//! [`slice_core::rules::decide`] for the verdict, posts it as the `Slice merge` check run, and merges pull requests
//! an automatic rule makes Ready, with the head commit pinned. It holds no rule logic of its own.
//!
//! - [`config`]: the config file and the private-file check.
//! - [`github`]: REST and GraphQL with ETags; [`auth`]: the App's JWT and installation tokens.
//! - [`read`]: GitHub -> snapshots; [`act`]: check runs, merges, branch updates.
//! - [`state`]: the pause file and the decision log; [`jev`]: Jev on the server; [`webhook`]: optional deliveries.
//! - [`poll`]: the loop that ties them together.
//! - [`install`]: installs or upgrades an App on this server from a bundle Slice sends (AM-32); [`service`]: its
//!   `systemd --user` unit or launchd agent; [`status`]: what `status` prints and what the poller records;
//!   [`setup`]: `slice-merge setup` from a terminal (AM-36).
//!
//! Building for a server: `cargo build --release -p slice-merge --target x86_64-unknown-linux-musl` gives one static
//! binary. `ring` (TLS, the App's JWT, webhook signatures) compiles C, and Rust's build tools look for a musl C
//! compiler (`x86_64-linux-musl-gcc`); on a machine without one, point them at the system compiler with
//! `CC_x86_64_unknown_linux_musl=gcc`. `cargo zigbuild` brings its own, for both musl targets.

pub mod act;
pub mod auth;
pub mod config;
pub mod github;
pub mod install;
pub mod jev;
pub mod poll;
pub mod read;
pub mod service;
pub mod setup;
pub mod state;
pub mod status;
pub mod webhook;

#[cfg(test)]
pub mod testing;

/// Asks the poller to look again before its interval is up.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Wake {
    /// One repository, `owner/name`.
    Repo(String),
    /// Every installed repository (an installation changed).
    All,
}

/// The time now, in Unix seconds.
pub fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}
