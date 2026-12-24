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
use slice_core::job::{JobError, JobOutput, Usage};
use slice_core::protocol::{Request, Response};
use slice_core::wiki::copy::CleanCopy;
use slice_core::wiki::files::Excerpt;
use slice_core::wiki::plan::{Outline, PAGE_LIMIT, Worked};
use slice_core::wiki::write::WrittenPage;
use slice_core::wiki::{Lines, Source};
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
        (
            Q::Job { .. } | Q::Conversation { .. } | Q::WikiPlan { .. } | Q::WikiPage { .. },
            A::JobProgress(line),
        ) if progress(&line) => A::JobProgress(line),
        (Q::Job { .. }, A::Job(r)) => A::Job(answered(r, output)?),
        (Q::Context { paths, .. }, A::Context(r)) => A::Context(valid(r, |c| context(c, paths))?),
        (Q::WorktreePatch { .. }, A::WorktreePatch(r)) => A::WorktreePatch(valid(r, |f| diffs(f))?),
        (Q::Conversation { .. }, A::Answer(o)) if output(&o) => A::Answer(o),
        (Q::Conversation { .. }, A::Conversation(r)) => A::Conversation(answered(r, |_| true)?),
        (Q::Turn { .. }, A::Turn(r)) => A::Turn(valid(r, |_| true)?),
        (Q::Close { .. }, A::Closed) => A::Closed,
        (Q::RunCommand { .. }, A::RunCommand(r)) => A::RunCommand(valid(r, command)?),
        // It goes on a connector's command line as one word.
        (Q::Session { .. }, A::Session(r)) => A::Session(valid(r, |id| {
            id.as_deref().is_none_or(slice_core::context::session_id)
        })?),
        (Q::Commits { .. }, A::Commits(r)) => A::Commits(valid(r, |c| commits(c))?),
        (Q::WikiCopy { .. }, A::WikiCopy(r)) => A::WikiCopy(valid(r, clean_copy)?),
        (Q::WikiRemove { .. }, A::WikiRemove(r)) => A::WikiRemove(valid(r, |_| true)?),
        (Q::WikiPlan { .. }, A::WikiPlan(w)) => A::WikiPlan(worked(w, outline)?),
        (Q::WikiPage { .. }, A::WikiPage(w)) => A::WikiPage(worked(w, page)?),
        (Q::WikiLines { lines, .. }, A::WikiLines(r)) => {
            A::WikiLines(valid(r, |e| excerpt(e, lines))?.map(shown))
        }
        _ => return None,
    })
}

fn valid<T>(result: Result<T>, ok: impl Fn(&T) -> bool) -> Option<Result<T>> {
    match result {
        Ok(value) => ok(&value).then_some(Ok(value)),
        Err(e) => Some(Err(bounded(e))),
    }
}

