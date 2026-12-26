//! The real `Client` (`src/remote.rs` and the files under `src/remote/`, unchanged) reaching an
//! in-process scripted server through a fake `ssh` on PATH.
//!
//! The fake `ssh` answers the probe, pretends the server is installed, and runs this binary as a
//! bridge to the model's server. The server answers each request with a reply the model chose:
//! right, an error, a reply that must be refused (a sha that isn't hex, a relative root, a hunk
//! past its file, a bad prompt), the wrong variant, or a Prompt for a request that isn't a
//! sign-in. The model knows which of those the client must accept, so it checks what each caller
//! got without a second copy of the checks.
#![allow(dead_code, unused_imports)]

mod local {
    pub type Result<T> = std::result::Result<T, String>;
    pub use slice_core::Snapshot;
}
mod state {
    pub use slice_core::{FileDiff, FileStat};
}
mod theme {
    pub mod store {
        use std::path::PathBuf;
        use std::sync::Mutex;
        pub static ROOT: Mutex<Option<PathBuf>> = Mutex::new(None);
        pub fn config_dir() -> Option<PathBuf> {
            ROOT.lock().unwrap().clone()
        }
    }
}
// The product's `remote.rs` and its submodules, reached through symlinks in `rp-reply/` so that
// `mod connection;` and the others resolve beside it. Nothing is copied.
#[path = "rp-reply/remote.rs"]
mod remote;
use remote::{Client, Host as RemoteHost};

include!("rp-conn/rig.rs");

use slice_core::fixture::Repo;
use slice_core::inbox::Checkout;
use slice_core::worktree::Open;
use slice_core::{Action as GitAction, FileDiff, FileStat, Snapshot, Target, read};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};

// ---------------------------------------------------------------- requests and replies

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
enum Kind {
    Snapshot,
    Patch,
    BranchPatch,
    Stats,
    Checkout,
    Push,
    Apply,
    Harness,
    Prepare,
}

const KINDS: [Kind; 9] = [
    Kind::Snapshot,
    Kind::Patch,
    Kind::BranchPatch,
    Kind::Stats,
    Kind::Checkout,
    Kind::Push,
    Kind::Apply,
    Kind::Harness,
    Kind::Prepare,
];

const SHA: &str = "0123456789abcdef0123456789abcdef01234567";

fn target(root: &str) -> Target {
    Target {
        root: root.into(),
        branch: "main".into(),
        head: SHA.into(),
        remote: None,
        upstream: None,
        stamp: String::new(),
        local_stamp: String::new(),
        detached: false,
    }
}

fn checkout(path: &str) -> Checkout {
    Checkout {
        path: path.into(),
        origin: "git@example.test:a/b.git".into(),
        push: String::new(),
        branch: "main".into(),
        head: SHA.into(),
    }
}

fn request(kind: Kind, tag: &str) -> Request {
    use slice_core::harness::Harness;
    match kind {
        Kind::Snapshot => Request::Snapshot { path: tag.into() },
        Kind::Patch => Request::Patch {
            root: tag.into(),
            sha: SHA.into(),
        },
        Kind::BranchPatch => Request::BranchPatch {
            target: target(tag),
            base: "main".into(),
        },
        Kind::Stats => Request::Stats {
            root: tag.into(),
            shas: vec![SHA.into()],
        },
        Kind::Checkout => Request::Checkout { path: tag.into() },
        Kind::Push => Request::Push {
            expected: checkout(tag),
        },
        Kind::Apply => Request::Apply {
            target: target(tag),
            action: GitAction::Fetch,
        },
        // The only request with no path in it: told apart by which harness it asks about.
        Kind::Harness => Request::Harness {
            harness: if tag.ends_with('1') {
                Harness::Claude
            } else {
                Harness::Codex
            },
        },
        Kind::Prepare => Request::Prepare {
            open: Open::Existing(tag.into()),
        },
    }
}

/// How many refusable replies the model has for `kind`.
fn bad_count(kind: Kind) -> usize {
    match kind {
        Kind::Snapshot => 6,
        Kind::Patch | Kind::BranchPatch => 2,
        Kind::Stats => 2,
        Kind::Checkout => 3,
        Kind::Harness => 2,
        Kind::Prepare => 1,
        Kind::Push | Kind::Apply => 0,
    }
}

fn hunk(old: u64, new: u64) -> String {
    format!("@@ -{old},1 +{new},1 @@\n-x\n+y\n")
}

