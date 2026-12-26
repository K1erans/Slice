//! The merge App on a server, over the user's own `ssh` (AM-32 to AM-35). Shared SSH transport, staging,
//! installation, upgrade, uninstall, status, and error formatting live in [`super::app_ssh`].

use super::app_ssh::RemoteAppSpec;
use super::script::{self, MISSING, Merge, Script, command};
use super::servers::{Platform, Program};
use super::{Candidate, ssh};
use crate::local::Result;
use crate::remote::Host;
use slice_core::merge_app::{AppName, Entry, Grant, Login, RepoName, Status};

pub use super::app_ssh::InstallFailed;
/// The id of an upload [`stage`] made, which [`install`] runs.
pub use super::script::BuildId;

#[cfg(test)]
mod tests;

const SPEC: RemoteAppSpec = RemoteAppSpec {
    label: "merge App",
    program: Program {
        folder: "merge-app",
        file: "slice-merge",
        embedded,
    },
    keep: 1 << 20,
    upload: |id| Script::MergeUpload(id),
    install: |id| Script::MergeInstall(id),
    upgrade: |id, app| Script::MergeUpgrade(id, app),
    uninstall: |app| Script::Merge(app, Merge::Uninstall),
    status: |app| Script::Merge(app, Merge::Status),
};

/// Where this build of Slice looks for `slice-merge`, in order: built in (feature `embedded-merge-app`),
/// `<config dir>/merge-app/<platform>/slice-merge`, `<exe dir>/merge-app/<platform>/slice-merge`, then a
/// `slice-merge` next to `slice` for Slice's own platform.
pub fn candidates() -> Vec<Candidate> {
    SPEC.program.candidates()
}

#[cfg(feature = "embedded-merge-app")]
fn embedded(platform: Platform) -> Option<&'static [u8]> {
    use super::servers::{Arch, Os};
    match (platform.os, platform.arch) {
        (Os::Linux, Arch::X86_64) => Some(include_bytes!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/target/merge-app/linux-x86_64/slice-merge"
        ))),
        (Os::Linux, Arch::Aarch64) => Some(include_bytes!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/target/merge-app/linux-aarch64/slice-merge"
        ))),
        (Os::MacOs, Arch::Aarch64) => Some(include_bytes!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/target/merge-app/macos-aarch64/slice-merge"
        ))),
        (Os::MacOs, Arch::X86_64) => None,
    }
}

#[cfg(not(feature = "embedded-merge-app"))]
fn embedded(_: Platform) -> Option<&'static [u8]> {
    None
}

#[cfg(test)]
pub fn deploy(host: &Host, grant: &Grant, binaries: &[Candidate]) -> Result<Status> {
    let id = stage(host, binaries)?;
    install(host, &id, grant).map_err(|failed| failed.error)
}

pub fn stage(host: &Host, binaries: &[Candidate]) -> Result<BuildId> {
    SPEC.stage(host, binaries)
}

pub fn install(
    host: &Host,
    id: &BuildId,
    grant: &Grant,
) -> std::result::Result<Status, InstallFailed> {
    SPEC.install(host, id, grant)
}

/// An App `slice-merge apps` lists on a server.
#[derive(Clone, Debug, PartialEq, Eq, serde::Deserialize)]
pub struct OnServer {
    pub app: AppName,
    pub app_id: u64,
    #[serde(default)]
    pub code_fingerprint: Option<String>,
}

pub fn apps(host: &Host, id: &BuildId) -> Result<Vec<OnServer>> {
    let done = SPEC.run(host, &command(Script::MergeApps(id)), &[])?;
    match done.code {
        Some(0) => (done.stdout.lines().rev())
            .map(str::trim)
            .find(|l| !l.is_empty())
            .and_then(|line| serde_json::from_str(line).ok())
            .ok_or_else(|| SPEC.unreadable(host)),
        Some(MISSING) => Ok(Vec::new()),
        code => Err(SPEC.failure(host, code, &done.stderr)),
    }
}

pub fn uninstall(host: &Host, app: &AppName) -> Result<()> {
    SPEC.uninstall(host, app)
}

pub fn upgrade(host: &Host, app: &AppName, binaries: &[Candidate]) -> Result<Status> {
    SPEC.upgrade(host, app, binaries)
}

pub fn status(host: &Host, app: &AppName) -> Result<Status> {
    SPEC.status(host, app)
}

/// Pauses `repo` (`None`: everything) for `app` on `host`, as `by`; with `keep_updating_branches` the App still
/// brings branches up to date while paused.
pub fn pause(
    host: &Host,
    app: &AppName,
    repo: Option<&RepoName>,
    by: &Login,
    keep_updating_branches: bool,
) -> Result<()> {
    let what = Merge::Pause(repo, by, keep_updating_branches);
    let done = SPEC.run(host, &command(Script::Merge(app, what)), &[])?;
    match done.code {
        Some(0) => Ok(()),
        Some(c)
            if keep_updating_branches
                && c != 255
                && !script::refused(c)
                && ssh::last_line(&done.stderr)
                    .is_some_and(|line| line.starts_with("slice-merge: usage:")) =>
        {
            Err(format!(
                "The merge App on {} is too old to keep updating branches while paused. Upgrade it, then pause again.",
                host.as_str()
            ))
        }
        code => Err(SPEC.failure(host, code, &done.stderr)),
    }
}

pub fn resume(host: &Host, app: &AppName, repo: Option<&RepoName>, by: &Login) -> Result<()> {
    SPEC.run_ok(host, Script::Merge(app, Merge::Resume(repo, by)))
        .map(drop)
}

pub fn log(host: &Host, app: &AppName, repo: &RepoName, limit: usize) -> Result<Vec<Entry>> {
    if limit == 0 {
        return Ok(Vec::new());
    }
    let done = SPEC.run_ok(host, Script::Merge(app, Merge::Log(repo, limit)))?;
    Ok(done
        .stdout
        .lines()
        .filter_map(|line| serde_json::from_str(line.trim()).ok())
        .collect())
}
