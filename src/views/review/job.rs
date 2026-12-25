//! The guide of a real target (local changes, a branch, a connected pull request): one
//! lifecycle from "what will be sent" to a guide in the frame.
//!
//! Gathering (files and repository context, off the UI thread) → Idle (the summary card) →
//! Running (the preferred harness, read-only, on the machine that holds the repository) →
//! Ready (the guided frame), or Failed with Try again. Cancel goes back to Idle, or to the
//! guide Regenerate was replacing. Generate,
//! Try again and Regenerate read the change again first, so a job never gets an old patch.
//!
//! When the checkout or the pull request moves on, an idle card reads it again, a running job
//! for the old revision is cancelled, and a Ready guide says it is out of date. Staging and
//! fetching move the checkout but not the code: a running job is kept once a read behind it
//! has found the same change.
//!
//! One [`Session`] at a time, so there is at most one guide job. A phase owns its worker's
//! channel: replacing the phase (cancel, a new target, Regenerate) drops the receiver, so
//! anything the old worker still sends is discarded, never shown on another target.
//!
//! The demo workspace never gets here: its sample lifecycle stays in `review.rs`.
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::thread::{self, JoinHandle};
use std::time::{SystemTime, UNIX_EPOCH};

use rune::Tx;
use slice_core::context::RepoContext;
use slice_core::harness::{self, Harness, HarnessStatus};
use slice_core::job::{JobError, JobErrorKind, JobOutput};

use crate::accounts::{HostStatus, Provider, Status};
use crate::guide::send::Outgoing;
use crate::guide::{
    DoorKind, Guide, PlanSource, RealGuide, Review, ReviewStatus, ReviewTarget,
};
use crate::jobs::{JobRecord, Revision, Store, Trigger};
use crate::local::{Location, Target};
use crate::remote::Host;
use crate::state::*;

mod gather;
mod headless;
pub mod remember;
mod scenes;

pub(crate) use gather::ONLY_SKIPPED;
pub(crate) use gather::PrChange;
use gather::{StoreAt, begin_gathering, empty_gathered, refreshed};
pub(crate) use headless::{Inputs, guide as headless_guide, tools_setup};
pub use scenes::*;

/// A guide job's hard limit. The job module stops the harness and says so.
pub const LIMIT_SECS: u64 = 20 * 60;
/// Quiet this long and the running page says it is still thinking.
pub const QUIET_SECS: f64 = 30.0;
/// Progress lines shown while running.
pub const SHOWN: usize = 6;
/// "This computer", where a local repository's guide runs.
pub const HERE: &str = "This computer";

/// The guide of one real target, and whether the guide page is showing it.
pub struct Session {
    pub target: ReviewTarget,
    /// Shown on Route::Review instead of the walkthrough. Back hides it; the job keeps going.
    pub shown: bool,
    /// Who runs the job and where, as of the last poll.
    pub runner: Runner,
    /// The clock at the last poll (the running page's timers).
    pub now: f64,
    /// The checkout this session read. A new one makes an idle session read it again.
    snapshot: Option<Target>,
    /// That checkout hid a file ([`hides_a_file`]): what a job started on it can read may change
    /// with the revision the same.
    hid: bool,
    pub phase: Phase,
    /// The target's review memory, once a guide was Ready (`remember`).
    memory: Option<remember::Remembered>,
    /// A Ready guide's change, or a running job's, moved on: it is being read again behind it.
    refresh: Option<Refresh>,
    /// The checkout and head a read behind the guide last failed for: not tried again.
    tried: Option<Mark>,
    /// The reviewer asked for a new guide (Generate, Try again, Regenerate) and has none yet:
    /// a read that can't run it shows the card, never an earlier revision's guide.
    asked: bool,
    /// Instructions typed in the Regenerate dialog for this session, overriding standing instructions.
    pub(crate) instructions: Option<String>,
    /// The Ready guide Regenerate is replacing, so Cancel always restores it even when new
    /// instructions changed the cache key.
    previous: Option<PreviousGuide>,
}

struct PreviousGuide {
    gathered: Box<Gathered>,
    guide: Guide,
    cached: bool,
    written_for: Option<Revision>,
    snapshot: Option<Target>,
    instructions: Option<String>,
}

/// Reading a Ready guide's or a running job's change again, off the UI thread, while the guide
/// stays on show or the job runs.
struct Refresh {
    job: JoinHandle<Result<Gathered, String>>,
    snapshot: Option<Target>,
    mark: Mark,
}

/// The checkout and the connected pull request's head, as a read saw them.
type Mark = (Option<Target>, Option<String>);

pub enum Phase {
    /// Reading the patch and the repository context.
    Gathering(Reading),
    /// The patch or the context could not be read.
    Unreadable(String),
    /// The summary card: what will be sent, and Generate guide.
    Idle(Box<Gathered>),
    Running(Box<Running>),
    Failed(Box<Gathered>, JobError),
    /// `s.review` holds the guide.
    Ready(Box<Gathered>),
}

pub struct Reading {
    job: JoinHandle<Result<Gathered, String>>,
    /// Generate, Try again or Regenerate: start the job once the change is read.
    then_run: bool,
}

/// What a guide job will be given: the real patch at one revision, and what will be sent.
pub struct Gathered {
    /// The real patch the guide is written for, and the frame shows.
    pub files: Vec<FileDiff>,
    pub revision: Revision,
    pub subject: Owned,
    context: RepoContext,
    instructions: String,
    /// The context was read with the coding tool's plan ("Read my plan").
    read_plan: bool,
    /// What the card shows, which is what is sent.
    pub outgoing: Outgoing,
    /// The guide cache key of `outgoing`.
    key: String,
    /// `key` had the pull request's title and description been blank (`JobRecord::change_key`).
    change_key: String,
    /// The key `cached` was written with, kept once `cached` is on show.
    cached_key: Option<String>,
    /// The checkout root on the machine that runs the job.
    cwd: PathBuf,
    /// A cached guide for this revision and request, found while gathering: a pull request's may
    /// be from an earlier title or description ([`Gathered::older_words`]).
    cached: Option<Guide>,
    /// Who wrote the guide shown from the cache, when an automation did ("Started by
    /// automation “…”").
    by: Option<String>,
}