/// A correct reply the client must accept, or (`bad`) one it must refuse.
fn reply(kind: Kind, real: &Snapshot, bad: Option<usize>) -> Response {
    let ok_diffs = vec![FileDiff::new("a", &hunk(1, 1))];
    match (kind, bad) {
        (Kind::Snapshot, None) => Response::Snapshot(Ok(real.clone())),
        (Kind::Snapshot, Some(n)) => {
            let mut s = real.clone();
            match n {
                0 => s.target.head = "not-a-sha".into(),
                1 => s.target.root = "relative/root".into(),
                2 => s.current = s.branches.len(),
                3 => s.commits[0].sha = "abc".into(),
                4 => s.tags[0].sha = "zz".repeat(20),
                // History adds a card's counts up, as it does for a Stats reply.
                _ => {
                    s.commits[0].stats = Some(vec![FileStat {
                        path: "a".into(),
                        additions: 1usize << 40,
                        deletions: 0,
                    }])
                }
            }
            Response::Snapshot(Ok(s))
        }
        (Kind::Patch, None) => Response::Patch(Ok(ok_diffs)),
        (Kind::BranchPatch, None) => Response::BranchPatch(Ok(ok_diffs)),
        (Kind::Patch | Kind::BranchPatch, Some(n)) => {
            let diffs = if n == 0 {
                vec![FileDiff::new("a", &hunk(4_000_000_000, 1))]
            } else {
                let mut d = FileDiff::new("a", &hunk(1, 900));
                d.head = Some("a\nb\n".into());
                vec![d]
            };
            if kind == Kind::Patch {
                Response::Patch(Ok(diffs))
            } else {
                Response::BranchPatch(Ok(diffs))
            }
        }
        (Kind::Stats, None) => Response::Stats(Ok(HashMap::from([(
            SHA.to_owned(),
            vec![FileStat {
                path: "a".into(),
                additions: 1,
                deletions: 2,
            }],
        )]))),
        (Kind::Stats, Some(n)) => {
            let (key, adds) = if n == 0 {
                ("abc".to_owned(), 1)
            } else {
                (SHA.to_owned(), 1usize << 40)
            };
            Response::Stats(Ok(HashMap::from([(
                key,
                vec![FileStat {
                    path: "a".into(),
                    additions: adds,
                    deletions: 0,
                }],
            )])))
        }
        (Kind::Checkout, None) => Response::Checkout(Ok(checkout("/repo"))),
        (Kind::Checkout, Some(n)) => {
            let mut c = checkout("/repo");
            match n {
                0 => c.head = "zz".into(),
                1 => c.origin = "line\nbreak".into(),
                _ => c.path = "relative".into(),
            }
            Response::Checkout(Ok(c))
        }
        (Kind::Push, _) => Response::Push(Ok(())),
        (Kind::Apply, _) => Response::Apply(Ok(())),
        (Kind::Harness, None) => Response::Harness(Ok(
            slice_core::harness::HarnessStatus::SignedIn("me@example.test".into()),
        )),
        (Kind::Harness, Some(n)) => Response::Harness(Ok(
            slice_core::harness::HarnessStatus::SignedIn(if n == 0 {
                String::new()
            } else {
                "x".repeat(300)
            }),
        )),
        (Kind::Prepare, None) => Response::Prepare(Ok("/abs/dir".into())),
        (Kind::Prepare, Some(_)) => Response::Prepare(Ok("rel/dir".into())),
    }
}

/// A reply of another kind than `kind`'s.
fn wrong(kind: Kind) -> Response {
    match kind {
        Kind::Apply => Response::Push(Ok(())),
        _ => Response::Apply(Ok(())),
    }
}

/// The same reply with its inner error text replaced.
fn inner_error(kind: Kind, text: String) -> Response {
    match kind {
        Kind::Snapshot => Response::Snapshot(Err(text)),
        Kind::Patch => Response::Patch(Err(text)),
        Kind::BranchPatch => Response::BranchPatch(Err(text)),
        Kind::Stats => Response::Stats(Err(text)),
        Kind::Checkout => Response::Checkout(Err(text)),
        Kind::Push => Response::Push(Err(text)),
        Kind::Apply => Response::Apply(Err(text)),
        Kind::Harness => Response::Harness(Err(text)),
        Kind::Prepare => Response::Prepare(Err(text)),
    }
}

fn text(long: bool) -> String {
    if long {
        "é".repeat(5000)
    } else {
        "plain failure".into()
    }
}

/// The text a caller must see for `text`: unchanged to 1000 characters, else cut with "…".
fn cut(text: &str) -> String {
    if text.chars().count() <= 1000 {
        text.to_owned()
    } else {
        text.chars().take(1000).collect::<String>() + "…"
    }
}

fn real_snapshot() -> Snapshot {
    let repo = Repo::new();
    std::fs::write(repo.root.join("f"), "one\n").unwrap();
    repo.git(&["add", "f"]);
    repo.git(&["commit", "-m", "first"]);
    repo.git(&["tag", "-a", "v1", "-m", "tag"]);
    std::fs::write(repo.root.join("f"), "two\n").unwrap();
    let s = read::snapshot(&repo.root).unwrap();
    let _ = std::fs::remove_dir_all(&repo.root);
    s
}

// ---------------------------------------------------------------- the rig

#[derive(Clone, Debug, PartialEq)]
enum Expect {
    /// Not answered yet.
    Pending,
    /// Exactly this reply.
    Reply(Value),
    /// Exactly this error text.
    Error(String),
    /// "Lost connection to <host>.": the reply was refused, or the link was gone.
    Lost,
}

type Result2 = Result<Response, String>;

struct Call {
    tag: String,
    kind: Kind,
    outcome: Arc<Mutex<Option<Result2>>>,
    thread: Option<JoinHandle<()>>,
    expect: Expect,
    /// Which server session saw it, once it has.
    session: Option<usize>,
}

struct Stream {
    cancel: Arc<AtomicBool>,
    interim: Arc<Mutex<Vec<Response>>>,
    outcome: Arc<Mutex<Option<Result2>>>,
    thread: Option<JoinHandle<()>>,
    session: Option<usize>,
    id: u64,
    sent: Vec<Value>,
    expect: Expect,
}

struct Rig {
    dir: PathBuf,
    exe: PathBuf,
    host: RemoteHost,
    client: Arc<Client>,
    server: Arc<Server>,
    real: Snapshot,
    calls: Vec<Call>,
    stream: Option<Stream>,
    next: usize,
    baseline: usize,
    /// Sessions the model knows the client has ended.
    dead: Vec<bool>,
    pids: Vec<u32>,
    stats: [u32; 2],
    helped: bool,
    /// Test-only fault: the model expects refused replies to be accepted.
    plant: bool,
}

fn lost_text(host: &str) -> String {
    format!("Lost connection to {host}.")
}

impl Call {
    fn kind_name_for(&self, _: &Response) -> String {
        format!("{:?}", self.kind)
    }
}

impl Rig {
    fn sessions(&self) -> usize {
        lk(&self.server.hub).sessions.len()
    }

    /// The session the client is believed to talk to.
    fn live(&self) -> Option<usize> {
        (0..self.dead.len()).rev().find(|&i| !self.dead[i])
    }

    fn sync_sessions(&mut self) {
        let hub = lk(&self.server.hub);
        while self.dead.len() < hub.sessions.len() {
            self.dead.push(false);
            let s = &hub.sessions[self.dead.len() - 1];
            self.pids.extend([s.pid, s.grand]);
        }
    }

