//! A wiki's files, one folder per repository: `<config>/wiki/<location_key>/`.
//!
//! | File | Holds |
//! | --- | --- |
//! | `pages/<id>.json` | One page with all its revisions |
//! | `drafts/<id>.json` | An edit someone hasn't saved yet. Each open editor has its own, so windows never share one |
//! | `drafts/<id>.lock` | Locked by the window that has the draft open; the system unlocks it if Slice dies |
//! | `lock` | Locked while a page is read, compared and written, so two windows can't both win |
//! | `setup.yml`, `updates/<n>.json`, `wiki.json` | The setup, and the runs that write pages ([`runs`]) |
//! | `offers/<id>.json` | A page AutoWiki offers to add, or one that was turned down ([`updates`]) |
//!
//! Files are private and replaced whole. Each says its `version`. One from a newer Slice is left alone; one that
//! doesn't parse is renamed to a free `.bad` name, never overwritten; one that can't be read stays where it is.

mod runs;
mod updates;

use crate::local::Location;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use slice_core::wiki::{Page, PageId, Proposal, VERSION};
use std::fs::{self, File, TryLockError};
use std::hash::{BuildHasher, Hasher};
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use super::{changed, title_free};
pub use runs::{Processed, RepoSetupState, RunFile};
pub use updates::{Attempt, Saved};

/// How long a save waits for another window's. Theirs takes milliseconds, unless that Slice hangs.
/// Longer in tests, where drawing a few frames meanwhile can take a second on a busy machine.
const WAIT: Duration = Duration::from_secs(if cfg!(test) { 5 } else { 2 });
/// The same for setting a damaged file aside, which also happens on the interface thread. The next read tries again.
const SHORT_WAIT: Duration = Duration::from_millis(50);

#[derive(Clone, Debug)]
pub struct Store {
    dir: PathBuf,
}

/// Why a change wasn't saved. Nothing was written.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Refusal {
    /// The page has a newer revision than the one the change was made on, or its proposal isn't the one it was about.
    Changed,
    Deleted,
    /// A newer Slice saved the page.
    Newer,
    /// Another page has this title.
    TitleTaken(String),
    /// The files couldn't be read or written: the reason.
    Failed(String),
}

/// What couldn't be read, for the page list to say.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Trouble {
    /// Pages a newer Slice made.
    pub newer: Vec<PageId>,
    /// Unfinished edits a newer Slice made.
    pub newer_drafts: usize,
    /// Damaged files, by the names they were kept under.
    pub set_aside: Vec<String>,
    /// Why files or folders couldn't be read, each reason once.
    pub unread: Vec<String>,
    /// Pages that are there but couldn't be read.
    hidden: Vec<PageId>,
    /// The folder of pages couldn't be read, so any page may be there.
    all_hidden: bool,
}

impl Trouble {
    /// Page `id` may well be there: Slice couldn't look.
    pub fn hides(&self, id: PageId) -> bool {
        self.all_hidden || self.hidden.contains(&id)
    }

    /// Page `id`'s file was damaged.
    pub fn damaged(&self, id: PageId) -> bool {
        self.set_aside
            .iter()
            .any(|name| name.starts_with(&id.to_string()))
    }

    /// What a later read of the pages found. Files set aside earlier are still worth saying: that read no longer
    /// sees them. So are drafts, which it didn't look at.
    pub(super) fn follow(&mut self, later: Trouble) {
        self.newer = later.newer;
        self.hidden = later.hidden;
        self.all_hidden = later.all_hidden;
        self.unread = Vec::new();
        self.add_files(later.set_aside, later.unread);
    }

    /// What a look at the drafts found.
    pub(super) fn add_drafts(&mut self, drafts: Trouble) {
        self.newer_drafts = drafts.newer_drafts;
        self.add_files(drafts.set_aside, drafts.unread);
    }

    /// Each name and each reason once: a folder that can't be changed gives the same ones at every read.
    fn add_files(&mut self, set_aside: Vec<String>, unread: Vec<String>) {
        for (list, more) in [(&mut self.set_aside, set_aside), (&mut self.unread, unread)] {
            for one in more {
                if !list.contains(&one) {
                    list.push(one);
                }
            }
        }
    }
}

/// An edit that hasn't been saved as a revision.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Draft {
    /// `None`: a new page.
    pub page: Option<PageId>,
    /// The revision it was started from. 0 for a new page.
    pub base: u32,
    pub title: String,
    pub body: String,
    pub summary: String,
    /// When it was last written, Unix seconds.
    pub at: u64,
    /// The proposal whose text it started from. Saving it settles that.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proposal: Option<Box<Proposal>>,
}

