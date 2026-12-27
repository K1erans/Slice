//! The Slice server's wire protocol. Each frame is a 4-byte big-endian length and a JSON
//! [`Envelope`]; the id pairs a reply with its request, so the main job, the stats worker and
//! Review share one connection. Requests are a closed set that mirrors the Git layer; the only
//! request that runs a command of the user's choosing is [`Request::RunCommand`], their own
//! connector, in a checkout's root.
use crate::command::Children;
use crate::context::RepoContext;
use crate::exec::{self, CommandOutput, CommandRun};
use crate::harness::{Harness, HarnessStatus, Prompt, Tools};
use crate::inbox::{self, Checkout, PrHead};
use crate::job::{self, Job, JobError, JobErrorKind, JobEvent, JobOutput, JobRequest};
use crate::wiki::Lines;
use crate::wiki::copy::{self, CleanCopy};
use crate::wiki::files::{self, Excerpt};
use crate::wiki::judge::{self, JudgeRequest, Judged};
use crate::wiki::plan::{self, Outline, PlanRequest, RunJob, Worked};
use crate::wiki::revise::{self, ReviseRequest, Revised};
use crate::wiki::write::{self, PageRequest, WrittenPage};
use crate::worktree::Open;
use crate::{
    Action, Commit, FileDiff, FileStat, Result, Snapshot, Target, context, find, read, worktree,
};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Bumped whenever a request or reply changes shape.
pub const VERSION: u32 = 8;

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
    /// The repositories in the home folder of the machine that answers.
    Repositories,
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
    /// Stops the running request `id` (a SignIn, a Job, a Conversation, a RunCommand, a WikiPlan, a
    /// WikiPage, a WikiJudge or a WikiRevise).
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
    /// Starts a live AI job session, like `Job`, that takes more turns: `Response::JobProgress`
    /// and one `Response::Answer` per turn reply with the same id, then `Response::Conversation`
    /// once the session is over and its tool is gone. It ends on `Close` after its last turn,
    /// on `Cancel`, at its limit, on an error, and when the connection ends.
    Conversation {
        request: JobRequest,
    },
    /// Sends another turn to the running conversation `id`, after its last `Answer`.
    Turn {
        id: u64,
        prompt: String,
    },
    /// Ends the running conversation `id` after its last turn.
    Close {
        id: u64,
    },
    /// Runs the user's own command (a connector) in the checkout root `run.cwd` names;
    /// `Cancel` stops it.
    RunCommand {
        run: CommandRun,
    },
    /// The id of the user's newest `harness` session in the checkout at `root`; see
    /// `context::session`.
    Session {
        root: PathBuf,
        branch: String,
        harness: Harness,
    },
    /// The commits on HEAD that `base` doesn't have; see `read::commits`.
    Commits {
        root: PathBuf,
        base: String,
    },
    /// Makes a clean copy of the default branch in this machine's cache folder; see `wiki::copy::make`.
    WikiCopy {
        repo: PathBuf,
        at: Option<String>,
    },
    /// Removes a clean copy; see `wiki::copy::remove`.
    WikiRemove {
        copy: CleanCopy,
    },
    /// Proposes the wiki's pages with the harness signed in on this machine: `Response::JobProgress` replies with the
    /// same id, then `Response::WikiPlan`. `Cancel` stops it.
    WikiPlan {
        request: PlanRequest,
    },
    /// Writes and checks one page, like `WikiPlan`; then `Response::WikiPage`.
    WikiPage {
        request: PageRequest,
    },
    /// Finds the pages that merged work affects and judges each, like `WikiPlan`; then `Response::WikiJudge`.
    WikiJudge {
        request: Box<JudgeRequest>,
    },
    /// Changes one page after a merge and checks it, like `WikiPlan`; then `Response::WikiRevise`.
    WikiRevise {
        request: Box<ReviseRequest>,
    },
    /// A cited range as it was at its commit, to show in the reader; see `wiki::files::excerpt`.
    WikiLines {
        root: PathBuf,
        lines: Lines,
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
    Repositories(Result<find::Listing>),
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
    /// Interim: one turn's answer in a conversation.
    Answer(JobOutput),
    /// The conversation is over: `Ok` after `Close`, or why it ended.
    Conversation(std::result::Result<(), JobError>),
    Turn(Result<()>),
    Closed,
    RunCommand(Result<CommandOutput>),
    Session(Result<Option<String>>),
    Commits(Result<Vec<Commit>>),
    WikiCopy(Result<CleanCopy>),
    WikiRemove(Result<()>),
    WikiPlan(Worked<Outline>),
    WikiPage(Worked<WrittenPage>),
    WikiJudge(Worked<Judged>),
    WikiRevise(Worked<Revised>),
    WikiLines(Result<Excerpt>),
    Cancelled,
    /// The request couldn't be read, or its answer couldn't be sent.
    Error(String),
}

