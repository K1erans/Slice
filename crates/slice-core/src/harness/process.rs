//! No harness command runs inside a checkout. The two output streams have
//! separate bounds and never keep a worker waiting for a grandchild's EOF.
use super::Tools;
use crate::Result;
use std::{
    io::{self, Read},
    os::{
        fd::OwnedFd,
        unix::{net::UnixStream, process::CommandExt},
    },
    process::{Command, Output, Stdio},
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};

impl Tools {
    /// The command for `binary`, or `None` when it isn't installed. A fixture only ever looks
    /// in its own folder.
    pub fn command(&self, binary: &str) -> Option<Command> {
        #[cfg(any(test, feature = "fixture"))]
        if let Some(dir) = &self.fixture {
            return fixture(dir, binary);
        }
        // Core's own tests fail closed. Even an empty HOME does not isolate an OS keychain.
        #[cfg(test)]
        return None;
        #[cfg(not(test))]
        system(binary)
    }
}

#[cfg(any(test, feature = "fixture"))]
fn fixture(dir: &std::path::Path, binary: &str) -> Option<Command> {
    let exe = dir.join(binary);
    if !dir.is_absolute() || !exe.is_file() {
        return None;
    }
    let mut cmd = Command::new(exe);
    cmd.current_dir(dir)
        .env_clear()
        .env("HOME", dir)
        .env("PATH", "/usr/bin:/bin");
    Some(cmd)
}

#[cfg(not(test))]
fn system(binary: &str) -> Option<Command> {
    use std::{env, os::unix::fs::PermissionsExt, path::PathBuf};
    let home = PathBuf::from(env::var_os("HOME")?);
    if !home.is_absolute() {
        return None;
    }
    let mut paths = Vec::new();
    // Finder normally lacks Homebrew and native user installation paths.
    // Keep absolute paths for account-manager wrappers and Node shebangs.
    let cwd = env::current_dir().ok();
    for dir in env::split_paths(&env::var_os("PATH").unwrap_or_default()).chain([
        home.join(".local/bin"),
        "/opt/homebrew/bin".into(),
        "/usr/local/bin".into(),
        "/usr/bin".into(),
        "/bin".into(),
    ]) {
        if !dir.is_absolute() || paths.contains(&dir) {
            continue;
        }
        if let Some(cwd) = &cwd
            && cwd.parent().is_some()
            && cwd != &home
            && dir.starts_with(cwd)
        {
            continue;
        }
        paths.push(dir);
    }
    let exe = paths.iter().map(|dir| dir.join(binary)).find(|p| {
        p.metadata()
            .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
    })?;
    let mut cmd = Command::new(exe);
    cmd.current_dir("/")
        .env_clear()
        .env("HOME", home)
        .env("PATH", env::join_paths(paths).ok()?);
    // Preserve desktop portals, keychain and CLI account selections.
    // Exclude repository, debug, endpoint, browser and token overrides.
    for key in [
        "USER",
        "LOGNAME",
        "TMPDIR",
        "XDG_CONFIG_HOME",
        "XDG_DATA_HOME",
        "XDG_STATE_HOME",
        "XDG_RUNTIME_DIR",
        "XDG_CURRENT_DESKTOP",
        "XDG_SESSION_TYPE",
        "DBUS_SESSION_BUS_ADDRESS",
        "DISPLAY",
        "WAYLAND_DISPLAY",
        "XAUTHORITY",
        "LANG",
        "GH_CONFIG_DIR",
        "CODEX_HOME",
        "CLAUDE_CONFIG_DIR",
        "HTTPS_PROXY",
        "HTTP_PROXY",
        "NO_PROXY",
        "SSL_CERT_FILE",
    ] {
        if let Some(value) = env::var_os(key) {
            cmd.env(key, value);
        }
    }
    Some(cmd)
}

/// The error for a CLI that could not be started.
pub const FAILED: &str = "Could not run the sign-in tool. Check its installation and try again.";

struct Capture {
    reader: UnixStream,
    data: Vec<u8>,
    limit: usize,
    /// How much of `data` has gone to `on_line`.
    consumed: usize,
}

impl Capture {
    fn new(limit: usize) -> Result<(Self, Stdio)> {
        let (reader, writer) = UnixStream::pair().map_err(|_| FAILED)?;
        reader.set_nonblocking(true).map_err(|_| FAILED)?;
        Ok((
            Self {
                reader,
                data: Vec::new(),
                limit,
                consumed: 0,
            },
            Stdio::from(OwnedFd::from(writer)),
        ))
    }

    fn drain(&mut self) -> Result<()> {
        let mut buf = [0; 8192];
        loop {
            match self.reader.read(&mut buf) {
                Ok(0) => return Ok(()),
                Ok(n) if self.data.len() + n <= self.limit => {
                    self.data.extend_from_slice(&buf[..n])
                }
                Ok(_) => return Err("The sign-in tool returned too much data.".into()),
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => return Ok(()),
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(_) => return Err(FAILED.into()),
            }
        }
    }

