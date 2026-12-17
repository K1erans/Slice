//! The Slice server's wire protocol. Each frame is a 4-byte big-endian length and a JSON
//! [`Envelope`]; the id pairs a reply with its request, so the main job, the stats worker and
//! Review share one connection. Requests are a closed set that mirrors the Git layer: there is
//! no request that runs a command.
use crate::command::Children;
use crate::context::RepoContext;
use crate::harness::{Harness, HarnessStatus, Prompt, Tools};
use crate::inbox::{self, Checkout, PrHead};
use crate::job::{self, JobError, JobErrorKind, JobEvent, JobOutput, JobRequest};
use crate::worktree::Open;
use crate::{Action, FileDiff, FileStat, Result, Snapshot, Target, context, read, worktree};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Bumped whenever a request or reply changes shape.
pub const VERSION: u32 = 4;

/// Written by the Slice server on stdout before its first frame, after a newline (see
/// [`announce`]). The client discards whatever comes before it, up to [`MARKER_WITHIN`] bytes,
/// so a login banner can't break the connection.
pub const MARKER: &[u8] = b"\x00SLICE-SERVER-1\x00";

/// How far into the output the client looks for [`MARKER`].
pub const MARKER_WITHIN: usize = 64 * 1024;

/// The largest frame body either side accepts: a little over Git's 16 MiB output limit.
pub const MAX_FRAME: usize = 17 * 1024 * 1024;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Envelope<B> {
    pub id: u64,
    pub body: B,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum Request {
    Hello {
        version: u32,
    },
    Snapshot {
        path: PathBuf,
    },
    Apply {
        target: Target,
        action: Action,
    },
    Patch {
        root: PathBuf,
        sha: String,
    },
    BranchPatch {
        target: Target,
        base: String,
    },
    Stats {
        root: PathBuf,
        shas: Vec<String>,
    },
    /// Runs `Open::Clone` or `Open::Create` on this machine; answers with the new checkout.
    Prepare {
        open: Open,
    },
    /// The connected inbox's Git reads for the checkout at `path`.
    Checkout {
        path: PathBuf,
    },
    /// Pushes only when a fresh read of the checkout still equals `expected`.
    Push {
        expected: Checkout,
    },
    /// How many paths in the checkout at `path` have uncommitted changes.
    Dirty {
        path: PathBuf,
    },
    /// Switches the checkout at `path` to the pull request's branch.
    CheckOutPr {
        path: PathBuf,
        head: PrHead,
    },
    /// Whether the harness is installed and signed in on this machine.
    Harness {
        harness: Harness,
    },
    /// Runs the harness's sign-in: `Response::Prompt` replies with the same id, then
    /// `Response::SignIn`.
    SignIn {
        harness: Harness,
    },
    /// Stops the running request `id` (a SignIn or a Job).
    Cancel {
        id: u64,
    },
    /// Runs an AI job in the checkout `request.cwd` names, with the harness signed in on this
    /// machine: `Response::JobProgress` replies with the same id, then `Response::Job`.
    Job {
        request: JobRequest,
    },
    /// What a guide needs from the checkout at `path`; see `context::read`.
    Context {
        path: PathBuf,
        branch: String,
        paths: Vec<String>,
        plan: bool,
    },
    /// Uncommitted changes to tracked files, HEAD against the working tree.
    WorktreePatch {
        target: Target,
    },
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[allow(
    clippy::large_enum_variant,
    reason = "a reply is sent once; boxing would only move the copy"
)]
pub enum Response {
    Hello {
        version: u32,
        build: String,
        os: String,
        arch: String,
    },
    Snapshot(Result<Snapshot>),
    Apply(Result<()>),
    Patch(Result<Vec<FileDiff>>),
    BranchPatch(Result<Vec<FileDiff>>),
    Stats(Result<HashMap<String, Vec<FileStat>>>),
    Prepare(Result<PathBuf>),
    Checkout(Result<Checkout>),
    Push(Result<()>),
    Dirty(Result<usize>),
    /// The local branch now checked out.
    CheckOutPr(Result<String>),
    Harness(Result<HarnessStatus>),
    /// Interim: more replies with the same id follow.
    Prompt(Prompt),
    SignIn(Result<()>),
    /// Interim: one progress line of a running job.
    JobProgress(String),
    Job(std::result::Result<JobOutput, JobError>),
    Context(Result<RepoContext>),
    WorktreePatch(Result<Vec<FileDiff>>),
    Cancelled,
    /// The request couldn't be read, or its answer couldn't be sent.
    Error(String),
}

impl Response {
    /// More replies with the same id follow this one.
    pub fn interim(&self) -> bool {
        matches!(self, Response::Prompt(_) | Response::JobProgress(_))
    }
}

/// A Slice server build's id: the lowercase hex BLAKE3 hash of its executable. It names the
/// install folder on the host, and Hello reports it so the client knows what it talks to.
pub fn build_id(bytes: &[u8]) -> String {
    blake3::hash(bytes).to_hex().to_string()
}

pub fn write_frame(w: &mut impl Write, body: &[u8]) -> io::Result<()> {
    if body.len() > MAX_FRAME {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "The message is larger than a Slice server frame.",
        ));
    }
    let mut frame = Vec::with_capacity(4 + body.len());
    frame.extend_from_slice(&(body.len() as u32).to_be_bytes());
    frame.extend_from_slice(body);
    w.write_all(&frame)?;
    w.flush()
}