/// A draft's place on disk, held so no other window opens it. Dropping it keeps the draft for later.
#[derive(Debug)]
pub struct DraftFile {
    path: PathBuf,
    /// Locked for as long as this is open.
    lock: Lock,
}

/// A stored file: what it holds, beside its version.
#[derive(Serialize, Deserialize)]
struct Versioned<T> {
    version: u32,
    #[serde(flatten)]
    data: T,
}

/// What reading a file found.
enum Found<T> {
    Nothing,
    Good(T),
    Newer,
    /// Not in a shape Slice writes.
    Damaged,
    Unread(io::Error),
}

impl Store {
    /// The wiki of the repository at `location`, in Slice's config folder `config`.
    pub fn new(config: &Path, location: &Location) -> Store {
        Store {
            dir: config
                .join("wiki")
                .join(crate::jobs::location_key(location)),
        }
    }

    /// Every page. One that can't be read now stays as it was in `known`, when it was; a damaged one is set aside.
    pub fn load(&self, known: Vec<Page>) -> (Vec<Page>, Trouble) {
        let mut trouble = Trouble::default();
        let files = match self.files("pages") {
            Ok(files) => files,
            Err(e) => {
                trouble.unread.push(reason(&e));
                trouble.all_hidden = true;
                return (known, trouble);
            }
        };
        let mut pages = Vec::new();
        for (id, path) in files {
            let found = match read_page(&path, id) {
                Found::Damaged => match self.set_aside(&path, |path| read_page(path, id)) {
                    Ok(found) => found,
                    Err(kept) => {
                        trouble.set_aside.push(kept);
                        continue;
                    }
                },
                found => found,
            };
            match found {
                Found::Good(page) => pages.push(page),
                Found::Newer => trouble.newer.push(id),
                Found::Nothing | Found::Damaged => {}
                Found::Unread(e) => {
                    trouble.add_files(Vec::new(), vec![reason(&e)]);
                    trouble.hidden.push(id);
                    pages.extend(known.iter().find(|p| p.id == id).cloned());
                }
            }
        }
        (pages, trouble)
    }

    pub fn create(&self, page: &Page) -> Result<(), Refusal> {
        let _lock = self.lock()?;
        title_free(&self.readable_pages(), page)?;
        self.write_page(page)
    }

    /// The title of another page that keeps page `id` from being called `title`.
    pub fn title_taken(&self, id: PageId, title: &str) -> Option<String> {
        let pages = self.readable_pages();
        super::title_holder(&pages, id, title).map(|p| p.title().to_owned())
    }

    #[cfg(test)]
    pub fn change(
        &self,
        id: PageId,
        base: u32,
        change: impl FnOnce(&mut Page),
    ) -> Result<Page, Refusal> {
        self.change_if(id, base, |page| {
            change(page);
            true
        })
    }

    /// The page as saved, with `change` made to what is on disk now. `change` says whether the page took it.
    pub fn change_if(
        &self,
        id: PageId,
        base: u32,
        change: impl FnOnce(&mut Page) -> bool,
    ) -> Result<Page, Refusal> {
        let _lock = self.lock()?;
        let old = self.page_now(id)?;
        let title = old.title().to_owned();
        let page = changed(Some(old), base, change)?;
        if page.title() != title {
            title_free(&self.readable_pages(), &page)?;
        }
        self.write_page(&page)?;
        Ok(page)
    }

    /// Makes `change` to page `id` as it is on disk now, whatever its revision. Nothing is written when it changes
    /// nothing.
    pub fn revisit<T>(
        &self,
        id: PageId,
        change: impl FnOnce(&mut Page) -> T,
    ) -> Result<T, Refusal> {
        let _lock = self.lock()?;
        let old = self.page_now(id)?;
        let mut page = old.clone();
        let made = change(&mut page);
        if page != old {
            self.write_page(&page)?;
        }
        Ok(made)
    }

    pub fn delete(&self, id: PageId, base: u32) -> Result<(), Refusal> {
        let _lock = self.lock()?;
        changed(Some(self.page_now(id)?), base, |_| true)?;
        fs::remove_file(self.page_path(id)).map_err(|e| failed(&e))
    }

    /// A place for a new draft, held by this window. Nothing is stored until [`DraftFile::write`].
    pub fn new_draft(&self) -> io::Result<DraftFile> {
        let dir = self.dir.join("drafts");
        fs::create_dir_all(&dir)?;
        let path = dir.join(format!("{}.json", new_id()));
        match DraftFile::hold(path)? {
            Some(file) => Ok(file),
            None => Err(io::Error::other("a new draft's name is taken")),
        }
    }

