//! One run that writes wiki pages, as it is kept in `updates/<n>.json`: what was asked for, how far each page got, what
//! the checks removed and what the AI jobs used. It is written after every page, so a restart finds what is missing.
//! A [`Record`] is a first wiki; an [`UpdateRecord`] is an update of the wiki there is.

use serde::{Deserialize, Serialize};
use slice_core::wiki::PageId;
use slice_core::wiki::judge::{Check, Judged, Why};
use slice_core::wiki::plan::{JobUse, Planned, Runner};
use slice_core::wiki::write::Removed;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Record {
    /// Unix seconds.
    pub started: u64,
    /// When the last page was settled. `None`: pages are still missing.
    pub finished: Option<u64>,
    pub runner: Runner,
    /// The default branch, and the commit the pages describe.
    pub branch: String,
    pub commit: String,
    /// In reading order.
    pub pages: Vec<PageRun>,
    pub jobs: Vec<JobUse>,
    /// Why it isn't going on, when Slice stopped it: a usage limit, a sign-out. `None` when the person did.
    pub stopped: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PageRun {
    /// The page's own id, chosen before it is written, so writing it again never makes a second one.
    pub id: PageId,
    pub order: u32,
    pub plan: Planned,
    pub state: PageState,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PageState {
    Waiting,
    /// Saved. `removed`: what the checks took out of it.
    Done {
        removed: Vec<Removed>,
    },
    Failed {
        why: String,
    },
}

impl Record {
    pub fn done(&self) -> usize {
        self.pages
            .iter()
            .filter(|p| matches!(p.state, PageState::Done { .. }))
            .count()
    }

    /// Some page isn't written.
    pub fn unfinished(&self) -> bool {
        self.done() < self.pages.len()
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateRecord {
    /// Unix seconds. Written before the first AI job, so an attempt counts towards the day's limit however it ends.
    pub started: u64,
    /// When every page had its result. `None`: it was interrupted, or waits for a person.
    pub finished: Option<u64>,
    /// A person asked for it, so it doesn't count towards the day's limit.
    pub asked: bool,
    /// A person had every page written again.
    pub rebuild: bool,
    pub runner: Runner,
    pub branch: String,
    /// From the oldest baseline, to the commit the pages describe now.
    pub from: String,
    pub commit: String,
    /// The merged PRs it covers, oldest first: number and title.
    pub prs: Vec<(u32, String)>,
    /// Commits pushed without a PR.
    pub direct: usize,
    /// Every page that was looked at, in the list's order. Pages nothing affected aren't here.
    pub pages: Vec<PageUpdate>,
    /// Pages it offers to add: their titles, why, and how writing them went.
    pub created: Vec<Created>,
    pub jobs: Vec<JobUse>,
    /// Why it isn't going on, when Slice stopped it: a usage limit, a sign-out.
    pub stopped: Option<String>,
    /// More pages need changing than the limit allows: nothing was edited, and this is what to go on with.
    pub waits: Option<Judged>,
}

/// What an update did about one page.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PageUpdate {
    pub id: PageId,
    /// As it was then.
    pub title: String,
    pub listed: Vec<Why>,
    pub check: Check,
    /// One plain sentence: why it needs the change, or why it doesn't.
    pub reason: String,
    pub outcome: Outcome,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    /// Its jobs haven't ended.
    Waiting,
    /// Right as it is.
    Unchanged,
    /// Saved as revision `revision`. `removed`: what the checks took out.
    Saved {
        revision: u32,
        removed: Vec<Removed>,
    },
    /// A proposal waits for a person, or did.
    Proposed { removed: Vec<Removed> },
    /// A person turned the same change down before, and the code it rests on is the same.
    TurnedDown,
    /// It keeps its old baseline, and the next update covers it again.
    Failed { why: String },
}

/// A page an update offers to add.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Created {
    /// The offer's, and the page's once accepted.
    pub id: PageId,
    pub title: String,
    pub reason: String,
    pub outcome: Outcome,
}

impl UpdateRecord {
    /// How many pages came out as `is`.
    pub fn count(&self, is: impl Fn(&Outcome) -> bool) -> usize {
        let pages = self.pages.iter().map(|p| &p.outcome);
        pages
            .chain(self.created.iter().map(|c| &c.outcome))
            .filter(|outcome| is(outcome))
            .count()
    }
}
