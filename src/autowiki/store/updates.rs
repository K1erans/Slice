//! What updates keep beside the pages: their runs, and the pages they offer to add.
//!
//! An update's `updates/<n>.json` has a version of its own, 2, where a first wiki's has 1. So each reads only its own
//! kind, and a Slice from before updates takes one for a newer Slice's file and leaves it alone.

use super::runs::run_files;
use super::{Found, Refusal, RunFile, Store, failed, read, read_up_to, write, write_as};
use crate::autowiki::record::{Outcome, Record, UpdateRecord};
use crate::autowiki::update::Settings;
use crate::autowiki::{Processed, RepoSetupState, title_free};
use serde::{Deserialize, Serialize};
use slice_core::wiki::judge::{Judged, PlannedPage};
use slice_core::wiki::setup::{self, Setup};
use slice_core::wiki::{Declined, NewPage, OpenQuestion, Page, PageId};
use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};

const UPDATE_VERSION: u32 = 2;
/// How the file of an update starts.
const START: &[u8] = br#"{"version":2,"#;
/// The newest updates that are read. Older ones stay on disk.
const KEPT: usize = 100;

/// An update as its file holds it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Attempt {
    #[serde(flatten)]
    pub record: UpdateRecord,
    /// What the judge said, while pages are still to be done: going on needs no second judging.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan: Option<Judged>,
    /// When Slice took it up again by itself after an interruption, Unix seconds. Each counts towards the day's limit.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub again: Vec<u64>,
    /// Each page as the judge got it: its newest revision, and the commit it was compared from. The answer says nothing
    /// about a later text, nor about what merged before that commit.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub judged: BTreeMap<PageId, (u32, String)>,
    /// New pages that an earlier update planned and didn't get to offer, until they are part of `plan`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub owed: Vec<PlannedPage>,
}

impl Attempt {
    /// When Slice started work on it without being asked.
    pub fn unasked(&self) -> impl Iterator<Item = u64> {
        let first = (!self.record.asked).then_some(self.record.started);
        first.into_iter().chain(self.again.iter().copied())
    }

    /// The new pages it leaves to the next update. A page keeps its baseline when it isn't done, but nothing leads the
    /// judge to one of these again: the pages there are may all be past the merge it came from.
    pub fn leaves(&self) -> Vec<PlannedPage> {
        let plan = self.plan.as_ref().or(self.record.waits.as_ref());
        let planned = plan.into_iter().flat_map(|plan| &plan.create);
        let undone = planned.zip(&self.record.created).filter(|(_, created)| {
            matches!(created.outcome, Outcome::Waiting | Outcome::Failed { .. })
        });
        let undone = undone.map(|(new, _)| new);
        self.owed.iter().chain(undone).cloned().collect()
    }
}

/// Everything about updates that is on disk.
#[derive(Default)]
pub struct Saved {
    /// Newest first.
    pub past: Vec<(u32, UpdateRecord)>,
    /// When Slice started one without being asked, in any order.
    pub unasked: Vec<u64>,
    /// The update someone works on right now, this window included.
    pub held: Option<u32>,
    /// The highest number a run has had.
    pub newest: u32,
    pub processed: Option<Processed>,
    pub settings: Settings,
    /// The effective setup (approved repo setup with limits clamped, else device setup).
    pub setup: Setup,
    /// This device's own `setup.yml`.
    pub device_setup: Setup,
    /// Why the setup file can't be used.
    pub setup_trouble: Option<String>,
    pub offers: Vec<NewPage>,
    /// Questions AutoWiki asked a person (waiting, answered and skipped).
    pub questions: Vec<OpenQuestion>,
    /// Stored approval/dismissal state for `.github/slice-wiki.yml` and repository name.
    pub repo_setup_state: RepoSetupState,
    /// Approved copy of `.github/slice-wiki.yml` (`(hash, yaml, setup)`), if intact on disk.
    pub approved_repo: Option<(String, String, Setup)>,
}

/// Whether the run at `path` is an update.
pub(super) fn is_update(path: &Path) -> bool {
    let mut start = [0; START.len()];
    File::open(path).is_ok_and(|mut file| file.read_exact(&mut start).is_ok() && start == START)
}

impl RunFile {
    pub fn write_update(&self, attempt: &Attempt) -> Result<(), Refusal> {
        write_as(&self.path, UPDATE_VERSION, attempt).map_err(|e| failed(&e))
    }
}

