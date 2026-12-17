//! The real SSH transport, end to end: the product's own `remote` module (symlinked in, so
//! `Client`, `Connection`, `ssh`, `script` and `Host` are the real files) runs the system `ssh`
//! against a user-mode sshd on 127.0.0.1 that `tests/tear-remote/rp-ssh-rig.sh` starts.
//! The sshd's `ForceCommand` plays the remote login shell: bash (login), posix `sh`, a shell that
//! prints on start, and one that prints after the command. The model drives banners, host keys,
//! killed and stalled links, interrupted uploads and hostile host strings.
//!
//! Needs RP_DIR, RP_PORT, RP_FWD, RP_SSHD_PID in the environment and `ssh` on PATH to be
//! `$RP_DIR/bin/ssh` (adds `-F $RP_DIR/ssh_config`). RP_SKIP=a,b turns off checks by name so one
//! known finding doesn't mask the rest.
#![allow(dead_code, unused_imports)]

mod local {
    pub use slice_core::{Result, Snapshot};
}
mod state {
    pub use slice_core::{FileDiff, FileStat};
}
mod theme {
    pub mod store {
        /// The rig's config folder. `env()` puts this tree's fixture server in it as a manual
        /// install, so the client uploads that build and nothing found next to this binary.
        pub fn config_dir() -> Option<std::path::PathBuf> {
            Some(crate::env().dir.join("cfg"))
        }
    }
}
mod remote;

/// Shim for the second, argv-only copy of `ssh.rs` and `script.rs` (the real files again).
pub struct Transport {
    pub program: std::ffi::OsString,
    pub leading: Vec<std::ffi::OsString>,
    pub servers: Vec<()>,
}
#[path = "remote/script.rs"]
mod script;
#[path = "remote/ssh.rs"]
mod ssh;

use remote::{Client, Host};
use serde::{Deserialize, Serialize};
use serde_json::json;
use slice_core::protocol::{MARKER, MARKER_WITHIN, Request, Response, VERSION};
use std::collections::BTreeSet;
use std::ffi::OsString;
use std::fs;
use std::io::Write;
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};
use tear_host::{Choice, Failure, Host as TearHost, HostCtx, Hosts, Test, TestInfo, World, serve_tests};

// ---------------------------------------------------------------------------------------------
// The sshd rig

struct Env {
    dir: PathBuf,
    port: u16,
    fwd: u16,
    sshd: i32,
    skip: BTreeSet<String>,
}

fn env() -> &'static Env {
    static E: OnceLock<Env> = OnceLock::new();
    E.get_or_init(|| {
        let var = |k: &str| std::env::var(k).unwrap_or_else(|_| panic!("{k} is not set"));
        let dir = PathBuf::from(var("RP_DIR"));
        std::env::set_current_dir(&dir).unwrap();
        let server = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/debug/slice-server");
        let manual = dir
            .join("cfg/server")
            .join(format!("{}-{}", std::env::consts::OS, std::env::consts::ARCH));
        fs::create_dir_all(&manual).unwrap();
        fs::copy(&server, manual.join("slice-server")).unwrap_or_else(|e| {
            panic!(
                "{}: {e}. Build it first with cargo build -p slice-server --features fixture",
                server.display()
            )
        });
        Env {
            port: var("RP_PORT").parse().unwrap(),
            fwd: var("RP_FWD").parse().unwrap(),
            sshd: var("RP_SSHD_PID").parse().unwrap(),
            skip: std::env::var("RP_SKIP")
                .unwrap_or_default()
                .split(',')
                .map(str::to_owned)
                .collect(),
            dir,
        }
    })
}

/// A check is on unless RP_SKIP names it.
fn on(name: &str) -> bool {
    !env().skip.contains(name)
}

fn obs(line: String) {
    let mut f = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(env().dir.join("obs.log"))
        .unwrap();
    let _ = writeln!(f, "{line}");
}

/// The failure, with trial host names (`rp17`) made `rpN` so replays compare equal.
fn bad(name: &str, message: impl Into<String>) -> Failure {
    let message: String = message.into();
    let mut out = String::new();
    let mut rest = message.as_str();
    while let Some(at) = rest.find("rp") {
        out.push_str(&rest[..at]);
        let digits = rest[at + 2..].chars().take_while(char::is_ascii_digit).count();
        out.push_str(if digits > 0 { "rpN" } else { "rp" });
        rest = &rest[at + 2 + digits..];
    }
    out.push_str(rest);
    Failure::assert(name, out)
}

fn kill(sig: &str, pid: i32) {
    let _ = Command::new("kill")
        .arg(format!("-{sig}"))
        .arg(pid.to_string())
        .stderr(Stdio::null())
        .status();
}

struct Proc {
    pid: i32,
    ppid: i32,
    state: char,
    comm: String,
    cmd: Vec<String>,
    exe: String,
}

fn procs() -> Vec<Proc> {
    let mut all = Vec::new();
    for entry in fs::read_dir("/proc").into_iter().flatten().flatten() {
        let Ok(pid) = entry.file_name().to_string_lossy().parse::<i32>() else {
            continue;
        };
        let p = entry.path();
        let Ok(stat) = fs::read_to_string(p.join("stat")) else {
            continue;
        };
        let (Some(open), Some(close)) = (stat.find('('), stat.rfind(')')) else {
            continue;
        };
        let comm = stat[open + 1..close].to_owned();
        let mut rest = stat[close + 1..].split_whitespace();
        let state = rest.next().and_then(|s| s.chars().next()).unwrap_or('?');
        let ppid = rest.next().and_then(|s| s.parse().ok()).unwrap_or(0);
        let cmd = fs::read(p.join("cmdline"))
            .map(|b| {
                b.split(|c| *c == 0)
                    .map(|s| String::from_utf8_lossy(s).into_owned())
                    .collect()
            })
            .unwrap_or_default();
        let exe = fs::read_link(p.join("exe"))
            .map(|e| e.display().to_string())
            .unwrap_or_default();
        all.push(Proc {
            pid,
            ppid,
            state,
            comm,
            cmd,
            exe,
        });
    }
    all
}

