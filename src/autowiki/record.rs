//! One run that writes wiki pages, as it is kept in `updates/<n>.json`: what was asked for, how far each page got, what
//! the checks removed and what the AI jobs used. It is written after every page, so a restart finds what is missing.

use serde::{Deserialize, Serialize};
use slice_core::wiki::PageId;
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
    Done { removed: Vec<Removed> },
    Failed { why: String },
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
