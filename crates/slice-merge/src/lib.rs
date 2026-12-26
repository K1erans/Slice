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
//! - [`install`]: installs or upgrades an App on this server from a grant Slice sends (AM-32); [`service`]: its
//!   `systemd --user` unit or launchd agent; [`status`]: what `status` prints and what the poller records;
//!   [`setup`]: `slice-app merge setup` from a terminal (AM-36).
//!
//! Building for a server: `cargo build --release -p slice-app --target x86_64-unknown-linux-musl` produces the
//! single static multi-call `slice-app` binary (installed at `~/.local/share/slice/app/slice-app` and invoked as
//! `slice-app merge …`). `ring` (TLS, the App's JWT, webhook signatures) compiles C, and Rust's build tools look for
//! a musl C compiler (`x86_64-linux-musl-gcc`); on a machine without one, point them at the system compiler with
//! `CC_x86_64_unknown_linux_musl=gcc`. `cargo zigbuild` brings its own, for both musl targets.

pub use slice_app_kit::{auth, github, install, service, setup, status};

pub mod act;
pub mod cli;
pub mod config;
pub mod jev;
pub mod poll;
pub mod read;
pub mod state;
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

/// `slice-merge`'s server App identity and layout, shared with [`slice_app_kit`].
pub const SPEC: slice_app_kit::AppSpec = slice_app_kit::AppSpec {
    program: "slice-merge",
    subcommand: "merge",
    label: "merge App",
    bin: slice_core::merge_app::BIN,
    legacy_bin: slice_core::merge_app::LEGACY_MERGE_BIN,
    staging: slice_core::merge_app::STAGING,
    prev_bin: slice_core::merge_app::PREV_BIN,
    dir_name: "slice-merge",
    config_env: "SLICE_MERGE_CONFIG",
    api_url_env: "SLICE_MERGE_API_URL",
    tools_env: "SLICE_MERGE_TOOLS",
    watch_env: "SLICE_MERGE_WATCH_SECS",
    unit_prefix: "slice-merge-",
    unit_description: "Slice merge App",
    launchd_prefix: "dev.slice.merge.",
    default_app: "slice-merge",
    setup_again: "Start Set up merge App again.",
};

/// The release build this program came from (`SLICE_BUILD_NUMBER` and `SLICE_BUILD_SHA` when it was compiled).
pub fn build() -> Option<slice_core::merge_app::Build> {
    slice_core::merge_app::Build::from_env(
        option_env!("SLICE_BUILD_NUMBER"),
        option_env!("SLICE_BUILD_SHA"),
    )
}

/// The time now, in Unix seconds.
pub fn now() -> i64 {
    slice_app_kit::now()
}
