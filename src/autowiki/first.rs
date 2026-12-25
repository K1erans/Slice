//! Writing a repository's first wiki: the outline a person confirms, then its pages, two at once.
//!
//! The work runs on threads of its own and saves each page through the [`Store`](super::Store), so it goes on while
//! another repository is open. This module's functions are what the screen calls; [`First`] is what it draws, and
//! [`Work`] holds the threads.

mod outline;
pub(super) mod run;
#[cfg(test)]
pub(crate) mod tests;

use super::record::{PageRun, PageState, Record};
use super::{Wiki, new_id, now};
use crate::state::State;
use crate::views::review::job::{self, Blocked};
use outline::Pace;
use run::{End, Held, Machine, Made, PlanEvent, Repository, Run, Stops};
use rune::Tx;
use slice_core::wiki::copy::CleanCopy;
use slice_core::wiki::plan::{JobUse, Planned, Runner};
use slice_core::wiki::setup::DefaultId;
use slice_core::wiki::{PageId, Question};
use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// Seconds between looks at this window's threads.
pub(super) const SOON: f64 = 0.3;
/// Seconds between looks at a run in another window.
pub(super) const ELSEWHERE_EVERY: f64 = 3.0;
/// The tool's newest progress lines that are kept.
const LINES: usize = 50;
/// How long quitting waits for the jobs to end and the copy to be removed. What stays is removed at the next start.
pub(super) const QUIT_WITHIN: Duration = Duration::from_secs(5);

/// Where a repository's first wiki stands.
#[derive(Default)]
pub enum First {
    /// Nobody asked for one here, or it is complete.
    #[default]
    None,
    /// The outline job is running.
    Planning(Planning),
    /// The outline job failed: why.
    NoPlan(String),
    /// The outline waits for the person.
    Planned(Box<Proposed>),
    /// Pages are being written.
    Writing(Box<Writing>),
    /// Pages are missing and nobody is writing them: **Resume**.
    Paused(Box<Record>),
    /// Another Slice window is writing them.
    Elsewhere(Box<Record>),
}

pub struct Planning {
    /// What the tool is doing, newest last.
    pub progress: Vec<String>,
}

/// An outline as the person edits it.
pub struct Proposed {
    pub copy: CleanCopy,
    pub runner: Runner,
    /// "This computer", or the repository host's name.
    pub place: String,
    pub project_kind: String,
    /// By group, in reading order; the pages the outline left out are in their groups, switched off.
    pub rows: Vec<Row>,
    pub jobs: Vec<JobUse>,
    /// Minutes the pages switched on may take, from the pages this computer has written. `None`: too few to say.
    pub minutes: Option<(u32, u32)>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Row {
    /// Written when **Generate wiki** is pressed.
    pub on: bool,
    pub plan: Planned,
    /// Why the outline left it out.
    pub left_out: Option<String>,
}

pub struct Writing {
    pub record: Record,
    /// The pages being written now, each with what its job is doing.
    pub running: Vec<(PageId, String)>,
    /// **Stop** was pressed; the jobs are ending.
    pub stopping: bool,
}

/// The threads behind a wiki's [`First`]. Dropping it stops them, as [`quit`] does.
#[derive(Default)]
pub struct Work {
    task: Option<Task>,
    /// Behind [`First::Planned`]: its copy, and what the outline was made with.
    confirming: RefCell<Option<Confirming>>,
    /// The run behind [`First::Paused`].
    paused: Option<u32>,
    threads: Threads,
    /// When to look at a run in another window again.
    next_look: f64,
    /// Stands in for the repository's machine.
    #[cfg(test)]
    pub machine: Option<Arc<dyn Machine>>,
}

enum Task {
    Plan {
        cancel: Arc<AtomicBool>,
        events: mpsc::Receiver<PlanEvent>,
    },
    Write {
        run: Arc<Run>,
        /// `Board::version` as last drawn.
        seen: u64,
        /// The outline, to go back to when nothing could be saved.
        proposed: Option<(Box<Proposed>, Confirming)>,
    },
    /// Whether the run was this window's to dismiss, or why that couldn't be saved.
    Dismiss(mpsc::Receiver<Result<bool, String>>),
}

/// What confirming an outline needs, besides what the screen shows.
struct Confirming {
    /// `None` while the pages are being written from it.
    held: Option<Held>,
    off: Vec<DefaultId>,
    pace: Option<Pace>,
}

/// Threads that a wiki's work started.
#[derive(Default)]
pub(super) struct Threads(RefCell<Vec<JoinHandle<()>>>);

impl Threads {
    pub fn spawn(&self, work: impl FnOnce() + Send + 'static) {
        let mut threads = self.0.borrow_mut();
        threads.retain(|t| !t.is_finished());
        threads.push(std::thread::spawn(work));
    }

