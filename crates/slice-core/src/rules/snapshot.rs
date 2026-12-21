//! What is known about one pull request at its head: plain data the caller fills from its own GitHub reads.
//!
//! Slice fills it from the inbox, the merge App from its poller. The model never reads anything else, so the same
//! snapshot gives the same verdict on either side.

use super::doors::DoorKind;
use serde::{Deserialize, Serialize};

/// One pull request at one head commit.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Snapshot {
    /// GitHub login of the pull request's author.
    pub author: String,
    /// The base branch name (`main`).
    pub base: String,
    /// The head branch name alone (`headRefName`), without a fork's `owner:`.
    pub head_ref: String,
    /// The head commit id. Approvals, statuses and checks count only when their commit is this one. Empty: not known
    /// yet, and then nothing is on the head.
    pub head: String,
    /// When this head arrived on the pull request, in Unix seconds: the later of the times GitHub sets (the head
    /// commit's earliest check suite, the newest force push onto it) and, where known, when the merge App first saw
    /// this head on this pull request (a fast-forward to a commit pushed earlier elsewhere sets no GitHub time).
    /// Slice takes the App's time from its [`super::app_report`]. Never the author-controlled commit date. A plain
    /// comment speaks for the head only if it was last edited later, and, when it names commits, names the head.
    /// `None`: not known.
    pub head_since: Option<i64>,
    /// Open, draft, merged or closed.
    pub state: PrState,
    /// Opened from a fork (`isCrossRepository`).
    pub fork: bool,
    /// The pull request's description, as written.
    pub body: String,
    /// Label names, as GitHub returns them.
    pub labels: Vec<String>,
    /// Changed files at this head, noise included (size counts leave lock files out). `None`: not read yet, or the list is
    /// incomplete: GitHub lists at most 3,000 files, and a caller that got that many passes `None`.
    pub files: Option<Vec<Changed>>,
    /// The pull request changes more files than GitHub lists (past 3,000), so `files` stays `None` for good: path
    /// conditions are Blocked rather than waiting, and Jev can't read the change. Ignored while `files` is `Some`.
    pub too_many_files: bool,
    /// The old paths of files renamed at this head. Path conditions count them as touched too.
    pub moved_from: Vec<String>,
    /// GitHub's mergeability for this head.
    pub mergeable: Mergeable,
    /// GitHub's review decision. `None`: the repository requires no review.
    pub review_decision: Option<ReviewDecision>,
    /// Every submitted review, oldest first.
    pub reviews: Vec<Review>,
    /// Unresolved review threads. `None`: not read yet.
    pub unresolved_threads: Option<usize>,
    /// Check runs and commit statuses, oldest first. Ones on other commits may be included: the model compares
    /// each one's commit with [`Snapshot::head`].
    pub checks: Vec<CommitCheck>,
    /// Issue comments on the pull request, in any order. Review bodies are on [`Review`].
    pub comments: Vec<Comment>,
    /// The person looking, in Slice. `None` in the merge App.
    pub viewer: Option<Viewer>,
    /// Chapter doors a local guide assessed for this head, in chapter order. Automations only. `None`: no guide for
    /// this head yet.
    pub assessed: Option<Vec<Option<DoorKind>>>,
    /// Jev results for this head, one per statement a rule asks about.
    pub jev: Vec<JevResult>,
}

/// One changed file with its line counts, as counted for size and risk.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Changed {
    /// The path in the head commit.
    pub path: String,
    /// Lines added.
    pub added: usize,
    /// Lines removed.
    pub removed: usize,
}

/// A pull request's state.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum PrState {
    /// Open and ready for review.
    #[default]
    Open,
    /// Open as a draft.
    Draft,
    /// Merged.
    Merged,
    /// Closed without merging.
    Closed,
}

/// GitHub's `mergeStateStatus`, with `HAS_HOOKS` folded into Clean and `mergeable: CONFLICTING` into Dirty.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Mergeable {
    /// Mergeable, every requirement met.
    Clean,
    /// Mergeable, but a check that isn't required failed.
    Unstable,
    /// Branch protection isn't satisfied.
    Blocked,
    /// Behind the base branch.
    Behind,
    /// Conflicts with the base branch.
    Dirty,
    /// A draft: GitHub won't merge it.
    Draft,
    /// GitHub is still working it out.
    #[default]
    Unknown,
}

/// GitHub's `reviewDecision`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ReviewDecision {
    /// Enough approvals, no change requests.
    Approved,
    /// A reviewer requested changes.
    ChangesRequested,
    /// More approvals are needed.
    ReviewRequired,
}

