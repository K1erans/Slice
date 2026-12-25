//! The AI job results store: each job's status, trigger, timing and result per target revision. Also the guide cache.
//!
//! One folder per repository, `<config>/jobs/<blake3 of the Location's JSON>/`, so a local checkout and the same
//! path on a host never share records. One JSON file per record, written to a temp file and renamed so a reader
//! never sees half a record. A file that can't be read is renamed to `.bad` and treated as missing: a broken cache
//! costs a rerun, never the review.

use crate::guide::{DoorKind, Guide};
use crate::local::Location;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use slice_core::harness::Harness;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Revision {
    PullRequest { number: u32, head: String },
    Branch { name: String, head: String },
    LocalChanges { hash: String },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum JobKind {
    Guide,
    /// AI review: specialist passes and a judge.
    Review,
    /// Custom review: the reviewer's rules.
    Custom,
    Tour,
    Semantic,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Trigger {
    Manual,
    /// Started by an automation: its id and its name when it fired.
    Automation { rule: String, name: String },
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
    /// A pull request's guide: `key` had the title and description been blank. Empty for anything else, and in
    /// records from before it.
    #[serde(default)]
    pub change_key: String,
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

#[derive(Clone)]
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

    /// Records `record`, and, when it is Done, keeps it as its target's latest of its kind: a re-review reads the
    /// last round there, whichever revision it was of.
    pub fn put_latest(&self, record: &JobRecord) -> io::Result<()> {
        self.put(record)?;
        if record.status != JobStatus::Done {
            return Ok(());
        }
        write(&self.latest_path(&record.revision, record.kind), record)
    }

    /// The latest Done record of `kind` for `revision`'s target (the same pull request, branch or working tree) at
    /// any revision.
    pub fn latest(&self, revision: &Revision, kind: JobKind) -> Option<JobRecord> {
        read::<JobRecord>(&self.latest_path(revision, kind))
            .filter(|r| r.kind == kind && lineage(&r.revision) == lineage(revision))
    }

    /// The guide of a finished run whose request had this key; anything else is a miss.
    pub fn cached_guide(&self, revision: &Revision, key: &str) -> Option<Guide> {
        let record = self.get(revision, JobKind::Guide)?;
        if record.status != JobStatus::Done || record.key != key {
            return None;
        }
        serde_json::from_value(record.result?).ok()
    }

    /// The guide of a finished run whose request differed at most in the pull request's title and description, and
    /// the key it was written with.
    pub fn cached_change(&self, revision: &Revision, change_key: &str) -> Option<(Guide, String)> {
        let record = self.get(revision, JobKind::Guide)?;
        if change_key.is_empty()
            || record.status != JobStatus::Done
            || record.change_key != change_key
        {
            return None;
        }
        Some((serde_json::from_value(record.result?).ok()?, record.key))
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
    #[allow(dead_code)] // Read by run D's merge rules; written by every PR guide now.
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

    fn latest_path(&self, revision: &Revision, kind: JobKind) -> PathBuf {
        self.dir
            .join(file_name(&("latest", lineage(revision), kind)))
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

/// What a revision is of, whichever revision: the pull request, the branch, or the working tree.
fn lineage(revision: &Revision) -> (&'static str, String) {
    match revision {
        Revision::PullRequest { number, .. } => ("pr", number.to_string()),
        Revision::Branch { name, .. } => ("branch", name.clone()),
        Revision::LocalChanges { .. } => ("local", String::new()),
    }
}

fn folder(config: &Path, location: &Location) -> PathBuf {
    config.join("jobs").join(location_key(location))
}

/// A repository's name in Slice's config folders: one per Location, so a local checkout and the same path on a host
/// never share files.
pub fn location_key(location: &Location) -> String {
    let json = serde_json::to_string(location).expect("a Location always serializes");
    blake3::hash(json.as_bytes()).to_hex().to_string()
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
    crate::private_file::write(path, &serde_json::to_vec(data)?)
}

#[cfg(test)]
mod tests;
