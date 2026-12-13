//! Only authenticated Actions metadata selects an update. Never download a URL
//! supplied in a response or use the repository currently open in Slice.
use super::Build;
use serde::Deserialize;
use std::io::{self, Read, Seek, Write};
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

// Pin the repository ID even if the repository is renamed. Official builds
// take the exact owner/name from Actions, never from the user's checkout.
#[cfg(not(test))]
const REPO: &str = match option_env!("GITHUB_REPOSITORY") {
    Some(repo) => repo,
    None => "K1erans/slice",
};
#[cfg(test)]
const REPO: &str = "K1erans/slice";
const REPO_ID: u64 = 1494298391;
const WORKFLOW: &str = "macos.yml";
const ARTIFACT: &str = "Slice-macOS-arm64";
const INVALID: &str = "GitHub returned incomplete or unexpected build information.";
const ACCESS: &str =
    "Cannot reach Slice builds. Check your connection and run gh auth login for GitHub.com.";
const STORAGE: &str = "Could not save the update. Check available disk space.";
const METADATA_LIMIT: u64 = 256 * 1024;
const ARCHIVE_LIMIT: u64 = 256 * 1024 * 1024;

#[derive(Deserialize)]
struct Repository {
    id: u64,
    full_name: String,
}

impl Repository {
    fn expected(&self) -> bool {
        self.id == REPO_ID && self.full_name == REPO
    }
}

#[derive(Deserialize)]
struct Runs {
    workflow_runs: Vec<Run>,
}

#[derive(Deserialize)]
struct Run {
    id: u64,
    run_number: u64,
    path: String,
    event: String,
    status: String,
    conclusion: String,
    head_branch: String,
    head_sha: String,
    repository: Repository,
    head_repository: Repository,
}

fn eligible(current: &Build, raw: &[u8]) -> Result<Option<Run>, String> {
    let runs: Runs = serde_json::from_slice(raw).map_err(|_| INVALID)?;
    let [run]: [Run; 1] = runs.workflow_runs.try_into().map_err(|_| INVALID)?;
    if run.id == 0
        || run.run_number == 0
        || !run.repository.expected()
        || !run.head_repository.expected()
        || run.path != format!(".github/workflows/{WORKFLOW}")
        || run.event != "push"
        || run.status != "completed"
        || run.conclusion != "success"
        || run.head_branch != "main"
        || run.head_sha.len() != 40
        || !run.head_sha.bytes().all(|b| b.is_ascii_hexdigit())
        || run.head_sha.bytes().all(|b| b == b'0')
        || (run.run_number == current.number && run.head_sha != current.sha)
    {
        return Err(INVALID.into());
    }
    Ok((run.run_number > current.number).then_some(run))
}

#[derive(Deserialize)]
struct Artifacts {
    total_count: u64,
    artifacts: Vec<Artifact>,
}

#[derive(Deserialize)]
struct Artifact {
    id: u64,
    name: String,
    size_in_bytes: u64,
    expired: bool,
    digest: String,
    workflow_run: Source,
}

#[derive(Deserialize)]
struct Source {
    id: u64,
    repository_id: u64,
    head_repository_id: u64,
    head_branch: String,
    head_sha: String,
}

fn artifact(run: &Run, raw: &[u8]) -> Result<Artifact, String> {
    let list: Artifacts = serde_json::from_slice(raw).map_err(|_| INVALID)?;
    let [file]: [Artifact; 1] = list.artifacts.try_into().map_err(|_| INVALID)?;
    let source = &file.workflow_run;
    if list.total_count != 1
        || file.id == 0
        || file.name != ARTIFACT
        || !(1..=ARCHIVE_LIMIT).contains(&file.size_in_bytes)
        || file.expired
        || !file
            .digest
            .strip_prefix("sha256:")
            .is_some_and(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()))
        || source.id != run.id
        || source.repository_id != REPO_ID
        || source.head_repository_id != REPO_ID
        || source.head_branch != run.head_branch
        || source.head_sha != run.head_sha
    {
        return Err(INVALID.into());
    }
    Ok(file)
}

pub(super) fn download(current: &Build, output: &Path) -> Result<Option<Build>, String> {
    let gh = ["/opt/homebrew/bin/gh", "/usr/local/bin/gh", "/usr/bin/gh"]
        .into_iter()
        .map(Path::new)
        .find(|path| path.is_file())
        .ok_or("Install GitHub CLI and run gh auth login to check for updates.")?;
    fetch(gh, current, output)
}

