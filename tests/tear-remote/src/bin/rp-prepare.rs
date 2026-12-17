//! Prepare (clone or create on the host) through the real `slice-server --stdio` and, in the
//! same trial, the same request run in process as a local repository does (`Open::prepare`).
//! Hostile destinations, URLs and branch names, existing folders, and two Prepares at once.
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
use slice_core::protocol::{Request, Response};
use slice_core::worktree::Open;
use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use tear_host::{Choice, Failure, Host, HostCtx, Hosts, Test, TestInfo, World, serve_tests};

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
enum Dest {
    Fresh,
    New1,
    New2,
    Nested,
    DotDot,
    Trailing,
    Dash,
    Unicode,
    Empty,
    NonEmpty,
    IsRepo,
    AFile,
    UnderFile,
    Link,
    UnderLink,
    Dangling,
    UnderDangling,
    UnderRo,
    EndsDotDot,
    Newline,
    Root,
    Blank,
    Tilde,
    Relative,
    RelativeOne,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
enum Url {
    Path,
    File,
    UploadPack,
    ProxyCommand,
    Ext,
    SshOption,
    SshPathOption,
    Missing,
    RelativeOrigin,
    Space,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
enum Branch {
    Main,
    Dash,
    DotDot,
    Newline,
    AtBrace,
    Slash,
    Empty,
    At,
    Head,
    Unicode,
    Lock,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(tag = "op")]
enum Action {
    CloneUrl { url: Url },
    CloneDest { dest: Dest },
    CloneRelative { dest: Dest },
    CreateDest { dest: Dest },
    CreateRelative { dest: Dest },
    CreateBranch { branch: Branch },
    CreateDashBranch,
    CloneEndsDotDot,
    CreateEndsDotDot,
    /// Twenty rounds of two Prepares into one fresh destination, each on its own thread.
    Race { pair: Pair },
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
enum Pair {
    CloneClone,
    CreateCreate,
    CloneCreate,
    CreateFailingClone,
    CloneFailingClone,
}

impl Pair {
    fn actions(self) -> [Action; 2] {
        let clone = Action::CloneDest { dest: Dest::Fresh };
        let create = Action::CreateDest { dest: Dest::Fresh };
        let failing = Action::CloneUrl { url: Url::Missing };
        match self {
            Pair::CloneClone => [clone, clone],
            Pair::CreateCreate => [create, create],
            Pair::CloneCreate => [clone, create],
            Pair::CreateFailingClone => [create, failing],
            Pair::CloneFailingClone => [clone, failing],
        }
    }
}

impl Action {
    fn dest(&self, n: usize) -> Dest {
        let _ = n;
        match *self {
            Action::CloneUrl { .. } | Action::CreateBranch { .. } | Action::CreateDashBranch => {
                Dest::Fresh
            }
            Action::CloneEndsDotDot | Action::CreateEndsDotDot => Dest::EndsDotDot,
            Action::Race { .. } => Dest::Fresh,
            Action::CloneDest { dest }
            | Action::CloneRelative { dest }
            | Action::CreateDest { dest }
            | Action::CreateRelative { dest } => dest,
        }
    }
    fn branch(&self) -> Branch {
        match *self {
            Action::CreateBranch { branch } => branch,
            Action::CreateDashBranch => Branch::Dash,
            _ => Branch::Main,
        }
    }
    fn is_clone(&self) -> bool {
        matches!(
            self,
            Action::CloneUrl { .. }
                | Action::CloneDest { .. }
                | Action::CloneRelative { .. }
                | Action::CloneEndsDotDot
        )
    }
}

fn dest_string(root: &Path, d: Dest, fresh: usize) -> String {
    let w = format!("{}/world", root.display());
    match d {
        Dest::Fresh => format!("{w}/fresh{fresh}"),
        Dest::New1 => format!("{w}/new1"),
        Dest::New2 => format!("{w}/new2"),
        Dest::Nested => format!("{w}/a/b/c"),
        Dest::DotDot => format!("{w}/p/../q"),
        Dest::Trailing => format!("{w}/trail/"),
        Dest::Dash => format!("{w}/-dash"),
        Dest::Unicode => format!("{w}/sp ace é/日本 ✓"),
        Dest::Empty => format!("{w}/empty"),
        Dest::NonEmpty => format!("{w}/nonempty"),
        Dest::IsRepo => format!("{w}/isrepo"),
        Dest::AFile => format!("{w}/afile"),
        Dest::UnderFile => format!("{w}/afile/sub"),
        Dest::Link => format!("{w}/link"),
        Dest::UnderLink => format!("{w}/link/sub"),
        Dest::Dangling => format!("{w}/dangling"),
        Dest::UnderDangling => format!("{w}/dangling/sub"),
        Dest::UnderRo => format!("{w}/ro/sub"),
        Dest::EndsDotDot => format!("{w}/n/.."),
        Dest::Newline => format!("{w}/line\nbreak"),
        Dest::Root => "/".into(),
        Dest::Blank => String::new(),
        Dest::Tilde => "~/tilde".into(),
        Dest::Relative => "rel/x".into(),
        Dest::RelativeOne => "rel1".into(),
    }
}

fn is_relative(d: Dest) -> bool {
    matches!(d, Dest::Tilde | Dest::Relative | Dest::RelativeOne)
}

fn url_string(root: &Path, u: Url) -> String {
    let r = root.display();
    match u {
        Url::Path => format!("{r}/origin.git"),
        Url::File => format!("file://{r}/origin.git"),
        Url::UploadPack => format!("--upload-pack=touch {r}/PWNED"),
        Url::ProxyCommand => format!("-oProxyCommand=touch {r}/PWNED"),
        Url::Ext => format!("ext::sh -c touch% {r}/PWNED"),
        Url::SshOption => format!("ssh://-oProxyCommand=touch%20{r}/PWNED/x"),
        Url::SshPathOption => format!("ssh://host/--upload-pack=touch {r}/PWNED"),
        Url::Missing => format!("{r}/no-such-origin.git"),
        Url::RelativeOrigin => "../origin.git".into(),
        Url::Space => format!("{r}/a b/origin.git"),
    }
}

fn branch_string(b: Branch) -> &'static str {
    match b {
        Branch::Main => "main",
        Branch::Dash => "-x",
        Branch::DotDot => "a..b",
        Branch::Newline => "x\ny",
        Branch::AtBrace => "a@{b",
        Branch::Slash => "feat/x",
        Branch::Empty => "",
        Branch::At => "@",
        Branch::Head => "HEAD",
        Branch::Unicode => "ünï",
        Branch::Lock => "x.lock",
    }
}

fn open_for(root: &Path, a: &Action, dest: &str) -> Open {
    let dest = PathBuf::from(dest);
    match *a {
        Action::CloneUrl { url } => Open::Clone {
            url: url_string(root, url),
            dest,
        },
        Action::CloneDest { .. } | Action::CloneRelative { .. } | Action::CloneEndsDotDot => Open::Clone {
            url: url_string(root, Url::Path),
            dest,
        },
        Action::CreateDest { .. } | Action::CreateRelative { .. } | Action::CreateEndsDotDot => Open::Create {
            dest,
            branch: "main".into(),
            readme: Some("hello\n".into()),
            ignore: "Rust".into(),
            license: "MIT".into(),
        },
        Action::Race { .. } => unreachable!("expanded before it runs"),
        Action::CreateBranch { .. } | Action::CreateDashBranch => Open::Create {
            dest,
            branch: branch_string(a.branch()).into(),
            readme: None,
            ignore: String::new(),
            license: String::new(),
        },
    }
}

#[derive(Clone, Debug, PartialEq)]
enum Out {
    Ok(String),
    Err(String),
    BadReply(String),
    Hang(String),
}

impl Out {
    fn kind(&self) -> &'static str {
        match self {
            Out::Ok(_) => "ok",
            Out::Err(_) => "err",
            Out::BadReply(_) => "bad-reply",
            Out::Hang(_) => "hang",
        }
    }
    fn text(&self) -> &str {
        match self {
            Out::Ok(t) | Out::Err(t) | Out::BadReply(t) | Out::Hang(t) => t,
        }
    }
}

struct Side {
    root: PathBuf,
    server: Option<client::Server>,
}

struct Sandbox {
    tmp: tempfile::TempDir,
    env: Vec<(String, String)>,
    local: Side,
    remote: Side,
    fresh: usize,
    parity: bool,
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        util::unlock(&self.local.root);
        util::unlock(&self.remote.root);
    }
}