    /// Waits for them until `until` at the latest.
    pub fn join(&self, until: Instant) {
        let running = || self.0.borrow().iter().any(|t| !t.is_finished());
        while running() && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}

impl Work {
    fn spawn(&self, work: impl FnOnce() + Send + 'static) {
        self.threads.spawn(work);
    }

    /// Asks every thread to end, and removes an outline's copy.
    fn cancel(&self) {
        match &self.task {
            Some(Task::Plan { cancel, .. }) => cancel.store(true, Ordering::Release),
            Some(Task::Write { run, .. }) => run.cancel(),
            Some(Task::Dismiss(_)) | None => {}
        }
        if let Some(confirming) = self.confirming.take() {
            self.spawn(move || drop(confirming));
        }
    }

    /// Waits for the threads, and for the copies to be removed, until `until` at the latest.
    fn wait(&self, until: Instant) {
        self.threads.join(until);
        // What a thread handed over and nobody looked at may hold a copy. Its host may take minutes to answer.
        match &self.task {
            Some(Task::Plan { events, .. }) => {
                let unseen: Vec<PlanEvent> = events.try_iter().collect();
                self.spawn(move || drop(unseen));
            }
            Some(Task::Write { run, .. }) => {
                let unseen = run.board().end.take();
                self.spawn(move || drop(unseen));
            }
            Some(Task::Dismiss(_)) | None => return,
        }
        self.threads.join(until);
    }
}

impl Drop for Work {
    fn drop(&mut self) {
        self.cancel();
        self.wait(Instant::now() + QUIT_WITHIN);
    }
}

/// Slice is quitting, which drops nothing: ends the jobs of every open repository's wiki and removes their copies.
/// The pages that are missing can be resumed at the next start.
pub fn quit(s: &mut State) {
    let parked = s.local.parked_wikis().map(|(wiki, _)| &*wiki);
    let wikis: Vec<&Wiki> = std::iter::once(&s.autowiki).chain(parked).collect();
    for wiki in &wikis {
        wiki.first_work.cancel();
    }
    let until = Instant::now() + QUIT_WITHIN;
    for wiki in &wikis {
        wiki.first_work.wait(until);
    }
}

impl Wiki {
    /// The newest run on disk, as [`First`] shows it. Leaves an outline, and this window's own work, alone.
    pub(super) fn look_for_run(&mut self) {
        let idle = matches!(
            self.first,
            First::None | First::Paused(_) | First::Elsewhere(_)
        );
        let Some(store) = self
            .store
            .as_ref()
            .filter(|_| idle && self.first_work.task.is_none())
        else {
            return;
        };
        let run = store.last_run().filter(|run| run.record.unfinished());
        self.first_work.paused = run.as_ref().map(|run| run.n);
        self.first = match run {
            Some(run) if run.held => First::Elsewhere(Box::new(run.record)),
            Some(run) => First::Paused(Box::new(run.record)),
            None => First::None,
        };
    }