fn fetch(gh: &Path, current: &Build, output: &Path) -> Result<Option<Build>, String> {
    let metadata = |suffix: &str| {
        request(
            gh,
            &format!("repos/{REPO}/actions/{suffix}"),
            Vec::new(),
            METADATA_LIMIT,
            Duration::from_secs(25),
        )
    };
    let runs = metadata(&format!(
        "workflows/{WORKFLOW}/runs?branch=main&event=push&status=success&per_page=1"
    ))?;
    let Some(run) = eligible(current, &runs)? else {
        return Ok(None);
    };
    let files = metadata(&format!(
        "runs/{}/artifacts?name={ARTIFACT}&per_page=2",
        run.id
    ))?;
    let file = artifact(&run, &files)?;
    let tmp =
        tempfile::NamedTempFile::new_in(output.parent().ok_or(STORAGE)?).map_err(|_| STORAGE)?;
    let mut verified = request(
        gh,
        &format!("repos/{REPO}/actions/artifacts/{}/zip", file.id),
        tmp,
        file.size_in_bytes,
        Duration::from_secs(180),
    )?;
    if verified.as_file().metadata().map_err(|_| STORAGE)?.len() != file.size_in_bytes
        || digest(verified.as_file_mut())? != file.digest
    {
        return Err("Update verification failed. Your installed app is unchanged.".into());
    }
    verified.persist_noclobber(output).map_err(|_| STORAGE)?;
    Ok(Some(Build {
        number: run.run_number,
        sha: run.head_sha,
    }))
}

fn digest(file: &mut std::fs::File) -> Result<String, String> {
    const FAILED: &str = "Could not verify the update checksum.";
    #[cfg(target_os = "macos")]
    let mut hash = Command::new("/usr/bin/shasum");
    #[cfg(target_os = "macos")]
    hash.args(["-a", "256"]);
    #[cfg(not(target_os = "macos"))]
    let mut hash = Command::new("/usr/bin/sha256sum");
    file.rewind().map_err(|_| FAILED)?;
    let result = hash
        .env_clear()
        .current_dir("/")
        .stdin(file.try_clone().map_err(|_| FAILED)?)
        .output()
        .map_err(|_| FAILED)?;
    if !result.status.success() {
        return Err(FAILED.into());
    }
    let hash = std::str::from_utf8(&result.stdout)
        .map_err(|_| FAILED)?
        .split_whitespace()
        .next()
        .ok_or(FAILED)?;
    Ok(format!("sha256:{hash}"))
}

/// gh owns authentication and redirects. Keep its normal macOS login but no
/// inherited endpoint, token, git checkout, pager or debugging overrides.
fn request<W: Write + Send + 'static>(
    gh: &Path,
    endpoint: &str,
    sink: W,
    limit: u64,
    timeout: Duration,
) -> Result<W, String> {
    let mut child = Command::new(gh)
        .env_clear()
        .env("HOME", std::env::var_os("HOME").ok_or(ACCESS)?)
        .env("PATH", "/usr/bin:/bin:/usr/sbin:/sbin")
        .env("GH_PROMPT_DISABLED", "1")
        .env("GH_NO_UPDATE_NOTIFIER", "1")
        .current_dir("/")
        .args(["api", "--hostname", "github.com", endpoint])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .stdout(Stdio::piped())
        .spawn()
        .map_err(|_| ACCESS)?;
    let stdout = child.stdout.take().expect("piped stdout");
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut sink = sink;
        let result = io::copy(&mut stdout.take(limit + 1), &mut sink).map(|n| (n, sink));
        let _ = tx.send(result);
    });
    let result = (|| {
        const TIMEOUT: &str = "Update check timed out. Try again later.";
        let start = Instant::now();
        let (n, sink) = rx
            .recv_timeout(timeout)
            .map_err(|_| TIMEOUT)?
            .map_err(|_| STORAGE)?;
        if n > limit {
            return Err(INVALID.into());
        }
        // A child can close stdout without exiting.
        loop {
            if let Some(status) = child.try_wait().map_err(|_| ACCESS)? {
                return if status.success() {
                    Ok(sink)
                } else {
                    Err(ACCESS.into())
                };
            }
            if start.elapsed() >= timeout {
                return Err(TIMEOUT.into());
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    })();
    if result.is_err() {
        let _ = child.kill();
        let _ = child.wait();
    }
    result
}

#[cfg(test)]
mod tests;