fn build_world(root: &Path, env: &[(String, String)], seed: &Path) {
    let w = root.join("world");
    for d in ["cwd", "outside", "world/empty", "world/nonempty", "world/isrepo", "world/ro"] {
        fs::create_dir_all(root.join(d)).unwrap();
    }
    fs::write(w.join("nonempty/f"), "x").unwrap();
    fs::write(w.join("afile"), "file").unwrap();
    std::os::unix::fs::symlink(root.join("outside"), w.join("link")).unwrap();
    std::os::unix::fs::symlink(root.join("missing"), w.join("dangling")).unwrap();
    util::git_env(&w.join("isrepo"), &["init", "-q", "-b", "main"], env);
    let (ok, t) = util::git_env(
        root,
        &["clone", "-q", "--bare", &seed.display().to_string(), "origin.git"],
        env,
    );
    assert!(ok, "{t}");
    fs::set_permissions(w.join("ro"), fs::Permissions::from_mode(0o555)).unwrap();
}

struct Prep {
    dest: String,
    existed: bool,
    open: Open,
    action: Action,
    dest_kind: Dest,
}

struct Prepare;

impl Prepare {
    fn exec(&self, side: &Side, open: Open, local: bool) -> Out {
        if local {
            let _ = std::env::set_current_dir(side.root.join("cwd"));
            return match open.prepare() {
                Ok(p) => Out::Ok(p.display().to_string()),
                Err(e) => Out::Err(e),
            };
        }
        let request = Request::Prepare { open };
        let reply = match side.server.as_ref().unwrap().call(&request) {
            Ok(r) => r,
            Err(e) => return Out::Hang(e),
        };
        match reply::check(&request, reply.clone()) {
            Some(Response::Prepare(Ok(p))) => Out::Ok(p.display().to_string()),
            Some(Response::Prepare(Err(e))) => Out::Err(e),
            _ => Out::BadReply(format!("{reply:?}")),
        }
    }

