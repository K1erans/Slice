//! The run queue: each run is one rule's actions on one pull request head, executed in order on its own worker
//! thread. A run takes a place from [`Slots`]; the rest wait in order, and the next free place is theirs. Dropping
//! [`Runs`] (Slice quitting) cancels every running action.

use crate::automations::store::Outcome;
use crate::automations::work::{self, Ctx, Target};
use crate::automations::{Action, Event, Rule};
use crate::jobs::Trigger;
use crate::slots::{Slot, Slots};
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::thread;

/// What runs one action on a worker thread: [`work::run`], or a test's fake.
pub type Worker =
    Arc<dyn Fn(&Ctx, &Target, &Action, &Trigger, &AtomicBool) -> Outcome + Send + Sync>;

pub fn real() -> Worker {
    Arc::new(work::run)
}

/// One rule fired on one head: its actions with the log entry each one updates.
pub struct Run {
    /// The repository ("owner/name") whose ledger holds the log entries.
    pub repo: String,
    pub rule: Rule,
    pub event: Event,
    pub target: Target,
    pub ctx: Ctx,
    /// One log entry id per action, in order.
    pub entries: Vec<u64>,
}

/// A log entry's new outcome.
pub struct Update {
    pub repo: String,
    pub entry: u64,
    pub outcome: Outcome,
}

struct Active {
    run: Run,
    cancel: Arc<AtomicBool>,
    /// (action index, outcome) as the worker reports them.
    updates: mpsc::Receiver<(usize, Outcome)>,
    /// Cancelled from here: its entries are already final and late updates are ignored. Its thread holds its
    /// slot until it returns.
    stopped: bool,
}

#[derive(Default)]
pub struct Runs {
    queue: VecDeque<Run>,
    active: Vec<Active>,
}

impl Drop for Runs {
    fn drop(&mut self) {
        for a in &self.active {
            a.cancel.store(true, Ordering::Release);
        }
    }
}

impl Runs {
    pub fn push(&mut self, run: Run) {
        self.queue.push_back(run);
    }

    /// Something is queued or running.
    pub fn busy(&self) -> bool {
        !self.queue.is_empty() || !self.active.is_empty()
    }

    /// The log entries of `repo` that a run still owns (queued, or running and not stopped).
    pub fn owned(&self, repo: &str) -> Vec<u64> {
        let active = self.active.iter().filter(|a| !a.stopped).map(|a| &a.run);
        self.queue
            .iter()
            .chain(active)
            .filter(|r| r.repo == repo)
            .flat_map(|r| r.entries.iter().copied())
            .collect()
    }

    /// Takes every queued run and stops every running one for which `cancel(run, running)` holds. Their entries are
    /// the caller's to finish; their threads keep their slots until they return.
    pub fn take(&mut self, cancel: impl Fn(&Run, bool) -> bool) -> Vec<Run> {
        let (gone, kept): (VecDeque<Run>, _) = std::mem::take(&mut self.queue)
            .into_iter()
            .partition(|r| cancel(r, false));
        self.queue = kept;
        let mut gone = Vec::from(gone);
        for a in self
            .active
            .iter_mut()
            .filter(|a| !a.stopped && cancel(&a.run, true))
        {
            a.cancel.store(true, Ordering::Release);
            a.stopped = true;
            gone.push(clone(&a.run));
        }
        gone
    }

    /// Outcomes reported since the last poll, then starts queued runs while `slots` has a place for them. Returns
    /// the updates and whether a run finished.
    pub fn poll(&mut self, worker: &Worker, slots: &Slots) -> (Vec<Update>, bool) {
        let mut updates = Vec::new();
        let mut finished = false;
        self.active.retain(|a| {
            loop {
                match a.updates.try_recv() {
                    Ok((i, outcome)) if !a.stopped => updates.push(Update {
                        repo: a.run.repo.clone(),
                        entry: a.run.entries[i],
                        outcome,
                    }),
                    Ok(_) => {}
                    Err(mpsc::TryRecvError::Empty) => return true,
                    Err(mpsc::TryRecvError::Disconnected) => {
                        finished = true;
                        return false;
                    }
                }
            }
        });
        while let Some(run) = self.queue.pop_front() {
            let Some(slot) = slots.first() else {
                self.queue.push_front(run);
                break;
            };
            self.active.push(start(run, slot, worker.clone()));
        }
        if self.queue.is_empty() {
            slots.first_done();
        }
        (updates, finished)
    }
}

fn clone(run: &Run) -> Run {
    Run {
        repo: run.repo.clone(),
        rule: run.rule.clone(),
        event: run.event,
        target: run.target.clone(),
        ctx: run.ctx.clone(),
        entries: run.entries.clone(),
    }
}

/// Runs the actions in order on a new thread. A failed action skips the rest; a cancelled one cancels the rest.
fn start(run: Run, slot: Slot, worker: Worker) -> Active {
    let cancel = Arc::new(AtomicBool::new(false));
    let (send, updates) = mpsc::channel();
    let (flag, ctx, target) = (cancel.clone(), run.ctx.clone(), run.target.clone());
    let actions = run.rule.actions.clone();
    let trigger = Trigger::Automation {
        rule: run.rule.id.clone(),
        name: run.rule.name.clone(),
    };
    thread::spawn(move || {
        let send = send;
        // Declared after `send`, so the place is free before the run is seen to have ended.
        let _slot = slot;
        let mut rest: Option<Outcome> = None;
        for (i, action) in actions.iter().enumerate() {
            if flag.load(Ordering::Acquire) {
                return;
            }
            if let Some(outcome) = &rest {
                let _ = send.send((i, outcome.clone()));
                continue;
            }
            let _ = send.send((i, Outcome::Running));
            let outcome = worker(&ctx, &target, action, &trigger, &flag);
            rest = match &outcome {
                Outcome::Failed(_) => Some(Outcome::Skipped("An earlier action failed".into())),
                Outcome::Cancelled(why) => Some(Outcome::Cancelled(why.clone())),
                _ => None,
            };
            let _ = send.send((i, outcome));
        }
    });
    Active {
        run,
        cancel,
        updates,
        stopped: false,
    }
}
