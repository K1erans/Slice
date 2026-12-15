//! Starting the system `ssh`, and turning what it says into one plain sentence. Arguments go
//! straight to the process, never through a shell on this machine.
use super::Transport;
use super::script::{NOT_WRITTEN, UNSAFE};
use crate::local::Result;
use crate::remote::Host;
use std::ffi::OsString;
use std::io::{Read, Write};
use std::process::{Child, Command, Stdio};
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

/// Reads a stream to its end on a thread, keeping only the last few KiB.
pub fn tail(mut stream: impl Read + Send + 'static) -> JoinHandle<String> {
    std::thread::spawn(move || {
        const KEEP: usize = 4096;
        let (mut kept, mut buf) = (Vec::new(), [0; 4096]);
        while let Ok(n) = stream.read(&mut buf) {
            if n == 0 {
                break;
            }
            kept.extend_from_slice(&buf[..n]);
            if kept.len() > KEEP {
                kept.drain(..kept.len() - KEEP);
            }
        }
        String::from_utf8_lossy(&kept).into_owned()
    })
}

/// How a one-shot remote command ended.
pub struct Finished {
    pub code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
}

/// Runs one remote command with `input` on its stdin, waiting at most `timeout` for the
/// whole exchange, the upload included: a host that stops reading can't hold Slice.
pub fn once(
    transport: &Transport,
    host: &Host,
    command: &str,
    input: &[u8],
    timeout: Duration,
) -> Result<Finished> {
    let start = Instant::now();
    let mut child = spawn(transport, host, command)?;
    let stdout = tail(child.stdout.take().expect("piped"));
    let stderr = tail(child.stderr.take().expect("piped"));
    let mut stdin = child.stdin.take().expect("piped");
    let input = input.to_vec();
    // A failed write means ssh or the command ended early; its exit status says why. The
    // writer ends once ssh is gone, so a timeout never waits for it.
    std::thread::spawn(move || {
        let _ = stdin.write_all(&input);
    });
    loop {
        if let Ok(Some(status)) = child.try_wait() {
            return Ok(Finished {
                code: status.code(),
                stdout: stdout.join().unwrap_or_default(),
                stderr: stderr.join().unwrap_or_default(),
            });
        }
        if start.elapsed() > timeout {
            let _ = child.kill();
            let _ = child.wait();
            // Not joined: a process ssh started may still hold its output open.
            return Err(format!(
                "{} didn't answer in time. Try again.",
                host.as_str()
            ));
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// One plain sentence for a remote command or connection that failed with exit `code` and
/// `stderr`. ssh's own failures exit 255, so only they get ssh's sentences; the scripts'
/// statuses come from `script`, and anything else (a shell that can't exec, say) is told
/// as stderr's last line.
pub fn failure(host: &Host, code: Option<i32>, stderr: &str) -> String {
    let host = host.as_str();
    let has = |s: &str| code == Some(255) && stderr.to_ascii_lowercase().contains(s);
    if code == Some(UNSAFE) {
        format!(
            "Slice won't run the Slice server on {host}: ~/.local/share/slice or a folder in it belongs to another user or others can write to it. Make them yours alone, then try again."
        )
    } else if code == Some(NOT_WRITTEN) {
        format!(
            "Slice couldn't install the Slice server on {host}. Check the free space in your home folder there."
        )
    } else if has("host key verification failed") {
        format!("Connect to {host} once in Terminal with `ssh {host}` to trust it, then try again.")
    } else if has("permission denied") {
        format!(
            "{host} didn't accept your SSH key. If the key has a passphrase, add it to ssh-agent with `ssh-add`, then try again."
        )
    } else if has("could not resolve hostname") {
        format!("Slice can't find the host {host}. Check the name or your SSH config.")
    } else if has("connection refused") {
        format!("{host} refused the connection. Check that its SSH server is running.")
    } else if has("timed out") {
        format!("Connecting to {host} timed out. Check that it is online and reachable.")
    } else {
        let last = stderr.lines().rev().map(str::trim).find(|l| !l.is_empty());
        match last {
            Some(line) => {
                let line: String = line.chars().filter(|c| !c.is_control()).take(200).collect();
                format!("Slice couldn't connect to {host}. ssh said: {line}")
            }
            None => format!("Slice couldn't connect to {host}."),
        }
    }
}