    /// Runs `actions` together on one side and checks that side alone.
    fn side(
        &self,
        side: &Side,
        local: bool,
        actions: &[Action],
        fresh: usize,
    ) -> Result<(Vec<Out>, BTreeMap<String, String>), Failure> {
        let root = &side.root;
        let preps: Vec<Prep> = actions
            .iter()
            .enumerate()
            .map(|(i, a)| {
                let d = a.dest(i);
                let dest = dest_string(root, d, fresh);
                let p = Path::new(&dest);
                let existed = !dest.is_empty()
                    && (fs::symlink_metadata(p).is_ok() || (!is_relative(d) && p.exists()));
                Prep {
                    open: open_for(root, a, &dest),
                    dest,
                    existed,
                    action: *a,
                    dest_kind: d,
                }
            })
            .collect();
        let before = util::tree(root);
        let outs: Vec<Out> = if preps.len() == 1 {
            vec![self.exec(side, preps[0].open.clone(), local)]
        } else {
            std::thread::scope(|s| {
                let hs: Vec<_> = preps
                    .iter()
                    .map(|p| s.spawn(|| self.exec(side, p.open.clone(), local)))
                    .collect();
                hs.into_iter().map(|h| h.join().unwrap()).collect()
            })
        };
        let after = util::tree(root);
        self.check(side, &preps, &outs, &before, &after).map_err(|mut f| {
            let base = root.parent().unwrap().display().to_string();
            f.message = f.message.replace(&base, "$TMP");
            f
        })?;
        Ok((outs, after))
    }

