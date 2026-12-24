//! A clean copy of a repository's default branch for AI jobs to read: a detached worktree in Slice's cache folder, on
//! the machine that holds the repository.
//!
//! The user's checkout, index, HEAD, stash and remote-tracking branches are never touched. The branch is fetched to a
//! private ref, and Git's hooks and filters are off throughout.
//!
//! In the cache folder:
//!
//! | Path | What it is |
//! | --- | --- |
//! | `wiki/lock` | Held for a moment while a copy's folder is made, or checked for a live owner |
//! | `wiki/<id>/lock` | Held by the process that made the copy, until it removes the copy or ends |
//! | `wiki/<id>/copy.json` | The [`Record`]: what has to be cleaned up. Written before any of it exists, deleted after all of it is gone |
//! | `wiki/<id>/slice-wiki-<id>` | The worktree |
//!
//! `<id>` also names the private ref, `refs/slice/wiki/<id>`, and the worktree's entry in the repository.

mod quiet;
#[cfg(all(test, unix))]
mod tests;

use super::files::full_id;
use crate::Result;
use crate::command;
use quiet::Quiet;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs::{self, File};
use std::hash::{BuildHasher, RandomState};
use std::io::{self, ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};

const RECORD: &str = "copy.json";
/// The record while it is being written.
const NEW_RECORD: &str = "copy.json.new";
const LOCK: &str = "lock";
const NOT_OURS: &str = "Slice didn't make this copy, so it left it alone.";

/// A clean copy, as [`make`] left it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CleanCopy {
    /// The user's checkout the copy was made from.
    pub repo: PathBuf,
    /// The copy: a detached worktree of `repo` at `commit`.
    pub root: PathBuf,
    /// The default branch's name, such as `main`.
    pub branch: String,
    /// The full id of the commit it holds.
    pub commit: String,
}

/// Slice's cache folder on this machine: `$SLICE_CACHE_DIR`, or the system's place for it.
pub fn cache_dir() -> Result<PathBuf> {
    if command::testing() {
        let name = format!("slice-cache-test-{}", std::process::id());
        return Ok(std::env::temp_dir().join(name));
    }
    system_cache(|key| std::env::var_os(key))
}

fn system_cache(env: impl Fn(&str) -> Option<OsString>) -> Result<PathBuf> {
    // A relative folder would move with the process's working directory.
    let folder = |key| env(key).map(PathBuf::from).filter(|dir| dir.is_absolute());
    if let Some(dir) = folder("SLICE_CACHE_DIR") {
        return Ok(dir);
    }
    let home =
        || folder("HOME").ok_or("Slice can't find your home folder. Set HOME, then try again.");
    if cfg!(target_os = "macos") {
        return Ok(home()?.join("Library/Caches/slice"));
    }
    match folder("XDG_CACHE_HOME") {
        Some(dir) => Ok(dir.join("slice")),
        None => Ok(home()?.join(".cache/slice")),
    }
}

/// Fetches the default branch of the checkout at `repo` and copies it into `cache`. With `at`, a copy of that commit
/// when the repository still has it. The copy is this process's until [`remove`].
pub fn make(repo: &Path, cache: &Path, at: Option<&str>) -> Result<CleanCopy> {
    if at.is_some_and(|at| !full_id(at)) {
        return Err("That isn't a commit id.".into());
    }
    let mut git = Quiet::checkout(repo)?;
    let common = common_dir(&git)?;
    let remote = git.remote()?;
    // What can be known without a fetch, before anything is written.
    let known = match (&remote, at.and_then(|at| git.commit(at))) {
        (Some(remote), Some(kept)) => {
            let branch = git.remembered(remote).map_or_else(|| git.ask(remote), Ok)?;
            Some((branch, kept))
        }
        (Some(_), None) => None,
        (None, kept) => {
            let branch = git.local()?;
            let newest = git.commit(&format!("refs/heads/{branch}"));
            Some((
                branch,
                kept.or(newest).ok_or("The default branch has no commit.")?,
            ))
        }
    };

    let place = Place::new(&make_home(cache)?, &fresh_id());
    let lock = place.reserve(&common)?;
    let filled = (|| {
        let (branch, commit) = match (known, &remote) {
            (Some(known), _) => known,
            (None, Some(remote)) => git.fetch(remote, &place.reference())?,
            (None, None) => unreachable!("a repository without a remote is known"),
        };
        let root = place.root();
        let path = root.to_str().ok_or("Slice's cache folder isn't UTF-8.")?;
        private_dir(&root).map_err(|e| cannot("make", &root, e))?;
        git.text(&[
            "worktree",
            "add",
            "--quiet",
            "--detach",
            "--no-checkout",
            path,
            &commit,
        ])?;
        // Asked again in the copy: the configuration can differ by worktree.
        Quiet::checkout(&root)?.fill()?;
        Ok(CleanCopy {
            repo: repo.to_owned(),
            root,
            branch,
            commit,
        })
    })();
    match &filled {
        Ok(_) => {
            held().insert(place.folder, lock);
        }
        // What can't be removed now is left for a sweep.
        Err(_) => drop(place.undo(Some(&common))),
    }
    filled
}