    fn session_pid(&self, session: usize) -> u32 {
        lk(&self.server.hub).sessions[session].pid
    }

    /// `connect()`, bounded. Returns the client's answer.
    fn connect(&self) -> Result<Result<(), String>, Failure> {
        let c = self.client.clone();
        bounded(Duration::from_secs(30), move || c.connect())
            .ok_or_else(|| Failure::assert("connect-returns", "connect() never returned"))
    }

    /// Asks `client.request` something nobody answers, to learn when it knows the link is gone.
    fn notice_death(&mut self) -> Result<(), Failure> {
        let c = self.client.clone();
        let n = self.next;
        self.next += 1;
        let got = bounded(NOTICE * 2, move || {
            c.request(Request::Snapshot {
                path: format!("/probe/{n}").into(),
            })
        });
        match got {
            None => Err(Failure::assert(
                "caller-blocks-forever",
                "a request on a connection whose ssh was killed never returned",
            )),
            Some(Ok(r)) => Err(Failure::assert(
                "reply-from-nowhere",
                format!("a probe nobody answered returned {r:?}"),
            )),
            Some(Err(_)) => Ok(()),
        }
    }

    fn call(&mut self, kind: Kind) -> Result<Option<usize>, Failure> {
        if kind == Kind::Harness && self.calls.iter().filter(|c| c.kind == kind).count() >= 2 {
            return Ok(None);
        }
        let tag = format!(
            "/req/{}",
            if kind == Kind::Harness {
                self.calls.iter().filter(|c| c.kind == kind).count()
            } else {
                self.next
            }
        );
        self.next += 1;
        let req = request(kind, &tag);
        let tag = tag_of(&req);
        // The kinds with no path in them can only be told apart one at a time.
        if self
            .calls
            .iter()
            .any(|c| c.tag == tag && lk(&c.outcome).is_none())
        {
            return Ok(None);
        }
        let outcome: Arc<Mutex<Option<Result2>>> = Arc::default();
        let (client, out) = (self.client.clone(), outcome.clone());
        let thread = std::thread::Builder::new()
            .name(format!("caller{}", self.next))
            .spawn(move || {
                let r = client.request(req);
                *lk(&out) = Some(r);
            })
            .unwrap();
        self.calls.push(Call {
            tag,
            kind,
            outcome,
            thread: Some(thread),
            expect: Expect::Pending,
            session: None,
        });
        Ok(Some(self.calls.len() - 1))
    }

    /// Waits until the server has the request or the caller has an outcome.
    fn reaches(&mut self, call: usize) -> Result<(), Failure> {
        let tag = self.calls[call].tag.clone();
        let out = self.calls[call].outcome.clone();
        let end = Instant::now() + NOTICE;
        loop {
            let found = self.server.wait(Duration::from_millis(20), |h| {
                h.sessions
                    .iter()
                    .position(|s| s.seen.iter().any(|x| x.tag == tag))
            });
            if let Some(s) = found {
                self.calls[call].session = Some(s);
                return Ok(());
            }
            if lk(&out).is_some() {
                // Refused before it could be sent: the client had no connection.
                self.calls[call].expect = Expect::Lost;
                return Ok(());
            }
            if Instant::now() >= end {
                return Err(Failure::assert(
                    "request-reaches-server",
                    format!("{tag} was neither seen by the server nor failed within {NOTICE:?}"),
                ));
            }
        }
    }

    fn unanswered(&self) -> Vec<usize> {
        (0..self.calls.len())
            .filter(|&i| {
                let c = &self.calls[i];
                c.session.is_some_and(|s| !self.dead[s])
                    && c.expect == Expect::Pending
                    && lk(&c.outcome).is_none()
            })
            .collect()
    }

    fn id_of(&self, session: usize, tag: &str) -> u64 {
        lk(&self.server.hub).sessions[session]
            .seen
            .iter()
            .find(|s| s.tag == tag)
            .map(|s| s.id)
            .unwrap()
    }

    fn wait_outcome(&self, out: &Arc<Mutex<Option<Result2>>>, what: &str) -> Result<(), Failure> {
        if until(NOTICE, || lk(out).is_some()) {
            Ok(())
        } else {
            Err(Failure::assert(
                "answered-caller-blocks",
                format!("{what} got no outcome within {NOTICE:?} of its reply"),
            ))
        }
    }

    fn answer(&mut self, call: usize, how: &How) -> Result<(), Failure> {
        let (kind, tag, session) = {
            let c = &self.calls[call];
            (c.kind, c.tag.clone(), c.session.unwrap())
        };
        let id = self.id_of(session, &tag);
        let (body, expect, kills) = match how {
            How::Good => {
                let r = reply(kind, &self.real, None);
                let v = serde_json::to_value(&r).unwrap();
                (r, Expect::Reply(v), false)
            }
            How::InnerError { long } => {
                let t = text(*long);
                let want = inner_error(kind, cut(&t));
                (
                    inner_error(kind, t),
                    Expect::Reply(serde_json::to_value(&want).unwrap()),
                    false,
                )
            }
            How::Error { long } => {
                let t = text(*long);
                (Response::Error(t.clone()), Expect::Error(cut(&t)), false)
            }
            How::Bad { n } => {
                let n = n % bad_count(kind).max(1);
                if bad_count(kind) == 0 {
                    return Ok(());
                }
                (reply(kind, &self.real, Some(n)), Expect::Lost, true)
            }
            How::Wrong => (wrong(kind), Expect::Lost, true),
            How::Prompt => (
                Response::Prompt(slice_core::harness::Prompt::Code("ABCD-1234".into())),
                Expect::Lost,
                true,
            ),
        };
        self.server.reply(session, id, &body);
        let expect = if self.plant && kills {
            Expect::Reply(Value::Null)
        } else {
            expect
        };
        self.calls[call].expect = expect;
        let out = self.calls[call].outcome.clone();
        self.wait_outcome(&out, &tag)?;
        // A refused reply ends the connection; an accepted one (reported by check_calls) doesn't.
        if kills && matches!(*lk(&out), Some(Err(_))) {
            self.dead[session] = true;
        }
        Ok(())
    }

