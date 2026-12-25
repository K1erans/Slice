//! Connectors and their send log on disk: `<config>/connectors.json` and
//! `<config>/connectors/log.json`, private to this user and replaced whole. A file that can't be
//! read is moved aside to `.bad` and treated as empty, so a broken file never stops Slice.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde::Serialize;
use serde::de::DeserializeOwned;

use super::{Connector, log::Log};

pub fn connectors_path(dir: &Path) -> PathBuf {
    dir.join("connectors.json")
}

pub fn log_path(dir: &Path) -> PathBuf {
    dir.join("connectors").join("log.json")
}

/// `path`'s value; the default when there is no file; the default (and the file moved to
/// `.bad`) when it can't be read. The boolean is true if an unreadable file could not be moved
/// aside, in which case callers must not overwrite it.
fn load<T: DeserializeOwned + Default>(path: &Path) -> (T, bool) {
    let parsed = match fs::read(path) {
        Ok(bytes) => serde_json::from_slice(&bytes).map_err(io::Error::from),
        Err(e) if e.kind() == io::ErrorKind::NotFound => return (T::default(), false),
        Err(e) => Err(e),
    };
    match parsed {
        Ok(v) => (v, false),
        Err(_) => {
            let blocked = fs::rename(path, path.with_extension("json.bad")).is_err();
            (T::default(), blocked)
        }
    }
}

fn save<T: Serialize>(path: &Path, value: &T) -> Result<(), String> {
    let bytes = serde_json::to_vec_pretty(value).map_err(|e| e.to_string())?;
    crate::private_file::write(path, &bytes)
        .map_err(|e| format!("Slice couldn't save {}. {e}", path.display()))
}

pub fn load_connectors(dir: &Path) -> (Vec<Connector>, bool) {
    load(&connectors_path(dir))
}

pub fn save_connectors(dir: &Path, list: &[Connector]) -> Result<(), String> {
    save(&connectors_path(dir), &list)
}

pub fn load_log(dir: &Path) -> (Log, bool) {
    load(&log_path(dir))
}

pub fn save_log(dir: &Path, log: &Log) -> Result<(), String> {
    save(&log_path(dir), log)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn unreadable_connectors_and_log_are_moved_aside_not_overwritten() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let conn = connectors_path(dir);
        fs::write(&conn, r#"[{"id":"1"}]"#).unwrap();
        fs::set_permissions(&conn, fs::Permissions::from_mode(0o000)).unwrap();

        let log = log_path(dir);
        fs::create_dir_all(log.parent().unwrap()).unwrap();
        fs::write(&log, r#"{"entries":[]}"#).unwrap();
        fs::set_permissions(&log, fs::Permissions::from_mode(0o000)).unwrap();

        let (list, conn_blocked) = load_connectors(dir);
        let (loaded_log, log_blocked) = load_log(dir);
        assert!(list.is_empty() && !conn_blocked);
        assert!(loaded_log.entries.is_empty() && !log_blocked);

        let conn_bad = conn.with_extension("json.bad");
        let log_bad = log.with_extension("json.bad");
        assert!(conn_bad.exists());
        assert!(log_bad.exists());
        fs::set_permissions(&conn_bad, fs::Permissions::from_mode(0o600)).unwrap();
        fs::set_permissions(&log_bad, fs::Permissions::from_mode(0o600)).unwrap();
        assert_eq!(fs::read_to_string(&conn_bad).unwrap(), r#"[{"id":"1"}]"#);
        assert_eq!(fs::read_to_string(&log_bad).unwrap(), r#"{"entries":[]}"#);
    }
}
