//! Review memory in the lifecycle: what the reviewer did on a real guide (ticks, where they
//! were, answers, comments with the text of their lines, the posted log, carry-over
//! decisions) is captured into the target's [`Memory`] and saved about a second after it
//! last changed, or at once when they leave the review. A guide that becomes Ready gets it
//! back ([`Memory::restore`]).
//!
//! One memory per target: a connected pull request's lives in its reviews record, keyed by
//! repository and number (the repository the session was opened on); local changes and a
//! branch get records of their own, keyed by repository, branch and what was diffed. A memory
//! that could not be read is never written over until the reviewer changes the review.
//!
//! Anchors are not kept beside the comments: [`Memory::capture`] reads them from
//! `Review::files`, the one patch a review is shown against for its whole life, so they are
//! the lines the comment was written on.
use std::collections::BTreeSet;
use std::path::PathBuf;

use rune::Tx;

use super::{Owned, Phase, location_of, unix_now};
use crate::github::Repo;
use crate::guide::memory::{Memory, Round, SavedComments};
use crate::guide::{
    Attempt, CarryDecision, GlobalComment, LineComment, PostedReview, Review, ReviewAction,
    ReviewTarget, SectionComment,
};
use crate::local::Location;
use crate::state::*;
use crate::views::pull_requests::memory_store::{self, MemoryKey};
use crate::views::review::frame::Stop;

/// Quiet this long after a change and the memory is written (like the PR reader's drafts).
const SAVE_AFTER: f64 = 1.0;
/// A write failed: tried again this long after, so the error isn't said every second.
const RETRY_AFTER: f64 = 5.0;

/// Whose memory: the same for every revision of one target.
#[derive(Clone, Debug)]
pub(super) enum Home {
    /// In the pull request's reviews record.
    PullRequest { repo: Repo, number: u32 },
    Local {
        location: Location,
        branch: String,
        branch_review: bool,
    },
}

impl PartialEq for Home {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (
                Self::PullRequest { repo: a, number: m },
                Self::PullRequest { repo: b, number: n },
            ) => m == n && memory_store::same_repo(a, b),
            (
                Self::Local {
                    location: a,
                    branch: b,
                    branch_review: r,
                },
                Self::Local {
                    location: x,
                    branch: y,
                    branch_review: z,
                },
            ) => a == x && b == y && r == z,
            _ => false,
        }
    }
}

/// The memory of the session's target, and when it was last written.
pub struct Remembered {
    pub(super) home: Home,
    pub(super) memory: Memory,
    /// What the review read like when it was last captured.
    saved: Option<Snap>,
    /// A change not written yet, and since when it has read like this.
    typed: Option<(Snap, f64)>,
    /// When the last write failed: `saved` stays as it was, so it is tried again.
    failed_at: Option<f64>,
    /// A sentence for the reviewer: the memory could not be read or written.
    error: Option<String>,
    /// The saved memory could not be read: nothing is written until the review changes, so
    /// a record this Slice can't read stays as it was.
    unread: bool,
    /// The card on show at the last poll (`None` before the first): leaving a card read it.
    last_stop: Option<Option<usize>>,
}

/// Everything about a review the memory keeps, cheap to compare every poll.
#[derive(Clone, PartialEq)]
struct Snap {
    reviewed: Vec<bool>,
    quiz: Vec<Option<usize>>,
    checks: std::collections::BTreeMap<usize, Vec<Option<usize>>>,
    attempts: std::collections::BTreeMap<usize, Vec<Vec<Attempt>>>,
    code_shown: BTreeSet<usize>,
    changed: BTreeSet<usize>,
    lines: Vec<LineComment>,
    sections: Vec<SectionComment>,
    globals: Vec<GlobalComment>,
    decisions: Vec<(u64, CarryDecision)>,
    posted: Vec<PostedReview>,
    place: Place,
}

/// Where the reader is: the chapter on show, its act, and every chapter they have opened.
#[derive(Clone, PartialEq)]
struct Place {
    stop: Option<usize>,
    act: usize,
    visited: Vec<bool>,
}

pub(super) fn home_of(s: &State, target: &ReviewTarget, subject: &Owned) -> Option<Home> {
    let local = |branch: &str, branch_review: bool| {
        Some(Home::Local {
            location: location_of(s, target)?,
            branch: branch.to_owned(),
            branch_review,
        })
    };
    match (target, subject) {
        // The repository the session was opened on (its memory is read then).
        (ReviewTarget::PullRequest(n), _) => {
            let opened = s.review_ui.real.as_ref().and_then(|x| x.memory.as_ref());
            match opened.map(|m| &m.home) {
                Some(home @ Home::PullRequest { number, .. }) if number == n => Some(home.clone()),
                _ => opening(s, target),
            }
        }
        (ReviewTarget::LocalChanges, Owned::LocalChanges { branch }) => local(branch, false),
        (ReviewTarget::Branch, Owned::Branch { branch, .. }) => local(branch, true),
        _ => None,
    }
}

