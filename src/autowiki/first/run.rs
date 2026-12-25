//! The threads behind a first wiki. [`plan`] makes the outline; a [`Run`] writes the pages. They save as they go and
//! never wait for the interface, so they also finish while another repository is open.

use super::super::record::{PageRun, PageState, Record};
use super::super::{Refusal, RunFile, Store, now};
use super::outline::Pace;
use crate::local::{Backend, Location};
use crate::slots::{MAX_RUNNING, Slots};
use slice_core::harness::Tools;
use slice_core::job::{JobError, JobErrorKind};
use slice_core::wiki::copy::CleanCopy;
use slice_core::wiki::judge::{JudgeRequest, Judged};
use slice_core::wiki::plan::{JobUse, Outline, PlanRequest, Planned, Runner, Worked};
use slice_core::wiki::revise::{ReviseRequest, Revised};
use slice_core::wiki::setup::{DefaultId, Setup};
use slice_core::wiki::write::{PageRequest, WrittenPage};
use slice_core::wiki::{Origin, Page, PageId, Signed, Text, Written};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, mpsc};

/// What a wiki's threads ask of the machine that holds the repository: [`Repository`], or a test's stand-in.
pub trait Machine: Send + Sync {
    fn connect(&self) -> Result<(), String>;
    /// The connection there is now, by a number of its own. A copy made over another one is gone: its host removed it.
    fn connection(&self) -> Option<u64>;
    fn copy(&self, at: Option<&str>) -> Result<CleanCopy, String>;
    fn remove(&self, copy: &CleanCopy);
    fn plan(
        &self,
        request: PlanRequest,
        cancel: &AtomicBool,
        on_progress: &mut dyn FnMut(&str),
    ) -> Worked<Outline>;
    fn page(
        &self,
        request: PageRequest,
        cancel: &AtomicBool,
        on_progress: &mut dyn FnMut(&str),
    ) -> Worked<WrittenPage>;
    fn judge(
        &self,
        request: JudgeRequest,
        cancel: &AtomicBool,
        on_progress: &mut dyn FnMut(&str),
    ) -> Worked<Judged>;
    fn revise(
        &self,
        request: ReviseRequest,
        cancel: &AtomicBool,
        on_progress: &mut dyn FnMut(&str),
    ) -> Worked<Revised>;
}

/// A real repository.
pub struct Repository {
    backend: Backend,
    path: PathBuf,
    tools: Tools,
}

impl Repository {
    pub fn new(location: &Location, tools: Tools) -> Repository {
        Repository {
            backend: location.backend(),
            path: location.path().to_owned(),
            tools,
        }
    }
}

impl Machine for Repository {
    fn connect(&self) -> Result<(), String> {
        self.backend.connect()
    }

    fn connection(&self) -> Option<u64> {
        match &self.backend {
            Backend::Local => Some(0),
            Backend::Remote(client) => client.connection_id(),
        }
    }

    fn copy(&self, at: Option<&str>) -> Result<CleanCopy, String> {
        self.backend.wiki_copy(&self.path, at)
    }

    fn remove(&self, copy: &CleanCopy) {
        // One that stays is removed at the next start.
        let _ = self.backend.wiki_remove(copy);
    }

    fn plan(
        &self,
        request: PlanRequest,
        cancel: &AtomicBool,
        on_progress: &mut dyn FnMut(&str),
    ) -> Worked<Outline> {
        self.backend
            .wiki_plan(&self.tools, request, cancel, on_progress)
    }

    fn page(
        &self,
        request: PageRequest,
        cancel: &AtomicBool,
        on_progress: &mut dyn FnMut(&str),
    ) -> Worked<WrittenPage> {
        self.backend
            .wiki_page(&self.tools, request, cancel, on_progress)
    }

    fn judge(
        &self,
        request: JudgeRequest,
        cancel: &AtomicBool,
        on_progress: &mut dyn FnMut(&str),
    ) -> Worked<Judged> {
        self.backend
            .wiki_judge(&self.tools, request, cancel, on_progress)
    }