    fn check_calls(&mut self) -> Result<(), Failure> {
        let host = self.host.as_str().to_owned();
        for i in 0..self.calls.len() {
            let session = self.calls[i].session;
            let dead = session.is_some_and(|s| self.dead[s]);
            let out = self.calls[i].outcome.clone();
            if dead && !until(NOTICE, || lk(&out).is_some()) {
                return Err(Failure::assert(
                    "caller-hangs-after-end",
                    format!("{} is still blocked {NOTICE:?} after its connection ended", self.calls[i].tag),
                ));
            }
            let outcome = lk(&out).clone();
            let tag = &self.calls[i].tag;
            match (outcome, &self.calls[i].expect) {
                (None, _) => {}
                (Some(Ok(r)), Expect::Reply(want)) => {
                    let got = serde_json::to_value(&r).unwrap();
                    if &got != want {
                        return Err(Failure::assert(
                            "wrong-reply",
                            format!("{tag} got {got} instead of {want}"),
                        ));
                    }
                }
                (Some(Err(e)), Expect::Error(want)) => {
                    if &e != want {
                        return Err(Failure::assert(
                            "error-text",
                            format!("{tag} got {:?} instead of {:?}", short(&e), short(want)),
                        ));
                    }
                }
                (Some(Err(e)), Expect::Lost) | (Some(Err(e)), Expect::Pending) if dead => {
                    // Callers in flight when the link ended are told it ended.
                    if e != lost_text(&host) && !e.contains("didn't answer in time") {
                        return Err(Failure::assert(
                            "lost-text",
                            format!("{tag} got {:?} instead of the lost-connection sentence", short(&e)),
                        ));
                    }
                }
                (Some(Err(e)), Expect::Lost) => {
                    if e != lost_text(&host) {
                        return Err(Failure::assert(
                            "lost-text",
                            format!("{tag} got {:?}", short(&e)),
                        ));
                    }
                }
                (Some(Ok(r)), Expect::Lost) => {
                    return Err(Failure::assert(
                        "invalid-reply-accepted",
                        format!("{tag}: a reply that must be refused was accepted ({})", self.calls[i].kind_name_for(&r)),
                    ));
                }
                (Some(other), expect) => {
                    return Err(Failure::assert(
                        "unexpected-outcome",
                        format!("{tag}: {} where {expect:?} was due", short(&format!("{other:?}"))),
                    ));
                }
            }
        }
        Ok(())
    }

    /// A round trip that must succeed on a connection the model believes is up.
    fn healthy(&mut self) -> Result<(), Failure> {
        let Some(c) = self.call(Kind::Snapshot)? else {
            return Ok(());
        };
        self.reaches(c)?;
        if self.calls[c].session.is_none() {
            return Err(Failure::assert(
                "connection-up",
                "a connection believed up refused a request",
            ));
        }
        self.answer(c, &How::Good)?;
        self.check_calls()
    }
}

fn short(s: &str) -> String {
    s.chars().take(160).collect()
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "how")]
enum How {
    Good,
    InnerError { long: bool },
    Error { long: bool },
    Bad { n: usize },
    Wrong,
    Prompt,
}

// ---------------------------------------------------------------- actions

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "op")]
enum Action {
    Call { kind: Kind },
    Burst { n: usize },
    Answer { pick: usize, how: How },
    /// ssh dies; the model waits until a request has noticed.
    KillBridge,
    /// The server closes its end.
    ServerClose,
    /// `connect()`, from `n` threads at once.
    Connect { n: usize, banner: bool },
    /// Kills ssh and calls `connect()` the moment it has exited.
    KillConnect,
    StreamStart,
    StreamPrompt { valid: bool, url: bool },
    StreamFinal { error: bool, long: bool },
    StreamCancel,
    /// After the stream is over, the server still sends for its id.
    StreamLate,
    /// A reply to a request that was already answered, or to nobody.
    Stray { again: bool },
    /// The first connect to a host whose ssh leaves a helper holding its stderr for six seconds.
    ProbeHelper,
    Finish,
}

impl Action {
    fn name(&self) -> &'static str {
        match self {
            Action::Call { .. } => "Call",
            Action::Burst { .. } => "Burst",
            Action::Answer { .. } => "Answer",
            Action::KillBridge => "KillBridge",
            Action::ServerClose => "ServerClose",
            Action::Connect { .. } => "Connect",
            Action::KillConnect => "KillConnect",
            Action::StreamStart => "StreamStart",
            Action::StreamPrompt { .. } => "StreamPrompt",
            Action::StreamFinal { .. } => "StreamFinal",
            Action::StreamCancel => "StreamCancel",
            Action::StreamLate => "StreamLate",
            Action::Stray { .. } => "Stray",
            Action::ProbeHelper => "ProbeHelper",
            Action::Finish => "Finish",
        }
    }
}

struct Client_;

fn fake_ssh(root: &std::path::Path) -> PathBuf {
    let bin = root.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let ssh = bin.join("ssh");
    std::fs::write(
        &ssh,
        r#"#!/bin/bash
# The Slice client's ssh, for a test: answers the probe, says the server is installed, and
# runs this test's bridge in place of the server.
cmd="${@: -1}"
host="${@: -2:1}"
dir="$RP_ROOT/$host"
case "$cmd" in
  *SLICE-PROBE-1*)
    # A ProxyCommand-like helper that outlives ssh and keeps its stderr open.
    if [ -e "$dir/helper" ]; then (sleep 6 >/dev/null </dev/null &); fi
    printf '\nSLICE-PROBE-1\nLinux x86_64\n'; exit 0;;
  *"exec ./slice-server --stdio"*)
    [ -e "$dir/installed" ] || exit 3
    exec "$RP_EXE" --pipe "$dir/srv.sock";;
  *'cat > '*) cat > "$dir/uploaded"; touch "$dir/installed"; exit 0;;