impl Gathered {
    /// The cached guide was written before the pull request's title or description changed.
    fn older_words(&self) -> bool {
        self.cached_key.as_ref().is_some_and(|key| *key != self.key)
    }
}

/// [`Subject`] with its own strings.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Owned {
    LocalChanges {
        branch: String,
    },
    /// `base` names what the branch is compared with: "main", "origin/main", "its latest commit".
    Branch {
        branch: String,
        base: String,
    },
    PullRequest {
        number: u32,
        title: String,
        body: String,
        head: String,
        base: String,
        /// The door the body's Merge Danger section declares, read once from `body`.
        declared: Option<DoorKind>,
    },
}

/// Who runs a guide job, with which model, and where.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Runner {
    pub harness: Harness,
    pub model: Option<String>,
    pub effort: Option<String>,
    /// "This computer", or the repository host's name.
    pub place: String,
    /// Why no job can start now.
    pub blocked: Option<Blocked>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Blocked {
    /// The sign-in check hasn't answered yet.
    Checking,
    /// No preferred harness is signed in on this computer.
    NotConnected,
    /// No harness is signed in on the repository host; `harness` is the one to sign in.
    HostSignedOut { host: Host, harness: Harness },
}

pub struct Running {
    pub gathered: Box<Gathered>,
    pub started: f64,
    pub last_step: f64,
    pub progress: Vec<String>,
    /// The request's harness, model and place, for the page and the guide's engine label.
    pub runner: Runner,
    cancel: Arc<AtomicBool>,
    events: mpsc::Receiver<Event>,
    record: Option<JobRecord>,
}

impl Drop for Running {
    /// Leaving the phase stops its job: the harness's process group is gone within moments.
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Release);
    }
}

enum Event {
    Progress(String),
    Done(Result<JobOutput, JobError>),
}

/// Test seam (`ReviewUi.engine`): the harness tools, the harness taken as signed in, and the
/// store folder. The app has none: it uses this computer's tools and the config folder.
#[cfg(test)]
#[derive(Clone)]
pub struct Engine {
    pub tools: harness::Tools,
    pub harness: Harness,
    pub store: PathBuf,
}

// ---------------------------------------------------------------------------
// Who runs it

pub(crate) fn this_computer_tools(s: &State) -> harness::Tools {
    #[cfg(test)]
    if let Some(e) = &s.review_ui.engine {
        return e.tools.clone();
    }
    s.accounts.harness_tools().clone()
}

/// The repository a target's guide reads and runs in: a connected pull request's checkout is
/// the inbox's, which the demo can connect without opening a repository.
fn location_of(s: &State, target: &ReviewTarget) -> Option<Location> {
    match target {
        ReviewTarget::PullRequest(_) => s.github.live.as_ref().map(|l| l.repo.location.clone()),
        _ => s.local.location().cloned(),
    }
}

/// The preferred harness, and whether and where it can run a job now.
pub fn runner(s: &State) -> Runner {
    let with = |harness: Harness, place: String, blocked: Option<Blocked>| {
        let choice = s.settings.guide.choice(harness);
        Runner {
            harness,
            model: choice.model.clone(),
            effort: choice.effort.clone(),
            place,
            blocked,
        }
    };
    #[cfg(test)]
    if let Some(e) = &s.review_ui.engine {
        let place = s.local.remote().map_or(HERE.into(), |(h, _)| h.as_str().to_owned());
        return with(e.harness, place, None);
    }
    let preferred = s.accounts.preferred.and_then(Provider::harness);
    if let Some((host, _)) = s.local.remote() {
        let place = host.as_str().to_owned();
        let order = [preferred, Some(Harness::Codex), Some(Harness::Claude)];
        let status = |h: Harness| s.accounts.host_status(host, h);
        if let Some(h) = order.into_iter().flatten().find(|h| {
            matches!(
                status(*h),
                HostStatus::Checked(Ok(HarnessStatus::SignedIn(_)))
            )
        }) {
            return with(h, place, None);
        }
        let harness = preferred.unwrap_or(Harness::Codex);
        let blocked = if order
            .into_iter()
            .flatten()
            .any(|h| *status(h) == HostStatus::Checking)
        {
            Blocked::Checking
        } else {
            Blocked::HostSignedOut {
                host: host.clone(),
                harness,
            }
        };
        return with(harness, place, Some(blocked));
    }
    let Some(provider) = s.accounts.preferred.filter(|p| p.harness().is_some()) else {
        return with(Harness::Claude, HERE.into(), Some(Blocked::NotConnected));
    };
    let harness = provider.harness().expect("a harness provider");
    let blocked = match s.accounts.status(provider) {
        Status::Connected(_) => None,
        Status::Checking => Some(Blocked::Checking),
        _ => Some(Blocked::NotConnected),
    };
    with(harness, HERE.into(), blocked)
}

/// "Claude Code · sonnet", "Codex · default model".
pub fn engine_label(harness: Harness, model: Option<&str>) -> String {
    format!("{} · {}", harness.name(), model.unwrap_or("default model"))
}

fn store_at(s: &State, target: &ReviewTarget) -> Option<StoreAt> {
    #[cfg(test)]
    if let Some(e) = &s.review_ui.engine {
        return Some(StoreAt::Dir(e.store.clone()));
    }
    location_of(s, target).map(StoreAt::Location)
}

fn store(s: &State) -> Option<Store> {
    store_at(s, &s.review_ui.real.as_ref()?.target)?.open()
}

