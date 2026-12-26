//! Filesystem, permission, locking and URL safety helpers shared by Slice's self-hosted GitHub Apps.

use std::fs;
use std::io::{self, Write};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

/// The lock file writers hold while they change a state folder.
const LOCK: &str = "lock";

unsafe extern "C" {
    /// POSIX `getuid`, which cannot fail.
    safe fn getuid() -> u32;
}

/// This process's user ID.
pub fn uid() -> u32 {
    getuid()
}

/// `$HOME`, which must be an absolute path.
pub fn home() -> Result<PathBuf, String> {
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_default();
    if !home.is_absolute() {
        return Err("HOME must be set to an absolute path.".into());
    }
    Ok(home)
}

/// `$HOME`, falling back to `/` when unset (for default path expansion).
pub fn home_or_root() -> PathBuf {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/"))
}

/// `https://...`, or `http://` to a loopback host (`127.0.0.1`, `[::1]`, `localhost`).
pub fn safe_url(url: &str) -> bool {
    let scheme = |s: &str| {
        url.get(..s.len())
            .is_some_and(|p| p.eq_ignore_ascii_case(s))
    };
    if scheme("https://") {
        return url.len() > "https://".len();
    }
    if !scheme("http://") {
        return false;
    }
    let authority = url["http://".len()..]
        .split(['/', '?', '#'])
        .next()
        .unwrap_or_default();
    if authority.contains('@') {
        return false;
    }
    let host = match authority.strip_prefix('[') {
        Some(rest) => match rest.split_once(']') {
            Some((ip, port)) if port.is_empty() || port.starts_with(':') => ip,
            _ => return false,
        },
        None => authority.split(':').next().unwrap_or_default(),
    };
    ["127.0.0.1", "::1", "localhost"]
        .iter()
        .any(|h| host.eq_ignore_ascii_case(h))
}

/// The text of the private file at `path` ([`private`]). The error names the path, never the contents.
pub fn read_private(path: &Path) -> Result<String, String> {
    private(path)?;
    fs::read_to_string(path).map_err(|e| format!("Can't read {}: {e}", path.display()))
}

/// Ok when `path` is a file only its owner can read or write. Otherwise a message naming the path and the fix; never
/// the file's contents.
pub fn private(path: &Path) -> Result<(), String> {
    let meta = fs::metadata(path).map_err(|e| format!("Can't read {}: {e}", path.display()))?;
    if !meta.is_file() {
        return Err(format!("{} isn't a file", path.display()));
    }
    if meta.permissions().mode() & 0o077 != 0 {
        return Err(format!(
            "{} can be read by other users. Run: chmod 600 {}",
            path.display(),
            path.display()
        ));
    }
    Ok(())
}

/// Ok when `path` is missing, or this user's and not a symbolic link.
pub fn own(path: &Path) -> Result<(), String> {
    let meta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(format!("Can't check {}: {e}", path.display())),
    };
    if meta.file_type().is_symlink() {
        return Err(format!(
            "{} is a symbolic link, which install won't write through; remove it and install again.",
            path.display()
        ));
    }
    if meta.uid() != uid() {
        return Err(format!(
            "{} belongs to another user; remove it or install as its owner.",
            path.display()
        ));
    }
    Ok(())
}

/// Creates `dir`, mode 0700, when it's missing.
pub fn create_dir(dir: &Path) -> io::Result<()> {
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)
}

/// Writes `data` to a temp file created 0600 beside `path`, syncs, then renames it over `path`.
pub fn replace(path: &Path, data: &[u8]) -> io::Result<()> {
    // Unique per write, so two threads replacing the same file never share a temp file.
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let tmp = path.with_extension(format!(
        "{}.{}.tmp",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    let result = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&tmp)
        .and_then(|mut file| {
            file.write_all(data)?;
            file.sync_all()?;
            fs::rename(&tmp, path)
        });
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result
}

/// Creates `dir` if needed and holds its lock file (0600) until the returned file is dropped. The lock is per open
/// file, so it also keeps threads of one process apart.
pub fn lock(dir: &Path) -> Result<fs::File, String> {
    let path = dir.join(LOCK);
    let fail = |e: io::Error| format!("Can't lock the state folder ({}): {e}", path.display());
    create_dir(dir).map_err(fail)?;
    let file = fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .open(&path)
        .map_err(fail)?;
    file.lock().map_err(fail)?;
    Ok(file)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_others_can_read_is_not_private_and_the_error_names_the_fix_not_the_contents() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("key");
        fs::write(&path, "SECRET-CONTENTS").unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o640)).unwrap();
        let e = private(&path).unwrap_err();
        assert!(e.contains("chmod 600") && !e.contains("SECRET"), "{e}");
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        assert_eq!(private(&path), Ok(()));
        assert!(private(&dir.path().join("missing")).is_err());
        assert!(private(dir.path()).is_err());
    }

    #[test]
    fn safe_url_requires_https_except_loopback() {
        for good in [
            "https://api.example.com",
            "HTTPS://api.example.com/v3",
            "http://127.0.0.1:8080",
            "http://localhost",
            "http://localhost:1/api",
            "http://[::1]:9/",
        ] {
            assert!(safe_url(good), "{good}");
        }
        for bad in [
            "http://api.example.com",
            "http://localhost.evil.com",
            "http://127.0.0.1.evil.com",
            "http://localhost@evil.com",
            "http://[::1].evil.com",
            "ftp://localhost",
            "api.example.com",
            "",
        ] {
            assert!(!safe_url(bad), "{bad}");
        }
    }
}
