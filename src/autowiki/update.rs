//! Keeping a wiki current: noticing that the default branch moved, and one update at a time that brings the affected
//! pages up to it.
//!
//! The work runs on threads of its own, like [`first`](super::first), and saves each page as it goes. This module's
//! functions are what the screen and the inbox refresh call; [`Updates`] is what the screen draws. Nothing here
//! rebuilds a wiki or changes a person's text by itself.

mod land;
mod run;
mod schedule;
mod state;
#[cfg(test)]
mod tests;
mod work;

use super::first::run::Stops;
use super::first::{self, First};
use super::record::UpdateRecord;
use super::{Processed, RepoSetupState, Wiki, now as unix};
use crate::github::merged::{Head, Since};
use crate::state::State;
use crate::views::review::job::Blocked;
use run::{Go, Start};
use rune::Tx;
use slice_core::wiki::merged::Merged;
use slice_core::wiki::setup::{Limits, ManagedPages, Setup, Updates as When};
use slice_core::wiki::{Declined, NewPage, OpenQuestion, PageId};
pub use work::Work;

/// Where a repository's updates stand. Read from disk with the pages, and kept up by [`refreshed`] and [`poll`].
#[derive(Default)]
pub struct Updates {
    /// Newest first, the running one left out.
    pub past: Vec<(u32, UpdateRecord)>,
    pub running: Option<Box<Running>>,
    /// Another Slice window is running one.
    pub elsewhere: bool,
    /// The last commit the wiki was brought up to, and whether updates are paused. `None`: there is no wiki to keep.
    pub processed: Option<Processed>,
    pub settings: Settings,
    /// The effective setup in use (approved repo setup with limits clamped, else device setup).
    pub setup: Setup,
    /// This device's own `setup.yml`.
    pub device_setup: Setup,
    /// What merged since `processed`, as far as Slice has read it.
    pub waiting: Option<Merged>,
    /// When an automatic update may start, Unix seconds: "Updates in 8 min". `None`: nothing waits, or it needs a
    /// person.
    pub due: Option<u64>,
    /// Why no update can run as things are.
    pub blocked: Option<Block>,
    /// Pages AutoWiki offers to add, and the ones turned down.
    pub offers: Vec<NewPage>,
    /// Questions AutoWiki asked a person (waiting, answered and skipped).
    pub questions: Vec<OpenQuestion>,
    /// Stored approval/dismissal state for `.github/slice-wiki.yml` and repository name.
    pub repo_setup_state: RepoSetupState,
    pub work: Work,
}

impl Updates {
    /// `waiting` has everything up to the newest commit that Slice knows of.
    pub fn caught_up(&self) -> bool {
        self.waiting.is_some() && self.work.caught_up()
    }
}

#[cfg(test)]
impl Updates {
    /// Reads what merged from `merges` instead of a connected inbox.
    pub(crate) fn read_from(&mut self, merges: std::sync::Arc<dyn Merges>) {
        self.work.merges = Some(merges);
    }
}

/// An update at work.
pub struct Running {
    pub record: UpdateRecord,
    pub stage: Stage,
    /// The pages being changed now, each with what its job is doing.
    pub doing: Vec<(PageId, String)>,
    /// **Stop** was pressed; the jobs are ending.
    pub stopping: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stage {
    /// Making the clean copy and reading what merged.
    Gathering,
    Judging,
    Editing,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Block {
    /// The commit the wiki was brought up to isn't on the branch any more: offer **Rebuild**.
    Rewritten,
    /// The setup file needs fixing, or GitHub or the repository can't be read: why. Slice tries again.
    Trouble(String),
}

/// The part of the setup that updates go by.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Settings {
    pub when: When,
    pub managed: ManagedPages,
    pub limits: Limits,
}

impl Settings {
    pub fn of(setup: &Setup) -> Settings {
        Settings {
            when: setup.updates,
            managed: setup.managed_pages,
            limits: setup.limits,
        }
    }
}

/// How current one page is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Freshness {
    /// Nothing it cites changed since its baseline.
    Current,
    /// Files it cites changed since. `prs`: the merged PRs that did it, oldest first. `direct`: commits pushed without
    /// one did too.
    Behind { prs: Vec<u32>, direct: bool },
    /// The last update couldn't bring it up to date, or none can: why.
    Failed(String),
}