esac
echo "fake ssh: unexpected command" >&2
exit 99
"#,
    )
    .unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&ssh, std::fs::Permissions::from_mode(0o755)).unwrap();
    bin
}

/// How many threads `pid` still has, its own included.
fn threads(pid: u32) -> usize {
    std::fs::read_dir(format!("/proc/{pid}/task")).map(|d| d.count()).unwrap_or(0)
}

static TRIAL: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

impl Host for Client_ {
    type App = Rig;
    type Action = Action;
    type Reply = ();
    type Snap = Value;

    fn open(&self, ctx: &HostCtx) -> Result<Rig, Failure> {
        let root = PathBuf::from(std::env::var("RP_ROOT").unwrap());
        let n = TRIAL.fetch_add(1, Ordering::Relaxed);
        let name = format!("h{}x{n}", std::process::id());
        let dir = root.join(&name);
        std::fs::create_dir_all(&dir).map_err(|e| Failure::assert("open", e.to_string()))?;
        // The "server" this build carries, for the platform of this machine.
        let bytes = format!("rp-reply fake server {name}").into_bytes();
        let store = dir.join("config");
        let place = store.join("server").join("linux-x86_64");
        std::fs::create_dir_all(&place).unwrap();
        std::fs::write(place.join("slice-server"), &bytes).unwrap();
        *theme::store::ROOT.lock().unwrap() = Some(store);
        std::fs::write(dir.join("installed"), b"").unwrap();
        let server = Server::start(&dir);
        lk(&server.hub).hello = Some(protocol::build_id(&bytes));
        let host = RemoteHost::parse(&name).map_err(|e| Failure::assert("open", e))?;
        let baseline = unnamed_threads();
        let client = Client::get(&host);
        let mut rig = Rig {
            dir,
            exe: std::env::current_exe().unwrap(),
            host,
            client,
            server,
            real: real_snapshot(),
            calls: Vec::new(),
            stream: None,
            next: 0,
            baseline,
            dead: Vec::new(),
            pids: Vec::new(),
            stats: [0, 0],
            helped: false,
            plant: ctx.bug.is_some(),
        };
        rig.connect()?
            .map_err(|e| Failure::assert("first-connect", e))?;
        rig.sync_sessions();
        Ok(rig)
    }

