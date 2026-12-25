//! A repository's wiki as this window holds it: its pages, and where they are saved.
//!
//! A real repository's wiki is a folder ([`Store`]). A thread of its own writes it ([`writer`]): [`Wiki::start`] hands
//! a change over, and the window shows it once [`Wiki::landed`] says it is on disk. The demo workspace's wiki, and any
//! repository's when Slice has no config folder, lives in memory, where a change lands at once.
//!
//! Every change names the revision it was made on. When another window saved a newer one, or deleted the page, the
//! change is refused and the pages are read again, so the window shows what is there now.

pub mod custom;
pub mod first;
pub mod record;
mod store;
pub mod update;
mod writer;

use slice_core::wiki::{Page, PageId, link_name};
use std::time::{SystemTime, UNIX_EPOCH};

pub use store::{
    Draft, DraftFile, Processed, Refusal, RepoSetupState, RunFile, Saved, Store, Trouble, new_id,
    reason,
};
pub use writer::Slot;

use crate::views::autowiki::saving::Work;
use writer::{Done, Look, Writer};

pub struct Wiki {
    /// Writing the first wiki.
    pub first: first::First,
    /// The threads behind `first`.
    pub first_work: first::Work,
    /// Keeping it current.
    pub updates: update::Updates,
    /// Shared `.github/slice-wiki.yml` read from the connected default branch.
    pub repo_setup: custom::RepoSetup,
    pub(super) repo_setup_work: custom::RepoSetupWork,
    /// In no particular order.
    pub pages: Vec<Page>,
    /// What the screen asked for that hasn't landed. It stays with the wiki when its repository is switched away from.
    pub work: Work,
    store: Option<Store>,
    /// Writes `store`; started by the first job.
    writer: Option<Writer>,
    /// How a change in memory went, until [`Wiki::landed`] takes it.
    landed: Option<Result<(), Refusal>>,
    trouble: Trouble,
}

/// A change to one page.
pub enum Ask {
    Create(Box<Page>),
    /// Changes page `id`, last seen at revision `base`. `change` says whether the page took it; when it didn't, nothing
    /// is saved and it is refused as [`Refusal::Changed`].
    Edit {
        id: PageId,
        base: u32,
        change: Box<dyn FnOnce(&mut Page) -> bool + Send>,
    },
    /// Deletes page `id`, last seen at revision `base`, with its history.
    Delete { id: PageId, base: u32 },
}

/// What a change left of its page.
enum After {
    Page(Box<Page>),
    Gone(PageId),
}

/// Something the wiki was asked for is done.
pub enum Landed {
    /// The change was saved, or refused; the pages already show which.
    Change(Result<(), Refusal>),
    /// The draft was written, or why not.
    Draft(Result<(), String>),
    /// What was on its way is lost, and nothing says whether it was saved.
    Stopped,
    /// Something nobody waits for: the pages were read again, or a draft is gone.
    Other,
}

impl Ask {
    fn save(self, store: &Store) -> Result<After, Refusal> {
        match self {
            Ask::Create(page) => store.create(&page).map(|()| After::Page(page)),
            Ask::Edit { id, base, change } => store
                .change_if(id, base, change)
                .map(|page| After::Page(Box::new(page))),
            Ask::Delete { id, base } => store.delete(id, base).map(|()| After::Gone(id)),
        }
    }

    /// The same, among pages that are only in memory.
    fn check(self, pages: &[Page]) -> Result<After, Refusal> {
        let page = |id| pages.iter().find(|p| p.id == id).cloned();
        let page = match self {
            Ask::Create(page) => *page,
            Ask::Edit { id, base, change } => changed(page(id), base, change)?,
            Ask::Delete { id, base } => {
                return changed(page(id), base, |_| true).map(|_| After::Gone(id));
            }
        };
        title_free(pages, &page).map(|()| After::Page(Box::new(page)))
    }
}

impl Wiki {
    /// Pages that are never written anywhere.
    pub fn in_memory(pages: Vec<Page>) -> Wiki {
        Wiki {
            first: first::First::None,
            first_work: first::Work::default(),
            updates: update::Updates::default(),
            repo_setup: custom::RepoSetup::default(),
            repo_setup_work: custom::RepoSetupWork::default(),
            pages,
            work: Work::default(),
            store: None,
            writer: None,
            landed: None,
            trouble: Trouble::default(),
        }
    }