impl Response {
    /// More replies with the same id follow this one.
    pub fn interim(&self) -> bool {
        matches!(
            self,
            Response::Prompt(_) | Response::JobProgress(_) | Response::Answer(_)
        )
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
        conversations: Arc::default(),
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
    /// The running jobs', conversations' and commands' ids and cancel flags, any number at a
    /// time.
    jobs: Arc<Mutex<Vec<RunningJob>>>,
    /// The running conversations by id, for their next turn and their close.
    conversations: Arc<Mutex<HashMap<u64, Arc<Job>>>>,
    /// Set when the connection ends, so harness status checks stop too.
    closed: Arc<AtomicBool>,
    build: String,
}

impl<W: Write + Send + 'static> Connection<W> {
    /// The work of request `id`, which `Cancel` and the connection's end stop through the flag it gets. Its replies
    /// go to `send`.
    fn cancellable(
        &self,
        id: u64,
        work: impl FnOnce(&Tools, &AtomicBool, &dyn Fn(Response)) + Send + 'static,
    ) -> Box<dyn FnOnce() + Send> {
        let cancel = Arc::new(AtomicBool::new(false));
        lock(&self.jobs).push((id, cancel.clone()));
        let (output, tools, jobs) = (self.output.clone(), self.tools.clone(), self.jobs.clone());
        Box::new(move || {
            work(&tools, &cancel, &|response| {
                // A failed write means the connection is gone; `serve` sees that on input.
                let _ = reply(&output, id, &response);
            });
            lock(&jobs).retain(|(_, flag)| !Arc::ptr_eq(flag, &cancel));
        })
    }
}

/// A running sign-in's request id and its cancel flag.
type SignIn = (u64, Arc<AtomicBool>);

/// A running job's, conversation's or command's request id and its cancel flag.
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
            Request::Job { request } => c.cancellable(id, move |tools, cancel, send| {
                let progress = |line: &str| send(Response::JobProgress(line.to_owned()));
                run_job(tools, request, cancel, progress, |result| {
                    send(Response::Job(result))
                });
            }),
            Request::WikiPlan { request } => c.cancellable(id, move |tools, cancel, send| {
                send(Response::WikiPlan(in_copy(
                    tools,
                    &request.copy,
                    copy::cache_dir,
                    cancel,
                    send,
                    |run| plan::plan(run, &request),
                )));
            }),
            Request::WikiPage { request } => c.cancellable(id, move |tools, cancel, send| {
                send(Response::WikiPage(in_copy(
                    tools,
                    &request.copy,
                    copy::cache_dir,
                    cancel,
                    send,
                    |run| write::write(run, &request),
                )));
            }),
            Request::WikiJudge { request } => c.cancellable(id, move |tools, cancel, send| {
                send(Response::WikiJudge(in_copy(
                    tools,
                    &request.copy,
                    copy::cache_dir,
                    cancel,
                    send,
                    |run| judge::judge(run, &request),
                )));
            }),
            Request::WikiRevise { request } => c.cancellable(id, move |tools, cancel, send| {
                send(Response::WikiRevise(in_copy(
                    tools,
                    &request.copy,
                    copy::cache_dir,
                    cancel,
                    send,
                    |run| revise::revise(run, &request),
                )));
            }),
            Request::Conversation { request } => {
                let conversations = c.conversations.clone();
                c.cancellable(id, move |tools, cancel, send| {
                    converse(tools, request, cancel, &conversations, id, send)
                })
            }
            Request::Turn {
                id: running,
                prompt,
            } => {
                let job = lock(&c.conversations).get(&running).cloned();
                let result = match job {
                    Some(job) => job.send(&prompt),
                    None => Err(ENDED.into()),
                };
                reply(&output, id, &Response::Turn(result))?;
                continue;
            }
            Request::Close { id: running } => {
                if let Some(job) = lock(&c.conversations).get(&running) {
                    job.close();
                }
                reply(&output, id, &Response::Closed)?;
                continue;
            }
            Request::RunCommand { run } => c.cancellable(id, move |_, cancel, send| {
                let result = if checkout_root(&run.cwd) {
                    exec::run(&run, cancel)
                } else {
                    Err(NOT_ROOT.into())
                };
                send(Response::RunCommand(result));
            }),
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
        Request::Repositories => Response::Repositories(find::repositories()),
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
        Request::Session {
            root,
            branch,
            harness,
        } => Response::Session(context::session(&root, &branch, harness)),
        // `git log` would read a base that starts with `-` as an option, `--output` among them.
        Request::Commits { base, .. } if base.is_empty() || base.starts_with('-') => {
            Response::Commits(Err("The comparison base is not valid.".into()))
        }
        Request::Commits { root, base } => Response::Commits(read::commits(&root, &base)),
        Request::WikiCopy { repo, at } => Response::WikiCopy(
            copy::cache_dir().and_then(|cache| copy::make(&repo, &cache, at.as_deref())),
        ),
        Request::WikiRemove { copy } => Response::WikiRemove(
            copy::cache_dir().and_then(|cache| copy::remove(&copy, &cache)),
        ),
        Request::WikiLines { root, lines } => Response::WikiLines(files::excerpt(&root, &lines)),
        // A harness runs with the tools `serve` was given, and a sign-in needs the connection
        // for its prompts; Slice checks its own computer's harnesses through the accounts module.
        // A command is cancelled through the connection too.
        Request::Harness { .. }
        | Request::SignIn { .. }
        | Request::Cancel { .. }
        | Request::Job { .. }
        | Request::Conversation { .. }
        | Request::Turn { .. }
        | Request::Close { .. }
        | Request::RunCommand { .. }
        | Request::WikiPlan { .. }
        | Request::WikiPage { .. }
        | Request::WikiJudge { .. }
        | Request::WikiRevise { .. } => {
            Response::Error("Only the Slice server runs a harness.".into())
        }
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
        return answer(Err(not_root()));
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

