//! What AutoWiki keeps beside its pages:
//!
//! | File | Holds |
//! | --- | --- |
//! | `setup.yml` | The setup, as a person may edit it. A broken one is never overwritten |
//! | `updates/<n>.json` | One run ([`Record`]): what it writes and how far it got |
//! | `updates/<n>.lock` | Locked by the window working on that run; the system unlocks it if Slice dies |
//! | `wiki.json` | The default branch, and the commit the wiki was last brought up to |

use super::{Found, Lock, Refusal, Store, failed, read, read_page, reason, write};
use crate::autowiki::record::Record;
use serde::{Deserialize, Serialize};
use slice_core::wiki::PageId;
use slice_core::wiki::setup::{self, Setup};
use std::fs::{self, TryLockError};
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// How long taking a run over waits: a window that only looks whether it is held locks it for a moment.
const LOOKING: Duration = Duration::from_millis(200);

/// The newest run as it is on disk.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LastRun {
    pub n: u32,
    pub record: Record,
    /// Another window is working on it.
    pub held: bool,
}

/// A run's place on disk (`updates/<n>.json`), held so no other window works on it.
#[derive(Debug)]
pub struct RunFile {
    path: PathBuf,
    /// Locked for as long as this is open.
    _lock: Lock,
}

impl RunFile {
    /// `None` when another window holds it.
    fn hold(path: PathBuf) -> io::Result<Option<RunFile>> {
        let lock = Lock::open(&path.with_extension("lock"))?;
        match lock.0.try_lock() {
            Err(TryLockError::WouldBlock) => Ok(None),
            Ok(()) | Err(TryLockError::Error(_)) => Ok(Some(RunFile { path, _lock: lock })),
        }
    }

    pub fn write(&self, record: &Record) -> Result<(), Refusal> {
        write(&self.path, record).map_err(|e| failed(&e))
    }
}

/// How far the default branch the wiki has read (`wiki.json`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Processed {
    pub branch: String,
    pub commit: String,
}

impl Store {
    /// The repository's setup: the default when none was saved. `Err`: why the file can't be used.
    pub fn setup(&self) -> Result<Setup, String> {
        let path = self.setup_path();
        let yaml = match fs::read_to_string(&path) {
            Ok(yaml) => yaml,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Setup::default()),
            Err(e) => {
                return Err(format!(
                    "Slice can't read {}: {}.",
                    path.display(),
                    reason(&e)
                ));
            }
        };
        setup::parse(&yaml).map_err(|e| format!("{} needs fixing. {e}.", path.display()))
    }

    /// Replaces the setup file, unless a person has to fix it first.
    pub fn save_setup(&self, setup: &Setup) -> Result<(), Refusal> {
        let yaml = setup::to_yaml(setup).map_err(Refusal::Failed)?;
        let _lock = self.lock()?;
        self.setup().map_err(Refusal::Failed)?;
        crate::private_file::write(&self.setup_path(), yaml.as_bytes()).map_err(|e| failed(&e))
    }

    fn setup_path(&self) -> PathBuf {
        self.dir.join("setup.yml")
    }

    /// The newest run, if any. A damaged one is set aside; one that a newer Slice wrote, or that can't be read now,
    /// counts as none.
    pub fn last_run(&self) -> Option<LastRun> {
        for (n, path) in run_files(&self.dir).into_iter().rev() {
            // Looked at first: a run nobody holds isn't being changed.
            let held = matches!(RunFile::hold(path.clone()), Ok(None));
            let found = match read(&path) {
                Found::Damaged => self.set_aside(&path, read).unwrap_or(Found::Nothing),
                found => found,
            };
            match found {
                Found::Good(record) => return Some(LastRun { n, record, held }),
                Found::Nothing | Found::Damaged => {}
                Found::Newer | Found::Unread(_) => return None,
            }
        }
        None
    }

    /// Stores a new run, held by this window.
    pub fn new_run(&self, record: &Record) -> Result<RunFile, Refusal> {
        let _lock = self.lock()?;
        let dir = self.dir.join("updates");
        fs::create_dir_all(&dir).map_err(|e| failed(&e))?;
        // A damaged run kept as `3.json.bad` still has number 3.
        let last = fs::read_dir(&dir)
            .map_err(|e| failed(&e))?
            .flatten()
            .filter_map(|e| e.file_name().to_str()?.split('.').next()?.parse().ok())
            .max()
            .unwrap_or(0u32);
        let taken = || Refusal::Failed("a new run's name is taken".into());
        let n = last.checked_add(1).ok_or_else(taken)?;
        let file = RunFile::hold(dir.join(format!("{n}.json")))
            .map_err(|e| failed(&e))?
            .ok_or_else(taken)?;
        file.write(record)?;
        Ok(file)
    }

    /// Holds run `n` to go on with it, and reads it again. `None`: another window has it, or it is gone.
    pub fn claim_run(&self, n: u32) -> Result<Option<(RunFile, Record)>, Refusal> {
        let path = self.dir.join("updates").join(format!("{n}.json"));
        if !path.exists() {
            return Ok(None);
        }
        let start = Instant::now();
        let file = loop {
            match RunFile::hold(path.clone()).map_err(|e| failed(&e))? {
                Some(file) => break file,
                None if start.elapsed() > LOOKING => return Ok(None),
                None => std::thread::sleep(Duration::from_millis(5)),
            }
        };
        match read(&path) {
            Found::Good(record) => Ok(Some((file, record))),
            Found::Nothing | Found::Damaged => Ok(None),
            Found::Newer => Err(Refusal::Newer),
            Found::Unread(e) => Err(failed(&e)),
        }
    }

    /// Page `id` was saved, also when its file can't be read now. A damaged one wasn't.
    pub fn has_page(&self, id: PageId) -> bool {
        !matches!(
            read_page(&self.page_path(id), id),
            Found::Nothing | Found::Damaged
        )
    }

    pub fn save_processed(&self, processed: &Processed) -> Result<(), Refusal> {
        let _lock = self.lock()?;
        let path = self.dir.join("wiki.json");
        match read::<Processed>(&path) {
            Found::Newer => Err(Refusal::Newer),
            _ => write(&path, processed).map_err(|e| failed(&e)),
        }
    }

    /// Every run of every repository on this computer that can be read, to tell how long pages take.
    pub fn every_run(&self) -> Vec<Record> {
        let wikis = self.dir.parent().and_then(|dir| fs::read_dir(dir).ok());
        wikis
            .into_iter()
            .flatten()
            .flatten()
            .flat_map(|wiki| run_files(&wiki.path()))
            .filter_map(|(_, path)| match read(&path) {
                Found::Good(record) => Some(record),
                _ => None,
            })
            .collect()
    }
}

/// The runs in the wiki folder `dir`, oldest first.
fn run_files(dir: &Path) -> Vec<(u32, PathBuf)> {
    let mut out: Vec<(u32, PathBuf)> = fs::read_dir(dir.join("updates"))
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().into_string().ok()?;
            let n: u32 = name.strip_suffix(".json")?.parse().ok()?;
            // Only the spelling Slice writes, so one run never has two files.
            (name == format!("{n}.json")).then(|| (n, entry.path()))
        })
        .collect();
    out.sort();
    out
}