    /// Hands each complete new line to `on_line`, invalid UTF-8 replaced, so no line goes unseen.
    fn lines(&mut self, on_line: &mut impl FnMut(&str)) {
        while let Some(end) = self.data[self.consumed..].iter().position(|&b| b == b'\n') {
            on_line(&String::from_utf8_lossy(
                &self.data[self.consumed..self.consumed + end],
            ));
            self.consumed += end + 1;
        }
    }

    /// Hands what is left after the last newline to `on_line`, once the tool has exited.
    fn rest(&mut self, on_line: &mut impl FnMut(&str)) {
        for line in String::from_utf8_lossy(&self.data[self.consumed..]).lines() {
            on_line(line);
        }
        self.consumed = self.data.len();
    }
}

/// Spawns `cmd`, retrying while another fork still holds the executable open for writing.
pub fn spawn(cmd: &mut Command) -> Result<std::process::Child> {
    // Concurrent forks can briefly inherit an installer or fixture writer
    // before exec closes it. ETXTBSY means the tool never started.
    let mut retries = 3;
    loop {
        match cmd.spawn() {
            Ok(child) => return Ok(child),
            Err(e) if e.kind() == io::ErrorKind::ExecutableFileBusy && retries > 0 => {
                retries -= 1;
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(_) => return Err(FAILED.into()),
        }
    }
}

/// Runs a harness or account CLI with `args`: stdin closed, each stdout and stderr line to
/// `on_line` as it arrives, and the whole process group killed when it ends, by itself or on
/// cancel or timeout.
pub fn run(
    cmd: Command,
    args: &[&str],
    timeout: Duration,
    cancel: &AtomicBool,
    on_line: impl FnMut(&str),
) -> Result<Output> {
    run_group(cmd, args, timeout, cancel, on_line, true)
}

/// [`run`] for a sign-in that may open the user's browser: a browser it started can be in the
/// CLI's process group, so after the CLI exits by itself its group is left alone. Cancel and
/// timeout still kill the whole group.
pub fn run_opening_browser(
    cmd: Command,
    args: &[&str],
    timeout: Duration,
    cancel: &AtomicBool,
    on_line: impl FnMut(&str),
) -> Result<Output> {
    run_group(cmd, args, timeout, cancel, on_line, false)
}

fn run_group(
    mut cmd: Command,
    args: &[&str],
    timeout: Duration,
    cancel: &AtomicBool,
    mut on_line: impl FnMut(&str),
    kill_after_exit: bool,
) -> Result<Output> {
    let aborted = || -> Result<()> {
        if cancel.load(Ordering::Acquire) {
            Err("Sign-in cancelled.".into())
        } else {
            Ok(())
        }
    };
    aborted()?;
    let (mut out, stdout) = Capture::new(if args.contains(&"graphql") {
        8 * 1024 * 1024
    } else {
        64 * 1024
    })?;
    let (mut err, stderr) = Capture::new(64 * 1024)?;
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(stdout)
        .stderr(stderr)
        .env("GH_NO_UPDATE_NOTIFIER", "1")
        .env("GH_PROMPT_DISABLED", "1")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("NO_COLOR", "1")
        .process_group(0);
    let mut child = spawn(&mut cmd)?;
    drop(cmd);

    let start = Instant::now();
    let outcome = (|| {
        loop {
            aborted()?;
            if start.elapsed() >= timeout {
                return Err(
                    "The sign-in tool timed out. Check your connection and try again.".into(),
                );
            }
            out.drain()?;
            err.drain()?;
            out.lines(&mut on_line);
            err.lines(&mut on_line);
            aborted()?;
            if let Some(status) = child.try_wait().map_err(|_| FAILED)? {
                // An exit between drain and try_wait can leave a final write.
                out.drain()?;
                err.drain()?;
                out.lines(&mut on_line);
                err.lines(&mut on_line);
                out.rest(&mut on_line);
                err.rest(&mut on_line);
                return Ok(Output {
                    status,
                    stdout: out.data,
                    stderr: err.data,
                });
            }
            std::thread::sleep(Duration::from_millis(15));
        }
    })();
    // The child leads its own group. A wrapper can be waiting on its actual login process, and
    // a CLI that exits can leave background children behind, so the whole group goes after
    // every run, except a browser sign-in that ended by itself (see `run_opening_browser`).
    // A child in a new session of its own (`setsid`) is out of reach.
    unsafe extern "C" {
        fn killpg(group: i32, signal: i32) -> i32;
    }
    // SAFETY: the group is the child's: positive and ours. After a normal exit the leader is
    // reaped. Its number stays reserved while any of its group still runs, and is otherwise
    // reused only once process ids wrap around.
    if kill_after_exit || outcome.is_err() {
        unsafe {
            killpg(child.id() as i32, 9);
        }
    }
    let _ = child.kill();
    let _ = child.wait();
    outcome
}