    fn act(&self, rig: &mut Rig, action: Action, _: &HostCtx) -> Result<(), Failure> {
        let name = action.name();
        if std::env::var_os("RP_TRACE").is_some() {
            eprintln!("act {action:?}");
        }
        match action {
            Action::Call { kind } => {
                if let Some(c) = rig.call(kind)? {
                    rig.reaches(c)?;
                }
            }
            Action::Burst { n } => {
                let first = rig.calls.len();
                for i in 0..n.clamp(1, 8) {
                    rig.call(KINDS[i % 4])?;
                }
                for c in first..rig.calls.len() {
                    rig.reaches(c)?;
                }
            }
            Action::Answer { pick, how } => {
                let open = rig.unanswered();
                if !open.is_empty() {
                    let call = open[pick % open.len()];
                    rig.answer(call, &how)?;
                }
            }
            Action::KillBridge | Action::ServerClose => {
                if let Some(s) = rig.live() {
                    if matches!(action, Action::KillBridge) {
                        kill9(rig.session_pid(s));
                    } else {
                        rig.server.shutdown(s, std::net::Shutdown::Both);
                    }
                    rig.notice_death()?;
                    rig.dead[s] = true;
                }
            }
            Action::Connect { n, banner } => {
                lk(&rig.server.hub).style = Some(if banner { Style::Banner } else { Style::Clean });
                let before = rig.sessions();
                let believed_live = rig.live().is_some();
                let c = rig.client.clone();
                let results: Vec<_> = (0..n.clamp(1, 4))
                    .map(|_| {
                        let c = c.clone();
                        std::thread::spawn(move || c.connect())
                    })
                    .collect::<Vec<_>>()
                    .into_iter()
                    .map(|t| t.join().unwrap())
                    .collect();
                for r in &results {
                    if let Err(e) = r {
                        return Err(Failure::assert("connect-fails", e.clone()));
                    }
                }
                rig.server.wait(Duration::from_secs(1), |_| None::<()>);
                let after = rig.sessions();
                let want = if believed_live { 0 } else { 1 };
                if after - before != want {
                    return Err(Failure::assert(
                        "connect-session-count",
                        format!(
                            "{n} connect() calls with the link {} started {} server(s), not {want}",
                            if believed_live { "up" } else { "down" },
                            after - before
                        ),
                    ));
                }
                rig.sync_sessions();
                // Earlier children are gone, reaped as their connection was replaced.
                let old: Vec<u32> = (0..after.saturating_sub(1))
                    .map(|s| rig.session_pid(s))
                    .collect();
                for pid in old {
                    if !until(NOTICE, || !exists(pid)) {
                        return Err(Failure::assert(
                            "old-child-reaped",
                            format!("ssh child {pid} of an ended connection is still around after a reconnect"),
                        ));
                    }
                }
                rig.healthy()?;
            }
            Action::KillConnect => {
                // Four rounds: ssh dies, and the very next thing is connect().
                for _ in 0..4 {
                    if rig.live().is_none() {
                        rig.connect()?.map_err(|e| Failure::assert("connect-fails", e))?;
                        rig.sync_sessions();
                    }
                    let s = rig.live().unwrap();
                    let pid = rig.session_pid(s);
                    let before = rig.sessions();
                    kill9(pid);
                    // Spin until ssh has exited, then connect at once. A killed process
                    // with threads shows as a zombie while its other threads are still
                    // exiting, and its parent can't reap it until they are gone, so wait
                    // for those too.
                    let end = Instant::now() + NOTICE;
                    while (running(pid) || threads(pid) > 1) && Instant::now() < end {
                        std::hint::spin_loop();
                    }
                    // Control: RP_SETTLE_MS gives the client's reader thread time to see ssh go.
                    if let Some(ms) = std::env::var("RP_SETTLE_MS").ok().and_then(|v| v.parse().ok()) {
                        std::thread::sleep(Duration::from_millis(ms));
                    }
                    let t0 = Instant::now();
                    let result = rig.connect()?;
                    rig.stats[0] += 1;
                    if std::env::var_os("RP_TRACE").is_some() {
                        eprintln!("  connect after kill took {:?} -> {:?}", t0.elapsed(), result);
                    }
                    if let Err(e) = result {
                        return Err(Failure::assert("connect-fails", e));
                    }
                    rig.server.wait(Duration::from_millis(300), |h| {
                        (h.sessions.len() > before).then_some(())
                    });
                    rig.sync_sessions();
                    if rig.sessions() == before {
                        rig.stats[1] += 1;
                        // connect() said Ok while the ssh it relies on had already exited.
                        let again = rig.call(Kind::Snapshot)?;
                        if let Some(c) = again {
                            let out = rig.calls[c].outcome.clone();
                            let _ = until(NOTICE, || lk(&out).is_some());
                            let r = lk(&out).clone();
                            return Err(Failure::assert(
                                "connect-ok-on-dead-connection",
                                format!(
                                    "connect() returned Ok(()) after ssh had already exited and started no new server; the next request returned {:?}",
                                    r.map(|r| r.map(|_| "a reply"))
                                ),
                            ));
                        }
                    }
                    // A fresh server took over: the old session is over, the new one is live.
                    rig.dead[s] = true;
                }
            }
            Action::StreamStart => {
                if rig.stream.is_some() || rig.live().is_none() {
                    return Ok(());
                }
                let cancel = Arc::new(AtomicBool::new(false));
                let interim: Arc<Mutex<Vec<Response>>> = Arc::default();
                let outcome: Arc<Mutex<Option<Result2>>> = Arc::default();
                let (c, f, i, o) = (
                    rig.client.clone(),
                    cancel.clone(),
                    interim.clone(),
                    outcome.clone(),
                );
                let thread = std::thread::Builder::new()
                    .name("stream".into())
                    .spawn(move || {
                        let r = c.stream(
                            Request::SignIn {
                                harness: slice_core::harness::Harness::Codex,
                            },
                            &f,
                            |r| lk(&i).push(r),
                        );
                        *lk(&o) = Some(r);
                    })
                    .unwrap();
                let tag = tag_of(&Request::SignIn {
                    harness: slice_core::harness::Harness::Codex,
                });
                let found = rig.server.wait(NOTICE, |h| {
                    h.sessions
                        .iter()
                        .enumerate()
                        .rev()
                        .find_map(|(n, s)| s.seen.iter().find(|x| x.tag == tag).map(|x| (n, x.id)))
                });
                let Some((session, id)) = found else {
                    return Err(Failure::assert(
                        "request-reaches-server",
                        "a sign-in never reached the server",
                    ));
                };
                rig.stream = Some(Stream {
                    cancel,
                    interim,
                    outcome,
                    thread: Some(thread),
                    session: Some(session),
                    id,
                    sent: Vec::new(),
                    expect: Expect::Pending,
                });
            }
            Action::StreamPrompt { valid, url } => {
                if let Some(st) = rig.stream.as_mut().filter(|s| s.expect == Expect::Pending) {
                    use slice_core::harness::Prompt;
                    let prompt = match (valid, url) {
                        (true, true) => Prompt::Url("https://example.test/device".into()),
                        (true, false) => Prompt::Code("ABCD-1234".into()),
                        (false, true) => Prompt::Url("http://example.test/device".into()),
                        (false, false) => Prompt::Code("a\nb".into()),
                    };
                    let (session, id) = (st.session.unwrap(), st.id);
                    let body = Response::Prompt(prompt);
                    let sent = serde_json::to_value(&body).unwrap();
                    rig.server.reply(session, id, &body);
                    if valid {
                        st.sent.push(sent.clone());
                        let want = st.sent.len();
                        let i = st.interim.clone();
                        if !until(NOTICE, || lk(&i).len() >= want) {
                            return Err(Failure::assert(
                                "interim-delivered",
                                "a valid prompt never reached the sign-in's callback",
                            ));
                        }
                    } else {
                        st.expect = Expect::Lost;
                        let out = st.outcome.clone();
                        if !until(NOTICE, || lk(&out).is_some()) {
                            return Err(Failure::assert(
                                "invalid-prompt-accepted",
                                "a prompt that must be refused did not end the sign-in",
                            ));
                        }
                        rig.dead[session] = true;
                    }
                }
            }
            Action::StreamFinal { error, long } => {
                if let Some(st) = rig.stream.as_mut().filter(|s| s.expect == Expect::Pending) {
                    let (session, id) = (st.session.unwrap(), st.id);
                    let (body, expect) = if error {
                        let t = text(long);
                        (Response::Error(t.clone()), Expect::Error(cut(&t)))
                    } else {
                        let b = Response::SignIn(Ok(()));
                        let v = serde_json::to_value(&b).unwrap();
                        (b, Expect::Reply(v))
                    };
                    rig.server.reply(session, id, &body);
                    st.expect = expect;
                    let out = st.outcome.clone();
                    if !until(NOTICE, || lk(&out).is_some()) {
                        return Err(Failure::assert(
                            "answered-caller-blocks",
                            "a sign-in got no outcome after its final reply",
                        ));
                    }
                }
            }
            Action::StreamCancel => {
                if let Some(st) = rig.stream.as_mut().filter(|s| s.expect == Expect::Pending) {
                    st.cancel.store(true, Ordering::Relaxed);
                    st.expect = Expect::Error("Sign-in cancelled.".into());
                    let out = st.outcome.clone();
                    if !until(Duration::from_secs(2), || lk(&out).is_some()) {
                        return Err(Failure::assert(
                            "cancel-returns-at-once",
                            "stream() didn't return within 2 s of its cancel flag",
                        ));
                    }
                    let (session, id) = (st.session.unwrap(), st.id);
                    let got = rig.server.wait(NOTICE, |h| {
                        h.sessions[session].cancels.contains(&id).then_some(())
                    });
                    if got.is_none() {
                        return Err(Failure::assert(
                            "cancel-reaches-server",
                            "the server was never told to cancel the sign-in",
                        ));
                    }
                }
            }
            Action::StreamLate => {
                if let Some(st) = rig.stream.as_ref().filter(|s| s.expect != Expect::Pending) {
                    let (session, id) = (st.session.unwrap(), st.id);
                    if !rig.dead[session] {
                        rig.server.reply(
                            session,
                            id,
                            &Response::Prompt(slice_core::harness::Prompt::Code("LATE-0000".into())),
                        );
                        rig.server.reply(session, id, &Response::SignIn(Ok(())));
                        rig.healthy()?;
                    }
                }
            }
            Action::Stray { again } => {
                if let Some(s) = rig.live() {
                    let id = if again {
                        lk(&rig.server.hub).sessions[s]
                            .seen
                            .iter()
                            .find(|x| !x.answers.is_empty())
                            .map(|x| x.id)
                            .unwrap_or(999_999)
                    } else {
                        999_999
                    };
                    rig.server.reply(s, id, &Response::Snapshot(Err("stray".into())));
                    rig.healthy()?;
                }
            }
            Action::ProbeHelper => {
                if rig.helped {
                    return Ok(());
                }
                rig.helped = true;
                let root = PathBuf::from(std::env::var("RP_ROOT").unwrap());
                let name = format!("{}b", rig.host.as_str());
                let dir = root.join(&name);
                std::fs::create_dir_all(&dir).unwrap();
                std::fs::write(dir.join("installed"), b"").unwrap();
                std::fs::write(dir.join("helper"), b"").unwrap();
                let other = Server::start(&dir);
                let build = lk(&rig.server.hub).hello.clone();
                lk(&other.hub).hello = build;
                let host = RemoteHost::parse(&name).unwrap();
                let client = Client::get(&host);
                let started = Instant::now();
                let c = client.clone();
                let done = bounded(Duration::from_secs(9), move || c.connect());
                let took = started.elapsed();
                let sessions: Vec<u32> = lk(&other.hub).sessions.iter().map(|s| s.pid).collect();
                other.stop();
                for pid in sessions {
                    kill9(pid);
                }
                let _ = std::fs::remove_dir_all(&dir);
                match done {
                    None => {
                        return Err(Failure::assert(
                            "connect-bounded",
                            "connect() was still running 9 s in, though the probe's ssh had exited at once".to_string(),
                        ));
                    }
                    Some(r) => {
                        if r.is_err() {
                            return Err(Failure::assert("connect-fails", format!("{r:?}")));
                        }
                        if took > Duration::from_secs(3) {
                            return Err(Failure::assert(
                                "connect-bounded",
                                format!("connect() took over 3 s: the probe's ssh exited at once, but a helper it started kept its stderr open and once() joins that pipe's thread"),
                            ));
                        }
                    }
                }
            }
            Action::Finish => {
                for s in 0..rig.dead.len() {
                    if !rig.dead[s] {
                        kill9(rig.session_pid(s));
                    }
                }
                if rig.live().is_some() {
                    rig.notice_death()?;
                }
                for d in rig.dead.iter_mut() {
                    *d = true;
                }
                for i in 0..rig.calls.len() {
                    let out = rig.calls[i].outcome.clone();
                    if !until(NOTICE, || lk(&out).is_some()) {
                        return Err(Failure::assert(
                            "caller-blocks-forever",
                            format!("{} never returned after ssh was killed", rig.calls[i].tag),
                        ));
                    }
                }
                if let Some(st) = &rig.stream {
                    let out = st.outcome.clone();
                    if !until(NOTICE, || lk(&out).is_some()) {
                        return Err(Failure::assert(
                            "caller-blocks-forever",
                            "a sign-in never returned after ssh was killed",
                        ));
                    }
                }
                rig.check_calls()?;
                for pid in rig.pids.clone() {
                    if !until(NOTICE, || !running(pid)) {
                        return Err(Failure::assert(
                            "child-leaked",
                            format!("process {pid} is still running after its connection ended"),
                        ));
                    }
                }
                return Ok(());
            }
        }
        // After every action: what resolved is what was due, and nothing hangs on a dead link.
        if let Some(st) = rig.stream.as_mut() {
            if st.expect == Expect::Pending && rig.dead[st.session.unwrap()] {
                st.expect = Expect::Lost;
            }
        }
        rig.check_calls()?;
        if let Some(st) = &rig.stream {
            let out = lk(&st.outcome).clone();
            let session = st.session.unwrap();
            if rig.dead[session] && !until(NOTICE, || lk(&st.outcome).is_some()) {
                return Err(Failure::assert(
                    "caller-hangs-after-end",
                    "a sign-in is still blocked after its connection ended",
                ));
            }
            let out = lk(&st.outcome).clone();
            match (&out, &st.expect) {
                (Some(Ok(r)), Expect::Reply(want)) => {
                    let got = serde_json::to_value(r).unwrap();
                    if &got != want {
                        return Err(Failure::assert(
                            "wrong-reply",
                            format!("sign-in got {got}, not {want}"),
                        ));
                    }
                    let seen: Vec<Value> = lk(&st.interim)
                        .iter()
                        .map(|r| serde_json::to_value(r).unwrap())
                        .collect();
                    if seen != st.sent {
                        return Err(Failure::assert(
                            "interim-order",
                            format!("prompts reached the callback as {seen:?}, sent {:?}", st.sent),
                        ));
                    }
                }
                (Some(Err(e)), Expect::Error(want)) if e == want => {}
                (Some(Err(e)), Expect::Lost) if *e == lost_text(rig.host.as_str()) => {}
                (Some(Err(e)), Expect::Pending) if rig.dead[session] => {
                    if *e != lost_text(rig.host.as_str()) {
                        return Err(Failure::assert(
                            "lost-text",
                            format!("sign-in on a dead link got {:?}", short(e)),
                        ));
                    }
                }
                (None, _) => {}
                (other, want) => {
                    return Err(Failure::assert(
                        "unexpected-outcome",
                        format!("sign-in: {} where {want:?} was due", short(&format!("{other:?}"))),
                    ));
                }
            }
        }
        Ok(())
    }

