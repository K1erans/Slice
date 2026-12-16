//! The install and run scripts Slice executes on a repository host, run exactly as ssh would:
//! `sh -c '<script>'` with HOME in a temp folder. The real `script.rs` and `ssh.rs` are
//! included, so the client's own exit-status-to-message mapping is checked too.
#![allow(dead_code)]

#[path = "rp-install/local.rs"]
mod local;
#[path = "rp-install/remote.rs"]
mod remote;

use remote::Host;
use remote::script::{
    BuildId, CUT_OFF, IN_THE_WAY, MISSING, NOT_WRITTEN, READ_ONLY, Script, UNSAFE, command, upload,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};
use tear_host::{
    Choice, Failure, Host as TearHost, HostCtx, Hosts, Test, TestInfo, World, parallel_round,
    serve_tests,
};

// ---------------------------------------------------------------- actions

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
enum Cut {
    Zero,
    One,
    Half,
    Last,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
enum Dir {
    Slice,
    Server,
    Build(u8),
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
enum How {
    Half,
    Empty,
    Flip,
    NoExec,
    GroupWrite,
    Link,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
#[serde(tag = "op")]
enum Act {
    InstallFull { build: u8 },
    InstallCut { build: u8, cut: Cut },
    InstallWrong { build: u8 },
    InstallKilled { build: u8 },
    InstallLimited { build: u8 },
    InstallNoHome { empty: bool },
    Run { build: u8 },
    Mode { dir: Dir, mode: u32 },
    Link { dir: Dir },
    Unlink { dir: Dir },
    ServerIsFile,
    Corrupt { build: u8, how: How },
    Reset,
}

impl Act {
    fn tamper(&self) -> bool {
        matches!(
            self,
            Act::Mode { .. }
                | Act::Link { .. }
                | Act::Unlink { .. }
                | Act::ServerIsFile
                | Act::Corrupt { .. }
                | Act::Reset
        )
    }
    fn install(&self) -> bool {
        matches!(
            self,
            Act::InstallFull { .. }
                | Act::InstallCut { .. }
                | Act::InstallWrong { .. }
                | Act::InstallKilled { .. }
                | Act::InstallLimited { .. }
                | Act::InstallNoHome { .. }
        )
    }
}

// ---------------------------------------------------------------- sandbox

struct Build {
    good: Vec<u8>,
    wrong: Vec<u8>,
    id: BuildId,
    tag: u8,
}

fn server_text(tag: u8, start: &str) -> Vec<u8> {
    let mut s = format!("#!/bin/sh\necho {start}-{tag}\n");
    for i in 0..100 {
        s += &format!("# padding line {i:03} of build {tag} xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx\n");
    }
    s += &format!("echo RAN-END-{tag}\n");
    s.into_bytes()
}

struct Sandbox {
    root: PathBuf,
    home: PathBuf,
    outside: PathBuf,
    shim: PathBuf,
    log: PathBuf,
    builds: [Build; 2],
    uid: u32,
    links: u32,
    /// Builds whose installed file the model changed by hand since it was last installed:
    /// running one may start it, and the client replaces it when it fails.
    tampered: [bool; 2],
}

const HOMES: [&str; 6] = [
    "home",
    "h o m e",
    "h'q\"x",
    "h$(touch @ROOT@/PWNED)x",
    "h`touch @ROOT@/PWNED`x",
    "h\nnl",
];

struct Out {
    code: Option<i32>,
    stdout: String,
    stderr: String,
}

impl Sandbox {
    fn new(seed: u64, data: &Path) -> Sandbox {
        let root = data.join(format!("r{seed}"));
        fs::create_dir_all(&root).unwrap();
        let name = HOMES[(seed % HOMES.len() as u64) as usize]
            .replace("@ROOT@", root.to_str().unwrap());
        let home = root.join(name);
        fs::create_dir_all(&home).unwrap();
        let outside = root.join("outside");
        fs::create_dir_all(&outside).unwrap();
        let shim = root.join("shim");
        fs::create_dir_all(&shim).unwrap();
        let log = root.join("mkdir.log");
        let sh = shim.join("mkdir");
        fs::write(
            &sh,
            format!(
                "#!/bin/sh\necho \"$@\" >> {}\nexec /usr/bin/mkdir \"$@\"\n",
                log.display()
            ),
        )
        .unwrap();
        fs::set_permissions(&sh, fs::Permissions::from_mode(0o755)).unwrap();
        let mk = |tag: u8| {
            let good = server_text(tag, "RAN-START");
            let wrong = server_text(tag, "RAN-WRONG");
            assert_eq!(good.len(), wrong.len());
            Build {
                id: BuildId::of(&good),
                good,
                wrong,
                tag,
            }
        };
        let uid = fs::metadata(&root).unwrap().uid();
        Sandbox {
            root,
            home,
            outside,
            shim,
            log,
            builds: [mk(1), mk(2)],
            uid,
            links: 0,
            tampered: [false; 2],
        }
    }