/// A pull request's home when its session opens: the repository connected now.
pub(super) fn opening(s: &State, target: &ReviewTarget) -> Option<Home> {
    match target {
        ReviewTarget::PullRequest(number) => Some(Home::PullRequest {
            repo: s.github.live.as_ref()?.repo.clone(),
            number: *number,
        }),
        _ => None,
    }
}

/// Whether session `x` can be `home`'s (a pull request's, from [`opening`]): not when it
/// is a pull request's of another repository.
pub(super) fn same(x: &super::Session, home: Option<&Home>) -> bool {
    match (x.memory.as_ref().map(|m| &m.home), home) {
        (Some(a @ Home::PullRequest { .. }), Some(b)) => a == b,
        _ => true,
    }
}

/// The reviews folder local memories are written to: the test seam, else the config folder's.
fn dir(s: &State) -> Option<PathBuf> {
    s.review_ui
        .memory_dir
        .clone()
        .or_else(memory_store::reviews_dir)
}

fn key(home: &Home) -> MemoryKey {
    match home.clone() {
        Home::PullRequest { repo, number } => MemoryKey::PullRequest { repo, number },
        Home::Local {
            location,
            branch,
            branch_review,
        } => MemoryKey::Local {
            location,
            branch,
            branch_review,
        },
    }
}

/// `home`'s memory as saved. A pull request's comes from its record loaded in the inbox when
/// it is, else from its file.
fn load(s: &State, home: &Home) -> Result<Memory, String> {
    let dir = dir(s);
    match home {
        Home::PullRequest { repo, number } => {
            memory_store::pr_memory(s, dir.as_deref(), repo, *number)
        }
        Home::Local { .. } => match dir {
            Some(dir) => memory_store::load_memory(&dir, &key(home)),
            None => Ok(Memory::default()),
        },
    }
}

/// The session's memory, for `home`: loaded the first time, kept after. Another target's is
/// written first.
pub(super) fn ensure(s: &mut State, home: Home) {
    let same = s
        .review_ui
        .real
        .as_ref()
        .and_then(|x| x.memory.as_ref())
        .is_some_and(|m| m.home == home);
    if same {
        return;
    }
    flush(s);
    let (memory, error) = match load(s, &home) {
        Ok(m) => (m, None),
        Err(e) => (Memory::default(), Some(e)),
    };
    if let Some(x) = s.review_ui.real.as_mut() {
        x.memory = Some(Remembered {
            home,
            memory,
            saved: None,
            typed: None,
            failed_at: None,
            unread: error.is_some(),
            error,
            last_stop: None,
        });
    }
}

pub(super) fn memory(s: &State) -> Option<&Memory> {
    s.review_ui
        .real
        .as_ref()?
        .memory
        .as_ref()
        .map(|m| &m.memory)
}

pub(super) fn memory_mut(s: &mut State) -> Option<&mut Memory> {
    s.review_ui
        .real
        .as_mut()?
        .memory
        .as_mut()
        .map(|m| &mut m.memory)
}

/// The session's real review: the one the memory is of.
fn review(s: &State) -> Option<&Review> {
    let x = s.review_ui.real.as_ref()?;
    x.memory.as_ref()?;
    s.review
        .as_ref()
        .filter(|r| r.real.is_some() && r.target == x.target && r.guide.is_some())
}

fn place(s: &State, r: &Review) -> Place {
    let n = r.guide.as_ref().map_or(0, |g| g.sections.len());
    let f = &s.review_ui.frame;
    // Everything else and Tests too: the memory puts them back on the same card.
    let stop = match f.stop {
        Stop::Card(ci) => Some(ci),
        Stop::Briefing => None,
    };
    Place {
        stop,
        act: stop.and_then(|ci| f.acts.get(&ci).copied()).unwrap_or(0),
        visited: (0..n)
            .map(|i| f.visited.iter().any(|(c, _)| *c == i))
            .collect(),
    }
}

