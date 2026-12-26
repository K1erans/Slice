//! Shared SSH transport & command-execution plumbing for Slice's self-hosted server Apps (`slice-merge` and
//! `slice-api`). Each App family provides a [`RemoteAppSpec`] describing its human label, binary descriptor, stdout
//! keep limit, and [`Script`] builders; everything else (`stage`, `install`, `uninstall`, `upgrade`, `status`,
//! secret leak scrubbing, and status/error sentences) lives here once.

use super::script::{
    self, BuildId, CUT_OFF, IN_THE_WAY, MISSING, NOT_WRITTEN, Script, UNSAFE, command,
};
use super::servers::{self, Platform, Program};
use super::ssh::{Finished, Keep};
use super::{Candidate, Client, REQUEST, UPLOAD, ssh};
use crate::local::Result;
use crate::remote::Host;
use slice_core::merge_app::{AppName, Grant, Secret, Status};

/// The single unified server App binary (`slice-app`), shared by Merge App, API Bot App, and future Apps.
pub(super) const APP_PROGRAM: Program = Program {
    folder: "server-apps",
    file: "slice-app",
    embedded,
};

/// Where this build of Slice looks for `slice-app`, in order: built in (feature `embedded-apps`),
/// `<config dir>/server-apps/<platform>/slice-app`, `<exe dir>/server-apps/<platform>/slice-app`, then a
/// `slice-app` next to `slice` for Slice's own platform.
pub fn candidates() -> Vec<Candidate> {
    APP_PROGRAM.candidates()
}

#[cfg(feature = "embedded-apps")]
fn embedded(platform: Platform) -> Option<&'static [u8]> {
    use super::servers::{Arch, Os};
    match (platform.os, platform.arch) {
        (Os::Linux, Arch::X86_64) => Some(include_bytes!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/target/server-apps/linux-x86_64/slice-app"
        ))),
        (Os::Linux, Arch::Aarch64) => Some(include_bytes!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/target/server-apps/linux-aarch64/slice-app"
        ))),
        (Os::MacOs, Arch::Aarch64) => Some(include_bytes!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/target/server-apps/macos-aarch64/slice-app"
        ))),
        (Os::MacOs, Arch::X86_64) => None,
    }
}

#[cfg(not(feature = "embedded-apps"))]
fn embedded(_: Platform) -> Option<&'static [u8]> {
    None
}

/// An App `slice-app <kind> apps` lists on a server.
#[derive(Clone, Debug, PartialEq, Eq, serde::Deserialize)]
pub struct OnServer {
    pub app: AppName,
    pub app_id: u64,
    #[serde(default)]
    pub code_fingerprint: Option<String>,
}

/// Why [`install`] failed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InstallFailed {
    /// One sentence; never the code.
    pub error: String,
    /// GitHub took the code, so trying it again can't work. False when the server says nothing about it (it failed
    /// before the exchange, or ssh failed): trying it again is harmless then.
    pub code_spent: bool,
    /// The App GitHub made, name and ID, when the install failed after the exchange.
    pub app: Option<(AppName, u64)>,
    /// The App's key and config are on the server, so an upgrade can finish the install.
    pub key_saved: bool,
    /// Slice can't tell what happened on the server: ssh failed or stopped after the install may have started, or
    /// the binary ended without its report. The code may be spent and the App installed.
    pub unsure: bool,
}

#[derive(serde::Deserialize)]
struct Report {
    code_spent: bool,
    app: Option<AppName>,
    app_id: Option<u64>,
    #[serde(default)]
    key_saved: bool,
}

/// Static descriptor for a self-hosted Slice server App reached over SSH.
pub(super) struct RemoteAppSpec {
    /// Human phrase for error sentences, e.g. `"merge App"` or `"API Bot App"`.
    pub label: &'static str,
    /// Prefix printed on stderr by this App family, e.g. `"slice-merge: "`.
    pub stderr_prefix: &'static str,
    pub program: Program,
    /// How much of a command's stdout is kept from its end.
    pub keep: usize,
    pub upload: fn(&BuildId) -> Script<'_>,
    pub install: fn(&BuildId) -> Script<'_>,
    pub upgrade: for<'a> fn(&'a BuildId, &'a AppName) -> Script<'a>,
    pub uninstall: fn(&AppName) -> Script<'_>,
    pub status: fn(&AppName) -> Script<'_>,
    pub apps: fn(&BuildId) -> Script<'_>,
}

impl RemoteAppSpec {
    pub(super) fn stage(&self, host: &Host, binaries: &[Candidate]) -> Result<BuildId> {
        let client = Client::get(host);
        let transport = &client.transport;
        let platform = client.probe()?;
        let binary = servers::find(platform, binaries).ok_or_else(|| {
            format!(
                "This build of Slice has no {} for {} on {}, which {} runs. Put a {} build of {} in {}, then try again.",
                self.label,
                platform.os.name(),
                platform.arch.name(),
                host.as_str(),
                platform.os.name(),
                self.program.file,
                self.program.manual_text(platform)
            )
        })?;
        let id = BuildId::staging(&binary);
        let upload = command((self.upload)(&id));
        let done = ssh::once(transport, host, &upload, &script::upload(&binary), UPLOAD)?;
        match done.code {
            Some(0) => Ok(id),
            code => Err(self.failure(host, code, &done.stderr)),
        }
    }