/// Runs a wiki request's `work` in `copy`, for a client: it gets this server's way to run one job, which returns once
/// the job's process group is gone. Refused unless `copy` lies where Slice keeps its copies, in `cache`.
fn in_copy<T>(
    tools: &Tools,
    copy: &CleanCopy,
    cache: impl FnOnce() -> Result<PathBuf>,
    cancel: &AtomicBool,
    send: &dyn Fn(Response),
    work: impl FnOnce(&mut RunJob) -> Worked<T>,
) -> Worked<T> {
    let refused = |error| Worked {
        result: Err(error),
        jobs: Vec::new(),
    };
    if !checkout_root(&copy.root) {
        return refused(not_root());
    }
    let made = cache().and_then(|cache| {
        let real = |path: &Path| std::fs::canonicalize(path).ok();
        real(&copy.root)
            .zip(real(&cache.join("wiki")))
            .is_some_and(|(root, copies)| root != copies && root.starts_with(copies))
            .then_some(())
            .ok_or_else(|| "The folder isn't a clean copy that Slice made.".into())
    });
    if let Err(message) = made {
        return refused(JobError {
            kind: JobErrorKind::Failed,
            message,
        });
    }
    work(&mut |request| {
        // A cancel between two jobs: don't start a tool only to stop it.
        if cancel.load(Ordering::Acquire) {
            return Err(job::error(request.harness, JobErrorKind::Cancelled, None));
        }
        let mut outcome = None;
        let progress = |line: &str| send(Response::JobProgress(line.to_owned()));
        run_job(tools, request, cancel, progress, |result| {
            outcome = Some(result)
        });
        outcome.expect("run_job always answers")
    })
}

/// Runs one conversation for a client: each reply to `send`, the last one
/// `Response::Conversation`, sent as soon as the session's end is known. Like [`run_job`], it
/// returns only once the tool's process group is gone.
fn converse(
    tools: &Tools,
    request: JobRequest,
    cancel: &AtomicBool,
    conversations: &Mutex<HashMap<u64, Arc<Job>>>,
    id: u64,
    mut send: impl FnMut(Response),
) {
    let harness = request.harness;
    if !checkout_root(&request.cwd) {
        return send(Response::Conversation(Err(not_root())));
    }
    let job = match tools.start_job(request) {
        Ok(job) => Arc::new(job),
        Err(e) => return send(Response::Conversation(Err(e))),
    };
    lock(conversations).insert(id, job.clone());
    let mut ended = false;
    // The session's end goes out once, as soon as it is known; the loop runs on until the
    // tool's process group is gone.
    fn end(
        result: std::result::Result<(), JobError>,
        ended: &mut bool,
        send: &mut impl FnMut(Response),
    ) {
        if !std::mem::replace(ended, true) {
            send(Response::Conversation(result));
        }
    }
    loop {
        if cancel.load(Ordering::Acquire) {
            job.cancel();
            let cancelled = job::error(harness, JobErrorKind::Cancelled, None);
            end(Err(cancelled), &mut ended, &mut send);
        }
        match job.next(Duration::from_millis(50)) {
            None => {}
            Some(JobEvent::Progress(line)) if !ended => send(Response::JobProgress(line)),
            Some(JobEvent::Result(output)) if !ended => send(Response::Answer(output)),
            Some(JobEvent::Progress(_) | JobEvent::Result(_)) => {}
            Some(JobEvent::Error(e)) => end(Err(e), &mut ended, &mut send),
            Some(JobEvent::Finished) => break,
        }
    }
    lock(conversations).remove(&id);
    end(Ok(()), &mut ended, &mut send);
}

/// What `Turn` answers for a conversation that isn't running.
const ENDED: &str = "This session has ended.";

const NOT_ROOT: &str = "The folder isn't the root of a Git checkout.";

fn not_root() -> JobError {
    JobError {
        kind: JobErrorKind::Failed,
        message: NOT_ROOT.into(),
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
