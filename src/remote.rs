//! Remote repositories: a repository on another machine, reached over the user's own `ssh`.
//! Each host gets one long-lived ssh process running the host's Slice server
//! (`slice_core::protocol`), which Slice installs there itself.
pub mod api_app;
mod app_ssh;
mod connection;
mod conversation;
pub mod merge_app;
mod reply;
mod script;
mod servers;
mod ssh;
#[cfg(test)]
pub mod test_sshd;
#[cfg(test)]
mod tests;

use crate::local::Result;
use connection::{Connection, Got};
pub use conversation::Conversation;
use script::{BuildId, Script, command};
use serde::{Deserialize, Serialize};
pub use servers::{Candidate, Platform};
use servers::{Choice, Tried};
use slice_core::protocol::{Request, Response, VERSION};
use std::collections::HashMap;
use std::ffi::OsString;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

/// A host as the user's SSH config names it (`devbox`, `user@host`, an address).
///
/// Parsing is a safety filter, not a hostname grammar: it allows only the characters of
/// names, users and addresses, so nothing can be read as an ssh option or as shell syntax
/// (ssh before 9.6 puts the host into a user's `ProxyCommand %h` unchanged), and leaves
/// every other name to ssh, which reports a host it can't resolve. IPv6 addresses pass in
/// both `::1` and `[::1]` form, with a `%zone`. A host is at most [`Host::MAX`] characters,
/// as a DNS name is, so it always fits on ssh's command line.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Host(String);

impl Host {
    pub const MAX: usize = 255;

