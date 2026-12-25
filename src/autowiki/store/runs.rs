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
use slice_core::wiki::setup::{self, Note, Setup};
use slice_core::wiki::{AskedQuestion, OpenQuestion, PageId, QuestionState, merge_asked};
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

/// Stored `questions.json` payload (must be a struct so `Versioned<T>` can flatten it).
#[derive(Serialize, Deserialize)]
struct QuestionsFile {
    questions: Vec<OpenQuestion>,
}

/// How far the default branch the wiki has read (`wiki.json`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Processed {
    pub branch: String,
    pub commit: String,
    /// A person paused automatic updates.
    #[serde(default)]
    pub paused: bool,
}

/// Separate per-repository metadata for `.github/slice-wiki.yml` approval and "Copy setup from…",
/// stored in `repo-setup-state.json` so it never fabricates or modifies `wiki.json`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RepoSetupState {
    /// Blake3 hash of the repository `.github/slice-wiki.yml` approved by the user.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approved_setup: Option<String>,
    /// Blake3 hash of the repository `.github/slice-wiki.yml` the user chose to keep using device setup instead of.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dismissed_setup: Option<String>,
    /// Readable name of this repository, shown in "Copy setup from…".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repo_name: Option<String>,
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

    fn repo_setup_path(&self) -> PathBuf {
        self.dir.join("repo-setup.yml")
    }

    fn repo_setup_state_path(&self) -> PathBuf {
        self.dir.join("repo-setup-state.json")
    }

    fn questions_path(&self) -> PathBuf {
        self.dir.join("questions.json")
    }

    /// Approval/dismissal state for `.github/slice-wiki.yml` and the repository's readable name.
    /// Stored separately from `wiki.json` so reading/saving it never touches update history.
    pub fn repo_setup_state(&self) -> RepoSetupState {
        let path = self.repo_setup_state_path();
        match read::<RepoSetupState>(&path) {
            Found::Good(state) => state,
            Found::Damaged => {
                let _ = self.set_aside(&path, read::<RepoSetupState>);
                RepoSetupState::default()
            }
            _ => RepoSetupState::default(),
        }
    }

    /// The approved copy of `.github/slice-wiki.yml` (`(hash, yaml, setup)`), if approved and intact on disk.
    pub fn approved_repo_setup_full(&self) -> Option<(String, String, Setup)> {
        let approved = self.repo_setup_state().approved_setup?;
        let yaml = fs::read_to_string(self.repo_setup_path()).ok()?;
        (setup::hash(&yaml) == approved).then_some(())?;
        let parsed = setup::parse(&yaml).ok()?;
        Some((approved, yaml, parsed))
    }

    /// The approved copy of `.github/slice-wiki.yml`, if one was approved and matches its stored hash.
    pub fn approved_repo_setup(&self) -> Option<Setup> {
        self.approved_repo_setup_full().map(|(_, _, setup)| setup)
    }

    /// The setup AutoWiki jobs run with: the approved repository setup (with limits clamped to the device's and device
    /// notes preserved), else the device's own `setup.yml`.
    pub fn effective_setup(&self) -> Result<Setup, String> {
        let device = self.setup()?;
        let repo = self.approved_repo_setup();
        Ok(setup::effective(&device, repo.as_ref()))
    }

    /// Approves `yaml` (whose blake3 hash is `hash`) as the repository's `.github/slice-wiki.yml`.
    pub fn approve_repo_setup(&self, hash: &str, yaml: &str) -> Result<(), Refusal> {
        setup::parse(yaml).map_err(|e| Refusal::Failed(e.to_string()))?;
        if setup::hash(yaml) != hash {
            return Err(Refusal::Failed(
                "the repository setup changed before approval".into(),
            ));
        }
        let _lock = self.lock()?;
        crate::private_file::write(&self.repo_setup_path(), yaml.as_bytes())
            .map_err(|e| failed(&e))?;
        self.change_repo_setup_state(|s| {
            s.approved_setup = Some(hash.to_owned());
            s.dismissed_setup = None;
        })
    }

    /// Dismisses a repository `.github/slice-wiki.yml` of this `hash`, keeping the device's own setup until the file
    /// changes again.
    pub fn dismiss_repo_setup(&self, hash: &str) -> Result<(), Refusal> {
        let _lock = self.lock()?;
        let _ = fs::remove_file(self.repo_setup_path());
        self.change_repo_setup_state(|s| {
            s.approved_setup = None;
            s.dismissed_setup = Some(hash.to_owned());
        })
    }

    /// Clears any approved repository setup (for example when `.github/slice-wiki.yml` was removed or became invalid).
    pub fn clear_repo_setup(&self) -> Result<(), Refusal> {
        let _lock = self.lock()?;
        let _ = fs::remove_file(self.repo_setup_path());
        self.change_repo_setup_state(|s| {
            s.approved_setup = None;
            s.dismissed_setup = None;
        })
    }

    /// Records the repository's readable name in `repo-setup-state.json` for "Copy setup from…".
    pub fn remember_repo_name(&self, name: &str) -> Result<(), Refusal> {
        let name = name.trim();
        if name.is_empty() {
            return Ok(());
        }
        let _lock = self.lock()?;
        self.change_repo_setup_state(|s| s.repo_name = Some(name.to_owned()))
    }

    /// All Questions for you (waiting, answered and skipped).
    pub fn questions(&self) -> Vec<OpenQuestion> {
        match read::<QuestionsFile>(&self.questions_path()) {
            Found::Good(file) => file.questions,
            Found::Damaged => {
                let _ = self.set_aside(&self.questions_path(), read::<QuestionsFile>);
                Vec::new()
            }
            _ => Vec::new(),
        }
    }

    /// Adds newly asked questions under the hard limits (max 3 waiting, max 1 per PR, skipped/answered never return).
    pub fn merge_questions(&self, asked: Vec<AskedQuestion>, at: u64) -> Result<usize, Refusal> {
        if asked.is_empty() {
            return Ok(0);
        }
        let _lock = self.lock()?;
        let mut list = self.questions();
        let added = merge_asked(&mut list, asked, super::new_id, at);
        if added > 0 {
            write(&self.questions_path(), &QuestionsFile { questions: list })
                .map_err(|e| failed(&e))?;
        }
        Ok(added)
    }

    /// Answers a waiting question: saves the answer as a project note in `setup.yml` and marks the question answered.
    pub fn answer_question(
        &self,
        id: PageId,
        answer: &str,
        by: &str,
        on: &str,
        at: u64,
    ) -> Result<(), Refusal> {
        let answer = answer.trim();
        if answer.is_empty() {
            return Err(Refusal::Failed("write an answer first".into()));
        }
        let _lock = self.lock()?;
        let mut list = self.questions();
        let Some(q) = list.iter_mut().find(|q| q.id == id && q.waiting()) else {
            return Err(Refusal::Deleted);
        };
        let mut setup = self.setup().map_err(Refusal::Failed)?;
        setup::add_note(
            &mut setup,
            Note {
                text: answer.to_owned(),
                by: by.to_owned(),
                on: on.to_owned(),
            },
        );
        let yaml = setup::to_yaml(&setup).map_err(Refusal::Failed)?;
        crate::private_file::write(&self.setup_path(), yaml.as_bytes()).map_err(|e| failed(&e))?;
        q.state = QuestionState::Answered { at };
        write(&self.questions_path(), &QuestionsFile { questions: list })
            .map_err(|e| failed(&e))?;
        Ok(())
    }

    /// Skips a waiting question for good so it never returns.
    pub fn skip_question(&self, id: PageId, at: u64) -> Result<(), Refusal> {
        let _lock = self.lock()?;
        let mut list = self.questions();
        let Some(q) = list.iter_mut().find(|q| q.id == id && q.waiting()) else {
            return Err(Refusal::Deleted);
        };
        q.state = QuestionState::Skipped { at };
        write(&self.questions_path(), &QuestionsFile { questions: list })
            .map_err(|e| failed(&e))?;
        Ok(())
    }

    /// Other repositories on this computer that have a readable `setup.yml`, sorted by label, for "Copy setup from…".
    pub fn other_setups(&self) -> Vec<(String, Setup)> {
        let Some(parent) = self.dir.parent() else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for entry in fs::read_dir(parent).into_iter().flatten().flatten() {
            let dir = entry.path();
            if dir == self.dir || !dir.is_dir() {
                continue;
            }
            let Ok(yaml) = fs::read_to_string(dir.join("setup.yml")) else {
                continue;
            };
            let Ok(parsed) = setup::parse(&yaml) else {
                continue;
            };
            let label = match read::<RepoSetupState>(&dir.join("repo-setup-state.json")) {
                Found::Good(p) if p.repo_name.as_deref().is_some_and(|n| !n.is_empty()) => {
                    p.repo_name.unwrap()
                }
                _ => dir
                    .file_name()
                    .and_then(|n| n.to_str())
                    .map(|s| s.chars().take(12).collect::<String>())
                    .unwrap_or_else(|| "Other repository".into()),
            };
            out.push((label, parsed));
        }
        out.sort_by(|(a, _), (b, _)| a.to_lowercase().cmp(&b.to_lowercase()));
        out
    }

    fn change_repo_setup_state(
        &self,
        change: impl FnOnce(&mut RepoSetupState),
    ) -> Result<(), Refusal> {
        let path = self.repo_setup_state_path();
        let mut current = match read::<RepoSetupState>(&path) {
            Found::Good(old) => old,
            Found::Newer => return Err(Refusal::Newer),
            Found::Unread(e) => return Err(failed(&e)),
            Found::Nothing => RepoSetupState::default(),
            Found::Damaged => {
                let _ = self.set_aside(&path, read::<RepoSetupState>);
                RepoSetupState::default()
            }
        };
        change(&mut current);
        write(&path, &current).map_err(|e| failed(&e))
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

    /// The wiki is up to `commit` of `branch` now. Whether it is paused and setup approvals stay.
    pub fn bring_to(&self, branch: &str, commit: &str) -> Result<(), Refusal> {
        let _lock = self.lock()?;
        let old = match read::<Processed>(&self.processed_path()) {
            Found::Good(old) => old,
            Found::Newer => return Err(Refusal::Newer),
            Found::Unread(e) => return Err(failed(&e)),
            Found::Nothing | Found::Damaged => Processed::default(),
        };
        self.write_processed(&Processed {
            branch: branch.to_owned(),
            commit: commit.to_owned(),
            ..old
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
