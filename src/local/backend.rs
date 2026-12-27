//! The one seam between the app and the Git layer. A local repository runs it in
//! process; a remote one runs it in its host's Slice server.
use super::{Action, Result, Snapshot, Target};
use crate::remote::{Client, Host};
use crate::state::{FileDiff, FileStat};
use serde::{Deserialize, Serialize};
use slice_core::context::RepoContext;
use slice_core::find::Listing;
use slice_core::harness::{self, Harness, HarnessStatus, Prompt};
use slice_core::inbox::{Checkout, PrHead};
use slice_core::job::{JobError, JobErrorKind, JobOutput, JobRequest};
use slice_core::protocol::{self, Request, Response};
use slice_core::wiki::Lines;
use slice_core::wiki::copy::CleanCopy;
use slice_core::wiki::files::Excerpt;
use slice_core::wiki::judge::{self, JudgeRequest, Judged};
use slice_core::wiki::plan::{self, Outline, PlanRequest, Worked};
use slice_core::wiki::revise::{self, ReviseRequest, Revised};
use slice_core::wiki::write::{self, PageRequest, WrittenPage};
use slice_core::worktree::Open;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

#[derive(Clone)]
pub enum Backend {
    Local,
    Remote(Arc<Client>),
}

impl Backend {
    /// (Re)connect when needed. Open, select and Refresh call it in the job thread before
    /// `snapshot`; the reload after an action doesn't, so a lost connection shows as an error.
    pub fn connect(&self) -> Result<()> {
        match self {
            Self::Local => Ok(()),
            Self::Remote(c) => c.connect(),
        }
    }

    /// Runs `request` on the repository's machine: in process, or in its host's Slice server.
    fn call(&self, request: Request) -> Result<Response> {
        let start = crate::profiler::is_recording().then(std::time::Instant::now);
        let req_meta = start.map(|_| backend_request_meta(self, &request));
        let result = match self {
            Self::Local => Ok(protocol::answer(request)),
            Self::Remote(c) => c.request(request),
        };
        if let (Some(start), Some((name, req_detail))) = (start, req_meta) {
            let ms = start.elapsed().as_secs_f64() * 1000.0;
            let resp_detail = match &result {
                Ok(resp) => backend_response_meta(resp),
                Err(e) => format!("err: {e}"),
            };
            let detail = if resp_detail.is_empty() {
                req_detail
            } else if req_detail.is_empty() {
                resp_detail
            } else {
                format!("{req_detail} -> {resp_detail}")
            };
            crate::profiler::event_timed(crate::profiler::FlowCategory::Backend, name, detail, ms);
        }
        result
    }

    pub fn snapshot(&self, path: &Path) -> Result<Snapshot> {
        match self.call(Request::Snapshot {
            path: path.to_owned(),
        })? {
            Response::Snapshot(r) => r,
            _ => Err(UNEXPECTED.into()),
        }
    }

    pub fn apply(&self, target: &Target, action: &Action) -> Result<()> {
        match self.call(Request::Apply {
            target: target.clone(),
            action: action.clone(),
        })? {
            Response::Apply(r) => r,
            _ => Err(UNEXPECTED.into()),
        }
    }

    pub fn patch(&self, root: &Path, sha: &str) -> Result<Vec<FileDiff>> {
        match self.call(Request::Patch {
            root: root.to_owned(),
            sha: sha.to_owned(),
        })? {
            Response::Patch(r) => r,
            _ => Err(UNEXPECTED.into()),
        }
    }

    pub fn branch_patch(&self, target: &Target, base: &str) -> Result<Vec<FileDiff>> {
        match self.call(Request::BranchPatch {
            target: target.clone(),
            base: base.to_owned(),
        })? {
            Response::BranchPatch(r) => r,
            _ => Err(UNEXPECTED.into()),
        }
    }

    pub fn stats(&self, root: &Path, shas: &[String]) -> Result<HashMap<String, Vec<FileStat>>> {
        match self.call(Request::Stats {
            root: root.to_owned(),
            shas: shas.to_vec(),
        })? {
            Response::Stats(r) => r,
            _ => Err(UNEXPECTED.into()),
        }
    }
}

impl Backend {
    /// Clones or creates a repository on the repository's machine; returns its folder there.
    pub fn prepare(&self, open: Open) -> Result<PathBuf> {
        match self.call(Request::Prepare { open })? {
            Response::Prepare(r) => r,
            _ => Err(UNEXPECTED.into()),
        }
    }

