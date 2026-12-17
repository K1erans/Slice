//! Connectors and their send log on disk: `<config>/connectors.json` and
//! `<config>/connectors/log.json`, private to this user and replaced whole. A file that can't be
//! read is moved aside to `.bad` and treated as empty, so a broken file never stops Slice.

use std::fs;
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
/// `.bad`) when it can't be read.
fn load<T: DeserializeOwned + Default>(path: &Path) -> T {
    let Ok(bytes) = fs::read(path) else {
        return T::default();
    };
    match serde_json::from_slice(&bytes) {
        Ok(v) => v,
        Err(_) => {
            let _ = fs::rename(path, path.with_extension("json.bad"));
            T::default()
        }
    }
}

fn save<T: Serialize>(path: &Path, value: &T) -> Result<(), String> {
    let bytes = serde_json::to_vec_pretty(value).map_err(|e| e.to_string())?;
    crate::private_file::write(path, &bytes)
        .map_err(|e| format!("Slice couldn't save {}. {e}", path.display()))
}

pub fn load_connectors(dir: &Path) -> Vec<Connector> {
    load(&connectors_path(dir))
}

pub fn save_connectors(dir: &Path, list: &[Connector]) -> Result<(), String> {
    save(&connectors_path(dir), &list)
}

pub fn load_log(dir: &Path) -> Log {
    load(&log_path(dir))
}

pub fn save_log(dir: &Path, log: &Log) -> Result<(), String> {
    save(&log_path(dir), log)
}
