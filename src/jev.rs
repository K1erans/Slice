//! Jev: grades a written answer on a one-way chapter. The Typesafe API key lives in the system keychain.
//!
//! Port of the reference app's `src/server/jev.ts`. Jev answers "is this statement true of this code?" with a
//! probability, so an answer is checked against the code itself rather than the guide's own answer key, which the
//! model that wrote the guide also wrote. The same statement asked of other code from the change (the control)
//! tells a specific answer from a vague one that is true of any code.
//!
//! Slice has no HTTP client, so the request goes through the system `curl`. Everything secret travels on curl's
//! stdin as a config file (`--config -`): the key is never in argv, where any local user can read it in `ps`, nor
//! in the environment. `-q` keeps a user's `.curlrc` out, and redirects are never followed, so the key only ever
//! goes to `base`.

#![allow(dead_code)] // The deep read and settings lanes wire this in.

use std::fs;
use std::io::{self, Read, Write};
use std::path::Path;
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

pub const BASE: &str = "https://api.typesafe.ai";
const MODEL: &str = "jev-1.13.0";
const TIMEOUT: Duration = Duration::from_secs(20);
/// The most code sent for one side of a grade (Jev's chunks are functions, ~10-300 lines).
const MAX_CODE: usize = 24_000;
const KEY_FILE: &str = "jev-key";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Grade {
    /// Describes what the code does, and not other code too.
    Match,
    /// Partly right.
    Partial,
    /// True, but would describe other code from the change just as well.
    Generic,
    /// Does not match the code.
    Miss,
}

pub struct Ask<'a> {
    pub question: &'a str,
    pub expected: &'a str,
    /// What the reviewer wrote.
    pub answer: &'a str,
    /// The code the question is about.
    pub code: &'a str,
    /// Code from another changed file; empty when there is none.
    pub control: &'a str,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeyStore {
    Keychain,
    /// No keychain on this machine: a private file in Slice's config folder. The UI says so.
    File,
}

/// POSTs `{base}/v1/systemone`: once for the code, once for the control when there is one. Each gets two attempts
/// of 20 s; only a timeout, a dropped connection or a 5xx is worth the second.
pub fn grade(key: &str, ask: &Ask, base: &str) -> Result<Grade, String> {
    grade_within(key, ask, base, TIMEOUT)
}

fn grade_within(key: &str, ask: &Ask, base: &str, limit: Duration) -> Result<Grade, String> {
    let key = key.trim();
    if !valid_key(key) {
        return Err("Connect Jev with a valid Typesafe API key.".into());
    }
    if ask.answer.trim().is_empty() {
        return Err("Write an answer for Jev to grade.".into());
    }
    if ask.code.trim().is_empty() {
        return Err("There is no code for Jev to grade this answer against.".into());
    }
    let s = statement(ask.answer);
    let (target, control) = std::thread::scope(|scope| {
        let control = (!ask.control.trim().is_empty())
            .then(|| scope.spawn(|| probability(key, ask.control, &s, base, limit)));
        let target = probability(key, ask.code, &s, base, limit);
        (
            target,
            control.map(|c| {
                c.join()
                    .unwrap_or_else(|_| Err("Jev grading stopped.".into()))
            }),
        )
    });
    let target = target?;
    let specificity = control.transpose()?.map(|c| target - c);
    Ok(verdict(target, specificity))
}

/// Thresholds from the reference app's measurements: right answers matched ≥0.9 with specificity ≥+0.88, wrong ones
/// ≤0.15, and vague ones scored +0.02 to +0.06 specificity whatever their match. So specificity decides "generic"
/// before match decides "partial".
fn verdict(m: f64, specificity: Option<f64>) -> Grade {
    if m < 0.4 {
        Grade::Miss
    } else if specificity.is_some_and(|s| s < 0.3) {
        Grade::Generic
    } else if m < 0.7 {
        Grade::Partial
    } else {
        Grade::Match
    }
}

/// The answer as a statement Jev can judge; works for any prose, first person included.
fn statement(answer: &str) -> String {
    let prose: String = answer
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .replace('"', "'")
        .chars()
        .take(2000)
        .collect();
    format!("behaves as this explanation says: \"{prose}\"")
}

enum Failure {
    /// Worth one more attempt.
    Transient(String),
    Final(String),
}

fn probability(
    key: &str,
    code: &str,
    statement: &str,
    base: &str,
    limit: Duration,
) -> Result<f64, String> {
    let code: String = code.chars().take(MAX_CODE).collect();
    let body = serde_json::json!({
        "model": MODEL,
        "state": {"path": "", "code": code},
        "questions": {"q0": {"type": "noul", "instructions": format!("The `code` {statement}")}},
    })
    .to_string();
    match post(key, &body, base, limit) {
        Err(Failure::Transient(_)) => post(key, &body, base, limit),
        first => first,
    }
    .map_err(|(Failure::Transient(e) | Failure::Final(e))| e)
}