    /// The connected inbox's Git reads, on the repository's machine.
    pub fn checkout(&self, path: &Path) -> Result<Checkout> {
        match self.call(Request::Checkout {
            path: path.to_owned(),
        })? {
            Response::Checkout(r) => r,
            _ => Err(UNEXPECTED.into()),
        }
    }

    /// Pushes from the repository's machine with its Git credentials, after a fresh re-check.
    pub fn push(&self, expected: &Checkout) -> Result<()> {
        match self.call(Request::Push {
            expected: expected.clone(),
        })? {
            Response::Push(r) => r,
            _ => Err(UNEXPECTED.into()),
        }
    }

    /// The repositories in the home folder of this backend's machine.
    pub fn repositories(&self) -> Result<Listing> {
        match self.call(Request::Repositories)? {
            Response::Repositories(r) => r,
            _ => Err(UNEXPECTED.into()),
        }
    }

    /// How many paths have uncommitted changes, on the repository's machine.
    pub fn dirty(&self, path: &Path) -> Result<usize> {
        match self.call(Request::Dirty {
            path: path.to_owned(),
        })? {
            Response::Dirty(r) => r,
            _ => Err(UNEXPECTED.into()),
        }
    }

    /// Switches the repository to the pull request's branch on its own machine; answers with
    /// the local branch now checked out.
    pub fn check_out_pr(&self, path: &Path, head: &PrHead) -> Result<String> {
        match self.call(Request::CheckOutPr {
            path: path.to_owned(),
            head: head.clone(),
        })? {
            Response::CheckOutPr(r) => r,
            _ => Err(UNEXPECTED.into()),
        }
    }

    /// A harness's status on a repository host. This computer's harnesses are the accounts
    /// module's, so a local repository never asks here.
    pub fn harness(&self, harness: Harness) -> Result<HarnessStatus> {
        match self.call(Request::Harness { harness })? {
            Response::Harness(r) => r,
            _ => Err(UNEXPECTED.into()),
        }
    }

    /// Signs in to a harness on a repository host, handing each link or code to `prompt`.
    pub fn sign_in(
        &self,
        harness: Harness,
        cancel: &AtomicBool,
        mut prompt: impl FnMut(Prompt),
    ) -> Result<()> {
        let Self::Remote(c) = self else {
            return Err("Sign in on this computer from Settings → Account.".into());
        };
        let reply = c.stream(Request::SignIn { harness }, cancel, |interim| {
            if let Response::Prompt(p) = interim {
                prompt(p);
            }
        })?;
        match reply {
            Response::SignIn(r) => r,
            _ => Err(UNEXPECTED.into()),
        }
    }
}

impl Backend {
    /// Runs an AI job on the repository's machine: here with `tools`, or on its host with the
    /// harness signed in there. Progress lines go to `on_progress`; setting `cancel` stops it.
    pub fn job(
        &self,
        tools: &harness::Tools,
        request: JobRequest,
        cancel: &AtomicBool,
        mut on_progress: impl FnMut(&str),
    ) -> std::result::Result<JobOutput, JobError> {
        let c = match self {
            Self::Local => return tools.run_job(request, cancel, on_progress),
            Self::Remote(c) => c,
        };
        let failed = |message: String| JobError {
            kind: JobErrorKind::Failed,
            message,
        };
        let reply = c.stream(Request::Job { request }, cancel, |interim| {
            if let Response::JobProgress(line) = interim {
                on_progress(&line);
            }
        });
        match reply {
            Ok(Response::Job(r)) => r,
            Ok(_) => Err(failed(UNEXPECTED.into())),
            Err(message) if cancel.load(Ordering::Acquire) => Err(JobError {
                kind: JobErrorKind::Cancelled,
                message,
            }),
            Err(message) => Err(failed(message)),
        }
    }

    /// The glossary, generated-file markers and (when `plan`) the reviewer's plan session, read on
    /// the repository's machine.
    pub fn context(
        &self,
        root: &Path,
        branch: &str,
        paths: &[String],
        plan: bool,
    ) -> Result<RepoContext> {
        let request = Request::Context {
            path: root.to_owned(),
            branch: branch.to_owned(),
            paths: paths.to_vec(),
            plan,
        };
        match self.call(request)? {
            Response::Context(r) => r,
            _ => Err(UNEXPECTED.into()),
        }
    }

