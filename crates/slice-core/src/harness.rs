//! Harness CLIs (Codex, Claude Code) run on the machine that holds the repository. The process
//! rules live here so the Slice server applies the same ones as Slice: fixed search paths,
//! a cleared environment, `/` as the working directory, bounded output and process-group kill.
use crate::Result;
use serde::{Deserialize, Serialize};
use serde_json::Value;
#[cfg(any(test, feature = "fixture"))]
use std::path::Path;
use std::{sync::atomic::AtomicBool, time::Duration};

mod process;
pub use process::{FAILED, fallback_bin_dirs, run, run_opening_browser, spawn};

/// How long a status check may take.
pub const CHECK: Duration = Duration::from_secs(20);
/// How long a sign-in may take: a person reads a code and types it in a browser.
pub const SIGN_IN: Duration = Duration::from_secs(15 * 60);
const CLAUDE_ERROR: &str =
    "Cannot verify Claude Code. Run claude auth status in a terminal, then try again.";

/// Wiki pages on disk name these: adding or renaming one needs a new [`crate::wiki::VERSION`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Harness {
    Codex,
    Claude,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum HarnessStatus {
    NotInstalled,
    SignedOut,
    SignedIn(String),
}

/// A sign-in line worth relaying: a link to open or a one-time code to type.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Prompt {
    Url(String),
    Code(String),
}

impl Prompt {
    /// Whether Slice may relay this prompt: a link it may open or a code it may show. Every
    /// byte of a link is printable ASCII, so no invisible or bidi character can make the link
    /// shown read differently from the one that opens.
    pub fn valid(&self) -> bool {
        match self {
            Prompt::Url(url) => link(url),
            Prompt::Code(code) => code_shaped(code),
        }
    }
}

fn link(s: &str) -> bool {
    s.len() > "https://".len()
        && s.len() <= 2048
        && s.starts_with("https://")
        && s.bytes().all(|b| b.is_ascii_graphic())
}

fn code_shaped(s: &str) -> bool {
    (4..=16).contains(&s.len())
        && s.bytes()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'-')
}

/// `dddd-dd-dd`: a date in a sign-in line, not a code.
fn date(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() == 10
        && b.iter().enumerate().all(|(i, c)| {
            if i == 4 || i == 7 {
                *c == b'-'
            } else {
                c.is_ascii_digit()
            }
        })
}

impl Harness {
    pub fn binary(self) -> &'static str {
        match self {
            Self::Codex => "codex",
            Self::Claude => "claude",
        }
    }

    /// Arguments for a sign-in that needs no browser on this machine, if the CLI has one.
    pub fn device_sign_in(self) -> Option<&'static [&'static str]> {
        match self {
            Self::Codex => Some(&["login", "--device-auth"]),
            Self::Claude => None,
        }
    }

    /// What a person runs in a terminal on the host when Slice can't sign in for them.
    pub fn terminal_command(self) -> &'static str {
        match self {
            Self::Codex => "codex login --device-auth",
            Self::Claude => "claude auth login",
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Codex => "Codex",
            Self::Claude => "Claude Code",
        }
    }
}

/// Finds and runs harness CLIs. Tests use [`Tools::fixture`], which never looks at PATH.
#[derive(Clone, Debug)]
pub struct Tools {
    #[cfg(any(test, feature = "fixture"))]
    fixture: Option<std::path::PathBuf>,
}

impl Tools {
    /// This computer's installed CLIs, found on fixed search paths.
    pub fn system() -> Tools {
        Tools {
            #[cfg(any(test, feature = "fixture"))]
            fixture: None,
        }
    }

    /// Only the executables in `dir`, run with `dir` as HOME. A relative or missing `dir` has
    /// no tools at all.
    #[cfg(any(test, feature = "fixture"))]
    pub fn fixture(dir: &Path) -> Tools {
        Tools {
            fixture: Some(dir.to_owned()),
        }
    }