    fn check(
        &self,
        side: &Side,
        preps: &[Prep],
        outs: &[Out],
        before: &BTreeMap<String, String>,
        after: &BTreeMap<String, String>,
    ) -> Result<(), Failure> {
        let root = &side.root;
        let who = if side.server.is_some() { "remote" } else { "local" };
        let diff = |a: &BTreeMap<String, String>, b: &BTreeMap<String, String>| {
            b.iter()
                .filter(|(k, v)| a.get(*k) != Some(*v))
                .map(|(k, v)| format!("{k}={v}"))
                .chain(a.keys().filter(|k| !b.contains_key(*k)).map(|k| format!("-{k}")))
                .collect::<Vec<_>>()
        };
        for o in outs {
            match o {
                Out::Hang(e) => return Err(Failure::assert("no-reply", format!("{who}: {e}"))),
                Out::BadReply(e) => {
                    // A relative destination makes the server answer with a relative path,
                    // which the client rejects. That is reported below as relative-refused.
                    if !preps.iter().any(|p| is_relative(p.dest_kind)) {
                        return Err(Failure::assert("bad-reply", format!("{who}: {e}")));
                    }
                }
                _ => {}
            }
        }
        if let Some(k) = after
            .keys()
            .find(|k| Path::new(k).file_name().is_some_and(|n| n == "PWNED"))
        {
            return Err(Failure::assert("no-pwned", format!("{who}: {k} was created")));
        }
        let new = diff(before, after);
        // Relative destinations, `~` included, must be refused without touching anything.
        // Beside an absolute Prepare in the same step, only writes under `cwd/`, where a
        // relative path would land, count against it.
        let stray = if preps.iter().all(|p| is_relative(p.dest_kind)) {
            !new.is_empty()
        } else {
            new.iter().any(|k| k.trim_start_matches('-').starts_with("cwd/"))
        };
        for (p, o) in preps.iter().zip(outs) {
            if side.server.is_some() && is_relative(p.dest_kind) && (!matches!(o, Out::Err(_)) || stray) {
                return Err(Failure::assert(
                    "relative-refused",
                    format!(
                        "{who}: {:?} -> {} {:?}; created {new:?}",
                        p.action,
                        o.kind(),
                        o.text()
                    ),
                ));
            }
        }
        if preps.iter().any(|p| is_relative(p.dest_kind)) {
            return Ok(());
        }
        // Pre-existing destinations are refused and nothing changes.
        for (p, o) in preps.iter().zip(outs) {
            if p.existed {
                if !matches!(o, Out::Err(_)) {
                    return Err(Failure::assert(
                        "existing-dest-refused",
                        format!("{who}: {} answered {} {:?}", p.dest, o.kind(), o.text()),
                    ));
                }
            }
        }
        // Writes land only under the requested folder (or on the way to it).
        let allowed: Vec<PathBuf> = preps
            .iter()
            .flat_map(|p| {
                let lex = util::lexical(Path::new(&p.dest));
                let mut v = vec![lex.clone(), PathBuf::from(&p.dest)];
                if let (Some(parent), Some(name)) = (Path::new(&p.dest).parent(), Path::new(&p.dest).file_name()) {
                    if let Ok(real) = parent.canonicalize() {
                        v.push(real.join(name));
                    }
                }
                // A symlinked parent: the folder is its target.
                if let Some(parent) = lex.parent() {
                    if let Ok(real) = parent.canonicalize() {
                        if let Some(name) = lex.file_name() {
                            v.push(real.join(name));
                        }
                    }
                }
                v
            })
            .filter_map(|a| a.strip_prefix(root).ok().map(Path::to_path_buf))
            .collect();
        let any_existing = preps.iter().any(|p| p.existed);
        for k in &new {
            let k = k.trim_start_matches('-');
            let key = k.split('=').next().unwrap();
            let kp = Path::new(key);
            if !allowed.iter().any(|a| kp.starts_with(a) || a.starts_with(kp)) && !any_existing {
                return Err(Failure::assert(
                    "write-outside",
                    format!("{who}: {key} changed; allowed {allowed:?}"),
                ));
            }
        }
        if any_existing && preps.len() == 1 && !new.is_empty() {
            return Err(Failure::assert(
                "existing-dest-untouched",
                format!("{who}: refused {} yet changed {new:?}", preps[0].dest),
            ));
        }
        // Success must be a repository, once per destination.
        let mut winners: BTreeMap<&str, usize> = BTreeMap::new();
        for (p, o) in preps.iter().zip(outs) {
            if let Out::Ok(path) = o {
                if p.existed {
                    continue;
                }
                *winners.entry(p.dest.as_str()).or_default() += 1;
                if *path != p.dest {
                    return Err(Failure::assert(
                        "ok-path",
                        format!("{who}: asked {:?}, answered {path:?}", p.dest),
                    ));
                }
                self.repo_ok(who, root, p)?;
            }
        }
        if let Some((d, n)) = winners.iter().find(|(_, n)| **n > 1) {
            return Err(Failure::assert(
                "single-winner",
                format!("{who}: {n} Prepares into {d} all succeeded"),
            ));
        }
        // Failure must not leave a folder that blocks the retry.
        for (p, o) in preps.iter().zip(outs) {
            if p.existed {
                continue;
            }
            let name_given = Path::new(&p.dest).file_name().is_some();
            let others_ok = winners.contains_key(p.dest.as_str());
            if let Out::Err(e) = o {
                let exists = fs::symlink_metadata(&p.dest).is_ok();
                if exists && name_given && !others_ok && !e.starts_with("Repository created.") {
                    return Err(Failure::assert(
                        "half-made-folder",
                        format!("{who}: {:?} failed with {e:?} but left {}", p.action, p.dest),
                    ));
                }
            }
        }
        if preps.len() == 1 {
            if let Out::Err(e) = &outs[0] {
                if !new.is_empty() && !e.starts_with("Repository created.") {
                    return Err(Failure::assert(
                        "leftover-parents",
                        format!("{who}: {:?} failed with {e:?} but created {new:?}", preps[0].action),
                    ));
                }
            }
        }
        Ok(())
    }