    pub(super) fn install(
        &self,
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
        let mut stdin = serde_json::to_vec(grant).map_err(|_| {
            unspent(format!(
                "Slice couldn't write the {}'s settings.",
                self.label
            ))
        })?;
        let done = self.run(host, &command((self.install)(id)), &stdin);
        stdin.fill(0);
        let done = done.map_err(|error| InstallFailed {
            unsure: true,
            ..unspent(error)
        })?;
        match done.code {
            Some(0) => Status::parse(&done.stdout).map_err(|_| InstallFailed {
                code_spent: true,
                unsure: true,
                ..unspent(self.unreadable(host))
            }),
            code => {
                let error = self.failure(host, code, &done.stderr);
                let error = if leaks(&error, &grant.code) {
                    format!(
                        "Slice couldn't install the {} on {}.",
                        self.label,
                        host.as_str()
                    )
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

    pub(super) fn uninstall(&self, host: &Host, app: &AppName) -> Result<()> {
        let done = self.run(host, &command((self.uninstall)(app)), &[])?;
        match done.code {
            Some(0) | Some(MISSING) => Ok(()),
            code => Err(self.failure(host, code, &done.stderr)),
        }
    }

    pub(super) fn upgrade(
        &self,
        host: &Host,
        app: &AppName,
        binaries: &[Candidate],
    ) -> Result<Status> {
        let id = self.stage(host, binaries)?;
        let done = self.run(host, &command((self.upgrade)(&id, app)), &[])?;
        match done.code {
            Some(0) => self.parsed(host, app, &done.stdout),
            code => Err(self.failure(host, code, &done.stderr)),
        }
    }

    pub(super) fn status(&self, host: &Host, app: &AppName) -> Result<Status> {
        let done = self.run_ok(host, (self.status)(app))?;
        self.parsed(host, app, &done.stdout)
    }

    pub(super) fn apps(&self, host: &Host, id: &BuildId) -> Result<Vec<OnServer>> {
        let done = self.run(host, &command((self.apps)(id)), &[])?;
        match done.code {
            Some(0) => (done.stdout.lines().rev())
                .map(str::trim)
                .find(|l| !l.is_empty())
                .and_then(|line| serde_json::from_str(line).ok())
                .ok_or_else(|| self.unreadable(host)),
            Some(MISSING) => Ok(Vec::new()),
            code => Err(self.failure(host, code, &done.stderr)),
        }
    }

    pub(super) fn run_ok(&self, host: &Host, script: Script<'_>) -> Result<Finished> {
        let done = self.run(host, &command(script), &[])?;
        match done.code {
            Some(0) => Ok(done),
            code => Err(self.failure(host, code, &done.stderr)),
        }
    }

    pub(super) fn parsed(&self, host: &Host, app: &AppName, stdout: &str) -> Result<Status> {
        Status::parse(stdout)
            .ok()
            .filter(|status| status.app == *app)
            .ok_or_else(|| self.unreadable(host))
    }

    pub(super) fn unreadable(&self, host: &Host) -> String {
        format!(
            "The {} on {} answered with something Slice can't read.",
            self.label,
            host.as_str()
        )
    }

    pub(super) fn failure(&self, host: &Host, code: Option<i32>, stderr: &str) -> String {
        let name = host.as_str();
        let label = self.label;
        let prefix = self.stderr_prefix;
        match code {
            Some(MISSING) => format!("The {label} isn't installed on {name}."),
            Some(UNSAFE) => format!(
                "Slice won't run the {label} on {name}: ~/.local/share/slice or a folder in it belongs to another user or others can write to it. Make them yours alone, then try again."
            ),
            Some(NOT_WRITTEN) => format!(
                "Slice couldn't copy the {label} to {name}. Check the free space in your home folder there."
            ),
            Some(CUT_OFF) => format!(
                "The upload of the {label} to {name} was cut off, so Slice didn't install it. Try again."
            ),
            Some(IN_THE_WAY) => format!(
                "Slice couldn't copy the {label} to {name}: something in ~/.local/share/slice is in the way, such as a file where a folder should be. Move it aside, then try again."
            ),
            Some(c) if c != 255 && !script::refused(c) => match ssh::last_line(stderr) {
                Some(line) => format!(
                    "The {label} on {name} said: {}",
                    line.strip_prefix(&prefix).unwrap_or(&line)
                ),
                None => format!("The {label} on {name} stopped with exit status {c}."),
            },
            _ => ssh::failure(host, code, stderr),
        }
    }

    pub(super) fn run(&self, host: &Host, command: &str, input: &[u8]) -> Result<Finished> {
        let client = Client::get(host);
        ssh::once_keeping(
            &client.transport,
            host,
            command,
            input,
            REQUEST,
            Keep::End(self.keep),
        )
    }
}

/// Whether `text` holds a piece of `secret`: 16 characters in a row of one of its lines (all of a shorter line,
/// from 8 characters).
pub(super) fn leaks(text: &str, secret: &Secret) -> bool {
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
