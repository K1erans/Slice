//! The job's child process and the threads around it. A job runs in the checkout with the
//! protocol on its stdin and stdout, in a process group of its own that is killed when the
//! session ends, on cancel, at the limit and on drop.
use super::{
    JobError, JobErrorKind, JobEvent, JobOutput, JobRequest, claude, codex, error, timed_out, token,
};
use crate::harness::{Harness, Tools, spawn};
use std::{
    io::{self, BufRead, BufReader, Read, Write},
    os::unix::process::CommandExt,
    process::{Child, ChildStdin, ChildStdout, Stdio},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, RecvTimeoutError, Sender},
    },
    thread,
    time::{Duration, Instant},
};

/// One protocol message. A large guide fits many times over.
const LINE_LIMIT: usize = 8 * 1024 * 1024;
/// Enough stderr to recognise a sign-in or limit error.
const STDERR_LIMIT: usize = 64 * 1024;
/// How long a stopped session may take to exit by itself before its group is killed.
const GRACE: Duration = Duration::from_secs(2);

pub(super) enum Step {
    Write(String),
    Progress(String),
    Result(JobOutput),
    Error(JobError),
}

/// A harness's session protocol: the lines to write and what each line read means.
pub(super) trait Protocol: Send {
    fn harness(&self) -> Harness;
    /// The lines that open the session and send its first prompt.
    fn start(&mut self, prompt: &str) -> Vec<String>;
    fn line(&mut self, line: &str) -> Vec<Step>;
    /// The lines for another turn, or `None` while a turn is still running.
    fn send(&mut self, prompt: &str) -> Option<Vec<String>>;
    /// The line that stops the running turn, if one is running.
    fn interrupt(&mut self) -> Option<String>;
    /// Whether a turn is waiting for its answer.
    fn busy(&self) -> bool;
}

enum Control {
    Cancel,
    /// The process group is gone.
    Done,
}

struct Shared {
    protocol: Mutex<Box<dyn Protocol>>,
    /// Lines for the child's stdin. `None` once the session is closed: stdin then closes.
    input: Mutex<Option<Sender<String>>>,
    cancelled: AtomicBool,
    timed_out: AtomicBool,
    /// An error has ended the session, so its exit says nothing more.
    failed: AtomicBool,
    pid: i32,
}

impl Shared {
    fn write(&self, line: String) {
        if let Some(input) = &*self.input.lock().unwrap() {
            let _ = input.send(line);
        }
    }

    fn close(&self) {
        self.input.lock().unwrap().take();
    }

    fn stopped(&self) -> bool {
        self.cancelled.load(Ordering::Acquire) || self.timed_out.load(Ordering::Acquire)
    }
}

/// A running session. Dropping it cancels it.
pub struct Job {
    shared: Arc<Shared>,
    events: Mutex<Receiver<JobEvent>>,
    control: Sender<Control>,
    finished: AtomicBool,
}

impl Job {
    /// The next event, or `None` when nothing arrived within `wait`. After [`Job::cancel`] only
    /// `Finished` comes, and after `Finished`, `Finished` again.
    pub fn next(&self, wait: Duration) -> Option<JobEvent> {
        if self.finished.load(Ordering::Acquire) {
            return Some(JobEvent::Finished);
        }
        let deadline = Instant::now() + wait;
        let events = self.events.lock().unwrap();
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            match events.recv_timeout(left) {
                Ok(JobEvent::Finished) | Err(RecvTimeoutError::Disconnected) => {
                    self.finished.store(true, Ordering::Release);
                    return Some(JobEvent::Finished);
                }
                Ok(_) if self.shared.cancelled.load(Ordering::Acquire) => {}
                Ok(event) => return Some(event),
                Err(RecvTimeoutError::Timeout) => return None,
            }
        }
    }

    /// Another turn in the same session, after the last turn's result.
    pub fn send(&self, prompt: &str) -> crate::Result<()> {
        if self.shared.stopped() || self.finished.load(Ordering::Acquire) {
            return Err("This session has ended.".into());
        }
        let input = self.shared.input.lock().unwrap();
        let Some(input) = &*input else {
            return Err("This session has ended.".into());
        };
        let lines = self
            .shared
            .protocol
            .lock()
            .unwrap()
            .send(prompt)
            .ok_or("Wait for the answer before sending another message.")?;
        for line in lines {
            input
                .send(line)
                .map_err(|_| "This session has ended.".to_owned())?;
        }
        Ok(())
    }

    /// Ends the session after its last turn: the tool sees its input close and exits.
    pub fn close(&self) {
        self.shared.close();
    }

    /// Interrupts the running turn, gives the tool [`GRACE`] to exit, then kills its process
    /// group. Returns at once; `Finished` follows.
    pub fn cancel(&self) {
        if !self.shared.cancelled.swap(true, Ordering::AcqRel) {
            let _ = self.control.send(Control::Cancel);
        }
    }
}