    /// The drafts no window has open, newest first, each now held by this one.
    pub fn loose_drafts(&self) -> (Vec<(DraftFile, Draft)>, Trouble) {
        let mut trouble = Trouble::default();
        let mut drafts = Vec::new();
        let files = self.files("drafts").unwrap_or_else(|e| {
            trouble.unread.push(reason(&e));
            Vec::new()
        });
        for (_, path) in files {
            let file = match DraftFile::hold(path) {
                Ok(Some(file)) => file,
                Ok(None) => continue,
                Err(e) => {
                    trouble.unread.push(reason(&e));
                    continue;
                }
            };
            match read::<Draft>(&file.path) {
                Found::Good(draft) => drafts.push((file, draft)),
                // Its window finished with it since the folder was listed.
                Found::Nothing => file.remove(),
                Found::Newer => trouble.newer_drafts += 1,
                Found::Unread(e) => trouble.unread.push(reason(&e)),
                Found::Damaged => trouble.set_aside.push(keep_aside(&file.path)),
            }
        }
        drafts.sort_by_key(|(_, draft)| std::cmp::Reverse(draft.at));
        (drafts, trouble)
    }

    /// The `.json` files in `folder` that are named by an id, with it. None when there is no folder yet.
    fn files(&self, folder: &str) -> io::Result<Vec<(PageId, PathBuf)>> {
        let entries = match fs::read_dir(self.dir.join(folder)) {
            Ok(entries) => entries,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => return Err(e),
        };
        let mut out = Vec::new();
        for entry in entries {
            let entry = entry?;
            let name = entry.file_name().into_string().unwrap_or_default();
            let id = name.strip_suffix(".json").map(str::to_owned);
            if let Some(Ok(id)) = id.map(PageId::try_from) {
                out.push((id, entry.path()));
            }
        }
        out.sort();
        Ok(out)
    }

    fn page_path(&self, id: PageId) -> PathBuf {
        self.dir.join("pages").join(format!("{id}.json"))
    }

    /// Page `id` as it is on disk, for a change to it.
    pub fn page_now(&self, id: PageId) -> Result<Page, Refusal> {
        match read_page(&self.page_path(id), id) {
            Found::Good(page) => Ok(page),
            Found::Nothing => Err(Refusal::Deleted),
            Found::Newer => Err(Refusal::Newer),
            Found::Damaged => Err(Refusal::Failed("the page's file is damaged".into())),
            Found::Unread(e) => Err(failed(&e)),
        }
    }

    /// The pages whose titles are known, touching nothing.
    fn readable_pages(&self) -> Vec<Page> {
        self.files("pages")
            .unwrap_or_default()
            .into_iter()
            .filter_map(|(id, path)| match read_page(&path, id) {
                Found::Good(page) => Some(page),
                _ => None,
            })
            .collect()
    }

    fn write_page(&self, page: &Page) -> Result<(), Refusal> {
        let path = self.page_path(page.id);
        write(&path, page).map_err(|e| failed(&e))?;
        // The draft goes once this returns, so the page's new name must outlast a power cut too. The page is
        // written either way, so a file system that can't do this isn't a failed save.
        if let Some(dir) = path.parent() {
            let _ = File::open(dir).and_then(|dir| dir.sync_all());
        }
        Ok(())
    }

    /// Renames the damaged file at `path`, unless `again` finds that another window replaced it, or one is saving
    /// right now. `Err` is the name it was kept under.
    fn set_aside<T>(
        &self,
        path: &Path,
        again: impl Fn(&Path) -> Found<T>,
    ) -> Result<Found<T>, String> {
        let _lock = match self.lock_within(SHORT_WAIT) {
            Ok(Some(lock)) => lock,
            Ok(None) => {
                return Ok(Found::Unread(io::Error::other(
                    "another Slice window is saving",
                )));
            }
            Err(_) => return Err(file_name(path)),
        };
        match again(path) {
            Found::Damaged => Err(keep_aside(path)),
            found => Ok(found),
        }
    }

    /// Keeps other windows from changing pages until it is dropped.
    fn lock(&self) -> Result<Lock, Refusal> {
        self.lock_within(WAIT)?
            .ok_or_else(|| Refusal::Failed("another Slice window is busy saving; try again".into()))
    }

