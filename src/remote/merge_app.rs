//! The merge App on a server, over the user's own `ssh` (AM-32 to AM-35). Each call is one or two short `ssh`
//! commands through [`super::ssh::once`], with the host's [`super::Transport`] from [`super::Client::get`]:
//!
//! - [`deploy`]: probes the host's platform, uploads the `slice-merge` binary for it (a [`super::Candidate`] from
//!   [`candidates`]) to `~/` + [`slice_core::merge_app::STAGING`] `/<build id>/slice-merge` with the same `cksum`
//!   check as the Slice server's upload, then runs it as `slice-merge install` with the [`Grant`] (GitHub's one-time
//!   code) as JSON on stdin. The code travels only on that stdin; the server exchanges it for the App's key, so the
//!   key never reaches this computer.
//! - [`upgrade`]: uploads the same way, then runs it as `slice-merge --app <name> upgrade`, which installs that build
//!   in place for every App on the server and restarts their services, keeping keys, configs and state.
//! - [`status`], [`pause`], [`resume`], [`log`]: run `~/` + [`slice_core::merge_app::BIN`] `--app <name> ...`.
//!
//! Scripts stay fixed text, as in [`super::script`]: the only values put into them are checked [`AppName`],
//! [`RepoName`] and [`Login`] words and a build id.

use super::script::{
    self, BuildId, CUT_OFF, IN_THE_WAY, MISSING, Merge, NOT_WRITTEN, Script, UNSAFE, command,
};
use super::servers::{self, Platform, Program};
use super::ssh::{Finished, Keep};
use super::{Candidate, Client, REQUEST, UPLOAD, ssh};
use crate::local::Result;
use crate::remote::Host;
use slice_core::merge_app::{AppName, Entry, Grant, Login, RepoName, Secret, Status};

#[cfg(test)]
mod tests;

/// The merge App's server program, `slice-merge`, in `merge-app` folders.
const PROGRAM: Program = Program {
    folder: "merge-app",
    file: "slice-merge",
    embedded,
};

/// Where this build of Slice looks for `slice-merge`, in order: built in (feature `embedded-merge-app`, which the
/// release workflow turns on), then `<config dir>/merge-app/<platform>/slice-merge`, then
/// `<exe dir>/merge-app/<platform>/slice-merge`, then a `slice-merge` next to `slice` for a host of Slice's own
/// platform (a development build).
pub fn candidates() -> Vec<Candidate> {
    PROGRAM.candidates()
}

#[cfg(feature = "embedded-merge-app")]
fn embedded(platform: Platform) -> Option<&'static [u8]> {
    use super::servers::{Arch, Os};
    match (platform.os, platform.arch) {
        (Os::Linux, Arch::X86_64) => Some(include_bytes!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/target/merge-app/linux-x86_64/slice-merge"
        ))),
        (Os::Linux, Arch::Aarch64) => Some(include_bytes!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/target/merge-app/linux-aarch64/slice-merge"
        ))),
        (Os::MacOs, Arch::Aarch64) => Some(include_bytes!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/target/merge-app/macos-aarch64/slice-merge"
        ))),
        (Os::MacOs, Arch::X86_64) => None,
    }
}

#[cfg(not(feature = "embedded-merge-app"))]
fn embedded(_: Platform) -> Option<&'static [u8]> {
    None
}

/// Installs or upgrades `grant`'s App on `host` with a binary from `binaries`, and returns its status. Errors are
/// one sentence: no binary for the host's platform (naming the folder to put one in), ssh failing, or install's
/// own message. Never includes the code.
pub fn deploy(host: &Host, grant: &Grant, binaries: &[Candidate]) -> Result<Status> {
    let id = stage(host, binaries)?;
    let mut stdin =
        serde_json::to_vec(grant).map_err(|_| "Slice couldn't write the merge App's settings.")?;
    let done = run(host, &command(Script::MergeInstall(&id)), &stdin);
    stdin.fill(0);
    let done = done?;
    match done.code {
        Some(0) => Status::parse(&done.stdout).map_err(|_| unreadable(host)),
        code => {
            let error = failure(host, code, &done.stderr);
            if leaks(&error, &grant.code) {
                Err(format!(
                    "Slice couldn't install the merge App on {}.",
                    host.as_str()
                ))
            } else {
                Err(error)
            }
        }
    }
}

/// Probes `host`'s platform and uploads the `slice-merge` for it from `binaries` to its staging folder, checked by
/// `cksum`. Returns the upload's build id.
fn stage(host: &Host, binaries: &[Candidate]) -> Result<BuildId> {
    let client = Client::get(host);
    let transport = &client.transport;
    let platform = client.probe()?;
    let binary = servers::find(platform, binaries).ok_or_else(|| {
        format!(
            "This build of Slice has no merge App for {} on {}, which {} runs. Put a {} build of slice-merge in {}, then try again.",
            platform.os.name(),
            platform.arch.name(),
            host.as_str(),
            platform.os.name(),
            PROGRAM.manual_text(platform)
        )
    })?;
    let id = BuildId::of(&binary);
    let upload = command(Script::MergeUpload(&id));
    let done = ssh::once(transport, host, &upload, &script::upload(&binary), UPLOAD)?;
    match done.code {
        Some(0) => Ok(id),
        code => Err(failure(host, code, &done.stderr)),
    }
}

/// Upgrades `app` on `host` in place to the `slice-merge` for its platform from `binaries`, and returns its status:
/// uploads it as [`deploy`] does, then runs it as `slice-merge --app <app> upgrade`. That installs the build for every
/// App on the server and restarts their services when it differs, and never touches a key, config or state. Errors
/// are [`deploy`]'s sentences.
pub fn upgrade(host: &Host, app: &AppName, binaries: &[Candidate]) -> Result<Status> {
    let id = stage(host, binaries)?;
    let done = run(host, &command(Script::MergeUpgrade(&id, app)), &[])?;
    match done.code {
        Some(0) => parsed(host, app, &done.stdout),
        code => Err(failure(host, code, &done.stderr)),
    }
}