    fn revise(
        &self,
        request: ReviseRequest,
        cancel: &AtomicBool,
        on_progress: &mut dyn FnMut(&str),
    ) -> Worked<Revised> {
        self.backend
            .wiki_revise(&self.tools, request, cancel, on_progress)
    }
}

/// A clean copy, removed when this is dropped. That runs Git, so drop it on a thread.
pub struct Held {
    machine: Arc<dyn Machine>,
    /// What the copy was made over ([`Machine::connection`]).
    over: Option<u64>,
    pub copy: CleanCopy,
}

impl Held {
    pub fn make(machine: &Arc<dyn Machine>, at: Option<&str>) -> Result<Held, String> {
        machine.connect()?;
        Ok(Held {
            // Asked first: a copy that a newer connection made after all is only made once more.
            over: machine.connection(),
            copy: machine.copy(at)?,
            machine: machine.clone(),
        })
    }

    /// The host went away since, and took the copy with it. It may be back.
    fn gone(&self) -> bool {
        self.over.is_none() || self.machine.connection() != self.over
    }
}

impl Drop for Held {
    fn drop(&mut self) {
        self.machine.remove(&self.copy);
    }
}

/// The copy a run's threads read, made again at the same commit when its host went away.
pub struct SharedCopy(Mutex<Arc<Held>>);

/// What a job that reads the copy needs to know of its run.
pub trait Stops {
    fn cancelled(&self) -> bool;
    /// Slice stops the run itself: `why` stays with its record, unless a person stopped it first.
    fn halt(&self, why: String);
}

impl SharedCopy {
    pub fn new(held: Held) -> SharedCopy {
        SharedCopy(Mutex::new(Arc::new(held)))
    }

    /// Runs `job` on the copy. Once more when the host goes away meanwhile.
    pub fn ask<T>(
        &self,
        run: &impl Stops,
        mut job: impl FnMut(&CleanCopy) -> Result<T, JobError>,
    ) -> Result<(T, Arc<Held>), JobError> {
        let mut held = self.current(run)?;
        let mut result = job(&held.copy);
        if result
            .as_ref()
            .is_err_and(|e| e.kind == JobErrorKind::Failed)
            && !run.cancelled()
            && held.gone()
        {
            held = self.current(run)?;
            result = job(&held.copy);
        }
        result.map(|answer| (answer, held))
    }

    /// A host that can't be reached stops the run: no other page would fare better.
    fn current(&self, run: &impl Stops) -> Result<Arc<Held>, JobError> {
        let mut held = lock(&self.0);
        if held.gone() {
            // The other page's thread has just tried.
            if run.cancelled() {
                return Err(failure("Stopped.".into()));
            }
            match Held::make(&held.machine, Some(&held.copy.commit)) {
                Ok(new) => *held = Arc::new(new),
                Err(why) => {
                    run.halt(why.clone());
                    return Err(failure(why));
                }
            }
        }
        Ok(held.clone())
    }
}

pub fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

pub fn why(refusal: Refusal) -> String {
    match refusal {
        Refusal::Failed(why) => why,
        Refusal::Newer => "a newer Slice saved it".into(),
        Refusal::TitleTaken(title) => format!("you already have a page named {title}"),
        Refusal::Changed | Refusal::Deleted => "it changed meanwhile".into(),
    }
}

// ---------------------------------------------------------------------------
// The outline

pub enum PlanEvent {
    Progress(String),
    Done(Result<Box<Made>, String>),
    /// There is a run with pages missing, which this window hadn't seen. No job ran.
    Unfinished,
}

/// An outline, and what confirming it needs.
pub struct Made {
    pub held: Held,
    pub runner: Runner,
    pub place: String,
    pub outline: Outline,
    pub jobs: Vec<JobUse>,
    /// The default pages switched off in the setup.
    pub off: Vec<DefaultId>,
    pub pace: Option<Pace>,
}