    fn repo_ok(&self, who: &str, root: &Path, p: &Prep) -> Result<(), Failure> {
        let env = util::env(&root.join("home"), &root.join("ssh.sh"));
        let dest = Path::new(&p.dest);
        let (ok, top) = util::git_env(dest, &["rev-parse", "--show-toplevel"], &env);
        let same = fs::canonicalize(top.trim()).ok() == fs::canonicalize(dest).ok();
        if !ok || !same {
            return Err(Failure::assert(
                "valid-repo",
                format!("{who}: {} is not its own repository: {top}", p.dest),
            ));
        }
        let (ok, fsck) = util::git_env(dest, &["fsck", "--no-dangling"], &env);
        if !ok {
            return Err(Failure::assert("fsck", format!("{who}: {} {fsck}", p.dest)));
        }
        if p.action.is_clone() {
            let (_, origin) = util::git_env(&root.join("origin.git"), &["rev-parse", "main"], &env);
            let (ok, head) = util::git_env(dest, &["rev-parse", "HEAD"], &env);
            if !ok || head != origin || !dest.join("f").is_file() {
                return Err(Failure::assert(
                    "clone-content",
                    format!("{who}: {} head {head:?} f={}", p.dest, dest.join("f").is_file()),
                ));
            }
        }
        if matches!(p.action, Action::CreateBranch { .. } | Action::CreateDashBranch) {
            let name = branch_string(p.action.branch());
            let (_, head) = util::git_env(dest, &["symbolic-ref", "HEAD"], &env);
            let (valid, echoed) = util::git_env(dest, &["check-ref-format", "--branch", name], &env);
            if head != format!("refs/heads/{name}") || !valid || echoed.trim_end() != name || name.starts_with('-') {
                return Err(Failure::assert(
                    "created-invalid-branch",
                    format!("{who}: Create with branch {name:?} succeeded; HEAD is {head:?}, check-ref-format says {valid} {echoed:?}"),
                ));
            }
        }
        Ok(())
    }
}

