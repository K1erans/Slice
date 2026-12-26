//! The API Bot App (`slice-api`) on a server, over the user's own `ssh`.
//!
//! Mirrors [`super::merge_app`] for `slice-api` (`~/.local/share/slice/api/slice-api`), plus API Bot-specific
//! commands: `export`, `poll-once`, `pause --api <id>`, `resume --api <id>`, `confirm-drop <id>`,
//! `secret set <NAME>` (piping the token on stdin only), and `secret list`.

use super::merge_app::{InstallFailed, OnServer};
use super::script::{
    self, Api, CUT_OFF, IN_THE_WAY, MISSING, NOT_WRITTEN, Script, UNSAFE, command,
};
use super::servers::{self, Platform, Program};
use super::ssh::{Finished, Keep};
use super::{Candidate, Client, REQUEST, UPLOAD, ssh};
use crate::local::Result;
use crate::remote::Host;
use serde::{Deserialize, Serialize};
use slice_core::api_bot::feeds::FeedEntry;
use slice_core::api_bot::{AlertRecord, SuspiciousDrop};
use slice_core::merge_app::{AppName, Grant, Login, RepoName, Secret, Status};
use std::collections::{BTreeMap, HashSet};

pub use super::script::BuildId;

const PROGRAM: Program = Program {
    folder: "api-app",
    file: "slice-api",
    embedded,
};

pub fn candidates() -> Vec<Candidate> {
    PROGRAM.candidates()
}

fn embedded(_: Platform) -> Option<&'static [u8]> {
    None
}

/// One pending prose RSS entry exported by `slice-api`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingFeedEntry {
    pub api_id: String,
    pub source_url: String,
    pub entry: FeedEntry,
    pub fetched_at: i64,
}

/// One diagnostic warning exported by `slice-api`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerWarning {
    pub repo: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_id: Option<String>,
    pub message: String,
}

/// Subset of `slice-api`'s exported `ServerState` that Slice reads over SSH.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExportedState {
    #[serde(default)]
    pub alerts: BTreeMap<String, Vec<AlertRecord>>,
    #[serde(default)]
    pub pending_feeds: BTreeMap<String, Vec<PendingFeedEntry>>,
    #[serde(default)]
    pub held_drops: BTreeMap<String, SuspiciousDrop>,
    #[serde(default)]
    pub allow_drop_once: HashSet<String>,
    #[serde(default)]
    pub repo_apis: BTreeMap<String, Vec<String>>,
    #[serde(default)]
    pub installed_repos: Vec<String>,
    #[serde(default)]
    pub warnings: Vec<ServerWarning>,
    #[serde(default)]
    pub last_poll: Option<i64>,
}

/// One entry in `slice-api`'s JSONL log.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApiLogEntry {
    pub at: i64,
    pub repo: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_id: Option<String>,
    pub kind: String,
    pub message: String,
}

#[derive(Deserialize)]
struct Report {
    code_spent: bool,
    app: Option<AppName>,
    app_id: Option<u64>,
    #[serde(default)]
    key_saved: bool,
}

pub fn stage(host: &Host, binaries: &[Candidate]) -> Result<BuildId> {
    let client = Client::get(host);
    let transport = &client.transport;
    let platform = client.probe()?;
    let binary = servers::find(platform, binaries).ok_or_else(|| {
        format!(
            "This build of Slice has no API Bot App for {} on {}, which {} runs. Put a {} build of slice-api in {}, then try again.",
            platform.os.name(),
            platform.arch.name(),
            host.as_str(),
            platform.os.name(),
            PROGRAM.manual_text(platform)
        )
    })?;
    let id = BuildId::of(&binary);
    let upload = command(Script::ApiUpload(&id));
    let done = ssh::once(transport, host, &upload, &script::upload(&binary), UPLOAD)?;
    match done.code {
        Some(0) => Ok(id),
        code => Err(failure(host, code, &done.stderr)),
    }
}

