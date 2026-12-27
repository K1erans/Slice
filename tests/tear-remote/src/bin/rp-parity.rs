//! Parity between a repository read in process (the way the local backend does, through
//! `protocol::answer`) and an identical one served by the real `slice-server --stdio`
//! subprocess, JSON frames and all. The same random actions hit both; after every step
//! Snapshot, Patch, BranchPatch and Stats must match exactly, errors included, and the
//! client's own reply checks (`src/remote/reply.rs`) must accept every reply the server sent.
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use slice_core::fixture::Repo;
use slice_core::protocol::{self, Envelope, Request, Response};
use slice_core::{Action, Snapshot, Target};
use std::collections::HashMap;
use std::ffi::OsStr;
use std::io::{BufReader, Write};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::time::Duration;
use tear_host::{
    Choice, Failure, GenDesc, Host, HostCtx, Hosts, Test, TestInfo, World, g, serve_tests,
};

// The client's real reply checks, with minimal stand-ins for the two modules it names.
#[allow(dead_code)]
mod local {
    pub use slice_core::{Result, Snapshot};
}
#[allow(dead_code)]
mod state {
    pub use slice_core::{FileDiff, FileStat};
}
#[allow(dead_code)]
#[path = "../../../../src/remote/reply.rs"]
mod reply;

/// Paths, deliberately awkward. Raw bytes, so some are not UTF-8.
const NAMES: &[&[u8]] = &[
    b"a",
    b"b c",
    b"-lead",
    b"--help",
    b"-",
    "\u{fc}n\u{ef}/c\u{f6}d\u{e9}".as_bytes(),
    "\u{65e5}\u{672c}\u{8a9e}.txt".as_bytes(),
    "emoji-\u{1f600}".as_bytes(),
    b"tab\there",
    b"nl\nname",
    b"hunk\n@@ -3000000000,1 +1 @@\nx",
    b"ctl\x01\x02\x1f",
    b"sub/dir/file",
    b"sub/dir",
    b"quote\"s'",
    b"back\\slash",
    b"star*[?]",
    b":(top)x",
    b"\x01",
    b"x\x01y",
    b"trailing ",
    b".hidden",
    b"cr\rname",
    b"$(touch PWNED)",
    b"~",
    b"a b/c d",
    b"nl\n\x01ab",
];
/// Names Git accepts but Slice can't show as text.
const RAW: &[&[u8]] = &[b"bad\xff", b"\xc3\x28", b"dir\xff/file", b"caf\xe9"];
const BRANCHES: &[&str] = &[
    "topic",
    "feat/x",
    "-bad",
    "\u{fc}n\u{ef}",
    "a b",
    "main",
    "HEAD",
    "@",
    "x..y",
    "br\nnl",
    "two",
    "side",
];
const MESSAGES: &[&str] = &[
    "plain",
    "multi\nline\n\nbody",
    "\u{65e5}\u{672c}\u{8a9e} \u{1f600}",
    "-x",
    "ctl\x01\x02",
    "",
    "@@ -1 +1 @@",
    "tab\tsep",
];
const TARGETS: &[&[u8]] = &[
    b"a",
    b"-lead",
    b"../outside",
    b"nl\n@@ -1 +1 @@",
    b"bad\xff",
    b"/etc/passwd",
    b"b c",
];
const BASES: &[&str] = &[
    "--output=PWNED-marker",
    "--stat",
    "main",
    "topic",
    "HEAD",
    "HEAD~1",
    "-",
    "@{u}",
    "",
    "two",
    "side",
];

const BODIES: usize = 17;

fn body(i: u8) -> Vec<u8> {
    match i {
        0 => Vec::new(),
        1 => b"line\n".to_vec(),
        2 => b"one\ntwo\nthree\nfour\n".to_vec(),
        3 => b"crlf\r\nline2\r\nline3\r\n".to_vec(),
        4 => b"a\r\nb\nc\rd\r\n\n".to_vec(),
        5 => b"no newline".to_vec(),
        6 => "h\u{e9}llo w\u{f6}rld \u{65e5}\u{672c} \u{fffd}\n".as_bytes().to_vec(),
        7 => b"\x00\x01\x02\xff\n".to_vec(),
        8 => b"caf\xe9\n".to_vec(),
        9 => b"@@ -1 +1 @@\ndiff --git a/x b/x\n+++ b/x\n--- a/x\n\\ No newline at end of file\n@@ -3000000000 +3000000000 @@\n".to_vec(),
        10 => b"\x01\x02\x03\x1b[31mred\x1b[0m\n\x7f\x08\n".to_vec(),
        11 => (0..4900).flat_map(|_| [vec![b'x'; 99], b"\n".to_vec()].concat()).collect(),
        12 => (0..4000).flat_map(|_| [vec![1u8; 119], b"\n".to_vec()].concat()).collect(),
        13 => (0..6000).flat_map(|n| format!("line {n:0>90}\n").into_bytes()).collect(),
        14 => [vec![b'y'; 20 * 1024], b"\n".to_vec()].concat(),
        15 => (0..5001).flat_map(|_| b"s\n".to_vec()).collect(),
        _ => b"\n\n\n".to_vec(),
    }
}