impl Host for Prepare {
    type App = Sandbox;
    type Action = Action;
    type Reply = String;
    type Snap = ();

    fn open(&self, _: &HostCtx) -> Result<Sandbox, Failure> {
        let tmp = tempfile::Builder::new()
            .prefix("rp-prepare")
            .tempdir()
            .map_err(|e| Failure::assert("setup", e.to_string()))?;
        let base = tmp.path().canonicalize().unwrap();
        let home = base.join("home");
        fs::create_dir_all(&home).unwrap();
        let ssh = base.join("ssh.sh");
        util::write_ssh_stub(&ssh);
        let env = util::env(&home, &ssh);
        util::adopt(&env);
        let seed = base.join("seed");
        fs::create_dir(&seed).unwrap();
        let g = |args: &[&str]| {
            let (ok, t) = util::git_env(&seed, args, &env);
            assert!(ok, "{args:?} {t}");
        };
        g(&["init", "-q", "-b", "main"]);
        fs::write(seed.join("f"), "hello\n").unwrap();
        g(&["add", "f"]);
        g(&["-c", "user.name=T", "-c", "user.email=t@e", "commit", "-q", "-m", "one"]);
        let mut sides = Vec::new();
        for name in ["A", "B"] {
            let root = base.join(name);
            fs::create_dir(&root).unwrap();
            fs::create_dir(root.join("home")).unwrap();
            fs::copy(&ssh, root.join("ssh.sh")).unwrap();
            build_world(&root, &env, &seed);
            sides.push(root);
        }
        let b = sides.pop().unwrap();
        let a = sides.pop().unwrap();
        let mut renv = env.clone();
        renv.push(("HOME".into(), home.display().to_string()));
        let server = client::Server::start(&b.join("cwd"), &renv)
            .map_err(|e| Failure::assert("setup", e))?;
        Ok(Sandbox {
            tmp,
            env,
            local: Side { root: a, server: None },
            remote: Side { root: b, server: Some(server) },
            fresh: 0,
            parity: true,
        })
    }

    fn act(&self, app: &mut Sandbox, action: Action, ctx: &HostCtx) -> Result<String, Failure> {
        self.round(app, vec![action], ctx).map(|mut v| v.remove(0))
    }

    fn round(&self, app: &mut Sandbox, actions: Vec<Action>, ctx: &HostCtx) -> Result<Vec<String>, Failure> {
        // A Race already runs two Prepares at once, so a round that also holds a Race runs its
        // actions one after another.
        if actions.len() > 1 && actions.iter().any(|a| matches!(a, Action::Race { .. })) {
            let mut out = Vec::new();
            for a in actions {
                out.extend(self.round(app, vec![a], ctx)?);
            }
            return Ok(out);
        }
        if let [Action::Race { pair }] = actions[..] {
            app.parity = false;
            let mut last = Vec::new();
            for _ in 0..20 {
                app.fresh += 1;
                let fresh = app.fresh;
                let pair = pair.actions();
                last = self
                    .side(&app.remote, false, &pair, fresh)?
                    .0
                    .iter()
                    .map(|o| format!("{} {}", o.kind(), o.text().replace(&app.remote.root.display().to_string(), "$R")))
                    .collect();
                if std::env::var("RP_SIDES").as_deref() != Ok("remote") {
                    self.side(&app.local, true, &pair, fresh)?;
                }
            }
            return Ok(vec![last.join(" | ")]);
        }
        app.fresh += 1;
        let fresh = app.fresh;
        let (ro, rt) = self.side(&app.remote, false, &actions, fresh)?;
        let (lo, lt) = self.side(&app.local, true, &actions, fresh)?;
        if actions.len() > 1 {
            app.parity = false;
        } else if app.parity {
            let norm = |s: &str, root: &Path| s.replace(&root.display().to_string(), "$R");
            let (l, r) = (&lo[0], &ro[0]);
            if l.kind() != r.kind()
                || norm(l.text(), &app.local.root) != norm(r.text(), &app.remote.root)
            {
                return Err(Failure::mismatch(
                    "parity-outcome",
                    format!("{} {}", l.kind(), norm(l.text(), &app.local.root)),
                    format!("{} {}", r.kind(), norm(r.text(), &app.remote.root)),
                ));
            }
            let nt = |t: &BTreeMap<String, String>, root: &Path| -> BTreeMap<String, String> {
                t.iter().map(|(k, v)| (k.clone(), norm(v, root))).collect()
            };
            if nt(&lt, &app.local.root) != nt(&rt, &app.remote.root) {
                return Err(Failure::mismatch(
                    "parity-tree",
                    nt(&lt, &app.local.root),
                    nt(&rt, &app.remote.root),
                ));
            }
        }
        Ok(ro.iter().map(|o| format!("{} {}", o.kind(), o.text().replace(&app.remote.root.display().to_string(), "$R"))).collect())
    }
}