    /// Starts a live AI job session on the repository's machine, for follow-up turns (Ask AI).
    pub fn start_job(
        &self,
        tools: &harness::Tools,
        request: JobRequest,
    ) -> std::result::Result<Conversation, JobError> {
        match self {
            Self::Local => tools
                .start_job(request)
                .map(|job| Conversation(Live::Local(job))),
            Self::Remote(c) => c
                .converse(request)
                .map(|session| Conversation(Live::Remote(Box::new(session))))
                .map_err(|message| JobError {
                    kind: JobErrorKind::Failed,
                    message,
                }),
        }
    }

    /// The id of the reviewer's newest `harness` session in this checkout (on `branch` when one
    /// exists), read on the repository's machine. `None`: there is none.
    /// The id is one plain word (`slice_core::context::session_id`).
    pub fn session(&self, root: &Path, branch: &str, harness: Harness) -> Result<Option<String>> {
        match self.call(Request::Session {
            root: root.to_owned(),
            branch: branch.to_owned(),
            harness,
        })? {
            Response::Session(r) => r,
            _ => Err(UNEXPECTED.into()),
        }
    }

    /// Runs a connector's command on the repository's machine, in `run.cwd`.
    pub fn run_command(
        &self,
        run: &slice_core::exec::CommandRun,
        cancel: &AtomicBool,
    ) -> Result<slice_core::exec::CommandOutput> {
        match self {
            Self::Local => slice_core::exec::run(run, cancel),
            Self::Remote(c) => {
                match c.stream(Request::RunCommand { run: run.clone() }, cancel, |_| {})? {
                    Response::RunCommand(r) => r,
                    _ => Err(UNEXPECTED.into()),
                }
            }
        }
    }

    /// The commits on HEAD that `base` doesn't have, newest first, at most 100, without files.
    pub fn commits(&self, root: &Path, base: &str) -> Result<Vec<slice_core::Commit>> {
        match self.call(Request::Commits {
            root: root.to_owned(),
            base: base.to_owned(),
        })? {
            Response::Commits(r) => r,
            _ => Err(UNEXPECTED.into()),
        }
    }

    /// Uncommitted changes to tracked files, HEAD against the working tree.
    pub fn worktree_patch(&self, target: &Target) -> Result<Vec<FileDiff>> {
        match self.call(Request::WorktreePatch {
            target: target.clone(),
        })? {
            Response::WorktreePatch(r) => r,
            _ => Err(UNEXPECTED.into()),
        }
    }
}

/// AutoWiki, on the repository's machine. Its files stay there: only page text and sources come back.
impl Backend {
    /// A clean copy of the default branch of the checkout at `repo`: of commit `at`, when it is named and still there.
    pub fn wiki_copy(&self, repo: &Path, at: Option<&str>) -> Result<CleanCopy> {
        match self.call(Request::WikiCopy {
            repo: repo.to_owned(),
            at: at.map(str::to_owned),
        })? {
            Response::WikiCopy(r) => r,
            _ => Err(UNEXPECTED.into()),
        }
    }

    pub fn wiki_remove(&self, copy: &CleanCopy) -> Result<()> {
        match self.call(Request::WikiRemove { copy: copy.clone() })? {
            Response::WikiRemove(r) => r,
            _ => Err(UNEXPECTED.into()),
        }
    }

    /// Runs the outline job: here with `tools`, or on the host with the harness signed in there.
    pub fn wiki_plan(
        &self,
        tools: &harness::Tools,
        request: PlanRequest,
        cancel: &AtomicBool,
        mut on_progress: impl FnMut(&str),
    ) -> Worked<Outline> {
        match self {
            Self::Local => plan::plan(
                &mut |job| tools.run_job(job, cancel, &mut on_progress),
                &request,
            ),
            Self::Remote(c) => {
                let request = Request::WikiPlan { request };
                worked_on_host(c, request, cancel, on_progress, |reply| match reply {
                    Response::WikiPlan(worked) => Some(worked),
                    _ => None,
                })
            }
        }
    }

    /// Writes and checks one page, like [`Backend::wiki_plan`].
    pub fn wiki_page(
        &self,
        tools: &harness::Tools,
        request: PageRequest,
        cancel: &AtomicBool,
        mut on_progress: impl FnMut(&str),
    ) -> Worked<WrittenPage> {
        match self {
            Self::Local => write::write(
                &mut |job| tools.run_job(job, cancel, &mut on_progress),
                &request,
            ),
            Self::Remote(c) => {
                let request = Request::WikiPage { request };
                worked_on_host(c, request, cancel, on_progress, |reply| match reply {
                    Response::WikiPage(worked) => Some(worked),
                    _ => None,
                })
            }
        }
    }