/// Removes `copy`, its worktree entry and its private ref. Fine when some of it is gone already; an error, and nothing
/// removed, when `copy` isn't one Slice made in `cache`.
pub fn remove(copy: &CleanCopy, cache: &Path) -> Result<()> {
    let id = copy.root.parent().and_then(|p| p.file_name()?.to_str());
    let id = id.filter(|id| is_id(id)).ok_or(NOT_OURS)?;
    let home = make_home(cache)?;
    let place = Place::new(&home, id);
    if place.root().as_os_str() != copy.root.as_os_str() {
        return Err(NOT_OURS.into());
    }
    let mine = held().remove(&place.folder);
    if !place.exists()? {
        // Someone emptied the cache. The repository still has the ref and the entry this id names.
        let common = Quiet::checkout(&copy.repo)
            .and_then(|git| common_dir(&git))
            .ok();
        return place.undo(common.as_deref());
    }
    let _lock = match mine {
        Some(lock) => lock,
        None => place
            .claim(&home)?
            .ok_or("Another Slice is still using this copy.")?,
    };
    place.undo(place.record()?.as_deref())
}

/// Removes the copies in `cache` whose process has ended, and nothing Slice didn't make.
pub fn sweep(cache: &Path) {
    let Ok(home) = cache.join("wiki").canonicalize() else {
        return;
    };
    for entry in fs::read_dir(&home).into_iter().flatten().flatten() {
        let name = entry.file_name();
        let Some(id) = name.to_str().filter(|id| is_id(id)) else {
            continue;
        };
        let place = Place::new(&home, id);
        // A copy that can't be removed now stays for the next sweep.
        if let Ok(true) = place.exists()
            && let Ok(Some(_lock)) = place.claim(&home)
            && let Ok(common) = place.record()
        {
            let _ = place.undo(common.as_deref());
        }
    }
}

/// [`sweep`] of this machine's cache folder on a thread of its own, for a process that is starting. A process that
/// ends before it is done leaves the rest to the next one.
pub fn sweep_in_background() {
    std::thread::spawn(|| cache_dir().map(|cache| sweep(&cache)));
}

/// What a copy leaves to clean up. Everything but `repo` follows from the copy's id, so a changed file can't name
/// anything else.
#[derive(PartialEq, Serialize, Deserialize)]
struct Record {
    /// The repository's `.git` folder that all its checkouts share: the checkout itself may be gone by then.
    repo: PathBuf,
    reference: String,
    worktree: PathBuf,
}

/// The folder of one copy, `<cache>/wiki/<id>`.
struct Place {
    folder: PathBuf,
    /// `slice-wiki-<id>`: the worktree's folder, and so the name of its entry in the repository.
    name: String,
    id: String,
}

impl Place {
    /// `home` has no symbolic links in it.
    fn new(home: &Path, id: &str) -> Place {
        Place {
            folder: home.join(id),
            name: format!("slice-wiki-{id}"),
            id: id.to_owned(),
        }
    }

    fn root(&self) -> PathBuf {
        self.folder.join(&self.name)
    }

    fn reference(&self) -> String {
        format!("refs/slice/wiki/{}", self.id)
    }

    fn describe(&self, common: &Path) -> Record {
        Record {
            repo: common.to_owned(),
            reference: self.reference(),
            worktree: self.root(),
        }
    }

    /// Makes the folder with its lock and record.
    fn reserve(&self, common: &Path) -> Result<Lock> {
        let home = self.folder.parent().unwrap_or(&self.folder);
        let json = serde_json::to_vec_pretty(&self.describe(common)).map_err(|e| e.to_string())?;
        let write = || {
            // No sweep looks at the folder until its lock is held.
            let _all = Lock::wait(&home.join(LOCK))?;
            private_dir(&self.folder)?;
            let lock = Lock::now(&self.folder.join(LOCK))?.ok_or(ErrorKind::WouldBlock)?;
            let new = self.folder.join(NEW_RECORD);
            let mut file = File::create_new(&new)?;
            file.write_all(&json)?;
            file.sync_all()?;
            fs::rename(new, self.folder.join(RECORD))?;
            Ok(lock)
        };
        write().map_err(|e| {
            let _ = self.undo(None);
            cannot("make", &self.folder, e)
        })
    }

    /// Whether the folder is there. An error when something else has its name.
    fn exists(&self) -> Result<bool> {
        match fs::symlink_metadata(&self.folder) {
            Ok(meta) if meta.is_dir() => Ok(true),
            Ok(_) => Err(NOT_OURS.into()),
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(false),
            Err(e) => Err(cannot("read", &self.folder, e)),
        }
    }

    /// The lock of a copy whose process has ended. `None`: it is in use.
    fn claim(&self, home: &Path) -> Result<Option<Lock>> {
        Lock::wait(&home.join(LOCK))
            .and_then(|_all| Lock::now(&self.folder.join(LOCK)))
            .map_err(|e| cannot("lock", &self.folder, e))
    }