/// Makes the clean copy and runs the outline job, with a tool and at the place that [`super::runner`] gave. The last
/// event is `Done` or `Unfinished`.
pub fn plan(
    machine: &Arc<dyn Machine>,
    slots: &Slots,
    store: Option<&Store>,
    (runner, place): (Runner, String),
    cancel: &AtomicBool,
    events: &mpsc::Sender<PlanEvent>,
) {
    let run = store.and_then(Store::last_run);
    if run.is_some_and(|run| run.record.unfinished()) {
        let _ = events.send(PlanEvent::Unfinished);
        return;
    }
    let make = || {
        let setup = store.map_or_else(|| Ok(Setup::default()), Store::effective_setup)?;
        let held = Held::make(machine, None)?;
        let slot = slots.wait(cancel).ok_or("Stopped.")?;
        let request = PlanRequest::new(held.copy.clone(), runner.clone(), &setup);
        let worked = machine.plan(request, cancel, &mut |line| {
            let _ = events.send(PlanEvent::Progress(line.to_owned()));
        });
        drop(slot);
        let runs = store.map(Store::every_run).unwrap_or_default();
        Ok(Box::new(Made {
            held,
            runner,
            place,
            outline: worked.result.map_err(|e| e.message)?,
            jobs: worked.jobs,
            off: setup.off,
            pace: Pace::of(runs.iter().map(|r| r.jobs.as_slice())),
        }))
    };
    let _ = events.send(PlanEvent::Done(make()));
}

// ---------------------------------------------------------------------------
// The pages

/// Writes the missing pages of one [`Record`], and tells the interface through its [`Board`].
pub struct Run {
    pub machine: Arc<dyn Machine>,
    pub slots: Slots,
    /// `None`: the wiki lives in memory. The interface adds the finished pages to it.
    pub store: Option<Store>,
    /// The pages the wiki has already, by title with their questions.
    pub others: Vec<(PageId, String, Vec<String>)>,
    cancel: AtomicBool,
    board: Mutex<Board>,
    /// The record's file, held until the run ends. Locked while it is written, so an older state never lands last.
    file: Mutex<Option<RunFile>>,
}

/// Where a run stands, for the interface. Locked only for moments.
pub struct Board {
    pub record: Record,
    /// The pages being written now, each with what its job is doing.
    pub running: Vec<(PageId, String)>,
    /// Finished pages of a wiki in memory, until the interface takes them.
    pub loose: Vec<Page>,
    /// Counts the changes.
    pub version: u64,
    pub end: Option<End>,
}

/// How a run ended.
pub enum End {
    /// `Board::record` says how far it got.
    Over,
    /// Another window is writing this wiki, or the run is gone.
    Elsewhere,
    /// The run couldn't be taken over: why. It stays as it was.
    Unclaimed(String),
    /// Nothing was started: the setup or the record couldn't be saved. The outline's copy is still there.
    Unsaved {
        why: String,
        held: Held,
        /// What the setup switches off now, when that much was saved.
        off: Option<Vec<DefaultId>>,
    },
}

impl Board {
    /// The next page nobody writes yet.
    fn next(&self) -> Option<usize> {
        self.record.pages.iter().position(|p| {
            p.state == PageState::Waiting && !self.running.iter().any(|(id, _)| *id == p.id)
        })
    }

    pub fn change<T>(&mut self, change: impl FnOnce(&mut Board) -> T) -> T {
        self.version += 1;
        change(self)
    }
}

/// Ends its run also when a thread panicked, so the interface never waits for one that is gone.
struct Ending<'a>(&'a Run);

impl Drop for Ending<'_> {
    fn drop(&mut self) {
        self.0.close(End::Over);
    }
}

