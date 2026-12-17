//! How the client picks and starts a Slice server on a repository host, and what it falls
//! back to. The real `src/remote.rs` (Client::connect, establish, start) with its connection,
//! ssh and reply modules, plus the real `servers.rs` and `script.rs`, run against:
//!   * a stand-in `ssh` (this binary, called as `ssh`) that runs the remote command with
//!     `/bin/sh -c` under a temp HOME and relays the pipes the way sshd does, so killing ssh
//!     does not kill the remote process;
//!   * a fake `uname` and fake Slice binaries (python and the real fixture slice-server) on
//!     the host's PATH and in `~/Applications/Slice.app` / `~/.local/share/slice/server`.
//! The oracle for the commands the client runs, and for the message of each outcome, is written
//! from the documented behavior, not from the client's code.
//!
//! Env: RP_LONG=1 also runs the scenarios that wait out the 60 s Hello timer.
#![allow(dead_code, unused_imports)]

#[path = "../../../../src"]
mod app {
    pub mod remote;
}
use app::remote;
#[path = "../../../../src/remote/script.rs"]
mod script;
#[path = "../../../../src/remote/servers.rs"]
mod servers;

mod local {
    pub use slice_core::{Result, Snapshot};
}
mod state {
    pub use slice_core::{FileDiff, FileStat};
}
/// The same lookup as `src/theme/store.rs::config_dir`, minus its `cfg!(test)` early return.
mod theme {
    pub mod store {
        use std::path::PathBuf;
        pub fn config_dir() -> Option<PathBuf> {
            let env = |k: &str| {
                std::env::var_os(k)
                    .filter(|v| !v.is_empty())
                    .map(PathBuf::from)
            };
            env("SLICE_CONFIG_DIR")
                .or_else(|| env("XDG_CONFIG_HOME").map(|d| d.join("slice")))
                .or_else(|| env("HOME").map(|d| d.join(".config/slice")))
        }
    }
}

use remote::{Client, Host};
use script::{BuildId, Script, command};
use serde::{Deserialize, Serialize};
use slice_core::protocol::{Request, Response, VERSION};
use std::fs;
use std::io::{Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};
use tear_host::{
    Choice, Failure, Host as TearHost, HostCtx, Hosts, Test, TestInfo, World, serve_tests,
};

// ------------------------------------------------------------------ the stand-in ssh

fn append(path: &Path, text: &str) {
    let mut f = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .unwrap();
    f.write_all(text.as_bytes()).unwrap();
}

/// `ssh [options] -- host command`: runs `command` through `/bin/sh -c`, as the login shell
/// of the host would, under the rig's HOME. The pipes are relayed, so when this process is
/// killed the remote process keeps running with its stdin closed, as under sshd.
fn fake_ssh() -> ! {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let dd = args.iter().position(|a| a == "--").expect("-- before the host");
    let cmd = args[dd + 2].clone();
    let ctl = PathBuf::from(std::env::var_os("RP_CTL").expect("RP_CTL"));
    let home = std::env::var_os("RP_HOME").expect("RP_HOME");
    append(&ctl.join("ssh.log"), &format!("{cmd}\n"));
    append(&ctl.join("ssh.pids"), &format!("{}\n", std::process::id()));
    let n = fs::read_to_string(ctl.join("ssh.log")).unwrap().lines().count();
    if let Ok(fail) = fs::read_to_string(ctl.join("ssh.fail")) {
        if let Some((at, text)) = fail.split_once('\t') {
            if at.trim().parse::<usize>() == Ok(n) {
                eprintln!("{}", text.trim_end());
                std::process::exit(255);
            }
        }
    }
    let banner = fs::read(ctl.join("banner")).unwrap_or_default();
    let mut child = Command::new("/bin/sh")
        .arg("-c")
        .arg(&cmd)
        .env("HOME", &home)
        .env_remove("XDG_CONFIG_HOME")
        .env(
            "PATH",
            format!("{}/bin:/usr/local/bin:/usr/bin:/bin", home.to_string_lossy()),
        )
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("sh");
    // A login shell prints its banner before the command runs.
    {
        let mut out = std::io::stdout().lock();
        let _ = out.write_all(&banner);
        let _ = out.flush();
    }
    let mut cin = child.stdin.take().unwrap();
    std::thread::spawn(move || {
        let mut buf = [0u8; 8192];
        let mut stdin = std::io::stdin().lock();
        while let Ok(n) = stdin.read(&mut buf) {
            if n == 0 || cin.write_all(&buf[..n]).is_err() {
                break;
            }
            let _ = cin.flush();
        }
    });
    let mut cout = child.stdout.take().unwrap();
    let out = std::thread::spawn(move || {
        let mut buf = [0u8; 8192];
        while let Ok(n) = cout.read(&mut buf) {
            if n == 0 {
                break;
            }
            let mut o = std::io::stdout().lock();
            if o.write_all(&buf[..n]).is_err() || o.flush().is_err() {
                break;
            }
        }
    });
    let mut cerr = child.stderr.take().unwrap();
    let err = std::thread::spawn(move || {
        let mut buf = [0u8; 8192];
        while let Ok(n) = cerr.read(&mut buf) {
            if n == 0 {
                break;
            }
            let mut o = std::io::stderr().lock();
            if o.write_all(&buf[..n]).is_err() {
                break;
            }
        }
    });
    let status = child.wait().unwrap();
    let _ = out.join();
    let _ = err.join();
    use std::os::unix::process::ExitStatusExt;
    std::process::exit(status.code().unwrap_or_else(|| 128 + status.signal().unwrap_or(0)));
}

// ------------------------------------------------------------------ fakes

