//! Files only this user may read (the job results store, the Jev key, guide preferences),
//! replaced whole: a reader sees the old file or the new one, never half of one.

use std::fs;
use std::io::{self, Write};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

/// Write `data` to a temp file created 0600 beside `path`, then rename it over `path`.
pub fn write(path: &Path, data: &[u8]) -> io::Result<()> {
    // Unique per write, so two threads replacing the same file never share a temp file.
    static NEXT: AtomicU64 = AtomicU64::new(0);
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension(format!(
        "{}.{}.tmp",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let result = options.open(&tmp).and_then(|mut file| {
        file.write_all(data)?;
        file.sync_all()?;
        fs::rename(&tmp, path)
    });
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result
}

/// A file locked against other windows until this is dropped, or Slice stops.
#[derive(Debug)]
pub struct Lock(pub fs::File);

impl Lock {
    pub fn open(path: &Path) -> io::Result<Lock> {
        fs::File::options()
            .create(true)
            .truncate(false)
            .write(true)
            .open(path)
            .map(Lock)
    }
}

impl Drop for Lock {
    /// Closing the file isn't enough: a Git process starting right now holds a copy of it for a moment.
    fn drop(&mut self) {
        let _ = self.0.unlock();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn names(dir: &Path) -> Vec<String> {
        let mut out: Vec<String> = fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        out.sort();
        out
    }

    #[test]
    fn a_new_file_is_private_and_leaves_no_temp_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("deep/er/key");
        write(&path, b"secret").unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"secret");
        let mode = fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
        assert_eq!(names(path.parent().unwrap()), ["key"]);
    }

    #[test]
    fn a_rewrite_replaces_the_whole_file_and_stays_private() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("prefs.json");
        fs::write(&path, "a much longer old body that must not survive").unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
        write(&path, b"").unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"", "empty data empties the file");
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert_eq!(names(dir.path()), ["prefs.json"]);
    }

    #[test]
    fn writers_racing_on_one_file_each_land_whole() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("record.json");
        let bodies: Vec<Vec<u8>> = (0..8u8).map(|i| vec![b'a' + i; 64 * 1024]).collect();
        std::thread::scope(|scope| {
            for body in &bodies {
                let path = &path;
                scope.spawn(move || write(path, body).unwrap());
            }
        });
        let last = fs::read(&path).unwrap();
        assert!(bodies.contains(&last), "one writer's body, whole");
        assert_eq!(names(dir.path()), ["record.json"]);
    }

    #[test]
    fn a_failed_write_leaves_nothing_behind() {
        let dir = tempfile::tempdir().unwrap();
        // The target is a folder, so the rename fails after the temp file was written.
        let path = dir.path().join("taken");
        fs::create_dir(&path).unwrap();
        fs::write(path.join("inside"), "x").unwrap();
        assert!(write(&path, b"data").is_err());
        assert_eq!(names(dir.path()), ["taken"]);
    }
}