/// Every process under the test sshd that is itself an sshd (the per-connection ones).
fn sessions() -> Vec<i32> {
    let all = procs();
    let mut found: Vec<i32> = Vec::new();
    let mut frontier = vec![env().sshd];
    while let Some(parent) = frontier.pop() {
        for p in all.iter().filter(|p| p.ppid == parent) {
            frontier.push(p.pid);
            if p.comm.starts_with("sshd") && p.state != 'Z' {
                found.push(p.pid);
            }
        }
    }
    found
}

fn kill_sessions(sig: &str) {
    for pid in sessions() {
        kill(sig, pid);
    }
}

/// Live (not zombie) ssh clients started for `host`.
fn ssh_for(host: &str) -> Vec<i32> {
    procs()
        .into_iter()
        .filter(|p| {
            p.state != 'Z'
                && p.comm == "ssh"
                && p.cmd.windows(2).any(|w| w[0] == "--" && w[1] == host)
        })
        .map(|p| p.pid)
        .collect()
}

/// Live Slice servers installed under the rig's home.
fn servers() -> Vec<i32> {
    let home = env().dir.join("home").display().to_string();
    procs()
        .into_iter()
        .filter(|p| p.state != 'Z' && p.exe.starts_with(&home))
        .map(|p| p.pid)
        .collect()
}