    /// The wiki in `store`, or an empty one in memory when there is none.
    pub fn open(store: Option<Store>) -> Wiki {
        let mut wiki = Wiki::in_memory(Vec::new());
        wiki.store = store;
        wiki.reload();
        wiki
    }

    /// Where the wiki is saved; `None` when it only lasts as long as Slice runs.
    pub fn store(&self) -> Option<&Store> {
        self.store.as_ref()
    }

    /// What couldn't be read.
    pub fn trouble(&self) -> &Trouble {
        &self.trouble
    }

    /// Reads the pages again, now. One that can't be read stays as last seen, and so does a wiki in memory. Not while
    /// the wiki is [`busy`](Wiki::busy): what is on its way would then land on newer pages.
    pub fn reload(&mut self) {
        if let Some(look) = self.store.as_ref().map(Look::at) {
            self.take_in(look);
        }
    }

    /// Reads the pages again off the interface thread, after AutoWiki saved one. They show at a later poll: from a
    /// `poll`, also call [`rune::Tx::request_poll`], or nothing may look for them.
    pub fn refresh(&mut self) {
        if let Some(writer) = self.writer() {
            writer.look();
        }
    }

    /// The pages as just read. One that couldn't be stays as last seen.
    fn take_in(&mut self, look: Look) {
        let Look {
            begun,
            mut pages,
            trouble,
            updates,
        } = look;
        let hidden = std::mem::take(&mut self.pages).into_iter();
        pages.extend(hidden.filter(|p| trouble.hides(p.id)));
        self.pages = pages;
        self.trouble.follow(trouble);
        if matches!(self.repo_setup, custom::RepoSetup::Unread)
            && let Some((hash, yaml, setup)) = updates.approved_repo.clone()
        {
            let branch = updates
                .processed
                .as_ref()
                .map(|p| p.branch.clone())
                .filter(|b| !b.is_empty())
                .unwrap_or_else(|| "main".into());
            self.repo_setup = custom::RepoSetup::Approved {
                read: crate::github::RulesRead {
                    branch,
                    yaml: Some(yaml),
                    blob: None,
                },
                setup,
                hash,
            };
        }
        self.updates.take_in(updates, begun);
        let followed = matches!(self.first, first::First::Elsewhere(_));
        self.look_for_run();
        // The other window's run ended just now, perhaps with pages saved after these were read.
        if followed && !matches!(self.first, first::First::Elsewhere(_)) {
            self.refresh();
        }
    }

    /// Changes something beside the pages, off the interface thread. What it returns, or why it was refused, is told at
    /// a later poll.
    fn change_beside(&mut self, change: impl FnOnce(&Store) -> Result<Option<String>, Refusal> + Send + 'static) {
        if let Some(writer) = self.writer() {
            writer.keep(change);
        }
    }

    fn writer(&mut self) -> Option<&mut Writer> {
        let store = self.store.as_ref()?;
        Some(
            self.writer
                .get_or_insert_with(|| Writer::new(store.clone())),
        )
    }

    pub fn page(&self, id: PageId) -> Option<&Page> {
        self.pages.iter().find(|p| p.id == id)
    }

    /// The page a link named `name` opens.
    pub fn find(&self, name: &str) -> Option<&Page> {
        titled(&self.pages, name)
    }

    /// Starts a change. The draft in `slot` goes with it, if it is saved.
    pub fn start(&mut self, ask: Ask, slot: Slot) {
        match self.writer() {
            Some(writer) => writer.change(ask, slot),
            None => {
                let after = ask.check(&self.pages).map(|after| self.show(after));
                self.landed = Some(after);
            }
        }
    }

    /// Adds a page to a wiki in memory, at once.
    fn keep(&mut self, page: Page) -> Result<(), Refusal> {
        let after = Ask::Create(Box::new(page)).check(&self.pages)?;
        self.show(after);
        Ok(())
    }