fn name_path(root: &Path, i: u8) -> PathBuf {
    root.join(OsStr::from_bytes(NAMES[i as usize % NAMES.len()]))
}
fn name_str(i: u8) -> Option<&'static str> {
    std::str::from_utf8(NAMES[i as usize % NAMES.len()]).ok()
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "op")]
enum Act {
    Write { name: u8, body: u8 },
    Flood { kind: u8, stage: u8 },
    Land { name: u8, body: u8 },
    Raw { name: u8, body: u8 },
    Pile,
    Renamed { from: u8, to: u8, body: u8 },
    Remove { name: u8 },
    Move { from: u8, to: u8, git: u8 },
    Chmod { name: u8 },
    Link { name: u8, target: u8 },
    Cfg { key: u8 },
    Attr { kind: u8 },
    Stage { pick: u8, many: u8 },
    StageName { name: u8 },
    Unstage { pick: u8, many: u8 },
    Commit { msg: u8 },
    Stash,
    StashOp { verb: u8, index: u8 },
    Create { name: u8 },
    Switch { pick: u8 },
    RenameBranch { pick: u8, name: u8 },
    DeleteBranch { pick: u8 },
    Tag { name: u8, msg: u8, pick: u8 },
    DeleteTag { pick: u8 },
    Merge { pick: u8 },
    Undo,
    Revert { pick: u8 },
    Discard { pick: u8 },
    Ignore { pick: u8 },
    Identity { kind: u8 },
    Continue,
    Abort,
    Net { kind: u8 },
    Probe { kind: u8 },
    Refresh,
}

fn gen_for(op: &str, fields: &[(&str, i64)]) -> GenDesc {
    let mut all = vec![("op".to_owned(), g::constant(op))];
    all.extend(
        fields
            .iter()
            .map(|(k, max)| ((*k).to_owned(), g::int(0, *max))),
    );
    g::object(all)
}
fn pick_gen(op: &str, fields: &[(&str, i64)], weight: u32) -> Choice<Act> {
    Choice::generated(op, gen_for(op, fields)).weight(weight)
}

/// One request's two answers, as JSON, ready to compare.
struct Pair {
    kind: &'static str,
    local: Value,
    remote: Value,
}

struct Server {
    child: Child,
    stdin: ChildStdin,
    frames: Receiver<Result<Vec<u8>, String>>,
    next: u64,
}

impl Server {
    fn start() -> Result<Server, String> {
        let exe = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/debug/slice-server");
        let home = std::env::temp_dir().join(format!("rp-parity-home-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&home);
        let mut child = Command::new(&exe)
            .arg("--stdio")
            .env("HOME", &home)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_ALLOW_PROTOCOL", "file")
            .env_remove("GIT_TEMPLATE_DIR")
            .env_remove("SLICE_HARNESS_FIXTURE")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| format!("cannot start {}: {e}", exe.display()))?;
        let stdin = child.stdin.take().unwrap();
        let mut out = BufReader::new(child.stdout.take().unwrap());
        let (tx, frames) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            if let Err(e) = protocol::skip_to_marker(&mut out) {
                let _ = tx.send(Err(format!("marker: {e}")));
                return;
            }
            loop {
                match protocol::read_frame(&mut out) {
                    Ok(Some(f)) => {
                        if tx.send(Ok(f)).is_err() {
                            return;
                        }
                    }
                    Ok(None) => {
                        let _ = tx.send(Err("server closed its output".into()));
                        return;
                    }
                    Err(e) => {
                        let _ = tx.send(Err(format!("frame: {e}")));
                        return;
                    }
                }
            }
        });
        let mut server = Server {
            child,
            stdin,
            frames,
            next: 1,
        };
        let hello = server.call(&[Request::Hello {
            version: protocol::VERSION,
        }])?;
        match hello.into_iter().next() {
            Some(Ok(frame)) => {
                let env: Envelope<Response> =
                    serde_json::from_slice(&frame).map_err(|e| e.to_string())?;
                if !matches!(env.body, Response::Hello { .. }) {
                    return Err("no hello".into());
                }
            }
            other => return Err(format!("hello failed: {other:?}")),
        }
        Ok(server)
    }

    /// Sends every request at once, then collects the frames by id. An inner `Err` is a
    /// request the client could not even encode; the outer one is a dead or silent server.
    fn call(&mut self, reqs: &[Request]) -> Result<Vec<Result<Vec<u8>, String>>, String> {
        let mut ids = Vec::new();
        let mut out: Vec<Result<Vec<u8>, String>> = Vec::new();
        for r in reqs {
            let id = self.next;
            self.next += 1;
            match protocol::encode(id, r) {
                Ok(bytes) => {
                    protocol::write_frame(&mut self.stdin, &bytes)
                        .map_err(|e| format!("write: {e}"))?;
                    ids.push(Some(id));
                    out.push(Err("pending".into()));
                }
                Err(e) => {
                    ids.push(None);
                    out.push(Err(format!("encode: {e}")));
                }
            }
        }
        let _ = self.stdin.flush();
        let mut want = ids.iter().flatten().count();
        let by_id: HashMap<u64, usize> = ids
            .iter()
            .enumerate()
            .filter_map(|(i, id)| id.map(|id| (id, i)))
            .collect();
        while want > 0 {
            match self.frames.recv_timeout(Duration::from_secs(90)) {
                Ok(Ok(frame)) => {
                    let id = serde_json::from_slice::<Envelope<Value>>(&frame)
                        .map(|e| e.id)
                        .map_err(|e| format!("unreadable envelope: {e}"))?;
                    let slot = *by_id
                        .get(&id)
                        .ok_or_else(|| format!("reply for unknown id {id}"))?;
                    if out[slot].is_ok() {
                        return Err(format!("two replies for id {id}"));
                    }
                    out[slot] = Ok(frame);
                    want -= 1;
                }
                Ok(Err(e)) => return Err(e),
                Err(RecvTimeoutError::Timeout) => {
                    return Err(format!("no reply within 90s ({want} outstanding)"));
                }
                Err(RecvTimeoutError::Disconnected) => return Err("reader ended".into()),
            }
        }
        Ok(out)
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

struct Twin {
    local: Repo,
    remote: Repo,
    server: Server,
    target: [Option<Target>; 2],
    /// From the local side's last snapshot: what the next action may name.
    paths: Vec<String>,
    branches: Vec<String>,
    shas: Vec<String>,
    tags: Vec<String>,
    unborn_or_detached: bool,
}

/// The first string in a reply that holds a hunk header, for the failure message.
fn suspect(v: &Value) -> Option<String> {
    match v {
        Value::String(s) if s.contains("@@") => Some(s.chars().take(120).collect::<String>()),
        Value::Array(a) => a.iter().find_map(suspect),
        Value::Object(o) => o.values().find_map(suspect),
        _ => None,
    }
}

fn trace(line: &str) {
    if let Some(path) = std::env::var_os("RP_TRACE") {
        use std::io::Write;
        if let Ok(mut f) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
        {
            let t = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_millis() % 1_000_000);
            let _ = writeln!(f, "{t} {line}");
        }
    }
}

