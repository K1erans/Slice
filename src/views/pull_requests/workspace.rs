//! Live work stays separate from the sample repository, including selections
//! and draft comments. Only one operation may be in flight at a time.
use rune::{TextEdit, Tx};
use std::{collections::BTreeSet, thread::JoinHandle};

use super::{PrTab, PullRequestsUi, ReviewKind};
use crate::github::{Action, Method, Repo, Result};
use crate::local::Location;
use crate::state::{PrFilter, PullRequest, State};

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
    pub progress: Option<&'static str>,
}

pub const SENDING: &str = "Sending to GitHub…";

pub struct Live {
    pub repo: Repo,
    pub prs: Vec<PullRequest>,
    pub filter: PrFilter,
    pub selected: Option<u32>,
    pub sha: Option<String>,
    demo: PullRequestsUi,
    saved_pending: BTreeSet<u32>,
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
}

enum Reply {
    Inbox(Repo, Vec<PullRequest>, BTreeSet<u32>),
    Detail(PullRequest, String),
    Sent(Option<u32>, Sent),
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
    fn start(&mut self, label: &'static str, tx: &mut Tx, work: impl FnOnce() -> Result<Reply> + Send + 'static) {
        if self.busy() {
            return;
        }
        self.error = None;
        self.progress = Some(label);
        self.job = Some(std::thread::spawn(work));
        tx.wake_at(tx.clock() + 0.05);
    }

    /// Refresh reconnects the connected checkout; otherwise `location` is the one to connect.
    fn connect(&mut self, location: Location, tx: &mut Tx) {
        let location = self.live.as_ref().map_or(location, |l| l.repo.location.clone());
        let expected = self.live.as_ref().map(|l| (l.repo.name.clone(), l.repo.login.clone()));
        self.start("Loading pull requests…", tx, move || {
            let (repo, prs) = Repo::connect(location)?;
            if let Some((name, login)) = expected
                && (name != repo.name || login != repo.login)
            {
                return Err("The repository or account changed. Disconnect and reconnect.".into());
            }
            let pending = super::progress::pending_index(&repo, &prs);
            Ok(Reply::Inbox(repo, prs, pending))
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
    if s.github.busy() {
        return;
    }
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
    let Some(n) = n else { return };
    let repo = live.repo.clone();
    s.github.start("Loading conversation and files…", tx, move || {
        let (pr, sha) = repo.detail(n)?;
        Ok(Reply::Detail(pr, sha))
    });
}

pub fn filter(s: &mut State, f: PrFilter, tx: &mut Tx) {
    if s.github.busy() {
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
        (sha, pr.base.clone())
    };
    s.github.start(SENDING, tx, move || {
        repo.apply(action, n, &sha, &base).map(|created| Reply::Sent(created, sent))
    });
}

pub fn poll(s: &mut State, now: f64, tx: &mut Tx) -> bool {
    let Some(job) = &s.github.job else { return false };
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
    match result {
        Err(e) => s.github.error = Some(e),
        Ok(Reply::Inbox(repo, prs, saved_pending)) => {
            let create = s.github.dialog == Some(Dialog::ConnectForCreate);
            if create && (repo.branch.is_empty() || repo.commit.is_empty()) {
                s.github.error = Some("Check out a branch with commits to create a pull request.".into());
                return true;
            }
            s.github.dialog = None;
            if s.github.live.is_none() {
                s.github.search.clear();
            }
            let (demo, filter, selected) = match s.github.live.take() {
                Some(l) => (l.demo, l.filter, l.selected),
                None => {
                    let filter = match s.route {
                        crate::state::Route::PullRequests(filter) if s.is_local() => filter,
                        _ => PrFilter::All,
                    };
                    (std::mem::take(&mut s.prs_ui), filter, None)
                }
            };
            s.github.live = Some(Live {
                repo,
                prs,
                filter,
                selected,
                sha: None,
                demo,
                saved_pending,
            });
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
            if let Some(l) = &mut s.github.live
                && l.selected == Some(pr.number)
                && let Some(row) = l.prs.iter_mut().find(|p| p.number == pr.number)
            {
                // Line positions and progress belong to one revision only.
                if s.prs_ui.revision.as_ref().is_some_and(|old| old != &sha) {
                    s.prs_ui.step = 0;
                    s.prs_ui.focus_file = None;
                    s.prs_ui.review_kind = ReviewKind::Comment;
                    if s.prs_ui.line_draft.take().is_some() {
                        s.github.error = Some("This patch changed. Select the lines again to attach your draft.".into());
                    }
                }
                if let Err(e) = super::progress::restore(&mut s.prs_ui, &l.repo, &pr) {
                    s.github.error = Some(format!("Could not restore review. {e}"));
                }
                s.prs_ui.revision = Some(sha.clone());
                *row = pr;
                l.sha = Some(sha);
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
                        s.prs_ui.records.entry(n).or_default().notes.clear();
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
                Sent::Reply => "Reply posted",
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
            connect(s, tx);
        }
    }
    true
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
    s.github = Workspace {
        live: Some(Live {
            repo,
            prs,
            filter: PrFilter::All,
            selected: Some(selected),
            sha: Some("abc123".into()),
            demo,
            saved_pending: BTreeSet::new(),
        }),
        ..Default::default()
    };
    s.route = crate::state::Route::PullRequests(PrFilter::All);
}
