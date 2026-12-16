//! Checkout and Push through the real `slice-server --stdio` and, in the same trial, in process
//! (`inbox::read` / `inbox::push`) as a local repository runs them. Hostile origins, branch
//! names and paths; remotes that reject, diverge or vanish; stale or tampered expectations;
//! a detached or unborn HEAD; a dirty worktree; a push racing a commit.
#![allow(dead_code)]
#[path = "rp-prepare/client.rs"]
mod client;
#[path = "rp-prepare/util.rs"]
mod util;
#[path = "../../../../src/remote/reply.rs"]
mod reply;
mod local {
    pub use slice_core::{Result, Snapshot};
}
mod state {
    pub use slice_core::{FileDiff, FileStat};
}

use serde::{Deserialize, Serialize};
use slice_core::inbox::{self, Checkout};
use slice_core::protocol::{Request, Response};
use std::collections::BTreeMap;
use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use tear_host::{Choice, Failure, Host, HostCtx, Hosts, Test, TestInfo, World, serve_tests};

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
enum ReadPath {
    Work,
    Link,
    Subdir,
    Missing,
    NotRepo,
    Relative,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
enum Name {
    Main,
    Topic,
    Dash,
    Force,
    Unicode,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
enum Origin {
    Path,
    File,
    Relative,
    Missing,
    NoOrigin,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
enum How {
    Fresh,
    Last,
    TamperHead,
    TamperBranch,
    TamperUrl,
    TamperPath,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(tag = "op")]
enum Action {
    Read { path: ReadPath },
    ReadNonUtf8Link,
    Commit,
    Dirty,
    Detach,
    Attach,
    Unborn,
    Switch { name: Name },
    RemoteAdvance,
    RemoteReject,
    RemoteAccept,
    RemoteGone,
    RemoteBack,
    SetOrigin { kind: Origin },
    SetOptionOrigin,
    SetExtOrigin,
    SetMultiPush,
    SetNewlineOrigin,
    Push { how: How },
}

impl Action {
    fn remote_mutator(&self) -> bool {
        matches!(
            self,
            Action::RemoteAdvance
                | Action::RemoteReject
                | Action::RemoteAccept
                | Action::RemoteGone
                | Action::RemoteBack
        )
    }
}

fn name_str(n: Name) -> &'static str {
    match n {
        Name::Main => "main",
        Name::Topic => "topic",
        Name::Dash => "-x",
        Name::Force => "--force",
        Name::Unicode => "feat/ü",
    }
}

#[derive(Clone, Debug, PartialEq)]
enum Out {
    Ok(String),
    Err(String),
    Bad(String),
    Hang(String),
    Skipped,
}

impl Out {
    fn kind(&self) -> &'static str {
        match self {
            Out::Ok(_) => "ok",
            Out::Err(_) => "err",
            Out::Bad(_) => "bad-reply",
            Out::Hang(_) => "hang",
            Out::Skipped => "skipped",
        }
    }
    fn text(&self) -> String {
        match self {
            Out::Ok(t) | Out::Err(t) | Out::Bad(t) | Out::Hang(t) => t.clone(),
            Out::Skipped => String::new(),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Kind {
    Path,
    File,
    Relative,
    Missing,
    NoOrigin,
    Hostile,
}

#[derive(Clone)]
struct St {
    kind: Kind,
    rejecting: bool,
    gone: bool,
    n: u32,
}

struct Side {
    root: PathBuf,
    server: Option<client::Server>,
    last: Option<Checkout>,
    st: St,
}

struct Sandbox {
    tmp: tempfile::TempDir,
    env: Vec<(String, String)>,
    local: Side,
    remote: Side,
    parity: bool,
}

struct Model;

fn g(side_root: &Path, dir: &str, args: &[&str], env: &[(String, String)]) -> (bool, String) {
    let mut full = vec!["-c", "user.name=T", "-c", "user.email=t@e"];
    full.extend_from_slice(args);
    util::git_env(&side_root.join(dir), &full, env)
}

fn build(root: &Path, env: &[(String, String)], ssh: &Path) {
    for d in ["home", "cwd", "work/sub"] {
        fs::create_dir_all(root.join(d)).unwrap();
    }
    fs::copy(ssh, root.join("ssh.sh")).unwrap();
    fs::write(root.join("work/base.txt"), "base\n").unwrap();
    let o = root.join("origin.git").display().to_string();
    let run = |dir: &str, a: &[&str]| {
        let (ok, t) = g(root, dir, a, env);
        assert!(ok, "{a:?}: {t}");
    };
    fs::create_dir(root.join("origin.git")).unwrap();
    run("origin.git", &["init", "-q", "--bare", "-b", "main"]);
    run("work", &["init", "-q", "-b", "main"]);
    run("work", &["add", "base.txt"]);
    run("work", &["commit", "-q", "-m", "base"]);
    run("work", &["config", "remote.origin.url", &o]);
    run("work", &["config", "remote.origin.fetch", "+refs/heads/*:refs/remotes/origin/*"]);
    run("work", &["push", "-q", "origin", "main"]);
    std::os::unix::fs::symlink(root.join("work"), root.join("linkwork")).unwrap();
    // A repository under a folder whose name is not UTF-8, reached through a UTF-8 symlink.
    let bad = root.join(std::ffi::OsStr::from_bytes(b"caf\xe9"));
    fs::create_dir(&bad).unwrap();
    let (ok, t) = util::git_env(&bad, &["clone", "-q", &o, "."], env);
    assert!(ok, "{t}");
    std::os::unix::fs::symlink(&bad, root.join("u8link")).unwrap();
    fs::create_dir(root.join("hooks-off")).unwrap();
}

fn refs(root: &Path, env: &[(String, String)]) -> BTreeMap<String, String> {
    let dir = if root.join("origin.git").exists() { "origin.git" } else { "origin.gone" };
    let (_, t) = g(root, dir, &["for-each-ref", "--format=%(refname) %(objectname)"], env);
    t.lines()
        .filter_map(|l| l.split_once(' '))
        .map(|(a, b)| (a.to_string(), b.trim().to_string()))
        .collect()
}

/// What Git itself says the checkout is, without going through Slice.
/// Git's stdout in `work` without only its final newline, so a URL's own trailing tab or line
/// break stays to be refused. `g` trims all trailing whitespace and appends stderr.
fn raw(root: &Path, args: &[&str], env: &[(String, String)]) -> (bool, String) {
    let out = std::process::Command::new("git")
        .current_dir(root.join("work"))
        .args(args)
        .env_clear()
        .envs(env.iter().map(|(k, v)| (k, v)))
        .env("GIT_TERMINAL_PROMPT", "0")
        .output()
        .expect("run git");
    let text = String::from_utf8_lossy(&out.stdout);
    (out.status.success(), text.strip_suffix('\n').unwrap_or(&text).to_string())
}

fn truth(root: &Path, env: &[(String, String)]) -> Option<Checkout> {
    let path = root.join("work").canonicalize().ok()?;
    let (ok, origin) = raw(root, &["remote", "get-url", "origin"], env);
    if !ok {
        return None;
    }
    let (okp, push) = raw(root, &["remote", "get-url", "--push", "--all", "origin"], env);
    // An origin or push URL with a line break, two push URLs included, names no one
    // destination, so Slice refuses to read the checkout at all.
    if origin.contains(char::is_control) || okp && push.contains(char::is_control) {
        return None;
    }
    let (_, branch) = g(root, "work", &["branch", "--show-current"], env);
    let (okh, head) = g(root, "work", &["rev-parse", "--verify", "HEAD"], env);
    Some(Checkout {
        path,
        origin,
        push: if okp { push } else { String::new() },
        branch: branch.trim_end().to_string(),
        head: if okh { head.trim_end().to_string() } else { String::new() },
    })
}

impl Model {
    fn read(&self, side: &Side, path: &Path) -> Out {
        let c = if side.server.is_none() {
            let _ = std::env::set_current_dir(side.root.join("cwd"));
            let _ = unsafe { std::env::set_var("GIT_SSH", side.root.join("ssh.sh")) };
            match inbox::read(path) {
                Ok(c) => Ok(c),
                Err(e) => Err(e),
            }
        } else {
            let request = Request::Checkout { path: path.to_owned() };
            let reply = match side.server.as_ref().unwrap().call(&request) {
                Ok(r) => r,
                Err(e) => return Out::Hang(e),
            };
            match reply::check(&request, reply.clone()) {
                Some(Response::Checkout(r)) => r,
                _ => return Out::Bad(format!("{reply:?}")),
            }
        };
        match c {
            Ok(c) => Out::Ok(serde_json::to_string(&c).unwrap()),
            Err(e) => Out::Err(e),
        }
    }

    fn checkout_of(out: &Out) -> Option<Checkout> {
        match out {
            Out::Ok(j) => serde_json::from_str(j).ok(),
            _ => None,
        }
    }

    fn push(&self, side: &Side, expected: &Checkout) -> Out {
        if side.server.is_none() {
            let _ = std::env::set_current_dir(side.root.join("cwd"));
            unsafe { std::env::set_var("GIT_SSH", side.root.join("ssh.sh")) };
            return match inbox::push(expected) {
                Ok(()) => Out::Ok(String::new()),
                Err(e) => Out::Err(e),
            };
        }
        let request = Request::Push { expected: expected.clone() };
        let reply = match side.server.as_ref().unwrap().call(&request) {
            Ok(r) => r,
            Err(e) => return Out::Hang(e),
        };
        match reply::check(&request, reply.clone()) {
            Some(Response::Push(Ok(()))) => Out::Ok(String::new()),
            Some(Response::Push(Err(e))) => Out::Err(e),
            _ => Out::Bad(format!("{reply:?}")),
        }
    }

    fn read_path(&self, side: &Side, p: ReadPath) -> PathBuf {
        let r = &side.root;
        match p {
            ReadPath::Work => r.join("work"),
            ReadPath::Link => r.join("linkwork"),
            ReadPath::Subdir => r.join("work/sub"),
            ReadPath::Missing => r.join("nope"),
            ReadPath::NotRepo => r.join("cwd"),
            ReadPath::Relative => PathBuf::from("../work"),
        }
    }

    fn mutate(&self, r: &Path, side: &mut St, a: Action, env: &[(String, String)]) {
        side.n += 1;
        let n = side.n;
        let r = r.to_path_buf();
        let o = r.join("origin.git").display().to_string();
        let run = |dir: &str, args: &[&str]| {
            let _ = g(&r, dir, args, env);
        };
        let set = |url: &str, kind: Kind, side: &mut St| {
            run("work", &["config", "--remove-section", "remote.origin"]);
            if kind != Kind::NoOrigin {
                run("work", &["config", "remote.origin.url", url]);
                run("work", &["config", "remote.origin.fetch", "+refs/heads/*:refs/remotes/origin/*"]);
            }
            side.kind = kind;
        };
        match a {
            Action::Commit => run("work", &["commit", "-q", "--allow-empty", "-m", &format!("c{n}")]),
            Action::Dirty => {
                let _ = fs::write(r.join("work/base.txt"), format!("base\nedit {n}\n"));
                let _ = fs::write(r.join(format!("work/untracked{n}")), "u");
            }
            Action::Detach => run("work", &["checkout", "-q", "--detach"]),
            Action::Attach => run("work", &["symbolic-ref", "HEAD", "refs/heads/main"]),
            Action::Unborn => run("work", &["symbolic-ref", "HEAD", "refs/heads/unborn"]),
            Action::Switch { name } => {
                let full = format!("refs/heads/{}", name_str(name));
                run("work", &["update-ref", &full, "HEAD"]);
                run("work", &["symbolic-ref", "HEAD", &full]);
            }
            Action::RemoteAdvance => {
                let (_, b) = g(&r, "work", &["branch", "--show-current"], env);
                let b = if b.trim().is_empty() { "main".to_string() } else { b.trim().to_string() };
                let dir = if r.join("origin.git").exists() { "origin.git" } else { "origin.gone" };
                let full = format!("refs/heads/{b}");
                let (ok, tip) = g(&r, dir, &["rev-parse", "--verify", &full], env);
                let parent = if ok { tip.trim().to_string() } else { g(&r, dir, &["rev-parse", "main"], env).1.trim().to_string() };
                let (_, c) = g(&r, dir, &["commit-tree", &format!("{parent}^{{tree}}"), "-p", &parent, "-m", &format!("remote{n}")], env);
                run(dir, &["update-ref", &full, c.trim()]);
            }
            Action::RemoteReject => {
                let dir = if r.join("origin.git").exists() { "origin.git" } else { "origin.gone" };
                let hook = r.join(dir).join("hooks/pre-receive");
                let _ = fs::write(&hook, "#!/bin/sh\necho no >&2\nexit 1\n");
                let _ = fs::set_permissions(&hook, std::os::unix::fs::PermissionsExt::from_mode(0o755));
                side.rejecting = true;
            }
            Action::RemoteAccept => {
                let dir = if r.join("origin.git").exists() { "origin.git" } else { "origin.gone" };
                let _ = fs::remove_file(r.join(dir).join("hooks/pre-receive"));
                side.rejecting = false;
            }
            Action::RemoteGone => {
                if fs::rename(r.join("origin.git"), r.join("origin.gone")).is_ok() {
                    side.gone = true;
                }
            }
            Action::RemoteBack => {
                if fs::rename(r.join("origin.gone"), r.join("origin.git")).is_ok() {
                    side.gone = false;
                }
            }
            Action::SetOrigin { kind } => match kind {
                Origin::Path => set(&o, Kind::Path, side),
                Origin::File => set(&format!("file://{o}"), Kind::File, side),
                Origin::Relative => set("../origin.git", Kind::Relative, side),
                Origin::Missing => set(&r.join("gone.git").display().to_string(), Kind::Missing, side),
                Origin::NoOrigin => set("", Kind::NoOrigin, side),
            },
            Action::SetOptionOrigin => set(&format!("--receive-pack=touch {}/PWNED", r.display()), Kind::Hostile, side),
            Action::SetExtOrigin => set(&format!("ext::sh -c touch% {}/PWNED", r.display()), Kind::Hostile, side),
            Action::SetMultiPush => {
                set(&o, Kind::Hostile, side);
                run("work", &["config", "--add", "remote.origin.pushurl", &o]);
                run("work", &["config", "--add", "remote.origin.pushurl", &r.join("other.git").display().to_string()]);
            }
            Action::SetNewlineOrigin => set(&format!("{o}\nsecond"), Kind::Hostile, side),
            _ => {}
        }
    }

    /// Runs one action on one side. Mutations return Skipped.
    fn run(&self, side: &mut Side, a: Action, env: &[(String, String)], expected: Option<Checkout>) -> Out {
        match a {
            Action::Read { path } => {
                let p = self.read_path(side, path);
                self.read(side, &p)
            }
            Action::ReadNonUtf8Link => self.read(side, &side.root.join("u8link")),
            Action::Push { .. } => match expected {
                Some(c) => self.push(side, &c),
                None => Out::Skipped,
            },
            other => {
                let root = side.root.clone();
                self.mutate(&root, &mut side.st, other, env);
                Out::Skipped
            }
        }
    }

    fn expected_for(&self, side: &Side, how: How, env: &[(String, String)]) -> Option<Checkout> {
        let fresh = || Self::checkout_of(&self.read(side, &side.root.join("work")));
        let c = match how {
            How::Last => match &side.last {
                Some(c) => return Some(c.clone()),
                None => fresh()?,
            },
            _ => fresh()?,
        };
        let mut c = c;
        match how {
            How::Fresh | How::Last => {}
            How::TamperHead => {
                let (ok, p) = g(&side.root, "work", &["rev-parse", "--verify", "HEAD~1"], env);
                c.head = if ok { p.trim().to_string() } else { "0".repeat(40) };
            }
            How::TamperBranch => c.branch = "other-branch".into(),
            How::TamperUrl => c.push = side.root.join("other.git").display().to_string(),
            How::TamperPath => c.path = side.root.join("linkwork"),
        }
        Some(c)
    }

    fn fail(&self, side: &Side, name: &str, msg: String) -> Failure {
        let who = if side.server.is_some() { "remote" } else { "local" };
        let base = side.root.parent().unwrap().display().to_string();
        Failure::assert(name, format!("{who}: {}", msg.replace(&base, "$TMP")))
    }

    fn sshlog(&self, side: &Side) -> String {
        fs::read_to_string(side.root.join("sshlog")).unwrap_or_default()
    }

    fn single(&self, side: &mut Side, a: Action, env: &[(String, String)]) -> Result<Out, Failure> {
        let root = side.root.clone();
        let refs0 = refs(&root, env);
        let truth0 = truth(&root, env);
        let (expected, how) = match a {
            Action::Push { how } => (self.expected_for(side, how, env), Some(how)),
            _ => (None, None),
        };
        let out = self.run(side, a, env, expected.clone());
        let refs1 = refs(&root, env);
        if let Out::Hang(e) = &out {
            return Err(self.fail(side, "no-reply", format!("{a:?}: {e}")));
        }
        let pw = root.join("PWNED");
        if pw.exists() || root.join("work/PWNED").exists() {
            return Err(self.fail(side, "no-pwned", format!("{a:?} created PWNED")));
        }
        match a {
            Action::Read { path } => {
                if let Out::Bad(e) = &out {
                    return Err(self.fail(side, "client-rejects-checkout", format!("{a:?} (origin kind {:?}): the client's reply check refuses the server's answer: {e}", side.st.kind)));
                }
                if matches!(path, ReadPath::Work | ReadPath::Link) {
                    match (&out, &truth0) {
                        (Out::Ok(_), Some(t)) => {
                            let c = Self::checkout_of(&out).unwrap();
                            if c != *t {
                                return Err(self.fail(side, "read-truth", format!("read {c:?} but Git says {t:?}")));
                            }
                            side.last = Some(c);
                        }
                        (Out::Err(e), Some(_)) => {
                            return Err(self.fail(side, "read-err", format!("{a:?} failed with {e:?} on a readable checkout")));
                        }
                        (Out::Ok(_), None) => {
                            return Err(self.fail(side, "read-ok-without-origin", format!("{a:?} succeeded: {out:?}")));
                        }
                        _ => {}
                    }
                } else if let Out::Ok(j) = &out {
                    let c: Checkout = serde_json::from_str(j).unwrap();
                    if matches!(path, ReadPath::Missing | ReadPath::NotRepo) || !c.path.is_absolute() {
                        return Err(self.fail(side, "read-path", format!("{a:?} answered {c:?}")));
                    }
                }
            }
            Action::ReadNonUtf8Link => {
                if let Out::Bad(e) = &out {
                    return Err(self.fail(side, "bad-reply", e.clone()));
                }
            }
            Action::Push { .. } => {
                let Some(expected) = expected else { return Ok(Out::Skipped) };
                if let Out::Bad(e) = &out {
                    return Err(self.fail(side, "bad-reply", format!("{a:?}: {e}")));
                }
                let head = &expected.head;
                if !head.is_empty() && self.sshlog(side).contains(head.as_str()) {
                    return Err(self.fail(side, "push-url-as-option", format!("{a:?}: ssh was called with the pushed commit as its host, so the origin {:?} was read by git push as an option", expected.push)));
                }
                let tampered = !matches!(how, Some(How::Fresh | How::Last));
                let must_err = Some(&expected) != truth0.as_ref()
                    || expected.branch.is_empty()
                    || expected.head.is_empty()
                    || expected.push.is_empty();
                let ok = matches!(out, Out::Ok(_));
                if must_err && ok {
                    return Err(self.fail(side, if tampered { "tampered-push-accepted" } else { "stale-push-accepted" }, format!("{a:?}: pushed {expected:?} while Git says {truth0:?}")));
                }
                let key = format!("refs/heads/{}", expected.branch);
                if ok {
                    if refs1.get(&key) != Some(head) {
                        return Err(self.fail(side, "ok-without-push", format!("Ok but origin has {:?} for {key}, not {head}", refs1.get(&key))));
                    }
                    let ff = refs0.get(&key).is_none_or(|t| {
                        t == head || g(&root, "work", &["merge-base", "--is-ancestor", t, head], env).0
                    });
                    if !ff {
                        return Err(self.fail(side, "nonff-push-accepted", format!("origin {key} moved from {:?} to {head}", refs0.get(&key))));
                    }
                    let others = |m: &BTreeMap<String, String>| m.iter().filter(|(k, _)| **k != key).map(|(k, v)| (k.clone(), v.clone())).collect::<BTreeMap<_, _>>();
                    if others(&refs0) != others(&refs1) {
                        return Err(self.fail(side, "push-touched-other-refs", format!("{refs0:?} -> {refs1:?}")));
                    }
                } else if refs0 != refs1 {
                    return Err(self.fail(side, "err-changed-remote", format!("{a:?} answered {out:?} yet origin refs went {refs0:?} -> {refs1:?}")));
                }
                let healthy = matches!(side.st.kind, Kind::Path | Kind::File | Kind::Relative) && !side.st.rejecting && !side.st.gone;
                let ff = refs0.get(&key).is_none_or(|t| t == head || g(&root, "work", &["merge-base", "--is-ancestor", t, head], env).0);
                if healthy && !must_err && ff && !ok {
                    return Err(self.fail(side, "healthy-push-failed", format!("{a:?} answered {out:?}")));
                }
                if side.st.rejecting && ok && !side.st.gone && refs0.get(&key) != Some(head) {
                    return Err(self.fail(side, "rejecting-remote-accepted", format!("{a:?} answered Ok but the pre-receive hook rejects")));
                }
            }
            _ => {}
        }
        Ok(out)
    }

    /// Two actions at once on one side: a push racing a commit, a read, or another push.
    fn pair(&self, side: &mut Side, actions: &[Action], env: &[(String, String)]) -> Result<(), Failure> {
        let root = side.root.clone();
        let refs0 = refs(&root, env);
        let expected: Vec<Option<Checkout>> = actions
            .iter()
            .map(|a| match a {
                Action::Push { how } => self.expected_for(side, *how, env),
                _ => None,
            })
            .collect();
        let shared: &Side = side;
        let done: Vec<(Out, St)> = std::thread::scope(|s| {
            let hs: Vec<_> = actions
                .iter()
                .zip(&expected)
                .map(|(a, e)| {
                    s.spawn(move || {
                        let mut st = shared.st.clone();
                        st.n += 100;
                        let out = match a {
                            Action::Push { .. } => match e {
                                Some(c) => self.push(shared, c),
                                None => Out::Skipped,
                            },
                            Action::Read { path } => self.read(shared, &self.read_path(shared, *path)),
                            Action::ReadNonUtf8Link => self.read(shared, &shared.root.join("u8link")),
                            other => {
                                self.mutate(&shared.root, &mut st, *other, env);
                                Out::Skipped
                            }
                        };
                        (out, st)
                    })
                })
                .collect();
            hs.into_iter().map(|h| h.join().unwrap()).collect()
        });
        // Bookkeeping from the disk, and the origin kind from the last action that set it.
        for (a, (_, st)) in actions.iter().zip(&done) {
            if matches!(a, Action::SetOrigin { .. } | Action::SetOptionOrigin | Action::SetExtOrigin | Action::SetMultiPush | Action::SetNewlineOrigin) {
                side.st.kind = st.kind;
            }
        }
        let hook = root.join("origin.git/hooks/pre-receive").exists() || root.join("origin.gone/hooks/pre-receive").exists();
        side.st.rejecting = hook;
        side.st.gone = !root.join("origin.git").exists();
        side.st.n += 1 + actions.len() as u32;
        let results: Vec<Out> = done.into_iter().map(|(o, _)| o).collect();
        let refs1 = refs(&root, env);
        for o in &results {
            match o {
                Out::Hang(e) => return Err(self.fail(side, "no-reply", format!("{actions:?}: {e}"))),
                Out::Bad(e) => return Err(self.fail(side, "bad-reply", format!("{actions:?}: {e}"))),
                _ => {}
            }
        }
        if root.join("PWNED").exists() {
            return Err(self.fail(side, "no-pwned", format!("{actions:?} created PWNED")));
        }
        if actions.iter().any(Action::remote_mutator) {
            return Ok(());
        }
        let pushed: Vec<&Checkout> = actions
            .iter()
            .zip(&expected)
            .zip(&results)
            .filter(|(_, o)| matches!(o, Out::Ok(_)))
            .filter_map(|((a, e), _)| matches!(a, Action::Push { .. }).then_some(e.as_ref()).flatten())
            .collect();
        for (k, v) in &refs1 {
            if refs0.get(k) != Some(v) && !pushed.iter().any(|c| format!("refs/heads/{}", c.branch) == *k && c.head == *v) {
                return Err(self.fail(side, "round-pushed-something-else", format!("{actions:?}: origin {k} is now {v}; pushes that succeeded were for {pushed:?}")));
            }
        }
        if pushed.is_empty() && refs0 != refs1 {
            return Err(self.fail(side, "err-changed-remote", format!("{actions:?} {results:?}: {refs0:?} -> {refs1:?}")));
        }
        Ok(())
    }
}

impl Host for Model {
    type App = Sandbox;
    type Action = Action;
    type Reply = String;
    type Snap = ();

    fn open(&self, _: &HostCtx) -> Result<Sandbox, Failure> {
        let tmp = tempfile::Builder::new()
            .prefix("rp-push")
            .tempdir()
            .map_err(|e| Failure::assert("setup", e.to_string()))?;
        let base = tmp.path().canonicalize().unwrap();
        let home = base.join("home");
        fs::create_dir_all(&home).unwrap();
        let ssh = base.join("ssh.sh");
        util::write_ssh_stub(&ssh);
        let env = util::env(&home, &ssh);
        util::adopt(&env);
        let mut roots = Vec::new();
        for name in ["A", "B"] {
            let root = base.join(name);
            fs::create_dir(&root).unwrap();
            build(&root, &env, &ssh);
            roots.push(root);
        }
        let b = roots.pop().unwrap();
        let a = roots.pop().unwrap();
        let mut renv = env.clone();
        renv.retain(|(k, _)| k != "GIT_SSH");
        renv.push(("GIT_SSH".into(), b.join("ssh.sh").display().to_string()));
        let server = client::Server::start(&b.join("cwd"), &renv).map_err(|e| Failure::assert("setup", e))?;
        let side = |root: PathBuf, server| Side {
            root,
            server,
            last: None,
            st: St { kind: Kind::Path, rejecting: false, gone: false, n: 0 },
        };
        Ok(Sandbox { tmp, env, local: side(a, None), remote: side(b, Some(server)), parity: true })
    }

    fn act(&self, app: &mut Sandbox, action: Action, ctx: &HostCtx) -> Result<String, Failure> {
        Host::round(self, app, vec![action], ctx).map(|mut v| v.remove(0))
    }

    fn round(&self, app: &mut Sandbox, actions: Vec<Action>, _: &HostCtx) -> Result<Vec<String>, Failure> {
        let env = app.env.clone();
        if actions.len() > 1 {
            app.parity = false;
            self.pair(&mut app.remote, &actions, &env)?;
            self.pair(&mut app.local, &actions, &env)?;
            return Ok(actions.iter().map(|a| format!("{a:?}")).collect());
        }
        let a = actions[0];
        let r = self.single(&mut app.remote, a, &env)?;
        let l = self.single(&mut app.local, a, &env)?;
        if app.parity {
            let norm = |o: &Out, root: &Path| o.text().replace(&root.display().to_string(), "$R");
            if l.kind() != r.kind() || norm(&l, &app.local.root) != norm(&r, &app.remote.root) {
                return Err(Failure::mismatch(
                    "parity-outcome",
                    format!("{a:?}: {} {}", l.kind(), norm(&l, &app.local.root)),
                    format!("{a:?}: {} {}", r.kind(), norm(&r, &app.remote.root)),
                ));
            }
        }
        Ok(vec![format!("{} {}", r.kind(), r.text().replace(&app.remote.root.display().to_string(), "$R"))])
    }
}

impl Test for Model {
    type State = ();
    type Action = Action;

    fn info(&self) -> TestInfo {
        TestInfo {
            id: "rp-push".into(),
            description: Some("Checkout and Push through the Slice server and in process".into()),
            max_steps: Some(10),
            hosts: vec!["sb".into()],
            bug: None,
            services: None,
            concurrency: Some(2),
            allow_pending: None,
            processes: None,
        }
    }
    fn state(&self) {}
    fn hosts(&self) -> Hosts {
        Hosts::new().host("sb", Model)
    }

    fn choices(&self, _: &World<'_, ()>) -> Vec<Choice<Action>> {
        let mut v: Vec<(Action, u32)> = Vec::new();
        for path in [ReadPath::Work, ReadPath::Link, ReadPath::Subdir, ReadPath::Missing, ReadPath::NotRepo, ReadPath::Relative] {
            v.push((Action::Read { path }, if matches!(path, ReadPath::Work) { 3 } else { 1 }));
        }
        v.push((Action::ReadNonUtf8Link, 1));
        for a in [Action::Commit, Action::Dirty, Action::Detach, Action::Attach, Action::Unborn, Action::RemoteAdvance, Action::RemoteReject, Action::RemoteAccept, Action::RemoteGone, Action::RemoteBack, Action::SetOptionOrigin, Action::SetExtOrigin, Action::SetMultiPush, Action::SetNewlineOrigin] {
            v.push((a, 1));
        }
        v.push((Action::Commit, 3));
        for name in [Name::Main, Name::Topic, Name::Dash, Name::Force, Name::Unicode] {
            v.push((Action::Switch { name }, 1));
        }
        for kind in [Origin::Path, Origin::File, Origin::Relative, Origin::Missing, Origin::NoOrigin] {
            v.push((Action::SetOrigin { kind }, 1));
        }
        for how in [How::Fresh, How::Last, How::TamperHead, How::TamperBranch, How::TamperUrl, How::TamperPath] {
            v.push((Action::Push { how }, if matches!(how, How::Fresh) { 5 } else { 2 }));
        }
        let off = std::env::var("RP_OFF").unwrap_or_default();
        let on = std::env::var("RP_ON").unwrap_or_default();
        v.into_iter()
            .filter(|(a, _)| {
                let json = serde_json::to_value(a).unwrap();
                let op = json["op"].as_str().unwrap_or_default().to_string();
                !off.split(',').any(|o| o == op) && (on.is_empty() || on.split(',').any(|o| o == op))
            })
            .map(|(a, w)| Choice::exact(a).weight(w))
            .collect()
    }

    fn act(&self, w: &mut World<'_, ()>, action: Action) -> Result<(), Failure> {
        w.send("sb", action);
        Ok(())
    }
}

fn main() -> std::io::Result<()> {
    serve_tests(vec![Box::new(Model)])
}