/// The job results store of the connected inbox's pull requests.
pub(crate) fn pr_store(s: &State) -> Option<Store> {
    store_at(s, &ReviewTarget::PullRequest(0))?.open()
}

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

// ---------------------------------------------------------------------------
// Entry points

/// The session showing on the guide page, if any.
pub fn shown(s: &State) -> Option<&Session> {
    s.review_ui.real.as_ref().filter(|x| x.shown)
}

/// A real guide is Ready and on the guide page: the frame draws `s.review`.
pub fn ready_shown(s: &State) -> bool {
    shown(s).is_some_and(|x| matches!(x.phase, Phase::Ready(_)))
}

/// The session for `target`, if one exists (shown or not).
pub fn session_for<'a>(s: &'a State, target: &ReviewTarget) -> Option<&'a Session> {
    s.review_ui.real.as_ref().filter(|x| x.target == *target)
}

/// "Generate guide" on a real target: open its guide page. The same target's session (a guide
/// written or being written) comes back as it was; another target's is cancelled.
pub fn open(s: &mut State, target: ReviewTarget, tx: &mut Tx) {
    s.navigate(Route::Review);
    s.review_ui.tools = None;
    // A pull request's session is of the repository it was opened on.
    let home = remember::opening(s, &target);
    if let Some(x) = s
        .review_ui
        .real
        .as_mut()
        .filter(|x| x.target == target && remember::same(x, home.as_ref()))
    {
        x.shown = true;
        // Back to a guide whose review was posted: the guide, Posted ✓ in its header, not the
        // done page again.
        if let Some(r) = s.review.as_mut().filter(|r| r.real.is_some() && r.target == target)
            && matches!(r.submitted, Some(crate::guide::Submitted::Posted { .. }))
        {
            r.submitted = None;
        }
        return;
    }
    remember::flush(s);
    super::reset_view_state(s);
    s.review_ui.real = None;
    if s.review.as_ref().is_some_and(|r| r.real.is_some()) {
        s.review = None;
    }
    s.review_ui.real = Some(Session {
        target,
        shown: true,
        runner: runner(s),
        now: tx.clock(),
        snapshot: None,
        hid: false,
        phase: Phase::Unreadable(String::new()),
        memory: None,
        refresh: None,
        tried: None,
        asked: false,
        instructions: None,
        previous: None,
    });
    // Its memory is read now, from the record loaded while it is the PR on show.
    if let Some(home) = home {
        remember::ensure(s, home);
    }
    read(s, false, tx);
}

/// Back from the guide page: to the walkthrough, the changes or the pull request. A running
/// job keeps going and the guide stays for when the reviewer comes back.
pub fn back(s: &mut State) {
    remember::flush(s);
    let Some(x) = s.review_ui.real.as_mut() else {
        return;
    };
    x.shown = false;
    match x.target.clone() {
        ReviewTarget::PullRequest(_) => {
            let filter = s.github.live.as_ref().map_or(PrFilter::All, |l| l.filter);
            s.navigate(Route::PullRequests(filter));
        }
        ReviewTarget::Branch if s.review_ui.checkout_open() => s.navigate(Route::Review),
        ReviewTarget::LocalChanges if s.review_ui.checkout_open() => s.navigate(Route::Review),
        ReviewTarget::Branch => s.navigate(Route::Branch(s.current_branch)),
        ReviewTarget::LocalChanges => s.navigate(Route::Changes),
    }
}

/// Generate guide on the summary card, Try again on the error page: read the change again,
/// then run the job (no cache).
pub fn generate(s: &mut State, tx: &mut Tx) {
    if runner(s).blocked.is_some() {
        return;
    }
    let Some(x) = s.review_ui.real.as_ref() else {
        return;
    };
    if matches!(x.phase, Phase::Idle(_) | Phase::Failed(..) | Phase::Ready(_)) {
        read(s, true, tx);
        if let Some(x) = s.review_ui.real.as_mut() {
            x.asked = true;
        }
    }
}

/// Regenerate (the dialog) on a Ready real guide: write it again, skipping the cache.
pub fn regenerate(s: &mut State, tx: &mut Tx) {
    if runner(s).blocked.is_some() {
        return;
    }
    let new_instructions = s.review.as_ref().map(|r| r.instructions.clone());
    let existing = s.review.as_ref().and_then(|r| {
        r.guide.clone().map(|g| {
            (
                g,
                r.cached,
                r.real.as_ref().map(|real| real.revision.clone()),
            )
        })
    });
    let Some(x) = s.review_ui.real.as_mut() else {
        return;
    };
    if !matches!(x.phase, Phase::Idle(_) | Phase::Failed(..) | Phase::Ready(_)) {
        return;
    }
    if matches!(x.phase, Phase::Ready(_))
        && let Some((guide, cached, guide_rev)) = existing
    {
        let Phase::Ready(gathered) =
            std::mem::replace(&mut x.phase, Phase::Unreadable(String::new()))
        else {
            unreachable!()
        };
        let written_for = guide_rev.filter(|rev| *rev != gathered.revision);
        x.previous = Some(PreviousGuide {
            gathered,
            guide,
            cached,
            written_for,
            snapshot: x.snapshot.clone(),
            instructions: x.instructions.clone(),
        });
    }
    if let Some(instructions) = new_instructions {
        x.instructions = Some(instructions);
    }
    read(s, true, tx);
    if let Some(x) = s.review_ui.real.as_mut() {
        x.asked = true;
    }
}

/// Stops a running guide job and records it as cancelled, returning its gathered input.
fn stop_running(s: &mut State) -> Option<Box<Gathered>> {
    let x = s.review_ui.real.as_mut()?;
    if !matches!(x.phase, Phase::Running(_)) {
        return None;
    }
    let Phase::Running(mut running) =
        std::mem::replace(&mut x.phase, Phase::Unreadable(String::new()))
    else {
        unreachable!("checked above")
    };
    running.cancel.store(true, Ordering::Release);
    let gathered = std::mem::replace(&mut running.gathered, Box::new(empty_gathered()));
    if let (Some(store), Some(record)) = (store(s), running.record.take()) {
        let cancelled = JobError {
            kind: JobErrorKind::Cancelled,
            message: "The guide was cancelled.".into(),
        };
        headless::close(&store, record, &Err(cancelled));
    }
    Some(gathered)
}

