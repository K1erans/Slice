//! What AutoWiki keeps beside its pages:
//!
//! | File | Holds |
//! | --- | --- |
//! | `setup.yml` | The setup, as a person may edit it. A broken one is never overwritten |
//! | `updates/<n>.json` | One run: a first wiki ([`Record`]), or an update ([`updates`](super::updates)) |
//! | `updates/<n>.lock` | Locked by the window working on that run; the system unlocks it if Slice dies |
//! | `wiki.json` | The default branch, and the commit the wiki was last brought up to |

use super::updates::is_update;
use super::{Found, Lock, Refusal, Store, failed, read, read_page, read_up_to, reason, write, write_as};
use crate::autowiki::record::Record;
use serde::{Deserialize, Serialize};
use slice_core::wiki::PageId;
use slice_core::wiki::setup::{self, Setup};
use std::fs::{self, TryLockError};
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// A first wiki's record. An update's has a version of its own ([`super::updates`]).
const RUN_VERSION: u32 = 1;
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
    pub(super) path: PathBuf,
    /// Locked for as long as this is open.
    _lock: Lock,
}

impl RunFile {
    /// `None` when another window holds it.
    pub(super) fn hold(path: PathBuf) -> io::Result<Option<RunFile>> {
        let lock = Lock::open(&path.with_extension("lock"))?;
        match lock.0.try_lock() {
            Err(TryLockError::WouldBlock) => Ok(None),
            Ok(()) | Err(TryLockError::Error(_)) => Ok(Some(RunFile { path, _lock: lock })),
        }
    }

    pub fn write(&self, record: &Record) -> Result<(), Refusal> {
        write_as(&self.path, RUN_VERSION, record).map_err(|e| failed(&e))
    }
}

