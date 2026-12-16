//! The Slice server's wire protocol, driven through the real `slice-server --stdio` process.
//!
//! One host owns a server subprocess with fixture harness CLIs and a disposable repository.
//! Actions write raw frames to its stdin (valid requests, malformed JSON, frames at and over
//! the 17 MiB cap, lying lengths, duplicate ids, Cancel of live and dead ids, EOF in flight).
//! The host reads every frame the server writes and checks, as they arrive:
//!   * every reply carries the id of a request that was sent and has the reply's kind,
//!   * every request gets exactly one final reply (a Prompt is interim and only for SignIn),
//!   * Cancel ends the sign-in it names and nothing else,
//!   * a bad frame ends the server with a clean error: exit code 1, no panic, no hang,
//!   * EOF ends the server cleanly and leaves no process behind.
use serde::{Deserialize, Serialize};
use slice_core::harness::{Harness, HarnessStatus, Prompt};
use slice_core::protocol::{
    self, Envelope, MARKER, MARKER_WITHIN, MAX_FRAME, Request, Response, VERSION,
};
use slice_core::{Action as GitAction, Target};
use std::collections::BTreeMap;
use std::fs;
use std::io::{BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::{Duration, Instant};
use tear_host::{Choice, Failure, Host, HostCtx, Hosts, Test, TestInfo, World, serve_tests};

const MAX_STEPS: usize = 10;
/// How long a request that should finish may take, and how long the server may take to exit.
const LIMIT: Duration = Duration::from_secs(8);
const EXIT: Duration = Duration::from_secs(8);
const PEAK_KB: u64 = 700 * 1024;

// ---------------------------------------------------------------- actions

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
enum IdSel {
    Fresh,
    Zero,
    Max,
    /// 2^53 + 1: not exact as an f64.
    Js,
    /// An id an earlier request used.
    Reuse(u8),
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
enum Q {
    Snapshot,
    Stats(u8),
    Patch(u8),
    Checkout(u8),
    Codex,
    Claude,
    Commit,
    /// A Snapshot whose path fills the whole frame cap.
    SnapshotAtCap,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
enum Mode {
    Fast,
    Fail,
    Wait,
    Flood,
    Silent,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
enum Raw {
    UnknownVariant,
    WrongField,
    BareName,
    ExtraFields,
    BodyNull,
    BodyScalar,
    BodyArray,
    ResponseShaped,
    CancelNegative,
    CancelFloat,
    HelloNoVersion,
    HelloAtCap,
    UnknownVariantAtCap,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
enum Fatal {
    BadJson,
    EmptyFrame,
    BadUtf8,
    NoBody,
    NegId,
    StrId,
    FloatId,
    /// A header one byte over the cap, and no body.
    OverCapHeader,
    /// A header one byte over the cap, followed by the whole body.
    OverCapBody,
    HeaderMax,
    /// The header is shorter than the JSON it frames.
    LieShort(u8),
    /// A valid request with trailing spaces the header leaves out: the spaces read as a header.
    LieShortPadded,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
enum Target_ {
    /// The sign-in that is running.
    Live,
    /// An id that already finished.
    Finished,
    Unknown,
    Zero,
    Max,
    /// The Cancel's own id.
    SelfId,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "op")]
enum Act {
    Hello {
        id: IdSel,
        version: u32,
        wait: bool,
    },
    /// The first request is not Hello.
    FirstWrong {
        q: Q,
    },
    Req {
        id: IdSel,
        q: Q,
        wait: bool,
    },
    Burst {
        qs: Vec<Q>,
    },
    /// Hello requests, many at once.
    Flood {
        n: u16,
    },
    SignIn {
        id: IdSel,
        mode: Mode,
        wait: bool,
    },
    /// A second sign-in while one waits.
    SignInBusy {
        wait: bool,
    },
    Cancel {
        target: Target_,
        twice: bool,
        wait: bool,
    },
    Release,
    Raw {
        kind: Raw,
        wait: bool,
    },
    Fatal {
        kind: Fatal,
    },
    /// The first `keep` bytes of a Hello frame; Finish sends the rest.
    Partial {
        keep: u8,
    },
    /// A header that promises more bytes than follow.
    LieLong {
        more: u8,
    },
    Finish,
    /// `skip_to_marker` and `read_frame` on a banner followed by the marker.
    Banner {
        lead: u8,
        partials: bool,
    },
    /// `encode`/`write_frame`/`read_frame` at the cap.
    Encode {
        delta: i8,
    },
    Bloat,
    Wait,
    Close,
}

// ---------------------------------------------------------------- state

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Hello,
    Snapshot,
    BigSnapshot,
    Patch,
    Stats,
    Checkout,
    Codex,
    Claude,
    SignIn(Mode),
    SignInBusy,
    Cancel,
    Apply,
    Error,
}

struct Req {
    kind: Kind,
    done: bool,
    prompts: Vec<Prompt>,
    cancelled: bool,
    /// Held up by the commit hook until the gate opens.
    gated: bool,
    at: Instant,
}

enum Ev {
    Frame(Envelope<Response>),
    Bad(String),
    Eof,
}

enum Out {
    Bytes(Vec<u8>),
    Close,
}

struct Sess {
    child: Child,
    out: Sender<Out>,
    rx: Receiver<Ev>,
    stderr: std::sync::Arc<std::sync::Mutex<String>>,
    dir: PathBuf,
    fix: PathBuf,
    repo: PathBuf,
    gate: PathBuf,
    target: Target,
    build: String,
    claude_hangs: bool,
    next: u64,
    reqs: BTreeMap<u64, Vec<Req>>,
    sent_hello: bool,
    partial: Option<Vec<u8>>,
    /// stdin holds a header that promises more than follows.
    lied: bool,
    closing: bool,
    ended: bool,
    eof: bool,
    bloated: bool,
    gate_open: bool,
    peak_kb: u64,
}

fn frame(body: &[u8]) -> Vec<u8> {
    let mut f = Vec::with_capacity(body.len() + 4);
    protocol::write_frame(&mut f, body).unwrap();
    f
}

fn sh(dir: &Path, args: &[&str]) {
    let out = Command::new("git")
        .current_dir(dir)
        .args(args)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

fn script(path: &Path, body: &str) {
    use std::os::unix::fs::PermissionsExt;
    fs::write(path, format!("#!/bin/sh\n{body}\n")).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}

fn server_bin() -> PathBuf {
    if let Some(p) = std::env::var_os("SLICE_SERVER_BIN") {
        return p.into();
    }
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/debug/slice-server")
}

/// `RP_WIRE_EXIT=<seconds>` lengthens the wait for the server to exit, to time a slow exit.
fn exit_limit() -> Duration {
    std::env::var("RP_WIRE_EXIT")
        .ok()
        .and_then(|s| s.parse().ok())
        .map_or(EXIT, Duration::from_secs)
}

fn kb(pid: u32) -> u64 {
    fs::read_to_string(format!("/proc/{pid}/status"))
        .ok()
        .and_then(|s| {
            s.lines()
                .find_map(|l| l.strip_prefix("VmHWM:"))
                .and_then(|v| v.trim().trim_end_matches("kB").trim().parse().ok())
        })
        .unwrap_or(0)
}

impl Sess {
    fn open(seed: u64) -> Result<Sess, Failure> {
        let dir = tempfile::Builder::new()
            .prefix("rp-wire-")
            .tempdir()
            .map_err(|e| Failure::assert("setup", e.to_string()))?
            .keep();
        let dir = dir.canonicalize().unwrap();
        let fix = dir.join("fix");
        let repo = dir.join("repo");
        let gate = dir.join("gate");
        fs::create_dir(&fix).unwrap();
        fs::create_dir(&repo).unwrap();
        sh(&repo, &["init", "-q", "-b", "main"]);
        sh(&repo, &["config", "user.name", "T"]);
        sh(&repo, &["config", "user.email", "t@example.test"]);
        fs::write(repo.join("f"), "one\n").unwrap();
        sh(&repo, &["add", "f"]);
        sh(&repo, &["commit", "-q", "-m", "base"]);
        fs::write(repo.join("g"), "two\n").unwrap();
        sh(&repo, &["add", "g"]);
        script(
            &repo.join(".git/hooks/pre-commit"),
            &format!("while [ ! -e '{}' ]; do sleep 0.05; done", gate.display()),
        );
        slice_core::fixture::isolate_git();
        let target = slice_core::read::target(&repo).map_err(|e| Failure::assert("setup", e))?;

        script(
            &fix.join("codex"),
            r#"echo $$ >> "$HOME/pids"
if [ "$1 $2" = "login status" ]; then echo 'Logged in using ChatGPT' >&2; exit 0; fi
case "$(cat "$HOME/mode" 2>/dev/null)" in
  fail) echo 'Open https://auth.example.test/device'; exit 1;;
  wait) sleep 4242 & echo 'Enter code: WXYZ-98765'; wait;;
  flood) i=0; while [ $i -lt 4000 ]; do echo "xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx $i"; i=$((i+1)); done;;
  silent) exit 0;;
  *) echo 'Open https://auth.example.test/device'; echo ' Enter code: ABCD-12345';;
esac"#,
        );
        let claude_hangs = seed % 2 == 1;
        if claude_hangs {
            script(&fix.join("claude"), "echo $$ >> \"$HOME/pids\"\nsleep 4243");
        }

        let bin = server_bin();
        let build = protocol::build_id(
            &fs::read(&bin)
                .map_err(|e| Failure::assert("setup", format!("{}: {e}", bin.display())))?,
        );
        // Some hosts have no `kill` program (a slim container image has only the shell's own).
        // Such a host gets a PATH with Git and the tools the hook needs, and nothing else.
        let nokill = seed / 2 % 2 == 1 && std::env::var_os("RP_WIRE_KILL").is_none();
        let path = if nokill {
            let bin_dir = dir.join("bin");
            fs::create_dir(&bin_dir).unwrap();
            for tool in ["git", "sh", "sleep", "cat"] {
                let found = ["/usr/bin", "/bin"]
                    .iter()
                    .map(|d| Path::new(d).join(tool))
                    .find(|p| p.exists())
                    .unwrap();
                std::os::unix::fs::symlink(found, bin_dir.join(tool)).unwrap();
            }
            bin_dir.into_os_string()
        } else {
            std::env::var_os("PATH").unwrap_or_default()
        };
        let mut child = Command::new(&bin)
            .arg("--stdio")
            .env("PATH", &path)
            .current_dir(&dir)
            .env("SLICE_HARNESS_FIXTURE", &fix)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| Failure::assert("setup", e.to_string()))?;
        let mut stdin = child.stdin.take().unwrap();
        let stdout = child.stdout.take().unwrap();
        let mut stderr = child.stderr.take().unwrap();

        let (out, orx) = mpsc::channel::<Out>();
        std::thread::spawn(move || {
            for m in orx {
                match m {
                    Out::Bytes(b) => {
                        if stdin.write_all(&b).is_err() {
                            break;
                        }
                        let _ = stdin.flush();
                    }
                    Out::Close => break,
                }
            }
        });
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let mut r = BufReader::new(stdout);
            if let Err(e) = protocol::skip_to_marker(&mut r) {
                let _ = tx.send(Ev::Bad(format!("no marker: {e}")));
                return;
            }
            loop {
                match protocol::receive::<Response>(&mut r) {
                    Ok(Some(e)) => {
                        if tx.send(Ev::Frame(e)).is_err() {
                            return;
                        }
                    }
                    Ok(None) => {
                        let _ = tx.send(Ev::Eof);
                        return;
                    }
                    Err(e) => {
                        let _ = tx.send(Ev::Bad(e.to_string()));
                        return;
                    }
                }
            }
        });
        let text = std::sync::Arc::new(std::sync::Mutex::new(String::new()));
        let t2 = text.clone();
        std::thread::spawn(move || {
            use std::io::Read;
            let mut buf = [0u8; 4096];
            while let Ok(n) = stderr.read(&mut buf) {
                if n == 0 {
                    break;
                }
                let mut t = t2.lock().unwrap();
                if t.len() < 64 * 1024 {
                    t.push_str(&String::from_utf8_lossy(&buf[..n]));
                }
            }
        });
        Ok(Sess {
            child,
            out,
            rx,
            stderr: text,
            dir,
            fix,
            repo,
            gate,
            target,
            build,
            claude_hangs,
            next: 0,
            reqs: BTreeMap::new(),
            sent_hello: false,
            partial: None,
            lied: false,
            closing: false,
            ended: false,
            eof: false,
            bloated: false,
            gate_open: false,
            peak_kb: 0,
        })
    }

    // ------------------------------------------------------------ sending

    fn put(&mut self, bytes: Vec<u8>) {
        let _ = self.out.send(Out::Bytes(bytes));
    }

    fn pick(&mut self, sel: IdSel) -> u64 {
        match sel {
            IdSel::Fresh => {
                self.next += 1;
                self.next
            }
            IdSel::Zero => 0,
            IdSel::Max => u64::MAX,
            IdSel::Js => 9_007_199_254_740_993,
            IdSel::Reuse(n) => {
                let ids: Vec<u64> = self.reqs.keys().copied().collect();
                if ids.is_empty() {
                    self.next += 1;
                    self.next
                } else {
                    ids[n as usize % ids.len()]
                }
            }
        }
    }

    fn register(&mut self, id: u64, kind: Kind) {
        let gated = kind == Kind::Apply && !self.gate_open;
        self.reqs.entry(id).or_default().push(Req {
            kind,
            done: false,
            prompts: Vec::new(),
            cancelled: false,
            gated,
            at: Instant::now(),
        });
    }

    fn send(&mut self, id: u64, kind: Kind, request: &Request) {
        let bytes = protocol::encode(id, request).unwrap();
        self.register(id, kind);
        self.put(frame(&bytes));
        if matches!(request, Request::Hello { .. }) {
            self.sent_hello = true;
        }
    }

    fn sha(i: u8) -> String {
        const SHAS: [&str; 9] = [
            "HEAD",
            "",
            "-",
            "--output=PWNED",
            "--help",
            "é☃☃☃☃☃☃☃☃",
            "a\nb",
            "\u{0}",
            "0000000000000000000000000000000000000000",
        ];
        SHAS[i as usize % SHAS.len()].to_owned()
    }

    fn request(&mut self, q: Q) -> (Kind, Request) {
        let root = self.repo.clone();
        match q {
            Q::Snapshot => (
                if self.bloated {
                    Kind::BigSnapshot
                } else {
                    Kind::Snapshot
                },
                Request::Snapshot { path: root },
            ),
            Q::Stats(i) => (
                Kind::Stats,
                Request::Stats {
                    root,
                    shas: vec![Self::sha(i), Self::sha(i + 3)],
                },
            ),
            Q::Patch(i) => (
                Kind::Patch,
                Request::Patch {
                    root,
                    sha: Self::sha(i),
                },
            ),
            Q::Checkout(i) => (
                Kind::Checkout,
                Request::Checkout {
                    path: match i % 4 {
                        0 => root,
                        1 => self.dir.join("nope"),
                        2 => PathBuf::from(""),
                        _ => PathBuf::from("/"),
                    },
                },
            ),
            Q::Codex => (
                Kind::Codex,
                Request::Harness {
                    harness: Harness::Codex,
                },
            ),
            Q::Claude => (
                Kind::Claude,
                Request::Harness {
                    harness: Harness::Claude,
                },
            ),
            Q::Commit => (
                Kind::Apply,
                Request::Apply {
                    target: self.target.clone(),
                    action: GitAction::Commit("m".into()),
                },
            ),
            Q::SnapshotAtCap => unreachable!(),
        }
    }

    fn padded(prefix: &str, suffix: &str, total: usize, fill: u8) -> Vec<u8> {
        let mut v = prefix.as_bytes().to_vec();
        v.resize(total - suffix.len(), fill);
        v.extend_from_slice(suffix.as_bytes());
        v
    }

    fn live_wait(&self) -> Option<u64> {
        self.reqs.iter().find_map(|(id, rs)| {
            rs.iter()
                .any(|r| r.kind == Kind::SignIn(Mode::Wait) && !r.done)
                .then_some(*id)
        })
    }

    fn signin_pending(&self) -> bool {
        self.reqs
            .values()
            .flatten()
            .any(|r| matches!(r.kind, Kind::SignIn(_)) && !r.done)
    }

    // ------------------------------------------------------------ receiving

    fn alive(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(None))
    }

    fn drain(&mut self) -> Result<(), Failure> {
        if !self.ended && self.alive() {
            self.peak_kb = self.peak_kb.max(kb(self.child.id()));
        }
        while let Ok(ev) = self.rx.try_recv() {
            self.event(ev)?;
        }
        Ok(())
    }

    fn event(&mut self, ev: Ev) -> Result<(), Failure> {
        match ev {
            Ev::Eof => {
                self.eof = true;
                Ok(())
            }
            Ev::Bad(e) => Err(Failure::assert(
                "server-output-valid",
                format!("the server wrote something that is not a reply frame: {e}"),
            )),
            Ev::Frame(Envelope { id, body }) => self.reply(id, body),
        }
    }

    fn reply(&mut self, id: u64, body: Response) -> Result<(), Failure> {
        if let Some(log) = std::env::var_os("RP_WIRE_LOG") {
            let mut f = fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(log)
                .unwrap();
            let text = format!("{body:?}");
            let _ = writeln!(f, "reply {}", &text[..text.len().min(90)]);
        }
        let closing = self.closing;
        let build = self.build.clone();
        let claude_hangs = self.claude_hangs;
        let Some(list) = self.reqs.get_mut(&id) else {
            return Err(Failure::assert(
                "reply-id-known",
                format!("a reply with id {id}, which no request used: {body:?}"),
            ));
        };
        if let Response::Prompt(p) = body {
            let Some(r) = list
                .iter_mut()
                .find(|r| matches!(r.kind, Kind::SignIn(_)) && !r.done)
            else {
                return Err(Failure::assert(
                    "prompt-only-for-sign-in",
                    format!("Prompt {p:?} with id {id}, which has no running SignIn"),
                ));
            };
            if !p.valid() {
                return Err(Failure::assert("prompt-valid", format!("{p:?}")));
            }
            r.prompts.push(p);
            return Ok(());
        }
        // A Harness error belongs to Claude when its check hangs, else to Codex, if both wait
        // under one id.
        let rank = |k: Kind| match (k, &body) {
            (Kind::Claude, Response::Harness(Err(_))) => !claude_hangs as u8,
            (Kind::Codex, Response::Harness(Err(_))) => claude_hangs as u8,
            _ => 0,
        };
        let Some(r) = list
            .iter_mut()
            .filter(|r| !r.done && accepts(r.kind, &body))
            .min_by_key(|r| rank(r.kind))
        else {
            let kinds: Vec<_> = list.iter().map(|r| (r.kind, r.done)).collect();
            return Err(Failure::assert(
                "one-final-reply-of-its-own-kind",
                format!("reply {body:?} with id {id} matches no unanswered request ({kinds:?})"),
            ));
        };
        r.done = true;
        let url = Prompt::Url("https://auth.example.test/device".into());
        let code = Prompt::Code("ABCD-12345".into());
        let bad = |msg: String| Err(Failure::assert("reply-content", format!("id {id}: {msg}")));
        match (r.kind, &body) {
            (
                Kind::Hello,
                Response::Hello {
                    version,
                    build: b,
                    os,
                    arch,
                },
            ) => {
                if *version != VERSION
                    || *b != build
                    || os != std::env::consts::OS
                    || arch != std::env::consts::ARCH
                {
                    return bad(format!(
                        "Hello {body:?}, want version {VERSION} build {build}"
                    ));
                }
            }
            (Kind::Codex, Response::Harness(h)) => {
                // A check the closing connection cancelled answers Err.
                if *h != Ok(HarnessStatus::SignedIn("ChatGPT".into())) && !(closing && h.is_err()) {
                    return bad(format!("Codex status {h:?}"));
                }
            }
            (Kind::Claude, Response::Harness(h)) => {
                let ok = if claude_hangs || closing && h.is_err() {
                    h.is_err()
                } else {
                    *h == Ok(HarnessStatus::NotInstalled)
                };
                if !ok {
                    return bad(format!("Claude status {h:?} (hangs: {claude_hangs})"));
                }
                if claude_hangs && r.at.elapsed() > Duration::from_secs(5) {
                    return bad("a hung status check took longer than its timeout".into());
                }
            }
            (Kind::SignInBusy, Response::SignIn(s)) => {
                if !matches!(s, Err(e) if e.contains("Another sign-in")) {
                    return bad(format!("second sign-in: {s:?}"));
                }
            }
            (Kind::SignIn(mode), Response::SignIn(s)) => {
                let (ok, prompts): (bool, Vec<Prompt>) = match mode {
                    Mode::Fast => (true, vec![url, code]),
                    Mode::Fail => (false, vec![url]),
                    Mode::Wait => (false, vec![Prompt::Code("WXYZ-98765".into())]),
                    Mode::Flood => (false, vec![]),
                    Mode::Silent => (true, vec![]),
                };
                if mode == Mode::Wait {
                    if !r.cancelled && !closing {
                        return Err(Failure::assert(
                            "cancel-only-that-one",
                            format!(
                                "sign-in {id} ended ({s:?}) though nothing cancelled it and the connection is open"
                            ),
                        ));
                    }
                    if !matches!(s, Err(e) if e == "Sign-in cancelled.") {
                        return bad(format!("cancelled sign-in answered {s:?}"));
                    }
                } else if s.is_ok() != ok && !closing {
                    return bad(format!("{mode:?} sign-in answered {s:?}"));
                }
                if !closing && r.prompts != prompts && mode != Mode::Wait {
                    return bad(format!(
                        "{mode:?} sign-in relayed {:?}, want {prompts:?}",
                        r.prompts
                    ));
                }
            }
            _ => {}
        }
        Ok(())
    }

    /// Whether `r` may still be unanswered when the step ends.
    fn slow(&self, r: &Req) -> bool {
        match r.kind {
            Kind::SignIn(Mode::Wait) => !r.cancelled && !self.closing,
            Kind::Apply => r.gated && !self.gate_open && !self.closing,
            Kind::Hello => r.gated && !self.closing,
            _ => false,
        }
    }

    fn unanswered(&self, all: bool) -> Vec<String> {
        self.reqs
            .iter()
            .flat_map(|(id, rs)| rs.iter().map(move |r| (*id, r)))
            .filter(|(_, r)| !r.done && (all || !self.slow(r)))
            .map(|(id, r)| format!("{id}:{:?}", r.kind))
            .collect()
    }

    fn check_alive(&mut self, what: &str) -> Result<(), Failure> {
        if let Ok(Some(status)) = self.child.try_wait() {
            return Err(Failure::assert(
                "server-stays-up",
                format!(
                    "the server exited ({status}) {what}; stderr: {}",
                    self.stderr_text()
                ),
            ));
        }
        Ok(())
    }

    fn stderr_text(&self) -> String {
        self.stderr.lock().unwrap().clone()
    }

    /// Waits until every request that should finish has.
    fn quiesce(&mut self) -> Result<(), Failure> {
        let start = Instant::now();
        loop {
            self.drain()?;
            if self.unanswered(false).is_empty() {
                return Ok(());
            }
            self.check_alive("while requests were unanswered")?;
            if start.elapsed() > LIMIT {
                return Err(Failure::assert(
                    "reply-timeout",
                    format!("no reply after {LIMIT:?}: {:?}", self.unanswered(false)),
                ));
            }
            match self.rx.recv_timeout(Duration::from_millis(20)) {
                Ok(ev) => self.event(ev)?,
                Err(_) => {}
            }
        }
    }

    fn step_end(&mut self, wait: bool) -> Result<(), Failure> {
        if wait {
            self.quiesce()?;
        } else {
            self.drain()?;
        }
        self.check_files()
    }

    fn check_files(&self) -> Result<(), Failure> {
        for p in [
            self.repo.join("PWNED"),
            self.dir.join("PWNED"),
            self.fix.join("PWNED"),
        ] {
            if p.exists() {
                return Err(Failure::assert(
                    "no-write-outside",
                    format!("{} exists", p.display()),
                ));
            }
        }
        Ok(())
    }

    // ------------------------------------------------------------ ending

    /// Waits for the server to exit and checks everything a finished connection owes.
    fn finish(&mut self, code: i32, what: &str) -> Result<(), Failure> {
        self.ended = true;
        self.closing = true;
        let start = Instant::now();
        let status = loop {
            if let Err(e) = self.drain() {
                self.kill();
                return Err(e);
            }
            match self.child.try_wait() {
                Ok(Some(s)) => break s,
                _ if start.elapsed() > exit_limit() => {
                    let pending = self.unanswered(true);
                    self.kill();
                    return Err(Failure::assert(
                        "server-exits",
                        format!(
                            "the server was still running {EXIT:?} after {what}; unanswered: {pending:?}; stderr: {}",
                            self.stderr_text()
                        ),
                    ));
                }
                _ => std::thread::sleep(Duration::from_millis(10)),
            }
        };
        // Everything the server wrote is in the pipe; read it to EOF.
        let start = Instant::now();
        while !self.eof {
            match self.rx.recv_timeout(Duration::from_millis(50)) {
                Ok(ev) => self.event(ev)?,
                Err(_) if start.elapsed() > Duration::from_secs(2) => break,
                Err(_) => {}
            }
        }
        let stderr = self.stderr_text();
        if stderr.contains("panicked") {
            return Err(Failure::assert(
                "no-panic",
                format!("after {what}: {stderr}"),
            ));
        }
        if status.code() != Some(code) {
            return Err(Failure::assert(
                "exit-code",
                format!(
                    "after {what} the server exited {status}, want code {code}; stderr: {stderr}"
                ),
            ));
        }
        if code == 1 && !stderr.contains("slice-server: ") {
            return Err(Failure::assert(
                "clean-error",
                format!("after {what}: stderr {stderr:?}"),
            ));
        }
        let left = self.unanswered(true);
        if !left.is_empty() {
            return Err(Failure::assert(
                "reply-before-exit",
                format!(
                    "after {what} the server exited with these requests unanswered: {left:?}; stderr: {stderr}"
                ),
            ));
        }
        if let Some(log) = std::env::var_os("RP_WIRE_LOG") {
            let mut f = fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(log)
                .unwrap();
            let _ = writeln!(f, "peak {} MiB after {what}", self.peak_kb / 1024);
        }
        if self.peak_kb > PEAK_KB {
            return Err(Failure::assert(
                "bounded-memory",
                format!("the server's peak was {} MiB", self.peak_kb / 1024),
            ));
        }
        let end = Instant::now();
        let mut leaked = self.leaked();
        while !leaked.is_empty() && end.elapsed() < Duration::from_secs(2) {
            std::thread::sleep(Duration::from_millis(50));
            leaked = self.leaked();
        }
        if !leaked.is_empty() {
            self.kill();
            return Err(Failure::assert(
                "no-leaked-process",
                format!(
                    "after {what} these processes of the connection were still alive: {leaked:?}"
                ),
            ));
        }
        self.check_files()
    }

    /// Live processes that belong to this connection: anything whose working folder or command
    /// line is under the temporary folder.
    fn leaked(&self) -> Vec<String> {
        let (me, dir) = (std::process::id(), self.dir.to_string_lossy().into_owned());
        let mut found = Vec::new();
        let Ok(entries) = fs::read_dir("/proc") else {
            return found;
        };
        for e in entries.flatten() {
            let Ok(pid) = e.file_name().to_string_lossy().parse::<u32>() else {
                continue;
            };
            if pid == me {
                continue;
            }
            let stat = fs::read_to_string(format!("/proc/{pid}/stat")).unwrap_or_default();
            if stat
                .rsplit(')')
                .next()
                .is_some_and(|s| s.trim_start().starts_with('Z'))
            {
                continue;
            }
            let cmd = fs::read(format!("/proc/{pid}/cmdline")).unwrap_or_default();
            let cmd = String::from_utf8_lossy(&cmd).replace('\0', " ");
            let cwd = fs::read_link(format!("/proc/{pid}/cwd"))
                .map(|p| p.to_string_lossy().into_owned())
                .unwrap_or_default();
            if cmd.contains(&dir) || cwd.starts_with(&dir) {
                found.push(format!("{pid} {cmd} (cwd {cwd})"));
            }
        }
        found
    }

    fn kill(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        // Anything the server left behind belongs to this folder. A script that is forking
        // while it dies can leave a child the first pass missed, so scan until two clean passes.
        let dir = self.dir.to_string_lossy().into_owned();
        let mut clean = 0;
        for _ in 0..200 {
            let mut any = false;
            if let Ok(entries) = fs::read_dir("/proc") {
                for e in entries.flatten() {
                    let Ok(pid) = e.file_name().to_string_lossy().parse::<u32>() else {
                        continue;
                    };
                    if pid == std::process::id() {
                        continue;
                    }
                    let cwd = fs::read_link(format!("/proc/{pid}/cwd"))
                        .map(|p| p.to_string_lossy().into_owned())
                        .unwrap_or_default();
                    if cwd.starts_with(&dir) {
                        any = true;
                        let _ = Command::new("kill")
                            .args(["-KILL", &pid.to_string()])
                            .status();
                    }
                }
            }
            clean = if any { 0 } else { clean + 1 };
            if clean >= 2 {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let _ = fs::remove_dir_all(&self.dir);
    }
}

impl Drop for Sess {
    fn drop(&mut self) {
        self.kill();
        let _ = fs::remove_dir_all(&self.dir);
    }
}

fn accepts(kind: Kind, r: &Response) -> bool {
    matches!(
        (kind, r),
        (Kind::Hello, Response::Hello { .. })
            | (Kind::Snapshot, Response::Snapshot(_))
            | (
                Kind::BigSnapshot,
                Response::Snapshot(_) | Response::Error(_)
            )
            | (Kind::Patch, Response::Patch(_))
            | (Kind::Stats, Response::Stats(_))
            | (Kind::Checkout, Response::Checkout(_))
            | (
                Kind::Codex,
                Response::Harness(Ok(HarnessStatus::SignedIn(_)))
            )
            | (Kind::Codex, Response::Harness(Err(_)))
            | (
                Kind::Claude,
                Response::Harness(Ok(HarnessStatus::NotInstalled))
            )
            | (Kind::Claude, Response::Harness(Err(_)))
            | (Kind::SignIn(_) | Kind::SignInBusy, Response::SignIn(_))
            | (Kind::Cancel, Response::Cancelled)
            | (Kind::Apply, Response::Apply(_))
            | (Kind::Error, Response::Error(_))
    )
}

// ---------------------------------------------------------------- host

fn run(s: &mut Sess, a: Act, ctx: &HostCtx) -> Result<(), Failure> {
    if let Some(log) = std::env::var_os("RP_WIRE_LOG") {
        let mut f = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(log)
            .unwrap();
        let _ = writeln!(f, "{a:?}");
    }
    let wait;
    match a {
        Act::Hello {
            id,
            version,
            wait: w,
        } => {
            let id = s.pick(id);
            s.send(id, Kind::Hello, &Request::Hello { version });
            wait = w;
        }
        Act::FirstWrong { q } => {
            s.sent_hello = true;
            let id = s.pick(IdSel::Fresh);
            let request = match q {
                Q::Snapshot | Q::SnapshotAtCap => Request::Snapshot {
                    path: s.repo.clone(),
                },
                Q::Codex => Request::Harness {
                    harness: Harness::Codex,
                },
                _ => Request::Cancel { id: 1 },
            };
            // Whatever it is, the server answers once with an error and ends.
            s.register(id, Kind::Error);
            let bytes = protocol::encode(id, &request).unwrap();
            s.put(frame(&bytes));
            return s.finish(1, "a first request that was not Hello");
        }
        Act::Req { id, q, wait: w } => {
            let id = s.pick(id);
            if let Q::SnapshotAtCap = q {
                let (p, x) = (
                    r#"{"id":"#.to_owned() + &id.to_string() + r#","body":{"Snapshot":{"path":""#,
                    r#""}}}"#,
                );
                let body = Sess::padded(&p, x, MAX_FRAME, b'x');
                s.register(id, Kind::BigSnapshot);
                s.put(frame(&body));
            } else {
                let (kind, request) = s.request(q);
                s.send(id, kind, &request);
            }
            wait = w;
        }
        Act::Burst { qs } => {
            let mut bytes = Vec::new();
            for q in qs {
                s.next += 1;
                let id = s.next;
                let (kind, request) = s.request(q);
                s.register(id, kind);
                bytes.extend(frame(&protocol::encode(id, &request).unwrap()));
            }
            s.put(bytes);
            wait = true;
        }
        Act::Flood { n } => {
            let mut bytes = Vec::new();
            for _ in 0..n {
                s.next += 1;
                let id = s.next;
                s.register(id, Kind::Hello);
                bytes.extend(frame(
                    &protocol::encode(id, &Request::Hello { version: VERSION }).unwrap(),
                ));
            }
            s.put(bytes);
            wait = true;
        }
        Act::SignIn { id, mode, wait: w } => {
            let id = s.pick(id);
            let name = format!("{mode:?}").to_lowercase();
            fs::write(s.fix.join("mode"), name).unwrap();
            s.send(
                id,
                Kind::SignIn(mode),
                &Request::SignIn {
                    harness: Harness::Codex,
                },
            );
            wait = w;
        }
        Act::SignInBusy { wait: w } => {
            let id = s.pick(IdSel::Fresh);
            s.send(
                id,
                Kind::SignInBusy,
                &Request::SignIn {
                    harness: Harness::Codex,
                },
            );
            wait = w;
        }
        Act::Cancel {
            target,
            twice,
            wait: w,
        } => {
            let live = s.live_wait();
            let first = s.pick(IdSel::Fresh);
            let finished = s
                .reqs
                .iter()
                .find(|(k, rs)| **k != first && rs.iter().all(|r| r.done))
                .map(|(k, _)| *k);
            let victim = match target {
                Target_::Live => live.unwrap_or(7777),
                Target_::Finished => finished.unwrap_or(8888),
                Target_::Unknown => 999_999_999,
                Target_::Zero => 0,
                Target_::Max => u64::MAX,
                Target_::SelfId => first,
            };
            // A planted fault: Cancel names the wrong request.
            let sent = if ctx.bug.is_some() && live == Some(victim) {
                victim + 1
            } else {
                victim
            };
            for r in s.reqs.get_mut(&victim).into_iter().flatten() {
                if matches!(r.kind, Kind::SignIn(_)) && !r.done {
                    r.cancelled = true;
                }
            }
            s.send(first, Kind::Cancel, &Request::Cancel { id: sent });
            if twice {
                let second = s.pick(IdSel::Fresh);
                s.send(second, Kind::Cancel, &Request::Cancel { id: sent });
            }
            wait = w;
        }
        Act::Release => {
            fs::write(&s.gate, "").unwrap();
            s.gate_open = true;
            wait = true;
        }
        Act::Raw { kind, wait: w } => {
            let id = s.pick(IdSel::Fresh);
            let at_cap = |s: &str, tail: &str| Sess::padded(s, tail, MAX_FRAME, b' ');
            let (body, k): (Vec<u8>, Kind) = match kind {
                    Raw::UnknownVariant => (format!(r#"{{"id":{id},"body":{{"Run":{{"command":"touch PWNED"}}}}}}"#).into(), Kind::Error),
                    Raw::WrongField => (format!(r#"{{"id":{id},"body":{{"Snapshot":{{"path":7}}}}}}"#).into(), Kind::Error),
                    Raw::BareName => (format!(r#"{{"id":{id},"body":"Snapshot"}}"#).into(), Kind::Error),
                    Raw::ExtraFields => (format!(r#"{{"id":{id},"extra":[1],"body":{{"Hello":{{"version":2,"junk":true}}}},"more":null}}"#).into(), Kind::Hello),
                    Raw::BodyNull => (format!(r#"{{"id":{id},"body":null}}"#).into(), Kind::Error),
                    Raw::BodyScalar => (format!(r#"{{"id":{id},"body":5}}"#).into(), Kind::Error),
                    Raw::BodyArray => (format!(r#"{{"id":{id},"body":[]}}"#).into(), Kind::Error),
                    Raw::ResponseShaped => (format!(r#"{{"id":{id},"body":{{"Prompt":{{"Url":"https://x.example"}}}}}}"#).into(), Kind::Error),
                    Raw::CancelNegative => (format!(r#"{{"id":{id},"body":{{"Cancel":{{"id":-1}}}}}}"#).into(), Kind::Error),
                    Raw::CancelFloat => (format!(r#"{{"id":{id},"body":{{"Cancel":{{"id":1.5}}}}}}"#).into(), Kind::Error),
                    Raw::HelloNoVersion => (format!(r#"{{"id":{id},"body":{{"Hello":{{}}}}}}"#).into(), Kind::Error),
                    Raw::HelloAtCap => (at_cap(&format!(r#"{{"id":{id},"body":{{"Hello":{{"version":2}}}}}}"#), ""), Kind::Hello),
                    Raw::UnknownVariantAtCap => (
                        Sess::padded(&format!(r#"{{"id":{id},"body":{{""#), r#"":{}}}"#, MAX_FRAME, b'V'),
                        Kind::Error,
                    ),
                };
            s.register(id, k);
            s.put(frame(&body));
            wait = w;
        }
        Act::Fatal { kind } => {
            let (bytes, what): (Vec<u8>, &str) = match kind {
                Fatal::BadJson => (frame(b"not json at all"), "invalid JSON"),
                Fatal::EmptyFrame => (frame(b""), "an empty frame"),
                Fatal::BadUtf8 => (frame(b"{\"id\":1,\"body\":\"\xff\xfe\"}"), "invalid UTF-8"),
                Fatal::NoBody => (frame(br#"{"id":4}"#), "an envelope without a body"),
                Fatal::NegId => (frame(br#"{"id":-1,"body":null}"#), "a negative id"),
                Fatal::StrId => (frame(br#"{"id":"7","body":null}"#), "a string id"),
                Fatal::FloatId => (frame(br#"{"id":7.0,"body":null}"#), "a float id"),
                Fatal::OverCapHeader => (
                    ((MAX_FRAME + 1) as u32).to_be_bytes().to_vec(),
                    "a header over the cap",
                ),
                Fatal::OverCapBody => {
                    let mut v = ((MAX_FRAME + 1) as u32).to_be_bytes().to_vec();
                    v.extend(std::iter::repeat_n(b' ', MAX_FRAME + 1));
                    (v, "a frame over the cap")
                }
                Fatal::HeaderMax => (u32::MAX.to_be_bytes().to_vec(), "a header of 4 GiB"),
                Fatal::LieShort(k) => {
                    let body = br#"{"id":9,"body":{"Hello":{"version":2}}}"#;
                    let cut = 1 + (k as usize % 12);
                    let mut v = ((body.len() - cut) as u32).to_be_bytes().to_vec();
                    v.extend_from_slice(body);
                    (v, "a header shorter than its frame")
                }
                Fatal::LieShortPadded => {
                    s.next += 1;
                    let id = s.next;
                    let body = format!(r#"{{"id":{id},"body":{{"Hello":{{"version":2}}}}}}"#);
                    let mut v = (body.len() as u32).to_be_bytes().to_vec();
                    v.extend_from_slice(body.as_bytes());
                    v.extend_from_slice(b"        ");
                    s.register(id, Kind::Hello);
                    (v, "a frame followed by spaces that read as a header")
                }
            };
            s.put(bytes);
            return s.finish(1, what);
        }
        Act::Partial { keep } => {
            s.next += 1;
            let id = s.next;
            let whole = frame(&protocol::encode(id, &Request::Hello { version: VERSION }).unwrap());
            let keep = (keep as usize).clamp(1, whole.len() - 1);
            s.put(whole[..keep].to_vec());
            s.partial = Some(whole[keep..].to_vec());
            s.register(id, Kind::Hello);
            // The Hello is answered only once the frame is whole.
            s.reqs.get_mut(&id).unwrap()[0].gated = true;
            s.sent_hello = true;
            wait = false;
        }
        Act::Finish => {
            if let Some(rest) = s.partial.take() {
                s.put(rest);
            }
            for r in s.reqs.values_mut().flatten() {
                if r.kind == Kind::Hello {
                    r.gated = false;
                }
            }
            wait = true;
        }
        Act::LieLong { more } => {
            let body = br#"{"id":9,"body":{"Hello":{"version":2}}}"#;
            let mut v = ((body.len() + 1 + more as usize) as u32)
                .to_be_bytes()
                .to_vec();
            v.extend_from_slice(body);
            s.put(v);
            s.lied = true;
            wait = false;
        }
        Act::Banner { lead, partials } => {
            let len = [
                0usize,
                1,
                100,
                4096,
                MARKER_WITHIN - 1,
                MARKER_WITHIN + 1,
                MARKER_WITHIN + 100,
            ][lead as usize % 7];
            let unit: &[u8] = if partials {
                &MARKER[..MARKER.len() - 3]
            } else {
                b"Welcome to devbox\n\x00x"
            };
            let mut stream: Vec<u8> = unit.iter().copied().cycle().take(len).collect();
            if let Some(p) = stream.windows(MARKER.len()).position(|w| w == MARKER) {
                stream.truncate(p);
            }
            let start = stream.len();
            // As `announce` writes it: a newline, then the marker.
            stream.push(b'\n');
            stream.extend_from_slice(MARKER);
            stream.extend(frame(b"{}"));
            let mut r = &stream[..];
            let found = protocol::skip_to_marker(&mut r);
            let want = start <= MARKER_WITHIN;
            match (found, want) {
                (Ok(()), true) => {
                    let f = protocol::read_frame(&mut r);
                    if !matches!(&f, Ok(Some(b)) if b == b"{}") {
                        return Err(Failure::assert("banner-then-frame", format!("{f:?}")));
                    }
                }
                (Err(_), false) => {}
                (found, want) => {
                    return Err(Failure::assert(
                        "banner-skipped",
                        format!(
                            "marker at {start} bytes: skip_to_marker returned {found:?}, want ok={want}"
                        ),
                    ));
                }
            }
            return Ok(());
        }
        Act::Encode { delta } => {
            let body = |n: usize| Response::Apply(Err("x".repeat(n)));
            let base = protocol::encode(1, &body(0)).unwrap().len();
            let n = (MAX_FRAME as i64 - base as i64 + delta as i64) as usize;
            let want_ok = delta <= 0;
            match (protocol::encode(1, &body(n)), want_ok) {
                (Ok(bytes), true) => {
                    let mut w = Vec::new();
                    protocol::write_frame(&mut w, &bytes)
                        .map_err(|e| Failure::assert("write-at-cap", e.to_string()))?;
                    let back = protocol::read_frame(&mut &w[..]);
                    if !matches!(&back, Ok(Some(b)) if *b == bytes) {
                        return Err(Failure::assert(
                            "read-at-cap",
                            format!("{:?}", back.map(|b| b.map(|b| b.len()))),
                        ));
                    }
                    if protocol::receive::<Response>(&mut &w[..]).is_err() {
                        return Err(Failure::assert(
                            "receive-at-cap",
                            "a frame at the cap did not decode".to_string(),
                        ));
                    }
                }
                (Err(e), false) if e.kind() == std::io::ErrorKind::InvalidInput => {}
                (r, _) => {
                    return Err(Failure::assert(
                        "encode-cap",
                        format!("delta {delta}: {:?}, want ok={want_ok}", r.map(|b| b.len())),
                    ));
                }
            }
            return Ok(());
        }
        Act::Bloat => {
            let dir = s.repo.join("bloat");
            fs::create_dir_all(&dir).unwrap();
            for i in 0..90_000 {
                fs::write(dir.join(format!("{i:05}-{}", "n".repeat(120))), "").unwrap();
            }
            s.bloated = true;
            return Ok(());
        }
        Act::Wait => wait = true,
        Act::Close => {
            s.drain()?;
            s.closing = true;
            for rs in s.reqs.values_mut() {
                rs.retain(|r| !(r.kind == Kind::Hello && r.gated));
            }
            let _ = s.out.send(Out::Close);
            let torn = s.partial.is_some() || s.lied;
            return s.finish(if torn { 1 } else { 0 }, "EOF with requests in flight");
        }
    }
    s.step_end(wait)
}

struct Wire;

impl Host for Wire {
    type App = Sess;
    type Action = Act;
    type Reply = ();
    type Snap = String;

    fn open(&self, ctx: &HostCtx) -> Result<Sess, Failure> {
        Sess::open(ctx.seed)
    }

    fn act(&self, s: &mut Sess, a: Act, ctx: &HostCtx) -> Result<(), Failure> {
        let result = run(s, a, ctx);
        if result.is_err() {
            // A failed trial may be abandoned without a close: leave nothing running.
            s.kill();
        }
        result
    }

    fn observe(&self, s: &Sess, _: &HostCtx) -> Option<String> {
        let pending = s.reqs.values().flatten().filter(|r| !r.done).count();
        Some(format!(
            "{} sent, {pending} unanswered, ended={}",
            s.reqs.values().map(Vec::len).sum::<usize>(),
            s.ended
        ))
    }

    fn close(&self, s: Sess, _: &HostCtx) {
        drop(s);
    }
}

// ---------------------------------------------------------------- test

struct WireTest;

impl Test for WireTest {
    type State = ();
    type Action = Act;

    fn info(&self) -> TestInfo {
        TestInfo {
            id: "rp-wire".into(),
            description: Some(
                "Slice server wire protocol, dispatch and Cancel over a real process".into(),
            ),
            max_steps: Some(MAX_STEPS as u32),
            hosts: vec!["wire".into()],
            bug: Some("cancel-wrong-id".into()),
            services: None,
            concurrency: None,
            allow_pending: None,
            processes: None,
        }
    }

    fn hosts(&self) -> Hosts {
        Hosts::new().host("wire", Wire)
    }

    fn state(&self) {}

    fn choices(&self, w: &World<'_, ()>) -> Vec<Choice<Act>> {
        let s = w.app::<Sess>("wire");
        let c = |a: Act| Choice::exact(a);
        if s.ended {
            return vec![c(Act::Wait)];
        }
        // Every trial ends in EOF, so the end-of-connection checks always run.
        if w.step + 1 >= MAX_STEPS {
            return vec![c(Act::Close)];
        }
        let ids = [
            IdSel::Fresh,
            IdSel::Fresh,
            IdSel::Fresh,
            IdSel::Zero,
            IdSel::Max,
            IdSel::Js,
            IdSel::Reuse(0),
            IdSel::Reuse(1),
        ];
        let mut v = Vec::new();
        if !s.sent_hello {
            for version in [VERSION, VERSION, 1, 0, u32::MAX] {
                v.push(
                    c(Act::Hello {
                        id: IdSel::Fresh,
                        version,
                        wait: true,
                    })
                    .weight(4),
                );
            }
            for q in [Q::Snapshot, Q::Codex, Q::Commit] {
                v.push(c(Act::FirstWrong { q }));
            }
            for id in [IdSel::Zero, IdSel::Max, IdSel::Js] {
                v.push(c(Act::Hello {
                    id,
                    version: VERSION,
                    wait: true,
                }));
            }
            return v;
        }
        if s.partial.is_some() {
            return vec![c(Act::Finish).weight(3), c(Act::Close), c(Act::Wait)];
        }
        if s.lied {
            return vec![c(Act::Close)];
        }
        for (i, id) in ids.iter().enumerate() {
            v.push(c(Act::Hello {
                id: *id,
                version: VERSION,
                wait: i % 2 == 0,
            }));
        }
        let qs = [
            Q::Snapshot,
            Q::Stats(0),
            Q::Stats(3),
            Q::Stats(5),
            Q::Patch(0),
            Q::Patch(3),
            Q::Patch(5),
            Q::Patch(7),
            Q::Checkout(0),
            Q::Checkout(1),
            Q::Checkout(2),
            Q::Checkout(3),
            Q::Codex,
            Q::Claude,
            Q::Commit,
        ];
        for q in qs {
            for id in [
                IdSel::Fresh,
                IdSel::Fresh,
                IdSel::Zero,
                IdSel::Max,
                IdSel::Reuse(2),
            ] {
                v.push(c(Act::Req { id, q, wait: false }));
            }
            v.push(
                c(Act::Req {
                    id: IdSel::Fresh,
                    q,
                    wait: true,
                })
                .weight(2),
            );
        }
        v.push(
            c(Act::Burst {
                qs: vec![
                    Q::Snapshot,
                    Q::Codex,
                    Q::Claude,
                    Q::Stats(0),
                    Q::Patch(0),
                    Q::Checkout(0),
                ],
            })
            .weight(3),
        );
        v.push(c(Act::Burst {
            qs: vec![Q::Codex; 6],
        }));
        let mixed = [
            Q::Snapshot,
            Q::Stats(0),
            Q::Patch(0),
            Q::Checkout(0),
            Q::Codex,
            Q::Claude,
            Q::Patch(3),
            Q::Stats(5),
        ];
        v.push(c(Act::Burst {
            qs: mixed.iter().copied().cycle().take(40).collect(),
        }));
        v.push(c(Act::Flood { n: 200 }));
        v.push(c(Act::Flood { n: 3000 }).weight(1));
        v.push(
            c(Act::Req {
                id: IdSel::Fresh,
                q: Q::SnapshotAtCap,
                wait: true,
            })
            .weight(1),
        );
        for kind in [
            Raw::UnknownVariant,
            Raw::WrongField,
            Raw::BareName,
            Raw::ExtraFields,
            Raw::BodyNull,
            Raw::BodyScalar,
            Raw::BodyArray,
            Raw::ResponseShaped,
            Raw::CancelNegative,
            Raw::CancelFloat,
            Raw::HelloNoVersion,
            Raw::HelloAtCap,
            Raw::UnknownVariantAtCap,
        ] {
            v.push(c(Act::Raw { kind, wait: true }));
            v.push(c(Act::Raw { kind, wait: false }));
        }
        let pending = s.signin_pending();
        if !pending {
            for mode in [
                Mode::Fast,
                Mode::Fail,
                Mode::Wait,
                Mode::Wait,
                Mode::Flood,
                Mode::Silent,
            ] {
                for id in [IdSel::Fresh, IdSel::Fresh, IdSel::Zero, IdSel::Max] {
                    let weight = if mode == Mode::Wait { 8 } else { 2 };
                    v.push(
                        c(Act::SignIn {
                            id,
                            mode,
                            wait: !matches!(mode, Mode::Wait),
                        })
                        .weight(weight),
                    );
                }
            }
        }
        if s.live_wait().is_some() {
            v.push(c(Act::SignInBusy { wait: true }).weight(2));
            for target in [
                Target_::Live,
                Target_::Live,
                Target_::Live,
                Target_::Finished,
                Target_::Unknown,
                Target_::Zero,
                Target_::Max,
                Target_::SelfId,
            ] {
                for twice in [false, true] {
                    let weight = if matches!(target, Target_::Live) {
                        8
                    } else {
                        3
                    };
                    v.push(
                        c(Act::Cancel {
                            target,
                            twice,
                            wait: true,
                        })
                        .weight(weight),
                    );
                }
            }
        } else {
            for target in [
                Target_::Finished,
                Target_::Unknown,
                Target_::Zero,
                Target_::Max,
                Target_::SelfId,
            ] {
                v.push(c(Act::Cancel {
                    target,
                    twice: false,
                    wait: true,
                }));
            }
        }
        if !s.gate_open {
            v.push(c(Act::Release).weight(2));
        }
        for kind in [
            Fatal::BadJson,
            Fatal::EmptyFrame,
            Fatal::BadUtf8,
            Fatal::NoBody,
            Fatal::NegId,
            Fatal::StrId,
            Fatal::FloatId,
            Fatal::OverCapHeader,
            Fatal::OverCapBody,
            Fatal::HeaderMax,
            Fatal::LieShort(0),
            Fatal::LieShort(5),
            Fatal::LieShortPadded,
        ] {
            v.push(c(Act::Fatal { kind }));
        }
        for keep in [1, 2, 4, 5, 20] {
            v.push(c(Act::Partial { keep }));
        }
        v.push(c(Act::LieLong { more: 3 }));
        for lead in 0..7 {
            v.push(c(Act::Banner {
                lead,
                partials: lead % 2 == 0,
            }));
        }
        for delta in [-1, 0, 1] {
            v.push(c(Act::Encode { delta }));
        }
        if !s.bloated {
            v.push(c(Act::Bloat).weight(1));
        }
        v.push(c(Act::Wait));
        v.push(c(Act::Close).weight(1 + w.step as u32));
        v
    }

    fn act(&self, w: &mut World<'_, ()>, action: Act) -> Result<(), Failure> {
        w.send("wire", action);
        Ok(())
    }
}

fn main() {
    serve_tests(vec![Box::new(WireTest)]).unwrap();
}