/// [`valid`] for a job, whose error has a kind.
fn answered<T>(
    result: std::result::Result<T, JobError>,
    ok: impl Fn(&T) -> bool,
) -> Option<std::result::Result<T, JobError>> {
    match result {
        Ok(value) => ok(&value).then_some(Ok(value)),
        Err(e) => Some(Err(JobError {
            message: bounded(e.message),
            ..e
        })),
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

/// A number Slice adds up over many jobs without overflowing: tokens, or seconds.
fn addable(n: u64) -> bool {
    n <= 1 << 40
}

fn usage(usage: &Option<Usage>) -> bool {
    usage
        .is_none_or(|u| [u.input, u.cached, u.output].into_iter().all(addable))
}

fn output(output: &JobOutput) -> bool {
    usage(&output.usage)
}

/// A wiki request's jobs, and its result when there is one. The most jobs one request runs is far below 100.
fn worked<T>(w: Worked<T>, ok: impl Fn(&T) -> bool) -> Option<Worked<T>> {
    let jobs = w.jobs.len() <= 100 && w.jobs.iter().all(|j| addable(j.secs) && usage(&j.usage));
    Some(Worked {
        result: answered(w.result, ok)?,
        jobs: jobs.then_some(w.jobs)?,
    })
}

fn clean_copy(c: &CleanCopy) -> bool {
    c.repo.is_absolute()
        && c.root.is_absolute()
        && sha(&c.commit)
        && !c.branch.is_empty()
        && plain(&c.branch, 255)
}

/// The most entries in any list of a wiki reply, well above what a page of any length needs.
const ENTRIES: usize = 1000;
/// The longest page body, in characters.
const BODY: usize = 200_000;
/// The longest sentence or quote, in characters.
const SENTENCE: usize = 20_000;

/// One line that names something: a title, a group, a question.
fn name(s: &str) -> bool {
    !s.trim().is_empty() && plain(s, 1000)
}

/// Markdown or a quote from a file: bounded, and no control characters but tabs and line ends.
fn prose(s: &str, max: usize) -> bool {
    s.chars().count() <= max
        && !s
            .chars()
            .any(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t'))
}

/// A path from the repository's root that stays below it and reads as what it is.
fn inside(path: &str) -> bool {
    !path.is_empty()
        && plain(path, 4096)
        && !path.chars().any(slice_core::job::invisible)
        && !path.starts_with('/')
        && path.split('/').all(|part| part != "..")
}

fn outline(o: &Outline) -> bool {
    plain(&o.project_kind, 1000)
        && o.pages.len() <= PAGE_LIMIT
        && o.pages.iter().all(|p| {
            name(&p.title)
                && name(&p.group)
                && p.questions.len() <= 100
                && p.questions.iter().all(|q| name(q))
                && p.start_from.len() <= ENTRIES
                && p.start_from.iter().all(|path| inside(path))
        })
        && o.left_out.len() <= 100
        && o.left_out.iter().all(|l| plain(&l.reason, 1000))
}

fn page(p: &WrittenPage) -> bool {
    prose(&p.body, BODY)
        && [p.sources.len(), p.reasons.len(), p.gaps.len(), p.removed.len()]
            .iter()
            .all(|n| *n <= ENTRIES)
        && p.sources
            .iter()
            .all(|(id, s)| !id.is_empty() && plain(id, 100) && source(s))
        && p.reasons.iter().all(|r| {
            prose(&r.text, SENTENCE)
                && prose(&r.quote, SENTENCE)
                && plain(&r.source, 100)
                && r.comment.as_ref().is_none_or(cited)
        })
        && p.gaps.iter().all(|gap| prose(gap, SENTENCE))
        && p.removed
            .iter()
            .all(|r| prose(&r.sentence, SENTENCE) && prose(&r.instead, SENTENCE))
}

fn source(s: &Source) -> bool {
    match s {
        Source::Code(lines) | Source::Document(lines) => cited(lines),
        Source::PullRequest { .. } => true,
        Source::Commit { id } => sha(id),
        Source::Note(note) => {
            prose(&note.text, SENTENCE) && plain(&note.by, 1000) && plain(&note.on, 100)
        }
    }
}

fn cited(l: &Lines) -> bool {
    inside(&l.path)
        && l.start >= 1
        && l.start <= l.end
        && u64::from(l.end) <= LINES
        && plain(&l.hash, 128)
        && sha(&l.commit)
}

/// Within what `slice_core::wiki::files::excerpt` gives for `asked`.
fn excerpt(e: &Excerpt, asked: &Lines) -> bool {
    e.first >= 1
        && e.first <= asked.start.max(1)
        && e.lines.len() <= 400
        && e.lines.iter().all(|line| line.chars().count() <= 2000)
}

/// A file may hold any control character. Each but a tab shows as a mark, so none can change how the rest reads.
fn shown(e: Excerpt) -> Excerpt {
    let mark = |c: char| if c.is_control() && c != '\t' { '\u{fffd}' } else { c };
    Excerpt {
        lines: e.lines.iter().map(|l| l.chars().map(mark).collect()).collect(),
        ..e
    }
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