fn snap(s: &State) -> Option<Snap> {
    let r = review(s)?;
    Some(Snap {
        reviewed: r.reviewed.clone(),
        quiz: r.quiz_answers.clone(),
        checks: r.check_answers.clone(),
        attempts: r.attempts.clone(),
        code_shown: r.code_shown.clone(),
        changed: r.changed.clone(),
        lines: r.line_comments.clone(),
        sections: r.section_comments.clone(),
        globals: r.global_comments.clone(),
        decisions: r.carry_over.iter().map(|e| (e.id, e.decision)).collect(),
        posted: r.posted.clone(),
        place: place(s, r),
    })
}

/// Capture the review into the session's memory and write it. False when the write failed:
/// the review is not taken for saved.
fn save(s: &mut State) -> bool {
    let Some(now) = snap(s) else { return true };
    let State {
        review, review_ui, ..
    } = s;
    let (Some(r), Some(m)) = (
        review.as_ref(),
        review_ui.real.as_mut().and_then(|x| x.memory.as_mut()),
    ) else {
        return true;
    };
    let p = &now.place;
    m.memory.capture(r, p.stop, p.act, &p.visited);
    m.typed = None;
    m.unread = false;
    let (home, memory) = (m.home.clone(), m.memory.clone());
    let ok = write(s, &home, &memory);
    if let Some(m) = s.review_ui.real.as_mut().and_then(|x| x.memory.as_mut())
        && ok
    {
        m.saved = Some(now);
    }
    ok
}

/// Write `memory` to `home`; false (and the error kept to be said) when it couldn't be.
fn write(s: &mut State, home: &Home, memory: &Memory) -> bool {
    let dir = dir(s);
    let result = match home {
        Home::PullRequest { repo, number } => {
            memory_store::save_pr_memory(s, dir.as_deref(), repo, *number, memory)
        }
        Home::Local { .. } => match &dir {
            Some(dir) => memory_store::save_memory(dir, &key(home), memory),
            None => Ok(()),
        },
    }
    .map_err(|e| format!("Could not save review progress. {e}"));
    let ok = result.is_ok();
    if let (Err(e), Some(m)) = (
        result,
        s.review_ui.real.as_mut().and_then(|x| x.memory.as_mut()),
    ) {
        m.error = Some(e);
    }
    ok
}

/// Write the memory about a second after the review last changed, and at once when the
/// reviewer leaves it. Says so when it could not be read or written.
pub fn poll(s: &mut State, now: f64, tx: &mut Tx) -> bool {
    let error = s
        .review_ui
        .real
        .as_mut()
        .and_then(|x| x.memory.as_mut())
        .and_then(|m| m.error.take());
    let told = error.is_some();
    if let Some(e) = error {
        s.toast(e, true, tx);
    }
    read_again(s);
    let Some(cur) = snap(s) else { return told };
    let leaving = s.route != Route::Review || super::shown(s).is_none();
    let Some(m) = s.review_ui.real.as_mut().and_then(|x| x.memory.as_mut()) else {
        return told;
    };
    if m.saved.as_ref() == Some(&cur) {
        m.typed = None;
        m.failed_at = None;
        return told;
    }
    if let Some(at) = m.failed_at.filter(|at| now < at + RETRY_AFTER) {
        tx.wake_at(at + RETRY_AFTER);
        return told;
    }
    let since = match &m.typed {
        Some((seen, since)) if *seen == cur => *since,
        _ => {
            m.typed = Some((cur, now));
            now
        }
    };
    if !leaving && now < since + SAVE_AFTER {
        tx.wake_at(since + SAVE_AFTER);
        return told;
    }
    let ok = save(s);
    if let Some(m) = s.review_ui.real.as_mut().and_then(|x| x.memory.as_mut()) {
        m.failed_at = (!ok).then_some(now);
    }
    told
}

/// A changed chapter's card the reader opened, then left: read again, no longer flagged.
fn read_again(s: &mut State) {
    let Some(r) = review(s) else { return };
    let stop = place(s, r).stop;
    let Some(m) = s.review_ui.real.as_mut().and_then(|x| x.memory.as_mut()) else {
        return;
    };
    let was = m.last_stop.replace(stop);
    if let Some(Some(ci)) = was.filter(|w| *w != stop)
        && let Some(r) = s.review.as_mut()
    {
        r.changed.remove(&ci);
    }
}

/// The card on show now is where the reader starts: leaving it reads it. A memory that could
/// not be read is written only once the review changes from here.
pub(super) fn start_here(s: &mut State) {
    let now = snap(s);
    if let Some(m) = s.review_ui.real.as_mut().and_then(|x| x.memory.as_mut()) {
        m.last_stop = None;
        if m.unread {
            m.saved = now;
        }
    }
}