impl Store {
    pub fn saved(&self) -> Saved {
        let newest = self.newest_run().unwrap_or(0);
        // Looked at first: an update nobody holds isn't being changed.
        let held = self.held_run(newest);
        let setup = self.setup();
        let repo_setup_state = self.repo_setup_state();
        let approved_repo = self.approved_repo_setup_full();
        let (device_setup, effective_setup, setup_trouble) = match setup {
            Ok(device) => {
                let eff = setup::effective(&device, approved_repo.as_ref().map(|(_, _, s)| s));
                (device, eff, None)
            }
            Err(why) => (Setup::default(), Setup::default(), Some(why)),
        };
        let mut saved = Saved {
            newest,
            processed: self.processed(),
            settings: Settings::of(&effective_setup),
            setup: effective_setup,
            device_setup,
            setup_trouble,
            offers: self.offers(),
            questions: self.questions(),
            repo_setup_state,
            approved_repo,
            ..Saved::default()
        };
        let files = run_files(&self.dir).into_iter().rev();
        for (n, path) in files.filter(|(_, path)| is_update(path)).take(KEPT) {
            let found = match read_update(&path) {
                Found::Damaged => self.set_aside(&path, read_update).unwrap_or(Found::Nothing),
                found => found,
            };
            if let Found::Good(attempt) = found {
                if held && n == newest {
                    saved.held = Some(n);
                }
                saved.unasked.extend(attempt.unasked());
                saved.past.push((n, attempt.record));
            }
        }
        saved
    }

    /// The newest update, whoever works on it.
    pub fn last_update(&self) -> Option<Attempt> {
        let files = run_files(&self.dir).into_iter().rev();
        let (_, path) = { files }.find(|(_, path)| is_update(path))?;
        match read_update(&path) {
            Found::Good(attempt) => Some(attempt),
            _ => None,
        }
    }

    /// Stores a new update, held by this window. `None`: another window started a run after run `last`, or works on
    /// that one.
    pub fn start_update(
        &self,
        attempt: &Attempt,
        last: u32,
    ) -> Result<Option<(u32, RunFile)>, Refusal> {
        let _lock = self.lock()?;
        if self.newest_run()? != last || self.held_run(last) {
            return Ok(None);
        }
        let (n, file) = self.run_after(last)?;
        file.write_update(attempt)?;
        self.supersede(last);
        Ok(Some((n, file)))
    }

    /// Ends run `n`, if it is an update that isn't over: the new one looks at everything it left. Only the newest
    /// update is ever gone on with, so one that can't be written stays as it is.
    fn supersede(&self, n: u32) {
        let Ok(Some(file)) = self.hold_run(n) else {
            return;
        };
        if let Found::Good(mut old) = read_update(&file.path)
            && old.record.finished.is_none()
        {
            let over = || "A newer update took over.".to_owned();
            old.record.stopped.get_or_insert_with(over);
            old.record.waits = None;
            old.plan = None;
            let _ = file.write_update(&old);
        }
    }

    /// Holds update `n` to go on with it, and reads it again. `None`: another window has it, or it isn't the newest
    /// run any more.
    pub fn claim_update(&self, n: u32) -> Result<Option<(RunFile, Attempt)>, Refusal> {
        let _lock = self.lock()?;
        if self.newest_run()? != n {
            return Ok(None);
        }
        let Some(file) = self.hold_run(n)? else {
            return Ok(None);
        };
        match read_update(&file.path) {
            Found::Good(attempt) => Ok(Some((file, attempt))),
            Found::Nothing | Found::Damaged => Ok(None),
            Found::Newer => Err(Refusal::Newer),
            Found::Unread(e) => Err(failed(&e)),
        }
    }

    /// How far the wiki has read the default branch. When `wiki.json` is lost, the newest run that ended says so. A
    /// damaged one may have said that updates are paused, so they are, until a person resumes them.
    pub fn processed(&self) -> Option<Processed> {
        let path = self.processed_path();
        match read(&path) {
            Found::Good(processed) => Some(processed),
            Found::Nothing => self.last_brought_to(false),
            Found::Newer | Found::Unread(_) => None,
            Found::Damaged => match self.set_aside(&path, read) {
                Ok(Found::Good(processed)) => Some(processed),
                Ok(_) => None,
                Err(_) => {
                    let processed = self.last_brought_to(true)?;
                    let _ = write(&path, &processed);
                    Some(processed)
                }
            },
        }
    }