    pub fn parse(s: &str) -> Result<Host> {
        if s.is_empty() {
            return Err("Enter a host.".into());
        }
        if s.chars().count() > Host::MAX {
            return Err(format!("A host can't be longer than {} characters.", Host::MAX));
        }
        // `user@-x` hands ssh, and a user's `ProxyCommand %h`, a host that starts with `-`.
        if s.starts_with('-') || s.contains("@-") {
            return Err("A host can't start with “-”.".into());
        }
        if s.chars().any(|c| c.is_whitespace() || c.is_control()) {
            return Err("A host can't contain spaces or control characters.".into());
        }
        if s.contains(['\'', '\\']) {
            return Err("A host can't contain quotes or backslashes.".into());
        }
        let allowed = |c: char| c.is_ascii_alphanumeric() || ".-_@:[]%".contains(c);
        if !s.chars().all(allowed) {
            return Err("A host can only use letters, digits and . - _ @ : [ ] %".into());
        }
        Ok(Host(s.to_owned()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for Host {
    type Error = String;
    fn try_from(s: String) -> Result<Host> {
        Host::parse(&s)
    }
}

impl From<Host> for String {
    fn from(host: Host) -> String {
        host.0
    }
}

/// How long a request may take: longer than the server's 120-second Git timeout.
const REQUEST: Duration = Duration::from_secs(150);
/// How long a single slow Git operation (clone, fetch, push, commit hooks) plus its
/// surrounding fast checks may take on the server (30-minute slow Git timeout plus slack).
const SLOW_REQUEST: Duration = Duration::from_secs(35 * 60);
/// How long a multi-step slow Git request (`Pull`, `CheckOutPr` — fetch, switch, merge)
/// may take on the server (up to three sequential 30-minute slow Git calls plus slack).
const MULTI_SLOW_REQUEST: Duration = Duration::from_secs(3 * 30 * 60 + 5 * 60);
/// How long the server may take to say hello, ssh's own connect included.
const HELLO: Duration = Duration::from_secs(60);
/// How long the Slice app on a Mac may take to say hello. A real server mode answers at once;
/// an older app without one may hang, and the upload is the way on.
const APP_HELLO: Duration = Duration::from_secs(10);
/// How long a sign-in may take: a person reads a code and types it in a browser.
const SIGN_IN_WAIT: Duration = Duration::from_secs(16 * 60);
/// How long past its own limit a job's answer may take to arrive: the host stops the tool at
/// the limit and then answers.
const JOB_SLACK: Duration = Duration::from_secs(60);
/// How long a wiki job's answer may take. A page or a changed page takes the longest: the job that writes it, its reason
/// check and what that asks once more, each of at most ten minutes and tried twice. A plan and a judge are one such job.
const WIKI_WAIT: Duration = Duration::from_secs(65 * 60);
/// How long a clean copy may take. The host asks for the default branch, fetches it and checks it out, each within the
/// server's Git timeout.
const COPY_WAIT: Duration = Duration::from_secs(10 * 60);
/// How long the upload of a server may take.
const UPLOAD: Duration = Duration::from_secs(600);

/// How a Client reaches its host. Production runs `ssh` from PATH with no extra arguments
/// and the servers this build carries; tests swap in a fake `ssh` or a test sshd's config.
#[derive(Clone, Debug)]
pub struct Transport {
    pub program: OsString,
    pub leading: Vec<OsString>,
    pub servers: Vec<Candidate>,
}

impl Default for Transport {
    fn default() -> Transport {
        Transport {
            // Unit tests must never reach a real host: they register their own transport.
            program: if cfg!(test) {
                "slice-tests-never-run-ssh"
            } else {
                "ssh"
            }
            .into(),
            leading: Vec::new(),
            servers: servers::candidates(),
        }
    }
}

/// The connection to one host's Slice server.
pub struct Client {
    host: Host,
    transport: Transport,
    /// Held while connecting. Keeps the host's platform once probed, so reconnecting to
    /// an installed server takes one ssh process.
    connecting: Mutex<Option<Platform>>,
    live: Mutex<Option<Arc<Connection>>>,
}

/// Why starting a Slice server on the host gave no connection.
enum Why {
    /// Nothing is installed there yet: the run script's exit 3.
    Missing,
    /// It answered Hello with another protocol version or build.
    Mismatch,
    /// It ended before its marker, though ssh worked: it crashed, couldn't be run, or quit.
    /// stderr's last line, if any.
    Quit(Option<String>),
    /// Its marker came, then output that isn't a reply: something on the host printed a
    /// marker of its own.
    Garbled,
    /// The host printed more than `MARKER_WITHIN` before the marker.
    Flood,
    /// Anything else, with ssh's exit status and the sentence for it.
    Failed(Option<i32>, String),
}

/// Locks `m`, carrying on after a thread that panicked while holding it.
fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn registry() -> MutexGuard<'static, HashMap<Host, Arc<Client>>> {
    static CLIENTS: OnceLock<Mutex<HashMap<Host, Arc<Client>>>> = OnceLock::new();
    lock(CLIENTS.get_or_init(Default::default))
}

/// How long the answer to `request` may take.
fn patience(request: &Request) -> Duration {
    use slice_core::{Action, worktree::Open};
    match request {
        Request::WikiCopy { .. } => COPY_WAIT,
        Request::Apply {
            action: Action::Pull,
            ..
        }
        | Request::CheckOutPr { .. } => MULTI_SLOW_REQUEST,
        Request::Prepare {
            open: Open::Clone { .. } | Open::Create { .. },
        }
        | Request::Apply {
            action:
                Action::Commit(_)
                | Action::Fetch
                | Action::Push
                | Action::Publish
                | Action::PushTag(_),
            ..
        }
        | Request::Push { .. } => SLOW_REQUEST,
        _ => REQUEST,
    }
}

impl Client {
    /// One Client per host per process, shared by the main job, the stats worker and
    /// Review's branch-patch thread.
    pub fn get(host: &Host) -> Arc<Client> {
        registry()
            .entry(host.clone())
            .or_insert_with(|| Arc::new(Client::new(host.clone(), Transport::default())))
            .clone()
    }

    /// A number that only the live connection has, if one is up. What belongs to a connection, like a wiki's clean copy,
    /// is gone when this changes.
    pub fn connection_id(&self) -> Option<u64> {
        self.connection().map(|c| c.id)
    }

    /// Whether a live connection is up, for tests that kill the server and must wait until
    /// the client has seen it go.
    #[cfg(test)]
    pub fn connected(&self) -> bool {
        self.connection().is_some()
    }

    /// Makes `get(host)` return a Client that reaches the host through `transport`.
    #[cfg(test)]
    pub fn register(host: &Host, transport: Transport) -> Arc<Client> {
        let client = Arc::new(Client::new(host.clone(), transport));
        registry().insert(host.clone(), client.clone());
        client
    }

    fn new(host: Host, transport: Transport) -> Client {
        Client {
            host,
            transport,
            connecting: Mutex::new(None),
            live: Mutex::new(None),
        }
    }

    /// No-op while connected; otherwise starts the host's Slice server over ssh, installing
    /// it first when it is missing or isn't this build.
    pub fn connect(&self) -> Result<()> {
        let mut arch = lock(&self.connecting);
        if self.connection().is_some() {
            return Ok(());
        }
        let connection = self.establish(&mut arch)?;
        *lock(&self.live) = Some(connection);
        Ok(())
    }

    fn connection(&self) -> Option<Arc<Connection>> {
        lock(&self.live).clone().filter(|c| c.alive())
    }

    /// Sends `request` and returns the host's reply. A reply that doesn't answer it or
    /// fails the checks in `reply` ends the connection.
    pub fn request(&self, request: Request) -> Result<Response> {
        let lost = || connection::lost(self.host.as_str());
        let connection = self.connection().ok_or_else(lost)?;
        match connection.call(&request, patience(&request))? {
            Response::Error(e) => Err(reply::bounded(e)),
            response => reply::check(&request, response).ok_or_else(|| {
                connection.garbled();
                lost()
            }),
        }
    }

    /// Sends a request whose answer comes with interim replies (a sign-in or a job):
    /// `on_interim` gets each checked interim reply, and the final reply is returned. Setting
    /// `cancel` asks the host to stop the request and returns at once; the host's answer to
    /// that is dropped. A reply that arrived before the cancel was seen still counts: the host
    /// may have finished.
    pub fn stream(
        &self,
        request: Request,
        cancel: &AtomicBool,
        mut on_interim: impl FnMut(Response),
    ) -> Result<Response> {
        let lost = || connection::lost(self.host.as_str());
        let connection = self.connection().ok_or_else(lost)?;
        let (wait, cancelled) = match &request {
            Request::Job { request } => (
                Duration::from_secs(request.limit_secs).saturating_add(JOB_SLACK),
                "The job was cancelled.",
            ),
            Request::RunCommand { run } => (
                Duration::from_secs(run.limit_secs).saturating_add(JOB_SLACK),
                "The connector was cancelled.",
            ),
            Request::WikiPlan { .. }
            | Request::WikiPage { .. }
            | Request::WikiJudge { .. }
            | Request::WikiRevise { .. } => (WIKI_WAIT, "The job was cancelled."),
            _ => (SIGN_IN_WAIT, "Sign-in cancelled."),
        };
        let deadline = Instant::now() + wait;
        let (id, replies) = connection.send(&request)?;
        loop {
            let response = match connection.receive(&replies, deadline, Some(cancel))? {
                Some(response) => response,
                None => match replies.try_recv() {
                    Ok(response) => response,
                    Err(_) => {
                        connection.forget(id);
                        // Its reply goes to its own id, which nobody reads.
                        let _ = connection.send(&Request::Cancel { id });
                        return Err(cancelled.into());
                    }
                },
            };
            let interim = response.interim();
            match response {
                Response::Error(e) => return Err(reply::bounded(e)),
                response => match reply::check(&request, response) {
                    Some(response) if interim => on_interim(response),
                    Some(response) => return Ok(response),
                    None => {
                        connection.garbled();
                        return Err(lost());
                    }
                },
            }
        }
    }

    /// Starts a live AI job session on the host. Its replies come through the returned
    /// [`Conversation`], which belongs to this connection: losing it ends the session.
    pub fn converse(&self, request: slice_core::job::JobRequest) -> Result<Conversation> {
        let connection = self
            .connection()
            .ok_or_else(|| connection::lost(self.host.as_str()))?;
        let limit = Duration::from_secs(request.limit_secs).saturating_add(JOB_SLACK);
        Conversation::start(connection, self.host.as_str(), request, limit)
    }

    /// Starts a Slice server on the host, trying the ways `servers::choose` offers in turn.
    fn establish(&self, platform: &mut Option<Platform>) -> Result<Arc<Connection>> {
        let platform = match *platform {
            Some(platform) => platform,
            None => *platform.insert(self.probe()?),
        };
        let server = servers::find(platform, &self.transport.servers);
        let build = server.as_deref().map(BuildId::of);
        let mut tried = Tried::default();
        // Why the Slice app couldn't serve, for the sentence when nothing else is left.
        let mut app = None;
        loop {
            let choice = match servers::choose(&self.host, platform, tried, build.is_some()) {
                Ok(choice) => choice,
                Err(e) if build.is_none() => {
                    return Err(app.and_then(|why| self.app_failed(why, platform)).unwrap_or(e));
                }
                Err(e) => return Err(e),
            };
            match choice {
                Choice::Installed => {
                    let build = build.as_ref().expect("chosen only when bundled");
                    match self.start(Script::Run(build), HELLO, |id| id == build.as_str()) {
                        Ok(connection) => return Ok(connection),
                        // `choose` says when even a reinstall didn't match.
                        Err(Why::Missing | Why::Mismatch) => tried.installed = true,
                        // A damaged install may crash or fail to run: replace it, once.
                        Err(Why::Quit(_)) if !tried.uploaded => tried.installed = true,
                        Err(why) => return Err(self.failed(why)),
                    }
                }
                // The short wait only helps when an upload can follow a missing or older app.
                Choice::SliceApp => match self.start(
                    Script::RunApp,
                    if build.is_some() { APP_HELLO } else { HELLO },
                    |_| true,
                ) {
                    Ok(connection) => return Ok(connection),
                    // Only ssh itself failing (255) stops here: an app that is missing,
                    // refused or another version leaves the upload.
                    Err(Why::Failed(Some(255), e)) => return Err(e),
                    Err(why) => {
                        tried.app = true;
                        app = Some(why);
                    }
                },
                Choice::Upload => {
                    let (build, server) = build.as_ref().zip(server.as_deref()).expect("bundled");
                    self.install(build, server)?;
                    tried.uploaded = true;
                    tried.installed = false;
                }
            }
        }
    }

    fn probe(&self) -> Result<Platform> {
        let probe = command(Script::Probe);
        let done = ssh::once(&self.transport, &self.host, &probe, &[], REQUEST)?;
        if done.code != Some(0) {
            return Err(ssh::failure(&self.host, done.code, &done.stderr));
        }
        let uname = script::probed(&done.stdout).ok_or_else(|| {
            format!(
                "Slice couldn't tell which system {} runs.",
                self.host.as_str()
            )
        })?;
        Platform::from_uname(&self.host, uname)
    }

    fn install(&self, build: &BuildId, server: &[u8]) -> Result<()> {
        let install = command(Script::Install(build));
        let upload = script::upload(server);
        let done = ssh::once(&self.transport, &self.host, &install, &upload, UPLOAD)?;
        match done.code {
            Some(0) => Ok(()),
            code => Err(ssh::failure(&self.host, code, &done.stderr)),
        }
    }

    /// Runs `script` and says Hello, waiting up to `hello` for the answer. The server is kept
    /// when it speaks this protocol version and `accept` takes its build id.
    fn start(
        &self,
        script: Script,
        hello: Duration,
        accept: impl Fn(&str) -> bool,
    ) -> std::result::Result<Arc<Connection>, Why> {
        let run = command(script);
        let connection = Connection::start(&self.transport, &self.host, &run)
            .map_err(|e| Why::Failed(None, e))?;
        match connection.call(&Request::Hello { version: VERSION }, hello) {
            Ok(Response::Hello {
                version, build: id, ..
            }) if version == VERSION && accept(&id) => Ok(connection),
            Ok(_) => Err(Why::Mismatch),
            Err(_) => {
                let (code, stderr, got) = connection.finish();
                // ssh exits 255 for its own failures; the scripts have their own statuses.
                let quit = code.is_some_and(|c| c != 255 && !script::refused(c));
                Err(match got {
                    Got::Garbled => Why::Garbled,
                    Got::Flood => Why::Flood,
                    _ if code == Some(script::MISSING) => Why::Missing,
                    Got::Nothing if quit => Why::Quit(ssh::last_line(&stderr)),
                    Got::Marker if quit => Why::Failed(code, self.stopped(&stderr, false)),
                    _ => Why::Failed(code, ssh::failure(&self.host, code, &stderr)),
                })
            }
        }
    }

    /// The sentence for an installed server that stopped before it answered Hello.
    fn stopped(&self, stderr: &str, reinstalled: bool) -> String {
        let again = if reinstalled {
            ", even after reinstalling it"
        } else {
            ""
        };
        let said = ssh::last_line(stderr).map_or_else(String::new, |l| format!(" It said: {l}"));
        format!(
            "The Slice server on {} stopped before it answered{again}.{said}",
            self.host.as_str()
        )
    }

    /// The sentence for an installed server that couldn't serve, when nothing is left to try.
    fn failed(&self, why: Why) -> String {
        let host = self.host.as_str();
        let quiet = "Make the login scripts there, such as ~/.bashrc, print nothing when there's no terminal.";
        match why {
            Why::Missing | Why::Mismatch => format!(
                "The Slice server on {host} doesn't match this version of Slice, even after reinstalling it."
            ),
            Why::Quit(said) => self.stopped(said.as_deref().unwrap_or(""), true),
            Why::Garbled => format!(
                "{host} printed text before the Slice server started that Slice can't read past. {quiet}"
            ),
            Why::Flood => {
                format!("{host} printed too much text before the Slice server could start. {quiet}")
            }
            Why::Failed(_, e) => e,
        }
    }

    /// The sentence for a Mac whose Slice app couldn't serve, when this Slice has no macOS
    /// server to upload instead; `None` leaves `choose`'s, for a Mac without the app.
    fn app_failed(&self, why: Why, platform: Platform) -> Option<String> {
        let host = self.host.as_str();
        let manual = servers::manual_text(platform);
        Some(match why {
            Why::Missing => return None,
            Why::Failed(Some(script::UNSAFE), _) => format!(
                "Slice won't run the Slice app on {host}: ~/Applications/Slice.app or a folder it is in belongs to another user or others can write to it. Make them yours alone, or put a macOS Slice server in {manual}."
            ),
            Why::Mismatch => format!(
                "The Slice app on {host} is a different version of Slice. Install this version of Slice there, or put a macOS Slice server in {manual}."
            ),
            // Login-script output, not the app: the same advice as for any server.
            Why::Flood | Why::Garbled => self.failed(why),
            _ => format!(
                "The Slice app on {host} didn't start as a Slice server, so it may be too old. Update Slice there, or put a macOS Slice server in {manual}."
            ),
        })
    }
}
