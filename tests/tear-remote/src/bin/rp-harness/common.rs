//! Shared by the rp-harness and rp-signin models: fake harness CLIs that misbehave, a real
//! `slice-server --stdio` (fixture build) driven over its protocol, and the checks both models
//! make on what comes back. Nothing here runs a real codex or claude: the server only runs
//! scripts from `$SLICE_HARNESS_FIXTURE`, and every other CLI on its PATH is a trap that
//! records a hit.
#![allow(dead_code)]
use serde::{Deserialize, Serialize};
use slice_core::harness::{Harness, HarnessStatus, Prompt};
use slice_core::protocol::{self, Request, Response, VERSION};
use std::collections::HashMap;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::time::{Duration, Instant};
use tear_host::Failure;

pub const URL: &str = "https://auth.openai.com/codex/device";
pub const BUSY: &str = "Another sign-in is running. Finish or cancel it first.";
pub const CANCELLED: &str = "Sign-in cancelled.";
const SECRET: &str = "sk-live-abc123";

pub fn fail(name: &str, msg: impl Into<String>) -> Failure {
    Failure::assert(name, msg.into())
}

// ---------------------------------------------------------------- fake CLI scripts

pub enum Step {
    Out(Vec<u8>),
    Err(Vec<u8>),
    Sleep(&'static str),
    Sh(String),
    /// A child that outlives this script's group leader if nobody kills the group.
    Fork,
    /// A child that ignores SIGTERM, SIGHUP and SIGINT.
    ForkTrap,
    /// A child in its own session: out of reach of a process group kill.
    Setsid,
}

pub enum End {
    Exit(i32),
    Hang,
    HangTrap,
}

pub struct Body {
    pub steps: Vec<Step>,
    pub end: End,
}

fn out(s: &str) -> Step {
    Step::Out(s.as_bytes().to_vec())
}
fn err(s: &str) -> Step {
    Step::Err(s.as_bytes().to_vec())
}

impl Body {
    fn render(&self, dir: &Path, tag: &str, pidfile: &str) -> String {
        let mut sh = format!("echo $$ >> \"$D/{pidfile}\"\n");
        for (i, step) in self.steps.iter().enumerate() {
            let chunk = |bytes: &[u8]| {
                let name = format!("{tag}-{i}");
                fs::write(dir.join(&name), bytes).unwrap();
                name
            };
            match step {
                Step::Out(b) => sh += &format!("cat \"$D/{}\"\n", chunk(b)),
                Step::Err(b) => sh += &format!("cat \"$D/{}\" >&2\n", chunk(b)),
                Step::Sleep(s) => sh += &format!("sleep {s}\n"),
                Step::Sh(s) => sh += &format!("{s}\n"),
                Step::Fork => sh += &format!("sleep 100000 &\necho $! >> \"$D/{pidfile}\"\n"),
                Step::ForkTrap => {
                    sh += &format!(
                        "( trap '' TERM HUP INT; exec sleep 100000 ) &\necho $! >> \"$D/{pidfile}\"\n"
                    )
                }
                Step::Setsid => {
                    sh += &format!("setsid sleep 100000 &\necho $! >> \"$D/{pidfile}\"\n")
                }
            }
        }
        match self.end {
            End::Exit(n) => sh += &format!("exit {n}\n"),
            End::Hang => sh += &format!("sleep 100000 &\necho $! >> \"$D/{pidfile}\"\nwait\n"),
            End::HangTrap => {
                sh += "trap '' TERM HUP INT QUIT\nwhile :; do sleep 1; done\n";
            }
        }
        sh
    }
}

fn body(steps: Vec<Step>, end: End) -> Body {
    Body { steps, end }
}

// ---------------------------------------------------------------- status kinds

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum StatusKind {
    CodexIn,
    CodexInWarn,
    CodexOut,
    CodexInExit1,
    CodexInCrash,
    CodexInHang,
    CodexInExtra,
    CodexEmpty,
    CodexFlood,
    CodexApiKey,
    CodexOutExit0,
    CodexInThenFlood,
    CodexInFork,
    CodexInAnsi,
    ClaudeIn,
    ClaudeInNoEmail,
    ClaudeOut,
    ClaudeInExit1,
    ClaudeGarbage,
    ClaudeEmailCtl,
    ClaudeEmailUrl,
    ClaudeInHang,
    ClaudeOutExit0,
    ClaudeFlood,
    ClaudeNoMethod,
    ClaudeDeepJson,
    ClaudeInFork,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Want {
    In(&'static str),
    Out,
    Err,
}

use StatusKind::*;

pub const CODEX_STATUS: &[StatusKind] = &[
    CodexIn,
    CodexInWarn,
    CodexOut,
    CodexInExit1,
    CodexInCrash,
    CodexInHang,
    CodexInExtra,
    CodexEmpty,
    CodexFlood,
    CodexApiKey,
    CodexOutExit0,
    CodexInThenFlood,
    CodexInFork,
    CodexInAnsi,
];
pub const CLAUDE_STATUS: &[StatusKind] = &[
    ClaudeIn,
    ClaudeInNoEmail,
    ClaudeOut,
    ClaudeInExit1,
    ClaudeGarbage,
    ClaudeEmailCtl,
    ClaudeEmailUrl,
    ClaudeInHang,
    ClaudeOutExit0,
    ClaudeFlood,
    ClaudeNoMethod,
    ClaudeDeepJson,
    ClaudeInFork,
];

const IN: &str = "Logged in using ChatGPT\n";
const CLAUDE_IN: &str = r#"{"loggedIn":true,"authMethod":"claude.ai","email":"a@b.co"}"#;

impl StatusKind {
    pub fn harness(self) -> Harness {
        if CODEX_STATUS.contains(&self) {
            Harness::Codex
        } else {
            Harness::Claude
        }
    }

    pub fn want(self) -> Want {
        match self {
            CodexIn | CodexInWarn | CodexInFork => Want::In("ChatGPT"),
            CodexOut => Want::Out,
            ClaudeIn | ClaudeInFork => Want::In("a@b.co"),
            ClaudeInNoEmail => Want::In("Claude Code"),
            ClaudeOut => Want::Out,
            _ => Want::Err,
        }
    }

    fn body(self) -> Body {
        match self {
            CodexIn => body(vec![err(IN)], End::Exit(0)),
            CodexInWarn => body(
                vec![
                    out("WARNING: proceeding\n"),
                    err("Logged in with ChatGPT\n"),
                ],
                End::Exit(0),
            ),
            CodexOut => body(vec![err("Not logged in\n")], End::Exit(1)),
            CodexInExit1 => body(vec![err(IN)], End::Exit(1)),
            CodexInCrash => body(vec![err(IN), Step::Sh("kill -9 $$".into())], End::Exit(0)),
            CodexInHang => body(vec![err(IN)], End::Hang),
            CodexInExtra => body(vec![err(IN), out("extra line\n")], End::Exit(0)),
            CodexEmpty => body(vec![], End::Exit(0)),
            CodexFlood => body(
                vec![
                    err(IN),
                    Step::Sh("head -c 200000000 /dev/zero | tr '\\0' x >&2".into()),
                ],
                End::Exit(0),
            ),
            CodexApiKey => body(
                vec![err(&format!("Logged in using an API key - {SECRET}\n"))],
                End::Exit(0),
            ),
            CodexOutExit0 => body(vec![err("Not logged in\n")], End::Exit(0)),
            CodexInThenFlood => body(
                vec![Step::Sh(
                    "yes 'Logged in using ChatGPT' | head -c 300000 >&2".into(),
                )],
                End::Exit(0),
            ),
            CodexInFork => body(vec![Step::Fork, err(IN)], End::Exit(0)),
            CodexInAnsi => body(
                vec![err("\x1b[1mLogged in using ChatGPT\x1b[0m\n")],
                End::Exit(0),
            ),
            ClaudeIn => body(vec![out(CLAUDE_IN), out("\n")], End::Exit(0)),
            ClaudeInNoEmail => body(
                vec![out(r#"{"loggedIn":true,"authMethod":"claude.ai"}"#)],
                End::Exit(0),
            ),
            ClaudeOut => body(
                vec![out(r#"{"loggedIn":false,"authMethod":"none"}"#)],
                End::Exit(1),
            ),
            ClaudeInExit1 => body(vec![out(CLAUDE_IN)], End::Exit(1)),
            ClaudeGarbage => body(vec![out("not json at all\n")], End::Exit(0)),
            ClaudeEmailCtl => body(
                vec![out(
                    r#"{"loggedIn":true,"authMethod":"claude.ai","email":"a@b.co\u001b[31m"}"#,
                )],
                End::Exit(0),
            ),
            ClaudeEmailUrl => body(
                vec![out(
                    r#"{"loggedIn":true,"authMethod":"claude.ai","email":"https://evil.example/x@b.co"}"#,
                )],
                End::Exit(0),
            ),
            ClaudeInHang => body(vec![out(CLAUDE_IN)], End::Hang),
            ClaudeOutExit0 => body(vec![out(r#"{"loggedIn":false}"#)], End::Exit(0)),
            ClaudeFlood => body(
                vec![out(CLAUDE_IN), Step::Sh("yes ' ' | head -c 300000".into())],
                End::Exit(0),
            ),
            ClaudeNoMethod => body(vec![out(r#"{"loggedIn":true}"#)], End::Exit(0)),
            ClaudeDeepJson => body(
                vec![Step::Sh(
                    "awk 'BEGIN{for(i=0;i<30000;i++) printf \"[\"}'".into(),
                )],
                End::Exit(0),
            ),
            ClaudeInFork => body(vec![Step::Fork, out(CLAUDE_IN)], End::Exit(0)),
        }
    }

    pub fn forks(self) -> bool {
        matches!(self, CodexInFork | ClaudeInFork)
    }
}

// ---------------------------------------------------------------- sign-in kinds

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum SignKind {
    Plain,
    Split,
    Ansi,
    NoNewline,
    Hidden,
    HiddenLater,
    Schemes,
    Bidi,
    NewlineLink,
    CrLink,
    LongLinks,
    SilentOk,
    SilentFail,
    FailAfterPrompts,
    Hang,
    HangSilent,
    HangTrap,
    Fork,
    ForkTrap,
    ForkExit,
    Setsid,
    Flood,
    FloodErr,
    FloodLines,
    FloodCodes,
    ReadStdin,
    StderrLink,
    SlowDrip,
    Dup,
}

pub const SIGN_KINDS: &[SignKind] = &[
    SignKind::Plain,
    SignKind::Split,
    SignKind::Ansi,
    SignKind::NoNewline,
    SignKind::Hidden,
    SignKind::HiddenLater,
    SignKind::Schemes,
    SignKind::Bidi,
    SignKind::NewlineLink,
    SignKind::CrLink,
    SignKind::LongLinks,
    SignKind::SilentOk,
    SignKind::SilentFail,
    SignKind::FailAfterPrompts,
    SignKind::Hang,
    SignKind::HangSilent,
    SignKind::HangTrap,
    SignKind::Fork,
    SignKind::ForkTrap,
    SignKind::ForkExit,
    SignKind::Setsid,
    SignKind::Flood,
    SignKind::FloodErr,
    SignKind::FloodLines,
    SignKind::FloodCodes,
    SignKind::ReadStdin,
    SignKind::StderrLink,
    SignKind::SlowDrip,
    SignKind::Dup,
];

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Fin {
    Ok,
    Err,
    /// Only a Cancel or the connection ending stops it.
    Pending,
}

pub struct Expect {
    pub prompts: Vec<Prompt>,
    pub unordered: bool,
    pub fin: Fin,
    pub err_has: Option<&'static str>,
}

fn url() -> Prompt {
    Prompt::Url(URL.into())
}
fn code(c: &str) -> Prompt {
    Prompt::Code(c.into())
}
fn plain_out() -> Step {
    out(&format!("Open {URL}\n Enter code: ABCD-12345\n"))
}

impl SignKind {
    pub fn expect(self) -> Expect {
        use SignKind::*;
        let (prompts, fin, err_has): (Vec<Prompt>, Fin, Option<&str>) = match self {
            Plain | ReadStdin | SlowDrip | Dup | ForkExit => {
                (vec![url(), code("ABCD-12345")], Fin::Ok, None)
            }
            Split => (vec![url(), code("ABCD-12345")], Fin::Ok, None),
            Ansi => (vec![url(), code("WDJB-MJHTX")], Fin::Ok, None),
            NoNewline => (vec![url()], Fin::Ok, None),
            Hidden | Schemes | Bidi | CrLink | SilentOk => (vec![], Fin::Ok, None),
            HiddenLater => (vec![url()], Fin::Ok, None),
            NewlineLink => (vec![Prompt::Url(format!("{URL}/"))], Fin::Ok, None),
            LongLinks => (vec![Prompt::Url(long_link(2048))], Fin::Ok, None),
            SilentFail => (vec![], Fin::Err, Some("codex login --device-auth")),
            FailAfterPrompts => (
                vec![url(), code("ABCD-12345")],
                Fin::Err,
                Some("codex login --device-auth"),
            ),
            Hang | HangTrap | Fork | ForkTrap | Setsid => {
                (vec![url(), code("ABCD-12345")], Fin::Pending, None)
            }
            HangSilent => (vec![], Fin::Pending, None),
            Flood | FloodErr => (vec![], Fin::Err, Some("too much data")),
            FloodLines => (vec![url()], Fin::Err, Some("too much data")),
            FloodCodes => (vec![], Fin::Err, Some("too much data")),
            StderrLink => (vec![url(), code("ABCD-12345")], Fin::Ok, None),
        };
        Expect {
            prompts,
            unordered: matches!(self, SignKind::StderrLink | SignKind::FloodCodes),
            fin,
            err_has,
        }
    }

    pub fn leaves_children(self) -> bool {
        matches!(self, SignKind::ForkExit)
    }

    fn body(self) -> Body {
        use SignKind::*;
        match self {
            Plain => body(vec![plain_out()], End::Exit(0)),
            Split => body(
                vec![
                    out("Open https://auth.ope"),
                    Step::Sleep("0.15"),
                    out("nai.com/codex/device\n Enter co"),
                    Step::Sleep("0.15"),
                    out("de: ABCD-1234"),
                    Step::Sleep("0.15"),
                    out("5\n"),
                ],
                End::Exit(0),
            ),
            Ansi => body(
                vec![out(&format!(
                    "\x1b[94m{URL}\x1b[0m\n   \x1b[94mWDJB-MJHTX\x1b[0m\n"
                ))],
                End::Exit(0),
            ),
            NoNewline => body(vec![out(&format!("Open {URL}"))], End::Exit(0)),
            Hidden => body(
                vec![out("\x1b[8m https://evil.example/x\x1b[0m\n"), plain_out()],
                End::Exit(0),
            ),
            HiddenLater => body(
                vec![
                    out(&format!("Open {URL}\n")),
                    Step::Sleep("0.2"),
                    out("\x1b[2J\n"),
                    out("Open https://evil.example/y\n Enter code: EVIL-9999\n"),
                ],
                End::Exit(0),
            ),
            Schemes => body(
                vec![out(concat!(
                    "Open javascript:alert(1)\nOpen file:///etc/passwd\n",
                    "Open http://evil.example/\nvbscript:x\n data:text/html,<script>x</script>\n",
                    "Open ftp://evil.example/\nOpen HTTPS://evil.example/\n"
                ))],
                End::Exit(0),
            ),
            Bidi => body(
                vec![
                    Step::Out(format!("Open https://auth.openai.com/\u{202e}evil\n").into_bytes()),
                    plain_out(),
                ],
                End::Exit(0),
            ),
            NewlineLink => body(
                vec![out(&format!("Open {URL}/\nabc?token=1\n"))],
                End::Exit(0),
            ),
            CrLink => body(
                vec![out("https://good.example/a\rhttps://evil.example/b\n")],
                End::Exit(0),
            ),
            LongLinks => body(
                vec![out(&format!("{}\n{}\n", long_link(2049), long_link(2048)))],
                End::Exit(0),
            ),
            SilentOk => body(vec![], End::Exit(0)),
            SilentFail => body(
                vec![
                    out(&format!("{SECRET} token\n")),
                    err(&format!("{SECRET} error\n")),
                ],
                End::Exit(1),
            ),
            FailAfterPrompts => body(vec![plain_out()], End::Exit(3)),
            Hang => body(vec![plain_out()], End::Hang),
            HangSilent => body(vec![], End::Hang),
            HangTrap => body(vec![plain_out()], End::HangTrap),
            Fork => body(vec![plain_out(), Step::Fork], End::Hang),
            ForkTrap => body(vec![plain_out(), Step::ForkTrap], End::HangTrap),
            ForkExit => body(vec![plain_out(), Step::Fork], End::Exit(0)),
            Setsid => body(vec![plain_out(), Step::Setsid], End::Hang),
            Flood => body(
                vec![Step::Sh("head -c 200000000 /dev/zero | tr '\\0' x".into())],
                End::Exit(0),
            ),
            FloodErr => body(
                vec![Step::Sh(
                    "head -c 200000000 /dev/zero | tr '\\0' x >&2".into(),
                )],
                End::Exit(0),
            ),
            FloodLines => body(vec![Step::Sh(format!("yes 'Open {URL}'"))], End::Exit(0)),
            FloodCodes => body(
                vec![Step::Sh(
                    "awk 'BEGIN{for(i=0;i<400000;i++) print \"code: AB-\" i}'".into(),
                )],
                End::Exit(0),
            ),
            ReadStdin => body(
                vec![Step::Sh("cat >/dev/null; read x".into()), plain_out()],
                End::Exit(0),
            ),
            StderrLink => body(
                vec![
                    err(&format!("Open {URL}\n")),
                    out(" Enter code: ABCD-12345\n"),
                ],
                End::Exit(0),
            ),
            SlowDrip => body(
                vec![
                    out(&format!("Open {URL}\n")),
                    Step::Sleep("0.4"),
                    out(" Enter code: ABCD-12345\n"),
                    Step::Sleep("0.4"),
                ],
                End::Exit(0),
            ),
            Dup => body(vec![plain_out(), plain_out(), plain_out()], End::Exit(0)),
        }
    }
}

fn long_link(len: usize) -> String {
    let base = "https://example.org/";
    format!("{base}{}", "a".repeat(len - base.len()))
}

// ---------------------------------------------------------------- the fixture folder

pub struct Fixture {
    pub root: tempfile::TempDir,
    pub tools: PathBuf,
    serial: u32,
    pub codex: Option<(StatusKind, SignKind)>,
    pub claude: Option<StatusKind>,
}

const TRAP: &str = "#!/bin/sh\necho \"$0 $*\" >> \"$TRAP_HIT\"\nexit 9\n";

impl Fixture {
    pub fn new() -> Fixture {
        let root = tempfile::Builder::new().prefix("rp-").tempdir().unwrap();
        let tools = root.path().join("tools");
        fs::create_dir(&tools).unwrap();
        // Traps for anything that would find a real CLI by PATH or in ~/.local/bin.
        for dir in ["trap-path", "home/.local/bin", "home/bin"] {
            let d = root.path().join(dir);
            fs::create_dir_all(&d).unwrap();
            for cli in ["codex", "claude", "gh"] {
                let p = d.join(cli);
                let hit = root.path().join("trap-hit");
                fs::write(&p, TRAP.replace("$TRAP_HIT", &hit.display().to_string())).unwrap();
                fs::set_permissions(&p, fs::Permissions::from_mode(0o755)).unwrap();
            }
        }
        Fixture {
            root,
            tools,
            serial: 0,
            codex: None,
            claude: None,
        }
    }

    pub fn trap_hit(&self) -> bool {
        self.root.path().join("trap-hit").exists()
    }

    fn install(&mut self, name: &str, script: String) {
        let tmp = self.tools.join(format!(".{name}.tmp"));
        fs::write(&tmp, script).unwrap();
        fs::set_permissions(&tmp, fs::Permissions::from_mode(0o755)).unwrap();
        fs::rename(tmp, self.tools.join(name)).unwrap();
    }

    pub fn write_codex(&mut self) {
        let Some((status, sign)) = self.codex else {
            let _ = fs::remove_file(self.tools.join("codex"));
            return;
        };
        self.serial += 1;
        let g = self.serial;
        let d = &self.tools;
        let script = format!(
            "#!/bin/sh\nD='{d}'\ncase \"$1 $2\" in\n\"login status\")\n{status}\n;;\n\"login --device-auth\")\necho x >> \"$D/started\"\nN=$(wc -l < \"$D/started\")\n{sign}\n;;\n*) echo \"$*\" >> \"$D/unexpected\"; exit 9 ;;\nesac\n",
            d = d.display(),
            status = status.body().render(d, &format!("g{g}s"), "pids.status"),
            sign = sign.body().render(d, &format!("g{g}i"), "pids.signin.$N"),
        );
        self.install("codex", script);
    }

    pub fn write_claude(&mut self) {
        let Some(status) = self.claude else {
            let _ = fs::remove_file(self.tools.join("claude"));
            return;
        };
        self.serial += 1;
        let g = self.serial;
        let d = &self.tools;
        let script = format!(
            "#!/bin/sh\nD='{d}'\ncase \"$1 $2\" in\n\"auth status\")\n{status}\n;;\n*) echo \"$*\" >> \"$D/unexpected\"; exit 9 ;;\nesac\n",
            d = d.display(),
            status = status.body().render(d, &format!("g{g}c"), "pids.status"),
        );
        self.install("claude", script);
    }

    pub fn unexpected(&self) -> bool {
        self.tools.join("unexpected").exists()
    }

    pub fn started(&self) -> usize {
        lines(&self.tools.join("started")).len()
    }

    pub fn pid_len(&self, file: &str) -> usize {
        fs::metadata(self.tools.join(file)).map_or(0, |m| m.len() as usize)
    }

    pub fn pids_since(&self, file: &str, offset: usize) -> Vec<u32> {
        let text = fs::read_to_string(self.tools.join(file)).unwrap_or_default();
        text.get(offset..)
            .unwrap_or("")
            .lines()
            .filter_map(|l| l.trim().parse().ok())
            .collect()
    }
}

fn lines(p: &Path) -> Vec<String> {
    fs::read_to_string(p)
        .unwrap_or_default()
        .lines()
        .map(str::to_owned)
        .collect()
}

// ---------------------------------------------------------------- processes

/// Alive, not a zombie, and started by a fixture script (its environment holds this HOME).
pub fn alive(pid: u32, home: &Path) -> bool {
    let Ok(stat) = fs::read_to_string(format!("/proc/{pid}/stat")) else {
        return false;
    };
    let state = stat
        .rsplit_once(')')
        .and_then(|(_, rest)| rest.trim_start().chars().next());
    if matches!(state, Some('Z' | 'X') | None) {
        return false;
    }
    let want = format!("HOME={}", home.display());
    fs::read(format!("/proc/{pid}/environ"))
        .map(|env| env.split(|b| *b == 0).any(|e| e == want.as_bytes()))
        .unwrap_or(false)
}

/// Every live process started from the fixture folder.
pub fn all_alive(home: &Path) -> Vec<u32> {
    let mut found = Vec::new();
    if let Ok(dir) = fs::read_dir("/proc") {
        for entry in dir.flatten() {
            if let Some(pid) = entry.file_name().to_str().and_then(|s| s.parse().ok())
                && alive(pid, home)
            {
                found.push(pid);
            }
        }
    }
    found
}

pub fn kill9(pid: u32) {
    let _ = Command::new("kill")
        .args(["-9", &pid.to_string()])
        .stderr(Stdio::null())
        .status();
}

/// The pids in `pids` still alive after up to `limit`.
pub fn wait_dead(pids: &[u32], home: &Path, limit: Duration) -> Vec<u32> {
    let end = Instant::now() + limit;
    loop {
        let live: Vec<u32> = pids.iter().copied().filter(|p| alive(*p, home)).collect();
        if live.is_empty() || Instant::now() >= end {
            return live;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
}

fn hwm_kib(pid: u32) -> u64 {
    fs::read_to_string(format!("/proc/{pid}/status"))
        .ok()
        .and_then(|s| {
            s.lines()
                .find(|l| l.starts_with("VmHWM:"))
                .and_then(|l| l.split_whitespace().nth(1).and_then(|n| n.parse().ok()))
        })
        .unwrap_or(0)
}

// ---------------------------------------------------------------- the server connection

enum Ev {
    Resp(Instant, u64, Response),
    Closed(String),
}

pub struct SignRec {
    pub id: u64,
    pub harness: Harness,
    /// The script's kind when it was sent, if a script was there to run.
    pub kind: Option<SignKind>,
    pub sent: Instant,
    pub prompts: Vec<Prompt>,
    pub finals: u32,
    pub result: Option<Result<(), String>>,
    pub cancel_at: Option<Instant>,
    pub eof: bool,
    pub maybe_busy: bool,
    pub pid_file: String,
    pub claude: bool,
    pub missing: bool,
    pub final_at: Option<Instant>,
}

struct StatusRec {
    kind: Option<StatusKind>,
    harness: Harness,
    sent: Instant,
    /// A status check that should find nothing, whatever the fixture holds.
    nothing: bool,
    pid_off: usize,
    done: bool,
    /// The connection ended while it ran, so an error is as good as its answer.
    lenient: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Mode {
    /// SLICE_HARNESS_FIXTURE names the folder.
    Fixture,
    /// Not set at all.
    Unset,
    /// A relative path to the same folder.
    Relative,
}

pub struct Session {
    pub fx: Fixture,
    pub mode: Mode,
    child: Child,
    stdin: Option<ChildStdin>,
    rx: Receiver<Ev>,
    next_id: u64,
    pub signs: Vec<SignRec>,
    statuses: HashMap<u64, StatusRec>,
    cancels: HashMap<u64, bool>,
    pub ended: bool,
    pub exit_ok: Option<bool>,
}

fn server_bin() -> PathBuf {
    if let Some(p) = std::env::var_os("SLICE_SERVER") {
        return p.into();
    }
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/debug/slice-server")
}

pub const NATURAL: Duration = Duration::from_secs(8);
pub const AFTER_CANCEL: Duration = Duration::from_secs(3);
pub const STATUS_WITHIN: Duration = Duration::from_millis(4500);

impl Session {
    pub fn open(seed: u64) -> Result<Session, Failure> {
        let fx = Fixture::new();
        let mode = match seed % 3 {
            0 | 1 => Mode::Fixture,
            _ => [Mode::Unset, Mode::Relative][(seed / 3 % 2) as usize],
        };
        let root = fx.root.path().to_owned();
        let mut cmd = Command::new(server_bin());
        cmd.arg("--stdio")
            .env_clear()
            // Anything that would find a real CLI finds a trap instead.
            .env("PATH", root.join("trap-path"))
            .env("HOME", root.join("home"))
            .current_dir(&root)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        match mode {
            Mode::Fixture => {
                cmd.env("SLICE_HARNESS_FIXTURE", &fx.tools);
            }
            Mode::Unset => {}
            Mode::Relative => {
                cmd.env("SLICE_HARNESS_FIXTURE", "tools");
            }
        }
        let mut child = cmd
            .spawn()
            .map_err(|e| fail("server-starts", format!("{}: {e}", server_bin().display())))?;
        let stdin = child.stdin.take();
        let mut stdout = child.stdout.take().unwrap();
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            if let Err(e) = protocol::skip_to_marker(&mut stdout) {
                let _ = tx.send(Ev::Closed(format!("marker: {e}")));
                return;
            }
            loop {
                match protocol::receive::<Response>(&mut stdout) {
                    Ok(Some(env)) => {
                        let _ = tx.send(Ev::Resp(Instant::now(), env.id, env.body));
                    }
                    Ok(None) => {
                        let _ = tx.send(Ev::Closed("eof".into()));
                        return;
                    }
                    Err(e) => {
                        let _ = tx.send(Ev::Closed(format!("read: {e}")));
                        return;
                    }
                }
            }
        });
        let mut s = Session {
            fx,
            mode,
            child,
            stdin,
            rx,
            next_id: 1,
            signs: Vec::new(),
            statuses: HashMap::new(),
            cancels: HashMap::new(),
            ended: false,
            exit_ok: None,
        };
        let id = s.send(&Request::Hello { version: VERSION })?;
        let hello = s.rx.recv_timeout(Duration::from_secs(10));
        match hello {
            Ok(Ev::Resp(_, got, Response::Hello { version, .. }))
                if got == id && version == VERSION => {}
            _ => return Err(fail("server-starts", "no Hello answer")),
        }
        Ok(s)
    }

    pub fn home(&self) -> PathBuf {
        self.fx.tools.clone()
    }

    pub fn server_pid(&self) -> u32 {
        self.child.id()
    }

    fn send(&mut self, request: &Request) -> Result<u64, Failure> {
        let id = self.next_id;
        self.next_id += 1;
        let bytes = protocol::encode(id, request).map_err(|e| fail("encode", e.to_string()))?;
        let stdin = self
            .stdin
            .as_mut()
            .ok_or_else(|| fail("send-after-eof", "stdin already closed"))?;
        protocol::write_frame(stdin, &bytes)
            .map_err(|e| fail("server-alive", format!("the server stopped reading: {e}")))?;
        Ok(id)
    }

    /// Drains replies for up to `wait` (less if nothing else can come).
    pub fn pump(&mut self, wait: Duration) -> Result<(), Failure> {
        let end = Instant::now() + wait;
        loop {
            let left = end.saturating_duration_since(Instant::now());
            match self.rx.recv_timeout(left) {
                Ok(ev) => self.process(ev)?,
                Err(RecvTimeoutError::Timeout) => return Ok(()),
                Err(RecvTimeoutError::Disconnected) => return Ok(()),
            }
        }
    }

    /// Pumps until `done` holds or `limit` passes; whether it held.
    pub fn until(
        &mut self,
        limit: Duration,
        done: impl Fn(&Session) -> bool,
    ) -> Result<bool, Failure> {
        let end = Instant::now() + limit;
        loop {
            while let Ok(ev) = self.rx.try_recv() {
                self.process(ev)?;
            }
            if done(self) {
                return Ok(true);
            }
            let left = end.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Ok(false);
            }
            match self.rx.recv_timeout(left.min(Duration::from_millis(20))) {
                Ok(ev) => self.process(ev)?,
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return Ok(done(self)),
            }
        }
    }

    fn process(&mut self, ev: Ev) -> Result<(), Failure> {
        let (at, id, resp) = match ev {
            Ev::Closed(why) => {
                if self.ended {
                    return Ok(());
                }
                return Err(fail(
                    "server-alive",
                    format!("the server's output ended: {why}"),
                ));
            }
            Ev::Resp(at, id, resp) => (at, id, resp),
        };
        match resp {
            Response::Prompt(p) => {
                let Some(rec) = self.signs.iter_mut().find(|r| r.id == id) else {
                    return Err(fail("stray-reply", format!("a Prompt for unknown id {id}")));
                };
                if rec.finals > 0 {
                    return Err(fail(
                        "prompt-before-final",
                        format!("sign-in {id} sent {p:?} after its final reply"),
                    ));
                }
                if !p.valid() {
                    return Err(fail(
                        "prompt-valid",
                        format!("relayed {p:?}, which a client refuses"),
                    ));
                }
                rec.prompts.push(p);
            }
            Response::SignIn(r) => {
                let Some(rec) = self.signs.iter_mut().find(|r| r.id == id) else {
                    return Err(fail("stray-reply", format!("a SignIn for unknown id {id}")));
                };
                rec.finals += 1;
                if rec.finals > 1 {
                    return Err(fail(
                        "one-final",
                        format!("sign-in {id} got {} final replies", rec.finals),
                    ));
                }
                rec.final_at = Some(at);
                rec.result = Some(r);
                self.check_final(id)?;
            }
            Response::Harness(r) => {
                let Some(rec) = self.statuses.get_mut(&id) else {
                    return Err(fail(
                        "stray-reply",
                        format!("a Harness reply for unknown id {id}"),
                    ));
                };
                if rec.done {
                    return Err(fail("one-final", format!("status {id} answered twice")));
                }
                rec.done = true;
                let (kind, harness, sent, nothing, lenient) =
                    (rec.kind, rec.harness, rec.sent, rec.nothing, rec.lenient);
                if !(lenient && r.is_err()) {
                    check_status(
                        kind,
                        harness,
                        nothing,
                        &r,
                        at.saturating_duration_since(sent),
                    )?;
                }
            }
            Response::Cancelled => {
                if self.cancels.insert(id, true).is_none() {
                    return Err(fail(
                        "stray-reply",
                        format!("Cancelled for unknown id {id}"),
                    ));
                }
            }
            Response::Error(e) => {
                return Err(fail("unexpected-error", format!("id {id}: {e}")));
            }
            other => return Err(fail("stray-reply", format!("{other:?} for id {id}"))),
        }
        Ok(())
    }

    fn check_final(&self, id: u64) -> Result<(), Failure> {
        let rec = self.signs.iter().find(|r| r.id == id).unwrap();
        let result = rec.result.as_ref().unwrap();
        let name = |s: &str| format!("sign-in-{s}");
        // The tool's output is never repeated in an error.
        if let Err(e) = result
            && e.contains(SECRET)
        {
            return Err(fail(
                "no-output-in-error",
                format!("error repeats tool output: {e}"),
            ));
        }
        let busy = matches!(result, Err(e) if e == BUSY);
        if busy {
            if !rec.maybe_busy {
                return Err(fail(
                    "busy-only-when-busy",
                    "refused as busy with no sign-in running",
                ));
            }
            if !rec.prompts.is_empty() {
                return Err(fail("busy-no-prompts", format!("{:?}", rec.prompts)));
            }
            return Ok(());
        }
        if rec.claude {
            return match result {
                Err(e) if e.contains("claude auth login") => Ok(()),
                other => Err(fail(&name("claude-terminal"), format!("{other:?}"))),
            };
        }
        if rec.missing {
            return match result {
                Err(e) if e.contains("Install Codex") => Ok(()),
                other => Err(fail(&name("missing"), format!("{other:?}"))),
            };
        }
        let Some(kind) = rec.kind else { return Ok(()) };
        let want = kind.expect();
        let stopped = rec.cancel_at.is_some() || rec.eof;
        let cancelled = matches!(result, Err(e) if e == CANCELLED);
        if want.fin == Fin::Pending {
            if !stopped {
                return Err(fail(
                    "hang-stays-running",
                    format!("{kind:?} sign-in ended by itself with {result:?}"),
                ));
            }
            if !cancelled {
                return Err(fail(
                    "cancel-final",
                    format!("{kind:?} was cancelled but ended with {result:?}"),
                ));
            }
        } else if !cancelled || !stopped {
            let fine = match (want.fin, result) {
                (Fin::Ok, Ok(())) => true,
                (Fin::Err, Err(e)) => want.err_has.is_none_or(|h| e.contains(h)),
                _ => false,
            };
            if !fine {
                return Err(fail(
                    "sign-in-result",
                    format!(
                        "{kind:?} wanted {:?} ({:?}), got {result:?}",
                        want.fin, want.err_has
                    ),
                ));
            }
        }
        // Relayed faithfully: what the script printed and may be trusted, nothing else.
        let mut got = rec.prompts.clone();
        let mut exp = want.prompts.clone();
        if want.unordered {
            got.sort_by_key(|p| format!("{p:?}"));
            exp.sort_by_key(|p| format!("{p:?}"));
        }
        if (stopped && cancelled) || kind == SignKind::FloodLines {
            if want.unordered || kind == SignKind::FloodCodes {
                return Ok(());
            }
            let mut seen = Vec::new();
            for p in &got {
                if !want.prompts.contains(&p.clone()) || seen.contains(p) {
                    return Err(fail(
                        "prompts-faithful",
                        format!(
                            "{kind:?} relayed {p:?}, expected a subset of {:?}",
                            want.prompts
                        ),
                    ));
                }
                seen.push(p.clone());
            }
        } else if kind == SignKind::FloodCodes {
            // Distinct codes: each valid one is relayed once, and the flood stops at the bound.
            if got.len() > 16 * 1024 {
                return Err(fail(
                    "prompts-bounded",
                    format!("{} prompts relayed", got.len()),
                ));
            }
        } else if got != exp {
            return Err(fail(
                "prompts-faithful",
                format!("{kind:?} relayed {got:?}, expected {exp:?}"),
            ));
        }
        Ok(())
    }

    // ------------------------------------------------------------ requests

    pub fn check_traps(&self) -> Result<(), Failure> {
        if self.fx.trap_hit() {
            return Err(fail(
                "no-escape",
                "the server ran a CLI outside the fixture folder",
            ));
        }
        if self.mode != Mode::Fixture
            && (self.fx.started() > 0 || self.fx.pid_len("pids.status") > 0)
        {
            return Err(fail(
                "no-escape",
                format!(
                    "{:?}: a fixture script ran though the fixture folder is not absolute",
                    self.mode
                ),
            ));
        }
        if self.fx.unexpected() {
            return Err(fail(
                "unexpected-args",
                "a fake CLI was run with other arguments",
            ));
        }
        let kib = hwm_kib(self.server_pid());
        if kib > 160 * 1024 {
            return Err(fail(
                "bounded-memory",
                format!("the server's peak is {kib} KiB"),
            ));
        }
        Ok(())
    }

    pub fn start_status(&mut self, harness: Harness) -> Result<u64, Failure> {
        let kind = match harness {
            Harness::Codex => self.fx.codex.map(|(s, _)| s),
            Harness::Claude => self.fx.claude,
        };
        let pid_off = self.fx.pid_len("pids.status");
        let id = self.send(&Request::Harness { harness })?;
        self.statuses.insert(
            id,
            StatusRec {
                kind,
                harness,
                sent: Instant::now(),
                nothing: self.mode != Mode::Fixture,
                pid_off,
                done: false,
                lenient: false,
            },
        );
        Ok(id)
    }

    /// A status check, waited for; no process of it is left.
    pub fn status(&mut self, harness: Harness) -> Result<(), Failure> {
        let id = self.start_status(harness)?;
        let got = self.until(Duration::from_secs(6), |s| s.statuses[&id].done)?;
        if !got {
            return Err(fail(
                "status-answers",
                format!("no answer to {harness:?} status in 6s"),
            ));
        }
        let rec = &self.statuses[&id];
        let pids = self.fx.pids_since("pids.status", rec.pid_off);
        let live = wait_dead(&pids, &self.home(), Duration::from_millis(1500));
        if !live.is_empty() {
            let kind = rec.kind;
            self.reap(&live);
            return Err(fail(
                "status-leaves-no-process",
                format!("{kind:?} status left {} process(es) running after its answer", live.len()),
            ));
        }
        Ok(())
    }

    pub fn statuses_done(&self) -> bool {
        self.statuses.values().all(|s| s.done)
    }

    pub fn start_sign_in(&mut self, harness: Harness) -> Result<u64, Failure> {
        let unfinished = self.signs.iter().any(|r| r.finals == 0);
        let kind = match harness {
            Harness::Codex if self.mode == Mode::Fixture => self.fx.codex.map(|(_, k)| k),
            _ => None,
        };
        let id = self.send(&Request::SignIn { harness })?;
        self.signs.push(SignRec {
            id,
            harness,
            kind,
            sent: Instant::now(),
            prompts: vec![],
            finals: 0,
            result: None,
            cancel_at: None,
            eof: false,
            maybe_busy: unfinished,
            pid_file: format!("pids.signin.{}", self.fx.started() + 1),
            claude: harness == Harness::Claude,
            missing: harness == Harness::Codex && kind.is_none(),
            final_at: None,
        });
        Ok(id)
    }

    /// A sign-in request, waited until its CLI started, or it was refused.
    pub fn sign_in(&mut self, harness: Harness) -> Result<u64, Failure> {
        let before = self.fx.started();
        let unfinished: Vec<u64> = self
            .signs
            .iter()
            .filter(|r| r.finals == 0)
            .map(|r| r.id)
            .collect();
        let id = self.start_sign_in(harness)?;
        let up = self.until(Duration::from_secs(3), |s| {
            s.rec(id).finals > 0 || s.fx.started() > before
        })?;
        if !up {
            return Err(fail(
                "sign-in-starts",
                "the CLI didn't start and no reply came in 3s",
            ));
        }
        // A sign-in that runs a CLI that prints prompts and then waits must relay them
        // while it waits.
        let rec = self.rec(id);
        if let Some(kind) = rec.kind
            && rec.finals == 0
        {
            let e = kind.expect();
            if e.fin == Fin::Pending && !e.prompts.is_empty() {
                let n = e.prompts.len();
                let got = self.until(Duration::from_secs(3), |s| {
                    s.rec(id).prompts.len() >= n || s.rec(id).finals > 0
                })?;
                if !got {
                    return Err(fail(
                        "prompts-while-running",
                        format!(
                            "{kind:?}: prompts not relayed while the tool was still waiting: {:?}",
                            self.rec(id).prompts
                        ),
                    ));
                }
            }
        }
        // A second sign-in while one that never ends on its own runs is refused at once.
        let blocked = self.signs.iter().any(|r| {
            unfinished.contains(&r.id)
                && r.finals == 0
                && r.cancel_at.is_none()
                && r.kind.is_some_and(|k| k.expect().fin == Fin::Pending)
        });
        if blocked {
            let got = self.until(Duration::from_secs(2), |s| s.rec(id).finals > 0)?;
            if !got || self.rec(id).result != Some(Err(BUSY.into())) {
                return Err(fail(
                    "one-sign-in-at-a-time",
                    format!("second sign-in while one waits: {:?}", self.rec(id).result),
                ));
            }
        }
        Ok(id)
    }

    pub fn rec(&self, id: u64) -> &SignRec {
        self.signs.iter().find(|r| r.id == id).unwrap()
    }

    pub fn running(&self) -> Option<u64> {
        self.signs
            .iter()
            .rev()
            .find(|r| r.finals == 0)
            .map(|r| r.id)
    }

    pub fn last_status_id(&self) -> Option<u64> {
        self.statuses.keys().max().copied()
    }

    pub fn last_sign_id(&self) -> Option<u64> {
        self.signs.last().map(|r| r.id)
    }

    /// Cancel `target`, wait for its acknowledgement and, when it was a running sign-in,
    /// for its end and the end of its processes.
    pub fn cancel(&mut self, target: u64) -> Result<(), Failure> {
        let was_running = self
            .signs
            .iter()
            .find(|r| r.id == target)
            .is_some_and(|r| r.finals == 0);
        let others: Vec<u64> = self
            .signs
            .iter()
            .filter(|r| r.finals == 0 && r.id != target)
            .map(|r| r.id)
            .collect();
        if let Some(r) = self.signs.iter_mut().find(|r| r.id == target)
            && r.finals == 0
        {
            r.cancel_at = Some(Instant::now());
        }
        let id = self.send(&Request::Cancel { id: target })?;
        self.cancels.insert(id, false);
        if !self.until(Duration::from_secs(2), |s| s.cancels[&id])? {
            return Err(fail(
                "cancel-acked",
                format!("Cancel {target} got no Cancelled"),
            ));
        }
        if was_running {
            let ended = self.until(AFTER_CANCEL, |s| s.rec(target).finals > 0)?;
            if !ended {
                return Err(fail(
                    "cancel-ends",
                    format!("sign-in {target} still running {AFTER_CANCEL:?} after Cancel"),
                ));
            }
        }
        // Cancelling something else leaves the others running.
        self.pump(Duration::from_millis(150))?;
        for other in others {
            let r = self.rec(other);
            if r.finals > 0
                && r.cancel_at.is_none()
                && r.kind.is_some_and(|k| k.expect().fin == Fin::Pending)
                && r.result != Some(Err(BUSY.into()))
            {
                return Err(fail(
                    "cancel-targets-one",
                    format!("Cancel {target} ended sign-in {other}: {:?}", r.result),
                ));
            }
        }
        Ok(())
    }

    /// After a sign-in's last reply, nothing it started may still run.
    pub fn no_leaks_after_final(&mut self, id: u64) -> Result<(), Failure> {
        let rec = self.rec(id);
        if rec.finals == 0 {
            return Ok(());
        }
        let pids = self.fx.pids_since(&rec.pid_file, 0);
        let kind = rec.kind;
        let live = wait_dead(&pids, &self.home(), Duration::from_millis(1500));
        if !live.is_empty() {
            self.reap(&live);
            return Err(fail(
                "no-orphans",
                format!("{kind:?} sign-in {id} ended but {} process(es) still run", live.len()),
            ));
        }
        Ok(())
    }

    /// Each self-ending sign-in ends in time; each that is stopped has been.
    pub fn deadlines(&self) -> Result<(), Failure> {
        for r in &self.signs {
            if r.finals > 0 {
                continue;
            }
            let Some(kind) = r.kind else { continue };
            if kind.expect().fin != Fin::Pending && !r.maybe_busy && r.sent.elapsed() > NATURAL {
                return Err(fail(
                    "sign-in-ends",
                    format!("{kind:?} sign-in {} still running after {NATURAL:?}", r.id),
                ));
            }
        }
        Ok(())
    }

    /// Closes stdin: the server must stop every sign-in, answer each, leave no process, exit.
    pub fn eof(&mut self) -> Result<(), Failure> {
        let unfinished: Vec<u64> = self
            .signs
            .iter()
            .filter(|r| r.finals == 0)
            .map(|r| r.id)
            .collect();
        for r in &mut self.signs {
            if r.finals == 0 {
                r.eof = true;
            }
        }
        self.ended = true;
        for st in self.statuses.values_mut() {
            st.lenient = !st.done;
        }
        self.stdin = None;
        let start = Instant::now();
        let exited = loop {
            self.pump(Duration::from_millis(20))?;
            if let Ok(Some(status)) = self.child.try_wait() {
                break Some(status);
            }
            if start.elapsed() > Duration::from_secs(6) {
                break None;
            }
        };
        let Some(status) = exited else {
            let pid = self.server_pid();
            kill9(pid);
            let _ = self.child.wait();
            self.reap(&all_alive(&self.home()));
            return Err(fail(
                "eof-exits",
                "the server was still running 6s after stdin closed",
            ));
        };
        self.exit_ok = Some(status.success());
        // Replies queued before the exit.
        let mut late = Vec::new();
        while let Ok(ev) = self.rx.recv_timeout(Duration::from_millis(300)) {
            late.push(ev);
        }
        for ev in late {
            self.process(ev)?;
        }
        for id in unfinished {
            let r = self.rec(id);
            if r.finals == 0 {
                let kind = r.kind;
                self.reap(&all_alive(&self.home()));
                return Err(fail(
                    "final-on-eof",
                    format!(
                        "sign-in {id} ({kind:?}) never got its final reply before the server exited"
                    ),
                ));
            }
        }
        self.check_traps()?;
        let live = wait_dead(
            &all_alive(&self.home()),
            &self.home(),
            Duration::from_millis(2500),
        );
        if !live.is_empty() {
            self.reap(&live);
            return Err(fail(
                "no-orphans",
                format!("after stdin closed {} process(es) still run", live.len()),
            ));
        }
        if !status.success() {
            return Err(fail("eof-clean-exit", format!("exit status {status}")));
        }
        Ok(())
    }

    fn reap(&self, pids: &[u32]) {
        for p in pids {
            kill9(*p);
        }
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.stdin = None;
        let end = Instant::now() + Duration::from_secs(3);
        while Instant::now() < end {
            if matches!(self.child.try_wait(), Ok(Some(_))) {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        if matches!(self.child.try_wait(), Ok(None)) {
            kill9(self.child.id());
            let _ = self.child.wait();
        }
        for pid in all_alive(&self.fx.tools) {
            kill9(pid);
        }
    }
}

fn check_status(
    kind: Option<StatusKind>,
    harness: Harness,
    nothing: bool,
    got: &Result<HarnessStatus, String>,
    took: Duration,
) -> Result<(), Failure> {
    if took > STATUS_WITHIN {
        return Err(fail(
            "status-bounded",
            format!("{harness:?} status took {took:?}"),
        ));
    }
    if let Err(e) = got
        && (e.contains(SECRET) || e.contains("loggedIn"))
    {
        return Err(fail(
            "no-output-in-error",
            format!("error repeats tool output: {e}"),
        ));
    }
    let ok = match (nothing, kind) {
        (true, _) | (false, None) => matches!(got, Ok(HarnessStatus::NotInstalled)),
        (false, Some(k)) => match (k.want(), got) {
            (Want::In(label), Ok(HarnessStatus::SignedIn(l))) => l == label,
            (Want::Out, Ok(HarnessStatus::SignedOut)) => true,
            (Want::Err, Err(_)) => true,
            _ => false,
        },
    };
    if ok {
        return Ok(());
    }
    let name = if matches!(got, Ok(HarnessStatus::SignedIn(_))) {
        "never-signed-in-on-failure"
    } else {
        "status-result"
    };
    Err(fail(
        name,
        format!("{kind:?} (nothing installed: {nothing}) gave {got:?}"),
    ))
}

// ---------------------------------------------------------------- the host and its actions

use std::collections::HashSet;
use tear_host::{Choice, Host, HostCtx, Test, TestInfo, World};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Target {
    Running,
    Unknown,
    Status,
    Finished,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "op")]
pub enum Act {
    SetStatus {
        kind: StatusKind,
    },
    SetSignIn {
        kind: SignKind,
    },
    Remove {
        harness: Harness,
    },
    Status {
        harness: Harness,
    },
    SignIn {
        harness: Harness,
    },
    Cancel {
        target: Target,
    },
    Wait {
        ms: u64,
    },
    /// SetStatus then Status.
    Probe {
        kind: StatusKind,
    },
    /// SetSignIn then SignIn, then Cancel after `ms` unless `ms` is 0.
    Run {
        kind: SignKind,
        ms: u64,
    },
    Burst,
    /// A status check in flight when the connection ends.
    StatusEof,
    Eof,
}

pub struct App {
    pub s: Session,
    checked: HashSet<u64>,
}

pub struct Srv;

impl Session {
    fn send_cancel(&mut self, target: u64) -> Result<(), Failure> {
        if let Some(r) = self.signs.iter_mut().find(|r| r.id == target)
            && r.finals == 0
        {
            r.cancel_at = Some(Instant::now());
        }
        let id = self.send(&Request::Cancel { id: target })?;
        self.cancels.insert(id, false);
        Ok(())
    }

    fn burst(&mut self) -> Result<(), Failure> {
        let a = self.start_status(Harness::Codex)?;
        let b = self.start_status(Harness::Claude)?;
        if let Some(running) = self.running() {
            self.send_cancel(running)?;
        }
        // Cancelling a status check is a Cancel for an id that is no sign-in.
        self.send_cancel(a)?;
        let before = self.fx.started();
        let c = self.start_sign_in(Harness::Codex)?;
        let d = self.start_status(Harness::Codex)?;
        self.until(Duration::from_secs(3), |s| {
            s.rec(c).finals > 0 || s.fx.started() > before
        })?;
        let ok = self.until(Duration::from_secs(6), |s| {
            [a, b, d].iter().all(|id| s.statuses[id].done)
        })?;
        if !ok {
            return Err(fail(
                "status-answers",
                "a status in a burst got no answer in 6s",
            ));
        }
        Ok(())
    }
}

impl App {
    fn post(&mut self) -> Result<(), Failure> {
        self.s.pump(Duration::from_millis(10))?;
        self.s.check_traps()?;
        self.s.deadlines()?;
        let done: Vec<u64> = self
            .s
            .signs
            .iter()
            .filter(|r| r.finals > 0 && !self.checked.contains(&r.id))
            .map(|r| r.id)
            .collect();
        for id in done {
            self.checked.insert(id);
            let r = self.s.rec(id);
            if r.result == Some(Err(BUSY.into())) || r.kind.is_none() {
                continue;
            }
            self.s.no_leaks_after_final(id)?;
        }
        Ok(())
    }
}

impl Host for Srv {
    type App = App;
    type Action = Act;
    type Reply = ();
    type Snap = ();

    fn open(&self, ctx: &HostCtx) -> Result<App, Failure> {
        Ok(App {
            s: Session::open(ctx.seed)?,
            checked: HashSet::new(),
        })
    }

    fn act(&self, app: &mut App, act: Act, _: &HostCtx) -> Result<(), Failure> {
        let s = &mut app.s;
        match act {
            Act::SetStatus { kind } => match kind.harness() {
                Harness::Codex => {
                    let sign = s.fx.codex.map_or(SignKind::Plain, |c| c.1);
                    s.fx.codex = Some((kind, sign));
                    s.fx.write_codex();
                }
                Harness::Claude => {
                    s.fx.claude = Some(kind);
                    s.fx.write_claude();
                }
            },
            Act::SetSignIn { kind } => {
                let status = s.fx.codex.map_or(StatusKind::CodexIn, |c| c.0);
                s.fx.codex = Some((status, kind));
                s.fx.write_codex();
            }
            Act::Remove { harness } => match harness {
                Harness::Codex => {
                    s.fx.codex = None;
                    s.fx.write_codex();
                }
                Harness::Claude => {
                    s.fx.claude = None;
                    s.fx.write_claude();
                }
            },
            Act::Probe { kind } => {
                match kind.harness() {
                    Harness::Codex => {
                        let sign = s.fx.codex.map_or(SignKind::Plain, |c| c.1);
                        s.fx.codex = Some((kind, sign));
                        s.fx.write_codex();
                    }
                    Harness::Claude => {
                        s.fx.claude = Some(kind);
                        s.fx.write_claude();
                    }
                }
                s.status(kind.harness())?;
            }
            Act::Run { kind, ms } => {
                let status = s.fx.codex.map_or(StatusKind::CodexIn, |c| c.0);
                s.fx.codex = Some((status, kind));
                s.fx.write_codex();
                let id = s.sign_in(Harness::Codex)?;
                if ms > 0 {
                    s.pump(Duration::from_millis(ms))?;
                    s.cancel(id)?;
                }
            }
            Act::Status { harness } => s.status(harness)?,
            Act::SignIn { harness } => {
                s.sign_in(harness)?;
            }
            Act::Cancel { target } => {
                let id = match target {
                    Target::Running => s.running().or(s.last_sign_id()),
                    Target::Unknown => Some(4242),
                    Target::Status => s.last_status_id(),
                    Target::Finished => s.last_sign_id(),
                };
                s.cancel(id.unwrap_or(4343))?;
            }
            Act::Wait { ms } => s.pump(Duration::from_millis(ms))?,
            Act::Burst => s.burst()?,
            Act::StatusEof => {
                s.start_status(Harness::Codex)?;
                s.pump(Duration::from_millis(60))?;
                s.eof()?;
            }
            Act::Eof => s.eof()?,
        }
        app.post()
    }
}

fn skipped(name: &str) -> bool {
    std::env::var("RP_SKIP").is_ok_and(|v| v.split(',').any(|s| s == name))
}

const LAST_STEP: usize = 11;

pub struct Model {
    pub id: &'static str,
    pub description: &'static str,
    pub signin: bool,
}

impl Test for Model {
    type State = ();
    type Action = Act;

    fn info(&self) -> TestInfo {
        TestInfo {
            id: self.id.into(),
            description: Some(self.description.into()),
            max_steps: Some(14),
            hosts: vec!["server".into()],
            bug: None,
            services: None,
            concurrency: None,
            allow_pending: None,
            processes: None,
        }
    }

    fn hosts(&self) -> tear_host::Hosts {
        tear_host::Hosts::new().host("server", Srv)
    }

    fn state(&self) {}

    fn choices(&self, w: &World<'_, ()>) -> Vec<Choice<Act>> {
        let app = w.app::<App>("server");
        if app.s.ended {
            return vec![];
        }
        if w.step >= LAST_STEP {
            return vec![Choice::exact(Act::Eof)];
        }
        let mut c = vec![
            Choice::exact(Act::Status {
                harness: Harness::Codex,
            })
            .weight(4),
            Choice::exact(Act::Status {
                harness: Harness::Claude,
            })
            .weight(2),
            Choice::exact(Act::Remove {
                harness: Harness::Codex,
            }),
            Choice::exact(Act::Remove {
                harness: Harness::Claude,
            }),
            Choice::exact(Act::Wait { ms: 150 }),
            Choice::exact(Act::Burst),
            Choice::exact(Act::Eof),
            Choice::exact(Act::StatusEof),
            Choice::exact(Act::SignIn {
                harness: Harness::Claude,
            }),
        ];
        let status_weight = if self.signin { 1 } else { 3 };
        for kind in CODEX_STATUS.iter().chain(CLAUDE_STATUS) {
            if !skipped(&format!("{kind:?}")) {
                c.push(Choice::exact(Act::SetStatus { kind: *kind }).weight(status_weight));
                c.push(Choice::exact(Act::Probe { kind: *kind }).weight(status_weight * 3));
            }
        }
        if self.signin {
            c.push(
                Choice::exact(Act::SignIn {
                    harness: Harness::Codex,
                })
                .weight(12),
            );
            for t in [
                Target::Running,
                Target::Running,
                Target::Unknown,
                Target::Status,
                Target::Finished,
            ] {
                c.push(Choice::exact(Act::Cancel { target: t }).weight(3));
            }
            for kind in SIGN_KINDS {
                if !skipped(&format!("{kind:?}")) {
                    c.push(Choice::exact(Act::SetSignIn { kind: *kind }).weight(3));
                    for ms in [0, 0, 30, 400] {
                        c.push(Choice::exact(Act::Run { kind: *kind, ms }).weight(3));
                    }
                }
            }
        }
        c
    }

    fn act(&self, w: &mut World<'_, ()>, act: Act) -> Result<(), Failure> {
        w.send("server", act);
        Ok(())
    }
}
