//! A live AI job session on a host: the client side of `Request::Conversation`. It behaves like
//! `slice_core::job::Job` on this computer (progress, an answer per turn, another turn on
//! request, close and cancel), so the app drives both the same way. Dropping it cancels it.
use super::connection::{self, Connection};
use super::{REQUEST, lock, reply};
use crate::local::Result;
use slice_core::harness::Harness;
use slice_core::job::{JobError, JobErrorKind, JobEvent, JobRequest};
use slice_core::protocol::{Request, Response};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

/// What `send` says once the session is over, as the local session does.
const ENDED: &str = "This session has ended.";

pub struct Conversation {
    /// The connection the session runs on: its id means nothing on another one. Weak, so a
    /// session never keeps a connection the client has let go open, and with it the host's
    /// tool.
    connection: Weak<Connection>,
    host: String,
    id: u64,
    harness: Harness,
    /// The request its replies answer, for `reply::check`.
    request: Request,
    replies: Mutex<Receiver<Response>>,
    /// Well past the session's own limit, which the host keeps: the session is given up.
    deadline: Instant,
    /// The session's error was given; `Finished` comes next.
    ending: AtomicBool,
    finished: AtomicBool,
    cancelled: AtomicBool,
}

impl Conversation {
    pub(super) fn start(
        connection: Arc<Connection>,
        host: &str,
        request: JobRequest,
        limit: Duration,
    ) -> Result<Conversation> {
        let harness = request.harness;
        let request = Request::Conversation { request };
        let (id, replies) = connection.send(&request)?;
        Ok(Conversation {
            connection: Arc::downgrade(&connection),
            host: host.to_owned(),
            id,
            harness,
            request,
            replies: Mutex::new(replies),
            deadline: Instant::now() + limit,
            ending: AtomicBool::new(false),
            finished: AtomicBool::new(false),
            cancelled: AtomicBool::new(false),
        })
    }

    /// The next event, or `None` when nothing arrived within `wait`. After [`Self::cancel`]
    /// only `Finished` comes, and after `Finished`, `Finished` again.
    pub fn next(&self, wait: Duration) -> Option<JobEvent> {
        if self.cancelled.load(Ordering::Acquire) || self.finished.load(Ordering::Acquire) {
            return Some(JobEvent::Finished);
        }
        if self.ending.load(Ordering::Acquire) {
            self.finished.store(true, Ordering::Release);
            return Some(JobEvent::Finished);
        }
        let replies = lock(&self.replies);
        let left = self.deadline.saturating_duration_since(Instant::now());
        let response = match replies.recv_timeout(wait.min(left)) {
            Ok(response) => response,
            Err(RecvTimeoutError::Timeout) if Instant::now() < self.deadline => return None,
            Err(RecvTimeoutError::Timeout) => {
                self.stop();
                let message = format!("{} took too long and was stopped.", self.harness.name());
                return Some(self.fail(JobErrorKind::TimedOut, message));
            }
            // The connection ended: the host ends the session with it.
            Err(RecvTimeoutError::Disconnected) => {
                return Some(self.fail(JobErrorKind::Failed, self.lost()));
            }
        };
        drop(replies);
        let event = match response {
            Response::Error(e) => self.fail(JobErrorKind::Failed, reply::bounded(e)),
            response => match reply::check(&self.request, response) {
                Some(Response::JobProgress(line)) => JobEvent::Progress(line),
                Some(Response::Answer(output)) => JobEvent::Result(output),
                Some(Response::Conversation(Ok(()))) => {
                    self.finished.store(true, Ordering::Release);
                    JobEvent::Finished
                }
                Some(Response::Conversation(Err(e))) => {
                    self.ending.store(true, Ordering::Release);
                    JobEvent::Error(e)
                }
                _ => {
                    self.garbled();
                    self.fail(JobErrorKind::Failed, self.lost())
                }
            },
        };
        Some(event)
    }

    /// Another turn in the same session, after the last turn's answer.
    pub fn send(&self, prompt: &str) -> Result<()> {
        if self.over() {
            return Err(ENDED.into());
        }
        let request = Request::Turn {
            id: self.id,
            prompt: prompt.to_owned(),
        };
        let connection = self.connection.upgrade().ok_or_else(|| self.lost())?;
        match connection.call(&request, REQUEST)? {
            Response::Error(e) => Err(reply::bounded(e)),
            response => match reply::check(&request, response) {
                Some(Response::Turn(result)) => result,
                _ => {
                    connection.garbled();
                    Err(self.lost())
                }
            },
        }
    }

    /// Ends the session after its last turn: `Finished` follows once the host's tool is gone.
    pub fn close(&self) {
        if !self.over()
            && let Some(connection) = self.connection.upgrade()
        {
            // Its own reply says nothing the session's end won't.
            let _ = connection.send(&Request::Close { id: self.id });
        }
    }

    /// Stops the session on the host. Returns at once; only `Finished` follows.
    pub fn cancel(&self) {
        if !self.cancelled.swap(true, Ordering::AcqRel) && !self.over_by_itself() {
            self.stop();
        }
    }

    /// Asks the host to stop the session, and drops whatever it still sends for it.
    fn stop(&self) {
        if let Some(connection) = self.connection.upgrade() {
            connection.forget(self.id);
            // Its reply goes to its own id, which nobody reads.
            let _ = connection.send(&Request::Cancel { id: self.id });
        }
    }

    /// Ends the connection because a reply made no sense.
    fn garbled(&self) {
        if let Some(connection) = self.connection.upgrade() {
            connection.garbled();
        }
    }

    /// The session failed here: `Finished` comes next.
    fn fail(&self, kind: JobErrorKind, message: String) -> JobEvent {
        self.ending.store(true, Ordering::Release);
        JobEvent::Error(JobError { kind, message })
    }

    fn lost(&self) -> String {
        connection::lost(&self.host)
    }

    fn over_by_itself(&self) -> bool {
        self.ending.load(Ordering::Acquire) || self.finished.load(Ordering::Acquire)
    }

    fn over(&self) -> bool {
        self.cancelled.load(Ordering::Acquire) || self.over_by_itself()
    }
}

impl Drop for Conversation {
    fn drop(&mut self) {
        self.cancel();
    }
}