    /// Only an explicit signed-out answer is `SignedOut`, the one state that permits a new
    /// sign-in. Anything unexpected is an error that never repeats the tool's output.
    pub fn status(&self, harness: Harness, cancel: &AtomicBool) -> Result<HarnessStatus> {
        let Some(cmd) = self.command(harness.binary()) else {
            return Ok(HarnessStatus::NotInstalled);
        };
        let args: &[&str] = match harness {
            Harness::Codex => &["login", "status"],
            Harness::Claude => &["auth", "status"],
        };
        let output = run(cmd, args, self.timeout(CHECK), cancel, |_| {})?;
        let success = output.status.success();
        match harness {
            Harness::Codex => {
                // Codex writes its mode to stderr and does not identify the ChatGPT user.
                let message = String::from_utf8_lossy(&output.stderr);
                let stdout = String::from_utf8_lossy(&output.stdout);
                let mut lines = message
                    .lines()
                    .chain(stdout.lines())
                    .map(str::trim)
                    .filter(|line| !line.is_empty() && !line.starts_with("WARNING:"));
                match (lines.next(), lines.next(), output.status.code()) {
                    (Some("Logged in using ChatGPT" | "Logged in with ChatGPT"), None, Some(0)) => {
                        return Ok(HarnessStatus::SignedIn("ChatGPT".into()));
                    }
                    (Some("Not logged in"), None, Some(1)) => return Ok(HarnessStatus::SignedOut),
                    _ => {}
                }
                Err(if success {
                    "Codex uses a different sign-in method. Connect ChatGPT in Codex first. Your current login is unchanged."
                } else {
                    "Cannot verify Codex. Run codex login status in a terminal, then try again."
                }.into())
            }
            Harness::Claude => {
                let value: Value =
                    serde_json::from_slice(&output.stdout).map_err(|_| CLAUDE_ERROR)?;
                match (value["loggedIn"].as_bool(), output.status.code()) {
                    (Some(false), Some(1))
                        if value["authMethod"].is_null() || value["authMethod"] == "none" =>
                    {
                        Ok(HarnessStatus::SignedOut)
                    }
                    (Some(true), Some(0)) => {
                        let method = match value["authMethod"].as_str() {
                            Some("claude.ai" | "oauth_token") => "Claude Code",
                            Some("api_key") => "Claude Code (API key)",
                            Some("third_party") => "Claude Code (third party)",
                            _ => return Err(CLAUDE_ERROR.into()),
                        };
                        if value["email"].is_null() {
                            return Ok(HarnessStatus::SignedIn(method.into()));
                        }
                        let email = value["email"]
                            .as_str()
                            .filter(|s| valid_email(s))
                            .ok_or(CLAUDE_ERROR)?;
                        Ok(HarnessStatus::SignedIn(email.to_owned()))
                    }
                    _ => Err(CLAUDE_ERROR.into()),
                }
            }
        }
    }

    /// Runs the harness's browserless sign-in, handing each distinct link or code it prints
    /// to `prompt` once. A harness without one is an error naming the terminal command.
    pub fn sign_in(
        &self,
        harness: Harness,
        cancel: &AtomicBool,
        mut prompt: impl FnMut(Prompt),
    ) -> Result<()> {
        let (name, command) = (harness.name(), harness.terminal_command());
        let args = harness.device_sign_in().ok_or_else(|| {
            format!("{name} signs in through a browser on the computer it runs on. Run {command} there in a terminal, then refresh.")
        })?;
        let cmd = self.command(harness.binary()).ok_or_else(|| {
            format!(
                "Install {name} and make sure {} is on your PATH. Then try again.",
                harness.binary()
            )
        })?;
        let mut seen = Vec::new();
        // A control sequence can change how every later line looks, so after one nothing
        // more is relayed.
        let mut plain = true;
        let output = run(cmd, args, self.sign_in_timeout(), cancel, |line| {
            plain &= shown(line).is_some();
            if plain
                && let Some(p) = classify(line)
                && !seen.contains(&p)
            {
                seen.push(p.clone());
                prompt(p);
            }
        })?;
        if output.status.success() {
            return Ok(());
        }
        Err(format!(
            "{name} sign-in did not finish. Try again or run {command} in a terminal."
        ))
    }