/// Reads what merged: the repository on GitHub, or a test's stand-in.
pub trait Merges: Send + Sync {
    fn merged_since(&self, branch: &str, from: &str, to: &str) -> Result<Since, String>;
}

impl Merges for crate::github::Repo {
    fn merged_since(&self, branch: &str, from: &str, to: &str) -> Result<Since, String> {
        crate::github::Repo::merged_since(self, branch, from, to)
    }
}

/// The connected inbox is the open repository's.
fn connected(s: &State) -> bool {
    #[cfg(test)]
    if s.autowiki.updates.work.merges.is_some() {
        return true;
    }
    let live = s.github.live.as_ref();
    live.is_some_and(|live| Some(&live.repo.location) == s.local.location())
}

/// The open repository has a wiki to keep current, so the connected inbox goes on refreshing on every page. Also while
/// updates are paused or manual: pages still say whether they are behind.
pub fn active(s: &State) -> bool {
    let wiki = &s.autowiki;
    let kept = wiki.updates.processed.is_some() || wiki.pages.iter().any(|p| p.baseline.is_some());
    wiki.store.is_some()
        && !wiki.pages.is_empty()
        && kept
        && !first_unfinished(wiki)
        && connected(s)
}

fn first_unfinished(wiki: &Wiki) -> bool {
    matches!(
        wiki.first,
        First::Writing(_) | First::Paused(_) | First::Elsewhere(_)
    )
}

/// The inbox was just read, and the default branch stands at `head`. `None`: GitHub didn't say.
pub fn refreshed(s: &mut State, head: Option<Head>, tx: &mut Tx) {
    if !active(s) {
        return;
    }
    let work = &mut s.autowiki.updates.work;
    if let Some(head) = head {
        work.head = Some(head);
    }
    work.dirty = true;
    if work.setup_trouble.is_some() {
        // A person may have fixed the file.
        s.autowiki.refresh();
    }
    tx.request_poll();
}

/// From `state::poll`. True when something changed on screen.
pub fn poll(s: &mut State, now: f64, tx: &mut Tx) -> bool {
    work::poll(s, now, tx)
}

/// Why **Update now** can't start one: no tool, another at work, a first wiki unfinished, no connected inbox. `None`:
/// it can.
pub fn cannot_start(s: &State) -> Option<String> {
    let rewritten = "The branch's history was rewritten. Rebuild the wiki to go on.";
    cannot_rebuild(s).or_else(|| {
        let updates = &s.autowiki.updates;
        if updates.processed.is_none() {
            return Some(
                "Slice doesn't know which commit this wiki is at. Rebuild it to go on.".into(),
            );
        }
        updates.work.rewritten.then(|| rewritten.into())
    })
}

/// Why **Rebuild** can't start: what stops every kind of run.
pub fn cannot_rebuild(s: &State) -> Option<String> {
    let wiki = &s.autowiki;
    let why = if wiki.store.is_none() || wiki.pages.is_empty() {
        "There is no wiki to update."
    } else if wiki.updates.running.is_some() {
        "The wiki is being updated."
    } else if wiki.updates.elsewhere {
        "Another Slice window is updating this wiki."
    } else if first_unfinished(wiki) {
        "The wiki isn't finished yet."
    } else if !connected(s) {
        "Connect the GitHub inbox of this repository first."
    } else if let Some(why) = &wiki.updates.work.setup_trouble {
        return Some(why.clone());
    } else {
        return no_tool(s);
    };
    Some(why.into())
}

/// Why no coding tool can run here.
fn no_tool(s: &State) -> Option<String> {
    Some(match first::runner(s).err()? {
        Blocked::Checking => "Slice is checking which coding tools are signed in.".into(),
        Blocked::NotConnected => "Connect Claude or Codex in Settings first.".into(),
        Blocked::HostSignedOut { host, harness } => {
            format!("{} isn't signed in on {}.", harness.name(), host.as_str())
        }
    })
}

