//! Checks on a reply beyond parsing. The app slices shas for display and expands hunks
//! against a file's lines, so a reply must hold real shas and hunks that fit their file;
//! one that doesn't is garbled and ends the connection.
use crate::local::{Result, Snapshot};
use crate::state::{FileDiff, FileStat};
use slice_core::Commit;
use slice_core::context::RepoContext;
use slice_core::exec::{CommandOutput, OUTPUT_CAP};
use slice_core::harness::HarnessStatus;
use slice_core::inbox::Checkout;
use slice_core::job::JobError;
use slice_core::protocol::{Request, Response};
use std::collections::HashMap;

/// The largest hunk start allowed when the file's text isn't in the reply: well inside
/// `u32`, so the diff view's line arithmetic can't overflow.
const LINES: u64 = 1 << 31;

/// `response` with its error text bounded, or `None` when it doesn't answer `request` or
/// fails the checks below.
pub fn check(request: &Request, response: Response) -> Option<Response> {
    use {Request as Q, Response as A};
    Some(match (request, response) {
        (Q::Hello { .. }, hello @ A::Hello { .. }) => hello,
        (Q::Snapshot { .. }, A::Snapshot(r)) => A::Snapshot(valid(r, snapshot)?),
        (Q::Apply { .. }, A::Apply(r)) => A::Apply(valid(r, |_| true)?),
        (Q::Patch { .. }, A::Patch(r)) => A::Patch(valid(r, |f| diffs(f))?),
        (Q::BranchPatch { .. }, A::BranchPatch(r)) => A::BranchPatch(valid(r, |f| diffs(f))?),
        (Q::Stats { .. }, A::Stats(r)) => A::Stats(valid(r, stats)?),
        (Q::Prepare { .. }, A::Prepare(r)) => A::Prepare(valid(r, |p| p.is_absolute())?),
        (Q::Checkout { .. }, A::Checkout(r)) => A::Checkout(valid(r, checkout)?),
        (Q::Push { .. }, A::Push(r)) => A::Push(valid(r, |_| true)?),
        (Q::Dirty { .. }, A::Dirty(r)) => A::Dirty(valid(r, |_| true)?),
        // The branch name is shown in a toast: one short line.
        (Q::CheckOutPr { .. }, A::CheckOutPr(r)) => A::CheckOutPr(valid(r, |b| {
            !b.is_empty() && b.len() <= 255 && !b.chars().any(char::is_control)
        })?),
        (Q::Harness { .. }, A::Harness(r)) => A::Harness(valid(r, harness)?),
        // A link Slice may open in the browser, or a code it may show: nothing else crosses.
        (Q::SignIn { .. }, A::Prompt(p)) if p.valid() => A::Prompt(p),
        (Q::SignIn { .. }, A::SignIn(r)) => A::SignIn(valid(r, |_| true)?),
        (Q::Cancel { .. }, A::Cancelled) => A::Cancelled,
        // Shown as a line under the running guide: one plain line that can't read differently.
        (Q::Job { .. }, A::JobProgress(line)) if progress(&line) => A::JobProgress(line),
        (Q::Job { .. }, A::Job(r)) => A::Job(r.map_err(|e| JobError {
            message: bounded(e.message),
            ..e
        })),
        (Q::Context { paths, .. }, A::Context(r)) => A::Context(valid(r, |c| context(c, paths))?),
        (Q::WorktreePatch { .. }, A::WorktreePatch(r)) => A::WorktreePatch(valid(r, |f| diffs(f))?),
        (Q::Conversation { .. }, A::JobProgress(line)) if progress(&line) => A::JobProgress(line),
        (Q::Conversation { .. }, A::Answer(output)) => A::Answer(output),
        (Q::Conversation { .. }, A::Conversation(r)) => A::Conversation(r.map_err(|e| JobError {
            message: bounded(e.message),
            ..e
        })),
        (Q::Turn { .. }, A::Turn(r)) => A::Turn(valid(r, |_| true)?),
        (Q::Close { .. }, A::Closed) => A::Closed,
        (Q::RunCommand { .. }, A::RunCommand(r)) => A::RunCommand(valid(r, command)?),
        // It goes on a connector's command line as one word.
        (Q::Session { .. }, A::Session(r)) => A::Session(valid(r, |id| {
            id.as_deref().is_none_or(slice_core::context::session_id)
        })?),
        (Q::Commits { .. }, A::Commits(r)) => A::Commits(valid(r, |c| commits(c))?),
        _ => return None,
    })
}

fn valid<T>(result: Result<T>, ok: impl Fn(&T) -> bool) -> Option<Result<T>> {
    match result {
        Ok(value) => ok(&value).then_some(Ok(value)),
        Err(e) => Some(Err(bounded(e))),
    }
}

/// Error text from the host is shown as it is, but never at any length.
pub fn bounded(text: String) -> String {
    if text.chars().count() <= 1000 {
        text
    } else {
        text.chars().take(1000).collect::<String>() + "…"
    }
}