fn lossy(b: &[u8]) -> String {
    String::from_utf8_lossy(b).into_owned()
}

fn clip(s: &str, at: usize) -> String {
    let start = s
        .char_indices()
        .map(|(i, _)| i)
        .rfind(|&i| i <= at.saturating_sub(60))
        .unwrap_or(0);
    let tail: String = s[start..].chars().take(160).collect();
    format!("…{tail:?}…")
}

/// Where two JSON values first differ, with a little of each.
fn first_diff(a: &Value, b: &Value, at: &mut String) -> Option<(String, String)> {
    match (a, b) {
        (Value::Object(x), Value::Object(y)) => {
            for (k, v) in x {
                let n = at.len();
                at.push_str(&format!("/{k}"));
                match y.get(k) {
                    None => return Some(("present".into(), "missing".into())),
                    Some(w) => {
                        if let Some(d) = first_diff(v, w, at) {
                            return Some(d);
                        }
                    }
                }
                at.truncate(n);
            }
            y.keys().find(|k| !x.contains_key(*k)).map(|k| {
                at.push_str(&format!("/{k}"));
                ("missing".into(), "present".into())
            })
        }
        (Value::Array(x), Value::Array(y)) => {
            for (i, (v, w)) in x.iter().zip(y).enumerate() {
                let n = at.len();
                at.push_str(&format!("/{i}"));
                if let Some(d) = first_diff(v, w, at) {
                    return Some(d);
                }
                at.truncate(n);
            }
            (x.len() != y.len())
                .then(|| (format!("{} items", x.len()), format!("{} items", y.len())))
        }
        (Value::String(x), Value::String(y)) if x != y => {
            let i = x
                .bytes()
                .zip(y.bytes())
                .position(|(p, q)| p != q)
                .unwrap_or(x.len().min(y.len()));
            let i = (0..=i)
                .rev()
                .find(|&i| x.is_char_boundary(i) && y.is_char_boundary(i))
                .unwrap_or(0);
            Some((clip(x, i), clip(y, i)))
        }
        _ if a == b => None,
        _ => Some((
            a.to_string().chars().take(160).collect(),
            b.to_string().chars().take(160).collect(),
        )),
    }
}

impl Twin {
    fn roots(&self) -> [&Path; 2] {
        [&self.local.root, &self.remote.root]
    }

    fn both(&self, what: &str, f: impl Fn(&Path) -> bool) -> Result<(), Failure> {
        let a = f(&self.local.root);
        let b = f(&self.remote.root);
        if a != b {
            return Err(Failure::assert(
                "setup-diverged",
                format!("{what} succeeded on one side only (local {a}, remote {b})"),
            ));
        }
        Ok(())
    }

    fn git_both(&self, args: &[&str]) -> Result<(), Failure> {
        self.both(&format!("git {args:?}"), |root| {
            slice_core::run(root, args, None).is_ok_and(|o| o.status.success())
        })
    }

    fn normalize(&self, v: Value) -> Value {
        let text = v.to_string();
        let rb = self.remote.root.to_str().unwrap();
        let ra = self.local.root.to_str().unwrap();
        let mut v: Value = serde_json::from_str(&text.replace(rb, ra)).unwrap();
        // Both stamps digest the index file, whose timestamps differ between two checkouts.
        for stamp in ["stamp", "local_stamp"] {
            if let Some(stamp) = v.pointer_mut(&format!("/Snapshot/Ok/target/{stamp}")) {
                *stamp = json!("<stamp>");
            }
        }
        v
    }