impl Drop for Job {
    fn drop(&mut self) {
        if !self.finished.load(Ordering::Acquire) {
            self.cancel();
        }
    }
}

pub(super) fn start(tools: &Tools, request: JobRequest) -> Result<Job, JobError> {
    let harness = request.harness;
    let failed = |reason: &str| error(harness, JobErrorKind::Failed, Some(reason));
    if !request.cwd.is_absolute() || !request.cwd.is_dir() {
        return Err(failed("The repository folder is not available."));
    }
    let names = [&request.model, &request.effort];
    if names.into_iter().flatten().any(|s| !token(s)) {
        return Err(failed("The model or effort setting is not valid."));
    }
    let Some(mut cmd) = tools.command(harness.binary()) else {
        return Err(error(harness, JobErrorKind::NotInstalled, None));
    };
    let (args, mut protocol): (Vec<String>, Box<dyn Protocol>) = match harness {
        Harness::Claude => (
            claude::args(&request),
            Box::new(claude::Claude::new(&request)),
        ),
        Harness::Codex => (
            codex::ARGS.iter().map(|s| s.to_string()).collect(),
            Box::new(codex::Codex::new(&request)),
        ),
    };
    cmd.args(args)
        .current_dir(&request.cwd)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .env("GH_NO_UPDATE_NOTIFIER", "1")
        .env("GH_PROMPT_DISABLED", "1")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("NO_COLOR", "1")
        .process_group(0);
    let mut child = spawn(&mut cmd).map_err(|_| failed("It could not be started."))?;
    drop(cmd);
    let (Some(stdin), Some(stdout), Some(stderr)) =
        (child.stdin.take(), child.stdout.take(), child.stderr.take())
    else {
        kill_group(child.id() as i32);
        let _ = child.kill();
        let _ = child.wait();
        return Err(failed("It could not be started."));
    };

    let (input, lines) = mpsc::channel();
    for line in protocol.start(&request.prompt) {
        let _ = input.send(line);
    }
    let shared = Arc::new(Shared {
        protocol: Mutex::new(protocol),
        input: Mutex::new(Some(input)),
        cancelled: AtomicBool::new(false),
        timed_out: AtomicBool::new(false),
        failed: AtomicBool::new(false),
        pid: child.id() as i32,
    });
    let (events, events_rx) = mpsc::channel();
    let (control, control_rx) = mpsc::channel();

    thread::spawn(move || writer(stdin, lines));
    let (tail_tx, tail) = mpsc::channel();
    thread::spawn(move || {
        let _ = tail_tx.send(stderr_tail(stderr));
    });
    let limit = Duration::from_secs(request.limit_secs);
    let s = shared.clone();
    thread::spawn(move || supervise(&s, control_rx, limit));
    let s = shared.clone();
    let done = control.clone();
    let limit_secs = request.limit_secs;
    thread::spawn(move || {
        drive(&s, child, stdout, tail, &events, limit_secs);
        let _ = events.send(JobEvent::Finished);
        let _ = done.send(Control::Done);
    });
    Ok(Job {
        shared,
        events: Mutex::new(events_rx),
        control,
        finished: AtomicBool::new(false),
    })
}

/// Writes each line to the child. Ends, closing stdin, once the session is closed.
fn writer(mut stdin: ChildStdin, lines: Receiver<String>) {
    for line in lines {
        if stdin
            .write_all(line.as_bytes())
            .and_then(|_| stdin.write_all(b"\n"))
            .and_then(|_| stdin.flush())
            .is_err()
        {
            return;
        }
    }
}

/// The last [`STDERR_LIMIT`] bytes of stderr.
fn stderr_tail(mut stderr: impl Read) -> String {
    let mut tail = Vec::new();
    let mut buf = [0; 8192];
    loop {
        match stderr.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                tail.extend_from_slice(&buf[..n]);
                if tail.len() > STDERR_LIMIT {
                    tail.drain(..tail.len() - STDERR_LIMIT);
                }
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(_) => break,
        }
    }
    String::from_utf8_lossy(&tail).into_owned()
}