impl Stops for Run {
    fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::Acquire)
    }

    fn halt(&self, why: String) {
        self.board().change(|board| {
            if !self.cancel.swap(true, Ordering::AcqRel) {
                board.record.stopped = Some(why);
            }
        });
    }
}

impl Run {
    pub fn new(
        machine: Arc<dyn Machine>,
        slots: Slots,
        store: Option<Store>,
        others: Vec<(PageId, String, Vec<String>)>,
        record: Record,
    ) -> Run {
        Run {
            machine,
            slots,
            store,
            others,
            cancel: AtomicBool::new(false),
            board: Mutex::new(Board {
                record,
                running: Vec::new(),
                loose: Vec::new(),
                version: 0,
                end: None,
            }),
            file: Mutex::new(None),
        }
    }

    pub fn board(&self) -> MutexGuard<'_, Board> {
        lock(&self.board)
    }

    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::Release);
    }

    /// Writes every page of a confirmed outline from the copy it was made from. `off`: the default pages to switch
    /// off in the setup, when that changed.
    pub fn write_new(&self, held: Held, off: Option<Vec<DefaultId>>) {
        let _ending = Ending(self);
        if let Some(store) = &self.store {
            // It opened this outline before another window began to write. A stopped wiki counts too: two runs would write,
            // and pay for, the same pages.
            if store.last_run().is_some_and(|run| run.record.unfinished()) {
                return self.close(End::Elsewhere);
            }
            if let Some(off) = &off
                && let Err(why) = switch_off(store, off)
            {
                let off = None;
                return self.close(End::Unsaved { why, held, off });
            }
            let record = self.board().record.clone();
            match store.new_run(&record).map_err(why) {
                Ok(file) => *lock(&self.file) = Some(file),
                Err(why) => return self.close(End::Unsaved { why, held, off }),
            }
        }
        self.write(held);
    }

    /// Goes on with run `n`: writes its missing and failed pages.
    pub fn resume(&self, n: u32) {
        let _ending = Ending(self);
        let Some(store) = &self.store else { return };
        let (file, mut record) = match claim(store, n) {
            Ok(Some(run)) => run,
            Ok(None) => return self.close(End::Elsewhere),
            Err(refusal) => return self.close(End::Unclaimed(why(refusal))),
        };
        if over(&record) {
            return self.close(End::Elsewhere);
        }
        record.runner = self.board().record.runner.clone();
        record.stopped = None;
        record.finished = None;
        for page in &mut record.pages {
            if matches!(page.state, PageState::Failed { .. }) {
                page.state = PageState::Waiting;
            }
        }
        *lock(&self.file) = Some(file);
        let (commit, missing) = (record.commit.clone(), record.unfinished());
        self.board().change(|board| board.record = record);
        self.save_record();
        if !missing {
            return self.settle_all();
        }
        match Held::make(&self.machine, Some(&commit)) {
            Ok(held) => {
                self.board().change(|board| {
                    // Nothing describes the old commit yet.
                    if board.record.done() == 0 {
                        board.record.commit = held.copy.commit.clone();
                    }
                });
                self.write(held);
            }
            Err(why) => {
                self.halt(why);
                self.save_record();
            }
        }
    }

    /// Two at once, then what is left to do when no page waits any more.
    fn write(&self, held: Held) {
        let held = SharedCopy::new(held);
        std::thread::scope(|scope| {
            for _ in 0..MAX_RUNNING {
                scope.spawn(|| self.work(&held));
            }
        });
        self.settle_all();
        // The interface needn't wait until the copy is removed.
        self.close(End::Over);
    }

    fn work(&self, held: &SharedCopy) {
        while self.board().next().is_some() {
            let Some(_slot) = self.slots.wait(&self.cancel) else {
                return;
            };
            let Some(i) = self.start_next() else { return };
            self.write_page(i, held);
        }
    }

    fn start_next(&self) -> Option<usize> {
        let mut board = self.board();
        let i = board.next()?;
        let id = board.record.pages[i].id;
        board.change(|board| board.running.push((id, String::new())));
        Some(i)
    }

    fn write_page(&self, i: usize, shared: &SharedCopy) {
        let state = match self.jobs(i, shared) {
            Ok((written, held)) => self.save_page(i, written, &held.copy),
            Err(e) => match e.kind {
                JobErrorKind::Limited | JobErrorKind::SignedOut | JobErrorKind::NotInstalled => {
                    self.halt(e.message);
                    PageState::Waiting
                }
                _ if self.cancelled() => PageState::Waiting,
                _ => PageState::Failed { why: e.message },
            },
        };
        self.board().change(|board| {
            let page = &mut board.record.pages[i];
            page.state = state;
            board.running.retain(|(id, _)| *id != page.id);
        });
        self.save_record();
    }

    /// Page `i`'s jobs, and the copy they read. They run once more when the host goes away meanwhile, and not at all
    /// when a person has made a page with this title since: it couldn't be saved.
    fn jobs(&self, i: usize, shared: &SharedCopy) -> Result<(WrittenPage, Arc<Held>), JobError> {
        let page = self.board().record.pages[i].clone();
        let taken = |store: &Store| store.title_taken(page.id, &page.plan.title);
        if let Some(title) = self.store.as_ref().and_then(taken) {
            return Err(failure(not_saved(Refusal::TitleTaken(title))));
        }
        shared.ask(self, |copy| self.ask(i, copy))
    }

    /// Page `i`'s jobs from `copy`, counted in the record whatever came of them.
    fn ask(&self, i: usize, copy: &CleanCopy) -> Result<WrittenPage, JobError> {
        let setup = self
            .store
            .as_ref()
            .map_or_else(|| Ok(Setup::default()), Store::effective_setup);
        let setup = setup.map_err(|message| JobError {
            kind: JobErrorKind::Failed,
            message,
        })?;
        let (id, request) = {
            let board = self.board();
            let pages = &board.record.pages;
            let planned = pages
                .iter()
                .filter(|p| p.id != pages[i].id)
                .map(|p| (p.plan.title.clone(), p.plan.questions.clone()));
            let written = self
                .others
                .iter()
                .filter(|(id, ..)| pages.iter().all(|p| p.id != *id))
                .map(|(_, title, questions)| (title.clone(), questions.clone()));
            let request = PageRequest {
                copy: copy.clone(),
                runner: board.record.runner.clone(),
                page: pages[i].plan.clone(),
                others: planned.chain(written).collect(),
                skip: setup.skip,
                instructions: setup.instructions,
                notes: setup.notes,
            };
            (pages[i].id, request)
        };
        let worked = self.machine.page(request, &self.cancel, &mut |line| {
            self.board().change(|board| {
                if let Some((_, doing)) = board.running.iter_mut().find(|(page, _)| *page == id) {
                    line.clone_into(doing);
                }
            });
        });
        self.board()
            .change(|board| board.record.jobs.extend(worked.jobs));
        worked.result
    }

    fn save_page(&self, i: usize, written: WrittenPage, copy: &CleanCopy) -> PageState {
        let (run, runner) = {
            let board = self.board();
            (board.record.pages[i].clone(), board.record.runner.clone())
        };
        let removed = written.removed.clone();
        let page = written_page(
            run.id,
            &run.plan,
            run.order,
            written,
            &copy.commit,
            runner,
            Vec::new(),
        );
        let saved = match &self.store {
            Some(store) => store.create(&page),
            None => {
                self.board().change(|board| board.loose.push(page));
                Ok(())
            }
        };
        match saved {
            Ok(()) => PageState::Done { removed },
            Err(refusal) => PageState::Failed {
                why: not_saved(refusal),
            },
        }
    }

    fn settle_all(&self) {
        let record = self.board().change(|board| {
            let settled = |p: &PageRun| p.state != PageState::Waiting;
            if board.record.pages.iter().all(settled) {
                board.record.finished = Some(now());
            }
            board.record.clone()
        });
        self.save_record();
        if let Some(store) = &self.store
            && !record.unfinished()
        {
            save_processed(store, &record);
        }
    }

    /// A record that can't be saved is no reason to stop: the pages are, and going on finds them by their ids.
    fn save_record(&self) {
        let file = lock(&self.file);
        let record = self.board().record.clone();
        if let Some(file) = &*file {
            let _ = file.write(&record);
        }
    }

    /// Lets go of the record's file, then says how the run ended, once.
    fn close(&self, end: End) {
        *lock(&self.file) = None;
        self.board().change(|board| {
            board.running.clear();
            board.end.get_or_insert(end);
        });
    }
}

