//! Live work stays separate from the sample repository, including selections
//! and draft comments. Only one operation may be in flight at a time, but opening another PR
//! replaces the read of one that hasn't loaded yet.
use rune::{TextEdit, Tx};
use std::{collections::BTreeSet, thread::JoinHandle};

use super::{PrTab, PullRequestsUi, ReviewKind};
use crate::github::merged::Head;
use crate::github::{Action, Method, Repo, Result};
use crate::local::Location;
use crate::state::{MergeStatus, PrFilter, PrState, PullRequest, State};

#[derive(Default)]
pub struct Workspace {
    pub live: Option<Live>,
    pub dialog: Option<Dialog>,
    pub search: TextEdit,
    pub path: TextEdit,
    pub title: TextEdit,
    pub body: TextEdit,
    pub base: TextEdit,
    pub error: Option<String>,
    drafts: std::collections::HashMap<u32, PullRequestsUi>,
    job: Option<JoinHandle<Result<Reply>>>,
    /// The PR `job` only reads to show. Opening another one replaces it; every other job makes that wait.
    opening: Option<u32>,
    /// The read of a PR left before it loaded, its answer dropped. One at most: while it and `job` both run, the last
    /// PR picked waits for either to end.
    left: Option<JoinHandle<Result<Reply>>>,
    pub progress: Option<&'static str>,
    /// The per-check list under the readiness strip is open.
    pub checks_open: bool,
    /// "Last updated <age>" after a failed auto-refresh, until one succeeds.
    pub stale: Option<String>,
    /// The auto-refresh read in flight, with the `runs` it started under.
    tick: Option<(u64, JoinHandle<Result<Fresh>>)>,
    next_tick: Option<f64>,
    /// The PR just opened while GitHub was still working out whether it can merge, and when to ask again. Asked once.
    recheck: Option<(u32, f64)>,
    /// The ticks read the list, not the default branch alone.
    ticks_list: bool,
    /// A write reloaded only its PR: the list alone is read as soon as no job runs.
    list_due: bool,
    /// The selected PR turned out merged or closed with nothing else listed: the next list read selects its first PR.
    reselect: bool,
    /// Clock time of the last successful read of the list.
    loaded_at: f64,
    /// Jobs started so far; a tick that sees a job start after it discards its read.
    runs: u64,
}

/// Seconds between automatic re-reads while the Pull requests page shows (or an automation or the wiki needs them).
pub const REFRESH_SECS: f64 = 60.0;

/// How long GitHub gets to work out whether a PR just opened can merge before it is asked again.
const RECHECK_SECS: f64 = 2.0;

/// An auto-refresh read.
enum Fresh {
    /// The default branch alone.
    Branch(Option<Head>),
    /// The default branch, the open PRs, and the selected one's detail with its head sha.
    List(Option<Head>, Vec<PullRequest>, Option<(PullRequest, String)>),
    /// What GraphQL alone gives of the PR in `recheck`, with its head sha; `None` when the read failed.
    Recheck(Option<(PullRequest, String)>),
}

pub const SENDING: &str = "Sending to GitHub…";
const LOADING: &str = "Loading conversation and files…";

pub struct Live {
    pub repo: Repo,
    pub prs: Vec<PullRequest>,
    pub filter: PrFilter,
    pub selected: Option<u32>,
    pub sha: Option<String>,
    /// The base the detail at `sha` was read against, which writes are checked against: a list read alone may show a
    /// newer one on the row, over files still from this one.
    read_base: String,
    demo: PullRequestsUi,
    saved_pending: BTreeSet<u32>,
    pub(super) thread_filter: super::threads::Filter,
    /// The merge queue: rules file, verdicts, the Merge button (AM-14, AM-15, AM-20).
    pub merge: crate::merge_queue::MergeQueue,
}

