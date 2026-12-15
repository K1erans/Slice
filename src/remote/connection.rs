//! One live ssh process running a host's Slice server. Callers on any thread queue a request
//! for the writer thread and wait for the reply with the same id; a reader thread hands
//! replies out. Replies are untrusted: a frame that doesn't parse ends the connection. A
//! request that isn't answered in time ends it too, since a stalled link stalls every request.
use super::ssh;
use super::{Transport, lock};
use crate::local::Result;
use crate::remote::Host;
use slice_core::protocol::{self, Envelope, Request, Response};
use std::collections::HashMap;
use std::io::{BufReader, ErrorKind};
use std::process::Child;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// How often a wait that can be cancelled looks at its flag.
const POLL: Duration = Duration::from_millis(50);

pub fn lost(host: &str) -> String {
    format!("Lost connection to {host}.")
}

pub struct Connection {
    host: String,
    next: AtomicU64,
    /// Frames for the writer thread, so no caller ever blocks on a full pipe.
    frames: Sender<Vec<u8>>,
    shared: Arc<Shared>,
    stderr: Mutex<Option<JoinHandle<String>>>,
}

/// What the reader thread and callers both touch.
struct Shared {
    child: Mutex<Child>,
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    waiting: HashMap<u64, Sender<Response>>,
    ended: Option<End>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum End {
    /// The stream closed or failed.
    Closed,
    /// The server sent something that isn't a valid reply.
    Garbled,
}

impl Shared {
    /// Ends the connection once: every waiting caller and every later one gets `lost`.
    fn end(&self, how: End) {
        let mut state = lock(&self.state);
        state.ended.get_or_insert(how);
        state.waiting.clear();
    }

    fn kill(&self) {
        let _ = lock(&self.child).kill();
    }
}

impl Connection {
    pub fn start(transport: &Transport, host: &Host, command: &str) -> Result<Arc<Connection>> {
        let mut child = ssh::spawn(transport, host, command)?;
        let stdout = child.stdout.take().expect("piped");
        let stderr = ssh::tail(child.stderr.take().expect("piped"));
        let mut stdin = child.stdin.take().expect("piped");
        let shared = Arc::new(Shared {
            child: Mutex::new(child),
            state: Mutex::default(),
        });
        let (frames, queue) = mpsc::channel::<Vec<u8>>();
        let writer = shared.clone();
        // Ends when the Connection is dropped, which closes the server's stdin.
        std::thread::spawn(move || {
            for frame in queue {
                if protocol::write_frame(&mut stdin, &frame).is_err() {
                    writer.end(End::Closed);
                    writer.kill();
                    break;
                }
            }
        });
        let reader = shared.clone();
        std::thread::spawn(move || {
            let mut stdout = BufReader::new(stdout);
            // A login banner may come first; anything but the marker within the limit is garbled.
            match protocol::skip_to_marker(&mut stdout) {
                Ok(()) => {}
                Err(e) if e.kind() == ErrorKind::InvalidData => {
                    reader.end(End::Garbled);
                    reader.kill();
                    return;
                }
                Err(_) => {
                    reader.end(End::Closed);
                    return;
                }
            }
            loop {
                match protocol::receive::<Response>(&mut stdout) {
                    Ok(Some(Envelope { id, body })) => {
                        // A reply nobody waits for answers a request that timed out or was
                        // cancelled. An interim reply keeps its request waiting.
                        let mut state = lock(&reader.state);
                        let tx = if body.interim() {
                            state.waiting.get(&id).cloned()
                        } else {
                            state.waiting.remove(&id)
                        };
                        drop(state);
                        if let Some(tx) = tx {
                            let _ = tx.send(body);
                        }
                    }
                    Err(e) if e.kind() == ErrorKind::InvalidData => {
                        reader.end(End::Garbled);
                        reader.kill();
                        break;
                    }
                    Ok(None) | Err(_) => {
                        reader.end(End::Closed);
                        break;
                    }
                }
            }
        });
        Ok(Arc::new(Connection {
            host: host.as_str().to_owned(),
            next: AtomicU64::new(1),
            frames,
            shared,
            stderr: Mutex::new(Some(stderr)),
        }))
    }

