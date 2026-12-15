// Shared scaffolding for the connection models: the bridge that stands in for ssh, the
// scripted in-process server it talks to, and a few process helpers. Included, not a module.

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use slice_core::harness::Prompt;
use slice_core::protocol::{self, Envelope, MARKER, Request, Response};
use std::fs::File;
use std::io::{self, Read, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
use tear_host::{Choice, Failure, Host, HostCtx, Hosts, Test, TestInfo, World, serve_tests};

const MAX_STEPS: usize = 14;
/// A call that is never meant to time out inside a trial.
const LONG: Duration = Duration::from_secs(3600);
/// A call that is meant to.
const SHORT: Duration = Duration::from_millis(700);
/// How long the model lets the product take to notice something.
const NOTICE: Duration = Duration::from_secs(6);

// ---------------------------------------------------------------- the bridge ("ssh")

fn bridge(args: &[String]) -> ! {
    use std::os::fd::FromRawFd;
    let sock = &args[2];
    let linger = args.iter().any(|a| a == "--linger");
    let grand = args
        .iter()
        .position(|a| a == "--grandchild")
        .map(|i| args[i + 1].clone());
    let mut s = UnixStream::connect(sock).expect("connect");
    let gpid = grand
        .map(|secs| {
            // Holds ssh's stderr open, as a ProxyCommand that outlives ssh would.
            Command::new("sleep")
                .arg(secs)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .spawn()
                .map(|c| c.id())
                .unwrap_or(0)
        })
        .unwrap_or(0);
    writeln!(s, "PID {} {}", std::process::id(), gpid).unwrap();
    let mut from_server = s.try_clone().unwrap();
    std::thread::spawn(move || {
        let mut stdout = unsafe { File::from_raw_fd(1) };
        let mut buf = [0u8; 8192];
        while let Ok(n) = from_server.read(&mut buf) {
            if n == 0 || stdout.write_all(&buf[..n]).is_err() {
                break;
            }
        }
        drop(stdout);
        if !linger {
            std::process::exit(0);
        }
    });
    let mut stdin = unsafe { File::from_raw_fd(0) };
    let mut buf = [0u8; 8192];
    let mut open = true;
    while let Ok(n) = stdin.read(&mut buf) {
        if n == 0 {
            break;
        }
        if open && s.write_all(&buf[..n]).is_err() {
            if !linger {
                break;
            }
            open = false;
        }
    }
    std::process::exit(0)
}

// ---------------------------------------------------------------- the scripted server

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
enum Style {
    /// The marker, then frames.
    Clean,
    /// A login banner, the marker, then frames.
    Banner,
    /// Nothing at all: the server never starts.
    Silent,
}

struct Seen {
    id: u64,
    tag: String,
    /// Every body the server sent to this id, as JSON, in order.
    answers: Vec<Value>,
}

struct Sess {
    pid: u32,
    grand: u32,
    out: Arc<Mutex<UnixStream>>,
    seen: Vec<Seen>,
    /// Ids named by Cancel requests the server answered itself.
    cancels: Vec<u64>,
    eof: bool,
}

#[derive(Default)]
struct Hub {
    stop: bool,
    style: Option<Style>,
    /// When set, Hello is answered with this build id, and Cancel with Cancelled, by the server itself.
    hello: Option<String>,
    sessions: Vec<Sess>,
}

struct Server {
    hub: Mutex<Hub>,
    cv: Condvar,
    path: PathBuf,
}

fn lk<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl Server {
    fn start(dir: &std::path::Path) -> Arc<Server> {
        let path = dir.join("srv.sock");
        let listener = UnixListener::bind(&path).expect("bind");
        let server = Arc::new(Server {
            hub: Mutex::default(),
            cv: Condvar::new(),
            path,
        });
        let s = server.clone();
        std::thread::Builder::new()
            .name("srv-accept".into())
            .spawn(move || {
                for stream in listener.incoming() {
                    if lk(&s.hub).stop {
                        break;
                    }
                    let Ok(stream) = stream else { break };
                    s.session(stream);
                }
            })
            .unwrap();
        server
    }

    fn session(self: &Arc<Self>, mut stream: UnixStream) {
        // "PID <bridge> <grandchild>\n"
        let mut line = Vec::new();
        let mut byte = [0u8; 1];
        while stream.read_exact(&mut byte).is_ok() && byte[0] != b'\n' {
            line.push(byte[0]);
        }
        let text = String::from_utf8_lossy(&line).into_owned();
        let mut nums = text.split_whitespace().skip(1).map(|n| n.parse().unwrap_or(0));
        let (pid, grand) = (nums.next().unwrap_or(0), nums.next().unwrap_or(0));
        let style = lk(&self.hub).style.unwrap_or(Style::Clean);
        match style {
            Style::Clean => {
                let _ = stream.write_all(MARKER);
            }
            Style::Banner => {
                let _ = stream.write_all(b"Last login: never\nWelcome to the host\n");
                let _ = stream.write_all(MARKER);
            }
            Style::Silent => {}
        }
        let out = Arc::new(Mutex::new(stream.try_clone().unwrap()));
        let index = {
            let mut hub = lk(&self.hub);
            hub.sessions.push(Sess {
                pid,
                grand,
                out,
                seen: Vec::new(),
                cancels: Vec::new(),
                eof: false,
            });
            hub.sessions.len() - 1
        };
        self.cv.notify_all();
        let me = self.clone();
        std::thread::Builder::new()
            .name("srv-read".into())
            .spawn(move || {
                while let Ok(Some(body)) = protocol::read_frame(&mut stream) {
                    let Ok(env) = serde_json::from_slice::<Envelope<Request>>(&body) else {
                        continue;
                    };
                    let auto = lk(&me.hub).hello.clone();
                    if let Some(build) = auto {
                        match &env.body {
                            Request::Hello { .. } => {
                                let hello = Response::Hello {
                                    version: protocol::VERSION,
                                    build,
                                    os: "Linux".into(),
                                    arch: "x86_64".into(),
                                };
                                me.reply(index, env.id, &hello);
                                continue;
                            }
                            Request::Cancel { id } => {
                                lk(&me.hub).sessions[index].cancels.push(*id);
                                me.reply(index, env.id, &Response::Cancelled);
                                continue;
                            }
                            _ => {}
                        }
                    }
                    let tag = tag_of(&env.body);
                    lk(&me.hub).sessions[index].seen.push(Seen {
                        id: env.id,
                        tag,
                        answers: Vec::new(),
                    });
                    me.cv.notify_all();
                }
                lk(&me.hub).sessions[index].eof = true;
                me.cv.notify_all();
            })
            .unwrap();
    }

    fn wait<T>(&self, limit: Duration, mut ready: impl FnMut(&mut Hub) -> Option<T>) -> Option<T> {
        let end = Instant::now() + limit;
        let mut hub = lk(&self.hub);
        loop {
            if let Some(v) = ready(&mut hub) {
                return Some(v);
            }
            let left = end.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return None;
            }
            hub = self
                .cv
                .wait_timeout(hub, left)
                .unwrap_or_else(|e| e.into_inner())
                .0;
        }
    }

    fn write(&self, session: usize, bytes: &[u8]) {
        let out = lk(&self.hub).sessions[session].out.clone();
        let _ = lk(&out).write_all(bytes);
    }

    fn frame(id: u64, body: &Response) -> Vec<u8> {
        let mut v = Vec::new();
        let bytes = protocol::encode(id, body).unwrap();
        protocol::write_frame(&mut v, &bytes).unwrap();
        v
    }

    /// Sends `body` as a reply to `id` and records it against the request, if there is one.
    fn reply(&self, session: usize, id: u64, body: &Response) {
        {
            let mut hub = lk(&self.hub);
            if let Some(seen) = hub.sessions[session].seen.iter_mut().find(|s| s.id == id) {
                seen.answers.push(serde_json::to_value(body).unwrap());
            }
        }
        self.write(session, &Server::frame(id, body));
    }

    fn shutdown(&self, session: usize, how: std::net::Shutdown) {
        let out = lk(&self.hub).sessions[session].out.clone();
        let _ = lk(&out).shutdown(how);
    }

    fn stop(&self) {
        lk(&self.hub).stop = true;
        let _ = UnixStream::connect(&self.path);
    }
}