impl Live {
    /// The read of PR `n`'s detail someone waits for: all at once when its row says which head and base to expect.
    fn read_detail(&self, n: u32) -> impl FnOnce() -> Result<(PullRequest, String)> + Send + 'static {
        let repo = self.repo.clone();
        let row = self.prs.iter().find(|p| p.number == n && !p.head_sha.is_empty());
        let row = row.map(|p| (p.head_sha.clone(), p.base.clone()));
        move || {
            let start = crate::profiler::is_recording().then(std::time::Instant::now);
            let res = match row {
                Some((head, base)) => repo.detail_listed(n, &head, &base),
                None => repo.detail(n),
            };
            if let Some(start) = start {
                let ms = start.elapsed().as_secs_f64() * 1000.0;
                let detail = match &res {
                    Ok((pr, _)) => {
                        let (fc, bytes, lines) = crate::profiler::files_summary(&pr.files);
                        format!(
                            "PR #{n} · {fc} files · {} · {lines} lines · {} comments · {} threads",
                            crate::profiler::fmt_bytes(bytes),
                            pr.comments.len(),
                            pr.threads.len()
                        )
                    }
                    Err(e) => format!("PR #{n} err: {e}"),
                };
                crate::profiler::event_timed(crate::profiler::FlowCategory::Backend, "github::detail", detail, ms);
            }
            res
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Dialog {
    Review(u32),
    AutoMerge,
    Connect,
    ConnectForCreate,
    Create,
    Close(u32),
    Merge(u32, Method),
    Push,
    /// Check out PR `n` over this many changed files.
    CheckOut(u32, usize),
}

enum Reply {
    Inbox(Repo, Vec<PullRequest>, Option<Head>, BTreeSet<u32>),
    Detail(PullRequest, String),
    /// The selected PR, read again after a write to it.
    Reloaded(PullRequest, String),
    Sent(Option<u32>, Sent),
    /// A PR fetched by number, maybe absent from the list.
    Opened(PullRequest, String),
    /// Check out of PR `n` waits for confirmation over this many changed files.
    Dirty(u32, usize),
    /// Checked out this branch; the checkout's branch and commit now.
    CheckedOut(String, String, String),
}

#[derive(Clone, Copy)]
enum Sent {
    Comment,
    Line,
    Review,
    Close,
    Merge,
    Create,
    Push,
    Resolve,
    Reopen,
    Reply,
}

impl Workspace {
    pub(super) fn pending(&self, ui: &PullRequestsUi, n: u32) -> bool {
        let Some(live) = &self.live else { return !ui.notes(n).is_empty() };
        let cached = if live.selected == Some(n) { Some(ui) } else { self.drafts.get(&n) };
        cached
            .and_then(|u| u.records.get(&n))
            .map_or_else(|| live.saved_pending.contains(&n), |r| !r.notes.is_empty())
    }

    pub fn busy(&self) -> bool {
        self.job.is_some()
    }

    /// A job runs that opening another PR or filter can't replace.
    pub fn held(&self) -> bool {
        self.busy() && self.opening.is_none()
    }
    fn start(&mut self, label: &'static str, tx: &mut Tx, work: impl FnOnce() -> Result<Reply> + Send + 'static) {
        if self.busy() {
            return;
        }
        self.error = None;
        self.runs += 1;
        self.progress = Some(label);
        self.job = Some(std::thread::spawn(work));
        tx.wake_at(tx.clock() + 0.05);
    }

    /// Refresh reconnects the connected checkout; otherwise `location` is the one to connect.
    fn connect(&mut self, location: Location, tx: &mut Tx) {
        let location = self.live.as_ref().map_or(location, |l| l.repo.location.clone());
        let expected = self.live.as_ref().map(|l| (l.repo.name.clone(), l.repo.login.clone()));
        self.start("Loading pull requests…", tx, move || {
            let (repo, prs, head) = Repo::connect(location)?;
            if let Some((name, login)) = expected
                && (name != repo.name || login != repo.login)
            {
                return Err("The repository or account changed. Disconnect and reconnect.".into());
            }
            let pending = super::progress::pending_index(&repo, &prs);
            Ok(Reply::Inbox(repo, prs, head, pending))
        });
    }
}

/// Load the inbox: the open remote repository, whose Git runs on its host so there is no
/// folder here to choose, or the local folder in the Connect dialog.
pub fn connect(s: &mut State, tx: &mut Tx) {
    let location = s.local.remote().map_or_else(
        || Location::Local(s.github.path.text.trim().into()),
        |(host, path)| Location::Remote {
            host: host.clone(),
            path: path.to_owned(),
        },
    );
    s.github.connect(location, tx);
}

pub fn disconnect(s: &mut State) {
    if s.github.busy() {
        return;
    }
    super::progress::flush(s);
    if let Some(live) = s.github.live.take() {
        s.prs_ui = live.demo;
    }
    let path = std::mem::take(&mut s.github.path);
    s.github = Workspace {
        path,
        ..Default::default()
    };
}

pub fn select(s: &mut State, n: Option<u32>, tx: &mut Tx) {
    if s.prs_ui.tab == PrTab::Files {
        tx.instant();
    }
    crate::profiler::event(
        crate::profiler::FlowCategory::Action,
        "github::select_pr",
        match n {
            Some(num) => format!("PR #{num} (busy={})", s.github.busy()),
            None => "None".into(),
        },
    );
    let g = &mut s.github;
    if g.busy() {
        let Some(reading) = g.opening else { return };
        let left_runs = running(&g.left);
        if n == Some(reading) || left_runs && running(&g.job) {
            return switch(s, n);
        }
        let job = g.job.take();
        if !left_runs {
            g.left = job;
        }
        g.opening = None;
        g.progress = None;
    }
    let read = s.github.live.as_ref().zip(n).map(|(live, n)| live.read_detail(n));
    switch(s, n);
    let Some(read) = read else { return };
    s.github.start(LOADING, tx, move || read().map(|(pr, sha)| Reply::Detail(pr, sha)));
    s.github.opening = n;
}

fn running(read: &Option<JoinHandle<Result<Reply>>>) -> bool {
    read.as_ref().is_some_and(|read| !read.is_finished())
}

pub fn filter(s: &mut State, f: PrFilter, tx: &mut Tx) {
    use crate::state::Route;
    // The connected inbox's other pages give way to the list, also while it loads.
    if s.github.live.is_some() && matches!(s.route, Route::AutoMerge | Route::Automations | Route::AutoWiki) {
        s.navigate(Route::PullRequests(f));
    }
    if s.github.held() {
        return;
    }
    s.github.search.clear();
    s.prs_ui.tab = PrTab::Conversation;
    if s.github.live.is_none() {
        if s.route == crate::state::Route::Review {
            super::guided::back(s);
        }
        if !super::listed(s, f).iter().any(|p| Some(p.number) == s.selected_pr) {
            s.selected_pr = None;
            s.prs_ui.focus_file = None;
            s.prs_ui.file_search.clear();
            s.prs_ui.hide_viewed = false;
        }
        s.navigate(crate::state::Route::PullRequests(f));
        return;
    }
    let live = s.github.live.as_mut().unwrap();
    live.filter = f;
    let selected = live.selected;
    let list = super::listed(s, f);
    if list.iter().any(|p| Some(p.number) == selected) {
        return;
    }
    let n = list.first().map(|p| p.number);
    select(s, n, tx);
    s.prs_ui.tab = PrTab::Conversation;
}

pub fn send(s: &mut State, n: u32, action: Action, tx: &mut Tx) {
    if s.github.busy() {
        return;
    }
    let Some(live) = &s.github.live else { return };
    let sent = match action {
        Action::Comment(_) => Sent::Comment,
        Action::Review { .. } => Sent::Review,
        Action::Line(_) => Sent::Line,
        Action::Merge(_) => Sent::Merge,
        Action::Close => Sent::Close,
        Action::Create { .. } => Sent::Create,
        Action::Push => Sent::Push,
        Action::Resolve(_) => Sent::Resolve,
        Action::Reopen(_) => Sent::Reopen,
        Action::Reply { .. } => Sent::Reply,
    };
    let repo = live.repo.clone();
    let (sha, base) = if matches!(sent, Sent::Push | Sent::Create) {
        (String::new(), String::new())
    } else {
        let Some(pr) = live.prs.iter().find(|p| p.number == n && live.selected == Some(n)) else {
            return;
        };
        let Some(sha) = live.sha.clone() else { return };
        if pr.mine && matches!(sent, Sent::Review) {
            return;
        }
        (sha, live.read_base.clone())
    };
    // The read of a PR just left ends first, though its answer is dropped: only the auto-refresh runs beside a write.
    let left = s.github.left.take();
    s.github.start(SENDING, tx, move || {
        let _ = left.map(JoinHandle::join);
        repo.apply(action, n, &sha, &base).map(|created| Reply::Sent(created, sent))
    });
}

pub fn poll(s: &mut State, now: f64, tx: &mut Tx) -> bool {
    let Some(job) = &s.github.job else { return false };
    let picked = s.github.live.as_ref().and_then(|l| l.selected);
    if s.github.opening.is_some_and(|n| picked != Some(n)) && !(running(&s.github.job) && running(&s.github.left)) {
        // Another PR was picked meanwhile: neither this one's page nor its error is wanted.
        select(s, picked, tx);
        return true;
    }
    if !job.is_finished() {
        tx.wake_at(now + 0.05);
        return false;
    }
    let result = s
        .github
        .job
        .take()
        .unwrap()
        .join()
        .unwrap_or_else(|_| Err("GitHub worker stopped. Refresh to check the result.".into()));
    s.github.progress = None;
    s.github.opening = None;
    let result = match result {
        Ok(Reply::Opened(pr, sha)) => {
            opened(s, &pr);
            Ok(Reply::Detail(pr, sha))
        }
        other => other,
    };
    match result {
        Err(e) => s.github.error = Some(e),
        Ok(Reply::Inbox(repo, prs, head, saved_pending)) => {
            let create = s.github.dialog == Some(Dialog::ConnectForCreate);
            if create && (repo.branch.is_empty() || repo.commit.is_empty()) {
                s.github.error = Some("Check out a branch with commits to create a pull request.".into());
                return true;
            }
            s.github.dialog = None;
            // The new rows have no files, which an unsent line comment is saved with.
            super::progress::flush(s);
            s.github.refreshed(now);
            if s.github.live.is_none() {
                s.github.search.clear();
            }
            let (demo, filter, selected, merge) = match s.github.live.take() {
                Some(l) => (l.demo, l.filter, l.selected, l.merge),
                None => {
                    let filter = match s.route {
                        crate::state::Route::PullRequests(filter) if s.is_local() => filter,
                        _ => PrFilter::All,
                    };
                    (std::mem::take(&mut s.prs_ui), filter, None, Default::default())
                }
            };
            let thread_filter = super::threads::Filter::load(&repo);
            s.github.live = Some(Live {
                thread_filter,
                repo,
                prs,
                filter,
                selected,
                sha: None,
                read_base: String::new(),
                demo,
                saved_pending,
                merge,
            });
            list_read(s, head, tx);
            let list = super::listed(s, filter);
            let n = list
                .iter()
                .find(|p| Some(p.number) == selected)
                .or_else(|| list.first())
                .map(|p| p.number);
            if create {
                super::controls::create(s);
            }
            select(s, n, tx);
        }
        Ok(Reply::Detail(pr, sha)) => {
            let n = pr.number;
            if crate::profiler::is_recording() {
                let (fc, bytes, lines) = crate::profiler::files_summary(&pr.files);
                crate::profiler::event(
                    crate::profiler::FlowCategory::Worker,
                    "github::detail_applied",
                    format!("PR #{n} · {fc} files · {} · {lines} lines", crate::profiler::fmt_bytes(bytes)),
                );
            }
            apply_detail(s, pr, sha);
            let live = s.github.live.as_ref();
            s.github.recheck = live.is_some_and(|l| unsettled(l, n)).then_some((n, now + RECHECK_SECS));
        }
        Ok(Reply::Reloaded(pr, sha)) => {
            let (n, open) = (pr.number, matches!(pr.state, PrState::Open | PrState::Draft));
            apply_detail(s, pr, sha);
            // A review just answered its request: seen now, a new request counts even before the list is read.
            crate::automations::engine::refreshed(s, tx);
            // Merged or closed elsewhere: on to the first listed PR, as a full reload does.
            if !open && let Some(live) = &mut s.github.live {
                live.prs.retain(|p| p.number != n);
                let filter = live.filter;
                let next = super::listed(s, filter).first().map(|p| p.number);
                s.github.reselect = next.is_none();
                select(s, next, tx);
            }
        }
        Ok(Reply::Sent(created, what)) => {
            s.github.dialog = None;
            let msg = match what {
                Sent::Comment => {
                    s.prs_ui.comment.clear();
                    "Comment posted"
                }
                Sent::Line => {
                    super::cancel_line_comment(s);
                    "Line comment posted"
                }
                Sent::Review => {
                    if let Some(n) = s.github.live.as_ref().and_then(|l| l.selected) {
                        s.prs_ui.records.entry(n).or_default().submit();
                        super::progress::save(s, n);
                    }
                    s.prs_ui.review.clear();
                    s.prs_ui.review_kind = ReviewKind::Comment;
                    s.prs_ui.tab = PrTab::Conversation;
                    "Review submitted"
                }
                Sent::Close => "Pull request closed",
                Sent::Merge => "Pull request merged",
                Sent::Create => "Pull request created",
                Sent::Push => "Branch pushed",
                Sent::Resolve => "Thread resolved",
                Sent::Reopen => "Thread reopened",
                Sent::Reply => {
                    super::threads::replied(&mut s.prs_ui);
                    "Reply posted"
                }
            };
            s.toast(msg, false, tx);
            let Some(live) = &mut s.github.live else { return true };
            live.sha = None;
            if created.is_some() {
                if let Some(old) = live.selected {
                    s.github.drafts.insert(old, std::mem::take(&mut s.prs_ui));
                }
                live.selected = created;
                live.filter = PrFilter::Yours;
            } else if matches!(what, Sent::Review) {
                live.filter = PrFilter::All;
            }
            // A refresh failure must never invite a second write.
            if matches!(what, Sent::Close | Sent::Merge | Sent::Create | Sent::Push) {
                connect(s, tx);
            } else {
                // The write changed only the selected PR. `tick` reads the list once that PR is back.
                let selected = live.selected;
                let read = selected.map(|n| live.read_detail(n));
                s.github.list_due = true;
                switch(s, selected);
                if let Some(read) = read {
                    s.github.start(LOADING, tx, move || read().map(|(pr, sha)| Reply::Reloaded(pr, sha)));
                }
            }
        }
        Ok(Reply::Opened(..)) => unreachable!(),
        Ok(Reply::Dirty(n, files)) => s.github.dialog = Some(Dialog::CheckOut(n, files)),
        Ok(Reply::CheckedOut(branch, current, commit)) => {
            s.toast(format!("Checked out {branch}"), false, tx);
            if let Some(l) = &mut s.github.live {
                l.repo.branch = current;
                l.repo.commit = commit;
            }
        }
    }
    true
}

impl Workspace {
    /// An auto-refresh read is in flight. It never counts as [`Workspace::busy`].
    #[cfg(test)]
    pub fn refreshing(&self) -> bool {
        self.tick.is_some()
    }

    /// The list was just read: the data is fresh and the next tick is a full interval away.
    fn refreshed(&mut self, now: f64) {
        self.stale = None;
        self.list_due = false;
        self.loaded_at = now;
        self.next_tick = Some(now + REFRESH_SECS);
    }
}

/// What goes by the list, after each successful read of it: automations, the open repository's wiki when this is its
/// inbox, and the merge queue.
fn list_read(s: &mut State, head: Option<Head>, tx: &mut Tx) {
    crate::automations::engine::refreshed(s, tx);
    head_read(s, head, tx);
    crate::merge_queue::refreshed(s);
}

/// The open repository's wiki goes by the default branch's `head`, when this is its inbox.
fn head_read(s: &mut State, head: Option<Head>, tx: &mut Tx) {
    if super::has_wiki(s) {
        let commit = head.as_ref().map(|h| h.commit.clone());
        crate::autowiki::update::refreshed(s, head, tx);
        crate::autowiki::custom::refresh_repo_setup_for_head(s, commit.as_deref(), tx);
    }
}

/// Auto-refresh: while the connected Pull requests page shows, or the connected repository has
/// an enabled automation or a wiki to keep current, re-read the open PRs and the selected PR every
/// [`REFRESH_SECS`] on a worker thread, without the busy state. When only the wiki needs it, the default branch alone is
/// read. A tick that finds a job running skips; a read overtaken by a user's job is dropped. After a write that reloaded
/// only its PR, the list alone is read as soon as no job runs, on any page, again if a job overtakes it. While the
/// window is hidden the page itself needs nothing; an overdue read starts as the window shows again.
pub fn tick(s: &mut State, now: f64, tx: &mut Tx) -> bool {
    let on_page = matches!(s.route, crate::state::Route::PullRequests(_) | crate::state::Route::AutoMerge);
    let wiki = super::has_wiki(s) && crate::autowiki::update::active(s);
    let list = (on_page && tx.window_visible()) || s.github.list_due || crate::automations::engine::active(s);
    let g = &mut s.github;
    if !(on_page || list || wiki) || g.live.is_none() {
        g.next_tick = None;
        return false;
    }
    if list && !g.ticks_list {
        // Reads of the branch alone didn't keep the list fresh.
        g.next_tick = None;
    }
    if list || wiki {
        g.ticks_list = list;
    }
    if let Some((_, job)) = &g.tick {
        if !job.is_finished() {
            tx.wake_at(now + 0.05);
            return false;
        }
        let (runs, job) = g.tick.take().unwrap();
        let result = job.join().unwrap_or_else(|_| {
            // Perhaps `recheck`'s own read, which must not start over and over.
            g.recheck = None;
            Err("GitHub worker stopped.".into())
        });
        if runs != g.runs {
            tx.wake_at(now + 0.05);
            return false;
        }
        match result {
            Ok(Fresh::Branch(head)) => {
                s.github.stale = None;
                head_read(s, head, tx);
            }
            Ok(Fresh::List(head, prs, detail)) => {
                match detail {
                    Some(detail) => merge(s, prs, detail, now),
                    None => keep_detail(s, prs, now, on_page),
                }
                list_read(s, head, tx);
                if on_page
                    && std::mem::take(&mut s.github.reselect)
                    && let Some(live) = &s.github.live
                    && live.selected.is_none()
                    && let Some(n) = super::listed(s, live.filter).first().map(|p| p.number)
                {
                    select(s, Some(n), tx);
                }
            }
            Ok(Fresh::Recheck(read)) => {
                s.github.recheck = None;
                if let Some((pr, sha)) = read {
                    settled(s, pr, &sha);
                }
            }
            Err(_) => {
                s.github.list_due = false;
                s.github.stale = Some(format!(
                    "Last updated {}",
                    crate::views::review::dialogs::posted::ago(now - s.github.loaded_at)
                ));
            }
        }
        return true;
    }
    let due = *g.next_tick.get_or_insert((g.loaded_at + REFRESH_SECS).max(now));
    if !(list || wiki) {
        // Hidden: the due time stays, and Rune polls once when the window shows again.
        return false;
    }
    if now < due && (!g.list_due || g.busy()) {
        tx.wake_at(due);
        recheck(s, now, tx);
        return false;
    }
    g.next_tick = Some(now + REFRESH_SECS);
    tx.wake_at(now + REFRESH_SECS);
    if g.busy() {
        return false;
    }
    let live = g.live.as_ref().unwrap();
    // Off the page only automations read the inbox, and they need the list alone. After a write the detail is fresh.
    let (repo, selected) = (live.repo.clone(), live.selected.filter(|_| on_page && !g.list_due));
    g.tick = Some((
        g.runs,
        std::thread::spawn(move || {
            if !list {
                return Ok(Fresh::Branch(repo.head()?));
            }
            let (prs, head) = repo.list()?;
            let detail = selected.map(|n| repo.detail(n)).transpose()?;
            Ok(Fresh::List(head, prs, detail))
        }),
    ));
    tx.wake_at(now + 0.05);
    false
}

/// PR `n` is selected, loaded and open, and GitHub hadn't worked out yet whether it can merge. Closed and merged PRs
/// can stay that way for good.
fn unsettled(live: &Live, n: u32) -> bool {
    live.selected == Some(n)
        && live.sha.is_some()
        && live.prs.iter().any(|p| {
            p.number == n
                && matches!(p.state, PrState::Open | PrState::Draft)
                && p.readiness.as_ref().is_some_and(|r| r.status == MergeStatus::Unknown)
        })
}

/// Between two ticks, asks GitHub once more about the PR in `recheck`, on its page only and once no job runs. It runs
/// as a tick does: a user's job that overtakes it drops its answer, and it is then asked again if still needed.
fn recheck(s: &mut State, now: f64, tx: &mut Tx) {
    let g = &mut s.github;
    let Some((n, due)) = g.recheck else { return };
    if g.busy() || !matches!(s.route, crate::state::Route::PullRequests(_)) {
        return;
    }
    if now < due {
        tx.wake_at(due);
        return;
    }
    let Some(live) = g.live.as_ref().filter(|l| unsettled(l, n)) else {
        g.recheck = None;
        return;
    };
    let repo = live.repo.clone();
    let read = move || Ok(Fresh::Recheck(repo.summary_of(n).ok().map(|(pr, sha, _)| (pr, sha))));
    g.tick = Some((g.runs, std::thread::spawn(read)));
    tx.wake_at(now + 0.05);
}

/// Takes the merge state and the checks from `pr`, read without its files, for the revision on screen only. Anything
/// else that changed waits for the next tick, which reads the files too.
fn settled(s: &mut State, pr: PullRequest, sha: &str) {
    if let Some(l) = &mut s.github.live
        && l.selected == Some(pr.number)
        && l.sha.as_deref() == Some(sha)
        && l.read_base == pr.base
        && let Some(row) = l.prs.iter_mut().find(|p| p.number == pr.number)
        && row.state == pr.state
    {
        row.readiness = pr.readiness;
        row.checks = pr.checks;
        row.check_runs = pr.check_runs;
    }
}

/// Replace the open-PR rows keyed by number, keeping the selected PR when it left the list,
/// then show the selected PR's detail the way a reload does. While a dialog is open, a new
/// head waits for the first tick after it closes: the selected PR keeps the sha and files
/// the reviewer is confirming against, so a moved head is refused rather than written.
fn merge(s: &mut State, mut prs: Vec<PullRequest>, (pr, sha): (PullRequest, String), now: f64) {
    s.github.refreshed(now);
    let Some(live) = &mut s.github.live else { return };
    let held = s.github.dialog.is_some() && live.sha.as_ref() != Some(&sha);
    if let Some(n) = live.selected
        && let Some(old) = live.prs.iter().find(|p| p.number == n)
    {
        match prs.iter_mut().find(|p| p.number == n) {
            // The detailed row stays until its fresh detail replaces it, so a new head is
            // compared against the files the reviewer saw.
            Some(row) => *row = old.clone(),
            None => prs.push(old.clone()),
        }
    }
    live.prs = prs;
    if !held {
        apply_detail(s, pr, sha);
    }
}

/// Replace the open-PR rows from a list read alone. The selected PR keeps what only its detail read gives, until the
/// page reads it again: at once when the list shows it moved on since.
fn keep_detail(s: &mut State, mut prs: Vec<PullRequest>, now: f64, on_page: bool) {
    s.github.refreshed(now);
    let Some(live) = &mut s.github.live else { return };
    if let Some(n) = live.selected
        && let Some(old) = live.prs.iter().find(|p| p.number == n)
    {
        let moved = match prs.iter_mut().find(|p| p.number == n) {
            Some(row) => {
                row.comments = old.comments.clone();
                row.files = old.files.clone();
                row.check_runs = old.check_runs.clone();
                row.readiness = old.readiness.clone();
                row.threads = old.threads.clone();
                (&row.head_sha, &row.base) != (&old.head_sha, &old.base)
            }
            None => {
                prs.push(old.clone());
                matches!(old.state, PrState::Open | PrState::Draft)
            }
        };
        if moved && on_page {
            s.github.next_tick = Some(now);
        }
    }
    live.prs = prs;
}

/// Shows a freshly read PR if it is still selected. A new head resets what belongs to the
/// old revision and reconciles the saved review.
fn apply_detail(s: &mut State, pr: PullRequest, sha: String) {
    if let Some(l) = &mut s.github.live
        && l.selected == Some(pr.number)
        && let Some(row) = l.prs.iter_mut().find(|p| p.number == pr.number)
    {
        // Line positions and progress belong to one revision only.
        if s.prs_ui.revision.as_ref().is_some_and(|old| old != &sha) {
            s.prs_ui.step = 0;
            s.prs_ui.focus_file = None;
            s.prs_ui.review_kind = ReviewKind::Comment;
            // A push elsewhere keeps the open composer; changed lines drop only the selection.
            let unchanged = s.prs_ui.line_draft.as_ref().is_some_and(|d| {
                let lines = |files: &[crate::state::FileDiff]| {
                    files.iter().find(|f| f.path == d.file).map(|f| super::tools::excerpt(f, d))
                };
                lines(&row.files).is_some_and(|old| !old.is_empty() && lines(&pr.files) == Some(old))
            });
            if !unchanged && s.prs_ui.line_draft.take().is_some() {
                s.github.error = Some("This patch changed. Select the lines again to attach your draft.".into());
            }
        }
        if let Err(e) = super::progress::restore(&mut s.prs_ui, &l.repo, &pr) {
            s.github.error = Some(e);
        }
        s.prs_ui.revision = Some(sha.clone());
        l.read_base = pr.base.clone();
        *row = pr;
        l.sha = Some(sha);
    }
}

/// Open PR `n` by number: select it when listed, otherwise fetch it in any state.
pub fn open(s: &mut State, n: u32, tx: &mut Tx) {
    if s.github.held() {
        return;
    }
    let Some(live) = &s.github.live else { return };
    if live.prs.iter().any(|p| p.number == n) {
        s.github.search.clear();
        return select(s, Some(n), tx);
    }
    let repo = live.repo.clone();
    s.github.start("Loading pull request…", tx, move || {
        let (pr, sha) = repo.detail(n)?;
        Ok(Reply::Opened(pr, sha))
    });
}

/// Lists `pr`, fetched by number, and selects it, keeping drafts as `select` does.
fn opened(s: &mut State, pr: &PullRequest) {
    let Some(live) = &mut s.github.live else { return };
    if !live.prs.iter().any(|p| p.number == pr.number) {
        live.prs.push(pr.clone());
    }
    switch(s, Some(pr.number));
    s.github.search.clear();
}

/// Makes `n` the selected PR with its detail unloaded. Saves the drafts on screen first, then
/// parks the old PR's drafts and brings back `n`'s.
fn switch(s: &mut State, n: Option<u32>) {
    super::progress::flush(s);
    let Some(live) = &mut s.github.live else { return };
    if n != live.selected {
        if let Some(old) = live.selected {
            s.github.drafts.insert(old, std::mem::take(&mut s.prs_ui));
        }
        s.prs_ui = n
            .and_then(|number| s.github.drafts.remove(&number))
            .unwrap_or_else(|| PullRequestsUi {
                review_kind: ReviewKind::Comment,
                ..Default::default()
            });
    }
    live.selected = n;
    live.sha = None;
}

/// Check out PR `n`'s branch where the repository's Git runs. Uncommitted changes ask
/// first unless `confirmed`; Git carries them or refuses. Never stashes, resets or forces.
pub fn check_out(s: &mut State, n: u32, confirmed: bool, tx: &mut Tx) {
    if s.github.busy() {
        return;
    }
    let Some(live) = &s.github.live else { return };
    let Some(p) = live.prs.iter().find(|p| p.number == n) else { return };
    let head = slice_core::inbox::PrHead {
        number: n,
        branch: p.head_ref.clone(),
        fork: p.fork,
        sha: live.sha.clone().unwrap_or_default(),
    };
    let location = live.repo.location.clone();
    s.github.dialog = None;
    s.github.start("Checking out…", tx, move || {
        let backend = location.backend();
        backend.connect()?;
        let path = location.path();
        if !confirmed {
            let files = backend.dirty(path)?;
            if files > 0 {
                return Ok(Reply::Dirty(n, files));
            }
        }
        let branch = backend.check_out_pr(path, &head)?;
        let now = backend.checkout(path)?;
        Ok(Reply::CheckedOut(branch, now.branch, now.head))
    });
}

/// A connected workspace for headless scenes: `acme/slice` as `you`, `prs` listed and
/// `selected` with its detail loaded at sha `abc123`. No job runs and nothing calls GitHub.
pub fn scene_live(s: &mut State, prs: Vec<PullRequest>, selected: u32) {
    let repo = Repo {
        location: Location::Local("/tmp/acme-slice".into()),
        name: "acme/slice".into(),
        login: "you".into(),
        branch: "main".into(),
        commit: "abc123".into(),
        base: "main".into(),
        methods: Method::ALL.to_vec(),
    };
    let demo = std::mem::replace(
        &mut s.prs_ui,
        PullRequestsUi {
            review_kind: ReviewKind::Comment,
            revision: Some("abc123".into()),
            ..Default::default()
        },
    );
    let read_base = prs.iter().find(|p| p.number == selected).map(|p| p.base.clone()).unwrap_or_default();
    s.github = Workspace {
        live: Some(Live {
            repo,
            prs,
            filter: PrFilter::All,
            selected: Some(selected),
            sha: Some("abc123".into()),
            read_base,
            demo,
            saved_pending: BTreeSet::new(),
            thread_filter: Default::default(),
            merge: Default::default(),
        }),
        ..Default::default()
    };
    s.route = crate::state::Route::PullRequests(PrFilter::All);
}
