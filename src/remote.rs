//! Remote repositories: a repository on another machine, reached over the user's own `ssh`.
//! Each host gets one long-lived ssh process running the host's Slice server
//! (`slice_core::protocol`), which Slice installs there itself.
mod connection;
mod reply;
mod script;
mod servers;
mod ssh;
#[cfg(test)]
pub mod test_sshd;
#[cfg(test)]
mod tests;

use crate::local::Result;
use connection::Connection;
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
/// both `::1` and `[::1]` form, with a `%zone`.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Host(String);

impl Host {
    pub fn parse(s: &str) -> Result<Host> {
        if s.is_empty() {
            return Err("Enter a host.".into());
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
/// How long the server may take to say hello, ssh's own connect included.
const HELLO: Duration = Duration::from_secs(60);
/// How long the Slice app on a Mac may take to say hello. A real server mode answers at once;
/// an older app without one may hang, and the upload is the way on.
const APP_HELLO: Duration = Duration::from_secs(10);
/// How long a sign-in may take: a person reads a code and types it in a browser.
const SIGN_IN_WAIT: Duration = Duration::from_secs(16 * 60);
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

/// Why starting the installed server gave no connection.
enum Start {
    /// Not installed yet, or installed but not this build, or it answers in a way this
    /// build can't read: installing this build may fix it.
    Install,
    /// ssh's exit status, when it ended, and the sentence for it.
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

impl Client {
    /// One Client per host per process, shared by the main job, the stats worker and
    /// Review's branch-patch thread.
    pub fn get(host: &Host) -> Arc<Client> {
        registry()
            .entry(host.clone())
            .or_insert_with(|| Arc::new(Client::new(host.clone(), Transport::default())))
            .clone()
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
        match connection.call(&request, REQUEST)? {
            Response::Error(e) => Err(reply::bounded(e)),
            response => reply::check(&request, response).ok_or_else(|| {
                connection.garbled();
                lost()
            }),
        }
    }

    /// Sends a request whose answer comes with interim replies (a sign-in): `on_interim` gets
    /// each checked interim reply, and the final reply is returned. Setting `cancel` asks the
    /// host to stop the request and returns at once; the host's answer to that is dropped. A
    /// reply that arrived before the cancel was seen still counts: the host may have finished.
    pub fn stream(
        &self,
        request: Request,
        cancel: &AtomicBool,
        mut on_interim: impl FnMut(Response),
    ) -> Result<Response> {
        let lost = || connection::lost(self.host.as_str());
        let connection = self.connection().ok_or_else(lost)?;
        let deadline = Instant::now() + SIGN_IN_WAIT;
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
                        return Err("Sign-in cancelled.".into());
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

    /// Starts a Slice server on the host, trying the ways `servers::choose` offers in turn.
    fn establish(&self, platform: &mut Option<Platform>) -> Result<Arc<Connection>> {
        let platform = match *platform {
            Some(platform) => platform,
            None => *platform.insert(self.probe()?),
        };
        let server = servers::find(platform, &self.transport.servers);
        let build = server.as_deref().map(BuildId::of);
        let mut tried = Tried::default();
        loop {
            match servers::choose(&self.host, platform, tried, build.is_some())? {
                Choice::Installed => {
                    let build = build.as_ref().expect("chosen only when bundled");
                    match self.start(Script::Run(build), HELLO, |id| id == build.as_str()) {
                        Ok(connection) => return Ok(connection),
                        Err(Start::Install) => tried.installed = true,
                        Err(Start::Failed(_, e)) => return Err(e),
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
                    Err(Start::Failed(Some(255), e)) => return Err(e),
                    Err(_) => tried.app = true,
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
        let done = ssh::once(&self.transport, &self.host, &install, server, UPLOAD)?;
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
    ) -> std::result::Result<Arc<Connection>, Start> {
        let run = command(script);
        let connection = Connection::start(&self.transport, &self.host, &run)
            .map_err(|e| Start::Failed(None, e))?;
        match connection.call(&Request::Hello { version: VERSION }, hello) {
            Ok(Response::Hello {
                version, build: id, ..
            }) if version == VERSION && accept(&id) => Ok(connection),
            Ok(_) => Err(Start::Install),
            Err(_) => match connection.finish() {
                (_, _, true) | (Some(script::MISSING), _, _) => Err(Start::Install),
                (code, stderr, _) => {
                    Err(Start::Failed(code, ssh::failure(&self.host, code, &stderr)))
                }
            },
        }
    }
}