/// Polls `f` until it is empty or `limit` passes; returns what is left.
fn settle(limit: Duration, f: impl Fn() -> Vec<i32>) -> Vec<i32> {
    let start = Instant::now();
    loop {
        let left = f();
        if left.is_empty() || start.elapsed() > limit {
            return left;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn pwned() -> Option<PathBuf> {
    let e = env();
    [
        e.dir.join("PWNED"),
        e.dir.join("home/PWNED"),
        PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join("PWNED"),
    ]
    .into_iter()
    .find(|p| p.exists())
}

fn refused(port: u16) -> bool {
    TcpStream::connect_timeout(
        &SocketAddr::from(([127, 0, 0, 1], port)),
        Duration::from_millis(300),
    )
    .is_err()
}

fn write(name: &str, bytes: &[u8]) {
    fs::write(env().dir.join(name), bytes).unwrap();
}

fn read(name: &str) -> Vec<u8> {
    fs::read(env().dir.join(name)).unwrap_or_default()
}

// ---------------------------------------------------------------------------------------------
// Configuration the model changes

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
enum Shell {
    Bash,
    Sh,
    Noisy,
    Post,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
enum Pre {
    None,
    Small,
    NoNewline,
    Exact64k,
    Over64k,
    Huge,
    Binary,
    PartialMarker,
    PartialMarkerNoNul,
    FakeMarker,
    FakeProbe,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
enum After {
    None,
    Small,
    Big,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
enum Stderr {
    None,
    Small,
    Big,
    Words,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
enum Banner {
    None,
    Small,
    Words,
    Big,
    Binary,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
enum Key {
    Known,
    Unknown,
    Changed,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
enum Auth {
    Allowed,
    Denied,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
struct Cfg {
    shell: Shell,
    pre: Pre,
    after: After,
    stderr: Stderr,
    banner: Banner,
    key: Key,
    auth: Auth,
}

const DEFAULT: Cfg = Cfg {
    shell: Shell::Bash,
    pre: Pre::None,
    after: After::None,
    stderr: Stderr::None,
    banner: Banner::None,
    key: Key::Known,
    auth: Auth::Allowed,
};

const NOISY_LINE: &[u8] = b"NOISY SHELL v1\n";
const WORDS: &[u8] = b"Host key verification failed.\nPermission denied (publickey).\n";

fn lines(n: usize) -> Vec<u8> {
    let line = b"welcome to the host, have a nice day\n";
    let mut v: Vec<u8> = line.iter().cycle().take(n).copied().collect();
    if let Some(last) = v.last_mut() {
        *last = b'\n';
    }
    v
}

fn pre_bytes(p: Pre, shell: Shell) -> Vec<u8> {
    let extra = if shell == Shell::Noisy { NOISY_LINE.len() } else { 0 };
    match p {
        Pre::None => vec![],
        Pre::Small => b"Welcome to devbox\nLast login: never\n".to_vec(),
        Pre::NoNewline => b"Welcome".to_vec(),
        Pre::Exact64k => lines(MARKER_WITHIN - extra),
        Pre::Over64k => lines(MARKER_WITHIN + 1 - extra),
        Pre::Huge => lines(1 << 20),
        Pre::Binary => (0..=255u8).cycle().take(4096).collect(),
        Pre::PartialMarker => [b"hi\n".as_slice(), &MARKER[..MARKER.len() - 2]].concat(),
        Pre::PartialMarkerNoNul => [b"hi\n".as_slice(), &MARKER[..MARKER.len() - 1]].concat(),
        Pre::FakeMarker => [b"hi\n".as_slice(), MARKER, b"zzzzzzzz"].concat(),
        Pre::FakeProbe => b"SLICE-PROBE-1\nDarwin arm64\n".to_vec(),
    }
}

fn apply(c: &Cfg) {
    write(
        "shell",
        match c.shell {
            Shell::Bash => "bash",
            Shell::Sh => "sh",
            Shell::Noisy => "noisy",
            Shell::Post => "post",
        }
        .as_bytes(),
    );
    write("stdout_pre", &pre_bytes(c.pre, c.shell));
    write(
        "stdout_post",
        &match c.after {
            After::None => vec![],
            After::Small => b"Connection to devbox closed.\n".to_vec(),
            After::Big => lines(8192),
        },
    );
    write(
        "stderr_pre",
        &match c.stderr {
            Stderr::None => vec![],
            Stderr::Small => b"warning: something on stderr\n".to_vec(),
            Stderr::Big => lines(200 * 1024),
            Stderr::Words => WORDS.to_vec(),
        },
    );
    write(
        "banner_ssh",
        &match c.banner {
            Banner::None => vec![],
            Banner::Small => b"Authorized use only.\n".to_vec(),
            Banner::Words => WORDS.to_vec(),
            Banner::Big => lines(100 * 1024),
            Banner::Binary => (1..=255u8).cycle().take(2048).collect(),
        },
    );
    let known = match c.key {
        Key::Known => "known_hosts.good",
        Key::Unknown => "known_hosts.unknown",
        Key::Changed => "known_hosts.changed",
    };
    let _ = fs::copy(env().dir.join(known), env().dir.join("known_hosts"));
    let _ = fs::copy(
        env().dir.join(match c.auth {
            Auth::Allowed => "client_key.pub",
            Auth::Denied => "other_key.pub",
        }),
        env().dir.join("authorized_keys"),
    );
}

// ---------------------------------------------------------------------------------------------
// Host strings

fn spec_accepts(s: &str) -> bool {
    !s.is_empty()
        && s.chars().count() <= 255
        && !s.starts_with('-')
        && !s.contains("@-")
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || ".-_@:[]%".contains(c))
}

fn hosts() -> Vec<String> {
    let mut v: Vec<String> = [
        // never valid
        "",
        "-",
        "--",
        "-o",
        "-oProxyCommand=touch PWNED",
        "-oProxyCommand=touch${IFS}PWNED",
        "-F/dev/null",
        "user@-x",
        "user@-oProxyCommand=touch${IFS}PWNED",
        "a b",
        "a\tb",
        "a\nb",
        "a\rb",
        "a\0b",
        " a",
        "a ",
        "\u{a0}a",
        "a;touch PWNED",
        "a;touch${IFS}PWNED",
        "a`touch${IFS}PWNED`",
        "$(touch${IFS}PWNED)",
        "a$(touch${IFS}PWNED)",
        "${IFS}",
        "a'b",
        "a\"b",
        "a\\b",
        "a|b",
        "a&b",
        "a>b",
        "a<b",
        "a*b",
        "a?b",
        "a{b,c}",
        "a(b)",
        "a#b",
        "a~b",
        "a=b",
        "a,b",
        "a+b",
        "a!b",
        "a^b",
        "a/b",
        "é",
        "日本語",
        "a\u{202e}b",
        "a\u{200b}b",
        "a\u{ff1b}b",
        "ａ",
        "a\u{301}",
        "\u{661}\u{662}",
        // valid
        "devbox",
        "user@devbox",
        "user@host@x",
        "a@b",
        "@",
        "user@",
        "@host",
        ":",
        "::",
        "::1",
        "[::1]",
        "[::1]:22",
        "[::1]:2222",
        "fe80::1%eth0",
        "[fe80::1%eth0]",
        "%h",
        "%n",
        "%%",
        "%n%h%p",
        "a%",
        "%r",
        "%u",
        "%C",
        "%L",
        "[a-z]",
        "[",
        "]",
        "[]",
        ".",
        "..",
        "1.2.3.4",
        "_",
        "a-b",
        "a-",
        "xn--n3h",
        "A.B",
        "0x7f.1",
        "localhost",
        "127.0.0.1",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    for n in [63, 64, 255, 256, 1000, 100_000, 140_000] {
        v.push("a".repeat(n));
    }
    v
}

// ---------------------------------------------------------------------------------------------
// The host

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(tag = "op")]
enum Action {
    Shell { v: Shell },
    Pre { v: Pre },
    After { v: After },
    Stderr { v: Stderr },
    Banner { v: Banner },
    Key { v: Key },
    Auth { v: Auth },
    Connect,
    Hello,
    Snap,
    Wipe,
    Kill,
    Stall,
    KillMid { ms: u64 },
    FaultUpload { kb: u64 },
    StopListener,
    ConnectKill { ms: u64 },
    Hostile { i: usize },
    Config,
}

struct Sess {
    cfg: Cfg,
    host: Host,
    client: Arc<Client>,
    connected: bool,
    repo: slice_core::fixture::Repo,
    extra: Vec<Host>,
    seen: BTreeSet<String>,
}

static TRIAL: AtomicUsize = AtomicUsize::new(0);

fn host_name() -> String {
    format!("rp{}", TRIAL.fetch_add(1, Ordering::Relaxed))
}

fn sshd_log_marks() -> (usize, usize) {
    let log = String::from_utf8_lossy(&read("sshd.log")).into_owned();
    let accepted = log.matches("Accepted publickey").count();
    let forwards = ["tcpip-forward", "direct-tcpip", "auth-agent", "x11-req", "streamlocal"]
        .iter()
        .map(|k| log.matches(k).count())
        .sum();
    (accepted, forwards)
}

impl Sess {
    fn fresh(&mut self) {
        let name = host_name();
        self.host = Host::parse(&name).unwrap();
        self.client = Client::get(&self.host);
        self.connected = false;
    }

    /// What a connection attempt under `cfg` should do.
    fn expect(&self) -> Expect {
        let c = &self.cfg;
        if c.key != Key::Known {
            return Expect::HostKey(c.key);
        }
        if c.auth == Auth::Denied {
            return Expect::Denied;
        }
        match c.pre {
            Pre::Over64k | Pre::Huge => Expect::Garbled,
            Pre::FakeMarker => Expect::Either,
            _ => Expect::Ok,
        }
    }

    fn hello(&self) -> Result<(), Failure> {
        match self.client.request(Request::Hello { version: VERSION }) {
            Ok(Response::Hello { version, .. }) if version == VERSION => Ok(()),
            other => Err(bad("hello-reply", format!("{other:?}"))),
        }
    }

    fn snap(&self) -> Result<(), Failure> {
        let root = self.repo.root.clone();
        match self.client.request(Request::Snapshot { path: root.clone() }) {
            Ok(Response::Snapshot(Ok(s))) if s.target.root == root => Ok(()),
            other => Err(bad(
                "snapshot-reply",
                format!("{:?}", other.map(|r| format!("{r:?}").chars().take(200).collect::<String>())),
            )),
        }
    }

    /// Nothing the hardening options turn off may be on.
    fn off(&self, when: &str) -> Result<(), Failure> {
        let e = env();
        for port in [e.fwd, 19998, 19999] {
            if !refused(port) && on("forwarding") {
                return Err(bad("no-forwarding", format!("port {port} is open {when}")));
            }
        }
        let sockets = fs::read_dir(e.dir.join("ctl")).map(|d| d.count()).unwrap_or(0);
        if sockets != 0 && on("control-socket") {
            return Err(bad("no-control-socket", format!("{sockets} control sockets {when}")));
        }
        let session = String::from_utf8_lossy(&read("session.log")).into_owned();
        for line in session.lines() {
            let live = |k: &str| {
                line.split(k).nth(1).is_some_and(|r| !r.starts_with(' ') && !r.is_empty())
            };
            if (live("AGENT=") || live("DISPLAY=") || live("TTY=")) && on("agent-x11-tty") {
                return Err(bad("no-agent-x11-tty", format!("{when}: {line}")));
            }
        }
        let (_, forwards) = sshd_log_marks();
        if forwards != 0 && on("forwarding") {
            return Err(bad("no-forwarding", format!("sshd saw {forwards} forwarding requests")));
        }
        if let Some(p) = pwned() {
            return Err(bad("no-injection", format!("{} exists", p.display())));
        }
        Ok(())
    }

    fn gone(&self, what: &str) -> Result<(), Failure> {
        let ssh = settle(Duration::from_secs(10), || ssh_for(self.host.as_str()));
        if !ssh.is_empty() && on("ssh-left-behind") {
            return Err(bad("ssh-left-behind", format!("ssh {ssh:?} still running {what}")));
        }
        Ok(())
    }

    fn connect(&mut self) -> Result<(), Failure> {
        let before = fs::read(env().dir.join("known_hosts")).unwrap_or_default();
        let (accepted_before, _) = sshd_log_marks();
        let start = Instant::now();
        let result = self.client.connect();
        let took = start.elapsed();
        let host = self.host.as_str().to_owned();
        obs(format!(
            "connect {:?} -> {:?} in {took:?}",
            self.cfg,
            result.as_ref().map(|_| ()).map_err(|e| e.as_str())
        ));
        if took > Duration::from_secs(150) {
            return Err(bad("connect-bounded", format!("connect took {took:?}")));
        }
        let was = self.connected;
        let expect = self.expect();
        match (&result, expect) {
            (Ok(()), Expect::Ok | Expect::Either) => {
                self.connected = true;
                self.hello()?;
                self.snap()?;
                self.off("after connect")?;
            }
            (Ok(()), _) if was => {} // the live connection was still up, so nothing was tried
            (Ok(()), Expect::HostKey(_)) => {
                return Err(bad(
                    "never-trust-by-itself",
                    format!("connected with the {:?} host key", self.cfg.key),
                ));
            }
            (Ok(()), Expect::Denied) => {
                return Err(bad("denied-key-connects", "connected with a key the host refuses"));
            }
            (Ok(()), Expect::Garbled) => {
                if on("banner-over-limit") {
                    return Err(bad(
                        "banner-over-limit",
                        format!("connected through a {:?} banner", self.cfg.pre),
                    ));
                }
                self.connected = true;
            }
            (Err(e), Expect::Ok) => {
                self.connected = false;
                let poisoned = self.truncated();
                let check = match self.cfg.pre {
                    _ if poisoned => "fault-heals",
                    Pre::FakeProbe => "banner-fake-probe",
                    Pre::PartialMarkerNoNul => "banner-partial-marker",
                    _ if self.cfg.after == After::Big && self.cfg.shell == Shell::Post => {
                        "output-after-probe"
                    }
                    _ => "connect-ok",
                };
                if on(check) {
                    return Err(bad(check, format!("connect failed under {:?}: {e}", self.cfg)));
                }
            }
            (Err(e), Expect::Either) => {
                self.connected = false;
                let _ = e;
            }
            (Err(e), Expect::HostKey(key)) => {
                self.connected = false;
                let trust = format!(
                    "Connect to {host} once in Terminal with `ssh {host}` to trust it, then try again."
                );
                // An unknown key gets the advice to trust it; a changed one must not.
                let said = match key {
                    Key::Changed => e.contains("has changed") && e.contains(&format!("{host}")),
                    _ => *e == trust,
                };
                if !said && on("hostkey-message") {
                    return Err(bad("hostkey-message", format!("{key:?}: {e}")));
                }
                if key == Key::Changed && *e == trust && on("changed-key-message") {
                    return Err(bad(
                        "changed-key-message",
                        format!("a CHANGED host key gets the unknown-key advice: {e}"),
                    ));
                }
                let after = fs::read(env().dir.join("known_hosts")).unwrap_or_default();
                if after != before {
                    return Err(bad("known-hosts-untouched", "known_hosts changed on a refused key"));
                }
                if sshd_log_marks().0 != accepted_before {
                    return Err(bad("hostkey-before-auth", "the client authenticated to a refused host"));
                }
            }
            (Err(e), Expect::Denied) => {
                self.connected = false;
                if !e.contains("didn't accept your SSH key") && on("denied-message") {
                    return Err(bad("denied-message", format!("refused key, but Slice says: {e}")));
                }
            }
            (Err(e), Expect::Garbled) => {
                self.connected = false;
                obs(format!("garbled banner {:?} message: {e}", self.cfg.pre));
                if e.contains("doesn't match this version of Slice") && on("banner-message") {
                    return Err(bad(
                        "banner-message",
                        format!("a {:?} banner is reported as: {e}", self.cfg.pre),
                    ));
                }
            }
        }
        if result.is_err() {
            self.gone("after a failed connect")?;
            if let Some(p) = pwned() {
                return Err(bad("no-injection", format!("{} exists", p.display())));
            }
        }
        // After the real hostkey states, known_hosts must be what it was (no auto-add).
        if self.cfg.key == Key::Known && result.is_ok() && !was {
            let after = fs::read(env().dir.join("known_hosts")).unwrap_or_default();
            if after != before && on("known-hosts-untouched") {
                return Err(bad(
                    "known-hosts-untouched",
                    format!(
                        "a successful session rewrote known_hosts:\n{}",
                        String::from_utf8_lossy(&after)
                    ),
                ));
            }
        }
        Ok(())
    }

    fn lost(&mut self, what: &str) -> Result<(), Failure> {
        self.connected = false;
        let start = Instant::now();
        let r = self.client.request(Request::Hello { version: VERSION });
        match r {
            Err(e) if e.starts_with("Lost connection to") => {}
            other => {
                return Err(bad(
                    "lost-error",
                    format!("{what}: a request on a dead connection gave {other:?}"),
                ));
            }
        }
        if start.elapsed() > Duration::from_secs(5) {
            return Err(bad("lost-fast", format!("{what}: the error took {:?}", start.elapsed())));
        }
        self.gone(what)?;
        let servers = settle(Duration::from_secs(10), servers);
        if !servers.is_empty() && on("server-left-behind") {
            return Err(bad(
                "server-left-behind",
                format!("{what}: Slice servers {servers:?} still run on the host"),
            ));
        }
        Ok(())
    }

    /// Whether an interrupted upload left a server that isn't the one its folder names.
    fn truncated(&self) -> bool {
        let root = env().dir.join("home/.local/share/slice/server");
        fs::read_dir(&root).into_iter().flatten().flatten().any(|e| {
            fs::read(e.path().join("slice-server"))
                .is_ok_and(|b| slice_core::protocol::build_id(&b) != e.file_name().to_string_lossy())
        })
    }

    /// Every installed folder holds the server its name says.
    fn installed(&self) -> Result<(), Failure> {
        let root = env().dir.join("home/.local/share/slice/server");
        for entry in fs::read_dir(&root).into_iter().flatten().flatten() {
            let id = entry.file_name().to_string_lossy().into_owned();
            let file = entry.path().join("slice-server");
            if let Ok(bytes) = fs::read(&file) {
                let want = slice_core::protocol::build_id(&bytes);
                if want != id && on("install-complete") {
                    obs(format!("truncated install: {} of the server's bytes", bytes.len()));
                    return Err(bad(
                        "install-complete",
                        format!("an installed slice-server doesn't hash to its folder name ({} bytes, folder {})", if bytes.len() < 14_000_000 { "fewer than the server's" } else { "all" }, &id[..12]),
                    ));
                }
            }
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug)]
enum Expect {
    Ok,
    Either,
    Garbled,
    Denied,
    HostKey(Key),
}

struct Ssh;

impl TearHost for Ssh {
    type App = Sess;
    type Action = Action;
    type Reply = ();
    type Snap = serde_json::Value;

    fn open(&self, _: &HostCtx) -> Result<Sess, Failure> {
        let _ = env();
        // A server-side key the rig refuses, for the Denied state.
        kill_sessions("KILL");
        apply(&DEFAULT);
        let _ = fs::remove_file(env().dir.join("PWNED"));
        let _ = fs::remove_dir_all(env().dir.join("home/.local"));
        let _ = fs::write(env().dir.join("session.log"), "");
        let _ = fs::write(env().dir.join("sshd.log"), "");
        let _ = fs::remove_dir_all(env().dir.join("ctl"));
        let _ = fs::create_dir(env().dir.join("ctl"));
        let name = host_name();
        let host = Host::parse(&name).unwrap();
        let repo = slice_core::fixture::Repo::new();
        repo.git(&["config", "commit.gpgsign", "false"]);
        fs::write(repo.root.join("README"), "hello\n").unwrap();
        repo.git(&["add", "README"]);
        repo.git(&["commit", "-m", "initial"]);
        Ok(Sess {
            cfg: DEFAULT,
            client: Client::get(&host),
            host,
            connected: false,
            repo,
            extra: Vec::new(),
            seen: BTreeSet::new(),
        })
    }

    fn act(&self, s: &mut Sess, a: Action, ctx: &HostCtx) -> Result<(), Failure> {
        let before = Instant::now();
        let r = self.run(s, a, ctx);
        obs(format!("{a:?} -> {} ({:?})", if r.is_ok() { "ok" } else { "FAIL" }, before.elapsed()));
        r?;
        s.installed()?;
        if let Some(p) = pwned() {
            return Err(bad("no-injection", format!("{} exists after {a:?}", p.display())));
        }
        Ok(())
    }

    fn observe(&self, s: &Sess, _: &HostCtx) -> Option<serde_json::Value> {
        Some(json!({"cfg": s.cfg, "connected": s.connected}))
    }

    fn close(&self, s: Sess, _: &HostCtx) {
        kill("CONT", env().sshd);
        kill_sessions("KILL");
        let _ = settle(Duration::from_secs(5), || ssh_for(s.host.as_str()));
        apply(&DEFAULT);
    }
}

impl Ssh {
    fn run(&self, s: &mut Sess, a: Action, ctx: &HostCtx) -> Result<(), Failure> {
        match a {
            Action::Shell { v } => {
                s.cfg.shell = v;
                apply(&s.cfg);
            }
            Action::Pre { v } => {
                s.cfg.pre = v;
                apply(&s.cfg);
            }
            Action::After { v } => {
                s.cfg.after = v;
                apply(&s.cfg);
            }
            Action::Stderr { v } => {
                s.cfg.stderr = v;
                apply(&s.cfg);
            }
            Action::Banner { v } => {
                s.cfg.banner = v;
                apply(&s.cfg);
            }
            Action::Key { v } => {
                s.cfg.key = v;
                apply(&s.cfg);
            }
            Action::Auth { v } => {
                s.cfg.auth = v;
                apply(&s.cfg);
            }
            Action::Connect => s.connect()?,
            Action::Hello => s.hello()?,
            Action::Snap => s.snap()?,
            Action::Wipe => {
                let _ = fs::remove_dir_all(env().dir.join("home/.local"));
            }
            Action::Kill => {
                kill_sessions("KILL");
                s.lost("after sshd was killed")?;
            }
            Action::StopListener => {
                // A live connection would make `connect` a no-op: start from none.
                kill_sessions("KILL");
                s.fresh();
                kill("STOP", env().sshd);
                let start = Instant::now();
                let r = s.client.connect();
                let took = start.elapsed();
                kill("CONT", env().sshd);
                obs(format!("listener stalled: {r:?} after {took:?}"));
                s.connected = r.is_ok();
                if took > Duration::from_secs(120) && on("connect-stall-bounded") {
                    return Err(bad("connect-stall-bounded", format!("took {took:?}")));
                }
                if r.is_ok() && !s.connected {
                    unreachable!();
                }
                s.gone("after a connect to a stalled sshd")?;
            }
            Action::ConnectKill { ms } => {
                // A live connection would make `connect` a no-op: start from none.
                kill_sessions("KILL");
                s.fresh();
                let t = std::thread::spawn(move || {
                    std::thread::sleep(Duration::from_millis(ms));
                    kill_sessions("KILL");
                });
                let start = Instant::now();
                let r = s.client.connect();
                t.join().unwrap();
                obs(format!("connect killed at {ms} ms: {:?} in {:?}", r.as_ref().err(), start.elapsed()));
                s.connected = r.is_ok();
                if r.is_ok() {
                    // The kill may have landed after the connect: either way the next request
                    // must be an answer or a clean loss.
                    match s.client.request(Request::Hello { version: VERSION }) {
                        Ok(Response::Hello { .. }) => {}
                        Err(e) if e.starts_with("Lost connection") => s.connected = false,
                        other => return Err(bad("connect-kill-reply", format!("{other:?}"))),
                    }
                }
                kill_sessions("KILL");
                s.gone("after a connect was cut")?;
                s.connected = false;
            }
            Action::Stall => {
                let stopped = sessions();
                for p in &stopped {
                    kill("STOP", *p);
                }
                let start = Instant::now();
                let r = s.client.request(Request::Snapshot {
                    path: s.repo.root.clone(),
                });
                let took = start.elapsed();
                obs(format!("stalled request: {r:?} after {took:?}"));
                match &r {
                    Ok(_) => return Err(bad("stall-answered", "a stopped sshd answered")),
                    Err(e) => {
                        if !(e.starts_with("Lost connection") || e.contains("didn't answer in time")) {
                            return Err(bad("stall-error", e.clone()));
                        }
                    }
                }
                let leftover = ssh_for(s.host.as_str());
                kill_sessions("KILL");
                if took > Duration::from_secs(165) && on("stall-bounded") {
                    return Err(bad(
                        "stall-bounded",
                        format!("a stalled link took {took:?} to become an error (documented: 150 s)"),
                    ));
                }
                if took > Duration::from_secs(75) && on("stall-keepalive") {
                    return Err(bad(
                        "stall-keepalive",
                        format!(
                            "keepalives (15 s x 3) should end a stalled link by ~60 s; it took {took:?}: {r:?}"
                        ),
                    ));
                }
                if !leftover.is_empty() && on("ssh-left-behind") {
                    return Err(bad(
                        "ssh-left-behind",
                        format!("ssh {leftover:?} was still running when the error came back"),
                    ));
                }
                s.lost("after a stalled link")?;
            }
            Action::KillMid { ms } => {
                let c = s.client.clone();
                let root = s.repo.root.clone();
                let t = std::thread::spawn(move || c.request(Request::Snapshot { path: root }));
                std::thread::sleep(Duration::from_millis(ms));
                kill_sessions("KILL");
                match t.join().unwrap() {
                    Ok(Response::Snapshot(Ok(snap))) if snap.target.root == s.repo.root => {}
                    Err(e) if e.starts_with("Lost connection") => {}
                    other => {
                        return Err(bad(
                            "kill-mid-request",
                            format!("{other:?}").chars().take(300).collect::<String>(),
                        ));
                    }
                }
                s.lost("after sshd was killed mid-request")?;
            }
            Action::FaultUpload { kb } => {
                kill_sessions("KILL");
                s.fresh();
                let _ = fs::remove_dir_all(env().dir.join("home/.local"));
                let want = kb * 1024;
                let done = Arc::new(std::sync::atomic::AtomicBool::new(false));
                let flag = done.clone();
                let watcher = std::thread::spawn(move || {
                    let root = env().dir.join("home/.local/share/slice/server");
                    let start = Instant::now();
                    while !flag.load(Ordering::Relaxed) && start.elapsed() < Duration::from_secs(60) {
                        for dir in fs::read_dir(&root).into_iter().flatten().flatten() {
                            for f in fs::read_dir(dir.path()).into_iter().flatten().flatten() {
                                let name = f.file_name().to_string_lossy().into_owned();
                                if name.starts_with(".upload.")
                                    && f.metadata().map(|m| m.len()).unwrap_or(0) >= want
                                {
                                    kill_sessions("KILL");
                                    return true;
                                }
                            }
                        }
                        std::thread::sleep(Duration::from_millis(1));
                    }
                    false
                });
                let r = s.client.connect();
                done.store(true, Ordering::Relaxed);
                let hit = watcher.join().unwrap();
                obs(format!("fault upload {kb} KiB hit={hit}: {r:?}"));
                s.connected = r.is_ok();
                if !hit && r.is_ok() {
                    // The upload finished before the watcher saw it: not a fault at all.
                    return Ok(());
                }
                s.installed()?;
                kill_sessions("KILL");
                s.fresh();
                // A host that lost one upload must still connect on the next try, unless
                // something else about it keeps any connect from working.
                let next = s.client.connect();
                obs(format!("after the fault: {next:?}"));
                s.connected = next.is_ok();
                if let Err(e) = next
                    && matches!(s.expect(), Expect::Ok)
                    && on("fault-heals")
                {
                    return Err(bad(
                        "fault-heals",
                        format!("after an upload cut at {kb} KiB the next connect fails: {e}"),
                    ));
                }
            }
            Action::Config => {
                let leading: Vec<OsString> = vec![
                    "-F".into(),
                    env().dir.join("ssh_config").into(),
                    "-G".into(),
                ];
                let host = Host::parse("devbox").unwrap();
                let argv = ssh::args(&leading, &host, "true");
                let out = Command::new("/usr/bin/ssh")
                    .args(&argv)
                    .output()
                    .map_err(|e| bad("ssh-g", e.to_string()))?;
                let text = String::from_utf8_lossy(&out.stdout).into_owned();
                let want = [
                    ("forwardagent", "no"),
                    ("forwardx11", "no"),
                    ("clearallforwardings", "yes"),
                    ("controlmaster", "false"),
                                        ("controlpersist", "no"),
                    ("stricthostkeychecking", "true"),
                    ("batchmode", "yes"),
                    ("serveraliveinterval", "15"),
                    ("serveralivecountmax", "3"),
                    ("connecttimeout", "10"),
                    ("requesttty", "false"),
                    ("escapechar", "none"),
                ];
                for k in ["controlpath", "localforward", "remoteforward", "dynamicforward"] {
                    if let Some(l) = text.lines().find(|l| l.starts_with(&format!("{k} "))) {
                        if l != "controlpath none" {
                            return Err(bad("effective-config", format!("{l}\n{text}")));
                        }
                    }
                }
                for (k, v) in want {
                    let got = text
                        .lines()
                        .find_map(|l| l.strip_prefix(k).and_then(|r| r.strip_prefix(' ')));
                    if got != Some(v) {
                        return Err(bad(
                            "effective-config",
                            format!("{k} is {got:?}, wanted {v}\n{text}"),
                        ));
                    }
                }
            }
            Action::Hostile { i } => self.hostile(s, i, ctx)?,
        }
        Ok(())
    }

    fn hostile(&self, s: &mut Sess, i: usize, ctx: &HostCtx) -> Result<(), Failure> {
        let list = hosts();
        let text = list[i % list.len()].clone();
        let shown: String = text.chars().take(60).collect();
        let parsed = Host::parse(&text);
        if parsed.is_ok() != spec_accepts(&text) {
            return Err(bad(
                "host-validation",
                format!("{shown:?}: Host::parse gave {:?}, the documented rule says {}", parsed.as_ref().map(|h| h.as_str().len()), spec_accepts(&text)),
            ));
        }
        let leading: Vec<OsString> = vec!["-F".into(), env().dir.join("ssh_config").into()];
        let command = "sh -c 'true'";
        match parsed {
            Err(_) => {
                // Planted bug: skip validation and the `--`, as a careless caller would.
                if ctx.bug.as_deref() == Some("no-dashdash") {
                    let mut argv: Vec<OsString> = leading.clone();
                    argv.extend(ssh::HARDENING.iter().map(OsString::from));
                    argv.push(text.clone().into());
                    // A leading-dash "host" is read as an option; this is then the host.
                    argv.push("devbox".into());
                    let _ = Command::new("/usr/bin/ssh")
                        .args(&argv)
                        .stdin(Stdio::null())
                        .output();
                    if let Some(p) = pwned() {
                        return Err(bad("no-injection", format!("{} exists after {shown:?}", p.display())));
                    }
                }
            }
            Ok(host) => {
                let argv = ssh::args(&leading, &host, command);
                let n = argv.len();
                let pos = argv.iter().position(|a| a == "--");
                if pos != Some(n - 3)
                    || argv[n - 2] != OsString::from(host.as_str())
                    || argv[n - 1] != OsString::from(command)
                    || argv[..n - 3].iter().any(|a| a.to_string_lossy().contains(host.as_str()) && host.as_str().len() > 1 && !a.to_string_lossy().starts_with('-') && a.to_string_lossy() == host.as_str())
                {
                    return Err(bad("dashdash-before-host", format!("{shown:?}: {argv:?}")));
                }
                if host.as_str().len() > 130_000 {
                    // Over the kernel's per-argument limit: ssh can't even start.
                    let start = Instant::now();
                    let r = Client::get(&host).connect();
                    obs(format!("huge host -> {:?} in {:?}", r.as_ref().err(), start.elapsed()));
                    if let Err(e) = &r
                        && e.contains("Check that OpenSSH is installed")
                        && on("long-host-message")
                    {
                        return Err(bad(
                            "long-host-message",
                            format!("a {}-character host says: {e}", host.as_str().len()),
                        ));
                    }
                } else {
                    let client = Client::get(&host);
                    let start = Instant::now();
                    let r = client.connect();
                    let took = start.elapsed();
                    obs(format!("host {shown:?} -> {:?} in {took:?}", r.as_ref().err()));
                    if took > Duration::from_secs(100) {
                        return Err(bad("host-bounded", format!("{shown:?} took {took:?}")));
                    }
                    if r.is_ok() {
                        s.extra.push(host.clone());
                    }
                }
                let left = settle(Duration::from_secs(10), || {
                    if s.extra.iter().any(|h| h == &host) {
                        vec![]
                    } else {
                        ssh_for(host.as_str())
                    }
                });
                if !left.is_empty() && on("ssh-left-behind") {
                    return Err(bad(
                        "ssh-left-behind",
                        format!("{shown:?}: ssh {left:?} still running after a failed connect"),
                    ));
                }
            }
        }
        if let Some(p) = pwned() {
            return Err(bad("no-injection", format!("{} exists after {shown:?}", p.display())));
        }
        s.off(&format!("after host {shown:?}"))
    }
}

// ---------------------------------------------------------------------------------------------
// The tests

struct Everything;

impl Test for Everything {
    type State = ();
    type Action = Action;

    fn info(&self) -> TestInfo {
        TestInfo {
            id: "rp-ssh".into(),
            description: Some("The real ssh transport against a user-mode sshd".into()),
            max_steps: Some(8),
            hosts: vec!["ssh".into()],
            bug: None,
            services: None,
            concurrency: None,
            allow_pending: None,
            processes: None,
        }
    }

    fn hosts(&self) -> Hosts {
        Hosts::new().host("ssh", Ssh)
    }

    fn state(&self) {}

    fn choices(&self, w: &World<'_, ()>) -> Vec<Choice<Action>> {
        let s = w.app::<Sess>("ssh");
        let mut c: Vec<(Action, u32)> = vec![
            (Action::Connect, 8),
            (Action::Wipe, 1),
            (Action::Config, 1),
        ];
        for v in [Shell::Bash, Shell::Sh, Shell::Noisy, Shell::Post] {
            c.push((Action::Shell { v }, 1));
        }
        for v in [
            Pre::None,
            Pre::Small,
            Pre::NoNewline,
            Pre::Exact64k,
            Pre::Over64k,
            Pre::Huge,
            Pre::Binary,
            Pre::PartialMarker,
            Pre::PartialMarkerNoNul,
            Pre::FakeMarker,
            Pre::FakeProbe,
        ] {
            c.push((Action::Pre { v }, 1));
        }
        for v in [After::None, After::Small, After::Big] {
            c.push((Action::After { v }, 1));
        }
        for v in [Stderr::None, Stderr::Small, Stderr::Big, Stderr::Words] {
            c.push((Action::Stderr { v }, 1));
        }
        for v in [Banner::None, Banner::Small, Banner::Words, Banner::Big, Banner::Binary] {
            c.push((Action::Banner { v }, 1));
        }
        for v in [Key::Known, Key::Unknown, Key::Changed] {
            c.push((Action::Key { v }, 1));
        }
        for v in [Auth::Allowed, Auth::Denied] {
            c.push((Action::Auth { v }, 1));
        }
        for kb in [64, 1024, 6000] {
            c.push((Action::FaultUpload { kb }, 1));
        }
        for ms in [20, 80, 150, 300] {
            c.push((Action::ConnectKill { ms }, 1));
        }
        c.push((Action::StopListener, 1));
        if s.connected {
            c.push((Action::Hello, 3));
            c.push((Action::Snap, 3));
            c.push((Action::Kill, 2));
            for ms in [0, 2, 8] {
                c.push((Action::KillMid { ms }, 2));
            }
            c.push((Action::Stall, 1));
        }
        // RP_OPS=Connect,After,Shell keeps only those actions, to aim a run at one finding.
        if let Some(ops) = std::env::var("RP_OPS").ok().filter(|o| !o.is_empty()) {
            let ops: Vec<&str> = ops.split(',').collect();
            c.retain(|(a, _)| {
                let name = format!("{a:?}");
                let op = name.split([' ', '{']).next().unwrap_or("");
                ops.iter().any(|o| *o == op)
            });
        }
        c.into_iter()
            .map(|(a, weight)| Choice::exact(a).weight(weight))
            .collect()
    }

    fn act(&self, w: &mut World<'_, ()>, a: Action) -> Result<(), Failure> {
        w.send("ssh", a);
        Ok(())
    }
}

struct Names;

impl Test for Names {
    type State = ();
    type Action = Action;

    fn info(&self) -> TestInfo {
        TestInfo {
            id: "rp-ssh-hosts".into(),
            description: Some("Hostile host strings through the real validation and ssh".into()),
            max_steps: Some(10),
            hosts: vec!["ssh".into()],
            bug: Some("no-dashdash".into()),
            services: None,
            concurrency: None,
            allow_pending: None,
            processes: None,
        }
    }

    fn hosts(&self) -> Hosts {
        Hosts::new().host("ssh", Ssh)
    }

    fn state(&self) {}

    fn choices(&self, _: &World<'_, ()>) -> Vec<Choice<Action>> {
        let mut c = vec![Choice::exact(Action::Config)];
        c.extend((0..hosts().len()).map(|i| Choice::exact(Action::Hostile { i })));
        c
    }

    fn act(&self, w: &mut World<'_, ()>, a: Action) -> Result<(), Failure> {
        w.send("ssh", a);
        Ok(())
    }
}

fn main() -> std::io::Result<()> {
    serve_tests(vec![Box::new(Everything), Box::new(Names)])
}