fn post(key: &str, body: &str, base: &str, limit: Duration) -> Result<f64, Failure> {
    let url = format!("{}/v1/systemone", base.trim_end_matches('/'));
    let config = format!(
        "url = \"{}\"\nheader = \"Authorization: Bearer {key}\"\nheader = \"Content-Type: application/json\"\nheader = \"Expect:\"\ndata-binary = \"{}\"\n",
        quote(&url),
        quote(body),
    );
    let protocols = if cfg!(test) { "=http,https" } else { "=https" };
    let mut curl = Command::new("curl");
    curl.args([
        "-q",
        "--silent",
        "--show-error",
        "--proto",
        protocols,
        "--max-time",
    ])
    .arg(format!("{:.3}", limit.as_secs_f64()))
    .args(["--write-out", "\n%{http_code}", "--config", "-"]);
    let out = match run(curl, config.as_bytes(), limit + Duration::from_secs(5)) {
        Ok(out) => out,
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            return Err(Failure::Final("Slice needs curl to reach Jev.".into()));
        }
        Err(e) if e.kind() == io::ErrorKind::TimedOut => return Err(timed_out(limit)),
        Err(e) => return Err(Failure::Final(format!("Could not reach Jev. {e}"))),
    };
    match out.status.code() {
        Some(0) => {}
        Some(28) => return Err(timed_out(limit)),
        // Couldn't resolve, couldn't connect, empty reply, send or receive failed.
        Some(6 | 7 | 52 | 55 | 56) => {
            return Err(Failure::Transient(
                "Could not reach Jev. Check your connection.".into(),
            ));
        }
        code => {
            return Err(Failure::Final(format!(
                "Could not reach Jev (curl exit {}).",
                code.unwrap_or(-1)
            )));
        }
    }
    let out = String::from_utf8_lossy(&out.stdout);
    let (reply, status) = out.rsplit_once('\n').unwrap_or(("", &out));
    match status.trim().parse::<u16>().unwrap_or(0) {
        200..=299 => {
            answer(reply).ok_or_else(|| Failure::Final("Slice could not read Jev's reply.".into()))
        }
        401 | 403 => Err(Failure::Final(
            "Jev refused the key. Connect Jev again with a current key.".into(),
        )),
        s @ 500.. => Err(Failure::Transient(format!(
            "Jev answered HTTP {s}. Try again later."
        ))),
        s => Err(Failure::Final(format!("Jev answered HTTP {s}."))),
    }
}

fn timed_out(limit: Duration) -> Failure {
    Failure::Transient(format!(
        "Jev did not answer within {} seconds.",
        limit.as_secs().max(1)
    ))
}

fn answer(reply: &str) -> Option<f64> {
    let v: serde_json::Value = serde_json::from_str(reply).ok()?;
    v["answers"]["q0"]["noul"]
        .as_f64()
        .filter(|p| (0.0..=1.0).contains(p))
}

/// A double-quoted curl config value: only `\` and `"` need escaping (the JSON body has no raw newlines).
fn quote(s: &str) -> String {
    s.replace('\\', "\\\\").replace('"', "\\\"")
}

/// Printable ASCII with no space, quote or backslash: all a Typesafe key holds, and safe in every place it goes.
fn valid_key(key: &str) -> bool {
    !key.is_empty()
        && key
            .bytes()
            .all(|b| b.is_ascii_graphic() && b != b'"' && b != b'\\')
}

/// Runs `cmd` with `input` on stdin, killing it after `limit`.
fn run(mut cmd: Command, input: &[u8], limit: Duration) -> io::Result<Output> {
    let mut child = cmd
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    let mut stdin = child.stdin.take().expect("piped");
    let input = input.to_vec();
    let writer = std::thread::spawn(move || {
        let _ = stdin.write_all(&input);
    });
    let mut stdout = child.stdout.take().expect("piped");
    let reader = std::thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = stdout.read_to_end(&mut buf);
        buf
    });
    let deadline = Instant::now() + limit;
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            return Err(io::ErrorKind::TimedOut.into());
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    let _ = writer.join();
    let stdout = reader.join().unwrap_or_default();
    Ok(Output {
        status,
        stdout,
        stderr: Vec::new(),
    })
}

// ---------------------------------------------------------------------------
// The key

pub fn load_key() -> Option<String> {
    load_in(crate::theme::store::config_dir().as_deref())
}

