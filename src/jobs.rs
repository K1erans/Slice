//! The AI job results store: each job's status, trigger, timing and result per target revision. Also the guide cache.
//!
//! One folder per repository, `<config>/jobs/<blake3 of the Location's JSON>/`, so a local checkout and the same
//! path on a host never share records. One JSON file per record, written to a temp file and renamed so a reader
//! never sees half a record. A file that can't be read is renamed to `.bad` and treated as missing: a broken cache
//! costs a rerun, never the review.

#![allow(dead_code)] // The review view and settings lanes wire this in.

use crate::guide::{DoorKind, Guide};
use crate::local::Location;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use slice_core::harness::Harness;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Revision {
    PullRequest { number: u32, head: String },
    Branch { name: String, head: String },
    LocalChanges { hash: String },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum JobKind {
    Guide,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Trigger {
    Manual,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum JobStatus {
    Running,
    Done,
    Failed(String),
    Cancelled,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct JobRecord {
    pub revision: Revision,
    pub kind: JobKind,
    pub trigger: Trigger,
    pub status: JobStatus,
    /// Unix seconds.
    pub started: u64,
    pub finished: Option<u64>,
    /// `cache_key` of the request that produced `result`.
    pub key: String,
    pub result: Option<serde_json::Value>,
}

/// The doors of one PR revision. Kept apart from the guide record so rules can ask for them without parsing a guide.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Doors {
    number: u32,
    head: String,
    declared: Option<DoorKind>,
    assessed: Vec<Option<DoorKind>>,
}

pub struct Store {
    dir: PathBuf,
}

impl Store {
    /// `None` when Slice has no config folder (always under test, outside the inbox fixture).
    pub fn open(location: &Location) -> Option<Store> {
        crate::theme::store::config_dir().map(|config| Store::at(folder(&config, location)))
    }

    pub fn at(dir: PathBuf) -> Store {
        Store { dir }
    }

    /// Replaces the record with the same revision and kind.
    pub fn put(&self, record: &JobRecord) -> io::Result<()> {
        write(&self.record_path(&record.revision, record.kind), record)
    }

    pub fn get(&self, revision: &Revision, kind: JobKind) -> Option<JobRecord> {
        read::<JobRecord>(&self.record_path(revision, kind))
            .filter(|r| r.revision == *revision && r.kind == kind)
    }

    /// The guide of a finished run whose request had this key; anything else is a miss.
    pub fn cached_guide(&self, revision: &Revision, key: &str) -> Option<Guide> {
        let record = self.get(revision, JobKind::Guide)?;
        if record.status != JobStatus::Done || record.key != key {
            return None;
        }
        serde_json::from_value(record.result?).ok()
    }

    pub fn set_doors(
        &self,
        number: u32,
        head: &str,
        declared: Option<DoorKind>,
        assessed: &[Option<DoorKind>],
    ) -> io::Result<()> {
        let doors = Doors {
            number,
            head: head.into(),
            declared,
            assessed: assessed.to_vec(),
        };
        write(&self.doors_path(number, head), &doors)
    }

    pub fn assessed_doors(&self, number: u32, head: &str) -> Option<Vec<Option<DoorKind>>> {
        self.doors(number, head).map(|d| d.assessed)
    }

    /// `Some(None)`: the PR body declared no door. `None`: nothing stored for this revision.
    pub fn declared_door(&self, number: u32, head: &str) -> Option<Option<DoorKind>> {
        self.doors(number, head).map(|d| d.declared)
    }

    fn doors(&self, number: u32, head: &str) -> Option<Doors> {
        read::<Doors>(&self.doors_path(number, head))
            .filter(|d| d.number == number && d.head == head)
    }

    fn record_path(&self, revision: &Revision, kind: JobKind) -> PathBuf {
        self.dir.join(file_name(&("job", revision, kind)))
    }

    fn doors_path(&self, number: u32, head: &str) -> PathBuf {
        self.dir.join(file_name(&("doors", number, head)))
    }
}

/// A Done record with this key is a cache hit. NUL separates the fields so they can't run into each other; a
/// missing model or effort counts as empty, which is what the tool's own default means.
pub fn cache_key(
    harness: Harness,
    model: Option<&str>,
    effort: Option<&str>,
    prompt: &str,
    schema_version: u32,
) -> String {
    let mut h = blake3::Hasher::new();
    for part in [
        harness.binary(),
        model.unwrap_or(""),
        effort.unwrap_or(""),
        prompt,
    ] {
        h.update(part.as_bytes());
        h.update(b"\0");
    }
    h.update(schema_version.to_string().as_bytes());
    h.finalize().to_hex().to_string()
}

fn folder(config: &Path, location: &Location) -> PathBuf {
    let json = serde_json::to_string(location).expect("a Location always serializes");
    config
        .join("jobs")
        .join(blake3::hash(json.as_bytes()).to_hex().as_str())
}

fn file_name(id: &impl Serialize) -> String {
    let json = serde_json::to_string(id).expect("record ids always serialize");
    format!("{}.json", blake3::hash(json.as_bytes()).to_hex())
}

fn read<T: DeserializeOwned>(path: &Path) -> Option<T> {
    let parsed = match fs::read(path) {
        Ok(bytes) => serde_json::from_slice(&bytes).map_err(io::Error::from),
        Err(e) if e.kind() == io::ErrorKind::NotFound => return None,
        Err(e) => Err(e),
    };
    match parsed {
        Ok(value) => Some(value),
        Err(_) => {
            let _ = fs::rename(path, path.with_extension("json.bad"));
            None
        }
    }
}

fn write(path: &Path, data: &impl Serialize) -> io::Result<()> {
    // Unique per write, so two threads replacing the same record never share a temp file.
    static NEXT: AtomicU64 = AtomicU64::new(0);
    fs::create_dir_all(path.parent().expect("record paths have a folder"))?;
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
    let mut file = options.open(&tmp)?;
    let result = (|| {
        file.write_all(&serde_json::to_vec(data)?)?;
        file.sync_all()?;
        fs::rename(&tmp, path)
    })();
    if result.is_err() {
        let _ = fs::remove_file(tmp);
    }
    result
}

#[cfg(test)]
mod tests;