/// One generic python Slice binary: `cfg` picks how it misbehaves. It speaks this build's
/// protocol `VERSION` unless `cfg` names another.
fn fake_text(cfg: &str) -> String {
    format!(
        r#"#!/usr/bin/python3
import sys, os, struct, json, time
CFG = json.loads('{cfg}')
pid = os.getpid()
LOG = os.path.join(os.environ["RP_CTL"], "proc.log")
def log(s):
    with open(LOG, "a") as f:
        f.write("%d %s\n" % (pid, s))
log("start %s %s" % (CFG["tag"], " ".join(sys.argv[1:])))
mode = CFG["mode"]
out, inp = sys.stdout.buffer, sys.stdin.buffer
MARK = b"\x00SLICE-SERVER-1\x00"
if mode == "window":
    time.sleep(3600)
elif mode == "silent_exit":
    sys.exit(0)
elif mode == "junk_exit":
    out.write(b"Usage: slice [OPTIONS]\nerror: unknown option --slice-server-stdio\n"); out.flush()
    sys.exit(0)
elif mode == "junk_sleep":
    out.write(b"Slice 0.3 starting...\n"); out.flush()
    time.sleep(3600)
elif mode == "bigjunk":
    out.write(b"x" * 70000); out.flush()
    time.sleep(3600)
def send(id, body):
    b = json.dumps({{"id": id, "body": body}}).encode()
    out.write(struct.pack(">I", len(b)) + b); out.flush()
time.sleep(CFG.get("delay_marker", 0))
out.write(MARK); out.flush()
if CFG.get("crash") == "after_marker":
    sys.stderr.write("fake slice: crashed\n"); sys.exit(1)
build = CFG.get("build") or os.path.basename(os.path.dirname(os.path.realpath(sys.argv[0])))
while True:
    h = inp.read(4)
    if len(h) < 4:
        log("eof")
        break
    n = struct.unpack(">I", h)[0]
    m = json.loads(inp.read(n))
    body = m["body"]
    kind = body if isinstance(body, str) else next(iter(body))
    log("recv " + kind)
    if kind == "Hello":
        time.sleep(CFG.get("delay_hello", 0))
        if CFG.get("crash") == "half_frame":
            b = json.dumps({{"id": m["id"], "body": {{"Hello": {{"version": {VERSION}, "build": build, "os": "linux", "arch": "x86_64"}}}}}}).encode()
            out.write(struct.pack(">I", len(b)) + b[:7]); out.flush()
            sys.stderr.write("fake slice: crashed mid-frame\n"); sys.exit(1)
        send(m["id"], {{"Hello": {{"version": CFG.get("version", {VERSION}), "build": build, "os": "linux", "arch": "x86_64"}}}})
        log("hello %s %s" % (CFG.get("version", {VERSION}), build))
    else:
        send(m["id"], {{"Error": "fake"}})
"#
    )
}

fn cfg(tag: &str, extra: &str) -> String {
    format!(r#"{{"tag":"{tag}",{extra}}}"#).replace(",}", "}")
}

/// The real fixture `slice-server`, copied once, with its build id.
fn real_server() -> &'static (PathBuf, Vec<u8>, String) {
    static REAL: OnceLock<(PathBuf, Vec<u8>, String)> = OnceLock::new();
    REAL.get_or_init(|| {
        let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/debug/slice-server");
        let bytes = fs::read(&src).expect("target/debug/slice-server (fixture build) exists");
        let id = slice_core::protocol::build_id(&bytes);
        (src, bytes, id)
    })
}

/// A file no machine can run: an ELF header for an architecture nobody registered.
fn wrong_arch_bytes() -> Vec<u8> {
    let mut b = vec![0u8; 256];
    b[..8].copy_from_slice(b"\x7fELF\x02\x01\x01\x00");
    b[16] = 2;
    b[18] = 0x99;
    b[19] = 0x99;
    b[20] = 1;
    b
}

fn put(path: &Path, bytes: &[u8], mode: u32) {
    mkdirs(path.parent().unwrap());
    let tmp = path.with_extension("tmp-rp");
    fs::write(&tmp, bytes).unwrap();
    fs::set_permissions(&tmp, fs::Permissions::from_mode(mode)).unwrap();
    fs::rename(&tmp, path).unwrap();
}

/// Creates `dir` and every missing folder above it with mode 755.
fn mkdirs(dir: &Path) {
    let mut missing = Vec::new();
    let mut d = dir;
    while !d.exists() {
        missing.push(d.to_owned());
        d = d.parent().unwrap();
    }
    for d in missing.into_iter().rev() {
        fs::create_dir(&d).unwrap();
        fs::set_permissions(&d, fs::Permissions::from_mode(0o755)).unwrap();
    }
}

// ------------------------------------------------------------------ the scenario

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
enum UnameKind {
    LinuxX64,
    LinuxArm,
    MacArm,
    MacAarch64,
    MacIntel,
    FreeBsd,
    Riscv,
    Empty,
    Hostile,
    Long,
    Amd64,
    Arm64Linux,
    SplitLines,
}

impl UnameKind {
    fn text(self) -> String {
        match self {
            UnameKind::LinuxX64 => "Linux x86_64\n".into(),
            UnameKind::LinuxArm => "Linux aarch64\n".into(),
            UnameKind::MacArm => "Darwin arm64\n".into(),
            UnameKind::MacAarch64 => "Darwin aarch64\n".into(),
            UnameKind::MacIntel => "Darwin x86_64\n".into(),
            UnameKind::FreeBsd => "FreeBSD amd64\n".into(),
            UnameKind::Riscv => "Linux riscv64\n".into(),
            UnameKind::Empty => String::new(),
            UnameKind::Hostile => {
                "Linux x86_64x\x1b[31m; touch PWNED $(touch PWNED) `touch PWNED` \u{202e}\n".into()
            }
            UnameKind::Long => format!("Linux {}\n", "A".repeat(100_000)),
            UnameKind::Amd64 => "Linux amd64\n".into(),
            UnameKind::Arm64Linux => "Linux arm64\n".into(),
            UnameKind::SplitLines => "Linux\nx86_64\n".into(),
        }
    }