/// The next frame's body, or `None` when the stream ends between frames. A length above
/// [`MAX_FRAME`] is an `InvalidData` error: the stream can't be trusted after it.
pub fn read_frame(r: &mut impl Read) -> io::Result<Option<Vec<u8>>> {
    let mut len = [0; 4];
    match r.read_exact(&mut len[..1]) {
        Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => return Ok(None),
        other => other?,
    }
    // Once the first byte arrives, EOF anywhere in this frame is a short read.
    r.read_exact(&mut len[1..])?;
    let len = u32::from_be_bytes(len) as usize;
    if len > MAX_FRAME {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("A frame of {len} bytes is over the limit."),
        ));
    }
    let mut body = vec![0; len];
    r.read_exact(&mut body)?;
    Ok(Some(body))
}

/// Reads past [`MARKER`]: whatever a login shell printed before the Slice server started.
/// No marker within [`MARKER_WITHIN`] bytes is `InvalidData`; the stream ending first is
/// `UnexpectedEof`.
pub fn skip_to_marker(r: &mut impl Read) -> io::Result<()> {
    let mut matched = 0;
    let mut byte = [0; 1];
    // The banner may fill MARKER_WITHIN; `announce`'s newline and the marker come after it.
    for _ in 0..MARKER_WITHIN + 1 + MARKER.len() {
        r.read_exact(&mut byte)?;
        matched = if byte[0] == MARKER[matched] {
            matched + 1
        } else if byte[0] == MARKER[0] {
            1
        } else {
            0
        };
        if matched == MARKER.len() {
            return Ok(());
        }
    }
    Err(io::Error::new(
        io::ErrorKind::InvalidData,
        "The Slice server didn't start.",
    ))
}

/// The frame body for `body` with `id`. A body above [`MAX_FRAME`] is an `InvalidInput`
/// error, so the sender can say so instead of ending the connection.
pub fn encode<B: Serialize>(id: u64, body: &B) -> io::Result<Vec<u8>> {
    let bytes = serde_json::to_vec(&Envelope { id, body }).map_err(io::Error::other)?;
    if bytes.len() > MAX_FRAME {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "The message is larger than a Slice server frame.",
        ));
    }
    Ok(bytes)
}

/// The next envelope; a frame that isn't a valid envelope is `InvalidData`.
pub fn receive<B: DeserializeOwned>(r: &mut impl Read) -> io::Result<Option<Envelope<B>>> {
    let Some(frame) = read_frame(r)? else {
        return Ok(None);
    };
    serde_json::from_slice(&frame)
        .map(Some)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
}