    /// The `.git` folder the copy's record names. `None`: there is no record, so nothing was made in a repository.
    fn record(&self) -> Result<Option<PathBuf>> {
        let bytes = match fs::read(self.folder.join(RECORD)) {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(cannot("read", &self.folder, e)),
        };
        serde_json::from_slice::<Record>(&bytes)
            .ok()
            .filter(|record| record.repo.is_absolute() && *record == self.describe(&record.repo))
            .map(|record| Some(record.repo))
            .ok_or_else(|| NOT_OURS.into())
    }

    /// Removes everything this copy's id names, in the repository at `common` and here. Each step is fine when its
    /// part is gone, and the record goes last, so it can stop anywhere and be done again.
    fn undo(&self, common: Option<&Path>) -> Result<()> {
        let root = self.root();
        // Before Git, which would follow it.
        if root.is_symlink() {
            gone(fs::remove_file(&root)).map_err(|e| cannot("remove", &root, e))?;
        }
        if let Some(common) = common.filter(|common| common.join("HEAD").exists()) {
            let git = Quiet::repository(common)?;
            if let Some(path) = root.to_str() {
                // Twice: Git keeps an entry locked while it makes it. When it refuses a damaged worktree, the lines
                // below still remove both parts.
                let _ = git.text(&["worktree", "remove", "--force", "--force", path]);
            }
            let entries = common.join("worktrees");
            let entry = entries.join(&self.name);
            gone(fs::remove_dir_all(&entry)).map_err(|e| cannot("remove", &entry, e))?;
            // Only when it is empty, as Git does.
            let _ = fs::remove_dir(entries);
            git.text(&["update-ref", "--no-deref", "-d", &self.reference()])?;
        }
        // The record made these; without one, a folder here is someone else's.
        if common.is_some() {
            gone(fs::remove_dir_all(&root)).map_err(|e| cannot("remove", &root, e))?;
        }
        for file in [NEW_RECORD, RECORD, LOCK] {
            gone(fs::remove_file(self.folder.join(file)))
                .map_err(|e| cannot("remove", &self.folder, e))?;
        }
        gone(fs::remove_dir(&self.folder)).map_err(|e| cannot("remove", &self.folder, e))
    }
}

/// The locks of the copies this process made, by folder.
static HELD: Mutex<BTreeMap<PathBuf, Lock>> = Mutex::new(BTreeMap::new());

fn held() -> MutexGuard<'static, BTreeMap<PathBuf, Lock>> {
    HELD.lock().unwrap_or_else(|e| e.into_inner())
}

/// A locked file. The system unlocks it when the process ends, however it ends.
struct Lock(File);

impl Lock {
    fn open(path: &Path) -> io::Result<File> {
        File::options()
            .create(true)
            .truncate(false)
            .write(true)
            .open(path)
    }

    fn wait(path: &Path) -> io::Result<Lock> {
        let file = Lock::open(path)?;
        file.lock()?;
        Ok(Lock(file))
    }

    /// `None`: another holds it.
    fn now(path: &Path) -> io::Result<Option<Lock>> {
        let file = Lock::open(path)?;
        match file.try_lock() {
            Ok(()) => Ok(Some(Lock(file))),
            Err(fs::TryLockError::WouldBlock) => Ok(None),
            Err(fs::TryLockError::Error(e)) => Err(e),
        }
    }
}

impl Drop for Lock {
    /// Closing the file isn't enough: a Git process starting right now holds a copy of it for a moment.
    fn drop(&mut self) {
        let _ = self.0.unlock();
    }
}

/// The `.git` folder that all checkouts of a repository share.
fn common_dir(git: &Quiet) -> Result<PathBuf> {
    git.text(&["rev-parse", "--path-format=absolute", "--git-common-dir"])
        .map(PathBuf::from)
}

/// `<cache>/wiki`, made when it isn't there, without symbolic links.
fn make_home(cache: &Path) -> Result<PathBuf> {
    let home = cache.join("wiki");
    private_dir(&home)
        .and_then(|()| home.canonicalize())
        .map_err(|e| cannot("make", &home, e))
}

/// Makes a folder only the user can open, and the folders above it.
fn private_dir(dir: &Path) -> io::Result<()> {
    let mut make = fs::DirBuilder::new();
    make.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
        make.mode(0o700).create(dir)?;
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700))
    }
    #[cfg(not(unix))]
    make.create(dir)
}

/// 32 hex digits no other copy has.
fn fresh_id() -> String {
    // Each `RandomState` has its own random keys.
    let half = || {
        format!(
            "{:016x}",
            RandomState::new().hash_one(std::time::SystemTime::now())
        )
    };
    half() + &half()
}

fn is_id(id: &str) -> bool {
    id.len() == 32 && id.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// Removing what isn't there is fine.
fn gone(removed: io::Result<()>) -> io::Result<()> {
    removed.or_else(|e| {
        if e.kind() == ErrorKind::NotFound {
            Ok(())
        } else {
            Err(e)
        }
    })
}

fn cannot(what: &str, path: &Path, error: io::Error) -> String {
    format!("Slice can't {what} {}. {error}", path.display())
}

#[cfg(all(test, unix))]
fn release(folder: &Path) {
    held().remove(folder);
}