    /// Finds and judges the pages merged work affects, like [`Backend::wiki_plan`].
    pub fn wiki_judge(
        &self,
        tools: &harness::Tools,
        request: JudgeRequest,
        cancel: &AtomicBool,
        mut on_progress: impl FnMut(&str),
    ) -> Worked<Judged> {
        match self {
            Self::Local => judge::judge(
                &mut |job| tools.run_job(job, cancel, &mut on_progress),
                &request,
            ),
            Self::Remote(c) => {
                let request = Request::WikiJudge { request: Box::new(request) };
                worked_on_host(c, request, cancel, on_progress, |reply| match reply {
                    Response::WikiJudge(worked) => Some(worked),
                    _ => None,
                })
            }
        }
    }

    /// Changes one page after a merge and checks it, like [`Backend::wiki_plan`].
    pub fn wiki_revise(
        &self,
        tools: &harness::Tools,
        request: ReviseRequest,
        cancel: &AtomicBool,
        mut on_progress: impl FnMut(&str),
    ) -> Worked<Revised> {
        match self {
            Self::Local => revise::revise(
                &mut |job| tools.run_job(job, cancel, &mut on_progress),
                &request,
            ),
            Self::Remote(c) => {
                let request = Request::WikiRevise { request: Box::new(request) };
                worked_on_host(c, request, cancel, on_progress, |reply| match reply {
                    Response::WikiRevise(worked) => Some(worked),
                    _ => None,
                })
            }
        }
    }

    /// The text behind a source, for the reader.
    pub fn wiki_lines(&self, root: &Path, lines: &Lines) -> Result<Excerpt> {
        match self.call(Request::WikiLines {
            root: root.to_owned(),
            lines: lines.clone(),
        })? {
            Response::WikiLines(r) => r,
            _ => Err(UNEXPECTED.into()),
        }
    }
}

/// Streams a wiki request to its host; `answer` picks its reply. What a lost or cancelled request used isn't known.
fn worked_on_host<T>(
    client: &Client,
    request: Request,
    cancel: &AtomicBool,
    mut on_progress: impl FnMut(&str),
    answer: impl FnOnce(Response) -> Option<Worked<T>>,
) -> Worked<T> {
    let reply = client.stream(request, cancel, |interim| {
        if let Response::JobProgress(line) = interim {
            on_progress(&line);
        }
    });
    let error = match reply.map(answer) {
        Ok(Some(worked)) => return worked,
        Err(_) if cancel.load(Ordering::Acquire) => JobError {
            kind: JobErrorKind::Cancelled,
            message: "The job was cancelled.".into(),
        },
        Ok(None) => JobError {
            kind: JobErrorKind::Failed,
            message: UNEXPECTED.into(),
        },
        Err(message) => JobError {
            kind: JobErrorKind::Failed,
            message,
        },
    };
    Worked {
        result: Err(error),
        jobs: Vec::new(),
    }
}

/// A reply to another request: `answer` never gives one, and `Client::request` ends the
/// connection to a host that does.
const UNEXPECTED: &str = "Slice got an answer to a different request.";

fn backend_request_meta(backend: &Backend, req: &Request) -> (String, String) {
    let prefix = match backend {
        Backend::Local => "local",
        Backend::Remote(_) => "remote",
    };
    match req {
        Request::Snapshot { path } => (format!("{prefix}::Snapshot"), path.display().to_string()),
        Request::Apply { action, .. } => (format!("{prefix}::Apply"), format!("{action:?}")),
        Request::Patch { sha, .. } => (
            format!("{prefix}::Patch"),
            sha[..7.min(sha.len())].to_owned(),
        ),
        Request::BranchPatch { base, .. } => (format!("{prefix}::BranchPatch"), format!("base={base}")),
        Request::WorktreePatch { .. } => (format!("{prefix}::WorktreePatch"), String::new()),
        Request::Stats { shas, .. } => (
            format!("{prefix}::Stats"),
            format!("{} commits", shas.len()),
        ),
        Request::Commits { base, .. } => (format!("{prefix}::Commits"), format!("base={base}")),
        Request::Checkout { path } => (format!("{prefix}::Checkout"), path.display().to_string()),
        Request::Push { .. } => (format!("{prefix}::Push"), String::new()),
        Request::Dirty { .. } => (format!("{prefix}::Dirty"), String::new()),
        Request::CheckOutPr { .. } => (format!("{prefix}::CheckOutPr"), String::new()),
        Request::Prepare { .. } => (format!("{prefix}::Prepare"), String::new()),
        Request::Harness { harness } => (format!("{prefix}::Harness"), format!("{harness:?}")),
        Request::Context { paths, .. } => (format!("{prefix}::Context"), format!("{} paths", paths.len())),
        Request::Session { .. } => (format!("{prefix}::Session"), String::new()),
        Request::WikiCopy { .. } => (format!("{prefix}::WikiCopy"), String::new()),
        Request::WikiRemove { .. } => (format!("{prefix}::WikiRemove"), String::new()),
        Request::WikiLines { .. } => (format!("{prefix}::WikiLines"), String::new()),
        _ => (format!("{prefix}::Request"), String::new()),
    }
}