/// Serves one connection until `input` ends: Hello first, then each request on its own
/// thread, replies in whatever order they finish. On return every Git process and sign-in the
/// connection started has been stopped. An unreadable envelope or an oversized frame ends the
/// connection with an error; a readable envelope whose request isn't known gets
/// [`Response::Error`]. Harness requests run with `tools`.
pub fn serve(
    mut input: impl Read,
    output: impl Write + Send + 'static,
    build: &str,
    tools: Tools,
) -> io::Result<()> {
    let connection = Connection {
        output: Arc::new(Mutex::new(output)),
        children: Arc::new(Children::default()),
        tools: Arc::new(tools),
        sign_in: Arc::default(),
        jobs: Arc::default(),
        closed: Arc::default(),
        build: build.to_owned(),
    };
    let mut threads = Vec::new();
    let result = listen(&mut input, &connection, &mut threads);
    connection.closed.store(true, Ordering::Release);
    if let Some((_, cancel)) = &*lock(&connection.sign_in) {
        cancel.store(true, Ordering::Release);
    }
    for (_, cancel) in &*lock(&connection.jobs) {
        cancel.store(true, Ordering::Release);
    }
    connection.children.stop();
    for thread in threads {
        let _ = thread.join();
    }
    result
}

/// `slice-server --stdio`: [`announce`]s itself, then serves stdin and stdout with this
/// executable's build id.
pub fn serve_stdio(tools: Tools) -> io::Result<()> {
    let exe = std::env::current_exe()
        .and_then(std::fs::read)
        .map_err(|e| io::Error::new(e.kind(), format!("can't read its own executable. {e}")))?;
    let build = build_id(&exe);
    let mut stdout = io::stdout();
    announce(&mut stdout)?;
    serve(io::stdin().lock(), stdout, &build, tools)
}

/// Marks where the protocol starts, after anything the login shell printed: a newline, then
/// [`MARKER`]. The marker begins and ends with NUL, so a banner that ends in the marker
/// without its last NUL would be completed by the marker's first byte. The newline isn't in
/// the marker, so it ends any partial match before the real marker begins.
pub fn announce(w: &mut impl Write) -> io::Result<()> {
    w.write_all(b"\n")?;
    w.write_all(MARKER)?;
    w.flush()
}

/// What every request thread of one connection shares.
struct Connection<W> {
    output: Arc<Mutex<W>>,
    children: Arc<Children>,
    tools: Arc<Tools>,
    /// The running sign-in's id and its cancel flag; one at a time per connection.
    sign_in: Arc<Mutex<Option<SignIn>>>,
    /// The running jobs' ids and cancel flags, any number at a time.
    jobs: Arc<Mutex<Vec<RunningJob>>>,
    /// Set when the connection ends, so harness status checks stop too.
    closed: Arc<AtomicBool>,
    build: String,
}

/// A running sign-in's request id and its cancel flag.
type SignIn = (u64, Arc<AtomicBool>);