    /// Answers `reqs` on both sides. The local side runs them in process; the remote side
    /// sends them in one burst to the server and then runs the client's own checks on each
    /// reply, as `Client::request` would.
    fn ask(&mut self, reqs: [Vec<(&'static str, Request)>; 2]) -> Result<Vec<Pair>, Failure> {
        let [lreqs, rreqs] = reqs;
        assert_eq!(lreqs.len(), rreqs.len());
        let tracing = std::env::var_os("RP_TRACE").is_some();
        let local: Vec<Value> = lreqs
            .iter()
            .map(|(_, r)| serde_json::to_value(protocol::answer(r.clone())).unwrap())
            .collect();
        let frames = self
            .server
            .call(&rreqs.iter().map(|(_, r)| r.clone()).collect::<Vec<_>>())
            .map_err(|e| Failure::assert("no-reply", e))?;
        let mut pairs = Vec::new();
        if tracing {
            for (i, v) in local.iter().enumerate() {
                let t = v.to_string();
                trace(&format!(
                    "  {} -> {}",
                    lreqs[i].0,
                    t.chars().take(110).collect::<String>()
                ));
            }
        }
        for (i, frame) in frames.into_iter().enumerate() {
            let (kind, request) = &rreqs[i];
            let remote = match frame {
                Err(e) => json!({ "ClientEncodeError": e }),
                Ok(frame) => self.client_view(kind, request, &frame)?,
            };
            pairs.push(Pair {
                kind,
                local: self.normalize(local[i].clone()),
                remote: self.normalize(remote),
            });
        }
        Ok(pairs)
    }

    /// What `Client::request` would give the caller for this frame, as JSON.
    fn client_view(&self, kind: &str, request: &Request, frame: &[u8]) -> Result<Value, Failure> {
        let env: Envelope<Response> = serde_json::from_slice(frame).map_err(|e| {
            Failure::assert(
                format!("reply-decodes@{kind}"),
                format!("the client cannot read the server's {kind} reply: {e}"),
            )
        })?;
        match env.body {
            Response::Error(e) => Ok(json!({ "ClientError": reply::bounded(e) })),
            response => {
                let shown = serde_json::to_value(&response).unwrap();
                match reply::check(request, response) {
                    Some(r) => Ok(serde_json::to_value(r).unwrap()),
                    None => Err(Failure::assert(
                        format!("reply-accepted@{kind}"),
                        format!(
                            "the client's checks reject the server's {kind} reply, which ends the connection. Suspect text: {}",
                            suspect(&shown).unwrap_or_default()
                        ),
                    )),
                }
            }
        }
    }

    fn compare(&self, pairs: &[Pair]) -> Result<(), Failure> {
        for p in pairs {
            // A server's "too large" error is what Client::request shows for a big answer.
            let local = &p.local;
            let remote = if p.remote.get("ClientError").is_some() {
                json!({ p.kind: { "Err": p.remote["ClientError"].clone() } })
            } else {
                p.remote.clone()
            };
            if *local != remote {
                let mut at = String::new();
                let (l, r) = first_diff(local, &remote, &mut at).unwrap_or_default();
                let big = remote.to_string().contains("larger than Slice can receive");
                let name = if big {
                    format!("frame-cap@{}", p.kind)
                } else {
                    format!("parity@{}", p.kind)
                };
                return Err(Failure::assert(
                    name,
                    format!("{} differs at {at}: local {l} / remote {r}", p.kind),
                ));
            }
        }
        Ok(())
    }

    fn requests(&self, side: usize, snap: Option<&Snapshot>) -> Vec<(&'static str, Request)> {
        let root = self.roots()[side].to_owned();
        let mut out = Vec::new();
        out.push((
            "Patch",
            Request::Patch {
                root: root.clone(),
                sha: "not-a-sha".into(),
            },
        ));
        out.push((
            "Stats",
            Request::Stats {
                root: root.clone(),
                shas: Vec::new(),
            },
        ));
        if let Some(s) = snap {
            for c in s.commits.iter().take(3) {
                out.push((
                    "Patch",
                    Request::Patch {
                        root: root.clone(),
                        sha: c.sha.clone(),
                    },
                ));
            }
            let shas: Vec<String> = s.commits.iter().take(12).map(|c| c.sha.clone()).collect();
            if !shas.is_empty() {
                out.push((
                    "Stats",
                    Request::Stats {
                        root: root.clone(),
                        shas: shas.clone(),
                    },
                ));
                let mut more = shas;
                more.push(s.target.head.clone());
                out.push((
                    "Stats",
                    Request::Stats {
                        root: root.clone(),
                        shas: more,
                    },
                ));
            }
            for base in ["main", "HEAD", "topic"] {
                out.push((
                    "BranchPatch",
                    Request::BranchPatch {
                        target: s.target.clone(),
                        base: base.into(),
                    },
                ));
            }
            if let Some(last) = s.commits.last() {
                out.push((
                    "BranchPatch",
                    Request::BranchPatch {
                        target: s.target.clone(),
                        base: last.sha.clone(),
                    },
                ));
            }
        }
        out
    }

    /// The whole comparison: Snapshot first, then the requests it makes possible.
    fn check_all(&mut self) -> Result<(), Failure> {
        let snap = |t: &Self, side: usize| {
            (
                "Snapshot",
                Request::Snapshot {
                    path: t.roots()[side].to_owned(),
                },
            )
        };
        let pairs = self.ask([vec![snap(self, 0)], vec![snap(self, 1)]])?;
        self.compare(&pairs)?;
        let snaps: Vec<Option<Snapshot>> = (0..2)
            .map(|side| {
                let req = Request::Snapshot {
                    path: self.roots()[side].to_owned(),
                };
                match protocol::answer(req) {
                    Response::Snapshot(Ok(s)) => Some(s),
                    _ => None,
                }
            })
            .collect();
        self.target = [
            snaps[0].as_ref().map(|s| s.target.clone()),
            snaps[1].as_ref().map(|s| s.target.clone()),
        ];
        if let Some(s) = &snaps[0] {
            if std::env::var_os("RP_TRACE").is_some() {
                for e in &s.changes {
                    trace(&format!(
                        "   change {:?} orig {:?} staged {:?}",
                        e.path,
                        e.original,
                        e.staged
                            .as_ref()
                            .map(|d| d.unified.chars().take(60).collect::<String>())
                    ));
                }
            }
            self.paths = s.changes.iter().map(|e| e.path.clone()).collect();
            self.branches = s.branches.iter().map(|b| b.name.clone()).collect();
            self.shas = s.commits.iter().map(|c| c.sha.clone()).collect();
            self.tags = s.tags.iter().map(|t| t.name.clone()).collect();
            self.unborn_or_detached = s.target.head.is_empty() || s.target.detached;
        } else {
            self.paths.clear();
        }
        let reqs = [
            self.requests(0, snaps[0].as_ref()),
            self.requests(1, snaps[1].as_ref()),
        ];
        let pairs = self.ask(reqs)?;
        self.compare(&pairs)
    }

    fn pick<'a>(list: &'a [String], i: u8) -> Option<&'a String> {
        (!list.is_empty()).then(|| &list[i as usize % list.len()])
    }

