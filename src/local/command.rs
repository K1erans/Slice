//! The only subprocess boundary for the local workspace. Args are never sent
//! through a shell and pathspecs always identify literal files.
use super::Result;
use std::io::{Read, Write};
use std::path::Path;
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

const LIMIT: usize = 16 * 1024 * 1024;
pub(super) const TOO_LARGE: &str = "Git output exceeds the preview limit.";

pub(super) fn isolate(cmd: &mut Command) {
    for key in [
        "GIT_DIR",
        "GIT_WORK_TREE",
        "GIT_INDEX_FILE",
        "GIT_COMMON_DIR",
        "GIT_OBJECT_DIRECTORY",
        "GIT_ALTERNATE_OBJECT_DIRECTORIES",
        "GIT_PREFIX",
        "GIT_NAMESPACE",
        "GIT_CONFIG_COUNT",
        "GIT_CONFIG_PARAMETERS",
        "GIT_GLOB_PATHSPECS",
        "GIT_NOGLOB_PATHSPECS",
        "GIT_ICASE_PATHSPECS",
        "GIT_QUARANTINE_PATH",
        "GIT_SHALLOW_FILE",
        "GIT_IMPLICIT_WORK_TREE",
    ] {
        cmd.env_remove(key);
    }
    cmd.env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_LITERAL_PATHSPECS", "1")
        .env("GIT_EDITOR", "true")
        .env("GIT_PAGER", "cat")
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_NO_LAZY_FETCH", "1")
        .env("LC_ALL", "C");
    if cfg!(test) {
        cmd.env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_ALLOW_PROTOCOL", "file")
            .env_remove("GIT_TEMPLATE_DIR");
        for k in [
            "GIT_AUTHOR_NAME",
            "GIT_AUTHOR_EMAIL",
            "GIT_COMMITTER_NAME",
            "GIT_COMMITTER_EMAIL",
        ] {
            cmd.env_remove(k);
        }
    }
}

fn drain(stream: impl Read + Send + 'static) -> std::sync::mpsc::Receiver<Result<Vec<u8>>> {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut data = Vec::new();
        let mut stream = stream;
        let res = stream
            .by_ref()
            .take((LIMIT + 1) as u64)
            .read_to_end(&mut data);
        if data.len() > LIMIT {
            // Keep the pipe flowing until Git exits, but stop allocating.
            let _ = std::io::copy(&mut stream, &mut std::io::sink());
        }
        let _ = tx.send(res.map(|_| data).map_err(|e| e.to_string()));
    });
    rx
}

pub fn run(path: &Path, args: &[&str], input: Option<&[u8]>) -> Result<Output> {
    let mut cmd = Command::new("git");
    isolate(&mut cmd);
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }
    let mut child = cmd
        .current_dir(path)
        .args(args)
        .stdin(if input.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("Cannot start Git in {}. {e}", path.display()))?;
    let out = drain(child.stdout.take().unwrap());
    let err = drain(child.stderr.take().unwrap());
    let sender = input.map(|bytes| {
        let mut pipe = child.stdin.take().unwrap();
        let bytes = bytes.to_owned();
        std::thread::spawn(move || pipe.write_all(&bytes))
    });
    let start = Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait().map_err(|e| e.to_string())? {
            break status;
        }
        if start.elapsed() > Duration::from_secs(120) {
            #[cfg(unix)]
            let _ = Command::new("kill")
                .args(["-KILL", "--", &format!("-{}", child.id())])
                .status();
            let _ = child.kill();
            let _ = child.wait();
            return Err(
                "Git timed out. Check credentials, hooks and repository status before retrying."
                    .into(),
            );
        }
        std::thread::sleep(Duration::from_millis(2));
    };
    let receive = |rx: std::sync::mpsc::Receiver<Result<Vec<u8>>>| {
        rx.recv_timeout(Duration::from_secs(2))
            .map_err(|_| "Git did not close its output.".to_owned())?
    };
    let stdout = receive(out)?;
    let stderr = receive(err)?;
    if stdout.len() > LIMIT {
        return Err(TOO_LARGE.into());
    }
    if status.success()
        && let Some(sender) = sender
    {
        sender
            .join()
            .map_err(|_| "Unable to send input to Git.")?
            .map_err(|e| e.to_string())?;
    }
    Ok(Output {
        status,
        stdout,
        stderr,
    })
}

pub fn git(path: &Path, args: &[&str]) -> Result<String> {
    let result = run(path, args, None)?;
    if !result.status.success() {
        return Err(failure(&result));
    }
    String::from_utf8(result.stdout).map_err(|_| {
        "Git returned a non-UTF-8 path or value. Use Git in a terminal for this operation.".into()
    })
}

pub(super) fn failure(result: &Output) -> String {
    let error = String::from_utf8_lossy(&result.stderr);
    let msg = error
        .split_whitespace()
        .map(|s| {
            if s.contains("://") || s.contains('@') {
                "[remote]"
            } else {
                s
            }
        })
        .collect::<Vec<_>>()
        .join(" ");
    if msg.is_empty() {
        format!(
            "Git failed ({}). Refresh and inspect the working tree.",
            result.status
        )
    } else {
        msg.chars().take(500).collect()
    }
}