/// The keychain when this machine has one, else a 0600 file in Slice's config folder.
pub fn save_key(key: &str) -> Result<KeyStore, String> {
    save_in(crate::theme::store::config_dir().as_deref(), key)
}

pub fn forget_key() {
    forget_in(crate::theme::store::config_dir().as_deref());
}

fn load_in(dir: Option<&Path>) -> Option<String> {
    keychain::lookup().or_else(|| {
        let key = fs::read_to_string(dir?.join(KEY_FILE)).ok()?;
        Some(key.trim().to_string()).filter(|k| valid_key(k))
    })
}

fn save_in(dir: Option<&Path>, key: &str) -> Result<KeyStore, String> {
    let key = key.trim();
    if !valid_key(key) {
        return Err("That doesn't look like a Typesafe API key.".into());
    }
    if keychain::store(key) {
        if let Some(dir) = dir {
            let _ = fs::remove_file(dir.join(KEY_FILE));
        }
        return Ok(KeyStore::Keychain);
    }
    let dir = dir.ok_or("Slice has no config folder to keep the key in.")?;
    write_private(&dir.join(KEY_FILE), key.as_bytes())
        .map_err(|e| format!("Could not save the key. {e}"))?;
    Ok(KeyStore::File)
}

fn forget_in(dir: Option<&Path>) {
    keychain::clear();
    if let Some(dir) = dir {
        let _ = fs::remove_file(dir.join(KEY_FILE));
    }
}

/// Atomic like the job results store: a temp file created 0600, then renamed over the old one.
fn write_private(path: &Path, data: &[u8]) -> io::Result<()> {
    fs::create_dir_all(path.parent().expect("the key file has a folder"))?;
    let tmp = path.with_extension(format!("{}.tmp", std::process::id()));
    let mut options = fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let result = (|| {
        let mut file = options.open(&tmp)?;
        file.write_all(data)?;
        file.sync_all()?;
        fs::rename(&tmp, path)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result
}

/// Tests never reach a real keychain.
#[cfg(test)]
mod keychain {
    pub fn store(_key: &str) -> bool {
        false
    }
    pub fn lookup() -> Option<String> {
        None
    }
    pub fn clear() {}
}

/// The platform's own keychain CLI. The key goes in on stdin, never as an argument. A store counts only when a
/// lookup reads the same key back, since neither tool's exit status is a promise.
#[cfg(not(test))]
mod keychain {
    use super::run;
    use std::process::Command;
    use std::time::Duration;

    /// Long enough for a person to answer a keyring unlock prompt.
    const LIMIT: Duration = Duration::from_secs(60);
    #[cfg(target_os = "macos")]
    const TOOL: &str = "/usr/bin/security";
    #[cfg(not(target_os = "macos"))]
    const TOOL: &str = "secret-tool";
    #[cfg(not(target_os = "macos"))]
    const ATTRIBUTES: [&str; 4] = ["service", "slice-jev", "account", "typesafe"];

    fn call(args: &[&str], input: &[u8]) -> Option<String> {
        let mut cmd = Command::new(TOOL);
        cmd.args(args);
        let out = run(cmd, input, LIMIT).ok().filter(|o| o.status.success())?;
        Some(String::from_utf8(out.stdout).ok()?.trim().to_string()).filter(|s| !s.is_empty())
    }

    pub fn store(key: &str) -> bool {
        #[cfg(target_os = "macos")]
        // `security -i` reads its command from stdin, so the key stays out of argv. `valid_key` rules out quotes.
        call(
            &["-i"],
            format!("add-generic-password -U -a slice -s \"Slice Jev\" -w \"{key}\"\n").as_bytes(),
        );
        #[cfg(not(target_os = "macos"))]
        call(
            &[["store", "--label", "Slice Jev"].as_slice(), &ATTRIBUTES].concat(),
            key.as_bytes(),
        );
        lookup().as_deref() == Some(key)
    }

    pub fn lookup() -> Option<String> {
        #[cfg(target_os = "macos")]
        return call(
            &[
                "find-generic-password",
                "-a",
                "slice",
                "-s",
                "Slice Jev",
                "-w",
            ],
            b"",
        );
        #[cfg(not(target_os = "macos"))]
        call(&[["lookup"].as_slice(), &ATTRIBUTES].concat(), b"")
    }

    pub fn clear() {
        #[cfg(target_os = "macos")]
        call(
            &["delete-generic-password", "-a", "slice", "-s", "Slice Jev"],
            b"",
        );
        #[cfg(not(target_os = "macos"))]
        call(&[["clear"].as_slice(), &ATTRIBUTES].concat(), b"");
    }
}

#[cfg(test)]
mod tests;
