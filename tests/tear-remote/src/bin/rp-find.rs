//! The repositories the real `slice-server --stdio` lists for `Request::Repositories`, against
//! random home folders: awkward names, broken `.git` folders, links, loops, folders that can't be
//! read, and changes made while it looks. The model keeps what it put where and works out the
//! list from the rules in docs/REMOTE.md, not from a scan of its own. Every reply must also pass
//! the client's own checks (`src/remote/reply.rs`).
use serde::{Deserialize, Serialize};
use serde_json::Value;
use slice_core::protocol::{self, Envelope, Request, Response};
use std::collections::{BTreeMap, HashMap};
use std::ffi::OsStr;
use std::fs;
use std::io::{BufReader, Write};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::time::{Duration, Instant, SystemTime};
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

/// Folder names. The first six are ordinary, so deep paths come up often.
const NAMES: &[&[u8]] = &[
    b"code",
    b"web app",
    b"-lead",
    "\u{65e5}\u{672c}".as_bytes(),
    b"$(touch PWNED)",
    b"quote'\"\\",
    b"~",
    b"Library",
    b"Pictures",
    b"node_modules",
    b"target",
    b"vendor",
    b".hidden",
    b"nl\nname",
    b"esc\x1b[31m",
    b"bad\xff",
];
const HEADS: usize = 13;

/// What a HEAD holds, and the branch it names ("" for none).
fn head(i: u8) -> (Vec<u8>, String) {
    let on = |b: &str| (format!("ref: refs/heads/{b}\n").into_bytes(), b.to_owned());
    let none = |t: &[u8]| (t.to_vec(), String::new());
    match i {
        0 => on("main"),
        1 => on("feat/x"),
        2 => on("\u{fc}n\u{ef}"),
        3 => none(b"0123456789abcdef0123456789abcdef01234567\n"),
        4 => none(b"ref: refs/heads/.invalid\n"),
        5 => none(b""),
        6 => none(b"ref: refs/heads/bad\xffname\n"),
        7 => none(b"ref: refs/heads/a\x1b[31mred\n"),
        8 => none(b"ref: refs/heads/a\nb\n"),
        9 => none(b"ref: refs/remotes/origin/main\n"),
        10 => none(&[b"ref: refs/heads/".to_vec(), vec![b'x'; 1 << 20]].concat()),
        11 => on(&"y".repeat(255)),
        _ => none(format!("ref: refs/heads/{}\n", "z".repeat(256)).as_bytes()),
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "op")]
enum Act {
    /// A checkout with a written `.git`.
    Repo { depth: u8, a: u8, b: u8, c: u8, head: u8, age: u8 },
    /// A checkout Git made: 0 on a branch, 1 with reftables.
    Real { depth: u8, a: u8, b: u8, c: u8, kind: u8, age: u8 },
    /// A folder that isn't a checkout of its own.
    Decoy { depth: u8, a: u8, b: u8, c: u8, kind: u8 },
    Link { depth: u8, a: u8, b: u8, c: u8, to: u8 },
    Lock { depth: u8, a: u8, b: u8, c: u8, mode: u8 },
    Remove { depth: u8, a: u8, b: u8, c: u8 },
    Touch { pick: u8, age: u8 },
    /// More checkouts than one listing holds.
    Crowd,
    /// Several looks at once, among other requests.
    Burst { n: u8 },
    /// A look while folders move.
    Race { seed: u8 },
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
    let n = NAMES.len() as i64 - 1;
    let mut all = Vec::new();
    if !matches!(op, "Touch" | "Burst" | "Race") {
        all.extend([("depth", 7), ("a", n), ("b", n), ("c", 5)]);
    }
    all.extend(fields);
    Choice::generated(op, gen_for(op, &all)).weight(weight)
}

/// `depth` folders below home: `a` first, `b` last, `c` in between.
fn place(depth: u8, a: u8, b: u8, c: u8) -> PathBuf {
    let name = |i: u8| OsStr::from_bytes(NAMES[i as usize % NAMES.len()]);
    let mut path = PathBuf::new();
    for i in 0..depth {
        path.push(name(if i == 0 {
            a
        } else if i + 1 == depth {
            b
        } else {
            c
        }));
    }
    path
}