/// A running job's request id and its cancel flag.
type RunningJob = (u64, Arc<AtomicBool>);

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn listen<W: Write + Send + 'static>(
    input: &mut impl Read,
    c: &Connection<W>,
    threads: &mut Vec<std::thread::JoinHandle<()>>,
) -> io::Result<()> {
    let output = &c.output;
    let mut first = true;
    while let Some(envelope) = receive::<serde_json::Value>(input)? {
        let id = envelope.id;
        let request = serde_json::from_value::<Request>(envelope.body);
        if first && !matches!(request, Ok(Request::Hello { .. })) {
            reply(output, id, &Response::Error("Say Hello first.".into()))?;
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "The first request was not Hello.",
            ));
        }
        first = false;
        let request = match request {
            Ok(request) => request,
            Err(e) => {
                let error = format!("The Slice server can't read this request. {e}");
                reply(output, id, &Response::Error(error))?;
                continue;
            }
        };
        threads.retain(|t| !t.is_finished());
        let (output, children, tools) = (output.clone(), c.children.clone(), c.tools.clone());
        let work: Box<dyn FnOnce() + Send> = match request {
            Request::Hello { .. } => {
                let response = hello(&c.build);
                Box::new(move || {
                    let _ = reply(&output, id, &response);
                })
            }
            Request::Cancel { id: running } => {
                if let Some((sign_in, cancel)) = &*lock(&c.sign_in)
                    && *sign_in == running
                {
                    cancel.store(true, Ordering::Release);
                }
                for (_, cancel) in lock(&c.jobs).iter().filter(|(job, _)| *job == running) {
                    cancel.store(true, Ordering::Release);
                }
                reply(&output, id, &Response::Cancelled)?;
                continue;
            }
            Request::SignIn { harness } => {
                let cancel = Arc::new(AtomicBool::new(false));
                let busy = {
                    let mut slot = lock(&c.sign_in);
                    let busy = slot.is_some();
                    if !busy {
                        *slot = Some((id, cancel.clone()));
                    }
                    busy
                };
                if busy {
                    let error = "Another sign-in is running. Finish or cancel it first.";
                    reply(&output, id, &Response::SignIn(Err(error.into())))?;
                    continue;
                }
                let slot = c.sign_in.clone();
                Box::new(move || {
                    let result = tools.sign_in(harness, &cancel, |prompt| {
                        let _ = reply(&output, id, &Response::Prompt(prompt));
                    });
                    *lock(&slot) = None;
                    let _ = reply(&output, id, &Response::SignIn(result));
                })
            }
            Request::Job { request } => {
                let cancel = Arc::new(AtomicBool::new(false));
                lock(&c.jobs).push((id, cancel.clone()));
                let jobs = c.jobs.clone();
                Box::new(move || {
                    let progress = |line: &str| {
                        let _ = reply(&output, id, &Response::JobProgress(line.to_owned()));
                    };
                    let answer = |result| {
                        let _ = reply(&output, id, &Response::Job(result));
                    };
                    run_job(&tools, request, &cancel, progress, answer);
                    lock(&jobs).retain(|(_, flag)| !Arc::ptr_eq(flag, &cancel));
                })
            }
            Request::Harness { harness } => {
                let closed = c.closed.clone();
                Box::new(move || {
                    let response = Response::Harness(tools.status(harness, &closed));
                    let _ = reply(&output, id, &response);
                })
            }
            // A failed write means the connection is gone; `serve` sees that on input.
            request => Box::new(move || {
                let _ = reply(&output, id, &children.track(|| answer(request)));
            }),
        };
        threads.push(std::thread::spawn(work));
    }
    Ok(())
}

fn hello(build: &str) -> Response {
    Response::Hello {
        version: VERSION,
        build: build.to_owned(),
        os: std::env::consts::OS.to_owned(),
        arch: std::env::consts::ARCH.to_owned(),
    }
}

/// Runs `request` on the Git layer of this machine: the one mapping from requests to Git,
/// used by `serve` on a host and by Slice in process for a local repository. Hello belongs
/// to `serve`, which knows its build.
pub fn answer(request: Request) -> Response {
    match request {
        Request::Hello { .. } => Response::Error("Only the Slice server answers Hello.".into()),
        Request::Snapshot { path } => Response::Snapshot(read::snapshot(&path)),
        Request::Apply { target, action } => Response::Apply(worktree::apply(&target, &action)),
        Request::Patch { root, sha } => Response::Patch(read::patch(&root, &sha)),
        Request::BranchPatch { target, base } => {
            Response::BranchPatch(read::branch_patch(&target, &base))
        }
        Request::Stats { root, shas } => Response::Stats(read::stats(&root, &shas)),
        Request::Prepare { open } => Response::Prepare(open.prepare()),
        Request::Checkout { path } => Response::Checkout(inbox::read(&path)),
        Request::Push { expected } => Response::Push(inbox::push(&expected)),
        Request::Dirty { path } => Response::Dirty(inbox::dirty(&path)),
        Request::CheckOutPr { path, head } => {
            Response::CheckOutPr(inbox::check_out_pr(&path, &head))
        }
        Request::Context {
            path,
            branch,
            paths,
            plan,
        } => Response::Context(context::read(&path, &branch, &paths, plan)),
        Request::WorktreePatch { target } => Response::WorktreePatch(read::worktree_patch(&target)),
        // A harness runs with the tools `serve` was given, and a sign-in needs the connection
        // for its prompts; Slice checks its own computer's harnesses through the accounts module.
        Request::Harness { .. }
        | Request::SignIn { .. }
        | Request::Cancel { .. }
        | Request::Job { .. } => Response::Error("Only the Slice server runs a harness.".into()),
    }
}