    fn last_brought_to(&self, paused: bool) -> Option<Processed> {
        let files = run_files(&self.dir).into_iter().rev();
        let (branch, commit) = files
            .filter_map(|(_, path)| match is_update(&path) {
                true => match read_update(&path) {
                    Found::Good(Attempt { record, .. }) if record.finished.is_some() => {
                        Some((record.branch, record.commit))
                    }
                    _ => None,
                },
                false => match read::<Record>(&path) {
                    Found::Good(record) if !record.unfinished() && !record.pages.is_empty() => {
                        Some((record.branch, record.commit))
                    }
                    _ => None,
                },
            })
            .next()?;
        Some(Processed {
            branch,
            commit,
            paused,
        })
    }

    fn offer_path(&self, id: PageId) -> PathBuf {
        self.dir.join("offers").join(format!("{id}.json"))
    }

    fn offer(&self, id: PageId) -> Result<Option<NewPage>, Refusal> {
        match read_offer(&self.offer_path(id), id) {
            Found::Good(offer) => Ok(Some(offer)),
            Found::Nothing => Ok(None),
            Found::Newer => Err(Refusal::Newer),
            Found::Damaged => Err(Refusal::Failed("the page's file is damaged".into())),
            Found::Unread(e) => Err(failed(&e)),
        }
    }

    /// The pages offered and turned down, by group and title. One whose page is in the wiki was accepted.
    pub fn offers(&self) -> Vec<NewPage> {
        let mut offers: Vec<NewPage> = self
            .files("offers")
            .unwrap_or_default()
            .into_iter()
            .filter(|(id, _)| !self.has_page(*id))
            .filter_map(|(id, path)| {
                let found = match read_offer(&path, id) {
                    Found::Damaged => self.set_aside(&path, |path| read_offer(path, id)).ok()?,
                    found => found,
                };
                match found {
                    Found::Good(offer) => Some(offer),
                    _ => None,
                }
            })
            .collect();
        offers
            .sort_by(|a, b| (&a.page.group, a.page.title()).cmp(&(&b.page.group, b.page.title())));
        offers
    }

    /// Offers a page, in place of `before`. False, and nothing is written, when a person has settled that one since.
    pub fn offer_page(&self, offer: &NewPage, before: Option<&NewPage>) -> Result<bool, Refusal> {
        let _lock = self.lock()?;
        if self.has_page(offer.id) || self.offer(offer.id)?.as_ref() != before {
            return Ok(false);
        }
        self.write_offer(offer)?;
        Ok(true)
    }

    /// Adds the offered page `id` to the wiki, last in its group. Its title.
    pub fn accept_offer(&self, id: PageId) -> Result<String, Refusal> {
        let _lock = self.lock()?;
        let title = if self.has_page(id) {
            self.page_now(id)?.title().to_owned()
        } else {
            let offer = self.offer(id)?.ok_or(Refusal::Deleted)?;
            let title = offer.page.title().to_owned();
            let pages = self.readable_pages();
            title_free(&pages, &offer.page)?;
            let group = pages.iter().filter(|p| p.group == offer.page.group);
            let order = group.map(|p| p.order.saturating_add(1)).max().unwrap_or(0);
            self.write_page(&Page {
                order,
                ..offer.page
            })?;
            title
        };
        // One that stays is known by its page.
        let _ = fs::remove_file(self.offer_path(id));
        Ok(title)
    }

    /// Remembers that a person turned the offered page `id` down. Its title.
    pub fn decline_offer(&self, id: PageId, declined: Declined) -> Result<String, Refusal> {
        let _lock = self.lock()?;
        let offer = self.offer(id)?.filter(|_| !self.has_page(id));
        let offer = offer.ok_or(Refusal::Deleted)?;
        let title = offer.page.title().to_owned();
        self.write_offer(&NewPage {
            declined: Some(declined),
            ..offer
        })?;
        Ok(title)
    }

    fn write_offer(&self, offer: &NewPage) -> Result<(), Refusal> {
        write(&self.offer_path(offer.id), offer).map_err(|e| failed(&e))
    }
}

fn read_update(path: &Path) -> Found<Attempt> {
    read_up_to(path, UPDATE_VERSION)
}

fn read_offer(path: &Path, id: PageId) -> Found<NewPage> {
    match read::<NewPage>(path) {
        Found::Good(offer) if offer.page.check().is_err() => Found::Damaged,
        Found::Good(mut offer) => {
            offer.id = id;
            offer.page.id = id;
            Found::Good(offer)
        }
        found => found,
    }
}