/// Cancel on the running page: back to the summary card, or to the guide Regenerate was
/// replacing, the harness stopped. Anything else stays as it is.
pub fn cancel(s: &mut State) {
    let Some(mut gathered) = stop_running(s) else {
        return;
    };
    // A cancelled Regenerate goes back to the guide it was writing again, even if changed
    // instructions missed the cache.
    if let Some(prev) = s.review_ui.real.as_mut().and_then(|x| x.previous.take()) {
        if let Some(x) = s.review_ui.real.as_mut() {
            x.instructions = prev.instructions;
            x.snapshot = prev.snapshot;
        }
        let now = s.review_ui.real.as_ref().map_or(0.0, |x| x.now);
        return ready(
            s,
            prev.gathered,
            prev.guide,
            prev.cached,
            prev.written_for,
            now,
            false,
        );
    }
    if let Some(guide) = gathered.cached.take() {
        let now = s.review_ui.real.as_ref().map_or(0.0, |x| x.now);
        return ready(s, gathered, guide, true, None, now, false);
    }
    if let Some(x) = s.review_ui.real.as_mut() {
        x.phase = Phase::Idle(gathered);
    }
}

/// Read the change again (an unreadable change's Try again).
pub fn reread(s: &mut State, tx: &mut Tx) {
    read(s, false, tx);
}

/// Read the session's change again, where it is shown now; `then_run` starts the job once read.
fn read(s: &mut State, then_run: bool, tx: &mut Tx) {
    let Some((target, instructions)) = s
        .review_ui
        .real
        .as_ref()
        .map(|x| (x.target.clone(), x.instructions.clone()))
    else {
        return;
    };
    let runner = runner(s);
    let phase = match begin_gathering(s, &target, &runner, instructions.as_deref()) {
        Ok(job) => Phase::Gathering(Reading { job, then_run }),
        Err(e) => Phase::Unreadable(e),
    };
    let snapshot = s.local.target.clone();
    let hid = hides_a_file(s);
    let x = s.review_ui.real.as_mut().expect("checked above");
    x.runner = runner;
    x.hid = hid;
    x.snapshot = snapshot;
    x.refresh = None;
    x.phase = phase;
    tx.wake_at(tx.clock() + 0.05);
}

/// The checkout or the pull request has changed since the session read it: local changes on
/// any edit, a branch on a new commit or checkout, a pull request on a new head.
fn moved_on(s: &State, x: &Session) -> bool {
    let now = s.local.target.as_ref();
    match &x.target {
        ReviewTarget::LocalChanges => now.is_some() && x.snapshot.as_ref() != now,
        ReviewTarget::Branch => match (&x.snapshot, now) {
            (Some(was), Some(now)) => {
                (&was.root, &was.branch, &was.head) != (&now.root, &now.branch, &now.head)
            }
            (None, Some(_)) => true,
            _ => false,
        },
        ReviewTarget::PullRequest(n) => {
            let read = match gathered(x).map(|g| &g.revision) {
                Some(Revision::PullRequest { head, .. }) => head,
                _ => return false,
            };
            s.github
                .live
                .as_ref()
                .filter(|l| l.selected == Some(*n))
                .and_then(|l| l.sha.as_ref())
                .is_some_and(|head| head != read)
        }
    }
}

/// Local changes that moved on where they were read: the same checkout, branch and commit, so
/// it may be only the index or another ref, and the code a running job reads the same.
fn same_place(s: &State, x: &Session) -> bool {
    match (&x.target, &x.snapshot, &s.local.target) {
        (ReviewTarget::LocalChanges, Some(was), Some(now)) => {
            (&was.root, &was.branch, &was.head) == (&now.root, &now.branch, &now.head)
        }
        _ => false,
    }
}

/// Whether the same revision means the same code: it is a hash of the patches' text, and a
/// binary's or a very large file's says only that there is one, whatever the file holds.
fn all_text(files: &[FileDiff]) -> bool {
    files.iter().all(|f| {
        f.unified.starts_with("@@ ")
            && f.unified
                .lines()
                .all(|l| l.is_empty() || l.starts_with(['@', ' ', '+', '-', '\\']))
    })
}

/// A file taken out of the index and still there: its patch is the deletion, not what it holds.
fn hides_a_file(s: &State) -> bool {
    s.local.entries.iter().any(|e| {
        e.status == FileStatus::Deleted && e.staged.is_some() && e.unstaged.is_some()
    })
}

/// A Ready guide on the guide page whose change has moved on, or that was written for an
/// earlier revision and shown over this one: it says so, with Regenerate.
pub fn out_of_date(s: &State) -> bool {
    shown(s).is_some_and(|x| {
        let Phase::Ready(g) = &x.phase else {
            return false;
        };
        let written_for = s
            .review
            .as_ref()
            .and_then(|r| r.real.as_ref())
            .map(|real| &real.revision);
        moved_on(s, x) || written_for.is_some_and(|w| *w != g.revision)
    })
}

/// The guide on show fits the pull request's code, but was written from an earlier title or
/// description. An out-of-date guide has its banner instead.
pub fn older_words(s: &State) -> bool {
    let from_cache = s.review.as_ref().is_some_and(|r| r.cached);
    from_cache
        && shown(s).is_some_and(|x| matches!(&x.phase, Phase::Ready(g) if g.older_words()))
        && !out_of_date(s)
}

/// The checkout and the head a read sees now.
fn mark(s: &State) -> Mark {
    let head = s.github.live.as_ref().and_then(|l| l.sha.clone());
    (s.local.target.clone(), head)
}

