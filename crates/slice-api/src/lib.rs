//! `slice-api`: the self-hosted API Bot GitHub App.
//!
//! Runs 24/7 on your server with least-privilege GitHub permissions (`contents: read`, `issues: write`,
//! `metadata: read`), polling registered OpenAPI specs, `git_spec` files, RSS/Atom changelogs, and official SDK
//! GitHub Releases. Uses `slice-app-kit` for GitHub App auth, manifest setup, `systemd`/`launchd`, pause/resume,
//! status, and in-place upgrades with rollback.
//!
//! Built into the unified multi-call `slice-app` binary (`cargo build --release -p slice-app --target
//! x86_64-unknown-linux-musl`, installed at `~/.local/share/slice/app/slice-app` and invoked as `slice-app api …`).

pub use slice_app_kit::{auth, github, install, service, setup, status};

pub mod cache;
pub mod cli;
pub mod config;
pub mod fetch;
pub mod issues;
pub mod poll;
pub mod secrets;

use slice_core::merge_app::{Build, Owner, form_page_for_manifest};

/// Installed binary path relative to `$HOME` (shared multi-call `slice-app` binary).
pub const BIN: &str = slice_core::merge_app::BIN;
/// Staging folder relative to `$HOME`.
pub const STAGING: &str = slice_core::merge_app::STAGING;

/// `slice-api`'s server App identity and layout, shared with [`slice_app_kit`].
pub const SPEC: slice_app_kit::AppSpec = slice_app_kit::AppSpec {
    program: "slice-api",
    subcommand: "api",
    label: "API Bot App",
    bin: BIN,
    legacy_bin: slice_core::merge_app::LEGACY_API_BIN,
    staging: STAGING,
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

/// Least-privilege GitHub App manifest for `Slice API Bot (<owner>)`: `contents: read`, `issues: write`,
/// `metadata: read` — never asks for pull-request write or merge permissions.
pub fn manifest(owner: &Owner, redirect_url: &str) -> serde_json::Value {
    const PREFIX: &str = "Slice API Bot (";
    let room = 34 - PREFIX.len() - 1;
    let login: String = owner.login.chars().take(room).collect();
    let homepage = format!("https://github.com/{}", owner.login);
    serde_json::json!({
        "name": format!("{PREFIX}{login})"),
        "url": homepage,
        "hook_attributes": {"url": homepage, "active": false},
        "redirect_url": redirect_url,
        "public": false,
        "default_permissions": {
            "contents": "read",
            "issues": "write",
            "metadata": "read",
        },
        "default_events": [],
    })
}

/// HTML form page that posts [`manifest`] to GitHub's App creation endpoint.
pub fn form_page(owner: &Owner, redirect_url: &str, state: &str) -> String {
    form_page_for_manifest(owner, &manifest(owner, redirect_url).to_string(), state)
}

/// The release build this program came from (`SLICE_BUILD_NUMBER` and `SLICE_BUILD_SHA` when compiled).
pub fn build() -> Option<Build> {
    Build::from_env(
        option_env!("SLICE_BUILD_NUMBER"),
        option_env!("SLICE_BUILD_SHA"),
    )
}

/// The time now, in Unix seconds.
pub fn now() -> i64 {
    slice_app_kit::now()
}
