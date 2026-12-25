//! How many AI jobs Slice starts by itself at once, across Automations and AutoWiki.
//!
//! An automation's run comes first: while one waits, a wiki page doesn't take the next free place. Each running job
//! holds a [`Slot`] and gives its place back by dropping it.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

/// Jobs running at once; the rest wait.
pub const MAX_RUNNING: usize = 2;

/// How often a wait looks at its cancel flag.
const LOOK: Duration = Duration::from_millis(50);

#[derive(Clone, Default)]
pub struct Slots(Arc<Shared>);

#[derive(Default)]
struct Shared {
    places: Mutex<Places>,
    /// A place may be free for a wiki job.
    freed: Condvar,
}

#[derive(Default)]
struct Places {
    taken: usize,
    /// An automation asked and got none: the next free place is its.
    first_waits: bool,
}

impl Shared {
    fn places(&self) -> MutexGuard<'_, Places> {
        self.places.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// A place among the running jobs, until it is dropped.
pub struct Slot(Arc<Shared>);

impl Drop for Slot {
    fn drop(&mut self) {
        self.0.places().taken -= 1;
        self.0.freed.notify_all();
    }
}

impl Slots {
    /// For Automations, on the interface thread: a free place now. `None` keeps the next one for it until it asks
    /// again or calls [`Slots::first_done`].
    pub fn first(&self) -> Option<Slot> {
        let mut places = self.0.places();
        places.first_waits = places.taken >= MAX_RUNNING;
        if places.first_waits {
            return None;
        }
        places.taken += 1;
        Some(Slot(self.0.clone()))
    }

    /// Automations have nothing waiting.
    pub fn first_done(&self) {
        let mut places = self.0.places();
        if std::mem::take(&mut places.first_waits) {
            self.0.freed.notify_all();
        }
    }

    /// For a wiki job, on its own thread: waits for a place that no automation wants. `None` once `cancel` is set.
    pub fn wait(&self, cancel: &AtomicBool) -> Option<Slot> {
        let mut places = self.0.places();
        loop {
            if cancel.load(Ordering::Acquire) {
                return None;
            }
            if places.taken < MAX_RUNNING && !places.first_waits {
                places.taken += 1;
                return Some(Slot(self.0.clone()));
            }
            places = self
                .0
                .freed
                .wait_timeout(places, LOOK)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;
    use std::thread;

    /// A wiki job asking for a place on its own thread, and where the place arrives.
    fn asking(slots: &Slots, cancel: &Arc<AtomicBool>) -> mpsc::Receiver<Option<Slot>> {
        let (send, got) = mpsc::channel();
        let (slots, cancel) = (slots.clone(), cancel.clone());
        thread::spawn(move || send.send(slots.wait(&cancel)));
        got
    }

    const SOON: Duration = Duration::from_secs(10);
    const NOT_YET: Duration = Duration::from_millis(150);

    #[test]
    fn a_third_job_waits_until_a_place_is_given_back() {
        let (slots, cancel) = (Slots::default(), Arc::new(AtomicBool::new(false)));
        let review = slots.first().unwrap();
        let _page = slots.wait(&cancel).unwrap();
        assert!(slots.clone().first().is_none(), "clones share the places");
        slots.first_done();
        let third = asking(&slots, &cancel);
        assert!(third.recv_timeout(NOT_YET).is_err());
        drop(review);
        assert!(third.recv_timeout(SOON).unwrap().is_some());
    }

    #[test]
    fn a_waiting_automation_gets_the_next_place_before_a_page_that_asked_earlier() {
        let (slots, cancel) = (Slots::default(), Arc::new(AtomicBool::new(false)));
        let (one, two) = (slots.first().unwrap(), slots.first().unwrap());
        let page = asking(&slots, &cancel);
        assert!(page.recv_timeout(NOT_YET).is_err());
        assert!(slots.first().is_none());
        drop(one);
        assert!(
            page.recv_timeout(NOT_YET).is_err(),
            "kept for the automation"
        );
        let _review = slots.first().expect("its place");
        drop(two);
        assert!(
            page.recv_timeout(SOON).unwrap().is_some(),
            "nothing else waits"
        );
    }

    #[test]
    fn a_place_kept_for_an_automation_that_went_away_is_free_again() {
        let (slots, cancel) = (Slots::default(), Arc::new(AtomicBool::new(false)));
        let (one, _two) = (slots.first().unwrap(), slots.first().unwrap());
        assert!(slots.first().is_none());
        drop(one);
        let page = asking(&slots, &cancel);
        assert!(page.recv_timeout(NOT_YET).is_err());
        slots.first_done();
        assert!(page.recv_timeout(SOON).unwrap().is_some());
    }

    #[test]
    fn a_cancelled_job_stops_waiting_and_takes_no_place() {
        let (slots, cancel) = (Slots::default(), Arc::new(AtomicBool::new(false)));
        let held = (slots.first().unwrap(), slots.first().unwrap());
        let page = asking(&slots, &cancel);
        cancel.store(true, Ordering::Release);
        assert!(page.recv_timeout(SOON).unwrap().is_none());
        drop(held);
        assert!(slots.wait(&cancel).is_none(), "even with a place free");
        assert!(slots.first().is_some() && slots.first().is_some());
    }
}
