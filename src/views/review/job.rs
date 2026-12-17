//! The guide of a real target (local changes, a branch, a connected pull request): one
//! lifecycle from "what will be sent" to a guide in the frame.
//!
//! Gathering (files and repository context, off the UI thread) → Idle (the summary card) →
//! Running (the preferred harness, read-only, on the machine that holds the repository) →
//! Ready (the guided frame), or Failed with Try again. Cancel goes back to Idle.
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
use slice_core::job::{JobError, JobErrorKind, JobOutput, JobRequest, Policy};

use crate::accounts::{HostStatus, Provider, Status};
use crate::guide::send::{self, Inputs, Outgoing, Subject};
use crate::guide::{
    DoorKind, Guide, PlanSource, RealGuide, Review, ReviewStatus, ReviewTarget, doors, format,
};
use crate::jobs::{self, JobKind, JobRecord, JobStatus, Revision, Store, Trigger};
use crate::local::{Entry, Location, Target};
use crate::remote::Host;
use crate::state::*;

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
    pub phase: Phase,
}

pub enum Phase {
    /// Reading the patch and the repository context.
    Gathering(JoinHandle<Result<Gathered, String>>),
    /// The patch or the context could not be read.
    Unreadable(String),
    /// The summary card: what will be sent, and Generate guide.
    Idle(Box<Gathered>),
    Running(Box<Running>),
    Failed(Box<Gathered>, JobError),
    /// `s.review` holds the guide.
    Ready(Box<Gathered>),
}