    /// `None` when another window still has the lock after `wait`.
    fn lock_within(&self, wait: Duration) -> Result<Option<Lock>, Refusal> {
        fs::create_dir_all(&self.dir).map_err(|e| failed(&e))?;
        let lock = Lock::open(&self.dir.join("lock")).map_err(|e| failed(&e))?;
        let start = Instant::now();
        loop {
            match lock.0.try_lock() {
                Ok(()) => return Ok(Some(lock)),
                Err(TryLockError::WouldBlock) if start.elapsed() < wait => {
                    std::thread::sleep(Duration::from_millis(5));
                }
                Err(TryLockError::WouldBlock) => return Ok(None),
                // A file system without locks: comparing revisions still catches all but a tie within milliseconds.
                Err(TryLockError::Error(_)) => return Ok(Some(lock)),
            }
        }
    }
}

impl DraftFile {
    /// `None` when another window holds it.
    fn hold(path: PathBuf) -> io::Result<Option<DraftFile>> {
        let lock = Lock::open(&path.with_extension("lock"))?;
        match lock.0.try_lock() {
            Err(TryLockError::WouldBlock) => Ok(None),
            Ok(()) | Err(TryLockError::Error(_)) => Ok(Some(DraftFile { path, lock })),
        }
    }

    pub fn write(&self, draft: &Draft) -> io::Result<()> {
        write(&self.path, draft)
    }

    /// The edit was saved or thrown away.
    pub fn remove(self) {
        let _ = fs::remove_file(&self.path);
        let _ = fs::remove_file(self.path.with_extension("lock"));
        drop(self.lock);
    }
}

/// An id no page or draft has had.
pub fn new_id() -> PageId {
    // The standard library's only source of randomness, with the time in case it repeats.
    let mut hasher = std::hash::RandomState::new().build_hasher();
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    hasher.write_u128(now.as_nanos());
    PageId(hasher.finish())
}

/// A file locked against other windows until this is dropped, or Slice stops.
#[derive(Debug)]
struct Lock(File);

impl Lock {
    fn open(path: &Path) -> io::Result<Lock> {
        File::options()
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

fn read_page(path: &Path, id: PageId) -> Found<Page> {
    match read::<Page>(path) {
        Found::Good(page) if page.check().is_err() => Found::Damaged,
        Found::Good(page) => Found::Good(Page { id, ..page }),
        found => found,
    }
}

fn read<T: DeserializeOwned>(path: &Path) -> Found<T> {
    read_up_to(path, VERSION)
}

/// Reads a file whose newest known version is `newest`.
fn read_up_to<T: DeserializeOwned>(path: &Path, newest: u32) -> Found<T> {
    #[derive(Deserialize)]
    struct Version {
        version: u64,
    }
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Found::Nothing,
        Err(e) => return Found::Unread(e),
    };
    // The version alone first: the rest of a newer file may have any shape.
    match serde_json::from_slice::<Version>(&bytes) {
        Ok(Version { version }) if version > newest.into() => return Found::Newer,
        Ok(_) => {}
        Err(_) => return Found::Damaged,
    }
    match serde_json::from_slice::<Versioned<T>>(&bytes) {
        Ok(file) => Found::Good(file.data),
        Err(_) => Found::Damaged,
    }
}

fn write<T: Serialize>(path: &Path, data: &T) -> io::Result<()> {
    write_as(path, VERSION, data)
}

fn write_as<T: Serialize>(path: &Path, version: u32, data: &T) -> io::Result<()> {
    crate::private_file::write(path, &serde_json::to_vec(&Versioned { version, data })?)
}

/// Renames a damaged file to `<name>.bad`, or `.bad2` and so on when that is taken. Its name now, or as it was when
/// the folder can't be changed.
fn keep_aside(path: &Path) -> String {
    let name = file_name(path);
    let free = (1..)
        .map(|n| {
            if n == 1 {
                format!("{name}.bad")
            } else {
                format!("{name}.bad{n}")
            }
        })
        .find(|kept| !path.with_file_name(kept).exists())
        .expect("some name is free");
    match fs::rename(path, path.with_file_name(&free)) {
        Ok(()) => free,
        Err(_) => name,
    }
}

fn file_name(path: &Path) -> String {
    path.file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned()
}

fn failed(e: &io::Error) -> Refusal {
    Refusal::Failed(reason(e))
}

/// The system's words, without "(os error 13)".
pub fn reason(e: &io::Error) -> String {
    let text = e.to_string();
    match text.find(" (os error ") {
        Some(at) => text[..at].to_owned(),
        None => text,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_draft_let_go_is_free_even_while_a_starting_process_shares_its_lock() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.json");
        let held = DraftFile::hold(path.clone()).unwrap().unwrap();
        let shared = held.lock.0.try_clone().unwrap();
        assert!(DraftFile::hold(path.clone()).unwrap().is_none());
        drop(held);
        assert!(DraftFile::hold(path).unwrap().is_some());
        drop(shared);
    }
}