    pub fn alive(&self) -> bool {
        lock(&self.shared.state).ended.is_none()
    }

    /// Sends `request` and waits up to `timeout` for its reply, the write included. A
    /// timeout ends the connection, so the next `connect` starts a fresh one.
    pub fn call(&self, request: &Request, timeout: Duration) -> Result<Response> {
        let deadline = Instant::now() + timeout;
        let (_, replies) = self.send(request)?;
        self.receive(&replies, deadline, None)
            .map(|reply| reply.expect("never cancelled"))
    }

    /// Queues `request` and returns its id and where its replies arrive: every interim reply,
    /// then the final one.
    pub fn send(&self, request: &Request) -> Result<(u64, Receiver<Response>)> {
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        let bytes = protocol::encode(id, request).map_err(|e| match e.kind() {
            ErrorKind::InvalidInput => {
                format!("This request is too large to send to {}.", self.host)
            }
            _ => e.to_string(),
        })?;
        let (tx, rx) = mpsc::channel();
        {
            let mut state = lock(&self.shared.state);
            if state.ended.is_some() {
                return Err(lost(&self.host));
            }
            state.waiting.insert(id, tx);
        }
        if self.frames.send(bytes).is_err() {
            self.shared.end(End::Closed);
            self.shared.kill();
            return Err(lost(&self.host));
        }
        Ok((id, rx))
    }

    /// The next reply from `replies`, or `None` once `cancel` is set, which is looked at
    /// every [`POLL`]. Passing `deadline` ends the connection, as a stalled link stalls
    /// every request.
    pub fn receive(
        &self,
        replies: &Receiver<Response>,
        deadline: Instant,
        cancel: Option<&AtomicBool>,
    ) -> Result<Option<Response>> {
        loop {
            if cancel.is_some_and(|c| c.load(Ordering::Relaxed)) {
                return Ok(None);
            }
            let left = deadline.saturating_duration_since(Instant::now());
            let wait = if cancel.is_some() {
                left.min(POLL)
            } else {
                left
            };
            match replies.recv_timeout(wait) {
                Ok(response) => return Ok(Some(response)),
                Err(RecvTimeoutError::Disconnected) => return Err(lost(&self.host)),
                Err(RecvTimeoutError::Timeout) if Instant::now() < deadline => {}
                Err(RecvTimeoutError::Timeout) => {
                    self.shared.end(End::Closed);
                    self.shared.kill();
                    return Err(format!(
                        "{} didn't answer in time. Refresh to reconnect.",
                        self.host
                    ));
                }
            }
        }
    }

    /// Stops waiting for request `id`: its later replies are dropped.
    pub fn forget(&self, id: u64) {
        lock(&self.shared.state).waiting.remove(&id);
    }

    /// Ends the connection because a reply made no sense.
    pub fn garbled(&self) {
        self.shared.end(End::Garbled);
        self.shared.kill();
    }

    /// After a failed start: the exit status of ssh, its stderr, and whether the server's
    /// replies were garbled. Gives the process a moment to exit on its own, so the run
    /// script's status survives.
    pub fn finish(&self) -> (Option<i32>, String, bool) {
        let start = Instant::now();
        let code = loop {
            let mut child = lock(&self.shared.child);
            match child.try_wait() {
                Ok(Some(status)) => break status.code(),
                Ok(None) if start.elapsed() < Duration::from_secs(2) => {}
                _ => {
                    let _ = child.kill();
                    break child.wait().ok().and_then(|s| s.code());
                }
            }
            drop(child);
            std::thread::sleep(Duration::from_millis(10));
        };
        let stderr = lock(&self.stderr)
            .take()
            .and_then(|t| t.join().ok())
            .unwrap_or_default();
        let garbled = lock(&self.shared.state).ended == Some(End::Garbled);
        (code, stderr, garbled)
    }
}

impl Drop for Connection {
    fn drop(&mut self) {
        self.shared.end(End::Closed);
        let mut child = lock(&self.shared.child);
        let _ = child.kill();
        let _ = child.wait();
    }
}