    /// The platform the host reports: (is mac, arch index 0 = x86_64, 1 = aarch64), or the
    /// kind of refusal.
    fn platform(self) -> Result<(bool, usize), Refusal> {
        match self {
            UnameKind::LinuxX64 | UnameKind::Amd64 | UnameKind::SplitLines => Ok((false, 0)),
            UnameKind::LinuxArm | UnameKind::Arm64Linux => Ok((false, 1)),
            UnameKind::MacArm | UnameKind::MacAarch64 => Ok((true, 1)),
            UnameKind::MacIntel => Err(Refusal::Intel),
            // "Linux x86_64x..." is no machine Slice knows.
            _ => Err(Refusal::Unknown),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Refusal {
    Intel,
    Unknown,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
enum ManualKind {
    Missing,
    Good,
    WrongArch,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
enum AppKind {
    Absent,
    /// A new Slice: starts the real server on `--slice-server-stdio`.
    Good,
    /// An old Slice that doesn't know the flag: opens a window (a sleep) and ignores stdin.
    Window,
    /// An old Slice that prints a usage error and exits 0.
    JunkExit,
    /// Prints a line and keeps going.
    JunkSleep,
    /// More than 64 KiB of junk, then keeps going.
    BigJunk,
    /// Exits 0 without a word.
    SilentExit,
    /// Answers Hello with another protocol version.
    WrongVersion,
    /// Answers Hello after `secs` seconds; `before_marker` delays the marker as well.
    Slow { secs: u8, before_marker: bool },
    /// Prints the marker, then dies.
    CrashAfterMarker,
    /// Dies in the middle of the Hello frame.
    CrashHalfFrame,
}

impl AppKind {
    /// Whether the client waits for this app to the end of its timer (no answer, no exit).
    fn hangs(self) -> bool {
        matches!(self, AppKind::Window | AppKind::JunkSleep)
    }
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
enum InstKind {
    Missing,
    /// The real server (right build for the folder only when it is the manual file).
    Real,
    /// Answers Hello with another build id.
    OtherBuild,
    /// Answers Hello with another protocol version, and the folder's build id.
    OtherVersion,
    /// Dies after the marker.
    Crash,
    /// Bytes nobody can run: the shell can't exec them, before any marker.
    Junk,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
enum SshErr {
    Refused,
    Denied,
    HostKey,
    Resolve,
    Timeout,
    Other,
}

impl SshErr {
    fn stderr(self) -> &'static str {
        match self {
            SshErr::Refused => "ssh: connect to host h port 22: Connection refused",
            SshErr::Denied => "me@h: Permission denied (publickey).",
            SshErr::HostKey => "Host key verification failed.",
            SshErr::Resolve => "ssh: Could not resolve hostname h: Name or service not known",
            SshErr::Timeout => "ssh: connect to host h port 22: Connection timed out",
            SshErr::Other => "kex_exchange_identification: read: Connection reset by peer",
        }
    }
    fn message(self) -> &'static str {
        match self {
            SshErr::Refused => "refused the connection",
            SshErr::Denied => "didn't accept your SSH key",
            SshErr::HostKey => "once in Terminal",
            SshErr::Resolve => "can't find the host",
            SshErr::Timeout => "timed out",
            SshErr::Other => "ssh said:",
        }
    }
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
#[serde(tag = "op")]
enum Step {
    Uname { kind: UnameKind },
    Manual { slot: u8, kind: ManualKind },
    App { kind: AppKind },
    Installed { kind: InstKind },
    Banner { kind: u8 },
    SshFail { nth: u8, err: SshErr },
    Share { writable: bool },
    Connect,
    Kill,
}

struct Rig {
    root: PathBuf,
    ctl: PathBuf,
    home: PathBuf,
    cfg: PathBuf,
    host: Host,
    uname: UnameKind,
    manual: [ManualKind; 3],
    app: AppKind,
    installed: InstKind,
    installed_dirty: bool,
    app_dirty: bool,
    share_writable: bool,
    fail_in: Option<(usize, SshErr)>,
    probed: bool,
    /// The host's uname as of the probe that the client keeps for its whole life.
    cached: Option<UnameKind>,
    live: Option<Live>,
    client: Option<std::sync::Arc<Client>>,
    connects: usize,
    old_path: Option<std::ffi::OsString>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Live {
    Installed,
    App,
}

#[derive(Serialize, Default)]
struct Report {
    commands: Vec<String>,
    outcome: String,
    secs: f32,
    skipped: bool,
}

const MANUAL_DIRS: [&str; 3] = ["linux-x86_64", "linux-aarch64", "macos-aarch64"];
static TRIAL: AtomicUsize = AtomicUsize::new(0);

/// The client also looks next to its own executable for `slice-server` and
/// `server/<platform>/slice-server`. The plan only knows the manual slots, so a server left
/// beside this model would make every plan wrong: say so instead.
fn stray_servers() -> Result<(), Failure> {
    let exe = std::env::current_exe().map_err(|e| Failure::assert("setup", e.to_string()))?;
    let dir = exe.parent().unwrap_or(Path::new("/"));
    let stray: Vec<PathBuf> = std::iter::once(dir.join("slice-server"))
        .chain(MANUAL_DIRS.iter().map(|p| dir.join("server").join(p).join("slice-server")))
        .filter(|p| p.is_file())
        .collect();
    if stray.is_empty() {
        Ok(())
    } else {
        Err(Failure::assert(
            "setup",
            format!("remove {stray:?}: the client would find it, and this model can't plan around it"),
        ))
    }
}

fn root() -> &'static Path {
    static ROOT: OnceLock<tempfile::TempDir> = OnceLock::new();
    ROOT.get_or_init(|| tempfile::Builder::new().prefix("rp-choice-").tempdir().unwrap())
        .path()
}

impl Rig {
    fn open(seed: u64) -> Result<Rig, Failure> {
        check_choose_table()?;
        stray_servers()?;
        let n = TRIAL.fetch_add(1, Ordering::Relaxed);
        let root = root().join(format!("t{n}"));
        let ctl = root.join("ctl");
        // HOME with spaces, quotes, a command substitution and a backslash in its name.
        let home_name = [
            "home",
            "my home",
            "h$(touch PWNED)`touch PWNED`;x",
            "q'uote\"dq\\bs & more",
        ][(seed % 4) as usize];
        let home = root.join(home_name);
        let cfg = root.join("cfg dir");
        mkdirs(&ctl.join("bin"));
        mkdirs(&home.join("bin"));
        mkdirs(&cfg);
        std::os::unix::fs::symlink(std::env::current_exe().unwrap(), ctl.join("bin/ssh")).unwrap();
        // The host's uname, a fake one first on its PATH.
        put(
            &home.join("bin/uname"),
            b"#!/bin/sh\ncat \"$RP_CTL/uname.out\"\n",
            0o755,
        );
        let old_path = std::env::var_os("PATH");
        let mut path = ctl.join("bin").into_os_string();
        path.push(":");
        path.push(old_path.clone().unwrap_or_default());
        unsafe {
            std::env::set_var("PATH", path);
            std::env::set_var("RP_CTL", &ctl);
            std::env::set_var("RP_HOME", &home);
            std::env::set_var("SLICE_CONFIG_DIR", &cfg);
        }
        let host = Host::parse(&format!("rp{n}")).unwrap();
        let mut rig = Rig {
            root,
            ctl,
            home,
            cfg,
            host,
            uname: UnameKind::LinuxX64,
            manual: [ManualKind::Missing; 3],
            app: AppKind::Absent,
            installed: InstKind::Missing,
            installed_dirty: false,
            app_dirty: false,
            share_writable: false,
            fail_in: None,
            probed: false,
            cached: None,
            live: None,
            client: None,
            connects: 0,
            old_path,
        };
        // A host that starts out as the focus names it, usually with a bundled server.
        let focus = std::env::var("RP_FOCUS").unwrap_or_default();
        let (uname, slot) = match focus.as_str() {
            "mac" | "mac-core" | "mac-long" => (UnameKind::MacArm, 2),
            "linux" | "linux-core" => (UnameKind::LinuxX64, 0),
            "uname" => (UnameKind::LinuxX64, 0),
            _ => ([UnameKind::LinuxX64, UnameKind::LinuxArm, UnameKind::MacArm][(seed / 4 % 3) as usize], (seed / 4 % 3) as u8 % 3),
        };
        rig.apply(Step::Uname { kind: uname });
        if focus != "mac-long" && seed / 16 % 4 != 0 {
            rig.apply(Step::Manual { slot, kind: ManualKind::Good });
        }
        Ok(rig)
    }

    fn write_uname(&self) {
        put(&self.ctl.join("uname.out"), self.uname.text().as_bytes(), 0o644);
    }

    fn manual_path(&self, slot: usize) -> PathBuf {
        self.cfg.join("server").join(MANUAL_DIRS[slot]).join("slice-server")
    }

    fn manual_bytes(&self, slot: usize) -> Option<Vec<u8>> {
        match self.manual[slot] {
            ManualKind::Missing => None,
            ManualKind::Good => Some(real_server().1.clone()),
            ManualKind::WrongArch => Some(wrong_arch_bytes()),
        }
    }

    fn apply(&mut self, step: Step) {
        match step {
            Step::Uname { kind } => {
                self.uname = kind;
                self.write_uname();
            }
            Step::Manual { slot, kind } => {
                let slot = slot as usize % 3;
                self.manual[slot] = kind;
                match self.manual_bytes(slot) {
                    Some(bytes) => put(&self.manual_path(slot), &bytes, 0o755),
                    None => {
                        let _ = fs::remove_file(self.manual_path(slot));
                    }
                }
                self.installed_dirty = true;
            }
            Step::App { kind } => {
                self.app = kind;
                self.app_dirty = true;
            }
            Step::Installed { kind } => {
                self.installed = kind;
                self.installed_dirty = true;
            }
            Step::Banner { kind } => {
                let text: &[u8] = match kind % 4 {
                    0 => b"",
                    1 => b"Welcome to the host\nLast login: yesterday\n",
                    2 => b"no newline banner",
                    _ => b"\x00SLICE-SERVER-",
                };
                put(&self.ctl.join("banner"), text, 0o644);
            }
            Step::SshFail { nth, err } => {
                let n = nth as usize % 4 + 1;
                self.fail_in = Some((n, err));
            }
            Step::Share { writable } => {
                self.share_writable = writable;
                let share = self.home.join(".local/share/slice");
                if writable {
                    mkdirs(&share);
                    fs::set_permissions(&share, fs::Permissions::from_mode(0o775)).unwrap();
                } else if share.exists() {
                    fs::set_permissions(&share, fs::Permissions::from_mode(0o755)).unwrap();
                }
            }
            Step::Connect | Step::Kill => unreachable!(),
        }
    }

    /// Writes the app and the installed server to the host's disk.
    fn materialize(&mut self) {
        if self.app_dirty {
            let apps = self.home.join("Applications");
            let _ = fs::remove_dir_all(&apps);
            let exe = apps.join("Slice.app/Contents/MacOS/slice");
            let fake = |tag: &str, extra: &str| fake_text(&cfg(tag, extra)).into_bytes();
            let bytes: Option<Vec<u8>> = match self.app {
                AppKind::Absent => None,
                AppKind::Good => {
                    let real = self.home.join("real-slice-server");
                    if !real.exists() {
                        put(&real, &real_server().1, 0o755);
                    }
                    Some(
                        format!(
                            "#!/bin/sh\necho \"$$ start app-good $*\" >> \"$RP_CTL/proc.log\"\n[ \"$*\" = --slice-server-stdio ] || exit 9\nexec \"$HOME/real-slice-server\" --stdio\n"
                        )
                        .into_bytes(),
                    )
                }
                AppKind::Window => Some(fake("app-window", r#""mode":"window""#)),
                AppKind::JunkExit => Some(fake("app-junk-exit", r#""mode":"junk_exit""#)),
                AppKind::JunkSleep => Some(fake("app-junk-sleep", r#""mode":"junk_sleep""#)),
                AppKind::BigJunk => Some(fake("app-bigjunk", r#""mode":"bigjunk""#)),
                AppKind::SilentExit => Some(fake("app-silent", r#""mode":"silent_exit""#)),
                AppKind::WrongVersion => {
                    Some(fake("app-wrongversion", &format!(r#""mode":"serve","version":{},"build":"app""#, VERSION + 1)))
                }
                AppKind::Slow { secs, before_marker } => {
                    let key = if before_marker { "delay_marker" } else { "delay_hello" };
                    Some(fake(
                        "app-slow",
                        &format!(r#""mode":"serve","{key}":{secs},"build":"app""#),
                    ))
                }
                AppKind::CrashAfterMarker => {
                    Some(fake("app-crash", r#""mode":"serve","crash":"after_marker""#))
                }
                AppKind::CrashHalfFrame => {
                    Some(fake("app-crash-half", r#""mode":"serve","crash":"half_frame","build":"app""#))
                }
            };
            if let Some(bytes) = bytes {
                put(&exe, &bytes, 0o755);
            }
            self.app_dirty = false;
        }
        if self.installed_dirty {
            if let Some((_, id)) = self.bundle_for_platform().ok().flatten() {
                let server = self.home.join(".local/share/slice/server");
                let _ = fs::remove_dir_all(&server);
                let exe = server.join(&id).join("slice-server");
                let fake = |tag: &str, extra: &str| fake_text(&cfg(tag, extra)).into_bytes();
                let bytes: Option<Vec<u8>> = match self.installed {
                    InstKind::Missing => None,
                    InstKind::Real => Some(real_server().1.clone()),
                    InstKind::OtherBuild => Some(fake(
                        "inst-other-build",
                        &format!(r#""mode":"serve","build":"{}""#, "f".repeat(64)),
                    )),
                    InstKind::OtherVersion => {
                        Some(fake("inst-other-version", &format!(r#""mode":"serve","version":{}"#, VERSION + 1)))
                    }
                    InstKind::Crash => Some(fake("inst-crash", r#""mode":"serve","crash":"after_marker""#)),
                    InstKind::Junk => Some(wrong_arch_bytes()),
                };
                if let Some(bytes) = bytes {
                    put(&exe, &bytes, 0o700);
                    let mut d = exe.parent().unwrap();
                    while d != self.home {
                        fs::set_permissions(d, fs::Permissions::from_mode(0o700)).unwrap();
                        d = d.parent().unwrap();
                    }
                    // Folders the user made by hand, not by the installer: keep the share
                    // folder's mode as the scenario says.
                    let share = self.home.join(".local/share/slice");
                    let m = if self.share_writable { 0o775 } else { 0o700 };
                    fs::set_permissions(share, fs::Permissions::from_mode(m)).unwrap();
                }
                self.installed_dirty = false;
            }
        }
    }

    fn platform_uname(&self) -> UnameKind {
        self.cached.unwrap_or(self.uname)
    }

    /// The platform's bundled server `(bytes, build id)`, or why there is none.
    fn bundle_for_platform(&self) -> Result<Option<(Vec<u8>, String)>, Refusal> {
        let (mac, arch) = self.platform_uname().platform()?;
        let slot = if mac { 2 } else { arch };
        Ok(self
            .manual_bytes(slot)
            .map(|b| {
                let id = slice_core::protocol::build_id(&b);
                (b, id)
            }))
    }
}

// ------------------------------------------------------------------ the oracle

#[derive(Clone, Debug, PartialEq)]
enum Outcome {
    Ok(Live),
    UploadedOk,
    Ssh(SshErr),
    Refused(Refusal),
    NoServerLinux(&'static str),
    NoServerMac,
    Mismatch,
    /// The server started, then stopped before it answered: reinstalling the same bytes
    /// wouldn't help.
    Failed,
    /// The server couldn't run even after one reinstall.
    Quit,
    Unsafe,
}

enum RunResult {
    Ok,
    Mismatch,
    Missing,
    /// Stopped after its marker.
    Crash,
    /// Couldn't run, before any marker: replaced once.
    Quit,
    Unsafe,
}

struct Plan {
    commands: Vec<String>,
    outcome: Outcome,
    /// What the host's install folder holds afterwards.
    installed: InstKind,
    probed: bool,
    /// The longest timer the plan waits out, in seconds.
    wait: u32,
    fail_in: Option<(usize, SshErr)>,
}

fn plan(rig: &Rig) -> Plan {
    let mut commands: Vec<String> = Vec::new();
    let mut installed = rig.installed;
    let mut wait = 0u32;
    let mut fail = rig.fail_in;
    let mut probed = rig.probed;
    macro_rules! finish {
        ($outcome:expr) => {{
            let left = fail.map(|(n, e)| (n.saturating_sub(commands.len()).max(1), e));
            return Plan {
                commands,
                outcome: $outcome,
                installed,
                probed,
                wait,
                fail_in: left,
            }
        }};
    }
    // Runs `cmd`; true when the stand-in ssh fails it.
    macro_rules! ssh {
        ($cmd:expr) => {{
            commands.push($cmd);
            match fail {
                Some((n, err)) if n == commands.len() => {
                    fail = None;
                    Some(err)
                }
                _ => None,
            }
        }};
    }
    if !probed {
        if let Some(err) = ssh!(command(Script::Probe)) {
            finish!(Outcome::Ssh(err));
        }
    }
    let (mac, arch) = match rig.platform_uname().platform() {
        Ok(p) => p,
        Err(r) => finish!(Outcome::Refused(r)),
    };
    probed = true;
    // A failure armed for a later connect counts down by what this one ran.
    let slot = if mac { 2 } else { arch };
    let arch_name = if arch == 0 { "x86_64" } else { "aarch64" };
    let bundle = rig.bundle_for_platform().unwrap();
    let app_ok = |hello: u32| match rig.app {
        AppKind::Good => true,
        AppKind::Slow { secs, .. } => (secs as u32) < hello,
        _ => false,
    };
    let Some((_, id)) = bundle else {
        if !mac {
            finish!(Outcome::NoServerLinux(arch_name));
        }
        if let Some(err) = ssh!(command(Script::RunApp)) {
            finish!(Outcome::Ssh(err));
        }
        if rig.app.hangs() {
            wait = 60;
        }
        if app_ok(60) {
            finish!(Outcome::Ok(Live::App));
        }
        finish!(Outcome::NoServerMac);
    };
    let build = BuildId::of(&rig_bytes(rig, slot));
    let run_result = |inst: InstKind| -> RunResult {
        if inst == InstKind::Missing {
            return RunResult::Missing;
        }
        if rig.share_writable {
            return RunResult::Unsafe;
        }
        match inst {
            InstKind::Real if real_server().2 == id => RunResult::Ok,
            InstKind::Real | InstKind::OtherBuild | InstKind::OtherVersion => RunResult::Mismatch,
            InstKind::Crash => RunResult::Crash,
            InstKind::Junk => RunResult::Quit,
            InstKind::Missing => unreachable!(),
        }
    };
    let ran = |r: RunResult| -> Option<Outcome> {
        match r {
            RunResult::Ok => Some(Outcome::Ok(Live::Installed)),
            RunResult::Crash => Some(Outcome::Failed),
            RunResult::Unsafe => Some(Outcome::Unsafe),
            _ => None,
        }
    };
    if let Some(err) = ssh!(command(Script::Run(&build))) {
        finish!(Outcome::Ssh(err));
    }
    if let Some(done) = ran(run_result(installed)) {
        finish!(done);
    }
    if mac {
        if let Some(err) = ssh!(command(Script::RunApp)) {
            finish!(Outcome::Ssh(err));
        }
        if rig.app.hangs() || matches!(rig.app, AppKind::Slow { secs, .. } if secs as u32 >= 10) {
            wait = 10;
        }
        if app_ok(10) {
            finish!(Outcome::Ok(Live::App));
        }
    }
    if let Some(err) = ssh!(command(Script::Install(&build))) {
        finish!(Outcome::Ssh(err));
    }
    if rig.share_writable {
        finish!(Outcome::Unsafe);
    }
    installed = if rig.manual[slot] == ManualKind::Good {
        InstKind::Real
    } else {
        InstKind::Junk
    };
    if let Some(err) = ssh!(command(Script::Run(&build))) {
        finish!(Outcome::Ssh(err));
    }
    // Uploaded: the folder holds the manual file's own bytes.
    match installed {
        InstKind::Real => finish!(Outcome::UploadedOk),
        _ => finish!(Outcome::Quit),
    }
}

fn rig_bytes(rig: &Rig, slot: usize) -> Vec<u8> {
    rig.manual_bytes(slot).unwrap()
}

// ------------------------------------------------------------------ process accounting

fn pids_of(path: &Path, field: usize) -> Vec<u32> {
    // Lines of `<pid> ...`, or just pids when field is 0.
    fs::read_to_string(path)
        .unwrap_or_default()
        .lines()
        .filter_map(|l| l.split_whitespace().nth(field)?.parse().ok())
        .collect()
}

fn alive(pid: u32) -> bool {
    match fs::read_to_string(format!("/proc/{pid}/stat")) {
        Ok(stat) => stat
            .rsplit_once(')')
            .and_then(|(_, rest)| rest.trim_start().chars().next())
            .is_some_and(|state| state != 'Z' && state != 'X'),
        Err(_) => false,
    }
}

fn cmdline0(pid: u32) -> String {
    fs::read(format!("/proc/{pid}/cmdline"))
        .map(|b| String::from_utf8_lossy(b.split(|c| *c == 0).next().unwrap_or(&[])).into_owned())
        .unwrap_or_default()
}

impl Rig {
    /// Slice server processes of this rig still running: started by a fake (from its log) or
    /// running a file under the rig's folders. Each with its tag.
    fn servers(&self) -> Vec<(u32, String)> {
        let log = fs::read_to_string(self.ctl.join("proc.log")).unwrap_or_default();
        let mut found: Vec<(u32, String)> = log
            .lines()
            .filter_map(|l| {
                let mut w = l.split_whitespace();
                let pid: u32 = w.next()?.parse().ok()?;
                (w.next()? == "start").then(|| (pid, w.next().unwrap_or("").to_owned()))
            })
            .filter(|(p, _)| alive(*p))
            .collect();
        for entry in fs::read_dir("/proc").into_iter().flatten().flatten() {
            let Some(pid) = entry.file_name().to_str().and_then(|s| s.parse::<u32>().ok()) else {
                continue;
            };
            if found.iter().any(|(p, _)| *p == pid) || !alive(pid) {
                continue;
            }
            if let Ok(exe) = fs::read_link(entry.path().join("exe")) {
                if exe.starts_with(&self.root) {
                    found.push((pid, format!("real:{}", exe.display())));
                }
            }
        }
        found
    }

    fn sshes(&self) -> Vec<u32> {
        pids_of(&self.ctl.join("ssh.pids"), 0)
            .into_iter()
            .filter(|p| alive(*p) && cmdline0(*p) == "ssh")
            .collect()
    }

    fn kill_all(&self) {
        for pid in self.sshes().into_iter().chain(self.servers().into_iter().map(|s| s.0)) {
            let _ = Command::new("kill").arg("-KILL").arg(pid.to_string()).status();
        }
    }
}

fn pwned(root: &Path) -> Option<PathBuf> {
    let mut stack = vec![root.to_owned()];
    while let Some(d) = stack.pop() {
        for e in fs::read_dir(&d).into_iter().flatten().flatten() {
            if e.file_name() == "PWNED" {
                return Some(e.path());
            }
            if e.file_type().is_ok_and(|t| t.is_dir()) {
                stack.push(e.path());
            }
        }
    }
    Path::new("PWNED").exists().then(|| PathBuf::from("PWNED"))
}

// ------------------------------------------------------------------ the choice table

/// `servers::choose` over every platform, bundled flag and `Tried`, followed the way
/// `establish` follows it, must only offer ways that exist and must end.
fn check_choose_table() -> Result<(), Failure> {
    let host = Host::parse("table").unwrap();
    for platform in servers::Platform::ALL {
        for bundled in [false, true] {
            let mut stack = vec![(servers::Tried::default(), 0usize)];
            while let Some((tried, depth)) = stack.pop() {
                if depth > 8 {
                    return Err(Failure::assert(
                        "choose-terminates",
                        format!("{platform:?} bundled={bundled}: still choosing at {tried:?}"),
                    ));
                }
                let mac = platform.os == servers::Os::MacOs;
                match servers::choose(&host, platform, tried, bundled) {
                    Ok(servers::Choice::Installed) => {
                        if !bundled || tried.installed {
                            return Err(Failure::assert(
                                "choose-offers",
                                format!("Installed at {tried:?} bundled={bundled}"),
                            ));
                        }
                        stack.push((servers::Tried { installed: true, ..tried }, depth + 1));
                    }
                    Ok(servers::Choice::SliceApp) => {
                        if !mac || tried.app {
                            return Err(Failure::assert(
                                "choose-offers",
                                format!("SliceApp at {tried:?} on {platform:?}"),
                            ));
                        }
                        stack.push((servers::Tried { app: true, ..tried }, depth + 1));
                    }
                    Ok(servers::Choice::Upload) => {
                        if !bundled || tried.uploaded {
                            return Err(Failure::assert(
                                "choose-offers",
                                format!("Upload at {tried:?} bundled={bundled}"),
                            ));
                        }
                        stack.push((
                            servers::Tried { uploaded: true, installed: false, ..tried },
                            depth + 1,
                        ));
                    }
                    Err(e) => {
                        if !e.contains("table") && !e.contains("no Slice server for") {
                            return Err(Failure::assert(
                                "choose-message",
                                format!("{e:?} doesn't name the host"),
                            ));
                        }
                    }
                }
            }
        }
    }
    Ok(())
}

// ------------------------------------------------------------------ the host

struct Choose;

impl TearHost for Choose {
    type App = Rig;
    type Action = Step;
    type Reply = Report;
    type Snap = ();

    fn open(&self, ctx: &HostCtx) -> Result<Rig, Failure> {
        Rig::open(ctx.seed)
    }

    fn close(&self, rig: Rig, _: &HostCtx) {
        rig.kill_all();
        std::thread::sleep(Duration::from_millis(50));
        rig.kill_all();
        unsafe {
            match &rig.old_path {
                Some(p) => std::env::set_var("PATH", p),
                None => std::env::remove_var("PATH"),
            }
        }
        let _ = fs::remove_dir_all(&rig.root);
    }

    fn act(&self, rig: &mut Rig, step: Step, _: &HostCtx) -> Result<Report, Failure> {
        match step {
            Step::Connect => connect(rig),
            Step::Kill => kill(rig),
            other => {
                // A new failure replaces an armed one; it counts from the next ssh run.
                rig.apply(other);
                if let Step::SshFail { .. } = other {
                    arm_fail(rig);
                }
                Ok(Report::default())
            }
        }
    }
}

fn arm_fail(rig: &mut Rig) {
    let _ = fs::remove_file(rig.ctl.join("ssh.fail"));
    if let Some((n, err)) = rig.fail_in {
        let done = fs::read_to_string(rig.ctl.join("ssh.log"))
            .unwrap_or_default()
            .lines()
            .count();
        put(
            &rig.ctl.join("ssh.fail"),
            format!("{}\t{}\n", done + n, err.stderr()).as_bytes(),
            0o644,
        );
    }
}

fn commands(rig: &Rig) -> Vec<String> {
    fs::read_to_string(rig.ctl.join("ssh.log"))
        .unwrap_or_default()
        .lines()
        .map(str::to_owned)
        .collect()
}

fn fail(name: &str, msg: String) -> Failure {
    Failure::assert(name, msg)
}

fn wait_until(limit: Duration, mut done: impl FnMut() -> bool) -> bool {
    let start = Instant::now();
    loop {
        if done() {
            return true;
        }
        if start.elapsed() > limit {
            return false;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn kill(rig: &mut Rig) -> Result<Report, Failure> {
    let Some(client) = rig.client.clone() else {
        return Ok(Report::default());
    };
    if rig.live.is_none() {
        return Ok(Report::default());
    }
    for (pid, _) in rig.servers() {
        let _ = Command::new("kill").arg("-KILL").arg(pid.to_string()).status();
    }
    let gone = wait_until(Duration::from_secs(5), || {
        client.request(Request::Hello { version: VERSION }).is_err()
    });
    if !gone {
        return Err(fail(
            "kill-noticed",
            "the client still answers after its server was killed".into(),
        ));
    }
    rig.live = None;
    Ok(Report::default())
}

fn connect(rig: &mut Rig) -> Result<Report, Failure> {
    rig.materialize();
    let plan = plan(rig);
    let long = std::env::var_os("RP_LONG").is_some();
    if plan.wait >= 60 && !long && rig.live.is_none() {
        return Ok(Report { skipped: true, outcome: "skipped: 60 s timer".into(), ..Default::default() });
    }
    if rig.connects > 0 && rig.client.is_none() {
        return Err(fail("model", "client missing".into()));
    }
    rig.connects += 1;
    let client = rig
        .client
        .get_or_insert_with(|| Client::get(&rig.host))
        .clone();
    let before = commands(rig).len();
    let start = Instant::now();
    let result = client.connect();
    let secs = start.elapsed().as_secs_f32();
    let ran: Vec<String> = commands(rig).split_off(before);
    let mut report = Report { commands: ran.clone(), secs, ..Default::default() };

    // A connect while live is a no-op.
    if rig.live.is_some() {
        if result.is_err() || !ran.is_empty() {
            return Err(fail(
                "connect-noop",
                format!("connect while connected ran {ran:?}, returned {result:?}"),
            ));
        }
        report.outcome = "no-op".into();
        return Ok(report);
    }

    // The commands the client ran, in order, are exactly the ways it should have tried.
    if ran != plan.commands {
        return Err(fail(
            "commands",
            format!(
                "ran {} but the plan for {:?} app={:?} inst={:?} manual={:?} is {} ({:?})",
                short(&ran),
                rig.uname,
                rig.app,
                rig.installed,
                rig.manual,
                short(&plan.commands),
                result
            ),
        ));
    }
    // Hold the outcome to its message.
    let message_ok = |text: &str, wants: &[&str]| -> Result<(), Failure> {
        for w in wants {
            if !text.contains(w) {
                return Err(fail(
                    "message",
                    format!("{:?} for {:?} should say {w:?}; got {text:?}", plan.outcome, rig.uname),
                ));
            }
        }
        if text.chars().any(|c| c.is_control()) || text.chars().count() > 600 {
            return Err(fail("message-bounded", format!("message is {} chars: {text:?}", text.chars().count())));
        }
        Ok(())
    };
    let host = rig.host.as_str().to_owned();
    match (&plan.outcome, &result) {
        (Outcome::Ok(live), Ok(())) => rig.live = Some(*live),
        (Outcome::UploadedOk, Ok(())) => rig.live = Some(Live::Installed),
        (outcome, Ok(())) => {
            return Err(fail("outcome", format!("connected, but the plan says {outcome:?} ({:?})", plan.commands)));
        }
        (Outcome::Ok(_) | Outcome::UploadedOk, Err(e)) => {
            return Err(fail("outcome", format!("failed with {e:?}, but the plan says it connects ({:?})", plan.commands)));
        }
        (Outcome::Ssh(err), Err(e)) => message_ok(e, &[err.message()])?,
        (Outcome::Refused(Refusal::Intel), Err(e)) => message_ok(e, &["Intel Mac", &host])?,
        (Outcome::Refused(Refusal::Unknown), Err(e)) => {
            message_ok(e, &["Slice can't run the Slice server on", &host])?;
            if e.contains("PWNED") && e.len() > 400 {
                return Err(fail("message-bounded", format!("unbounded uname text in {} chars", e.len())));
            }
        }
        (Outcome::NoServerLinux(arch), Err(e)) => {
            message_ok(e, &["no Slice server for Linux", arch, "Put a Linux build"])?
        }
        // The app's own reason, when it has one.
        (Outcome::NoServerMac, Err(e)) => {
            let reason = match rig.app {
                AppKind::Absent => "runs macOS. Install Slice there",
                AppKind::WrongVersion => "is a different version of Slice",
                _ => "didn't start as a Slice server",
            };
            message_ok(e, &[reason, &host, "macOS Slice server"])?
        }
        (Outcome::Mismatch, Err(e)) => message_ok(e, &["doesn't match this version"])?,
        (Outcome::Failed, Err(e)) => message_ok(e, &["stopped before it answered.", &host])?,
        (Outcome::Quit, Err(e)) => {
            message_ok(e, &["stopped before it answered, even after reinstalling it", &host])?
        }
        (Outcome::Unsafe, Err(e)) => message_ok(e, &["belongs to another user"])?,
    }
    report.outcome = format!("{:?}", plan.outcome);
    if let Some(path) = std::env::var_os("RP_COVER") {
        append(
            Path::new(&path),
            &format!(
                "{:?} app={:?} inst={:?} manual={:?} share={} -> {:?} in {:.1}s {} MSG {}\n",
                rig.uname, rig.app, rig.installed, rig.manual, rig.share_writable, plan.outcome, secs, short(&ran),
                result.as_ref().err().map(|e| e.chars().take(300).collect::<String>()).unwrap_or_default()
            ),
        );
    }
    if plan.probed && !rig.probed {
        rig.cached = Some(rig.uname);
    }
    rig.probed = plan.probed;
    rig.installed = plan.installed;
    // What the plan left in the install folder is what the host holds now.
    rig.fail_in = plan.fail_in;
    if rig.fail_in.is_none() {
        let _ = fs::remove_file(rig.ctl.join("ssh.fail"));
    }

    // Never talk protocol to the wrong server: a connected client's server answers Hello with
    // this protocol version, and (installed) this build.
    let reply = client.request(Request::Hello { version: VERSION });
    match (&result, reply) {
        (Ok(()), Ok(Response::Hello { version, build, .. })) => {
            if version != VERSION {
                return Err(fail("hello-version", format!("connected to protocol {version}")));
            }
            if rig.live == Some(Live::Installed) {
                let want = rig.bundle_for_platform().unwrap().unwrap().1;
                if build != want {
                    return Err(fail("hello-build", format!("connected to build {build}, wanted {want}")));
                }
            }
        }
        (Ok(()), other) => {
            return Err(fail("hello-after-connect", format!("connected, then Hello got {other:?}")));
        }
        (Err(_), Ok(_)) => {
            return Err(fail("connected-after-error", "connect failed but the client answers".into()));
        }
        (Err(_), Err(_)) => {}
    }

    // Servers that talked to the client: only a final, matching one got more than a Hello.
    let proc_log = fs::read_to_string(rig.ctl.join("proc.log")).unwrap_or_default();
    let mut helloed: std::collections::HashMap<u32, Vec<String>> = Default::default();
    for l in proc_log.lines() {
        let mut w = l.split_whitespace();
        if let (Some(pid), Some("recv"), Some(kind)) = (w.next().and_then(|p| p.parse::<u32>().ok()), w.next(), w.next()) {
            helloed.entry(pid).or_default().push(kind.to_owned());
        }
    }
    for (pid, kinds) in &helloed {
        if kinds.iter().skip(1).any(|k| k != "Hello") || kinds.first().is_some_and(|k| k != "Hello") {
            // Only the live server may have been asked more than Hello (the request above is
            // one more Hello, so more than Hello means real requests).
            return Err(fail("talked-to-wrong-server", format!("process {pid} was sent {kinds:?}")));
        }
        let hellos = kinds.iter().filter(|k| *k == "Hello").count();
        if hellos > 2 {
            return Err(fail("talked-to-wrong-server", format!("process {pid} was sent {hellos} Hellos")));
        }
    }

    // No process the client gave up on is left running, and no ssh either: not even an old
    // app that opened a window and never read its input.
    let expect_live = usize::from(result.is_ok());
    let settled = wait_until(Duration::from_secs(4), || {
        rig.servers().len() == expect_live && rig.sshes().len() == expect_live
    });
    if !settled {
        let servers = rig.servers();
        let ssh = rig.sshes();
        let tags: Vec<_> = servers.iter().map(|(p, t)| format!("{p}:{t}")).collect();
        let name = if ssh.len() > expect_live { "ssh-left-running" } else { "server-left-running" };
        return Err(fail(
            name,
            format!(
                "after {:?} ({}), {} server process(es) {tags:?} and {} ssh process(es) are still running; expected {expect_live} of each",
                plan.outcome,
                short(&ran),
                servers.len(),
                ssh.len()
            ),
        ));
    }
    if let Some(p) = pwned(&rig.root) {
        return Err(fail("injection", format!("{} exists", p.display())));
    }
    let bound = 12.0 + f32::from(u8::from(plan.wait >= 60)) * 60.0 + plan.wait as f32;
    if secs > bound {
        return Err(fail("no-hang", format!("connect took {secs:.1} s, plan waits at most {} s", plan.wait)));
    }
    Ok(report)
}

fn short(cmds: &[String]) -> String {
    let names: Vec<String> = cmds
        .iter()
        .map(|c| {
            if c.contains("echo SLICE-PROBE-1") {
                "Probe"
            } else if c.contains("--slice-server-stdio") {
                "RunApp"
            } else if c.contains("cat > \"$t\"") {
                "Install"
            } else if c.contains("exec ./slice-server --stdio") {
                "Run"
            } else {
                "?"
            }
            .to_owned()
        })
        .collect();
    format!("{names:?}")
}

impl Test for Choose {
    type State = ();
    type Action = Step;

    fn info(&self) -> TestInfo {
        TestInfo {
            id: "rp-choice".into(),
            description: Some("Which Slice server the client starts on a host, and its fallbacks".into()),
            max_steps: Some(12),
            hosts: vec!["rig".into()],
            bug: None,
            services: None,
            concurrency: None,
            allow_pending: None,
            processes: None,
        }
    }

    fn hosts(&self) -> Hosts {
        Hosts::new().host("rig", Choose)
    }

    fn state(&self) {}

    fn choices(&self, w: &World<'_, ()>) -> Vec<Choice<Step>> {
        use AppKind as A;
        use InstKind as I;
        use ManualKind as M;
        use UnameKind as U;
        let rig = w.app::<Rig>("rig");
        // RP_FOCUS=mac or linux keeps the host on one platform, so the scenarios that matter
        // for it come up more often.
        let mut focus = std::env::var("RP_FOCUS").unwrap_or_default();
        // "mac-core" and "linux-core": the same platform without ssh failures, banners, odd
        // unames or an unsafe folder, so the app and install fallbacks come up all the time.
        let core = focus.ends_with("-core");
        if core {
            focus = focus.trim_end_matches("-core").to_owned();
        }
        let no_hang = std::env::var_os("RP_NO_HANG").is_some();
        let mut c: Vec<Choice<Step>> = Vec::new();
        let mut add = |s: Step, wt: u32| c.push(Choice::exact(s).weight(wt));
        add(Step::Connect, 40);
        // "uname": only what the host says about itself, with banners.
        // "mac-long": a Mac with no bundled server and an app that never answers (60 s timer;
        // needs RP_LONG=1 to run).
        if focus == "uname" {
            for kind in [U::LinuxX64, U::LinuxArm, U::MacArm, U::MacIntel, U::FreeBsd, U::Riscv, U::Empty, U::Hostile, U::Long, U::Amd64, U::Arm64Linux, U::SplitLines] {
                if kind == U::Long && std::env::var_os("RP_NO_LONG").is_some() {
                    continue;
                }
                add(Step::Uname { kind }, 2);
            }
            for kind in [1, 2, 3] {
                add(Step::Banner { kind }, 1);
            }
            return c;
        }
        if focus == "mac-long" {
            add(Step::App { kind: A::Window }, 1);
            add(Step::App { kind: A::JunkSleep }, 1);
            add(Step::App { kind: A::Good }, 1);
            return c;
        }
        if rig.live.is_some() {
            add(Step::Kill, 2);
        }
        let unames: &[U] = match focus.as_str() {
            _ if core => &[],
            "mac" => &[U::MacArm, U::MacAarch64],
            "linux" => &[U::LinuxX64],
            _ => &[
            U::LinuxX64,
            U::LinuxArm,
            U::MacArm,
            U::MacAarch64,
            U::MacIntel,
            U::FreeBsd,
            U::Riscv,
            U::Empty,
            U::Hostile,
            U::Long,
            U::Amd64,
            U::Arm64Linux,
            U::SplitLines,
            ],
        };
        for &kind in unames {
            let wt = match kind {
                U::LinuxX64 | U::MacArm | U::LinuxArm => 3,
                _ => 1,
            };
            add(Step::Uname { kind }, wt);
        }
        let slots: &[u8] = match focus.as_str() {
            "mac" => &[2],
            "linux" => &[0],
            _ => &[0, 1, 2],
        };
        for &slot in slots {
            add(Step::Manual { slot, kind: M::Good }, 3);
            add(Step::Manual { slot, kind: M::Missing }, 1);
            add(Step::Manual { slot, kind: M::WrongArch }, 1);
        }
        for kind in [
            A::Absent,
            A::Good,
            A::Window,
            A::JunkExit,
            A::JunkSleep,
            A::BigJunk,
            A::SilentExit,
            A::WrongVersion,
            A::Slow { secs: 9, before_marker: false },
            A::Slow { secs: 9, before_marker: true },
            A::Slow { secs: 11, before_marker: false },
            A::Slow { secs: 11, before_marker: true },
            A::CrashAfterMarker,
            A::CrashHalfFrame,
        ] {
            if no_hang && matches!(kind, A::Window | A::JunkSleep | A::BigJunk) {
                continue;
            }
            let wt = match kind {
                A::Good => 3,
                A::Slow { .. } => 2,
                _ => 2,
            };
            add(Step::App { kind }, wt);
        }
        for kind in [I::Missing, I::Real, I::OtherBuild, I::OtherVersion, I::Crash, I::Junk] {
            add(Step::Installed { kind }, 2);
        }
        for kind in [1, 2, 3] {
            if !core {
                add(Step::Banner { kind }, 1);
            }
        }
        for nth in 0..4u8 {
            if core {
                break;
            }
            for err in [SshErr::Refused, SshErr::Denied, SshErr::HostKey, SshErr::Resolve, SshErr::Timeout, SshErr::Other] {
                add(Step::SshFail { nth, err }, 1);
                let _ = nth;
            }
        }
        if !core {
            add(Step::Share { writable: true }, 1);
            add(Step::Share { writable: false }, 1);
        }
        c
    }

    fn act(&self, w: &mut World<'_, ()>, action: Step) -> Result<(), Failure> {
        w.send("rig", action);
        Ok(())
    }
}

fn main() {
    if std::env::args_os()
        .next()
        .and_then(|a| PathBuf::from(a).file_name().map(|n| n == "ssh"))
        == Some(true)
    {
        fake_ssh();
    }
    serve_tests(vec![Box::new(Choose)]).unwrap();
}