/// **Update now** and **Try again**: one update for everything since each page's baseline, whatever the schedule and
/// the limits per day say.
pub fn now(s: &mut State, tx: &mut Tx) {
    if cannot_start(s).is_none() {
        work::start(s, Go::New(Start::Asked), tx);
    }
}

/// **Update 12 pages**: goes on with the newest update, which waits because it is over the limit of pages.
pub fn go_on(s: &mut State, tx: &mut Tx) {
    let updates = &s.autowiki.updates;
    let waits = updates.past.first().filter(|(_, r)| r.waits.is_some());
    if let (Some((n, _)), None) = (waits, cannot_start(s)) {
        // A run that was begun after it keeps it from going on: a new one does the same work.
        let go = match *n == updates.work.newest {
            true => Go::On { n: *n, asked: true },
            false => Go::New(Start::Asked),
        };
        work::start(s, go, tx);
    }
}

/// **Rebuild**, after a person confirmed it: writes every page again from the newest commit. Pages a person edited get
/// proposals. One that was stopped or interrupted goes on where it was, and only this does that.
pub fn rebuild(s: &mut State, tx: &mut Tx) {
    if cannot_rebuild(s).is_some() {
        return;
    }
    let updates = &s.autowiki.updates;
    let go = match schedule::unfinished_rebuild(&updates.past, updates.work.newest) {
        Some(n) => Go::On { n, asked: true },
        None => Go::Rebuild,
    };
    work::start(s, go, tx);
}

/// Stops the running update. Pages that are done stay.
pub fn stop(s: &mut State) {
    let updates = &mut s.autowiki.updates;
    if let (Some(running), Some(run)) = (&mut updates.running, updates.work.run()) {
        running.stopping = true;
        run.halt(run::STOPPED.into());
    }
}

/// Pauses or resumes automatic updates of this wiki.
pub fn pause(s: &mut State, paused: bool, tx: &mut Tx) {
    if let Some(processed) = &mut s.autowiki.updates.processed {
        processed.paused = paused;
        s.autowiki
            .change_beside(move |store| store.pause(paused).map(|()| None));
        s.autowiki.updates.work.dirty = true;
        tx.request_poll();
    }
}

/// Saves the device's update settings into `setup.yml` and recomputes effective settings.
/// What can't be saved is toasted, and the old ones show again.
pub fn set(s: &mut State, settings: Settings, tx: &mut Tx) {
    let device = &mut s.autowiki.updates.device_setup;
    device.updates = settings.when;
    device.managed_pages = settings.managed;
    device.limits = settings.limits;
    super::custom::recompute_effective(s);
    s.autowiki.change_beside(move |store| {
        store.change_setup(|setup| {
            setup.updates = settings.when;
            setup.managed_pages = settings.managed;
            setup.limits = settings.limits;
        })?;
        Ok(None)
    });
    s.autowiki.updates.work.dirty = true;
    tx.request_poll();
}

/// Adds the offered page `id` to the wiki. A toast says so once it is on disk, or why not.
pub fn accept_page(s: &mut State, id: PageId, tx: &mut Tx) {
    s.autowiki
        .change_beside(move |store| Ok(Some(format!("Added {}", store.accept_offer(id)?))));
    tx.request_poll();
}

/// Turns the offered page `id` down. A toast says so once it is on disk, or why not.
pub fn decline_page(s: &mut State, id: PageId, why: Option<String>, tx: &mut Tx) {
    // As the editor signs a change.
    let unnamed = s.is_local() && s.settings.git_name.is_empty();
    let by = match unnamed {
        true => "Unknown".to_owned(),
        false => s.account.login.clone(),
    };
    let why = why.map(|why| why.trim().to_owned());
    let declined = Declined {
        why: why.filter(|why| !why.is_empty()),
        by,
        at: unix(),
    };
    s.autowiki.change_beside(move |store| {
        let title = store.decline_offer(id, declined)?;
        Ok(Some(format!("Rejected the page {title}")))
    });
    tx.request_poll();
}

/// Slice is quitting: ends the jobs of every open repository's update.
pub fn quit(s: &mut State) {
    work::quit(s);
}