struct Server {
    child: Child,
    stdin: ChildStdin,
    frames: Receiver<Result<Vec<u8>, String>>,
    next: u64,
}

impl Server {
    fn start(home: &Path) -> Result<Server, String> {
        let exe = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/debug/slice-server");
        let mut child = Command::new(&exe)
            .arg("--stdio")
            .env("HOME", home)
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


struct Checkout {
    branch: String,
    used: SystemTime,
}

struct Home {
    dir: tempfile::TempDir,
    server: Server,
    /// Relative to home, like all below.
    checkouts: BTreeMap<PathBuf, Checkout>,
    links: Vec<PathBuf>,
    /// Folders whose permissions changed, and to what.
    locks: BTreeMap<PathBuf, u32>,
    /// One base for every age, so the same age is the same time.
    now: SystemTime,
    crowded: bool,
}

fn fail(name: &str, msg: String) -> Failure {
    Failure::assert(name, msg)
}

/// What docs/REMOTE.md leaves out by name, `first` being directly in home.
fn left_out(name: &OsStr, first: bool) -> bool {
    let Some(name) = name.to_str() else { return true };
    name.starts_with('.')
        || name.chars().any(char::is_control)
        || ["node_modules", "target", "vendor"].contains(&name)
        || (first && ["Library", "Applications", "Music", "Movies", "Pictures"].contains(&name))
}

impl Home {
    fn root(&self) -> PathBuf {
        fs::canonicalize(self.dir.path()).unwrap().join("home")
    }

    /// Whether something can be put at `path`: nothing above it is a link or locked.
    fn free(&self, path: &Path) -> bool {
        !path
            .ancestors()
            .any(|p| self.links.iter().any(|l| l == p) || self.locks.contains_key(p))
    }

    fn clear_git(&mut self, path: &Path) {
        let git = self.root().join(path).join(".git");
        if fs::symlink_metadata(&git).is_ok_and(|m| m.is_dir()) {
            fs::remove_dir_all(&git).unwrap();
        } else {
            let _ = fs::remove_file(&git);
        }
        self.checkouts.remove(path);
    }

    fn stamp(&mut self, path: &Path, age: u8) -> SystemTime {
        let used = self.now - Duration::from_secs(1000 + 60 * u64::from(age));
        let git = self.root().join(path).join(".git");
        for f in ["HEAD", "index", "logs/HEAD"] {
            if let Ok(f) = fs::File::open(git.join(f)) {
                f.set_modified(used).unwrap();
            }
        }
        used
    }

    /// The listing the rules give, the most recently used first.
    fn expected(&self) -> Vec<(PathBuf, String)> {
        let mut list: Vec<_> = self
            .checkouts
            .iter()
            .filter(|(path, _)| {
                let names: Vec<_> = path.iter().collect();
                let above = || path.ancestors().skip(1);
                names.len() <= 5
                    && !names.iter().enumerate().any(|(i, n)| left_out(n, i == 0))
                    // One inside another belongs to it, unless the outer one is home itself.
                    && !above().any(|p| p != Path::new("") && self.checkouts.contains_key(p))
                    && !above().any(|p| self.locks.contains_key(p))
                    // 0o111 still lets the folder's own `.git` be opened by name.
                    && self.locks.get(*path).is_none_or(|m| *m == 0o111)
            })
            .collect();
        list.sort_by(|(p, a), (q, b)| b.used.cmp(&a.used).then_with(|| p.cmp(q)));
        let root = self.root();
        let full = |p: &Path| if p == Path::new("") { root.clone() } else { root.join(p) };
        list.into_iter().map(|(p, c)| (full(p), c.branch.clone())).collect()
    }

    /// `n` looks sent together, each answered, accepted by the client and bounded.
    fn look(&mut self, n: usize) -> Result<Vec<slice_core::find::Listing>, Failure> {
        let start = Instant::now();
        let asked = vec![Request::Repositories; n];
        let frames = self.server.call(&asked).map_err(|e| fail("server-answers", e))?;
        if start.elapsed() > Duration::from_secs(20) {
            return Err(fail("time-limit", format!("{n} looks took {:?}", start.elapsed())));
        }
        let mut lists = Vec::new();
        for frame in frames {
            let frame = frame.map_err(|e| fail("server-answers", e))?;
            let env: Envelope<Response> =
                serde_json::from_slice(&frame).map_err(|e| fail("readable", e.to_string()))?;
            match reply::check(&Request::Repositories, env.body) {
                Some(Response::Repositories(Ok(l))) => lists.push(l),
                Some(other) => return Err(fail("no-error", format!("{other:?}"))),
                None => return Err(fail("client-accepts", "the client refused the listing".into())),
            }
        }
        Ok(lists)
    }

    fn check(&mut self, n: usize) -> Result<(), Failure> {
        let want = self.expected();
        for got in self.look(n)? {
            let list: Vec<_> = got.repos.into_iter().map(|r| (r.path, r.branch)).collect();
            if want.len() > slice_core::find::MOST {
                let known = list.iter().all(|r| want.contains(r));
                if !(got.partial && list.len() == slice_core::find::MOST && known) {
                    let (n, partial) = (list.len(), got.partial);
                    return Err(fail("cap", format!("{n} listed, partial {partial}, known {known}")));
                }
            } else if got.partial || list != want {
                return Err(fail(
                    "listing",
                    format!("partial {}\n got {list:?}\nwant {want:?}", got.partial),
                ));
            }
        }
        if self.dir.path().join("home/PWNED").exists() || Path::new("PWNED").exists() {
            return Err(fail("names-are-data", "a folder name ran as a command".into()));
        }
        Ok(())
    }

    fn unlock(&mut self) {
        let root = self.root();
        // The outer folders first, so the inner ones can be reached.
        for path in std::mem::take(&mut self.locks).into_keys() {
            let _ = fs::set_permissions(root.join(path), fs::Permissions::from_mode(0o755));
        }
    }

    fn perform(&mut self, act: Act) -> Result<(), Failure> {
        let root = self.root();
        match act {
            Act::Repo { depth, a, b, c, head: h, age } => {
                let path = place(depth, a, b, c);
                if self.free(&path) {
                    let git = root.join(&path).join(".git");
                    fs::create_dir_all(root.join(&path)).unwrap();
                    self.clear_git(&path);
                    fs::create_dir(&git).unwrap();
                    let (text, branch) = head(h);
                    fs::write(git.join("HEAD"), text).unwrap();
                    if age % 2 == 0 {
                        fs::write(git.join("index"), "").unwrap();
                    }
                    let used = self.stamp(&path, age);
                    self.checkouts.insert(path, Checkout { branch, used });
                }
            }
            Act::Real { depth, a, b, c, kind, age } => {
                let path = place(depth, a, b, c);
                if self.free(&path) {
                    fs::create_dir_all(root.join(&path)).unwrap();
                    self.clear_git(&path);
                    let mut git = Command::new("git");
                    git.args(["init", "-q", "-b", "trunk"])
                        .env("GIT_CONFIG_GLOBAL", "/dev/null")
                        .env("GIT_CONFIG_NOSYSTEM", "1")
                        .current_dir(root.join(&path));
                    if kind == 1 {
                        git.arg("--ref-format=reftable");
                    }
                    let done = git.output().unwrap();
                    if !done.status.success() {
                        let error = String::from_utf8_lossy(&done.stderr).into_owned();
                        return Err(fail("setup-git-init", error));
                    }
                    let used = self.stamp(&path, age);
                    let branch = if kind == 1 { "" } else { "trunk" }.to_owned();
                    self.checkouts.insert(path, Checkout { branch, used });
                }
            }
            Act::Decoy { depth, a, b, c, kind } => {
                let path = place(depth, a, b, c);
                if self.free(&path) {
                    let git = root.join(&path).join(".git");
                    fs::create_dir_all(root.join(&path)).unwrap();
                    self.clear_git(&path);
                    match kind {
                        // As in a linked worktree or a submodule.
                        0 => fs::write(&git, "gitdir: /somewhere/.git/worktrees/x\n").unwrap(),
                        1 => fs::create_dir(&git).unwrap(),
                        2 => fs::create_dir_all(git.join("HEAD")).unwrap(),
                        // Opening a pipe nobody writes to would never return.
                        3 => {
                            fs::create_dir(&git).unwrap();
                            let made = Command::new("mkfifo").arg(git.join("HEAD")).status();
                            assert!(made.unwrap().success());
                        }
                        4 => {
                            fs::create_dir(&git).unwrap();
                            symlink("HEAD", git.join("HEAD")).unwrap();
                        }
                        _ => {
                            let other = self.dir.path().join("elsewhere/.git");
                            symlink(other, &git).unwrap();
                        }
                    }
                }
            }
            Act::Link { depth, a, b, c, to } => {
                let path = place(depth, a, b, c);
                let full = root.join(&path);
                if depth > 0 && self.free(&path) && fs::symlink_metadata(&full).is_err() {
                    fs::create_dir_all(full.parent().unwrap()).unwrap();
                    let target = match to {
                        0 => root.clone(),
                        1 => PathBuf::from("."),
                        2 => PathBuf::from("/"),
                        3 => self.dir.path().join("elsewhere"),
                        _ => PathBuf::from("gone"),
                    };
                    symlink(target, &full).unwrap();
                    self.links.push(path);
                }
            }
            Act::Lock { depth, a, b, c, mode } => {
                let path = place(depth, a, b, c);
                let full = root.join(&path);
                if depth > 0 && self.free(&path) && full.is_dir() {
                    let mode = [0, 0o444, 0o111][mode as usize % 3];
                    fs::set_permissions(&full, fs::Permissions::from_mode(mode)).unwrap();
                    self.locks.insert(path, mode);
                }
            }
            Act::Remove { depth, a, b, c } => {
                let path = place(depth, a, b, c);
                self.unlock();
                let full = root.join(&path);
                let under_link = path.ancestors().skip(1).any(|p| self.links.iter().any(|l| l == p));
                if depth > 0 && !under_link {
                    if fs::symlink_metadata(&full).is_ok_and(|m| m.is_dir()) {
                        fs::remove_dir_all(&full).unwrap();
                    } else {
                        let _ = fs::remove_file(&full);
                    }
                    self.checkouts.retain(|p, _| !p.starts_with(&path));
                    self.links.retain(|p| !p.starts_with(&path));
                }
            }
            Act::Touch { pick, age } => {
                self.unlock();
                let paths: Vec<_> = self.checkouts.keys().cloned().collect();
                if !paths.is_empty() {
                    let path = paths[pick as usize % paths.len()].clone();
                    let used = self.stamp(&path, age);
                    self.checkouts.get_mut(&path).unwrap().used = used;
                }
            }
            Act::Crowd => {
                if !self.crowded {
                    self.crowded = true;
                    for i in 0..slice_core::find::MOST {
                        let path = PathBuf::from(format!("crowd/r{i}"));
                        let git = root.join(&path).join(".git");
                        fs::create_dir_all(&git).unwrap();
                        fs::write(git.join("HEAD"), "ref: refs/heads/main\n").unwrap();
                        let used = self.stamp(&path, (i % 7) as u8);
                        self.checkouts.insert(path, Checkout { branch: "main".into(), used });
                    }
                }
            }
            Act::Burst { n } => return self.check(2 + n as usize),
            Act::Race { seed } => {
                self.unlock();
                let moving = root.join("race");
                let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
                let (done, dir) = (stop.clone(), moving.clone());
                let mover = std::thread::spawn(move || {
                    let mut i = usize::from(seed);
                    while !done.load(std::sync::atomic::Ordering::Relaxed) {
                        let git = dir.join(format!("x{}/deep/.git", i % 5));
                        let _ = fs::create_dir_all(&git);
                        let _ = fs::write(git.join("HEAD"), "ref: refs/heads/main\n");
                        let _ = fs::rename(dir.join(format!("x{}", i % 5)), dir.join("y"));
                        let _ = fs::remove_dir_all(dir.join("y"));
                        i += 1;
                    }
                });
                let lists = self.look(3);
                stop.store(true, std::sync::atomic::Ordering::Relaxed);
                mover.join().unwrap();
                let _ = fs::remove_dir_all(&moving);
                let want = self.expected();
                for list in lists? {
                    // What nobody moved is still all there.
                    let still = |(p, b): &(PathBuf, String)| {
                        list.repos.iter().any(|r| r.path == *p && r.branch == *b)
                    };
                    if want.len() + 5 < slice_core::find::MOST && !want.iter().all(still) {
                        return Err(fail("race", format!("got {list:?}\nwant {want:?}")));
                    }
                }
            }
        }
        self.check(1)
    }
}

impl Drop for Home {
    fn drop(&mut self) {
        // The temporary folder can't be removed while one in it is locked.
        self.unlock();
    }
}

struct Find;

impl Host for Find {
    type App = Home;
    type Action = Act;
    type Reply = ();
    type Snap = ();

    fn open(&self, _: &HostCtx) -> Result<Home, Failure> {
        let dir = tempfile::Builder::new().prefix("rp-find").tempdir().unwrap();
        let root = fs::canonicalize(dir.path()).unwrap();
        fs::create_dir(root.join("home")).unwrap();
        // What links point at: a checkout that is never in home.
        fs::create_dir_all(root.join("elsewhere/.git")).unwrap();
        fs::write(root.join("elsewhere/.git/HEAD"), "ref: refs/heads/outside\n").unwrap();
        // HOME is often itself a link; the paths listed have none in them.
        symlink(root.join("home"), root.join("home-link")).unwrap();
        let server = Server::start(&root.join("home-link")).map_err(|e| fail("server-start", e))?;
        let mut home = Home {
            dir,
            server,
            checkouts: BTreeMap::new(),
            links: Vec::new(),
            locks: BTreeMap::new(),
            now: SystemTime::now(),
            crowded: false,
        };
        home.check(1)?;
        Ok(home)
    }

    fn act(&self, home: &mut Home, act: Act, _: &HostCtx) -> Result<(), Failure> {
        home.perform(act)
    }
}

impl Test for Find {
    type State = ();
    type Action = Act;

    fn info(&self) -> TestInfo {
        TestInfo {
            id: "rp-find".into(),
            description: Some("The server lists the repositories in a home folder by the rules".into()),
            max_steps: Some(30),
            bug: None,
            hosts: vec!["home".into()],
            services: None,
            concurrency: None,
            allow_pending: None,
            processes: None,
        }
    }
    fn state(&self) {}
    fn hosts(&self) -> Hosts {
        Hosts::new().host("home", Find)
    }
    fn choices(&self, _: &World<'_, ()>) -> Vec<Choice<Act>> {
        vec![
            pick_gen("Repo", &[("head", HEADS as i64 - 1), ("age", 9)], 12),
            pick_gen("Real", &[("kind", 1), ("age", 9)], 3),
            pick_gen("Decoy", &[("kind", 5)], 5),
            pick_gen("Link", &[("to", 4)], 3),
            pick_gen("Lock", &[("mode", 2)], 3),
            pick_gen("Remove", &[], 2),
            pick_gen("Touch", &[("pick", 15), ("age", 9)], 3),
            pick_gen("Burst", &[("n", 6)], 1),
            pick_gen("Race", &[("seed", 4)], 1),
            Choice::exact(Act::Crowd),
        ]
    }
    fn act(&self, w: &mut World<'_, ()>, action: Act) -> Result<(), Failure> {
        w.send("home", action);
        Ok(())
    }
}

fn main() -> std::io::Result<()> {
    serve_tests(vec![Box::new(Find)])
}