/// The change behind a Ready guide or a running job moved on: read it again behind it, once
/// per checkout and head. `false` when nothing started.
fn start_refresh(s: &mut State, tx: &mut Tx) -> bool {
    let mark = mark(s);
    let Some(x) = s.review_ui.real.as_ref() else {
        return false;
    };
    if x.refresh.is_some() || x.tried.as_ref() == Some(&mark) {
        return false;
    }
    let target = x.target.clone();
    let instructions = x.instructions.clone();
    let runner = runner(s);
    let job = begin_gathering(s, &target, &runner, instructions.as_deref());
    let snapshot = s.local.target.clone();
    let x = s.review_ui.real.as_mut().expect("checked above");
    match job {
        Ok(job) => {
            x.refresh = Some(Refresh {
                job,
                snapshot,
                mark,
            });
            tx.wake_at(tx.clock() + 0.05);
            true
        }
        Err(_) => {
            x.tried = Some(mark);
            false
        }
    }
}

/// A read behind a Ready guide or a running job finished: `true` when it was taken in.
fn poll_refresh(s: &mut State, now: f64, tx: &mut Tx) -> bool {
    let Some(x) = s.review_ui.real.as_mut() else {
        return false;
    };
    match &x.refresh {
        None => false,
        Some(r) if !r.job.is_finished() => {
            tx.wake_at(now + 0.05);
            false
        }
        Some(_) => {
            let refresh = x.refresh.take().expect("checked above");
            refreshed_change(s, refresh, tx);
            true
        }
    }
}

/// The change read again behind a Ready guide. The same revision changes nothing. A new one
/// shows its Done guide when there is one, else the guide on show over the new patch, its
/// changed chapters flagged and last round carried over (Regenerate writes a new one).
///
/// Behind a running job, the same change keeps the job. Anything else, a failed read too,
/// cancels it: its guide would be for code nobody can say it read.
fn refreshed_change(s: &mut State, refresh: Refresh, tx: &mut Tx) {
    let Refresh {
        job,
        snapshot,
        mark,
    } = refresh;
    let read = job.join();
    if let Some(x) = s.review_ui.real.as_mut()
        && let Phase::Running(r) = &x.phase
    {
        let was = &r.gathered;
        if matches!(&read, Ok(Ok(g)) if g.revision == was.revision
            && g.subject == was.subject
            && all_text(&g.files))
        {
            x.snapshot = snapshot;
            tx.wake_at(tx.clock() + 0.05);
        } else {
            cancel_and_read(s, tx);
        }
        return;
    }
    let read = match read {
        Ok(Ok(g)) => g,
        _ => {
            if let Some(x) = s.review_ui.real.as_mut() {
                x.tried = Some(mark);
            }
            return;
        }
    };
    let Some(x) = s.review_ui.real.as_ref() else {
        return;
    };
    let Phase::Ready(was) = &x.phase else { return };
    let same_home = x.memory.as_ref().map(|m| m.home.clone())
        == remember::home_of(s, &x.target, &read.subject);
    if read.revision == was.revision {
        s.review_ui.real.as_mut().expect("checked above").snapshot = snapshot;
        return;
    }
    if !same_home {
        // Another branch: its own memory and guide, through Generate guide.
        s.review_ui.real.as_mut().expect("checked above").tried = Some(mark);
        return;
    }
    let mut read = Box::new(read);
    let (guide, written_for, reset) = match read.cached.take() {
        Some(guide) => (guide, None, true),
        None => match earlier_guide(s, &read) {
            Some((g, rev)) => (g, Some(rev), false),
            None => {
                s.review_ui.real.as_mut().expect("checked above").tried = Some(mark);
                return;
            }
        },
    };
    s.review_ui.real.as_mut().expect("checked above").snapshot = snapshot;
    ready(s, read, guide, true, written_for, tx.clock(), reset);
}

/// The latest guide Slice has for the target, written for an earlier revision (D1): the
/// one its memory names, from the results store, else the one on show.
fn earlier_guide(s: &mut State, read: &Gathered) -> Option<(Guide, Revision)> {
    let target = s.review_ui.real.as_ref()?.target.clone();
    let home = remember::home_of(s, &target, &read.subject)?;
    remember::ensure(s, home);
    let named = remember::memory(s)
        .and_then(|m| m.guide.clone())
        .filter(|(rev, _)| *rev != read.revision);
    if let Some((rev, key)) = named
        && let Some(guide) = store(s).and_then(|st| st.cached_guide(&rev, &key))
    {
        return Some((guide, rev));
    }
    let r = s.review.as_ref().filter(|r| r.target == target)?;
    let real = r.real.as_ref().filter(|real| real.revision != read.revision)?;
    Some((r.guide.clone()?, real.revision.clone()))
}

/// A running job's change is not the one it was started for: stop it, and read the new one. A
/// guide it was replacing is for an older change too, so the card shows instead of it.
fn cancel_and_read(s: &mut State, tx: &mut Tx) {
    stop_running(s);
    if let Some(x) = s.review_ui.real.as_mut() {
        x.previous = None;
    }
    read(s, false, tx);
}

fn gathered(x: &Session) -> Option<&Gathered> {
    match &x.phase {
        Phase::Idle(g) | Phase::Failed(g, _) | Phase::Ready(g) => Some(g),
        Phase::Running(r) => Some(&r.gathered),
        Phase::Gathering(_) | Phase::Unreadable(_) => None,
    }
}

// ---------------------------------------------------------------------------
// Running