    fn apply(&mut self, action: Action) -> Result<(), Failure> {
        let (Some(a), Some(b)) = (self.target[0].clone(), self.target[1].clone()) else {
            return Ok(());
        };
        let pairs = self.ask([
            vec![(
                "Apply",
                Request::Apply {
                    target: a,
                    action: action.clone(),
                },
            )],
            vec![("Apply", Request::Apply { target: b, action })],
        ])?;
        self.compare(&pairs)
    }

    fn perform(&mut self, act: Act) -> Result<(), Failure> {
        if std::env::var_os("RP_TRACE").is_some() {
            trace(&format!(
                "act {act:?} (paths {}, commits {})",
                self.paths.len(),
                self.shas.len()
            ));
        }
        match act {
            Act::Write { name, body: i } => {
                let data = body(i);
                self.both("write", |root| {
                    let p = name_path(root, name);
                    if let Some(parent) = p.parent() {
                        let _ = std::fs::create_dir_all(parent);
                    }
                    std::fs::write(p, &data).is_ok()
                })?;
            }
            Act::Land { name, body: i } => {
                self.perform(Act::Write { name, body: i })?;
                if let Some(n) = name_str(name) {
                    self.apply(Action::Stage(vec![n.to_owned()]))?;
                    self.check_all()?;
                    self.apply(Action::Commit(
                        MESSAGES[name as usize % MESSAGES.len()].into(),
                    ))?;
                }
            }
            Act::Renamed { from, to, body: i } => {
                self.perform(Act::Land {
                    name: from,
                    body: i,
                })?;
                self.perform(Act::Move { from, to, git: 1 })?;
            }
            Act::Pile => {
                // Plain text only: three stashes and a fresh set of files, each within the preview limits.
                for _ in 0..3 {
                    self.perform(Act::Flood { kind: 1, stage: 0 })?;
                    self.perform(Act::Stash)?;
                }
                self.perform(Act::Flood { kind: 1, stage: 0 })?;
            }
            Act::Raw { name, body: i } => {
                let data = body(i);
                let rel = OsStr::from_bytes(RAW[name as usize % RAW.len()]);
                self.both("write raw", |root| {
                    let p = root.join(rel);
                    if let Some(parent) = p.parent() {
                        let _ = std::fs::create_dir_all(parent);
                    }
                    std::fs::write(p, &data).is_ok()
                })?;
                self.check_all()?;
                self.both("remove raw", |root| {
                    let first = rel.as_bytes().split(|b| *b == b'/').next().unwrap();
                    let p = root.join(OsStr::from_bytes(first));
                    std::fs::remove_file(&p).is_ok() || std::fs::remove_dir_all(&p).is_ok()
                })?;
            }
            Act::Flood { kind, stage } => {
                for n in 0..8 {
                    let data = body(if kind % 2 == 0 { 12 } else { 11 });
                    self.both("flood", |root| {
                        let _ = std::fs::create_dir_all(root.join("flood"));
                        std::fs::write(root.join(format!("flood/{n}-{kind}")), &data).is_ok()
                    })?;
                }
                if stage % 2 == 1 {
                    self.git_both(&["add", "--", "flood"])?;
                }
            }
            Act::Remove { name } => {
                self.both("remove", |root| {
                    let p = name_path(root, name);
                    std::fs::remove_file(&p).is_ok() || std::fs::remove_dir_all(&p).is_ok()
                })?;
            }
            Act::Move { from, to, git } => {
                let (f, t) = (
                    NAMES[from as usize % NAMES.len()],
                    NAMES[to as usize % NAMES.len()],
                );
                if git % 2 == 1 {
                    self.both("git mv", |root| {
                        if let Some(parent) = name_path(root, to).parent() {
                            let _ = std::fs::create_dir_all(parent);
                        }
                        let mut c = Command::new("git");
                        c.current_dir(root)
                            .args(["mv", "--"])
                            .arg(OsStr::from_bytes(f))
                            .arg(OsStr::from_bytes(t));
                        c.env("GIT_LITERAL_PATHSPECS", "1")
                            .env("GIT_CONFIG_GLOBAL", "/dev/null")
                            .env("GIT_CONFIG_NOSYSTEM", "1");
                        c.output().is_ok_and(|o| o.status.success())
                    })?;
                } else {
                    self.both("rename", |root| {
                        let q = name_path(root, to);
                        if let Some(parent) = q.parent() {
                            let _ = std::fs::create_dir_all(parent);
                        }
                        std::fs::rename(name_path(root, from), q).is_ok()
                    })?;
                }
            }
            Act::Chmod { name } => {
                self.both("chmod", |root| {
                    use std::os::unix::fs::PermissionsExt;
                    let p = name_path(root, name);
                    std::fs::metadata(&p).is_ok_and(|m| {
                        let mode = if m.permissions().mode() & 0o100 != 0 {
                            0o644
                        } else {
                            0o755
                        };
                        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(mode)).is_ok()
                    })
                })?;
            }
            Act::Link { name, target } => {
                self.both("symlink", |root| {
                    let p = name_path(root, name);
                    if let Some(parent) = p.parent() {
                        let _ = std::fs::create_dir_all(parent);
                    }
                    let _ = std::fs::remove_file(&p);
                    std::os::unix::fs::symlink(
                        OsStr::from_bytes(TARGETS[target as usize % TARGETS.len()]),
                        p,
                    )
                    .is_ok()
                })?;
            }
            Act::Cfg { key } => {
                let (k, v) = [
                    ("core.autocrlf", "true"),
                    ("core.autocrlf", "input"),
                    ("core.autocrlf", "false"),
                    ("core.filemode", "false"),
                    ("core.filemode", "true"),
                    ("core.symlinks", "false"),
                    ("core.quotepath", "false"),
                    ("core.eol", "crlf"),
                ][key as usize % 8];
                self.git_both(&["config", k, v])?;
            }
            Act::Attr { kind } => {
                let text: &[u8] = [
                    b"* text=auto eol=crlf\n".as_slice(),
                    b"* -text\n",
                    b"* diff=nodiff\n",
                    b"*.txt binary\n",
                    b"* text eol=lf\n",
                    b"",
                ][kind as usize % 6];
                self.both("attributes", |root| {
                    std::fs::write(root.join(".gitattributes"), text).is_ok()
                })?;
            }
            Act::Stage { pick, many } => {
                let paths = self.paths.clone();
                if let Some(p) = Self::pick(&paths, pick) {
                    let mut set = vec![p.clone()];
                    if many % 2 == 1 {
                        set.extend(Self::pick(&paths, pick.wrapping_add(1)).cloned());
                    }
                    self.apply(Action::Stage(set))?;
                } else {
                    self.apply(Action::Stage(Vec::new()))?;
                }
            }
            Act::StageName { name } => {
                let n = name_str(name).unwrap_or("bad").to_owned();
                self.apply(Action::Stage(vec![n]))?;
            }
            Act::Unstage { pick, many } => {
                let paths = self.paths.clone();
                let mut set: Vec<String> = Self::pick(&paths, pick).cloned().into_iter().collect();
                if many % 2 == 1 {
                    set.extend(Self::pick(&paths, pick.wrapping_add(1)).cloned());
                }
                self.apply(Action::Unstage(set))?;
            }
            Act::Commit { msg } => self.apply(Action::Commit(
                MESSAGES[msg as usize % MESSAGES.len()].into(),
            ))?,
            Act::Stash => self.apply(Action::Stash)?,
            Act::StashOp { verb, index } => {
                let i = index as usize % 3;
                self.apply(match verb % 3 {
                    0 => Action::Apply(i),
                    1 => Action::Pop(i),
                    _ => Action::Drop(i),
                })?;
            }
            Act::Create { name } => self.apply(Action::Create(
                BRANCHES[name as usize % BRANCHES.len()].into(),
            ))?,
            Act::Switch { pick } => {
                let b = Self::pick(&self.branches.clone(), pick)
                    .cloned()
                    .unwrap_or_else(|| "main".into());
                self.apply(Action::Switch(b))?;
            }
            Act::RenameBranch { pick, name } => {
                let b = Self::pick(&self.branches.clone(), pick)
                    .cloned()
                    .unwrap_or_else(|| "main".into());
                self.apply(Action::Rename(
                    b,
                    BRANCHES[name as usize % BRANCHES.len()].into(),
                ))?;
            }
            Act::DeleteBranch { pick } => {
                let b = Self::pick(&self.branches.clone(), pick)
                    .cloned()
                    .unwrap_or_else(|| "main".into());
                self.apply(Action::Delete(b))?;
            }
            Act::Tag { name, msg, pick } => {
                let sha = Self::pick(&self.shas.clone(), pick)
                    .cloned()
                    .unwrap_or_default();
                let message = if msg % 2 == 0 {
                    String::new()
                } else {
                    MESSAGES[msg as usize % MESSAGES.len()].into()
                };
                self.apply(Action::Tag(
                    BRANCHES[name as usize % BRANCHES.len()].into(),
                    sha,
                    message,
                ))?;
            }
            Act::DeleteTag { pick } => {
                let t = Self::pick(&self.tags.clone(), pick)
                    .cloned()
                    .unwrap_or_else(|| "none".into());
                self.apply(Action::DeleteTag(t))?;
            }
            Act::Merge { pick } => {
                let b = Self::pick(&self.branches.clone(), pick)
                    .cloned()
                    .unwrap_or_else(|| "main".into());
                self.apply(Action::Merge(b))?;
            }
            Act::Undo => {
                let sha = self.shas.first().cloned().unwrap_or_default();
                self.apply(Action::Undo(sha))?;
            }
            Act::Revert { pick } => {
                let sha = Self::pick(&self.shas.clone(), pick)
                    .cloned()
                    .unwrap_or_default();
                self.apply(Action::Revert(sha))?;
            }
            Act::Discard { pick } => {
                let p = Self::pick(&self.paths.clone(), pick)
                    .cloned()
                    .unwrap_or_else(|| "a".into());
                self.apply(Action::Discard(p))?;
            }
            Act::Ignore { pick } => {
                let p = Self::pick(&self.paths.clone(), pick)
                    .cloned()
                    .unwrap_or_else(|| "a".into());
                self.apply(Action::Ignore(p))?;
            }
            Act::Identity { kind } => {
                let (n, e) = [
                    ("Zo\u{eb} \u{65e5}", "z@example.test"),
                    ("", "z@x"),
                    ("Nl\nName", "a@b"),
                    ("Ann", "no-at"),
                ][kind as usize % 4];
                self.apply(Action::Identity(n.into(), e.into()))?;
            }
            Act::Continue => self.apply(Action::Continue)?,
            Act::Abort => self.apply(Action::Abort)?,
            Act::Net { kind } => self.apply(match kind % 4 {
                0 => Action::Fetch,
                1 => Action::Push,
                2 => Action::Pull,
                _ => Action::Publish,
            })?,
            Act::Probe { kind } => self.probe(kind)?,
            Act::Refresh => {}
        }
        self.check_all()
    }

    /// Requests no ordinary step makes: hostile bases, paths and shas.
    fn probe(&mut self, kind: u8) -> Result<(), Failure> {
        let snap = |t: &Self, side: usize| match protocol::answer(Request::Snapshot {
            path: t.roots()[side].to_owned(),
        }) {
            Response::Snapshot(Ok(s)) => Some(s),
            _ => None,
        };
        let sides = [snap(self, 0), snap(self, 1)];
        let mut reqs: [Vec<(&'static str, Request)>; 2] = [Vec::new(), Vec::new()];
        for side in 0..2 {
            let root = self.roots()[side].to_owned();
            let r = &mut reqs[side];
            match kind % 6 {
                0 => r.push((
                    "Snapshot",
                    Request::Snapshot {
                        path: root.join("nope"),
                    },
                )),
                1 => r.push((
                    "Snapshot",
                    Request::Snapshot {
                        path: root.join("sub"),
                    },
                )),
                2 => r.push((
                    "Snapshot",
                    Request::Snapshot {
                        path: root.join(".."),
                    },
                )),
                3 => {
                    if let Some(s) = &sides[side] {
                        for base in BASES.iter().filter(|b| {
                            !b.starts_with("--output")
                                || std::env::var_os("RP_SKIP_OUTPUT").is_none()
                        }) {
                            r.push((
                                "BranchPatch",
                                Request::BranchPatch {
                                    target: s.target.clone(),
                                    base: (*base).into(),
                                },
                            ));
                        }
                    }
                }
                4 => {
                    let shas = [
                        "0".repeat(40),
                        "f".repeat(40),
                        "A".repeat(64),
                        "abc".into(),
                        "g".repeat(40),
                    ];
                    for sha in shas {
                        r.push((
                            "Patch",
                            Request::Patch {
                                root: root.clone(),
                                sha: sha.clone(),
                            },
                        ));
                        r.push((
                            "Stats",
                            Request::Stats {
                                root: root.clone(),
                                shas: vec![sha],
                            },
                        ));
                    }
                }
                _ => {
                    if let Some(s) = &sides[side] {
                        let all: Vec<String> = s.commits.iter().map(|c| c.sha.clone()).collect();
                        r.push((
                            "Stats",
                            Request::Stats {
                                root: root.clone(),
                                shas: all,
                            },
                        ));
                        let doubled: Vec<String> = s
                            .commits
                            .iter()
                            .chain(&s.commits)
                            .map(|c| c.sha.clone())
                            .collect();
                        r.push((
                            "Stats",
                            Request::Stats {
                                root,
                                shas: doubled,
                            },
                        ));
                    }
                }
            }
        }
        if reqs[0].is_empty() {
            return Ok(());
        }
        let pairs = self.ask(reqs)?;
        for root in self.roots() {
            if root.join("PWNED-marker").exists() {
                return Err(Failure::assert(
                    "base-is-data",
                    "a BranchPatch base starting with -- was run as a git option and wrote a file",
                ));
            }
        }
        self.compare(&pairs)
    }
}

struct Parity;

impl Host for Parity {
    type App = Twin;
    type Action = Act;
    type Reply = ();
    type Snap = ();

    fn open(&self, _: &HostCtx) -> Result<Twin, Failure> {
        let (local, remote) = (Repo::new(), Repo::new());
        let server = Server::start().map_err(|e| Failure::assert("server-start", e))?;
        let mut twin = Twin {
            local,
            remote,
            server,
            target: [None, None],
            paths: Vec::new(),
            branches: Vec::new(),
            shas: Vec::new(),
            tags: Vec::new(),
            unborn_or_detached: true,
        };
        twin.check_all()?;
        Ok(twin)
    }

    fn act(&self, twin: &mut Twin, act: Act, _: &HostCtx) -> Result<(), Failure> {
        twin.perform(act)
    }
}

impl Test for Parity {
    type State = ();
    type Action = Act;

    fn info(&self) -> TestInfo {
        TestInfo {
            id: "rp-parity".into(),
            description: Some(
                "A local repository and the same one served by slice-server answer alike".into(),
            ),
            max_steps: Some(24),
            bug: None,
            hosts: vec!["twin".into()],
            services: None,
            concurrency: None,
            allow_pending: None,
            processes: None,
        }
    }
    fn state(&self) {}
    fn hosts(&self) -> Hosts {
        Hosts::new().host("twin", Parity)
    }
    fn choices(&self, _: &World<'_, ()>) -> Vec<Choice<Act>> {
        let n = NAMES.len() as i64 - 1;
        let b = BODIES as i64 - 1;
        let br = BRANCHES.len() as i64 - 1;
        vec![
            pick_gen("Write", &[("name", n), ("body", b)], 8),
            pick_gen("Raw", &[("name", RAW.len() as i64 - 1), ("body", b)], 1),
            pick_gen("Renamed", &[("from", n), ("to", n), ("body", b)], 2),
            pick_gen("Land", &[("name", n), ("body", b)], 5),
            pick_gen("Flood", &[("kind", 1), ("stage", 1)], 1),
            pick_gen("Remove", &[("name", n)], 2),
            pick_gen("Move", &[("from", n), ("to", n), ("git", 1)], 3),
            pick_gen("Chmod", &[("name", n)], 2),
            pick_gen(
                "Link",
                &[("name", n), ("target", TARGETS.len() as i64 - 1)],
                2,
            ),
            pick_gen("Cfg", &[("key", 7)], 1),
            pick_gen("Attr", &[("kind", 5)], 1),
            pick_gen("Stage", &[("pick", 15), ("many", 1)], 5),
            pick_gen("StageName", &[("name", n)], 1),
            pick_gen("Unstage", &[("pick", 15), ("many", 1)], 2),
            pick_gen("Commit", &[("msg", MESSAGES.len() as i64 - 1)], 5),
            Choice::exact(Act::Stash).weight(2),
            pick_gen("StashOp", &[("verb", 2), ("index", 2)], 2),
            pick_gen("Create", &[("name", br)], 2),
            pick_gen("Switch", &[("pick", 15)], 2),
            pick_gen("RenameBranch", &[("pick", 15), ("name", br)], 1),
            pick_gen("DeleteBranch", &[("pick", 15)], 1),
            pick_gen("Tag", &[("name", br), ("msg", 7), ("pick", 15)], 1),
            pick_gen("DeleteTag", &[("pick", 15)], 1),
            pick_gen("Merge", &[("pick", 15)], 1),
            Choice::exact(Act::Pile),
            Choice::exact(Act::Undo),
            pick_gen("Revert", &[("pick", 15)], 1),
            pick_gen("Discard", &[("pick", 15)], 2),
            pick_gen("Ignore", &[("pick", 15)], 1),
            pick_gen("Identity", &[("kind", 3)], 1),
            Choice::exact(Act::Continue),
            Choice::exact(Act::Abort),
            pick_gen("Net", &[("kind", 3)], 1),
            pick_gen("Probe", &[("kind", 5)], 2),
            Choice::exact(Act::Refresh),
        ]
    }
    fn act(&self, w: &mut World<'_, ()>, action: Act) -> Result<(), Failure> {
        w.send("twin", action);
        Ok(())
    }
}

fn main() -> std::io::Result<()> {
    // The same commit dates in both repositories give the same ids and the same relative ages.
    // SAFETY: nothing else is running yet.
    unsafe {
        for key in ["GIT_AUTHOR_DATE", "GIT_COMMITTER_DATE"] {
            std::env::set_var(key, "2020-01-01T00:00:00+0000");
        }
    }
    if std::env::var_os("RP_SELFTEST").is_some() {
        let d = |u: &str| slice_core::FileDiff::new("new", u);
        let req = Request::Patch {
            root: "/r".into(),
            sha: "0".repeat(40),
        };
        for u in [
            "Renamed from old",
            "Renamed from old\n@@ -3000000000,1 +1 @@\nx",
            "Renamed from old\n@@ -5 +1 @@",
        ] {
            let accepted = reply::check(&req, Response::Patch(Ok(vec![d(u)]))).is_some();
            println!("{u:?} accepted={accepted}");
        }
    }
    let _ = lossy;
    serve_tests(vec![Box::new(Parity)])
}