    /// Writes `draft` to its place on disk. A wiki in memory keeps none.
    pub fn write_draft(&mut self, slot: Slot, draft: Draft) {
        if let Some(writer) = self.writer() {
            writer.write_draft(slot, draft);
        }
    }

    /// The edit was thrown away: so is its draft.
    pub fn drop_draft(&mut self, slot: Slot) {
        if let Some(writer) = self.writer() {
            writer.drop_draft(slot);
        }
    }

    /// Something was started that [`Wiki::landed`] hasn't told of yet.
    pub fn busy(&self) -> bool {
        self.landed.is_some() || self.writer.as_ref().is_some_and(Writer::busy)
    }

    /// The next thing that is done, in the order they were started; with `wait`, once it is. `None` when nothing is
    /// done yet, or nothing was started.
    pub fn landed(&mut self, wait: bool) -> Option<Landed> {
        if let Some(result) = self.landed.take() {
            return Some(Landed::Change(result));
        }
        Some(match self.writer.as_mut()?.next(wait)? {
            Done::Change(result, look) => {
                self.take_in(look);
                // The page as this window saved it, also when it can't be read back or another one just changed it:
                // what is typed next goes on from there, and is refused if there is something newer.
                Landed::Change(result.map(|after| self.show(after)))
            }
            Done::Draft(result) => Landed::Draft(result),
            Done::Looked(look) => {
                self.take_in(look);
                Landed::Other
            }
            Done::Kept(result, look) => {
                self.take_in(look);
                self.updates.work.said.extend(result.transpose());
                Landed::Other
            }
            Done::Dropped => Landed::Other,
            Done::Stopped => {
                // The next job starts another. What the last one did is only on disk.
                self.writer = None;
                self.reload();
                Landed::Stopped
            }
        })
    }

    /// Makes the disk slow for what is started next, until what this returns is dropped.
    #[cfg(test)]
    pub(crate) fn stall(&mut self) -> std::sync::mpsc::Sender<()> {
        self.writer().expect("a wiki on disk").stall()
    }

    fn show(&mut self, after: After) {
        match after {
            After::Gone(id) => self.pages.retain(|p| p.id != id),
            After::Page(page) => match self.pages.iter_mut().find(|p| p.id == page.id) {
                Some(old) => *old = *page,
                None => self.pages.push(*page),
            },
        }
    }

    /// The drafts no window has open, newest first. Holding one keeps other windows off it.
    pub fn loose_drafts(&mut self) -> Vec<(DraftFile, Draft)> {
        let Some(store) = &self.store else {
            return Vec::new();
        };
        let (drafts, trouble) = store.loose_drafts();
        self.trouble.add_drafts(trouble);
        drafts
    }
}

/// Unix seconds.
pub fn now() -> u64 {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    #[cfg(test)]
    let now = now + LATER.load(std::sync::atomic::Ordering::Relaxed);
    now
}

/// Seconds that a test moved the clock on. It is the whole process's, so only for a test that has one of its own.
#[cfg(test)]
pub(crate) static LATER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// `page` with `change` made, unless it is gone, past revision `base` or doesn't take it.
fn changed(page: Option<Page>, base: u32, change: impl FnOnce(&mut Page) -> bool) -> Result<Page, Refusal> {
    let mut page = page.ok_or(Refusal::Deleted)?;
    if page.current().id != base || !change(&mut page) {
        return Err(Refusal::Changed);
    }
    Ok(page)
}

fn titled<'a>(pages: &'a [Page], name: &str) -> Option<&'a Page> {
    let name = link_name(name);
    pages.iter().find(|p| link_name(p.title()) == name)
}

/// Links find a page by its title, so no two pages may share one.
fn title_free(pages: &[Page], page: &Page) -> Result<(), Refusal> {
    match title_holder(pages, page.id, page.title()) {
        Some(other) => Err(Refusal::TitleTaken(other.title().to_owned())),
        None => Ok(()),
    }
}

/// The page besides `id` that has `title`.
fn title_holder<'a>(pages: &'a [Page], id: PageId, title: &str) -> Option<&'a Page> {
    let name = link_name(title);
    pages
        .iter()
        .find(|p| p.id != id && link_name(p.title()) == name)
}

#[cfg(test)]
mod tests;