/// How far the default branch the wiki has read (`wiki.json`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Processed {
    pub branch: String,
    pub commit: String,
    /// A person paused automatic updates.
    #[serde(default)]
    pub paused: bool,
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
    #[cfg(test)]
    pub fn save_setup(&self, setup: &Setup) -> Result<(), Refusal> {
        self.change_setup(|old| *old = setup.clone())
    }

    /// Saves the setup with `change` made to what the file says now, unless a person has to fix it first.
    pub fn change_setup(&self, change: impl FnOnce(&mut Setup)) -> Result<(), Refusal> {
        let _lock = self.lock()?;
        let mut setup = self.setup().map_err(Refusal::Failed)?;
        change(&mut setup);
        let yaml = setup::to_yaml(&setup).map_err(Refusal::Failed)?;
        crate::private_file::write(&self.setup_path(), yaml.as_bytes()).map_err(|e| failed(&e))
    }

    fn setup_path(&self) -> PathBuf {
        self.dir.join("setup.yml")
    }

    /// The newest first wiki, if any. A damaged one is set aside; one that a newer Slice wrote, or that can't be read now,
    /// counts as none.
    pub fn last_run(&self) -> Option<LastRun> {
        let files = run_files(&self.dir).into_iter().rev();
        for (n, path) in files.filter(|(_, path)| !is_update(path)) {
            // Looked at first: a run nobody holds isn't being changed.
            let held = matches!(RunFile::hold(path.clone()), Ok(None));
            let found = match read_run(&path) {
                Found::Damaged => self.set_aside(&path, read_run).unwrap_or(Found::Nothing),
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
        let last = self.newest_run()?;
        if self.held_run(last) {
            return Err(Refusal::Failed(
                "the wiki is being updated; try again when that is done".into(),
            ));
        }
        let (_, file) = self.run_after(last)?;
        file.write(record)?;
        Ok(file)
    }

    /// The highest number a run has had, 0 when there was none. A damaged run kept as `3.json.bad` still has number 3.
    pub(super) fn newest_run(&self) -> Result<u32, Refusal> {
        let entries = match fs::read_dir(self.dir.join("updates")) {
            Ok(entries) => entries,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(0),
            Err(e) => return Err(failed(&e)),
        };
        let numbers = entries
            .flatten()
            .filter_map(|e| e.file_name().to_str()?.split('.').next()?.parse().ok());
        Ok(numbers.max().unwrap_or(0))
    }

    /// Someone works on run `n` right now. This window counts too.
    pub(super) fn held_run(&self, n: u32) -> bool {
        let path = self.run_path(n);
        path.exists() && matches!(RunFile::hold(path), Ok(None))
    }

    /// A place for the run after run `last`, held by this window.
    pub(super) fn run_after(&self, last: u32) -> Result<(u32, RunFile), Refusal> {
        let taken = || Refusal::Failed("a new run's name is taken".into());
        let n = last.checked_add(1).ok_or_else(taken)?;
        fs::create_dir_all(self.dir.join("updates")).map_err(|e| failed(&e))?;
        let file = RunFile::hold(self.run_path(n)).map_err(|e| failed(&e))?;
        Ok((n, file.ok_or_else(taken)?))
    }

    pub(super) fn run_path(&self, n: u32) -> PathBuf {
        self.dir.join("updates").join(format!("{n}.json"))
    }

    /// Run `n`'s file. `None`: another window has it, or it is gone.
    pub(super) fn hold_run(&self, n: u32) -> Result<Option<RunFile>, Refusal> {
        let path = self.run_path(n);
        if !path.exists() {
            return Ok(None);
        }
        let start = Instant::now();
        loop {
            match RunFile::hold(path.clone()).map_err(|e| failed(&e))? {
                Some(file) => return Ok(Some(file)),
                None if start.elapsed() > LOOKING => return Ok(None),
                None => std::thread::sleep(Duration::from_millis(5)),
            }
        }
    }

    /// Holds run `n` to go on with it, and reads it again. `None`: another window has it, or it is gone.
    pub fn claim_run(&self, n: u32) -> Result<Option<(RunFile, Record)>, Refusal> {
        let Some(file) = self.hold_run(n)? else {
            return Ok(None);
        };
        match read_run(&file.path) {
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

    /// The wiki is up to `commit` of `branch` now. Whether it is paused stays.
    pub fn bring_to(&self, branch: &str, commit: &str) -> Result<(), Refusal> {
        let _lock = self.lock()?;
        let paused = match read::<Processed>(&self.processed_path()) {
            Found::Good(old) => old.paused,
            Found::Newer => return Err(Refusal::Newer),
            Found::Unread(e) => return Err(failed(&e)),
            Found::Nothing | Found::Damaged => false,
        };
        self.write_processed(&Processed {
            branch: branch.to_owned(),
            commit: commit.to_owned(),
            paused,
        })
    }

    /// Pauses or resumes automatic updates. The first call after `wiki.json` was lost writes what the runs say.
    pub fn pause(&self, paused: bool) -> Result<(), Refusal> {
        let known = self.processed();
        let _lock = self.lock()?;
        let old = match read::<Processed>(&self.processed_path()) {
            Found::Good(old) => Some(old),
            Found::Newer => return Err(Refusal::Newer),
            Found::Unread(e) => return Err(failed(&e)),
            Found::Nothing | Found::Damaged => known,
        };
        let old = old.ok_or_else(|| Refusal::Failed("there is no wiki yet".into()))?;
        self.write_processed(&Processed { paused, ..old })
    }

    pub(super) fn processed_path(&self) -> PathBuf {
        self.dir.join("wiki.json")
    }

    fn write_processed(&self, processed: &Processed) -> Result<(), Refusal> {
        write(&self.processed_path(), processed).map_err(|e| failed(&e))
    }

    /// Every first wiki of every repository on this computer that can be read, to tell how long pages take.
    pub fn every_run(&self) -> Vec<Record> {
        let wikis = self.dir.parent().and_then(|dir| fs::read_dir(dir).ok());
        wikis
            .into_iter()
            .flatten()
            .flatten()
            .flat_map(|wiki| run_files(&wiki.path()))
            .filter(|(_, path)| !is_update(path))
            .filter_map(|(_, path)| match read_run(&path) {
                Found::Good(record) => Some(record),
                _ => None,
            })
            .collect()
    }
}

fn read_run(path: &Path) -> Found<Record> {
    read_up_to(path, RUN_VERSION)
}

/// The runs in the wiki folder `dir`, oldest first.
pub(super) fn run_files(dir: &Path) -> Vec<(u32, PathBuf)> {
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