/// How long a tool may take to exit by itself after its answer before it is stopped.
const AFTER_ANSWER: Duration = Duration::from_secs(5);

/// Runs one job turn for a client: progress lines to `progress`, the outcome to `answer` as
/// soon as it is known. Unlike `Tools::run_job`, it returns only once the tool's process group
/// is gone, so a connection that ends leaves no process behind on the host.
fn run_job(
    tools: &Tools,
    request: JobRequest,
    cancel: &AtomicBool,
    mut progress: impl FnMut(&str),
    answer: impl FnOnce(std::result::Result<JobOutput, JobError>),
) {
    let harness = request.harness;
    if !checkout_root(&request.cwd) {
        return answer(Err(JobError {
            kind: JobErrorKind::Failed,
            message: "The folder isn't the root of a Git checkout.".into(),
        }));
    }
    let job = match tools.start_job(request) {
        Ok(job) => job,
        Err(e) => return answer(Err(e)),
    };
    let mut answer = Some(answer);
    let mut answered: Option<Instant> = None;
    let mut give = |result, answered: &mut Option<Instant>| {
        if let Some(answer) = answer.take() {
            *answered = Some(Instant::now());
            answer(result);
        }
    };
    loop {
        if cancel.load(Ordering::Acquire) {
            job.cancel();
            give(
                Err(job::error(harness, JobErrorKind::Cancelled, None)),
                &mut answered,
            );
        }
        if answered.is_some_and(|at| at.elapsed() > AFTER_ANSWER) {
            job.cancel();
        }
        match job.next(Duration::from_millis(50)) {
            Some(JobEvent::Progress(line)) if answered.is_none() => progress(&line),
            Some(JobEvent::Progress(_)) | None => {}
            Some(JobEvent::Result(output)) => {
                job.close();
                give(Ok(output), &mut answered);
            }
            Some(JobEvent::Error(e)) => give(Err(e), &mut answered),
            // The session always reports why a turn ended before it finishes.
            Some(JobEvent::Finished) => {
                give(
                    Err(job::error(harness, JobErrorKind::Failed, None)),
                    &mut answered,
                );
                return;
            }
        }
    }
}

/// Whether `path` is the full path of a checkout's root: the agent may read everything
/// under its working folder, so it never starts in a parent or a part of one.
fn checkout_root(path: &Path) -> bool {
    if !path.is_absolute() {
        return false;
    }
    let Ok(top) = crate::command::git(path, &["rev-parse", "--show-toplevel"]) else {
        return false;
    };
    let top = Path::new(top.strip_suffix('\n').unwrap_or(&top));
    matches!(
        (std::fs::canonicalize(path), std::fs::canonicalize(top)),
        (Ok(a), Ok(b)) if a == b
    )
}

/// Sends one reply. An answer that can't be encoded goes out as an error instead, so every
/// request is answered: one too large for a frame, so one big diff can't end the connection,
/// or one that holds a value JSON can't carry, such as a path that isn't UTF-8.
fn reply<W: Write>(output: &Mutex<W>, id: u64, response: &Response) -> io::Result<()> {
    let bytes = match encode(id, response) {
        Ok(bytes) => bytes,
        Err(e) => {
            let error = if e.kind() == io::ErrorKind::InvalidInput {
                "The answer is larger than Slice can receive.".to_owned()
            } else {
                format!("The Slice server couldn't send its answer. {e}")
            };
            encode(id, &Response::Error(error))?
        }
    };
    write_frame(&mut *lock(output), &bytes)
}

#[cfg(test)]
mod tests;