/// Write the memory now if the review changed since it was last written: before the review
/// is replaced or left, and before another target's session.
pub fn flush(s: &mut State) {
    let Some(cur) = snap(s) else { return };
    let saved = s
        .review_ui
        .real
        .as_ref()
        .and_then(|x| x.memory.as_ref())
        .and_then(|m| m.saved.as_ref());
    if saved != Some(&cur) {
        save(s);
    }
}

/// A review was sent: posted to the pull request (`action`), or sent / printed for local
/// changes and a branch (`None`). What it sent is the last round: the next revision carries
/// it over. Last round's undecided comments are not carried any further.
pub fn record_round(s: &mut State, action: Option<ReviewAction>) {
    let Some(x) = s.review_ui.real.as_ref() else {
        return;
    };
    let Phase::Ready(g) = &x.phase else { return };
    let revision = g.revision.clone();
    if review(s).is_none() {
        return;
    }
    let r = s.review.as_mut().expect("checked above");
    r.carry_over
        .retain(|e| e.never_sent && e.decision == CarryDecision::Pending);
    let present: BTreeSet<u64> = r.comments().map(|(_, id, _, _)| id).collect();
    let sent: BTreeSet<u64> = match action {
        Some(_) => r.posted.iter().flat_map(|p| p.comment_ids()).collect(),
        None => present.clone(),
    };
    save(s);
    let Some(m) = s.review_ui.real.as_mut().and_then(|x| x.memory.as_mut()) else {
        return;
    };
    close_round(&mut m.memory, revision, action, |id| {
        sent.contains(&id) && present.contains(&id)
    });
    let (home, memory) = (m.home.clone(), m.memory.clone());
    write(s, &home, &memory);
}

/// The comments that `went` are the last round; its undecided carry-over is done with.
fn close_round(
    m: &mut Memory,
    revision: crate::jobs::Revision,
    action: Option<ReviewAction>,
    went: impl Fn(u64) -> bool,
) {
    let c = &m.comments;
    let comments = SavedComments {
        lines: c
            .lines
            .iter()
            .filter(|l| went(l.comment.id))
            .cloned()
            .collect(),
        chapters: c
            .chapters
            .iter()
            .filter(|(_, c)| went(c.id))
            .cloned()
            .collect(),
        global: c.global.iter().filter(|c| went(c.id)).cloned().collect(),
    };
    m.last_round = Some(Round {
        revision,
        at: unix_now(),
        action,
        comments,
    });
    m.decisions.clear();
}

/// Whether the open session can be pull request `number` of `repo`'s: it is, or its memory
/// home isn't known.
pub fn session_of(s: &State, repo: &Repo, number: u32) -> bool {
    let home = Home::PullRequest {
        repo: repo.clone(),
        number,
    };
    s.review_ui
        .real
        .as_ref()
        .and_then(|x| x.memory.as_ref())
        .is_none_or(|m| m.home == home)
}

/// A post to pull request `number` of `repo` moved on while its review wasn't on show (the
/// reviewer opened another guide, or left): `change` its posted log in its memory and write
/// it. The session's own memory when the session is that pull request's (its guide not ready
/// yet), else the record's. `None` when that memory can't be read.
pub fn posted_away<R>(
    s: &mut State,
    repo: &Repo,
    number: u32,
    change: impl FnOnce(&mut Vec<PostedReview>) -> R,
) -> Option<R> {
    let home = Home::PullRequest {
        repo: repo.clone(),
        number,
    };
    let session = s
        .review_ui
        .real
        .as_mut()
        .and_then(|x| x.memory.as_mut())
        .filter(|m| m.home == home);
    let mut memory = match session {
        Some(m) => m.memory.clone(),
        None => load(s, &home).ok()?,
    };
    let before = memory.posted.len();
    let out = change(&mut memory.posted);
    // A new review: what it carried is the last round, as `record_round` makes it.
    if memory.posted.len() > before
        && let Some(revision) = memory.revision.clone()
    {
        let sent: BTreeSet<u64> = memory.posted.iter().flat_map(|p| p.comment_ids()).collect();
        let action = memory.posted.last().map(|p| p.action);
        close_round(&mut memory, revision, action, |id| sent.contains(&id));
    }
    if let Some(m) = s
        .review_ui
        .real
        .as_mut()
        .and_then(|x| x.memory.as_mut())
        .filter(|m| m.home == home)
    {
        m.memory = memory.clone();
    }
    write(s, &home, &memory);
    Some(out)
}