impl Test for Prepare {
    type State = ();
    type Action = Action;

    fn info(&self) -> TestInfo {
        TestInfo {
            id: "rp-prepare".into(),
            description: Some("Prepare through the Slice server and in process".into()),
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
        Hosts::new().host("sb", Prepare)
    }

    fn choices(&self, _: &World<'_, ()>) -> Vec<Choice<Action>> {
        use Dest::*;
        let mut v: Vec<(Action, u32)> = Vec::new();
        for url in [
            Url::Path, Url::File, Url::UploadPack, Url::ProxyCommand, Url::Ext, Url::SshOption,
            Url::SshPathOption, Url::Missing, Url::RelativeOrigin, Url::Space,
        ] {
            v.push((Action::CloneUrl { url }, 1));
        }
        for dest in [
            Fresh, New1, New2, Nested, DotDot, Trailing, Dash, Unicode, Empty, NonEmpty, IsRepo, AFile,
            UnderFile, Link, UnderLink, Dangling, UnderDangling, UnderRo, Newline, Root, Blank,
        ] {
            let w = if matches!(dest, New1 | New2 | Fresh) { 4 } else { 1 };
            v.push((Action::CloneDest { dest }, w));
            v.push((Action::CreateDest { dest }, w));
        }
        for dest in [Tilde, Relative, RelativeOne] {
            v.push((Action::CloneRelative { dest }, 1));
            v.push((Action::CreateRelative { dest }, 1));
        }
        v.push((Action::CloneEndsDotDot, 1));
        v.push((Action::CreateEndsDotDot, 1));
        v.push((Action::CreateDashBranch, 1));
        for pair in [
            Pair::CloneClone, Pair::CreateCreate, Pair::CloneCreate, Pair::CreateFailingClone,
            Pair::CloneFailingClone,
        ] {
            v.push((Action::Race { pair }, 1));
        }
        for branch in [
            Branch::Main, Branch::DotDot, Branch::Newline, Branch::AtBrace, Branch::Slash,
            Branch::Empty, Branch::At, Branch::Head, Branch::Unicode, Branch::Lock,
        ] {
            v.push((Action::CreateBranch { branch }, 1));
        }
        // RP_OFF=Race,CreateBranch drops the choices whose variant is named, for control runs.
        let off = std::env::var("RP_OFF").unwrap_or_default();
        v.into_iter()
            .filter(|(a, _)| {
                let json = serde_json::to_value(a).unwrap();
                let op = json["op"].as_str().unwrap_or_default().to_string();
                let on = std::env::var("RP_ON").unwrap_or_default();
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
    serve_tests(vec![Box::new(Prepare)])
}