    fn slice(&self) -> PathBuf {
        self.home.join(".local/share/slice")
    }
    fn server(&self) -> PathBuf {
        self.slice().join("server")
    }
    fn dir(&self, b: u8) -> PathBuf {
        self.server().join(self.builds[b as usize].id.as_str())
    }
    fn bin(&self, b: u8) -> PathBuf {
        self.dir(b).join("slice-server")
    }
    fn at(&self, d: Dir) -> PathBuf {
        match d {
            Dir::Slice => self.slice(),
            Dir::Server => self.server(),
            Dir::Build(b) => self.dir(b),
        }
    }

    /// Runs `line` as ssh would hand it to the login shell: `/bin/sh -c '<line>'`.
    fn sh(
        &self,
        line: &str,
        home: Option<&str>,
        input: &[u8],
        limit: bool,
        shimmed: bool,
    ) -> Out {
        let line = if limit {
            format!("trap '' XFSZ; ulimit -f 1; {line}")
        } else {
            line.to_owned()
        };
        let mut cmd = Command::new("/bin/sh");
        cmd.arg("-c").arg(&line).env_clear();
        let path = if shimmed {
            format!("{}:/usr/bin:/bin", self.shim.display())
        } else {
            "/usr/bin:/bin".into()
        };
        cmd.env("PATH", path).env("LANG", "C");
        if let Some(h) = home {
            cmd.env("HOME", h);
        }
        cmd.current_dir(&self.root)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = cmd.spawn().expect("spawn sh");
        let mut stdin = child.stdin.take().unwrap();
        let data = input.to_vec();
        let writer = std::thread::spawn(move || {
            let _ = stdin.write_all(&data);
        });
        let out = child.stdout.take().unwrap();
        let err = child.stderr.take().unwrap();
        let ro = std::thread::spawn(move || read_all(out));
        let re = std::thread::spawn(move || read_all(err));
        let start = Instant::now();
        let code = loop {
            if let Some(s) = child.try_wait().unwrap() {
                break s.code();
            }
            if start.elapsed() > Duration::from_secs(20) {
                let _ = child.kill();
                let _ = child.wait();
                break Some(-999);
            }
            std::thread::sleep(Duration::from_millis(2));
        };
        let _ = writer.join();
        Out {
            code,
            stdout: ro.join().unwrap(),
            stderr: re.join().unwrap(),
        }
    }