/// A full Git object id: SHA-1 or SHA-256 in hex.
fn sha(s: &str) -> bool {
    matches!(s.len(), 40 | 64) && s.bytes().all(|b| b.is_ascii_hexdigit())
}

fn snapshot(s: &Snapshot) -> bool {
    // `current` indexes `branches`; an unborn branch has no head yet.
    s.current < s.branches.len()
        // The open repository is keyed by this root.
        && s.target.root.is_absolute()
        && (s.target.head.is_empty() || sha(&s.target.head))
        && s.commits.iter().all(|c| {
            sha(&c.sha) && diffs(&c.files) && c.stats.as_deref().is_none_or(counts)
        })
        && s.tags.iter().all(|t| sha(&t.sha))
        && s.stashes.iter().all(|st| diffs(&st.files))
        && s.changes
            .iter()
            .flat_map(|e| [&e.staged, &e.unstaged])
            .flatten()
            .all(diff)
}

/// Text from the host that Slice shows or compares: bounded, one line, no control characters.
fn plain(s: &str, max: usize) -> bool {
    s.chars().count() <= max && !s.chars().any(char::is_control)
}

/// A job's progress line: what the host's `slice_core::job` makes of the tool's own output.
fn progress(line: &str) -> bool {
    let hidden = |c: char| {
        c.is_control() || matches!(c, '\u{2028}' | '\u{2029}') || slice_core::job::invisible(c)
    };
    !line.trim().is_empty() && line.chars().count() <= 120 && !line.chars().any(hidden)
}

/// Within the limits `slice_core::context` keeps, naming only files Slice asked about.
fn context(c: &RepoContext, asked: &[String]) -> bool {
    c.glossary
        .as_deref()
        .is_none_or(|g| g.chars().count() <= 4_000)
        && c.generated.iter().all(|p| asked.contains(p))
        && c.plan
            .as_ref()
            .is_none_or(|p| p.text.chars().count() <= 20_000)
}

/// Within what `slice_core::exec` keeps: each byte it read is at most one character.
fn command(output: &CommandOutput) -> bool {
    [&output.stdout, &output.stderr]
        .iter()
        .all(|s| s.chars().count() <= OUTPUT_CAP)
}

/// What `slice_core::read::commits` gives: at most 100 commits with real shas and no files.
fn commits(commits: &[Commit]) -> bool {
    commits.len() <= 100
        && commits
            .iter()
            .all(|c| sha(&c.sha) && c.files.is_empty() && c.stats.is_none())
}

fn checkout(c: &Checkout) -> bool {
    c.path.is_absolute()
        && (c.head.is_empty() || sha(&c.head))
        && [&c.origin, &c.push, &c.branch]
            .iter()
            .all(|s| plain(s, 4096))
}

fn harness(status: &HarnessStatus) -> bool {
    match status {
        HarnessStatus::SignedIn(label) => !label.is_empty() && plain(label, 200),
        HarnessStatus::NotInstalled | HarnessStatus::SignedOut => true,
    }
}

fn diffs(files: &[FileDiff]) -> bool {
    files.iter().all(diff)
}

fn stats(stats: &HashMap<String, Vec<FileStat>>) -> bool {
    stats.iter().all(|(s, files)| sha(s) && counts(files))
}

/// Line counts History cards can add up without overflowing.
fn counts(files: &[FileStat]) -> bool {
    let count = |n: usize| n as u64 <= LINES;
    files
        .iter()
        .all(|f| count(f.additions) && count(f.deletions))
}

/// Every hunk starts inside its file. With the file's text (`head`) known, the new side
/// starts at most one line past its end, and the old side inside the old file, which is
/// at most `head` plus the lines the diff removes.
fn diff(d: &FileDiff) -> bool {
    let (old_max, new_max) = match &d.head {
        Some(head) => {
            let lines = head.split_terminator('\n').count() as u64;
            (lines + d.unified.lines().count() as u64 + 1, lines + 1)
        }
        None => (LINES, LINES),
    };
    d.unified
        .lines()
        .filter(|l| l.starts_with("@@"))
        .map(starts)
        .all(|(old, new)| old <= old_max && new <= new_max)
}

/// `(a, c)` from `@@ -a,b +c,d @@`. A number that doesn't parse counts as 0, as it does in
/// the diff view.
fn starts(header: &str) -> (u64, u64) {
    let inner = header.trim_start_matches('@');
    let inner = &inner[..inner.find("@@").unwrap_or(inner.len())];
    let (mut old, mut new) = (0, 0);
    for part in inner.split_whitespace() {
        let n = |p: &str| {
            p.split(',')
                .next()
                .and_then(|v| v.parse().ok())
                .unwrap_or(0)
        };
        if let Some(p) = part.strip_prefix('-') {
            old = n(p);
        } else if let Some(p) = part.strip_prefix('+') {
            new = n(p);
        }
    }
    (old, new)
}