    fn observe(&self, rig: &Rig, _: &HostCtx) -> Option<Value> {
        Some(json!({
            "sessions": rig.dead.len(),
            "dead": rig.dead,
            "open": rig.calls.iter().filter(|c| lk(&c.outcome).is_none()).count(),
            "stream": rig.stream.as_ref().map(|s| lk(&s.outcome).is_some()),
        }))
    }

    fn close(&self, mut rig: Rig, _: &HostCtx) {
        for pid in rig.pids.clone() {
            kill9(pid);
        }
        for c in &mut rig.calls {
            if let Some(t) = c.thread.take() {
                let out = c.outcome.clone();
                if until(Duration::from_secs(8), || lk(&out).is_some()) {
                    let _ = t.join();
                }
            }
        }
        if let Some(st) = &mut rig.stream {
            if let Some(t) = st.thread.take() {
                let out = st.outcome.clone();
                if until(Duration::from_secs(8), || lk(&out).is_some()) {
                    let _ = t.join();
                }
            }
        }
        rig.server.stop();
        let _ = std::fs::remove_dir_all(&rig.dir);
    }
}

impl Test for Client_ {
    type State = ();
    type Action = Action;

    fn info(&self) -> TestInfo {
        TestInfo {
            id: "rp-reply".into(),
            description: Some("Client requests and streams against a misbehaving server".into()),
            max_steps: Some(MAX_STEPS as u32),
            hosts: vec!["rig".into()],
            bug: Some("accept-refused".into()),
            services: None,
            concurrency: None,
            allow_pending: None,
            processes: None,
        }
    }