fn run(s: &State, gathered: Box<Gathered>, now: f64) -> Running {
    let o = &gathered.outgoing;
    let request = headless::request(&gathered);
    // Recorded when the job ends: until then the revision's last guide stays the cached one.
    let record = headless::record(&gathered, Trigger::Manual);
    let store = store(s);
    let cancel = Arc::new(AtomicBool::new(false));
    let (send, events) = mpsc::channel();
    let tools = this_computer_tools(s);
    let backend = s
        .review_ui
        .real
        .as_ref()
        .and_then(|x| location_of(s, &x.target))
        .map(|l| l.backend());
    let flag = cancel.clone();
    thread::spawn(move || {
        let result = match backend {
            // A remote host's connection may have dropped since gathering: `job` doesn't connect.
            Some(backend) => match backend.connect() {
                Ok(()) => {
                    let progress = send.clone();
                    backend.job(&tools, request, &flag, move |line| {
                        let _ = progress.send(Event::Progress(line.to_owned()));
                    })
                }
                Err(message) => Err(JobError {
                    kind: JobErrorKind::Failed,
                    message,
                }),
            },
            None => Err(JobError {
                kind: JobErrorKind::Failed,
                message: "Open a repository to write a guide.".into(),
            }),
        };
        let _ = send.send(Event::Done(result));
    });
    Running {
        runner: Runner {
            harness: o.harness,
            model: o.model.clone(),
            effort: o.effort.clone(),
            place: o.place.clone(),
            blocked: None,
        },
        gathered,
        started: now,
        last_step: now,
        progress: Vec::new(),
        cancel,
        events,
        record: store.is_some().then_some(record),
    }
}

/// The plain message for a failed job, naming where it ran.
pub fn explain(e: &JobError, place: &str, harness: Harness) -> String {
    explain_for(e, place, harness, None)
}

/// [`explain`] for a review tool (`Some("AI review")`): the same sentences, naming the tool's
/// result instead of the guide.
pub(crate) fn explain_for(e: &JobError, place: &str, harness: Harness, tool: Option<&str>) -> String {
    let Some(tool) = tool else {
        return explain_guide(e, place, harness);
    };
    let name = harness.name();
    match e.kind {
        JobErrorKind::Limited => format!(
            "{name} is busy or over its usage limit, so it stopped before it finished {tool}. Try again in a minute."
        ),
        JobErrorKind::InvalidOutput => {
            format!("{name} did not return a usable answer for {tool}. {}", e.message)
        }
        JobErrorKind::TimedOut => {
            format!("{name} took longer than its time limit and was stopped. Nothing was kept.")
        }
        JobErrorKind::Cancelled => format!("{tool} was cancelled."),
        _ => explain_guide(e, place, harness),
    }
}

fn explain_guide(e: &JobError, place: &str, harness: Harness) -> String {
    let name = harness.name();
    let on = if place == HERE {
        "on this computer".to_owned()
    } else {
        format!("on {place}")
    };
    match e.kind {
        JobErrorKind::NotInstalled => {
            format!("{name} is not installed {on}. Install it, then try again.")
        }
        JobErrorKind::SignedOut => {
            format!("{name} is not signed in {on}. Sign in to {name}, then try again.")
        }
        JobErrorKind::Limited => format!(
            "{name} is busy or over its usage limit, so it stopped before it wrote the guide. Try again in a minute."
        ),
        JobErrorKind::InvalidOutput => {
            format!("{name} did not return a usable guide. {}", e.message)
        }
        JobErrorKind::TimedOut => {
            format!("{name} took longer than 20 minutes and was stopped. Nothing was kept.")
        }
        JobErrorKind::Cancelled => "The guide was cancelled.".into(),
        JobErrorKind::Failed => e.message.clone(),
    }
}

/// The change a review tool runs on, read off the UI thread the way a guide reads it (the
/// same patch, revision, context and standing instructions), as an [`crate::ai::Setup`]. The
/// guide session is not touched.
pub(crate) fn read_for_tools(
    s: &State,
    target: &ReviewTarget,
) -> Result<JoinHandle<Result<crate::ai::Setup, String>>, String> {
    let runner = runner(s);
    let reading = begin_gathering(s, target, &runner, None)?;
    let tools = this_computer_tools(s);
    let backend = location_of(s, target)
        .map(|l| l.backend())
        .ok_or("Open a repository to use the review tools.")?;
    let store = store_at(s, target);
    let sensitive = crate::merge_queue::review_settings(s).sensitive;
    Ok(thread::spawn(move || {
        let g = reading
            .join()
            .map_err(|_| "Slice could not read the change.".to_owned())??;
        let store = store.and_then(|at| at.open());
        Ok(headless::setup_of(g, backend, tools, &runner, store, sensitive))
    }))
}

/// The guide's runner as an AI tool's.
pub(crate) fn tools_runner(r: &Runner) -> crate::ai::Runner {
    crate::ai::Runner {
        harness: r.harness,
        model: r.model.clone(),
        effort: r.effort.clone(),
        place: r.place.clone(),
    }
}

// ---------------------------------------------------------------------------
// Poll