/// `status --json` for `app` on `host`.
pub fn status(host: &Host, app: &AppName) -> Result<Status> {
    let done = merge(host, app, Merge::Status)?;
    parsed(host, app, &done.stdout)
}

/// Pauses `repo` (`None`: everything) for `app` on `host`, as `by`; with `keep_updating_branches` the App still
/// brings branches up to date while paused. A `slice-merge` older than that switch answers it with its usage line:
/// then the sentence says to upgrade the App first.
pub fn pause(
    host: &Host,
    app: &AppName,
    repo: Option<&RepoName>,
    by: &Login,
    keep_updating_branches: bool,
) -> Result<()> {
    let what = Merge::Pause(repo, by, keep_updating_branches);
    let done = run(host, &command(Script::Merge(app, what)), &[])?;
    match done.code {
        Some(0) => Ok(()),
        Some(c)
            if keep_updating_branches
                && c != 255
                && !script::refused(c)
                && ssh::last_line(&done.stderr)
                    .is_some_and(|line| line.starts_with("slice-merge: usage:")) =>
        {
            Err(format!(
                "The merge App on {} is too old to keep updating branches while paused. Upgrade it, then pause again.",
                host.as_str()
            ))
        }
        code => Err(failure(host, code, &done.stderr)),
    }
}

/// Resumes `repo` (`None`: everything) for `app` on `host`, as `by`.
pub fn resume(host: &Host, app: &AppName, repo: Option<&RepoName>, by: &Login) -> Result<()> {
    merge(host, app, Merge::Resume(repo, by)).map(drop)
}

/// The newest `limit` entries of `app`'s decision log about `repo` (and about every repository), oldest first.
/// Lines that don't parse are skipped.
pub fn log(host: &Host, app: &AppName, repo: &RepoName, limit: usize) -> Result<Vec<Entry>> {
    if limit == 0 {
        return Ok(Vec::new());
    }
    // The server keeps the last `limit` lines (`tail -n`).
    let done = merge(host, app, Merge::Log(repo, limit))?;
    Ok(done
        .stdout
        .lines()
        .filter_map(|line| serde_json::from_str(line.trim()).ok())
        .collect())
}

/// Runs the installed `slice-merge` for `app` with `what`, and returns its output when it exits 0.
fn merge(host: &Host, app: &AppName, what: Merge) -> Result<Finished> {
    let done = run(host, &command(Script::Merge(app, what)), &[])?;
    match done.code {
        Some(0) => Ok(done),
        code => Err(failure(host, code, &done.stderr)),
    }
}

/// The [`Status`] in `stdout`, when it is `app`'s.
fn parsed(host: &Host, app: &AppName, stdout: &str) -> Result<Status> {
    Status::parse(stdout)
        .ok()
        .filter(|status| status.app == *app)
        .ok_or_else(|| unreadable(host))
}

fn unreadable(host: &Host) -> String {
    format!(
        "The merge App on {} answered with something Slice can't read.",
        host.as_str()
    )
}

/// One plain sentence for a merge App command that ended with `code` and `stderr`: the scripts' own statuses,
/// ssh's failures, else `slice-merge`'s last line.
fn failure(host: &Host, code: Option<i32>, stderr: &str) -> String {
    let name = host.as_str();
    match code {
        Some(MISSING) => format!("The merge App isn't installed on {name}."),
        Some(UNSAFE) => format!(
            "Slice won't run the merge App on {name}: ~/.local/share/slice or a folder in it belongs to another user or others can write to it. Make them yours alone, then try again."
        ),
        Some(NOT_WRITTEN) => format!(
            "Slice couldn't copy the merge App to {name}. Check the free space in your home folder there."
        ),
        Some(CUT_OFF) => format!(
            "The upload of the merge App to {name} was cut off, so Slice didn't install it. Try again."
        ),
        Some(IN_THE_WAY) => format!(
            "Slice couldn't copy the merge App to {name}: something in ~/.local/share/slice is in the way, such as a file where a folder should be. Move it aside, then try again."
        ),
        // ssh's own failures, and the folder statuses whose sentences say nothing of the Slice server.
        Some(c) if c != 255 && !script::refused(c) => match ssh::last_line(stderr) {
            Some(line) => format!(
                "The merge App on {name} said: {}",
                line.strip_prefix("slice-merge: ").unwrap_or(&line)
            ),
            None => format!("The merge App on {name} stopped with exit status {c}."),
        },
        _ => ssh::failure(host, code, stderr),
    }
}

/// Whether `text` holds a piece of `secret`: 16 characters in a row of one of its lines (all of a shorter line,
/// from 8 characters).
fn leaks(text: &str, secret: &Secret) -> bool {
    let text = text.as_bytes();
    secret
        .expose()
        .lines()
        .map(|line| line.trim().as_bytes())
        .filter(|line| line.len() >= 8)
        .any(|line| {
            line.windows(16.min(line.len()))
                .any(|piece| text.windows(piece.len()).any(|t| t == piece))
        })
}

/// How much of a command's stdout is kept, from its end: a log of many lines.
const KEEP: usize = 1 << 20;

/// Runs `command` on `host` with `input` on its stdin, keeping the end of stdout.
fn run(host: &Host, command: &str, input: &[u8]) -> Result<Finished> {
    let client = Client::get(host);
    ssh::once_keeping(
        &client.transport,
        host,
        command,
        input,
        REQUEST,
        Keep::End(KEEP),
    )
}