pub fn failure(message: String) -> JobError {
    JobError {
        kind: JobErrorKind::Failed,
        message,
    }
}

/// AutoWiki, signing now.
pub fn autowiki() -> Signed {
    Signed {
        name: "AutoWiki".into(),
        initials: "AW".into(),
        at: now(),
    }
}

/// The page a page job wrote at `commit`, with its first revision. `prs`: the merged pull requests behind it.
pub fn written_page(
    id: PageId,
    plan: &Planned,
    order: u32,
    written: WrittenPage,
    commit: &str,
    runner: Runner,
    prs: Vec<u32>,
) -> Page {
    let text = Text {
        title: plan.title.clone(),
        body: written.body,
        summary: String::new(),
    };
    let origin = Origin::AutoWiki(Written {
        prs,
        commit: commit.to_owned(),
        tool: runner.harness,
        model: runner.model,
    });
    Page {
        questions: plan.stored_questions(),
        baseline: Some(commit.to_owned()),
        lines_at: None,
        sources: written.sources,
        reasons: written.reasons,
        gaps: written.gaps,
        ..Page::new(id, &plan.group, order, text, autowiki(), origin)
    }
}

/// What the person sees when a page couldn't be saved.
pub fn not_saved(refusal: Refusal) -> String {
    match refusal {
        Refusal::TitleTaken(title) => format!("You already have a page named {title}."),
        other => format!("Slice couldn't save the page: {}.", why(other)),
    }
}