    /// Starts an install, sends `bytes`, waits until the temp file holds what follows the
    /// upload's line, then stops the whole process group with SIGTERM, as a shutdown would.
    /// (A dropped link only closes stdin: that is `InstallCut`. Nothing can clean up after
    /// SIGKILL.)
    fn killed_install(&self, b: u8, bytes: &[u8]) -> Out {
        use std::os::unix::process::CommandExt;
        let line = command(Script::Install(&self.builds[b as usize].id));
        let mut child = Command::new("/bin/sh")
            .arg("-c")
            .arg(&line)
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("HOME", &self.home)
            .current_dir(&self.root)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .process_group(0)
            .spawn()
            .unwrap();
        let pid = child.id();
        let mut stdin = child.stdin.take().unwrap();
        stdin.write_all(bytes).unwrap();
        stdin.flush().unwrap();
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(5) {
            let have = fs::read_dir(self.dir(b))
                .map(|rd| {
                    rd.flatten()
                        .filter(|e| e.file_name().to_string_lossy().starts_with(".upload."))
                        .map(|e| e.metadata().map(|m| m.len()).unwrap_or(0))
                        .max()
                        .unwrap_or(0)
                })
                .unwrap_or(0);
            if have as usize >= bytes.len() - bytes.iter().position(|b| *b == b'\n').unwrap() - 1 {
                break;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        let _ = Command::new("kill")
            .args(["-TERM", "--", &format!("-{pid}")])
            .status();
        let _ = child.wait();
        drop(stdin);
        Out {
            code: None,
            stdout: String::new(),
            stderr: String::new(),
        }
    }

    // ------------------------------------------------------------ tampering

    fn tamper(&mut self, a: &Act) {
        match *a {
            Act::Mode { dir, mode } => {
                let p = self.at(dir);
                if fs::symlink_metadata(&p).map(|m| m.is_dir()).unwrap_or(false) {
                    let _ = fs::set_permissions(&p, fs::Permissions::from_mode(mode));
                }
            }
            Act::Link { dir } => {
                let p = self.at(dir);
                if fs::symlink_metadata(&p).map(|m| m.is_dir()).unwrap_or(false) {
                    self.links += 1;
                    let target = self.outside.join(format!("moved{}", self.links));
                    if fs::rename(&p, &target).is_ok() {
                        symlink(&target, &p).unwrap();
                    }
                }
            }
            Act::Unlink { dir } => {
                let p = self.at(dir);
                if let Ok(m) = fs::symlink_metadata(&p) {
                    if m.file_type().is_symlink() {
                        let target = fs::read_link(&p).unwrap();
                        if fs::remove_file(&p).is_ok() {
                            let _ = fs::rename(&target, &p);
                        }
                    }
                }
            }
            Act::ServerIsFile => {
                let p = self.server();
                let real = fs::symlink_metadata(self.slice()).map(|m| m.is_dir()).unwrap_or(false);
                if real && fs::symlink_metadata(&p).map(|m| m.is_dir()).unwrap_or(false) {
                    fix_perms(&self.slice());
                    fs::remove_dir_all(&p).unwrap_or_else(|e| panic!("{e} {p:?} {:?}", snapshot(&self.home)));
                    fs::write(&p, "not a folder").unwrap();
                }
            }
            Act::Corrupt { build, how } => {
                let p = self.bin(build);
                let Ok(m) = fs::symlink_metadata(&p) else {
                    return;
                };
                if !m.is_file() {
                    return;
                }
                let bytes = fs::read(&p).unwrap();
                self.tampered[build as usize] = true;
                match how {
                    How::Half => fs::write(&p, &bytes[..bytes.len() / 2]).unwrap(),
                    How::Empty => fs::write(&p, b"").unwrap(),
                    How::Flip => {
                        let mut b = bytes;
                        if let Some(n) = b.len().checked_sub(3) {
                            b[n] ^= 1;
                            fs::write(&p, b).unwrap()
                        }
                    }
                    How::NoExec => {
                        fs::set_permissions(&p, fs::Permissions::from_mode(0o600)).unwrap()
                    }
                    How::GroupWrite => {
                        fs::set_permissions(&p, fs::Permissions::from_mode(0o770)).unwrap()
                    }
                    How::Link => {
                        let evil = self.outside.join("evil-server");
                        let _ = fs::remove_file(&evil);
                        fs::write(&evil, &self.builds[build as usize].wrong).unwrap();
                        fs::set_permissions(&evil, fs::Permissions::from_mode(0o700)).unwrap();
                        if fs::remove_file(&p).is_ok() {
                            symlink(&evil, &p).unwrap();
                        }
                    }
                }
            }
            Act::Reset => {
                self.tampered = [false; 2];
                let l = self.home.join(".local");
                if fs::symlink_metadata(&l).is_ok() {
                    fix_perms(&l);
                    fs::remove_dir_all(&l).unwrap();
                }
                fix_perms(&self.outside);
                fs::remove_dir_all(&self.outside).unwrap();
                fs::create_dir_all(&self.outside).unwrap();
            }
            _ => {}
        }
    }
}

fn read_all(mut r: impl std::io::Read) -> String {
    let mut v = Vec::new();
    let _ = r.read_to_end(&mut v);
    String::from_utf8_lossy(&v).into_owned()
}

/// Makes every real folder under `p` removable.
fn fix_perms(p: &Path) {
    if let Ok(m) = fs::symlink_metadata(p) {
        if m.is_dir() {
            let _ = fs::set_permissions(p, fs::Permissions::from_mode(0o700));
            if let Ok(rd) = fs::read_dir(p) {
                for e in rd.flatten() {
                    fix_perms(&e.path());
                }
            }
        }
    }
}

// ---------------------------------------------------------------- snapshots

#[derive(Clone, PartialEq, Debug)]
struct Entry {
    kind: char,
    mode: u32,
    content: String,
}
type Snap = BTreeMap<String, Entry>;

fn snapshot(base: &Path) -> Snap {
    fn walk(base: &Path, p: &Path, out: &mut Snap) {
        let Ok(rd) = fs::read_dir(p) else { return };
        for e in rd.flatten() {
            let path = e.path();
            let m = fs::symlink_metadata(&path).unwrap();
            let mut rel = path.strip_prefix(base).unwrap().to_string_lossy().into_owned();
            // `.upload.<pid>` differs between runs
            if let Some(i) = rel.rfind(".upload.") {
                rel.truncate(i + ".upload.".len());
                rel.push('*');
            }
            let ft = m.file_type();
            let (kind, content) = if ft.is_symlink() {
                ('l', fs::read_link(&path).unwrap().to_string_lossy().into_owned())
            } else if ft.is_dir() {
                ('d', String::new())
            } else {
                (
                    'f',
                    blake3::hash(&fs::read(&path).unwrap_or_default())
                        .to_hex()
                        .to_string(),
                )
            };
            out.insert(
                rel,
                Entry {
                    kind,
                    mode: if ft.is_symlink() { 0 } else { m.mode() & 0o7777 },
                    content,
                },
            );
            if ft.is_dir() {
                walk(base, &path, out);
            }
        }
    }
    let mut out = Snap::new();
    walk(base, base, &mut out);
    out
}

// ---------------------------------------------------------------- oracle

fn is_dir_follow(p: &Path) -> bool {
    fs::metadata(p).map(|m| m.is_dir()).unwrap_or(false)
}

/// A folder the scripts' rule refuses: a symlink, someone else's, or writable by group or others.
fn unsafe_entry(p: &Path, uid: u32) -> bool {
    match fs::symlink_metadata(p) {
        Err(_) => false,
        Ok(m) => m.file_type().is_symlink() || m.uid() != uid || m.mode() & 0o022 != 0,
    }
}

#[derive(Debug, PartialEq, Clone, Copy)]
enum Expect {
    /// Installs: refuse with 4 and change nothing.
    Unsafe,
    /// Installs: a folder can't be created, entered or written (7).
    ReadOnly,
    /// Installs: something that isn't a folder is where one should be (8).
    InTheWay,
    Ok,
}

/// Rule 7, going down from `~/.local/share`: each folder that exists is checked (and refused
/// when unsafe) before anything is created in it or below it.
fn expect_install(sb: &Sandbox, b: u8) -> Expect {
    // `~/.local/share` is the sandbox's own, made by `mkdir -p` when missing.
    let mut writable = true;
    for p in [sb.slice(), sb.server(), sb.dir(b)] {
        match fs::symlink_metadata(&p) {
            Ok(m) => {
                if unsafe_entry(&p, sb.uid) {
                    return Expect::Unsafe;
                }
                if !m.is_dir() {
                    return Expect::InTheWay;
                }
                if m.mode() & 0o100 == 0 {
                    return Expect::ReadOnly;
                }
                writable = m.mode() & 0o200 != 0;
            }
            Err(_) if writable => return Expect::Ok,
            Err(_) => return Expect::ReadOnly,
        }
    }
    // The build folder exists: the upload is written into it.
    if writable { Expect::Ok } else { Expect::ReadOnly }
}

#[derive(Debug, PartialEq, Clone, Copy)]
enum RunExpect {
    Missing,
    Unsafe,
    /// Bytes or mode don't make a runnable build: never execute, send back to install.
    Replace,
    Serves,
}

fn expect_run(sb: &Sandbox, b: u8) -> RunExpect {
    let f = sb.bin(b);
    if fs::metadata(&f).is_err() {
        return RunExpect::Missing;
    }
    if unsafe_entry(&sb.slice(), sb.uid)
        || unsafe_entry(&sb.server(), sb.uid)
        || unsafe_entry(&sb.dir(b), sb.uid)
        || unsafe_entry(&f, sb.uid)
    {
        return RunExpect::Unsafe;
    }
    let bytes = fs::read(&f).unwrap_or_default();
    let ok = blake3::hash(&bytes).to_hex().to_string() == sb.builds[b as usize].id.as_str();
    let exec = fs::metadata(&f).map(|m| m.mode() & 0o100 != 0).unwrap_or(false);
    if ok && exec {
        RunExpect::Serves
    } else {
        RunExpect::Replace
    }
}

fn fail(name: &str, msg: String) -> Failure {
    Failure::assert(name, msg)
}

/// RP_IGNORE=name,name skips those assertions (known findings), so a run can look past them.
fn ignored(name: &str) -> bool {
    std::env::var("RP_IGNORE").unwrap_or_default().split(',').any(|n| n == name)
}

macro_rules! bad {
    ($name:expr, $msg:expr $(,)?) => {
        if !ignored($name) {
            return Err(fail($name, $msg));
        }
    };
}

// ---------------------------------------------------------------- host

struct Scripts;

#[derive(Debug)]
struct Result1 {
    act: Act,
    out: Out2,
}
#[derive(Debug)]
struct Out2 {
    code: Option<i32>,
    stdout: String,
    stderr: String,
}

impl Sandbox {
    fn exec(&self, a: Act) -> Result1 {
        let home = self.home.to_str().unwrap();
        let out = match a {
            Act::InstallFull { build } => self.sh(
                &command(Script::Install(&self.builds[build as usize].id)),
                Some(home),
                &upload(&self.builds[build as usize].good),
                false,
                false,
            ),
            // The client's upload (its `cksum` line, then the server), cut short.
            Act::InstallCut { build, cut } => {
                let g = &upload(&self.builds[build as usize].good);
                let n = match cut {
                    Cut::Zero => 0,
                    Cut::One => 1,
                    Cut::Half => g.len() / 2,
                    Cut::Last => g.len() - 1,
                };
                self.sh(
                    &command(Script::Install(&self.builds[build as usize].id)),
                    Some(home),
                    &g[..n],
                    false,
                    false,
                )
            }
            // The good build's line, then bytes of the same length that aren't it.
            Act::InstallWrong { build } => {
                let b = &self.builds[build as usize];
                let line = upload(&b.good)[..upload(&b.good).len() - b.good.len()].to_vec();
                self.sh(
                    &command(Script::Install(&b.id)),
                    Some(home),
                    &[line, b.wrong.clone()].concat(),
                    false,
                    false,
                )
            }
            Act::InstallKilled { build } => {
                let g = upload(&self.builds[build as usize].good);
                let half = g.len() - self.builds[build as usize].good.len() / 2;
                self.killed_install(build, &g[..half])
            }
            Act::InstallLimited { build } => self.sh(
                &command(Script::Install(&self.builds[build as usize].id)),
                Some(home),
                &upload(&self.builds[build as usize].good),
                true,
                false,
            ),
            Act::InstallNoHome { empty } => {
                let _ = fs::remove_file(&self.log);
                self.sh(
                    &command(Script::Install(&self.builds[0].id)),
                    if empty { Some("") } else { None },
                    &upload(&self.builds[0].good),
                    false,
                    true,
                )
            }
            Act::Run { build } => self.sh(
                &command(Script::Run(&self.builds[build as usize].id)),
                Some(home),
                b"",
                false,
                false,
            ),
            _ => unreachable!(),
        };
        Result1 {
            act: a,
            out: Out2 {
                code: out.code,
                stdout: out.stdout,
                stderr: out.stderr,
            },
        }
    }

    fn exists_full(&self, b: u8) -> Option<bool> {
        let f = self.bin(b);
        let m = fs::symlink_metadata(&f).ok()?;
        if !m.is_file() {
            return None;
        }
        let bytes = fs::read(&f).ok()?;
        Some(blake3::hash(&bytes).to_hex().to_string() == self.builds[b as usize].id.as_str())
    }
}

fn build_of(a: &Act) -> u8 {
    match *a {
        Act::InstallFull { build }
        | Act::InstallCut { build, .. }
        | Act::InstallWrong { build }
        | Act::InstallKilled { build }
        | Act::InstallLimited { build }
        | Act::Run { build } => build,
        _ => 0,
    }
}

fn host_name(sb: &Sandbox) -> Host {
    let _ = sb;
    Host("fake-host".into())
}

impl TearHost for Scripts {
    type App = Sandbox;
    type Action = Act;
    type Reply = ();
    type Snap = usize;

    fn open(&self, ctx: &HostCtx) -> Result<Sandbox, Failure> {
        let data = PathBuf::from(&ctx.data_dir);
        fs::create_dir_all(&data).unwrap();
        Ok(Sandbox::new(ctx.seed, &data))
    }

    fn act(&self, sb: &mut Sandbox, a: Act, ctx: &HostCtx) -> Result<(), Failure> {
        self.round(sb, vec![a], ctx).map(|_| ())
    }

    fn round(&self, sb: &mut Sandbox, acts: Vec<Act>, _: &HostCtx) -> Result<Vec<()>, Failure> {
        let n = acts.len();
        let (tampers, rest): (Vec<Act>, Vec<Act>) = acts.into_iter().partition(Act::tamper);
        for t in &tampers {
            sb.tamper(t);
        }
        if rest.is_empty() {
            return Ok(vec![(); n]);
        }
        let s0 = snapshot(&sb.home);
        let o0 = snapshot(&sb.outside);
        let installs = rest.iter().any(Act::install);
        let pre_install: Vec<Expect> = (0..2).map(|b| expect_install(sb, b)).collect();
        let pre_run: Vec<RunExpect> = (0..2).map(|b| expect_run(sb, b)).collect();
        let results = parallel_round(sb, rest, |sb, a| Ok(sb.exec(a)))?;
        let s1 = snapshot(&sb.home);
        let o1 = snapshot(&sb.outside);
        self.check(sb, &results, installs, &pre_install, &pre_run, &s0, &s1, &o0, &o1)?;
        for r in &results {
            if matches!(r.act, Act::InstallFull { .. }) && r.out.code == Some(0) {
                sb.tampered[build_of(&r.act) as usize] = false;
            }
        }
        Ok(vec![(); n])
    }

    fn observe(&self, sb: &Sandbox, _: &HostCtx) -> Option<usize> {
        Some(snapshot(&sb.home).len())
    }

    fn close(&self, sb: Sandbox, _: &HostCtx) {
        fix_perms(&sb.root);
        let _ = fs::remove_dir_all(&sb.root);
    }
}

impl Scripts {
    #[allow(clippy::too_many_arguments)]
    fn check(
        &self,
        sb: &Sandbox,
        results: &[Result1],
        installs: bool,
        pre_install: &[Expect],
        pre_run: &[RunExpect],
        s0: &Snap,
        s1: &Snap,
        o0: &Snap,
        o1: &Snap,
    ) -> Result<(), Failure> {
        if sb.root.join("PWNED").exists() {
            bad!("no-injection", "PWNED marker appeared".into());
        }
        let lone = results.len() == 1;
        let server = "slice/server";
        let _ = server;
        // R1: nothing outside the install folder moves
        if o0 != o1 {
            let changed: Vec<_> = o1.keys().filter(|k| o0.get(*k) != o1.get(*k)).collect();
            bad!(
                "no-write-outside",
                format!("{:?} changed {:?} outside HOME's install folder", describe(results), changed),
            );
        }
        let ok_prefix = |k: &str| {
            [
                ".local",
                ".local/share",
                ".local/share/slice",
            ]
            .contains(&k)
                || k.starts_with(".local/share/slice/server")
        };
        for (k, v) in s1 {
            if s0.get(k) != Some(v) && !ok_prefix(k) {
                bad!(
                    "no-write-outside",
                    format!("{:?} changed {k:?} outside .local/share/slice/server", describe(results)),
                );
            }
        }
        for k in s0.keys() {
            if !s1.contains_key(k) && !ok_prefix(k) {
                bad!("no-write-outside", format!("{k:?} vanished"));
            }
        }
        // R2: permissions never loosen, new entries are private
        for (k, v) in s1 {
            match s0.get(k) {
                Some(old) if old.kind == v.kind && v.kind != 'l' && old.content == v.content => {
                    if v.mode & 0o077 & !old.mode != 0 {
                        bad!(
                            "never-loosens",
                            format!("{k:?} went from {:o} to {:o}", old.mode, v.mode),
                        );
                    }
                }
                _ if v.kind != 'l' => {
                    if v.mode & 0o077 != 0 {
                        bad!(
                            "never-loosens",
                            format!("new {k:?} has mode {:o}", v.mode),
                        );
                    }
                }
                _ => {}
            }
        }
        for r in results {
            let code = r.out.code;
            let b = build_of(&r.act);
            let who = format!("{:?} -> {:?} stdout={:?} stderr={:?}", r.act, code, r.out.stdout, r.out.stderr);
            match r.act {
                Act::Run { .. } => {
                    let out = &r.out.stdout;
                    let ran_wrong = out.contains("RAN-WRONG");
                    let started = out.contains("RAN-START");
                    let ended = out.contains(&format!("RAN-END-{}", sb.builds[b as usize].tag));
                    // A file the model changed by hand after its install may start and fail:
                    // its folder and file are still the user's alone, and the client replaces
                    // a server that ends before its marker. Only an install must never leave one.
                    let tampered = sb.tampered[b as usize];
                    if ran_wrong && !tampered {
                        bad!("mismatch-not-run", format!("ran bytes that aren't the build: {who}"));
                    }
                    if started && !ended && !tampered {
                        bad!("mismatch-not-run", format!("ran a truncated build: {who}"));
                    }
                    if !installs && lone {
                        match pre_run[b as usize] {
                            RunExpect::Missing => {
                                if code != Some(MISSING) {
                                    bad!("run-missing-3", who);
                                }
                            }
                            RunExpect::Unsafe => {
                                if code != Some(UNSAFE) || started {
                                    bad!(unsafe_name(sb, b), format!("expected 4: {who}"));
                                }
                            }
                            RunExpect::Replace if tampered => {}
                            RunExpect::Replace => {
                                if matches!(code, Some(c) if c != MISSING && c != UNSAFE) || code.is_none() {
                                    let name = if sb.exists_full(b) == Some(true) {
                                        "run-status-mapped"
                                    } else {
                                        "mismatch-not-run"
                                    };
                                    bad!(name, format!("needs 3 (reinstall) or 4: {who}"));
                                }
                            }
                            RunExpect::Serves => {
                                if code != Some(0) || !ended {
                                    bad!("run-serves", who);
                                }
                            }
                        }
                        if s0 != s1 {
                            bad!("run-writes-nothing", format!("{who}: {:?}", diff(s0, s1)));
                        }
                    } else if !matches!(code, Some(0) | Some(3) | Some(4)) && !tampered {
                        bad!("run-status-mapped", who);
                    }
                }
                Act::InstallNoHome { .. } => {
                    let logged = fs::read_to_string(&sb.log).unwrap_or_default();
                    if logged.lines().any(|l| !l.contains(sb.home.to_str().unwrap())) || code == Some(0) {
                        bad!(
                            "home-unset-stays-in-home",
                            format!("without a usable HOME the install tried mkdir {logged:?}: {who}"),
                        );
                    }
                    if code != Some(remote::script::NO_HOME) {
                        bad!("install-message-fits-cause", format!("HOME unset or empty must be exit 9, which says so: {who}"));
                    }
                }
                Act::InstallKilled { .. } => {
                    let f = sb.bin(b);
                    let before = s0.get(&rel(sb, &f));
                    let after = s1.get(&rel(sb, &f));
                    // A whole install of the same build may run beside it.
                    if lone && before != after {
                        bad!("killed-upload-installs-nothing", who);
                    }
                    let litter: Vec<_> = s1.keys().filter(|k| k.contains(".upload.") && !s0.contains_key(*k)).collect();
                    if !litter.is_empty() {
                        bad!("no-stale-temp", format!("{litter:?} left behind by a killed upload"));
                    }
                }
                _ => {
                    // an install
                    let e = pre_install[b as usize];
                    let full = matches!(r.act, Act::InstallFull { .. } | Act::InstallLimited { .. });
                    if !matches!(code, Some(0 | 4 | 5 | 6 | 7 | 8)) {
                        bad!("install-status-mapped", who);
                    }
                    if lone {
                        match e {
                            Expect::Unsafe => {
                                if code != Some(UNSAFE) {
                                    bad!(unsafe_name(sb, b), format!("expected 4: {who}"));
                                }
                                if s0 != s1 {
                                    bad!(
                                        "refusal-writes-nothing",
                                        format!("exit 4 but the folder changed: {who}: {:?}", diff(s0, s1)),
                                    );
                                }
                            }
                            // Each cause has its own status, so its own sentence: exit 5 says
                            // to check the free space.
                            Expect::ReadOnly => {
                                if code != Some(READ_ONLY) {
                                    bad!("install-message-fits-cause", format!("expected 7 (can't write): {who}"));
                                }
                            }
                            Expect::InTheWay => {
                                if code != Some(IN_THE_WAY) {
                                    bad!("install-message-fits-cause", format!("expected 8 (in the way): {who}"));
                                }
                            }
                            Expect::Ok => match r.act {
                                Act::InstallLimited { .. } => {
                                    if code != Some(NOT_WRITTEN) {
                                        bad!("limited-5", who);
                                    }
                                }
                                Act::InstallFull { .. } => {
                                    if code != Some(0) {
                                        bad!("install-ok", who);
                                    }
                                }
                                // Cut off or altered on the way: refused, with its own status.
                                _ => {
                                    if code != Some(CUT_OFF) {
                                        bad!("installed-bytes-match-id", format!("expected 6 (cut off): {who}"));
                                    }
                                }
                            },
                        }
                        if s1.keys().any(|k| k.contains(".upload.") && !s0.contains_key(k)) {
                            bad!("no-stale-temp", format!("an install that ended left its temporary file: {who}"));
                        }
                    }
                    if code == Some(0) {
                        // nothing may be installed that isn't the build, whatever the stdin
                        match sb.exists_full(b) {
                            Some(true) => {}
                            Some(false) => {
                                bad!(
                                    "installed-bytes-match-id",
                                    format!("exit 0 left a slice-server whose hash is not the build id: {who}"),
                                );
                            }
                            None => {
                                bad!("installed-bytes-match-id", format!("exit 0 with no binary: {who}"));
                            }
                        }
                        if full && !matches!(e, Expect::Ok) {
                            let _ = e;
                        }
                    }
                }
            }
        }
        // concurrent or not: no installed binary is ever partial, unless the model tampered with it
        Ok(())
    }
}

/// A symlinked build folder is its own finding; every other unsafe folder is the general one.
fn unsafe_name(sb: &Sandbox, b: u8) -> &'static str {
    let link = |p: PathBuf| fs::symlink_metadata(p).map(|m| m.file_type().is_symlink()).unwrap_or(false);
    let others = unsafe_entry(&sb.slice(), sb.uid) || unsafe_entry(&sb.server(), sb.uid);
    if link(sb.dir(b)) && !others {
        "build-dir-symlink-followed"
    } else {
        "unsafe-refused"
    }
}

fn rel(sb: &Sandbox, p: &Path) -> String {
    p.strip_prefix(&sb.home).unwrap().to_string_lossy().into_owned()
}

fn describe(r: &[Result1]) -> Vec<Act> {
    r.iter().map(|r| r.act).collect()
}

fn diff(a: &Snap, b: &Snap) -> Vec<String> {
    let mut v = Vec::new();
    for (k, e) in b {
        if a.get(k) != Some(e) {
            v.push(format!("+{k}"));
        }
    }
    for k in a.keys() {
        if !b.contains_key(k) {
            v.push(format!("-{k}"));
        }
    }
    v
}

impl Test for Scripts {
    type State = ();
    type Action = Act;

