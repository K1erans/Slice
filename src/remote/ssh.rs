//! Starting the system `ssh`, and turning what it says into one plain sentence. Arguments go
//! straight to the process, never through a shell on this machine.
use super::Transport;
use super::script::{CUT_OFF, IN_THE_WAY, NO_HOME, NOT_WRITTEN, PROBED, READ_ONLY, UNSAFE};
use crate::local::Result;
use crate::remote::Host;
use std::ffi::OsString;
use std::io::{Read, Write};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// Options that keep the connection to what Slice needs: no prompts, no unknown host keys,
/// no agent, X11 or port forwarding, no shared control socket (`ControlPath=none`, or a
/// user's own master would carry the session), and keepalives so a half-open link dies.
pub const HARDENING: [&str; 25] = [
    "-T",
    "-e",
    "none",
    "-o",
    "BatchMode=yes",
    "-o",
    "StrictHostKeyChecking=yes",
    "-o",
    "ForwardAgent=no",
    "-o",
    "ForwardX11=no",
    "-o",
    "ClearAllForwardings=yes",
    "-o",
    "ControlMaster=no",
    "-o",
    "ControlPath=none",
    "-o",
    "ControlPersist=no",
    "-o",
    "ConnectTimeout=10",
    "-o",
    "ServerAliveInterval=15",
    "-o",
    "ServerAliveCountMax=3",
];

/// The full argument list: any leading args, the hardening options, `--`, the host, and the
/// remote command last. Options come before the user's config, so it can't loosen them.
pub fn args(leading: &[OsString], host: &Host, command: &str) -> Vec<OsString> {
    leading
        .iter()
        .cloned()
        .chain(HARDENING.iter().map(OsString::from))
        .chain(["--".into(), host.as_str().into(), command.into()])
        .collect()
}

pub const NO_SSH: &str = "Slice couldn't start ssh. Check that OpenSSH is installed.";

pub fn spawn(transport: &Transport, host: &Host, command: &str) -> Result<Child> {
    Command::new(&transport.program)
        .args(args(&transport.leading, host, command))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|_| NO_SSH.to_owned())
}

/// How much of a stream [`tail`] keeps, and of the probe's output after its marker.
const KEEP: usize = 4096;

/// How long reading a stream may go on once ssh has exited: a process ssh started, such as
/// a `ProxyCommand`'s helper, may hold ssh's output open long after.
pub const DRAIN: Duration = Duration::from_millis(500);

/// A stream read to its end on its own thread, and what of it was kept.
pub struct Tail {
    kept: Arc<Mutex<Vec<u8>>>,
    thread: JoinHandle<()>,
}

impl Tail {
    /// What was kept, once the stream ends or `wait` passes, whichever comes first.
    pub fn text(self, wait: Duration) -> String {
        let deadline = Instant::now() + wait;
        while !self.thread.is_finished() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        let kept = self.kept.lock().unwrap_or_else(|e| e.into_inner());
        String::from_utf8_lossy(&kept).into_owned()
    }
}

/// Reads `stream` to its end on a thread, letting `keep` fold each chunk into what is kept.
fn read_on(
    mut stream: impl Read + Send + 'static,
    mut keep: impl FnMut(&mut Vec<u8>, &[u8]) + Send + 'static,
) -> Tail {
    let kept = Arc::new(Mutex::new(Vec::new()));
    let shared = kept.clone();
    let thread = std::thread::spawn(move || {
        let mut buf = [0; 4096];
        while let Ok(n) = stream.read(&mut buf) {
            if n == 0 {
                break;
            }
            keep(&mut shared.lock().unwrap_or_else(|e| e.into_inner()), &buf[..n]);
        }
    });
    Tail { kept, thread }
}

/// Reads a stream to its end on a thread, keeping only the last few KiB.
pub fn tail(stream: impl Read + Send + 'static) -> Tail {
    last(stream, KEEP)
}

/// Reads a stream to its end on a thread, keeping only its last `keep` bytes.
fn last(stream: impl Read + Send + 'static, keep: usize) -> Tail {
    read_on(stream, move |kept, chunk| {
        kept.extend_from_slice(chunk);
        if kept.len() > keep {
            kept.drain(..kept.len() - keep);
        }
    })
}

/// Reads the probe's output to its end on a thread, keeping its last [`PROBED`] line and a
/// few KiB after it: a banner before the probe, or a logout script after it, may print any
/// amount.
pub fn probe_tail(stream: impl Read + Send + 'static) -> Tail {
    // The line being read, while it is short enough to be the marker with a `\r`.
    let (mut line, mut long) = (Vec::new(), false);
    read_on(stream, move |kept, chunk| {
        for &byte in chunk {
            if !kept.is_empty() && kept.len() < PROBED.len() + 1 + KEEP {
                kept.push(byte);
            }
            if byte == b'\n' {
                let text = line.strip_suffix(b"\r").unwrap_or(&line);
                if !long && text == PROBED.as_bytes() {
                    kept.clear();
                    kept.extend_from_slice(PROBED.as_bytes());
                    kept.push(b'\n');
                }
                line.clear();
                long = false;
            } else if line.len() <= PROBED.len() {
                line.push(byte);
            } else {
                long = true;
            }
        }
    })
}

/// How a one-shot remote command ended.
pub struct Finished {
    pub code: Option<i32>,
    /// What [`Keep`] kept of stdout.
    pub stdout: String,
    pub stderr: String,
}