fn backend_response_meta(resp: &Response) -> String {
    match resp {
        Response::Snapshot(Ok(snap)) => {
            format!("{} commits, {} changes, {} branches", snap.commits.len(), snap.changes.len(), snap.branches.len())
        }
        Response::Patch(Ok(files))
        | Response::BranchPatch(Ok(files))
        | Response::WorktreePatch(Ok(files)) => {
            let (n, bytes, lines) = crate::profiler::files_summary(files);
            format!("{n} files · {} · {lines} lines", crate::profiler::fmt_bytes(bytes))
        }
        Response::Stats(Ok(map)) => {
            let total_files: usize = map.values().map(Vec::len).sum();
            format!("{} commits ({total_files} file stats)", map.len())
        }
        Response::Commits(Ok(commits)) => format!("{} commits", commits.len()),
        Response::Snapshot(Err(e))
        | Response::Patch(Err(e))
        | Response::BranchPatch(Err(e))
        | Response::WorktreePatch(Err(e))
        | Response::Stats(Err(e))
        | Response::Commits(Err(e))
        | Response::Apply(Err(e)) => format!("err: {e}"),
        _ => String::new(),
    }
}

/// Where a repository lives: its identity in the sidebar, drafts and caches.
/// The path is the checkout's toplevel on the machine that holds it. In
/// `repositories.json` a string is a local path (the original format), an object
/// `{"host", "path"}` a remote one.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Location {
    Local(PathBuf),
    Remote { host: Host, path: PathBuf },
}

impl Location {
    pub fn backend(&self) -> Backend {
        match self {
            Self::Local(_) => Backend::Local,
            Self::Remote { host, .. } => Backend::Remote(Client::get(host)),
        }
    }

    pub fn path(&self) -> &Path {
        match self {
            Self::Local(path) | Self::Remote { path, .. } => path,
        }
    }

    /// The same machine, another path.
    pub fn at(&self, path: PathBuf) -> Location {
        match self {
            Self::Local(_) => Self::Local(path),
            Self::Remote { host, .. } => Self::Remote {
                host: host.clone(),
                path,
            },
        }
    }
}

/// The remembered repositories, in order. An entry that doesn't parse, or a remote one
/// whose path isn't absolute, is skipped so the rest still load. Returns `Err` when the
/// JSON itself is invalid (such as a truncated file).
pub fn parse_repositories_strict(bytes: &[u8]) -> std::result::Result<Vec<Location>, serde_json::Error> {
    let entries = serde_json::from_slice::<Vec<serde_json::Value>>(bytes)?;
    Ok(entries
        .into_iter()
        .filter_map(|entry| serde_json::from_value(entry).ok())
        .filter(|location| match location {
            Location::Local(_) => true,
            Location::Remote { path, .. } => path.is_absolute(),
        })
        .collect())
}

#[cfg(test)]
pub fn parse_repositories(bytes: &[u8]) -> Vec<Location> {
    parse_repositories_strict(bytes).unwrap_or_default()
}

pub fn repositories_json<'a>(
    locations: impl IntoIterator<Item = &'a Location>,
) -> serde_json::Result<Vec<u8>> {
    serde_json::to_vec(&locations.into_iter().collect::<Vec<_>>())
}

/// Parses a single remembered repository location (`last_repo.json`). Rejects remote entries
/// whose path is not absolute.
pub fn parse_location(bytes: &[u8]) -> Option<Location> {
    let location = serde_json::from_slice::<Location>(bytes).ok()?;
    match &location {
        Location::Local(path) if !path.as_os_str().is_empty() => Some(location),
        Location::Remote { path, .. } if path.is_absolute() => Some(location),
        _ => None,
    }
}