/// Advances the session: gathering done, progress lines, the job's answer.
pub fn poll(s: &mut State, now: f64, tx: &mut Tx) -> bool {
    let Some(x) = s.review_ui.real.as_mut() else {
        return false;
    };
    // The running page's clocks tick once a second.
    let mut changed = x.now.floor() != now.floor() && matches!(x.phase, Phase::Running(_));
    x.now = now;
    if s.is_local() {
        let runner = runner(s);
        let x = s.review_ui.real.as_mut().expect("checked above");
        if x.runner != runner {
            x.runner = runner;
            changed = true;
        }
    }
    let x = s.review_ui.real.as_ref().expect("checked above");
    // What was read is for an older change: read it again. A running job for it is cancelled,
    // so its result is never shown, unless a read behind it finds the same code; a Ready guide
    // stays, saying it is out of date.
    if moved_on(s, x) {
        match &x.phase {
            Phase::Ready(_) => {
                if start_refresh(s, tx) {
                    return true;
                }
                // A Ready guide stays as it is: nothing below applies to it.
                return poll_refresh(s, now, tx) || changed;
            }
            Phase::Gathering(r) => {
                let then_run = r.then_run;
                read(s, then_run, tx);
                return true;
            }
            Phase::Running(_) => {
                let keep = same_place(s, x) && !x.hid && !hides_a_file(s);
                if keep && start_refresh(s, tx) {
                    return true;
                }
                let reading = s.review_ui.real.as_ref().is_some_and(|x| x.refresh.is_some());
                if keep && reading {
                    // The job's answer waits in its channel until the read is in.
                    return poll_refresh(s, now, tx) || changed;
                }
                cancel_and_read(s, tx);
                return true;
            }
            _ => {
                s.review_ui.real.as_mut().expect("checked above").previous = None;
                read(s, false, tx);
                return true;
            }
        }
    }
    // The card says what will be sent: "Read my plan" changes the context, so it is read
    // again; another runner or new standing instructions change the request.
    if let Phase::Idle(g) = &x.phase {
        if g.read_plan != s.settings.guide.read_plan {
            read(s, false, tx);
            return true;
        }
        if let Some(fresh) = refreshed(s, g) {
            s.review_ui.real.as_mut().expect("checked above").phase = Phase::Idle(Box::new(fresh));
            changed = true;
        }
    }
    let x = s.review_ui.real.as_mut().expect("checked above");
    if let Phase::Gathering(r) = &x.phase {
        if !r.job.is_finished() {
            tx.wake_at(now + 0.05);
            return changed;
        }
        let Phase::Gathering(r) = std::mem::replace(&mut x.phase, Phase::Unreadable(String::new()))
        else {
            unreachable!()
        };
        let blocked = x.runner.blocked.is_some();
        let phase = match r.job.join() {
            Ok(Ok(g)) if r.then_run && g.outgoing.files.is_empty() => {
                Phase::Unreadable(ONLY_SKIPPED.into())
            }
            // Generate writes the guide again: no cache, and the change as read just now.
            Ok(Ok(g)) if r.then_run && !blocked => Phase::Running(Box::new(run(s, Box::new(g), now))),
            Ok(Ok(g)) if !r.then_run => {
                let mut g = Box::new(g);
                // This revision's guide, else the latest one for an earlier revision (D1).
                let asked = s.review_ui.real.as_ref().is_some_and(|x| x.asked);
                let chosen = match g.cached.take() {
                    Some(guide) => Some((guide, None)),
                    None if asked => None,
                    None => earlier_guide(s, &g).map(|(guide, rev)| (guide, Some(rev))),
                };
                match chosen {
                    Some((guide, written_for)) => {
                        ready(s, g, guide, true, written_for, tx.clock(), true);
                        return true;
                    }
                    None if g.outgoing.files.is_empty() => Phase::Unreadable(ONLY_SKIPPED.into()),
                    None => Phase::Idle(g),
                }
            }
            Ok(Ok(g)) => Phase::Idle(Box::new(g)),
            Ok(Err(e)) => Phase::Unreadable(e),
            Err(_) => Phase::Unreadable("Slice could not read the change.".into()),
        };
        if let Some(x) = s.review_ui.real.as_mut() {
            x.phase = phase;
        }
        tx.wake_at(now + 0.05);
        return true;
    }
    if poll_refresh(s, now, tx) {
        return true;
    }
    let x = s.review_ui.real.as_mut().expect("checked above");
    let Phase::Running(r) = &mut x.phase else {
        return changed;
    };
    // The checkout moved and moved back: the answer still waits for the read of what it was.
    if x.refresh.is_some() {
        return changed;
    }
    let mut done = None;
    loop {
        match r.events.try_recv() {
            Ok(Event::Progress(line)) => {
                r.progress.push(line);
                r.last_step = now;
                changed = true;
            }
            Ok(Event::Done(result)) => {
                done = Some(result);
                break;
            }
            Err(mpsc::TryRecvError::Empty) => break,
            Err(mpsc::TryRecvError::Disconnected) => {
                done = Some(Err(JobError {
                    kind: JobErrorKind::Failed,
                    message: "The guide job stopped unexpectedly.".into(),
                }));
                break;
            }
        }
    }
    match done {
        Some(result) => {
            finish(s, result, tx);
            true
        }
        None => {
            tx.wake_at((now + 0.1).min(now.floor() + 1.0));
            changed
        }
    }
}

/// The job answered: a guide in the frame, or the error page.
fn finish(s: &mut State, result: Result<JobOutput, JobError>, tx: &mut Tx) {
    let Some(x) = s.review_ui.real.as_mut() else {
        return;
    };
    let Phase::Running(mut running) =
        std::mem::replace(&mut x.phase, Phase::Unreadable(String::new()))
    else {
        return;
    };
    let gathered = std::mem::replace(&mut running.gathered, Box::new(empty_gathered()));
    let runner = running.runner.clone();
    let record = running.record.take();
    drop(running);
    let outcome = headless::parse(&gathered, result);
    let store = store(s);
    if let (Some(store), Some(record)) = (&store, record) {
        headless::close(store, record, &outcome);
    }
    match outcome {
        Ok(guide) => {
            if let Some(store) = &store {
                headless::store_doors(store, &gathered.subject, &guide);
            }
            if let Some(x) = s.review_ui.real.as_mut() {
                x.previous = None;
            }
            ready(s, gathered, guide, false, None, tx.clock(), true);
        }
        Err(e) => {
            let message = explain(&e, &runner.place, runner.harness);
            if let Some(x) = s.review_ui.real.as_mut() {
                x.phase = Phase::Failed(
                    gathered,
                    JobError {
                        kind: e.kind,
                        message,
                    },
                );
            }
        }
    }
}