/// What of a one-shot command's stdout is kept.
#[derive(Clone, Copy)]
pub enum Keep {
    /// The probe's last marker line and what follows it, or nothing without one.
    Probe,
    /// The last this many bytes: a command that answers with many lines.
    End(usize),
}

/// Runs one remote command with `input` on its stdin, waiting at most `timeout` for the
/// whole exchange, the upload included: a host that stops reading can't hold Slice, and
/// nor can a process ssh started that keeps its output open after it exits.
pub fn once(
    transport: &Transport,
    host: &Host,
    command: &str,
    input: &[u8],
    timeout: Duration,
) -> Result<Finished> {
    once_keeping(transport, host, command, input, timeout, Keep::Probe)
}

/// [`once`], keeping `keep` of stdout. The copy of `input` written to ssh is zeroed once
/// written, as it may hold a credential.
pub fn once_keeping(
    transport: &Transport,
    host: &Host,
    command: &str,
    input: &[u8],
    timeout: Duration,
    keep: Keep,
) -> Result<Finished> {
    let start = Instant::now();
    let mut child = spawn(transport, host, command)?;
    let stream = child.stdout.take().expect("piped");
    let stdout = match keep {
        Keep::Probe => probe_tail(stream),
        Keep::End(bytes) => last(stream, bytes),
    };
    let stderr = tail(child.stderr.take().expect("piped"));
    let mut stdin = child.stdin.take().expect("piped");
    let mut input = input.to_vec();
    // A failed write means ssh or the command ended early; its exit status says why. The
    // writer ends once ssh is gone, so a timeout never waits for it.
    std::thread::spawn(move || {
        let _ = stdin.write_all(&input);
        input.fill(0);
    });
    loop {
        if let Ok(Some(status)) = child.try_wait() {
            return Ok(Finished {
                code: status.code(),
                stdout: stdout.text(DRAIN),
                stderr: stderr.text(DRAIN),
            });
        }
        if start.elapsed() > timeout {
            let _ = child.kill();
            let _ = child.wait();
            return Err(format!(
                "{} didn't answer in time. Try again.",
                host.as_str()
            ));
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// stderr's last line that isn't blank, bounded and without control characters.
pub fn last_line(stderr: &str) -> Option<String> {
    let line = stderr.lines().rev().map(str::trim).find(|l| !l.is_empty())?;
    Some(line.chars().filter(|c| !c.is_control()).take(200).collect())
}

/// One plain sentence for a remote command or connection that failed with exit `code` and
/// `stderr`. ssh's own failures exit 255, so only they get ssh's sentences, and only from
/// ssh's own last line: the host's sshd banner and a `ProxyCommand` may print anything
/// before it. The scripts' statuses come from `script`, and anything else (a shell that
/// can't exec, say) is told as stderr's last line.
pub fn failure(host: &Host, code: Option<i32>, stderr: &str) -> String {
    let host = host.as_str();
    let last = last_line(stderr);
    let lower = last.as_deref().unwrap_or("").to_ascii_lowercase();
    let says = |s: &str| code == Some(255) && lower.contains(s);
    // ssh prints its warning about a changed key, then the line that it failed. The key is
    // checked before the host's banner is shown, so the warning is ssh's own.
    let changed = stderr.contains("REMOTE HOST IDENTIFICATION HAS CHANGED")
        || stderr.lines().any(|l| l.trim_start().starts_with("Offending "));
    match code {
        Some(UNSAFE) => format!(
            "Slice won't run the Slice server on {host}: ~/.local/share/slice or a folder in it belongs to another user or others can write to it. Make them yours alone, then try again."
        ),
        Some(NOT_WRITTEN) => format!(
            "Slice couldn't install the Slice server on {host}. Check the free space in your home folder there."
        ),
        Some(CUT_OFF) => format!(
            "The upload of the Slice server to {host} was cut off, so Slice didn't install it. Try again."
        ),
        Some(READ_ONLY) => format!(
            "Slice can't write to ~/.local/share/slice on {host}, or a folder in it. Make them writable for you, then try again."
        ),
        Some(IN_THE_WAY) => format!(
            "Slice couldn't install the Slice server on {host}: something in ~/.local/share/slice is in the way, such as a file where a folder should be. Move it aside, then try again."
        ),
        Some(NO_HOME) => format!(
            "Slice can't find your home folder on {host}: HOME isn't set to a full path there."
        ),
        _ if says("host key verification failed") && changed => format!(
            "The host key of {host} has changed since you last connected, which can mean someone is intercepting the connection. Check with whoever runs {host} before you change ~/.ssh/known_hosts."
        ),
        _ if says("host key verification failed") => {
            format!("Connect to {host} once in Terminal with `ssh {host}` to trust it, then try again.")
        }
        _ if says("permission denied") => format!(
            "{host} didn't accept your SSH key. If the key has a passphrase, add it to ssh-agent with `ssh-add`, then try again."
        ),
        _ if says("could not resolve hostname") => {
            format!("Slice can't find the host {host}. Check the name or your SSH config.")
        }
        _ if says("connection refused") => {
            format!("{host} refused the connection. Check that its SSH server is running.")
        }
        _ if says("timed out") => {
            format!("Connecting to {host} timed out. Check that it is online and reachable.")
        }
        _ => match last {
            Some(line) => format!("Slice couldn't connect to {host}. ssh said: {line}"),
            None => format!("Slice couldn't connect to {host}."),
        },
    }
}