pub fn install(
    host: &Host,
    id: &BuildId,
    grant: &Grant,
) -> std::result::Result<Status, InstallFailed> {
    let unspent = |error: String| InstallFailed {
        error,
        code_spent: false,
        app: None,
        key_saved: false,
        unsure: false,
    };
    let mut stdin = serde_json::to_vec(grant)
        .map_err(|_| unspent("Slice couldn't write the API Bot App's settings.".into()))?;
    let done = run(host, &command(Script::ApiInstall(id)), &stdin);
    stdin.fill(0);
    let done = done.map_err(|error| InstallFailed {
        unsure: true,
        ..unspent(error)
    })?;
    match done.code {
        Some(0) => Status::parse(&done.stdout).map_err(|_| InstallFailed {
            code_spent: true,
            unsure: true,
            ..unspent(unreadable(host))
        }),
        code => {
            let error = failure(host, code, &done.stderr);
            let error = if leaks(&error, &grant.code) {
                format!("Slice couldn't install the API Bot App on {}.", host.as_str())
            } else {
                error
            };
            let report = (code == Some(1))
                .then(|| ssh::last_line(&done.stdout))
                .flatten()
                .and_then(|line| serde_json::from_str::<Report>(&line).ok());
            Err(InstallFailed {
                error,
                code_spent: report.as_ref().is_some_and(|r| r.code_spent),
                key_saved: report.as_ref().is_some_and(|r| r.key_saved),
                app: report.and_then(|r| Some((r.app?, r.app_id?))),
                unsure: !matches!(code, Some(c) if c == 1 || script::refused(c)),
            })
        }
    }
}

pub fn apps(host: &Host, id: &BuildId) -> Result<Vec<OnServer>> {
    let done = run(host, &command(Script::ApiApps(id)), &[])?;
    match done.code {
        Some(0) => (done.stdout.lines().rev())
            .map(str::trim)
            .find(|l| !l.is_empty())
            .and_then(|line| serde_json::from_str(line).ok())
            .ok_or_else(|| unreadable(host)),
        Some(MISSING) => Ok(Vec::new()),
        code => Err(failure(host, code, &done.stderr)),
    }
}

pub fn uninstall(host: &Host, app: &AppName) -> Result<()> {
    let done = run(host, &command(Script::Api(app, Api::Uninstall)), &[])?;
    match done.code {
        Some(0) | Some(MISSING) => Ok(()),
        code => Err(failure(host, code, &done.stderr)),
    }
}

pub fn upgrade(host: &Host, app: &AppName, binaries: &[Candidate]) -> Result<Status> {
    let id = stage(host, binaries)?;
    let done = run(host, &command(Script::ApiUpgrade(&id, app)), &[])?;
    match done.code {
        Some(0) => parsed(host, app, &done.stdout),
        code => Err(failure(host, code, &done.stderr)),
    }
}

pub fn status(host: &Host, app: &AppName) -> Result<Status> {
    let done = api(host, app, Api::Status)?;
    parsed(host, app, &done.stdout)
}

pub fn export(host: &Host, app: &AppName) -> Result<ExportedState> {
    let done = api(host, app, Api::Export)?;
    let line = ssh::last_line(&done.stdout).ok_or_else(|| unreadable(host))?;
    serde_json::from_str(&line).map_err(|_| unreadable(host))
}

pub fn poll_once(host: &Host, app: &AppName) -> Result<ExportedState> {
    let done = api(host, app, Api::PollOnce)?;
    let line = ssh::last_line(&done.stdout).ok_or_else(|| unreadable(host))?;
    serde_json::from_str(&line).map_err(|_| unreadable(host))
}

pub fn pause(host: &Host, app: &AppName, repo: Option<&RepoName>, by: &Login) -> Result<()> {
    api(host, app, Api::Pause(repo, by)).map(drop)
}

pub fn resume(host: &Host, app: &AppName, repo: Option<&RepoName>, by: &Login) -> Result<()> {
    api(host, app, Api::Resume(repo, by)).map(drop)
}

pub fn pause_api(host: &Host, app: &AppName, api_id: &str, by: &Login) -> Result<()> {
    if !slice_core::api_bot::manifest::valid_api_id(api_id) {
        return Err(format!("Invalid API id `{api_id}`."));
    }
    api(host, app, Api::PauseApi(api_id, by)).map(drop)
}

pub fn resume_api(host: &Host, app: &AppName, api_id: &str, by: &Login) -> Result<()> {
    if !slice_core::api_bot::manifest::valid_api_id(api_id) {
        return Err(format!("Invalid API id `{api_id}`."));
    }
    api(host, app, Api::ResumeApi(api_id, by)).map(drop)
}