pub fn location_json(location: &Location) -> serde_json::Result<Vec<u8>> {
    serde_json::to_vec(location)
}

/// A live AI job session on the repository's machine: progress, an answer per turn, another turn
/// on request. Dropping it cancels the session.
pub struct Conversation(Live);

enum Live {
    Local(slice_core::job::Job),
    /// Boxed: the host's session carries its connection's bookkeeping.
    Remote(Box<crate::remote::Conversation>),
}

impl Conversation {
    /// The next event, waiting at most `wait`. `Finished` is always last, and repeats.
    pub fn next(&self, wait: std::time::Duration) -> Option<slice_core::job::JobEvent> {
        match &self.0 {
            Live::Local(job) => job.next(wait),
            Live::Remote(session) => session.next(wait),
        }
    }

    /// Another turn, after a `Result`.
    pub fn send(&self, prompt: &str) -> Result<()> {
        match &self.0 {
            Live::Local(job) => job.send(prompt),
            Live::Remote(session) => session.send(prompt),
        }
    }

    /// Ends the session after its last turn.
    pub fn close(&self) {
        match &self.0 {
            Live::Local(job) => job.close(),
            Live::Remote(session) => session.close(),
        }
    }

    /// Stops it now; afterwards only `Finished`.
    pub fn cancel(&self) {
        match &self.0 {
            Live::Local(job) => job.cancel(),
            Live::Remote(session) => session.cancel(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn remote(host: &str, path: &str) -> Location {
        Location::Remote {
            host: Host::parse(host).unwrap(),
            path: path.into(),
        }
    }

    #[test]
    fn string_only_file_still_loads() {
        let found = parse_repositories(br#"["/home/me/one", "/home/me/two"]"#);
        assert_eq!(
            found,
            [
                Location::Local("/home/me/one".into()),
                Location::Local("/home/me/two".into())
            ]
        );
    }

    #[test]
    fn objects_load_as_remote_and_round_trip() {
        let found =
            parse_repositories(br#"["/home/me/one", {"host": "user@devbox", "path": "/srv/app"}]"#);
        let expected = [
            Location::Local("/home/me/one".into()),
            remote("user@devbox", "/srv/app"),
        ];
        assert_eq!(found, expected);
        let written = repositories_json(&expected).unwrap();
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&written).unwrap(),
            serde_json::json!(["/home/me/one", {"host": "user@devbox", "path": "/srv/app"}])
        );
        assert_eq!(parse_repositories(&written), expected);
    }

    #[test]
    fn invalid_entries_are_skipped() {
        let found = parse_repositories(
            br#"[
                {"host": "-oProxyCommand=x", "path": "/srv/a"},
                "/home/me/one",
                {"host": "devbox", "path": "relative/b"},
                {"host": "devbox"},
                42,
                {"host": "devbox", "path": "/srv/c"}
            ]"#,
        );
        assert_eq!(
            found,
            [
                Location::Local("/home/me/one".into()),
                remote("devbox", "/srv/c")
            ]
        );
        assert!(parse_repositories(b"not json").is_empty());
    }

    #[test]
    fn location_keeps_its_machine() {
        let there = remote("devbox", "/srv/app/sub");
        assert_eq!(there.at("/srv/app".into()), remote("devbox", "/srv/app"));
        assert_eq!(there.path(), Path::new("/srv/app/sub"));
        assert!(matches!(
            Location::Local("/a".into()).backend(),
            Backend::Local
        ));
        let devbox = Client::get(&Host::parse("devbox").unwrap());
        assert!(matches!(there.backend(), Backend::Remote(c) if Arc::ptr_eq(&c, &devbox)));
    }

    #[test]
    fn last_location_round_trips_and_rejects_invalid_entries() {
        let local = Location::Local("/home/me/app".into());
        assert_eq!(parse_location(&location_json(&local).unwrap()), Some(local));

        let r = remote("user@devbox", "/srv/app");
        assert_eq!(parse_location(&location_json(&r).unwrap()), Some(r));

        for bad in [
            b"".as_slice(),
            b"\"\"",
            b"not json",
            br#"{"host": "devbox", "path": "relative/path"}"#,
            br#"{"host": "-oProxyCommand=x", "path": "/srv/app"}"#,
        ] {
            assert_eq!(parse_location(bad), None, "bad: {:?}", String::from_utf8_lossy(bad));
        }
    }
}
