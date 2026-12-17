//! Runs the reviewer's own command (a connector) in a checkout: an argument list, never a shell
//! string, with the prompt on stdin when the command asks for it.
//!
//! Unlike a harness command, it runs with the reviewer's own environment in the checkout,
//! because it is their tool. Output is kept up to [`OUTPUT_CAP`] bytes a stream; the rest is
//! dropped, not an error. Cancel and the time limit kill the whole process group. A command that
//! exits by itself keeps anything it started in the background (a terminal or app it opened).
use serde::{Deserialize, Serialize};
use std::io::{self, Read, Write};
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

/// Bytes kept from each of stdout and stderr.
pub const OUTPUT_CAP: usize = 64 * 1024;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommandRun {
    /// The checkout root on the machine that runs the command.
    pub cwd: PathBuf,
    /// The program and its arguments, placeholders already filled in. Never empty.
    pub argv: Vec<String>,
    /// Written to the command's stdin, which is then closed. `None`: stdin is empty.
    pub stdin: Option<String>,
    pub limit_secs: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommandOutput {
    /// `None` when a signal ended it.
    pub code: Option<i32>,
    /// Lossy UTF-8, at most [`OUTPUT_CAP`] bytes.
    pub stdout: String,
    pub stderr: String,
}

/// Runs `run` to completion. Err: it could not start, it was cancelled, or it ran past its limit.
pub fn run(run: &CommandRun, cancel: &AtomicBool) -> crate::Result<CommandOutput> {
    let Some((program, args)) = run.argv.split_first() else {
        return Err("The connector has no command.".into());
    };
    let mut cmd = Command::new(program);
    cmd.args(args)
        .current_dir(&run.cwd)
        .stdin(if run.stdin.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0);
    let mut child = cmd.spawn().map_err(|e| match e.kind() {
        io::ErrorKind::NotFound => format!("{program} was not found."),
        _ => format!("{program} could not start."),
    })?;
    if let (Some(text), Some(mut stdin)) = (run.stdin.clone(), child.stdin.take()) {
        // A command that never reads its input must not block the write.
        thread::spawn(move || {
            let _ = stdin.write_all(text.as_bytes());
        });
    }
    let capture = |stream: Option<Box<dyn Read + Send>>| {
        thread::spawn(move || {
            let mut kept = Vec::new();
            if let Some(mut stream) = stream {
                let mut buf = [0; 8192];
                while let Ok(n) = stream.read(&mut buf) {
                    if n == 0 {
                        break;
                    }
                    let room = OUTPUT_CAP.saturating_sub(kept.len());
                    kept.extend_from_slice(&buf[..n.min(room)]);
                }
            }
            String::from_utf8_lossy(&kept).into_owned()
        })
    };
    let stdout = capture(
        child
            .stdout
            .take()
            .map(|s| Box::new(s) as Box<dyn Read + Send>),
    );
    let stderr = capture(
        child
            .stderr
            .take()
            .map(|s| Box::new(s) as Box<dyn Read + Send>),
    );
    let start = Instant::now();
    let limit = Duration::from_secs(run.limit_secs);
    let ended = loop {
        if cancel.load(Ordering::Acquire) {
            break Err("The connector was cancelled.".to_owned());
        }
        if start.elapsed() >= limit {
            break Err(format!(
                "{program} ran longer than {} seconds and was stopped.",
                run.limit_secs
            ));
        }
        match child.try_wait() {
            Ok(Some(status)) => break Ok(status.code()),
            Ok(None) => thread::sleep(Duration::from_millis(20)),
            Err(_) => break Err(format!("{program} stopped unexpectedly.")),
        }
    };
    if ended.is_err() {
        unsafe extern "C" {
            fn killpg(group: i32, signal: i32) -> i32;
        }
        // SAFETY: the group is the child's own (process_group(0)), and the child is not yet reaped.
        unsafe {
            killpg(child.id() as i32, 9);
        }
        let _ = child.kill();
        let _ = child.wait();
    }
    let code = ended?;
    Ok(CommandOutput {
        code,
        stdout: stdout.join().unwrap_or_default(),
        stderr: stderr.join().unwrap_or_default(),
    })
}
