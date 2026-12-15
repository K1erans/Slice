//! Finding a provider CLI and opening the browser. Running a CLI is
//! `slice_core::harness::run`, which keeps the process rules.
use super::{Provider, Tools};
use slice_core::harness::{FAILED, Harness, spawn};
use std::{
    process::{Command, Stdio},
    time::Duration,
};

impl Tools {
    pub(super) fn provider(&self, provider: Provider) -> Result<Command, String> {
        self.0
            .command(binary(provider))
            .ok_or_else(|| missing(provider))
    }
}

fn binary(provider: Provider) -> &'static str {
    provider.harness().map_or("gh", Harness::binary)
}

/// The error for a provider whose CLI isn't installed.
pub(super) fn missing(provider: Provider) -> String {
    let label = match provider {
        Provider::GitHub => "GitHub CLI (gh)",
        Provider::Codex => "Codex CLI",
        Provider::Claude => "Claude Code",
    };
    let binary = binary(provider);
    format!("Install {label} and make sure {binary} is on your PATH. Then try again.")
}

// A desktop opener can run its browser synchronously. Never give that browser
// the timeout or process-group cleanup used for Slice's own CLI jobs.
pub(super) fn open_browser(mut cmd: Command) -> Result<(), String> {
    cmd.arg("https://github.com/login/device")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let mut child = spawn(&mut cmd)?;
    for _ in 0..10 {
        if let Some(status) = child.try_wait().map_err(|_| FAILED)? {
            return if status.success() {
                Ok(())
            } else {
                Err(FAILED.into())
            };
        }
        std::thread::sleep(Duration::from_millis(15));
    }
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(())
}