/// Waits for a cancel or the limit. A cancel interrupts the turn and closes the session, then
/// kills the group if it hasn't gone within [`GRACE`]. The limit kills it at once.
fn supervise(shared: &Shared, control: Receiver<Control>, limit: Duration) {
    // A limit too far off to represent never comes.
    let next = match Instant::now().checked_add(limit) {
        Some(deadline) => control.recv_timeout(deadline.saturating_duration_since(Instant::now())),
        None => control.recv().map_err(|_| RecvTimeoutError::Disconnected),
    };
    match next {
        Ok(Control::Cancel) => {
            let interrupt = shared.protocol.lock().unwrap().interrupt();
            if let Some(line) = interrupt {
                shared.write(line);
            }
            shared.close();
            if !matches!(control.recv_timeout(GRACE), Ok(Control::Done)) {
                kill_group(shared.pid);
            }
        }
        Ok(Control::Done) | Err(RecvTimeoutError::Disconnected) => {}
        Err(RecvTimeoutError::Timeout) => {
            shared.timed_out.store(true, Ordering::Release);
            shared.close();
            kill_group(shared.pid);
        }
    }
}

/// Reads the session until the child closes stdout, then reaps it and reports how it ended.
fn drive(
    shared: &Shared,
    mut child: Child,
    stdout: ChildStdout,
    tail: Receiver<String>,
    events: &Sender<JobEvent>,
    limit_secs: u64,
) {
    let harness = shared.protocol.lock().unwrap().harness();
    let report = |e: JobError| {
        if !shared.failed.swap(true, Ordering::AcqRel) && !shared.stopped() {
            let _ = events.send(JobEvent::Error(e));
        }
        shared.close();
    };
    let mut reader = BufReader::new(stdout);
    let mut buf = Vec::new();
    loop {
        buf.clear();
        match reader
            .by_ref()
            .take(LINE_LIMIT as u64 + 1)
            .read_until(b'\n', &mut buf)
        {
            Ok(0) => break,
            Ok(_) if buf.len() > LINE_LIMIT => {
                report(error(harness, JobErrorKind::InvalidOutput, None));
                kill_group(shared.pid);
                break;
            }
            Ok(_) => {}
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        }
        let line = String::from_utf8_lossy(&buf);
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let steps = shared.protocol.lock().unwrap().line(line);
        for step in steps {
            match step {
                Step::Write(line) => shared.write(line),
                Step::Progress(line) if !shared.stopped() && !line.is_empty() => {
                    let _ = events.send(JobEvent::Progress(line));
                }
                Step::Progress(_) => {}
                Step::Result(output) => {
                    if !shared.stopped() && !shared.failed.load(Ordering::Acquire) {
                        let _ = events.send(JobEvent::Result(output));
                    }
                }
                Step::Error(e) => report(e),
            }
        }
    }
    // A tool that closed its output is exiting: give it a moment, so its own exit status
    // counts, before the group goes.
    let start = Instant::now();
    let mut status = None;
    while start.elapsed() < GRACE {
        match child.try_wait() {
            Ok(Some(s)) => {
                status = Some(s);
                break;
            }
            Ok(None) => thread::sleep(Duration::from_millis(10)),
            Err(_) => break,
        }
    }
    // The child leads its own group, and what it started can outlive it. Its number stays
    // reserved while any of its group still runs, as in `harness::run`.
    kill_group(shared.pid);
    let _ = child.kill();
    let status = status.or_else(|| child.wait().ok());
    let stderr = tail
        .recv_timeout(Duration::from_secs(1))
        .unwrap_or_default();

    if shared.cancelled.load(Ordering::Acquire) || shared.failed.load(Ordering::Acquire) {
        return;
    }
    if shared.timed_out.load(Ordering::Acquire) {
        let _ = events.send(JobEvent::Error(timed_out(harness, limit_secs)));
        return;
    }
    if !shared.protocol.lock().unwrap().busy() {
        return;
    }
    let e = match status {
        Some(s) if s.success() => error(harness, JobErrorKind::InvalidOutput, None),
        _ => match super::classify(&stderr) {
            Some(kind) => error(harness, kind, None),
            None => error(harness, JobErrorKind::Failed, None),
        },
    };
    let _ = events.send(JobEvent::Error(e));
}

fn kill_group(pid: i32) {
    unsafe extern "C" {
        fn killpg(group: i32, signal: i32) -> i32;
    }
    // SAFETY: the group is the child's own: positive and started by this job.
    if pid > 0 {
        unsafe {
            killpg(pid, 9);
        }
    }
}