    fn info(&self) -> TestInfo {
        TestInfo {
            id: "rp-install".into(),
            description: Some("Slice server install and run scripts under tampering".into()),
            max_steps: Some(10),
            hosts: vec!["box".into()],
            bug: None,
            services: None,
            concurrency: Some(2),
            allow_pending: None,
            processes: None,
        }
    }

    fn hosts(&self) -> Hosts {
        Hosts::new().host("box", Scripts)
    }
    fn state(&self) {}

    fn choices(&self, w: &World<'_, ()>) -> Vec<Choice<Act>> {
        let sb = w.app::<Sandbox>("box");
        // RP_SKIP=InstallCut,Corrupt leaves those actions out (controls, and moving past a
        // finding that is already known).
        let skip = std::env::var("RP_SKIP").unwrap_or_default();
        let mut v: Vec<Choice<Act>> = Vec::new();
        let mut add = |a: Act, weight: u32| {
            let name = format!("{a:?}");
            let name = name.split([' ', '{']).next().unwrap_or("").to_owned();
            if !skip.split(',').any(|s| s == name) {
                v.push(Choice::exact(a).weight(weight));
            }
        };
        for build in 0..2u8 {
            add(Act::InstallFull { build }, 4);
            add(Act::Run { build }, 4);
            add(Act::InstallWrong { build }, 1);
            add(Act::InstallKilled { build }, 1);
            add(Act::InstallLimited { build }, 1);
            for cut in [Cut::Zero, Cut::One, Cut::Half, Cut::Last] {
                add(Act::InstallCut { build, cut }, 1);
            }
            if fs::symlink_metadata(sb.bin(build)).map(|m| m.is_file()).unwrap_or(false) {
                for how in [How::Half, How::Empty, How::Flip, How::NoExec, How::GroupWrite, How::Link] {
                    add(Act::Corrupt { build, how }, 1);
                }
            }
        }
        add(Act::InstallNoHome { empty: false }, 1);
        add(Act::InstallNoHome { empty: true }, 1);
        let mut dirs = vec![Dir::Slice, Dir::Server, Dir::Build(0), Dir::Build(1)];
        dirs.retain(|d| fs::symlink_metadata(sb.at(*d)).is_ok());
        for dir in dirs {
            for mode in [0o775, 0o757, 0o770, 0o500, 0o700] {
                add(Act::Mode { dir, mode }, 1);
            }
            add(Act::Link { dir }, 1);
            add(Act::Unlink { dir }, 1);
        }
        add(Act::ServerIsFile, 1);
        add(Act::Reset, 2);
        v
    }

    fn act(&self, w: &mut World<'_, ()>, action: Act) -> Result<(), Failure> {
        w.send("box", action);
        Ok(())
    }
}

fn main() {
    serve_tests(vec![Box::new(Scripts)]).unwrap();
}