/// Saves which default pages the setup switches off.
fn switch_off(store: &Store, off: &[DefaultId]) -> Result<(), String> {
    store
        .change_setup(|setup| setup.off = off.to_vec())
        .map_err(why)
}

/// Run `n` and its file, held. A page saved just before Slice died is done, though the record doesn't say so.
fn claim(store: &Store, n: u32) -> Result<Option<(RunFile, Record)>, Refusal> {
    let Some((file, mut record)) = store.claim_run(n)? else {
        return Ok(None);
    };
    for page in &mut record.pages {
        if !matches!(page.state, PageState::Done { .. }) && store.has_page(page.id) {
            page.state = PageState::Done {
                removed: Vec::new(),
            };
        }
    }
    Ok(Some((file, record)))
}

/// Another window finished or dismissed it since this one showed it.
fn over(record: &Record) -> bool {
    record.finished.is_some() && !record.unfinished()
}

/// Forgets the missing pages of run `n`: the wiki is complete as it is. False when another window has the run.
pub fn dismiss(store: &Store, n: u32) -> Result<bool, String> {
    let Some((file, mut record)) = claim(store, n).map_err(why)? else {
        return Ok(false);
    };
    if over(&record) {
        return Ok(true);
    }
    record
        .pages
        .retain(|p| matches!(p.state, PageState::Done { .. }));
    record.stopped = None;
    record.finished = Some(now());
    file.write(&record).map_err(why)?;
    if !record.pages.is_empty() {
        save_processed(store, &record);
    }
    Ok(true)
}

/// Where updates start from. Without it, each page still says which commit it describes.
fn save_processed(store: &Store, record: &Record) {
    let _ = store.bring_to(&record.branch, &record.commit);
}
