//! A repository's wiki as this window holds it: its pages, and where they are saved.
//!
//! A real repository's wiki is a folder ([`Store`]); [`Wiki::reload`] reads it and every change writes it before the
//! window shows it. The demo workspace's, and any repository's when Slice has no config folder, lives in memory.
//!
//! Every change names the revision it was made on. When another window saved a newer one, or deleted the page, the
//! change is refused and the pages are read again, so the window shows what is there now.

mod store;

use slice_core::wiki::{Page, PageId, link_name};
use std::time::{SystemTime, UNIX_EPOCH};

pub use store::{Draft, DraftFile, Refusal, Store, Trouble, new_id, reason};

pub struct Wiki {
    /// In no particular order.
    pub pages: Vec<Page>,
    store: Option<Store>,
    trouble: Trouble,
}

impl Wiki {
    /// Pages that are never written anywhere.
    pub fn in_memory(pages: Vec<Page>) -> Wiki {
        Wiki {
            pages,
            store: None,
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

    /// Reads the pages again. One that can't be read now stays as last seen, and so does a wiki in memory.
    pub fn reload(&mut self) {
        let Some(store) = &self.store else { return };
        let (pages, trouble) = store.load(std::mem::take(&mut self.pages));
        self.pages = pages;
        self.trouble.follow(trouble);
    }

    pub fn page(&self, id: PageId) -> Option<&Page> {
        self.pages.iter().find(|p| p.id == id)
    }

    /// The page a link named `name` opens.
    pub fn find(&self, name: &str) -> Option<&Page> {
        titled(&self.pages, name)
    }

    /// Adds `page`.
    pub fn create(&mut self, page: Page) -> Result<(), Refusal> {
        let saved = match &self.store {
            Some(store) => store.create(&page),
            None => title_free(&self.pages, &page),
        };
        self.settle(saved)?;
        self.pages.push(page);
        Ok(())
    }

    /// Changes page `id`, last seen at revision `base`.
    pub fn change(
        &mut self,
        id: PageId,
        base: u32,
        change: impl FnOnce(&mut Page),
    ) -> Result<(), Refusal> {
        let changed = match &self.store {
            Some(store) => store.change(id, base, change),
            None => changed(self.page(id).cloned(), base, change)
                .and_then(|page| title_free(&self.pages, &page).map(|()| page)),
        };
        let page = self.settle(changed)?;
        match self.pages.iter_mut().find(|p| p.id == id) {
            Some(old) => *old = page,
            None => self.pages.push(page),
        }
        Ok(())
    }

    /// Deletes page `id`, last seen at revision `base`, with its history.
    pub fn delete(&mut self, id: PageId, base: u32) -> Result<(), Refusal> {
        let deleted = match &self.store {
            Some(store) => store.delete(id, base),
            None => changed(self.page(id).cloned(), base, |_| ()).map(|_| ()),
        };
        self.settle(deleted)?;
        self.pages.retain(|p| p.id != id);
        Ok(())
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

    /// A refused change means the window is behind: read what is there now.
    fn settle<T>(&mut self, result: Result<T, Refusal>) -> Result<T, Refusal> {
        if result.is_err() {
            self.reload();
        }
        result
    }
}

/// Unix seconds.
pub fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// `page` with `change` made, unless it is gone or past revision `base`.
fn changed(page: Option<Page>, base: u32, change: impl FnOnce(&mut Page)) -> Result<Page, Refusal> {
    let mut page = page.ok_or(Refusal::Deleted)?;
    if page.current().id != base {
        return Err(Refusal::Changed);
    }
    change(&mut page);
    Ok(page)
}

fn titled<'a>(pages: &'a [Page], name: &str) -> Option<&'a Page> {
    let name = link_name(name);
    pages.iter().find(|p| link_name(p.title()) == name)
}

/// Links find a page by its title, so no two pages may share one.
fn title_free(pages: &[Page], page: &Page) -> Result<(), Refusal> {
    match pages
        .iter()
        .find(|p| p.id != page.id && link_name(p.title()) == link_name(page.title()))
    {
        Some(other) => Err(Refusal::TitleTaken(other.title().to_owned())),
        None => Ok(()),
    }
}

#[cfg(test)]
mod tests;