/// Fill `s.review` with a real guide and show it in the frame, with what the reviewer did
/// on this target brought back from its memory. `written_for`: the guide is an earlier
/// revision's, shown over this one (D1).
fn ready(
    s: &mut State,
    mut gathered: Box<Gathered>,
    mut guide: Guide,
    cached: bool,
    written_for: Option<Revision>,
    clock: f64,
    reset_screen: bool,
) {
    let Some(x) = s.review_ui.real.as_ref() else {
        return;
    };
    if !cached {
        gathered.by = None;
    }
    let target = x.target.clone();
    // The review on show, Regenerate's or an earlier revision's, goes into the memory first.
    remember::flush(s);
    if let Some(home) = remember::home_of(s, &target, &gathered.subject) {
        remember::ensure(s, home);
    }
    let o = &gathered.outgoing;
    guide.plan = o.plan.as_ref().map(|p| PlanSource {
        source: format!(
            "{} session, {}",
            p.harness.name(),
            super::dialogs::posted::ago(unix_now().saturating_sub(p.modified) as f64)
        ),
        messages: p.messages,
    });
    let declared = match &gathered.subject {
        Owned::PullRequest { declared, .. } => *declared,
        _ => None,
    };
    let mut r = Review::new(target.clone(), gathered.files.clone());
    r.engine = engine_label(o.harness, o.model.as_deref());
    r.cached = cached;
    r.instructions = gathered.instructions.clone();
    r.reviewed = vec![false; guide.sections.len()];
    r.quiz_answers = vec![None; guide.whiteboard.as_ref().map_or(0, |w| w.quiz.len())];
    r.real = Some(RealGuide {
        harness: o.harness,
        model: o.model.clone(),
        place: o.place.clone(),
        revision: written_for.clone().unwrap_or_else(|| gathered.revision.clone()),
        skipped: o.skipped.clone(),
        declared,
    });
    r.guide = Some(guide);
    r.status = ReviewStatus::Ready;
    let restored = match remember::memory_mut(s) {
        Some(m) => {
            if written_for.is_none() {
                // The key its record has. Copied: Cancel on a Regenerate comes back here.
                let written = gathered.cached_key.as_ref().filter(|_| cached);
                let key = written.unwrap_or(&gathered.key).clone();
                m.guide = Some((gathered.revision.clone(), key));
            }
            let restored = m.restore(&mut r, &gathered.revision);
            if !r.carry_over.is_empty()
                && let Some(round) = &m.last_round
            {
                r.round_at = super::dialogs::posted::ago(unix_now().saturating_sub(round.at) as f64);
            }
            Some(restored)
        }
        // No memory (a target Slice can't key): only Regenerate's comments carry over.
        None => {
            if let Some(old) = s.review.take().filter(|old| old.real.is_some() && old.target == target) {
                r.line_comments = old.line_comments;
                r.section_comments = old.section_comments;
                r.global_comments = old.global_comments;
            }
            None
        }
    };
    // The posted log's app clock starts again with Slice: "Posted 2 days ago" reads the wall clock.
    for p in r.posted.iter_mut().filter(|p| p.unix > 0) {
        p.at = clock - unix_now().saturating_sub(p.unix) as f64;
    }
    s.review = Some(r);
    if reset_screen {
        super::reset_guide_screen_state(s);
    } else {
        s.review_ui.frame = Default::default();
        s.review_ui.shell.active_chapter = 0;
    }
    if let Some(restored) = restored {
        let f = &mut s.review_ui.frame;
        for (j, _) in restored.visited.iter().enumerate().filter(|(_, v)| **v) {
            f.visited.insert((j, 0));
        }
        if let Some(j) = restored.stop {
            super::frame::go(s, super::frame::Stop::Card(j), restored.act);
        }
    }
    remember::start_here(s);
    if let Some(x) = s.review_ui.real.as_mut() {
        x.phase = Phase::Ready(gathered);
        x.asked = false;
    }
}

// ---------------------------------------------------------------------------
// What the pages read

/// The header's title before a guide is ready.
pub fn title(s: &State, target: &ReviewTarget) -> String {
    match target {
        ReviewTarget::LocalChanges => "Local changes".into(),
        ReviewTarget::Branch => s
            .local
            .target
            .as_ref()
            .map_or_else(|| s.branch().name.clone(), |t| t.branch.clone()),
        ReviewTarget::PullRequest(n) => s
            .github
            .live
            .as_ref()
            .and_then(|l| l.prs.iter().find(|p| p.number == *n))
            .map_or_else(|| format!("Pull request #{n}"), |p| p.title.clone()),
    }
}

/// "main · uncommitted", "topic vs main", "test/project#42 · feature → main", then the engine
/// once a guide is written, and "cached guide".
pub fn source(s: &State, x: &Session) -> String {
    let gathered = match &x.phase {
        Phase::Idle(g) | Phase::Failed(g, _) | Phase::Ready(g) => Some(g.as_ref()),
        Phase::Running(r) => Some(r.gathered.as_ref()),
        _ => None,
    };
    let mut parts: Vec<String> = match gathered.map(|g| &g.subject) {
        Some(Owned::LocalChanges { branch }) => vec![branch.clone(), "uncommitted".into()],
        Some(Owned::Branch { branch, base }) => vec![format!("{branch} vs {base}")],
        Some(Owned::PullRequest { number, base, .. }) => {
            let repo = s
                .github
                .live
                .as_ref()
                .map(|l| l.repo.name.clone())
                .unwrap_or_default();
            let branch = s
                .github
                .live
                .as_ref()
                .and_then(|l| l.prs.iter().find(|p| p.number == *number))
                .map_or(String::new(), |p| p.head.clone());
            vec![format!("{repo}#{number}"), format!("{branch} → {base}")]
        }
        None => vec![title(s, &x.target)],
    };
    if let (Phase::Ready(g), Some(r)) = (&x.phase, s.review.as_ref()) {
        parts.push(r.engine.clone());
        if r.cached {
            parts.push("cached guide".into());
        }
        parts.extend(g.by.clone());
    }
    parts.join(" · ")
}