    fn hosts(&self) -> Hosts {
        Hosts::new().host("rig", Client_)
    }

    fn state(&self) {}

    fn choices(&self, w: &World<'_, ()>) -> Vec<Choice<Action>> {
        let rig = w.app::<Rig>("rig");
        if w.step + 1 >= MAX_STEPS {
            return vec![Choice::exact(Action::Finish)];
        }
        let any = |a: Action, wt: u32| Choice::exact(a).weight(wt);
        let mut c = Vec::new();
        for kind in KINDS {
            c.push(any(Action::Call { kind }, 2));
        }
        c.push(any(Action::Burst { n: 4 }, 2));
        c.push(any(Action::Burst { n: 8 }, 1));
        let open = rig.unanswered();
        if !open.is_empty() {
            for pick in 0..open.len().min(3) {
                let kind = rig.calls[open[pick]].kind;
                c.push(any(Action::Answer { pick, how: How::Good }, 6));
                c.push(any(Action::Answer { pick, how: How::InnerError { long: false } }, 1));
                c.push(any(Action::Answer { pick, how: How::InnerError { long: true } }, 1));
                c.push(any(Action::Answer { pick, how: How::Error { long: false } }, 1));
                c.push(any(Action::Answer { pick, how: How::Error { long: true } }, 1));
                for n in 0..bad_count(kind) {
                    c.push(any(Action::Answer { pick, how: How::Bad { n } }, 1));
                }
                c.push(any(Action::Answer { pick, how: How::Wrong }, 1));
                c.push(any(Action::Answer { pick, how: How::Prompt }, 1));
            }
        }
        c.push(any(Action::KillBridge, 1));
        c.push(any(Action::ServerClose, 1));
        c.push(any(Action::Connect { n: 1, banner: false }, 2));
        c.push(any(Action::Connect { n: 3, banner: true }, 1));
        c.push(any(Action::KillConnect, 1));
        if !rig.helped {
            c.push(any(Action::ProbeHelper, 1));
        }
        c.push(any(Action::Stray { again: false }, 1));
        c.push(any(Action::Stray { again: true }, 1));
        match &rig.stream {
            None => c.push(any(Action::StreamStart, 3)),
            Some(s) if s.expect == Expect::Pending && !rig.dead[s.session.unwrap()] => {
                c.push(any(Action::StreamPrompt { valid: true, url: true }, 3));
                c.push(any(Action::StreamPrompt { valid: true, url: false }, 3));
                c.push(any(Action::StreamPrompt { valid: false, url: true }, 1));
                c.push(any(Action::StreamPrompt { valid: false, url: false }, 1));
                c.push(any(Action::StreamFinal { error: false, long: false }, 2));
                c.push(any(Action::StreamFinal { error: true, long: true }, 1));
                c.push(any(Action::StreamCancel, 2));
            }
            Some(_) => {
                c.push(any(Action::StreamLate, 2));
                c.push(any(Action::StreamStart, 1));
            }
        }
        c
    }

    fn act(&self, w: &mut World<'_, ()>, action: Action) -> Result<(), Failure> {
        w.send("rig", action);
        Ok(())
    }
}

fn main() -> io::Result<()> {
    let args: Vec<String> = std::env::args().collect();
    if args.get(1).map(String::as_str) == Some("--pipe") {
        bridge(&args);
    }
    // One directory for this process: the fake ssh, and a folder per trial.
    let root = tempfile::Builder::new()
        .prefix("rp-reply-")
        .tempdir()?
        .keep();
    let bin = fake_ssh(&root);
    // Before any thread exists, so nothing reads the environment while it changes.
    unsafe {
        std::env::set_var("RP_ROOT", &root);
        std::env::set_var("RP_EXE", std::env::current_exe()?);
        let path = std::env::var("PATH").unwrap_or_default();
        std::env::set_var("PATH", format!("{}:{path}", bin.display()));
    }
    let result = serve_tests(vec![Box::new(Client_)]);
    let _ = std::fs::remove_dir_all(&root);
    result
}
