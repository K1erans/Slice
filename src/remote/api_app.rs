//! The API Bot App (`slice-api`) on a server, over the user's own `ssh`. Shared SSH transport, staging,
//! installation, upgrade, uninstall, status, and error formatting live in [`super::app_ssh`].

use super::app_ssh::{InstallFailed, RemoteAppSpec, leaks};
use super::script::{Api, Script, command};
use super::servers::{Platform, Program};
use super::{Candidate, ssh};
use crate::local::Result;
use crate::remote::Host;
use slice_core::merge_app::{AppName, Grant, Login, RepoName, Secret, Status};

pub use super::script::BuildId;
pub use slice_core::api_bot::{
    ApiLogEntry, ExportView as ExportedState, PendingFeedEntry, ServerWarning,
};

const SPEC: RemoteAppSpec = RemoteAppSpec {
    label: "API Bot App",
    program: Program {
        folder: "api-app",
        file: "slice-api",
        embedded,
    },
    keep: 4 << 20,
    upload: |id| Script::ApiUpload(id),
    install: |id| Script::ApiInstall(id),
    upgrade: |id, app| Script::ApiUpgrade(id, app),
    uninstall: |app| Script::Api(app, Api::Uninstall),
    status: |app| Script::Api(app, Api::Status),
};

pub fn candidates() -> Vec<Candidate> {
    SPEC.program.candidates()
}

#[cfg(feature = "embedded-api-app")]
fn embedded(platform: Platform) -> Option<&'static [u8]> {
    use super::servers::{Arch, Os};
    match (platform.os, platform.arch) {
        (Os::Linux, Arch::X86_64) => Some(include_bytes!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/target/api-app/linux-x86_64/slice-api"
        ))),
        (Os::Linux, Arch::Aarch64) => Some(include_bytes!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/target/api-app/linux-aarch64/slice-api"
        ))),
        (Os::MacOs, Arch::Aarch64) => Some(include_bytes!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/target/api-app/macos-aarch64/slice-api"
        ))),
        (Os::MacOs, Arch::X86_64) => None,
    }
}

#[cfg(not(feature = "embedded-api-app"))]
fn embedded(_: Platform) -> Option<&'static [u8]> {
    None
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

pub fn uninstall(host: &Host, app: &AppName) -> Result<()> {
    SPEC.uninstall(host, app)
}

pub fn upgrade(host: &Host, app: &AppName, binaries: &[Candidate]) -> Result<Status> {
    SPEC.upgrade(host, app, binaries)
}

pub fn status(host: &Host, app: &AppName) -> Result<Status> {
    SPEC.status(host, app)
}

pub fn export(host: &Host, app: &AppName) -> Result<ExportedState> {
    parse_json_last_line(host, SPEC.run_ok(host, Script::Api(app, Api::Export))?.stdout)
}

pub fn poll_once(host: &Host, app: &AppName) -> Result<ExportedState> {
    parse_json_last_line(host, SPEC.run_ok(host, Script::Api(app, Api::PollOnce))?.stdout)
}

pub fn pause(host: &Host, app: &AppName, repo: Option<&RepoName>, by: &Login) -> Result<()> {
    SPEC.run_ok(host, Script::Api(app, Api::Pause(repo, by)))
        .map(drop)
}

pub fn resume(host: &Host, app: &AppName, repo: Option<&RepoName>, by: &Login) -> Result<()> {
    SPEC.run_ok(host, Script::Api(app, Api::Resume(repo, by)))
        .map(drop)
}

pub fn pause_api(host: &Host, app: &AppName, api_id: &str, by: &Login) -> Result<()> {
    check_api_id(api_id)?;
    SPEC.run_ok(host, Script::Api(app, Api::PauseApi(api_id, by)))
        .map(drop)
}

pub fn resume_api(host: &Host, app: &AppName, api_id: &str, by: &Login) -> Result<()> {
    check_api_id(api_id)?;
    SPEC.run_ok(host, Script::Api(app, Api::ResumeApi(api_id, by)))
        .map(drop)
}

pub fn confirm_drop(host: &Host, app: &AppName, api_id: &str) -> Result<()> {
    check_api_id(api_id)?;
    SPEC.run_ok(host, Script::Api(app, Api::ConfirmDrop(api_id)))
        .map(drop)
}

pub fn secret_set(
    host: &Host,
    app: &AppName,
    name: &str,
    allowed_host: Option<&str>,
    value: &Secret,
) -> Result<()> {
    if !slice_core::api_bot::valid_auth_env(name) {
        return Err(format!(
            "Secret name `{name}` must use uppercase letters, digits, and `_`."
        ));
    }
    let clean_host = allowed_host
        .map(str::trim)
        .filter(|h| !h.is_empty())
        .map(|h| {
            h.split_once("://")
                .map(|(_, rest)| rest)
                .unwrap_or(h)
                .split(['/', '?', '#'])
                .next()
                .unwrap_or("")
                .to_ascii_lowercase()
        });
    if let Some(ref h) = clean_host
        && (h.is_empty()
            || !h
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || ".-_:".contains(c)))
    {
        return Err(format!("Invalid allowed host `{h}`."));
    }
    let mut bytes = value.expose().as_bytes().to_vec();
    let done = SPEC.run(
        host,
        &command(Script::Api(
            app,
            Api::SecretSet(name, clean_host.as_deref()),
        )),
        &bytes,
    );
    bytes.fill(0);
    let done = done?;
    match done.code {
        Some(0) => Ok(()),
        code => {
            let err = SPEC.failure(host, code, &done.stderr);
            if leaks(&err, value) {
                Err(format!("Slice couldn't save secret {name} on {}.", host.as_str()))
            } else {
                Err(err)
            }
        }
    }
}

pub fn secret_list(host: &Host, app: &AppName) -> Result<Vec<String>> {
    parse_json_last_line(host, SPEC.run_ok(host, Script::Api(app, Api::SecretList))?.stdout)
}

pub fn log(
    host: &Host,
    app: &AppName,
    repo: Option<&RepoName>,
    limit: usize,
) -> Result<Vec<ApiLogEntry>> {
    if limit == 0 {
        return Ok(Vec::new());
    }
    let done = SPEC.run_ok(host, Script::Api(app, Api::Log(repo, limit)))?;
    Ok(done
        .stdout
        .lines()
        .filter_map(|line| serde_json::from_str(line.trim()).ok())
        .collect())
}

fn check_api_id(api_id: &str) -> Result<()> {
    if !slice_core::api_bot::manifest::valid_api_id(api_id) {
        return Err(format!("Invalid API id `{api_id}`."));
    }
    Ok(())
}

fn parse_json_last_line<T: serde::de::DeserializeOwned>(host: &Host, stdout: String) -> Result<T> {
    let line = ssh::last_line(&stdout).ok_or_else(|| SPEC.unreadable(host))?;
    serde_json::from_str(&line).map_err(|_| SPEC.unreadable(host))
}