fn proc_state(pid: u32) -> Option<char> {
    let text = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    text.rsplit_once(") ")?.1.chars().next()
}

/// Running, not a zombie.
fn running(pid: u32) -> bool {
    pid != 0 && !matches!(proc_state(pid), None | Some('Z') | Some('X'))
}

fn exists(pid: u32) -> bool {
    pid != 0 && proc_state(pid).is_some()
}

fn kill9(pid: u32) {
    if pid == 0 {
        return;
    }
    let _ = Command::new("kill").args(["-9", &pid.to_string()]).status();
}

fn until(limit: Duration, mut f: impl FnMut() -> bool) -> bool {
    let end = Instant::now() + limit;
    loop {
        if f() {
            return true;
        }
        if Instant::now() >= end {
            return false;
        }
        std::thread::sleep(Duration::from_millis(3));
    }
}

/// This process's threads that carry the process name: the ones nobody named.
fn unnamed_threads() -> usize {
    let me = std::fs::read_to_string("/proc/self/comm").unwrap_or_default();
    std::fs::read_dir("/proc/self/task")
        .map(|d| {
            d.flatten()
                .filter(|t| {
                    std::fs::read_to_string(t.path().join("comm")).unwrap_or_default() == me
                })
                .count()
        })
        .unwrap_or(0)
}

/// `f` on a thread, giving up after `limit`.
fn bounded<T: Send + 'static>(limit: Duration, f: impl FnOnce() -> T + Send + 'static) -> Option<T> {
    let (tx, rx) = mpsc::channel();
    std::thread::Builder::new()
        .name("srv-bounded".into())
        .spawn(move || {
            let _ = tx.send(f());
        })
        .unwrap();
    rx.recv_timeout(limit).ok()
}

fn fail<T>(name: &str, msg: String) -> Result<T, Failure> {
    Err(Failure::assert(name, msg))
}


/// What the server calls a request: a Snapshot's path, else its debug text.
fn tag_of(request: &Request) -> String {
    match request {
        Request::Snapshot { path } => path.display().to_string(),
        other => format!("{other:?}"),
    }
}
