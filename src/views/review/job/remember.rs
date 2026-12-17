//! Review memory in the lifecycle: what the reviewer did on a real guide (ticks, where they
//! were, answers, comments with the text of their lines, the posted log, carry-over
//! decisions) is captured into the target's [`Memory`] and saved about a second after it
//! last changed, or at once when they leave the review. A guide that becomes Ready gets it
//! back ([`Memory::restore`]).
//!
//! One memory per target: a connected pull request's lives in its loaded reviews record
//! and is written with it (`progress::save`, one writer per file); local changes and a
//! branch get records of their own, keyed by repository, branch and what was diffed.
//!
//! Anchors are not kept beside the comments: [`Memory::capture`] reads them from
//! `Review::files`, the one patch a review is shown against for its whole life, so they are
//! the lines the comment was written on.
use std::collections::BTreeSet;
use std::path::PathBuf;

use rune::Tx;

use super::{Owned, Phase, location_of, unix_now};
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

/// Whose memory: the same for every revision of one target.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum Home {
    /// In the connected pull request's loaded reviews record.
    PullRequest(u32),
    Local {
        location: Location,
        branch: String,
        branch_review: bool,
    },
}

/// The memory of the session's target, and when it was last written.
pub struct Remembered {
    pub(super) home: Home,
    pub(super) memory: Memory,
    /// What the review read like when it was last captured.
    saved: Option<Snap>,
    /// A change not written yet, and since when it has read like this.
    typed: Option<(Snap, f64)>,
    /// A sentence for the reviewer: the memory could not be read or written.
    error: Option<String>,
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
        (ReviewTarget::PullRequest(n), _) => Some(Home::PullRequest(*n)),
        (ReviewTarget::LocalChanges, Owned::LocalChanges { branch }) => local(branch, false),
        (ReviewTarget::Branch, Owned::Branch { branch, .. }) => local(branch, true),
        _ => None,
    }
}

/// The reviews folder local memories are written to: the test seam, else the config folder's.
fn dir(s: &State) -> Option<PathBuf> {
    s.review_ui
        .memory_dir
        .clone()
        .or_else(memory_store::reviews_dir)
}

fn key(home: &Home) -> Option<MemoryKey> {
    match home {
        Home::PullRequest(_) => None,
        Home::Local {
            location,
            branch,
            branch_review,
        } => Some(MemoryKey::Local {
            location: location.clone(),
            branch: branch.clone(),
            branch_review: *branch_review,
        }),
    }
}

/// `home`'s memory as saved. A pull request's comes from its loaded record (the reader
/// already set an unreadable one aside and said so).
fn load(s: &State, home: &Home) -> Result<Memory, String> {
    match (home, dir(s), key(home)) {
        (Home::PullRequest(n), ..) => {
            Ok(memory_store::pr_memory(s, *n).cloned().unwrap_or_default())
        }
        (_, Some(dir), Some(key)) => memory_store::load_memory(&dir, &key),
        _ => Ok(Memory::default()),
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

/// Capture the review into the session's memory and write it.
fn save(s: &mut State) {
    let Some(now) = snap(s) else { return };
    let State {
        review, review_ui, ..
    } = s;
    let (Some(r), Some(m)) = (
        review.as_ref(),
        review_ui.real.as_mut().and_then(|x| x.memory.as_mut()),
    ) else {
        return;
    };
    let p = &now.place;
    m.memory.capture(r, p.stop, p.act, &p.visited);
    m.saved = Some(now);
    m.typed = None;
    let (home, memory) = (m.home.clone(), m.memory.clone());
    write(s, &home, &memory);
}

fn write(s: &mut State, home: &Home, memory: &Memory) {
    let result = match (home, dir(s), key(home)) {
        (Home::PullRequest(n), ..) => {
            memory_store::set_pr_memory(s, *n, memory.clone());
            Ok(())
        }
        (_, Some(dir), Some(key)) => memory_store::save_memory(&dir, &key, memory)
            .map_err(|e| format!("Could not save review progress. {e}")),
        _ => Ok(()),
    };
    if let (Err(e), Some(m)) = (
        result,
        s.review_ui.real.as_mut().and_then(|x| x.memory.as_mut()),
    ) {
        m.error = Some(e);
    }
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
    save(s);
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

/// The card on show now is where the reader starts: leaving it reads it.
pub(super) fn start_here(s: &mut State) {
    if let Some(m) = s.review_ui.real.as_mut().and_then(|x| x.memory.as_mut()) {
        m.last_stop = None;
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
    let went = |id: u64| sent.contains(&id) && present.contains(&id);
    let c = &m.memory.comments;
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
    m.memory.last_round = Some(Round {
        revision,
        at: unix_now(),
        action,
        comments,
    });
    m.memory.decisions.clear();
    let (home, memory) = (m.home.clone(), m.memory.clone());
    write(s, &home, &memory);
}