/// One submitted review.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Review {
    /// The reviewer's GitHub login.
    pub author: String,
    /// What the review said.
    pub state: ReviewState,
    /// The commit the review was made on. Empty when GitHub no longer knows it (force-pushed away): such an
    /// approval still counts in Ask me rules, as on GitHub, and never in automatic rules.
    pub commit: String,
    /// The review's own text. Empty when there is none.
    pub body: String,
    /// The reviewer has write access, so GitHub counts their approval toward branch protection.
    pub can_write: bool,
    /// When it was submitted, in Unix seconds, as GitHub set it.
    pub submitted_at: i64,
}

/// A review's state.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ReviewState {
    /// Approved.
    Approved,
    /// Requested changes.
    ChangesRequested,
    /// Commented only: changes nothing.
    Commented,
    /// An approval or change request that was dismissed.
    Dismissed,
}

/// One check run or commit status.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommitCheck {
    /// A check run's name (`ci / test`) or a status's context (`Slice / door`).
    pub name: String,
    /// A check run or a commit status.
    pub kind: CheckKind,
    /// Its result.
    pub state: CheckState,
    /// Branch protection requires it.
    pub required: bool,
    /// The commit it was reported on.
    pub commit: String,
    /// Who posted it: a commit status's creator, or the GitHub App behind a check run as its bot login
    /// (`greptile-apps[bot]`, `maintainer: false`). `None` when not known.
    pub poster: Option<Poster>,
    /// A status's description (`One-way door`), or a check run's output title. Empty when there is none.
    pub description: String,
    /// A check run's output summary. Empty for statuses and when there is none.
    pub summary: String,
    /// When it last changed, in Unix seconds, as GitHub set it (a check run's completion or start, a status's update).
    pub updated_at: i64,
    /// Where a check run ran: its GitHub App and check suite, as `<app id>/<suite id>`. A re-run in the same suite
    /// replaces the earlier run; a same-named run from another suite or App is a separate result, and the worst
    /// result of a name counts. Empty for a commit status (the newest status per context counts, as on GitHub), and
    /// for a check run whose suite isn't known (all such runs of a name then count as one suite).
    pub suite: String,
}

/// Which GitHub API reported it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum CheckKind {
    /// A check run (the Checks API).
    Run,
    /// A commit status (the Statuses API).
    Status,
}

/// A check's result. Callers map GitHub's neutral and skipped to Passed, queued and in progress to Pending, and
/// failure, error, timed out, action required and startup failure to Failed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum CheckState {
    /// Passed, neutral or skipped.
    Passed,
    /// Queued or running.
    Pending,
    /// Failed in any way.
    Failed,
    /// Cancelled.
    Cancelled,
}

/// Who posted a commit status.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Poster {
    /// Their GitHub login.
    pub login: String,
    /// Has the maintain or admin role on the repository.
    pub maintainer: bool,
}

/// An issue comment on the pull request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Comment {
    /// The commenter's GitHub login.
    pub author: String,
    /// The comment's text.
    pub body: String,
    /// When GitHub created it, in Unix seconds.
    pub created_at: i64,
    /// When it was last edited, in Unix seconds; `created_at` if never. Bots edit one summary comment in place, so
    /// this is the time that says whether it speaks for the head.
    pub updated_at: i64,
}

/// The person looking at the pull request in Slice, and their own progress on it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Viewer {
    /// Their GitHub login.
    pub login: String,
    /// Changed files they haven't marked viewed. `None`: not known.
    pub unread_files: Option<usize>,
    /// Review comments they drafted but haven't published. `None`: not known.
    pub unpublished_comments: Option<usize>,
}

/// Jev's answer for one statement about this head's changed code.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct JevResult {
    /// The statement, exactly as the rule spells it.
    pub statement: String,
    /// Where scoring stands.
    pub state: JevState,
}

/// Jev's progress on one statement.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum JevState {
    /// Scoring hasn't finished.
    Pending,
    /// Jev can't score here; the text says why ("Jev isn't set up on the server").
    Unavailable(String),
    /// A changed file Jev can't read (a binary, no diff) that `jev.skip` doesn't leave out: the path. Blocks until
    /// someone acts.
    Unreadable(String),
    /// One score per chunk of changed code.
    Scored(Vec<ChunkScore>),
}

/// Jev's score for one chunk of changed code.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ChunkScore {
    /// Which code: `path:start-end` in the new file, as [`super::jev::Chunk::label`] gives it.
    pub chunk: String,
    /// From 0 to 1.
    pub score: f64,
}

impl Snapshot {
    /// Whether `commit` is the head. Never when either is empty: an unknown commit is on no head.
    pub(super) fn is_head(&self, commit: &str) -> bool {
        !self.head.is_empty() && commit == self.head
    }
}
