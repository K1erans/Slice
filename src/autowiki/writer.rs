//! The thread that writes a wiki's files, so the interface never waits for the disk or for another window's lock.
//!
//! One per wiki, started by its first job. It takes jobs in the order they were given, and what each did comes back
//! in that order: a draft is never written after the page it became was saved. Dropping it finishes what is queued.

use std::sync::mpsc::{Receiver, Sender, TryRecvError, channel};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;
use std::time::Instant;

use super::store::{Draft, DraftFile, Refusal, Saved, Store, Trouble};
use super::{After, Ask, reason};
use slice_core::wiki::Page;

/// The wiki as it is on disk: its pages, what couldn't be read, and its updates.
pub(super) struct Look {
    /// It is from this moment or later.
    pub begun: Instant,
    pub pages: Vec<Page>,
    pub trouble: Trouble,
    pub updates: Saved,
}

impl Look {
    pub fn at(store: &Store) -> Look {
        let begun = Instant::now();
        let (pages, trouble) = store.load(Vec::new());
        Look {
            begun,
            pages,
            trouble,
            updates: store.saved(),
        }
    }
}

type Job = Box<dyn FnOnce(&Store) -> Done + Send>;

/// What a job did.
pub(super) enum Done {
    /// A page changed, or not. Either way with the pages as they are now: other windows save too.
    Change(Result<After, Refusal>, Look),
    /// A draft was written, or why not.
    Draft(Result<(), String>),
    Looked(Look),
    /// Something beside the pages was changed, with what to say of it, or why not.
    Kept(Result<Option<String>, Refusal>, Look),
    Dropped,
    /// The thread is gone, and every job it had with it.
    Stopped,
}

/// Where an editor's draft is kept, shared with the jobs that write it. Empty until the first one does.
#[derive(Clone, Debug, Default)]
pub struct Slot(Arc<Mutex<Option<DraftFile>>>);

impl Slot {
    /// The place of a draft found on disk.
    pub fn holding(file: DraftFile) -> Slot {
        Slot(Arc::new(Mutex::new(Some(file))))
    }

    fn file(&self) -> MutexGuard<'_, Option<DraftFile>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn write(&self, store: &Store, draft: &Draft) -> std::io::Result<()> {
        let mut held = self.file();
        let file = match held.take() {
            Some(file) => file,
            None => store.new_draft()?,
        };
        held.insert(file).write(draft)
    }

    fn remove(&self) {
        if let Some(file) = self.file().take() {
            file.remove();
        }
    }
}

pub(super) struct Writer {
    /// `None` only while it is dropped.
    jobs: Option<Sender<Job>>,
    done: Receiver<Done>,
    thread: Option<JoinHandle<()>>,
    /// Jobs given whose outcome nobody took yet.
    waiting: usize,
}

impl Writer {
    pub fn new(store: Store) -> Writer {
        let (jobs, inbox) = channel::<Job>();
        let (outbox, done) = channel();
        let thread = std::thread::spawn(move || {
            for job in inbox {
                // Nobody listens any more when the window closes; the rest is still written.
                let _ = outbox.send(job(&store));
            }
        });
        Writer {
            jobs: Some(jobs),
            done,
            thread: Some(thread),
            waiting: 0,
        }
    }

    /// Makes a change to a page. The draft it was typed in goes once it is saved.
    pub fn change(&mut self, ask: Ask, draft: Slot) {
        self.give(Box::new(move |store| {
            let saved = ask.save(store);
            if saved.is_ok() {
                draft.remove();
            }
            Done::Change(saved, Look::at(store))
        }));
    }

    pub fn write_draft(&mut self, slot: Slot, draft: Draft) {
        self.give(Box::new(move |store| {
            Done::Draft(slot.write(store, &draft).map_err(|e| reason(&e)))
        }));
    }

    pub fn drop_draft(&mut self, slot: Slot) {
        self.give(Box::new(move |_| {
            slot.remove();
            Done::Dropped
        }));
    }

    /// Changes something beside the pages: a setting, an offered page.
    pub fn keep(
        &mut self,
        change: impl FnOnce(&Store) -> Result<Option<String>, Refusal> + Send + 'static,
    ) {
        self.give(Box::new(move |store| {
            let kept = change(store);
            Done::Kept(kept, Look::at(store))
        }));
    }

    pub fn look(&mut self) {
        self.give(Box::new(|store| Done::Looked(Look::at(store))));
    }

    /// Makes the disk slow: nothing given from now on starts until what this returns is dropped.
    #[cfg(test)]
    pub fn stall(&mut self) -> Sender<()> {
        let (gate, opened) = channel();
        self.give(Box::new(move |_| {
            let _ = opened.recv();
            Done::Dropped
        }));
        gate
    }

    fn give(&mut self, job: Job) {
        // When the thread is gone, `next` finds out.
        if let Some(jobs) = &self.jobs {
            let _ = jobs.send(job);
        }
        self.waiting += 1;
    }

    pub fn busy(&self) -> bool {
        self.waiting > 0
    }

    /// The next outcome, if there is one; with `wait`, once there is. `None` when nothing is queued.
    pub fn next(&mut self, wait: bool) -> Option<Done> {
        if !self.busy() {
            return None;
        }
        let done = if wait {
            self.done.recv().map_err(|_| TryRecvError::Disconnected)
        } else {
            self.done.try_recv()
        };
        match done {
            Ok(done) => {
                self.waiting -= 1;
                Some(done)
            }
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => {
                self.waiting = 0;
                Some(Done::Stopped)
            }
        }
    }
}

impl Drop for Writer {
    fn drop(&mut self) {
        self.jobs = None;
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}