    fn taken(&self, title: &str) -> bool {
        self.find(title).is_some()
    }
}

/// The machine of the open repository. `None` in the demo.
pub(super) fn machine(s: &State) -> Option<Arc<dyn Machine>> {
    let location = s.local.location()?;
    #[cfg(test)]
    if let Some(machine) = &s.autowiki.first_work.machine {
        return Some(machine.clone());
    }
    let tools = job::this_computer_tools(s);
    Some(Arc::new(Repository::new(location, tools)))
}

/// The tool a wiki here would be written with and where it runs, or why none can.
pub fn runner(s: &State) -> Result<(Runner, String), Blocked> {
    let job::Runner {
        harness,
        model,
        effort,
        place,
        blocked,
    } = job::runner(s);
    match blocked {
        Some(blocked) => Err(blocked),
        None => Ok((
            Runner {
                harness,
                model,
                effort,
            },
            place,
        )),
    }
}

/// Makes the clean copy and runs the outline job.
pub fn plan(s: &mut State, tx: &mut Tx) {
    let free = s.autowiki.first_work.task.is_none()
        && matches!(s.autowiki.first, First::None | First::NoPlan(_));
    let (true, Some(machine), Ok(tool)) = (free, machine(s), runner(s)) else {
        return;
    };
    let cancel = Arc::new(AtomicBool::new(false));
    let (send, events) = mpsc::channel();
    let (slots, store) = (s.local.slots.clone(), s.autowiki.store.clone());
    let flag = cancel.clone();
    s.autowiki.first_work.spawn(move || {
        run::plan(&machine, &slots, store.as_ref(), tool, &flag, &send);
    });
    s.autowiki.first_work.task = Some(Task::Plan { cancel, events });
    s.autowiki.first = First::Planning(Planning {
        progress: Vec::new(),
    });
    tx.wake_at(tx.clock() + SOON);
}

/// Leaves the outline, or stops the job that is making it.
pub fn drop_plan(s: &mut State) {
    let wiki = &mut s.autowiki;
    if !matches!(
        wiki.first,
        First::Planning(_) | First::NoPlan(_) | First::Planned(_)
    ) {
        return;
    }
    wiki.first_work.cancel();
    if let Some(Task::Plan { events, .. }) = wiki.first_work.task.take() {
        // An outline may still arrive, with its copy.
        wiki.first_work
            .spawn(move || events.into_iter().for_each(drop));
    }
    wiki.first = First::None;
}

/// Why row `i` can't be written as it is: its name is empty, can't be linked to, or is taken by another row or page,
/// or it has no question.
pub fn row_error(s: &State, i: usize) -> Option<String> {
    let First::Planned(p) = &s.autowiki.first else {
        return None;
    };
    outline::error(&p.rows, i, |title| {
        s.autowiki.find(title).map(|p| p.title())
    })
}

/// **Generate wiki**: writes the rows that are on. Does nothing while a row has an error or none is on.
pub fn generate(s: &mut State, tx: &mut Tx) {
    let First::Planned(p) = &s.autowiki.first else {
        return;
    };
    let ready = p.rows.iter().any(|r| r.on)
        && (0..p.rows.len()).all(|i| row_error(s, i).is_none())
        && s.autowiki.first_work.task.is_none();
    let (true, Some(machine)) = (ready, machine(s)) else {
        return;
    };
    let Some(mut confirming) = s.autowiki.first_work.confirming.take() else {
        return;
    };
    let Some(held) = confirming.held.take() else {
        return;
    };
    let wiki = &mut s.autowiki;
    let First::Planned(p) = std::mem::take(&mut wiki.first) else {
        unreachable!("matched above");
    };
    let off = outline::off(&p.rows, &confirming.off, |title| wiki.taken(title));
    let off = (off != confirming.off).then_some(off);
    let record = record(&p, &held.copy, wiki);
    let run = Arc::new(Run::new(
        machine,
        s.local.slots.clone(),
        wiki.store.clone(),
        others(wiki),
        record,
    ));
    let writer = run.clone();
    wiki.first_work.spawn(move || writer.write_new(held, off));
    watch(wiki, run, Some((p, confirming)), tx);
}

/// The run that writes the rows of `p` that are on, listed after the pages the wiki has.
fn record(p: &Proposed, copy: &CleanCopy, wiki: &Wiki) -> Record {
    let after = wiki
        .pages
        .iter()
        .map(|page| page.order.saturating_add(1))
        .max();
    let pages = p.rows.iter().filter(|row| row.on);
    Record {
        started: now(),
        finished: None,
        runner: p.runner.clone(),
        branch: copy.branch.clone(),
        commit: copy.commit.clone(),
        pages: (after.unwrap_or(0)..)
            .zip(pages)
            .map(|(order, row)| PageRun {
                id: new_id(),
                order,
                plan: Planned {
                    title: row.plan.title.trim().to_owned(),
                    questions: outline::questions(&row.plan).collect(),
                    ..row.plan.clone()
                },
                state: PageState::Waiting,
            })
            .collect(),
        jobs: p.jobs.clone(),
        stopped: None,
    }
}

/// The wiki's pages, by title with their questions in words.
fn others(wiki: &Wiki) -> Vec<(PageId, String, Vec<String>)> {
    let words = |question: &Question| match question {
        Question::Default(id) => outline::default_page(*id)
            .questions
            .iter()
            .map(|q| (*q).to_owned())
            .collect(),
        Question::Own(q) => vec![q.clone()],
    };
    wiki.pages
        .iter()
        .map(|page| {
            let questions = page.questions.iter().flat_map(words).collect();
            (page.id, page.title().to_owned(), questions)
        })
        .collect()
}

/// Shows `run`, whose thread has started.
fn watch(
    wiki: &mut Wiki,
    run: Arc<Run>,
    proposed: Option<(Box<Proposed>, Confirming)>,
    tx: &mut Tx,
) {
    wiki.first = First::Writing(Box::new(Writing {
        record: run.board().record.clone(),
        running: Vec::new(),
        stopping: false,
    }));
    wiki.first_work.task = Some(Task::Write {
        run,
        seen: 0,
        proposed,
    });
    tx.wake_at(tx.clock() + SOON);
}

/// Stops writing. Finished pages stay.
pub fn stop(s: &mut State) {
    if let (First::Writing(writing), Some(Task::Write { run, .. })) =
        (&mut s.autowiki.first, &s.autowiki.first_work.task)
    {
        writing.stopping = true;
        run.cancel();
    }
}

/// Writes only the pages that are missing or failed.
pub fn resume(s: &mut State, tx: &mut Tx) {
    let (First::Paused(record), Some(n), None) = (
        &s.autowiki.first,
        s.autowiki.first_work.paused,
        &s.autowiki.first_work.task,
    ) else {
        return;
    };
    let mut record = (**record).clone();
    let Some(machine) = machine(s) else { return };
    // The tool chosen now: a person may have switched because the other one reached its limit. When none is
    // connected, the old one's own error says what to do.
    if let Ok((runner, _)) = runner(s) {
        record.runner = runner;
    }
    record.stopped = None;
    let wiki = &mut s.autowiki;
    let run = Arc::new(Run::new(
        machine,
        s.local.slots.clone(),
        wiki.store.clone(),
        others(wiki),
        record,
    ));
    let writer = run.clone();
    wiki.first_work.spawn(move || writer.resume(n));
    watch(wiki, run, None, tx);
}

/// Forgets the pages that are missing: the wiki stays as it is.
pub fn dismiss(s: &mut State) {
    let wiki = &mut s.autowiki;
    let (First::Paused(_), Some(n), Some(store), None) = (
        &wiki.first,
        wiki.first_work.paused,
        wiki.store.clone(),
        &wiki.first_work.task,
    ) else {
        return;
    };
    let (send, done) = mpsc::channel();
    wiki.first_work.spawn(move || {
        let _ = send.send(run::dismiss(&store, n));
    });
    wiki.first_work.task = Some(Task::Dismiss(done));
    wiki.first = First::None;
}

/// From `state::poll`. True when something changed on screen.
pub fn poll(s: &mut State, now: f64, tx: &mut Tx) -> bool {
    let changed = match s.autowiki.first_work.task.take() {
        Some(Task::Plan { cancel, events }) => poll_plan(s, cancel, events, tx),
        Some(Task::Write {
            run,
            seen,
            proposed,
        }) => poll_run(s, run, seen, proposed, tx),
        Some(Task::Dismiss(done)) => poll_dismiss(s, done, tx),
        None => match s.autowiki.first {
            First::Planned(_) => estimate(&mut s.autowiki),
            First::Elsewhere(_) => poll_elsewhere(&mut s.autowiki, now, tx),
            _ => false,
        },
    };
    if s.autowiki.first_work.task.is_some() {
        tx.wake_at(now + SOON);
    }
    changed
}

fn poll_plan(
    s: &mut State,
    cancel: Arc<AtomicBool>,
    events: mpsc::Receiver<PlanEvent>,
    tx: &mut Tx,
) -> bool {
    let mut changed = false;
    loop {
        match events.try_recv() {
            Ok(PlanEvent::Progress(line)) => {
                if let First::Planning(planning) = &mut s.autowiki.first {
                    planning.progress.push(line);
                    let old = planning.progress.len().saturating_sub(LINES);
                    planning.progress.drain(..old);
                    changed = true;
                }
            }
            Ok(PlanEvent::Done(Ok(made))) => {
                propose(s, *made);
                return true;
            }
            Ok(PlanEvent::Done(Err(why))) => {
                s.autowiki.first = First::NoPlan(why);
                return true;
            }
            Ok(PlanEvent::Unfinished) => {
                show_what_is_saved(&mut s.autowiki, tx);
                return true;
            }
            Err(mpsc::TryRecvError::Empty) => {
                s.autowiki.first_work.task = Some(Task::Plan { cancel, events });
                return changed;
            }
            Err(mpsc::TryRecvError::Disconnected) => {
                s.autowiki.first = First::NoPlan("Slice couldn't make the outline.".into());
                return true;
            }
        }
    }
}

fn propose(s: &mut State, made: Made) {
    let wiki = &mut s.autowiki;
    let project_kind = made.outline.project_kind.clone();
    let rows = outline::rows(made.outline, &made.off, |title| wiki.taken(title));
    wiki.first = First::Planned(Box::new(Proposed {
        copy: made.held.copy.clone(),
        runner: made.runner,
        place: made.place,
        project_kind,
        rows,
        jobs: made.jobs,
        minutes: None,
    }));
    wiki.first_work.confirming.replace(Some(Confirming {
        held: Some(made.held),
        off: made.off,
        pace: made.pace,
    }));
    estimate(wiki);
}

/// The minutes for the rows that are on now.
fn estimate(wiki: &mut Wiki) -> bool {
    let confirming = wiki.first_work.confirming.borrow();
    let (First::Planned(p), Some(confirming)) = (&mut wiki.first, &*confirming) else {
        return false;
    };
    let on = p.rows.iter().filter(|row| row.on).count();
    let minutes = confirming.pace.and_then(|pace| pace.minutes(on));
    std::mem::replace(&mut p.minutes, minutes) != minutes
}

fn poll_run(
    s: &mut State,
    run: Arc<Run>,
    seen: u64,
    proposed: Option<(Box<Proposed>, Confirming)>,
    tx: &mut Tx,
) -> bool {
    let (version, record, running, loose, end) = {
        let mut board = run.board();
        if board.version == seen {
            drop(board);
            s.autowiki.first_work.task = Some(Task::Write {
                run,
                seen,
                proposed,
            });
            return false;
        }
        (
            board.version,
            board.record.clone(),
            board.running.clone(),
            std::mem::take(&mut board.loose),
            board.end.take(),
        )
    };
    let before = match &s.autowiki.first {
        First::Writing(writing) => writing.record.done(),
        _ => 0,
    };
    let refused = keep_loose(&mut s.autowiki, loose, &run);
    let record = if refused {
        run.board().record.clone()
    } else {
        record
    };
    let done = record.done();
    match end {
        None => {
            if let First::Writing(writing) = &mut s.autowiki.first {
                writing.record = record;
                writing.running = running;
                writing.stopping = run.cancelled();
            }
            s.autowiki.first_work.task = Some(Task::Write {
                run,
                seen: version,
                proposed,
            });
            if done != before {
                s.autowiki.refresh();
                tx.request_poll();
            }
        }
        Some(End::Over) => finish(s, record, tx),
        Some(End::Elsewhere) => {
            show_what_is_saved(&mut s.autowiki, tx);
        }
        Some(End::Unclaimed(why)) => {
            show_what_is_saved(&mut s.autowiki, tx);
            s.toast(format!("Couldn't go on with the wiki: {why}"), true, tx);
        }
        Some(End::Unsaved { why, held, off }) => {
            if let Some((outline, confirming)) = proposed {
                s.autowiki.first = First::Planned(outline);
                s.autowiki.first_work.confirming.replace(Some(Confirming {
                    held: Some(held),
                    off: off.unwrap_or(confirming.off),
                    ..confirming
                }));
            }
            s.toast(format!("The wiki wasn't started: {why}"), true, tx);
        }
    }
    true
}

/// Adds the finished pages of a wiki in memory. True when one was refused, which its run then says.
fn keep_loose(wiki: &mut Wiki, loose: Vec<slice_core::wiki::Page>, run: &Run) -> bool {
    let mut refused = false;
    for page in loose {
        let id = page.id;
        if let Err(refusal) = wiki.keep(page) {
            refused = true;
            run.board().change(|board| {
                if let Some(page) = board.record.pages.iter_mut().find(|p| p.id == id) {
                    page.state = PageState::Failed {
                        why: run::not_saved(refusal),
                    };
                }
            });
        }
    }
    refused
}

/// This window's part in a run is over. Finds the run again when pages are missing, and reads its pages.
fn show_what_is_saved(wiki: &mut Wiki, tx: &mut Tx) {
    wiki.first = First::None;
    wiki.look_for_run();
    wiki.refresh();
    tx.request_poll();
}

/// The run's threads are done with it.
fn finish(s: &mut State, record: Record, tx: &mut Tx) {
    show_what_is_saved(&mut s.autowiki, tx);
    if !record.unfinished() {
        s.toast("Your wiki is ready", false, tx);
    } else if s.autowiki.store.is_none() {
        // Nothing to resume in memory, so this is the only word on the missing pages.
        let missing = record.pages.len() - record.done();
        let pages = if missing == 1 {
            "page wasn't"
        } else {
            "pages weren't"
        };
        let why = record
            .stopped
            .map(|why| format!(" {why}"))
            .unwrap_or_default();
        s.toast(format!("{missing} {pages} written.{why}"), true, tx);
    }
}

fn poll_dismiss(s: &mut State, done: mpsc::Receiver<Result<bool, String>>, tx: &mut Tx) -> bool {
    match done.try_recv() {
        Err(mpsc::TryRecvError::Empty) => {
            s.autowiki.first_work.task = Some(Task::Dismiss(done));
            return false;
        }
        Ok(Ok(_)) => {}
        Ok(Err(why)) => s.toast(
            format!("Couldn't forget the missing pages: {why}"),
            true,
            tx,
        ),
        Err(mpsc::TryRecvError::Disconnected) => {}
    }
    // Anything read since the press may be the record from before.
    s.autowiki_ui.last_run = None;
    show_what_is_saved(&mut s.autowiki, tx);
    true
}

/// Follows a run in another window; when that ends, or its Slice does, shows what is on disk.
fn poll_elsewhere(wiki: &mut Wiki, now: f64, tx: &mut Tx) -> bool {
    let mut changed = false;
    // The demo's wiki has a run elsewhere to show, and no folder to follow it in.
    if wiki.store.is_some() && now >= wiki.first_work.next_look {
        wiki.first_work.next_look = now + ELSEWHERE_EVERY;
        let before = std::mem::take(&mut wiki.first);
        wiki.look_for_run();
        changed = match (&before, &wiki.first) {
            (First::Elsewhere(old), First::Elsewhere(new)) => old != new,
            _ => true,
        };
        if changed {
            wiki.refresh();
            tx.request_poll();
        }
    }
    if wiki.store.is_some() && matches!(wiki.first, First::Elsewhere(_)) {
        tx.wake_at(wiki.first_work.next_look);
    }
    changed
}
