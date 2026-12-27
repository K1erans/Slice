//! The repository's latest GitHub release selects an update. The repository is public, so no
//! sign-in is needed. Never download a URL supplied in a response or use the repository
//! currently open in Slice.
use super::Build;
use serde::Deserialize;
use std::io::{self, Read, Seek, Write};
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

// Address the repository by its ID, never by owner/name: a rename (mila → Slice)
// must not stop installed copies updating.
const API: &str = "https://api.github.com/repositories/1494298391/releases";
/// The release workflow tags build 241 as `build-241`.
const TAG: &str = "build-";
const ASSET: &str = "Slice.zip";
const INVALID: &str = "GitHub returned incomplete or unexpected build information.";
const ACCESS: &str = "Cannot reach Slice builds on GitHub. Check your connection and try again later.";
const STORAGE: &str = "Could not save the update. Check available disk space.";
const METADATA_LIMIT: u64 = 256 * 1024;
const ARCHIVE_LIMIT: u64 = 256 * 1024 * 1024;

#[derive(Deserialize)]
struct Release {
    tag_name: String,
    target_commitish: String,
    draft: bool,
    prerelease: bool,
    assets: Vec<Asset>,
}

#[derive(Deserialize)]
struct Asset {
    id: u64,
    name: String,
    state: String,
    size: u64,
    digest: Option<String>,
}

struct Archive {
    id: u64,
    size: u64,
    digest: String,
}

fn eligible(current: &Build, raw: &[u8]) -> Result<Option<(Build, Archive)>, String> {
    let release: Release = serde_json::from_slice(raw).map_err(|_| INVALID)?;
    let number = release
        .tag_name
        .strip_prefix(TAG)
        .filter(|n| n.bytes().all(|b| b.is_ascii_digit()) && !n.starts_with('0'))
        .and_then(|n| n.parse::<u64>().ok())
        .ok_or(INVALID)?;
    let sha = release.target_commitish;
    if release.draft
        || release.prerelease
        || sha.len() != 40
        || !sha.bytes().all(|b| b.is_ascii_hexdigit())
        || sha.bytes().all(|b| b == b'0')
        || (number == current.number && sha != current.sha)
    {
        return Err(INVALID.into());
    }
    if number <= current.number {
        return Ok(None);
    }
    let mut files = release.assets.into_iter().filter(|a| a.name == ASSET);
    let (Some(file), None) = (files.next(), files.next()) else {
        return Err(INVALID.into());
    };
    let digest = file.digest.ok_or(INVALID)?;
    if file.id == 0
        || file.state != "uploaded"
        || !(1..=ARCHIVE_LIMIT).contains(&file.size)
        || !digest
            .strip_prefix("sha256:")
            .is_some_and(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()))
    {
        return Err(INVALID.into());
    }
    Ok(Some((Build { number, sha }, Archive { id: file.id, size: file.size, digest })))
}

pub(super) fn download(current: &Build, output: &Path) -> Result<Option<Build>, String> {
    fetch(Path::new("/usr/bin/curl"), current, output)
}

fn fetch(curl: &Path, current: &Build, output: &Path) -> Result<Option<Build>, String> {
    let latest = request(
        curl,
        "latest",
        "application/vnd.github+json",
        Vec::new(),
        METADATA_LIMIT,
        Duration::from_secs(25),
    )?;
    let Some((next, file)) = eligible(current, &latest)? else {
        return Ok(None);
    };
    let tmp =
        tempfile::NamedTempFile::new_in(output.parent().ok_or(STORAGE)?).map_err(|_| STORAGE)?;
    let mut verified = request(
        curl,
        &format!("assets/{}", file.id),
        "application/octet-stream",
        tmp,
        file.size,
        Duration::from_secs(180),
    )?;
    if verified.as_file().metadata().map_err(|_| STORAGE)?.len() != file.size
        || digest(verified.as_file_mut())? != file.digest
    {
        return Err("Update verification failed. Your installed app is unchanged.".into());
    }
    verified.persist_noclobber(output).map_err(|_| STORAGE)?;
    Ok(Some(next))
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

/// An anonymous HTTPS read of [`API`], with no inherited proxy or curl settings.
fn request<W: Write + Send + 'static>(
    curl: &Path,
    endpoint: &str,
    accept: &str,
    sink: W,
    limit: u64,
    timeout: Duration,
) -> Result<W, String> {
    let mut child = Command::new(curl)
        .env_clear()
        .current_dir("/")
        // `--disable` first: a ~/.curlrc must not change the request.
        .args(["--disable", "--silent", "--fail", "--location"])
        .args(["--proto", "=https", "--proto-redir", "=https"])
        .args(["--user-agent", "Slice", "--header", &format!("Accept: {accept}")])
        .arg(format!("{API}/{endpoint}"))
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