/// What a guide job will be given: the real patch at one revision, and what will be sent.
pub struct Gathered {
    /// The real patch the guide is written for, and the frame shows.
    pub files: Vec<FileDiff>,
    pub revision: Revision,
    pub subject: Owned,
    context: RepoContext,
    instructions: String,
    /// What the card shows, which is what is sent.
    pub outgoing: Outgoing,
    /// The guide cache key of `outgoing`.
    key: String,
    /// The checkout root on the machine that runs the job.
    cwd: PathBuf,
    /// A cached guide for this revision and request, found while gathering.
    cached: Option<Guide>,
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

/// Test seam: the harness tools, the harness taken as signed in, and the store folder.
#[derive(Clone)]
pub struct Engine {
    pub tools: harness::Tools,
    pub harness: Harness,
    pub store: PathBuf,
}

// ---------------------------------------------------------------------------
// Who runs it

fn this_computer_tools(s: &State) -> harness::Tools {
    match &s.review_ui.engine {
        Some(e) => e.tools.clone(),
        None => s.accounts.harness_tools().clone(),
    }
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
    let preferred = s.accounts.preferred.and_then(Provider::harness);
    if let Some((host, _)) = s.local.remote() {
        let place = host.as_str().to_owned();
        if let Some(e) = &s.review_ui.engine {
            return with(e.harness, place, None);
        }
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
    if let Some(e) = &s.review_ui.engine {
        return with(e.harness, HERE.into(), None);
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

fn store(s: &State) -> Option<Store> {
    match &s.review_ui.engine {
        Some(e) => Some(Store::at(e.store.clone())),
        None => {
            let target = &s.review_ui.real.as_ref()?.target;
            location_of(s, target).as_ref().and_then(Store::open)
        }
    }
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
    if let Some(x) = s.review_ui.real.as_mut().filter(|x| x.target == target) {
        x.shown = true;
        return;
    }
    s.review_ui.real = None;
    if s.review.as_ref().is_some_and(|r| r.real.is_some()) {
        s.review = None;
    }
    let runner = runner(s);
    let phase = match begin_gathering(s, &target, &runner) {
        Ok(handle) => Phase::Gathering(handle),
        Err(e) => Phase::Unreadable(e),
    };
    s.review_ui.real = Some(Session {
        target,
        shown: true,
        runner,
        now: tx.clock(),
        snapshot: s.local.target.clone(),
        phase,
    });
    tx.wake_at(tx.clock() + 0.05);
}

/// Back from the guide page: to the walkthrough, the changes or the pull request. A running
/// job keeps going and the guide stays for when the reviewer comes back.
pub fn back(s: &mut State) {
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

/// Generate guide on the summary card, Try again on the error page: run the job (no cache).
pub fn generate(s: &mut State, tx: &mut Tx) {
    let runner = runner(s);
    if runner.blocked.is_some() {
        return;
    }
    let Some(x) = s.review_ui.real.as_mut() else {
        return;
    };
    let gathered = match std::mem::replace(&mut x.phase, Phase::Unreadable(String::new())) {
        Phase::Idle(g) | Phase::Failed(g, _) | Phase::Ready(g) => g,
        other => {
            x.phase = other;
            return;
        }
    };
    x.runner = runner;
    // The request goes to the harness the card names now.
    let gathered = refreshed(s, &gathered).map_or(gathered, Box::new);
    let now = tx.clock();
    s.review_ui.real.as_mut().expect("checked above").phase = Phase::Running(Box::new(run(s, gathered, now)));
    tx.wake_at(now + 0.05);
}

/// Regenerate (the dialog) on a Ready real guide: write it again, skipping the cache.
pub fn regenerate(s: &mut State, tx: &mut Tx) {
    generate(s, tx);
}

/// Cancel on the running page: back to the summary card, the harness stopped.
pub fn cancel(s: &mut State) {
    let Some(x) = s.review_ui.real.as_mut() else {
        return;
    };
    let Phase::Running(mut running) =
        std::mem::replace(&mut x.phase, Phase::Unreadable(String::new()))
    else {
        return;
    };
    running.cancel.store(true, Ordering::Release);
    let gathered = std::mem::replace(&mut running.gathered, Box::new(empty_gathered()));
    if let (Some(store), Some(mut record)) = (store(s), running.record.take()) {
        record.status = JobStatus::Cancelled;
        record.finished = Some(unix_now());
        let _ = store.put(&record);
    }
    if let Some(x) = s.review_ui.real.as_mut() {
        x.phase = Phase::Idle(gathered);
    }
}

/// Read the change again (an unreadable change's Try again).
pub fn reread(s: &mut State, tx: &mut Tx) {
    let Some(target) = s.review_ui.real.as_ref().map(|x| x.target.clone()) else {
        return;
    };
    s.review_ui.real = None;
    open(s, target, tx);
}

// ---------------------------------------------------------------------------
// Gathering

struct Ask {
    target: ReviewTarget,
    location: Location,
    /// The checkout's state, for local changes and branches.
    snapshot: Option<Target>,
    /// The checkout root and branch the context is read for.
    root: PathBuf,
    branch: String,
    entries: Vec<Entry>,
    /// Branch: what the branch is compared with (label, reference), or its latest commit.
    comparison: Option<(String, String)>,
    tip: Option<Vec<FileDiff>>,
    pr: Option<(Owned, Vec<FileDiff>)>,
    read_plan: bool,
    instructions: String,
    runner: Runner,
    store: StoreAt,
}

/// Where the store is, in a form a worker thread can open.
#[derive(Clone)]
enum StoreAt {
    Dir(PathBuf),
    Location(Location),
}

impl StoreAt {
    fn open(&self) -> Option<Store> {
        match self {
            Self::Dir(d) => Some(Store::at(d.clone())),
            Self::Location(l) => Store::open(l),
        }
    }
}

fn begin_gathering(
    s: &State,
    target: &ReviewTarget,
    runner: &Runner,
) -> Result<JoinHandle<Result<Gathered, String>>, String> {
    let location = location_of(s, target).ok_or("Open a repository to write a guide.")?;
    let snapshot = s.local.target.clone();
    let loading = || "The repository is still loading. Try again in a moment.".to_owned();
    let (comparison, tip, pr) = match target {
        ReviewTarget::LocalChanges => {
            snapshot.as_ref().ok_or_else(loading)?;
            (None, None, None)
        }
        ReviewTarget::Branch => {
            let snapshot = snapshot.as_ref().ok_or_else(loading)?;
            if snapshot.head.is_empty() {
                return Err("There are no commits on this branch yet.".into());
            }
            let comparison = super::checkout::comparison(s, snapshot);
            let tip = comparison.is_none().then(|| {
                s.commits
                    .first()
                    .map(|c| c.files.clone())
                    .unwrap_or_default()
            });
            (comparison, tip, None)
        }
        ReviewTarget::PullRequest(n) => {
            let live = s
                .github
                .live
                .as_ref()
                .ok_or("Connect the pull request inbox to write a guide for a pull request.")?;
            let p = live
                .prs
                .iter()
                .find(|p| p.number == *n)
                .ok_or("That pull request is no longer in the inbox.")?;
            let head = live
                .sha
                .clone()
                .filter(|_| live.selected == Some(*n))
                .ok_or("The pull request is still loading. Try again in a moment.")?;
            let owned = Owned::PullRequest {
                number: *n,
                title: p.title.clone(),
                body: p.body.clone(),
                head,
                base: p.base.clone(),
            };
            (None, None, Some((owned, p.files.clone())))
        }
    };
    let store = match &s.review_ui.engine {
        Some(e) => StoreAt::Dir(e.store.clone()),
        None => StoreAt::Location(location.clone()),
    };
    // A pull request's context is read in the inbox's checkout, for the PR's head branch.
    let (root, branch) = match (target, &snapshot) {
        (ReviewTarget::PullRequest(n), _) => {
            let head = s.github.live.as_ref().and_then(|l| l.prs.iter().find(|p| p.number == *n));
            (location.path().to_owned(), head.map(|p| p.head.clone()).unwrap_or_default())
        }
        (_, Some(t)) => (t.root.clone(), t.branch.clone()),
        (_, None) => return Err(loading()),
    };
    let ask = Ask {
        target: target.clone(),
        location,
        snapshot,
        root,
        branch,
        entries: s.local.entries.clone(),
        comparison,
        tip,
        pr,
        read_plan: s.settings.guide.read_plan,
        instructions: s.settings.guide.instructions.clone(),
        runner: runner.clone(),
        store,
    };
    Ok(thread::spawn(move || gather(ask)))
}

/// The real patch at this revision, the repository context, and what will be sent.
fn gather(ask: Ask) -> Result<Gathered, String> {
    let backend = ask.location.backend();
    backend.connect()?;
    let (files, revision, subject) = match &ask.target {
        ReviewTarget::LocalChanges => {
            let snapshot = ask.snapshot.as_ref().ok_or("The repository is still loading.")?;
            let mut files = backend.worktree_patch(snapshot)?;
            // `git diff HEAD` leaves out files Git doesn't track yet; the snapshot has them.
            for entry in &ask.entries {
                if files.iter().any(|f| f.path == entry.path) {
                    continue;
                }
                if let Some(file) = entry.unstaged.as_ref().or(entry.staged.as_ref()) {
                    files.push(file.clone());
                }
            }
            if files.is_empty() {
                return Err("There is nothing to review: the working tree is clean.".into());
            }
            let revision = Revision::LocalChanges {
                hash: content_hash(&files),
            };
            (
                files,
                revision,
                Owned::LocalChanges {
                    branch: snapshot.branch.clone(),
                },
            )
        }
        ReviewTarget::Branch => {
            let snapshot = ask.snapshot.as_ref().ok_or("The repository is still loading.")?;
            let (files, base) = match &ask.comparison {
                Some((label, reference)) => {
                    (backend.branch_patch(snapshot, reference)?, label.clone())
                }
                None => (
                    ask.tip.clone().unwrap_or_default(),
                    "its latest commit".to_owned(),
                ),
            };
            if files.is_empty() {
                return Err(
                    "There is nothing to review: the branch has no changes of its own.".into(),
                );
            }
            let revision = Revision::Branch {
                name: snapshot.branch.clone(),
                head: snapshot.head.clone(),
            };
            (
                files,
                revision,
                Owned::Branch {
                    branch: snapshot.branch.clone(),
                    base,
                },
            )
        }
        ReviewTarget::PullRequest(_) => {
            let (owned, files) = ask.pr.clone().ok_or("The pull request is still loading.")?;
            let Owned::PullRequest { number, head, .. } = &owned else {
                unreachable!("a pull request subject")
            };
            let revision = Revision::PullRequest {
                number: *number,
                head: head.clone(),
            };
            (files, revision, owned)
        }
    };
    let paths: Vec<String> = files.iter().map(|f| f.path.clone()).collect();
    let context = backend.context(&ask.root, &ask.branch, &paths, ask.read_plan)?;
    let outgoing = prepare(&subject, &files, &context, &ask.instructions, &ask.runner);
    let key = key_of(&outgoing);
    let cached = ask
        .store
        .open()
        .and_then(|store| store.cached_guide(&revision, &key));
    Ok(Gathered {
        files,
        revision,
        subject,
        context,
        instructions: ask.instructions,
        outgoing,
        key,
        cwd: ask.root,
        cached,
    })
}

fn prepare(
    subject: &Owned,
    files: &[FileDiff],
    context: &RepoContext,
    instructions: &str,
    runner: &Runner,
) -> Outgoing {
    let subject = match subject {
        Owned::LocalChanges { branch } => Subject::LocalChanges { branch },
        Owned::Branch { branch, base } => Subject::Branch { branch, base },
        Owned::PullRequest {
            number,
            title,
            body,
            head,
            base,
        } => Subject::PullRequest {
            number: *number,
            title,
            body,
            head,
            base,
            patch: files,
        },
    };
    send::prepare(Inputs {
        subject,
        files,
        context,
        instructions,
        harness: runner.harness,
        model: runner.model.as_deref(),
        effort: runner.effort.as_deref(),
        place: &runner.place,
    })
}

fn key_of(o: &Outgoing) -> String {
    jobs::cache_key(
        o.harness,
        o.model.as_deref(),
        o.effort.as_deref(),
        &o.prompt,
        format::SCHEMA_VERSION,
    )
}

/// The local changes' revision: what the patch says, so the same edits are the same guide.
fn content_hash(files: &[FileDiff]) -> String {
    let mut h = blake3::Hasher::new();
    for f in files {
        h.update(f.path.as_bytes());
        h.update(b"\0");
        h.update(f.unified.as_bytes());
        h.update(b"\0");
    }
    h.finalize().to_hex().to_string()
}

/// `gathered` prepared again for the current runner, when the runner changed since.
fn refreshed(s: &State, gathered: &Gathered) -> Option<Gathered> {
    let runner = &s.review_ui.real.as_ref()?.runner;
    let o = &gathered.outgoing;
    if o.harness == runner.harness
        && o.model == runner.model
        && o.effort == runner.effort
        && o.place == runner.place
    {
        return None;
    }
    let outgoing = prepare(
        &gathered.subject,
        &gathered.files,
        &gathered.context,
        &gathered.instructions,
        runner,
    );
    Some(Gathered {
        files: gathered.files.clone(),
        revision: gathered.revision.clone(),
        subject: gathered.subject.clone(),
        context: gathered.context.clone(),
        instructions: gathered.instructions.clone(),
        key: key_of(&outgoing),
        outgoing,
        cwd: gathered.cwd.clone(),
        cached: None,
    })
}

fn empty_gathered() -> Gathered {
    let context = RepoContext {
        glossary: None,
        generated: Vec::new(),
        plan: None,
    };
    let runner = Runner {
        harness: Harness::Claude,
        model: None,
        effort: None,
        place: HERE.into(),
        blocked: None,
    };
    let subject = Owned::LocalChanges {
        branch: String::new(),
    };
    let outgoing = prepare(&subject, &[], &context, "", &runner);
    Gathered {
        files: Vec::new(),
        revision: Revision::LocalChanges {
            hash: String::new(),
        },
        subject,
        context,
        instructions: String::new(),
        key: key_of(&outgoing),
        outgoing,
        cwd: PathBuf::new(),
        cached: None,
    }
}

// ---------------------------------------------------------------------------
// Running

fn run(s: &State, gathered: Box<Gathered>, now: f64) -> Running {
    let o = &gathered.outgoing;
    let policy = if matches!(gathered.subject, Owned::PullRequest { .. }) {
        Policy::ReadOnlyPr
    } else {
        Policy::ReadOnly
    };
    let request = JobRequest {
        harness: o.harness,
        model: o.model.clone(),
        effort: o.effort.clone(),
        cwd: gathered.cwd.clone(),
        prompt: o.prompt.clone(),
        schema: Some(format::schema()),
        policy,
        limit_secs: LIMIT_SECS,
    };
    let record = JobRecord {
        revision: gathered.revision.clone(),
        kind: JobKind::Guide,
        trigger: Trigger::Manual,
        status: JobStatus::Running,
        started: unix_now(),
        finished: None,
        key: gathered.key.clone(),
        result: None,
    };
    let store = store(s);
    if let Some(store) = &store {
        let _ = store.put(&record);
    }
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
        // An idle card for an older checkout reads the change again.
        let stale = x.snapshot.as_ref() != s.local.target.as_ref();
        if stale
            && matches!(
                x.phase,
                Phase::Idle(_) | Phase::Unreadable(_) | Phase::Failed(..)
            )
        {
            reread(s, tx);
            return true;
        }
        let fresh = match s.review_ui.real.as_ref().map(|x| &x.phase) {
            Some(Phase::Idle(g)) => refreshed(s, g),
            _ => None,
        };
        if let Some(fresh) = fresh {
            s.review_ui.real.as_mut().expect("checked above").phase = Phase::Idle(Box::new(fresh));
            changed = true;
        }
    }
    let x = s.review_ui.real.as_mut().expect("checked above");
    if let Phase::Gathering(handle) = &x.phase {
        if !handle.is_finished() {
            tx.wake_at(now + 0.05);
            return changed;
        }
        let Phase::Gathering(handle) =
            std::mem::replace(&mut x.phase, Phase::Unreadable(String::new()))
        else {
            unreachable!()
        };
        x.phase = match handle.join() {
            Ok(Ok(mut g)) => match g.cached.take() {
                Some(guide) => {
                    ready(s, Box::new(g), guide, true);
                    return true;
                }
                None => Phase::Idle(Box::new(g)),
            },
            Ok(Err(e)) => Phase::Unreadable(e),
            Err(_) => Phase::Unreadable("Slice could not read the change.".into()),
        };
        return true;
    }
    let Phase::Running(r) = &mut x.phase else {
        return changed;
    };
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
            finish(s, result);
            true
        }
        None => {
            tx.wake_at((now + 0.1).min(now.floor() + 1.0));
            changed
        }
    }
}

/// The job answered: a guide in the frame, or the error page.
fn finish(s: &mut State, result: Result<JobOutput, JobError>) {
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
    let o = &gathered.outgoing;
    let valid: Vec<String> = o
        .changed
        .iter()
        .filter(|p| !o.skipped.contains(p))
        .cloned()
        .collect();
    let outcome = result.and_then(|out| {
        format::parse(out.structured.as_ref(), &out.text, &valid).map_err(|message| JobError {
            kind: JobErrorKind::InvalidOutput,
            message,
        })
    });
    let store = store(s);
    if let (Some(store), Some(mut record)) = (&store, record) {
        record.finished = Some(unix_now());
        match &outcome {
            Ok(guide) => {
                record.status = JobStatus::Done;
                record.result = serde_json::to_value(guide).ok();
            }
            Err(e) if e.kind == JobErrorKind::Cancelled => record.status = JobStatus::Cancelled,
            Err(e) => record.status = JobStatus::Failed(e.message.clone()),
        }
        let _ = store.put(&record);
    }
    match outcome {
        Ok(guide) => {
            if let (
                Some(store),
                Owned::PullRequest {
                    number, body, head, ..
                },
            ) = (&store, &gathered.subject)
            {
                let assessed: Vec<Option<DoorKind>> = guide
                    .sections
                    .iter()
                    .map(|c| c.door.as_ref().map(|d| d.kind))
                    .collect();
                let _ = store.set_doors(*number, head, doors::declared(body), &assessed);
            }
            ready(s, gathered, guide, false);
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

/// Fill `s.review` with a real guide and show it in the frame.
fn ready(s: &mut State, gathered: Box<Gathered>, mut guide: Guide, cached: bool) {
    let Some(x) = s.review_ui.real.as_mut() else {
        return;
    };
    let target = x.target.clone();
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
        Owned::PullRequest { body, .. } => doors::declared(body),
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
        revision: gathered.revision.clone(),
        skipped: o.skipped.clone(),
        declared,
    });
    // Regenerate keeps the reviewer's comments on the same target.
    if let Some(old) = s
        .review
        .take()
        .filter(|old| old.real.is_some() && old.target == target)
    {
        r.line_comments = old.line_comments;
        r.section_comments = old.section_comments;
        r.global_comments = old.global_comments;
    }
    r.guide = Some(guide);
    r.status = ReviewStatus::Ready;
    s.review = Some(r);
    s.review_ui.frame = Default::default();
    s.review_ui.shell.active_chapter = 0;
    if let Some(x) = s.review_ui.real.as_mut() {
        x.phase = Phase::Ready(gathered);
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
    if let (Phase::Ready(_), Some(r)) = (&x.phase, s.review.as_ref()) {
        parts.push(r.engine.clone());
        if r.cached {
            parts.push("cached guide".into());
        }
    }
    parts.join(" · ")
}

// ---------------------------------------------------------------------------
// Scenes (no Tx, no repository: the state directly)

fn scene_gathered(s: &State, runner: &Runner) -> Gathered {
    let files: Vec<FileDiff> = s
        .changes
        .iter()
        .map(|c| c.diff.clone())
        .chain([FileDiff::new("Cargo.lock", "@@ -1 +1 @@\n-a\n+b\n")])
        .collect();
    let context = RepoContext {
        glossary: Some("Ledger: the record of money moved.".into()),
        generated: Vec::new(),
        plan: None,
    };
    let subject = Owned::LocalChanges {
        branch: s.branch().name.clone(),
    };
    let instructions = String::new();
    let outgoing = prepare(&subject, &files, &context, &instructions, runner);
    Gathered {
        revision: Revision::LocalChanges {
            hash: content_hash(&files),
        },
        key: key_of(&outgoing),
        files,
        subject,
        context,
        instructions,
        outgoing,
        cwd: PathBuf::from("/"),
        cached: None,
    }
}

fn scene(s: &mut State, runner: Runner, phase: impl FnOnce(&State, &Runner) -> Phase) {
    s.route = Route::Review;
    s.review = None;
    let phase = phase(s, &runner);
    s.review_ui.real = Some(Session {
        target: ReviewTarget::LocalChanges,
        shown: true,
        runner,
        now: 0.0,
        snapshot: None,
        phase,
    });
}

fn claude_here() -> Runner {
    Runner {
        harness: Harness::Claude,
        model: Some("sonnet".into()),
        effort: None,
        place: HERE.into(),
        blocked: None,
    }
}

pub fn scene_summary(s: &mut State) {
    scene(s, claude_here(), |s, r| {
        Phase::Idle(Box::new(scene_gathered(s, r)))
    });
}

pub fn scene_running(s: &mut State) {
    scene(s, claude_here(), |s, r| {
        let (send, events) = mpsc::channel();
        // A scene's job never answers: keep its channel open.
        std::mem::forget(send);
        Phase::Running(Box::new(Running {
            gathered: Box::new(scene_gathered(s, r)),
            started: -72.0,
            last_step: -42.0,
            progress: [
                "Bash: git diff --stat",
                "Read: src/ledger/refund.rs",
                "Grep: RefundError",
                "Read: src/http/routes.rs",
                "Bash: git log --oneline -5",
                "Read: tests/refund_test.rs",
                "Read: src/ledger/mod.rs",
            ]
            .map(String::from)
            .to_vec(),
            runner: r.clone(),
            cancel: Arc::new(AtomicBool::new(false)),
            events,
            record: None,
        }))
    });
}

pub fn scene_error(s: &mut State) {
    scene(s, claude_here(), |s, r| {
        let e = JobError {
            kind: JobErrorKind::Limited,
            message: String::new(),
        };
        let message = explain(&e, &r.place, r.harness);
        Phase::Failed(
            Box::new(scene_gathered(s, r)),
            JobError {
                kind: e.kind,
                message,
            },
        )
    });
}

pub fn scene_host_signin(s: &mut State) {
    let host = Host::parse("devbox").expect("a host name");
    let runner = Runner {
        harness: Harness::Codex,
        model: None,
        effort: None,
        place: "devbox".into(),
        blocked: Some(Blocked::HostSignedOut {
            host,
            harness: Harness::Codex,
        }),
    };
    scene(s, runner, |s, r| {
        Phase::Idle(Box::new(scene_gathered(s, r)))
    });
}

/// A connected pull request's real guide, ready: the frame in the connected inbox's shell.
pub fn scene_pr_ready(s: &mut State) {
    crate::views::pull_requests::scene_live_list(s);
    super::dialogs::ready_1482(s);
    let Some((title, body, base)) = s
        .github
        .live
        .as_ref()
        .and_then(|l| l.prs.iter().find(|p| p.number == 1482))
        .map(|p| (p.title.clone(), p.body.clone(), p.base.clone()))
    else {
        return;
    };
    let runner = claude_here();
    let mut gathered = scene_gathered(s, &runner);
    let head = "abc123".to_owned();
    let declared = doors::declared(&body);
    gathered.subject = Owned::PullRequest {
        number: 1482,
        title,
        body,
        head: head.clone(),
        base,
    };
    gathered.revision = Revision::PullRequest { number: 1482, head };
    let Some(r) = s.review.as_mut() else { return };
    gathered.files = r.files.clone();
    r.carry_over.clear();
    r.round_at.clear();
    r.stack = None;
    r.engine = engine_label(runner.harness, runner.model.as_deref());
    r.real = Some(RealGuide {
        harness: runner.harness,
        model: runner.model.clone(),
        place: runner.place.clone(),
        revision: gathered.revision.clone(),
        skipped: Vec::new(),
        declared,
    });
    s.review_ui.real = Some(Session {
        target: ReviewTarget::PullRequest(1482),
        shown: true,
        runner,
        now: 0.0,
        snapshot: None,
        phase: Phase::Ready(Box::new(gathered)),
    });
}