pub fn confirm_drop(host: &Host, app: &AppName, api_id: &str) -> Result<()> {
    if !slice_core::api_bot::manifest::valid_api_id(api_id) {
        return Err(format!("Invalid API id `{api_id}`."));
    }
    api(host, app, Api::ConfirmDrop(api_id)).map(drop)
}

pub fn secret_set(host: &Host, app: &AppName, name: &str, value: &Secret) -> Result<()> {
    if !slice_core::api_bot::valid_auth_env(name) {
        return Err(format!(
            "Secret name `{name}` must use uppercase letters, digits, and `_`."
        ));
    }
    let mut bytes = value.expose().as_bytes().to_vec();
    let done = run(host, &command(Script::Api(app, Api::SecretSet(name))), &bytes);
    bytes.fill(0);
    let done = done?;
    match done.code {
        Some(0) => Ok(()),
        code => {
            let err = failure(host, code, &done.stderr);
            if leaks(&err, value) {
                Err(format!(
                    "Slice couldn't save secret {name} on {}.",
                    host.as_str()
                ))
            } else {
                Err(err)
            }
        }
    }
}

pub fn secret_list(host: &Host, app: &AppName) -> Result<Vec<String>> {
    let done = api(host, app, Api::SecretList)?;
    let line = ssh::last_line(&done.stdout).ok_or_else(|| unreadable(host))?;
    serde_json::from_str(&line).map_err(|_| unreadable(host))
}

pub fn log(host: &Host, app: &AppName, repo: Option<&RepoName>, limit: usize) -> Result<Vec<ApiLogEntry>> {
    if limit == 0 {
        return Ok(Vec::new());
    }
    let done = api(host, app, Api::Log(repo, limit))?;
    Ok(done
        .stdout
        .lines()
        .filter_map(|line| serde_json::from_str(line.trim()).ok())
        .collect())
}

fn api(host: &Host, app: &AppName, what: Api) -> Result<Finished> {
    let done = run(host, &command(Script::Api(app, what)), &[])?;
    match done.code {
        Some(0) => Ok(done),
        code => Err(failure(host, code, &done.stderr)),
    }
}

fn parsed(host: &Host, app: &AppName, stdout: &str) -> Result<Status> {
    Status::parse(stdout)
        .ok()
        .filter(|status| status.app == *app)
        .ok_or_else(|| unreadable(host))
}

fn unreadable(host: &Host) -> String {
    format!(
        "The API Bot App on {} answered with something Slice can't read.",
        host.as_str()
    )
}

fn failure(host: &Host, code: Option<i32>, stderr: &str) -> String {
    let name = host.as_str();
    match code {
        Some(MISSING) => format!("The API Bot App isn't installed on {name}."),
        Some(UNSAFE) => format!(
            "Slice won't run the API Bot App on {name}: ~/.local/share/slice or a folder in it belongs to another user or others can write to it."
        ),
        Some(NOT_WRITTEN) => format!(
            "Slice couldn't copy the API Bot App to {name}. Check the free space in your home folder there."
        ),
        Some(CUT_OFF) => format!(
            "The upload of the API Bot App to {name} was cut off, so Slice didn't install it. Try again."
        ),
        Some(IN_THE_WAY) => format!(
            "Slice couldn't copy the API Bot App to {name}: something in ~/.local/share/slice is in the way."
        ),
        Some(c) if c != 255 && !script::refused(c) => match ssh::last_line(stderr) {
            Some(line) => format!(
                "The API Bot App on {name} said: {}",
                line.strip_prefix("slice-api: ").unwrap_or(&line)
            ),
            None => format!("The API Bot App on {name} stopped with exit status {c}."),
        },
        _ => ssh::failure(host, code, stderr),
    }
}

fn leaks(text: &str, secret: &Secret) -> bool {
    let text = text.as_bytes();
    secret
        .expose()
        .lines()
        .map(|line| line.trim().as_bytes())
        .filter(|line| line.len() >= 8)
        .any(|line| {
            line.windows(16.min(line.len()))
                .any(|piece| text.windows(piece.len()).any(|t| t == piece))
        })
}

const KEEP: usize = 4 << 20;

fn run(host: &Host, command: &str, input: &[u8]) -> Result<Finished> {
    let client = Client::get(host);
    ssh::once_keeping(
        &client.transport,
        host,
        command,
        input,
        REQUEST,
        Keep::End(KEEP),
    )
}
