//! AI jobs: runs a prompt through the preferred harness, read-only, and streams its events.
//! Each harness's own session protocol is spoken directly (Claude Code's stream-json, Codex's
//! app-server), so a job is a live session: progress while it works, an answer per turn,
//! another turn on request, and a cancel that stops the whole process group.
use crate::harness::{Harness, Tools};
use serde::{Deserialize, Serialize};
use std::{
    path::PathBuf,
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};

mod claude;
mod codex;
mod session;

pub use session::Job;

/// What the agent may do besides reading and searching files and running read-only Git.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Policy {
    ReadOnly,
    /// Also `gh pr view` and `gh pr diff`, for a pull request's own description and patch.
    ReadOnlyPr,
    /// The job runs in a clean copy of the default branch (`wiki::copy`), reads files there and nowhere else, and is kept
    /// out of `checkout`, the user's own: its files, its uncommitted and stashed work and its other branches. A copy or
    /// checkout whose path no rule can name refuses the job.
    ///
    /// This guards against a job that is talked into looking; it isn't a sandbox. Claude Code gets a list of allowed
    /// and denied paths and Git arguments, and a branch given by its bare name gets through. Codex takes no such list:
    /// it has only its read-only sandbox, which can read the whole disk.
    CleanCopy {
        checkout: PathBuf,
        /// Globs, from the copy's root, of files it isn't to read either. None may match a folder without all that is
        /// in it, as a rule for it would. One that no rule can hold is left to the prompt, and Git still shows what a
        /// commit holds: this is about what is wanted in a wiki, not a secret.
        skip: Vec<String>,
    },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct JobRequest {
    pub harness: Harness,
    /// `None`: the tool's own default.
    pub model: Option<String>,
    /// `None`: the tool's own default.
    pub effort: Option<String>,
    /// The absolute checkout root on the machine that runs the job.
    pub cwd: PathBuf,
    pub prompt: String,
    /// JSON schema for the final answer.
    pub schema: Option<serde_json::Value>,
    pub policy: Policy,
    /// Hard wall-clock limit for the whole session.
    pub limit_secs: u64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct JobOutput {
    /// The schema-shaped answer, when the tool returned one.
    pub structured: Option<serde_json::Value>,
    /// The final message text. It may hold near-JSON for the caller to repair.
    pub text: String,
    /// What the turn used, when the tool said.
    #[serde(default)]
    pub usage: Option<Usage>,
}

/// Tokens one turn used, as the tool reports them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Usage {
    /// Read for the first time, so not from the tool's cache.
    pub input: u64,
    pub cached: u64,
    pub output: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum JobErrorKind {
    NotInstalled,
    SignedOut,
    /// Quota, rate limit or overload.
    Limited,
    InvalidOutput,
    TimedOut,
    Cancelled,
    Failed,
}

/// `message` is one or two plain sentences, never raw tool output beyond a short quoted reason.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct JobError {
    pub kind: JobErrorKind,
    pub message: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum JobEvent {
    /// One line, at most 120 characters, with control and bidi characters removed.
    Progress(String),
    /// A turn's answer.
    Result(JobOutput),
    /// The session failed. No more turns.
    Error(JobError),
    /// The child process group is gone. Always the last event.
    Finished,
}

impl Tools {
    /// Starts a session in `request.cwd` and sends its first prompt.
    pub fn start_job(&self, request: JobRequest) -> Result<Job, JobError> {
        session::start(self, request)
    }

    /// One turn, blocking: progress lines go to `on_progress`, and the turn's output comes back
    /// once the session is closed. Setting `cancel` stops it.
    pub fn run_job(
        &self,
        request: JobRequest,
        cancel: &AtomicBool,
        mut on_progress: impl FnMut(&str),
    ) -> Result<JobOutput, JobError> {
        let harness = request.harness;
        if cancel.load(Ordering::Acquire) {
            return Err(error(harness, JobErrorKind::Cancelled, None));
        }
        let job = self.start_job(request)?;
        let outcome = loop {
            if cancel.load(Ordering::Acquire) {
                job.cancel();
                break Err(error(harness, JobErrorKind::Cancelled, None));
            }
            match job.next(Duration::from_millis(50)) {
                Some(JobEvent::Progress(line)) => on_progress(&line),
                Some(JobEvent::Result(output)) => break Ok(output),
                Some(JobEvent::Error(e)) => break Err(e),
                // The session always reports why a turn ended before it finishes.
                Some(JobEvent::Finished) => {
                    break Err(error(harness, JobErrorKind::Failed, None));
                }
                None => {}
            }
        };
        // The process group goes before the call returns: the tool exits once its input
        // closes, and a cancel kills it after the grace. Past the bound, dropping the job
        // cancels it.
        job.close();
        let until = Instant::now() + SETTLE;
        while job.next(until.saturating_duration_since(Instant::now())) != Some(JobEvent::Finished)
            && Instant::now() < until
        {}
        outcome
    }
}

/// How long [`Tools::run_job`] waits for the tool's process group to end before it returns.
const SETTLE: Duration = Duration::from_secs(3);

const SHELL_GUIDANCE: &str = "Shell access in this session is limited to an allowlist of read-only commands, \
and anything outside it is refused without a prompt. Run each command on its own \
as one simple invocation: no `&&`, `||`, `;`, pipes, redirects, `$(...)` or shell \
variables. If you need a value from one command (such as a merge-base sha), run it, \
read the output, then pass the literal value to the next command.";

/// The job's error for `kind`. `reason` is the tool's own short explanation, quoted only when
/// it is plain text that can't carry a credential.
pub(crate) fn error(harness: Harness, kind: JobErrorKind, reason: Option<&str>) -> JobError {
    let name = harness.name();
    let message = match kind {
        JobErrorKind::NotInstalled => format!(
            "{name} is not installed. Install it and make sure {} is on your PATH, then try again.",
            harness.binary()
        ),
        JobErrorKind::SignedOut => {
            format!("{name} is not signed in. Sign in to {name}, then try again.")
        }
        JobErrorKind::Limited => {
            format!("{name} is busy or over its usage limit. Try again later.")
        }
        JobErrorKind::InvalidOutput => format!("{name} did not return a usable answer."),
        JobErrorKind::TimedOut => format!("{name} took too long and was stopped."),
        JobErrorKind::Cancelled => "The job was cancelled.".into(),
        JobErrorKind::Failed => match reason.and_then(quotable) {
            Some(reason) => format!("{name} stopped with an error: \u{201c}{reason}\u{201d}"),
            None => format!("{name} stopped with an error."),
        },
    };
    JobError { kind, message }
}

/// The limit error names the limit, so the person knows how long it ran.
pub(crate) fn timed_out(harness: Harness, limit_secs: u64) -> JobError {
    let limit = match limit_secs {
        60 => "1 minute".to_owned(),
        s if s % 60 == 0 => format!("{} minutes", s / 60),
        1 => "1 second".to_owned(),
        s => format!("{s} seconds"),
    };
    JobError {
        kind: JobErrorKind::TimedOut,
        message: format!(
            "{} took longer than {limit} and was stopped.",
            harness.name()
        ),
    }
}

/// A reason is quoted only when it is plain words: letters, digits, spaces and basic
/// punctuation, with no long run of token-like characters and no URL carrying a user.
fn quotable(reason: &str) -> Option<String> {
    let reason = clean(reason, 120);
    let plain = reason.chars().all(|c| {
        c.is_alphanumeric()
            || c == ' '
            || ".,:;!?'\"()-_/@\u{2018}\u{2019}\u{201c}\u{201d}".contains(c)
    });
    let mut run = 0;
    let long_run = reason.chars().any(|c| {
        run = if c.is_ascii_alphanumeric() || "+/=_-".contains(c) {
            run + 1
        } else {
            0
        };
        run >= 20
    });
    let url_user = reason
        .split(' ')
        .any(|word| word.contains("://") && word.contains('@'));
    if !plain || long_run || url_user {
        return None;
    }
    let lower = reason.to_ascii_lowercase();
    let secret = [
        "bearer",
        "sk-",
        "token",
        "key",
        "authorization",
        "password",
        "secret",
    ]
    .iter()
    .any(|s| lower.contains(s));
    (!reason.is_empty() && !secret).then_some(reason)
}

/// The kind an error text describes, if it names one: a sign-in problem or a limit.
pub(crate) fn classify(text: &str) -> Option<JobErrorKind> {
    let t = text.to_ascii_lowercase();
    const SIGNED_OUT: &[&str] = &[
        "not logged in",
        "not signed in",
        "/login",
        "log in again",
        "login required",
        "unauthorized",
        "authentication",
        "invalid api key",
        "oauth token",
        "status 401",
        " 401",
    ];
    const LIMITED: &[&str] = &[
        "429",
        "529",
        "overloaded",
        "rate limit",
        "rate_limit",
        "ratelimit",
        "quota",
        "usage limit",
        "usagelimit",
        "too many requests",
    ];
    if SIGNED_OUT.iter().any(|s| t.contains(s)) {
        Some(JobErrorKind::SignedOut)
    } else if LIMITED.iter().any(|s| t.contains(s)) {
        Some(JobErrorKind::Limited)
    } else {
        None
    }
}

/// Untrusted text as one line: control, bidi and other invisible characters dropped, whitespace
/// runs collapsed to one space, at most `max` characters.
pub(crate) fn clean(text: &str, max: usize) -> String {
    let hidden = |c: char| invisible(c) || matches!(c, '\u{2028}' | '\u{2029}');
    let mut out = String::new();
    let mut space = false;
    for c in text.chars() {
        if hidden(c) {
            continue;
        }
        if c.is_whitespace() || c.is_control() {
            space = !out.is_empty();
            continue;
        }
        if out.chars().count() + usize::from(space) >= max {
            break;
        }
        if space {
            out.push(' ');
            space = false;
        }
        out.push(c);
    }
    out
}

/// Unicode's default-ignorable code points (bidi controls, zero-width and joiner characters,
/// variation selectors, tag characters …): drawn as nothing, so they can hide what text says.
/// Slice's other checks of untrusted text use the same table.
pub fn invisible(c: char) -> bool {
    matches!(
        c,
        '\u{ad}'
            | '\u{34f}'
            | '\u{61c}'
            | '\u{115f}'..='\u{1160}'
            | '\u{17b4}'..='\u{17b5}'
            | '\u{180b}'..='\u{180f}'
            | '\u{200b}'..='\u{200f}'
            | '\u{202a}'..='\u{202e}'
            | '\u{2060}'..='\u{206f}'
            | '\u{3164}'
            | '\u{fe00}'..='\u{fe0f}'
            | '\u{feff}'
            | '\u{ffa0}'
            | '\u{fff0}'..='\u{fff8}'
            | '\u{1bca0}'..='\u{1bca3}'
            | '\u{1d173}'..='\u{1d17a}'
            | '\u{e0000}'..='\u{e0fff}'
    )
}

/// A progress line: `"<Tool>: <detail>"`, a path inside the checkout shown relative to it.
pub(crate) fn progress(tool: &str, detail: Option<&str>, cwd: &str) -> String {
    match detail.map(str::trim).filter(|d| !d.is_empty()) {
        Some(detail) => {
            let detail = detail
                .strip_prefix(cwd)
                .and_then(|d| d.strip_prefix('/'))
                .filter(|d| !d.is_empty())
                .unwrap_or(detail);
            clean(&format!("{tool}: {detail}"), 120)
        }
        None => clean(tool, 120),
    }
}

/// A model or effort name is a plain token, so it can't read as another flag.
fn token(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 100
        && !s.starts_with('-')
        && s.bytes().all(|b| {
            b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_' | b':' | b'/' | b'[' | b']')
        })
}

#[cfg(all(test, unix))]
mod tests;