    /// [`SIGN_IN`], or 30 seconds with a fixture: long enough for a test to answer or cancel
    /// the prompt, short enough that a test of a hung sign-in ends.
    pub fn sign_in_timeout(&self) -> Duration {
        #[cfg(any(test, feature = "fixture"))]
        if self.fixture.is_some() {
            return SIGN_IN.min(Duration::from_secs(30));
        }
        SIGN_IN
    }

    /// `timeout`, or one second with a fixture, so a test of a hung tool stays quick.
    pub fn timeout(&self, timeout: Duration) -> Duration {
        #[cfg(any(test, feature = "fixture"))]
        if self.fixture.is_some() {
            return timeout.min(Duration::from_secs(1));
        }
        timeout
    }
}

/// The link or one-time code a sign-in line carries, if any. Sign-in output is untrusted text:
/// only a [`Prompt::valid`] `https://` link is a link, and a code is a standalone token of 4 to
/// 16 characters of `A-Z`, `0-9` and `-` that has a dash inside it, or a digit and stands on a
/// line with the word "code", and isn't a date or a rule of dashes. A link wins over a code on
/// the same line. A line with any control character but [`shown`]'s colours has neither.
pub fn classify(line: &str) -> Option<Prompt> {
    let line = &shown(line)?;
    const TRIM: &[char] = &[
        '.', ',', ';', ':', '!', '?', '(', ')', '[', ']', '<', '>', '"', '\'', '`',
    ];
    let tokens = || line.split_whitespace().map(|t| t.trim_matches(TRIM));
    if let Some(url) = tokens().find(|t| link(t)) {
        return Some(Prompt::Url(url.to_owned()));
    }
    let label = |t: &str| t.eq_ignore_ascii_case("code");
    let labelled = tokens().any(label);
    tokens()
        .find(|t| {
            code_shaped(t)
                && !t.starts_with('-')
                && !t.ends_with('-')
                && !date(t)
                && !label(t)
                && (t.contains('-') || labelled && t.bytes().any(|b| b.is_ascii_digit()))
        })
        .map(|t| Prompt::Code(t.to_owned()))
}

/// `line` as a terminal shows it, if its only control characters are tabs, a final carriage
/// return and the few colour codes Codex uses around its device link and code (`ESC [ … m`
/// with normal, bold, dim, grey or blue). Anything else, or a character that reorders, hides
/// or breaks text (bidi controls, zero-width characters, line separators), could make a
/// terminal show something else, so a line that holds it is not trusted to show what it says.
fn shown(line: &str) -> Option<String> {
    const COLOURS: &[&str] = &["", "0", "1", "2", "22", "39", "90", "94"];
    let line = line.strip_suffix('\r').unwrap_or(line);
    let mut out = String::with_capacity(line.len());
    let mut rest = line;
    while let Some(at) = rest.find('\x1b') {
        out.push_str(&rest[..at]);
        let (params, after) = rest[at..].strip_prefix("\x1b[")?.split_once('m')?;
        if !params.split(';').all(|p| COLOURS.contains(&p)) {
            return None;
        }
        rest = after;
    }
    out.push_str(rest);
    let hidden = |c: char| {
        c.is_control() && c != '\t'
            || matches!(c, '\u{61c}' | '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}')
            || matches!(c, '\u{2060}'..='\u{2069}' | '\u{feff}')
    };
    (!out.chars().any(hidden)).then_some(out)
}

// Display a plain email address only. An OAuth URL can also contain an @.
fn valid_email(s: &str) -> bool {
    let Some((user, domain)) = s.split_once('@') else {
        return false;
    };
    s.len() <= 254
        && !user.is_empty()
        && user.len() <= 64
        && user.bytes().all(|b| {
            b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_' | b'+' | 0x27 | b'%')
        })
        && domain.split('.').all(|part| {
            !part.is_empty()
                && part.len() <= 63
                && !part.starts_with('-')
                && !part.ends_with('-')
                && part.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        })
}

#[cfg(all(test, unix))]
pub(crate) mod tests;
